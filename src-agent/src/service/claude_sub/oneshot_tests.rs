//! One-shot path against the fake claude: the Safeguard verdict through
//! `classify_with`, `complete`, and a timeout that kills the child.

use std::time::Duration;

use super::oneshot::{self, OneshotReq};
use super::test_support::{fake_log, fake_registry};
use crate::dto::chat::{ChatMessage, Role};

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("kcs-os-{tag}-{:08x}", rand::random::<u32>()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn alive(pid: i64) -> bool {
    // SAFETY: signal 0 only probes.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classifier_verdict_runs_through_the_fake_with_the_schema() {
    let dir = temp_dir("verdict");
    let Some(reg) = fake_registry(&dir, tokio::runtime::Handle::current()) else {
        return;
    };
    let _route = super::route_scopes_for_test(oneshot::ONESHOT_SCOPE, reg.clone());
    let client = crate::service::openrouter::OpenRouterClient::new();
    let conn = crate::service::openrouter::Conn {
        endpoint: super::ENDPOINT,
        api_key: "",
        api_type: crate::model::app_config::ApiType::ClaudeSub,
        account_id: "",
        oauth_uuid: "",
        install_id: "",
    };
    let messages = vec![
        ChatMessage::new(Role::System, "You judge tool calls."),
        ChatMessage::new(Role::User, "Tool: write out.txt"),
    ];
    let reply = client
        .classify_with(conn, "haiku", "", messages, 2_000)
        .await
        .expect("classifier reply");
    let v: serde_json::Value = serde_json::from_str(&reply.content).unwrap();
    assert_eq!(v["verdict"], "allow");
    let log = fake_log(reg.run_dir());
    let os = log.iter().find(|e| e["event"] == "oneshot").expect("one-shot ran");
    assert_eq!(os["prompt"], "Tool: write out.txt");
    assert_eq!(os["system"], "You judge tool calls.");
    assert!(os["schema"].as_str().unwrap().contains("\"allow\""));
    // The temp system-prompt file is gone.
    let leftovers: Vec<_> = std::fs::read_dir(reg.run_dir())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".md"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    reg.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_timeout_kills_the_one_shot_child() {
    let dir = temp_dir("timeout");
    let Some(reg) = fake_registry(&dir, tokio::runtime::Handle::current()) else {
        return;
    };
    let req = OneshotReq {
        model: "haiku".into(),
        prompt: "[[hang]]".into(),
        ..OneshotReq::default()
    };
    // The internal deadline.
    let err = oneshot::run_on(reg.clone(), req.clone(), Duration::from_secs(2))
        .await
        .expect_err("times out");
    assert!(err.contains("did not answer in time"), "{err}");
    // The caller dropping the future (its own timeout) kills the child too.
    let dropped = tokio::time::timeout(
        Duration::from_secs(2),
        oneshot::run_on(reg.clone(), req, Duration::from_secs(120)),
    )
    .await;
    assert!(dropped.is_err());
    let pids: Vec<i64> = fake_log(reg.run_dir())
        .iter()
        .filter(|e| e["event"] == "oneshot")
        .filter_map(|e| e["pid"].as_i64())
        .collect();
    assert_eq!(pids.len(), 2, "both one-shots started");
    for pid in pids {
        assert!(wait_dead(pid).await, "one-shot child {pid} survived");
    }
    reg.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn render_keeps_one_user_message_verbatim_and_tags_a_transcript() {
    let (sys, prompt) = oneshot::render(&[
        ChatMessage::new(Role::System, "sys"),
        ChatMessage::new(Role::User, "just this"),
    ]);
    assert_eq!((sys.as_str(), prompt.as_str()), ("sys", "just this"));
    let (_, prompt) = oneshot::render(&[
        ChatMessage::new(Role::System, "Summarise."),
        ChatMessage::new(Role::User, "u1"),
        ChatMessage::new(Role::Assistant, "a1"),
    ]);
    assert!(prompt.contains("<user>\nu1\n</user>"));
    assert!(prompt.contains("<assistant>\na1\n</assistant>"));
}
