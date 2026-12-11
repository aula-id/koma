//! The swarm's stepper: one deterministic pass over the plan, inside the
//! reconcile transaction. It emits Effects only, and the same database state
//! always gives the same Effects.
//!
//! Each pass, for the active goal's tasks:
//! 1. a coder's finished run becomes a `CommitLane` op (never the model's git);
//! 2. a committed task is reviewed by someone who is not its author, and a
//!    rejection (a reviewer's, or the daemon's ownership check) sends it back;
//! 3. queued tasks whose dependencies are integrated go to idle coders, up to
//!    `max_parallel_code`, each through a `PrepareLane` op.
//!
//! A coder whose task is in review, rework, testing, conflict or merging still
//! holds its worktree and is not eligible for fan-out.
//!
//! The target slot is read in this same transaction before any journal row is
//! written, so a refused step leaves no orphan `intent`.

use std::collections::HashSet;

use rusqlite::Connection;
use serde_json::json;

use super::store::{self, phase, Task};
use super::{code_key, cfg, env_for, latest_code, review_key, reviews_of, room_of, task_env, R};
use crate::room::git::{journal, GitKind, GitOp};
use crate::room::policy::{checklist, target, SlotDecl};
use crate::room::registry::Registry;
use crate::room::types::{AssignmentKind, AssignmentStatus, Outcome};
use crate::room::work::model::{Assignment, Work};
use crate::room::work::store::{insert_assignment, new_id};
use crate::room::work::{Audience, Effect};

const SLOTS: [SlotDecl; 1] = [SlotDecl { id: target::SLOT, hard: true }];

pub struct StepCtx<'a> {
    pub conn: &'a Connection,
    pub shelf: &'a crate::room::shelf::Shelf,
    pub registry: &'a Registry,
    pub work: &'a Work,
    pub lane_idle: &'a dyn Fn(&str) -> bool,
}

/// Start `assignment` and say so.
pub fn start(registry: &Registry, work: &Work, assignment: Assignment) -> Vec<Effect> {
    vec![
        Effect::Visible {
            author: "chief".to_string(),
            text: format!("Assignment for {}: {}", registry.display_of(&assignment.avatar), assignment.prompt.lines().next().unwrap_or("")),
            nonce: format!("ultra-dispatch:{}:{}", work.id, assignment.dispatch_key),
            work_id: work.id.clone(),
            audience: Audience::Team,
        },
        Effect::StartLane { assignment, goal: work.prompt.clone() },
    ]
}

/// ` (repo)` when the goal spans more than one repo, so a note says where the task lives; empty otherwise.
pub fn repo_tag(conn: &Connection, t: &Task) -> String {
    let rows = store::repo_rows(conn).unwrap_or_default();
    if rows.len() < 2 {
        return String::new();
    }
    let last = |s: &str| s.rsplit('/').next().unwrap_or(s).to_string();
    let name = match rows.iter().find(|r| r.repo == t.repo) {
        Some(r) if r.repo == crate::room::git::DOT => last(&r.path),
        _ => last(&t.repo),
    };
    format!(" ({name})")
}

/// A progress line for one task: posted once per `step` and `round` of that task.
pub fn task_note(t: &Task, step: &str, round: &str, text: String) -> Effect {
    Effect::note(&t.work_id, format!("ultra-note:{step}:{}:{round}", t.id), text)
}

/// Insert a new assignment for `avatar`.
pub fn new_assignment(conn: &Connection, work: &Work, avatar: &str, kind: AssignmentKind, key: &str, prompt: String) -> R<Assignment> {
    let a = Assignment {
        id: new_id(),
        work_id: work.id.clone(),
        dispatch_key: key.to_string(),
        avatar: avatar.to_string(),
        kind,
        prompt,
        reviews_id: None,
        status: AssignmentStatus::Queued,
        result: None,
        outcome: None,
        references: Vec::new(),
    };
    insert_assignment(conn, &a)?;
    Ok(a)
}

/// Who a block flag names: the room and the task in its text, never the coder the task was with.
pub const ROOM: &str = "room";

/// The severity of a flag that reports a task block (see `Effect::Flag` in the actor).
pub const BLOCK_FLAG: &str = "block";

/// A block flag. It starts no turn of its own: the blocked task wakes the chief, and the flag rides in that turn.
fn flag(avatar: &str, note: String) -> Effect {
    Effect::Flag { avatar: avatar.to_string(), severity: BLOCK_FLAG.to_string(), note }
}

/// The first coder prompt of a task.
pub fn code_prompt(t: &Task, branch: &str) -> String {
    format!(
        "Task {id}: {title}\n\n{spec}\n\nYou own these paths and may change only them: {owned}.\nYou work in your own git worktree on branch {branch}; your working directory is already inside it. You have no git: do not stage, commit, branch or switch. The room commits for you when you call group_task_complete. Run the tests that cover your change, say what you ran, and call group_task_complete once.",
        id = t.id,
        title = t.title,
        spec = t.spec,
        owned = if t.owned_paths.is_empty() { "(any)".to_string() } else { t.local_paths().join(", ") },
    )
}

/// One pass. See the module docs.
pub fn step(c: &StepCtx<'_>) -> R<Vec<Effect>> {
    // Gate 3: with the slot empty nothing is journaled and nothing is emitted.
    if checklist::refusal(c.conn, &SLOTS).is_some() {
        return Ok(Vec::new());
    }
    if room_of(c.conn).is_none() {
        return Ok(Vec::new());
    }
    let cfg = cfg(c.registry);
    let tasks = store::tasks_of(c.conn, &c.work.id)?;
    let holds = super::user::Holds::load(c.conn)?;
    let mut used: HashSet<String> = HashSet::new();
    let mut fx = cleanup(c)?;
    for t in &tasks {
        // A task the user holds gets nothing new: no commit, no review, no rework.
        if holds.has(&t.id) {
            continue;
        }
        match t.phase.as_str() {
            phase::CODING | phase::REWORK => fx.extend(code_complete(c, t)?),
            phase::REVIEW => fx.extend(review(c, t, &cfg, &mut used)?),
            _ => {}
        }
    }
    fx.extend(super::gate::step(c, &cfg, &mut used)?);
    fx.extend(fan_out(c, &cfg, &mut used, &holds)?);
    Ok(fx)
}

/// How many times the cleanup of a dropped or retried task is tried before the chief is told.
const CLEANUP_TRIES: usize = 3;

/// A dropped or retried task's author still holds its worktree and its branch exists: free them, once
/// nothing of the task is in flight and the author's lane is idle. Journaled like every other write.
fn cleanup(c: &StepCtx<'_>) -> R<Vec<Effect>> {
    let rows = store::meta_with_prefix(c.conn, super::user::CLEANUP)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut fx = Vec::new();
    for (key, author) in rows {
        let task = key.trim_start_matches(super::user::CLEANUP).to_string();
        // The repo the task lives in; a task row that is gone leaves the single repo `.`.
        let repo = store::task(c.conn, &task)?.map_or_else(|| crate::room::git::DOT.to_string(), |t| t.repo);
        let env = env_for(c.conn, &repo).ok_or("no repository")?;
        if super::user::open_ops(c.conn, &task) > 0 || (!author.is_empty() && !(c.lane_idle)(&author)) {
            continue;
        }
        let prefix = format!("drop:{task}:");
        let tried = journal::with_prefix(c.conn, &prefix)?;
        if tried.iter().any(|r| r.state == journal::INTENT) {
            continue;
        }
        let failed = tried.iter().filter(|r| r.state == journal::FAILED).count();
        if failed >= CLEANUP_TRIES {
            continue;
        }
        let to = super::gate::int_head(c.conn, &repo).or_else(|| store::repo_get(c.conn, &repo, store::RepoCol::BaseCommit)).unwrap_or_default();
        let op = GitOp {
            op_id: format!("{prefix}{}", tried.len() + 1),
            kind: GitKind::ReleaseLane,
            args: json!({
                "task": task,
                "worktree": env.lane_worktree_name(&c.registry.alias_of(&author)),
                "branch": env.task_branch(&task),
                "to": to,
            }),
        }
        .in_repo(&repo);
        if author.is_empty() {
            // Nothing was ever checked out for it: only the branch can be left.
            store::meta_del(c.conn, &key)?;
            continue;
        }
        if journal::insert_intent(c.conn, &op)? {
            fx.push(Effect::Git(op));
        }
    }
    Ok(fx)
}

/// A finished coder run becomes a commit op; a run that ended without a pass blocks the task.
fn code_complete(c: &StepCtx<'_>, t: &Task) -> R<Vec<Effect>> {
    let Some((n, a)) = latest_code(c.work, &t.id) else { return Ok(Vec::new()) };
    if a.status.is_pending() {
        return Ok(Vec::new());
    }
    let owner = t.owner.clone().unwrap_or_default();
    if a.status != AssignmentStatus::Completed || a.outcome != Some(Outcome::Passed) {
        let why = format!("the run of {} on task {} ended without a passing result ({:?}, {:?}).", owner, t.id, a.status, a.outcome);
        store::block_for(c.conn, &t.id, &why, store::BlockCause::Coder)?;
        return Ok(vec![flag(ROOM, why)]);
    }
    let op_id = format!("commit:{}:{n}", t.id);
    if journal::exists(c.conn, &op_id) {
        return Ok(Vec::new());
    }
    let env = task_env(c.conn, t).ok_or("no repository")?;
    let op = GitOp {
        op_id,
        kind: GitKind::CommitLane,
        args: json!({
            "task": t.id,
            "avatar": owner,
            "worktree": env.lane_worktree_name(&c.registry.alias_of(&owner)),
            "title": t.title,
            "base": t.base_commit,
            "owned_paths": t.local_paths(),
        }),
    }
    .in_repo(&t.repo);
    journal::insert_intent(c.conn, &op)?;
    Ok(vec![Effect::Git(op)])
}

/// The reviewer's turn, or the author's rework, or the next phase.
fn review(c: &StepCtx<'_>, t: &Task, cfg: &super::Cfg, used: &mut HashSet<String>) -> R<Vec<Effect>> {
    let round = t.review_round;
    let votes = store::votes(c.conn, &t.id, round)?;
    let rejects: Vec<&(String, String, String)> = votes.iter().filter(|v| v.1 == "reject").collect();
    if !rejects.is_empty() {
        let must_fix = must_fix_of(c, &t.id, &rejects);
        let mut fx = vec![task_note(t, "review-failed", &round.to_string(), format!("{} needs changes from review", t.id))];
        fx.extend(rework(c, t, cfg, must_fix, Cause::Review)?);
        return Ok(fx);
    }
    let reviews = reviews_of(c.work, &t.id, round);
    if reviews.iter().any(|a| a.status.is_pending()) {
        return Ok(Vec::new());
    }
    let approvals = votes.iter().filter(|v| v.1 == "approve").count();
    if approvals >= cfg.quorum {
        store::set_phase(c.conn, &t.id, phase::REVIEW_PASSED)?;
        return Ok(vec![task_note(t, "reviewed", &t.head12(), format!("{} passed review", t.id))]);
    }
    if reviews.len() >= 4 {
        let why = format!("reviewers ended {} times on task {} without a verdict.", reviews.len(), t.id);
        store::block_for(c.conn, &t.id, &why, store::BlockCause::Review)?;
        return Ok(vec![flag(ROOM, why)]);
    }
    // Independence: never the author, and never someone who already voted this round.
    let roles = crate::room::policy::resolve(&c.registry.preset.workflow)
        .map(|p| p.roles_for(AssignmentKind::Review, c.registry))
        .unwrap_or_default();
    let author = t.owner.clone().unwrap_or_default();
    let voted: Vec<&str> = votes.iter().map(|v| v.0.as_str()).collect();
    let reviewer = c
        .registry
        .order
        .iter()
        .filter(|id| c.registry.avatar(id).is_some_and(|a| roles.contains(&a.role)))
        .find(|id| **id != author && !voted.contains(&id.as_str()) && !used.contains(id.as_str()) && (c.lane_idle)(id));
    let Some(reviewer) = reviewer else { return Ok(Vec::new()) };
    used.insert(reviewer.clone());
    let head12 = t.head12();
    let rkey = super::review_record_key(&t.id, &head12);
    let owned = if t.owned_paths.is_empty() { "(any)".to_string() } else { t.local_paths().join(", ") };
    let round_text = round.to_string();
    let prompt = c
        .registry
        .render(
            "review",
            &[
                ("task", &t.id),
                ("title", &t.title),
                ("spec", &t.spec),
                ("owned_paths", &owned),
                ("branch", t.branch.as_deref().unwrap_or("")),
                ("head", t.head_commit.as_deref().unwrap_or("")),
                ("diff_key", &super::diff_key(&t.id, &head12)),
                ("review_key", &rkey),
                ("round", &round_text),
            ],
        )
        .map_err(|e| e.to_string())?;
    let a = new_assignment(c.conn, c.work, reviewer, AssignmentKind::Review, &review_key(&t.id, round, reviews.len() + 1), prompt)?;
    Ok(start(c.registry, c.work, a))
}

/// The things to fix, from the rejecting votes: a reviewer's `must_fix` on the shelf, or the daemon's own finding.
pub(super) fn must_fix_of(c: &StepCtx<'_>, task: &str, rejects: &[&(String, String, String)]) -> Vec<String> {
    rejects.iter().flat_map(|(voter, _, record)| must_fix_for(c.shelf, task, voter, record)).collect()
}

/// The things one rejecting vote asks to fix.
pub(super) fn must_fix_for(shelf: &crate::room::shelf::Shelf, task: &str, voter: &str, record: &str) -> Vec<String> {
    if let Some(text) = record.strip_prefix("auto:") {
        return vec![text.to_string()];
    }
    let mut out = Vec::new();
    let body: Option<serde_json::Value> = shelf.peek(record).ok().flatten().and_then(|e| e.content).and_then(|t| serde_json::from_str(&t).ok());
    let mut found = false;
    if let Some(body) = &body {
        for item in body.get("must_fix").and_then(serde_json::Value::as_array).into_iter().flatten().filter_map(serde_json::Value::as_str) {
            out.push(item.to_string());
            found = true;
        }
        if let Some(notes) = body.get("notes").and_then(serde_json::Value::as_str).filter(|n| !n.trim().is_empty()) {
            out.push(format!("reviewer notes: {notes}"));
            found = true;
        }
    }
    if !found {
        out.push(format!("{voter} rejected task {task}: see shelf item {record}"));
    }
    out
}

/// Why a task goes back to its author. Each cause has its own count and its own limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// A reviewer's rejection, or the daemon's ownership check.
    Review,
    /// The project's tests, or the tester, failed on the task.
    Tests,
}

/// A rejected task goes back to its author for another run, or blocks past the limit. The review
/// round counts every return; the failures of the tests are counted apart (`tfail:`), so the rejections
/// are the rounds that are not test failures, and a failing test run never uses up a review.
pub(super) fn rework(c: &StepCtx<'_>, t: &Task, cfg: &super::Cfg, must_fix: Vec<String>, cause: Cause) -> R<Vec<Effect>> {
    let next = t.review_round + 1;
    let owner = t.owner.clone().unwrap_or_default();
    let test_fails = super::chief_view::test_failures(c.conn, &t.id);
    let (count, what) = match cause {
        Cause::Review => (next.saturating_sub(test_fails), "was rejected"),
        Cause::Tests => (test_fails + 1, "failed its tests"),
    };
    if count > cfg.max_review_rounds {
        let why = format!("task {} {what} {} times (limit {}): {}", t.id, count, cfg.max_review_rounds, must_fix.join("; "));
        let kind = if matches!(cause, Cause::Tests) { store::BlockCause::Tests } else { store::BlockCause::Review };
        store::block_for(c.conn, &t.id, &why, kind)?;
        return Ok(vec![flag(ROOM, why)]);
    }
    if cause == Cause::Tests {
        store::meta_set(c.conn, &format!("tfail:{}", t.id), &count.to_string())?;
    }
    store::set_review_round(c.conn, &t.id, next)?;
    store::set_phase(c.conn, &t.id, phase::REWORK)?;
    let n = latest_code(c.work, &t.id).map_or(0, |(n, _)| n) + 1;
    let list = must_fix.iter().map(|m| format!("- {m}")).collect::<Vec<_>>().join("\n");
    let round_text = next.to_string();
    let prompt = c
        .registry
        .render("rework", &[("task", &t.id), ("title", &t.title), ("must_fix", &list), ("round", &round_text)])
        .map_err(|e| e.to_string())?;
    let a = new_assignment(c.conn, c.work, &owner, AssignmentKind::Code, &code_key(&t.id, n), prompt)?;
    Ok(start(c.registry, c.work, a))
}

/// How many stepper passes a task waits for its preferred coder, while another coder sits idle,
/// before any free coder may take it. Counted in passes, not time (one pass per reconcile tick,
/// about a second), so the same database state always gives the same assignment and a test only
/// has to call `step` in a loop. A pass where no other coder is idle does not count: nothing is
/// wasted by waiting then.
pub const PREFER_WAIT_ROUNDS: u32 = 120;

/// The coder lanes of this room, in lineup order: avatars whose role takes code assignments.
pub(super) fn coder_ids(registry: &crate::room::registry::Registry) -> Vec<String> {
    let roles = crate::room::policy::resolve(&registry.preset.workflow)
        .map(|p| p.roles_for(AssignmentKind::Code, registry))
        .unwrap_or_default();
    registry.order.iter().filter(|id| registry.avatar(id).is_some_and(|a| roles.contains(&a.role))).cloned().collect()
}

/// Queued tasks whose dependencies are integrated go to idle coders.
fn fan_out(c: &StepCtx<'_>, cfg: &super::Cfg, used: &mut HashSet<String>, holds: &super::user::Holds) -> R<Vec<Effect>> {
    let Some(room) = room_of(c.conn) else { return Ok(Vec::new()) };
    let tasks = store::tasks_of(c.conn, &c.work.id)?;
    let active = |t: &Task| t.owner.is_some() && matches!(t.phase.as_str(), phase::QUEUED | phase::CODING | phase::REWORK);
    let coding = tasks.iter().filter(|t| active(t)).count();
    let mut free = cfg.max_parallel_code.saturating_sub(coding);
    if free == 0 {
        return Ok(Vec::new());
    }
    // A short machine starts no new coder: the queued tasks wait for the next pass, nothing fails.
    if crate::room::heavy::hold_new_coder(tasks.iter().filter(|t| t.owner.is_some() && matches!(t.phase.as_str(), phase::CODING | phase::REWORK)).count()) {
        return Ok(Vec::new());
    }
    // Paths are relative to their repo, so two paths clash only in the same repo.
    let running_paths: Vec<(&String, &String)> = tasks.iter().filter(|t| t.holds() || active(t)).flat_map(|t| t.owned_paths.iter().map(move |p| (&t.repo, p))).collect();
    let integrated = |id: &str| tasks.iter().any(|t| t.id == id && t.phase == phase::INTEGRATED);
    // A task still being freed (dropped or retried) is not cut again until its old branch is gone.
    let cleaning: Vec<(String, String)> = store::meta_with_prefix(c.conn, super::user::CLEANUP)?
        .into_iter()
        .map(|(k, who)| (k.trim_start_matches(super::user::CLEANUP).to_string(), who))
        .collect();
    let mut ready: Vec<&Task> = tasks
        .iter()
        .filter(|t| t.phase == phase::QUEUED && t.owner.is_none() && !holds.has(&t.id) && super::gate::int_head(c.conn, &t.repo).is_some() && !cleaning.iter().any(|(id, _)| *id == t.id) && t.depends_on.iter().all(|d| integrated(d)))
        .collect();
    // Prefer tasks that do not overlap running ones; plan order otherwise.
    ready.sort_by_key(|t| {
        let clash = t.owned_paths.iter().any(|p| running_paths.iter().any(|(repo, r)| **repo == t.repo && crate::room::policy::paths::overlaps(p, r)));
        (clash, store::meta_get(c.conn, &format!("{}{}", super::user::PREFER, t.id)).is_none(), t.seq)
    });
    // A lane whose task just landed is still being freed (reset, detached, its branch deleted): not yet idle.
    let releasing = |t: &Task| t.phase == phase::INTEGRATED && journal::state_of(c.conn, &format!("release:{}", t.id)).as_deref() == Some(journal::INTENT);
    let mut holders: HashSet<&str> = tasks.iter().filter(|t| t.holds() || active(t) || releasing(t)).filter_map(|t| t.owner.as_deref()).collect();
    holders.extend(cleaning.iter().map(|(_, who)| who.as_str()).filter(|who| !who.is_empty()));
    let roles = crate::room::policy::resolve(&c.registry.preset.workflow)
        .map(|p| p.roles_for(AssignmentKind::Code, c.registry))
        .unwrap_or_default();
    let mut fx = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();
    let coders: Vec<&String> = c.registry.order.iter().filter(|id| c.registry.avatar(id).is_some_and(|a| roles.contains(&a.role))).collect();
    for t in ready {
        if free == 0 {
            break;
        }
        // A retried task prefers another coder than the one it failed with; it goes back to the same
        // one only when there is no other coder in the team at all.
        let avoid = store::meta_get(c.conn, &format!("{}{}", super::user::AVOID, t.id));
        let is_free = |id: &String| !holders.contains(id.as_str()) && !taken.contains(id.as_str()) && !used.contains(id.as_str()) && (c.lane_idle)(id);
        let free_coder = |skip: Option<&str>| coders.iter().copied().find(|id| Some(id.as_str()) != skip && is_free(id));
        // The chief's preferred coder counts only while it is still a coder, and the avoid rule
        // wins: a retried task does not go back to the coder it failed with when another exists.
        let prefer = store::meta_get(c.conn, &format!("{}{}", super::user::PREFER, t.id))
            .and_then(|p| coders.iter().copied().find(|id| **id == p))
            .filter(|p| !(avoid.as_deref() == Some(p.as_str()) && coders.iter().any(|id| id.as_str() != p.as_str())));
        let coder = match (prefer, avoid.as_deref()) {
            (Some(p), _) if is_free(p) => Some(p),
            (Some(_), a) => {
                // Busy: wait for it while nothing else is lost, then let any free coder take the task.
                let Some(other) = free_coder(a.filter(|a| coders.iter().any(|id| id.as_str() != *a))) else { continue };
                let wait_key = format!("{}{}", super::user::PREFER_WAIT, t.id);
                let waited = store::meta_get(c.conn, &wait_key).and_then(|n| n.parse::<u32>().ok()).unwrap_or(0) + 1;
                if waited < PREFER_WAIT_ROUNDS {
                    store::meta_set(c.conn, &wait_key, &waited.to_string())?;
                    continue;
                }
                Some(other)
            }
            (None, Some(a)) if coders.iter().any(|id| id.as_str() != a) => match free_coder(Some(a)) {
                Some(id) => Some(id),
                None => continue,
            },
            (None, _) => free_coder(None),
        };
        let Some(coder) = coder else { break };
        // The integration branch of the task's repo exists (the filter above), so its env exists too.
        let Some(env) = room.env(&t.repo) else { continue };
        let attempt = journal::with_prefix(c.conn, &format!("prepare:{}:", t.id))?.len() + 1;
        let op = GitOp {
            op_id: format!("prepare:{}:{attempt}", t.id),
            kind: GitKind::PrepareLane,
            args: json!({ "task": t.id, "avatar": coder, "worktree": env.lane_worktree_name(&c.registry.alias_of(coder)) }),
        }
        .in_repo(&t.repo);
        store::assign(c.conn, &t.id, coder, &env.task_branch(&t.id))?;
        store::meta_del(c.conn, &format!("{}{}", super::user::AVOID, t.id))?;
        store::meta_del(c.conn, &format!("{}{}", super::user::PREFER_WAIT, t.id))?;
        journal::insert_intent(c.conn, &op)?;
        taken.insert(coder.clone());
        used.insert(coder.clone());
        free -= 1;
        fx.push(Effect::Git(op));
    }
    Ok(fx)
}
