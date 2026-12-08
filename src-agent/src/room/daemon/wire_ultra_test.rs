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
