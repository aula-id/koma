//! The per-repo cross-process lock, `<git-common-dir>/koma-ultra.lock`.
//!
//! The room daemon and the coding daemon are different processes that both run
//! mutating git in the same repository. A process-local mutex cannot order
//! them, so every mutating git command takes this advisory file lock around its
//! own subprocess. It is the same std `File::try_lock` poll loop the SDK config
//! lock uses (flock on unix, LockFileEx on Windows).
//!
//! The lock is never held around a test run, only around git subprocesses, and
//! each hold is bounded by the git op timeout. The coding daemon takes it for
//! mutating commands only ([`is_mutating`]); reads take none.

use std::collections::HashMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
/// The longest the room holds the lock: one git op, bounded by its 60 s timeout (a pre-commit hook).
pub const ROOM_MAX_HOLD: Duration = Duration::from_secs(60);
/// How long the coding daemon waits for a user-initiated mutating git action: the room's
/// longest hold plus a margin, so the action runs after the commit instead of failing.
pub const CODING_WAIT: Duration = Duration::from_secs(65);

#[cfg(test)]
thread_local! {
    static CODING_WAIT_TEST_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// [`CODING_WAIT`], or a test's shorter override.
pub fn coding_wait() -> Duration {
    #[cfg(test)]
    {
        let ms = CODING_WAIT_TEST_MS.with(|c| c.get());
        if ms > 0 {
            return Duration::from_millis(ms);
        }
    }
    CODING_WAIT
}

/// Shorten (or, with 0, restore) the coding daemon's wait for a test.
#[cfg(test)]
pub fn set_coding_wait_for_test(ms: u64) {
    CODING_WAIT_TEST_MS.with(|c| c.set(ms));
}
/// How long the room daemon waits for the repo.
pub const ROOM_WAIT: Duration = Duration::from_secs(90);

/// Held while a mutating git command runs; dropping it releases the lock.
#[derive(Debug)]
pub struct Held {
    _file: File,
}

/// Why the lock was not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockError {
    /// Another process held it for the whole wait.
    Busy,
    Io(String),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LockError::Busy => f.write_str("waiting for an ultra git op"),
            LockError::Io(e) => write!(f, "git lock failed: {e}"),
        }
    }
}

/// One repo's lock file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoLock {
    path: PathBuf,
}

impl RepoLock {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Take the exclusive lock, polling for up to `wait`.
    pub fn acquire(&self, wait: Duration) -> Result<Held, LockError> {
        let file = open(&self.path).map_err(|e| LockError::Io(format!("{:?}", e.kind())))?;
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Held { _file: file }),
                Err(TryLockError::WouldBlock) if started.elapsed() < wait => std::thread::sleep(POLL),
                Err(TryLockError::WouldBlock) => return Err(LockError::Busy),
                Err(TryLockError::Error(e)) => return Err(LockError::Io(format!("{:?}", e.kind()))),
            }
        }
    }
}

fn open(path: &Path) -> std::io::Result<File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_file()) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "lock path is not a file"));
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)
}

fn cache() -> &'static Mutex<HashMap<PathBuf, PathBuf>> {
    static CACHE: std::sync::OnceLock<Mutex<HashMap<PathBuf, PathBuf>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// The lock of the repo that contains `dir`. The common dir is resolved once
/// per directory (`git rev-parse --git-common-dir`) and cached by canonical
/// path, because the coding daemon serves several repos and its git helpers
/// take no repo path. `None` outside a repository.
pub fn for_dir(dir: &Path) -> Option<RepoLock> {
    let key = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    if let Some(found) = cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Some(RepoLock { path: found.clone() });
    }
    let common = crate::gitx::common_dir(&key)?;
    let path = common.join("koma-ultra.lock");
    cache().lock().unwrap_or_else(|e| e.into_inner()).insert(key, path.clone());
    Some(RepoLock { path })
}

/// Whether `git args` writes to the repository (index, refs, worktrees or the
/// working tree). Reads such as `status`, `log` and `diff` return false, so the
/// git panel's polling takes no file lock.
pub fn is_mutating(args: &[&str]) -> bool {
    const MUTATING: &[&str] = &[
        "add", "am", "apply", "branch", "checkout", "cherry-pick", "clean", "commit", "merge", "mv", "pull", "rebase", "reset",
        "restore", "revert", "rm", "stash", "switch", "tag", "update-ref", "worktree", "gc", "prune",
    ];
    let mut it = args.iter().peekable();
    while let Some(arg) = it.next() {
        match *arg {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" => {
                it.next();
            }
            a if a.starts_with('-') => {}
            // `branch`, `worktree` and `tag` also list; only their listing forms are reads.
            "branch" | "tag" => {
                let rest: Vec<&&str> = it.collect();
                return !rest.iter().all(|a| matches!(**a, "--list" | "-l" | "-a" | "-r" | "-v" | "-vv" | "--show-current" | "--contains" | "--merged" | "--no-merged"));
            }
            "worktree" => return !matches!(it.next().copied(), Some("list")),
            sub => return MUTATING.contains(&sub),
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutating_commands_are_told_from_reads() {
        for write in [
            &["commit", "-m", "x"][..],
            &["checkout", "-b", "x"],
            &["worktree", "add", "p"],
            &["branch", "x"],
            &["branch", "-D", "x"],
            &["merge", "--no-ff", "x"],
            &["reset", "--hard"],
            &["-C", "/r", "add", "."],
            &["-c", "user.name=a", "commit"],
            &["update-ref", "r", "a", "b"],
        ] {
            assert!(is_mutating(write), "{write:?}");
        }
        for read in [
            &["status", "--porcelain=v2"][..],
            &["log", "--oneline"],
            &["diff", "HEAD"],
            &["branch", "--list"],
            &["branch"],
            &["worktree", "list"],
            &["rev-parse", "HEAD"],
            &["show", "HEAD"],
            &[],
        ] {
            assert!(!is_mutating(read), "{read:?}");
        }
    }
}
