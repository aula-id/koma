//! A sub-agent on "ClaudeAI (Plan)": its own claude child (no session
//! persistence), a tool round through the MCP bridge, and the child closed when
//! the loop ends. Runs against the fake claude; no real claude.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::unbounded_channel;

use super::engine::run_agent_loop;
use super::AgentEvent;
use crate::service::claude_sub::test_support::{fake_log, fake_registry};

fn alive(pid: i64) -> bool {
    // SAFETY: signal 0 only probes.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[test]
fn a_plan_sub_agent_runs_a_tool_round_and_closes_its_child() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("ksa-{:08x}", rand::random::<u32>()));
    let work = dir.join("w");
    std::fs::create_dir_all(&work).unwrap();
    let Some(reg) = fake_registry(&dir.join("r"), runtime.handle().clone()) else {
        return;
    };
    let _route = crate::service::claude_sub::route_scopes_for_test("sub:", reg.clone());
    let resolved = crate::app::resolve::Resolved {
        model_id: "haiku".into(),
        provider_uuid: String::new(),
        endpoint: crate::service::claude_sub::ENDPOINT.into(),
        api_key: String::new(),
        api_type: crate::model::app_config::ApiType::ClaudeSub,
        route: None,
        effort: String::new(),
        account_id: String::new(),
        oauth_uuid: String::new(),
        install_id: String::new(),
        context_window: 0,
    };
    let mut ctx = super::tool_deny_tests::tool_ctx();
    ctx.workspace = work.clone();
    ctx.workspaces = vec![work.clone()];
    let (tx, mut rx) = unbounded_channel();
    let (_inject_tx, inject_rx) = unbounded_channel();
    let (_approval_tx, approval_rx) = unbounded_channel();
    let mut convo = crate::model::conversation::Conversation::new("You are a test agent.");
    convo.push_user("call it [[tool call=pong args={}]]");
    runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(30),
            run_agent_loop(
                Arc::new(crate::service::openrouter::OpenRouterClient::new()),
                resolved,
                crate::model::app_config::AppConfig::default(),
                crate::model::settings::Settings::default(),
                vec!["pong".to_string()],
                Vec::new(),
                ctx,
                convo,
                "call it".into(),
                Some(4),
                tx,
                inject_rx,
                "test".into(),
                7,
                None,
                false,
                crate::model::app_config::SubagentRisky::default(),
                approval_rx,
            ),
        )
        .await
        .expect("sub-agent loop timed out");
    });
    let mut events = Vec::new();
    while let Ok(e) = rx.try_recv() {
        events.push(e);
    }
    let done = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::Done(r) => Some(r.clone()),
            AgentEvent::Error(e) => panic!("sub-agent failed: {e}"),
            _ => None,
        })
        .expect("the sub-agent finished");
    assert!(done.contains("tool said: pong!"), "{done}");
    let log = fake_log(&work);
    let starts: Vec<_> = log.iter().filter(|e| e["event"] == "start").collect();
    assert_eq!(starts.len(), 1, "one child for the whole run");
    let argv = starts[0]["argv"].as_array().unwrap();
    assert!(argv.iter().any(|a| a == "--no-session-persistence"));
    assert!(!argv.iter().any(|a| a == "--session-id" || a == "--resume"));
    // The child was closed at loop end.
    let pid = starts[0]["pid"].as_i64().unwrap();
    let mut dead = false;
    for _ in 0..50 {
        if !alive(pid) {
            dead = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(dead, "the sub-agent's claude child outlived its loop");
    assert_eq!(reg.live_children(), 0);
    reg.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}
