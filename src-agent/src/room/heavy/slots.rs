//! The slot lock files: one file per slot, an OS lock on it for the command's lifetime.
//!
//! The holder also writes the process group of its command into the lock file (`<pgid> <unix secs>`),
//! and clears it when the command ends. A record found in a slot whose lock is free means the holder
//! died with its build still running: the next process to take that slot kills the leftover group.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(250);
/// A recorded group older than this is never signalled: its id may belong to someone else by now.
const RECORD_MAX_AGE_S: u64 = 24 * 60 * 60;

/// The slots of one machine, as lock files in one directory.
pub struct SlotPool {
    dir: PathBuf,
    count: std::sync::atomic::AtomicUsize,
}

/// A held slot. Dropping it (or the process dying) frees the slot. A permit with no file is a
/// command that runs without a slot (it waited too long, or the limiter is unavailable).
pub struct Permit {
    file: Option<File>,
}

impl Permit {
    /// A permit that holds no slot.
    pub fn none() -> Permit {
        Permit { file: None }
    }

    /// Write the process group of the command into the slot, so a leftover can be found after a crash.
    /// Unix only: Windows locks are mandatory, so another process could not read the record anyway,
    /// and there is no group to kill.
    pub fn record_group(&self, pgid: u32) {
        #[cfg(not(unix))]
        let _ = pgid;
        #[cfg(unix)]
        self.write_record(pgid);
    }

    #[cfg(unix)]
    fn write_record(&self, pgid: u32) {
        let Some(mut file) = self.file.as_ref() else { return };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = file.set_len(0);
        let _ = file.seek(SeekFrom::Start(0));
        let _ = writeln!(file, "{pgid} {now}");
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        // Still under the lock: the command is over, nothing is left to find.
        if let Some(mut file) = self.file.as_ref() {
            let _ = file.set_len(0);
            let _ = file.seek(SeekFrom::Start(0));
        }
    }
}

/// What one look at the slots found.
enum Try {
    Got(Permit),
    Busy,
    /// The lock files cannot be opened or locked: the limiter cannot limit.
    Unavailable,
}

/// How a wait for a slot ended.
pub enum Acquired {
    Held(Permit),
    /// The wait ran out: the command runs anyway.
    TimedOut,
    /// The limiter is unavailable: the command runs without a slot.
    Unavailable,
    /// The caller cancelled the wait: the command must not run.
    Cancelled,
}

fn open(dir: &Path, index: usize) -> Option<File> {
    std::fs::create_dir_all(dir).ok()?;
    OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join(format!("slot-{index}.lock"))).ok()
}

/// Kill the group a dead holder left in a slot we now hold, and clear the record.
fn reap_stale(mut file: &File) {
    let mut text = String::new();
    let _ = file.seek(SeekFrom::Start(0));
    let _ = file.read_to_string(&mut text);
    if let Some((pgid, at)) = parse_record(&text) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        if now.saturating_sub(at) <= RECORD_MAX_AGE_S {
            kill_leftover(pgid);
        }
    }
    let _ = file.set_len(0);
    let _ = file.seek(SeekFrom::Start(0));
}

/// `<pgid> <unix secs>` from a slot file.
pub fn parse_record(text: &str) -> Option<(u32, u64)> {
    let mut f = text.split_whitespace();
    let pgid: u32 = f.next()?.parse().ok()?;
    let at: u64 = f.next()?.parse().ok()?;
    (pgid > 1).then_some((pgid, at))
}

/// SIGKILL the recorded process group if it still exists and is not our own. Only a group this code
/// recorded for a slot whose lock is free reaches here. Unix only.
fn kill_leftover(pgid: u32) -> bool {
    #[cfg(unix)]
    {
        let pgid = pgid as libc::pid_t;
        // SAFETY: getpgrp has no arguments; kill with signal 0 only probes, and SIGKILL goes to a group id
        // this code recorded itself.
        unsafe {
            if pgid <= 1 || pgid == libc::getpgrp() || libc::kill(-pgid, 0) != 0 {
                return false;
            }
            libc::kill(-pgid, libc::SIGKILL) == 0
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pgid;
        false
    }
}

impl SlotPool {
    pub fn new(dir: PathBuf, count: usize) -> SlotPool {
        SlotPool { dir, count: std::sync::atomic::AtomicUsize::new(count.max(1)) }
    }

    /// Current slot count (live; may change under running commands).
    pub fn count(&self) -> usize {
        self.count.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Resize live: new `slot-N.lock` files are created on demand by
    /// [`open`] (`create(true)`), so raising hands out the new slots at
    /// once. Lowering never touches an in-flight [`Permit`] (it keeps its
    /// file handle and finishes); slots at or past the new count simply
    /// stop being handed out or probed. `0` clamps to 1.
    pub fn resize(&self, count: usize) {
        self.count.store(count.max(1), std::sync::atomic::Ordering::Relaxed);
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Clean up after crashed holders: kill the group recorded in every slot that nobody holds.
    pub fn sweep(&self) {
        for index in 0..self.count() {
            let Some(file) = open(&self.dir, index) else { return };
            if file.try_lock().is_ok() {
                reap_stale(&file);
            }
        }
    }

    fn try_slot(&self, limit: usize) -> Try {
        let limit = limit.clamp(1, self.count());
        for index in 0..limit {
            let Some(file) = open(&self.dir, index) else { return Try::Unavailable };
            match file.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => continue,
                Err(TryLockError::Error(_)) => return Try::Unavailable,
            }
            if limit == 1 && self.busy_except(index) > 0 {
                return Try::Busy;
            }
            reap_stale(&file);
            return Try::Got(Permit { file: Some(file) });
        }
        Try::Busy
    }

    /// Take a free slot among the first `limit` without waiting. With `limit` 1 the machine must be
    /// idle: a command running in any other slot also refuses it.
    pub fn try_acquire(&self, limit: usize) -> Option<Permit> {
        match self.try_slot(limit) {
            Try::Got(permit) => Some(permit),
            Try::Busy | Try::Unavailable => None,
        }
    }

    /// Wait for a slot, asking `limit` each time how many slots may run now and `cancel` whether to
    /// give up. After `wait` the command runs anyway.
    pub fn acquire(&self, wait: Duration, limit: impl Fn() -> usize, cancel: impl Fn() -> bool) -> Acquired {
        let started = Instant::now();
        loop {
            if cancel() {
                return Acquired::Cancelled;
            }
            match self.try_slot(limit()) {
                Try::Got(permit) => return Acquired::Held(permit),
                Try::Unavailable => return Acquired::Unavailable,
                Try::Busy => {}
            }
            if started.elapsed() >= wait {
                return Acquired::TimedOut;
            }
            std::thread::sleep(POLL);
        }
    }

    /// How many slots are held now, by any process.
    pub fn busy(&self) -> usize {
        self.busy_except(usize::MAX)
    }

    fn busy_except(&self, skip: usize) -> usize {
        (0..self.count())
            .filter(|i| *i != skip)
            .filter(|i| open(&self.dir, *i).is_some_and(|f| matches!(f.try_lock(), Err(TryLockError::WouldBlock))))
            .count()
    }
}
