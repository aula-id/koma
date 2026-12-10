//! The global `/ultra` store: the per-preset `models.toml` and `minions.toml` that every ultra
//! room of every project reads (design §4.4-§4.6, §6).
//!
//! - [`preset_store`]: [`preset_store::PresetStore`], the cross-process lock, the revision check and the atomic
//!   write.
//! - [`layer`]: reading the two files into a registry (lenient, last good kept), the Plan rule
//!   and the live [`layer::UserSource`] a room polls.
//! - [`migrate`]: the one-time move of the `<data>/room` template into the security preset.
//!
//! The still-shipping secure room uses none of this: it keeps its session overlay.
//!
//! The ultracode engine (M11) lives in the modules below it.

//! The ultracode swarm engine: a plan of tasks, a coder per task in its own
//! git worktree, an independent review, and the daemon's git doing every write
//! to the repository.
//!
//! The pieces:
//! - [`store`]: the tables in `room.sqlite`;
//! - [`plan`]: `put_plan`, validated and frozen to the target's base;
//! - [`stepper`]: a deterministic pass inside the reconcile transaction that
//!   fans tasks out to idle coders, commits finished work and starts reviews,
//!   emitting Effects only;
//! - [`apply`]: what a finished git op does to its task (`GitDone`);
//! - [`recover`]: settling the write-ahead journal after a crash;
//! - [`gate`]: the test gate (a lease on the one test worktree, the daemon's own test run, the
//!   tester), the serial merge queue, and merge conflicts handed back to the author;
//! - [`land`]: landing the integrated work on the goal's branch.

pub mod apply;
pub mod chief_retry;
pub mod chief_view;
pub mod entry;
pub mod gate;
pub mod goal;
pub mod land;
pub mod budget;
pub mod layer;
pub mod legacy;
pub mod migrate;
pub mod plan;
pub mod progress;
pub mod preset_store;
pub mod proposer;
pub mod recover;
pub mod stepper;
pub mod swarm;
pub mod store;
pub mod testfail;
pub mod user;

use std::path::PathBuf;

use rusqlite::Connection;

use crate::room::git::{GitEnv, RoomGit};
use crate::room::registry::Registry;
use crate::room::work::model::{Assignment, Work};

#[cfg(test)]
pub(crate) mod fixtures;
#[cfg(test)]
mod budget_tests;
#[cfg(test)]
mod store_migrate_tests;
#[cfg(test)]
mod preset_tests;

/// The one canonical refusal for a ClaudeAI (Plan) choice (design §3.6, §3.9).
pub const PLAN_REFUSAL: &str =
    "ClaudeAI (Plan) isn't available in /ultra: it allows 2 sessions per machine, shared with your coding chat, too few for a team.";

/// What the picker says when the chat is on Plan and no other model is configured (§3.9).
pub fn no_default_refusal() -> String {
    format!("Pick a non-Plan model in the chat first (/model). {PLAN_REFUSAL}")
}

pub type R<T> = Result<T, String>;

// ---- meta keys ----
pub const META_ROOM8: &str = "room8";
pub const META_WORKTREES: &str = "worktrees_dir";
/// The workspace folder the room was opened in.
pub const META_ROOT: &str = "root";
/// Counts the goals of the room, from 1.
pub const META_GOAL_SEQ: &str = "goal_seq";

/// Said by `put_plan` and `/land` when the room has no git repository to work in.
pub const NO_REPOS: &str =
    "There is no git repo here yet. Tell the chief what you want to build and it can set one up.";

/// Record where the room works. Idempotent; written when the room opens. The first recorded
/// root, room id and worktrees folder win (rewriting them would orphan this room's worktrees and
/// branches from the wipe). Repos are merged: each is recorded, and a recorded repo that is not in
/// `room` is marked missing. Rows are never deleted, because the wipe needs their paths.
pub fn write_room(conn: &Connection, room: &RoomGit) -> R<()> {
    for (key, value) in [(META_ROOT, room.root.to_string_lossy()), (META_ROOM8, room.room8.as_str().into()), (META_WORKTREES, room.worktrees_dir.to_string_lossy())] {
        if store::meta_get(conn, key).is_none() {
            store::meta_set(conn, key, &value)?;
        }
    }
    if store::meta_get(conn, META_GOAL_SEQ).is_none() {
        store::meta_set(conn, META_GOAL_SEQ, "1")?;
    }
    for row in store::repo_rows(conn)? {
        if !room.repos.contains_key(&row.repo) {
            store::upsert_repo(conn, &row.repo, &row.path, true)?;
        }
    }
    for (id, env) in &room.repos {
        store::upsert_repo(conn, id, &env.repo.to_string_lossy(), false)?;
    }
    Ok(())
}

/// Where the room works, read from the connection: `None` until [`write_room`] recorded it. A room
/// recorded before the per-repo table (or read before its first migration) is its one repo `.`. A repo no
/// longer found (marked missing) is not in it, so it is neither in a scope nor offered; the wipe reads
/// [`room_of_all`].
pub fn room_of(conn: &Connection) -> Option<RoomGit> {
    room_with(conn, false)
}

/// [`room_of`] with the missing repos too: the wipe must still reach their worktrees and branches.
pub fn room_of_all(conn: &Connection) -> Option<RoomGit> {
    room_with(conn, true)
}

fn room_with(conn: &Connection, missing: bool) -> Option<RoomGit> {
    let legacy = store::meta_get(conn, "repo");
    let root = PathBuf::from(store::meta_get(conn, META_ROOT).or_else(|| legacy.clone())?);
    let room8 = store::meta_get(conn, META_ROOM8)?;
    let worktrees_dir = PathBuf::from(store::meta_get(conn, META_WORKTREES)?);
    let mut room = RoomGit::empty(root, room8, worktrees_dir);
    let rows = store::repo_rows(conn).unwrap_or_default();
    if rows.is_empty() {
        if let Some(path) = legacy {
            room = room.with_repo(crate::room::git::DOT, PathBuf::from(path));
        }
    }
    for row in rows.into_iter().filter(|r| missing || !r.missing) {
        room = room.with_repo(&row.repo, PathBuf::from(row.path));
    }
    Some(room)
}

/// The view of one repo of the room.
pub fn env_for(conn: &Connection, repo: &str) -> Option<GitEnv> {
    room_of(conn)?.repos.remove(repo)
}

/// The view of the repo a task lives in.
pub fn task_env(conn: &Connection, task: &store::Task) -> Option<GitEnv> {
    env_for(conn, &task.repo)
}

/// Record a room with the one repo `.` (kept for callers that know only one repo).
pub fn write_env(conn: &Connection, env: &GitEnv) -> R<()> {
    write_room(conn, &RoomGit::single(env.clone()))
}

/// The room's first repo: the one repo of a room opened inside a repo. `None` with no repo.
pub fn env_of(conn: &Connection) -> Option<GitEnv> {
    room_of(conn)?.first().cloned()
}

/// How the plan, review and fan-out are tuned, from the manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cfg {
    pub require_owned_paths: bool,
    pub disjoint: Disjoint,
    pub quorum: usize,
    pub max_review_rounds: u32,
    pub max_parallel_code: usize,
    pub max_conflict_rounds: u32,
    /// The test run's timeout, in seconds.
    pub timeout_s: u64,
    /// A tester's verdict is required besides the daemon's run.
    pub tester_verdict: bool,
    /// A candidate tested on an integration head that has since moved is rebuilt and tested again.
    pub retest_on_move: bool,
    pub final_full_test: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disjoint {
    Off,
    Warn,
    Refuse,
}

pub fn cfg(registry: &Registry) -> Cfg {
    let phases = registry.preset.phases.as_ref();
    let table = |name: &str| phases.and_then(|p| p.get(name));
    let disjoint = match table("plan").and_then(|p| p.get("disjoint")).and_then(|v| v.as_str()) {
        Some("off") => Disjoint::Off,
        Some("refuse") => Disjoint::Refuse,
        _ => Disjoint::Warn,
    };
    Cfg {
        require_owned_paths: table("plan").and_then(|p| p.get("require_owned_paths")).and_then(|v| v.as_bool()).unwrap_or(true),
        disjoint,
        quorum: table("review").and_then(|p| p.get("quorum")).and_then(|v| v.as_integer()).unwrap_or(1).max(1) as usize,
        max_review_rounds: registry.preset.limits.max_review_rounds.unwrap_or(2),
        max_parallel_code: registry.preset.limits.max_parallel_code.unwrap_or(3).max(1) as usize,
        max_conflict_rounds: registry.preset.limits.max_conflict_rounds.unwrap_or(3),
        timeout_s: phases.and_then(|p| p.get("test")).and_then(|p| p.get("timeout_s")).and_then(|v| v.as_integer()).filter(|t| *t > 0).unwrap_or(900) as u64,
        tester_verdict: phases.and_then(|p| p.get("test")).and_then(|p| p.get("tester_verdict")).and_then(|v| v.as_bool()).unwrap_or(true),
        retest_on_move: phases.and_then(|p| p.get("integrate")).and_then(|p| p.get("retest_on_move")).and_then(|v| v.as_bool()).unwrap_or(true),
        final_full_test: phases.and_then(|p| p.get("integrate")).and_then(|p| p.get("final_full_test")).and_then(|v| v.as_bool()).unwrap_or(true),
    }
}

// ---- dispatch keys: every assignment the engine creates names its task ----

pub fn code_key(task: &str, n: usize) -> String {
    format!("ultra:code:{task}:{n}")
}

pub fn review_key(task: &str, round: u32, attempt: usize) -> String {
    format!("ultra:review:{task}:{round}:{attempt}")
}

/// The task a dispatch key belongs to, with its kind (`code` or `review`).
pub fn task_of_key(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix("ultra:")?;
    let (kind, rest) = rest.split_once(':')?;
    let task = rest.split(':').next()?;
    Some((kind, task))
}

/// `key` without the tag a chief retest put in front of it (`c<N>~`), the tag of a row it set aside.
pub fn strip_retest_tag(key: &str) -> &str {
    match key.split_once('~') {
        Some((tag, rest)) if tag.strip_prefix('c').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) => rest,
        _ => key,
    }
}

/// The number of the task's latest code run (0 when it has none).
pub fn latest_code<'a>(work: &'a Work, task: &str) -> Option<(usize, &'a Assignment)> {
    let prefix = format!("ultra:code:{task}:");
    work.assignments
        .iter()
        .filter_map(|a| a.dispatch_key.strip_prefix(&prefix).and_then(|n| n.parse::<usize>().ok()).map(|n| (n, a)))
        .max_by_key(|(n, _)| *n)
}

pub fn reviews_of<'a>(work: &'a Work, task: &str, round: u32) -> Vec<&'a Assignment> {
    let prefix = format!("ultra:review:{task}:{round}:");
    work.assignments.iter().filter(|a| a.dispatch_key.starts_with(&prefix)).collect()
}

/// A tester's run for one task and epoch: review round, conflict round and attempt.
pub fn test_key(task: &str, round: u32, conflict: u32, attempt: usize) -> String {
    format!("ultra:test:{task}:{round}:{conflict}:{attempt}")
}

/// The tester runs of one task in one epoch.
pub fn tests_of<'a>(work: &'a Work, task: &str, round: u32, conflict: u32) -> Vec<&'a Assignment> {
    let prefix = format!("ultra:test:{task}:{round}:{conflict}:");
    work.assignments.iter().filter(|a| a.dispatch_key.starts_with(&prefix)).collect()
}

/// The shelf key a tester writes its report under.
pub fn test_record_key(task: &str, head12: &str) -> String {
    format!("tests/{task}@{head12}")
}

/// The shelf key of a task's frozen diff.
pub fn diff_key(task: &str, head12: &str) -> String {
    format!("notes/ultra/diff/{task}@{head12}")
}

/// The shelf key a reviewer writes its verdict under.
pub fn review_record_key(task: &str, head12: &str) -> String {
    format!("reviews/{task}@{head12}")
}

/// Where a lane's tools are rooted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaneRoot {
    /// The user's workspace (chat lanes, investigation).
    Primary,
    /// A worktree: this lane's own (coder) or the author's (reviewer).
    Worktree(PathBuf),
    /// The lane needs a worktree that is not there: no workspace at all, so bash and files refuse.
    Denied,
}

/// The root of `avatar`'s tools now. Read from the connection on every call.
pub fn lane_root(conn: &Connection, registry: &Registry, avatar: &str) -> LaneRoot {
    use crate::room::types::AssignmentKind as K;
    let Some(room) = room_of(conn) else { return LaneRoot::Primary };
    let Ok(Some(work)) = crate::room::work::store::active_work(conn) else { return LaneRoot::Primary };
    let Some(a) = work.assignments.iter().rev().find(|a| a.avatar == avatar && a.status.is_pending()) else { return LaneRoot::Primary };
    // The lane's worktree in the repo of the task it works on.
    let wt = |owner: &str, repo: &str| -> LaneRoot {
        let Some(env) = room.env(repo) else { return LaneRoot::Denied };
        match env.worktree_path(&env.lane_worktree_name(&registry.alias_of(owner))) {
            Ok(p) if p.is_dir() => LaneRoot::Worktree(p),
            _ => LaneRoot::Denied,
        }
    };
    match (a.kind, task_of_key(&a.dispatch_key)) {
        (K::Code, Some(("code", task))) => wt(avatar, &repo_of_task(conn, task)),
        (K::Review, Some(("review", task))) => match store::task(conn, task) {
            Ok(Some(t)) => t.owner.as_deref().map_or(LaneRoot::Denied, |o| wt(o, &t.repo)),
            _ => LaneRoot::Denied,
        },
        // The tester works in the test worktree of the task's repo, where the candidate is checked out.
        (K::Test, Some(("test", task))) => match room.env(&repo_of_task(conn, task)).map(|env| env.worktree_path(&env.test_worktree_name())) {
            Some(Ok(p)) if p.is_dir() => LaneRoot::Worktree(p),
            _ => LaneRoot::Denied,
        },
        (K::Code | K::Review | K::Test, _) => LaneRoot::Denied,
        _ => LaneRoot::Primary,
    }
}

/// The repo of task `id` (`.` when the task is unknown).
fn repo_of_task(conn: &Connection, id: &str) -> String {
    store::task(conn, id).ok().flatten().map_or_else(|| crate::room::git::DOT.to_string(), |t| t.repo)
}

/// Where a lane's tools are rooted, asked per call: the avatar and the kind of lane.
pub type LaneRootFn = std::sync::Arc<dyn Fn(&str, crate::room::lane::LaneKind) -> LaneRoot + Send + Sync>;

/// Meta rows named `outbox:<shelf key>` hold shelf notes that are written once the transaction that
/// produced them has committed.
pub const OUTBOX: &str = "outbox:";

/// Write the outbox to the shelf and clear it. A note that cannot be written is not retried: the
/// reviewer also has the worktree, and a replay writes it again.
pub fn flush_outbox(store: &crate::room::work::WorkStore, shelf: &crate::room::shelf::Shelf) {
    let pending: Vec<(String, String)> = store
        .with_tx(|conn| {
            let mut stmt = conn.prepare("SELECT key, value FROM ultra_meta WHERE key LIKE 'outbox:%'").map_err(|e| e.to_string())?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(|e| e.to_string())?;
            Ok(rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    for (key, content) in &pending {
        let shelf_key = key.trim_start_matches(OUTBOX);
        let _ = shelf.call("put", &serde_json::json!({ "key": shelf_key, "content": content, "expected_revision": 0 }));
    }
    if !pending.is_empty() {
        let _ = store.with_tx(|conn| {
            for (key, _) in &pending {
                conn.execute("DELETE FROM ultra_meta WHERE key = ?1", [key]).map_err(|e| e.to_string())?;
            }
            Ok(())
        });
    }
}

#[cfg(test)]
pub(crate) mod tests;
