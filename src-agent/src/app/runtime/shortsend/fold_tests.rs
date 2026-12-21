use super::*;
use crate::app::harness::regression_test::{fixture, response};
use crate::app::resolve::resolve_role_dispatch;
use crate::app::runtime::shortsend::tokenizer::Kind;
use crate::app::runtime::shortsend::{shape_live, LiveSend, Trim};
use crate::model::{app_config::ModelRole, msglog, settings::Settings};
use crate::service::context_limits;
use std::sync::atomic::{AtomicBool, Ordering};

const WINDOW: u64 = 20_000;
/// Small enough that the trim points sit below the hard limit.
const RESERVE: u64 = 1_000;

struct Archive(PathBuf);
impl Archive {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("drss-fold-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn append(&self, role: Role, content: impl Into<String>) -> ChatMessage {
        let content = content.into();
        msglog::append(&self.0, role, &content, None, None).unwrap();
        ChatMessage::new(role, content)
    }
    /// System, a kickoff, `steps` rounds of about 1k tokens and a follow-up.
    fn history(&self, steps: usize) -> Vec<ChatMessage> {
        let mut history = vec![ChatMessage::new(Role::System, "system")];
        history.push(self.append(Role::User, "Keep the public API unchanged."));
        for i in 0..steps {
            history.push(self.append(Role::Assistant, format!("step-{i} {}", "x".repeat(7600))));
        }
        history.push(self.append(Role::User, "continue"));
        history
    }
    fn fold(&self) -> Option<Fold> {
        Index::load(&self.0).unwrap().fold().unwrap()
    }
}
impl Drop for Archive {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn shaped(history: &[ChatMessage], archive: &Archive, user: &str, trim: Trim) -> Vec<ChatMessage> {
    let limits = context_limits::resolve(
        "test/model",
        "",
        "",
        0,
        &[context_limits::CatalogModel {
            id: "test/model".into(),
            context_length: Some(WINDOW),
            ..Default::default()
        }],
        &[],
    );
    shape_live(
        history.to_vec(),
        &archive.0,
        &Settings {
            max_output_tokens: RESERVE as u32,
            ..Settings::default()
        },
        user,
        &GoalWire::default(),
        &limits,
        LiveSend {
            schemas: 0,
            computer_frames: false,
            trim,
            plan: Some("1. keep the API".into()),
            kind: Kind::O200k,
        },
    )
    .unwrap()
    .history
}

fn outgoing<'a>(history: &'a [ChatMessage], archive: &'a Archive) -> Outgoing<'a> {
    Outgoing {
        history,
        session_dir: &archive.0,
        reserve: RESERVE,
        schemas: 0,
        computer_frames: false,
    }
}

async fn writer(
    reply: serde_json::Value,
) -> (Writer, tokio::task::JoinHandle<Vec<serde_json::Value>>) {
    let (config, requests) = fixture(vec![(response(reply, "stop"), 20)], false).await;
    let main = resolve_role_dispatch(&config, &Settings::default(), ModelRole::Main).unwrap();
    let writer = Writer {
        client: Arc::new(OpenRouterClient::new()),
        main,
        main_window: WINDOW,
        compactor: None,
        native_models: Vec::new(),
        kind: Kind::O200k,
    };
    (writer, requests)
}

fn again(writer: &Writer) -> Writer {
    Writer {
        client: writer.client.clone(),
        main: writer.main.clone(),
        main_window: writer.main_window,
        compactor: None,
        native_models: Vec::new(),
        kind: writer.kind,
    }
}

#[tokio::test]
async fn past_the_swap_point_dispatch_waits_and_the_summary_replaces_old_rounds() {
    let archive = Archive::new();
    let mut history = archive.history(16);
    let visible = history.clone();
    let (writer, requests) = writer(serde_json::json!("SUMMARY: steps done (#2)")).await;
    let waited = AtomicBool::new(false);
    let ready = prepare(
        &FoldLane::default(),
        writer,
        outgoing(&history, &archive),
        || waited.store(true, Ordering::SeqCst),
    )
    .await;
    assert_eq!(ready, Readiness::Ready);
    assert!(waited.load(Ordering::SeqCst));
    let request = requests.await.unwrap().remove(0).to_string();
    assert!(request.contains("[#1 user]"));
    assert!(request.contains("step-0 "));

    let first = shaped(&history, &archive, "continue", Trim::Fit);
    let block = first[1].content.clone();
    assert!(block.contains("SUMMARY: steps done (#2)"));
    assert!(block.contains("1. keep the API"));
    assert!(first.iter().all(|m| !m.content.starts_with("step-0 ")));
    assert!(first.iter().any(|m| m.content.starts_with("step-15 ")));
    assert_eq!(history, visible);

    // A new user message leaves the summary bytes, and so the cached prefix, alone.
    history.push(archive.append(Role::User, "rename it"));
    let next = shaped(&history, &archive, "rename it", Trim::Fit);
    assert_eq!(next[0], first[0]);
    assert_eq!(next[1].content, block);
}

#[tokio::test]
async fn a_failed_fold_is_not_retried_until_the_next_user_turn() {
    let archive = Archive::new();
    let mut history = archive.history(16);
    let (writer, requests) = writer(serde_json::Value::Null).await;
    let lane = FoldLane::default();
    let spare = again(&writer);
    let first = prepare(&lane, writer, outgoing(&history, &archive), || {}).await;
    let Readiness::Failed(reason) = first else {
        panic!("expected a failed fold, got {first:?}");
    };
    assert!(reason.contains("empty summary"), "{reason}");
    assert_eq!(requests.await.unwrap().len(), 1);

    // A tool step of the same turn reuses the failure without calling the model.
    history.push(archive.append(Role::Assistant, "tool step"));
    let waited = AtomicBool::new(false);
    let second = prepare(&lane, again(&spare), outgoing(&history, &archive), || {
        waited.store(true, Ordering::SeqCst)
    })
    .await;
    assert_eq!(second, Readiness::Failed(reason));
    assert!(!waited.load(Ordering::SeqCst));

    // The next user turn tries again (the fixture server is gone by now).
    history.push(archive.append(Role::User, "try again"));
    let waited = AtomicBool::new(false);
    let third = prepare(&lane, spare, outgoing(&history, &archive), || {
        waited.store(true, Ordering::SeqCst)
    })
    .await;
    assert!(matches!(third, Readiness::Failed(_)), "{third:?}");
    assert!(archive.fold().is_none());

    let trimmed = shaped(&history, &archive, "try again", Trim::Fallback);
    assert!(trimmed.len() < history.len());
}

#[test]
fn fit_sends_what_the_band_and_fallback_would_trim() {
    let archive = Archive::new();
    // About 81% of the window: above both trim points, below the hard limit.
    let history = archive.history(16);
    let fit = shaped(&history, &archive, "continue", Trim::Fit);
    assert!(history[1..].iter().all(|m| fit.contains(m)));
    let fallback = shaped(&history, &archive, "continue", Trim::Fallback);
    assert!(!fallback.contains(&history[2]));
}

#[test]
fn a_summary_is_discarded_when_the_history_it_covers_changed() {
    let archive = Archive::new();
    let history = archive.history(16);
    let plan = survey(&history, &archive.0, WINDOW, 0, false, Kind::O200k)
        .unwrap()
        .plan
        .unwrap();
    let fold = Fold {
        through: plan.through,
        summary: "summary".into(),
    };
    let span = plan.span.clone();
    assert!(commit_fold_ok(&archive, &fold, &span));

    // Rewinding only newer rows keeps it.
    msglog::truncate_after(&archive.0, plan.through + 1).unwrap();
    assert_eq!(archive.fold(), Some(fold.clone()));

    // Rewinding into it drops it, and reused row ids do not revive it.
    msglog::truncate_after(&archive.0, plan.through - 1).unwrap();
    assert_eq!(archive.fold(), None);
    for i in 0..6 {
        archive.append(Role::Assistant, format!("replacement {i}"));
    }
    assert!(!commit_fold_ok(&archive, &fold, &span));

    msglog::clear_rolling_summary(&archive.0).unwrap();
    assert!(!commit_fold_ok(&archive, &fold, &span));
    assert_eq!(archive.fold(), None);
}

fn commit_fold_ok(archive: &Archive, fold: &Fold, span: &str) -> bool {
    drss::commit_fold(&archive.0, fold, span).unwrap()
}

#[test]
fn compaction_uncovers_the_whole_conversation() {
    let archive = Archive::new();
    let history = archive.history(16);
    let plan = survey(&history, &archive.0, WINDOW, 0, false, Kind::O200k)
        .unwrap()
        .plan
        .unwrap();
    let fold = Fold {
        through: plan.through,
        summary: "summary".into(),
    };
    assert!(commit_fold_ok(&archive, &fold, &plan.span));
    let _ = shaped(&history, &archive, "continue", Trim::Fit);
    assert_eq!(Index::load(&archive.0).unwrap().boundary, plan.through);

    drss::drop_fold(&archive.0).unwrap();
    assert_eq!(archive.fold(), None);
    assert_eq!(Index::load(&archive.0).unwrap().boundary, 0);
}

#[test]
fn the_next_fold_starts_after_the_previous_one() {
    let archive = Archive::new();
    let mut history = archive.history(16);
    let first = survey(&history, &archive.0, WINDOW, 0, false, Kind::O200k)
        .unwrap()
        .plan
        .unwrap();
    let fold = Fold {
        through: first.through,
        summary: "earlier work".into(),
    };
    assert!(commit_fold_ok(&archive, &fold, &first.span));
    // Right after a fold there is nothing worth folding again.
    let idle = survey(&history, &archive.0, WINDOW, 0, false, Kind::O200k).unwrap();
    assert!(idle.plan.is_none());
    assert!(idle.load < start_at(WINDOW));

    for i in 0..14 {
        history.push(archive.append(Role::Assistant, format!("later-{i} {}", "y".repeat(7600))));
    }
    let second = survey(&history, &archive.0, WINDOW, 0, false, Kind::O200k)
        .unwrap()
        .plan
        .unwrap();
    assert!(second.through > first.through);
    assert!(second
        .messages
        .iter()
        .all(|(id, _)| id.is_none_or(|id| id > first.through)));
    assert!(transcript(&second, u64::MAX, Kind::O200k).starts_with("Previous summary:\nearlier work"));
}

#[test]
fn an_oversized_span_clips_bodies_before_dropping_messages() {
    let plan = Plan {
        through: 2,
        span: String::new(),
        previous: None,
        messages: vec![
            (Some(1), ChatMessage::new(Role::User, "first ".repeat(2000))),
            (
                Some(2),
                ChatMessage::new(Role::Tool, "second ".repeat(2000)),
            ),
        ],
    };
    assert!(!transcript(&plan, u64::MAX, Kind::O200k).contains("chars clipped"));
    let clipped = transcript(&plan, 3_000, Kind::O200k);
    assert!(clipped.contains("chars clipped"));
    assert!(clipped.contains("[#1 user]") && clipped.contains("[#2 tool]"));
    let dropped = transcript(&plan, 500, Kind::O200k);
    assert!(dropped.contains("1 earlier messages omitted"));
    assert!(!dropped.contains("[#1 user]") && dropped.contains("[#2 tool]"));
}

#[test]
fn only_an_account_rejection_on_mains_route_blocks_the_request() {
    assert!(rejected_account("402 Payment Required: no credit"));
    assert!(!rejected_account("500 Internal Server Error"));
    let failure = Failure {
        reason: "401 Unauthorized".into(),
        blocks_main: true,
    };
    assert_eq!(
        Readiness::from(failure),
        Readiness::Blocked("401 Unauthorized".into())
    );
}

#[test]
fn the_swap_point_leaves_reply_room() {
    assert_eq!(start_at(100_000), 70_000);
    assert_eq!(swap_at(100_000, 4_096), 80_000);
    assert_eq!(swap_at(100_000, 20_000), 78_976);
}

#[test]
fn regression_heuristic_fold_at_530k_of_1m_is_gone() {
    // The reported bug: the old 2.5-chars/token heuristic crossed the 70%
    // fold-start gate at ~53% of the provider's real token count. Sized by
    // the exact counter: ~530k real tokens on a 1M window must NOT start a
    // fold; ~800k must.
    let archive = Archive::new();
    let window: u64 = 1_000_000;
    // Build a history to a target exact count with the Qwen counter.
    let mk = |target: u64| -> Vec<ChatMessage> {
        let mut history = vec![ChatMessage::new(Role::System, "system")];
        history.push(archive.append(Role::User, "kickoff"));
        let filler = "alpha beta gamma delta ".repeat(4000); // ~16.8k tokens
        let mut total = 0u64;
        let mut i = 0usize;
        while total < target {
            let msg = archive.append(Role::Assistant, format!("m{i} {filler}"));
            total += super::super::budget::message_tokens_kind(&msg, Kind::Qwen);
            history.push(msg);
            i += 1;
        }
        history.push(archive.append(Role::User, "continue"));
        history
    };
    let h530 = mk(530_000);
    let load530 = survey(&h530, &archive.0, window, 0, false, Kind::Qwen)
        .unwrap()
        .load;
    assert!(
        load530 < start_at(window),
        "530k-real history must not start a fold (load={load530})"
    );
    // Document the old failure mode: the retired heuristic over this same
    // text would have crossed the gate.
    let chars: u64 = h530.iter().map(|m| m.content.len() as u64).sum();
    let heuristic = (chars * 2).div_ceil(5);
    assert!(
        heuristic >= start_at(window),
        "fixture sanity: old heuristic ({heuristic}) crossed the gate"
    );

    let h800 = mk(800_000);
    let s800 = survey(&h800, &archive.0, window, 0, false, Kind::Qwen).unwrap();
    assert!(
        s800.load >= start_at(window),
        "800k-real history must start a fold (load={})",
        s800.load
    );
    assert!(s800.plan.is_some(), "800k history should yield a fold plan");

    // Same 530k fixture under the o200k proxy (documents proxy behavior).
    let load530_o = survey(&h530, &archive.0, window, 0, false, Kind::O200k)
        .unwrap()
        .load;
    assert!(load530_o < start_at(window), "o200k proxy load={load530_o}");
}
