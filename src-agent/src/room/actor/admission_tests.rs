//! Admission through the whole actor: a scripted model whose work lanes wait at a
//! gate, the real coordinator, store and shelf, and a roster far bigger than the
//! live-lane limit.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use rusqlite::Connection;
use serde_json::{json, Value};

use super::*;
use crate::dto::chat::{FunctionCall, ToolCall};
use crate::room::clerk::{AuditInput, Finding};
use crate::room::lane::{ModelReply, ModelRequest, ToolSpec, Usage};
use crate::room::policy::{
    BatchCtx, DispatchCtx, Draft, FinishCtx, Gate, GitMode, GoalCtx, GoalPlan, ItemCtx, PresetPolicy, SlotDecl, R,
};
use crate::room::registry::RegistryHandle;
use crate::room::types::{AssignmentKind, AssignmentStatus, Outcome, Reference};
use crate::room::work::{Caller, Coordinator, WorkStore};

/// The security rules, except that a first batch needs no probe, and that the
/// kinds in `code` count as code. This is the test-only policy: casual and
/// ultracode policies are not on this branch.
struct TestPolicy {
    inner: crate::room::policy::security::SecurityPolicy,
    code: Vec<AssignmentKind>,
}

impl PresetPolicy for TestPolicy {
    fn id(&self) -> &'static str {
        self.inner.id()
    }
    fn kinds(&self) -> &[AssignmentKind] {
        self.inner.kinds()
    }
    fn roles_for(&self, kind: AssignmentKind, registry: &crate::room::registry::Registry) -> Vec<String> {
        self.inner.roles_for(kind, registry)
    }
    fn refusal(&self, kind: AssignmentKind, registry: &crate::room::registry::Registry) -> String {
        self.inner.refusal(kind, registry)
    }
    fn is_production(&self, kind: AssignmentKind) -> bool {
        self.inner.is_production(kind)
    }
    fn may_reference(&self, kind: AssignmentKind) -> bool {
        self.inner.may_reference(kind)
    }
    fn writes_code(&self, kind: AssignmentKind) -> bool {
        self.code.contains(&kind)
    }
    fn specialists(&self) -> &[&'static str] {
        self.inner.specialists()
    }
    fn check_goal(&self, c: &GoalCtx<'_>) -> R<GoalPlan> {
        self.inner.check_goal(c)
    }
    fn queue_gate(&self, c: &BatchCtx<'_>) -> R<Gate> {
        self.inner.queue_gate(c)
    }
    fn check_first_batch(&self, _work: &crate::room::work::Work, _batch: &[Draft]) -> R<()> {
        Ok(())
    }
    fn check_item(&self, c: &mut ItemCtx<'_>) -> R<()> {
        self.inner.check_item(c)
    }
    fn on_task_complete(&self, own: &crate::room::work::Assignment, outcome: Outcome, refs: &[Reference], shelf: &Shelf) -> R<()> {
        self.inner.on_task_complete(own, outcome, refs, shelf)
    }
    fn on_publish(
        &self,
        conn: &Connection,
        shelf: &Shelf,
        work: &crate::room::work::Work,
        avatar: &str,
        assignment_id: &str,
        tool: &str,
        args: &Value,
    ) -> R<Option<String>> {
        self.inner.on_publish(conn, shelf, work, avatar, assignment_id, tool, args)
    }
    fn assert_finishable(&self, c: &FinishCtx<'_>) -> R<()> {
        self.inner.assert_finishable(c)
    }
    fn dispatch(&self, c: &DispatchCtx<'_>) -> R<Vec<Effect>> {
        self.inner.dispatch(c)
    }
    fn audit(&self, input: &AuditInput<'_>) -> R<Vec<Finding>> {
        self.inner.audit(input)
    }
    fn clerk_flag_roles(&self) -> &[&'static str] {
        self.inner.clerk_flag_roles()
    }
    fn oracle(&self) -> bool {
        self.inner.oracle()
    }
    fn host(&self) -> GitMode {
        self.inner.host()
    }
    fn browse(&self, shelf: &Shelf) -> crate::room::browse::Browse {
        self.inner.browse(shelf)
    }
    fn gate_counts(&self, items: &[crate::room::shelf::ShelfEntry]) -> crate::room::trajectory::gate::Counts {
        self.inner.gate_counts(items)
    }
    fn checklist(&self) -> &[SlotDecl] {
        self.inner.checklist()
    }
}

fn policy(code: Vec<AssignmentKind>) -> Arc<dyn PresetPolicy> {
    Arc::new(TestPolicy { inner: crate::room::policy::security::SecurityPolicy, code })
}

/// The security registry with `reviewers` extra investigators `r00..` and `probers`
/// extra probers `p0..`, and `live` as the preset's live-lane default.
fn roster(reviewers: usize, probers: usize, live: u32) -> Arc<RegistryHandle> {
    let mut reg = (*RegistryHandle::embedded().expect("registry").current()).clone();
    reg.preset.limits.max_live_lanes = live;
    for (prefix, role, n) in [("r", "reviewer", reviewers), ("p", "red", probers)] {
        let template = reg.avatars[role].clone();
        for i in 0..n {
            let id = format!("{prefix}{i:02}");
            reg.avatars.insert(id.clone(), crate::room::registry::Avatar { id: id.clone(), ..template.clone() });
            reg.order.push(id);
        }
    }
    Arc::new(RegistryHandle::from_registry(reg))
}

#[derive(Default)]
struct Stats {
    in_flight: AtomicUsize,
    peak: AtomicUsize,
    started: AtomicUsize,
}

/// Chief and clerk answer at once. A work lane waits at the gate, submits its result, then ends.
struct GatedModel {
    gate: Arc<AtomicBool>,
    stats: Arc<Stats>,
    usage: Option<Usage>,
}

impl ModelClient for GatedModel {
    fn stream<'a>(&'a self, request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        let finishing = request.history.last().is_some_and(|m| m.tool_call_id.is_some());
        let plain = request.avatar == "chief" || request.avatar == "clerk";
        Box::pin(async move {
            if plain {
                return ModelReply { text: "ok".into(), ..Default::default() };
            }
            if finishing {
                self.stats.in_flight.fetch_sub(1, Ordering::SeqCst);
                return ModelReply { text: "done".into(), usage: self.usage, ..Default::default() };
            }
            self.stats.started.fetch_add(1, Ordering::SeqCst);
            let now = self.stats.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.stats.peak.fetch_max(now, Ordering::SeqCst);
            while !self.gate.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let args = json!({ "result": "ok", "outcome": "passed", "references": [] });
            ModelReply {
                tool_calls: vec![ToolCall {
                    id: format!("done-{}", request.avatar),
                    kind: "function".into(),
                    function: FunctionCall { name: "group_task_complete".into(), arguments: args.to_string() },
                }],
                usage: self.usage,
                ..Default::default()
            }
        })
    }
}

struct Stub;

impl BuiltinHost for Stub {
    fn run(&self, _avatar: &str, _kind: LaneKind, call: &ToolCall) -> String {
        format!("ran {}", call.function.name)
    }
    fn specs(&self, _kind: LaneKind) -> Vec<ToolSpec> {
        Vec::new()
    }
}

struct Room {
    handle: RoomHandle,
    coordinator: Arc<Coordinator>,
    shelf: Arc<Shelf>,
    registry: Arc<RegistryHandle>,
    gate: Arc<AtomicBool>,
    stats: Arc<Stats>,
}

fn new_room(registry: Arc<RegistryHandle>, config: RoomConfig, policy: Arc<dyn PresetPolicy>, usage: Option<Usage>) -> Room {
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let coordinator = Arc::new(
        Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), Arc::clone(&registry)).with_policy(policy),
    );
    spawn_again(coordinator, shelf, registry, config, usage)
}

/// A room over an existing coordinator and shelf: what the daemon does after a restart.
fn spawn_again(coordinator: Arc<Coordinator>, shelf: Arc<Shelf>, registry: Arc<RegistryHandle>, config: RoomConfig, usage: Option<Usage>) -> Room {
    let gate = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(Stats::default());
    let model = Arc::new(GatedModel { gate: Arc::clone(&gate), stats: Arc::clone(&stats), usage });
    let handle = spawn_room(Arc::clone(&coordinator), Arc::clone(&shelf), Arc::clone(&registry), model, Arc::new(Stub), config);
    Room { handle, coordinator, shelf, registry, gate, stats }
}

fn config(limits: AdmissionLimits) -> RoomConfig {
    RoomConfig { admission: Some(limits), ..RoomConfig::default() }
}

impl Room {
    /// The chief delegates `avatars` as `kind` and the effects reach the actor.
    async fn delegate(&mut self, key: &str, kind: &str, avatars: &[String]) {
        // Let the actor start first: work delegated before it runs is picked up by its resume path.
        self.sync().await;
        let assignments: Vec<Value> = avatars.iter().map(|a| json!({ "avatar": a, "kind": kind, "prompt": format!("{kind} by {a}") })).collect();
        let args = json!({ "goal_key": "g1", "goal": "scan", "dispatch_key": key, "assignments": assignments });
        let out = self.coordinator.call(&Caller::Chief, "group_delegate", &args);
        assert!(out.value.get("error").is_none(), "delegate refused: {}", out.value);
        self.handle.to_actor.send(ActorMsg::Effects(out.effects)).unwrap();
    }

    async fn sync(&mut self) {
        self.handle.to_actor.send(ActorMsg::Resync).unwrap();
        loop {
            match tokio::time::timeout(Duration::from_secs(5), self.handle.events.recv()).await {
                Ok(Some(RoomEvent::Status(_))) => return,
                Ok(Some(_)) => {}
                other => panic!("the actor never answered: {other:?}"),
            }
        }
    }

    fn statuses(&self) -> Vec<(String, AssignmentStatus)> {
        self.coordinator.active_work().map(|w| w.assignments.iter().map(|a| (a.avatar.clone(), a.status)).collect()).unwrap_or_default()
    }

    fn open_gate(&self) {
        self.gate.store(true, Ordering::SeqCst);
    }

    /// Tick, then the latest status the actor sent.
    async fn status(&mut self) -> StatusSnapshot {
        for _ in 0..3 {
            self.handle.to_actor.send(ActorMsg::Tick).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
        while self.handle.events.try_recv().is_ok() {}
        self.handle.to_actor.send(ActorMsg::Resync).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match tokio::time::timeout_at(deadline, self.handle.events.recv()).await {
                Ok(Some(RoomEvent::Status(s))) => return s,
                Ok(Some(_)) => {}
                other => panic!("no status: {other:?}"),
            }
        }
    }

    /// Tick until every assignment is `Completed`, failing at the first one that ends any other way.
    async fn run_to_completion(&mut self, expect: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            self.handle.to_actor.send(ActorMsg::Tick).unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
            while self.handle.events.try_recv().is_ok() {}
            let all = self.statuses();
            for (avatar, status) in &all {
                assert!(
                    status.is_pending() || *status == AssignmentStatus::Completed,
                    "{avatar} ended as {status:?}"
                );
            }
            if all.len() == expect && all.iter().all(|(_, s)| *s == AssignmentStatus::Completed) {
                return;
            }
            assert!(tokio::time::Instant::now() < deadline, "not every task ran: {all:?}");
        }
    }
}

fn names(prefix: &str, n: usize) -> Vec<String> {
    (0..n).map(|i| format!("{prefix}{i:02}")).collect()
}

fn work_rows<'a>(s: &'a StatusSnapshot, phase: &'a str) -> impl Iterator<Item = &'a LaneInfo> {
    s.lanes.iter().filter(move |l| l.lane == "work" && l.phase == phase)
}

fn is_running(l: &LaneInfo) -> bool {
    l.lane == "work" && l.avatar != "clerk" && !matches!(l.phase.as_str(), "waiting" | "idle")
}

/// Delegate 40 investigations in two calls (one call takes 32).
async fn delegate_forty(room: &mut Room) {
    let all = names("r", 40);
    room.delegate("d1", "investigation", &all[..32]).await;
    room.delegate("d2", "investigation", &all[32..]).await;
}

#[tokio::test]
async fn forty_defined_lanes_run_five_at_a_time_and_every_task_runs() {
    let mut room = new_room(roster(40, 0, 5), RoomConfig::default(), policy(vec![]), None);
    delegate_forty(&mut room).await;

    let s = room.status().await;
    let running: Vec<_> = s.lanes.iter().filter(|l| is_running(l) && l.avatar.starts_with('r') && l.avatar != "reviewer" && l.avatar != "researcher" && l.avatar != "reporter" && l.avatar != "red" ).collect();
    let waiting: Vec<_> = work_rows(&s, "waiting").collect();
    assert_eq!(running.len(), 5, "{running:?}");
    assert_eq!(waiting.len(), 35);
    assert!(waiting.iter().all(|l| l.waiting == "live lanes 5/5"), "{waiting:?}");
    // Waiting is a state, not a failure: every assignment is still pending.
    let all = room.statuses();
    assert_eq!(all.len(), 40);
    assert!(all.iter().all(|(_, st)| st.is_pending()), "{all:?}");
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 5);

    // The same after more ticks: nothing fails, nothing starts twice.
    let _ = room.status().await;
    assert!(room.statuses().iter().all(|(_, st)| st.is_pending()));
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 5);

    room.open_gate();
    room.run_to_completion(40).await;
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 40, "each task ran exactly once");
    assert_eq!(room.stats.peak.load(Ordering::SeqCst), 5);
}

#[tokio::test]
async fn queued_items_survive_a_daemon_restart() {
    let limits = AdmissionLimits { live_lanes: 5, ..AdmissionLimits::default() };
    let mut first = new_room(roster(40, 0, 5), config(limits), policy(vec![]), None);
    delegate_forty(&mut first).await;
    let s = first.status().await;
    assert_eq!(work_rows(&s, "waiting").count(), 35);
    let (coordinator, shelf, registry) = (Arc::clone(&first.coordinator), Arc::clone(&first.shelf), Arc::clone(&first.registry));
    first.handle.to_actor.send(ActorMsg::Shutdown).unwrap();
    let _ = (&mut first.handle.task).await;
    drop(first);

    // Entered again: the 35 that never started and the 5 that were cut off re-enter the queue.
    let mut second = spawn_again(coordinator, shelf, registry, config(limits), None);
    let s = second.status().await;
    assert_eq!(work_rows(&s, "waiting").count(), 35, "{:?}", s.lanes.iter().filter(|l| l.lane == "work").map(|l| (&l.avatar, &l.phase)).collect::<Vec<_>>());
    assert!(second.statuses().iter().all(|(_, st)| st.is_pending()), "{:?}", second.statuses());
    assert_eq!(second.stats.started.load(Ordering::SeqCst), 5);
    second.open_gate();
    second.run_to_completion(40).await;
    assert_eq!(second.stats.started.load(Ordering::SeqCst), 40);
    assert_eq!(second.stats.peak.load(Ordering::SeqCst), 5);
}

#[tokio::test]
async fn a_queued_avatar_is_busy_and_cannot_be_handed_a_second_assignment() {
    let mut room = new_room(roster(3, 0, 1), RoomConfig::default(), policy(vec![]), None);
    room.delegate("d1", "investigation", &names("r", 3)).await;
    let _ = room.status().await;
    // r01 waits. Delegating it again is refused: its assignment is pending.
    let again = json!({ "goal_key": "g1", "goal": "scan", "dispatch_key": "d2",
        "assignments": [{ "avatar": "r01", "kind": "investigation", "prompt": "again" }] });
    let out = room.coordinator.call(&Caller::Chief, "group_delegate", &again);
    assert!(out.effects.is_empty(), "a waiting avatar was given a second assignment: {}", out.value);
    assert_eq!(room.statuses().len(), 3);
}

#[tokio::test]
async fn stopping_a_waiting_lane_removes_it_from_the_queue_and_never_fails_it() {
    let mut room = new_room(roster(4, 0, 1), RoomConfig::default(), policy(vec![]), None);
    room.delegate("d1", "investigation", &names("r", 4)).await;
    let s = room.status().await;
    assert_eq!(work_rows(&s, "waiting").count(), 3);
    let work_id = room.coordinator.active_work().unwrap().id;
    room.handle.to_actor.send(ActorMsg::Control(crate::room::lane::ControlCommand::Stop { avatar: "r03".into() })).unwrap();
    let s = room.status().await;
    assert_eq!(work_rows(&s, "waiting").count(), 2, "it left the queue");
    // Cancelled, as a stopped lane is: never Failed for lack of a lane.
    let work = room.coordinator.store().with_tx(|c| crate::room::work::store::work_by_id(c, &work_id)).unwrap().unwrap();
    let of = |a: &str| work.assignments.iter().find(|x| x.avatar == a).unwrap().status;
    assert_eq!(of("r03"), AssignmentStatus::Cancelled);
    assert!(work.assignments.iter().all(|a| a.status != AssignmentStatus::Failed), "{:?}", work.assignments);
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn review_outranks_code_and_one_slot_stays_reserved_for_it() {
    // Probe counts as code here. Two live lanes, one held back for review.
    let limits = AdmissionLimits { live_lanes: 2, parallel_code: Some(2), reserve_review: true };
    let mut room = new_room(roster(1, 2, 2), config(limits), policy(vec![AssignmentKind::Probe]), None);
    room.delegate("d1", "probe", &["p00".to_string(), "p01".to_string()]).await;
    room.delegate("d2", "investigation", &["r00".to_string()]).await;
    let s = room.status().await;
    let phase = |a: &str| s.lanes.iter().find(|l| l.avatar == a && l.lane == "work").map(|l| (l.phase.clone(), l.waiting.clone())).unwrap_or_default();
    assert_ne!(phase("p00").0, "waiting");
    assert_ne!(phase("r00").0, "waiting", "the reserved slot went to review");
    assert_eq!(phase("p01"), ("waiting".to_string(), "live lanes 2/2".to_string()));
    // Probes cannot pass without shelf references here, so only the starts are checked: once the
    // first lanes end, the waiting probe gets its slot.
    room.open_gate();
    for _ in 0..200 {
        room.handle.to_actor.send(ActorMsg::Tick).unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        if room.stats.started.load(Ordering::SeqCst) == 3 {
            return;
        }
    }
    panic!("the waiting probe never started");
}

#[tokio::test]
async fn a_lowered_limit_holds_new_starts_without_killing_running_lanes() {
    let mut room = new_room(roster(4, 0, 4), RoomConfig::default(), policy(vec![]), None);
    room.delegate("d1", "investigation", &names("r", 2)).await;
    let _ = room.status().await;
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 2);
    room.handle.to_actor.send(ActorMsg::SetAdmission(AdmissionLimits { live_lanes: 1, ..AdmissionLimits::default() })).unwrap();
    room.delegate("d2", "investigation", &["r02".to_string()]).await;
    let s = room.status().await;
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 2, "no new start while over the limit");
    assert_eq!(work_rows(&s, "waiting").count(), 1);
    room.open_gate();
    room.run_to_completion(3).await;
}

#[tokio::test]
async fn the_security_lineup_starts_at_once_with_its_default() {
    let registry = Arc::new(RegistryHandle::embedded().expect("registry"));
    let limits = AdmissionLimits::from_preset(&registry.current().preset);
    assert_eq!(limits, AdmissionLimits { live_lanes: 16, parallel_code: None, reserve_review: false });
    let mut room = new_room(registry, RoomConfig::default(), Arc::new(crate::room::policy::security::SecurityPolicy), None);
    let probes: Vec<String> = ["red", "red-web", "red-api", "re"].map(String::from).into();
    room.delegate("d1", "probe", &probes).await;
    room.delegate("d2", "investigation", &["reviewer".to_string(), "researcher".to_string(), "blue".to_string()]).await;
    let s = room.status().await;
    assert_eq!(work_rows(&s, "waiting").count(), 0);
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 7);
}

#[tokio::test]
async fn spend_is_reported_with_no_limits_and_unpriced_models_are_unknown() {
    let priced = Some(Usage { prompt_tokens: 1000, completion_tokens: 100, cost: 0.01 });
    let mut room = new_room(roster(2, 0, 5), RoomConfig::default(), policy(vec![]), priced);
    room.delegate("d1", "investigation", &names("r", 2)).await;
    room.open_gate();
    room.run_to_completion(2).await;
    let s = room.status().await;
    // Two lanes, two model calls each.
    assert!((s.spend.total.usd - 0.04).abs() < 1e-9, "{:?}", s.spend);
    assert_eq!(s.spend.total.tokens, 4400);
    assert!((s.spend.by_phase["investigation"].usd - 0.04).abs() < 1e-9);
    let row = s.lanes.iter().find(|l| l.avatar == "r00").unwrap();
    assert!(row.spend_usd > 0.0 && !row.spend_unknown);
    // The books are a shelf note, per lane and per phase.
    let note: Value = serde_json::from_str(room.shelf.peek("notes/spend/g1").unwrap().unwrap().content.as_deref().unwrap()).unwrap();
    assert!(note["by_phase"]["investigation"]["calls"].as_u64().unwrap() >= 2);
    assert!(note["by_avatar"]["r00"]["cost"].as_f64().unwrap() > 0.0);

    let unpriced = Some(Usage { prompt_tokens: 41_000, completion_tokens: 0, cost: 0.0 });
    let mut room = new_room(roster(1, 0, 5), RoomConfig::default(), policy(vec![]), unpriced);
    room.delegate("d1", "investigation", &names("r", 1)).await;
    room.open_gate();
    room.run_to_completion(1).await;
    let s = room.status().await;
    let row = s.lanes.iter().find(|l| l.avatar == "r00").unwrap();
    assert!(row.spend_unknown && row.spend_usd == 0.0 && row.spend_tokens >= 41_000, "{row:?}");
    assert!(s.spend.total.unpriced_calls >= 1);
}

#[tokio::test]
async fn a_budget_limit_holds_starts_and_lifting_it_releases_them() {
    let mut room = new_room(roster(2, 0, 5), RoomConfig::default(), policy(vec![]), None);
    room.handle.to_actor.send(ActorMsg::SetBudget(BudgetLimits { all_hard: Some(0.0), ..Default::default() })).unwrap();
    room.delegate("d1", "investigation", &names("r", 2)).await;
    let s = room.status().await;
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 0);
    assert!(work_rows(&s, "waiting").all(|l| l.waiting == "budget"));
    assert_eq!(work_rows(&s, "waiting").count(), 2);
    assert!(room.statuses().iter().all(|(_, st)| st.is_pending()));
    room.handle.to_actor.send(ActorMsg::SetBudget(BudgetLimits::default())).unwrap();
    room.open_gate();
    room.run_to_completion(2).await;
}

#[tokio::test]
async fn a_request_the_store_cancelled_while_it_waited_never_starts_a_lane() {
    let limits = AdmissionLimits { live_lanes: 1, parallel_code: None, reserve_review: false };
    let mut room = new_room(roster(3, 0, 1), config(limits), policy(vec![]), None);
    room.delegate("d1", "investigation", &["r00".to_string()]).await;
    room.delegate("d2", "investigation", &["r01".to_string()]).await;
    let _ = room.status().await;
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 1);
    // The target re-check (or a clear) cancels the waiting assignment in the store.
    let waiting = room.coordinator.active_work().unwrap().assignments.into_iter().find(|a| a.avatar == "r01").unwrap();
    room.coordinator.cancel_for_checklist(&waiting.id, "cancelled while it waited");
    room.open_gate();
    for _ in 0..60 {
        room.handle.to_actor.send(ActorMsg::Tick).unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let s = room.status().await;
    let r01 = s.lanes.iter().find(|l| l.avatar == "r01" && l.lane == "work").map(|l| (l.phase.clone(), l.waiting.clone())).unwrap_or_default();
    assert!(r01.0 != "investigation" && r01.0 != "waiting", "the cancelled request started or still waits: {r01:?}");
}
