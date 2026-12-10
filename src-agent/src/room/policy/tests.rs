//! Policy tests: selection by workflow id, the security policy against the
//! tables it replaced, and the inert checklist core under a test policy.

use std::sync::Arc;

use rusqlite::Connection;
use serde_json::{json, Value};
use tokio::sync::mpsc::unbounded_channel;

use super::checklist::{self, REFUSAL, WRITE_TOOLS};
use super::security::{SecurityPolicy, SPECIALISTS};
use super::*;
use crate::dto::chat::{FunctionCall, ToolCall};
use crate::room::actor::{BuiltinHost, LaneRef, RoomToolRouter};
use crate::room::clerk::Clerk;
use crate::room::lane::{LaneKind, ToolRouter, ToolSpec};
use crate::room::registry::{load, source, RegistryHandle};
use crate::room::types::{AssignmentKind as K, AssignmentStatus};
use crate::room::work::{store, Coordinator, WorkStore};

/// The security policy plus one hard slot, with `probe` as its code-writing kind.
pub(crate) struct HardSlotPolicy {
    inner: SecurityPolicy,
}

impl HardSlotPolicy {
    pub(crate) fn new() -> Self {
        Self { inner: SecurityPolicy }
    }
}

const SLOTS: &[SlotDecl] = &[SlotDecl { id: "target_branch", hard: true }];

impl PresetPolicy for HardSlotPolicy {
    fn id(&self) -> &'static str {
        "hard-slot-test"
    }
    fn kinds(&self) -> &[K] {
        self.inner.kinds()
    }
    fn roles_for(&self, k: K, r: &Registry) -> Vec<String> {
        self.inner.roles_for(k, r)
    }
    fn refusal(&self, k: K, r: &Registry) -> String {
        self.inner.refusal(k, r)
    }
    fn is_production(&self, k: K) -> bool {
        self.inner.is_production(k)
    }
    fn may_reference(&self, k: K) -> bool {
        self.inner.may_reference(k)
    }
    fn writes_code(&self, k: K) -> bool {
        k == K::Probe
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
    fn check_first_batch(&self, w: &Work, b: &[Draft]) -> R<()> {
        self.inner.check_first_batch(w, b)
    }
    fn check_item(&self, c: &mut ItemCtx<'_>) -> R<()> {
        self.inner.check_item(c)
    }
    fn on_task_complete(&self, own: &Assignment, o: Outcome, refs: &[Reference], s: &Shelf) -> R<()> {
        self.inner.on_task_complete(own, o, refs, s)
    }
    fn on_publish(&self, conn: &Connection, s: &Shelf, w: &Work, a: &str, id: &str, t: &str, args: &Value) -> R<Option<String>> {
        self.inner.on_publish(conn, s, w, a, id, t, args)
    }
    fn assert_finishable(&self, c: &FinishCtx<'_>) -> R<()> {
        self.inner.assert_finishable(c)
    }
    fn dispatch(&self, c: &DispatchCtx<'_>) -> R<Vec<Effect>> {
        self.inner.dispatch(c)
    }
    fn audit(&self, i: &AuditInput<'_>) -> R<Vec<Finding>> {
        self.inner.audit(i)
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
    fn browse(&self, s: &Shelf) -> Browse {
        self.inner.browse(s)
    }
    fn gate_counts(&self, i: &[ShelfEntry]) -> gate::Counts {
        self.inner.gate_counts(i)
    }
    fn checklist(&self) -> &[SlotDecl] {
        SLOTS
    }
}

fn embedded() -> Arc<crate::room::registry::Registry> {
    Arc::new(load::build_base("security", &source::embedded_tree("security")).expect("registry"))
}

// ---- selection ----

#[test]
fn the_security_workflow_resolves_and_an_unknown_one_is_a_hard_error() {
    assert_eq!(resolve("security").expect("security").id(), "security");
    assert_eq!(resolve("nope").err().as_deref(), Some("unknown workflow 'nope'"));
}

#[test]
fn the_manifest_check_and_the_policy_table_name_the_same_workflows() {
    let table: Vec<&str> = POLICIES.iter().map(|(id, _)| *id).collect();
    assert_eq!(table, WORKFLOW_IDS);
    assert_eq!(crate::room::registry::preset::WORKFLOWS, WORKFLOW_IDS);
    for (id, make) in POLICIES {
        assert_eq!(make().id(), *id);
    }
}

#[test]
fn a_room_opens_under_the_policy_its_manifest_names() {
    let dir = std::env::temp_dir().join(format!("koma-policy-{}", crate::room::work::tests_nonce()));
    std::fs::create_dir_all(&dir).expect("dir");
    let registry = RegistryHandle::embedded().expect("registry");
    assert_eq!(registry.current().preset.workflow, "security");
    let policy = resolve(&registry.current().preset.workflow).expect("policy");
    assert_eq!(policy.id(), "security");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- the security policy against the tables it replaced ----

#[test]
fn security_routing_equals_the_compiled_kind_tables() {
    let registry = embedded();
    let policy = SecurityPolicy;
    assert_eq!(policy.kinds().len(), 5);
    for kind in policy.kinds() {
        let want: Vec<String> = kind.roles().iter().map(|r| r.to_string()).collect();
        assert_eq!(policy.roles_for(*kind, &registry), want, "{kind:?}");
        assert_eq!(policy.is_production(*kind), kind.is_production());
        assert_eq!(policy.may_reference(*kind), kind.may_reference());
        assert!(!policy.writes_code(*kind));
    }
    assert!(!policy.any_writes_code());
}

#[test]
fn security_refusals_are_the_five_old_literals() {
    let registry = embedded();
    let policy = SecurityPolicy;
    for (kind, text) in [
        (K::Probe, "Only Lab Red or Lab RE may take probe"),
        (K::Investigation, "Only Reviewer, Lab Researcher or Lab Blue may take investigation"),
        (K::Verification, "Only Reviewer may take verification"),
        (K::Report, "Only Lab Reporter may take report"),
        (K::Execution, "Only Lab Builder or Lab Blue may take execution"),
    ] {
        assert_eq!(policy.refusal(kind, &registry), text);
    }
}

#[test]
fn security_constants_are_the_old_ones() {
    let policy = SecurityPolicy;
    assert_eq!(policy.specialists(), &SPECIALISTS);
    assert_eq!(policy.clerk_flag_roles(), &["red", "reviewer", "reporter"]);
    assert!(policy.oracle());
    assert_eq!(policy.host(), GitMode::None);
    assert!(policy.checklist().is_empty());
}

#[test]
fn the_delegate_enum_in_the_chief_asset_names_the_policys_kinds() {
    let tools = include_str!("../../../../src-misc/ultra/presets/security/roles/chief/tools.toml");
    for kind in SecurityPolicy.kinds() {
        assert!(tools.contains(&format!("\"{}\"", kind.as_str())), "{kind:?} missing from the group_delegate enum");
    }
}

#[test]
fn every_kind_has_a_route_and_a_message_in_the_manifest() {
    let registry = embedded();
    for kind in SecurityPolicy.kinds() {
        assert!(registry.preset.routing.contains_key(kind.as_str()), "{kind:?} has no route");
        assert!(registry.preset.messages.contains_key(kind.as_str()), "{kind:?} has no message");
    }
}

// ---- the checklist core ----

fn co(policy: Option<Arc<dyn PresetPolicy>>) -> Coordinator {
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let registry = Arc::new(RegistryHandle::embedded().expect("registry"));
    let co = Coordinator::new(WorkStore::open_in_memory().expect("store"), shelf, registry);
    match policy {
        Some(p) => co.with_policy(p),
        None => co,
    }
}

fn set_slot(co: &Coordinator, value: Option<&str>) {
    co.store()
        .with_tx(|c| {
            c.execute("UPDATE ultra_checklist SET value = ?1 WHERE slot = 'target_branch'", [value]).map_err(|e| e.to_string())?;
            Ok(())
        })
        .expect("slot");
}

fn tables(co: &Coordinator) -> Vec<String> {
    co.store()
        .with_tx(|c| {
            let mut stmt = c.prepare("SELECT name FROM sqlite_master WHERE type='table'").map_err(|e| e.to_string())?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
            Ok(rows.filter_map(Result::ok).collect())
        })
        .expect("tables")
}

fn delegate(co: &Coordinator, avatar: &str, kind: &str, dispatch: &str) -> Value {
    co.call(
        &crate::room::work::Caller::Chief,
        "group_delegate",
        &json!({ "goal_key": "g1", "goal": "goal", "dispatch_key": dispatch,
                 "assignments": [{ "avatar": avatar, "kind": kind, "prompt": "do it" }] }),
    )
    .value
}

fn rows(co: &Coordinator) -> (i64, i64) {
    co.store()
        .with_tx(|c| {
            let one = |t: &str| c.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get::<_, i64>(0)).map_err(|e| e.to_string());
            Ok((one("works")?, one("assignments")?))
        })
        .expect("rows")
}

#[test]
fn gate_1_refuses_code_work_with_an_empty_hard_slot_and_leaves_no_rows() {
    let co = co(Some(Arc::new(HardSlotPolicy::new())));
    assert!(tables(&co).contains(&"ultra_checklist".to_string()));
    let out = delegate(&co, "red", "probe", "d1");
    assert_eq!(out, json!({ "error": REFUSAL }));
    assert_eq!(rows(&co), (0, 0), "a refused delegate left a row behind");
    // Read-only work is not stopped by the slot (the security rule that a first batch needs a
    // probe still applies, so it is refused for that reason, not for the checklist).
    let other = delegate(&co, "reviewer", "investigation", "d2");
    assert_ne!(other, json!({ "error": REFUSAL }));
    assert_eq!(co.checklist_refusal(None, &[K::Investigation]), None);
}

#[test]
fn filling_the_slot_lets_code_work_through_and_clearing_it_refuses_again() {
    let co = co(Some(Arc::new(HardSlotPolicy::new())));
    set_slot(&co, Some(r#"{"kind":"branch","name":"x"}"#));
    let out = delegate(&co, "red", "probe", "d1");
    assert!(out.get("error").is_none(), "{out}");
    assert_eq!(co.checklist_refusal(None, &[K::Probe]), None);
    set_slot(&co, None);
    assert_eq!(co.checklist_refusal(None, &[K::Probe]).as_deref(), Some(REFUSAL));
    assert_eq!(co.checklist_refusal(None, &[K::Investigation]), None);
}

#[test]
fn security_declares_no_checklist_so_nothing_touches_the_table() {
    let co = co(None);
    let out = delegate(&co, "red", "probe", "d1");
    assert!(out.get("error").is_none(), "{out}");
    assert_eq!(co.checklist_refusal(None, &[K::Probe, K::Execution]), None);
    assert_eq!(co.chat_write_refusal(), None);
    let id = co.active_work().expect("work").assignments[0].id.clone();
    co.store().with_tx(|c| store::set_assignment_status(c, &id, AssignmentStatus::Failed)).expect("status");
    assert!(!tables(&co).contains(&"ultra_checklist".to_string()));
}

struct Writes;

impl BuiltinHost for Writes {
    fn run(&self, _a: &str, _k: LaneKind, call: &ToolCall) -> String {
        format!("ran {}", call.function.name)
    }
    fn specs(&self, _k: LaneKind) -> Vec<ToolSpec> {
        ["read", "grep", "write", "edit", "delete", "bash"]
            .iter()
            .map(|n| ToolSpec { name: n.to_string(), description: String::new(), parameters: json!({ "type": "object" }) })
            .collect()
    }
}

fn tool(name: &str) -> ToolCall {
    ToolCall {
        id: format!("c-{name}"),
        kind: "function".into(),
        function: FunctionCall { name: name.into(), arguments: "{}".into() },
    }
}

#[test]
fn gate_6_the_router_asks_the_slot_on_every_call() {
    let co = Arc::new(co(Some(Arc::new(HardSlotPolicy::new()))));
    let registry = RegistryHandle::embedded().expect("registry");
    let (tx, _rx) = unbounded_channel();
    let build = |is_chief: bool| {
        RoomToolRouter::new(
            LaneRef { avatar: "red".into(), kind: LaneKind::Chat, assignment_id: None, is_chief, is_clerk: false },
            Arc::clone(&co),
            Arc::new(Shelf::open_in_memory().expect("shelf")),
            Arc::new(std::sync::Mutex::new(Clerk::new())),
            registry.current(),
            Arc::new(Writes),
            tx.clone(),
        )
    };
    let lane = build(false);
    let chief = build(true);
    for name in WRITE_TOOLS {
        assert!(lane.advertised().iter().any(|t| t.name == *name), "{name} is not offered, the test proves nothing");
        assert_eq!(lane.run(&tool(name)).result, REFUSAL, "{name}");
        assert_eq!(chief.run(&tool(name)).result, format!("ran {name}"), "chief {name}");
    }
    for name in ["read", "grep"] {
        assert_eq!(lane.run(&tool(name)).result, format!("ran {name}"));
    }
    set_slot(&co, Some(r#"{"kind":"branch","name":"x"}"#));
    for name in WRITE_TOOLS {
        assert_eq!(lane.run(&tool(name)).result, format!("ran {name}"), "{name} after the slot was set");
    }
    // The same router instance, not rebuilt: clearing the slot refuses again.
    set_slot(&co, None);
    assert_eq!(lane.run(&tool("write")).result, REFUSAL);
}

#[test]
fn the_security_router_never_reads_the_slot() {
    let co = Arc::new(co(None));
    let registry = RegistryHandle::embedded().expect("registry");
    let (tx, _rx) = unbounded_channel();
    let lane = RoomToolRouter::new(
        LaneRef { avatar: "red".into(), kind: LaneKind::Chat, assignment_id: None, is_chief: false, is_clerk: false },
        co,
        Arc::new(Shelf::open_in_memory().expect("shelf")),
        Arc::new(std::sync::Mutex::new(Clerk::new())),
        registry.current(),
        Arc::new(Writes),
        tx,
    );
    assert_eq!(lane.run(&tool("write")).result, "ran write");
}

#[test]
fn migrate_makes_one_empty_row_per_declared_slot_and_is_repeatable() {
    let conn = Connection::open_in_memory().expect("db");
    let declared = [SlotDecl { id: "target_branch", hard: true }, SlotDecl { id: "test_command", hard: false }];
    checklist::migrate(&conn, &declared).expect("first");
    checklist::migrate(&conn, &declared).expect("again");
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM ultra_checklist WHERE value IS NULL", [], |r| r.get(0)).expect("count");
    assert_eq!(n, 2);
    assert!(checklist::slot_empty(&conn, "target_branch"));
    assert!(checklist::refusal(&conn, &declared).is_some());
    conn.execute("UPDATE ultra_checklist SET value = 'x' WHERE slot = 'target_branch'", []).expect("set");
    assert!(checklist::refusal(&conn, &declared).is_none(), "a soft slot never blocks");
}
