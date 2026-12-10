//! `task_retry`: the chief sends a stuck task on, within a small allowance.
//!
//! Two modes. `retest` keeps the task's branch and its head and sends it back to the test gate: for
//! when the cause was the test setup, not the code. `redo` throws the branch away and queues the task
//! again as new, the same as the user's retry. Each task may be retried twice by the chief; after
//! that the chief tells the user. A task the user holds is never touched.
//!
//! Everything runs in the caller's transaction, so a retry either happened whole or not at all.

use rusqlite::Connection;
use serde_json::{json, Value};

use super::chief_view::chief_retries;
use super::store::{self, phase, Task};
use super::user::{self, Closed, CHIEF_RETRIES, NOTE_MAX};
use super::{task_of_key, R};
use crate::room::git::journal;
use crate::room::work::{store as work_store, Effect};

/// How many times the chief may retry one task.
pub const CAP: usize = 2;

/// What a retry did: the answer for the chief, the lanes to stop, and the lines for the room.
#[derive(Debug, Default)]
pub struct ChiefRetry {
    pub value: Value,
    pub closed: Vec<Closed>,
    pub effects: Vec<Effect>,
}

/// The journal rows a `retest` sets aside: the candidate builds, test runs and tester commits.
const RETEST_OPS: [&str; 3] = ["cand", "tests", "tcommit"];

fn refuse(text: impl Into<String>) -> R<ChiefRetry> {
    Err(text.into())
}

/// Run the chief's `task_retry {id, mode, note}`.
pub fn task_retry(conn: &Connection, args: &Value) -> R<ChiefRetry> {
    let text = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let (id, mode) = (text("id"), text("mode"));
    let note: String = text("note").chars().take(NOTE_MAX).collect();
    if !matches!(mode.as_str(), "retest" | "redo") {
        return refuse("mode is retest (back to the test gate, branch kept) or redo (throw the branch away and start the task again).");
    }
    let Some(t) = store::task(conn, &id)? else { return refuse(format!("There is no task {id}.")) };
    if user::Holds::load(conn)?.has(&t.id) {
        return refuse(format!("The user is holding {}: leave it until they resume it.", t.id));
    }
    let used = chief_retries(conn, &t.id);
    if used >= CAP {
        return refuse(format!(
            "You already retried {} {CAP} times. Tell the user with message_user what is wrong and what you suggest: they can retry or drop it from /tasks.",
            t.id
        ));
    }
    if user::open_ops(conn, &t.id) > 0 {
        return refuse(format!("{} has a git operation in flight. End your turn and try again when you are woken.", t.id));
    }
    let closed = if mode == "retest" { retest(conn, &t)? } else { redo(conn, &t, &note)? };
    // The count is set after the retry: a redo clears the task's old bookkeeping, this key included.
    store::meta_set(conn, &format!("{CHIEF_RETRIES}{}", t.id), &(used + 1).to_string())?;
    let left = CAP - (used + 1);
    let seen = if mode == "retest" { "is back at the test gate with its branch kept" } else { "is back in the queue as new, on another coder if there is one" };
    Ok(ChiefRetry {
        value: json!({
            "ok": true, "task": t.id, "mode": mode, "retries_left": left,
            "note": format!("{} {seen}. End your turn: you are woken if it blocks again.{}", t.id, if left == 0 { " This was its last chief retry." } else { "" }),
        }),
        closed,
        effects: vec![Effect::note(&t.work_id, format!("ultra-note:chief-retry:{}:{}", t.id, used + 1), format!("chief sent {} on again ({mode})", t.id))],
    })
}

fn redo(conn: &Connection, t: &Task, note: &str) -> R<Vec<Closed>> {
    let note = if note.is_empty() { String::new() } else { format!("from the chief: {note}") };
    let out = user::retry_task(conn, &t.id, &note)?;
    if !out.result.ok {
        return Err(out.result.message);
    }
    Ok(out.closed)
}

/// The task keeps its branch and its head; the gate starts over for it, with no old run, tester verdict
/// or merge-queue entry standing in the way.
fn retest(conn: &Connection, t: &Task) -> R<Vec<Closed>> {
    if t.phase != phase::BLOCKED || t.head_commit.is_none() || t.owner.is_none() {
        return Err(format!(
            "retest needs a blocked task that has committed work ({} is {}{}). Use redo for a task that never got that far.",
            t.id,
            t.phase,
            if t.head_commit.is_none() { ", with no commit" } else { "" }
        ));
    }
    let cause = store::block_cause(conn, &t.id);
    // The current round's review votes are for this head, none rejecting, at least one approving.
    let votes = store::votes(conn, &t.id, t.review_round)?;
    let at_head = format!("@{}", t.head12());
    let approved = !t.head12().is_empty() && votes.iter().all(|v| v.1 != "reject") && votes.iter().any(|v| v.1 == "approve" && v.2.ends_with(&at_head));
    if !(matches!(cause.as_str(), "tests" | "setup") && approved) {
        return Err(format!(
            "retest is only for a task blocked by the tests or the test setup whose head was approved in review ({} was blocked by: {cause}{}). Use redo for it.",
            t.id,
            if approved { "" } else { "; no approved review of its head" }
        ));
    }
    // The tag counts every retest of the task, whatever a retry since did to the chief's own count.
    let seq_key = format!("chief_retest_seq:{}", t.id);
    let seq = store::meta_get(conn, &seq_key).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0) + 1;
    store::meta_set(conn, &seq_key, &seq.to_string())?;
    let tag = format!("c{seq}~");
    for row in journal::all(conn) {
        let mut parts = row.op.op_id.split(':');
        let ours = matches!((parts.next(), parts.next()), (Some(kind), Some(task)) if RETEST_OPS.contains(&kind) && task == t.id);
        if ours {
            conn.execute("UPDATE ultra_git_ops SET op_id = ?2 WHERE op_id = ?1", rusqlite::params![row.op.op_id, format!("{tag}{}", row.op.op_id)]).map_err(|e| e.to_string())?;
        }
    }
    if let Some(work) = work_store::work_by_id(conn, &t.work_id)? {
        for a in work.assignments.iter().filter(|a| a.dispatch_key.starts_with("ultra:test:") && task_of_key(&a.dispatch_key).is_some_and(|(_, task)| task == t.id)) {
            conn.execute("UPDATE assignments SET dispatch_key = ?2 WHERE id = ?1", rusqlite::params![a.id, format!("{tag}{}", a.dispatch_key)]).map_err(|e| e.to_string())?;
        }
    }
    store::clear_test_votes(conn, &t.id)?;
    store::queue_remove(conn, &t.id)?;
    store::meta_del(conn, &format!("retest:{}", t.id))?;
    store::unblock(conn, &t.id, phase::REVIEW_PASSED)?;
    Ok(Vec::new())
}
