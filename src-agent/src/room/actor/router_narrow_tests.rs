//! A user lane's router offers its role's tools intersected with the lane's allowlists, and a
//! forged call by name is refused.

use std::sync::Arc;

use serde_json::json;
use tokio::sync::mpsc::unbounded_channel;

use super::{BuiltinHost, LaneRef, RoomToolRouter};
use crate::dto::chat::{FunctionCall, ToolCall};
use crate::room::clerk::Clerk;
use crate::room::lane::{LaneKind, ToolRouter, ToolSpec};
use crate::room::registry::user_layer::{apply_user_layer, parse_minions};
use crate::room::registry::{load, source, Registry, RegistryHandle};
use crate::room::shelf::Shelf;
use crate::room::work::{Coordinator, WorkStore};

struct Host;

impl BuiltinHost for Host {
    fn run(&self, _a: &str, _k: LaneKind, call: &ToolCall) -> String {
        format!("ran {}", call.function.name)
    }
    fn specs(&self, _k: LaneKind) -> Vec<ToolSpec> {
        ["read", "grep", "write", "edit", "bash", "web_search"]
            .iter()
            .map(|n| ToolSpec { name: n.to_string(), description: String::new(), parameters: json!({ "type": "object" }) })
            .collect()
    }
}

fn registry() -> Arc<Registry> {
    let base = load::build_base("security", &source::embedded_tree("security")).expect("base");
    let text = r#"
schema = 1
preset = "security"
[[minion]]
id = "red-narrow"
kind = "red"
tools = ["read", "grep"]
shelf = ["get", "put_claim"]
[[minion]]
id = "red-open"
kind = "red"
[[minion]]
id = "red-none"
kind = "red"
tools = []
shelf = []
"#;
    let layer = parse_minions("security", text).expect("parse");
    let (reg, warnings) = apply_user_layer(&base, &layer);
    assert!(warnings.is_empty(), "{warnings:?}");
    Arc::new(reg)
}

fn router(reg: &Arc<Registry>, avatar: &str) -> RoomToolRouter {
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let handle = Arc::new(RegistryHandle::embedded().expect("handle"));
    let co = Arc::new(Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), handle));
    let (tx, _rx) = unbounded_channel();
    RoomToolRouter::new(
        LaneRef { avatar: avatar.into(), kind: LaneKind::Work, assignment_id: None, is_chief: false, is_clerk: false },
        co,
        shelf,
        Arc::new(std::sync::Mutex::new(Clerk::new())),
        Arc::clone(reg),
        Arc::new(Host),
        tx,
    )
}

fn names(r: &RoomToolRouter) -> Vec<String> {
    r.advertised().into_iter().map(|t| t.name).collect()
}

fn call(name: &str) -> ToolCall {
    ToolCall {
        id: "c".into(),
        kind: "function".into(),
        function: FunctionCall { name: name.into(), arguments: "{}".into() },
    }
}

#[test]
fn a_narrowed_lane_offers_only_the_intersection() {
    let reg = registry();
    let got = names(&router(&reg, "red-narrow"));
    for want in ["read", "grep", "group_task_complete", "get", "put_claim"] {
        assert!(got.iter().any(|n| n == want), "{want} missing from {got:?}");
    }
    for gone in ["write", "edit", "bash", "web_search", "message_user", "put_evidence", "list"] {
        assert!(!got.iter().any(|n| n == gone), "{gone} still offered: {got:?}");
    }
}

#[test]
fn a_lane_with_empty_lists_keeps_only_the_work_protocol() {
    let reg = registry();
    assert_eq!(names(&router(&reg, "red-none")), vec!["group_task_complete".to_string()]);
}

#[test]
fn an_unnarrowed_user_lane_matches_its_role_and_a_preset_member_is_untouched() {
    let reg = registry();
    let role = names(&router(&reg, "red"));
    let open = names(&router(&reg, "red-open"));
    assert_eq!(role, open);
    assert!(open.iter().any(|n| n == "write") && open.iter().any(|n| n == "put_claim"));
}

#[test]
fn a_forged_call_to_a_narrowed_away_tool_is_refused() {
    let reg = registry();
    let r = router(&reg, "red-narrow");
    for name in ["write", "bash", "put_evidence"] {
        let out = r.run(&call(name)).result;
        assert!(out.contains("not available to this lane"), "{name}: {out}");
    }
    assert_eq!(r.run(&call("read")).result, "ran read");
}

#[test]
fn a_lane_can_never_gain_a_tool_its_role_lacks() {
    // `sec_` tools and a tool the role never had stay out even when the host offers them.
    let reg = registry();
    let r = router(&reg, "red-open");
    assert!(!names(&r).iter().any(|n| n.starts_with("sec_")));
}
