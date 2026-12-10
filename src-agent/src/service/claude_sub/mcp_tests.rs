//! Unit tests for the Plan transport's pure parts: MCP bridge, name map, mapper
//! (against scrubbed U0 fixtures), limits, argv, env, errors, sync, delta, seed,
//! shim handshake and machine slots. No process is spawned here.

use std::sync::Arc;

use serde_json::{json, Value};

use super::errors::{self, PlanError, StderrRing};
use super::limits::{self, LimitsStore, Verdict};
use super::map::{Announced, MapOut, Mapper};
use super::mcp::{normalize_schema, Bridge, Content, NameMap, ToolOutcome, ToolSpec, MAX_WIRE_NAME};
use super::session::{self, message_hash, plan_delta, Synced, SyncPoint};
use super::spawn::{self, OneshotArgs, PromptMode, SessionArgs, SessionStart};
use super::wire::{self, UserBlock};
use super::*;
use crate::dto::chat::{ChatMessage, FunctionCall, Role, ToolCall};
use crate::service::StreamEvent;

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/service/claude_sub/testdata/fixtures"
);

fn fixture(name: &str) -> Vec<Vec<u8>> {
    std::fs::read_to_string(format!("{FIXTURES}/{name}"))
        .unwrap()
        .lines()
        .map(|l| l.as_bytes().to_vec())
        .collect()
}

fn spec(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: format!("{name} tool"),
        schema: json!({"type": "object", "properties": {"name": {"type": "string"}}}),
    }
}

fn reply(bridge: &Bridge, msg: Value) -> Option<Value> {
    bridge
        .handle(&msg)
        .map(|s| serde_json::from_str(&s).unwrap())
}

// ─── MCP bridge ──────────────────────────────────────────────────────────────

#[test]
fn initialize_echoes_version_and_advertises_list_changed() {
    let b = Bridge::new();
    let r = reply(
        &b,
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
    )
    .unwrap();
    assert_eq!(r["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(r["result"]["capabilities"]["tools"]["listChanged"], true);
    assert_eq!(r["result"]["serverInfo"]["name"], "koma");
}

#[test]
fn unknown_methods_get_method_not_found_and_notifications_nothing() {
    let b = Bridge::new();
    let r = reply(
        &b,
        json!({"jsonrpc":"2.0","id":"server-discover-probe-1","method":"server/discover","params":{}}),
    )
    .unwrap();
    assert_eq!(r["error"]["code"], -32601);
    assert_eq!(r["id"], "server-discover-probe-1");
    assert!(reply(&b, json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
    let r = reply(&b, json!({"jsonrpc":"2.0","id":7,"method":"ping"})).unwrap();
    assert_eq!(r["result"], json!({}));
}

#[test]
fn tools_list_uses_wire_names_and_object_schemas() {
    let b = Bridge::new();
    let long = format!("mcp__{}__{}", "s".repeat(30), "t".repeat(40));
    b.set_tools(vec![
        spec("read_file"),
        ToolSpec {
            name: long.clone(),
            description: "long".into(),
            schema: json!({"type": "string"}),
        },
    ]);
    let r = reply(&b, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).unwrap();
    let tools = r["result"]["tools"].as_array().unwrap();
    assert_eq!(tools[0]["name"], "read_file");
    let wire = tools[1]["name"].as_str().unwrap();
    assert!(wire.len() <= MAX_WIRE_NAME, "{wire}");
    assert_eq!(b.koma_name(wire).as_deref(), Some(long.as_str()));
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object");
        assert!(t["inputSchema"]["properties"].is_object());
    }
}

fn call(id: i64, name: &str, args: Value, use_id: Option<&str>) -> Value {
    let mut params = json!({"name": name, "arguments": args});
    if let Some(u) = use_id {
        params["_meta"] = json!({"claudecode/toolUseId": u, "progressToken": id});
    }
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":params})
}

/// A bridge wired to a capture channel (as if a client were connected).
fn connected() -> (Arc<Bridge>, tokio::sync::mpsc::UnboundedReceiver<String>) {
    let b = Bridge::new();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    b.attach_for_test(tx);
    (b, rx)
}

fn next(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> Value {
    serde_json::from_str(&rx.try_recv().expect("a message")).unwrap()
}

#[test]
fn call_parks_until_delivered() {
    let (b, mut rx) = connected();
    b.set_tools(vec![spec("lucky_number")]);
    b.expect(&[Announced {
        id: "toolu_1".into(),
        wire_name: "lucky_number".into(),
        args: "{\"name\":\"Ada\"}".into(),
    }]);
    assert!(b.knows("toolu_1"));
    assert!(reply(&b, call(2, "lucky_number", json!({"name":"Ada"}), Some("toolu_1"))).is_none());
    assert!(rx.try_recv().is_err());
    assert!(b.deliver("toolu_1", ToolOutcome::text("4217")));
    let r = next(&mut rx);
    assert_eq!(r["id"], 2);
    assert_eq!(r["result"]["content"][0]["text"], "4217");
    assert_eq!(r["result"]["isError"], false);
    assert!(!b.knows("toolu_1"));
}

#[test]
fn delivery_before_the_call_is_kept_and_answered_on_arrival() {
    let (b, mut rx) = connected();
    b.expect(&[Announced {
        id: "toolu_2".into(),
        wire_name: "x".into(),
        args: "{}".into(),
    }]);
    assert!(b.deliver(
        "toolu_2",
        ToolOutcome {
            content: vec![
                Content::Text("shot".into()),
                Content::Image {
                    mime: "image/png".into(),
                    data: "AAAA".into()
                }
            ],
            is_error: false,
        }
    ));
    assert!(rx.try_recv().is_err());
    let r = reply(&b, call(3, "x", json!({}), Some("toolu_2"))).unwrap();
    assert_eq!(r["result"]["content"][1]["type"], "image");
    assert_eq!(r["result"]["content"][1]["mimeType"], "image/png");
}

#[test]
fn call_before_message_stop_parks_by_meta_id() {
    let (b, mut rx) = connected();
    assert!(reply(&b, call(4, "x", json!({}), Some("toolu_early"))).is_none());
    assert!(b.knows("toolu_early"));
    b.expect(&[Announced {
        id: "toolu_early".into(),
        wire_name: "x".into(),
        args: "{}".into(),
    }]);
    assert!(b.deliver("toolu_early", ToolOutcome::text("ok")));
    assert_eq!(next(&mut rx)["id"], 4);
}

#[test]
fn fifo_fallback_without_meta_matches_name_and_canonical_args() {
    let (b, mut rx) = connected();
    b.expect(&[
        Announced {
            id: "a".into(),
            wire_name: "t".into(),
            args: "{\"x\":1,\"y\":2}".into(),
        },
        Announced {
            id: "b".into(),
            wire_name: "t".into(),
            args: "{\"x\":9}".into(),
        },
    ]);
    // Key order differs from the stream's text: canonical match still works.
    assert!(reply(&b, call(10, "t", json!({"y":2,"x":1}), None)).is_none());
    assert!(reply(&b, call(11, "t", json!({"x":9}), None)).is_none());
    b.deliver("b", ToolOutcome::text("B"));
    b.deliver("a", ToolOutcome::text("A"));
    let first = next(&mut rx);
    let second = next(&mut rx);
    assert_eq!((first["id"].clone(), second["id"].clone()), (json!(11), json!(10)));
    assert_eq!(second["result"]["content"][0]["text"], "A");
}

#[test]
fn call_without_meta_before_announcement_matches_later() {
    let (b, mut rx) = connected();
    assert!(reply(&b, call(5, "t", json!({"q":1}), None)).is_none());
    b.expect(&[Announced {
        id: "late".into(),
        wire_name: "t".into(),
        args: "{\"q\":1}".into(),
    }]);
    assert!(b.knows("late"));
    b.deliver("late", ToolOutcome::text("ok"));
    assert_eq!(next(&mut rx)["id"], 5);
}

#[test]
fn fail_all_answers_parked_calls_with_errors_and_new_calls_at_once() {
    let (b, mut rx) = connected();
    reply(&b, call(6, "t", json!({}), Some("p1")));
    reply(&b, call(7, "t", json!({}), Some("p2")));
    b.fail_all("cancelled");
    let mut ids = [next(&mut rx), next(&mut rx)];
    ids.sort_by_key(|v| v["id"].as_i64());
    assert_eq!(ids[0]["result"]["isError"], true);
    assert_eq!(ids[0]["result"]["content"][0]["text"], "cancelled");
    assert!(!b.has_open_calls());
    let r = reply(&b, call(8, "t", json!({}), Some("p3"))).unwrap();
    assert_eq!(r["result"]["isError"], true);
    b.reopen();
    assert!(reply(&b, call(9, "t", json!({}), Some("p4"))).is_none());
}

#[test]
fn list_changed_is_sent_only_after_a_list_and_on_real_change() {
    let (b, mut rx) = connected();
    b.set_tools(vec![spec("a")]);
    assert!(rx.try_recv().is_err(), "no list yet");
    reply(&b, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}));
    b.set_tools(vec![spec("a")]);
    assert!(rx.try_recv().is_err(), "unchanged set");
    b.set_tools(vec![spec("a"), spec("b")]);
    assert_eq!(next(&mut rx)["method"], "notifications/tools/list_changed");
}

#[tokio::test]
async fn serve_speaks_newline_json_rpc() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let b = Bridge::new();
    b.set_tools(vec![spec("a")]);
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (sr, sw) = tokio::io::split(server);
    let task = tokio::spawn(super::mcp::serve(sr, sw, b.clone()));
    let (cr, mut cw) = tokio::io::split(client);
    let mut lines = BufReader::new(cr).lines();
    for line in [
        r#"{"jsonrpc":"2.0","id":"d","method":"server/discover","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2099-01-01"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    ] {
        cw.write_all(format!("{line}\n").as_bytes()).await.unwrap();
    }
    let d: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(d["error"]["code"], -32601);
    let i: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(i["result"]["protocolVersion"], "2099-01-01");
    let l: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(l["result"]["tools"][0]["name"], "a");
    cw.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"a\",\"arguments\":{},\"_meta\":{\"claudecode/toolUseId\":\"u\"}}}\n")
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    b.deliver("u", ToolOutcome::error("denied by the user"));
    let c: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(c["id"], 2);
    assert_eq!(c["result"]["isError"], true);
    // Both client halves must go for the duplex to report EOF.
    drop(cw);
    drop(lines);
    tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
}

// ─── Name map, schema ────────────────────────────────────────────────────────

#[test]
fn name_map_is_bijective_and_fits_the_limit() {
    let base = "mcp__github__".to_string() + &"x".repeat(60);
    let names = [
        "read_file".to_string(),
        base.clone() + "a",
        base.clone() + "b",
        "weird name.with/dots".to_string(),
    ];
    let m = NameMap::build(names.iter().map(String::as_str));
    let mut seen = std::collections::HashSet::new();
    for n in &names {
        let w = m.wire(n).unwrap();
        assert!(w.len() <= MAX_WIRE_NAME, "{w}");
        assert!(w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'), "{w}");
        assert!(seen.insert(w.to_string()), "collision on {w}");
        assert_eq!(m.koma(w), Some(n.as_str()));
        assert!(format!("{}{w}", super::map::TOOL_PREFIX).len() <= 64);
    }
    assert_eq!(m.wire("read_file"), Some("read_file"));
}

#[test]
fn schemas_are_normalised_to_objects() {
    assert_eq!(
        normalize_schema(&json!({"type": "object"})),
        json!({"type": "object", "properties": {}})
    );
    assert_eq!(
        normalize_schema(&json!(null)),
        json!({"type": "object", "properties": {}})
    );
    assert_eq!(
        normalize_schema(&json!({"properties": {"a": {}}})),
        json!({"type": "object", "properties": {"a": {}}})
    );
    let keep = json!({"type": "object", "properties": {"a": {"type": "string"}}, "required": ["a"]});
    assert_eq!(normalize_schema(&keep), keep);
}

// ─── Mapper over the U0 fixtures ─────────────────────────────────────────────

fn feed_all(m: &mut Mapper, lines: &[Vec<u8>], names: &dyn super::map::Names) -> Vec<MapOut> {
    lines.iter().flat_map(|l| m.feed(l, names)).collect()
}

fn koma_names(w: &str) -> Option<String> {
    Some(format!("koma_{w}"))
}

#[test]
fn fixture_tool_rounds_map_to_toolcalls_then_text() {
    let lines = fixture("session_tool_rounds_list_changed.jsonl");
    let mut m = Mapper::new(false);
    let outs = feed_all(&mut m, &lines, &koma_names);
    let mut seq = Vec::new();
    for o in &outs {
        match o {
            MapOut::Ev(StreamEvent::ToolCalls(c)) => {
                seq.push(format!("calls:{}:{}", c[0].function.name, c[0].function.arguments))
            }
            MapOut::Ev(StreamEvent::Done) => seq.push("done".into()),
            MapOut::Ev(StreamEvent::Token(t)) => seq.push(format!("tok:{t}")),
            MapOut::Ev(StreamEvent::Usage { prompt_tokens, cached_tokens, .. }) => {
                seq.push(format!("usage:{prompt_tokens}/{cached_tokens}"))
            }
            MapOut::ToolRound(a) => seq.push(format!("announce:{}", a[0].wire_name)),
            MapOut::Limits(_) => seq.push("limits".into()),
            MapOut::Fatal(e) => panic!("fatal {e}"),
            _ => {}
        }
    }
    // Turn 1: tool round (Done at message_stop), limits after it, then text.
    assert_eq!(seq[0], "announce:lucky_number");
    assert_eq!(seq[1], "usage:19915/0");
    assert_eq!(seq[2], "calls:koma_lucky_number:{\"name\": \"Ada\"}");
    assert_eq!(seq[3], "done");
    assert_eq!(seq[4], "limits");
    assert!(seq.contains(&"tok:4217".to_string()));
    assert!(seq.contains(&"tok:ZEBRA".to_string()));
    assert!(seq.contains(&"announce:secret_word".to_string()));
    // Three turns end with Done from `result`, two tool rounds with Done at stop.
    assert_eq!(seq.iter().filter(|s| *s == "done").count(), 5);
    assert_eq!(m.model_id.as_deref(), Some("claude-haiku-5-5"));
}

#[test]
fn fixture_summarized_thinking_maps_to_reasoning() {
    let lines = fixture("session_thinking_summarized_killed.jsonl");
    let mut m = Mapper::new(false);
    let outs = feed_all(&mut m, &lines, &koma_names);
    let reasoning: String = outs
        .iter()
        .filter_map(|o| match o {
            MapOut::Ev(StreamEvent::Reasoning(r)) => Some(r.as_str()),
            _ => None,
        })
        .collect();
    assert!(!reasoning.is_empty());
}

#[test]
fn fixture_updates_thinking_and_hooks_are_quiet() {
    let lines = fixture("control_hooks_thinking_updates.jsonl");
    let mut m = Mapper::new(false);
    let outs = feed_all(&mut m, &lines, &koma_names);
    assert!(!outs
        .iter()
        .any(|o| matches!(o, MapOut::Ev(StreamEvent::Reasoning(_)))));
    // The control run used a wildcard tool server named koma but foreign init
    // tools would be fatal; this fixture only lists mcp__koma__* tools.
    assert!(!outs.iter().any(|o| matches!(o, MapOut::Fatal(_))));
}

#[test]
fn fixture_oneshot_allows_structured_output_only_in_oneshot_mode() {
    let lines = fixture("oneshot_json_schema_safemode.jsonl");
    let mut session = Mapper::new(false);
    let outs = feed_all(&mut session, &lines, &koma_names);
    assert!(outs.iter().any(|o| matches!(o, MapOut::Fatal(PlanError::Safety { .. }))));
    let mut oneshot = Mapper::new(true);
    let outs = feed_all(&mut oneshot, &lines, &koma_names);
    assert!(!outs.iter().any(|o| matches!(o, MapOut::Fatal(_))));
    // `stop_reason: tool_use` on a successful result is not an error.
    assert!(!outs
        .iter()
        .any(|o| matches!(o, MapOut::Ev(StreamEvent::Error(_)))));
}

#[test]
fn result_line_never_holds_credential_or_cost_fields() {
    let line = br#"{"type":"result","subtype":"success","is_error":false,"credential_expires_at":1999999999,"total_cost_usd":3.5,"email":"x@y.zz","result":"ok","modelUsage":{"m":{"contextWindow":1000000,"costUSD":3.5}}}"#;
    let r: wire::ResultLine = serde_json::from_slice(line).unwrap();
    let dbg = format!("{r:?}");
    assert!(!dbg.contains("1999999999"));
    assert!(!dbg.contains("3.5"));
    assert!(!dbg.contains("x@y.zz"));
    assert_eq!(r.context_window(), Some(1_000_000));
}

#[test]
fn foreign_tool_use_is_not_surfaced_and_parent_lines_are_skipped() {
    let mut m = Mapper::new(false);
    let lines: Vec<&[u8]> = vec![
        br#"{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":1}}}}"#,
        br#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"f","name":"StructuredOutput","input":{}}}}"#,
        br#"{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"tool_use"}}}"#,
        br#"{"type":"stream_event","event":{"type":"message_stop"}}"#,
        br#"{"type":"stream_event","parent_tool_use_id":"x","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"sub"}}}"#,
    ];
    let outs: Vec<MapOut> = lines.iter().flat_map(|l| m.feed(l, &koma_names)).collect();
    assert!(outs.is_empty(), "{outs:?}");
}

#[test]
fn unknown_koma_tool_name_is_treated_as_foreign() {
    let mut m = Mapper::new(false);
    let none = |_: &str| None;
    let lines: Vec<&[u8]> = vec![
        br#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"f","name":"mcp__koma__gone","input":{}}}}"#,
        br#"{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"tool_use"}}}"#,
        br#"{"type":"stream_event","event":{"type":"message_stop"}}"#,
    ];
    let outs: Vec<MapOut> = lines.iter().flat_map(|l| m.feed(l, &none)).collect();
    assert!(outs.is_empty());
}

#[test]
fn init_safety_check_runs_on_every_init() {
    let mut m = Mapper::new(false);
    let ok = br#"{"type":"system","subtype":"init","tools":["mcp__koma__a"],"mcp_servers":[{"name":"koma","status":"connected"}],"apiKeySource":"none"}"#;
    assert!(matches!(m.feed(ok, &koma_names)[..], [MapOut::Init]));
    let bad = br#"{"type":"system","subtype":"init","tools":["mcp__koma__a","Bash"],"mcp_servers":[{"name":"koma","status":"connected"}],"apiKeySource":"none"}"#;
    assert!(matches!(m.feed(bad, &koma_names)[..], [MapOut::Fatal(PlanError::Safety { .. })]));
    let key = br#"{"type":"system","subtype":"init","tools":[],"mcp_servers":[{"name":"koma","status":"connected"}],"apiKeySource":"ANTHROPIC_API_KEY"}"#;
    assert!(matches!(
        m.feed(key, &koma_names)[..],
        [MapOut::Fatal(PlanError::Detect(super::detect::DetectError::ApiKey))]
    ));
    let down = br#"{"type":"system","subtype":"init","tools":[],"mcp_servers":[{"name":"koma","status":"failed"}],"apiKeySource":"none"}"#;
    assert!(matches!(m.feed(down, &koma_names)[..], [MapOut::Fatal(PlanError::Safety { .. })]));
}

#[test]
fn oversize_tool_args_are_dropped_not_forwarded() {
    let mut m = Mapper::new(false);
    m.feed(
        br#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t","name":"mcp__koma__w","input":{}}}}"#,
        &koma_names,
    );
    let chunk = "a".repeat(1024 * 1024);
    for _ in 0..5 {
        let line = json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":chunk}}});
        m.feed(line.to_string().as_bytes(), &koma_names);
    }
    m.feed(
        br#"{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"tool_use"}}}"#,
        &koma_names,
    );
    let outs = m.feed(br#"{"type":"stream_event","event":{"type":"message_stop"}}"#, &koma_names);
    let args = outs
        .iter()
        .find_map(|o| match o {
            MapOut::Ev(StreamEvent::ToolCalls(c)) => Some(c[0].function.arguments.clone()),
            _ => None,
        })
        .unwrap();
    assert!(args.len() < 200, "{args}");
}

// ─── Errors ──────────────────────────────────────────────────────────────────

#[test]
fn error_rows_have_clear_messages() {
    let cases = [
        (PlanError::ExtraUsage, "extra usage"),
        (PlanError::Overage { resets_at: None }, "already billed"),
        (PlanError::LimitReached { resets_at: Some(errors::now_unix() + 7200) }, "Plan limit reached; resets in"),
        (PlanError::Refusal, "refusal"),
        (PlanError::MaxTokens, "output limit"),
        (PlanError::ContextExceeded, "/compact"),
        (PlanError::Busy { max: 2 }, "2 sessions"),
        (PlanError::Detect(super::detect::DetectError::NotSignedIn), "claude auth login"),
        (PlanError::Detect(super::detect::DetectError::NotFound), "needs the claude CLI"),
    ];
    for (e, needle) in cases {
        let s = e.to_string();
        assert!(s.contains(needle), "{s}");
        assert!(!s.contains("Claude Code"), "{s}");
    }
}

#[test]
fn extra_usage_regex_matches_only_the_phrases() {
    assert!(errors::is_extra_usage("Third-party apps now draw from your extra usage"));
    assert!(errors::is_extra_usage("You are out of extra usage."));
    assert!(errors::is_extra_usage("this draws from your usage credits"));
    assert!(!errors::is_extra_usage("extra"));
}

#[test]
fn result_errors_map_to_rows() {
    let mk = |v: Value| -> wire::ResultLine { serde_json::from_value(v).unwrap() };
    assert_eq!(
        errors::from_result(&mk(json!({"subtype":"success","is_error":false,"stop_reason":"tool_use"}))),
        None
    );
    assert_eq!(
        errors::from_result(&mk(json!({"subtype":"success","is_error":false,"stop_reason":"refusal"}))),
        Some(PlanError::Refusal)
    );
    assert_eq!(
        errors::from_result(&mk(json!({"subtype":"error_during_execution","is_error":true,"api_error_status":429}))),
        Some(PlanError::LimitReached { resets_at: None })
    );
    assert_eq!(
        errors::from_result(&mk(json!({"subtype":"error_during_execution","is_error":true,"api_error_status":401}))),
        Some(PlanError::Detect(super::detect::DetectError::NotSignedIn))
    );
    assert_eq!(
        errors::from_result(&mk(json!({"subtype":"success","is_error":true,"result":"Third-party apps now draw from your extra usage"}))),
        Some(PlanError::ExtraUsage)
    );
    match errors::from_result(&mk(json!({"subtype":"error_max_turns","is_error":true,"result":"stopped for a@b.cc","api_error_status":500}))) {
        Some(PlanError::Api { detail }) => {
            assert!(detail.contains("error max turns"));
            assert!(detail.contains("500"));
            assert!(!detail.contains("a@b.cc"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn stderr_ring_is_bounded_and_redacted() {
    let mut r = StderrRing::default();
    r.push(&vec![b'x'; errors::STDERR_RING + 100]);
    r.push(b"\nfatal: login user@example.com expired\n");
    assert!(r.text().len() <= errors::STDERR_RING);
    assert_eq!(r.last_line(), "fatal: login <email> expired");
    assert!(matches!(errors::from_exit(&r), PlanError::Crashed { .. }));
}

// ─── Limits ──────────────────────────────────────────────────────────────────

fn info(v: Value) -> wire::RateLimitInfo {
    serde_json::from_value(v).unwrap()
}

#[test]
fn limits_week_only_then_five_hour_added() {
    let now = 1_000;
    let mut l = PlanLimits::default();
    limits::merge(
        &mut l,
        &info(json!({"status":"allowed","rateLimitType":"seven_day","resetsAt":90_000,"unifiedWindows":{"seven_day":{"utilization":0.63,"resetsAt":90_000,"status":"allowed"}}})),
        now,
    );
    assert_eq!(l.readout(now), "week 63%");
    limits::merge(
        &mut l,
        &info(json!({"unifiedWindows":{"five_hour":{"utilization":0.12,"resetsAt":5_000}}})),
        now,
    );
    assert_eq!(l.readout(now), "5h 12% · week 63%");
    // Expiry: the 5h window drops once it has reset.
    limits::merge(&mut l, &info(json!({})), 6_000);
    assert_eq!(l.readout(6_000), "week 63%");
}

#[test]
fn limits_top_level_utilization_merges_with_map() {
    let mut l = PlanLimits::default();
    limits::merge(
        &mut l,
        &info(json!({"rateLimitType":"five_hour","utilization":0.5,"resetsAt":9_000,"status":"allowed_warning"})),
        0,
    );
    assert_eq!(l.windows[0].pct, 50);
    assert_eq!(l.windows[0].status, "allowed_warning");
}

#[test]
fn overage_stops_and_blocks_later_requests_unless_allowed() {
    let store = LimitsStore::new(None);
    let ev = info(json!({"isUsingOverage":true,"unifiedWindows":{"seven_day":{"utilization":1.0,"resetsAt":errors::now_unix()+3600}}}));
    let (_, v) = store.apply(&ev);
    assert!(matches!(v, Verdict::StopOverage(_)));
    let blocked = store.blocked().expect("blocked");
    assert!(blocked.to_string().contains("already billed"));
    store.set_allow_overage(true);
    assert!(store.blocked().is_none());
    let (_, v) = store.apply(&ev);
    assert_eq!(v, Verdict::Ok);
}

#[test]
fn overage_block_has_a_way_out_through_the_file() {
    let dir = std::env::temp_dir().join(format!("koma-cs-ovr-{}", rand::random::<u32>()));
    let path = dir.join("plan-limits.json");
    // The daemon's store trips the block.
    let daemon = LimitsStore::new(Some(path.clone()));
    let ev = info(json!({"isUsingOverage":true,"unifiedWindows":{"seven_day":{"utilization":1.0,"resetsAt":errors::now_unix()+5*86400}}}));
    let (_, v) = daemon.apply(&ev);
    assert!(matches!(v, Verdict::StopOverage(_)));
    let msg = daemon.blocked().expect("blocked").to_string();
    assert!(msg.contains("koma plan-overage clear") && msg.contains("koma plan-overage allow"), "{msg}");
    // `koma plan-overage status` / `clear` run in another process (own store).
    std::thread::sleep(std::time::Duration::from_millis(20));
    let cli = LimitsStore::new(Some(path.clone()));
    assert!(limits::run_cli(&cli, "status").unwrap().contains("blocked; lifts"));
    limits::run_cli(&cli, "clear").unwrap();
    assert!(daemon.blocked().is_none(), "the daemon picks up the cleared block");
    // The next overage event blocks again (hard stop stays the default)...
    let (_, v) = daemon.apply(&ev);
    assert!(matches!(v, Verdict::StopOverage(_)));
    // ...unless the user opted in; the opt-in persists.
    std::thread::sleep(std::time::Duration::from_millis(20));
    limits::run_cli(&LimitsStore::new(Some(path.clone())), "allow").unwrap();
    assert!(daemon.blocked().is_none());
    assert_eq!(daemon.apply(&ev).1, Verdict::Ok);
    assert!(LimitsStore::new(Some(path.clone())).allow_overage());
    std::thread::sleep(std::time::Duration::from_millis(20));
    limits::run_cli(&LimitsStore::new(Some(path.clone())), "stop").unwrap();
    assert!(!daemon.allow_overage());
    assert!(limits::run_cli(&cli, "bogus").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn extra_usage_names_the_append_fallback() {
    let m = PlanError::ExtraUsage.to_string();
    assert!(m.contains("KOMA_PLAN_PROMPT_MODE=append"), "{m}");
}

#[test]
fn rejected_status_is_a_limit_error() {
    let store = LimitsStore::new(None);
    let (_, v) = store.apply(&info(json!({"status":"rejected","resetsAt":errors::now_unix()+60})));
    assert!(matches!(v, Verdict::Rejected(PlanError::LimitReached { .. })));
}

#[test]
fn limits_file_persists_and_holds_no_identity() {
    let dir = std::env::temp_dir().join(format!("koma-cs-lim-{}", rand::random::<u32>()));
    let path = dir.join("plan-limits.json");
    {
        let s = LimitsStore::new(Some(path.clone()));
        s.apply(&info(json!({"unifiedWindows":{"seven_day":{"utilization":0.4,"resetsAt":errors::now_unix()+999}}})));
    }
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("seven_day"));
    assert!(!text.contains('@'));
    let again = LimitsStore::new(Some(path));
    assert_eq!(again.latest().unwrap().windows[0].pct, 40);
    let _ = std::fs::remove_dir_all(dir);
}

// ─── argv / env ──────────────────────────────────────────────────────────────

fn strs(v: &[std::ffi::OsString]) -> Vec<String> {
    v.iter().map(|s| s.to_string_lossy().into_owned()).collect()
}

fn session_args(start: SessionStart) -> SessionArgs {
    SessionArgs {
        model: "sonnet".into(),
        effort: "high".into(),
        mcp_config: "/k/mcp.json".into(),
        system_prompt_file: "/k/sys.md".into(),
        prompt_mode: PromptMode::Replace,
        start,
        thinking_display: true,
    }
}

#[test]
fn golden_session_argv() {
    let argv = strs(&spawn::session_argv(&session_args(SessionStart::New("u1".into()))));
    let expected: Vec<&str> = vec![
        "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
        "--include-partial-messages", "--model", "sonnet", "--effort", "high",
        "--thinking-display", "summarized", "--tools", "", "--allowedTools", "mcp__koma",
        "--permission-prompts", "none", "--strict-mcp-config", "--mcp-config", "/k/mcp.json",
        "--setting-sources", "", "--disable-slash-commands", "--system-prompt-file", "/k/sys.md",
        "--system-prompt-snapshot", "off", "--session-id", "u1",
    ];
    assert_eq!(argv, expected);
    let resume = strs(&spawn::session_argv(&session_args(SessionStart::Resume("u1".into()))));
    assert_eq!(&resume[resume.len() - 2..], ["--resume", "u1"]);
    let eph = strs(&spawn::session_argv(&session_args(SessionStart::Ephemeral)));
    assert_eq!(eph.last().unwrap(), "--no-session-persistence");
    let mut append = session_args(SessionStart::Ephemeral);
    append.prompt_mode = PromptMode::Append;
    append.effort = "".into();
    let a = strs(&spawn::session_argv(&append));
    assert!(a.contains(&"--append-system-prompt-file".to_string()));
    assert!(!a.contains(&"--effort".to_string()));
    for v in [&argv, &resume, &eph, &a] {
        for bad in spawn::FORBIDDEN {
            assert!(!v.iter().any(|x| x == bad), "{bad}");
        }
        assert!(!v.iter().any(|x| x == "--system-prompt"), "prompt never in argv");
    }
}

#[test]
fn golden_oneshot_argv() {
    let argv = strs(&spawn::oneshot_argv(&OneshotArgs {
        model: "haiku".into(),
        effort: "bogus".into(),
        system_prompt_file: "/k/s.md".into(),
        json_schema: Some("{\"type\":\"object\"}".into()),
    }));
    assert_eq!(&argv[..6], ["-p", "--output-format", "stream-json", "--verbose", "--model", "haiku"]);
    assert!(!argv.contains(&"--effort".to_string()), "unknown effort omitted");
    assert!(argv.contains(&"--no-session-persistence".to_string()));
    assert_eq!(&argv[argv.len() - 2..], ["--json-schema", "{\"type\":\"object\"}"]);
    assert!(!argv.contains(&"--bare".to_string()));
}

#[test]
fn assert_safe_refuses_forbidden_flags() {
    for bad in ["--bare", "--safe-mode", "--dangerously-skip-permissions", "bypassPermissions"] {
        assert!(spawn::assert_safe(&[bad.into()]).is_err());
    }
    assert!(spawn::assert_safe(&["-p".into()]).is_ok());
}

#[test]
fn child_env_disables_auto_compact_and_scrubs_keys() {
    let env: std::collections::HashMap<_, _> = super::env::CHILD_ENV.iter().copied().collect();
    assert_eq!(env.get("DISABLE_AUTO_COMPACT"), Some(&"1"));
    assert_eq!(env.get("CLAUDE_CODE_DISABLE_CLAUDE_MDS"), Some(&"1"));
    assert_eq!(env.get("MCP_TOOL_TIMEOUT"), Some(&"604800000"));
    let removed = super::env::removed_vars(["ANTHROPIC_API_KEY", "ANTHROPIC_BASE_URL", "PATH", "CLAUDE_CONFIG_DIR"]);
    for k in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_BASE_URL",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_ENTRYPOINT",
    ] {
        assert!(removed.iter().any(|r| r == k), "{k}");
    }
    assert!(!removed.iter().any(|r| r == "CLAUDE_CONFIG_DIR" || r == "PATH"));
}

// ─── Sync cursor, delta, seed ────────────────────────────────────────────────

fn u(t: &str) -> ChatMessage {
    ChatMessage::new(Role::User, t)
}
fn a(t: &str) -> ChatMessage {
    ChatMessage::new(Role::Assistant, t)
}
fn a_tools(ids: &[&str]) -> ChatMessage {
    ChatMessage::assistant_with_tools(
        String::new(),
        ids.iter()
            .map(|id| ToolCall {
                id: id.to_string(),
                kind: "function".into(),
                function: FunctionCall {
                    name: "t".into(),
                    arguments: "{}".into(),
                },
            })
            .collect(),
    )
}
fn t(id: &str, c: &str) -> ChatMessage {
    ChatMessage::tool_result(id.into(), c.into())
}

#[test]
fn message_hash_covers_full_content_and_ignores_reasoning() {
    let base = u(&"x".repeat(1000));
    let mut mid = base.clone();
    mid.content.replace_range(500..501, "y");
    assert_ne!(message_hash(&base), message_hash(&mid), "middle byte change");
    let mut r = base.clone();
    r.reasoning = Some("thought".into());
    assert_eq!(message_hash(&base), message_hash(&r));
    assert_ne!(message_hash(&u("a")), message_hash(&a("a")));
}

fn chain(ms: &[ChatMessage]) -> (Vec<u64>, Vec<Role>) {
    (ms.iter().map(message_hash).collect(), ms.iter().map(|m| m.role).collect())
}

#[test]
fn sync_point_prefix_rewind_and_allowed_drop() {
    let hist = vec![u("q1"), a_tools(&["c1"]), t("c1", "r1")];
    let (h, r) = chain(&hist);
    let mut s = Synced::default();
    s.set(&h, &r);
    // Extension.
    let mut more = hist.clone();
    more.push(a("ans"));
    more.push(u("q2"));
    assert_eq!(
        s.sync_point(&chain(&more).0, false),
        SyncPoint::Prefix { at: 3, dropped: false }
    );
    // Interrupted tool group stripped from history: only allowed after interrupt.
    let stripped = vec![u("q1"), u("q2")];
    assert_eq!(s.sync_point(&chain(&stripped).0, false), SyncPoint::Diverged);
    assert_eq!(
        s.sync_point(&chain(&stripped).0, true),
        SyncPoint::Prefix { at: 1, dropped: true }
    );
    // Rewind / edit of a user message always reseeds.
    let edited = vec![u("q1 edited")];
    assert_eq!(s.sync_point(&chain(&edited).0, true), SyncPoint::Diverged);
    // After a restart only (len, hash) is known.
    let p = Synced {
        persisted: Some((3, session::chain_hash(&h))),
        ..Synced::default()
    };
    assert_eq!(
        p.sync_point(&chain(&more).0, false),
        SyncPoint::Prefix { at: 3, dropped: false }
    );
    assert_eq!(p.sync_point(&chain(&edited).0, false), SyncPoint::Diverged);
}

#[test]
fn delta_classification() {
    let knows = |id: &str| id == "c1";
    let delta = vec![
        a_tools(&["c1", "c9"]),
        t("c1", "known result"),
        t("c9", "orphan result"),
        u("look at this"),
    ];
    let plan = plan_delta(&delta, &knows, None);
    assert_eq!(plan.deliveries.len(), 1);
    let (id, o) = &plan.deliveries[0];
    assert_eq!(id, "c1");
    let texts: Vec<&str> = o
        .content
        .iter()
        .filter_map(|c| match c {
            Content::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts[0], "known result");
    assert!(texts.contains(&"look at this"), "user text rides the tool result mid-turn");
    assert!(texts.iter().any(|t| t.contains("orphan result")), "unknown id folded");
    assert!(plan.user.is_empty());

    // No pending calls: a plain user frame, orphans folded in front.
    let plan = plan_delta(&[t("zz", "old"), u("next")], &|_| false, None);
    assert!(plan.deliveries.is_empty());
    assert!(matches!(&plan.user[0], UserBlock::Text(s) if s.contains("old")));
    assert!(matches!(&plan.user[1], UserBlock::Text(s) if s == "next"));
}

#[test]
fn delta_counts_folded_results_and_marks_errors() {
    let knows = |id: &str| id.starts_with('k');
    let delta = vec![
        a_tools(&["k1", "k2", "k3", "old"]),
        t("k1", "error: no such file"),
        t("k2", "denied by user"),
        t("k3", "fine output"),
        t("old", "ran before the restart"),
    ];
    let plan = plan_delta(&delta, &knows, None);
    let errs: Vec<bool> = plan.deliveries.iter().map(|(_, o)| o.is_error).collect();
    assert_eq!(errs, vec![true, true, false]);
    assert_eq!(plan.folded, 1);
    assert_eq!(plan_delta(&[u("hi")], &knows, None).folded, 0);
}

#[test]
fn tool_result_error_markers() {
    use super::session::tool_result_is_error as e;
    for yes in [
        "error: path ownership denied — no active session",
        "Error: boom",
        "denied by user",
        "mission_verify: human_gate 'g' DENIED by user — gate remains unapproved",
        "blocked: plan mode is read-only",
        "blocked by harness: dangerous",
        "SDLC bash gate: push blocked — no mission branch set",
        "plan_ready rejected: background work is still running (1).",
        "{\"error\": \"approval_rejected\", \"executed\": false}",
    ] {
        assert!(e(yes), "{yes}");
    }
    for no in [
        "fine",
        "src/error.rs:1: error: something in a grep hit",
        "the request was rejected: by the server, said the page",
        "{\"error\": null, \"ok\": true}",
        "",
    ] {
        assert!(!e(no), "{no}");
    }
}

#[test]
fn seed_keeps_goal_and_newest_within_cap() {
    let mut hist = vec![u("THE GOAL")];
    for i in 0..200 {
        hist.push(a(&format!("answer {i} {}", "z".repeat(500))));
        hist.push(u(&format!("follow-up {i}")));
    }
    let s = super::seed::build(&hist, 20 * 1024).unwrap();
    assert!(s.len() <= 22 * 1024);
    assert!(s.starts_with("<koma-prior-conversation>"));
    assert!(s.contains("THE GOAL"));
    assert!(s.contains("follow-up 199"));
    assert!(!s.contains("follow-up 0\n"));
    assert!(s.contains("omitted"));
    assert!(super::seed::build(&[], 1000).is_none());
}

#[test]
fn split_system_and_prefix_note() {
    let sys = ChatMessage::new(
        Role::System,
        format!("HEAD{}TAIL", crate::dto::chat::CACHE_SPLIT_MARK),
    );
    let (head, tail) = session::split_system(&[sys, u("x")]);
    assert_eq!((head.as_str(), tail.as_str()), ("HEAD", "TAIL"));
    let f = session::system_file_text(&head);
    assert!(f.starts_with("HEAD"));
    assert!(f.contains("mcp__koma__"));
}

// ─── Shim handshake ──────────────────────────────────────────────────────────

#[test]
fn hello_checks_protocol_and_token() {
    use super::shim::{check_hello, token_eq, Hello, PROTO};
    let good = serde_json::to_vec(&Hello {
        koma_plan_mcp: PROTO,
        token: "abc".into(),
        version: "9.9.9".into(),
    })
    .unwrap();
    assert_eq!(check_hello(&good).unwrap(), "abc");
    let old = serde_json::to_vec(&Hello {
        koma_plan_mcp: PROTO + 1,
        token: "abc".into(),
        version: "0".into(),
    })
    .unwrap();
    assert!(check_hello(&old).unwrap_err().contains("protocol"));
    assert!(check_hello(b"nope").is_err());
    assert!(token_eq("abc", "abc"));
    assert!(!token_eq("abc", "abd"));
    assert!(!token_eq("abc", "abcd"));
    assert_eq!(
        super::shim::parse_sock(&["--sock".into(), "/x.sock".into()]),
        Some(std::path::PathBuf::from("/x.sock"))
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn shim_relays_after_handshake_and_exits_on_close() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    let dir = std::env::temp_dir().join(format!("koma-cs-shim-{}", rand::random::<u32>()));
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("s.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut r = BufReader::new(conn.try_clone().unwrap());
        let mut hello = String::new();
        r.read_line(&mut hello).unwrap();
        let token = super::shim::check_hello(hello.trim().as_bytes()).unwrap();
        assert_eq!(token, "tok");
        conn.write_all(b"{\"ok\":true}\n").unwrap();
        let mut req = String::new();
        r.read_line(&mut req).unwrap();
        conn.write_all(format!("echo:{req}").as_bytes()).unwrap();
        // Closing ends the shim.
    });
    let out = SharedBuf::default();
    let input = std::io::Cursor::new(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n".to_vec());
    super::shim::run(&sock, "tok", input, out.clone()).unwrap();
    server.join().unwrap();
    let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
    assert!(text.starts_with("echo:{\"jsonrpc\""), "{text}");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn shim_reports_a_refused_token() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    let dir = std::env::temp_dir().join(format!("koma-cs-shim-{}", rand::random::<u32>()));
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("s.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut r = BufReader::new(conn.try_clone().unwrap());
        let mut hello = String::new();
        r.read_line(&mut hello).unwrap();
        conn.write_all(b"{\"ok\":false,\"error\":\"unknown token\"}\n").unwrap();
    });
    let err = super::shim::run(&sock, "bad", std::io::Cursor::new(Vec::new()), SharedBuf::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown token"), "{err}");
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[derive(Clone, Default)]
struct SharedBuf(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for SharedBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// ─── Machine slots ───────────────────────────────────────────────────────────

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn machine_slots_cap_and_release() {
    let dir = std::env::temp_dir().join(format!("koma-cs-slots-{}", rand::random::<u32>()));
    let a = super::registry::try_slot(&dir, 2).unwrap();
    let _b = super::registry::try_slot(&dir, 2).unwrap();
    assert!(super::registry::try_slot(&dir, 2).is_none());
    assert_eq!(super::registry::slots_in_use(&dir, 2), 2);
    drop(a);
    assert!(super::registry::try_slot(&dir, 2).is_some());
    let _ = std::fs::remove_dir_all(dir);
}
