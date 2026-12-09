//! The one place koma runs `git` as a subprocess.
//!
//! [`run`] is the runner the `git_worktree` tool always used (moved here
//! unchanged). The functions below it are a **read-only** API for the room
//! daemon, which cannot call the coding daemon: the current branch, the local
//! branches, a rev-parse and a repo check. They never write, never take a lock
//! and never prompt. Room *models* keep no git at all; only the daemon calls
//! these. The mutating operations (branches, worktrees, commits, compare-and-swap
//! ref moves) are below them and are for the room *daemon* only: the ultracode
//! engine calls them under the per-repo `koma-ultra.lock` (`room::git::lock`).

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

// ---- mutating API (ultracode daemon only) ----

/// How long one mutating git command may take.
pub const OP_TIMEOUT_MS: u64 = 60_000;

/// The identity koma commits as. Never the user's.
pub const IDENTITY: [&str; 6] = ["-c", "user.name=koma", "-c", "user.email=koma@localhost", "-c", "commit.gpgsign=false"];

/// Run `git args` in `dir` and return stdout when it exits 0, else the error with stderr.
pub fn run_ok(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = exec(args, dir, OP_TIMEOUT_MS)?;
    if out.ok() {
        Ok(out.stdout)
    } else {
        let said = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
        Err(format!("git {} failed: {}", args.first().copied().unwrap_or(""), said))
    }
}

/// Like [`run_ok`] with koma's commit identity in front.
pub fn run_as_koma(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut all: Vec<&str> = IDENTITY.to_vec();
    all.extend_from_slice(args);
    run_ok(dir, &all)
}

/// `git rev-parse --git-common-dir` as an absolute path: the directory shared by every worktree.
pub fn common_dir(dir: &Path) -> Option<std::path::PathBuf> {
    let text = query(dir, &["rev-parse", "--git-common-dir"])?;
    let path = Path::new(&text);
    let abs = if path.is_absolute() { path.to_path_buf() } else { dir.join(path) };
    Some(abs.canonicalize().unwrap_or(abs))
}

/// Create a branch at `at`. Fails when it exists.
pub fn create_branch(dir: &Path, name: &str, at: &str) -> Result<(), String> {
    run_ok(dir, &["branch", "--no-track", name, at]).map(|_| ())
}

/// Delete a branch (force: koma only ever deletes its own `ultra/` branches).
pub fn delete_branch(dir: &Path, name: &str) -> Result<(), String> {
    run_ok(dir, &["branch", "-D", name]).map(|_| ())
}

/// Move `refname` to `new` only if it still holds `old` (compare-and-swap).
pub fn update_ref_cas(dir: &Path, refname: &str, new: &str, old: &str) -> Result<(), String> {
    run_ok(dir, &["update-ref", refname, new, old]).map(|_| ())
}

/// One entry of `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: std::path::PathBuf,
    pub head: String,
    /// `refs/heads/...` when a branch is checked out; `None` when detached.
    pub branch: Option<String>,
}

pub fn worktree_list(dir: &Path) -> Vec<Worktree> {
    let Some(text) = query(dir, &["worktree", "list", "--porcelain"]) else { return Vec::new() };
    let mut out = Vec::new();
    let mut cur: Option<Worktree> = None;
    for line in text.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            if let Some(done) = cur.take() {
                out.push(done);
            }
            cur = Some(Worktree { path: std::path::PathBuf::from(p), head: String::new(), branch: None });
        } else if let Some(w) = cur.as_mut() {
            if let Some(h) = line.strip_prefix("HEAD ") {
                w.head = h.to_string();
            } else if let Some(b) = line.strip_prefix("branch ") {
                w.branch = Some(b.to_string());
            }
        }
    }
    out.extend(cur);
    out
}

/// Whether `path` is a registered worktree of the repo at `dir`.
pub fn is_worktree(dir: &Path, path: &Path) -> bool {
    let want = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    worktree_list(dir).iter().any(|w| w.path.canonicalize().unwrap_or_else(|_| w.path.clone()) == want)
}

/// `git worktree add -b <branch> <path> <at>`.
pub fn worktree_add_new(dir: &Path, path: &Path, branch: &str, at: &str) -> Result<(), String> {
    run_ok(dir, &["worktree", "add", "-q", "-b", branch, &path.to_string_lossy(), at]).map(|_| ())
}

/// `git worktree add <path> <existing branch>`.
pub fn worktree_add_existing(dir: &Path, path: &Path, branch: &str) -> Result<(), String> {
    run_ok(dir, &["worktree", "add", "-q", &path.to_string_lossy(), branch]).map(|_| ())
}

/// `git worktree add --detach <path> <at>`.
pub fn worktree_add_detached(dir: &Path, path: &Path, at: &str) -> Result<(), String> {
    run_ok(dir, &["worktree", "add", "-q", "--detach", &path.to_string_lossy(), at]).map(|_| ())
}

pub fn worktree_remove(dir: &Path, path: &Path) -> Result<(), String> {
    run_ok(dir, &["worktree", "remove", "--force", &path.to_string_lossy()]).map(|_| ())
}

pub fn worktree_prune(dir: &Path) -> Result<(), String> {
    run_ok(dir, &["worktree", "prune"]).map(|_| ())
}

/// `git status --porcelain` lines; empty when clean.
pub fn status_porcelain(dir: &Path) -> Result<Vec<String>, String> {
    Ok(run_ok(dir, &["status", "--porcelain"])?.lines().map(str::to_string).collect())
}

/// Discard every change in the worktree and untracked files (not ignored ones).
pub fn reset_clean(dir: &Path) -> Result<(), String> {
    run_ok(dir, &["reset", "--hard", "-q"])?;
    run_ok(dir, &["clean", "-fdq"]).map(|_| ())
}

/// `git add -A`, then commit as koma when something is staged.
/// `Ok(None)` when there was nothing to commit. User hooks run.
pub fn commit_all(dir: &Path, message: &str) -> Result<Option<String>, String> {
    run_ok(dir, &["add", "-A"])?;
    if exec(&["diff", "--cached", "--quiet"], dir, OP_TIMEOUT_MS)?.ok() {
        return Ok(None);
    }
    run_as_koma(dir, &["commit", "-q", "-m", message])?;
    Ok(rev_parse(dir, "HEAD"))
}

/// Run `git args` as koma and keep the exit status: the caller reads a failure (a merge that
/// conflicts) instead of getting an error string.
pub fn exec_as_koma(dir: &Path, args: &[&str]) -> Result<Captured, String> {
    let mut all: Vec<&str> = IDENTITY.to_vec();
    all.extend_from_slice(args);
    exec(&all, dir, OP_TIMEOUT_MS)
}

/// Whether a merge is half done here (`MERGE_HEAD` exists).
pub fn has_merge_head(dir: &Path) -> bool {
    exec(&["rev-parse", "-q", "--verify", "MERGE_HEAD"], dir, READ_TIMEOUT_MS).is_ok_and(|o| o.ok())
}

/// The paths a merge left unmerged (conflicted).
pub fn unmerged_files(dir: &Path) -> Vec<String> {
    run_ok(dir, &["diff", "--name-only", "--diff-filter=U"]).map(|t| t.lines().map(str::to_string).filter(|l| !l.is_empty()).collect()).unwrap_or_default()
}

/// Folders a test run fills and a clean must not wipe: rebuilding them would make every test
/// lease start cold.
pub const CACHE_DIRS: [&str; 6] = ["target", "node_modules", ".venv", "__pycache__", ".pytest_cache", ".cache"];

/// `reset --hard` and `clean -fdx`, keeping the [`CACHE_DIRS`]. Ignored files go too, so a
/// candidate never inherits another task's build leftovers.
pub fn reset_clean_keep_caches(dir: &Path) -> Result<(), String> {
    run_ok(dir, &["reset", "--hard", "-q"])?;
    let mut args: Vec<String> = vec!["clean".into(), "-fdxq".into()];
    for d in CACHE_DIRS {
        args.push("-e".into());
        args.push(d.into());
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_ok(dir, &refs).map(|_| ())
}

/// Changed and untracked files (every file inside an untracked folder, not the folder), as paths
/// relative to the worktree. A deletion is listed with its status letter `D`.
pub fn status_files(dir: &Path) -> Result<Vec<(String, String)>, String> {
    let text = run_ok(dir, &["status", "--porcelain=v1", "-z", "-uall"])?;
    let mut out = Vec::new();
    let mut parts = text.split('\0').filter(|p| !p.is_empty());
    while let Some(entry) = parts.next() {
        if entry.len() < 4 {
            continue;
        }
        let (code, path) = entry.split_at(2);
        let code = code.trim().to_string();
        // A rename or copy carries its source as the next entry.
        if code.starts_with('R') || code.starts_with('C') {
            let _ = parts.next();
        }
        out.push((code, path.trim_start().to_string()));
    }
    Ok(out)
}

/// `git checkout --detach <rev>`.
pub fn checkout_detach(dir: &Path, rev: &str) -> Result<(), String> {
    run_ok(dir, &["checkout", "-q", "--detach", rev]).map(|_| ())
}

/// The body of the commit `rev` names.
pub fn commit_message(dir: &Path, rev: &str) -> Option<String> {
    query(dir, &["log", "-1", "--format=%B", rev])
}

/// Added and deleted lines and the files changed in `from..to`. Binary files count as 0/0.
pub fn numstat(dir: &Path, from: &str, to: &str) -> Result<(i64, i64, Vec<String>), String> {
    let text = run_ok(dir, &["diff", "--numstat", "--no-renames", &format!("{from}..{to}")])?;
    let (mut adds, mut dels, mut files) = (0i64, 0i64, Vec::new());
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let (a, d, f) = (parts.next().unwrap_or("-"), parts.next().unwrap_or("-"), parts.next().unwrap_or(""));
        adds += a.parse::<i64>().unwrap_or(0);
        dels += d.parse::<i64>().unwrap_or(0);
        if !f.is_empty() {
            files.push(f.to_string());
        }
    }
    Ok((adds, dels, files))
}

/// The unified diff of `from..to`.
pub fn diff(dir: &Path, from: &str, to: &str) -> Result<String, String> {
    run_ok(dir, &["diff", "--no-renames", &format!("{from}..{to}")])
}

/// Whether `ancestor` is an ancestor of (or equal to) `descendant`.
pub fn is_ancestor(dir: &Path, ancestor: &str, descendant: &str) -> bool {
    exec(&["merge-base", "--is-ancestor", ancestor, descendant], dir, READ_TIMEOUT_MS).is_ok_and(|o| o.ok())
}

/// The full ref `name` points at, or `None`.
pub fn ref_exists(dir: &Path, refname: &str) -> bool {
    exec(&["show-ref", "--verify", "--quiet", refname], dir, READ_TIMEOUT_MS).is_ok_and(|o| o.ok())
}

/// The branches (full refs) under `prefix`, for the wipe and the tests.
pub fn refs_under(dir: &Path, prefix: &str) -> Vec<String> {
    query(dir, &["for-each-ref", "--format=%(refname)", prefix])
        .map(|t| t.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "gitx_test.rs"]
mod tests;
