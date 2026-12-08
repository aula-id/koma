//! Crash recovery: `recover()` runs before the first reconcile tick.
//!
//! 1. Each `intent` row in the journal is resolved idempotently against the
//!    repository: if the op already took effect it is settled `done` (and its
//!    task advanced, exactly as a live result would), otherwise its Effect is
//!    emitted again. A `RunTests` op (M12) always re-runs.
//! 2. `git worktree prune`, then the worktrees are compared with what the tasks
//!    expect: a missing one is recreated from its branch, and an unknown
//!    `ultra-<room8>-*` is reported and never deleted.
//! 3. A `coding` task whose lane is not running resumes through the actor's
//!    resume path (its assignment is still pending), with its worktree intact.

use rusqlite::Connection;

use super::store;
use super::{apply, env_of, R};
use crate::gitx;
use crate::room::git::{journal, ops};
use crate::room::registry::Registry;
use crate::room::shelf::Shelf;
use crate::room::work::{Audience, Effect};

pub fn recover(conn: &Connection, shelf: &Shelf, registry: &Registry) -> R<Vec<Effect>> {
    let Some(env) = env_of(conn) else { return Ok(Vec::new()) };
    let mut fx = Vec::new();
    for row in journal::with_state(conn, journal::INTENT)? {
        match ops::resolve(&env, &row.op) {
            Some(result) => fx.extend(apply::git_done(conn, shelf, registry, &row.op.op_id, &Ok(result))?),
            None => fx.push(Effect::Git(row.op)),
        }
    }
    if !gitx::is_repo(&env.repo) {
        return Ok(fx);
    }
    let _ = gitx::worktree_prune(&env.repo);
    let listed: Vec<String> = gitx::worktree_list(&env.repo)
        .iter()
        .filter_map(|w| w.path.file_name().map(|n| n.to_string_lossy().to_string()))
        .filter(|n| n.starts_with(&env.worktree_prefix()))
        .collect();
    // A task that holds a lane expects that lane's worktree; put it back from the branch.
    for t in store::all_tasks(conn)?.iter().filter(|t| t.holds()) {
        let (Some(owner), Some(branch)) = (t.owner.as_deref(), t.branch.as_deref()) else { continue };
        let name = env.lane_worktree_name(&registry.alias_of(owner));
        let ready = journal::with_prefix(conn, &format!("prepare:{}:", t.id))?.iter().any(|r| r.state == journal::DONE);
        if ready && !listed.contains(&name) {
            let _ = ops::ensure_worktree(&env, &name, branch);
        }
    }
    let mut known: Vec<String> = registry.order.iter().map(|id| env.lane_worktree_name(&registry.alias_of(id))).collect();
    known.push(format!("{}int", env.worktree_prefix()));
    known.push(format!("{}test", env.worktree_prefix()));
    let work_id = crate::room::work::store::active_work(conn)?.map(|w| w.id).unwrap_or_default();
    for name in listed.iter().filter(|n| !known.contains(n)) {
        fx.push(Effect::Visible {
            author: "room".to_string(),
            text: format!("The worktree {name} belongs to this room's namespace but to no lane. It was left alone: remove it yourself if it is stale."),
            nonce: format!("ultra-unknown-worktree:{name}"),
            work_id: work_id.clone(),
            audience: Audience::Team,
        });
    }
    Ok(fx)
}
