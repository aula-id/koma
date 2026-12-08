//! What a finished git op does to its task: the other half of the write-ahead
//! journal. The actor runs the op off the transaction and posts the result
//! back; [`git_done`] settles the journal row and advances the task in one
//! transaction, so a crash leaves an `intent` that [`super::recover`] settles
//! or a finished op with its task moved on, never half of each.

use rusqlite::Connection;
use serde_json::Value;

use super::stepper::{code_prompt, new_assignment, start};
use super::store::{self, phase};
use super::{code_key, latest_code, R};
use crate::room::git::{journal, ops, GitKind};
use crate::room::registry::Registry;
use crate::room::shelf::Shelf;
use crate::room::types::AssignmentKind;
use crate::room::work::store as work_store;
use crate::room::work::{Audience, Effect};

/// How many times a lane may fail to prepare, or to commit, before the task blocks.
const PREPARE_TRIES: usize = 2;
const COMMIT_TRIES: usize = 3;

fn flag(avatar: &str, note: String) -> Effect {
    Effect::Flag { avatar: avatar.to_string(), severity: "warn".to_string(), note }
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
    match (row.op.kind, result) {
        (GitKind::PrepareLane, Ok(v)) => prepared(conn, registry, &task_id, v),
        (GitKind::PrepareLane, Err(e)) => {
            let failed = journal::count(conn, &format!("prepare:{task_id}:"), journal::FAILED);
            let owner = row.op.arg("avatar").to_string();
            if failed >= PREPARE_TRIES {
                let why = format!("the worktree for task {task_id} could not be prepared: {e}");
                store::block(conn, &task_id, &why)?;
                Ok(vec![flag(&owner, why)])
            } else {
                store::release(conn, &task_id)?;
                Ok(Vec::new())
            }
        }
        (GitKind::CommitLane, Ok(v)) => committed(conn, shelf, &task_id, v),
        (GitKind::CommitLane, Err(e)) => commit_failed(conn, registry, &task_id, e),
        (GitKind::CreateBranch, Err(e)) => Ok(vec![flag("chief", format!("the integration branch could not be created: {e}"))]),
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
    Ok(start(registry, &work, a))
}

fn committed(conn: &Connection, _shelf: &Shelf, task_id: &str, v: &Value) -> R<Vec<Effect>> {
    let Some(t) = store::task(conn, task_id)? else { return Ok(Vec::new()) };
    let head = v.get("head").and_then(Value::as_str).unwrap_or_default();
    let int = |k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
    store::set_committed(conn, task_id, head, int("adds"), int("dels"), int("files"))?;
    let head12: String = head.chars().take(12).collect();
    // The reviewer reads the frozen diff from the shelf. A failed note is not fatal: the reviewer has the worktree.
    let diff = v.get("diff").and_then(Value::as_str).unwrap_or("");
    let note = ops::diff_note(diff, &t.owned_paths);
    // The shelf is another connection on this file, so the note waits in the outbox until the
    // transaction has committed (`flush_outbox`).
    store::meta_set(conn, &format!("{}{}", super::OUTBOX, super::diff_key(task_id, &head12)), &note)?;
    // Edits outside the owned paths are an automatic reject, decided by the daemon.
    let outside: Vec<&str> = v.get("outside").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if !outside.is_empty() {
        let finding = format!("edits outside owned_paths ({}): {}. Revert them; ask the Chief if another task should own that file.", t.owned_paths.join(", "), outside.join(", "));
        store::put_vote(conn, task_id, t.review_round, "daemon", "reject", &format!("auto:{finding}"))?;
    }
    Ok(Vec::new())
}

fn commit_failed(conn: &Connection, registry: &Registry, task_id: &str, error: &str) -> R<Vec<Effect>> {
    let Some(t) = store::task(conn, task_id)? else { return Ok(Vec::new()) };
    let owner = t.owner.clone().unwrap_or_default();
    let failed = journal::count(conn, &format!("commit:{task_id}:"), journal::FAILED);
    if failed >= COMMIT_TRIES {
        let why = format!("the commit of task {task_id} failed {failed} times: {error}");
        store::block(conn, task_id, &why)?;
        return Ok(vec![flag(&owner, why)]);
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
