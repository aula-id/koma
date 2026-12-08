//! Propose and Decide on the wire (design §12.2): an ultra room saves a model only after a yes,
//! and the secure room keeps `SetModel` and its immediate `/model` exactly as before.

use super::*;
use crate::room::ultra::fixtures::*;
use crate::room::ultra::PLAN_REFUSAL;

fn ultra_bench(tmp: &Tmp) -> Bench {
    let book = Arc::new(super::super::models::ModelBook::ultra(&config(), &crate::model::settings::Settings::default(), registry(tmp, "security", false)).expect("book"));
    bench_with(tmp.path().to_path_buf(), book)
}

async fn proposal(
    r: &mut crate::ipc::IpcReadHalf,
    reader: &mut FrameReader,
    w: &mut crate::ipc::IpcWriteHalf,
    avatar: &str,
    choice: &str,
) -> (String, String) {
    write(w, &RoomClient::ProposeModel { avatar: avatar.into(), lane: "work".into(), choice: choice.into() }).await;
    let RoomServer::Proposal { id, base_revision, title, .. } = next_matching(r, reader, |f| matches!(f, RoomServer::Proposal { .. } | RoomServer::Notice { .. })).await else {
        panic!("no proposal")
    };
    assert!(title.starts_with("Save ") && title.ends_with(" for every project?"), "{title}");
    (id, base_revision)
}

#[tokio::test]
async fn an_ultra_hello_says_ultra_and_a_plan_row_is_disabled_in_the_list() {
    let tmp = Tmp::new("wire-hello");
    let bench = ultra_bench(&tmp);
    let (mut r, mut w, mut reader, welcome) = bench.attach_hello().await;
    let RoomServer::Hello { kind, features, template_revision, .. } = welcome else { panic!("hello") };
    assert_eq!(kind, "ultra");
    assert_eq!(template_revision, None);
    for flag in ["sdk_user", "sdk_reload", "presets", "proposals"] {
        assert!(features.iter().any(|f| f == flag), "{flag} in {features:?}");
    }
    write(&mut w, &RoomClient::Models).await;
    let RoomServer::Models { choices, lanes } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Models { .. })).await else { unreachable!() };
    assert_eq!(choices.iter().filter(|c| !c.available).map(|c| c.name.as_str()).collect::<Vec<_>>(), ["PlanM"]);
    assert_eq!(choices.iter().find(|c| c.name == "PlanM").and_then(|c| c.reason.as_deref()), Some(PLAN_REFUSAL));
    assert_eq!(lanes[0].avatar, "chief");
    bench.stop();
}

#[tokio::test]
async fn a_no_leaves_the_store_alone_and_a_yes_saves_and_lists_the_new_model() {
    let tmp = Tmp::new("wire-decide");
    let bench = ultra_bench(&tmp);
    let (mut r, mut w, mut reader, _) = bench.attach().await;

    let (id, rev) = proposal(&mut r, &mut reader, &mut w, "red", "m2").await;
    write(&mut w, &RoomClient::Decide { id: id.clone(), yes: false, base_revision: rev }).await;
    let closed = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::ProposalClosed { .. })).await;
    assert_eq!(closed, RoomServer::ProposalClosed { id, outcome: "discarded".into() });
    assert!(read_store_file(&tmp, "security", "models.toml").is_none());

    let (id, rev) = proposal(&mut r, &mut reader, &mut w, "red", "m2").await;
    write(&mut w, &RoomClient::Decide { id: id.clone(), yes: true, base_revision: rev.clone() }).await;
    let closed = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::ProposalClosed { .. })).await;
    assert_eq!(closed, RoomServer::ProposalClosed { id: id.clone(), outcome: "saved".into() });
    let RoomServer::Models { lanes, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Models { .. })).await else { unreachable!() };
    assert_eq!(lanes.iter().find(|l| l.avatar == "red" && l.lane == "work").unwrap().model, "Strong");
    assert!(read_store_file(&tmp, "security", "models.toml").unwrap().contains("model = \"m2\""));

    // The same answer again writes nothing and says the proposal is gone.
    write(&mut w, &RoomClient::Decide { id: id.clone(), yes: true, base_revision: rev }).await;
    let closed = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::ProposalClosed { .. })).await;
    assert_eq!(closed, RoomServer::ProposalClosed { id, outcome: "expired".into() });
    bench.stop();
}

#[tokio::test]
async fn a_plan_choice_and_a_direct_set_model_are_refused_in_an_ultra_room() {
    let tmp = Tmp::new("wire-refuse");
    let bench = ultra_bench(&tmp);
    let (mut r, mut w, mut reader, _) = bench.attach().await;
    write(&mut w, &RoomClient::ProposeModel { avatar: "red".into(), lane: "work".into(), choice: "m9".into() }).await;
    let note = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Notice { .. })).await;
    assert_eq!(note, RoomServer::Notice { text: PLAN_REFUSAL.into() });
    write(&mut w, &RoomClient::SetModel { avatar: "red".into(), lane: "work".into(), model: "m1".into() }).await;
    let note = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Notice { .. })).await;
    assert!(matches!(note, RoomServer::Notice { text } if text.contains("yes or no")));
    assert!(read_store_file(&tmp, "security", "models.toml").is_none());
    bench.stop();
}

#[tokio::test]
async fn a_secure_room_keeps_set_model_and_answers_propose_with_a_notice() {
    let bench = bench();
    let (mut r, mut w, mut reader, welcome) = bench.attach_hello().await;
    assert!(matches!(&welcome, RoomServer::Hello { kind, features, .. } if kind == "secure" && !features.iter().any(|f| f == "proposals")));
    write(&mut w, &RoomClient::ProposeModel { avatar: "red".into(), lane: "work".into(), choice: "m1".into() }).await;
    let note = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Notice { .. })).await;
    assert!(matches!(note, RoomServer::Notice { text } if text.contains("right away")));
    write(&mut w, &RoomClient::SetModel { avatar: "red".into(), lane: "work".into(), model: "m2".into() }).await;
    loop {
        if let RoomServer::Models { lanes, .. } = next(&mut r, &mut reader).await {
            if lanes.iter().any(|l| l.avatar == "red" && l.lane == "work" && l.model == "Strong") {
                break;
            }
        }
    }
    bench.stop();
}

#[test]
fn the_new_frames_have_their_wire_shape_and_a_secure_choice_is_unchanged() {
    assert_eq!(
        serde_json::to_value(RoomClient::ProposeModel { avatar: "chief".into(), lane: "chat".into(), choice: "m1".into() }).unwrap(),
        serde_json::json!({"propose_model": {"avatar": "chief", "lane": "chat", "choice": "m1"}})
    );
    assert_eq!(
        serde_json::to_value(RoomClient::Decide { id: "p1".into(), yes: true, base_revision: "ab".into() }).unwrap(),
        serde_json::json!({"decide": {"id": "p1", "yes": true, "base_revision": "ab"}})
    );
    let frame = RoomServer::Proposal {
        id: "p1".into(),
        what: "model".into(),
        title: "t".into(),
        body: "b".into(),
        draft: serde_json::json!({"a": 1}),
        warnings: vec!["w".into()],
        base_revision: "ab".into(),
    };
    assert_eq!(serde_json::from_value::<RoomServer>(serde_json::to_value(&frame).unwrap()).unwrap(), frame);
    assert!(!frame.is_history());
    let closed = RoomServer::ProposalClosed { id: "p1".into(), outcome: "saved".into() };
    assert_eq!(serde_json::to_value(&closed).unwrap(), serde_json::json!({"proposal_closed": {"id": "p1", "outcome": "saved"}}));

    // A usable choice serialises as it always did; an older daemon's choice parses as available.
    let usable = crate::room::wire::ModelChoice { id: "m1".into(), name: "Fast".into(), model_id: "f".into(), provider: "acme".into(), available: true, reason: None };
    assert_eq!(serde_json::to_value(&usable).unwrap(), serde_json::json!({"id": "m1", "name": "Fast", "model_id": "f", "provider": "acme"}));
    assert_eq!(serde_json::from_value::<crate::room::wire::ModelChoice>(serde_json::json!({"id": "m1", "name": "Fast", "model_id": "f", "provider": "acme"})).unwrap(), usable);
}

// ---- /budget on the wire ----

use crate::room::actor::{ActorMsg, BudgetView};
use crate::room::ultra::budget::{BudgetEdit, Field};

async fn actor_msgs(bench: &mut Bench, wait_ms: u64) -> Vec<ActorMsg> {
    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
    let mut out = Vec::new();
    while let Ok(m) = bench.from_clients.try_recv() {
        if m != ActorMsg::Resync {
            out.push(m);
        }
    }
    out
}

#[tokio::test]
async fn an_ultra_hello_carries_the_budget_flag_the_preset_commands_and_the_lineup() {
    let tmp = Tmp::new("wire-budget-hello");
    let bench = ultra_bench(&tmp);
    let (_r, _w, _reader, welcome) = bench.attach_hello().await;
    let RoomServer::Hello { kind, features, commands, lineup, layout, preset, .. } = welcome else { panic!("hello") };
    assert_eq!(kind, "ultra");
    assert!(features.iter().any(|f| f == "budget"), "{features:?}");
    assert_eq!((preset.as_str(), layout.as_str()), ("security", "security"));
    assert!(commands.iter().any(|c| c == "budget"), "{commands:?}");
    assert_eq!(lineup.first().map(|m| m.avatar.as_str()), Some("chief"));
    bench.stop();
}

#[tokio::test]
async fn the_panel_asks_the_actor_and_a_secure_room_has_no_budget() {
    let tmp = Tmp::new("wire-budget-get");
    let mut bench = ultra_bench(&tmp);
    let (mut r, mut w, mut reader, _) = bench.attach().await;
    write(&mut w, &RoomClient::GetBudget).await;
    write(&mut w, &RoomClient::GoalBudget { delta: 5.0 }).await;
    // This goal's raise is answered by the room itself, never by the store.
    write(&mut w, &RoomClient::Decide { id: "gb-1".into(), yes: false, base_revision: "x".into() }).await;
    assert_eq!(
        actor_msgs(&mut bench, 200).await,
        vec![ActorMsg::GetBudget, ActorMsg::GoalBudget { delta: 5.0 }, ActorMsg::DecideGoal { id: "gb-1".into(), yes: false, base_revision: "x".into() }]
    );
    bench.stop();

    let mut secure = bench_secure();
    let (mut r2, mut w2, mut reader2, _) = secure.attach().await;
    write(&mut w2, &RoomClient::GetBudget).await;
    let note = next_matching(&mut r2, &mut reader2, |f| matches!(f, RoomServer::Notice { .. })).await;
    assert_eq!(note, RoomServer::Notice { text: "This room has no /budget.".into() });
    write(&mut w2, &RoomClient::GoalBudget { delta: 5.0 }).await;
    let _ = next_matching(&mut r2, &mut reader2, |f| matches!(f, RoomServer::Notice { .. })).await;
    assert!(actor_msgs(&mut secure, 150).await.is_empty(), "the secure room's actor is never asked");
    let _ = (&mut r, &mut reader);
    secure.stop();
}

fn bench_secure() -> Bench {
    bench()
}

#[tokio::test]
async fn a_draft_is_checked_and_a_save_needs_its_yes_before_the_room_takes_it_in() {
    let tmp = Tmp::new("wire-budget-save");
    let mut bench = ultra_bench(&tmp);
    let (mut r, mut w, mut reader, _) = bench.attach().await;
    let edit = |v: f64| vec![BudgetEdit::All { field: Field::Hard, value: Some(v) }];

    write(&mut w, &RoomClient::BudgetDraft { edits: vec![BudgetEdit::Live { value: Some(17) }] }).await;
    let RoomServer::DraftCheck { ok, errors } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::DraftCheck { .. })).await else { unreachable!() };
    assert!(!ok && errors[0].text.starts_with("16 is the most lanes"), "{errors:?}");
    write(&mut w, &RoomClient::BudgetDraft { edits: edit(40.0) }).await;
    assert!(matches!(next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::DraftCheck { .. })).await, RoomServer::DraftCheck { ok: true, .. }));

    // No, and the actor hears nothing about a budget.
    write(&mut w, &RoomClient::ProposeBudget { edits: edit(40.0) }).await;
    let RoomServer::Proposal { id, what, base_revision, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Proposal { .. })).await else { unreachable!() };
    assert_eq!(what, "budget");
    write(&mut w, &RoomClient::Decide { id: id.clone(), yes: false, base_revision }).await;
    assert_eq!(next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::ProposalClosed { .. })).await, RoomServer::ProposalClosed { id, outcome: "discarded".into() });
    assert!(!tmp.ultra().join("budget.toml").exists());
    assert!(actor_msgs(&mut bench, 100).await.is_empty());

    // Yes: the file is written and this room is told at once, without waiting for the poll.
    write(&mut w, &RoomClient::ProposeBudget { edits: edit(40.0) }).await;
    let RoomServer::Proposal { id, base_revision, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Proposal { .. })).await else { unreachable!() };
    write(&mut w, &RoomClient::Decide { id: id.clone(), yes: true, base_revision }).await;
    assert_eq!(next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::ProposalClosed { .. })).await, RoomServer::ProposalClosed { id, outcome: "saved".into() });
    assert!(std::fs::read_to_string(tmp.ultra().join("budget.toml")).unwrap().contains("hard_usd = 40.0"));
    let told = actor_msgs(&mut bench, 200).await;
    assert!(matches!(told.as_slice(), [ActorMsg::ApplyBudget(applied)] if applied.file.all.hard == Some(40.0)), "{told:?}");
    bench.stop();
}

#[test]
fn the_budget_frames_have_their_wire_shape() {
    assert_eq!(
        serde_json::to_value(RoomClient::BudgetDraft { edits: vec![BudgetEdit::Lane { avatar: "coder-alice".into(), field: Field::Hard, value: Some(2.0) }, BudgetEdit::Live { value: None }] }).unwrap(),
        serde_json::json!({"budget_draft": {"edits": [{"kind": "lane", "avatar": "coder-alice", "field": "hard", "value": 2.0}, {"kind": "live", "value": null}]}})
    );
    assert_eq!(serde_json::to_value(RoomClient::GetBudget).unwrap(), serde_json::json!("get_budget"));
    assert_eq!(serde_json::to_value(RoomClient::GoalBudget { delta: 5.0 }).unwrap(), serde_json::json!({"goal_budget": {"delta": 5.0}}));
    let view = RoomServer::Budget(BudgetView { preset: "ultracode".into(), revision: "ab".into(), ..Default::default() });
    let back: RoomServer = serde_json::from_value(serde_json::to_value(&view).unwrap()).unwrap();
    assert_eq!(back, view);
    assert!(!view.is_history());
    // A quiet status keeps today's shape; one with spend adds `spend`.
    let quiet = RoomServer::from_event(RoomEvent::Status(Default::default()));
    assert!(serde_json::to_value(&quiet).unwrap()["status"].get("spend").is_none());
    let mut loud = crate::room::actor::StatusSnapshot::default();
    loud.spend.total.usd = 3.12;
    loud.spend.hard = Some(40.0);
    let value = serde_json::to_value(RoomServer::from_event(RoomEvent::Status(loud))).unwrap();
    assert_eq!(value["status"]["spend"]["hard"], 40.0);
    // The goal's raise rides the proposal frames.
    let ask = RoomServer::from_event(RoomEvent::GoalAsk { id: "gb-1".into(), title: "Raise this goal's limit to $45.00?".into(), body: "b".into(), base_revision: "r".into() });
    assert!(matches!(&ask, RoomServer::Proposal { what, .. } if what == "goal_budget"));
    assert_eq!(RoomServer::from_event(RoomEvent::GoalClosed { id: "gb-1".into(), outcome: "saved".into() }), RoomServer::ProposalClosed { id: "gb-1".into(), outcome: "saved".into() });
}
