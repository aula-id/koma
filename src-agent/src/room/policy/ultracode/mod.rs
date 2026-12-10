//! The ultracode room's policy: a coder swarm.
//!
//! The chief writes a plan (`put_plan`); the engine ([`crate::room::ultra`])
//! fans its tasks out to coders, each in its own git worktree, commits their
//! work itself, and has a `code-reviewer` who is not the author judge it. The
//! models never get git. Kinds: `code` (made by the stepper, one per task run),
//! `review` (made by the stepper) and `investigation` (read-only, in the
//! primary workspace, no worktree, no target needed). The chief delegates only
//! investigations; code goes through the plan.

use rusqlite::Connection;
use serde_json::Value;

use super::{BatchCtx, DispatchCtx, Draft, FinishCtx, Gate, GitMode, GoalCtx, GoalPlan, ItemCtx, PlanCtx, PresetPolicy, SlotDecl, R};
use crate::room::browse::Browse;
use crate::room::clerk::audit::{generic_checks, AuditInput, Finding, FindingKind};
use crate::room::registry::Registry;
use crate::room::shelf::{Shelf, ShelfEntry};
use crate::room::trajectory::gate;
use crate::room::types::{AssignmentKind, AssignmentStatus, Outcome, Reference, WorkStatus};
use crate::room::ultra::{self, stepper, store, LaneRoot};
use crate::room::work::model::{Assignment, Work};
use crate::room::work::Effect;

const KINDS: [AssignmentKind; 4] = [AssignmentKind::Code, AssignmentKind::Investigation, AssignmentKind::Review, AssignmentKind::Test];
const SLOTS: [SlotDecl; 2] = [SlotDecl { id: super::target::SLOT, hard: true }, SlotDecl { id: "test_command", hard: false }];
const SPECIALISTS: [&str; 3] = ["coder", "code-reviewer", "code-tester"];

/// What a reviewer or an investigation gets when it tries to change a file or run a command.
pub const READ_ONLY_REFUSAL: &str = "Refused: this lane only reads. Use read, grep, glob and dir_list, and report what you found.";
/// What a chat lane gets: ultracode never edits the user's own branch from a conversation.
pub const CHAT_REFUSAL: &str = "Refused: this side chat only reads. Ask the chief to make the change (it edits directly, or hands it to the team once a goal is confirmed).";

pub struct UltracodePolicy;

impl PresetPolicy for UltracodePolicy {
    fn id(&self) -> &'static str {
        "ultracode"
    }

    fn kinds(&self) -> &[AssignmentKind] {
        &KINDS
    }

    fn roles_for(&self, kind: AssignmentKind, registry: &Registry) -> Vec<String> {
        registry.preset.routing.get(kind.as_str()).cloned().unwrap_or_default()
    }

    fn refusal(&self, kind: AssignmentKind, registry: &Registry) -> String {
        registry.preset.messages.get(kind.as_str()).cloned().unwrap_or_else(|| format!("No role may take {}", kind.as_str()))
    }

    fn is_production(&self, _kind: AssignmentKind) -> bool {
        false
    }

    fn may_reference(&self, _kind: AssignmentKind) -> bool {
        false
    }

    fn writes_code(&self, kind: AssignmentKind) -> bool {
        matches!(kind, AssignmentKind::Code | AssignmentKind::Review | AssignmentKind::Test)
    }

    fn counts_as_code(&self, kind: AssignmentKind) -> bool {
        kind == AssignmentKind::Code
    }

    fn specialists(&self) -> &[&'static str] {
        &SPECIALISTS
    }

    fn check_goal(&self, c: &GoalCtx<'_>) -> R<GoalPlan> {
        if let Some(prev) = c.previous {
            if prev.status != WorkStatus::Active {
                return Err(format!("Goal '{}' is closed. Pick a new goal_key for follow-up work.", c.goal_key));
            }
        }
        if let Some(act) = c.active {
            if act.key != c.goal_key {
                return Err(format!("Continue active goal_key '{}', or finish it before starting another goal.", act.key));
            }
        }
        Ok(GoalPlan { follow_up_probe: c.previous.is_some() })
    }

    fn queue_gate(&self, c: &BatchCtx<'_>) -> R<Gate> {
        let busy = c.batch.iter().find(|a| c.work.assignments.iter().any(|p| p.status.is_pending() && p.avatar == a.avatar));
        if let Some(a) = busy {
            return Ok(Gate::Defer(serde_json::json!({
                "pending": true,
                "note": format!("{} is still working on an assignment. End your turn: you are woken when it settles.", a.avatar)
            })));
        }
        Ok(Gate::Proceed)
    }

    fn check_first_batch(&self, _work: &Work, _batch: &[Draft]) -> R<()> {
        Ok(())
    }

    fn check_item(&self, c: &mut ItemCtx<'_>) -> R<()> {
        let registry = c.registry;
        let item = &*c.item;
        match item.kind {
            AssignmentKind::Code => return Err("Code work goes through put_plan: write the plan with its tasks and owned paths, and the room hands each task to a coder.".to_string()),
            AssignmentKind::Review => return Err("Reviews are started by the room for each committed task; you do not delegate them.".to_string()),
            AssignmentKind::Test => return Err("Tests are started by the room for each reviewed task; you do not delegate them.".to_string()),
            _ => {}
        }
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
        if item.reviews_id.is_some() || item.references.is_some() || item.owned_paths.is_some() {
            return Err("An investigation carries no references or owned_paths".to_string());
        }
        Ok(())
    }

    fn on_task_complete(&self, own: &Assignment, _outcome: Outcome, refs: &[Reference], shelf: &Shelf) -> R<()> {
        let (tool, dir) = match own.kind {
            AssignmentKind::Review => ("put_review", "reviews"),
            AssignmentKind::Test => ("put_test_report", "tests"),
            _ => return Ok(()),
        };
        let Some((_, task)) = ultra::task_of_key(&own.dispatch_key) else { return Ok(()) };
        let prefix = format!("{dir}/{task}@");
        match refs.iter().find(|r| r.key.starts_with(&prefix)) {
            None => Err(format!("Publish your verdict with {tool} first, then cite its key ({prefix}<head>) and revision in references.")),
            Some(r) if shelf.peek(&r.key).ok().flatten().is_none() => Err(format!("{} is not on the shelf.", r.key)),
            Some(_) => Ok(()),
        }
    }

    fn pre_publish(&self, conn: &Connection, work: &Work, avatar: &str, assignment_id: &str, tool: &str, args: &Value) -> R<()> {
        let (kind, phase, want_kind) = match tool {
            "put_review" => ("review", store::phase::REVIEW, AssignmentKind::Review),
            "put_test_report" => ("test", store::phase::TESTING, AssignmentKind::Test),
            _ => return Ok(()),
        };
        let own = work.assignments.iter().find(|a| a.id == assignment_id && a.avatar == avatar);
        let Some(task) = own.and_then(|a| ultra::task_of_key(&a.dispatch_key).map(|(_, t)| t)).filter(|_| own.is_some_and(|a| a.kind == want_kind)) else {
            return Err(format!("{tool} is for a {kind} assignment."));
        };
        let t = store::task(conn, task)?.ok_or_else(|| format!("no task '{task}'"))?;
        if t.phase != phase {
            return Err(format!("Task {} is not in {kind} (it is {}).", t.id, t.phase));
        }
        // Independence: the author never judges its own task.
        if t.owner.as_deref() == Some(avatar) {
            return Err("You wrote this task; someone else must judge it.".to_string());
        }
        let key = args.get("key").and_then(Value::as_str).unwrap_or("");
        let want = if kind == "review" { ultra::review_record_key(&t.id, &t.head12()) } else { ultra::test_record_key(&t.id, &t.head12()) };
        if key != want {
            return Err(format!("Write your verdict under the key {want} (the task's current head)."));
        }
        Ok(())
    }

    fn on_publish(
        &self,
        conn: &Connection,
        _shelf: &Shelf,
        work: &Work,
        avatar: &str,
        assignment_id: &str,
        tool: &str,
        args: &Value,
    ) -> R<Option<String>> {
        if !matches!(tool, "put_review" | "put_test_report") {
            return Ok(None);
        }
        let task = work
            .assignments
            .iter()
            .find(|a| a.id == assignment_id)
            .and_then(|a| ultra::task_of_key(&a.dispatch_key).map(|(_, t)| t.to_string()));
        let Some(task) = task else { return Ok(None) };
        let Some(t) = store::task(conn, &task)? else { return Ok(None) };
        let verdict = args.get("verdict").and_then(Value::as_str).unwrap_or("");
        let key = args.get("key").and_then(Value::as_str).unwrap_or("");
        store::put_vote(conn, &task, t.review_round, avatar, verdict, key)?;
        Ok(None)
    }

    fn assert_finishable(&self, c: &FinishCtx<'_>) -> R<()> {
        let live: Vec<&Assignment> = c.active.assignments.iter().filter(|a| a.status != AssignmentStatus::Superseded).collect();
        if live.iter().any(|a| a.status.is_pending()) {
            return Err("Required work remains unresolved".to_string());
        }
        let tasks = store::tasks_of(c.conn, &c.active.id)?;
        // (a) every task integrated, or dropped with a reason, and at least one integrated.
        if let Some(t) = tasks.iter().find(|t| !matches!(t.phase.as_str(), store::phase::INTEGRATED | store::phase::DROPPED)) {
            // A hold is the user's: a held task never counts as finished, and the chief is told why it is not moving.
            let held = if ultra::user::Holds::load(c.conn)?.has(&t.id) { " (the user put it on hold)" } else { "" };
            return Err(format!("Task {} is still {}{held}: every task must be integrated or dropped before the goal can finish.", t.id, t.phase));
        }
        if tasks.iter().any(|t| t.phase == store::phase::DROPPED && t.drop_reason.as_deref().unwrap_or("").trim().is_empty()) {
            return Err("A dropped task needs a reason.".to_string());
        }
        if !tasks.iter().any(|t| t.phase == store::phase::INTEGRATED) {
            return Err("Nothing was integrated: at least one task must land before the goal can finish.".to_string());
        }
        // (b) the merge queue is empty and no git op is in flight.
        if !store::queue(c.conn)?.is_empty() || crate::room::git::journal::open_intents(c.conn) > 0 {
            return Err("A git operation is still in flight, or the merge queue is not empty.".to_string());
        }
        // (c) with final_full_test, the daemon's latest test run on the current integration head passed.
        if ultra::cfg(c.registry).final_full_test {
            ultra::gate::final_test_refusal(c.conn)?;
        }
        // (d) no lane worktree holds uncommitted work.
        ultra::gate::dirty_lane_refusal(c.conn, c.registry)?;
        let open = crate::room::policy::casual::open_flags(c.conn, c.shelf)?;
        if !open.is_empty() {
            if !c.acknowledged {
                return Err(format!(
                    "The clerk has {} open flag(s): {}. Read them, then call group_finish again with ack_clerk_flags=true to acknowledge them.",
                    open.len(),
                    open.iter().map(|(_, note)| note.as_str()).collect::<Vec<_>>().join(" | ")
                ));
            }
            crate::room::policy::casual::acknowledge(c.conn, &open)?;
        }
        Ok(())
    }

    fn dispatch(&self, c: &DispatchCtx<'_>) -> R<Vec<Effect>> {
        stepper::step(&stepper::StepCtx { conn: c.conn, shelf: c.shelf, registry: c.registry, work: c.work, lane_idle: c.lane_idle })
    }

    fn audit(&self, input: &AuditInput<'_>) -> R<Vec<Finding>> {
        let mut findings = Vec::new();
        generic_checks(input, &mut findings);
        findings.retain(|f| f.kind != FindingKind::Unpublished);
        findings.sort_by(|a, b| b.severity.cmp(&a.severity).then_with(|| a.key.cmp(&b.key)));
        Ok(findings)
    }

    fn clerk_flag_roles(&self) -> &[&'static str] {
        &["coder", "code-tester", "code-reviewer"]
    }

    fn oracle(&self) -> bool {
        false
    }

    fn host(&self) -> GitMode {
        GitMode::Daemon
    }

    fn browse(&self, shelf: &Shelf) -> Browse {
        crate::room::browse::build(shelf)
    }

    fn gate_counts(&self, _items: &[ShelfEntry]) -> gate::Counts {
        gate::Counts::default()
    }

    fn checklist(&self) -> &[SlotDecl] {
        &SLOTS
    }

    fn read_only_kind(&self, kind: AssignmentKind) -> bool {
        matches!(kind, AssignmentKind::Investigation | AssignmentKind::Review)
    }

    fn chat_lanes_read_only(&self) -> bool {
        true
    }

    fn migrate(&self, conn: &Connection) -> R<()> {
        store::migrate(conn)
    }

    fn put_plan(&self, c: &PlanCtx<'_>) -> R<(Value, Vec<Effect>)> {
        ultra::plan::put_plan(c)
    }

    fn git_done(&self, conn: &Connection, shelf: &Shelf, registry: &Registry, op_id: &str, result: &Result<Value, String>) -> R<Vec<Effect>> {
        ultra::apply::git_done(conn, shelf, registry, op_id, result)
    }

    fn recover(&self, conn: &Connection, shelf: &Shelf, registry: &Registry) -> R<Vec<Effect>> {
        ultra::recover::recover(conn, shelf, registry)
    }

    fn task_signals(&self, conn: &Connection, work: &Work) -> R<crate::room::transition::TaskSignals> {
        ultra::chief_view::signals(conn, work)
    }

    fn task_status(&self, conn: &Connection, shelf: &Shelf, task: Option<&str>) -> R<Option<Value>> {
        ultra::chief_view::view(conn, shelf, task).map(Some)
    }

    fn task_retry(&self, conn: &Connection, args: &Value) -> R<ultra::chief_retry::ChiefRetry> {
        ultra::chief_retry::task_retry(conn, args)
    }

    fn chief_addon(&self, conn: &Connection, registry: &Registry) -> Option<String> {
        ultra::goal::chief_addon(conn, registry)
    }

    fn lane_root(&self, conn: &Connection, registry: &Registry, avatar: &str) -> LaneRoot {
        ultra::lane_root(conn, registry, avatar)
    }
}
