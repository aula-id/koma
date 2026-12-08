//! The one place koma runs `git` as a subprocess.
//!
//! [`run`] is the runner the `git_worktree` tool always used (moved here
//! unchanged). The functions below it are a **read-only** API for the room
//! daemon, which cannot call the coding daemon: the current branch, the local
//! branches, a rev-parse and a repo check. They never write, never take a lock
//! and never prompt. Room *models* keep no git at all; only the daemon calls
//! these. Mutating operations arrive with the ultracode engine.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// How long a read-only query may take before it counts as "unknown".
pub const READ_TIMEOUT_MS: u64 = 10_000;

/// What `git` printed, separated, and how it exited.
#[derive(Debug, Clone, PartialEq)]
pub struct Captured {
    pub stdout: String,
    pub stderr: String,
    /// `None` when the process was killed by a signal.
    pub code: Option<i32>,
}

impl Captured {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
}

/// Exec `git` directly (no shell wrapper) in `cwd`, with a timeout. A thread
/// and `recv_timeout` enforce it, as `tool::shell` does.
pub fn exec(args: &[&str], cwd: &Path, timeout_ms: u64) -> Result<Captured, String> {
    // A dead cwd (a removed worktree the session sat in) would make git fail obscurely.
    if !cwd.is_dir() {
        return Err(format!("git working directory '{}' does not exist", cwd.display()));
    }
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0");
    // No console flash on Windows; see `tool::shell::no_console_window`.
    crate::tool::shell::no_console_window(&mut cmd);
    let child = cmd.spawn().map_err(|e| format!("failed to spawn git: {e}"))?;
    let (tx, rx) = mpsc::channel::<std::io::Result<std::process::Output>>();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(Duration::from_millis(timeout_ms)) {
        Ok(Ok(o)) => Ok(Captured {
            stdout: String::from_utf8_lossy(&o.stdout).to_string(),
            stderr: String::from_utf8_lossy(&o.stderr).to_string(),
            code: o.status.code(),
        }),
        Ok(Err(e)) => Err(format!("git failed: {e}")),
        Err(_) => Err(format!("git timed out after {timeout_ms}ms")),
    }
}

/// [`exec`] formatted for a model: stdout and stderr together, ANSI-stripped,
/// capped, with a trailing `exit code: N` line. Error strings keep the exact
/// wording the `git_worktree` tool has always returned.
pub fn run(args: &[&str], cwd: &Path, timeout_ms: u64) -> String {
    match exec(args, cwd, timeout_ms) {
        Ok(out) => {
            let mut combined = out.stdout;
            combined.push_str(&out.stderr);
            let combined = crate::dto::chat::strip_ansi(&combined);
            let exit_code = out.code.map(|c| c.to_string()).unwrap_or_else(|| "?".to_string());
            crate::tool::shell::format_captured_output(combined, &exit_code)
        }
        // The runner has always answered a timeout without the `error:` prefix.
        Err(e) if e.starts_with("git timed out") => e,
        Err(e) => format!("error: {e}"),
    }
}

// ---- read-only API ----

/// Where `HEAD` points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Head {
    /// On a branch (also a branch with no commits yet).
    Branch(String),
    /// Detached at this short sha.
    Detached(String),
}

fn query(dir: &Path, args: &[&str]) -> Option<String> {
    let out = exec(args, dir, READ_TIMEOUT_MS).ok()?;
    out.ok().then(|| out.stdout.trim().to_string())
}

/// Whether `dir` is inside a git work tree.
pub fn is_repo(dir: &Path) -> bool {
    query(dir, &["rev-parse", "--is-inside-work-tree"]).is_some_and(|s| s == "true")
}

/// The checked-out branch, or the detached commit. `None` outside a repo.
pub fn current_branch(dir: &Path) -> Option<Head> {
    if !is_repo(dir) {
        return None;
    }
    if let Some(name) = query(dir, &["symbolic-ref", "-q", "--short", "HEAD"]).filter(|n| !n.is_empty()) {
        return Some(Head::Branch(name));
    }
    let sha = query(dir, &["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    Some(Head::Detached(sha))
}

/// Local branch names, sorted. Empty outside a repo.
pub fn list_heads(dir: &Path) -> Vec<String> {
    let Some(text) = query(dir, &["for-each-ref", "--format=%(refname:short)", "refs/heads"]) else {
        return Vec::new();
    };
    let mut heads: Vec<String> = text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect();
    heads.sort();
    heads
}

/// The full sha `rev` names, or `None` when it names nothing.
pub fn rev_parse(dir: &Path, rev: &str) -> Option<String> {
    if rev.starts_with('-') {
        return None;
    }
    query(dir, &["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")]).filter(|s| !s.is_empty())
}

/// The repository's default branch: the `origin/HEAD` target when there is one,
/// else `main` or `master` if either exists locally.
pub fn default_branch(dir: &Path) -> Option<String> {
    if let Some(full) = query(dir, &["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"]) {
        if let Some(name) = full.strip_prefix("origin/").filter(|n| !n.is_empty()) {
            return Some(name.to_string());
        }
    }
    let heads = list_heads(dir);
    ["main", "master"].iter().find(|n| heads.iter().any(|h| h == *n)).map(|n| n.to_string())
}

#[cfg(test)]
#[path = "gitx_test.rs"]
mod tests;
