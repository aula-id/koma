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

pub mod classify;
pub mod mem;
pub mod slots;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub use classify::is_heavy;
use mem::Machine;
use slots::{Permit, SlotPool};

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

/// The memory one heavy command may use, in bytes: the override in GB, else 60% of RAM over the slots.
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

/// The least available memory that still counts as plenty: 2.5 GB, or 15% of RAM if that is more.
pub fn low_threshold(total_ram: u64) -> u64 {
    (total_ram / 100 * 15).max(5 * 1024 * 1024 * 1024 / 2)
}

/// Whether `available` memory is below the low threshold. An unknown reading is never low.
pub fn is_low(available: Option<u64>, total_ram: u64) -> bool {
    total_ram > 0 && available.is_some_and(|a| a < low_threshold(total_ram))
}

/// Whether the swarm should start no new coder now: memory is low, or every slot is busy and more
/// than `slots + 1` coders are already coding. The task waits in the queue; nothing fails.
pub fn fan_out_hold(machine: &Machine, slots: usize, busy_slots: usize, coding: usize) -> bool {
    is_low(machine.available, machine.total) || (busy_slots >= slots && coding > slots + 1)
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
        fan_out_hold(&machine, limiter.slots, limiter.pool.busy(), coding)
    }
}

/// The machine's limiter, built once per process.
struct Limiter {
    pool: SlotPool,
    slots: usize,
    cores: usize,
    total: u64,
    wait: Duration,
}

fn limiter() -> &'static Limiter {
    static LIMITER: OnceLock<Limiter> = OnceLock::new();
    LIMITER.get_or_init(|| {
        let machine = Machine::probe();
        let slots = slot_count(machine.cores, machine.total, std::env::var(SLOTS_ENV).ok().as_deref());
        let wait = std::env::var(WAIT_ENV).ok().and_then(|v| v.trim().parse::<u64>().ok()).map(Duration::from_secs).unwrap_or(DEFAULT_WAIT);
        let dir = crate::model::store::base_dir().map(|d| d.join("ultra-slots")).unwrap_or_else(|_| std::env::temp_dir().join("koma-ultra-slots"));
        Limiter { pool: SlotPool::new(dir, slots), slots, cores: machine.cores, total: machine.total, wait }
    })
}

/// A heavy command's place on the machine: its slot and what it may use. Dropping it frees the slot.
pub struct Guard {
    _permit: Permit,
    waited: Duration,
    timed_out: bool,
    cores: usize,
    slots: usize,
    budget: u64,
}

/// Wait for a slot (the memory check decides how many may run now) and take it.
pub fn enter() -> Guard {
    let lim = limiter();
    let started = Instant::now();
    let (permit, timed_out) = lim.pool.acquire(lim.wait, || {
        let low = is_low(Machine::probe().available, lim.total);
        if low { 1 } else { lim.slots }
    });
    let budget = budget_bytes(lim.total, lim.slots, std::env::var(MEM_ENV).ok().as_deref());
    Guard { _permit: permit, waited: started.elapsed(), timed_out, cores: lim.cores, slots: lim.slots, budget }
}

impl Guard {
    /// The line a result starts with when the command had to wait, or ran anyway after a long wait.
    pub fn note(&self) -> Option<String> {
        if self.timed_out {
            return Some(format!("warning: no build slot freed up in {} s, ran anyway", self.waited.as_secs()));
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

    /// The memory watchdog for a command about to run under this guard.
    pub fn watch(&self) -> Watch {
        Watch { budget: self.budget, last: Instant::now() }
    }
}

/// The memory watchdog: now and then it sums the resident memory of a process tree.
pub struct Watch {
    budget: u64,
    last: Instant,
}

impl Watch {
    /// The message to end the command with when its tree (rooted at `pid`) is over budget. It looks
    /// at the tree only every [`WATCH_EVERY`].
    pub fn over_budget(&mut self, pid: u32) -> Option<String> {
        if self.last.elapsed() < WATCH_EVERY {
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
