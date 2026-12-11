//! `/minion` in an ultra room: pages without briefs, one brief on demand, the draft dry run, and
//! proposals that write only after the user's Decide.

use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::model::settings::Settings;
use crate::room::actor::{ActorMsg, BuiltinHost, RoomEvent};
use crate::room::lane::{LaneKind as Lane, ToolRouter};
use crate::room::ultra::fixtures::*;
use crate::room::ultra::proposer::{Proposer, ProposerSlot};
use crate::room::wire::{MinionDraft, RoomServer};

fn book(tmp: &Tmp, preset: &str) -> Arc<ModelBook> {
    Arc::new(ModelBook::ultra(&config(), &Settings::default(), registry(tmp, preset, false)).expect("ultra book"))
}

fn draft(id: &str, kind: &str) -> MinionDraft {
    MinionDraft { id: id.into(), kind: kind.into(), ..Default::default() }
}

fn proposal(frame: RoomServer) -> (String, String, String) {
    let RoomServer::Proposal { id, base_revision, title, .. } = frame else { panic!("not a proposal: {frame:?}") };
    (id, base_revision, title)
}

fn page(book: &ModelBook, offset: usize) -> (Vec<crate::room::wire::MinionRow>, usize, Vec<crate::room::wire::MinionKind>) {
    let RoomServer::Minions { rows, total, kinds, .. } = book.list_minions(offset) else { panic!("not a page") };
    (rows, total, kinds)
}

fn save(book: &ModelBook, d: &MinionDraft) -> Vec<RoomServer> {
    let p = book.propose_minion_for(d, false).expect("proposal");
    book.decide(&p.note.id, true, &p.note.base_revision)
}

fn outcome(frames: &[RoomServer]) -> String {
    frames.iter().find_map(|f| if let RoomServer::ProposalClosed { outcome, .. } = f { Some(outcome.clone()) } else { None }).expect("closed")
}

#[test]
fn the_lineup_is_locked_rows_and_a_new_minion_is_a_user_row_without_its_brief() {
    let tmp = Tmp::new("rows");
    let book = book(&tmp, "security");
    let (rows, total, kinds) = page(&book, 0);
    assert_eq!(rows[0].id, "chief");
    assert!(rows.iter().all(|r| r.origin == "preset" && r.brief_bytes == 0));
    assert_eq!(rows[0].work, "-", "the chief has no work lane");
    assert!(kinds.iter().any(|k| k.kind == "red" && k.prefix == "red-" && k.used == 0 && k.tools.iter().any(|t| t == "bash")));

    let mut d = draft("red-x", "red");
    d.brief = Some("Only the billing service.".into());
    assert_eq!(outcome(&save(&book, &d)), "saved");
    let (rows, after, kinds) = page(&book, 0);
    assert_eq!(after, total + 1);
    let row = rows.iter().find(|r| r.id == "red-x").expect("row");
    assert_eq!((row.origin.as_str(), row.kind.as_str(), row.brief_bytes), ("user", "red", 25));
    assert_eq!(kinds.iter().find(|k| k.kind == "red").map(|k| k.used), Some(1));
    assert_eq!(book.get_minion("red-x"), Ok(RoomServer::Minion { id: "red-x".into(), brief: "Only the billing service.".into(), focus: None, tools: None, shelf: None }));
    assert!(book.get_minion("chief").is_err(), "a preset member has no brief to fetch");
}

#[test]
fn any_number_of_lanes_is_saved_and_a_page_stays_small_whatever_the_briefs_weigh() {
    let tmp = Tmp::new("many");
    let book = book(&tmp, "security");
    let (_, locked, _) = page(&book, 0);
    // 200 lanes written as the store would hold them, three with a 1 MiB brief.
    let mut text = String::from("schema = 1\npreset = \"security\"\n");
    for i in 0..200 {
        text.push_str(&format!("[[minion]]\nid = \"red-n{i:03}\"\nkind = \"red\"\ncreated = \"2026-01-01T00:{:02}:{:02}Z\"\n", i / 60, i % 60));
        if i % 70 == 0 {
            text.push_str(&format!("brief = \"{}\"\n", "x".repeat(1 << 20)));
        }
    }
    write_store_file(&tmp, "security", "minions.toml", &text);
    book.reload_registry();
    let (rows, total, _) = page(&book, 0);
    assert_eq!((rows.len(), total), (super::minions_impl::PAGE, locked + 200));
    let frame = serde_json::to_string(&book.list_minions(0)).unwrap();
    assert!(frame.len() < 40_000, "a page carries no briefs: {} bytes", frame.len());
    assert!(rows.iter().any(|r| r.brief_bytes == 1 << 20));
    let (last, _, _) = page(&book, locked + 192);
    assert_eq!(last.len(), 8);
    assert!(page(&book, total + 5).0.is_empty());

    // The 201st is saved like the first.
    assert_eq!(outcome(&save(&book, &draft("red-extra", "red"))), "saved");
    assert_eq!(page(&book, 0).1, locked + 201);
    // One brief is fetched whole, on demand.
    let RoomServer::Minion { brief, .. } = book.get_minion("red-n000").unwrap() else { panic!() };
    assert_eq!(brief.len(), 1 << 20);
}

#[test]
fn a_draft_is_checked_step_by_step_and_writes_nothing() {
    let tmp = Tmp::new("draft");
    let book = book(&tmp, "security");
    let errors = |d: &MinionDraft| match book.check_minion_draft(d) {
        RoomServer::DraftCheck { ok, errors, .. } => (ok, errors),
        other => panic!("{other:?}"),
    };
    assert!(errors(&draft("red-ok", "red")).0);
    let (ok, e) = errors(&draft("coder-x", "red"));
    assert!(!ok && e[0].field == "name" && e[0].text == "Name must be red-<name>.", "{e:?}");
    let (_, e) = errors(&draft("red-x", "coder"));
    assert_eq!(e[0].field, "kind");
    let mut d = draft("red-x", "red");
    d.tools = Some(vec!["web_search_nope".into()]);
    assert_eq!(errors(&d).1[0].field, "tools");
    let mut d = draft("red-x", "red");
    d.brief = Some("use {{vars}}".into());
    let (_, e) = errors(&d);
    assert_eq!((e[0].field.as_str(), e[0].text.as_str()), ("brief", "Briefs can't contain {{."));
    let mut d = draft("red-x", "red");
    d.alias = Some(book.registry_snapshot().alias_of("red"));
    assert_eq!(errors(&d).1[0].field, "alias", "a preset member holds it");
    assert_eq!(errors(&draft("chief", "red")).1[0].field, "name");
    let mut d = draft("red-x", "red");
    d.work_model = Some("m9".into());
    let (_, e) = errors(&d);
    assert_eq!((e[0].field.as_str(), e[0].text.as_str()), ("models", PLAN_REFUSAL_TEXT));
    assert!(read_store_file(&tmp, "security", "minions.toml").is_none());
}

#[test]
fn a_draft_check_echoes_the_draft_id_and_names_the_alias() {
    let tmp = Tmp::new("alias");
    let book = book(&tmp, "security");
    let check = |d: &MinionDraft| match book.check_minion_draft(d) {
        RoomServer::DraftCheck { ok, alias, id, .. } => (ok, alias, id),
        other => panic!("{other:?}"),
    };
    let (ok, alias, id) = check(&draft("red-mia", "red"));
    assert!(ok);
    assert_eq!((alias.as_deref(), id.as_deref()), (Some("MI"), Some("red-mia")));
    // A broken brief does not hide the alias the name would get; a broken name has none.
    let mut d = draft("red-mia", "red");
    d.brief = Some("use {{vars}}".into());
    let (ok, alias, id) = check(&d);
    assert!(!ok && alias.as_deref() == Some("MI") && id.as_deref() == Some("red-mia"));
    let (ok, alias, id) = check(&draft("coder-x", "red"));
    assert!(!ok && alias.is_none() && id.as_deref() == Some("coder-x"));
}

const PLAN_REFUSAL_TEXT: &str = crate::room::ultra::PLAN_REFUSAL;

#[test]
fn a_minion_proposal_writes_nothing_until_yes_and_no_discards_it() {
    let tmp = Tmp::new("propose");
    let book = book(&tmp, "security");
    let mut d = draft("red-mia", "red");
    d.brief = Some("SQL migrations only.".into());
    d.work_model = Some("m2".into());
    let (id, rev, title) = proposal(RoomServer::from(book.propose_minion_for(&d, false).unwrap().note));
    assert_eq!(title, "Save red-mia for every project?");
    assert!(read_store_file(&tmp, "security", "minions.toml").is_none(), "a proposal writes nothing");
    assert_eq!(book.decide(&id, false, &rev), vec![RoomServer::ProposalClosed { id, outcome: "discarded".into() }]);
    assert!(read_store_file(&tmp, "security", "minions.toml").is_none());
    assert!(read_store_file(&tmp, "security", "models.toml").is_none());

    // Yes saves the minion and its work model; an edit says so.
    assert_eq!(outcome(&save(&book, &d)), "saved");
    assert!(read_store_file(&tmp, "security", "minions.toml").unwrap().contains("red-mia"));
    assert_eq!(book.lanes().into_iter().find(|r| r.avatar == "red-mia" && r.lane == "work").unwrap().model, "Strong");
    let edit = book.propose_minion_for(&d, false).unwrap().note;
    assert_eq!(edit.title, "Save changes to red-mia for every project?");
}

#[test]
fn a_stale_answer_and_a_second_answer_write_nothing() {
    let tmp = Tmp::new("stale");
    let book = book(&tmp, "security");
    let p = book.propose_minion_for(&draft("red-a", "red"), false).unwrap().note;
    assert_eq!(outcome(&book.decide(&p.id, true, "not-the-revision")), "stale");
    assert!(read_store_file(&tmp, "security", "minions.toml").is_none());
    assert_eq!(outcome(&book.decide(&p.id, true, &p.base_revision)), "expired", "single use");
    // Another window saved first: the file moved, so the old proposal conflicts.
    let first = book.propose_minion_for(&draft("red-b", "red"), false).unwrap().note;
    write_store_file(&tmp, "security", "minions.toml", "schema = 1\npreset = \"security\"\n");
    assert_eq!(outcome(&book.decide(&first.id, true, &first.base_revision)), "conflict");
    assert!(!read_store_file(&tmp, "security", "minions.toml").unwrap().contains("red-b"));
}

#[test]
fn deleting_is_a_proposal_too_and_only_the_users_own_lanes_can_go() {
    let tmp = Tmp::new("remove");
    let book = book(&tmp, "security");
    assert_eq!(outcome(&save(&book, &{
        let mut d = draft("red-gone", "red");
        d.chat_model = Some("m1".into());
        d
    })), "saved");
    assert!(read_store_file(&tmp, "security", "models.toml").unwrap().contains("red-gone"));
    assert_eq!(book.propose_remove("red").unwrap_err(), "Preset members can't be deleted.");
    assert!(book.propose_remove("red-nobody").is_err());
    let p = book.propose_remove("red-gone").unwrap().note;
    assert_eq!(p.title, "Delete red-gone from Security in every project?");
    assert!(read_store_file(&tmp, "security", "minions.toml").unwrap().contains("red-gone"), "still there until yes");
    assert_eq!(outcome(&book.decide(&p.id, true, &p.base_revision)), "saved");
    assert!(!read_store_file(&tmp, "security", "minions.toml").unwrap().contains("red-gone"));
    assert!(!read_store_file(&tmp, "security", "models.toml").unwrap_or_default().contains("red-gone"), "its models go with it");
    assert!(!book.lanes().iter().any(|r| r.avatar == "red-gone"));
}

#[test]
fn proposals_wait_in_order_and_the_next_comes_up_when_the_current_is_answered() {
    let tmp = Tmp::new("one");
    let book = book(&tmp, "security");
    let a = book.propose_minion_for(&draft("red-a", "red"), false).unwrap();
    assert!(a.shown && a.replaced.is_empty());
    let b = book.propose_model_for("red", "work", "m2", false).unwrap();
    let c = book.propose_minion_for(&draft("red-c", "red"), false).unwrap();
    assert!(!b.shown && !c.shown, "only the first is on screen");
    assert!(matches!(book.current_proposal(), Some(RoomServer::Proposal { id, .. }) if id == a.note.id));
    // A card that is not on screen cannot be answered into a save.
    assert_eq!(outcome(&book.decide(&b.note.id, true, &b.note.base_revision)), "expired");
    assert!(read_store_file(&tmp, "security", "models.toml").is_none());
    assert!(matches!(book.current_proposal(), Some(RoomServer::Proposal { id, .. }) if id == a.note.id), "the one on screen stays");
    // Yes on the first saves it, and the next waiting card follows it, in the order asked.
    let frames = book.decide(&a.note.id, true, &a.note.base_revision);
    assert_eq!(outcome(&frames), "saved");
    let Some(RoomServer::Proposal { id, .. }) = frames.last() else { panic!("{frames:?}") };
    assert_eq!(id, &b.note.id);
    let frames = book.decide(id, true, &b.note.base_revision);
    assert_eq!(outcome(&frames), "saved");
    let Some(RoomServer::Proposal { id, base_revision, .. }) = frames.last() else { panic!("{frames:?}") };
    assert_eq!(id, &c.note.id);
    assert_ne!(base_revision, &c.note.base_revision, "its check was redone after the saves before it");
    assert_eq!(outcome(&book.decide(id, true, base_revision)), "saved", "so it saves without a conflict");
    assert!(book.current_proposal().is_none());
    // Time on screen counts from when a card comes up, not from when it was asked for.
    let d = book.propose_model_for("red", "chat", "m1", false).unwrap();
    let e = book.propose_model_for("red", "work", "m1", false).unwrap();
    book.age_proposals(super::ultra_impl::PROPOSAL_TTL);
    let frames = book.decide(&d.note.id, false, "");
    assert!(matches!(frames.last(), Some(RoomServer::Proposal { id, .. }) if id == &e.note.id));
    assert_eq!(outcome(&book.decide(&e.note.id, true, &e.note.base_revision)), "saved");
}

#[test]
fn the_chiefs_proposal_cannot_write_and_the_chief_is_told_what_the_user_decided() {
    let tmp = Tmp::new("chief");
    let book = book(&tmp, "security");
    let proposer: &dyn Proposer = &*book;
    // A repairable mistake comes back as text for the chief.
    let err = proposer.propose_minion(&json!({"id": "coder-x", "kind": "red"})).unwrap_err();
    assert_eq!(err, "Name must be red-<name>.");
    assert!(proposer.propose_minion(&json!({"id": "red-q", "kind": "red", "tools": ["nope"]})).unwrap_err().contains("isn't a red tool"));
    assert!(proposer.propose_model("red", "work", "m9").unwrap_err().contains("ClaudeAI (Plan)"));
    let ok = proposer.propose_minion(&json!({"id": "red-q", "kind": "red", "brief": "Look at auth only."})).unwrap();
    assert_eq!(ok.note.what, "minion");
    assert_eq!(ok.note.draft["brief"], "Look at auth only.", "the card gets the whole brief");
    assert!(read_store_file(&tmp, "security", "minions.toml").is_none(), "proposing never writes");
    let (frames, told) = book.decide_noting(&ok.note.id, false, &ok.note.base_revision);
    assert_eq!(outcome(&frames), "discarded");
    assert_eq!(told.as_deref(), Some("user declined red-q"));
    assert!(read_store_file(&tmp, "security", "minions.toml").is_none());
    let again = proposer.propose_minion(&json!({"id": "red-q", "kind": "red"})).unwrap();
    let (frames, told) = book.decide_noting(&again.note.id, true, &again.note.base_revision);
    assert_eq!((outcome(&frames).as_str(), told.as_deref()), ("saved", Some("user saved red-q")));
    // The user's own proposals tell no one.
    let mine = book.propose_minion_for(&draft("red-m", "red"), false).unwrap();
    assert_eq!(book.decide_noting(&mine.note.id, true, &mine.note.base_revision).1, None);
}

// ---- the chief's tools through the router ---------------------------------------------------

struct NoHost;
impl BuiltinHost for NoHost {
    fn run(&self, _: &str, _: Lane, _: &crate::dto::chat::ToolCall) -> String {
        String::new()
    }
    fn specs(&self, _: Lane) -> Vec<crate::room::lane::ToolSpec> {
        Vec::new()
    }
}

fn router(book: &Arc<ModelBook>, slot: ProposerSlot, chief: bool) -> (crate::room::actor::RoomToolRouter, tokio::sync::mpsc::UnboundedReceiver<ActorMsg>) {
    use crate::room::actor::{LaneRef, RoomToolRouter};
    let shelf = Arc::new(crate::room::shelf::Shelf::open_in_memory().expect("shelf"));
    let co = Arc::new(crate::room::work::Coordinator::new(crate::room::work::WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), book.registry_handle()));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let avatar = if chief { "chief" } else { "red" };
    let lane = LaneRef { avatar: avatar.into(), kind: Lane::Chat, assignment_id: None, is_chief: chief, is_clerk: false };
    let router = RoomToolRouter::new(lane, co, shelf, Arc::new(std::sync::Mutex::new(crate::room::clerk::Clerk::new())), book.registry_snapshot(), Arc::new(NoHost), tx).with_proposer(slot);
    (router, rx)
}

fn call(name: &str, args: serde_json::Value) -> crate::dto::chat::ToolCall {
    crate::dto::chat::ToolCall { id: "c".into(), kind: "function".into(), function: crate::dto::chat::FunctionCall { name: name.into(), arguments: args.to_string() } }
}

#[test]
fn the_chief_gets_the_two_tools_only_where_a_proposer_is_plugged_in_and_only_the_chief() {
    let tmp = Tmp::new("tools");
    let book = book(&tmp, "security");
    let has = |r: &crate::room::actor::RoomToolRouter| r.advertised().iter().any(|t| t.name == "propose_minion") && r.advertised().iter().any(|t| t.name == "propose_model");
    let slot = ProposerSlot::default();
    assert!(!has(&router(&book, slot.clone(), true).0), "a room with no proposals offers neither tool");
    slot.set(book.clone());
    assert!(has(&router(&book, slot.clone(), true).0));
    let (other, _) = router(&book, slot.clone(), false);
    assert!(!has(&other));
    assert!(other.run(&call("propose_minion", json!({"id": "red-z", "kind": "red"}))).result.contains("not available to this lane"));
    // The room that never gets a proposer refuses a forged call.
    assert!(router(&book, ProposerSlot::default(), true).0.run(&call("propose_model", json!({"avatar": "red", "lane": "work"}))).result.contains("not available"));
}

#[tokio::test]
async fn propose_minion_through_the_router_sends_the_card_and_never_writes() {
    let tmp = Tmp::new("router");
    let book = book(&tmp, "security");
    let slot = ProposerSlot::default();
    slot.set(book.clone());
    let (chief, mut rx) = router(&book, slot, true);

    let bad = chief.run(&call("propose_minion", json!({"id": "coder-x", "kind": "red"}))).result;
    assert_eq!(bad, "error: Name must be red-<name>.");
    assert!(rx.try_recv().is_err(), "a refused draft opens no card");

    let ran = chief.run(&call("propose_minion", json!({"id": "red-mia", "kind": "red", "brief": "SQL only.", "work_model": "m1"}))).result;
    assert!(ran.contains("\"ok\":true") && ran.contains("Nothing is saved yet"), "{ran}");
    let ActorMsg::Proposal { note, replaced } = rx.try_recv().expect("the card") else { panic!("not a proposal") };
    assert!(replaced.is_empty());
    assert_eq!(note.what, "minion");
    assert!(read_store_file(&tmp, "security", "minions.toml").is_none() && read_store_file(&tmp, "security", "models.toml").is_none());

    // A second proposal waits behind the first: no second card, and the chief is told so.
    let queued = chief.run(&call("propose_model", json!({"avatar": "red", "lane": "work", "model": "m2"}))).result;
    assert!(queued.contains("\"ok\":true") && queued.contains("queued"), "{queued}");
    assert!(rx.try_recv().is_err(), "the second card is not shown yet");
    assert_eq!(book.current_proposal().map(|f| matches!(f, RoomServer::Proposal { id, .. } if id == note.id)), Some(true), "a terminal that asks again gets the first one");

    // Answering the first brings the second up in the same reply, with its check redone.
    let (frames, _) = book.decide_noting(&note.id, false, &note.base_revision);
    assert_eq!(outcome(&frames), "discarded");
    let Some(RoomServer::Proposal { what, id: next_id, .. }) = frames.last() else { panic!("the next card follows: {frames:?}") };
    assert_eq!(what, "model");
    assert_eq!(book.current_proposal().map(|f| matches!(f, RoomServer::Proposal { id, .. } if &id == next_id)), Some(true));
    assert!(read_store_file(&tmp, "security", "models.toml").is_none());
    let last = book.decide_noting(next_id, false, "x");
    assert_eq!(outcome(&last.0), "discarded");
    assert!(book.current_proposal().is_none(), "nothing is waiting");
}

#[tokio::test]
async fn the_list_tools_read_and_remove_only_asks() {
    let tmp = Tmp::new("lists");
    let book = book(&tmp, "security");
    let slot = ProposerSlot::default();
    slot.set(book.clone());
    let (chief, mut rx) = router(&book, slot, true);
    let models: serde_json::Value = serde_json::from_str(&chief.run(&call("list_models", json!({}))).result).expect("json");
    let m1 = models["choices"].as_array().unwrap().iter().find(|c| c["id"] == "m1").expect("m1");
    for key in ["id", "name", "model_id", "provider", "available", "reason"] {
        assert!(m1.get(key).is_some(), "{key} in {m1}");
    }
    assert_eq!((m1["name"].as_str(), m1["provider"].as_str(), m1["available"].as_bool()), (Some("Fast"), Some("acme"), Some(true)));
    let minions: serde_json::Value = serde_json::from_str(&chief.run(&call("list_minions", json!({}))).result).expect("json");
    assert!(minions["kinds"].as_array().unwrap().iter().any(|k| k["kind"] == "red" && k["prefix"] == "red-" && k["tools"].as_array().is_some_and(|t| !t.is_empty())));
    assert!(rx.try_recv().is_err(), "a list opens no card");
    assert!(read_store_file(&tmp, "security", "minions.toml").is_none() && read_store_file(&tmp, "security", "models.toml").is_none());

    // The user's own minions are listed with their origin.
    let mut d = draft("red-x", "red");
    d.brief = Some("Only billing.".into());
    assert_eq!(outcome(&save(&book, &d)), "saved");
    let minions: serde_json::Value = serde_json::from_str(&chief.run(&call("list_minions", json!({}))).result).expect("json");
    assert!(minions["rows"].as_array().unwrap().iter().any(|r| r["id"] == "red-x" && r["origin"] == "user"));

    // Remove: a preset member is refused, a user minion gets a card and stays until the yes.
    assert!(chief.run(&call("propose_remove_minion", json!({"id": "chief"}))).result.starts_with("error:"));
    assert!(rx.try_recv().is_err());
    let ran = chief.run(&call("propose_remove_minion", json!({"id": "red-x"}))).result;
    assert!(ran.contains("\"ok\":true"), "{ran}");
    let ActorMsg::Proposal { note, .. } = rx.try_recv().expect("the card") else { panic!("not a proposal") };
    assert_eq!((note.what.as_str(), note.draft["id"].as_str()), ("remove", Some("red-x")));
    assert!(read_store_file(&tmp, "security", "minions.toml").unwrap().contains("red-x"), "nothing is deleted yet");
    let (frames, told) = book.decide_noting(&note.id, true, &note.base_revision);
    assert_eq!((outcome(&frames).as_str(), told.as_deref()), ("saved", Some("user saved red-x")));
    assert!(!read_store_file(&tmp, "security", "minions.toml").unwrap_or_default().contains("red-x"));
}

#[test]
fn a_model_is_found_by_id_model_id_or_name_in_any_case_and_a_bad_one_lists_the_valid_ids() {
    let tmp = Tmp::new("tolerant");
    let book = book(&tmp, "security");
    for said in ["m2", "M2", "strong-1", "STRONG-1", "Strong", "strong"] {
        let mut d = draft("red-t", "red");
        d.work_model = Some(said.into());
        let p = book.propose_minion_for(&d, true).unwrap_or_else(|e| panic!("{said}: {e}"));
        book.decide(&p.note.id, false, "");
    }
    let mut d = draft("red-t", "red");
    d.chat_model = Some("nonesuch".into());
    let why = book.propose_minion_for(&d, true).unwrap_err();
    assert!(why.contains("nonesuch") && why.contains("m1") && why.contains("m2"), "{why}");
    assert!(book.propose_model("red", "work", "Nope").unwrap_err().contains("Valid ids"));
}

// ---- security: a user red lane -------------------------------------------------------------

#[test]
fn red_x_gets_reds_tools_minus_the_narrowed_ones_and_is_routed_to_probe() {
    use crate::room::work::{Caller, Effect};
    let tmp = Tmp::new("red-x");
    let book = book(&tmp, "security");
    let mut d = draft("red-x", "red");
    d.tools = Some(vec!["read".into(), "grep".into()]);
    assert_eq!(outcome(&save(&book, &d)), "saved");
    let registry = book.registry_snapshot();
    let x = registry.avatar("red-x").expect("red-x");
    assert_eq!(x.role, "red", "the role comes from the kind");
    let red_tools: Vec<&str> = registry.role("red").unwrap().tools.iter().map(|t| t.name.as_str()).collect();
    let allowed = x.tool_allow.as_ref().expect("narrowed");
    assert!(allowed.contains("read") && allowed.contains("grep") && allowed.contains("group_task_complete"));
    assert!(red_tools.contains(&"bash") && !allowed.contains("bash"), "narrowed away");

    // The coordinator routes a probe to it exactly as to Lab Red.
    let shelf = Arc::new(crate::room::shelf::Shelf::open_in_memory().unwrap());
    let co = crate::room::work::Coordinator::new(crate::room::work::WorkStore::open_in_memory().unwrap(), shelf, book.registry_handle());
    let out = co.call(
        &Caller::Chief,
        "group_delegate",
        &json!({ "goal_key": "g1", "goal": "Scan", "dispatch_key": "d1", "assignments": [{ "avatar": "red-x", "kind": "probe", "prompt": "billing" }] }),
    );
    assert!(out.effects.iter().any(|e| matches!(e, Effect::StartLane { assignment, .. } if assignment.avatar == "red-x" && assignment.kind == crate::room::types::AssignmentKind::Probe)), "{:?}", out.value);
}

// ---- end to end: a chief's tool call through a running actor --------------------------------

struct ScriptedChief {
    replies: std::sync::Mutex<std::collections::VecDeque<crate::room::lane::ModelReply>>,
    inputs: Arc<std::sync::Mutex<Vec<String>>>,
}

impl crate::room::lane::ModelClient for ScriptedChief {
    fn stream<'a>(&'a self, request: crate::room::lane::ModelRequest) -> futures_util::future::BoxFuture<'a, crate::room::lane::ModelReply> {
        let last_user = request.history.iter().rev().find(|m| m.role == crate::dto::chat::Role::User).map(|m| m.content.clone()).unwrap_or_default();
        self.inputs.lock().unwrap().push(last_user);
        let reply = self.replies.lock().unwrap().pop_front().unwrap_or_else(|| crate::room::lane::ModelReply { text: "ok".into(), ..Default::default() });
        Box::pin(async move { reply })
    }
}

#[tokio::test]
async fn a_chief_that_vibe_defines_a_minion_only_gets_a_card_and_hears_the_answer() {
    use crate::room::actor::{spawn_room, RoomConfig};
    use crate::room::lane::ModelReply;
    let tmp = Tmp::new("e2e");
    let book = book(&tmp, "security");
    let registry = book.registry_handle();
    let shelf = Arc::new(crate::room::shelf::Shelf::open_in_memory().unwrap());
    let co = Arc::new(crate::room::work::Coordinator::new(crate::room::work::WorkStore::open_in_memory().unwrap(), Arc::clone(&shelf), Arc::clone(&registry)));
    let inputs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let model = Arc::new(ScriptedChief {
        replies: std::sync::Mutex::new(
            vec![
                // The first draft breaks a rule; the chief repairs it from the tool's answer.
                ModelReply { text: "Adding her.".into(), tool_calls: vec![call("propose_minion", json!({"id": "mia", "kind": "red"}))], ..Default::default() },
                ModelReply { text: "Retrying.".into(), tool_calls: vec![call("propose_minion", json!({"id": "red-mia", "kind": "red", "brief": "SQL migrations only."}))], ..Default::default() },
                ModelReply { text: "Waiting for your answer.".into(), ..Default::default() },
            ]
            .into(),
        ),
        inputs: Arc::clone(&inputs),
    });
    let config = RoomConfig::default();
    config.proposer.set(book.clone());
    let mut handle = spawn_room(co, shelf, registry, model, Arc::new(NoHost), config);
    handle.to_actor.send(ActorMsg::User("add a red lane that only does SQL migrations, call her mia".into())).unwrap();
    let mut results = Vec::new();
    let note = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(8), handle.events.recv()).await.expect("timed out").expect("room closed") {
            RoomEvent::Part { part: crate::room::actor::LanePart::ToolResult { result, .. }, .. } => results.push(result),
            RoomEvent::Proposal(note) => break note,
            _ => {}
        }
    };
    while let Ok(Some(event)) = tokio::time::timeout(std::time::Duration::from_millis(300), handle.events.recv()).await {
        if let RoomEvent::Part { part: crate::room::actor::LanePart::ToolResult { result, .. }, .. } = event {
            results.push(result);
        }
    }
    assert!(results.iter().any(|r| r.contains("Name must be red-<name>.")), "the chief saw why: {results:?}");
    assert_eq!((note.what.as_str(), note.draft["id"].as_str()), ("minion", Some("red-mia")));
    assert!(read_store_file(&tmp, "security", "minions.toml").is_none(), "the card is only a question");

    // Yes: the store is written by the user's decision, and the chief hears it as its next input.
    let (frames, told) = book.decide_noting(&note.id, true, &note.base_revision);
    assert_eq!(outcome(&frames), "saved");
    handle.to_actor.send(ActorMsg::TellChief(told.expect("the chief is told"))).unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
    while !inputs.lock().unwrap().iter().any(|t| t.contains("user saved red-mia")) {
        assert!(tokio::time::Instant::now() < deadline, "the chief never heard the answer: {:?}", inputs.lock().unwrap());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(read_store_file(&tmp, "security", "minions.toml").unwrap().contains("red-mia"));
}

#[tokio::test]
async fn focus_is_saved_listed_and_read_by_the_chief_and_only_the_chief() {
    let tmp = Tmp::new("focus");
    let book = book(&tmp, "security");
    let slot = ProposerSlot::default();
    slot.set(book.clone());
    let (chief, _rx) = router(&book, slot.clone(), true);
    let mut d = draft("red-x", "red");
    d.focus = Some("  frontend: React/TS, UI ".into());
    d.brief = Some("Only billing.".into());
    assert_eq!(outcome(&save(&book, &d)), "saved");
    let mut d2 = draft("red-y", "red");
    d2.brief = Some("\n  Billing API only.\nmore".into());
    assert_eq!(outcome(&save(&book, &d2)), "saved");

    // The store keeps the focus, and the edit card gets the stored one (not the brief fallback).
    let stored = read_store_file(&tmp, "security", "minions.toml").unwrap();
    assert!(stored.contains("focus = ") && stored.contains("frontend: React/TS, UI"), "{stored}");
    assert_eq!(book.get_minion("red-x"), Ok(RoomServer::Minion { id: "red-x".into(), brief: "Only billing.".into(), focus: Some("frontend: React/TS, UI".into()), tools: None, shelf: None }));
    assert!(matches!(book.get_minion("red-y"), Ok(RoomServer::Minion { focus: None, .. })));

    // list_minions rows carry the effective focus.
    let (rows, _, _) = page(&book, 0);
    let focus = |id: &str| rows.iter().find(|r| r.id == id).map(|r| r.focus.clone());
    assert_eq!(focus("red-x").as_deref(), Some("frontend: React/TS, UI"));
    assert_eq!(focus("red-y").as_deref(), Some("Billing API only."));
    assert!(focus("researcher").is_some_and(|f| f.contains("research")));
    assert_eq!(focus("chief").as_deref(), Some(""));
    let listed: serde_json::Value = serde_json::from_str(&chief.run(&call("list_minions", json!({}))).result).expect("json");
    assert!(listed["rows"].as_array().unwrap().iter().any(|r| r["id"] == "red-x" && r["focus"] == "frontend: React/TS, UI"));

    // read_minion_brief: a user lane gives its full brief, a built-in lane its role focus.
    assert!(chief.advertised().iter().any(|t| t.name == "read_minion_brief"));
    let user: serde_json::Value = serde_json::from_str(&chief.run(&call("read_minion_brief", json!({"id": "red-y"}))).result).expect("json");
    assert_eq!((user["origin"].as_str(), user["kind"].as_str(), user["focus"].as_str(), user["brief"].as_str()), (Some("user"), Some("red"), Some("Billing API only."), Some("\n  Billing API only.\nmore")));
    let built: serde_json::Value = serde_json::from_str(&chief.run(&call("read_minion_brief", json!({"id": "researcher"}))).result).expect("json");
    assert_eq!((built["origin"].as_str(), built["kind"].as_str()), (Some("preset"), Some("researcher")));
    assert!(built["focus"].as_str().unwrap().contains("research") && built.get("brief").is_none());
    let unknown = chief.run(&call("read_minion_brief", json!({"id": "nobody"}))).result;
    assert!(unknown.starts_with("error:") && unknown.contains("No lane called nobody"), "{unknown}");

    // Not for other lanes, and not in a room with no proposer.
    let (other, _) = router(&book, slot, false);
    assert!(!other.advertised().iter().any(|t| t.name == "read_minion_brief"));
    assert!(other.run(&call("read_minion_brief", json!({"id": "red-y"}))).result.contains("not available to this lane"));
    assert!(router(&book, ProposerSlot::default(), true).0.run(&call("read_minion_brief", json!({"id": "red-y"}))).result.contains("not available"));
}

#[test]
fn a_bad_focus_is_refused_on_the_focus_field_and_the_propose_card_carries_it() {
    let tmp = Tmp::new("focusbad");
    let book = book(&tmp, "security");
    let mut d = draft("red-x", "red");
    d.focus = Some("a\nb".into());
    let RoomServer::DraftCheck { ok, errors, .. } = book.check_minion_draft(&d) else { panic!("not a check") };
    assert!(!ok && errors.iter().any(|e| e.field == "focus"), "{errors:?}");
    assert!(book.propose_minion_for(&d, true).is_err());
    d.focus = Some("web only".into());
    let p = book.propose_minion_for(&d, true).expect("proposal");
    assert_eq!(p.note.draft["focus"], "web only");
}

#[test]
fn a_huge_brief_is_cut_for_the_chief_and_flagged() {
    let tmp = Tmp::new("brief-cap");
    let book = book(&tmp, "security");
    let text = format!("schema = 1\npreset = \"security\"\n[[minion]]\nid = \"red-big\"\nkind = \"red\"\ncreated = \"2026-01-01T00:00:00Z\"\nbrief = \"{}\"\n", "é".repeat(1 << 16));
    write_store_file(&tmp, "security", "minions.toml", &text);
    book.reload_registry();
    let v: serde_json::Value = serde_json::from_str(&book.read_minion_brief_json("red-big").unwrap()).unwrap();
    assert_eq!(v["truncated"], true);
    assert_eq!(v["brief_bytes"], (1 << 16) * 2);
    assert!(v["brief"].as_str().unwrap().len() <= 16 * 1024);
}
