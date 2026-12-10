//! Ending an ultra room for good: the `/clear` wipe (design §3.4, §8.12) and `koma ultra retire`.
//!
//! The wipe is truly destructive (U15): no recovery ref, no backup copy of lane branches,
//! worktrees or the shelf. It has two phases. [`summarize`] reads what would be lost and the room
//! daemon hands out a token ([`TokenBook`], 60 s, single use); [`retire`] then destroys it.
//!
//! The room daemon cannot delete its own session directory (its database handles, its
//! `session.lock` and its socket are open, and on Windows that fails), so the work is split. The
//! room daemon runs steps 1-3 ([`mark_wiping`], then the actor shuts down, then [`destroy_git`]) and
//! replies `WipeDone`. The coding daemon runs [`retire`] (`RetireUltra`), which repeats the
//! idempotent steps and does 4-5: waits for the lock owner to exit, deletes the directory, and
//! clears `wiping` from `<parent>/ultra.toml` **last**. `koma ultra retire` and SDK `room.retire`
//! call the same [`retire`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::room::ultra::entry;
use crate::room::ultra::store as ustore;

/// How long a wipe token lives.
pub const TOKEN_TTL: Duration = Duration::from_secs(60);
/// How long the driver waits for the room's `session.lock` owner to exit.
pub const EXIT_WAIT: Duration = Duration::from_secs(10);

/// One worktree with changes that are not on the target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LostWorktree {
    pub lane: String,
    pub branch: String,
    pub adds: i64,
    pub dels: i64,
    pub files: i64,
}

/// What a wipe would delete, for the confirm.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WipeSummary {
    pub lanes_running: usize,
    pub tasks_unmerged: usize,
    pub files_changed: i64,
    pub integration_ahead: i64,
    pub shelf_items: usize,
    pub lanes: usize,
    #[serde(default)]
    pub worktrees: Vec<LostWorktree>,
}

impl WipeSummary {
    /// True when the room holds nothing: the confirm says "nothing is lost".
    pub fn is_empty(&self) -> bool {
        self.shelf_items == 0 && self.tasks_unmerged == 0 && self.lanes_running == 0 && self.worktrees.is_empty() && self.lanes == 0
    }
}

/// Read what a wipe of the room in `db` would delete. A missing database is an empty room.
pub fn summarize(db: &Path) -> WipeSummary {
    let mut out = WipeSummary::default();
    let Ok(conn) = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return out };
    let _ = conn.busy_timeout(Duration::from_secs(2));
    let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0) };
    out.shelf_items = count("SELECT COUNT(*) FROM shelf_items").max(0) as usize;
    out.lanes = count("SELECT COUNT(DISTINCT avatar) FROM assignments").max(0) as usize;
    out.lanes_running = count("SELECT COUNT(DISTINCT avatar) FROM assignments WHERE status IN ('pending','running','assigned','working')").max(0) as usize;
    if let Ok(tasks) = ustore::all_tasks(&conn) {
        for t in tasks.iter().filter(|t| !matches!(t.phase.as_str(), ustore::phase::INTEGRATED | ustore::phase::DROPPED)) {
            out.tasks_unmerged += 1;
            out.files_changed += t.files;
            if t.adds + t.dels + t.files > 0 {
                out.worktrees.push(LostWorktree {
                    lane: t.owner.clone().unwrap_or_default(),
                    branch: t.branch.clone().unwrap_or_default(),
                    adds: t.adds,
                    dels: t.dels,
                    files: t.files,
                });
            }
        }
    }
    for row in ustore::repo_rows(&conn).unwrap_or_default() {
        let Some(env) = crate::room::ultra::env_for(&conn, &row.repo) else { continue };
        let integration = env.integration_branch();
        if let Some(base) = row.base_commit.as_deref() {
            out.integration_ahead += crate::gitx::numstat(&env.repo, base, &format!("refs/heads/{integration}")).map(|(_, _, files)| files.len() as i64).unwrap_or(0);
        }
    }
    out
}

/// Single-use wipe tokens, kept in the room daemon's memory.
#[derive(Debug, Default)]
pub struct TokenBook {
    live: Mutex<HashMap<String, Instant>>,
}

impl TokenBook {
    pub fn mint(&self) -> String {
        let token = format!("w{:x}-{:x}", std::process::id(), nanos());
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        live.retain(|_, at| at.elapsed() < TOKEN_TTL);
        live.insert(token.clone(), Instant::now());
        token
    }

    /// Spend `token`: true once, within [`TOKEN_TTL`] of minting.
    pub fn redeem(&self, token: &str) -> bool {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        live.remove(token).is_some_and(|at| at.elapsed() < TOKEN_TTL)
    }

    #[cfg(test)]
    pub fn age(&self, token: &str, by: Duration) {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = live.get_mut(token) {
            *at -= by;
        }
    }
}

fn nanos() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

/// Step 1: note in the parent's `ultra.toml` that `room` is being wiped, and what comes next.
pub fn mark_wiping(parent_dir: &Path, preset: &str, room: &str, next: Option<&str>) -> Result<(), String> {
    entry::set_wiping(parent_dir, preset, room, next)
}

/// Step 3 (ultracode): under the repo lock, `git worktree remove --force` on every
/// `ultra-<room8>-*` worktree, `git branch -D ultra/<room8>/*` and `git worktree prune`. Unmerged
/// changes are destroyed; nothing is kept. A room without a git environment has nothing to do.
pub fn destroy_git(db: &Path) -> Result<usize, String> {
    let Ok(conn) = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return Ok(0) };
    let Some(room) = crate::room::ultra::room_of_all(&conn) else { return Ok(0) };
    drop(conn);
    // A test run in flight would hold a test worktree: stop it before anything is removed.
    crate::room::git::testrun::kill_running(&room.worktrees_dir);
    let mut removed = 0;
    // Every repo the room ever recorded, not only the ones in the current scope.
    for env in room.repos.values() {
        removed += destroy_repo(env)?;
    }
    Ok(removed)
}

/// Remove this room's worktrees and `ultra/<room8>/*` branches from one repo, under its lock. Returns the
/// worktrees removed. A repo that is gone from disk has nothing to remove.
pub fn destroy_repo(env: &crate::room::git::GitEnv) -> Result<usize, String> {
    // The room's shared build output goes with it (it can be many GB).
    let target = env.target_dir();
    if target.exists() {
        retry(|| std::fs::remove_dir_all(&target).map_err(|e| format!("deleting {}: {e}", target.display())))?;
    }
    if !crate::gitx::is_repo(&env.repo) {
        return Ok(0);
    }
    let lock = crate::room::git::lock::for_dir(&env.repo).ok_or_else(|| "this folder is not a git repository".to_string())?;
    let _held = lock.acquire(crate::room::git::lock::ROOM_WAIT).map_err(|e| e.to_string())?;
    let mut removed = 0;
    let prefix = env.worktree_prefix();
    let wt_root = env.worktrees_dir.canonicalize().unwrap_or_else(|_| env.worktrees_dir.clone());
    for wt in crate::gitx::worktree_list(&env.repo) {
        let name = wt.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.starts_with(&prefix) && wt.path.canonicalize().unwrap_or_else(|_| wt.path.clone()).starts_with(&wt_root) {
            retry(|| crate::gitx::worktree_remove(&env.repo, &wt.path))?;
            removed += 1;
        }
    }
    // A worktree whose folder is already gone is still registered until the prune.
    let _ = crate::gitx::worktree_prune(&env.repo);
    for full in crate::gitx::refs_under(&env.repo, &format!("refs/heads/{}", env.branch_prefix())) {
        if let Some(name) = full.strip_prefix("refs/heads/") {
            crate::gitx::delete_branch(&env.repo, name)?;
        }
    }
    let _ = crate::gitx::worktree_prune(&env.repo);
    Ok(removed)
}

/// Windows holds handles for a moment after a process dies: try five times with backoff.
fn retry<T>(mut f: impl FnMut() -> Result<T, String>) -> Result<T, String> {
    let mut last = String::new();
    for attempt in 0..5u64 {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => {
                last = e;
                if !cfg!(windows) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200 * (attempt + 1)));
            }
        }
    }
    Err(last)
}

/// Where the pieces of one retire live.
pub struct RetireCtx<'a> {
    pub parent_dir: &'a Path,
    pub room_id: &'a str,
    pub room_dir: &'a Path,
    pub preset: &'a str,
    /// `<data>/run`, where `<room>.sock`, `.pid` and `.start.log` sit.
    pub run_dir: Option<&'a Path>,
    pub exit_wait: Duration,
}

/// What the driver needs from the process: stopping a live room daemon and dropping its registry row.
pub struct RetireHost<'a> {
    pub stop_daemon: &'a dyn Fn(&str),
    pub delete_registry_row: &'a dyn Fn(&str),
}

/// The wipe's steps 1, 3, 4 and 5 for a room whose daemon may or may not still be up. `next` is the
/// preset to switch to (`None` retires without a switch). Idempotent: a crash anywhere leaves
/// `wiping` set, and the next call resumes.
pub fn retire(ctx: &RetireCtx<'_>, host: &RetireHost<'_>, next: Option<&str>) -> Result<(), String> {
    if let Some(next) = next {
        if !entry::is_preset(next) {
            return Err(format!("unknown preset '{next}'"));
        }
    }
    mark_wiping(ctx.parent_dir, ctx.preset, ctx.room_id, next)?;
    (host.stop_daemon)(ctx.room_id);
    wait_lock_free(ctx.room_dir, ctx.exit_wait)?;
    destroy_git(&crate::room::room_db_path(ctx.room_dir))?;
    delete_dir(ctx.room_dir)?;
    (host.delete_registry_row)(ctx.room_id);
    if let Some(run) = ctx.run_dir {
        remove_run_files(run, ctx.room_id);
    }
    let new = next.map(|p| {
        let parent = ctx.parent_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        (p.to_string(), crate::room::ultra_room_id(&parent, p))
    });
    entry::clear_wiping(ctx.parent_dir, new.as_ref().map(|(p, r)| (p.as_str(), r.as_str())))
}

fn wait_lock_free(room_dir: &Path, wait: Duration) -> Result<(), String> {
    let started = Instant::now();
    while crate::model::session_lock::owner_alive(room_dir) {
        if started.elapsed() >= wait {
            return Err("The room is still shutting down. Try again in a moment.".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn delete_dir(dir: &Path) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    retry(|| std::fs::remove_dir_all(dir).map_err(|e| format!("deleting {}: {e}", dir.display())))
}

fn remove_run_files(run: &Path, room: &str) {
    for ext in ["sock", "pid", "start.log"] {
        let _ = std::fs::remove_file(run.join(format!("{room}.{ext}")));
    }
}

/// The parent session directory of a coding chat: `<bucket>/<parent>`, found through the registry.
pub fn parent_dir_of(parent: &str) -> Result<(PathBuf, String), String> {
    let row = crate::model::session_registry::get(parent).map_err(|e| e.to_string())?.ok_or_else(|| format!("no coding session {parent}"))?;
    let dir = crate::model::store::session_dir(&row.pwd_hash, parent).map_err(|e| e.to_string())?;
    Ok((dir, row.pwd_hash))
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;
