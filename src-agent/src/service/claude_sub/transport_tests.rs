//! End-to-end transport tests against the fake `claude` (testdata/fake_claude.py)
//! and the fake MCP shim (testdata/fake_shim.py). No real claude is ever run:
//! each test builds its own [`Registry`] whose binary override points at a
//! wrapper script in a private temp dir. Skipped (with a note) when `python3`
//! is not available.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::mcp::ToolSpec;
use super::registry::{PlanRequest, Registry, RegistryConfig};
use super::session::{CANCELLED_NOTE, RESUMED_NOTE};
use super::spawn::PromptMode;
use super::*;
use crate::dto::chat::{ChatMessage, Role, ToolCall};
use crate::service::StreamEvent;

const TESTDATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/service/claude_sub/testdata");

fn python_ok() -> bool {
    std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

struct Harness {
    dir: PathBuf,
    reg: Arc<Registry>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.reg.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("kcs-{tag}-{:08x}", rand::random::<u32>()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn config(dir: &Path, max_sessions: usize, slots: &Path) -> RegistryConfig {
    let wrapper = dir.join("claude");
    // Write under a temp name, flush and close it, then rename into place: no writable handle to
    // the final path exists when it is executed (a write handle gives ETXTBSY on exec).
    let staged = dir.join("claude.tmp");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&staged).unwrap();
        f.write_all(format!("#!/bin/sh\nexec python3 {TESTDATA}/fake_claude.py \"$@\"\n").as_bytes()).unwrap();
        f.sync_all().unwrap();
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::rename(&staged, &wrapper).unwrap();
    RegistryConfig {
        run_dir: dir.join("run"),
        slot_dir: slots.to_path_buf(),
        max_sessions,
        max_subagents: 2,
        idle: Duration::from_secs(600),
        reap_every: Duration::from_secs(3600),
        bin: Some(wrapper),
        shim: (
            PathBuf::from("python3"),
            vec![format!("{TESTDATA}/fake_shim.py")],
        ),
        limits_path: None,
        prompt_mode: PromptMode::Replace,
        thinking_display: true,
    }
}

fn harness(tag: &str) -> Option<Harness> {
    if !python_ok() {
        eprintln!("skipping: python3 not available for the fake claude");
        return None;
    }
    let dir = temp_dir(tag);
    let slots = dir.join("slots");
    let reg = Registry::new(config(&dir, 2, &slots), tokio::runtime::Handle::current());
    Some(Harness { dir, reg })
}

fn project(h: &Harness) -> PathBuf {
    let p = h.dir.join("proj");
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn sess_dir(h: &Harness) -> PathBuf {
    let p = h.dir.join("sess");
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn sys() -> ChatMessage {
    ChatMessage::new(
        Role::System,
        format!(
            "You are koma.{}volatile: project files",
            crate::dto::chat::CACHE_SPLIT_MARK
        ),
    )
}

fn u(t: &str) -> ChatMessage {
    ChatMessage::new(Role::User, t)
}

fn a(t: &str) -> ChatMessage {
    ChatMessage::new(Role::Assistant, t)
}

fn tool_spec(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: format!("{name} tool"),
        schema: json!({"type": "object", "properties": {"name": {"type": "string"}}}),
    }
}

fn req(h: &Harness, scope: &str, msgs: Vec<ChatMessage>, tools: &[&str]) -> PlanRequest {
    PlanRequest {
        ctx: PlanCtx {
            scope: scope.into(),
            mode_note: "MODE: build".into(),
            cwd: Some(project(h)),
            session_dir: Some(sess_dir(h)),
            ..PlanCtx::default()
        },
        model: "haiku".into(),
        effort: String::new(),
        messages: std::iter::once(sys()).chain(msgs).collect(),
        tools: tools.iter().map(|t| tool_spec(t)).collect(),
        image_ctx: None,
    }
}

async fn run(reg: &Arc<Registry>, r: PlanRequest) -> Vec<StreamEvent> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    tokio::time::timeout(Duration::from_secs(30), reg.stream(r, tx))
        .await
        .expect("stream timed out");
    let mut out = Vec::new();
    while let Ok(e) = rx.try_recv() {
        out.push(e);
    }
    out
}

fn text(evs: &[StreamEvent]) -> String {
    evs.iter()
        .filter_map(|e| match e {
            StreamEvent::Token(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

fn error(evs: &[StreamEvent]) -> Option<String> {
    evs.iter().find_map(|e| match e {
        StreamEvent::Error(s) => Some(s.clone()),
        _ => None,
    })
}

fn done(evs: &[StreamEvent]) -> bool {
    matches!(evs.last(), Some(StreamEvent::Done))
}

fn tool_calls(evs: &[StreamEvent]) -> Vec<ToolCall> {
    evs.iter()
        .find_map(|e| match e {
            StreamEvent::ToolCalls(c) => Some(c.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

fn log(h: &Harness) -> Vec<Value> {
    std::fs::read_to_string(project(h).join("fake-claude.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn events<'a>(log: &'a [Value], kind: &str) -> Vec<&'a Value> {
    log.iter().filter(|v| v["event"] == kind).collect()
}

fn argv_of(start: &Value) -> Vec<String> {
    start["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

fn alive(pid: i64) -> bool {
    super::pid_alive(pid)
}

async fn wait_dead(pid: i64) -> bool {
    for _ in 0..50 {
        if !alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

async fn wait_for(h: &Harness, kind: &str) -> Value {
    for _ in 0..100 {
        if let Some(v) = events(&log(h), kind).last() {
            return (*v).clone();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no {kind} in the fake log");
}

// ─── Text, argv, env ─────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_round_streams_tokens_usage_and_done() {
    let Some(h) = harness("text") else { return };
    let evs = run(&h.reg, req(&h, "sess:t1", vec![u("hi")], &["lucky_number"])).await;
    assert_eq!(text(&evs), "hello from fake turn 1");
    assert!(evs.iter().any(|e| matches!(e, StreamEvent::Usage { prompt_tokens: 115, cached_tokens: 100, cost, .. } if *cost == 0.0)));
    assert!(done(&evs), "{evs:?}");
    assert_eq!(error(&evs), None);
    // Limits from the first turn are folded into the store and readable later.
    assert_eq!(h.reg.limits().latest().unwrap().readout(0), "week 63%");

    let log = log(&h);
    let start = events(&log, "start")[0];
    let argv = argv_of(start);
    for flag in ["--bare", "--safe-mode", "--dangerously-skip-permissions"] {
        assert!(!argv.iter().any(|a| a == flag));
    }
    assert!(argv.windows(2).any(|w| w == ["--tools", ""]));
    assert!(argv.windows(2).any(|w| w == ["--allowedTools", "mcp__koma"]));
    assert!(argv.windows(2).any(|w| w == ["--setting-sources", ""]));
    assert!(argv.windows(2).any(|w| w == ["--system-prompt-snapshot", "off"]));
    assert!(argv.iter().any(|a| a == "--session-id"));
    assert_eq!(start["env"]["DISABLE_AUTO_COMPACT"], "1");
    assert_eq!(start["env"]["MCP_TOOL_TIMEOUT"], "604800000");
    assert_eq!(
        start["env"]["CLAUDE_AGENT_SDK_CLIENT_APP"],
        format!("koma/{}", env!("CARGO_PKG_VERSION"))
    );
    for k in ["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN", "CLAUDE_CODE_ENTRYPOINT", "CLAUDECODE"] {
        assert_eq!(start["env_present"][k], false, "{k}");
    }
    let sp = start["system_prompt"].as_str().unwrap();
    assert!(sp.starts_with("You are koma."));
    assert!(!sp.contains("volatile"), "the volatile tail never goes in the system prompt");
    assert!(sp.contains("mcp__koma__"));
    // MCP handshake: discover refused, tools listed with object schemas.
    assert_eq!(events(&log, "discover")[0]["error"], -32601);
    assert_eq!(events(&log, "listed")[0]["tools"], json!(["lucky_number"]));
    assert_eq!(events(&log, "listed")[0]["schemas_ok"], true);
    // First frame: context + mode + the user text.
    let frame = events(&log, "frame")[0]["text"].as_str().unwrap().to_string();
    assert!(frame.contains("<koma-context>\nvolatile: project files"));
    assert!(frame.contains("<koma-mode>\nMODE: build"));
    assert!(frame.ends_with("hi"));
    // Config files are private.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::fs::PermissionsExt;
        let sock = std::fs::read_dir(h.dir.join("run")).unwrap().flatten().find(|e| {
            e.file_name().to_string_lossy().ends_with(".sock")
        });
        let mode = std::fs::metadata(sock.unwrap().path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let state = sess_dir(&h).join(super::session::STATE_FILE);
        assert_eq!(std::fs::metadata(&state).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn second_turn_reuses_the_child_without_context_or_mode() {
    let Some(h) = harness("reuse") else { return };
    let mut hist = vec![u("one")];
    let evs = run(&h.reg, req(&h, "sess:t2", hist.clone(), &[])).await;
    hist.push(a(&text(&evs)));
    hist.push(u("two"));
    let evs = run(&h.reg, req(&h, "sess:t2", hist.clone(), &[])).await;
    assert_eq!(text(&evs), "hello from fake turn 2");
    let log = log(&h);
    assert_eq!(events(&log, "start").len(), 1, "one process");
    let frames = events(&log, "frame");
    assert_eq!(frames[1]["text"], "two", "only the new message is sent");
    // A mode change re-sends mode and context.
    hist.push(a("x"));
    hist.push(u("three"));
    let mut r = req(&h, "sess:t2", hist, &[]);
    r.ctx.mode_note = "MODE: plan".into();
    run(&h.reg, r).await;
    let frames = events(&self::log(&h), "frame").into_iter().cloned().collect::<Vec<_>>();
    let t = frames[2]["text"].as_str().unwrap();
    assert!(t.contains("<koma-mode>\nMODE: plan") && t.contains("<koma-context>"), "{t}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mid_session_skill_or_ext_context_resends_the_context() {
    let Some(h) = harness("ctxkey") else { return };
    let mut hist = vec![u("one")];
    let mut r = req(&h, "sess:ck", hist.clone(), &[]);
    r.ctx.context_key = 0;
    let evs = run(&h.reg, r).await;
    hist.push(a(&text(&evs)));
    hist.push(u("two"));
    // Same key: a warm child gets only the new message.
    run(&h.reg, req(&h, "sess:ck", hist.clone(), &[])).await;
    hist.push(a("x"));
    hist.push(u("three"));
    // A skill was activated: the sticky key moved.
    let mut r = req(&h, "sess:ck", hist, &[]);
    r.ctx.context_key = 42;
    run(&h.reg, r).await;
    let log = log(&h);
    assert_eq!(events(&log, "start").len(), 1, "no respawn");
    let frames: Vec<String> = events(&log, "frame")
        .iter()
        .map(|f| f["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(frames[1], "two");
    assert!(frames[2].contains("<koma-context>") && frames[2].ends_with("three"), "{}", frames[2]);
    assert!(!frames[2].contains("<koma-mode>"), "mode unchanged");
}

// ─── Tool rounds ─────────────────────────────────────────────────────────────

async fn tool_round_then_result(flags: &str) {
    let Some(h) = harness("tool") else { return };
    let scope = "sess:tool";
    let q = u(&format!("lucky? [[tool {flags}]]"));
    let evs = run(&h.reg, req(&h, scope, vec![q.clone()], &["lucky_number"])).await;
    let calls = tool_calls(&evs);
    assert_eq!(calls.len(), 1, "{evs:?}");
    assert_eq!(calls[0].function.name, "lucky_number", "prefix stripped");
    assert_eq!(calls[0].function.arguments, "{\"name\": \"Ada\"}");
    assert!(done(&evs));
    // The CLI is parked on tools/call; koma's loop "runs the tool" and calls again.
    let hist = vec![
        q,
        ChatMessage::assistant_with_tools(String::new(), calls.clone()),
        ChatMessage::tool_result(calls[0].id.clone(), "4217".into()),
    ];
    let evs = run(&h.reg, req(&h, scope, hist, &["lucky_number"])).await;
    assert_eq!(text(&evs), "tool said: 4217 | images=0 errors=0");
    assert!(done(&evs));
    let log = log(&h);
    assert_eq!(events(&log, "frame").len(), 1, "results go over MCP, not stdin");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_round_parks_and_delivers() {
    tool_round_then_result("").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_call_before_message_stop_without_meta() {
    tool_round_then_result("order=before_stop nometa").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_tools_in_one_message_and_a_mid_turn_user_note() {
    let Some(h) = harness("two") else { return };
    let q = u("both [[two_tools]]");
    let tools = ["lucky_number", "secret_word"];
    let evs = run(&h.reg, req(&h, "sess:two", vec![q.clone()], &tools)).await;
    let calls = tool_calls(&evs);
    assert_eq!(calls.len(), 2);
    let hist = vec![
        q,
        ChatMessage::assistant_with_tools(String::new(), calls.clone()),
        ChatMessage::tool_result(calls[0].id.clone(), "4217".into()),
        ChatMessage::tool_result(calls[1].id.clone(), "ZEBRA".into()),
        u("also note this"),
    ];
    let evs = run(&h.reg, req(&h, "sess:two", hist, &tools)).await;
    assert_eq!(
        text(&evs),
        "tool said: 4217 + ZEBRA + also note this | images=0 errors=0"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreign_tool_is_not_surfaced_and_the_round_continues() {
    let Some(h) = harness("foreign") else { return };
    let evs = run(&h.reg, req(&h, "sess:f", vec![u("[[foreign_tool]]")], &["a"])).await;
    assert!(tool_calls(&evs).is_empty());
    assert_eq!(text(&evs), "foreign handled");
    assert!(done(&evs));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_tools_trigger_list_changed() {
    let Some(h) = harness("listchg") else { return };
    let mut hist = vec![u("one")];
    let evs = run(&h.reg, req(&h, "sess:lc", hist.clone(), &["a"])).await;
    hist.push(a(&text(&evs)));
    hist.push(u("two"));
    run(&h.reg, req(&h, "sess:lc", hist, &["a", "b"])).await;
    let log = log(&h);
    assert!(!events(&log, "list_changed").is_empty());
    assert_eq!(events(&log, "listed").last().unwrap()["tools"], json!(["a", "b"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn thinking_maps_to_reasoning() {
    let Some(h) = harness("think") else { return };
    let evs = run(&h.reg, req(&h, "sess:th", vec![u("[[thinking_summarized]]")], &[])).await;
    assert!(evs
        .iter()
        .any(|e| matches!(e, StreamEvent::Reasoning(r) if r == "weighing the options")));
    assert_eq!(text(&evs), "answer");
}

// ─── Errors ──────────────────────────────────────────────────────────────────

async fn one_error(tag: &str, marker: &str) -> (String, Vec<StreamEvent>) {
    let h = harness(tag).expect("python3");
    let evs = run(&h.reg, req(&h, "sess:e", vec![u(marker)], &[])).await;
    (error(&evs).unwrap_or_default(), evs)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn error_rows_end_to_end() {
    if !python_ok() {
        return;
    }
    let cases = [
        ("[[stop_refusal]]", "refusal"),
        ("[[stop_max_tokens]]", "output limit"),
        ("[[stop_ctx_exceeded]]", "/compact"),
        ("[[error_result]]", "status 500"),
        ("[[error_result status=429]]", "Plan limit reached"),
        ("[[api_retry_auth]]", "Not signed in"),
        ("[[rejected]]", "Plan limit reached; resets in"),
        ("[[eof_mid_round]]", "boom"),
        ("[[eof_mid_round brand]]", "the claude CLI boom"),
        ("[[error_result brand]]", "the claude CLI hit an internal server error"),
        ("[[bad_init_tools]]", "did not ask for (Bash)"),
        ("[[api_key_source]]", "API key"),
    ];
    for (marker, needle) in cases {
        let (err, evs) = one_error("err", marker).await;
        assert!(err.contains(needle), "{marker}: {err} / {evs:?}");
        assert!(!err.contains("Claude Code"), "{err}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extra_usage_on_stderr_stops_and_redacts() {
    let Some(_) = harness("x") else { return };
    let (err, _) = one_error("xu", "[[third_party_stderr]]").await;
    assert!(err.contains("extra usage"), "{err}");
    assert!(!err.contains("example.com"), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extra_usage_phrase_in_model_text_is_not_an_error() {
    let Some(h) = harness("xt") else { return };
    let evs = run(&h.reg, req(&h, "sess:x", vec![u("[[third_party_in_text]]")], &[])).await;
    assert_eq!(error(&evs), None);
    assert!(done(&evs));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overage_stops_and_blocks_the_next_request() {
    let Some(h) = harness("over") else { return };
    let evs = run(&h.reg, req(&h, "sess:o", vec![u("[[overage]]")], &[])).await;
    let err = error(&evs).unwrap();
    assert!(err.contains("already billed"), "{err}");
    let evs = run(&h.reg, req(&h, "sess:o2", vec![u("again")], &[])).await;
    assert!(error(&evs).unwrap().contains("will not send more"));
    assert_eq!(events(&log(&h), "frame").len(), 1, "the second request never ran");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn five_hour_and_week_windows_reach_the_round() {
    let Some(h) = harness("5h") else { return };
    let evs = run(&h.reg, req(&h, "sess:w", vec![u("[[five_hour]]")], &[])).await;
    let l = evs
        .iter()
        .rev()
        .find_map(|e| match e {
            StreamEvent::PlanLimits(l) => Some(l.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(l.readout(errors::now_unix()), "5h 12% · week 62%");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversize_stdout_line_is_skipped() {
    let Some(h) = harness("big") else { return };
    let evs = run(&h.reg, req(&h, "sess:b", vec![u("[[oversize_line]]")], &[])).await;
    assert_eq!(text(&evs), "after the big line");
    assert!(done(&evs));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_result_ends_after_the_grace() {
    let Some(h) = harness("grace") else { return };
    let evs = run(&h.reg, req(&h, "sess:g", vec![u("[[noresult]]")], &[])).await;
    assert!(done(&evs));
    assert_eq!(text(&evs), "no result follows");
}

// ─── Interrupt, cancel, orphans ──────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aborted_spawn_leaves_no_token_or_mcp_config() {
    let Some(h) = harness("abort") else { return };
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    h.reg.gate_spawns(entered.clone(), release.clone());
    let scope = "sess:abort";
    let (tx, _rx) = mpsc::unbounded_channel();
    let r = req(&h, scope, vec![u("hi")], &[]);
    // Drop the caller while it awaits the spawn task (token and config written).
    tokio::select! {
        _ = h.reg.stream(r, tx) => panic!("the gated spawn cannot finish"),
        _ = entered.notified() => {}
    }
    let mcp_configs = || -> Vec<String> {
        std::fs::read_dir(h.reg.run_dir())
            .map(|d| {
                d.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with("plan-mcp-") && n.ends_with(".json"))
                    .collect()
            })
            .unwrap_or_default()
    };
    assert_eq!(h.reg.token_count(), 0, "the token was unregistered on drop");
    assert!(mcp_configs().is_empty(), "{:?}", mcp_configs());
    // The orphaned spawn task still starts the child; it exits on stdin EOF.
    release.notify_one();
    tokio::time::sleep(Duration::from_millis(300)).await;
    h.reg.close(scope);
    assert_eq!(h.reg.token_count(), 0);
    assert!(mcp_configs().is_empty(), "{:?}", mcp_configs());
}

#[test]
fn cleanup_runs_on_drop_but_not_after_disarm() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let hits = Arc::new(AtomicUsize::new(0));
    let mut c = super::registry::Cleanup::default();
    let h2 = hits.clone();
    c.push(Box::new(move || {
        h2.fetch_add(1, Ordering::SeqCst);
    }));
    drop(c);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let mut c = super::registry::Cleanup::default();
    let h2 = hits.clone();
    c.push(Box::new(move || {
        h2.fetch_add(1, Ordering::SeqCst);
    }));
    let fs = c.disarm();
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    drop(fs);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupt_during_parked_tool_kills_group_then_resumes() {
    let Some(h) = harness("intr") else { return };
    let scope = "sess:intr";
    let q = u("go [[tool grandchild]]");
    let evs = run(&h.reg, req(&h, scope, vec![q.clone()], &["lucky_number"])).await;
    assert_eq!(tool_calls(&evs).len(), 1);
    wait_for(&h, "parked").await;
    let log1 = log(&h);
    let claude_pid = events(&log1, "start")[0]["pid"].as_i64().unwrap();
    let shim_pid = events(&log1, "mcp_spawned")[0]["pid"].as_i64().unwrap();
    let grand = events(&log1, "grandchild")[0]["pid"].as_i64().unwrap();
    assert_eq!(h.reg.live_children(), 1);
    h.reg.interrupt(scope);
    for pid in [claude_pid, shim_pid, grand] {
        assert!(wait_dead(pid).await, "pid {pid} survived the group kill");
    }
    // koma's history drops the unfinished tool group; the next turn resumes.
    let hist = vec![q, u("never mind, just say hi")];
    let evs = run(&h.reg, req(&h, scope, hist, &["lucky_number"])).await;
    assert_eq!(error(&evs), None, "{evs:?}");
    assert_eq!(text(&evs), "hello from fake turn 1");
    let log2 = log(&h);
    let starts = events(&log2, "start");
    assert_eq!(starts.len(), 2);
    let sid = argv_of(starts[0])
        .windows(2)
        .find(|w| w[0] == "--session-id")
        .map(|w| w[1].clone())
        .unwrap();
    assert!(argv_of(starts[1]).windows(2).any(|w| w == ["--resume", sid.as_str()]));
    let last = events(&log2, "frame").last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(last.contains(CANCELLED_NOTE), "{last}");
    assert!(!last.contains("<koma-prior-conversation>"), "resume, not reseed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_reaper_keeps_a_child_parked_on_an_approval() {
    if !python_ok() {
        return;
    }
    let dir = temp_dir("park");
    let slots = dir.join("slots");
    let mut cfg = config(&dir, 2, &slots);
    cfg.idle = Duration::from_millis(50);
    cfg.reap_every = Duration::from_millis(50);
    let h = Harness {
        reg: Registry::new(cfg, tokio::runtime::Handle::current()),
        dir,
    };
    let scope = "sess:park";
    let q = u("lucky? [[tool]]");
    let evs = run(&h.reg, req(&h, scope, vec![q.clone()], &["lucky_number"])).await;
    let calls = tool_calls(&evs);
    assert_eq!(calls.len(), 1);
    wait_for(&h, "parked").await;
    // The approval wait outlasts the idle timeout; the reaper ticks many times.
    tokio::time::sleep(Duration::from_millis(400)).await;
    h.reg.reap();
    assert_eq!(h.reg.live_children(), 1, "a parked child is not idle");
    // The user approves; the tool ran and its result reaches the same child.
    let hist = vec![
        q,
        ChatMessage::assistant_with_tools(String::new(), calls.clone()),
        ChatMessage::tool_result(calls[0].id.clone(), "4217".into()),
    ];
    let evs = run(&h.reg, req(&h, scope, hist, &["lucky_number"])).await;
    assert_eq!(error(&evs), None, "{evs:?}");
    assert_eq!(text(&evs), "tool said: 4217 | images=0 errors=0");
    let log = log(&h);
    assert_eq!(events(&log, "start").len(), 1, "no respawn");
    for f in events(&log, "frame") {
        assert!(!f["text"].as_str().unwrap_or("").contains("did not run"), "{f}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn results_folded_after_a_restart_are_not_called_cancelled() {
    // Backstop: if a parked child dies anyway (crash, PARKED_IDLE), the approved
    // result is folded into the resumed child's frame, and the note says the
    // calls ran instead of "cancelled and did not run".
    let Some(h) = harness("fold") else { return };
    let scope = "sess:fold";
    let q = u("lucky? [[tool]]");
    let evs = run(&h.reg, req(&h, scope, vec![q.clone()], &["lucky_number"])).await;
    let calls = tool_calls(&evs);
    assert_eq!(calls.len(), 1);
    wait_for(&h, "parked").await;
    h.reg.interrupt(scope);
    let hist = vec![
        q,
        ChatMessage::assistant_with_tools(String::new(), calls.clone()),
        ChatMessage::tool_result(calls[0].id.clone(), "4217".into()),
    ];
    let evs = run(&h.reg, req(&h, scope, hist, &["lucky_number"])).await;
    assert_eq!(error(&evs), None, "{evs:?}");
    let log = log(&h);
    assert_eq!(events(&log, "start").len(), 2, "resumed");
    let f = events(&log, "frame").last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(f.contains("[Result of an earlier tool call") && f.contains("4217"), "{f}");
    assert!(f.contains(RESUMED_NOTE), "{f}");
    assert!(!f.contains(CANCELLED_NOTE) && !f.contains("did not run"), "{f}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_tool_result_is_delivered_as_an_mcp_error() {
    let Some(h) = harness("toolerr") else { return };
    let scope = "sess:te";
    let q = u("lucky? [[tool]]");
    let evs = run(&h.reg, req(&h, scope, vec![q.clone()], &["lucky_number"])).await;
    let calls = tool_calls(&evs);
    assert_eq!(calls.len(), 1);
    let hist = vec![
        q,
        ChatMessage::assistant_with_tools(String::new(), calls.clone()),
        ChatMessage::tool_result(calls[0].id.clone(), "denied by user".into()),
    ];
    let evs = run(&h.reg, req(&h, scope, hist, &["lucky_number"])).await;
    assert_eq!(text(&evs), "tool said: denied by user | images=0 errors=1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_stream_future_kills_the_child() {
    let Some(h) = harness("abort") else { return };
    let reg = h.reg.clone();
    let r = req(&h, "sess:ab", vec![u("[[slow]]")], &[]);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move { reg.stream(r, tx).await });
    // Wait for streaming to begin.
    let first = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match rx.recv().await {
                Some(StreamEvent::Token(_)) => break,
                Some(_) => continue,
                None => panic!("stream ended"),
            }
        }
    })
    .await;
    assert!(first.is_ok());
    let grand = wait_for(&h, "grandchild").await["pid"].as_i64().unwrap();
    let claude_pid = events(&log(&h), "start")[0]["pid"].as_i64().unwrap();
    task.abort();
    let _ = task.await;
    assert!(wait_dead(claude_pid).await);
    assert!(wait_dead(grand).await, "grandchild orphaned");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closed_receiver_cancels_the_round() {
    let Some(h) = harness("rxdrop") else { return };
    let reg = h.reg.clone();
    let r = req(&h, "sess:rx", vec![u("[[slow]]")], &[]);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move { reg.stream(r, tx).await });
    loop {
        if let Some(StreamEvent::Token(_)) = rx.recv().await {
            break;
        }
    }
    drop(rx);
    tokio::time::timeout(Duration::from_secs(10), task).await.unwrap().unwrap();
    let pid = events(&log(&h), "start")[0]["pid"].as_i64().unwrap();
    assert!(wait_dead(pid).await);
}

// ─── Sync: rewind, restart, resume failure, fingerprint ──────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewind_triggers_a_reseed_with_the_prior_transcript() {
    let Some(h) = harness("rewind") else { return };
    let s = "sess:rw";
    let mut hist = vec![u("first goal")];
    let evs = run(&h.reg, req(&h, s, hist.clone(), &[])).await;
    hist.push(a(&text(&evs)));
    hist.push(u("second"));
    let evs = run(&h.reg, req(&h, s, hist.clone(), &[])).await;
    hist.push(a(&text(&evs)));
    // Edit the second user message in place (rewind).
    let edited = vec![hist[0].clone(), hist[1].clone(), u("second, edited")];
    let evs = run(&h.reg, req(&h, s, edited, &[])).await;
    assert_eq!(error(&evs), None);
    let log = log(&h);
    let starts = events(&log, "start");
    assert_eq!(starts.len(), 2, "the child was replaced");
    let id = |v: &Value| {
        argv_of(v)
            .windows(2)
            .find(|w| w[0] == "--session-id")
            .map(|w| w[1].clone())
    };
    assert!(id(starts[1]).is_some() && id(starts[0]) != id(starts[1]), "a new conversation");
    let last = events(&log, "frame").last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(last.contains("<koma-prior-conversation>"), "{last}");
    assert!(last.contains("[user]\nfirst goal"));
    assert!(last.ends_with("second, edited"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_restart_resumes_from_the_persisted_cursor() {
    let Some(h) = harness("restart") else { return };
    let s = "sess:rs";
    let mut hist = vec![u("hello")];
    let evs = run(&h.reg, req(&h, s, hist.clone(), &[])).await;
    hist.push(a(&text(&evs)));
    hist.push(u("after restart"));
    // A fresh registry (new daemon) over the same session dir.
    let reg2 = Registry::new(
        config(&h.dir, 2, &h.dir.join("slots2")),
        tokio::runtime::Handle::current(),
    );
    h.reg.shutdown();
    let evs = run(&reg2, req(&h, s, hist, &[])).await;
    reg2.shutdown();
    assert_eq!(error(&evs), None, "{evs:?}");
    let log = log(&h);
    let starts = events(&log, "start");
    assert!(argv_of(starts[1]).iter().any(|a| a == "--resume"));
    let last = events(&log, "frame").last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(!last.contains("<koma-prior-conversation>"));
    assert!(last.ends_with("after restart"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_resume_falls_back_to_a_reseed() {
    let Some(h) = harness("resfail") else { return };
    let s = "sess:rf";
    let mut hist = vec![u("hello")];
    let evs = run(&h.reg, req(&h, s, hist.clone(), &[])).await;
    hist.push(a(&text(&evs)));
    hist.push(u("again"));
    // The CLI lost its transcript.
    let _ = std::fs::remove_dir_all(project(&h).join("fake-claude-sessions"));
    let reg2 = Registry::new(
        config(&h.dir, 2, &h.dir.join("slots2")),
        tokio::runtime::Handle::current(),
    );
    h.reg.shutdown();
    let evs = run(&reg2, req(&h, s, hist, &[])).await;
    reg2.shutdown();
    assert_eq!(error(&evs), None, "{evs:?}");
    let log = log(&h);
    assert_eq!(events(&log, "resume_failed").len(), 1);
    let last = events(&log, "frame").last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(last.contains("<koma-prior-conversation>"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn effort_change_respawns_with_resume() {
    let Some(h) = harness("fp") else { return };
    let s = "sess:fp";
    let mut hist = vec![u("one")];
    let evs = run(&h.reg, req(&h, s, hist.clone(), &[])).await;
    hist.push(a(&text(&evs)));
    hist.push(u("two"));
    let mut r = req(&h, s, hist, &[]);
    r.effort = "high".into();
    let evs = run(&h.reg, r).await;
    assert_eq!(error(&evs), None);
    let log = log(&h);
    let starts = events(&log, "start");
    assert_eq!(starts.len(), 2);
    let argv = argv_of(starts[1]);
    assert!(argv.windows(2).any(|w| w == ["--effort", "high"]));
    assert!(argv.iter().any(|a| a == "--resume"));
    assert!(events(&log, "frame").last().unwrap()["text"].as_str().unwrap().ends_with("two"));
}

// ─── Caps, sub-agents, images ────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn machine_cap_evicts_own_idle_child_and_refuses_across_daemons() {
    let Some(h) = harness("cap") else { return };
    let slots = h.dir.join("shared-slots");
    let reg1 = Registry::new(config(&h.dir, 1, &slots), tokio::runtime::Handle::current());
    let evs = run(&reg1, req(&h, "sess:a", vec![u("a")], &[])).await;
    assert!(done(&evs));
    // Same daemon, second scope: the idle child of the first is evicted.
    let evs = run(&reg1, req(&h, "sess:b", vec![u("b")], &[])).await;
    assert!(done(&evs), "{evs:?}");
    assert_eq!(reg1.live_children(), 1);
    // Another daemon on the same machine cannot take the slot.
    let reg2 = Registry::new(config(&h.dir, 1, &slots), tokio::runtime::Handle::current());
    let evs = run(&reg2, req(&h, "sess:c", vec![u("c")], &[])).await;
    let err = error(&evs).unwrap();
    assert!(err.contains("1 sessions"), "{err}");
    reg1.shutdown();
    reg2.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subagent_scope_is_ephemeral() {
    let Some(h) = harness("sub") else { return };
    let mut r = req(&h, "sub:1", vec![u("task")], &[]);
    r.ctx.session_dir = None;
    let evs = run(&h.reg, r).await;
    assert!(done(&evs));
    let log = log(&h);
    let argv = argv_of(events(&log, "start")[0]);
    assert!(argv.iter().any(|a| a == "--no-session-persistence"));
    assert!(!argv.iter().any(|a| a == "--session-id"));
    h.reg.close("sub:1");
    assert_eq!(h.reg.live_children(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn user_images_ride_the_frame() {
    let Some(h) = harness("img") else { return };
    let sd = sess_dir(&h);
    std::fs::create_dir_all(sd.join("images")).unwrap();
    // 1x1 PNG.
    let png: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
        0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
        0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
        0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99,
        0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    std::fs::write(sd.join("images/01-x.png"), png).unwrap();
    let msg = u("see [Image #1]").with_attachments(vec![crate::dto::chat::Attachment {
        kind: crate::dto::chat::AttachmentKind::Image,
        marker_n: 1,
        rel_path: "images/01-x.png".into(),
        mime: "image/png".into(),
        label: None,
    }]);
    let mut r = req(&h, "sess:img", vec![msg], &[]);
    r.image_ctx = Some(crate::dto::openrouter::ImageWireCtx {
        session_dir: sd,
        model_takes_images: true,
    });
    let evs = run(&h.reg, r).await;
    assert!(done(&evs));
    assert_eq!(events(&log(&h), "frame")[0]["images"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_plan_history_is_seeded_on_first_use() {
    // A koma session switched to Plan mid-conversation: earlier turns are seeded.
    let Some(h) = harness("switch") else { return };
    let hist = vec![u("old goal"), a("old answer"), u("now on plan")];
    let evs = run(&h.reg, req(&h, "sess:sw", hist, &[])).await;
    assert!(done(&evs));
    let f = events(&log(&h), "frame")[0]["text"].as_str().unwrap().to_string();
    assert!(f.contains("[user]\nold goal") && f.contains("[assistant]\nold answer"));
    assert!(f.ends_with("now on plan"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_results_after_a_kill_are_folded_into_the_next_frame() {
    let Some(h) = harness("fold") else { return };
    let s = "sess:fold";
    let q = u("[[tool]]");
    let evs = run(&h.reg, req(&h, s, vec![q.clone()], &["lucky_number"])).await;
    let calls = tool_calls(&evs);
    wait_for(&h, "parked").await;
    // Idle-kill equivalent: the child dies while the call is parked.
    h.reg.interrupt(s);
    let hist = vec![
        q,
        ChatMessage::assistant_with_tools(String::new(), calls.clone()),
        ChatMessage::tool_result(calls[0].id.clone(), "late 4217".into()),
    ];
    let evs = run(&h.reg, req(&h, s, hist, &["lucky_number"])).await;
    assert_eq!(error(&evs), None, "{evs:?}");
    let f = events(&log(&h), "frame").last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(f.contains("late 4217"), "{f}");
}

/// Opt-in: drive a tool round through the REAL `koma plan-mcp` shim binary
/// (`KOMA_PLAN_REAL_SHIM=/path/to/koma`). Skipped otherwise: a unit test cannot
/// assume a fresh koma binary exists.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_shim_tool_round() {
    let Some(koma) = std::env::var_os("KOMA_PLAN_REAL_SHIM") else {
        return;
    };
    if !python_ok() {
        return;
    }
    let dir = temp_dir("realshim");
    let mut cfg = config(&dir, 2, &dir.join("slots"));
    cfg.shim = (PathBuf::from(koma), vec![super::shim::SUBCOMMAND.to_string()]);
    let h = Harness {
        reg: Registry::new(cfg, tokio::runtime::Handle::current()),
        dir,
    };
    let q = u("[[tool]]");
    let evs = run(&h.reg, req(&h, "sess:real", vec![q.clone()], &["lucky_number"])).await;
    let calls = tool_calls(&evs);
    assert_eq!(calls.len(), 1, "{evs:?}");
    let hist = vec![
        q,
        ChatMessage::assistant_with_tools(String::new(), calls.clone()),
        ChatMessage::tool_result(calls[0].id.clone(), "4217".into()),
    ];
    let evs = run(&h.reg, req(&h, "sess:real", hist, &["lucky_number"])).await;
    assert_eq!(text(&evs), "tool said: 4217 | images=0 errors=0");
    let shim_pid = events(&log(&h), "mcp_spawned")[0]["pid"].as_i64().unwrap();
    h.reg.close("sess:real");
    assert!(wait_dead(shim_pid).await, "the shim outlived its session");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unanswered_parked_calls_never_block_the_next_turn() {
    let Some(h) = harness("stale") else { return };
    let s = "sess:stale";
    let q = u("[[tool]]");
    let evs = run(&h.reg, req(&h, s, vec![q.clone()], &["lucky_number"])).await;
    assert_eq!(tool_calls(&evs).len(), 1);
    wait_for(&h, "parked").await;
    // koma ended the turn without results (deny-all / step limit) and the user
    // typed again: the parked child is replaced by a resumed one.
    let hist = vec![q, u("something else")];
    let evs = run(&h.reg, req(&h, s, hist, &["lucky_number"])).await;
    assert_eq!(error(&evs), None, "{evs:?}");
    assert!(done(&evs));
    let log = log(&h);
    assert_eq!(events(&log, "start").len(), 2);
    assert!(argv_of(events(&log, "start")[1]).iter().any(|a| a == "--resume"));
    let f = events(&log, "frame").last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(f.contains(CANCELLED_NOTE) && f.ends_with("something else"), "{f}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partially_answered_round_fails_the_rest() {
    let Some(h) = harness("partial") else { return };
    let q = u("[[two_tools]]");
    let tools = ["lucky_number", "secret_word"];
    let evs = run(&h.reg, req(&h, "sess:p", vec![q.clone()], &tools)).await;
    let calls = tool_calls(&evs);
    let hist = vec![
        q,
        ChatMessage::assistant_with_tools(String::new(), calls.clone()),
        ChatMessage::tool_result(calls[0].id.clone(), "4217".into()),
    ];
    let evs = run(&h.reg, req(&h, "sess:p", hist, &tools)).await;
    assert_eq!(
        text(&evs),
        "tool said: 4217 + koma did not run this tool call. | images=0 errors=1"
    );
}
