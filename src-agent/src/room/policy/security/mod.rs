//! The security room's policy: the rules the coordinator, clerk and dispatcher
//! used to hard-wire, moved here unchanged. Probes by the Labs, verification by
//! the Reviewer, a report by the Reporter, a finish only after all of it.

pub mod audit;
pub mod dispatch;
pub mod finish;

use rusqlite::Connection;
use serde_json::{json, Value};

use super::{BatchCtx, Draft, DispatchCtx, FinishCtx, Gate, GitMode, GoalCtx, GoalPlan, ItemCtx, PresetPolicy, SlotDecl, R};
use crate::room::browse::Browse;
use crate::room::clerk::{AuditInput, Finding};
use crate::room::registry::Registry;
use crate::room::shelf::{Shelf, ShelfEntry};
use crate::room::trajectory::gate;
use crate::room::types::{
    covers_references, AssignmentKind, AssignmentStatus, Outcome, Reference, WorkStatus,
};
use crate::room::work::goals::open_goals_of;
use crate::room::work::model::{Assignment, ReviewItem, ReviewStatus, Work};
use crate::room::work::queue::enqueue_claim;
use crate::room::work::store;
use crate::room::work::Effect;

/// The roles a lane may have to take an assignment at all.
pub const SPECIALISTS: [&str; 7] = ["red", "re", "reviewer", "researcher", "reporter", "builder", "blue"];

const KINDS: [AssignmentKind; 5] = [
    AssignmentKind::Probe,
    AssignmentKind::Investigation,
    AssignmentKind::Verification,
    AssignmentKind::Report,
    AssignmentKind::Execution,
];

pub fn is_production_done(a: &Assignment) -> bool {
    a.kind.is_production() && a.status == AssignmentStatus::Completed && a.outcome == Some(Outcome::Passed)
}

pub fn is_result_ref(key: &str) -> bool {
    ["claim/", "claims/", "evidence/", "results/", "findings/"].iter().any(|p| key.starts_with(p))
}

pub struct SecurityPolicy;

impl PresetPolicy for SecurityPolicy {
    fn id(&self) -> &'static str {
        "security"
    }

    fn kinds(&self) -> &[AssignmentKind] {
        &KINDS
    }

    fn roles_for(&self, kind: AssignmentKind, registry: &Registry) -> Vec<String> {
        registry.preset.routing.get(kind.as_str()).cloned().unwrap_or_default()
    }

    fn refusal(&self, kind: AssignmentKind, registry: &Registry) -> String {
        registry
            .preset
            .messages
            .get(kind.as_str())
            .cloned()
            .unwrap_or_else(|| format!("No role may take {}", kind.as_str()))
    }

    fn is_production(&self, kind: AssignmentKind) -> bool {
        kind.is_production()
    }

    fn may_reference(&self, kind: AssignmentKind) -> bool {
        kind.may_reference()
    }

    fn writes_code(&self, _kind: AssignmentKind) -> bool {
        false
    }

    fn specialists(&self) -> &[&'static str] {
        &SPECIALISTS
    }

    fn check_goal(&self, c: &GoalCtx<'_>) -> R<GoalPlan> {
        let follow_up_probe = c.previous.is_some()
            && c.batch.iter().all(|a| matches!(a.kind, AssignmentKind::Probe | AssignmentKind::Investigation));
        if let Some(prev) = c.previous {
            let only_follow_ups = c
                .batch
                .iter()
                .all(|a| matches!(a.kind, AssignmentKind::Verification | AssignmentKind::Report) || a.retry_of.is_some());
            if prev.prompt != c.goal && !follow_up_probe && !only_follow_ups {
                return Err(format!(
                    "Goal key '{}' already names different work. Continue its original goal or finish it before starting another goal.",
                    c.goal_key
                ));
            }
            if prev.status != WorkStatus::Active {
                return Err(format!("Goal '{}' is closed. Pick a new goal_key for follow-up work.", c.goal_key));
            }
        }
        if let Some(act) = c.active {
            if act.key != c.goal_key {
                return Err(format!(
                    "Continue active goal_key '{}' for verification, reporting, and retries. Do not finish the goal before verifying it.",
                    act.key
                ));
            }
        }
        Ok(GoalPlan { follow_up_probe })
    }

    fn queue_gate(&self, c: &BatchCtx<'_>) -> R<Gate> {
        let (conn, work, batch) = (c.conn, c.work, c.batch);
        let pending: Vec<&Assignment> = work.assignments.iter().filter(|a| a.status.is_pending()).collect();

        if batch.iter().any(|a| a.kind == AssignmentKind::Verification && a.retry_of.is_none()) {
            let items: Vec<ReviewItem> = store::review_items(conn, &work.id)?
                .into_iter()
                .filter(|i| i.status != ReviewStatus::Superseded)
                .collect();
            if items.iter().any(|i| i.status != ReviewStatus::Completed) {
                return Ok(Gate::Defer(json!({
                    "pending": true,
                    "note": "The confirmation queue owns these reviews and returned-claim follow-ups. Do not dispatch duplicate verification. Use group_status for failed items and retry_of for a failed review; otherwise end this turn and wait for queue progress."
                })));
            }
            let requested: Vec<Reference> = batch
                .iter()
                .flat_map(|a| match &a.references {
                    Some(refs) => refs.clone(),
                    None => work
                        .assignments
                        .iter()
                        .filter(|s| is_production_done(s))
                        .flat_map(|s| finish::required_review_references(&s.references))
                        .collect(),
                })
                .collect();
            if !items.is_empty()
                && !requested.is_empty()
                && requested
                    .iter()
                    .all(|r| items.iter().any(|i| i.references.iter().any(|o| o.key == r.key && o.revision >= r.revision)))
            {
                return Err("These claim/evidence revisions are already verified by the confirmation queue. Continue reporting or group_finish; do not review them again.".to_string());
            }
        }

        if !pending.is_empty() {
            // A running batch may take more probe/investigation work for idle avatars; anything else waits.
            // This returns instead of failing so the Chief's turn ends and it is woken when the batch settles.
            let additive = batch.iter().all(|a| matches!(a.kind, AssignmentKind::Probe | AssignmentKind::Investigation));
            let no_busy_duplicate = batch.iter().all(|a| !pending.iter().any(|p| p.avatar == a.avatar));
            if !additive || !no_busy_duplicate {
                return Ok(Gate::Defer(json!({
                    "pending": true,
                    "note": "A batch is still running. End your turn now — you are woken automatically when it settles or needs attention. To add parallel work mid-batch, dispatch only probe/investigation to idle specialists (one assignment per avatar)."
                })));
            }
        }
        Ok(Gate::Proceed)
    }

    fn check_first_batch(&self, work: &Work, batch: &[Draft]) -> R<()> {
        if work.assignments.is_empty() {
            if batch.iter().any(|a| a.kind == AssignmentKind::Report) {
                return Err("Manager report follows verification; start a probe first".to_string());
            }
            if !batch.iter().any(|a| matches!(a.kind, AssignmentKind::Probe | AssignmentKind::Execution)) {
                return Err("Start a probe or an execution; Reviewer verifies the published results afterward".to_string());
            }
        }
        Ok(())
    }

    fn check_item(&self, c: &mut ItemCtx<'_>) -> R<()> {
        let (conn, shelf, registry, existing) = (c.conn, c.shelf, c.registry, c.existing);
        let item = &mut *c.item;

        // The avatar's role decides what it may take.
        let role = registry.avatar(&item.avatar).map(|a| a.role.as_str());
        if role == Some("clerk") {
            return Err("The Clerk keeps its own loop".to_string());
        }
        if !role.is_some_and(|r| self.specialists().contains(&r)) || role.and_then(|r| registry.role(r)).is_none() {
            return Err("Specialist membership required".to_string());
        }
        let allowed = self.roles_for(item.kind, registry);
        if !role.is_some_and(|r| allowed.iter().any(|x| x == r)) {
            return Err(self.refusal(item.kind, registry));
        }

        match item.kind {
            AssignmentKind::Verification => {
                let reviewed_id = item
                    .reviews_id
                    .clone()
                    .or_else(|| existing.iter().find(|a| is_production_done(a)).map(|a| a.id.clone()));
                item.reviews_id = reviewed_id.clone();
                let reviewed = existing
                    .iter()
                    .find(|a| Some(&a.id) == reviewed_id.as_ref() && is_production_done(a))
                    .filter(|a| a.avatar != item.avatar)
                    .ok_or("Verification must follow completed independent probe")?;
                let mut snapshot = match &item.references {
                    Some(refs) => refs.clone(),
                    None => {
                        let mut by_key: Vec<Reference> = Vec::new();
                        for r in existing.iter().filter(|a| is_production_done(a)).flat_map(|a| a.references.iter()) {
                            match by_key.iter_mut().find(|k| k.key == r.key) {
                                Some(slot) => *slot = r.clone(),
                                None => by_key.push(r.clone()),
                            }
                        }
                        for r in &mut by_key {
                            if let Some(row) = shelf.peek(&r.key).map_err(|e| e.0)? {
                                r.revision = row.revision.max(0) as u64;
                            }
                        }
                        by_key
                    }
                };
                snapshot.sort_by(|a, b| a.key.cmp(&b.key));
                if snapshot.is_empty() {
                    return Err("Verification requires published claim, evidence, or result references".to_string());
                }
                if !snapshot.iter().any(|r| is_result_ref(&r.key)) {
                    return Err("Reviewer needs published claims, evidence, or results before verification; an asset map alone is not ready for review".to_string());
                }
                if !covers_references(&reviewed.references, &snapshot) {
                    return Err("Review must cover every published result key at its current revision".to_string());
                }
                shelf.verify_references(&snapshot).map_err(|e| e.0)?;
                item.references = Some(snapshot);
                for old in existing.iter().filter(|a| {
                    a.kind == AssignmentKind::Investigation
                        && a.avatar == item.avatar
                        && !a.status.is_pending()
                        && a.status != AssignmentStatus::Superseded
                }) {
                    store::set_assignment_status(conn, &old.id, AssignmentStatus::Superseded)?;
                }
            }
            AssignmentKind::Report => {
                let verified = existing
                    .iter()
                    .find(|a| {
                        Some(&a.id) == item.reviews_id.as_ref()
                            && a.kind == AssignmentKind::Verification
                            && a.status == AssignmentStatus::Completed
                            && a.outcome == Some(Outcome::Passed)
                    })
                    .filter(|a| a.avatar != item.avatar)
                    .ok_or("Manager report must follow a completed independent verification")?;
                let snapshot = item.references.clone().unwrap_or_else(|| verified.references.clone());
                shelf.verify_references(&snapshot).map_err(|e| e.0)?;
            }
            _ => {
                if item.reviews_id.is_some() {
                    return Err("Only verification or report can reference prior work".to_string());
                }
                if item.references.is_some() {
                    return Err("Only verification or report can select result revisions".to_string());
                }
            }
        }
        Ok(())
    }

    fn on_task_complete(&self, own: &Assignment, outcome: Outcome, refs: &[Reference], shelf: &Shelf) -> R<()> {
        let passed = outcome == Outcome::Passed;
        if passed && own.kind == AssignmentKind::Probe && refs.is_empty() {
            return Err("Probe must publish claim/evidence shelf references.".to_string());
        }
        if passed && own.kind == AssignmentKind::Report && !refs.iter().any(|r| r.key.starts_with("reports/")) {
            return Err("Report must publish reports/ shelf references (technical per finding + manager executive).".to_string());
        }
        if passed && own.kind == AssignmentKind::Report {
            if let Err(e) = shelf.assert_reporter_pack_complete() {
                return Err(e.0);
            }
        }
        Ok(())
    }

    fn on_publish(
        &self,
        conn: &Connection,
        shelf: &Shelf,
        work: &Work,
        avatar: &str,
        assignment_id: &str,
        tool: &str,
        args: &Value,
    ) -> R<Option<String>> {
        let field = match tool {
            "put_claim" => "key",
            "put_evidence" => "claim_key",
            _ => return Ok(None),
        };
        let Some(claim_key) = args.get(field).and_then(Value::as_str) else {
            return Ok(None);
        };
        let source = work.assignments.iter().find(|a| {
            a.id == assignment_id && a.avatar == avatar && a.kind == AssignmentKind::Probe && a.status.is_pending()
        });
        match source {
            Some(source) => enqueue_claim(conn, shelf, source, claim_key),
            None => Ok(None),
        }
    }

    fn assert_finishable(&self, c: &FinishCtx<'_>) -> R<()> {
        let (conn, shelf, active) = (c.conn, c.shelf, c.active);
        let blocking = store::review_items(conn, &active.id)?.iter().any(|i| i.status.blocks_finish());
        if blocking {
            return Err("Confirmation queue remains unresolved; wait for Reviewer or address returned/failed items before group_finish".to_string());
        }
        finish::assert_finishable(&active.assignments)?;
        shelf.assert_reporter_pack_complete().map_err(|e| e.0)?;
        let open = open_goals_of(shelf)?;
        if !open.is_empty() {
            return Err(format!(
                "Open trajectory goals remain: {}. Dispatch another probe round, or mark each met, done, stopped, or budget exhausted. group_finish waits until every goal is exhausted.",
                open.join("; ")
            ));
        }
        // The newest revision of everything a passed verification covered must still exist.
        let mut reviewed: Vec<Reference> = Vec::new();
        for review in active.assignments.iter().filter(|a| {
            a.kind == AssignmentKind::Verification && a.status == AssignmentStatus::Completed && a.outcome == Some(Outcome::Passed)
        }) {
            for r in &review.references {
                match reviewed.iter_mut().find(|k| k.key == r.key) {
                    Some(slot) if slot.revision < r.revision => *slot = r.clone(),
                    Some(_) => {}
                    None => reviewed.push(r.clone()),
                }
            }
        }
        shelf.verify_references(&reviewed).map_err(|e| e.0)?;
        Ok(())
    }

    fn dispatch(&self, c: &DispatchCtx<'_>) -> R<Vec<Effect>> {
        let mut effects = dispatch::review_queue(c.conn, c.shelf, c.registry, c.work, c.lane_idle)?;
        effects.extend(dispatch::report_dispatch(c.conn, c.shelf, c.registry, c.work, c.lane_idle)?);
        Ok(effects)
    }

    fn audit(&self, input: &AuditInput<'_>) -> R<Vec<Finding>> {
        audit::audit(input)
    }

    fn clerk_flag_roles(&self) -> &[&'static str] {
        &["red", "reviewer", "reporter"]
    }

    fn oracle(&self) -> bool {
        true
    }

    fn host(&self) -> GitMode {
        GitMode::None
    }

    fn browse(&self, shelf: &Shelf) -> Browse {
        crate::room::browse::build(shelf)
    }

    fn gate_counts(&self, items: &[ShelfEntry]) -> gate::Counts {
        gate::count(items)
    }

    fn checklist(&self) -> &[SlotDecl] {
        &[]
    }
}
