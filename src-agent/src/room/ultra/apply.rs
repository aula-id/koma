//! What a finished git op does to its task: the other half of the write-ahead
//! journal. The actor runs the op off the transaction and posts the result
//! back; [`git_done`] settles the journal row and advances the task in one
//! transaction, so a crash leaves an `intent` that [`super::recover`] settles
//! or a finished op with its task moved on, never half of each.

use rusqlite::Connection;
use serde_json::Value;

use super::stepper::{code_prompt, new_assignment, repo_tag, start, task_note};
use super::{env_for, gate, task_env};
use super::store::{self, phase};
use super::{code_key, latest_code, R};
use crate::room::git::{journal, ops, GitKind};
use crate::room::registry::Registry;
use crate::room::shelf::Shelf;
use crate::room::types::AssignmentKind;
use crate::room::work::store as work_store;
use crate::room::git::GitOp;
use crate::room::work::{Audience, Effect};

/// How many times a lane may fail to prepare, or to commit, before the task blocks.
const PREPARE_TRIES: usize = 2;
const COMMIT_TRIES: usize = 3;

fn flag(avatar: &str, note: String) -> Effect {
    Effect::Flag { avatar: avatar.to_string(), severity: "warn".to_string(), note }
}

/// A block flag: it rides in the turn the blocked task wakes the chief for, and starts none itself.
fn block_flag(avatar: &str, note: String) -> Effect {
    Effect::Flag { avatar: avatar.to_string(), severity: super::stepper::BLOCK_FLAG.to_string(), note }
}

/// Settle `op_id` with `result` and move its task on. A row that is not an `intent` (already
/// settled) does nothing, so a replayed result is harmless.
pub fn git_done(conn: &Connection, shelf: &Shelf, registry: &Registry, op_id: &str, result: &Result<Value, String>) -> R<Vec<Effect>> {
    let Some(row) = journal::get(conn, op_id)? else { return Ok(Vec::new()) };
    if row.state != journal::INTENT {
        return Ok(Vec::new());
    }
    let (state, text) = match result {
        Ok(v) => (journal::DONE, v.to_string()),
        Err(e) => (journal::FAILED, e.clone()),
    };
    journal::settle(conn, op_id, state, &text)?;
    let task_id = row.op.arg("task").to_string();
    // The user's cleanup of a dropped or retried task.
    if row.op.kind == GitKind::ReleaseLane && row.op.op_id.starts_with("drop:") {
        return match result {
            Ok(_) => {
                store::meta_del(conn, &format!("{}{task_id}", super::user::CLEANUP))?;
                Ok(Vec::new())
            }
            Err(e) if journal::count(conn, &format!("drop:{task_id}:"), journal::FAILED) >= 3 => {
                Ok(vec![flag("chief", format!("the worktree or branch of task {task_id} could not be freed after it was dropped: {e}"))])
            }
            Err(_) => Ok(Vec::new()),
        };
    }
    // An op still in flight when the user dropped its task settles and does nothing more.
    let task_bound = matches!(
        row.op.kind,
        GitKind::PrepareLane | GitKind::CommitLane | GitKind::BuildCandidate | GitKind::RunTests | GitKind::FastForward | GitKind::StartConflict | GitKind::CommitConflict
    );
    if task_bound && store::task(conn, &task_id)?.is_some_and(|t| t.phase == phase::DROPPED) {
        return Ok(Vec::new());
    }
    match (row.op.kind, result) {
        (GitKind::PrepareLane, Ok(v)) => prepared(conn, registry, &task_id, v),
        (GitKind::PrepareLane, Err(e)) => {
            let failed = journal::count(conn, &format!("prepare:{task_id}:"), journal::FAILED);
            let owner = row.op.arg("avatar").to_string();
            if failed >= PREPARE_TRIES {
                let why = format!("the worktree for task {task_id} could not be prepared: {e}");
                store::block(conn, &task_id, &why)?;
                Ok(vec![block_flag(&owner, why)])
            } else {
                store::release(conn, &task_id)?;
                Ok(Vec::new())
            }
        }
        // The tester's tests are committed on the gate's schedule; the stepper retries a failure.
        (GitKind::CommitLane, Ok(v)) if !row.op.arg("by").is_empty() => gate::tests_committed(conn, &task_id, v),
        (GitKind::CommitLane, Err(_)) if !row.op.arg("by").is_empty() => Ok(Vec::new()),
        (GitKind::CommitLane, Ok(v)) => committed(conn, shelf, &task_id, v),
        (GitKind::CommitLane, Err(e)) => commit_failed(conn, registry, &task_id, e, "commit"),
        (GitKind::CreateBranch, Ok(v)) => {
            let repo = row.op.repo();
            if row.op.arg("name") == env_for(conn, repo).map(|e| e.integration_branch()).unwrap_or_default() {
                let head = v.get("head").and_then(Value::as_str).unwrap_or_default();
                if !head.is_empty() {
                    store::repo_set(conn, repo, store::RepoCol::IntHead, head)?;
                }
            }
            Ok(Vec::new())
        }
        (GitKind::CreateBranch, Err(e)) => Ok(vec![flag("chief", format!("the integration branch could not be created: {e}"))]),
        (GitKind::RunTests, Ok(v)) if row.op.op_id.starts_with(gate::BASELINE) => Ok(gate::baseline_done(v)),
        (GitKind::RunTests, Ok(v)) => {
            // The run's output is kept on the shelf, written once this transaction has committed.
            let (key, body) = gate::run_note(&task_id, v);
            store::meta_set(conn, &format!("{}{}", super::OUTBOX, key), &body)?;
            Ok(Vec::new())
        }
        (GitKind::FastForward, Ok(v)) => integrated(conn, registry, &task_id, v),
        (GitKind::FastForward, Err(e)) => ff_failed(conn, &task_id, e),
        (GitKind::StartConflict, Ok(v)) => gate::conflict_started(conn, registry, &task_id, v),
        (GitKind::CommitConflict, Ok(v)) => gate::conflict_committed(conn, &task_id, v),
        (GitKind::CommitConflict, Err(e)) => commit_failed(conn, registry, &task_id, e, "cresolve"),
        (GitKind::Land, result) => super::land::land_done(conn, row.op.repo(), result),
        (GitKind::LandAll, result) => super::land::land_all_done(conn, result),
        // The next goal's cleanup: the actor reads the journal and runs the reset when every repo is done.
        (GitKind::CleanupGoal, _) => Ok(Vec::new()),
        _ => Ok(Vec::new()),
    }
}

fn prepared(conn: &Connection, registry: &Registry, task_id: &str, v: &Value) -> R<Vec<Effect>> {
    let Some(t) = store::task(conn, task_id)? else { return Ok(Vec::new()) };
    // Dropped or released while the worktree was being made: nothing starts.
    let Some(owner) = t.owner.clone().filter(|_| t.phase == phase::QUEUED) else { return Ok(Vec::new()) };
    let base = v.get("base").and_then(Value::as_str).unwrap_or_default();
    store::set_prepared(conn, task_id, base)?;
    let Some(work) = work_store::work_by_id(conn, &t.work_id)? else { return Ok(Vec::new()) };
    let n = latest_code(&work, task_id).map_or(0, |(n, _)| n) + 1;
    let branch = t.branch.clone().unwrap_or_default();
    let a = new_assignment(conn, &work, &owner, AssignmentKind::Code, &code_key(task_id, n), code_prompt(&t, &branch))?;
    let mut fx = start(registry, &work, a);
    if n == 1 {
        fx.push(task_note(&t, "started", "1", format!("{} started {}{}", registry.display_of(&owner), t.id, repo_tag(conn, &t))));
    }
    Ok(fx)
}

fn committed(conn: &Connection, _shelf: &Shelf, task_id: &str, v: &Value) -> R<Vec<Effect>> {
    let Some(t) = store::task(conn, task_id)? else { return Ok(Vec::new()) };
    let head = v.get("head").and_then(Value::as_str).unwrap_or_default();
    let int = |k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
    store::set_committed(conn, task_id, head, int("adds"), int("dels"), int("files"))?;
    let head12: String = head.chars().take(12).collect();
    // The reviewer reads the frozen diff from the shelf. A failed note is not fatal: the reviewer has the worktree.
    let diff = v.get("diff").and_then(Value::as_str).unwrap_or("");
    let note = ops::diff_note(diff, &t.local_paths());
    // The shelf is another connection on this file, so the note waits in the outbox until the
    // transaction has committed (`flush_outbox`).
    store::meta_set(conn, &format!("{}{}", super::OUTBOX, super::diff_key(task_id, &head12)), &note)?;
    // Edits outside the owned paths are an automatic reject, decided by the daemon.
    let outside: Vec<&str> = v.get("outside").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if !outside.is_empty() {
        let finding = format!("edits outside owned_paths ({}): {}. Revert them; ask the Chief if another task should own that file.", t.local_paths().join(", "), outside.join(", "));
        store::put_vote(conn, task_id, t.review_round, "daemon", "reject", &format!("auto:{finding}"))?;
    }
    let restored: Vec<&str> = v.get("restored").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let tail = if restored.is_empty() { String::new() } else { format!(" (lockfile changes outside the task put back: {})", restored.join(", ")) };
    Ok(vec![task_note(&t, "committed", &head12, format!("{task_id} committed, now in review{tail}"))])
}

fn commit_failed(conn: &Connection, registry: &Registry, task_id: &str, error: &str, kind: &str) -> R<Vec<Effect>> {
    let Some(t) = store::task(conn, task_id)? else { return Ok(Vec::new()) };
    let owner = t.owner.clone().unwrap_or_default();
    let failed = journal::count(conn, &format!("{kind}:{task_id}:"), journal::FAILED);
    if failed >= COMMIT_TRIES {
        let why = format!("the commit of task {task_id} failed {failed} times: {error}");
        store::block(conn, task_id, &why)?;
        return Ok(vec![block_flag(&owner, why)]);
    }
    let Some(work) = work_store::work_by_id(conn, &t.work_id)? else { return Ok(Vec::new()) };
    let n = latest_code(&work, task_id).map_or(0, |(n, _)| n) + 1;
    let prompt = format!(
        "Your work on task {task_id} could not be committed: {error}\nFix that in your worktree (a failing commit hook's output is above; a \"nothing changed\" means you have not edited any file yet), then call group_task_complete once.",
    );
    let a = new_assignment(conn, &work, &owner, AssignmentKind::Code, &code_key(task_id, n), prompt)?;
    let mut fx = start(registry, &work, a);
    fx.push(Effect::Visible {
        author: "chief".to_string(),
        text: format!("Commit of task {task_id} refused: {error}"),
        nonce: format!("ultra-commit-failed:{}:{task_id}:{n}", work.id),
        work_id: work.id.clone(),
        audience: Audience::Team,
    });
    Ok(fx)
}

/// The integration ref moved to the task's candidate: the task is integrated, the room's read-only view of the
/// integration branch follows, and the author's lane is freed (its branch is deleted).
fn integrated(conn: &Connection, registry: &Registry, task_id: &str, v: &Value) -> R<Vec<Effect>> {
    let Some(t) = store::task(conn, task_id)? else { return Ok(Vec::new()) };
    let head = v.get("head").and_then(Value::as_str).unwrap_or_default().to_string();
    store::repo_set(conn, &t.repo, store::RepoCol::IntHead, &head)?;
    store::set_phase(conn, task_id, phase::INTEGRATED)?;
    store::queue_remove(conn, task_id)?;
    let Some(env) = task_env(conn, &t) else { return Ok(Vec::new()) };
    let sync = GitOp {
        op_id: format!("sync:{task_id}"),
        kind: GitKind::SyncIntWorktree,
        args: serde_json::json!({ "name": env.int_worktree_name(), "to": head }),
    }
    .in_repo(&t.repo);
    let release = GitOp {
        op_id: format!("release:{task_id}"),
        kind: GitKind::ReleaseLane,
        args: serde_json::json!({
            "task": task_id, "worktree": env.lane_worktree_name(&registry.alias_of(t.owner.as_deref().unwrap_or(""))),
            "branch": t.branch, "to": head,
        }),
    }
    .in_repo(&t.repo);
    let mut fx = Vec::new();
    for op in [sync, release] {
        if journal::insert_intent(conn, &op)? {
            fx.push(Effect::Git(op));
        }
    }
    // The goal's own count: tasks integrated over the tasks that were not dropped.
    let all = store::tasks_of(conn, &t.work_id)?;
    let live = all.iter().filter(|o| o.phase != phase::DROPPED).count();
    let done = all.iter().filter(|o| o.phase == phase::INTEGRATED).count();
    fx.push(task_note(&t, "integrated", "1", format!("{} integrated · {done}/{live}", t.id)));
    if live > 0 && done == live {
        let text = if live == 1 { "The task is integrated. /land when you're ready.".to_string() } else { format!("All {live} tasks integrated. /land when you're ready.") };
        fx.push(Effect::note(&t.work_id, format!("ultra-note:all-integrated:{}:{live}", t.work_id), text));
    }
    Ok(fx)
}

/// The fast-forward was refused (the ref moved under the compare-and-swap): back to the gate for a fresh candidate.
fn ff_failed(conn: &Connection, task_id: &str, error: &str) -> R<Vec<Effect>> {
    let failed = journal::count(conn, &format!("ff:{task_id}:"), journal::FAILED);
    store::queue_remove(conn, task_id)?;
    if failed >= 3 {
        let why = format!("task {task_id} could not be fast-forwarded {failed} times: {error}");
        store::block(conn, task_id, &why)?;
        return Ok(vec![block_flag("chief", why)]);
    }
    store::set_phase(conn, task_id, phase::REVIEW_PASSED)?;
    store::meta_set(conn, &format!("retest:{task_id}"), "1")?;
    Ok(Vec::new())
}
