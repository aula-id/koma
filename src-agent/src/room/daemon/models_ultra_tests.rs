//! The ultra-room versions of the `/model` tests: the same lane rules, but a choice is saved
//! to the global store after a yes, and the session overlay is never involved.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;

use super::*;
use crate::room::actor::{ActorMsg, NoBuiltins, RoomConfig};
use crate::room::lane::{ModelClient, ModelReply, ModelRequest};
use crate::room::ultra::fixtures::*;
use crate::room::ultra::layer::{retire_session_overlay, RouteInfo};
use crate::room::ultra::preset_store::PresetStore;
use crate::room::ultra::PLAN_REFUSAL;
use super::ultra_impl::PROPOSAL_TTL;
use crate::room::wire::RoomServer;

fn book(tmp: &Tmp, preset: &str) -> Arc<ModelBook> {
    book_with(tmp, preset, false)
}

fn book_with(tmp: &Tmp, preset: &str, main_is_plan: bool) -> Arc<ModelBook> {
    Arc::new(ModelBook::ultra(&config(), &Settings::default(), registry(tmp, preset, main_is_plan)).expect("ultra book"))
}

fn model_of(book: &ModelBook, avatar: &str, lane: &str) -> String {
    book.lanes().into_iter().find(|r| r.avatar == avatar && r.lane == lane).expect("row").model
}

/// Propose, then answer. Returns what `decide` sent back.
fn save(book: &ModelBook, avatar: &str, lane: &str, choice: &str) -> Vec<RoomServer> {
    let RoomServer::Proposal { id, base_revision, .. } = book.propose_model(avatar, lane, choice).expect("proposal") else { unreachable!() };
    book.decide(&id, true, &base_revision)
}

fn outcome(frames: &[RoomServer]) -> String {
    frames.iter().find_map(|f| if let RoomServer::ProposalClosed { outcome, .. } = f { Some(outcome.clone()) } else { None }).expect("closed")
}

#[test]
fn registered_models_are_the_only_choices_and_plan_rows_are_disabled_with_the_reason() {
    let book = book(&Tmp::new("choices"), "security");
    let by_name: HashMap<_, _> = book.choices().into_iter().map(|c| (c.name.clone(), c)).collect();
    assert_eq!(by_name.len(), 3);
    assert!(by_name["Fast"].available && by_name["Fast"].reason.is_none());
    assert!(!by_name["PlanM"].available);
    assert_eq!(by_name["PlanM"].reason.as_deref(), Some(PLAN_REFUSAL));
    assert!(book.is_ultra());
}

#[test]
fn a_lineup_lists_in_the_presets_order_and_the_clerk_has_only_work() {
    let rows = book(&Tmp::new("rows"), "security").lanes();
    assert_eq!(rows[0].avatar, "chief", "the manifest order, not alphabetical");
    assert!(rows.iter().any(|r| r.avatar == "red" && r.lane == "chat") && rows.iter().any(|r| r.avatar == "red" && r.lane == "work"));
    assert!(!rows.iter().any(|r| r.avatar == "clerk" && r.lane == "chat"));
    assert!(!rows.iter().any(|r| r.avatar == "chief" && r.lane == "work"));
    assert!(rows.iter().all(|r| r.model == "session default"));
}

#[test]
fn a_proposal_writes_nothing_until_yes_and_no_leaves_the_file_byte_identical() {
    let tmp = Tmp::new("no-default");
    let book = book(&tmp, "security");
    let frame = book.propose_model("red", "work", "m2").expect("proposal");
    let RoomServer::Proposal { id, what, title, body, draft, base_revision, warnings } = frame else { panic!("not a proposal") };
    assert_eq!(what, "model");
    assert_eq!(title, "Save Strong for Lab Red (work) for every project?");
    assert!(body.contains("Every Security room"), "{body}");
    assert_eq!(draft, serde_json::json!({"avatar": "red", "lane": "work", "choice": "m2"}));
    assert!(warnings.is_empty());
    assert!(read_store_file(&tmp, "security", "models.toml").is_none(), "a proposal writes nothing");

    assert_eq!(book.decide(&id, false, &base_revision), vec![RoomServer::ProposalClosed { id: id.clone(), outcome: "discarded".into() }]);
    assert!(read_store_file(&tmp, "security", "models.toml").is_none(), "No leaves it absent");
    assert_eq!(model_of(&book, "red", "work"), "session default");

    // Existing bytes stay identical across a No.
    save(&book, "red", "chat", "m1");
    let before = read_store_file(&tmp, "security", "models.toml").expect("saved");
    let RoomServer::Proposal { id, base_revision, .. } = book.propose_model("red", "work", "m2").unwrap() else { unreachable!() };
    book.decide(&id, false, &base_revision);
    assert_eq!(read_store_file(&tmp, "security", "models.toml").unwrap(), before);
}

#[test]
fn a_yes_saves_for_every_project_and_the_room_shows_it_at_once() {
    let tmp = Tmp::new("yes");
    let book = book(&tmp, "security");
    assert_eq!(outcome(&save(&book, "red", "work", "m2")), "saved");
    assert_eq!(model_of(&book, "red", "work"), "Strong");
    assert_eq!(model_of(&book, "red", "chat"), "session default", "a choice sticks to its lane only");
    let text = read_store_file(&tmp, "security", "models.toml").unwrap();
    assert!(text.contains("[avatar.red.work]") && text.contains("provider = \"p1\"") && text.contains("model = \"m2\""), "{text}");
    let lane = book.registry.current().lane_model("red", LaneKind::Work);
    assert_eq!((lane.provider.as_deref(), lane.model.as_deref()), (Some("p1"), Some("m2")));

    save(&book, "red", "chat", "m1");
    assert_eq!(model_of(&book, "red", "work"), "Strong");
    assert_eq!(model_of(&book, "red", "chat"), "Fast");
    // "" goes back to the session default.
    save(&book, "red", "work", "");
    assert_eq!(model_of(&book, "red", "work"), "session default");
    assert_eq!(model_of(&book, "red", "chat"), "Fast");
}

#[test]
fn a_decision_is_single_use_and_a_late_or_foreign_one_writes_nothing() {
    let tmp = Tmp::new("tokens");
    let book = book(&tmp, "security");
    let RoomServer::Proposal { id, base_revision, .. } = book.propose_model("red", "work", "m2").unwrap() else { unreachable!() };
    // A wrong revision is stale, and the proposal is spent.
    let frames = book.decide(&id, true, "0000");
    assert_eq!(outcome(&frames), "stale");
    assert!(read_store_file(&tmp, "security", "models.toml").is_none());
    assert_eq!(outcome(&book.decide(&id, true, &base_revision)), "expired", "no replay of a spent token");
    assert_eq!(outcome(&book.decide("p-made-up", true, &base_revision)), "expired");

    let RoomServer::Proposal { id, base_revision, .. } = book.propose_model("red", "work", "m2").unwrap() else { unreachable!() };
    book.age_proposals(PROPOSAL_TTL + Duration::from_secs(1));
    let frames = book.decide(&id, true, &base_revision);
    assert_eq!(outcome(&frames), "expired");
    assert!(read_store_file(&tmp, "security", "models.toml").is_none(), "an expired proposal never writes");

    let RoomServer::Proposal { id, base_revision, .. } = book.propose_model("red", "work", "m2").unwrap() else { unreachable!() };
    assert_eq!(outcome(&book.decide(&id, true, &base_revision)), "saved");
    assert_eq!(outcome(&book.decide(&id, true, &base_revision)), "expired", "the same token cannot save twice");
}

#[test]
fn a_save_in_another_window_makes_this_decision_a_conflict() {
    let tmp = Tmp::new("conflict");
    let (a, b) = (book(&tmp, "security"), book(&tmp, "security"));
    let RoomServer::Proposal { id, base_revision, .. } = a.propose_model("red", "work", "m2").unwrap() else { unreachable!() };
    assert_eq!(outcome(&save(&b, "reviewer", "work", "m1")), "saved");
    let theirs = read_store_file(&tmp, "security", "models.toml").unwrap();
    let frames = a.decide(&id, true, &base_revision);
    assert_eq!(outcome(&frames), "conflict");
    assert!(frames.contains(&RoomServer::Notice { text: "The team changed in another window. Review and save again.".into() }), "{frames:?}");
    assert_eq!(read_store_file(&tmp, "security", "models.toml").unwrap(), theirs, "the other save is untouched");
    assert_eq!(model_of(&a, "reviewer", "work"), "Fast", "this room reloaded the other window's save");
}

#[test]
fn plan_choices_and_unknown_things_are_refused_and_change_nothing() {
    let tmp = Tmp::new("refuse");
    let book = book(&tmp, "security");
    assert_eq!(book.propose_model("red", "work", "m9").err().as_deref(), Some(PLAN_REFUSAL));
    assert_eq!(book.propose_model("red", "work", "nope").err().as_deref(), Some("'nope' isn't a registered model. Valid ids: m1 (Fast, acme); m2 (Strong, acme); m9 (PlanM, claude-plan)."));
    assert!(book.propose_model("ghost", "work", "m1").is_err());
    assert_eq!(book.propose_model("red", "sleep", "m1").err().as_deref(), Some("A lane is chat or work, not 'sleep'."));
    assert!(book.lanes().iter().all(|r| r.model == "session default"));
    assert!(read_store_file(&tmp, "security", "models.toml").is_none());
}

#[test]
fn lanes_that_do_not_exist_are_refused_before_any_file_is_touched() {
    let tmp = Tmp::new("no-lane");
    let book = book(&tmp, "security");
    assert_eq!(book.propose_model("chief", "work", "m1").err().as_deref(), Some("The chief has no work lane."));
    assert_eq!(book.propose_model("clerk", "chat", "m1").err().as_deref(), Some("The clerk has no chat lane."));
    assert_eq!(book.propose_model("chief", "work", "").err().as_deref(), Some("The chief has no work lane."), "a reset of a missing lane is refused too");
    assert!(!tmp.ultra().exists(), "nothing was created");
    assert_eq!(outcome(&save(&book, "chief", "chat", "m1")), "saved");
    assert_eq!(outcome(&save(&book, "clerk", "work", "m2")), "saved");
}

#[test]
fn a_stale_entry_in_the_file_does_not_block_another_lane_and_survives_the_save() {
    let tmp = Tmp::new("stale");
    write_store_file(&tmp, "security", "models.toml", "schema = 1\n[avatar.ghost.work]\nmodel = \"m1\"\n");
    let book = book(&tmp, "security");
    assert_eq!(book.registry.report().warnings.len(), 1, "{:?}", book.registry.report().warnings);
    assert_eq!(outcome(&save(&book, "red", "work", "m2")), "saved");
    assert_eq!(model_of(&book, "red", "work"), "Strong");
    assert!(read_store_file(&tmp, "security", "models.toml").unwrap().contains("ghost"));
    assert!(book.propose_model("ghost", "work", "m1").is_err(), "the stale member itself cannot be set");
}

#[test]
fn an_unreadable_file_is_replaced_after_a_yes_with_a_warning_and_a_backup() {
    let tmp = Tmp::new("broken");
    write_store_file(&tmp, "security", "models.toml", "schema = [oops");
    let book = book(&tmp, "security");
    let RoomServer::Proposal { id, base_revision, warnings, .. } = book.propose_model("red", "work", "m2").unwrap() else { unreachable!() };
    assert!(warnings.iter().any(|w| w.contains("models.toml.bak")), "{warnings:?}");
    assert_eq!(outcome(&book.decide(&id, true, &base_revision)), "saved");
    assert_eq!(read_store_file(&tmp, "security", "models.toml.bak").as_deref(), Some("schema = [oops"));
    assert_eq!(model_of(&book, "red", "work"), "Strong");
}

#[test]
fn a_lane_keeps_its_stored_effort_and_a_bare_model_works() {
    let tmp = Tmp::new("effort");
    write_store_file(&tmp, "security", "models.toml", "schema = 1\n[avatar.red.work]\nprovider = \"p1\"\nmodel = \"m1\"\neffort = \"high\"\n");
    let book = book(&tmp, "security");
    save(&book, "red", "work", "m2");
    assert_eq!(model_of(&book, "red", "work"), "Strong · high");

    // A model with no provider connection is stored as a bare model id.
    let mut config = config();
    config.models.push(serde_json::from_value(serde_json::json!({"uuid": "m3", "name": "Local", "model_id": "local-1", "provider_uuid": ""})).unwrap());
    let route = Arc::new(RouteInfo::from_config(&config, &Settings::default(), false));
    let reg = Arc::new(RegistryHandle::for_user_layer("security", crate::room::ultra::layer::UserSource::new(store(&tmp, "security"), route)).unwrap());
    let local = ModelBook::ultra(&config, &Settings::default(), reg).unwrap();
    // The bare model must be configured to pass L4: it is, by its model id.
    save(&local, "red", "chat", "m3");
    assert!(read_store_file(&tmp, "security", "models.toml").unwrap().contains("model = \"local-1\""));
}

#[test]
fn with_the_chat_on_plan_a_default_resolves_to_a_non_plan_model_or_is_refused() {
    let tmp = Tmp::new("plan-chat");
    let book = book_with(&tmp, "casual", true);
    assert_eq!(model_of(&book, "coder", "work"), "Fast", "default lanes use the first non-Plan model");
    assert!(book.default_notice().is_some_and(|n| n.starts_with("Default lanes use Fast")));
    assert!(book.choices().iter().all(|c| c.available == (c.name != "PlanM")));

    let none = Tmp::new("plan-only");
    let reg = Arc::new(
        RegistryHandle::for_user_layer(
            "casual",
            crate::room::ultra::layer::UserSource::new(store(&none, "casual"), Arc::new(RouteInfo::from_config(&plan_only_config(), &Settings::default(), true))),
        )
        .unwrap(),
    );
    let book = ModelBook::ultra(&plan_only_config(), &Settings::default(), reg).unwrap();
    let refusal = book.default_notice().expect("refusal");
    assert!(refusal.starts_with("Pick a non-Plan model in the chat first (/model). ") && refusal.ends_with(PLAN_REFUSAL), "{refusal}");
    assert!(book.propose_model("coder", "work", "").err().is_some_and(|e| e == refusal), "'default' cannot resolve");
    assert!(book.choices().iter().all(|c| !c.available), "the picker rows are disabled");
}

#[test]
fn an_ultra_room_never_touches_its_session_overlay_and_a_secure_room_still_does() {
    let tmp = Tmp::new("overlay-vs-secure");
    let session = tmp.path().join("session");
    let book = book(&tmp, "security");
    save(&book, "red", "work", "m2");
    assert!(!session.join("room").exists());

    // The secure book is unchanged: it writes the overlay at once and has no proposals.
    let secure = crate::room::daemon::models::test_book(&session);
    secure.set("red", "work", "m2").expect("immediate");
    assert!(session.join("room").join("avatars.toml").exists());
    assert!(!secure.is_ultra());
    assert!(secure.propose_model("red", "work", "m2").is_err());
    assert!(secure.choices().iter().all(|c| c.available && c.reason.is_none()));
    assert_eq!(retire_session_overlay(&session).map(|_| ()), Some(()), "an ultra room would set it aside");
}

// ---- two rooms, one store ------------------------------------------------------------------------

/// A model that records which lane model each request carried, then ends the turn.
struct Recording(Mutex<Vec<(String, crate::room::registry::LaneModel)>>);

impl ModelClient for Recording {
    fn stream<'a>(&'a self, request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        self.0.lock().unwrap().push((request.avatar.clone(), request.model.clone()));
        Box::pin(async { ModelReply { text: "ok".into(), ..Default::default() } })
    }
}

fn open_room(dir: &std::path::Path, store: PresetStore, model: Arc<Recording>) -> crate::room::daemon::RoomSession {
    crate::room::daemon::RoomSession::open_ultra(dir, "casual", store, route(false), model, Arc::new(NoBuiltins), RoomConfig::default()).expect("open")
}

#[tokio::test]
async fn a_save_in_room_a_reaches_a_new_lane_in_room_b_within_two_seconds() {
    let tmp = Tmp::new("two-rooms");
    let (dir_a, dir_b) = (tmp.path().join("room-a"), tmp.path().join("room-b"));
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    let (model_a, model_b) = (Arc::new(Recording(Mutex::new(Vec::new()))), Arc::new(Recording(Mutex::new(Vec::new()))));
    let a = open_room(&dir_a, store(&tmp, "casual"), model_a);
    let mut b = open_room(&dir_b, store(&tmp, "casual"), Arc::clone(&model_b));
    let book_a = ModelBook::ultra(&config(), &Settings::default(), Arc::clone(&a.registry)).unwrap();
    let book_b = ModelBook::ultra(&config(), &Settings::default(), Arc::clone(&b.registry)).unwrap();
    assert_eq!(b.registry.current().lane_model("chief", LaneKind::Chat).model, None);
    let v0 = b.registry.current().version;

    // Room A: propose, answer yes.
    let saved_at = Instant::now();
    assert_eq!(outcome(&save(&book_a, "chief", "chat", "m2")), "saved");
    assert_eq!(a.registry.current().lane_model("chief", LaneKind::Chat).model.as_deref(), Some("m2"), "A shows it at once");

    // Room B picks it up on its own 1 s ticker.
    let seen = loop {
        if b.registry.current().lane_model("chief", LaneKind::Chat).model.as_deref() == Some("m2") {
            break saved_at.elapsed();
        }
        assert!(saved_at.elapsed() < Duration::from_secs(5), "room B never picked the save up");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(seen < Duration::from_secs(2), "picked up after {seen:?}");
    assert!(b.registry.current().version > v0);
    assert_eq!(model_of(&book_b, "chief", "chat"), "Strong");

    // A lane started in B after the save runs on it.
    b.room.to_actor.send(ActorMsg::User("hello".into())).expect("send");
    let deadline = Instant::now() + Duration::from_secs(5);
    let got = loop {
        if let Some((_, m)) = model_b.0.lock().unwrap().iter().find(|(who, _)| who == "chief") {
            break m.clone();
        }
        assert!(Instant::now() < deadline, "the chief lane never started in room B");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!((got.provider.as_deref(), got.model.as_deref()), (Some("p1"), Some("m2")));

    for room in [&a, &b] {
        let _ = room.room.to_actor.send(ActorMsg::Shutdown);
    }
    let task = std::mem::replace(&mut b.room.task, tokio::spawn(async {}));
    let _ = task.await;
}

#[tokio::test]
async fn an_ultra_room_sets_a_found_session_overlay_aside_and_never_reads_it() {
    let tmp = Tmp::new("open-overlay");
    let dir = tmp.path().join("room-a");
    std::fs::create_dir_all(dir.join("room")).unwrap();
    std::fs::write(dir.join("room/avatars.toml"), "[[avatar]]\nid = \"coder\"\nrole = \"coder\"\ndisplay = \"Overlay\"\n").unwrap();
    let session = open_room(&dir, store(&tmp, "casual"), Arc::new(Recording(Mutex::new(Vec::new()))));
    assert!(session.dropped_overlay.as_deref().is_some_and(|s| s.contains("room.dropped-")));
    assert_ne!(session.registry.current().display_of("coder"), "Overlay");
    assert!(!dir.join("room").exists());
    assert!(session.registry.current().avatar("coder").is_some());
    let _ = session.room.to_actor.send(ActorMsg::Shutdown);
}

// ---- /budget: the same No-default save, for budget.toml ----

use crate::room::ultra::budget::{BudgetEdit, Field};

fn budget_file(tmp: &Tmp) -> Option<String> {
    std::fs::read_to_string(tmp.ultra().join("budget.toml")).ok()
}

fn propose(book: &ModelBook, edits: Vec<BudgetEdit>) -> (String, String, String) {
    let RoomServer::Proposal { id, what, title, body, base_revision, .. } = RoomServer::from(book.propose_budget(edits).expect("proposal").note) else { unreachable!() };
    assert_eq!((what.as_str(), title.as_str()), ("budget", "Save budget for every project?"));
    (id, base_revision, body)
}

fn hard_all(v: f64) -> BudgetEdit {
    BudgetEdit::All { field: Field::Hard, value: Some(v) }
}

#[test]
fn a_budget_proposal_writes_nothing_and_no_expiry_and_a_replay_leave_the_file_alone() {
    let tmp = Tmp::new("budget-book");
    let book = book(&tmp, "security");
    let (id, rev, body) = propose(&book, vec![hard_all(40.0), BudgetEdit::Live { value: Some(12) }]);
    assert_eq!(body, "All of /ultra: hard limit $40.00 per goal (was: no limit)\nSecurity live lanes: 12 (was: default 16)\nSaved to ~/.koma/ultra/budget.toml");
    assert!(budget_file(&tmp).is_none(), "a proposal writes nothing");

    // No discards.
    assert_eq!(book.decide(&id, false, &rev), vec![RoomServer::ProposalClosed { id: id.clone(), outcome: "discarded".into() }]);
    assert!(budget_file(&tmp).is_none());
    assert_eq!(outcome(&book.decide(&id, true, &rev)), "expired", "a spent token cannot save");
    assert!(budget_file(&tmp).is_none());

    // Expiry: a late Yes writes nothing.
    let (id, rev, _) = propose(&book, vec![hard_all(40.0)]);
    book.age_proposals(PROPOSAL_TTL + Duration::from_secs(1));
    assert_eq!(outcome(&book.decide(&id, true, &rev)), "expired");
    assert!(budget_file(&tmp).is_none(), "an expired proposal never writes");

    // Yes saves, then No on a second proposal leaves those bytes identical.
    let (id, rev, _) = propose(&book, vec![hard_all(40.0)]);
    assert_eq!(outcome(&book.decide(&id, true, &rev)), "saved");
    let saved = budget_file(&tmp).expect("saved");
    assert!(saved.contains("hard_usd = 40.0"), "{saved}");
    let (id, rev, _) = propose(&book, vec![hard_all(99.0)]);
    book.decide(&id, false, &rev);
    assert_eq!(budget_file(&tmp).unwrap(), saved);
    let applied = book.budget_apply().expect("applied");
    assert_eq!(applied.file.all.hard, Some(40.0));
    assert!(!applied.revision.is_empty());
}

#[test]
fn a_budget_save_in_another_window_is_a_conflict_and_a_wrong_revision_is_stale() {
    let tmp = Tmp::new("budget-conflict");
    let (a, b) = (book(&tmp, "security"), book(&tmp, "casual"));
    let (id, rev, _) = propose(&a, vec![hard_all(40.0)]);
    let (other, other_rev, _) = propose(&b, vec![BudgetEdit::All { field: Field::Soft, value: Some(5.0) }]);
    assert_eq!(outcome(&b.decide(&other, true, &other_rev)), "saved");
    let theirs = budget_file(&tmp).unwrap();
    let frames = a.decide(&id, true, &rev);
    assert_eq!(outcome(&frames), "conflict");
    assert_eq!(budget_file(&tmp).unwrap(), theirs, "the other save is untouched");

    let (id, _, _) = propose(&a, vec![hard_all(41.0)]);
    assert_eq!(outcome(&a.decide(&id, true, "0000")), "stale");
    assert_eq!(budget_file(&tmp).unwrap(), theirs);
}

#[test]
fn a_draft_names_every_wrong_cell_and_a_proposal_of_a_wrong_edit_is_refused() {
    let tmp = Tmp::new("budget-draft");
    let book = book(&tmp, "security");
    let RoomServer::DraftCheck { ok, errors, .. } = book.budget_draft(&[hard_all(40.0)]) else { unreachable!() };
    assert!(ok && errors.is_empty());
    let RoomServer::DraftCheck { ok, errors, .. } = book.budget_draft(&[
        BudgetEdit::Lane { avatar: "chief".into(), field: Field::Hard, value: Some(1.0) },
        BudgetEdit::Live { value: Some(17) },
        BudgetEdit::All { field: Field::Soft, value: Some(9.0) },
        hard_all(1.0),
    ]) else { unreachable!() };
    assert!(!ok);
    let texts: Vec<&str> = errors.iter().map(|e| e.text.as_str()).collect();
    assert!(texts.contains(&"The chief can't have a hard limit; it is how you recover. Use soft."), "{texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("16 is the most lanes")), "17 live lanes is rejected: {texts:?}");
    assert!(texts.iter().any(|t| t.contains("can't be above")), "{texts:?}");
    // A refused proposal is a one-line notice and writes nothing.
    assert!(book.propose_budget(vec![BudgetEdit::Live { value: Some(17) }]).is_err());
    assert_eq!(book.propose_budget(vec![]).err().as_deref(), Some("Nothing to save: no cell changed."));
    assert!(!tmp.ultra().exists() || budget_file(&tmp).is_none());
}

#[test]
fn a_secure_room_has_no_budget() {
    let book = ModelBook::new(&config(), &Settings::default(), Arc::new(RegistryHandle::embedded().expect("registry")), std::path::PathBuf::new());
    assert!(book.propose_budget(vec![hard_all(1.0)]).is_err());
    assert!(matches!(book.budget_draft(&[hard_all(1.0)]), RoomServer::DraftCheck { ok: false, .. }));
}

// ---- an OAuth login is a connection too ------------------------------------------------------

/// The fixture's models plus an xAI model that lives under an OAuth login, not under a provider.
fn xai_config() -> crate::model::app_config::AppConfig {
    use crate::model::app_config::{OAuthConn, OAuthProvider};
    let mut config = config();
    config.oauth_conns.push(OAuthConn {
        uuid: "x1".into(),
        name: "xAI".into(),
        provider: OAuthProvider::Xai,
        access_token: "xai-token".into(),
        ..Default::default()
    });
    config.models.push(serde_json::from_value(serde_json::json!({"uuid": "mx", "name": "Grok", "model_id": "grok-4", "provider_uuid": "x1"})).expect("model"));
    config
}

fn xai_book(tmp: &Tmp) -> Arc<ModelBook> {
    let config = xai_config();
    let route = Arc::new(RouteInfo::from_config(&config, &Settings::default(), false));
    let handle = Arc::new(
        crate::room::registry::RegistryHandle::for_user_layer("security", crate::room::ultra::layer::UserSource::new(crate::room::ultra::fixtures::store(tmp, "security"), route)).expect("registry"),
    );
    Arc::new(ModelBook::ultra(&config, &Settings::default(), handle).expect("ultra book"))
}

#[test]
fn an_oauth_model_is_listed_with_its_connection_name_and_saves() {
    let tmp = Tmp::new("xai-save");
    let book = xai_book(&tmp);
    let grok = book.choices().into_iter().find(|c| c.id == "mx").expect("listed");
    assert_eq!((grok.provider.as_str(), grok.available), ("xAI", true));
    assert_eq!(outcome(&save(&book, "red", "work", "mx")), "saved");
    let stored = read_store_file(&tmp, "security", "models.toml").expect("written");
    assert!(stored.contains("mx") && stored.contains("x1"), "{stored}");
}

#[test]
fn a_lane_on_an_oauth_connection_resolves_to_its_endpoint_and_a_miss_is_an_error() {
    let config = xai_config();
    let settings = Settings::default();
    for named in ["x1", "xAI", "xai"] {
        let r = crate::app::resolve::resolve_lane_route(&config, &settings, named, Some("mx")).expect(named);
        assert_eq!(r.endpoint, crate::service::oauth::registry::meta(crate::model::app_config::OAuthProvider::Xai).chat_endpoint);
        assert_eq!((r.model_id.as_str(), r.api_key.as_str(), r.oauth_uuid.as_str()), ("grok-4", "xai-token", "x1"));
    }
    assert!(crate::app::resolve::resolve_lane_route(&config, &settings, "x1", Some("nonesuch")).is_none());
    assert!(crate::app::resolve::is_lane_connection(&config, "x1"));
    assert!(!crate::app::resolve::is_lane_connection(&config, "openrouter-slug"));
}

#[test]
fn plan_is_still_refused_next_to_an_oauth_connection() {
    let tmp = Tmp::new("xai-plan");
    let book = xai_book(&tmp);
    let by_id: HashMap<_, _> = book.choices().into_iter().map(|c| (c.id.clone(), c)).collect();
    assert!(!by_id["m9"].available && by_id["mx"].available);
    assert_eq!(book.propose_model("red", "work", "m9").unwrap_err(), PLAN_REFUSAL);
}

#[test]
fn the_claudeai_login_is_listed_unavailable_and_refused_like_plan() {
    use crate::model::app_config::{OAuthConn, OAuthProvider};
    let tmp = Tmp::new("claudeai-login");
    let mut config = xai_config();
    config.oauth_conns.push(OAuthConn { uuid: "c1".into(), name: "ClaudeAI (Credit)".into(), provider: OAuthProvider::ClaudeAI, ..Default::default() });
    config.models.push(serde_json::from_value(serde_json::json!({"uuid": "mc", "name": "Cred", "model_id": "c-1", "provider_uuid": "c1"})).expect("model"));
    let route = Arc::new(RouteInfo::from_config(&config, &Settings::default(), false));
    let handle = Arc::new(
        crate::room::registry::RegistryHandle::for_user_layer("security", crate::room::ultra::layer::UserSource::new(crate::room::ultra::fixtures::store(&tmp, "security"), route)).expect("registry"),
    );
    let book = Arc::new(ModelBook::ultra(&config, &Settings::default(), handle).expect("ultra book"));
    let by_name: std::collections::HashMap<_, _> = book.choices().into_iter().map(|c| (c.name.clone(), c)).collect();
    assert!(!by_name["Cred"].available);
    assert_eq!(by_name["Cred"].reason.as_deref(), Some(PLAN_REFUSAL));
    assert!(by_name["Grok"].available);
    assert_eq!(book.propose_model("red", "work", "mc").err().as_deref(), Some(PLAN_REFUSAL));
}

// ---- the queue: what is dropped is said, the next card comes out of the book un-sent --------

fn draft(id: &str) -> serde_json::Value {
    serde_json::json!({"id": id, "kind": "red", "brief": "Auth only."})
}

#[test]
fn a_stale_budget_card_is_dropped_on_promotion_and_the_next_card_is_handed_back_not_sent() {
    use crate::room::ultra::proposer::Proposer;
    let tmp = Tmp::new("queue-budget");
    let (a, b) = (book(&tmp, "security"), book(&tmp, "casual"));
    let (first, first_rev, _) = propose(&a, vec![hard_all(40.0)]);
    let (queued_budget, _, _) = propose(&a, vec![hard_all(41.0)]);
    let mine = Proposer::propose_model(&*a, "red", "work", "m2").expect("queued");
    assert!(!mine.shown);
    // Another window saves the same cell the queued budget card would write.
    let (other, other_rev, _) = propose(&b, vec![hard_all(41.0)]);
    assert_eq!(outcome(&b.decide(&other, true, &other_rev)), "saved");

    let decided = a.decide_outcome(&first, false, &first_rev);
    assert!(decided.frames.iter().any(|f| matches!(f, RoomServer::ProposalClosed { id, outcome } if *id == queued_budget && outcome == "stale")), "{:?}", decided.frames);
    assert!(decided.frames.iter().all(|f| !matches!(f, RoomServer::Proposal { .. })), "the next card is not written to this connection");
    assert_eq!(decided.promoted.map(|n| n.id), Some(mine.note.id));
    assert!(decided.told.is_empty(), "the dropped card was the user's own");
}

#[test]
fn a_dropped_chief_card_tells_the_chief_why() {
    use crate::room::ultra::proposer::Proposer;
    let tmp = Tmp::new("queue-chief");
    let a = book(&tmp, "security");
    let made = Proposer::propose_minion(&*a, &draft("red-q")).expect("proposal");
    assert_eq!(outcome(&a.decide(&made.note.id, true, &made.note.base_revision)), "saved");
    let b = book(&tmp, "security");
    let (first, first_rev, _) = propose(&a, vec![hard_all(40.0)]);
    let mine = Proposer::propose_remove_minion(&*a, "red-q").expect("queued");
    assert!(!mine.shown);
    // The minion is removed elsewhere, so the queued card no longer holds.
    let theirs = Proposer::propose_remove_minion(&*b, "red-q").expect("proposal");
    assert_eq!(outcome(&b.decide(&theirs.note.id, true, &theirs.note.base_revision)), "saved");

    let decided = a.decide_outcome(&first, false, &first_rev);
    assert!(decided.promoted.is_none());
    assert_eq!(decided.told.len(), 1, "{:?}", decided.told);
    assert!(decided.told[0].starts_with("your suggestion about ") && decided.told[0].contains("was dropped: "), "{:?}", decided.told);
    assert!(decided.frames.iter().any(|f| matches!(f, RoomServer::ProposalClosed { id, outcome } if *id == mine.note.id && outcome == "stale")));
}

#[test]
fn a_goal_raise_closes_every_card_and_tells_the_chief_about_its_own() {
    use crate::room::ultra::proposer::Proposer;
    let tmp = Tmp::new("queue-close");
    let a = book(&tmp, "security");
    let (shown, _, _) = propose(&a, vec![hard_all(40.0)]);
    let mine = Proposer::propose_minion(&*a, &draft("red-q")).expect("queued");
    let (ids, told) = a.close_proposals_noting();
    assert_eq!(ids, vec![shown, mine.note.id]);
    assert_eq!(told.len(), 1);
    assert!(told[0].starts_with("your suggestion about ") && told[0].contains("was dropped"), "{told:?}");
    assert!(a.current_proposal().is_none());
}
