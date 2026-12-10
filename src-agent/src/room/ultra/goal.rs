//! The goal: the repos it covers (its scope), the one branch name used in each, and where it stands.
//!
//! The user fills the target slot in one way: a yes to the goal overlay. The chief can only open that
//! overlay (`propose_goal`); what it says is never written. The daemon reads git again at the user's yes
//! ([`preview`] and [`checked`]), so the slot holds what was checked then, not what anyone claimed.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use super::store::{self, RepoCol};
use super::R;
use crate::room::git::{RepoId, RoomGit};
use crate::room::policy::target::{self, GoalTarget, RepoBase};
use crate::room::registry::Registry;
use crate::room::shelf::Shelf;
use crate::room::types::{AssignmentStatus, WorkStatus};

/// Meta key: `landed` or `dropped` once the goal is over. Cleared when the next goal is set.
pub const META_GOAL_STATE: &str = "goal_state";

/// Meta key: the new goal the user confirmed while the previous goal is being cleaned up. Present from the
/// yes until the reset; a restart finds it and finishes the cleanup.
pub const META_PENDING_NEW_GOAL: &str = "pending_new_goal";
/// Meta key: how many goals this room has had (starts at 1).
pub const META_GOAL_SEQ: &str = "goal_seq";

/// Meta key: the last goal the chief or the user proposed and nobody answered yet (a `GoalDraft` as JSON).
/// `/target` reopens it, so a proposal is never lost to a closed panel, a restart or a slow answer.
pub const META_GOAL_DRAFT: &str = "goal_draft";

/// How long a goal or git-init token lives at most. A goal token also ends when the goal or the proposal
/// changes; this is only the safety net for a proposal nobody ever answers.
pub const TOKEN_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Where the goal stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalState {
    /// The slot is empty: no team work.
    None,
    /// The slot is filled and nothing is in flight.
    Set,
    /// A plan is recorded and work is going on: the slot is locked.
    InFlight,
    /// Landed or dropped. Nothing is cleaned until the next goal is confirmed.
    Settled,
}

/// What the goal's lock refuses with.
pub fn goal_locked(branch: &str) -> String {
    format!("GOAL_LOCKED: A goal has work in flight on {branch}. It must be landed (/land) or dropped (/tasks, drop the goal) before the goal can change.")
}

/// What `put_plan` says after a goal is over.
pub fn goal_settled(branch: &str, how: &str) -> String {
    format!(
        "GOAL_SETTLED: The goal on {branch} is {how}. You can keep fixing things yourself. For new team work, propose a new goal (propose_goal): its confirm also cleans up this one."
    )
}

/// `landed` or `dropped` when the goal is over and nothing is locked, else `None`.
pub fn settled_how(conn: &Connection) -> Option<&'static str> {
    if target::locked_by(conn).is_some() {
        return None;
    }
    match store::meta_get(conn, META_GOAL_STATE).as_deref() {
        Some("landed") => return Some("landed"),
        Some("dropped") => return Some("dropped"),
        _ => {}
    }
    // A land that finished in every repo that has integrated work (a repo whose tasks were all dropped has
    // nothing to land).
    let tasks = store::all_tasks(conn).ok()?;
    let rows = store::repo_rows(conn).ok()?;
    let working: Vec<_> = rows.iter().filter(|r| tasks.iter().any(|t| t.repo == r.repo && t.phase == store::phase::INTEGRATED)).collect();
    (!working.is_empty() && working.iter().all(|r| is_landed(r))).then_some("landed")
}

/// This repo's last land is what its integration branch holds now: nothing integrated since.
pub fn is_landed(row: &store::RepoRow) -> bool {
    row.landed.as_deref().is_some_and(|l| !l.is_empty() && row.int_head.as_deref() == Some(l))
}

/// The goal landed: recorded, and the lock is released.
pub fn settle_landed(conn: &Connection) -> R<()> {
    store::meta_set(conn, META_GOAL_STATE, "landed")?;
    target::unlock(conn)
}

/// The last proposal nobody answered, for `/target` to reopen.
pub fn saved_draft(conn: &Connection) -> Option<GoalDraft> {
    store::meta_get(conn, META_GOAL_DRAFT).and_then(|t| serde_json::from_str(&t).ok())
}

pub fn save_draft(conn: &Connection, draft: &GoalDraft) -> R<()> {
    store::meta_set(conn, META_GOAL_DRAFT, &serde_json::to_string(draft).map_err(|e| e.to_string())?)
}

pub fn forget_draft(conn: &Connection) -> R<()> {
    store::meta_del(conn, META_GOAL_DRAFT)
}

pub fn state(conn: &Connection) -> GoalState {
    if crate::room::policy::checklist::slot_empty(conn, target::SLOT) {
        return GoalState::None;
    }
    if target::locked_by(conn).is_some() {
        return GoalState::InFlight;
    }
    if settled_how(conn).is_some() {
        return GoalState::Settled;
    }
    GoalState::Set
}

/// A new goal is set: it starts not settled. (Cleaning the old goal's footprint is the next goal's confirm.)
pub fn begin(conn: &Connection) -> R<()> {
    store::meta_del(conn, META_GOAL_STATE)?;
    for row in store::repo_rows(conn)? {
        store::repo_set(conn, &row.repo, RepoCol::Landed, "")?;
    }
    Ok(())
}

/// The goal is over without a land: nothing is locked now. Called when a drop leaves no live task.
pub fn settle_dropped(conn: &Connection) -> R<()> {
    store::meta_set(conn, META_GOAL_STATE, "dropped")?;
    target::unlock(conn)
}

// ---- the draft the user confirms ----

/// A scope and a branch, from the chief or from the user's `/target`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalDraft {
    pub branch: String,
    pub scope: Vec<RepoId>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub by_chief: bool,
}

/// One repo of the draft, as git looks now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalRepoRow {
    pub repo: RepoId,
    pub short: String,
    /// The branch exists in this repo already.
    pub exists: bool,
    /// Existing: the branch. New: the branch this repo has checked out.
    pub from: String,
    pub base12: String,
    pub default_branch: bool,
    /// Uncommitted changes (a warning, not a refusal).
    pub dirty: bool,
    pub ok: bool,
    pub problem: String,
}

/// What a footprint of a previous goal would delete.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupRepo {
    pub repo: RepoId,
    pub short: String,
    pub worktrees: Vec<String>,
    pub branches: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupPreview {
    pub repos: Vec<CleanupRepo>,
    pub tasks: usize,
    pub queue: usize,
    pub unmerged: Vec<String>,
    pub lanes_with_context: usize,
    pub shelf_items: usize,
}

/// What the user sees in the goal overlay.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalPreview {
    pub token: String,
    pub branch: String,
    pub reason: String,
    pub by_chief: bool,
    pub rows: Vec<GoalRepoRow>,
    /// Every repo of the room, so the overlay can change the scope.
    pub available: Vec<(RepoId, String)>,
    pub cleanup: Option<CleanupPreview>,
    pub needs_default_confirm: bool,
    /// Not empty: the overlay has no Yes, and this is why.
    pub refusal: String,
}

/// Where the lanes keep their conversations and where the shelf is, for the cleanup's footprint. Both are
/// optional: a test or a room with no lane folder has none.
#[derive(Clone, Copy, Default)]
pub struct Foot<'a> {
    pub lanes_dir: Option<&'a Path>,
    pub shelf: Option<&'a Shelf>,
}

/// Lane folders under `dir` that hold a conversation.
fn lanes_with_context(dir: Option<&Path>) -> usize {
    let Some(dir) = dir else { return 0 };
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .filter(|e| e.path().is_dir() && std::fs::metadata(e.path().join("messages.jsonl")).is_ok_and(|m| m.len() > 0))
        .count()
}

/// What one repo holds of this room's goal: its lane worktrees and its `ultra/<room8>/*` branches.
pub fn repo_footprint(env: &crate::room::git::GitEnv) -> (Vec<String>, Vec<String>) {
    if !crate::gitx::is_repo(&env.repo) {
        return (Vec::new(), Vec::new());
    }
    let prefix = env.worktree_prefix();
    let worktrees = crate::gitx::worktree_list(&env.repo)
        .iter()
        .filter_map(|w| w.path.file_name().map(|n| n.to_string_lossy().into_owned()))
        .filter(|n| n.starts_with(&prefix))
        .collect();
    let branches = crate::gitx::refs_under(&env.repo, &format!("refs/heads/{}", env.branch_prefix()))
        .into_iter()
        .filter_map(|full| full.strip_prefix("refs/heads/").map(str::to_string))
        .collect();
    (worktrees, branches)
}

/// What the previous goal left behind, to be deleted when the next goal is confirmed. `None` when there
/// was no previous goal (the slot is empty and nothing was worked on). Reads git: call it at a user
/// action only.
///
/// Whenever a previous goal exists (set, or landed or dropped), a new goal clears every agent's
/// conversation and the shelf, even when that goal did no git work; the git steps run only for repos
/// that have something to delete.
pub fn footprint(conn: &Connection, room: &RoomGit, foot: Foot<'_>) -> Option<CleanupPreview> {
    let tasks = store::all_tasks(conn).unwrap_or_default();
    let queue = store::queue(conn).map(|q| q.len()).unwrap_or(0);
    let mut repos = Vec::new();
    for (id, env) in &room.repos {
        let (worktrees, branches) = repo_footprint(env);
        if !worktrees.is_empty() || !branches.is_empty() {
            repos.push(CleanupRepo { repo: id.clone(), short: room.short(id), worktrees, branches });
        }
    }
    let lanes = lanes_with_context(foot.lanes_dir);
    let shelf_items = foot.shelf.and_then(|s| s.scan("").ok()).map(|v| v.len()).unwrap_or(0);
    let worked = !tasks.is_empty() || !repos.is_empty();
    if !worked && !matches!(state(conn), GoalState::Set | GoalState::Settled) {
        return None;
    }
    let mut unmerged: Vec<String> = tasks
        .iter()
        .filter(|t| !matches!(t.phase.as_str(), store::phase::INTEGRATED | store::phase::DROPPED))
        .map(|t| format!("task {} is not merged", t.id))
        .collect();
    for row in store::repo_rows(conn).unwrap_or_default() {
        let integrated = tasks.iter().any(|t| t.repo == row.repo && t.phase == store::phase::INTEGRATED);
        if integrated && !is_landed(&row) && row.integration_branch.is_some() {
            unmerged.push(format!("integrated, not landed in {}", room.short(&row.repo)));
        }
    }
    Some(CleanupPreview { repos, tasks: tasks.len(), queue, unmerged, lanes_with_context: lanes, shelf_items })
}

/// The new goal the user confirmed, kept while the old one is cleaned up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingNewGoal {
    pub draft: GoalDraft,
    pub branch: String,
    pub scope: Vec<RepoId>,
    pub repos: BTreeMap<RepoId, RepoBase>,
}

impl PendingNewGoal {
    pub fn of(draft: &GoalDraft, goal: &GoalTarget) -> Self {
        Self { draft: draft.clone(), branch: goal.branch.clone(), scope: goal.scope.clone(), repos: goal.repos.clone() }
    }

    pub fn target(&self) -> GoalTarget {
        GoalTarget { branch: self.branch.clone(), scope: self.scope.clone(), repos: self.repos.clone() }
    }
}

pub fn pending_new_goal(conn: &Connection) -> Option<PendingNewGoal> {
    store::meta_get(conn, META_PENDING_NEW_GOAL).and_then(|t| serde_json::from_str(&t).ok())
}

/// How many goals this room has had. The first goal is 1.
pub fn goal_seq(conn: &Connection) -> u64 {
    store::meta_get(conn, META_GOAL_SEQ).and_then(|t| t.parse().ok()).unwrap_or(1)
}

/// The user said yes to a new goal over a previous one: keep the new goal and hold the team, in one
/// transaction. Nothing is deleted yet.
pub fn begin_new_goal(conn: &Connection, pending: &PendingNewGoal) -> R<()> {
    let text = serde_json::to_string(pending).map_err(|e| e.to_string())?;
    store::meta_set(conn, META_PENDING_NEW_GOAL, &text)?;
    store::meta_set(conn, "hold:goal", "1")
}

/// The journal id of the cleanup of `repo` for goal number `seq`.
pub fn cleanup_op_id(seq: u64, repo: &str) -> String {
    format!("cleanup:{seq}:{repo}")
}

/// Every cleanup op of this goal is done, or one failed. `Ok(true)` all done.
pub fn cleanup_progress(conn: &Connection) -> R<CleanupProgress> {
    let rows = crate::room::git::journal::with_prefix(conn, &format!("cleanup:{}:", goal_seq(conn)))?;
    let mut open = 0;
    let mut failed = Vec::new();
    for r in &rows {
        match r.state.as_str() {
            crate::room::git::journal::DONE => {}
            crate::room::git::journal::FAILED => failed.push((r.op.op_id.clone(), r.result.clone().unwrap_or_default())),
            _ => open += 1,
        }
    }
    // Every op of a cleanup is journaled in one go, so none open and none failed means all done (a repo with
    // nothing to delete has no op at all).
    Ok(if !failed.is_empty() {
        CleanupProgress::Failed(failed)
    } else if open == 0 {
        CleanupProgress::Done
    } else {
        CleanupProgress::Waiting
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupProgress {
    Waiting,
    Done,
    Failed(Vec<(String, String)>),
}

/// The database half of the new goal, in the caller's transaction: the old goal's tasks, queue, votes,
/// journal and bookkeeping go, its work is closed, and the new goal fills the slot with nothing locked.
pub fn reset_tables(conn: &Connection, new: &GoalTarget, now_ms: i64) -> R<()> {
    let seq = goal_seq(conn);
    for table in ["ultra_tasks", "ultra_merge_queue", "ultra_votes", "ultra_git_ops"] {
        conn.execute(&format!("DELETE FROM {table}"), []).map_err(|e| format!("room storage error: {e}"))?;
    }
    for row in store::repo_rows(conn)? {
        for col in [RepoCol::BaseBranch, RepoCol::BaseCommit, RepoCol::Integration, RepoCol::IntHead, RepoCol::TestCommand, RepoCol::Landed] {
            store::repo_set(conn, &row.repo, col, "")?;
        }
    }
    for prefix in ["hold:", "cleanup:", "avoid:", "retest:", "fail_note:", "tfail:", "tsig:", "chief_retries:", "chief_retest_seq:", "block_cause:", "outbox:"] {
        for (key, _) in store::meta_with_prefix(conn, prefix)? {
            store::meta_del(conn, &key)?;
        }
    }
    store::meta_del(conn, META_GOAL_STATE)?;
    // The old work is closed, and its key freed so a new plan may use it again.
    for id in crate::room::work::store::all_active_work_ids(conn)? {
        if let Some(work) = crate::room::work::store::work_by_id(conn, &id)? {
            for a in &work.assignments {
                if !matches!(a.status, AssignmentStatus::Completed | AssignmentStatus::Failed | AssignmentStatus::Cancelled) {
                    crate::room::work::store::cancel_assignment(conn, &a.id, "the goal was replaced by a new one")?;
                }
            }
        }
        crate::room::work::store::set_work_status(conn, &id, WorkStatus::Cancelled, Some("the goal was replaced by a new one"))?;
    }
    conn.execute("UPDATE works SET key = key || '~' || ?1 WHERE key NOT LIKE '%~%'", [seq.to_string()]).map_err(|e| format!("room storage error: {e}"))?;
    target::set_goal(conn, new, now_ms)?;
    store::meta_set(conn, META_GOAL_SEQ, &(seq + 1).to_string())?;
    store::meta_del(conn, META_PENDING_NEW_GOAL)
}

/// Look at one repo for the branch: its row and the full sha it starts from.
fn inspect(room: &RoomGit, id: &str, branch: &str) -> (GoalRepoRow, String) {
    let short = room.short(id);
    let mut row = GoalRepoRow { repo: id.to_string(), short: short.clone(), ..Default::default() };
    let Some(env) = room.env(id) else {
        row.problem = format!("There is no repo called {id} here.");
        return (row, String::new());
    };
    let dir = &env.repo;
    if !crate::gitx::is_repo(dir) {
        row.problem = format!("{short} is no longer a git repository.");
        return (row, String::new());
    }
    if crate::gitx::rev_parse(dir, "HEAD").is_none() {
        row.problem = format!("{short} has no commits yet. Make a first commit there first.");
        return (row, String::new());
    }
    if branch.starts_with('-') || crate::gitx::run_ok(dir, &["check-ref-format", "--branch", branch]).is_err() {
        row.problem = format!("'{branch}' is not a usable branch name.");
        return (row, String::new());
    }
    row.dirty = !crate::gitx::status_porcelain(dir).unwrap_or_default().is_empty();
    let sha = if crate::gitx::list_heads(dir).iter().any(|h| h == branch) {
        row.exists = true;
        row.from = branch.to_string();
        row.default_branch = crate::gitx::default_branch(dir).as_deref() == Some(branch);
        crate::gitx::rev_parse(dir, branch)
    } else {
        match crate::gitx::current_branch(dir) {
            Some(crate::gitx::Head::Branch(name)) => {
                row.from = name;
                crate::gitx::rev_parse(dir, "HEAD")
            }
            _ => {
                row.problem = format!("Switch to a branch in {short} first: it is not on one now.");
                return (row, String::new());
            }
        }
    };
    let sha = sha.unwrap_or_default();
    if sha.is_empty() {
        row.problem = format!("Cannot read where {} starts in {short}.", if row.exists { branch } else { row.from.as_str() });
        return (row, sha);
    }
    row.base12 = sha.chars().take(12).collect();
    row.ok = true;
    (row, sha)
}

/// What the draft would do, from git as it is now. Reads git: call it at a user action, never per tick.
pub fn preview(conn: &Connection, room: &RoomGit, draft: &GoalDraft, foot: Foot<'_>) -> GoalPreview {
    let mut p = GoalPreview {
        branch: draft.branch.trim().to_string(),
        reason: draft.reason.clone(),
        by_chief: draft.by_chief,
        available: room.repos.keys().map(|id| (id.clone(), room.short(id))).collect(),
        ..Default::default()
    };
    let mut scope: Vec<&RepoId> = Vec::new();
    for id in &draft.scope {
        if !scope.contains(&id) {
            scope.push(id);
        }
    }
    p.refusal = if state(conn) == GoalState::InFlight {
        goal_locked(&target::goal_of(conn).map(|g| g.branch).unwrap_or_default())
    } else if room.repos.is_empty() {
        super::NO_REPOS.to_string()
    } else if p.branch.is_empty() {
        "Give the branch a name.".to_string()
    } else if scope.is_empty() {
        "Pick at least one repo.".to_string()
    } else if let Some(id) = scope.iter().find(|id| room.env(id).is_none()) {
        format!("There is no repo called {id} here.")
    } else {
        String::new()
    };
    if p.refusal.is_empty() {
        for id in &scope {
            p.rows.push(inspect(room, id, &p.branch).0);
        }
        p.needs_default_confirm = p.rows.iter().any(|r| r.default_branch);
        if let Some(bad) = p.rows.iter().find(|r| !r.ok) {
            p.refusal = bad.problem.clone();
        }
        p.cleanup = footprint(conn, room, foot);
    }
    p
}

/// The goal for the slot: the draft checked against git now. `Err` is the refusal, in the user's words.
pub fn checked(conn: &Connection, room: &RoomGit, draft: &GoalDraft, confirm_default_branch: bool) -> R<GoalTarget> {
    let p = preview(conn, room, draft, Foot::default());
    if !p.refusal.is_empty() {
        return Err(p.refusal);
    }
    if p.needs_default_confirm && !confirm_default_branch {
        let short = p.rows.iter().find(|r| r.default_branch).map(|r| r.short.clone()).unwrap_or_default();
        return Err(format!("{} is the default branch of {short}. Confirm to build straight on it.", p.branch));
    }
    let mut repos = BTreeMap::new();
    let mut scope = Vec::new();
    for row in &p.rows {
        let (_, sha) = inspect(room, &row.repo, &p.branch);
        if sha.is_empty() {
            return Err(format!("Cannot read {} any more.", row.short));
        }
        scope.push(row.repo.clone());
        repos.insert(row.repo.clone(), RepoBase { exists: row.exists, from: row.from.clone(), base_sha: sha, default_branch: row.default_branch });
    }
    Ok(GoalTarget { branch: p.branch, scope, repos })
}

/// Resolve the names the chief gave (`*` for all, an id, or a unique short name) to repo ids.
pub fn resolve_repos(room: &RoomGit, names: &[String]) -> Result<Vec<RepoId>, String> {
    let here = || room.repos.keys().map(|id| room.short(id)).collect::<Vec<_>>().join(", ");
    let mut out: Vec<RepoId> = Vec::new();
    for name in names {
        let name = name.trim();
        if name == "*" {
            out.extend(room.repos.keys().cloned());
            continue;
        }
        let found = if room.repos.contains_key(name) {
            Some(name.to_string())
        } else {
            let hits: Vec<&RepoId> = room.repos.keys().filter(|id| room.short(id) == name || id.rsplit('/').next() == Some(name)).collect();
            if hits.len() == 1 {
                Some(hits[0].clone())
            } else {
                None
            }
        };
        match found {
            Some(id) => out.push(id),
            None => return Err(format!("unknown repo '{name}'. Repos here: {}", here())),
        }
    }
    out.dedup();
    let mut seen = Vec::new();
    out.retain(|id| {
        let fresh = !seen.contains(id);
        seen.push(id.clone());
        fresh
    });
    Ok(out)
}

// ---- tokens ----

/// What a token stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pending {
    Goal(GoalDraft),
    /// `git init` in this folder (relative to the root) at this path.
    GitInit { dir: String, path: std::path::PathBuf },
}

/// Single-use tokens, kept in the actor's memory: a yes must echo what the room showed.
#[derive(Debug, Default)]
pub struct TokenBook {
    live: Mutex<HashMap<String, (Instant, Pending)>>,
}

impl TokenBook {
    pub fn mint(&self, what: Pending) -> String {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        live.retain(|_, (at, _)| at.elapsed() < TOKEN_TTL);
        let token = format!("g{:x}-{:x}-{}", std::process::id(), nanos, live.len());
        live.insert(token.clone(), (Instant::now(), what));
        token
    }

    /// Spend `token`: what it stood for, once, within the time limit.
    pub fn redeem(&self, token: &str) -> Option<Pending> {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        live.remove(token).filter(|(at, _)| at.elapsed() < TOKEN_TTL).map(|(_, what)| what)
    }

    /// Whether `token` is still good, without spending it.
    pub fn peek(&self, token: &str) -> Option<Pending> {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        live.get(token).filter(|(at, _)| at.elapsed() < TOKEN_TTL).map(|(_, what)| what.clone())
    }

    /// Forget every goal token: a newer proposal replaces them.
    pub fn drop_goals(&self) {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        live.retain(|_, (_, what)| !matches!(what, Pending::Goal(_)));
    }

    #[cfg(test)]
    pub fn age(&self, token: &str, by: Duration) {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, _)) = live.get_mut(token) {
            *at -= by;
        }
    }
}

// ---- the chief's prompt ----

/// The add-on to the chief's prompt for the goal's state: no goal, or the goal that holds. Rendered at
/// every chief run, so it follows the state at the next turn.
pub fn chief_addon(conn: &Connection, registry: &Registry) -> Option<String> {
    let room = super::room_of(conn);
    let short = |id: &str| room.as_ref().map_or_else(|| id.to_string(), |r| r.short(id));
    match state(conn) {
        GoalState::None => {
            let repos = match &room {
                Some(r) if !r.repos.is_empty() => r.repos.keys().map(|id| short(id)).collect::<Vec<_>>().join(", "),
                _ => "none yet (this folder is not a git repo; you may call propose_git_init)".to_string(),
            };
            registry.render("chief_no_goal", &[("repos", &repos)]).ok()
        }
        st => {
            let goal = target::goal_of(conn)?;
            let scope = goal.scope.iter().map(|id| short(id)).collect::<Vec<_>>().join(", ");
            let state_text = match st {
                GoalState::InFlight => "in flight (locked: land or drop it before changing the goal)".to_string(),
                GoalState::Settled => match settled_how(conn) {
                    Some("landed") => "landed".to_string(),
                    _ => "dropped, integrated work kept".to_string(),
                },
                _ => "confirmed, no plan yet".to_string(),
            };
            let tasks = store::all_tasks(conn).unwrap_or_default();
            let plan = if tasks.is_empty() {
                "no plan yet".to_string()
            } else {
                format!("{} tasks, {} integrated", tasks.len(), tasks.iter().filter(|t| t.phase == store::phase::INTEGRATED).count())
            };
            registry.render("chief_goal", &[("branch", &goal.branch), ("scope", &scope), ("state", &state_text), ("plan", &plan)]).ok()
        }
    }
}
