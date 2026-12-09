//! `SwarmStatus`: what the swarm layout draws (design §11.3, §12.2), read from the room's own
//! tables and never from git.
//!
//! Wire discipline (§11.5): the task list is a window of at most [`TASK_WINDOW`] rows, active tasks
//! first, with a title of at most [`TITLE_MAX`] characters. Specs, diffs, test output and plans are
//! never here; `/tasks` and `/lane` fetch them on demand. The merge queue carries at most
//! [`QUEUE_WINDOW`] rows. The plan itself has no size limit: `task_count` says how many there are.

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use super::store::{self, phase};
use super::{R, META_INT_HEAD, META_INTEGRATION, META_LANDED, META_TEST_COMMAND};

/// Rows of the task list on the wire.
pub const TASK_WINDOW: usize = 64;
/// Rows of the merge queue on the wire.
pub const QUEUE_WINDOW: usize = 32;
/// Characters of a task title on the wire.
pub const TITLE_MAX: usize = 80;

/// One task, as the tiles, the phase bar and the `/tasks` dashboard need it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SwarmTask {
    pub id: String,
    pub title: String,
    pub phase: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub owner: String,
    pub adds: i64,
    pub dels: i64,
    pub files: i64,
    pub round: u32,
    /// The user holds this task, or the whole goal (`SwarmStatus::goal_held`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    /// What the task has cost so far: its coder's, reviewers' and testers' runs. The room fills it in.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub spend_usd: f64,
    /// Tasks that wait on this one and are not settled: what a drop would block.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependents: Vec<String>,
    /// The task has a commit (a retry would throw it away).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_commits: bool,
    /// Why a blocked or dropped task is so: its first line, cut.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

/// One merge-queue row: a task whose candidate passed the gate.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueEntry {
    pub task: String,
    pub owner: String,
    pub state: String,
}

/// The integration branch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Integration {
    pub branch: String,
    pub head: String,
    /// Tasks integrated so far.
    pub ahead: usize,
}

/// How many tasks are in each stage of the pipeline, over the whole plan.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmCounts {
    pub total: usize,
    pub queued: usize,
    pub coding: usize,
    pub review: usize,
    pub test: usize,
    pub merge: usize,
    pub integrated: usize,
    pub dropped: usize,
    /// Tasks the user holds (the whole goal counts every task that is not settled).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub held: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SwarmStatus {
    /// `plan`, `fan-out`, `review`, `test`, `integrate`, `done` or `landed`.
    pub phase: String,
    pub counts: SwarmCounts,
    pub tasks: Vec<SwarmTask>,
    pub task_count: usize,
    pub merge_queue: Vec<QueueEntry>,
    pub queue_total: usize,
    pub integration: Integration,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub test_command: String,
    /// The user paused everything.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub goal_held: bool,
}

fn title_of(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.chars().count() <= TITLE_MAX {
        return line.to_string();
    }
    let mut cut: String = line.chars().take(TITLE_MAX - 1).collect();
    cut.push('…');
    cut
}

fn settled(phase_: &str) -> bool {
    matches!(phase_, phase::INTEGRATED | phase::DROPPED)
}

/// The room's swarm picture, or `None` while there is no plan and nothing landed.
pub fn build(conn: &Connection) -> R<Option<SwarmStatus>> {
    let all = store::all_tasks(conn)?;
    let landed = store::meta_get(conn, META_LANDED).is_some();
    let mut counts = SwarmCounts { total: all.len(), ..Default::default() };
    for t in &all {
        match t.phase.as_str() {
            phase::QUEUED | phase::BLOCKED => counts.queued += 1,
            phase::CODING | phase::REWORK => counts.coding += 1,
            phase::REVIEW => counts.review += 1,
            phase::REVIEW_PASSED | phase::TESTING => counts.test += 1,
            phase::MERGE_READY | phase::MERGING | phase::CONFLICT => counts.merge += 1,
            phase::INTEGRATED => counts.integrated += 1,
            phase::DROPPED => counts.dropped += 1,
            _ => {}
        }
    }
    let phase_name = if all.is_empty() {
        "plan"
    } else if landed {
        "landed"
    } else if all.iter().all(|t| settled(&t.phase)) {
        "done"
    } else if counts.queued + counts.coding > 0 {
        "fan-out"
    } else if counts.review > 0 {
        "review"
    } else if counts.test > 0 {
        "test"
    } else {
        "integrate"
    };
    let holds = super::user::Holds::load(conn)?;
    counts.held = all.iter().filter(|t| !settled(&t.phase) && holds.has(&t.id)).count();
    let owner_of = |id: &str| all.iter().find(|t| t.id == id).and_then(|t| t.owner.clone()).unwrap_or_default();
    let queue = store::queue(conn)?;
    let mut window: Vec<&store::Task> = all.iter().filter(|t| !settled(&t.phase)).collect();
    window.extend(all.iter().rev().filter(|t| settled(&t.phase)));
    window.truncate(TASK_WINDOW);
    window.sort_by_key(|t| t.seq);
    let merge_queue = queue
        .iter()
        .take(QUEUE_WINDOW)
        .map(|q| QueueEntry { task: q.task_id.clone(), owner: owner_of(&q.task_id), state: "ready".into() })
        .collect();
    let integration = Integration {
        branch: store::meta_get(conn, META_INTEGRATION).unwrap_or_default(),
        head: store::meta_get(conn, META_INT_HEAD).unwrap_or_default().chars().take(12).collect(),
        ahead: counts.integrated,
    };
    Ok(Some(SwarmStatus {
        phase: phase_name.to_string(),
        counts,
        tasks: window
            .into_iter()
            .map(|t| SwarmTask {
                id: t.id.clone(),
                title: title_of(&t.title),
                phase: t.phase.clone(),
                owner: t.owner.clone().unwrap_or_default(),
                adds: t.adds,
                dels: t.dels,
                files: t.files,
                round: t.review_round,
                held: !settled(&t.phase) && holds.has(&t.id),
                spend_usd: 0.0,
                dependents: super::user::dependents_of(&all, &t.id),
                has_commits: t.head_commit.is_some(),
                note: if matches!(t.phase.as_str(), phase::BLOCKED | phase::DROPPED) { title_of(t.drop_reason.as_deref().unwrap_or("")) } else { String::new() },
            })
            .collect(),
        task_count: all.len(),
        merge_queue,
        queue_total: queue.len(),
        integration,
        test_command: store::meta_get(conn, META_TEST_COMMAND).unwrap_or_default(),
        goal_held: holds.goal,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        store::migrate(&conn).unwrap();
        conn
    }

    fn add(conn: &Connection, n: usize, title: &str) {
        let id = format!("t{n}");
        store::insert_task(conn, &store::NewTask { id: &id, work_id: "w", seq: n as i64, title, spec: "s", owned_paths: &[], depends_on: &[] }).unwrap();
    }

    #[test]
    fn an_empty_plan_is_the_plan_phase_and_titles_are_cut() {
        let conn = db();
        assert_eq!(build(&conn).unwrap().unwrap().phase, "plan");
        add(&conn, 1, &"x".repeat(200));
        let s = build(&conn).unwrap().unwrap();
        assert_eq!(s.phase, "fan-out");
        assert_eq!(s.tasks[0].title.chars().count(), TITLE_MAX);
    }

    #[test]
    fn the_task_window_is_bounded_and_keeps_active_tasks_first() {
        let conn = db();
        for n in 1..=200 {
            add(&conn, n, "task");
        }
        for n in 1..=150 {
            store::drop_task(&conn, &format!("t{n}"), "x").unwrap();
        }
        let s = build(&conn).unwrap().unwrap();
        assert_eq!(s.tasks.len(), TASK_WINDOW);
        assert_eq!(s.task_count, 200);
        assert_eq!(s.counts.dropped, 150);
        // The 50 active tasks all made it into the window.
        assert_eq!(s.tasks.iter().filter(|t| t.phase == "queued").count(), 50);
    }

    #[test]
    fn the_merge_queue_is_windowed_and_counted() {
        let conn = db();
        for n in 1..=40 {
            add(&conn, n, "task");
            store::queue_push(&conn, &format!("t{n}"), "c", "h").unwrap();
        }
        let s = build(&conn).unwrap().unwrap();
        assert_eq!(s.merge_queue.len(), QUEUE_WINDOW);
        assert_eq!(s.queue_total, 40);
    }

    #[test]
    fn landed_and_done_are_told_apart() {
        let conn = db();
        add(&conn, 1, "a");
        store::set_phase(&conn, "t1", phase::INTEGRATED).unwrap();
        assert_eq!(build(&conn).unwrap().unwrap().phase, "done");
        store::meta_set(&conn, META_LANDED, "abc").unwrap();
        assert_eq!(build(&conn).unwrap().unwrap().phase, "landed");
    }
}
