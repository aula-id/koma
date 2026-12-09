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
//! - [`recover`]: settling the write-ahead journal after a crash.
//!
//! Testing the candidate, the merge queue and landing are milestone M12; a task
//! that passes review stops at `review_passed` here and keeps its coder.

pub mod apply;
pub mod entry;
pub mod budget;
pub mod layer;
pub mod legacy;
pub mod migrate;
pub mod plan;
pub mod preset_store;
pub mod proposer;
pub mod recover;
pub mod stepper;
pub mod store;

use std::path::PathBuf;

use rusqlite::Connection;

use crate::room::git::GitEnv;
use crate::room::registry::Registry;
use crate::room::work::model::{Assignment, Work};

#[cfg(test)]
pub(crate) mod fixtures;
#[cfg(test)]
mod budget_tests;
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
pub const META_REPO: &str = "repo";
pub const META_ROOM8: &str = "room8";
pub const META_WORKTREES: &str = "worktrees_dir";
pub const META_BASE_BRANCH: &str = "base_branch";
pub const META_BASE_COMMIT: &str = "base_commit";
pub const META_INTEGRATION: &str = "integration_branch";
pub const META_TEST_COMMAND: &str = "test_command";

/// Record where the room works. Idempotent; written when the room opens.
pub fn write_env(conn: &Connection, env: &GitEnv) -> R<()> {
    store::meta_set(conn, META_REPO, &env.repo.to_string_lossy())?;
    store::meta_set(conn, META_ROOM8, &env.room8)?;
    store::meta_set(conn, META_WORKTREES, &env.worktrees_dir.to_string_lossy())
}

/// Where the room works, read from the connection.
pub fn env_of(conn: &Connection) -> Option<GitEnv> {
    Some(GitEnv {
        repo: PathBuf::from(store::meta_get(conn, META_REPO)?),
        room8: store::meta_get(conn, META_ROOM8)?,
        worktrees_dir: PathBuf::from(store::meta_get(conn, META_WORKTREES)?),
    })
}

/// How the plan, review and fan-out are tuned, from the manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cfg {
    pub require_owned_paths: bool,
    pub disjoint: Disjoint,
    pub quorum: usize,
    pub max_review_rounds: u32,
    pub max_parallel_code: usize,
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
    let Some(env) = env_of(conn) else { return LaneRoot::Primary };
    let Ok(Some(work)) = crate::room::work::store::active_work(conn) else { return LaneRoot::Primary };
    let Some(a) = work.assignments.iter().rev().find(|a| a.avatar == avatar && a.status.is_pending()) else { return LaneRoot::Primary };
    let wt = |owner: &str| -> LaneRoot {
        match env.worktree_path(&env.lane_worktree_name(&registry.alias_of(owner))) {
            Ok(p) if p.is_dir() => LaneRoot::Worktree(p),
            _ => LaneRoot::Denied,
        }
    };
    match (a.kind, task_of_key(&a.dispatch_key)) {
        (K::Code, Some(("code", _))) => wt(avatar),
        (K::Review, Some(("review", task))) => match store::task(conn, task) {
            Ok(Some(t)) => t.owner.as_deref().map_or(LaneRoot::Denied, wt),
            _ => LaneRoot::Denied,
        },
        (K::Code | K::Review, _) => LaneRoot::Denied,
        _ => LaneRoot::Primary,
    }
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
