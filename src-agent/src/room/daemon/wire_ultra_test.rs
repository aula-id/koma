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

// ---- the wipe on the wire (design §8.12) ----

#[tokio::test]
async fn the_wipe_frames_have_their_wire_shape() {
    assert_eq!(
        serde_json::to_value(RoomClient::WipePreview { next: Some("casual".into()) }).unwrap(),
        serde_json::json!({"wipe_preview": {"next": "casual"}})
    );
    assert_eq!(serde_json::to_value(RoomClient::Wipe { token: "t".into() }).unwrap(), serde_json::json!({"wipe": {"token": "t"}}));
    assert_eq!(serde_json::to_value(RoomClient::SdkChecklist).unwrap(), serde_json::json!("sdk_checklist"));
    let done = RoomServer::WipeDone { token: "t".into() };
    assert_eq!(serde_json::from_value::<RoomServer>(serde_json::to_value(&done).unwrap()).unwrap(), done);
    assert!(!done.is_history());
}

/// A serve loop for an ultra room that has a wiper, over `dir` as the room's session directory.
fn wipe_bench(dir: PathBuf, parent_dir: Option<PathBuf>, preset: &str) -> (Bench, Arc<AtomicBool>) {
    let sock = sock_path();
    let listener = crate::ipc::server::bind(&sock).expect("bind");
    let (events, events_rx) = unbounded_channel();
    let (to_actor, from_clients) = unbounded_channel();
    let status = SessionStatus { session_id: "s".into(), name: "ultra".into(), pwd: String::new(), working: false };
    let down = Arc::new(AtomicBool::new(false));
    let tmp = Tmp::new("wipe-book");
    let book = Arc::new(super::super::models::ModelBook::ultra(&config(), &crate::model::settings::Settings::default(), registry(&tmp, preset, false)).expect("book"));
    std::mem::forget(tmp);
    let wiper = Arc::new(super::super::wipe::Wiper::new(dir.clone(), preset, "room-1", parent_dir, to_actor.clone()));
    let serve = tokio::spawn(super::super::serve::run_ultra(listener, to_actor, events_rx, status, Arc::clone(&down), book, Arc::new(super::super::stage::Staging::new(&dir)), wiper));
    (Bench { sock, dir, events, from_clients, serve }, down)
}

#[tokio::test]
async fn a_wipe_needs_a_fresh_token_then_stops_the_room_removes_the_git_work_and_marks_the_parent() {
    use crate::room::git::{ops, GitEnv, GitKind, GitOp};
    use crate::room::ultra::tests::{git, repo};
    let tmp = Tmp::new("wipe-wire");
    let parent_dir = tmp.path().join("parent");
    let room_dir = tmp.path().join("room");
    std::fs::create_dir_all(&parent_dir).unwrap();
    std::fs::create_dir_all(&room_dir).unwrap();
    // a room with a shelf item and a lane worktree holding uncommitted work
    let db = crate::room::room_db_path(&room_dir);
    crate::room::shelf::Shelf::open(&db).unwrap().call("put", &serde_json::json!({"key": "notes/a", "content": "x", "expected_revision": 0})).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    crate::room::ultra::store::migrate(&conn).unwrap();
    let repo_dir = repo("wipe-wire");
    let env = GitEnv { repo: repo_dir.clone(), room8: "room-1".chars().take(8).collect(), worktrees_dir: tmp.path().join("wt") };
    crate::room::ultra::write_env(&conn, &env).unwrap();
    drop(conn);
    let op = |kind: GitKind, args: serde_json::Value, id: &str| GitOp { op_id: id.into(), kind, args };
    ops::execute(&env, &op(GitKind::CreateBranch, serde_json::json!({"name": env.integration_branch(), "at": "main"}), "o1")).unwrap();
    ops::execute(&env, &op(GitKind::PrepareLane, serde_json::json!({"task": "t1", "worktree": env.lane_worktree_name("alice")}), "o2")).unwrap();
    let wt = env.worktree_path(&env.lane_worktree_name("alice")).unwrap();
    std::fs::write(wt.join("x.txt"), "unmerged\n").unwrap();
    crate::room::ultra::entry::write_mark(&parent_dir, "ultracode", "room-1").unwrap();

    let (mut bench, down) = wipe_bench(room_dir.clone(), Some(parent_dir.clone()), "ultracode");
    let (mut r, mut w, mut reader, _) = bench.attach().await;

    write(&mut w, &RoomClient::WipePreview { next: Some("casual".into()) }).await;
    let RoomServer::WipeSummary { token, shelf_items, empty, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::WipeSummary { .. })).await else { unreachable!() };
    assert!(!token.is_empty() && shelf_items == 1 && !empty);

    // a wrong token wipes nothing and marks nothing
    write(&mut w, &RoomClient::Wipe { token: "bogus".into() }).await;
    let note = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Notice { .. })).await;
    assert!(matches!(&note, RoomServer::Notice { text } if text.starts_with("Could not wipe:") && text.ends_with("Nothing was switched.")), "{note:?}");
    assert!(wt.is_dir() && crate::room::ultra::entry::read_mark(&parent_dir).unwrap().wiping.is_none());
    assert!(!down.load(std::sync::atomic::Ordering::Relaxed));

    // the right token: the actor is told to shut down (the test plays the actor and goes away)
    write(&mut w, &RoomClient::Wipe { token: token.clone() }).await;
    let shutdown = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(ActorMsg::Shutdown) = bench.from_clients.recv().await {
                return;
            }
        }
    })
    .await;
    assert!(shutdown.is_ok(), "the actor was told to shut down");
    drop(std::mem::replace(&mut bench.from_clients, unbounded_channel().1));
    let done = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::WipeDone { .. })).await;
    assert_eq!(done, RoomServer::WipeDone { token: token.clone() });
    assert!(down.load(std::sync::atomic::Ordering::Relaxed), "the room daemon exits after WipeDone");

    let mark = crate::room::ultra::entry::read_mark(&parent_dir).unwrap();
    assert_eq!((mark.wiping.as_deref(), mark.next.as_deref()), (Some("room-1"), Some("casual")));
    assert!(!wt.exists(), "the worktree is gone");
    assert!(!git(&repo_dir, &["for-each-ref", "--format=%(refname)"]).contains("ultra/"), "no ultra ref remains");

    // the token cannot be replayed
    let (mut r2, mut w2, mut reader2, _) = bench.attach().await;
    write(&mut w2, &RoomClient::Wipe { token }).await;
    let note = next_matching(&mut r2, &mut reader2, |f| matches!(f, RoomServer::Notice { .. })).await;
    assert!(matches!(&note, RoomServer::Notice { text } if text.contains("expired")));
    bench.stop();
}

#[tokio::test]
async fn a_secure_room_cannot_be_wiped() {
    let bench = bench();
    let (mut r, mut w, mut reader, _) = bench.attach().await;
    write(&mut w, &RoomClient::WipePreview { next: None }).await;
    let note = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Notice { .. })).await;
    assert_eq!(note, RoomServer::Notice { text: "This room cannot be wiped.".into() });
    bench.stop();
}
