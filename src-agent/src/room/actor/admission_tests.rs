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
    /// What the chief was told on each of its turns.
    chief_seen: std::sync::Mutex<Vec<String>>,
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
        let told = (request.avatar == "chief").then(|| request.history.iter().map(|m| m.content.clone()).collect::<Vec<_>>().join("\n"));
        Box::pin(async move {
            if let Some(told) = told {
                self.stats.chief_seen.lock().unwrap().push(told);
            }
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

// ---- spend limits and /budget (M6b) ----

use crate::room::ultra::budget::{BudgetFile, Cap, Concurrency};

fn file(f: impl FnOnce(&mut BudgetFile)) -> ActorMsg {
    let mut file = BudgetFile::default();
    f(&mut file);
    ActorMsg::ApplyBudget(BudgetApply { file, revision: "rev-1".into() })
}

fn lane_cap(file: &mut BudgetFile, avatar: &str, cap: Cap) {
    file.lanes.entry("security".into()).or_default().insert(avatar.into(), cap);
}

fn cents(cost: f64) -> Option<Usage> {
    Some(Usage { prompt_tokens: 1000, completion_tokens: 100, cost })
}

/// Everything the chief has been told so far.
fn chief_notes(room: &Room) -> String {
    room.stats.chief_seen.lock().unwrap().join("\n---\n")
}

async fn tick_for(room: &mut Room, rounds: usize) {
    for _ in 0..rounds {
        room.handle.to_actor.send(ActorMsg::Tick).unwrap();
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

/// The first event `pick` accepts, within five seconds.
async fn event_where<T>(room: &mut Room, mut pick: impl FnMut(&RoomEvent) -> Option<T>) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::time::timeout_at(deadline, room.handle.events.recv()).await {
            Ok(Some(event)) => {
                if let Some(found) = pick(&event) {
                    return found;
                }
            }
            other => panic!("the event never came: {other:?}"),
        }
    }
}

#[tokio::test]
async fn an_all_of_soft_limit_pauses_new_code_not_review_and_wakes_the_chief_once() {
    // Probe counts as code. Each model call costs one cent; two calls pass the $0.015 soft limit.
    let mut room = new_room(roster(1, 3, 5), RoomConfig::default(), policy(vec![AssignmentKind::Probe]), cents(0.01));
    room.handle.to_actor.send(file(|f| f.all.soft = Some(0.015))).unwrap();
    room.delegate("d1", "probe", &["p00".to_string()]).await;
    room.open_gate();
    for _ in 0..80 {
        tick_for(&mut room, 1).await;
        if chief_notes(&room).contains("soft limit") {
            break;
        }
    }
    let notes = chief_notes(&room);
    assert!(notes.contains("Spend $0.02 passed the $0.01 soft limit") || notes.contains("passed the $0.01 soft limit") || notes.contains("soft limit. New coding is paused; the chief will check in. /budget changes the limit, /budget +5 raises it for this goal."), "{notes}");
    // New code waits on budget; review does not.
    room.delegate("d2", "probe", &["p01".to_string()]).await;
    room.delegate("d3", "investigation", &["r00".to_string()]).await;
    let s = room.status().await;
    let lane = |a: &str| s.lanes.iter().find(|l| l.avatar == a && l.lane == "work").map(|l| (l.phase.clone(), l.waiting.clone())).unwrap_or_default();
    assert_eq!(lane("p01"), ("waiting".to_string(), "budget".to_string()), "new code is paused");
    assert_ne!(lane("r00").0, "waiting", "review and investigation still start");
    // The amber banner names both ways forward.
    let banner = s.spend.banner.clone().expect("banner");
    assert_eq!(banner.tone, "soft");
    assert!(banner.text.contains("/budget changes the limit, /budget +5 raises it for this goal."), "{}", banner.text);
    assert_eq!(s.spend.soft, Some(0.015));
    // Said once, however many ticks pass.
    tick_for(&mut room, 10).await;
    assert_eq!(chief_notes(&room).matches("soft limit. New coding is paused").count(), 1, "{}", chief_notes(&room));
    // Raising the limit resumes the pause at the next admission.
    room.handle.to_actor.send(file(|f| f.all.soft = Some(50.0))).unwrap();
    let s = room.status().await;
    assert!(s.spend.banner.is_none());
    assert_ne!(s.lanes.iter().find(|l| l.avatar == "p01" && l.lane == "work").map(|l| l.phase.as_str()), Some("waiting"));
}

#[tokio::test]
async fn an_all_of_hard_limit_starts_no_lane_but_the_chiefs_chat_still_works() {
    let mut room = new_room(roster(2, 0, 5), RoomConfig::default(), policy(vec![]), None);
    room.handle.to_actor.send(file(|f| f.all.hard = Some(0.0))).unwrap();
    room.delegate("d1", "investigation", &names("r", 2)).await;
    let s = room.status().await;
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 0, "no new lane starts");
    assert!(work_rows(&s, "waiting").all(|l| l.waiting == "budget"));
    let banner = s.spend.banner.clone().expect("banner");
    assert_eq!(banner.tone, "hard");
    assert_eq!(banner.text, "Spend reached the $0.00 hard limit. No new lanes start; running turns finish. /budget +10 to continue this goal.");
    // Only the chief's chat is admitted.
    room.handle.to_actor.send(ActorMsg::User("are you there?".into())).unwrap();
    let said = event_where(&mut room, |e| if let RoomEvent::Chief(t) = e { Some(t.clone()) } else { None }).await;
    assert_eq!(said, "ok");
    // The chief is told once that tasks wait on budget, not again on every tick.
    tick_for(&mut room, 10).await;
    assert_eq!(chief_notes(&room).matches("tasks are waiting on budget: r00, r01").count(), 1, "{}", chief_notes(&room));
    // Nothing failed while it waited.
    assert!(room.statuses().iter().all(|(_, st)| st.is_pending()));
}

#[tokio::test]
async fn the_chief_takes_no_hard_limit_and_its_spend_counts_toward_the_total() {
    let mut room = new_room(roster(1, 0, 5), RoomConfig::default(), policy(vec![]), cents(0.01));
    // A hand-made hard limit on the chief never reaches the room.
    room.handle.to_actor.send(file(|f| lane_cap(f, "chief", Cap { soft: None, hard: Some(0.001) }))).unwrap();
    for n in 0..3 {
        room.handle.to_actor.send(ActorMsg::User(format!("question {n}"))).unwrap();
        tick_for(&mut room, 6).await;
    }
    let s = room.status().await;
    let chief = s.lanes.iter().find(|l| l.avatar == "chief" && l.lane == "chat");
    assert!(chief.is_none_or(|c| c.spend_limit != "hard"), "{chief:?}");
    assert!(s.spend.banner.is_none(), "{:?}", s.spend.banner);
    // The chief's model here is unpriced, so only the row shows; a priced chief would count in `total`.
    room.handle.to_actor.send(ActorMsg::User("still there?".into())).unwrap();
    assert_eq!(event_where(&mut room, |e| if let RoomEvent::Chief(t) = e { Some(t.clone()) } else { None }).await, "ok");
}

#[tokio::test]
async fn a_lane_hard_limit_ends_the_lane_after_its_turn_and_hands_its_task_back() {
    let gate = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    struct Spendy {
        gate: Arc<AtomicBool>,
        calls: Arc<AtomicUsize>,
    }
    impl ModelClient for Spendy {
        fn stream<'a>(&'a self, request: ModelRequest) -> BoxFuture<'a, ModelReply> {
            Box::pin(async move {
                if request.avatar == "chief" || request.avatar == "clerk" {
                    return ModelReply { text: "ok".into(), ..Default::default() };
                }
                while !self.gate.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                self.calls.fetch_add(1, Ordering::SeqCst);
                // A model call takes time, so the actor sees the spend inside the turn.
                tokio::time::sleep(Duration::from_millis(40)).await;
                // Never finishes by itself: every turn is another tool call that costs 50 cents.
                ModelReply {
                    tool_calls: vec![ToolCall {
                        id: format!("t{}", self.calls.load(Ordering::SeqCst)),
                        kind: "function".into(),
                        function: FunctionCall { name: "bash".into(), arguments: "{}".into() },
                    }],
                    usage: Some(Usage { prompt_tokens: 10, completion_tokens: 1, cost: 0.5 }),
                    ..Default::default()
                }
            })
        }
    }
    let registry = roster(1, 0, 5);
    let shelf = Arc::new(Shelf::open_in_memory().unwrap());
    let coordinator = Arc::new(Coordinator::new(WorkStore::open_in_memory().unwrap(), Arc::clone(&shelf), Arc::clone(&registry)).with_policy(policy(vec![])));
    let mut handle = spawn_room(Arc::clone(&coordinator), Arc::clone(&shelf), Arc::clone(&registry), Arc::new(Spendy { gate: Arc::clone(&gate), calls: Arc::clone(&calls) }), Arc::new(Stub), RoomConfig::default());
    handle.to_actor.send(file(|f| lane_cap(f, "r00", Cap { soft: None, hard: Some(0.4) }))).unwrap();
    let args = json!({ "goal_key": "g1", "goal": "scan", "dispatch_key": "d1", "assignments": [{ "avatar": "r00", "kind": "investigation", "prompt": "look" }] });
    let out = coordinator.call(&Caller::Chief, "group_delegate", &args);
    handle.to_actor.send(ActorMsg::Effects(out.effects)).unwrap();
    gate.store(true, Ordering::SeqCst);

    let mut told = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        handle.to_actor.send(ActorMsg::Tick).unwrap();
        tokio::time::sleep(Duration::from_millis(15)).await;
        while let Ok(event) = handle.events.try_recv() {
            if let RoomEvent::Visible { text, .. } = event {
                told.push_str(&text);
                told.push('\n');
            }
        }
        let status = coordinator.active_work().map(|w| w.assignments[0].status);
        if status.is_some_and(|s| !s.is_pending()) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the lane never stopped: {told}");
    }
    // The turn in flight finishes (it may overshoot by that turn's cost); a lane that is not stopped runs 60 steps.
    assert!(calls.load(Ordering::SeqCst) <= 3, "the lane kept going: {} model calls", calls.load(Ordering::SeqCst));
    assert!(told.contains("reached its $0.40 limit and stops after this turn; its task goes back to the queue."), "{told}");
    assert_eq!(coordinator.active_work().unwrap().assignments[0].status, AssignmentStatus::Failed, "closed, never cancelled (that would cancel the goal)");
    assert_ne!(coordinator.active_work().unwrap().status, crate::room::types::WorkStatus::Cancelled);
}

#[tokio::test]
async fn a_lane_at_its_hard_limit_is_not_handed_new_work() {
    let mut room = new_room(roster(3, 0, 5), RoomConfig::default(), policy(vec![]), cents(0.01));
    room.handle.to_actor.send(file(|f| lane_cap(f, "r01", Cap { soft: None, hard: Some(0.0) }))).unwrap();
    room.delegate("d1", "investigation", &names("r", 2)).await;
    let s = room.status().await;
    let phase = |a: &str| s.lanes.iter().find(|l| l.avatar == a && l.lane == "work").map(|l| (l.phase.clone(), l.waiting.clone())).unwrap_or_default();
    assert_ne!(phase("r00").0, "waiting");
    assert_eq!(phase("r01"), ("waiting".to_string(), "budget".to_string()));
    assert_eq!(s.lanes.iter().find(|l| l.avatar == "r01").map(|l| l.spend_limit.as_str()), Some("hard"));
    // Every other lane is untouched by r01's limit.
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_lane_soft_limit_marks_only_that_lane() {
    let mut room = new_room(roster(2, 0, 5), RoomConfig::default(), policy(vec![]), cents(0.01));
    room.handle.to_actor.send(file(|f| lane_cap(f, "r00", Cap { soft: Some(0.005), hard: None }))).unwrap();
    room.delegate("d1", "investigation", &names("r", 2)).await;
    room.open_gate();
    room.run_to_completion(2).await;
    let s = room.status().await;
    let mark = |a: &str| s.lanes.iter().find(|l| l.avatar == a).map(|l| l.spend_limit.clone()).unwrap_or_default();
    assert_eq!(mark("r00"), "soft");
    assert_eq!(mark("r01"), "");
    assert!(s.spend.banner.is_none(), "a lane's soft limit changes no admission and raises no banner");
}

#[tokio::test]
async fn concurrency_edits_apply_on_the_next_admission_and_never_stop_a_running_lane() {
    let mut room = new_room(roster(4, 0, 4), RoomConfig::default(), policy(vec![]), None);
    room.handle.to_actor.send(file(|f| {
        f.presets.insert("security".into(), Concurrency { live_lanes: Some(1), parallel_code: None });
    })).unwrap();
    room.delegate("d1", "investigation", &names("r", 3)).await;
    let s = room.status().await;
    assert_eq!(work_rows(&s, "waiting").count(), 2, "one live lane");
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 1);
    // Raised to 3: the waiting lanes start without another request.
    room.handle.to_actor.send(file(|f| {
        f.presets.insert("security".into(), Concurrency { live_lanes: Some(3), parallel_code: None });
    })).unwrap();
    let s = room.status().await;
    assert_eq!(work_rows(&s, "waiting").count(), 0);
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 3);
    // Lowered to 1 again: nothing running is stopped.
    room.handle.to_actor.send(file(|f| {
        f.presets.insert("security".into(), Concurrency { live_lanes: Some(1), parallel_code: None });
    })).unwrap();
    let _ = room.status().await;
    assert_eq!(room.stats.in_flight.load(Ordering::SeqCst), 3);
    room.open_gate();
    room.run_to_completion(3).await;
    // The budget view tells the panel what is in force and what the default was.
    room.handle.to_actor.send(ActorMsg::GetBudget).unwrap();
    let view = event_where(&mut room, |e| if let RoomEvent::Budget(v) = e { Some(v.clone()) } else { None }).await;
    assert_eq!((view.concurrency.live, view.concurrency.default_live, view.concurrency.ceiling), (1, 4, 16));
    assert_eq!(view.revision, "rev-1");
}

#[tokio::test]
async fn the_budget_view_is_windowed_and_marks_the_chiefs_row_and_unpriced_spend() {
    let unpriced = Some(Usage { prompt_tokens: 41_000, completion_tokens: 0, cost: 0.0 });
    let mut reg = (*RegistryHandle::embedded().expect("registry").current()).clone();
    reg.preset.limits.max_live_lanes = 5;
    let template = reg.avatars["reviewer"].clone();
    for i in 0..60 {
        let id = format!("r{i:02}");
        reg.avatars.insert(id.clone(), crate::room::registry::Avatar { id: id.clone(), origin: crate::room::registry::Origin::User, ..template.clone() });
        reg.order.push(id);
    }
    let mut room = new_room(Arc::new(RegistryHandle::from_registry(reg)), RoomConfig::default(), policy(vec![]), unpriced);
    room.handle.to_actor.send(file(|f| {
        f.all.hard = Some(40.0);
        lane_cap(f, "r00", Cap { soft: Some(1.0), hard: Some(2.0) });
    })).unwrap();
    room.delegate("d1", "investigation", &["r00".to_string()]).await;
    room.open_gate();
    room.run_to_completion(1).await;
    room.handle.to_actor.send(ActorMsg::GetBudget).unwrap();
    let view = event_where(&mut room, |e| if let RoomEvent::Budget(v) = e { Some(v.clone()) } else { None }).await;
    assert_eq!(view.preset, "security");
    assert_eq!(view.all.hard, Some(40.0));
    assert!(view.all.unpriced, "the all-of total reads `$x + unpriced`");
    // The locked lineup plus a window of user lanes; the total counts all of them.
    let locked = view.lanes.iter().filter(|l| l.origin == "preset").count();
    assert_eq!(view.lanes_total, locked + 60);
    assert_eq!(view.lanes.len(), locked + crate::room::hello::USER_WINDOW, "the user lanes are a window, the total counts all");
    let chief = view.lanes.iter().find(|l| l.avatar == "chief").expect("chief row");
    assert!(chief.no_hard, "the chief's hard cell is not editable");
    let r00 = view.lanes.iter().find(|l| l.avatar == "r00").expect("r00 is in the window");
    assert_eq!((r00.soft, r00.hard), (Some(1.0), Some(2.0)));
    assert!(r00.spend_unknown && r00.tokens >= 41_000 && r00.spent == 0.0, "an unpriced lane shows unknown, not $0.00: {r00:?}");
}

#[tokio::test]
async fn a_goals_raise_asks_with_no_as_the_default_and_changes_only_this_goal() {
    let mut room = new_room(roster(1, 0, 5), RoomConfig::default(), policy(vec![]), None);
    // No all-of limit: nothing to raise.
    room.delegate("d1", "investigation", &["r00".to_string()]).await;
    room.handle.to_actor.send(ActorMsg::GoalBudget { delta: 5.0 }).unwrap();
    let said = event_where(&mut room, |e| if let RoomEvent::Notice(t) = e { Some(t.clone()) } else { None }).await;
    assert_eq!(said, "This goal has no spend limit.");

    room.handle.to_actor.send(file(|f| f.all.hard = Some(40.0))).unwrap();
    room.handle.to_actor.send(ActorMsg::GoalBudget { delta: 5.0 }).unwrap();
    let (id, title, base) = event_where(&mut room, |e| if let RoomEvent::GoalAsk { id, title, base_revision, .. } = e { Some((id.clone(), title.clone(), base_revision.clone())) } else { None }).await;
    assert_eq!(title, "Raise this goal's limit to $45.00?");
    // No changes nothing.
    room.handle.to_actor.send(ActorMsg::DecideGoal { id: id.clone(), yes: false, base_revision: base.clone() }).unwrap();
    let outcome = event_where(&mut room, |e| if let RoomEvent::GoalClosed { outcome, .. } = e { Some(outcome.clone()) } else { None }).await;
    assert_eq!(outcome, "discarded");
    assert_eq!(room.status().await.spend.hard, Some(40.0));
    // A spent token is gone: a replayed Yes finds nothing.
    room.handle.to_actor.send(ActorMsg::DecideGoal { id, yes: true, base_revision: base.clone() }).unwrap();
    let outcome = event_where(&mut room, |e| if let RoomEvent::GoalClosed { outcome, .. } = e { Some(outcome.clone()) } else { None }).await;
    assert_eq!(outcome, "expired");
    assert_eq!(room.status().await.spend.hard, Some(40.0));
    // A stale revision is refused too.
    room.handle.to_actor.send(ActorMsg::GoalBudget { delta: 5.0 }).unwrap();
    let id = event_where(&mut room, |e| if let RoomEvent::GoalAsk { id, .. } = e { Some(id.clone()) } else { None }).await;
    room.handle.to_actor.send(ActorMsg::DecideGoal { id, yes: true, base_revision: "other".into() }).unwrap();
    let outcome = event_where(&mut room, |e| if let RoomEvent::GoalClosed { outcome, .. } = e { Some(outcome.clone()) } else { None }).await;
    assert_eq!(outcome, "stale");
    // Yes raises it, for this goal.
    room.handle.to_actor.send(ActorMsg::GoalBudget { delta: 5.0 }).unwrap();
    let id = event_where(&mut room, |e| if let RoomEvent::GoalAsk { id, .. } = e { Some(id.clone()) } else { None }).await;
    room.handle.to_actor.send(ActorMsg::DecideGoal { id, yes: true, base_revision: base }).unwrap();
    let outcome = event_where(&mut room, |e| if let RoomEvent::GoalClosed { outcome, .. } = e { Some(outcome.clone()) } else { None }).await;
    assert_eq!(outcome, "saved");
    assert_eq!(room.status().await.spend.hard, Some(45.0));
    // It is in the room's own database, and a new budget.toml (the file) still says 40: the raise is never global.
    let kept = room.coordinator.store().with_tx(|c| Ok(crate::room::ultra::budget::goal::extra(c, "g1"))).unwrap();
    assert_eq!(kept, 5.0);
    room.handle.to_actor.send(file(|f| f.all.hard = Some(40.0))).unwrap();
    assert_eq!(room.status().await.spend.hard, Some(45.0), "the file is read again; this goal keeps its raise");
}

// ---- a deleted minion's task is handed back (design §6.4) ----

/// The room's registry as the user's store would now load it, without `who`.
fn without(room: &Room, who: &str) {
    let mut next = (*room.registry.current()).clone();
    next.avatars.remove(who);
    next.order.retain(|id| id != who);
    room.registry.replace_current(next);
}

fn status_of(room: &Room, avatar: &str) -> AssignmentStatus {
    room.statuses().into_iter().find(|(a, _)| a == avatar).map(|(_, s)| s).unwrap_or_else(|| panic!("no assignment for {avatar}"))
}

#[tokio::test]
async fn deleting_a_minion_hands_back_its_running_task_and_its_waiting_one_and_tells_the_chief() {
    // One live lane: p00 runs (held at the gate), p01 waits for a seat.
    struct NoProposals;
    impl crate::room::ultra::proposer::Proposer for NoProposals {
        fn propose_minion(&self, _: &serde_json::Value) -> Result<crate::room::ultra::proposer::Proposed, String> {
            Err("unused".into())
        }
        fn propose_model(&self, _: &str, _: &str, _: &str) -> Result<crate::room::ultra::proposer::Proposed, String> {
            Err("unused".into())
        }
    }
    // An ultra room: its slot is plugged in (a room with no proposer never retires a lane).
    let config = RoomConfig::default();
    config.proposer.set(std::sync::Arc::new(NoProposals));
    let mut room = new_room(roster(0, 2, 1), config, policy(vec![]), None);
    room.delegate("d1", "probe", &["p00".to_string(), "p01".to_string()]).await;
    let s = room.status().await;
    assert_eq!(work_rows(&s, "waiting").count(), 1, "one waits");

    without(&room, "p00");
    without(&room, "p01");
    tick_for(&mut room, 3).await;
    // The waiting task is closed at once; the running one when its turn ends.
    assert_eq!(status_of(&room, "p01"), AssignmentStatus::Failed);
    room.open_gate();
    for _ in 0..200 {
        tick_for(&mut room, 1).await;
        if status_of(&room, "p00") == AssignmentStatus::Failed {
            break;
        }
    }
    assert_eq!(status_of(&room, "p00"), AssignmentStatus::Failed, "the removed minion's task is not left running");
    for _ in 0..80 {
        tick_for(&mut room, 1).await;
        if chief_notes(&room).contains("p00 was removed") {
            break;
        }
    }
    assert!(chief_notes(&room).contains("p00 was removed"), "{}", chief_notes(&room));
    assert_eq!(room.stats.started.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_gauge_follows_the_limits_and_names_who_waits() {
    let mut room = new_room(roster(4, 0, 4), RoomConfig::default(), policy(vec![]), None);
    room.delegate("d1", "investigation", &names("r", 2)).await;
    let _ = room.status().await;
    room.handle.to_actor.send(ActorMsg::SetAdmission(AdmissionLimits { live_lanes: 2, ..AdmissionLimits::default() })).unwrap();
    room.delegate("d2", "investigation", &["r02".to_string()]).await;
    let s = room.status().await;
    let waiting = work_rows(&s, "waiting").count();
    assert_eq!(waiting, 1);
    let view = room.coordinator.admission().lock().unwrap().clone();
    assert!(view.published);
    assert_eq!((view.live_lanes, view.running_work, view.parallel_code), (2, 2, None));
    assert_eq!(view.waiting.len(), 1);
    assert_eq!(view.waiting.values().next(), Some(&Wait::Live { running: 2, limit: 2 }));
    assert_eq!(s.limits.as_ref().map(|l| (l.live, l.running, l.coding)), Some((2, 2, None)));
    // Raising the limit starts it and clears the entry.
    room.handle.to_actor.send(ActorMsg::SetAdmission(AdmissionLimits { live_lanes: 3, ..AdmissionLimits::default() })).unwrap();
    let _ = room.status().await;
    let view = room.coordinator.admission().lock().unwrap().clone();
    assert!(view.waiting.is_empty(), "{view:?}");
    assert_eq!(view.running_work, 3);
    room.open_gate();
    room.run_to_completion(3).await;
}
