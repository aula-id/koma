//! The casual policy: its assets, no target branch and no checklist, owned paths, finishing without a probe, and a whole room run by a
//! scripted model.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio::sync::mpsc::unbounded_channel;

use super::*;
use crate::dto::chat::{ChatMessage, FunctionCall, ToolCall};
use crate::room::actor::{spawn_room, ActorMsg, BuiltinHost, LaneRef, RoomConfig, RoomEvent, RoomHandle, RoomToolRouter};
use crate::room::clerk::Clerk;
use crate::room::lane::{LaneKind, ModelClient, ModelReply, ModelRequest, ToolRouter, ToolSpec};
use crate::room::policy::checklist::WRITE_TOOLS;
use crate::room::policy::target::Target;
use crate::room::registry::{load, source, Registry, RegistryHandle};
use crate::room::types::AssignmentKind as K;
use crate::room::work::{store, Caller, Coordinator, WorkStore};

// ---- fixtures ----

fn temp(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("koma-casual-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn repo(tag: &str) -> PathBuf {
    let dir = temp(tag);
    git(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "a").expect("write");
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "one"]);
    dir
}

fn casual() -> Arc<Registry> {
    Arc::new(load::build_base("casual", &source::embedded_tree("casual")).expect("casual registry"))
}

/// The casual files with `edit` applied to the manifest and the avatar list.
fn casual_with(parallel: u32, extra_coder: bool) -> Registry {
    let mut tree = source::embedded_tree("casual");
    let preset = tree.get("preset.toml").expect("preset").replace("max_parallel_code = 1", &format!("max_parallel_code = {parallel}"));
    tree.insert("preset.toml".into(), preset);
    if extra_coder {
        let preset = tree["preset.toml"].replace("lineup = [\"chief\", \"clerk\", \"coder\"]", "lineup = [\"chief\", \"clerk\", \"coder\", \"coder-bob\"]");
        tree.insert("preset.toml".into(), preset);
        let avatars = format!("{}\n[[avatar]]\nid = \"coder-bob\"\nrole = \"coder\"\nalias = \"CB\"\n", tree["avatars.toml"]);
        tree.insert("avatars.toml".into(), avatars);
    }
    load::build_base("casual", &tree).expect("registry")
}

fn coordinator(registry: Registry, workspace: Option<PathBuf>) -> Arc<Coordinator> {
    let registry = Arc::new(RegistryHandle::from_registry(registry));
    let policy = crate::room::policy::resolve(&registry.current().preset.workflow).expect("policy");
    Arc::new(
        Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::new(Shelf::open_in_memory().expect("shelf")), registry)
            .with_policy(policy)
            .with_workspace(workspace),
    )
}

fn delegate(co: &Coordinator, key: &str, dispatch: &str, items: Value) -> Value {
    co.call(
        &Caller::Chief,
        "group_delegate",
        &json!({ "goal_key": key, "goal": "goal", "dispatch_key": dispatch, "assignments": items }),
    )
    .value
}

fn one(avatar: &str, kind: &str) -> Value {
    json!([{ "avatar": avatar, "kind": kind, "prompt": "do it" }])
}

fn is_err(v: &Value) -> bool {
    v.get("error").is_some()
}

fn branch(name: &str) -> Target {
    Target { kind: "branch".into(), name: Some(name.into()), from: None, ..Default::default() }
}

fn rows(co: &Coordinator) -> i64 {
    co.store()
        .with_tx(|c| c.query_row("SELECT COUNT(*) FROM assignments", [], |r| r.get::<_, i64>(0)).map_err(|e| e.to_string()))
        .expect("rows")
}

fn complete(co: &Coordinator, kind_filter: K) {
    let work = co.active_work().expect("work");
    for a in work.assignments.iter().filter(|a| a.kind == kind_filter) {
        co.store()
            .with_tx(|c| {
                store::submit_assignment(c, &a.id, "done", crate::room::types::Outcome::Passed, &[])?;
                store::set_assignment_status(c, &a.id, crate::room::types::AssignmentStatus::Completed)
            })
            .expect("complete");
    }
}

fn finish(co: &Coordinator, ack: bool) -> Value {
    co.call(&Caller::Chief, "group_finish", &json!({ "report": "all done", "ack_clerk_flags": ack })).value
}

// ---- assets and policy table ----

#[test]
fn the_casual_preset_builds_with_its_lineup_and_unique_aliases() {
    let reg = casual();
    assert_eq!(reg.preset.id, "casual");
    assert_eq!(reg.preset.workflow, "casual");
    assert_eq!(reg.order, vec!["chief", "clerk", "coder"]);
    let aliases: Vec<String> = reg.order.iter().map(|id| reg.alias_of(id)).collect();
    assert_eq!(aliases, vec!["CF", "CK", "CD"]);
    assert_eq!(reg.preset.routing["code"], vec!["coder"]);
    assert_eq!(reg.preset.routing["investigation"], vec!["coder"]);
    assert_eq!(reg.preset.limits.max_live_lanes, 3);
    assert_eq!(reg.preset.limits.max_parallel_code, Some(1));
    for prompt in ["chat_lane", "checkin", "nudge", "wake", "returned", "clerk_pass"] {
        assert!(reg.prompts.contains_key(prompt), "{prompt}");
    }
}

#[test]
fn the_chief_gets_the_casual_delegate_enum_and_no_target_tool() {
    let reg = casual();
    let policy = CasualPolicy;
    let tools = include_str!("../../../../../src-misc/ultra/presets/casual/roles/chief/tools.toml");
    for kind in policy.kinds() {
        assert!(tools.contains(&format!("\"{}\"", kind.as_str())), "{kind:?}");
    }
    assert!(!tools.contains("\"verification\"") && !tools.contains("\"probe\""));
    let has = |role: &str| reg.role(role).expect("role").tools.iter().any(|t| t.handler == "ask_target_branch");
    assert!(!has("chief") && !has("coder") && !has("clerk"), "casual has no target tool");
}

#[test]
fn the_goal_tools_in_another_roles_tools_are_refused_at_load() {
    let chief_tools = source::embedded_tree("ultracode")["roles/chief/tools.toml"].clone();
    for tool in ["propose_goal", "clear_goal", "propose_git_init"] {
        let mut tree = source::embedded_tree("casual");
        let block = chief_tools[chief_tools.find(&format!("[[tool]]\nname = \"{tool}\"")).expect("tool")..].split("[[tool]]").nth(1).expect("block").to_string();
        let coder = format!("{}\n[[tool]]{}", tree["roles/coder/tools.toml"], block);
        tree.insert("roles/coder/tools.toml".into(), coder);
        let err = load::build_base("casual", &tree).expect_err("refused");
        assert!(err.contains("chief-only") && err.contains(tool), "{tool}: {err}");
    }
}

#[test]
fn casual_kinds_routing_and_flags() {
    let reg = casual();
    let p = CasualPolicy;
    assert_eq!(p.kinds(), &[K::Code, K::Investigation]);
    assert!(p.writes_code(K::Code) && !p.writes_code(K::Investigation));
    assert!(p.any_writes_code());
    assert!(p.read_only_kind(K::Investigation) && !p.read_only_kind(K::Code));
    assert_eq!(p.roles_for(K::Code, &reg), vec!["coder"]);
    assert_eq!(p.roles_for(K::Investigation, &reg), vec!["coder"]);
    assert_eq!(p.clerk_flag_roles(), &["coder"]);
    assert!(!p.oracle());
    assert_eq!(p.host(), GitMode::None);
    assert!(p.checklist().is_empty(), "casual has no checklist and no target");
    assert!(!p.confines_writes(&reg));
    assert!(p.confines_writes(&casual_with(2, false)));
}

// ---- the hard check, table-driven over the gate points ----

#[test]
fn a_code_batch_needs_no_target_and_nothing_gates_it() {
    let co = coordinator(casual_with(1, false), None);
    let out = delegate(&co, "g1", "d1", one("coder", "code"));
    assert!(!is_err(&out), "{out}");
    assert_eq!(rows(&co), 1);
    assert_eq!(co.checklist_refusal(None, &[K::Code]), None);
    assert_eq!(co.checklist_refusal(None, &[K::Investigation]), None);
    assert_eq!(co.chat_write_refusal(), None);
    assert!(co.checklist_views().is_empty(), "casual shows no checklist");
}

#[test]
fn casual_has_no_target_to_set_or_clear() {
    let ws = repo("set");
    let co = coordinator(casual_with(1, false), Some(ws.clone()));
    assert!(co.set_target(branch("main"), true).unwrap_err().contains("no target branch"));
    assert!(co.clear_target().unwrap_err().contains("no target branch"));
    assert!(co.checklist_views().is_empty());
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn no_model_tool_can_fill_the_slot() {
    let co = coordinator(casual_with(1, false), None);
    // Neither a coordinator tool nor a forged one writes a hard slot.
    for tool in ["set_target", "group_set_target", "ask_target_branch", "propose_goal", "clear_goal", "propose_git_init", "put_checklist"] {
        let out = co.call(&Caller::Chief, tool, &json!({ "name": "main", "reason": "x" }));
        assert!(is_err(&out.value), "{tool}");
    }
    let lane = Caller::Lane { avatar: "coder".into(), assignment_id: "x".into() };
    assert!(is_err(&co.call(&lane, "group_finish", &json!({ "report": "r" })).value));
    assert!(co.checklist_views().is_empty());
}

#[test]
fn code_runs_on_a_detached_head_and_outside_a_repo_without_any_target() {
    let ws = repo("detached");
    git(&ws, &["checkout", "-q", "--detach"]);
    let co = coordinator(casual_with(1, false), Some(ws.clone()));
    assert!(!is_err(&delegate(&co, "g1", "d1", one("coder", "code"))));
    let _ = std::fs::remove_dir_all(&ws);

    let plain = temp("plain");
    let co = coordinator(casual_with(1, false), Some(plain.clone()));
    assert!(!is_err(&delegate(&co, "g1", "d1", one("coder", "code"))));
    let _ = std::fs::remove_dir_all(&plain);
}

#[test]
fn a_branch_switch_never_refuses_or_cancels_code_work() {
    let ws = repo("switch");
    git(&ws, &["branch", "fix/typo"]);
    let co = coordinator(casual_with(2, true), Some(ws.clone()));
    let two = json!([
        { "avatar": "coder", "kind": "code", "prompt": "p", "owned_paths": ["a/"] },
        { "avatar": "coder-bob", "kind": "code", "prompt": "p", "owned_paths": ["b/"] }
    ]);
    assert!(!is_err(&delegate(&co, "g1", "d1", two)));
    git(&ws, &["checkout", "-q", "fix/typo"]);
    assert!(!is_err(&delegate(&co, "g1", "d2", json!([{ "avatar": "coder", "kind": "investigation", "prompt": "p" }]))));
    let work = co.active_work().expect("work");
    assert!(work.assignments.iter().filter(|a| a.kind == K::Code).all(|a| a.status != crate::room::types::AssignmentStatus::Cancelled));
    assert_eq!(co.checklist_refusal(None, &[K::Code]), None);
    let _ = std::fs::remove_dir_all(&ws);
}

// ---- finishing ----

#[test]
fn a_code_only_goal_and_a_question_only_goal_can_finish_without_a_probe() {
    let ws = repo("finish");
    let co = coordinator(casual_with(1, false), Some(ws.clone()));
    assert!(!is_err(&delegate(&co, "g1", "d1", one("coder", "code"))));
    assert!(is_err(&finish(&co, false)), "work still running");
    complete(&co, K::Code);
    assert!(!is_err(&finish(&co, false)));

    // A question needs no target, and a completed investigation still counts: at least one assignment exists.
    let q = coordinator(casual_with(1, false), None);
    assert!(is_err(&finish(&q, false)), "nothing to finish");
    assert!(!is_err(&delegate(&q, "ask", "d1", one("coder", "investigation"))));
    complete(&q, K::Investigation);
    assert!(!is_err(&finish(&q, false)));
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn an_open_clerk_flag_needs_the_chiefs_acknowledgement_to_finish() {
    let co = coordinator(casual_with(1, false), None);
    assert!(!is_err(&delegate(&co, "q", "d1", one("coder", "investigation"))));
    complete(&co, K::Investigation);
    let shelf = &co.shelf_for_tests();
    let flag = json!({ "kind": "clerk_flag", "avatar": "coder", "severity": "warn", "note": "edits outside the task", "refs": [], "at_ms": 1 });
    shelf.call("put", &json!({ "key": "notes/clerk/flag-1-1", "content": flag.to_string(), "expected_revision": 0 })).expect("flag");
    let info = json!({ "kind": "clerk_flag", "avatar": "coder", "severity": "info", "note": "fyi", "refs": [], "at_ms": 2 });
    shelf.call("put", &json!({ "key": "notes/clerk/flag-2-2", "content": info.to_string(), "expected_revision": 0 })).expect("flag");
    let blocked = finish(&co, false);
    let text = blocked["error"].as_str().expect("error");
    assert!(text.contains("1 open flag") && text.contains("ack_clerk_flags=true") && text.contains("edits outside"), "{text}");
    assert!(!is_err(&finish(&co, true)));
}

#[test]
fn the_audit_has_the_generic_checks_and_no_unpublished_noise() {
    use crate::room::clerk::audit::{AuditConfig, AuditInput};
    use crate::room::lane::Digest;
    let shelf = Shelf::open_in_memory().expect("shelf");
    let digest = Digest::new();
    let paused = Default::default();
    let a = |n: usize| crate::room::work::Assignment {
        id: format!("a{n}"),
        work_id: "w".into(),
        dispatch_key: format!("d{n}"),
        avatar: "coder".into(),
        kind: K::Code,
        prompt: "same".into(),
        reviews_id: None,
        status: crate::room::types::AssignmentStatus::Failed,
        result: None,
        outcome: None,
        references: vec![],
    };
    let assignments = vec![a(1), a(2), a(3)];
    let input = AuditInput { shelf: &shelf, digest: &digest, assignments: &assignments, paused: &paused, now_ms: 0, config: AuditConfig::default() };
    let found = CasualPolicy.audit(&input).expect("audit");
    assert!(found.iter().any(|f| f.kind == FindingKind::RepeatedWork));
    assert!(found.iter().all(|f| f.kind != FindingKind::Unpublished && f.kind != FindingKind::OutOfScope));
}

// ---- owned paths ----

#[test]
fn side_by_side_coders_must_own_disjoint_paths_and_overlaps_are_refused() {
    let ws = repo("owned");
    let co = coordinator(casual_with(2, true), Some(ws.clone()));
    let owned = |avatar: &str, paths: Value| json!([{ "avatar": avatar, "kind": "code", "prompt": "p", "owned_paths": paths }]);
    // No paths declared.
    let none = delegate(&co, "g1", "d1", one("coder", "code"));
    assert!(none["error"].as_str().expect("e").contains("owned_paths"), "{none}");
    // An escape is refused.
    assert!(is_err(&delegate(&co, "g1", "d1", owned("coder", json!(["../x"])))));
    let first = delegate(&co, "g1", "d1", owned("coder", json!(["src/login.tsx", "./docs/"])));
    assert!(!is_err(&first), "{first}");
    // An overlap with a running assignment is refused at delegate time, naming who owns it.
    let clash = delegate(&co, "g1", "d2", owned("coder-bob", json!(["docs/guide.md"])));
    let text = clash["error"].as_str().expect("clash");
    assert!(text.contains("overlaps 'docs', which coder owns"), "{text}");
    let clash = delegate(&co, "g1", "d2", owned("coder-bob", json!(["src"])));
    assert!(is_err(&clash), "a folder over a file");
    let ok = delegate(&co, "g1", "d3", owned("coder-bob", json!(["src/other.tsx"])));
    assert!(!is_err(&ok), "{ok}");
    // Investigation never takes paths.
    let fresh = coordinator(casual_with(2, false), Some(ws.clone()));
    let bad = delegate(&fresh, "g1", "d1", json!([{ "avatar": "coder", "kind": "investigation", "prompt": "p", "owned_paths": ["a"] }]));
    assert!(bad["error"].as_str().expect("e").contains("owned_paths"), "{bad}");
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn a_coder_cannot_write_outside_its_owned_paths_but_may_inside_them() {
    let ws = repo("guard");
    let co = coordinator(casual_with(2, false), Some(ws.clone()));
    let out = delegate(&co, "g1", "d1", json!([{ "avatar": "coder", "kind": "code", "prompt": "p", "owned_paths": ["src/login.tsx"] }]));
    assert!(!is_err(&out), "{out}");
    let id = co.active_work().expect("work").assignments[0].id.clone();
    let inside = json!({ "path": "src/login.tsx" });
    let abs = json!({ "path": ws.join("src/login.tsx").display().to_string() });
    assert_eq!(co.lane_write_refusal(&id, "write", &inside), None);
    assert_eq!(co.lane_write_refusal(&id, "edit", &abs), None);
    for tool in ["write", "edit", "delete"] {
        assert_eq!(co.lane_write_refusal(&id, tool, &json!({ "path": "src/other.tsx" })).as_deref(), Some("Refused: coder owns src/login.tsx only"), "{tool}");
        assert!(co.lane_write_refusal(&id, tool, &json!({ "path": "../secret" })).is_some());
    }
    // Reading is not a write.
    assert_eq!(co.lane_write_refusal(&id, "read", &json!({ "path": "src/other.tsx" })), None);

    // With the default of one coder at a time there is no confinement.
    let solo = coordinator(casual_with(1, false), Some(ws.clone()));
    assert!(!is_err(&delegate(&solo, "g1", "d1", one("coder", "code"))));
    let sid = solo.active_work().expect("work").assignments[0].id.clone();
    assert_eq!(solo.lane_write_refusal(&sid, "write", &json!({ "path": "anything" })), None);
    let _ = std::fs::remove_dir_all(&ws);
}

// ---- the router, per call ----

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

fn tool(name: &str, args: Value) -> ToolCall {
    ToolCall { id: format!("c-{name}"), kind: "function".into(), function: FunctionCall { name: name.into(), arguments: args.to_string() } }
}

fn router(co: &Arc<Coordinator>, avatar: &str, kind: LaneKind, assignment: Option<String>, is_chief: bool) -> (RoomToolRouter, tokio::sync::mpsc::UnboundedReceiver<ActorMsg>) {
    let (tx, rx) = unbounded_channel();
    let registry = co.registry_for_tests();
    let r = RoomToolRouter::new(
        LaneRef { avatar: avatar.into(), kind, assignment_id: assignment, is_chief, is_clerk: false },
        Arc::clone(co),
        Arc::new(Shelf::open_in_memory().expect("shelf")),
        Arc::new(Mutex::new(Clerk::new())),
        registry,
        Arc::new(Writes),
        tx,
    );
    (r, rx)
}

#[test]
fn a_coder_chat_lane_can_write_with_no_target() {
    let ws = repo("chat");
    let co = coordinator(casual_with(1, false), Some(ws.clone()));
    let (coder, _rx) = router(&co, "coder", LaneKind::Chat, None, false);
    for name in WRITE_TOOLS {
        assert!(coder.advertised().iter().any(|t| t.name == *name), "{name} is not offered, the test proves nothing");
        assert_eq!(coder.run(&tool(name, json!({}))).result, format!("ran {name}"), "{name}");
    }
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn an_investigation_lane_is_read_only_whether_or_not_the_slot_is_set_and_bash_is_refused() {
    let ws = repo("readonly");
    let co = coordinator(casual_with(1, false), Some(ws.clone()));
    assert!(!is_err(&delegate(&co, "q", "d1", one("coder", "investigation"))));
    let id = co.active_work().expect("work").assignments[0].id.clone();
    let (lane, _rx) = router(&co, "coder", LaneKind::Work, Some(id), false);
    for name in WRITE_TOOLS {
        let result = lane.run(&tool(name, json!({ "path": "a" }))).result;
        assert_eq!(result, READ_ONLY_REFUSAL, "{name} with the slot set");
    }
    assert_eq!(lane.run(&tool("read", json!({}))).result, "ran read");
    assert_eq!(lane.run(&tool("grep", json!({}))).result, "ran grep");
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn a_code_lane_writes_with_no_target_and_keeps_writing_after_a_branch_switch() {
    let ws = repo("lane");
    let co = coordinator(casual_with(1, false), Some(ws.clone()));
    assert!(!is_err(&delegate(&co, "g1", "d1", one("coder", "code"))));
    let id = co.active_work().expect("work").assignments[0].id.clone();
    let (lane, _rx) = router(&co, "coder", LaneKind::Work, Some(id), false);
    assert_eq!(lane.run(&tool("write", json!({ "path": "a.rs" }))).result, "ran write");
    git(&ws, &["checkout", "-q", "-b", "other"]);
    assert_eq!(lane.run(&tool("write", json!({ "path": "a.rs" }))).result, "ran write");
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn the_chief_and_a_coder_share_notes_through_the_router_and_other_rooms_see_none() {
    let co = coordinator(casual_with(1, false), None);
    let shared = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let make = |avatar: &str, is_chief: bool, shelf: &Arc<Shelf>| {
        let (tx, rx) = unbounded_channel();
        let r = RoomToolRouter::new(
            LaneRef { avatar: avatar.into(), kind: LaneKind::Chat, assignment_id: None, is_chief, is_clerk: false },
            Arc::clone(&co),
            Arc::clone(shelf),
            Arc::new(Mutex::new(Clerk::new())),
            co.registry_for_tests(),
            Arc::new(Writes),
            tx,
        );
        (r, rx)
    };
    let (coder, _rx1) = make("coder", false, &shared);
    let (chief, _rx2) = make("chief", true, &shared);
    for r in [&coder, &chief] {
        for name in ["shelf_put", "shelf_find", "shelf_get"] {
            assert!(r.advertised().iter().any(|t| t.name == name), "{name} is offered");
        }
    }
    // The coder posts; the model's own `author` is ignored, the lane signs it.
    let put = coder.run(&tool("shelf_put", json!({ "kind": "contract", "title": "Session token", "body": "Header X-Session, 32 hex chars.", "author": "chief" }))).result;
    assert!(put.contains("kb/session-token"), "{put}");
    // The chief finds it compactly, then opens it.
    let found: Value = serde_json::from_str(&chief.run(&tool("shelf_find", json!({ "query": "session" }))).result).expect("json");
    assert_eq!((found["count"].as_u64(), found["notes"][0]["author"].as_str()), (Some(1), Some("coder")));
    assert!(found["notes"][0].get("body").is_none());
    let got = chief.run(&tool("shelf_get", json!({ "key": "kb/session-token" }))).result;
    assert!(got.contains("X-Session"), "{got}");
    // A coder revises only its own notes, and claiming to be the chief in the arguments changes nothing.
    chief.run(&tool("shelf_put", json!({ "kind": "decision", "title": "Chief decision", "body": "Ship it." })));
    let refused = coder.run(&tool("shelf_put", json!({ "key": "kb/chief-decision", "kind": "decision", "title": "Chief decision", "body": "hijacked", "as_chief": true }))).result;
    assert!(refused.contains("chief's note") && refused.contains("only your own"), "{refused}");
    // The chief may revise it; the first author stays.
    let revised = chief.run(&tool("shelf_put", json!({ "key": "kb/session-token", "kind": "contract", "title": "Session token", "body": "Header X-Session, 64 hex chars." }))).result;
    assert!(revised.contains("kb/session-token"), "{revised}");
    let got: Value = serde_json::from_str(&chief.run(&tool("shelf_get", json!({ "key": "kb/session-token" }))).result).expect("json");
    assert_eq!((got["author"].as_str(), got["body"].as_str()), (Some("coder"), Some("Header X-Session, 64 hex chars.")));
    // Another room (its own shelf) has none of it.
    let other = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let (stranger, _rx3) = make("coder", false, &other);
    let none: Value = serde_json::from_str(&stranger.run(&tool("shelf_find", json!({ "query": "session" }))).result).expect("json");
    assert_eq!(none["count"], 0);
}

#[test]
fn nobody_in_casual_can_ask_for_a_target() {
    let co = coordinator(casual_with(1, false), None);
    let (chief, mut rx) = router(&co, "chief", LaneKind::Chat, None, true);
    let refused = chief.run(&tool("ask_target_branch", json!({ "reason": "user wants a change" }))).result;
    assert!(refused.contains("not available to this lane"), "{refused}");
    assert!(rx.try_recv().is_err(), "no actor message");
    assert!(co.checklist_views().is_empty());
}

// ---- a whole room, run by a scripted model ----

/// Replies per avatar in order, then a bare "done". The avatar is named in the
/// system prompt's opening line.
struct Scripted {
    replies: Mutex<HashMap<String, std::collections::VecDeque<ModelReply>>>,
    systems: Arc<Mutex<Vec<(String, String)>>>,
    inputs: Arc<Mutex<Vec<(String, String)>>>,
}

fn who(history: &[ChatMessage]) -> String {
    let opening = history.first().map(|m| m.content.lines().find(|l| !l.trim().is_empty()).unwrap_or("").to_string()).unwrap_or_default();
    for (needle, avatar) in [("Chief", "chief"), ("Clerk", "clerk"), ("Coder", "coder")] {
        if opening.contains(needle) {
            return avatar.to_string();
        }
    }
    "unknown".into()
}

impl ModelClient for Scripted {
    fn stream<'a>(&'a self, request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        let avatar = who(&request.history);
        let system = request.history.first().map(|m| m.content.clone()).unwrap_or_default();
        self.systems.lock().unwrap().push((avatar.clone(), system));
        let last_user = request.history.iter().rev().find(|m| m.role == crate::dto::chat::Role::User).map(|m| m.content.clone()).unwrap_or_default();
        self.inputs.lock().unwrap().push((avatar.clone(), last_user));
        let reply = self.replies.lock().unwrap().get_mut(&avatar).and_then(|q| q.pop_front()).unwrap_or_else(|| ModelReply { text: "done".into(), ..Default::default() });
        Box::pin(async move { reply })
    }
}

fn say(text: &str, calls: Vec<ToolCall>) -> ModelReply {
    ModelReply { text: text.into(), tool_calls: calls, ..Default::default() }
}

struct Room {
    handle: RoomHandle,
    co: Arc<Coordinator>,
    inputs: Arc<Mutex<Vec<(String, String)>>>,
    #[allow(dead_code)]
    dir: PathBuf,
}

fn room(replies: Vec<(&str, Vec<ModelReply>)>, workspace: Option<PathBuf>) -> Room {
    let dir = workspace.clone().unwrap_or_else(|| temp("room"));
    let registry = Arc::new(RegistryHandle::embedded_preset("casual").expect("registry"));
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let policy = crate::room::policy::resolve("casual").expect("policy");
    let co = Arc::new(
        Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), Arc::clone(&registry))
            .with_policy(policy)
            .with_workspace(workspace),
    );
    let inputs = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(Scripted {
        replies: Mutex::new(replies.into_iter().map(|(a, r)| (a.to_string(), r.into())).collect()),
        systems: Arc::new(Mutex::new(Vec::new())),
        inputs: Arc::clone(&inputs),
    });
    let handle = spawn_room(Arc::clone(&co), shelf, registry, model, Arc::new(Writes), RoomConfig::default());
    Room { handle, co, inputs, dir }
}

impl Room {
    fn send(&self, msg: ActorMsg) {
        self.handle.to_actor.send(msg).expect("actor alive");
    }

    async fn wait(&mut self, label: &str, mut want: impl FnMut(&RoomEvent) -> bool) -> Vec<RoomEvent> {
        let mut seen = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            match tokio::time::timeout_at(deadline, self.handle.events.recv()).await {
                Ok(Some(event)) => {
                    let hit = want(&event);
                    seen.push(event);
                    if hit {
                        return seen;
                    }
                }
                Ok(None) => panic!("{label}: the room closed; saw {seen:?}"),
                Err(_) => panic!("{label}: timed out; saw {seen:?}"),
            }
        }
    }

    /// Tick until `done` holds (the reconciler needs ticks to settle a lane and wake the Chief).
    async fn tick_until(&self, label: &str, done: impl Fn(&Coordinator) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        while !done(&self.co) {
            assert!(tokio::time::Instant::now() < deadline, "{label}");
            self.send(ActorMsg::Tick);
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }
}

fn delegate_call(avatar: &str, kind: &str, key: &str) -> ToolCall {
    tool(
        "group_delegate",
        json!({ "goal_key": key, "goal": "make it so", "dispatch_key": format!("{key}-1"),
                "assignments": [{ "avatar": avatar, "kind": kind, "prompt": "do the thing" }] }),
    )
}

fn task_complete() -> ToolCall {
    tool("group_task_complete", json!({ "result": "changed a.txt, ran the tests: pass", "outcome": "passed", "references": [] }))
}

fn finished(co: &Coordinator) -> bool {
    co.store().with_tx(store::latest_work).ok().flatten().is_some_and(|w| w.status == crate::room::types::WorkStatus::Completed)
}

#[tokio::test]
async fn a_code_only_goal_finishes_with_no_target() {
    let ws = repo("accept");
    let mut room = room(
        vec![
            ("chief", vec![
                say("Handing it to the coder.", vec![delegate_call("coder", "code", "g1")]),
                say("Waiting on the coder.", vec![]),
                say("Done.", vec![tool("group_finish", json!({ "report": "a.txt changed and tested" }))]),
            ]),
            ("coder", vec![say("working", vec![tool("write", json!({ "path": "a.txt", "content": "b" })), task_complete()])]),
        ],
        Some(ws.clone()),
    );
    room.send(ActorMsg::User("change a.txt".into()));
    room.wait("dispatch", |e| matches!(e, RoomEvent::Visible { text, .. } if text.contains("do the thing"))).await;
    room.tick_until("the goal never finished", finished).await;
    let work = room.co.store().with_tx(store::latest_work).expect("work").expect("a work");
    assert_eq!(work.assignments.len(), 1);
    assert_eq!(work.assignments[0].status, crate::room::types::AssignmentStatus::Completed);
    assert!(room.co.checklist_views().is_empty());
    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn an_investigation_runs_with_no_target_and_its_goal_finishes() {
    let ws = repo("question");
    let mut room = room(
        vec![
            ("chief", vec![
                say("Looking.", vec![delegate_call("coder", "investigation", "q1")]),
                say("Waiting on the coder.", vec![]),
                say("It lives in auth.rs.", vec![tool("group_finish", json!({ "report": "auth lives in auth.rs" }))]),
            ]),
            ("coder", vec![say("reading", vec![
                tool("write", json!({ "path": "x" })),
                tool("read", json!({ "path": "a.txt" })),
                task_complete(),
            ])]),
        ],
        Some(ws.clone()),
    );
    room.send(ActorMsg::User("how does auth work?".into()));
    room.wait("dispatch", |e| matches!(e, RoomEvent::Visible { text, .. } if text.contains("do the thing"))).await;
    room.tick_until("the question goal never finished", finished).await;
    assert!(room.co.checklist_views().is_empty(), "no target was ever needed");
    // The write the investigation lane tried was refused as read-only; the read went through.
    let mut results = Vec::new();
    while let Ok(event) = room.handle.events.try_recv() {
        if let RoomEvent::Part { part: crate::room::actor::LanePart::ToolResult { result, .. }, .. } = event {
            results.push(result);
        }
    }
    assert!(results.iter().any(|r| r == READ_ONLY_REFUSAL), "{results:?}");
    assert!(results.iter().any(|r| r == "ran read"), "{results:?}");
    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn code_work_goes_ahead_with_no_target_card_and_no_ask() {
    let ws = repo("ask");
    let mut room = room(
        vec![(
            "chief",
            vec![say("On it.", vec![delegate_call("coder", "code", "g1")]), say("Waiting.", vec![])],
        )],
        Some(ws.clone()),
    );
    room.send(ActorMsg::User("change a.txt".into()));
    let events = room.wait("dispatch", |e| matches!(e, RoomEvent::Visible { text, .. } if text.contains("do the thing"))).await;
    assert!(!events.iter().any(|e| matches!(e, RoomEvent::TargetAsk(_) | RoomEvent::Checklist(_))));
    assert!(room.co.active_work().is_some(), "the delegate was accepted at once");
    // A branch switch reopens nothing, however many ticks pass.
    git(&ws, &["checkout", "-q", "-b", "other"]);
    for _ in 0..3 {
        room.send(ActorMsg::Tick);
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Ok(event) = room.handle.events.try_recv() {
        assert!(!matches!(event, RoomEvent::TargetAsk(_) | RoomEvent::Checklist(_)), "{event:?}");
    }
    room.send(ActorMsg::AskTarget { reason: "x".into(), by_chief: false });
    let events = room.wait("notice", |e| matches!(e, RoomEvent::Notice(_))).await;
    assert!(events.iter().any(|e| matches!(e, RoomEvent::Notice(t) if t.contains("no target branch"))));
    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn the_security_room_has_no_checklist_so_the_frames_never_appear() {
    let registry = Arc::new(RegistryHandle::embedded().expect("registry"));
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let co = Arc::new(Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), Arc::clone(&registry)));
    let model = Arc::new(Scripted { replies: Default::default(), systems: Default::default(), inputs: Default::default() });
    let mut handle = spawn_room(co, shelf, registry, model, Arc::new(Writes), RoomConfig::default());
    handle.to_actor.send(ActorMsg::Resync).expect("send");
    handle.to_actor.send(ActorMsg::GetChecklist).expect("send");
    handle.to_actor.send(ActorMsg::AskTarget { reason: String::new(), by_chief: false }).expect("send");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut notice = false;
    let mut checklist = false;
    while !notice {
        match tokio::time::timeout_at(deadline, handle.events.recv()).await {
            Ok(Some(RoomEvent::Notice(t))) => notice = t.contains("no target branch"),
            Ok(Some(RoomEvent::Checklist(_))) => checklist = true,
            Ok(Some(_)) => {}
            _ => panic!("no notice"),
        }
    }
    assert!(!checklist);
}

#[tokio::test]
async fn the_notes_panel_lists_the_notes_and_a_delete_answers_with_what_is_left() {
    let registry = Arc::new(RegistryHandle::embedded_preset("casual").expect("registry"));
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let co = Arc::new(Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), Arc::clone(&registry)));
    let allow: Vec<String> = ["shelf_put".to_string()].to_vec();
    for title in ["First note", "Second note"] {
        shelf.call_as(&allow, "shelf_put", &json!({ "kind": "decision", "title": title, "body": "b", "author": "coder" })).expect("put");
    }
    let model = Arc::new(Scripted { replies: Default::default(), systems: Default::default(), inputs: Default::default() });
    let mut handle = spawn_room(co, Arc::clone(&shelf), registry, model, Arc::new(Writes), RoomConfig::default());
    let mut notes_after = async |msg: ActorMsg| {
        handle.to_actor.send(msg).expect("send");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match tokio::time::timeout_at(deadline, handle.events.recv()).await {
                Ok(Some(RoomEvent::Notes(notes))) => return notes,
                Ok(Some(_)) => {}
                _ => panic!("no notes event"),
            }
        }
    };
    let listed = notes_after(ActorMsg::Notes).await;
    assert_eq!(listed.iter().map(|n| n.title.as_str()).collect::<Vec<_>>(), ["First note", "Second note"]);
    let left = notes_after(ActorMsg::DeleteNote { key: "kb/first-note".into() }).await;
    assert_eq!(left.iter().map(|n| n.key.as_str()).collect::<Vec<_>>(), ["kb/second-note"]);
    assert_eq!(shelf.notes().expect("notes").len(), 1, "the shelf lost it too");
    // A key that is not a note is refused and nothing else goes.
    let still = notes_after(ActorMsg::DeleteNote { key: "results/x".into() }).await;
    assert_eq!(still.len(), 1);
}

#[test]
fn the_target_frames_round_trip_on_the_wire() {
    use crate::room::wire::{RoomClient, RoomServer};
    let set = RoomClient::SetTarget { target: branch("feat/login"), confirm_default_branch: true };
    let text = serde_json::to_string(&set).expect("json");
    assert_eq!(serde_json::from_str::<RoomClient>(&text).expect("back"), set);
    // confirm_default_branch is optional on the wire.
    let bare: RoomClient = serde_json::from_str(r#"{"set_target":{"target":{"kind":"workspace"}}}"#).expect("bare");
    assert_eq!(bare, RoomClient::SetTarget { target: Target { kind: "workspace".into(), name: None, from: None, ..Default::default() }, confirm_default_branch: false });
    for frame in [RoomClient::ClearTarget, RoomClient::GetChecklist, RoomClient::AskTarget] {
        let text = serde_json::to_string(&frame).expect("json");
        assert_eq!(serde_json::from_str::<RoomClient>(&text).expect("back"), frame);
    }
    let server = RoomServer::from_event(RoomEvent::TargetAsk(crate::room::policy::target::Ask {
        reason: "r".into(),
        current: "main".into(),
        default_branch: "main".into(),
        candidates: vec!["main".into()],
        repo: true,
        detached: None,
    }));
    let text = serde_json::to_string(&server).expect("json");
    assert_eq!(serde_json::from_str::<RoomServer>(&text).expect("back"), server);
    let checklist = RoomServer::from_event(RoomEvent::Checklist(vec![crate::room::policy::target::SlotView {
        slot: "target_branch".into(),
        hard: true,
        value: Some(branch("main")),
        set_by: Some("user".into()),
        locked_by: None,
    }]));
    let text = serde_json::to_string(&checklist).expect("json");
    assert_eq!(serde_json::from_str::<RoomServer>(&text).expect("back"), checklist);
    assert!(!checklist.is_history());
}


// ---- why an assignment waits ----

#[test]
fn the_chief_prompt_explains_the_one_coder_limit() {
    let tree = source::embedded_tree("casual");
    let prompt = &tree["roles/chief/prompt.md"];
    assert!(prompt.contains("one code assignment at a time"));
    assert!(!prompt.contains("When more than one coder works at once, give"));
    assert!(prompt.contains("group_status limits.coding_lanes is above 1"));
    assert!(tree["prompts/wake.md"].contains("waiting_why in group_status when it has one"));
    assert!(prompt.contains("right after delegating there may be no entry yet"));
    assert!(tree["roles/chief/tools.toml"].contains("queues while one codes"));
}

#[test]
fn group_status_says_why_the_second_coder_waits_and_stops_when_it_starts() {
    use crate::room::actor::admission::{AdmissionLimits, AdmissionView, Running, Wait};
    let co = coordinator(casual_with(1, true), None);
    let limits = AdmissionLimits { live_lanes: 3, parallel_code: Some(1), reserve_review: false };
    let gauge = co.admission();
    let publish = |waiting: std::collections::BTreeMap<String, Wait>| {
        *gauge.lock().unwrap() = AdmissionView::new(&limits, Running { work: 1, code: 1 }, waiting);
    };
    publish(Default::default());
    let out = delegate(
        &co,
        "g1",
        "d1",
        json!([{ "avatar": "coder", "kind": "code", "prompt": "a" }, { "avatar": "coder-bob", "kind": "code", "prompt": "b" }]),
    );
    assert!(!is_err(&out), "{out}");
    assert!(out["note"].as_str().unwrap().contains("one coding assignment at a time"), "{out}");
    let second = out["assignments"][1]["id"].as_str().unwrap().to_string();

    publish([(second.clone(), Wait::Coding { running: 1, limit: 1 })].into());
    let status = co.call(&Caller::Chief, "group_status", &json!({})).value;
    assert_eq!(status["limits"]["coding_lanes"], 1);
    assert_eq!(status["limits"]["running_code"], 1);
    let list = status["work"]["assignments"].as_array().unwrap();
    let waits = list.iter().find(|a| a["id"] == second.as_str()).unwrap();
    assert_eq!(waits["waiting"], "coding lanes 1/1");
    assert!(waits["waiting_why"].as_str().unwrap().contains("/budget"));
    assert!(list.iter().filter(|a| a.get("waiting").is_some()).count() == 1, "the running coder has no waiting field");

    publish(Default::default());
    let status = co.call(&Caller::Chief, "group_status", &json!({})).value;
    assert!(status["work"]["assignments"].as_array().unwrap().iter().all(|a| a.get("waiting").is_none()));
}

#[test]
fn an_unpublished_gauge_adds_nothing_to_group_status() {
    let co = coordinator(casual_with(1, true), None);
    delegate(&co, "g1", "d1", one("coder", "code"));
    let status = co.call(&Caller::Chief, "group_status", &json!({})).value;
    assert!(status.get("limits").is_none());
}
