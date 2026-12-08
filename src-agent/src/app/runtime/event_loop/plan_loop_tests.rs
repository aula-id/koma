//! "ClaudeAI (Plan)" through koma's real turn loop, against the fake claude
//! (`service/claude_sub/testdata/fake_claude.py`). No real claude is ever run.
//!
//! The loop is driven exactly as the daemon drives it: `apply_action` for user
//! actions (submit, approve, interrupt, rewind) and `service_all_sessions` for
//! the stream drain / tool rounds.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app::state::{AgentMode, AppState};
use crate::controller::input::Action;
use crate::dto::chat::Role;
use crate::model::app_config::{AppConfig, ModelEntry, ModelRole};
use crate::service::claude_sub::registry::Registry;
use crate::service::claude_sub::session::CANCELLED_NOTE;
use crate::service::claude_sub::test_support::{fake_log, fake_registry};
use crate::service::openrouter::OpenRouterClient;

struct Fx {
    // Field order = drop order: the state (and its session) before the runtime.
    state: AppState,
    client: Option<Arc<OpenRouterClient>>,
    reg: Arc<Registry>,
    _route: crate::service::claude_sub::TestRoute,
    proj: PathBuf,
    dir: PathBuf,
    rt: tokio::runtime::Runtime,
}

impl Drop for Fx {
    fn drop(&mut self) {
        self.reg.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture(tag: &str) -> Option<Fx> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    // Short: the Plan MCP socket lives under it (SUN_LEN).
    let dir = std::env::temp_dir().join(format!("kpl-{tag}-{:08x}", rand::random::<u32>()));
    let proj = dir.join("proj");
    let sess_dir = dir.join("sess");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::create_dir_all(&sess_dir).unwrap();
    let reg = fake_registry(&dir.join("r"), rt.handle().clone())?;

    let mut config = AppConfig::default();
    let provider = crate::service::claude_sub::ensure_provider(&mut config);
    config.models.push(ModelEntry {
        uuid: "model-plan".into(),
        name: "Plan".into(),
        model_id: "haiku".into(),
        provider_uuid: provider,
        roles: vec![ModelRole::Main],
        ..ModelEntry::default()
    });
    let settings = crate::model::settings::Settings {
        workdir: vec![proj.to_string_lossy().into_owned()],
        classifier_enabled: false,
        ..Default::default()
    };
    let mut conversation = crate::model::conversation::Conversation::from_messages(vec![]);
    conversation.set_system("You are koma.");
    let id = uuid::Uuid::new_v4().to_string();
    let session = crate::model::session::Session::new(
        id.clone(),
        sess_dir,
        "test".into(),
        settings,
        conversation,
    );
    let mut state = AppState::new(crate::app::mode::Mode::Chat);
    state.rest.config = config;
    let fg = state.rest.fg_mut();
    fg.session = Some(session);
    fg.agent_mode = AgentMode::Normal;
    let route = crate::service::claude_sub::route_scopes_for_test(
        &crate::service::claude_sub::session_scope(&id),
        reg.clone(),
    );
    Some(Fx {
        state,
        client: Some(Arc::new(OpenRouterClient::new())),
        reg,
        _route: route,
        proj,
        dir,
        rt,
    })
}

impl Fx {
    fn act(&mut self, action: Action) {
        let _enter = self.rt.enter();
        let handle = self.rt.handle().clone();
        crate::app::runtime::actions::apply_action(action, &mut self.state, &mut self.client, &handle)
            .unwrap();
    }

    /// Service the session (the daemon's per-tick drain) until `done` holds.
    fn pump(&mut self, what: &str, done: impl Fn(&AppState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            {
                let _enter = self.rt.enter();
                let handle = self.rt.handle().clone();
                super::sessions::service_all_sessions(&mut self.state, &self.client, &handle);
            }
            if done(&self.state) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; status={:?} toast={:?}",
                self.state.rest.fg().status,
                self.state.rest.fg().toast
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn turn_over(state: &AppState) -> bool {
        let rt = state.rest.fg();
        !rt.waiting && rt.active_turn.is_none() && rt.active_rx.is_none()
    }

    fn submit(&mut self, text: &str) {
        self.act(Action::Submit(text.to_string()));
        assert!(
            self.state.rest.fg().waiting,
            "submit did not start a turn: status={:?}",
            self.state.rest.fg().status
        );
    }

    fn last_assistant(&self) -> String {
        self.state
            .rest
            .fg()
            .session
            .as_ref()
            .unwrap()
            .conversation
            .messages()
            .iter()
            .rev()
            .find(|m| m.role == Role::Assistant && !m.content.is_empty())
            .map(|m| m.content.clone())
            .unwrap_or_default()
    }

    fn log(&self) -> Vec<serde_json::Value> {
        fake_log(&self.proj)
    }

    fn events(&self, kind: &str) -> Vec<serde_json::Value> {
        self.log().into_iter().filter(|e| e["event"] == kind).collect()
    }
}

const WRITE: &str = r#"please write [[tool call=write args={"path":"out.txt","content":"hi"}]]"#;

fn alive(pid: i64) -> bool {
    // SAFETY: signal 0 only probes.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

fn wait_dead(pid: i64) -> bool {
    for _ in 0..50 {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn user_turn_tool_call_approval_park_result_final_answer() {
    let Some(mut fx) = fixture("approve") else { return };
    fx.submit(WRITE);
    fx.pump("the approval park", |s| s.rest.fg().awaiting_approval);
    {
        let rt = fx.state.rest.fg();
        assert_eq!(rt.pending_tool_calls.len(), 1);
        assert_eq!(rt.pending_tool_calls[0].function.name, "write");
        // The child holds the call parked on the MCP bridge meanwhile.
        assert!(rt.context_usage.is_some(), "ContextPrepared/Usage reached the session");
    }
    assert!(!fx.proj.join("out.txt").exists(), "nothing runs before approval");
    fx.act(Action::ApproveTool);
    fx.pump("the final answer", Fx::turn_over);
    assert_eq!(std::fs::read_to_string(fx.proj.join("out.txt")).unwrap(), "hi");
    // The tool round's rate-limit event arrived after it detached; the next
    // round carried the merged windows to the session (review #1).
    let limits = fx.state.rest.fg().plan_limits.clone().expect("PlanLimits reached the session");
    assert!(limits.readout(0).starts_with("week "), "{limits:?}");
    let answer = fx.last_assistant();
    assert!(answer.starts_with("tool said:"), "{answer}");
    assert!(answer.contains("errors=0"), "{answer}");
    // One child for the whole turn; the tool result went over MCP, not a frame.
    let starts = fx.events("start");
    assert_eq!(starts.len(), 1);
    let argv: Vec<String> = starts[0]["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap().to_string())
        .collect();
    assert!(argv.contains(&"--session-id".to_string()));
    assert!(!argv.iter().any(|a| a == "--bare"));
    assert_eq!(fx.events("frame").len(), 1);
    let first = &fx.events("frame")[0];
    assert!(!first["text"].as_str().unwrap().contains("IMPORTANT (auto message"), "no TOOL_NUDGE");
    // The system prompt file got the head, the frame the volatile/mode context.
    let sys = starts[0]["system_prompt"].as_str().unwrap();
    assert!(sys.starts_with("You are koma"));
    assert!(sys.contains("mcp__koma__"), "the tool-prefix line is in the head");
    assert!(!sys.contains("Current runtime mode"));
    assert!(first["text"].as_str().unwrap().contains("Current mode: NORMAL"));
    let results = fx.events("tool_results");
    assert_eq!(results.len(), 1);
    assert_ne!(results[0]["results"][0]["isError"], true);
    // A finished turn leaves the warm child alive (nothing parked).
    assert_eq!(fx.reg.live_children(), 1);
    // The cursor is persisted, without credentials.
    let state_file = fx.state.rest.fg().session.as_ref().unwrap().path.join("claude-sub.json");
    let saved = std::fs::read_to_string(state_file).unwrap();
    assert!(saved.contains("session_id"));
}

#[test]
fn interrupt_during_a_parked_tool_kills_the_child_and_resumes() {
    let Some(mut fx) = fixture("interrupt") else { return };
    fx.submit(WRITE);
    fx.pump("the approval park", |s| s.rest.fg().awaiting_approval);
    let pid = fx.events("start")[0]["pid"].as_i64().unwrap();
    assert!(alive(pid));
    fx.act(Action::Interrupt);
    assert!(wait_dead(pid), "the parked claude child survived the interrupt");
    assert!(!fx.proj.join("out.txt").exists());

    fx.submit("what now?");
    fx.pump("the next answer", Fx::turn_over);
    assert!(fx.last_assistant().starts_with("hello from fake turn"), "{}", fx.last_assistant());
    // Resumed (no reseed of the transcript), with the cancelled note.
    assert_eq!(fx.events("resumed").len(), 1);
    let frames = fx.events("frame");
    let last = frames.last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(last.contains(CANCELLED_NOTE), "{last}");
    assert!(last.contains("what now?"));
    assert!(!last.contains("koma-prior-conversation"), "{last}");
}

#[test]
fn a_turn_that_ends_with_calls_still_parked_releases_the_child() {
    let Some(mut fx) = fixture("deny") else { return };
    fx.submit(WRITE);
    fx.pump("the approval park", |s| s.rest.fg().awaiting_approval);
    let pid = fx.events("start")[0]["pid"].as_i64().unwrap();
    // koma ends the turn without delivering a result (review #15).
    {
        let _enter = fx.rt.enter();
        crate::app::runtime::stream::deny_all_pending(&mut fx.state, 0, "denied by test");
    }
    assert!(wait_dead(pid), "the child kept waiting on a stale tools/call");
    fx.submit("and now?");
    fx.pump("the next answer", Fx::turn_over);
    assert!(fx.last_assistant().starts_with("hello from fake turn"));
    let frames = fx.events("frame");
    let last = frames.last().unwrap()["text"].as_str().unwrap().to_string();
    // The denial results koma recorded are folded in with the "real outcomes"
    // note, never "cancelled and did not run".
    assert!(last.contains("denied by test"), "{last}");
    assert!(last.contains(crate::service::claude_sub::session::RESUMED_NOTE), "{last}");
    assert!(!last.contains(CANCELLED_NOTE), "{last}");
}

#[test]
fn rewind_reseeds_a_new_claude_conversation() {
    let Some(mut fx) = fixture("rewind") else { return };
    fx.submit("first question");
    fx.pump("answer 1", Fx::turn_over);
    fx.submit("second question");
    fx.pump("answer 2", Fx::turn_over);
    assert_eq!(fx.events("start").len(), 1, "one warm child for both turns");
    let idx = fx
        .state
        .rest
        .fg()
        .session
        .as_ref()
        .unwrap()
        .conversation
        .messages()
        .iter()
        .rposition(|m| m.role == Role::User)
        .unwrap();
    fx.act(Action::RewindToMessage(idx));
    fx.state.rest.fg_mut().clear_composer();
    fx.submit("second question, edited");
    fx.pump("answer 3", Fx::turn_over);
    let starts = fx.events("start");
    assert_eq!(starts.len(), 2, "the rewind respawned the child");
    let arg = |i: usize, flag: &str| {
        let argv = starts[i]["argv"].as_array().unwrap();
        argv.iter()
            .position(|a| a == flag)
            .map(|p| argv[p + 1].as_str().unwrap().to_string())
    };
    let first_sid = arg(0, "--session-id").unwrap();
    let second_sid = arg(1, "--session-id").expect("a NEW conversation, not --resume");
    assert_ne!(first_sid, second_sid);
    let frames = fx.events("frame");
    let last = frames.last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(last.contains("<koma-prior-conversation>"), "{last}");
    assert!(last.contains("first question"));
    assert!(last.contains("second question, edited"));
    assert!(!last.contains("hello from fake turn 2"), "the rewound answer is not replayed");
}

#[test]
fn resend_regenerates_from_a_new_conversation_not_an_empty_continue() {
    let Some(mut fx) = fixture("resend") else { return };
    fx.submit("only question");
    fx.pump("answer 1", Fx::turn_over);
    fx.act(Action::Resend);
    fx.pump("the regenerated answer", Fx::turn_over);
    let starts = fx.events("start");
    assert_eq!(starts.len(), 2, "regenerating starts a new claude conversation");
    let frames = fx.events("frame");
    let last = frames.last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(last.contains("only question"), "{last}");
    assert!(!last.contains("Continue."), "{last}");
    assert!(fx.last_assistant().starts_with("hello from fake turn 1"));
}
