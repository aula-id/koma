//! The machine-wide limit on heavy commands.
//!
//! A room runs many lanes at once, and each may start a build: three coders, the tester and the
//! test gate each running `cargo` in their own worktree can eat all the cores and all the memory
//! of a laptop. Nothing in a lane knows about the others, so the limit lives on the machine: one
//! lock file per slot under the koma data dir, held for the command's lifetime. The OS drops a
//! lock when its process dies, so a crashed daemon frees its slots by itself, and every room and
//! daemon on the machine shares the same slots.
//!
//! A heavy command (see [`classify`]) waits for a slot and is never killed for waiting. While it
//! runs it is niced, gets a `CARGO_BUILD_JOBS` that fits its share of the cores, and is watched:
//! a process tree that grows past its memory budget is killed (see [`Watch`]). When the machine
//! is short of memory only one heavy command runs at a time, and the swarm starts no new coder
//! (see [`hold_new_coder`]).
//!
//! Platforms: macOS reads memory with `sysctl`/`vm_stat`/`ps`, Linux with `/proc` (falling back to
//! `ps`). Windows has no reader yet: total and available memory are unknown, so the machine is never
//! "low", slots follow the core count, and the watchdog never fires (the process table cannot be
//! measured; one line is logged). Slot locks still work there; commands run un-niced. A Windows
//! command is contained by a Job Object instead of a recorded process group (see `job`). A Windows
//! memory reader (Job Object accounting) and a cgroup limit for containers are follow-ups.

pub mod classify;
#[cfg(windows)]
pub mod job;
pub mod mem;
pub mod slots;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub use classify::is_heavy;
use mem::Machine;
use slots::{Acquired, Permit, SlotPool};

/// The env var that sets how many heavy commands may run at once on the machine.
pub const SLOTS_ENV: &str = "KOMA_ULTRA_HEAVY_SLOTS";
/// The env var that sets one command's memory budget, in GB.
pub const MEM_ENV: &str = "KOMA_ULTRA_HEAVY_MEM_GB";
/// The env var that sets how long a command waits for a slot, in seconds (tests and tuning).
pub const WAIT_ENV: &str = "KOMA_ULTRA_HEAVY_WAIT_S";
/// How long a command waits for a slot before it runs anyway, with a warning.
const DEFAULT_WAIT: Duration = Duration::from_secs(45 * 60);
/// How often the memory watchdog looks at a running command.
pub const WATCH_EVERY: Duration = Duration::from_secs(2);
/// The niceness of a heavy command.
const NICE: i32 = 10;
/// Default share of the machine's RAM that all heavy commands together may use.
const MEM_SHARE_PERCENT: u64 = 60;
const GB: f64 = 1024.0 * 1024.0 * 1024.0;

/// How many heavy commands may run at once: `max(1, min(cores / 4, ram_gb / 8))`, or the override.
pub fn slot_count(cores: usize, total_ram: u64, over: Option<&str>) -> usize {
    if let Some(n) = over.and_then(|v| v.trim().parse::<usize>().ok()).filter(|n| *n > 0) {
        return n;
    }
    let ram_gb = (total_ram / (1024 * 1024 * 1024)) as usize;
    (cores / 4).min(ram_gb / 8).max(1)
}

/// The live slot count for one machine reading: the `/settings` override
/// (`AppConfig::heavy_slots`) first, then the env override, then the auto
/// formula. `0` in the override reads as unset (never stored that way, but
/// a hand-edited config may hold it).
pub fn slot_count_for(machine: &Machine, setting: Option<u32>, env_over: Option<&str>) -> usize {
    if let Some(n) = setting.filter(|n| *n > 0) {
        return n as usize;
    }
    slot_count(machine.cores, machine.total, env_over)
}

/// Read the persisted `/settings` heavy-slots override from disk (`None`
/// when unset). [`crate::model::app_config::AppConfig::load`] never caches,
/// so this is one small file read; callers keep it off hot paths.
pub fn saved_override() -> Option<u32> {
    crate::model::app_config::AppConfig::load().heavy_slots.filter(|n| *n > 0)
}

/// Recompute and apply the heavy-slots count from disk + env now, resizing
/// this process's pool live. The saving daemon applies immediately on
/// settings save; peer daemons apply on their config reload (which calls
/// this after refreshing `AppConfig`). A no-op until the limiter exists,
/// so a config reload before any heavy command spawns nothing.
pub fn apply_saved_slots() {
    if let Some(lim) = peek_limiter() {
        let machine = Machine::probe();
        lim.pool.resize(slot_count_for(&machine, saved_override(), std::env::var(SLOTS_ENV).ok().as_deref()));
    }
}

/// The memory one heavy command may use, in bytes: the override in GB, else 60% of RAM over the slots.
/// Zero when RAM is unknown and nothing overrides it: zero means no limit (see [`Watch`]).
pub fn budget_bytes(total_ram: u64, slots: usize, over: Option<&str>) -> u64 {
    if let Some(gb) = over.and_then(|v| v.trim().parse::<f64>().ok()).filter(|g| *g > 0.0) {
        return (gb * GB) as u64;
    }
    total_ram / 100 * MEM_SHARE_PERCENT / slots.max(1) as u64
}

/// The `CARGO_BUILD_JOBS` for a command: the cores shared across the slots.
pub fn build_jobs(cores: usize, slots: usize) -> usize {
    (cores / slots.max(1)).max(1)
}

/// The least available memory that still counts as plenty: 10% of RAM, but at least 2.5 GB and at most 4 GB.
pub fn low_threshold(total_ram: u64) -> u64 {
    (total_ram / 100 * 10).clamp(5 * 1024 * 1024 * 1024 / 2, 4 * 1024 * 1024 * 1024)
}

/// Whether `available` memory is below the low threshold. An unknown reading is never low.
pub fn is_low(available: Option<u64>, total_ram: u64) -> bool {
    total_ram > 0 && available.is_some_and(|a| a < low_threshold(total_ram))
}

/// Whether the swarm should start no new coder now: memory is low while a coder is already coding, or
/// every slot is busy and more than `slots + 1` coders are coding. With no coder coding nothing is
/// held, whatever the memory reads: the machine cannot be short because of the swarm. The task waits
/// in the queue; nothing fails.
pub fn fan_out_hold(machine: &Machine, slots: usize, busy_slots: usize, coding: usize) -> bool {
    coding > 0 && (is_low(machine.available, machine.total) || (busy_slots >= slots && coding > slots + 1))
}

/// [`fan_out_hold`] for the machine now. Tests never read the real machine.
pub fn hold_new_coder(coding: usize) -> bool {
    #[cfg(test)]
    {
        let _ = coding;
        false
    }
    #[cfg(not(test))]
    {
        let machine = Machine::probe();
        let limiter = limiter();
        fan_out_hold(&machine, limiter.pool.count(), limiter.pool.busy(), coding)
    }
}

/// How many recent throttle and kill events the status keeps.
const EVENT_KEEP: usize = 3;
/// How many kill notes wait for the chief before the oldest is dropped.
const NOTE_KEEP: usize = 5;

/// How many times each lane (`<avatar>.<chat|work>`) was stopped. A heavy command waiting for a slot
/// notes the count when it starts waiting and gives up when it changes.
static STOPS: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);

/// The key of a lane in the stop counts: `<avatar>.chat` or `<avatar>.work`.
pub fn lane_key(avatar: &str, chat: bool) -> String {
    format!("{avatar}.{}", if chat { "chat" } else { "work" })
}

/// The lane's stop count now.
pub fn lane_stops(lane: &str) -> u64 {
    STOPS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(lane).copied()).unwrap_or(0)
}

/// Tell the heavy commands of `lane` that wait for a slot to stop waiting: the lane was stopped,
/// dropped, retried or wiped.
pub fn cancel_lane(lane: &str) {
    *STOPS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).entry(lane.to_string()).or_insert(0) += 1;
}

/// Heavy commands waiting for a slot in this process.
static WAITING: AtomicUsize = AtomicUsize::new(0);
/// The last few throttle and kill events, oldest first.
static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Kill notes the room has not yet handed to the chief.
static NOTES: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn push_capped(list: &Mutex<Vec<String>>, text: String, keep: usize) {
    let mut list = list.lock().unwrap_or_else(|e| e.into_inner());
    list.push(text);
    let extra = list.len().saturating_sub(keep);
    list.drain(..extra);
}

/// Remember that a heavy command had to wait for a slot.
fn record_throttle(waited: Duration, timed_out: bool) {
    let text = if timed_out { format!("no build slot in {} s, ran anyway", waited.as_secs()) } else { format!("waited {} s for a build slot", waited.as_secs()) };
    push_capped(&EVENTS, text, EVENT_KEEP);
}

/// Remember that the watchdog killed `command`, and queue a note for the chief.
pub fn record_kill(command: &str, why: &str) {
    let first = command.lines().next().unwrap_or("").trim();
    let short: String = first.chars().take(60).collect();
    push_capped(&EVENTS, format!("killed `{short}`: {why}"), EVENT_KEEP);
    let note = format!("The build watchdog killed `{short}` ({why}). Ask the coder to run a lighter command, or to build one crate or test at a time.");
    push_capped(&NOTES, note, NOTE_KEEP);
}

/// The kill notes queued since the last call. The room puts them in the chief's inbox without waking it.
pub fn take_kill_notes() -> Vec<String> {
    std::mem::take(&mut *NOTES.lock().unwrap_or_else(|e| e.into_inner()))
}

/// What the machine is doing for heavy commands, for the status the chief and the terminal read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resources {
    pub slots: usize,
    pub busy: usize,
    pub waiting: usize,
    /// Free memory in GB, one decimal. Zero when unknown.
    pub mem_available_gb: f64,
    pub low: bool,
    /// The last throttle and kill events, oldest first, at most three.
    pub events: Vec<String>,
}

/// Build [`Resources`] from readings.
pub fn resources_from(machine: &Machine, slots: usize, busy: usize, waiting: usize, events: Vec<String>) -> Resources {
    let gb = machine.available.map_or(0.0, |a| (a as f64 / GB * 10.0).round() / 10.0);
    Resources { slots, busy, waiting, mem_available_gb: gb, low: is_low(machine.available, machine.total), events }
}

/// [`Resources`] now. Tests never read the real machine or its lock files.
pub fn resources() -> Resources {
    let events = EVENTS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let waiting = WAITING.load(Ordering::Relaxed);
    #[cfg(test)]
    {
        resources_from(&Machine { cores: 8, total: 16 << 30, available: Some(8 << 30) }, 2, 0, waiting, events)
    }
    #[cfg(not(test))]
    {
        let limiter = limiter();
        resources_from(&Machine::probe(), limiter.pool.count(), limiter.pool.busy(), waiting, events)
    }
}

/// The machine's limiter, built once per process. The slot count inside
/// the pool is live (see [`SlotPool::resize`]); `cores`, `total` and
/// `wait` stay boot values.
struct Limiter {
    pool: SlotPool,
    cores: usize,
    total: u64,
    wait: Duration,
}

fn limiter() -> &'static Limiter {
    limiter_cell().get_or_init(|| {
        let machine = Machine::probe();
        let slots = slot_count_for(&machine, saved_override(), std::env::var(SLOTS_ENV).ok().as_deref());
        let wait = std::env::var(WAIT_ENV).ok().and_then(|v| v.trim().parse::<u64>().ok()).map(Duration::from_secs).unwrap_or(DEFAULT_WAIT);
        let dir = crate::model::store::base_dir().map(|d| d.join("ultra-slots")).unwrap_or_else(|_| std::env::temp_dir().join("koma-ultra-slots"));
        let pool = SlotPool::new(dir, slots);
        // A daemon that died mid-build left its command running: stop it before the slots are handed out.
        #[cfg(not(test))]
        pool.sweep();
        Limiter { pool, cores: machine.cores, total: machine.total, wait }
    })
}

/// The limiter if this process has built it, without building it.
fn peek_limiter() -> Option<&'static Limiter> {
    limiter_cell().get()
}

fn limiter_cell() -> &'static OnceLock<Limiter> {
    static LIMITER: OnceLock<Limiter> = OnceLock::new();
    &LIMITER
}

/// A heavy command's place on the machine: its slot and what it may use. Dropping it frees the slot.
pub struct Guard {
    permit: Permit,
    waited: Duration,
    timed_out: bool,
    /// The limiter could not be used: the command runs without a slot.
    unavailable: bool,
    cores: usize,
    slots: usize,
    budget: u64,
}

/// Why a heavy command did not get to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

/// Wait for a slot (the memory check decides how many may run now) and take it. The wait ends with
/// [`Cancelled`] when `cancel` says so or `dir`, where the command was to run, is gone.
pub fn enter(dir: &Path, cancel: &dyn Fn() -> bool) -> Result<Guard, Cancelled> {
    let lim = limiter();
    let started = Instant::now();
    WAITING.fetch_add(1, Ordering::Relaxed);
    let got = lim.pool.acquire(
        lim.wait,
        || {
            let machine = Machine::probe();
            // Short of memory: one command at a time. Nothing else holding a slot, it runs.
            if is_low(machine.available, lim.total) { 1 } else { lim.pool.count() }
        },
        || cancel() || !dir.exists(),
    );
    WAITING.fetch_sub(1, Ordering::Relaxed);
    let (permit, timed_out, unavailable) = match got {
        Acquired::Held(permit) => (permit, false, false),
        Acquired::TimedOut => (Permit::none(), true, false),
        Acquired::Unavailable => {
            eprintln!("koma: the build limiter is unavailable (cannot lock {}): running a heavy command without a slot", lim.pool.dir().display());
            push_capped(&EVENTS, "build limiter unavailable, ran without a slot".into(), EVENT_KEEP);
            (Permit::none(), false, true)
        }
        Acquired::Cancelled => return Err(Cancelled),
    };
    if timed_out || started.elapsed() >= Duration::from_secs(1) {
        record_throttle(started.elapsed(), timed_out);
    }
    let slots = lim.pool.count();
    let budget = budget_bytes(lim.total, slots, std::env::var(MEM_ENV).ok().as_deref());
    Ok(Guard { permit, waited: started.elapsed(), timed_out, unavailable, cores: lim.cores, slots, budget })
}

impl Guard {
    /// The line a result starts with when the command had to wait, or ran anyway after a long wait.
    pub fn note(&self) -> Option<String> {
        if self.timed_out {
            return Some(format!("warning: no build slot freed up in {} s, ran anyway", self.waited.as_secs()));
        }
        if self.unavailable {
            return Some("warning: the build limiter is unavailable, ran without a slot".to_string());
        }
        (self.waited >= Duration::from_secs(1)).then(|| format!("waited {} s for a build slot", self.waited.as_secs()))
    }

    /// Make `cmd` a well-behaved heavy command: niced, and with build jobs that fit its share.
    pub fn configure(&self, cmd: &mut Command) {
        if std::env::var_os("CARGO_BUILD_JOBS").is_none() {
            cmd.env("CARGO_BUILD_JOBS", build_jobs(self.cores, self.slots).to_string());
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: setpriority is async-signal-safe and touches no memory of ours.
            unsafe {
                cmd.pre_exec(|| {
                    libc::setpriority(libc::PRIO_PROCESS, 0, NICE);
                    Ok(())
                });
            }
        }
    }

    /// Record the process group of the running command in the slot, so a crash of this process does
    /// not leave it unaccounted for (see [`slots`]).
    pub fn record_group(&self, pgid: u32) {
        self.permit.record_group(pgid);
    }

    /// The memory watchdog for a command about to run under this guard.
    pub fn watch(&self) -> Watch {
        Watch { budget: self.budget, last: Instant::now() }
    }
}

/// The memory watchdog: now and then it sums the resident memory of a process tree. With no known
/// budget (the machine's RAM could not be read) it does nothing.
pub struct Watch {
    budget: u64,
    last: Instant,
}

impl Watch {
    /// The message to end the command with when its tree (rooted at `pid`) is over budget. It looks
    /// at the tree only every [`WATCH_EVERY`].
    pub fn over_budget(&mut self, pid: u32) -> Option<String> {
        if self.budget == 0 || self.last.elapsed() < WATCH_EVERY {
            return None;
        }
        self.last = Instant::now();
        let used = mem::tree_rss_bytes(pid)?;
        (used > self.budget).then(|| over_budget_message(self.budget))
    }
}

/// What a killed command's result says.
pub fn over_budget_message(budget: u64) -> String {
    format!("killed: over the memory budget ({:.1} GB)", budget as f64 / GB)
}

/// The directory of the slot lock files (for the diagnostics and tests).
pub fn slots_dir() -> PathBuf {
    limiter().pool.dir().to_path_buf()
}
