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
    assert_eq!(serde_json::to_value(RoomClient::LandPreview).unwrap(), serde_json::json!("land_preview"));
    assert_eq!(serde_json::to_value(RoomClient::Land { token: "t".into() }).unwrap(), serde_json::json!({"land": {"token": "t"}}));
    let prompt = RoomServer::LandSummary { target: "main".into(), target_is_default: true, new_branch: false, integration_branch: "ultra/a/integration".into(), tasks: 5, commits: 9, adds: 312, dels: 40, files: 14, tested_on: "a81c0e2".into(), token: "t".into() };
    assert_eq!(serde_json::from_value::<RoomServer>(serde_json::to_value(&prompt).unwrap()).unwrap(), prompt);
    assert!(!prompt.is_history());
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
    let env = GitEnv { repo: repo_dir.clone(), room8: "room-1".chars().take(8).collect(), worktrees_dir: tmp.path().join("wt"), slug: String::new() };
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
    let RoomServer::DraftCheck { ok, errors, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::DraftCheck { .. })).await else { unreachable!() };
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
    assert_eq!(got, RoomServer::Minion { id: "red-x".into(), brief: "Only billing.".into(), focus: None, tools: None, shelf: None });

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
async fn a_secure_room_cannot_be_wiped() {
    let bench = bench();
    let (mut r, mut w, mut reader, _) = bench.attach().await;
    write(&mut w, &RoomClient::WipePreview { next: None }).await;
    let note = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Notice { .. })).await;
    assert_eq!(note, RoomServer::Notice { text: "This room cannot be wiped.".into() });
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
    let RoomServer::DraftCheck { ok, errors, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::DraftCheck { .. })).await else { unreachable!() };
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
    // Opening a card only closes a goal's raise in the room; nothing is applied.
    assert_eq!(actor_msgs(&mut bench, 100).await, vec![ActorMsg::DropGoalAsk]);

    // Yes: the file is written and this room is told at once, without waiting for the poll.
    write(&mut w, &RoomClient::ProposeBudget { edits: edit(40.0) }).await;
    let RoomServer::Proposal { id, base_revision, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Proposal { .. })).await else { unreachable!() };
    write(&mut w, &RoomClient::Decide { id: id.clone(), yes: true, base_revision }).await;
    assert_eq!(next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::ProposalClosed { .. })).await, RoomServer::ProposalClosed { id, outcome: "saved".into() });
    assert!(std::fs::read_to_string(tmp.ultra().join("budget.toml")).unwrap().contains("hard_usd = 40.0"));
    let told: Vec<ActorMsg> = actor_msgs(&mut bench, 200).await.into_iter().filter(|m| *m != ActorMsg::DropGoalAsk).collect();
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

#[tokio::test]
async fn proposals_come_up_one_at_a_time_in_order_and_a_decide_is_single_use() {
    let tmp = Tmp::new("wire-one-open");
    let mut bench = ultra_bench(&tmp);
    let (mut r, mut w, mut reader, _) = bench.attach().await;
    let edit = |v: f64| vec![BudgetEdit::All { field: Field::Hard, value: Some(v) }];
    write(&mut w, &RoomClient::ProposeBudget { edits: edit(40.0) }).await;
    let RoomServer::Proposal { id: first, base_revision: first_rev, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Proposal { .. })).await else { unreachable!() };
    // The minion card waits behind the budget card: the user only gets a notice now.
    write(&mut w, &RoomClient::ProposeMinion { draft: red("red-z") }).await;
    let queued = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Proposal { .. } | RoomServer::Notice { .. })).await;
    assert!(matches!(queued, RoomServer::Notice { ref text } if text.starts_with("Queued")), "{queued:?}");
    // Yes on the first: it saves and the second comes up behind it.
    write(&mut w, &RoomClient::Decide { id: first.clone(), yes: true, base_revision: first_rev.clone() }).await;
    assert_eq!(next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::ProposalClosed { .. })).await, RoomServer::ProposalClosed { id: first.clone(), outcome: "saved".into() });
    assert!(tmp.ultra().join("budget.toml").exists());
    // The next card is not written by the answering connection: it goes through the room, so every
    // terminal gets it and a goal's raise closes. The bench plays the actor.
    let promoted = actor_msgs(&mut bench, 100).await.into_iter().find_map(|m| match m {
        ActorMsg::Proposal { note, replaced } => {
            assert!(replaced.is_empty());
            Some(note)
        }
        _ => None,
    });
    bench.events.send(RoomEvent::Proposal(promoted.expect("the next card goes to the actor"))).expect("serve alive");
    let RoomServer::Proposal { id: second, base_revision, what, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Proposal { .. })).await else { unreachable!() };
    assert_eq!(what, "minion");
    // The first card can save nothing twice.
    write(&mut w, &RoomClient::Decide { id: first.clone(), yes: true, base_revision: first_rev }).await;
    assert_eq!(next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::ProposalClosed { .. })).await, RoomServer::ProposalClosed { id: first, outcome: "expired".into() });
    // The live one saves once; a second Decide finds nothing.
    write(&mut w, &RoomClient::Decide { id: second.clone(), yes: true, base_revision: base_revision.clone() }).await;
    assert_eq!(next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::ProposalClosed { .. })).await, RoomServer::ProposalClosed { id: second.clone(), outcome: "saved".into() });
    write(&mut w, &RoomClient::Decide { id: second.clone(), yes: true, base_revision }).await;
    assert_eq!(next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::ProposalClosed { .. })).await, RoomServer::ProposalClosed { id: second, outcome: "expired".into() });
    let _ = actor_msgs(&mut bench, 50).await;
    bench.stop();
}

// ---- the whole room, assembled as the daemon does ------------------------------------------

/// A real in-process room (actor, store, book, serve) of `preset`, plugged the way `run.rs` plugs it.
async fn live_ultra(tmp: &Tmp, preset: &str) -> (Bench, RoomSession, crate::room::ultra::proposer::ProposerSlot) {
    let dir = tmp.path().join(format!("room-{preset}"));
    std::fs::create_dir_all(&dir).unwrap();
    let config = RoomConfig::default();
    let slot = config.proposer.clone();
    let model: Arc<dyn ModelClient> = Arc::new(Scripted { text: "Hello, I am the Chief.".into() });
    let mut session = RoomSession::open_ultra(&dir, preset, store(tmp, preset), route(false), model, Arc::new(NoBuiltins), config).expect("open");
    let book = super::super::models::ModelBook::ultra_with_proposer(&crate::room::ultra::fixtures::config(), &crate::model::settings::Settings::default(), Arc::clone(&session.registry), &slot).expect("book");
    let sock = sock_path();
    let listener = crate::ipc::server::bind(&sock).expect("bind");
    let (dummy_tx, dummy_rx) = unbounded_channel();
    drop(dummy_tx);
    let events = std::mem::replace(&mut session.room.events, dummy_rx);
    let to_actor = session.room.to_actor.clone();
    let status = SessionStatus { session_id: "s".into(), name: "ultra".into(), pwd: String::new(), working: false };
    let stage = Arc::new(super::super::stage::Staging::new(&dir));
    let serve = tokio::spawn(super::super::serve::run(listener, to_actor, events, status, Arc::new(AtomicBool::new(false)), book, stage));
    let (_unused_events, from_clients) = unbounded_channel();
    (Bench { sock, dir, events: unbounded_channel().0, from_clients, serve }, session, slot)
}

#[tokio::test]
async fn a_live_casual_and_security_room_offer_their_commands_and_answer_minion_and_budget() {
    for preset in ["casual", "security"] {
        let tmp = Tmp::new(&format!("live-{preset}"));
        let (bench, session, slot) = live_ultra(&tmp, preset).await;
        assert!(slot.get().is_some(), "the chief is offered the propose tools in {preset}");
        let (mut r, mut w, mut reader, welcome) = bench.attach_hello().await;
        let RoomServer::Hello { kind, commands, preset: hello_preset, .. } = welcome else { panic!("hello") };
        assert_eq!((kind.as_str(), hello_preset.as_str()), ("ultra", preset));
        for want in ["model", "minion", "clear", "status", "budget", "leave"] {
            assert!(commands.iter().any(|c| c == want), "{preset}: {want} in {commands:?}");
        }
        if preset == "casual" {
            for gone in ["target", "checklist"] {
                assert!(!commands.iter().any(|c| c == gone), "casual has no {gone}: {commands:?}");
            }
        } else {
            for want in ["shelf", "trajectory", "report"] {
                assert!(commands.iter().any(|c| c == want), "{preset}: {want} in {commands:?}");
            }
        }

        write(&mut w, &RoomClient::ListMinions { offset: 0 }).await;
        let RoomServer::Minions { total, .. } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Minions { .. } | RoomServer::Notice { .. })).await else {
            panic!("{preset}: /minion was refused")
        };
        assert!(total >= 1);
        write(&mut w, &RoomClient::GetBudget).await;
        let got = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Budget(_) | RoomServer::Notice { .. })).await;
        assert!(matches!(got, RoomServer::Budget(_)), "{preset}: /budget was refused: {got:?}");
        write(&mut w, &RoomClient::ProposeBudget { edits: vec![BudgetEdit::All { field: Field::Hard, value: Some(40.0) }] }).await;
        let got = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Proposal { .. } | RoomServer::Notice { .. })).await;
        assert!(matches!(got, RoomServer::Proposal { ref what, .. } if what == "budget"), "{preset}: {got:?}");
        bench.stop();
        let _ = session.room.to_actor.send(ActorMsg::Shutdown);
    }
}

#[tokio::test]
async fn a_live_secure_room_still_refuses_minion_and_budget() {
    let dir = bench_dir();
    let config = RoomConfig::default();
    let slot = config.proposer.clone();
    let mut session = RoomSession::open(&dir, Arc::new(Scripted { text: "Hello, I am the Chief.".into() }), Arc::new(NoBuiltins), config).expect("open");
    assert!(slot.get().is_none(), "a secure chief has no propose tools");
    let book = super::super::models::test_book(&dir);
    let sock = sock_path();
    let listener = crate::ipc::server::bind(&sock).expect("bind");
    let (dummy_tx, dummy_rx) = unbounded_channel();
    drop(dummy_tx);
    let events = std::mem::replace(&mut session.room.events, dummy_rx);
    let status = SessionStatus { session_id: "s".into(), name: "secure".into(), pwd: String::new(), working: false };
    let serve = tokio::spawn(super::super::serve::run(listener, session.room.to_actor.clone(), events, status, Arc::new(AtomicBool::new(false)), book, Arc::new(super::super::stage::Staging::new(&dir))));
    let (_t, from_clients) = unbounded_channel();
    let bench = Bench { sock, dir: dir.clone(), events: unbounded_channel().0, from_clients, serve };
    let (mut r, mut w, mut reader, welcome) = bench.attach_hello().await;
    let RoomServer::Hello { kind, commands, .. } = welcome else { panic!("hello") };
    assert_eq!(kind, "secure");
    assert!(!commands.iter().any(|c| c == "minion" || c == "budget"), "{commands:?}");
    let refused = |f: &RoomServer| matches!(f, RoomServer::Notice { .. } | RoomServer::DraftCheck { ok: false, .. });
    for frame in [
        RoomClient::ListMinions { offset: 0 },
        RoomClient::GetBudget,
        RoomClient::GoalBudget { delta: 5.0 },
        RoomClient::ProposeBudget { edits: vec![BudgetEdit::All { field: Field::Hard, value: Some(40.0) }] },
        RoomClient::ProposeMinion { draft: red("red-x") },
        RoomClient::MinionDraft { draft: red("red-x") },
        RoomClient::RemoveMinion { id: "red-x".into() },
    ] {
        write(&mut w, &frame).await;
        let got = next_matching(&mut r, &mut reader, |f| refused(f) || matches!(f, RoomServer::Minions { .. } | RoomServer::Budget(_) | RoomServer::Proposal { .. })).await;
        assert!(refused(&got), "{frame:?} was answered with {got:?}");
    }
    bench.stop();
    let _ = session.room.to_actor.send(ActorMsg::Shutdown);
}

#[test]
fn a_status_frame_carries_busy_lanes_and_at_most_48_rows_with_the_idle_rest_counted() {
    use crate::room::actor::LaneInfo;
    let lane = |n: usize, phase: &str| LaneInfo { avatar: format!("coder-{n}"), phase: phase.into(), ..Default::default() };
    let mut lanes: Vec<LaneInfo> = (0..200).map(|n| lane(n, "idle")).collect();
    lanes[150].phase = "running".into();
    lanes[199].waiting = "live lanes 5/5".into();
    let (kept, more) = crate::room::wire::window_lanes(lanes.clone(), None);
    assert_eq!((kept.len(), more), (48, 152));
    assert!(kept.iter().any(|l| l.avatar == "coder-150") && kept.iter().any(|l| l.avatar == "coder-199"));
    // A lane that holds a task is kept even when it is idle.
    let swarm = crate::room::ultra::swarm::SwarmStatus {
        tasks: vec![crate::room::ultra::swarm::SwarmTask { id: "t1".into(), phase: "review".into(), owner: "coder-120".into(), ..Default::default() }],
        ..Default::default()
    };
    let (kept, _) = crate::room::wire::window_lanes(lanes, Some(&swarm));
    assert!(kept.iter().any(|l| l.avatar == "coder-120"));
    // Few lanes: all of them, nothing counted.
    let (kept, more) = crate::room::wire::window_lanes((0..5).map(|n| lane(n, "idle")).collect(), None);
    assert_eq!((kept.len(), more), (5, 0));
}

#[test]
fn the_goal_frames_round_trip_with_their_wire_shape() {
    use crate::room::ultra::goal::{GoalPreview, GoalRepoRow};
    for frame in [
        RoomClient::GoalDraft { branch: "feat/x".into(), scope: vec!["a".into(), "rpx/b".into()] },
        RoomClient::SetGoal { token: "g1".into(), confirm_default_branch: true },
        RoomClient::GoalDecline { token: "g1".into() },
        RoomClient::GitInit { token: "g2".into(), yes: false },
    ] {
        let back: RoomClient = serde_json::from_value(serde_json::to_value(&frame).unwrap()).unwrap();
        assert_eq!(back, frame);
    }
    // `confirm_default_branch` may be left out.
    let bare: RoomClient = serde_json::from_value(serde_json::json!({"set_goal": {"token": "g1"}})).unwrap();
    assert_eq!(bare, RoomClient::SetGoal { token: "g1".into(), confirm_default_branch: false });
    assert_eq!(serde_json::to_value(RoomClient::GoalDecline { token: "t".into() }).unwrap(), serde_json::json!({"goal_decline": {"token": "t"}}));

    let preview = GoalPreview {
        token: "g1".into(),
        branch: "feat/x".into(),
        reason: "r".into(),
        by_chief: true,
        rows: vec![GoalRepoRow { repo: "a".into(), short: "a".into(), from: "main".into(), base12: "abc".into(), ok: true, ..Default::default() }],
        available: vec![("a".into(), "a".into())],
        ..Default::default()
    };
    let proposal = RoomServer::from_event(RoomEvent::GoalProposal(Box::new(preview.clone())));
    assert_eq!(proposal, RoomServer::GoalProposal(preview));
    let json = serde_json::to_value(&proposal).unwrap();
    assert_eq!(json["goal_proposal"]["rows"][0]["short"], "a");
    assert_eq!(json["goal_proposal"]["needs_default_confirm"], false);
    let back: RoomServer = serde_json::from_value(json).unwrap();
    assert_eq!(back, proposal);
    let closed = RoomServer::from_event(RoomEvent::GoalProposalClosed { token: "g1".into(), outcome: "set".into() });
    assert_eq!(serde_json::to_value(&closed).unwrap(), serde_json::json!({"goal_closed": {"token": "g1", "outcome": "set"}}));
    let init = RoomServer::from_event(RoomEvent::GitInitProposal { token: "g2".into(), dir: "app".into(), path: "/w/app".into(), reason: "r".into() });
    let back: RoomServer = serde_json::from_value(serde_json::to_value(&init).unwrap()).unwrap();
    assert_eq!(back, init);
}

#[tokio::test]
async fn the_goal_frames_reach_the_actor_as_user_messages() {
    let tmp = Tmp::new("wire-goal");
    let mut bench = ultra_bench(&tmp);
    let (_r, mut w, _reader, _) = bench.attach().await;
    write(&mut w, &RoomClient::GoalDraft { branch: "feat/x".into(), scope: vec!["a".into()] }).await;
    write(&mut w, &RoomClient::SetGoal { token: "g1".into(), confirm_default_branch: true }).await;
    write(&mut w, &RoomClient::GoalDecline { token: "g1".into() }).await;
    write(&mut w, &RoomClient::GitInit { token: "g2".into(), yes: true }).await;
    let told = actor_msgs(&mut bench, 300).await;
    assert_eq!(
        told,
        vec![
            ActorMsg::GoalDraft { branch: "feat/x".into(), scope: vec!["a".into()] },
            ActorMsg::SetGoal { token: "g1".into(), confirm_default_branch: true },
            ActorMsg::GoalDecline { token: "g1".into() },
            ActorMsg::GitInit { token: "g2".into(), yes: true },
        ]
    );
    bench.stop();
}

fn keyed_config() -> crate::model::app_config::AppConfig {
    let mut config = config();
    config.providers[0].api_key = "sk-test".into();
    config
}

#[tokio::test]
async fn a_lane_that_would_fall_back_is_shown_held_and_a_keep_clears_it() {
    let tmp = Tmp::new("wire-fallback");
    write_store_file(&tmp, "security", "models.toml", "schema = 1\n[avatar.red.work]\nprovider = \"gone\"\nmodel = \"m1\"\n");
    let book = Arc::new(super::super::models::ModelBook::ultra(&keyed_config(), &crate::model::settings::Settings::default(), registry(&tmp, "security", false)).expect("book"));
    let gate = super::super::fallback::FallbackGate::for_test(
        crate::model::settings::Settings::default(),
        keyed_config,
        Duration::from_millis(20),
        Duration::from_secs(60),
    );
    book.set_fallback(gate);
    let bench = bench_with(tmp.path().to_path_buf(), book);
    let (mut r, mut w, mut reader, welcome) = bench.attach_hello().await;
    let RoomServer::Hello { features, .. } = welcome else { panic!("hello") };
    assert!(features.iter().any(|f| f == "fallback"));
    let RoomServer::Fallback { lanes } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Fallback { .. })).await else { unreachable!() };
    assert_eq!(lanes.len(), 1);
    assert_eq!((lanes[0].avatar.as_str(), lanes[0].lane.as_str(), lanes[0].reason.as_str(), lanes[0].now.as_str()), ("red", "work", "provider_removed", "koma/apple"));
    // Ask later changes nothing; a keep answers it for this room.
    write(&mut w, &RoomClient::FallbackAck { keep: false, lanes: Vec::new() }).await;
    write(&mut w, &RoomClient::FallbackReady).await;
    write(&mut w, &RoomClient::FallbackAck { keep: true, lanes: lanes.iter().map(|l| crate::room::wire::FallbackLaneRef { avatar: l.avatar.clone(), lane: l.lane.clone() }).collect() }).await;
    let cleared = loop {
        let RoomServer::Fallback { lanes } = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Fallback { .. })).await else { unreachable!() };
        if lanes.is_empty() {
            break lanes;
        }
    };
    assert!(cleared.is_empty());
    bench.stop();
}

#[test]
fn the_claudeai_credit_login_stays_unavailable_for_every_lane() {
    let tmp = Tmp::new("wire-credit");
    let mut config = config();
    config.oauth_conns.push(crate::model::app_config::OAuthConn {
        uuid: "c1".into(),
        name: "ClaudeAI (Credit)".into(),
        provider: crate::model::app_config::OAuthProvider::ClaudeAI,
        ..Default::default()
    });
    config.models.push(serde_json::from_value(serde_json::json!({"uuid": "mc", "name": "CreditM", "model_id": "c-1", "provider_uuid": "c1"})).unwrap());
    let route = Arc::new(crate::room::ultra::layer::RouteInfo::from_config(&config, &crate::model::settings::Settings::default(), false));
    let handle = Arc::new(
        crate::room::registry::RegistryHandle::for_user_layer("security", crate::room::ultra::layer::UserSource::new(store(&tmp, "security"), route)).expect("registry"),
    );
    let book = super::super::models::ModelBook::ultra(&config, &crate::model::settings::Settings::default(), handle).expect("book");
    let credit = book.choices().into_iter().find(|c| c.name == "CreditM").expect("row");
    assert!(!credit.available);
    assert_eq!(credit.reason.as_deref(), Some(PLAN_REFUSAL));
}
