//! The slot lock files: one file per slot, an OS lock on it for the command's lifetime.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(250);

/// The slots of one machine, as lock files in one directory.
pub struct SlotPool {
    dir: PathBuf,
    count: usize,
}

/// A held slot. Dropping it (or the process dying) frees the slot. A permit with no file is a
/// command that ran anyway after waiting too long.
pub struct Permit {
    _file: Option<File>,
}

fn open(dir: &Path, index: usize) -> Option<File> {
    std::fs::create_dir_all(dir).ok()?;
    OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join(format!("slot-{index}.lock"))).ok()
}

impl SlotPool {
    pub fn new(dir: PathBuf, count: usize) -> SlotPool {
        SlotPool { dir, count: count.max(1) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Take a free slot among the first `limit` without waiting. With `limit` 1 the machine must be
    /// idle: a command running in any other slot also refuses it.
    pub fn try_acquire(&self, limit: usize) -> Option<Permit> {
        let limit = limit.clamp(1, self.count);
        for index in 0..limit {
            let Some(file) = open(&self.dir, index) else { continue };
            if file.try_lock().is_err() {
                continue;
            }
            if limit == 1 && self.busy_except(index) > 0 {
                return None;
            }
            return Some(Permit { _file: Some(file) });
        }
        None
    }

    /// Wait for a slot, asking `limit` each time how many slots may run now. After `wait` the
    /// command runs anyway: the flag says so.
    pub fn acquire(&self, wait: Duration, limit: impl Fn() -> usize) -> (Permit, bool) {
        let started = Instant::now();
        loop {
            if let Some(permit) = self.try_acquire(limit()) {
                return (permit, false);
            }
            if started.elapsed() >= wait {
                return (Permit { _file: None }, true);
            }
            std::thread::sleep(POLL);
        }
    }

    /// How many slots are held now, by any process.
    pub fn busy(&self) -> usize {
        self.busy_except(usize::MAX)
    }

    fn busy_except(&self, skip: usize) -> usize {
        (0..self.count)
            .filter(|i| *i != skip)
            .filter(|i| open(&self.dir, *i).is_some_and(|f| matches!(f.try_lock(), Err(TryLockError::WouldBlock))))
            .count()
    }
}
