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
use super::{code_key, cfg, env_of, latest_code, review_key, reviews_of, R};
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

fn flag(avatar: &str, note: String) -> Effect {
    Effect::Flag { avatar: avatar.to_string(), severity: "warn".to_string(), note }
}

/// The first coder prompt of a task.
pub fn code_prompt(t: &Task, branch: &str) -> String {
    format!(
        "Task {id}: {title}\n\n{spec}\n\nYou own these paths and may change only them: {owned}.\nYou work in your own git worktree on branch {branch}; your working directory is already inside it. You have no git: do not stage, commit, branch or switch. The room commits for you when you call group_task_complete. Run the tests that cover your change, say what you ran, and call group_task_complete once.",
        id = t.id,
        title = t.title,
        spec = t.spec,
        owned = if t.owned_paths.is_empty() { "(any)".to_string() } else { t.owned_paths.join(", ") },
    )
}

/// One pass. See the module docs.
pub fn step(c: &StepCtx<'_>) -> R<Vec<Effect>> {
    // Gate 3: with the slot empty nothing is journaled and nothing is emitted.
    if checklist::refusal(c.conn, &SLOTS).is_some() {
        return Ok(Vec::new());
    }
    let Some(_env) = env_of(c.conn) else { return Ok(Vec::new()) };
    let cfg = cfg(c.registry);
    let tasks = store::tasks_of(c.conn, &c.work.id)?;
    let mut used: HashSet<String> = HashSet::new();
    let mut fx = Vec::new();
    for t in &tasks {
        match t.phase.as_str() {
            phase::CODING | phase::REWORK => fx.extend(code_complete(c, t)?),
            phase::REVIEW => fx.extend(review(c, t, &cfg, &mut used)?),
            _ => {}
        }
    }
    fx.extend(super::gate::step(c, &cfg, &mut used)?);
    fx.extend(fan_out(c, &cfg, &mut used)?);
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
        let why = format!("{} ended its run on task {} without a passing result ({:?}, {:?}).", owner, t.id, a.status, a.outcome);
        store::block(c.conn, &t.id, &why)?;
        return Ok(vec![flag(&owner, why)]);
    }
    let op_id = format!("commit:{}:{n}", t.id);
    if journal::exists(c.conn, &op_id) {
        return Ok(Vec::new());
    }
    let env = env_of(c.conn).ok_or("no repository")?;
    let op = GitOp {
        op_id,
        kind: GitKind::CommitLane,
        args: json!({
            "task": t.id,
            "avatar": owner,
            "worktree": env.lane_worktree_name(&c.registry.alias_of(&owner)),
            "title": t.title,
            "base": t.base_commit,
            "owned_paths": t.owned_paths,
        }),
    };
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
        return rework(c, t, cfg, must_fix);
    }
    let reviews = reviews_of(c.work, &t.id, round);
    if reviews.iter().any(|a| a.status.is_pending()) {
        return Ok(Vec::new());
    }
    let approvals = votes.iter().filter(|v| v.1 == "approve").count();
    if approvals >= cfg.quorum {
        store::set_phase(c.conn, &t.id, phase::REVIEW_PASSED)?;
        return Ok(vec![Effect::Visible {
            author: "chief".to_string(),
            text: format!("Task {} passed review.", t.id),
            nonce: format!("ultra-reviewed:{}:{}:{}", c.work.id, t.id, t.head12()),
            work_id: c.work.id.clone(),
            audience: Audience::Team,
        }]);
    }
    if reviews.len() >= 4 {
        let why = format!("reviewers ended {} times on task {} without a verdict.", reviews.len(), t.id);
        store::block(c.conn, &t.id, &why)?;
        return Ok(vec![flag("code-reviewer", why)]);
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
    let owned = if t.owned_paths.is_empty() { "(any)".to_string() } else { t.owned_paths.join(", ") };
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
    let mut out = Vec::new();
    for (voter, _, record) in rejects {
        if let Some(text) = record.strip_prefix("auto:") {
            out.push(text.to_string());
            continue;
        }
        let body: Option<serde_json::Value> = c.shelf.peek(record).ok().flatten().and_then(|e| e.content).and_then(|t| serde_json::from_str(&t).ok());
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
    }
    out
}

/// A rejected task goes back to its author for another run, or blocks past the limit.
pub(super) fn rework(c: &StepCtx<'_>, t: &Task, cfg: &super::Cfg, must_fix: Vec<String>) -> R<Vec<Effect>> {
    let next = t.review_round + 1;
    let owner = t.owner.clone().unwrap_or_default();
    if next > cfg.max_review_rounds {
        let why = format!("task {} was rejected {} times (limit {}): {}", t.id, next, cfg.max_review_rounds, must_fix.join("; "));
        store::block(c.conn, &t.id, &why)?;
        return Ok(vec![flag(&owner, why)]);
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

/// Queued tasks whose dependencies are integrated go to idle coders.
fn fan_out(c: &StepCtx<'_>, cfg: &super::Cfg, used: &mut HashSet<String>) -> R<Vec<Effect>> {
    let env = env_of(c.conn).ok_or("no repository")?;
    // The integration branch must exist before a lane is cut from it.
    let integration_ready = journal::with_prefix(c.conn, "integration:")?.iter().any(|r| r.state == journal::DONE);
    if !integration_ready {
        return Ok(Vec::new());
    }
    let tasks = store::tasks_of(c.conn, &c.work.id)?;
    let active = |t: &Task| t.owner.is_some() && matches!(t.phase.as_str(), phase::QUEUED | phase::CODING | phase::REWORK);
    let coding = tasks.iter().filter(|t| active(t)).count();
    let mut free = cfg.max_parallel_code.saturating_sub(coding);
    if free == 0 {
        return Ok(Vec::new());
    }
    let running_paths: Vec<&String> = tasks.iter().filter(|t| t.holds() || active(t)).flat_map(|t| t.owned_paths.iter()).collect();
    let integrated = |id: &str| tasks.iter().any(|t| t.id == id && t.phase == phase::INTEGRATED);
    let mut ready: Vec<&Task> = tasks
        .iter()
        .filter(|t| t.phase == phase::QUEUED && t.owner.is_none() && t.depends_on.iter().all(|d| integrated(d)))
        .collect();
    // Prefer tasks that do not overlap running ones; plan order otherwise.
    ready.sort_by_key(|t| {
        let clash = t.owned_paths.iter().any(|p| running_paths.iter().any(|r| crate::room::policy::paths::overlaps(p, r)));
        (clash, t.seq)
    });
    // A lane whose task just landed is still being freed (reset, detached, its branch deleted): not yet idle.
    let releasing = |t: &Task| t.phase == phase::INTEGRATED && journal::state_of(c.conn, &format!("release:{}", t.id)).as_deref() == Some(journal::INTENT);
    let holders: HashSet<&str> = tasks.iter().filter(|t| t.holds() || active(t) || releasing(t)).filter_map(|t| t.owner.as_deref()).collect();
    let roles = crate::room::policy::resolve(&c.registry.preset.workflow)
        .map(|p| p.roles_for(AssignmentKind::Code, c.registry))
        .unwrap_or_default();
    let mut fx = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();
    for t in ready {
        if free == 0 {
            break;
        }
        let coder = c
            .registry
            .order
            .iter()
            .filter(|id| c.registry.avatar(id).is_some_and(|a| roles.contains(&a.role)))
            .find(|id| !holders.contains(id.as_str()) && !taken.contains(id.as_str()) && !used.contains(id.as_str()) && (c.lane_idle)(id));
        let Some(coder) = coder else { break };
        let attempt = journal::with_prefix(c.conn, &format!("prepare:{}:", t.id))?.len() + 1;
        let op = GitOp {
            op_id: format!("prepare:{}:{attempt}", t.id),
            kind: GitKind::PrepareLane,
            args: json!({ "task": t.id, "avatar": coder, "worktree": env.lane_worktree_name(&c.registry.alias_of(coder)) }),
        };
        store::assign(c.conn, &t.id, coder, &env.task_branch(&t.id))?;
        journal::insert_intent(c.conn, &op)?;
        taken.insert(coder.clone());
        used.insert(coder.clone());
        free -= 1;
        fx.push(Effect::Git(op));
    }
    Ok(fx)
}
