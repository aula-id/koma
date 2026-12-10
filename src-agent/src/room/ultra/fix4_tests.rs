//! Fix round 4: scouting needs no goal and is seen, progress is told as it happens, a task shows what it
//! cost, research reports are on the shelf, and the status says whether anything can land.

use std::time::Duration;

use futures_util::future::BoxFuture;

use super::gate_tests::{drive, ok, start, three_edits, three_tasks, PASSING};
use super::swarm::{self, SwarmStatus};
use super::*;
use crate::room::actor::{spawn_room, ActorMsg, NoBuiltins, RoomConfig, RoomEvent, RoomHandle};
use crate::room::lane::{ModelClient, ModelReply, ModelRequest, Usage};
use crate::room::policy::checklist::REFUSAL;
use crate::room::work::Effect;

fn delegate(r: &Rig, avatar: &str, key: &str, prompt: &str) -> crate::room::work::ToolOutcome {
    r.co.call(
        &Caller::Chief,
        "group_delegate",
        &json!({ "goal_key": "scout", "goal": "look around", "dispatch_key": key, "assignments": [{ "avatar": avatar, "kind": "investigation", "prompt": prompt }] }),
    )
}

fn swarm_of(r: &Rig) -> SwarmStatus {
    r.co.swarm_status().map(|s| *s).expect("a swarm")
}

fn one() -> Value {
    json!([{ "id": "t1", "title": "first", "spec": "do the first thing", "owned_paths": ["src/one"] }])
}

fn room_notes(effects: &[Effect]) -> Vec<String> {
    effects.iter().filter_map(|e| match e { Effect::Visible { author, text, .. } if author == "room" => Some(text.clone()), _ => None }).collect()
}

// ---- 1. scouting needs no goal ----

#[test]
fn with_no_goal_a_scouting_run_is_accepted_and_starts_but_put_plan_is_still_refused() {
    let mut r = rig("fix4-nogoal");
    assert!(r.co.checklist_refusal(None, &[K::Code]).is_some(), "no goal is set");
    let out = delegate(&r, "coder-alice", "d1", "Map the repo layout\nand say where auth lives");
    assert!(out.value.get("error").is_none(), "{}", out.value);
    assert!(out.effects.iter().any(|e| matches!(e, Effect::StartLane { assignment, .. } if assignment.kind == K::Investigation)), "the run starts");
    r.apply(out.effects);
    assert_eq!(r.started.len(), 1);
    assert_eq!(r.plan(one()), json!({ "error": REFUSAL }));
    assert!(r.tasks().is_empty() && r.rows().is_empty());
}

#[test]
fn the_prompts_tell_the_chief_that_scouting_needs_no_goal() {
    let tree = crate::room::registry::source::embedded_tree("ultracode");
    let no_goal = &tree["prompts/chief_no_goal.md"];
    assert!(!no_goal.contains("put_plan and the coders are not available"), "{no_goal}");
    assert!(no_goal.contains("read-only scouting") && no_goal.contains("never propose one just to explore"), "{no_goal}");
    let tools = &tree["roles/chief/tools.toml"];
    assert!(!tools.contains("put_plan and the coders are not available"));
    assert!(tools.contains("needs no goal") && tools.contains("scouting needs no goal"));
    let chief = &tree["roles/chief/prompt.md"];
    assert!(chief.contains("Scouting needs no goal"));
    // After scouting the coders shelve the takeaways, in both presets.
    assert!(tree["roles/coder/prompt.md"].contains("2 to 5 key takeaways"));
    let casual = crate::room::registry::source::embedded_tree("casual");
    assert!(casual["roles/coder/prompt.md"].contains("2 to 5 key takeaways"));
    assert!(casual["roles/chief/prompt.md"].contains("2 to 5 key takeaways"));
}

// ---- 2. scouting is visible in the status ----

#[test]
fn the_swarm_status_lists_scouting_newest_first_with_its_state() {
    let mut r = rig("fix4-scouts");
    assert!(swarm_of(&r).scouts.is_empty());
    assert!(!serde_json::to_string(&swarm_of(&r)).unwrap().contains("scouts"), "left out when empty");
    let long = format!("{}\nsecond line", "x".repeat(200));
    let a = delegate(&r, "coder-alice", "d1", "Map the gateway");
    r.apply(a.effects.clone());
    let b = delegate(&r, "coder-bob", "d2", &long);
    r.apply(b.effects.clone());
    let s = swarm_of(&r);
    assert_eq!(s.scouts.len(), 2);
    assert_eq!((s.scouts[0].avatar.as_str(), s.scouts[0].status.as_str()), ("coder-bob", "running"), "newest first");
    assert_eq!(s.scouts[0].summary.chars().count(), swarm::SCOUT_SUMMARY_MAX, "the first line, cut");
    assert!(s.scouts[0].summary.ends_with('…') && !s.scouts[0].summary.contains("second"));
    assert_eq!((s.scouts[1].avatar.as_str(), s.scouts[1].summary.as_str()), ("coder-alice", "Map the gateway"));
    // Alice finishes; Bob's run fails.
    let work = r.co.active_work().expect("work");
    let alice = work.assignments.iter().find(|x| x.avatar == "coder-alice").unwrap().clone();
    let bob = work.assignments.iter().find(|x| x.avatar == "coder-bob").unwrap().clone();
    r.co.store().with_tx(|c| crate::room::work::store::set_assignment_status(c, &alice.id, S::Completed)).unwrap();
    r.co.store().with_tx(|c| crate::room::work::store::set_assignment_status(c, &bob.id, S::Failed)).unwrap();
    let s = swarm_of(&r);
    assert_eq!(s.scouts[0].status, "failed");
    assert_eq!(s.scouts[1].status, "done");
    let json = serde_json::to_value(&s).unwrap();
    assert_eq!(json["scouts"][1], json!({ "avatar": "coder-alice", "summary": "Map the gateway", "status": "done" }));
}

#[test]
fn scouting_in_the_status_is_capped_at_twenty() {
    let mut r = rig("fix4-cap");
    for i in 0..25 {
        let out = delegate(&r, "coder-alice", &format!("d{i}"), &format!("look {i}"));
        r.apply(out.effects);
        let work = r.co.active_work().expect("work");
        let a = work.assignments.last().unwrap().clone();
        r.co.store().with_tx(|c| crate::room::work::store::set_assignment_status(c, &a.id, S::Completed)).unwrap();
    }
    let s = swarm_of(&r);
    assert_eq!(s.scouts.len(), swarm::SCOUT_WINDOW);
    assert_eq!(s.scouts[0].summary, "look 24");
}

// ---- 3. progress notes ----

#[test]
fn scouting_says_when_it_starts_and_when_it_finishes() {
    let r = rig("fix4-scout-notes");
    let out = delegate(&r, "coder-alice", "d1", "Map the gateway\nmore");
    assert_eq!(room_notes(&out.effects), ["Alice is scouting: Map the gateway"]);
    let work = r.co.active_work().expect("work");
    let a = work.assignments[0].clone();
    let done = r.co.call(&Caller::Lane { avatar: a.avatar.clone(), assignment_id: a.id.clone() }, "group_task_complete", &json!({ "result": "found it", "outcome": "passed", "references": [] }));
    assert_eq!(room_notes(&done.effects), ["Alice finished scouting"]);
}

#[test]
fn every_step_of_a_goal_is_told_in_order_and_the_end_says_land() {
    let mut r = rig("fix4-notes");
    r.set_target();
    start(&mut r, three_tasks(), PASSING);
    drive(&mut r, &three_edits, "t2", &[]);
    let notes = r.notes.clone();
    let at = |text: &str| notes.iter().position(|n| n == text).unwrap_or_else(|| panic!("no note {text:?} in {notes:#?}"));
    assert!(at("Alice started t1") < at("t1 committed, now in review"));
    assert!(at("t1 committed, now in review") < at("t1 passed review"));
    assert!(at("t1 passed review") < at("t1 tests passed"));
    assert!(at("t1 tests passed") < at("t1 integrated · 1/3"));
    assert!(notes.contains(&"t2 needs changes from review".to_string()), "{notes:#?}");
    assert_eq!(notes.iter().filter(|n| n.contains("integrated ·")).count(), 3);
    assert!(notes.iter().any(|n| n == "t3 integrated · 3/3"));
    assert_eq!(notes.last().map(String::as_str), Some("All 3 tasks integrated. /land when you're ready."));
    // One repo: no repo in a note.
    assert!(!notes.iter().any(|n| n.contains('(')), "{notes:#?}");
}

#[test]
fn a_failing_test_run_is_told_and_a_repo_is_named_only_with_several() {
    let mut r = rig("fix4-testfail");
    r.set_target();
    start(&mut r, one(), "git cat-file -e HEAD:NOPE.md");
    for _ in 0..30 {
        r.settle();
        let t = r.task("t1");
        match t.phase.as_str() {
            phase::CODING | phase::REWORK if super::gate_tests::pending_of(&r, "t1", K::Code).is_some() => r.code("t1", &[("src/one/x.txt", "x\n")]),
            phase::REVIEW if super::gate_tests::pending_of(&r, "t1", K::Review).is_some() => {
                r.review("t1", "approve", &[]);
            }
            _ => {}
        }
        if r.notes.iter().any(|n| n == "t1 tests failed") {
            break;
        }
    }
    assert!(r.notes.iter().any(|n| n == "t1 tests failed"), "{:#?}", r.notes);
    assert!(!r.notes.iter().any(|n| n.contains("t1 tests passed")));

    let mut m = rig_multi("fix4-multi", &["app", "api"]);
    m.set_target();
    let tasks = json!([
        { "id": "m1", "title": "app", "spec": "s", "owned_paths": ["app/src"], "repo": "app" },
        { "id": "m2", "title": "api", "spec": "s", "owned_paths": ["api/src"], "repo": "api" },
    ]);
    ok(&m.plan_args(json!({ "key": "plan/g1", "goal": "g", "tasks": tasks, "test_commands": { "app": PASSING, "api": PASSING }, "expected_revision": 0 })));
    m.settle();
    assert!(m.notes.iter().any(|n| n == "Alice started m1 (app)"), "{:#?}", m.notes);
    assert!(m.notes.iter().any(|n| n.ends_with("started m2 (api)")), "{:#?}", m.notes);
}

// ---- 6. nothing to land ----

#[test]
fn the_status_says_when_there_is_nothing_to_land() {
    let mut r = rig("fix4-landable");
    assert!(!swarm_of(&r).landable, "no plan");
    r.set_target();
    start(&mut r, one(), PASSING);
    assert!(!swarm_of(&r).landable, "planned, nothing integrated");
    drive(&mut r, &|_, _| vec![("src/one/x.txt".into(), "x\n".into())], "", &[]);
    assert_eq!(r.task("t1").phase, phase::INTEGRATED);
    let s = swarm_of(&r);
    assert!(s.landable);
    assert_eq!(serde_json::to_value(&s).unwrap()["landable"], true);
    let fx = r.co.land(true).expect("land");
    r.apply(fx);
    assert!(!swarm_of(&r).landable, "landed");
    assert_eq!(serde_json::to_value(swarm_of(&r)).unwrap()["landable"], false, "a plain false is on the wire");
}

#[test]
fn a_dropped_goal_cannot_land() {
    let mut r = rig("fix4-dropped");
    r.set_target();
    start(&mut r, one(), PASSING);
    drive(&mut r, &|_, _| vec![("src/one/x.txt".into(), "x\n".into())], "", &[]);
    assert!(swarm_of(&r).landable);
    r.co.store().with_tx(super::goal::settle_dropped).unwrap();
    assert!(!swarm_of(&r).landable);
}

// ---- 5. reports on the shelf ----

#[test]
fn shelf_find_and_get_cover_reports_and_label_them() {
    let shelf = crate::room::shelf::Shelf::open_in_memory().expect("shelf");
    let allow: Vec<String> = ["shelf_put", "shelf_find", "shelf_get", "put_result"].iter().map(|s| s.to_string()).collect();
    shelf.call_as(&allow, "shelf_put", &json!({ "kind": "pattern", "title": "Gateway routing note", "body": "routes live in router.rs", "author": "coder-alice" })).expect("note");
    shelf.call_as(&allow, "put_result", &json!({ "key": "results/gateway-map", "title": "Gateway codebase map", "body": "The gateway routes requests from router.rs to handlers.", "expected_revision": 0 })).expect("report");
    let found = shelf.call_as(&allow, "shelf_find", &json!({ "query": "gateway" })).expect("find");
    let hits = found["notes"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{found}");
    let report = hits.iter().find(|h| h["key"] == "results/gateway-map").expect("the report");
    let note = hits.iter().find(|h| h["key"].as_str().unwrap().starts_with("kb/")).expect("the note");
    assert_eq!((report["type"].as_str(), note["type"].as_str()), (Some("report"), Some("note")));
    assert!(report["snippet"].as_str().unwrap().contains("routes requests"));
    // A kind filter is about notes only.
    let notes_only = shelf.call_as(&allow, "shelf_find", &json!({ "query": "gateway", "kind": "pattern" })).expect("find");
    assert_eq!(notes_only["notes"].as_array().unwrap().len(), 1);
    // shelf_get reads the report whole.
    let got = shelf.call_as(&allow, "shelf_get", &json!({ "key": "results/gateway-map" })).expect("get");
    assert_eq!((got["type"].as_str(), got["title"].as_str()), (Some("report"), Some("Gateway codebase map")));
    assert!(got["body"].as_str().unwrap().contains("router.rs"));
    assert!(shelf.call_as(&allow, "shelf_get", &json!({ "key": "results/missing" })).is_err());
    // A second report is found by words in its body.
    shelf.call_as(&allow, "put_result", &json!({ "key": "results/billing-map", "title": "Billing flow", "body": "invoices are built in billing.rs", "expected_revision": 0 })).expect("report");
    let found = shelf.call_as(&allow, "shelf_find", &json!({ "query": "invoices" })).expect("find");
    assert_eq!(found["notes"][0]["key"], "results/billing-map");
}

// ---- the actor: live status and per-task cost ----

struct Spender;

impl ModelClient for Spender {
    fn stream<'a>(&'a self, request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        let work = request.avatar.starts_with("coder");
        Box::pin(async move { ModelReply { text: "ok".into(), usage: work.then_some(Usage { prompt_tokens: 100, completion_tokens: 20, cost: 0.25 }), ..Default::default() } })
    }
}

async fn status_where(handle: &mut RoomHandle, want: impl Fn(&crate::room::actor::StatusSnapshot) -> bool) -> crate::room::actor::StatusSnapshot {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let _ = handle.to_actor.send(ActorMsg::Resync);
        let _ = handle.to_actor.send(ActorMsg::Tick);
        match tokio::time::timeout(Duration::from_millis(100), handle.events.recv()).await {
            Ok(Some(RoomEvent::Status(s))) if want(&s) => return s,
            Ok(None) => panic!("the room closed"),
            _ => {}
        }
        assert!(tokio::time::Instant::now() < deadline, "no such status");
    }
}

#[tokio::test]
async fn what_a_coder_spends_on_a_task_shows_on_that_task_even_after_the_goal_finished() {
    let mut r = rig("fix4-cost");
    r.set_target();
    start(&mut r, one(), PASSING);
    r.settle();
    assert_eq!(r.task("t1").phase, phase::CODING, "the coder holds t1");
    let registry = Arc::new(crate::room::registry::RegistryHandle::from_registry(r.co.registry_for_tests().as_ref().clone()));
    let config = RoomConfig { git: Some(r.room.clone()), workspace: Some(r.repo.clone()), ..RoomConfig::default() };
    // The room starts again over the plan: the coder's pending run resumes and the model charges for it.
    let mut handle = spawn_room(Arc::clone(&r.co), r.co.shelf_for_tests(), registry, Arc::new(Spender), Arc::new(NoBuiltins), config);
    let s = status_where(&mut handle, |s| s.swarm.as_ref().is_some_and(|w| w.tasks.iter().any(|t| t.id == "t1" && t.spend_usd > 0.0))).await;
    let t1 = s.swarm.unwrap().tasks.into_iter().find(|t| t.id == "t1").unwrap();
    assert!(t1.spend_usd > 0.0, "{t1:?}");
    // The goal finishes: nothing is active any more, and the task still shows what it cost.
    let work = r.co.active_work().expect("work");
    r.co.store().with_tx(|c| crate::room::work::store::set_work_status(c, &work.id, crate::room::types::WorkStatus::Completed, Some("done"))).unwrap();
    assert!(r.co.active_work().is_none());
    // Statuses sent before the change are stale: read only what the room says now.
    tokio::time::sleep(Duration::from_millis(100)).await;
    while handle.events.try_recv().is_ok() {}
    let after = status_where(&mut handle, |s| s.swarm.is_some()).await;
    let t1_after = after.swarm.unwrap().tasks.into_iter().find(|t| t.id == "t1").unwrap();
    assert!(t1_after.spend_usd >= t1.spend_usd && t1_after.spend_usd > 0.0, "{t1_after:?}");
    let _ = handle.to_actor.send(ActorMsg::Shutdown);
}

#[tokio::test]
async fn a_tool_call_that_moves_the_swarm_sends_the_status_at_once_without_waiting_for_a_tick() {
    let r = rig("fix4-live");
    let registry = Arc::new(crate::room::registry::RegistryHandle::from_registry(r.co.registry_for_tests().as_ref().clone()));
    let config = RoomConfig { git: Some(r.room.clone()), workspace: Some(r.repo.clone()), ..RoomConfig::default() };
    let mut handle = spawn_room(Arc::clone(&r.co), r.co.shelf_for_tests(), registry, Arc::new(Spender), Arc::new(NoBuiltins), config);
    // Settle startup: one status answers a resync.
    handle.to_actor.send(ActorMsg::Resync).unwrap();
    loop {
        match tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await {
            Ok(Some(RoomEvent::Status(_))) => break,
            Ok(Some(_)) => {}
            other => panic!("no status: {other:?}"),
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    while handle.events.try_recv().is_ok() {}
    // No tick is sent from here on. Effects from a tool call arrive; the status follows them.
    handle.to_actor.send(ActorMsg::Effects(vec![Effect::note("w", "n1".into(), "t1 integrated · 1/1".into())])).unwrap();
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !seen.iter().any(|e: &RoomEvent| matches!(e, RoomEvent::Status(_))) {
        match tokio::time::timeout_at(deadline, handle.events.recv()).await {
            Ok(Some(e)) => seen.push(e),
            other => panic!("no status after the effects: {other:?}; saw {seen:?}"),
        }
    }
    assert!(seen.iter().any(|e| matches!(e, RoomEvent::Visible { author, text, .. } if author == "room" && text == "t1 integrated · 1/1")), "{seen:?}");
    let _ = handle.to_actor.send(ActorMsg::Shutdown);
}

#[test]
fn the_status_carries_the_machine_load_and_leaves_it_out_when_unknown() {
    let r = rig("fix4-load");
    let s = swarm_of(&r);
    let load = s.resources.clone().expect("the room fills the load in");
    assert!(load.slots > 0 && !load.low);
    assert_eq!(serde_json::to_value(&s).unwrap()["resources"]["slots"], load.slots);
    let bare = SwarmStatus::default();
    assert!(serde_json::to_value(&bare).unwrap().get("resources").is_none(), "no load, no field");
}
