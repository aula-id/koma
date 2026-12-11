//! What only the user can do to the swarm (`/tasks`): hold and resume, drop, retry, and the two
//! on-demand reads (a task's frozen diff, and why it is where it is).
//!
//! These are user frames. No model tool maps to them: [`crate::room::work::Coordinator::call`] has
//! no arm for them and the roles list none of their names (a test pins both). A user hold is its own
//! reason, kept in `ultra_meta` apart from the budget: `/budget` never clears it and resuming never
//! clears a budget pause.
//!
//! Everything here is one transaction on the connection and returns Effects or plain data; the git
//! work of a drop or a retry (freeing the author's worktree and deleting the task branch) is left as
//! a `cleanup:<task>` row that the stepper turns into a journaled `ReleaseLane` once the author's lane
//! is idle and no op of the task is in flight.

use std::collections::BTreeSet;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use super::store::{self, phase, Task};
use super::{latest_code, task_env, task_of_key, R};
use super::gate::BASELINE;
use crate::room::git::journal;
use crate::room::shelf::Shelf;
use crate::room::types::AssignmentStatus;
use crate::room::work::store as work_store;

/// The most diff text a `TaskDiff` frame carries.
pub const DIFF_CAP: usize = crate::room::git::ops::NOTE_CAP;
/// The most events a `TaskWhy` frame carries.
pub const WHY_CAP: usize = 200;
/// The longest reason or note the room keeps.
pub const NOTE_MAX: usize = 2000;
/// The marker of a user's note in a task's spec.
pub const NOTE_MARK: &str = "\n\n[user note] ";

const HOLD_GOAL: &str = "hold:goal";
/// Meta rows `cleanup:<task>` = the author whose worktree and branch are still to be freed.
pub const CLEANUP: &str = "cleanup:";
/// Meta rows `avoid:<task>` = the coder the task should not go back to when another can take it.
pub const AVOID: &str = "avoid:";
/// Meta rows `prefer:<task>` = the coder the chief would like to take the task (from `put_plan`).
pub const PREFER: &str = "prefer:";
/// Meta rows `prefer_wait:<task>` = how many stepper passes the task has waited for its preferred coder.
pub const PREFER_WAIT: &str = "prefer_wait:";

fn hold_key(task: &str) -> String {
    format!("hold:task:{task}")
}

// ---- holds ----

/// What the user has paused: the whole goal, or single tasks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Holds {
    pub goal: bool,
    pub tasks: BTreeSet<String>,
}

impl Holds {
    pub fn load(conn: &Connection) -> R<Holds> {
        let tasks = store::meta_with_prefix(conn, "hold:task:")?.into_iter().filter_map(|(k, _)| k.strip_prefix("hold:task:").map(str::to_string)).collect();
        Ok(Holds { goal: store::meta_get(conn, HOLD_GOAL).is_some(), tasks })
    }

    /// The task is held, by its own hold or by the goal's.
    pub fn has(&self, task: &str) -> bool {
        self.goal || self.tasks.contains(task)
    }

    pub fn is_empty(&self) -> bool {
        !self.goal && self.tasks.is_empty()
    }
}

/// What a user action did, for the client that asked. Sent as `task_action`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskActionResult {
    /// `hold`, `resume`, `hold_goal`, `resume_goal`, `drop`, `drop_goal` or `retry`.
    pub action: String,
    /// The task, empty for a goal-level action.
    pub task: String,
    pub ok: bool,
    /// The words for the user: what happened, or why not.
    pub message: String,
    /// Tasks that wait on the dropped one: now blocked (drop).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependents: Vec<String>,
    /// Every task a goal drop dropped (drop_goal).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped: Vec<String>,
    /// A retry throws the task's branch away: its commits are lost (retry).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub commits_lost: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub adds: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dels: i64,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

impl TaskActionResult {
    pub fn refused(action: &str, task: &str, message: impl Into<String>) -> Self {
        Self { action: action.into(), task: task.into(), ok: false, message: message.into(), ..Default::default() }
    }
}

/// An assignment the action closed: its lane (if one runs) is to be stopped at its turn boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closed {
    pub assignment: String,
    pub avatar: String,
}

/// What an action did: the reply, the lanes to stop, and what the chief is told (nothing for a hold).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    pub result: TaskActionResult,
    pub closed: Vec<Closed>,
    pub tell_chief: Option<String>,
}

#[allow(clippy::result_large_err)]
fn require(conn: &Connection, id: &str, action: &str) -> Result<Task, TaskActionResult> {
    let id = id.trim();
    match store::task(conn, id) {
        Ok(Some(t)) => Ok(t),
        Ok(None) => Err(TaskActionResult::refused(action, id, format!("There is no task {id}."))),
        Err(e) => Err(TaskActionResult::refused(action, id, e)),
    }
}

fn settled(t: &Task) -> bool {
    matches!(t.phase.as_str(), phase::INTEGRATED | phase::DROPPED)
}

/// Hold (`on`) or resume one task. Idempotent. Holding changes nothing a lane is doing: the
/// actor pauses the lanes at their turn boundary.
pub fn hold_task(conn: &Connection, id: &str, on: bool) -> R<TaskActionResult> {
    let action = if on { "hold" } else { "resume" };
    let t = match require(conn, id, action) {
        Ok(t) => t,
        Err(refused) => return Ok(refused),
    };
    if settled(&t) {
        return Ok(TaskActionResult::refused(action, &t.id, format!("{} is already {}: there is nothing to {action}.", t.id, t.phase)));
    }
    let key = hold_key(&t.id);
    let was = store::meta_get(conn, &key).is_some();
    let message = match (on, was) {
        (true, false) => {
            store::meta_set(conn, &key, "1")?;
            format!("{} is on hold: nothing new starts for it. Resume it from /tasks.", t.id)
        }
        (true, true) => format!("{} is already on hold.", t.id),
        (false, true) => {
            store::meta_del(conn, &key)?;
            if store::meta_get(conn, HOLD_GOAL).is_some() {
                format!("{} is resumed, but the whole goal is still on hold.", t.id)
            } else {
                format!("{} is resumed.", t.id)
            }
        }
        (false, false) => format!("{} was not on hold.", t.id),
    };
    Ok(TaskActionResult { action: action.into(), task: t.id, ok: true, message, ..Default::default() })
}

/// Hold or resume everything at once.
pub fn hold_goal(conn: &Connection, on: bool) -> R<TaskActionResult> {
    let action = if on { "hold_goal" } else { "resume_goal" };
    let was = store::meta_get(conn, HOLD_GOAL).is_some();
    let message = match (on, was) {
        (true, false) => {
            store::meta_set(conn, HOLD_GOAL, "1")?;
            "The goal is on hold: nothing new starts, running turns stop at their boundary. The chief chat stays live.".to_string()
        }
        (true, true) => "The goal is already on hold.".to_string(),
        (false, true) => {
            store::meta_del(conn, HOLD_GOAL)?;
            "The goal is resumed. Tasks you held one by one stay on hold.".to_string()
        }
        (false, false) => "The goal was not on hold.".to_string(),
    };
    Ok(TaskActionResult { action: action.into(), ok: true, message, ..Default::default() })
}

// ---- dependents ----

/// Tasks that wait, directly or not, on `id` and are not settled.
pub fn dependents_of(all: &[Task], id: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut frontier = vec![id.to_string()];
    while let Some(next) = frontier.pop() {
        for t in all {
            if !settled(t) && t.depends_on.contains(&next) && !found.contains(&t.id) && t.id != id {
                found.push(t.id.clone());
                frontier.push(t.id.clone());
            }
        }
    }
    found.sort_by_key(|d| all.iter().find(|t| t.id == *d).map_or(0, |t| t.seq));
    found
}

// ---- closing a task's runs ----

/// Close every pending assignment of `task` as failed (never cancelled: a cancelled assignment
/// cancels the whole goal). The caller stops the lanes.
fn close_runs(conn: &Connection, t: &Task) -> R<Vec<Closed>> {
    let Some(work) = work_store::work_by_id(conn, &t.work_id)? else { return Ok(Vec::new()) };
    let mut closed = Vec::new();
    for a in work.assignments.iter().filter(|a| a.status.is_pending() && task_of_key(&a.dispatch_key).is_some_and(|(_, task)| task == t.id)) {
        work_store::set_assignment_status(conn, &a.id, AssignmentStatus::Failed)?;
        closed.push(Closed { assignment: a.id.clone(), avatar: a.avatar.clone() });
    }
    Ok(closed)
}

/// Leave a `cleanup:<task>` row when the task holds, or left behind, a branch or a worktree.
fn mark_cleanup(conn: &Connection, t: &Task) -> R<()> {
    if t.owner.is_none() && t.branch.is_none() {
        return Ok(());
    }
    let author = match &t.owner {
        Some(o) => o.clone(),
        None => work_store::work_by_id(conn, &t.work_id)?.and_then(|w| latest_code(&w, &t.id).map(|(_, a)| a.avatar.clone())).unwrap_or_default(),
    };
    store::meta_set(conn, &format!("{CLEANUP}{}", t.id), &author)
}

/// Open git ops that belong to `task`.
pub fn open_ops(conn: &Connection, task: &str) -> usize {
    journal::with_state(conn, journal::INTENT).map(|rows| rows.iter().filter(|r| r.op.arg("task") == task).count()).unwrap_or(0)
}

fn clean_text(text: &str, fallback: &str) -> String {
    let t: String = text.trim().chars().take(NOTE_MAX).collect();
    if t.is_empty() {
        fallback.to_string()
    } else {
        t
    }
}

// ---- drop ----

fn refuse_drop(t: &Task) -> Option<String> {
    match t.phase.as_str() {
        phase::INTEGRATED => Some(format!("{} is already integrated: its work is on the integration branch and cannot be dropped.", t.id)),
        phase::DROPPED => Some(format!("{} is already dropped.", t.id)),
        phase::TESTING | phase::MERGING => Some(format!("{} is in {} right now. Wait until it settles, then drop it.", t.id, t.phase)),
        _ => None,
    }
}

fn drop_one(conn: &Connection, t: &Task, reason: &str) -> R<Vec<Closed>> {
    let closed = close_runs(conn, t)?;
    mark_cleanup(conn, t)?;
    store::drop_task(conn, &t.id, reason)?;
    store::queue_remove(conn, &t.id)?;
    store::meta_del(conn, &hold_key(&t.id))?;
    store::meta_del(conn, &format!("{AVOID}{}", t.id))?;
    store::meta_del(conn, &format!("{PREFER}{}", t.id))?;
    store::meta_del(conn, &format!("{PREFER_WAIT}{}", t.id))?;
    Ok(closed)
}

/// Drop one task for the user's `reason`. Refused for a task that is testing or merging. The tasks
/// that wait on it are blocked, never silently kept waiting, and returned for the confirm.
pub fn drop_task(conn: &Connection, id: &str, reason: &str) -> R<Outcome> {
    let t = match require(conn, id, "drop") {
        Ok(t) => t,
        Err(refused) => return Ok(Outcome { result: refused, ..Default::default() }),
    };
    if let Some(why) = refuse_drop(&t) {
        return Ok(Outcome { result: TaskActionResult::refused("drop", &t.id, why), ..Default::default() });
    }
    let reason = clean_text(reason, "dropped by you");
    let all = store::all_tasks(conn)?;
    let dependents = dependents_of(&all, &t.id);
    let closed = drop_one(conn, &t, &reason)?;
    for d in all.iter().filter(|x| dependents.contains(&x.id) && matches!(x.phase.as_str(), phase::QUEUED | phase::BLOCKED)) {
        store::block(conn, &d.id, &format!("it depends on {}, which you dropped", t.id))?;
    }
    let tail = if dependents.is_empty() { String::new() } else { format!(" Waiting on it, now blocked: {}.", dependents.join(", ")) };
    let tell = format!("user dropped {} ({reason}). Do not add it back or plan it again unless the user asks.{tail}", t.id);
    Ok(Outcome {
        result: TaskActionResult { action: "drop".into(), task: t.id.clone(), ok: true, message: format!("{} is dropped.{tail}", t.id), dependents, ..Default::default() },
        closed,
        tell_chief: Some(tell),
    })
}

/// Drop every task that is not integrated; integrated work stays, so `/land` still works.
pub fn drop_goal(conn: &Connection, reason: &str) -> R<Outcome> {
    let all = store::all_tasks(conn)?;
    let busy: Vec<String> = all.iter().filter(|t| matches!(t.phase.as_str(), phase::TESTING | phase::MERGING)).map(|t| format!("{} ({})", t.id, t.phase)).collect();
    if !busy.is_empty() {
        let why = format!("{} can't be dropped right now. Wait until they settle, then drop the goal.", busy.join(" and "));
        return Ok(Outcome { result: TaskActionResult::refused("drop_goal", "", why), ..Default::default() });
    }
    let live: Vec<&Task> = all.iter().filter(|t| !settled(t)).collect();
    if live.is_empty() {
        return Ok(Outcome { result: TaskActionResult::refused("drop_goal", "", "Every task is already integrated or dropped: there is nothing to drop."), ..Default::default() });
    }
    let reason = clean_text(reason, "the goal was dropped by you");
    let mut closed = Vec::new();
    for t in &live {
        closed.extend(drop_one(conn, t, &reason)?);
    }
    store::meta_del(conn, HOLD_GOAL)?;
    // Nothing is live now: the goal is over, so the lock is released. Integrated work stays and /land still works.
    super::goal::settle_dropped(conn)?;
    let ids: Vec<String> = live.iter().map(|t| t.id.clone()).collect();
    let kept = all.iter().filter(|t| t.phase == phase::INTEGRATED).count();
    let tell = format!(
        "user dropped the rest of this goal ({}): {reason}. {kept} integrated task(s) stay. Do not plan them again unless the user asks.",
        ids.join(", ")
    );
    Ok(Outcome {
        result: TaskActionResult {
            action: "drop_goal".into(),
            ok: true,
            message: format!("Dropped {}. {kept} integrated task(s) are kept: /land still works.", ids.join(", ")),
            dropped: ids,
            ..Default::default()
        },
        closed,
        tell_chief: Some(tell),
    })
}

// ---- retry ----

/// The task's spec without the notes the user appended.
pub fn base_spec(spec: &str) -> &str {
    spec.split(NOTE_MARK).next().unwrap_or(spec)
}

/// Journal row kinds that belong to one task and carry its id as the second part of their id.
pub const CHIEF_RETRIES: &str = "chief_retries:";
const TASK_OPS: [&str; 11] = ["prepare", "commit", "cand", "tests", "ff", "release", "sync", "cstart", "cresolve", "tcommit", "drop"];
const TASK_META: [&str; 9] = ["retest:", "fail_note:", "conflict_files:", "conflict_note:", "crun:", "tfail:", "tsig:", CHIEF_RETRIES, store::BLOCK_CAUSE];

fn belongs(op_id: &str, task: &str) -> bool {
    // `tests:base:<repo>:<head>` is the room's baseline run, not a run of a task that happens to be called `base`.
    if op_id.starts_with(BASELINE) {
        return false;
    }
    // A row a chief retest set aside (`c<N>~cand:t1:1`) is part of the attempt too.
    let mut parts = super::strip_retest_tag(op_id).split(':');
    matches!((parts.next(), parts.next()), (Some(kind), Some(t)) if TASK_OPS.contains(&kind) && t == task)
}

/// Put the old attempt's journal rows, runs and notes out of the way, so the new attempt starts
/// from round zero without meeting an old row under the same id.
fn retire_attempt(conn: &Connection, t: &Task, epoch: usize) -> R<()> {
    let tag = format!("r{epoch}~");
    for row in journal::all(conn).into_iter().filter(|r| belongs(&r.op.op_id, &t.id)) {
        conn.execute("UPDATE ultra_git_ops SET op_id = ?2 WHERE op_id = ?1", rusqlite::params![row.op.op_id, format!("{tag}{}", row.op.op_id)]).map_err(|e| e.to_string())?;
    }
    if let Some(work) = work_store::work_by_id(conn, &t.work_id)? {
        for a in work.assignments.iter().filter(|a| task_of_key(super::strip_retest_tag(&a.dispatch_key)).is_some_and(|(_, task)| task == t.id)) {
            conn.execute("UPDATE assignments SET dispatch_key = ?2 WHERE id = ?1", rusqlite::params![a.id, format!("{tag}{}", a.dispatch_key)]).map_err(|e| e.to_string())?;
        }
    }
    for prefix in TASK_META {
        for (key, _) in store::meta_with_prefix(conn, &format!("{prefix}{}", t.id))? {
            // `retest:t1` or `crun:t1:2`, never `retest:t10`.
            if key == format!("{prefix}{}", t.id) || key.starts_with(&format!("{prefix}{}:", t.id)) {
                store::meta_del(conn, &key)?;
            }
        }
    }
    store::clear_all_votes(conn, &t.id)
}

/// Send a blocked or conflicting task back to the queue as new: both round counters at zero, the
/// user's note appended to its spec, another coder preferred. Its branch is thrown away (so its
/// commits are lost; the reply says so). Refused for any other phase.
pub fn retry_task(conn: &Connection, id: &str, note: &str) -> R<Outcome> {
    let t = match require(conn, id, "retry") {
        Ok(t) => t,
        Err(refused) => return Ok(Outcome { result: refused, ..Default::default() }),
    };
    if !matches!(t.phase.as_str(), phase::BLOCKED | phase::CONFLICT) {
        let why = format!("{} is {}: only a blocked or conflicting task can be retried.", t.id, t.phase);
        return Ok(Outcome { result: TaskActionResult::refused("retry", &t.id, why), ..Default::default() });
    }
    if open_ops(conn, &t.id) > 0 {
        let why = format!("{} has a git operation in flight. Try again in a moment.", t.id);
        return Ok(Outcome { result: TaskActionResult::refused("retry", &t.id, why), ..Default::default() });
    }
    let note = note.trim().chars().take(NOTE_MAX).collect::<String>();
    let epoch = store::meta_get(conn, &format!("retries:{}", t.id)).and_then(|n| n.parse::<usize>().ok()).unwrap_or(0) + 1;
    let closed = close_runs(conn, &t)?;
    let commits_lost = t.head_commit.is_some();
    mark_cleanup(conn, &t)?;
    if let Some(owner) = &t.owner {
        store::meta_set(conn, &format!("{AVOID}{}", t.id), owner)?;
    }
    retire_attempt(conn, &t, epoch)?;
    let spec = if note.is_empty() { t.spec.clone() } else { format!("{}{NOTE_MARK}{note}", t.spec) };
    store::reset_for_retry(conn, &t.id, &spec)?;
    store::meta_set(conn, &format!("retries:{}", t.id), &epoch.to_string())?;
    store::meta_set(conn, &format!("retry_note:{}:{epoch}", t.id), &note)?;
    let lost = if commits_lost { format!(" Its branch was thrown away (+{} −{} in {} file(s)).", t.adds, t.dels, t.files) } else { String::new() };
    Ok(Outcome {
        result: TaskActionResult {
            action: "retry".into(),
            task: t.id.clone(),
            ok: true,
            message: format!("{} is back in the queue.{lost}", t.id),
            commits_lost,
            adds: t.adds,
            dels: t.dels,
            ..Default::default()
        },
        closed,
        tell_chief: None,
    })
}

// ---- reads ----

/// One frozen diff and the facts around it. Answers `task_diff`; never in a status frame.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskDiffView {
    pub task: String,
    pub ok: bool,
    /// Why not, when `ok` is false.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    /// The round shown (0 is the first commit) and how many there are.
    pub round: usize,
    pub rounds: usize,
    pub phase: String,
    pub owner: String,
    pub branch: String,
    pub base: String,
    pub head: String,
    pub adds: i64,
    pub dels: i64,
    pub files: usize,
    pub changed: Vec<String>,
    /// Files changed outside the task's owned paths (the daemon's own finding).
    pub outside: Vec<String>,
    pub diff: String,
    /// The diff was longer than [`DIFF_CAP`] and is cut.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

fn json_list(v: &serde_json::Value, key: &str) -> Vec<String> {
    v.get(key).and_then(serde_json::Value::as_array).map(|a| a.iter().filter_map(serde_json::Value::as_str).map(str::to_string).collect()).unwrap_or_default()
}

fn cut(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_string(), false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

/// The commits of a task, oldest first: the coder's runs and the author's conflict resolutions.
fn commit_rows(conn: &Connection, task: &str) -> Vec<journal::Row> {
    journal::all(conn)
        .into_iter()
        .filter(|r| r.state == journal::DONE && r.op.arg("by").is_empty() && (r.op.op_id.starts_with(&format!("commit:{task}:")) || r.op.op_id.starts_with(&format!("cresolve:{task}:"))))
        .filter(|r| r.result.as_deref().and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok()).is_some_and(|v| v.get("head").and_then(serde_json::Value::as_str).is_some_and(|h| !h.is_empty())))
        .collect()
}

/// The frozen diff of `task` at `round` (default: the latest), with its header facts.
pub fn task_diff(conn: &Connection, shelf: &Shelf, id: &str, round: Option<usize>) -> R<TaskDiffView> {
    let fail = |task: &str, error: String| TaskDiffView { task: task.to_string(), error, ..Default::default() };
    let t = match store::task(conn, id.trim())? {
        Some(t) => t,
        None => return Ok(fail(id.trim(), format!("There is no task {}.", id.trim()))),
    };
    let rows = commit_rows(conn, &t.id);
    if rows.is_empty() {
        return Ok(fail(&t.id, format!("{} has no commit yet: there is no diff to show.", t.id)));
    }
    let pick = round.unwrap_or(rows.len() - 1);
    let Some(row) = rows.get(pick) else {
        return Ok(fail(&t.id, format!("{} has {} round(s): there is no round {pick}.", t.id, rows.len())));
    };
    let result: serde_json::Value = row.result.as_deref().and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
    let head = result.get("head").and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
    let base = result.get("base").and_then(serde_json::Value::as_str).filter(|b| !b.is_empty()).map(str::to_string).or(t.base_commit.clone()).unwrap_or_default();
    let head12: String = head.chars().take(12).collect();
    let noted = shelf.peek(&super::diff_key(&t.id, &head12)).ok().flatten().and_then(|e| e.content);
    let diff = match noted.filter(|n| !n.starts_with("diff too large")) {
        Some(text) => text,
        // The note is only a convenience (and a huge diff is kept as a file list there): the commit is still in the repository.
        None => task_env(conn, &t).and_then(|env| crate::gitx::diff(&env.repo, &base, &head).ok()).unwrap_or_default(),
    };
    let (diff, truncated) = cut(&diff, DIFF_CAP);
    let int = |k: &str| result.get(k).and_then(serde_json::Value::as_i64).unwrap_or(0);
    let changed = json_list(&result, "changed");
    let owner = Some(row.op.arg("avatar").to_string()).filter(|a| !a.is_empty()).or(t.owner.clone()).unwrap_or_default();
    Ok(TaskDiffView {
        task: t.id.clone(),
        ok: true,
        error: String::new(),
        round: pick,
        rounds: rows.len(),
        phase: t.phase.clone(),
        owner,
        branch: t.branch.clone().unwrap_or_else(|| task_env(conn, &t).map(|e| e.task_branch(&t.id)).unwrap_or_default()),
        base,
        head,
        adds: int("adds"),
        dels: int("dels"),
        files: changed.len().max(int("files").max(0) as usize),
        changed,
        outside: json_list(&result, "outside"),
        diff,
        truncated,
    })
}

/// One thing in a task's story.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WhyEvent {
    /// `review`, `test` (a tester's report), `test_run` (the daemon's own run), `conflict`, `retry`, `blocked` or `dropped`.
    pub kind: String,
    pub round: u32,
    pub who: String,
    /// `approve`, `reject`, `pass`, `fail`, `timeout`; empty for the others.
    pub verdict: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub must_fix: Vec<String>,
    /// The tail of a failing test run.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub excerpt: String,
}

/// Why a task is where it is. Answers `task_why`; never in a status frame.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskWhyView {
    pub task: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub title: String,
    pub phase: String,
    pub held: bool,
    pub review_round: u32,
    pub conflict_round: u32,
    pub events: Vec<WhyEvent>,
}

/// A line is never longer than this in a `TaskWhy` frame.
const LINE_MAX: usize = 500;

pub(super) fn short(text: &str, max: usize) -> String {
    let t = text.trim();
    if t.chars().count() <= max {
        return t.to_string();
    }
    let mut c: String = t.chars().take(max.saturating_sub(1)).collect();
    c.push('…');
    c
}

pub fn task_why(conn: &Connection, shelf: &Shelf, id: &str) -> R<TaskWhyView> {
    let id = id.trim();
    let Some(t) = store::task(conn, id)? else {
        return Ok(TaskWhyView { task: id.to_string(), error: format!("There is no task {id}."), ..Default::default() });
    };
    let holds = Holds::load(conn)?;
    let mut events = Vec::new();
    for (round, voter, verdict, record) in store::votes_all(conn, &t.id)? {
        let review = matches!(verdict.as_str(), "approve" | "reject");
        let must_fix = if verdict == "reject" || verdict == "fail" { super::stepper::must_fix_for(shelf, &t.id, &voter, &record) } else { Vec::new() };
        events.push(WhyEvent {
            kind: if review { "review" } else { "test" }.into(),
            round,
            who: voter,
            verdict,
            must_fix: must_fix.iter().map(|m| short(m, LINE_MAX)).collect(),
            ..Default::default()
        });
    }
    let runs = journal::with_prefix(conn, &format!("tests:{}:", t.id))?;
    for row in runs.iter().filter(|r| r.state == journal::DONE) {
        let ran: serde_json::Value = row.result.as_deref().and_then(|x| serde_json::from_str(x).ok()).unwrap_or_default();
        let code = ran.get("exit_code").and_then(serde_json::Value::as_i64);
        let timed_out = ran.get("timed_out").and_then(serde_json::Value::as_bool).unwrap_or(false);
        let skipped = ran.get("skipped").and_then(serde_json::Value::as_bool).unwrap_or(false);
        let passed = !timed_out && code == Some(0);
        let output = ran.get("output").and_then(serde_json::Value::as_str).unwrap_or("");
        events.push(WhyEvent {
            kind: "test_run".into(),
            round: t.review_round,
            who: "daemon".into(),
            verdict: if skipped { "skipped" } else if timed_out { "timeout" } else if passed { "pass" } else { "fail" }.into(),
            text: short(ran.get("command").and_then(serde_json::Value::as_str).unwrap_or(""), LINE_MAX),
            must_fix: Vec::new(),
            excerpt: if passed || skipped { String::new() } else { crate::room::git::testrun::excerpt(output) },
        });
    }
    for cr in 1..=t.conflict_round {
        let files = if cr == t.conflict_round { store::meta_get(conn, &format!("conflict_files:{}", t.id)).unwrap_or_default() } else { String::new() };
        let note = store::meta_get(conn, &format!("conflict_note:{}:{cr}", t.id)).unwrap_or_default();
        let text = match (files.trim().is_empty(), note.trim().is_empty()) {
            (false, true) => format!("conflicting files: {}", files.lines().collect::<Vec<_>>().join(", ")),
            (_, false) => short(&note, LINE_MAX),
            (true, true) => "the integration branch moved and the merge needed the author".to_string(),
        };
        events.push(WhyEvent { kind: "conflict".into(), round: cr, who: t.owner.clone().unwrap_or_default(), text: short(&text, LINE_MAX), ..Default::default() });
    }
    let retries = store::meta_get(conn, &format!("retries:{}", t.id)).and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
    for n in 1..=retries {
        let note = store::meta_get(conn, &format!("retry_note:{}:{n}", t.id)).unwrap_or_default();
        events.push(WhyEvent { kind: "retry".into(), round: n as u32, who: "you".into(), text: short(&note, LINE_MAX), ..Default::default() });
    }
    if matches!(t.phase.as_str(), phase::BLOCKED | phase::DROPPED) {
        events.push(WhyEvent {
            kind: t.phase.clone(),
            round: t.review_round,
            text: short(t.drop_reason.as_deref().unwrap_or(""), LINE_MAX),
            ..Default::default()
        });
    }
    events.truncate(WHY_CAP);
    Ok(TaskWhyView {
        task: t.id.clone(),
        ok: true,
        error: String::new(),
        title: short(&t.title, super::swarm::TITLE_MAX),
        phase: t.phase.clone(),
        held: holds.has(&t.id),
        review_round: t.review_round,
        conflict_round: t.conflict_round,
        events,
    })
}
