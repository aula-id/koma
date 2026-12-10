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
use super::R;

/// Rows of the task list on the wire.
pub const TASK_WINDOW: usize = 64;
/// Rows of the merge queue on the wire.
pub const QUEUE_WINDOW: usize = 32;
/// Characters of a task title on the wire.
pub const TITLE_MAX: usize = 80;
/// Scouting runs on the wire, newest first.
pub const SCOUT_WINDOW: usize = 20;
/// Characters of a scouting summary on the wire.
pub const SCOUT_SUMMARY_MAX: usize = 80;

/// One read-only look-around a coder was sent on (a `group_delegate` investigation). Needs no goal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmScout {
    /// The coder's avatar id.
    pub avatar: String,
    /// The first line of what it was asked, cut to [`SCOUT_SUMMARY_MAX`] characters.
    pub summary: String,
    /// `running`, `done` or `failed`.
    pub status: String,
}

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
    /// The repo this task lives in. Left out for a room with one repo (`.`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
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

/// One repo of a goal with several repos: its own integration branch, queue and test command.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoStatus {
    pub repo: String,
    pub short: String,
    pub integration: Integration,
    pub queue: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub test_command: String,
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
    /// Tasks stopped by a failure, not counted in `queued`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blocked: usize,
    /// Tasks the user holds (the whole goal counts every task that is not settled).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub held: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// The machine's load from heavy commands: what the terminal's one dim "load" line shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SwarmResources {
    /// How many builds or test runs may run at once on the machine.
    pub slots: usize,
    /// How many hold a slot now.
    pub busy: usize,
    /// How many wait for one.
    pub waiting: usize,
    /// Free memory in GB. Zero when unknown.
    pub mem_available_gb: f64,
    /// Memory is short: one build at a time, and no new coder starts.
    pub low: bool,
}

impl From<&crate::room::heavy::Resources> for SwarmResources {
    fn from(r: &crate::room::heavy::Resources) -> Self {
        SwarmResources { slots: r.slots, busy: r.busy, waiting: r.waiting, mem_available_gb: r.mem_available_gb, low: r.low }
    }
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
    /// Every repo of the goal. Only sent when there are several.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<RepoStatus>,
    /// Active and recent scouting, newest first, at most [`SCOUT_WINDOW`]. Left out when there is none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scouts: Vec<SwarmScout>,
    /// Something is integrated and not landed yet: `/land` has work to do. The terminal hides the Land row when false.
    #[serde(default)]
    pub landable: bool,
    /// The machine's build load. The room fills it in (see `Coordinator::swarm_status`); the reader of
    /// the tables does not know it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<SwarmResources>,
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

pub fn summary_of(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if line.chars().count() <= SCOUT_SUMMARY_MAX {
        return line.to_string();
    }
    let mut cut: String = line.chars().take(SCOUT_SUMMARY_MAX - 1).collect();
    cut.push('…');
    cut
}

/// Scouting runs, newest first. A retried run that was replaced is left out.
fn scouts(conn: &Connection) -> R<Vec<SwarmScout>> {
    use crate::room::types::AssignmentStatus as S;
    Ok(crate::room::work::store::recent_investigations(conn, SCOUT_WINDOW)?
        .into_iter()
        .map(|a| SwarmScout {
            avatar: a.avatar,
            summary: summary_of(&a.prompt),
            status: match a.status {
                S::Completed => "done",
                S::Failed | S::Cancelled | S::Uncertain | S::Superseded => "failed",
                _ => "running",
            }
            .to_string(),
        })
        .collect())
}

fn settled(phase_: &str) -> bool {
    matches!(phase_, phase::INTEGRATED | phase::DROPPED)
}

/// The room's swarm picture, or `None` while there is no plan and nothing landed.
pub fn build(conn: &Connection) -> R<Option<SwarmStatus>> {
    let all = store::all_tasks(conn)?;
    let repos = store::repo_rows(conn)?;
    let landed = repos.iter().any(|r| r.landed.is_some());
    // Read from the room's own rows, never git: some repo has an integrated task and has not landed.
    let landable = super::goal::settled_how(conn).is_none()
        && repos.iter().any(|r| r.landed.is_none() && all.iter().any(|t| t.repo == r.repo && t.phase == phase::INTEGRATED));
    let mut counts = SwarmCounts { total: all.len(), ..Default::default() };
    for t in &all {
        match t.phase.as_str() {
            phase::QUEUED => counts.queued += 1,
            phase::BLOCKED => counts.blocked += 1,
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
    } else if counts.queued + counts.blocked + counts.coding > 0 {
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
    // The integration branch shown is the first repo's (the only one of a room opened inside a repo).
    let first = repos.iter().find(|r| r.repo == crate::room::git::DOT).or_else(|| repos.first());
    let integration = Integration {
        branch: first.and_then(|r| r.integration_branch.clone()).unwrap_or_default(),
        head: first.and_then(|r| r.int_head.clone()).unwrap_or_default().chars().take(12).collect(),
        ahead: counts.integrated,
    };
    let repo_list: Vec<RepoStatus> = if repos.len() > 1 {
        let last = |s: &str| s.rsplit('/').next().unwrap_or(s).to_string();
        repos
            .iter()
            .map(|r| {
                let name = if r.repo == crate::room::git::DOT { last(&r.path) } else { last(&r.repo) };
                let clash = repos.iter().filter(|o| o.repo != r.repo && o.repo != crate::room::git::DOT && last(&o.repo) == name).count() > 0;
                RepoStatus {
                    repo: r.repo.clone(),
                    short: if clash && r.repo != crate::room::git::DOT { r.repo.clone() } else { name },
                    integration: Integration {
                        branch: r.integration_branch.clone().unwrap_or_default(),
                        head: r.int_head.clone().unwrap_or_default().chars().take(12).collect(),
                        ahead: all.iter().filter(|t| t.repo == r.repo && t.phase == phase::INTEGRATED).count(),
                    },
                    queue: queue.iter().filter(|q| q.repo == r.repo).count(),
                    test_command: r.test_command.clone().unwrap_or_default(),
                }
            })
            .collect()
    } else {
        Vec::new()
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
                repo: if t.repo == crate::room::git::DOT { String::new() } else { t.repo.clone() },
            })
            .collect(),
        task_count: all.len(),
        merge_queue,
        queue_total: queue.len(),
        integration,
        test_command: first.and_then(|r| r.test_command.clone()).unwrap_or_default(),
        goal_held: holds.goal,
        repos: repo_list,
        // Scouting is a nicety: a database without the work tables (a bare swarm one) just has none.
        scouts: scouts(conn).unwrap_or_default(),
        landable,
        resources: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::ultra::store::RepoCol;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        store::migrate(&conn).unwrap();
        conn
    }

    fn add(conn: &Connection, n: usize, title: &str) {
        let id = format!("t{n}");
        store::insert_task(conn, &store::NewTask { id: &id, work_id: "w", seq: n as i64, title, spec: "s", owned_paths: &[], depends_on: &[], repo: "." }).unwrap();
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
    fn repos_are_sent_for_two_repos_and_left_out_for_one() {
        let conn = db();
        store::upsert_repo(&conn, ".", "/r", false).unwrap();
        add(&conn, 1, "a");
        let one = build(&conn).unwrap().unwrap();
        assert!(one.repos.is_empty());
        assert_eq!(one.tasks[0].repo, "");
        assert!(!serde_json::to_string(&one).unwrap().contains("\"repos\""));
        store::upsert_repo(&conn, "/w/api", "/w/api", false).unwrap();
        store::insert_task(&conn, &store::NewTask { id: "t2", work_id: "w", seq: 2, title: "b", spec: "s", owned_paths: &[], depends_on: &[], repo: "/w/api" }).unwrap();
        store::queue_push(&conn, "t2", "c", "h").unwrap();
        let two = build(&conn).unwrap().unwrap();
        assert_eq!(two.repos.len(), 2);
        let api = two.repos.iter().find(|r| r.repo == "/w/api").unwrap();
        assert_eq!((api.short.as_str(), api.queue), ("api", 1));
        assert_eq!(two.tasks[0].repo, "");
        assert_eq!(two.tasks[1].repo, "/w/api");
        let json = serde_json::to_value(&two).unwrap();
        assert!(json["repos"][0]["integration"]["branch"].is_string());
        assert_eq!(json["tasks"][1]["repo"], "/w/api");
    }

    #[test]
    fn landed_and_done_are_told_apart() {
        let conn = db();
        add(&conn, 1, "a");
        store::set_phase(&conn, "t1", phase::INTEGRATED).unwrap();
        assert_eq!(build(&conn).unwrap().unwrap().phase, "done");
        store::upsert_repo(&conn, ".", "/r", false).unwrap();
        store::repo_set(&conn, ".", RepoCol::Landed, "abc").unwrap();
        assert_eq!(build(&conn).unwrap().unwrap().phase, "landed");
    }
}
