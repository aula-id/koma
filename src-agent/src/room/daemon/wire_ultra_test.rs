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

// ---- /minion over the wire -----------------------------------------------------------------

use crate::room::wire::MinionDraft;

fn red(id: &str) -> MinionDraft {
    MinionDraft { id: id.into(), kind: "red".into(), brief: Some("Only billing.".into()), ..Default::default() }
}

#[tokio::test]
async fn the_minion_frames_page_check_propose_and_save_only_after_a_yes() {
    let tmp = Tmp::new("wire-minion");
    let bench = ultra_bench(&tmp);
    let (mut r, mut w, mut reader, welcome) = bench.attach_hello().await;
    assert!(matches!(&welcome, RoomServer::Hello { features, .. } if features.iter().any(|f| f == "minions")));

    write(&mut w, &RoomClient::ListMinions { offset: 0 }).await;
    let RoomServer::Minions { rows, total, offset, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Minions { .. })).await else { unreachable!() };
    assert_eq!((rows[0].id.as_str(), rows[0].origin.as_str(), offset), ("chief", "preset", 0));
    assert_eq!(rows.len(), total);

    write(&mut w, &RoomClient::MinionDraft { draft: MinionDraft { id: "nope".into(), kind: "red".into(), ..Default::default() } }).await;
    let RoomServer::DraftCheck { ok, errors } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::DraftCheck { .. })).await else { unreachable!() };
    assert!(!ok && errors[0].field == "name");

    write(&mut w, &RoomClient::ProposeMinion { draft: MinionDraft { id: "nope".into(), kind: "red".into(), ..Default::default() } }).await;
    let note = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Notice { .. })).await;
    assert_eq!(note, RoomServer::Notice { text: "Name must be red-<name>.".into() });

    write(&mut w, &RoomClient::ProposeMinion { draft: red("red-x") }).await;
    let RoomServer::Proposal { id, what, draft, base_revision, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Proposal { .. })).await else { unreachable!() };
    assert_eq!((what.as_str(), draft["brief"].as_str()), ("minion", Some("Only billing.")));
    assert!(read_store_file(&tmp, "security", "minions.toml").is_none());
    write(&mut w, &RoomClient::Decide { id: id.clone(), yes: true, base_revision }).await;
    let closed = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::ProposalClosed { .. })).await;
    assert_eq!(closed, RoomServer::ProposalClosed { id, outcome: "saved".into() });
    assert!(read_store_file(&tmp, "security", "minions.toml").unwrap().contains("red-x"));

    write(&mut w, &RoomClient::GetMinion { id: "red-x".into() }).await;
    let got = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Minion { .. } | RoomServer::Notice { .. })).await;
    assert_eq!(got, RoomServer::Minion { id: "red-x".into(), brief: "Only billing.".into(), tools: None, shelf: None });

    // Deleting asks first, too; a locked member is refused.
    write(&mut w, &RoomClient::RemoveMinion { id: "red".into() }).await;
    let note = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Notice { .. })).await;
    assert_eq!(note, RoomServer::Notice { text: "Preset members can't be deleted.".into() });
    write(&mut w, &RoomClient::RemoveMinion { id: "red-x".into() }).await;
    let RoomServer::Proposal { id, base_revision, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Proposal { .. })).await else { unreachable!() };
    write(&mut w, &RoomClient::Decide { id, yes: false, base_revision }).await;
    next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::ProposalClosed { outcome, .. } if outcome == "discarded")).await;
    assert!(read_store_file(&tmp, "security", "minions.toml").unwrap().contains("red-x"), "No keeps it");
    bench.stop();
}

#[tokio::test]
async fn a_secure_room_has_no_minion_panel() {
    let bench = bench();
    let (mut r, mut w, mut reader, _) = bench.attach().await;
    write(&mut w, &RoomClient::ListMinions { offset: 0 }).await;
    let note = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Notice { .. })).await;
    assert!(matches!(note, RoomServer::Notice { text } if text.contains("no /minion")));
    bench.stop();
}

#[tokio::test]
async fn a_chiefs_proposal_reaches_the_client_and_its_answer_reaches_the_chief() {
    let tmp = Tmp::new("wire-chief");
    let book = Arc::new(super::super::models::ModelBook::ultra(&config(), &crate::model::settings::Settings::default(), registry(&tmp, "security", false)).expect("book"));
    let mut bench = bench_with(tmp.path().to_path_buf(), Arc::clone(&book));
    let (mut r, mut w, mut reader, _) = bench.attach().await;
    // What the chief's tool hands the actor, as the actor emits it.
    let proposed = crate::room::ultra::proposer::Proposer::propose_minion(&*book, &serde_json::json!({"id": "red-q", "kind": "red", "brief": "Auth only."})).expect("proposal");
    bench.events.send(RoomEvent::Proposal(proposed.note.clone())).expect("serve alive");
    let RoomServer::Proposal { id, base_revision, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Proposal { .. })).await else { unreachable!() };
    assert_eq!(id, proposed.note.id);
    bench.events.send(RoomEvent::ProposalClosed { id: "old".into(), outcome: "replaced".into() }).expect("serve alive");
    next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::ProposalClosed { outcome, .. } if outcome == "replaced")).await;

    write(&mut w, &RoomClient::Decide { id, yes: true, base_revision }).await;
    assert_eq!(bench.delivered().await, ActorMsg::TellChief("user saved red-q".into()));
    assert!(read_store_file(&tmp, "security", "minions.toml").unwrap().contains("red-q"));
    bench.stop();
}
