//! The Chief's tools (`group_delegate`, `group_status`, `group_nudge`,
//! `group_finish`) and the specialists' `group_task_complete`.
//!
//! Ported from Orpheus `groupWorkTool`. Each call runs in one transaction. The
//! coordinator decides and records; anything that must happen in the world
//! (start a lane, steer one, post a message) comes back as an [`Effect`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use super::effects::{Audience, Effect};
use super::goals::append_goal;
use super::model::{Assignment, ReviewItem, Work};
#[allow(unused_imports)]
use super::model::ReviewStatus;
#[allow(unused_imports)]
use super::queue::enqueue_claim;
use super::queue::complete_review_queue;
use super::reconcile::{ReconcileOutcome, Reconciler};
use super::store::{self, new_id, WorkStore, R};
use crate::room::policy::{
    self, BatchCtx, DispatchCtx, Draft, FinishCtx, Gate, GoalCtx, ItemCtx, PresetPolicy,
};
use crate::room::registry::RegistryHandle;
use crate::room::shelf::Shelf;
use crate::room::transition::Observation;
use crate::room::types::{
    covers_references, same_references, validate_references, AssignmentKind, AssignmentStatus, Outcome, Reference, WorkStatus,
};

/// A specialist that fails `group_task_complete` this many times is told to stop calling it.
const COMPLETE_FAIL_LIMIT: u32 = 2;
#[allow(unused_imports)]
pub(crate) use crate::room::policy::security::SPECIALISTS;

/// Who is calling a tool.
#[derive(Debug, Clone, PartialEq)]
pub enum Caller {
    Chief,
    /// A specialist's work lane, running one assignment.
    Lane { avatar: String, assignment_id: String },
}

/// A tool result plus what the room must now do.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutcome {
    pub value: Value,
    pub effects: Vec<Effect>,
}

type Out = (Value, Vec<Effect>);

/// One assignment as the Chief asks for it; the policy owns the shape.
type AssignmentInput = Draft;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DelegateInput {
    goal_key: String,
    goal: String,
    dispatch_key: String,
    assignments: Vec<AssignmentInput>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompleteInput {
    assignment_id: Option<String>,
    result: String,
    outcome: Outcome,
    references: Vec<Reference>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FinishInput {
    report: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NudgeInput {
    avatar: String,
    note: Option<String>,
}

fn parse<T: DeserializeOwned>(args: &Value) -> R<T> {
    serde_json::from_value(args.clone()).map_err(|e| format!("invalid arguments: {e}"))
}

fn len_between(name: &str, s: &str, max: usize) -> R<()> {
    let n = s.chars().count();
    if n == 0 || n > max {
        return Err(format!("{name} must be 1..{max} chars"));
    }
    Ok(())
}

fn validate_delegate(input: &DelegateInput) -> R<()> {
    len_between("goal_key", &input.goal_key, 128)?;
    len_between("goal", &input.goal, 20_000)?;
    len_between("dispatch_key", &input.dispatch_key, 128)?;
    if input.assignments.is_empty() || input.assignments.len() > 32 {
        return Err("assignments must have 1..32 entries".to_string());
    }
    for a in &input.assignments {
        len_between("prompt", &a.prompt, 20_000)?;
        if let Some(refs) = &a.references {
            validate_references(refs)?;
        }
    }
    Ok(())
}

pub struct Coordinator {
    store: WorkStore,
    shelf: Arc<Shelf>,
    registry: Arc<RegistryHandle>,
    complete_fails: Mutex<HashMap<String, u32>>,
    lane_settled: Box<dyn Fn(&str) -> bool + Send + Sync>,
    policy: Arc<dyn PresetPolicy>,
}

impl Coordinator {
    /// A coordinator under the security policy; [`with_policy`](Self::with_policy)
    /// picks another.
    pub fn new(store: WorkStore, shelf: Arc<Shelf>, registry: Arc<RegistryHandle>) -> Self {
        Self {
            store,
            shelf,
            registry,
            complete_fails: Mutex::new(HashMap::new()),
            lane_settled: Box::new(|_| true),
            policy: Arc::new(policy::security::SecurityPolicy),
        }
    }

    /// Tell the coordinator whether an avatar's lane is provably idle. A retry of
    /// uncertain work waits until it is.
    pub fn with_lane_settled(mut self, f: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        self.lane_settled = Box::new(f);
        self
    }

    /// Run the room under `policy`. A policy that declares checklist slots gets
    /// its table and one empty row per slot; one that declares none leaves the
    /// database as it was.
    pub fn with_policy(mut self, policy: Arc<dyn PresetPolicy>) -> Self {
        if !policy.checklist().is_empty() {
            let slots = policy.checklist().to_vec();
            // A failure here would surface again at the first gate read, which refuses.
            let _ = self.store.with_tx(|conn| policy::checklist::migrate(conn, &slots));
        }
        self.policy = policy;
        self
    }

    /// The policy this room runs under; the clerk, actor and router read it here.
    pub fn policy(&self) -> Arc<dyn PresetPolicy> {
        Arc::clone(&self.policy)
    }

    /// The refusal a code-writing action gets now, or `None`. The slot is read
    /// here, at the moment of action: with `conn` (inside a transaction) or, when
    /// `None`, in a transaction of its own. A policy that has no kind writing
    /// code or no hard slot never reads anything.
    pub fn checklist_refusal(&self, conn: Option<&Connection>, kinds: &[AssignmentKind]) -> Option<String> {
        if !kinds.iter().any(|k| self.policy.writes_code(*k)) {
            return None;
        }
        self.slot_refusal(conn)
    }

    /// The same check for a chat lane's write tool, which has no assignment kind.
    pub fn chat_write_refusal(&self) -> Option<String> {
        if !self.policy.any_writes_code() {
            return None;
        }
        self.slot_refusal(None)
    }

    fn slot_refusal(&self, conn: Option<&Connection>) -> Option<String> {
        let slots = self.policy.checklist();
        if !slots.iter().any(|s| s.hard) {
            return None;
        }
        match conn {
            Some(conn) => policy::checklist::refusal(conn, slots),
            None => self.store.with_tx(|c| Ok(policy::checklist::refusal(c, slots))).unwrap_or_else(|_| Some(policy::checklist::REFUSAL.to_string())),
        }
    }

    /// Cancel a queued assignment whose start was refused by the checklist.
    pub fn cancel_for_checklist(&self, assignment_id: &str, text: &str) {
        let _ = self.store.with_tx(|conn| store::cancel_assignment(conn, assignment_id, text));
    }

    pub fn store(&self) -> &WorkStore {
        &self.store
    }

    /// One reconciler pass: sync assignments from their lanes, start reviews and
    /// report hand-overs, then decide whether to wake the Chief. `lane_idle`
    /// says whether an avatar's lane is free to take new work.
    pub fn reconcile(
        &self,
        reconciler: &mut Reconciler,
        observe: impl Fn(&str) -> Observation,
        lane_idle: impl Fn(&str) -> bool,
        now_ms: u64,
    ) -> R<ReconcileOutcome> {
        let registry = self.registry.current();
        reconciler.tick_with(&self.store, observe, now_ms, |conn, work| {
            self.policy.dispatch(&DispatchCtx { conn, shelf: &self.shelf, registry: &registry, work, lane_idle: &lane_idle })
        })
    }

    /// A probe lane just wrote to the shelf. If it was a claim or its evidence,
    /// queue the claim for review now instead of waiting for the lane to end.
    /// Returns why the claim was not queued, so the lane can fix it.
    pub fn on_publish(&self, avatar: &str, assignment_id: &str, tool: &str, args: &Value) -> Option<String> {
        self.store
            .with_tx(|conn| {
                let Some(work) = store::active_work(conn)? else {
                    return Ok(None);
                };
                self.policy.on_publish(conn, &self.shelf, &work, avatar, assignment_id, tool, args)
            })
            .unwrap_or(None)
    }

    /// Run a coordinator tool. Failures come back as `{"error": "..."}` so the
    /// model can read and act on them.
    pub fn call(&self, caller: &Caller, tool: &str, args: &Value) -> ToolOutcome {
        match self.dispatch(caller, tool, args) {
            Ok((value, effects)) => ToolOutcome { value, effects },
            Err(error) => ToolOutcome { value: json!({ "error": error }), effects: Vec::new() },
        }
    }

    fn dispatch(&self, caller: &Caller, tool: &str, args: &Value) -> R<Out> {
        match tool {
            "group_status" => self.store.with_tx(|c| self.status(c)),
            "group_nudge" => {
                require_chief(caller, "Only the coordinator may nudge")?;
                let input: NudgeInput = parse(args)?;
                self.store.with_tx(|c| self.nudge(c, input))
            }
            "group_delegate" => {
                require_chief(caller, "Only the coordinator may delegate")?;
                let input: DelegateInput = parse(args)?;
                validate_delegate(&input)?;
                self.store.with_tx(|c| self.delegate(c, input))
            }
            "group_task_complete" => {
                let input: CompleteInput = parse(args)?;
                self.store.with_tx(|c| self.task_complete(c, caller, input))
            }
            "group_finish" => {
                require_chief(caller, "Only the coordinator may finish")?;
                let input: FinishInput = parse(args)?;
                len_between("report", &input.report, 20_000)?;
                self.store.with_tx(|c| self.finish(c, input))
            }
            _ => Err(format!("unknown coordinator tool '{tool}'")),
        }
    }

    /// The active engagement with its assignments, for the clerk's audit and the
    /// reconciler's observation set. `None` when nothing is active.
    pub fn active_work(&self) -> Option<super::model::Work> {
        self.store.with_tx(store::active_work).ok().flatten()
    }

    /// Claims waiting for review in the active engagement, as (claim key, claim revision).
    /// The actor starts the proof check for these.
    pub fn queued_claims(&self) -> Vec<(String, u64)> {
        self.store
            .with_tx(|conn| {
                let Some(work) = store::active_work(conn)? else { return Ok(Vec::new()) };
                Ok(store::review_items(conn, &work.id)?
                    .into_iter()
                    .filter(|i| i.status == super::model::ReviewStatus::Queued)
                    .map(|i| (i.claim_key, i.claim_revision))
                    .collect())
            })
            .unwrap_or_default()
    }

    /// The active engagement's key, goal text and open trajectory goals, for the
    /// wake and check-in prompts. `None` when nothing is active.
    pub fn active_brief(&self) -> Option<(String, String, Vec<String>)> {
        let open = self.open_goals().unwrap_or_default();
        self.store
            .with_tx(|conn| Ok(store::active_work(conn)?.map(|w| (w.key, w.prompt))))
            .ok()
            .flatten()
            .map(|(key, prompt)| (key, prompt, open))
    }

    fn open_goals(&self) -> R<Vec<String>> {
        super::goals::open_goals_of(&self.shelf)
    }

    fn status(&self, conn: &Connection) -> R<Out> {
        let active = store::active_work(conn)?;
        let queue: Vec<ReviewItem> = match &active {
            Some(w) => store::review_items(conn, &w.id)?,
            None => Vec::new(),
        };
        let work = match active {
            Some(w) => Some(w),
            None => store::latest_work(conn)?,
        };
        Ok((
            json!({ "confirmationQueue": queue, "openGoals": self.open_goals()?, "work": work }),
            Vec::new(),
        ))
    }

    fn nudge(&self, conn: &Connection, input: NudgeInput) -> R<Out> {
        let active = store::active_work(conn)?.ok_or("No active group goal")?;
        let target = active
            .assignments
            .iter()
            .find(|a| a.avatar == input.avatar && a.status.is_pending())
            .ok_or("No running assignment for that specialist")?;
        if let Some(note) = &input.note {
            if note.chars().count() > 2000 {
                return Err("note must be at most 2000 chars".to_string());
            }
        }
        let note = input.note.clone().unwrap_or_default();
        let text = self
            .registry
            .current()
            .render("nudge", &[("note", note.as_str())])
            .map_err(|e| e.to_string())?;
        Ok((
            json!({
                "ok": true,
                "nudged": target.avatar,
                "note": "Nudge delivered. Nudge other specialists if they are sitting on unpublished work, then end your turn."
            }),
            vec![Effect::Steer { avatar: input.avatar, text }],
        ))
    }

    fn delegate(&self, conn: &Connection, input: DelegateInput) -> R<Out> {
        // Gate 1: code work waits for a hard checklist slot, before anything is written.
        let kinds: Vec<AssignmentKind> = input.assignments.iter().map(|a| a.kind).collect();
        if let Some(refusal) = self.checklist_refusal(Some(conn), &kinds) {
            return Err(refusal);
        }
        let previous = store::work_by_key(conn, &input.goal_key)?;
        let active = store::active_work(conn)?;
        let plan = self.policy.check_goal(&GoalCtx {
            goal_key: &input.goal_key,
            goal: &input.goal,
            batch: &input.assignments,
            previous: previous.as_ref(),
            active: active.as_ref(),
        })?;
        let follow_up_probe = plan.follow_up_probe;
        let mut work: Work = match previous {
            Some(w) => w,
            None => store::insert_work(conn, &input.goal_key, &input.goal)?,
        };

        // The same dispatch key replays; a different payload under it is an error.
        let replay: Vec<&Assignment> = work.assignments.iter().filter(|a| a.dispatch_key == input.dispatch_key).collect();
        if !replay.is_empty() {
            let same = replay.len() == input.assignments.len()
                && replay.iter().all(|a| {
                    input.assignments.iter().any(|b| {
                        b.avatar == a.avatar
                            && b.kind == a.kind
                            && b.prompt == a.prompt
                            && (b.reviews_id.is_none() || b.reviews_id == a.reviews_id)
                            && b.references.as_deref().is_none_or(|r| same_references(r, &a.references))
                    })
                });
            if !same {
                return Err("Dispatch key already used with different assignments".to_string());
            }
            let effects = replay
                .iter()
                .filter(|a| a.status == AssignmentStatus::Queued)
                .map(|a| Effect::StartLane { assignment: (*a).clone(), goal: work.prompt.clone() })
                .collect();
            return Ok((json!({ "assignments": replay, "replayed": true }), effects));
        }

        if let Gate::Defer(value) = self.policy.queue_gate(&BatchCtx { conn, work: &work, batch: &input.assignments })? {
            return Ok((value, Vec::new()));
        }

        let mut avatars: Vec<&str> = input.assignments.iter().map(|a| a.avatar.as_str()).collect();
        avatars.sort_unstable();
        avatars.dedup();
        if avatars.len() != input.assignments.len() {
            return Err("One assignment per specialist per batch".to_string());
        }

        // Only a follow-up probe round on an existing key may add goal text.
        let mut appended = false;
        if follow_up_probe && work.prompt != input.goal {
            let next = append_goal(&work.prompt, &input.goal);
            if next != work.prompt {
                store::set_work_prompt(conn, &work.id, &next)?;
                work.prompt = next;
                appended = true;
            }
        }

        self.policy.check_first_batch(&work, &input.assignments)?;

        let existing = work.assignments.clone();
        let registry = self.registry.current();
        let mut created = Vec::new();
        let mut effects = Vec::new();

        for mut item in input.assignments.clone() {
            if let Some(retry_of) = &item.retry_of {
                let old = existing
                    .iter()
                    .find(|a| &a.id == retry_of && matches!(a.status, AssignmentStatus::Failed | AssignmentStatus::Uncertain))
                    .filter(|a| a.avatar == item.avatar && a.kind == item.kind)
                    .ok_or("Retry must replace the same failed specialist assignment")?;
                if !(self.lane_settled)(&old.avatar) {
                    return Err("Observe uncertain lane work until it is settled before retrying".to_string());
                }
                store::set_assignment_status(conn, &old.id, AssignmentStatus::Superseded)?;
            }

            self.policy.check_item(&mut ItemCtx {
                conn,
                shelf: &self.shelf,
                registry: &registry,
                existing: &existing,
                item: &mut item,
            })?;

            let review_refs = if self.policy.may_reference(item.kind) {
                match &item.references {
                    Some(refs) => refs.clone(),
                    None => existing
                        .iter()
                        .find(|a| Some(&a.id) == item.reviews_id.as_ref())
                        .map(|a| a.references.clone())
                        .unwrap_or_default(),
                }
            } else {
                Vec::new()
            };

            let assignment = Assignment {
                id: new_id(),
                work_id: work.id.clone(),
                dispatch_key: input.dispatch_key.clone(),
                avatar: item.avatar.clone(),
                kind: item.kind,
                prompt: item.prompt.clone(),
                reviews_id: item.reviews_id.clone(),
                status: AssignmentStatus::Queued,
                result: None,
                outcome: None,
                references: review_refs,
            };
            store::insert_assignment(conn, &assignment)?;
            if let Some(retry_of) = &item.retry_of {
                store::reassign_failed_items(conn, retry_of, &assignment.id)?;
            }
            let display = registry.display_of(&item.avatar);
            effects.push(Effect::Visible {
                author: "chief".to_string(),
                text: format!("Assignment for {display}: {}", item.prompt),
                nonce: format!("group-dispatch:{}:{}:{}", work.id, input.dispatch_key, item.avatar),
                work_id: work.id.clone(),
                audience: Audience::Team,
            });
            effects.push(Effect::StartLane { assignment: assignment.clone(), goal: work.prompt.clone() });
            created.push(assignment);
        }

        let note = if appended {
            "Added goal appended on this goal_key. The original goal stays. Assignments queued in parallel. End this turn. You will be woken when the batch settles or needs attention."
        } else {
            "Assignments queued in parallel. End this turn. You will be woken when the batch settles or needs attention."
        };
        let mut value = json!({ "assignments": created, "note": note });
        if appended {
            value["added_goal"] = json!(true);
        }
        Ok((value, effects))
    }

    fn fail_complete(&self, assignment_id: &str, message: &str) -> String {
        let mut fails = self.complete_fails.lock().unwrap_or_else(|e| e.into_inner());
        let next = fails.get(assignment_id).copied().unwrap_or(0) + 1;
        fails.insert(assignment_id.to_string(), next);
        if next >= COMPLETE_FAIL_LIMIT {
            format!("{message} This was failure {next}/{COMPLETE_FAIL_LIMIT}. Do not call group_task_complete again. Shelf publishes are still allowed — finish those, then end your turn.")
        } else {
            format!("{message} Fix the named gap once, then call group_task_complete a final time. Do not alternate get and complete.")
        }
    }

    fn task_complete(&self, conn: &Connection, caller: &Caller, input: CompleteInput) -> R<Out> {
        let active = store::active_work(conn)?.ok_or("No active group goal")?;
        let Caller::Lane { avatar, assignment_id } = caller else {
            return Err("Only the assigned specialist run can submit a result".to_string());
        };
        validate_references(&input.references)?;
        len_between("result", &input.result, 20_000)?;
        let Some(own) = active.assignments.iter().find(|a| &a.id == assignment_id && &a.avatar == avatar) else {
            return Err("Only the assigned specialist run can submit a result".to_string());
        };
        let cited = input.assignment_id.as_deref().map(str::trim).unwrap_or("");
        let cited_ok = cited.is_empty() || cited == own.id || (cited.len() >= 8 && own.id.starts_with(cited));
        if !cited_ok || !own.status.is_pending() {
            return Err(format!(
                "This run's assignment_id is {}. Pass that exact string, a prefix of at least 8 characters, or omit assignment_id.",
                own.id
            ));
        }
        if own.status == AssignmentStatus::Submitted {
            return Ok((json!({ "ok": true, "note": "Result already submitted. End your turn." }), Vec::new()));
        }
        let prior = self.complete_fails.lock().unwrap_or_else(|e| e.into_inner()).get(&own.id).copied().unwrap_or(0);
        if prior >= COMPLETE_FAIL_LIMIT {
            return Ok((
                json!({ "error": format!("group_task_complete already failed {prior} times for this assignment. Do not call it again. Shelf publishes (put_claim, put_evidence, put_verdict, put_finding, put_result, put_trajectory, put_report) are still allowed — finish those, then end your turn.") }),
                Vec::new(),
            ));
        }
        let fail = |msg: &str| Err(self.fail_complete(&own.id, msg));

        if let Err(e) = self.policy.on_task_complete(own, input.outcome, &input.references, &self.shelf) {
            return fail(&e);
        }
        if own.kind == AssignmentKind::Verification {
            match complete_review_queue(conn, &self.shelf, own, input.outcome, &input.references) {
                Ok(true) => {
                    self.complete_fails.lock().unwrap_or_else(|e| e.into_inner()).remove(&own.id);
                    return Ok((
                        json!({ "ok": true, "note": "Evidence changed during review. This snapshot was superseded and current evidence is queued. End your turn." }),
                        Vec::new(),
                    ));
                }
                Ok(false) => {}
                Err(e) => return fail(&e),
            }
        }
        if let Err(e) = self.shelf.verify_references(&input.references) {
            return fail(&e.0);
        }
        if own.kind == AssignmentKind::Verification {
            let reviewed = active.assignments.iter().find(|a| Some(&a.id) == own.reviews_id.as_ref());
            if reviewed.is_none() || !covers_references(&own.references, &input.references) {
                return fail("Verification must cover the reviewed result revisions and may include its verdicts and findings.");
            }
        }
        if own.kind == AssignmentKind::Report {
            if !active.assignments.iter().any(|a| Some(&a.id) == own.reviews_id.as_ref()) {
                return fail("Report must follow the verification assignment it reviews.");
            }
            if !covers_references(&own.references, &input.references) {
                return fail("Report must cover the verified shelf revisions.");
            }
        }

        self.complete_fails.lock().unwrap_or_else(|e| e.into_inner()).remove(&own.id);
        store::submit_assignment(conn, &own.id, &input.result, input.outcome, &input.references)?;
        Ok((
            json!({ "ok": true, "note": "Result recorded; completion waits for this run to end. End your turn." }),
            vec![Effect::Visible {
                author: avatar.clone(),
                text: input.result,
                nonce: format!("group-result:{}", own.id),
                work_id: own.work_id.clone(),
                audience: Audience::Team,
            }],
        ))
    }

    fn finish(&self, conn: &Connection, input: FinishInput) -> R<Out> {
        let active = store::active_work(conn)?.ok_or("No active group goal")?;
        self.policy.assert_finishable(&FinishCtx { conn, shelf: &self.shelf, active: &active })?;

        store::set_work_status(conn, &active.id, WorkStatus::Completed, Some(&input.report))?;
        Ok((
            json!({ "ok": true, "note": "Verified goal completed. End this turn." }),
            vec![Effect::Visible {
                author: "chief".to_string(),
                text: input.report,
                nonce: format!("group-finish:{}", active.id),
                work_id: active.id.clone(),
                audience: Audience::User,
            }],
        ))
    }
}

fn require_chief(caller: &Caller, message: &str) -> R<()> {
    match caller {
        Caller::Chief => Ok(()),
        Caller::Lane { .. } => Err(message.to_string()),
    }
}

#[cfg(test)]
#[path = "parity_delegate_tests.rs"]
mod parity_delegate_tests;

#[cfg(test)]
#[path = "parity_finish_tests.rs"]
mod parity_finish_tests;
