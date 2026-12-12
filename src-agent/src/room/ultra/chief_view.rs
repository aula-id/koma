//! What the chief reads of the swarm: each task's state in one short list, one task's whole story on
//! request, and the signals that wake the chief when a task needs it.
//!
//! The assignments in `group_status` carry their whole prompts, which is most of its size; the task
//! list says what matters (phase, round, who, why it is stuck) in a few lines each.

use rusqlite::Connection;
use serde_json::{json, Value};

use super::store::{self, phase, Task};
use super::testfail;
use super::user::{self, Holds};
use super::R;
use crate::room::git::journal;
use crate::room::shelf::Shelf;
use crate::room::transition::TaskSignals;
use crate::room::work::model::Work;

/// An assignment prompt is cut to its first line, at most this long.
const PROMPT_LINE: usize = 200;

/// How many test failures a task has had (reviews are counted apart).
pub fn test_failures(conn: &Connection, task: &str) -> u32 {
    store::meta_get(conn, &format!("tfail:{task}")).and_then(|n| n.parse().ok()).unwrap_or(0)
}

fn count_of(conn: &Connection, key: String) -> usize {
    store::meta_get(conn, &key).and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// How often the chief retried this task.
pub fn chief_retries(conn: &Connection, task: &str) -> usize {
    count_of(conn, format!("{}{task}", user::CHIEF_RETRIES))
}

/// The retry epoch of a task: how many times the user and the chief sent it back. Two blocks of one
/// task have the same epoch only when nothing was retried between them.
pub fn epoch(conn: &Connection, task: &str) -> String {
    format!("{}.{}", count_of(conn, format!("retries:{task}")), chief_retries(conn, task))
}

/// What the tasks add to the chief's wake: each task that is blocked (and not held by the user; a conflict is the
/// author's normal merge flow and wakes nobody) with its retry epoch, and whether work goes on without the chief.
pub fn signals(conn: &Connection, work: &Work) -> R<TaskSignals> {
    let tasks = store::tasks_of(conn, &work.id)?;
    let holds = Holds::load(conn)?;
    let waiting = tasks
        .iter()
        .filter(|t| t.phase == phase::BLOCKED && !holds.has(&t.id))
        .map(|t| (t.id.clone(), t.phase.clone(), epoch(conn, &t.id)))
        .collect();
    let busy = tasks.iter().any(|t| matches!(t.phase.as_str(), phase::TESTING | phase::MERGING)) || journal::open_intents(conn) > 0;
    Ok(TaskSignals { waiting, busy })
}

/// Why a task is where it is, in a few hundred characters: the block reason, or the last failure.
fn why_of(conn: &Connection, t: &Task) -> String {
    let text = match t.phase.as_str() {
        phase::BLOCKED => t.drop_reason.clone().unwrap_or_default(),
        _ => store::meta_get(conn, &format!("fail_note:{}", t.id)).unwrap_or_default(),
    };
    testfail::excerpt(&text)
}

fn summary(conn: &Connection, t: &Task, all: &[Task], holds: &Holds) -> Value {
    let mut out = json!({
        "id": t.id,
        "title": user::short(&t.title, 120),
        "repo": t.repo,
        "phase": t.phase,
        "held": holds.has(&t.id),
        "owner": t.owner,
        "review_round": t.review_round,
        "test_failures": test_failures(conn, &t.id),
        "chief_retries": chief_retries(conn, &t.id),
        "why": why_of(conn, t),
        "depends_on": t.depends_on,
        "dependents": user::dependents_of(all, &t.id),
    });
    // The coder the chief asked for, shown while the task still waits for one.
    if let Some(prefer) = store::meta_get(conn, &format!("{}{}", user::PREFER, t.id)) {
        out["prefer"] = json!(prefer);
        if t.phase == phase::QUEUED && t.owner.is_none() {
            if let Some(n) = store::meta_get(conn, &format!("{}{}", user::PREFER_WAIT, t.id)).and_then(|n| n.parse::<u32>().ok()) {
                out["prefer_waited_rounds"] = json!(n);
            }
        }
    }
    out
}

/// The chief's view for `group_status`: every task of the goal in short, or with `task` one task's
/// whole history (what `/tasks why` shows the user).
pub fn view(conn: &Connection, shelf: &Shelf, task: Option<&str>) -> R<Value> {
    let all = store::all_tasks(conn)?;
    let holds = Holds::load(conn)?;
    if let Some(id) = task.map(str::trim).filter(|t| !t.is_empty()) {
        let Some(t) = all.iter().find(|t| t.id == id) else {
            return Err(format!("There is no task {id}."));
        };
        let why = user::task_why(conn, shelf, id)?;
        return Ok(json!({ "task": summary(conn, t, &all, &holds), "history": why }));
    }
    Ok(json!({ "tasks": all.iter().map(|t| summary(conn, t, &all, &holds)).collect::<Vec<_>>() }))
}

/// Cut every assignment prompt in a serialised work to its first line.
pub fn cut_prompts(work: &mut Value) {
    let Some(list) = work.get_mut("assignments").and_then(Value::as_array_mut) else { return };
    for a in list {
        let first = a.get("prompt").and_then(Value::as_str).map(|p| user::short(p.lines().next().unwrap_or(""), PROMPT_LINE));
        if let (Some(first), Some(slot)) = (first, a.get_mut("prompt")) {
            *slot = Value::String(first);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_are_cut_to_their_first_line() {
        let mut work = json!({ "assignments": [
            { "id": "a1", "prompt": "Task t1: do it\n\nlong spec\nmore", "status": "running" },
            { "id": "a2", "status": "queued" }
        ] });
        cut_prompts(&mut work);
        assert_eq!(work["assignments"][0]["prompt"], "Task t1: do it");
        assert_eq!(work["assignments"][0]["status"], "running");
        assert!(work["assignments"][1].get("prompt").is_none());
        let mut none = json!({ "id": "w" });
        cut_prompts(&mut none);
    }
}
