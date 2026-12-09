//! Review fixes for the goal, the land and the plan: a real land settles the goal, a land after a `git init`
//! from no repo, a new branch starts where the user saw it, paths stay relative to their repo, and the real
//! single-repo flow through the goal overlay.

use std::time::Duration;

use futures_util::future::BoxFuture;

use super::gate_tests::{drive, int_head, ok, start, three_edits, three_tasks, PASSING};
use super::goal::{self, GoalDraft, GoalState};
use super::*;
use crate::room::actor::{spawn_room, ActorMsg, NoBuiltins, RoomConfig, RoomEvent, RoomHandle};
use crate::room::lane::{ModelClient, ModelReply, ModelRequest};
use crate::room::policy::target;
use crate::room::work::Effect;

fn state(r: &Rig) -> GoalState {
    r.co.store().with_tx(|c| Ok(goal::state(c))).unwrap()
}

fn meta(r: &Rig, key: &str) -> Option<String> {
    r.co.store().with_tx(|c| Ok(store::meta_get(c, key))).unwrap()
}

/// Run the effects of a land the way the actor does.
fn land_now(r: &mut Rig) {
    let fx = r.co.land(true).expect("land is journaled");
    r.apply(fx);
}

// ---- item 3: a real land settles the goal ----

#[test]
fn a_real_land_settles_the_goal_and_clears_a_stale_drop() {
    let mut r = rig("fix3-land");
    r.co.set_target(target::Target { kind: "new".into(), name: Some("feat/swarm".into()), from: Some("main".into()), ..Default::default() }, false).expect("target");
    start(&mut r, three_tasks(), PASSING);
    drive(&mut r, &three_edits, "t2", &[]);
    // A drop that did not stick (more work was integrated afterwards) must not outlive the land.
    r.co.store().with_tx(|c| store::meta_set(c, goal::META_GOAL_STATE, "dropped")).unwrap();
    land_now(&mut r);
    assert_eq!(meta(&r, goal::META_GOAL_STATE).as_deref(), Some("landed"));
    assert_eq!(state(&r), GoalState::Settled);
    let e = r.plan(json!([{ "id": "t9", "title": "t", "spec": "s", "owned_paths": ["src/b.txt"] }]))["error"].as_str().expect("refused").to_string();
    assert!(e.contains("GOAL_SETTLED") && e.contains("is landed"), "{e}");
    assert!(r.co.chief_addon().contains("State: landed"));
    assert!(r.co.land_dry_run().expect("dry").landed);
}

#[test]
fn work_integrated_after_a_land_is_landable_and_counts_as_unmerged() {
    let mut r = rig("fix3-after");
    r.co.set_target(target::Target { kind: "new".into(), name: Some("feat/swarm".into()), from: Some("main".into()), ..Default::default() }, false).expect("target");
    start(&mut r, three_tasks(), PASSING);
    drive(&mut r, &three_edits, "t2", &[]);
    land_now(&mut r);
    assert!(r.co.store().with_tx(land::refusal).unwrap().is_some_and(|w| w.contains("already landed")));
    // The integration branch moves on after the land.
    let env = r.env.clone();
    let int_ref = format!("refs/heads/{}", env.integration_branch());
    let tree = git(&r.repo, &["rev-parse", &format!("{int_ref}^{{tree}}")]);
    let new = git(&r.repo, &["commit-tree", &tree, "-p", &int_ref, "-m", "later"]);
    git(&r.repo, &["update-ref", &int_ref, &new]);
    r.co.store().with_tx(|c| store::repo_set(c, ".", store::RepoCol::IntHead, &new)).unwrap();
    assert_eq!(r.co.store().with_tx(land::refusal).unwrap(), None, "the new head is landable");
    let c = r.co.goal_preview(&GoalDraft { branch: "feat/next".into(), scope: vec![".".into()], ..Default::default() }).cleanup.expect("cleanup");
    assert!(c.unmerged.iter().any(|u| u.contains("integrated, not landed")), "{c:?}");
}

#[test]
fn a_goal_where_every_task_of_one_repo_was_dropped_is_landed_after_the_other_repo_lands() {
    let mut r = rig_multi("fix3-dropped", &["a", "b"]);
    r.set_target();
    ok(&r.plan_args(json!({
        "key": "plan/g1", "goal": "two", "expected_revision": 0,
        "tasks": [
            { "id": "ta", "title": "in a", "spec": "do a", "owned_paths": ["a/src/x"] },
            { "id": "tb", "title": "in b", "spec": "do b", "owned_paths": ["b/src/x"] },
        ],
        "test_commands": { "a": PASSING, "b": PASSING },
    })));
    assert!(r.co.drop_task("tb", "not needed").result.ok);
    for _ in 0..120 {
        r.settle();
        let t = r.task("ta");
        if t.phase == phase::INTEGRATED {
            break;
        }
        match t.phase.as_str() {
            phase::CODING if super::gate_tests::pending_of(&r, "ta", crate::room::types::AssignmentKind::Code).is_some() => r.code("ta", &[("src/x/f.txt", "x\n")]),
            phase::REVIEW if super::gate_tests::pending_of(&r, "ta", crate::room::types::AssignmentKind::Review).is_some() => {
                r.review("ta", "approve", &[]);
            }
            phase::TESTING if super::gate_tests::pending_of(&r, "ta", crate::room::types::AssignmentKind::Test).is_some() => super::land_multi_tests::test_pass(&mut r, "ta"),
            _ => {}
        }
    }
    assert_eq!(r.task("ta").phase, phase::INTEGRATED);
    land_now(&mut r);
    assert_eq!(state(&r), GoalState::Settled);
    // Even with the record gone, the rows alone say landed: b has nothing integrated to land.
    r.co.store().with_tx(|c| store::meta_del(c, goal::META_GOAL_STATE)).unwrap();
    assert_eq!(state(&r), GoalState::Settled);
    assert_eq!(r.co.store().with_tx(|c| Ok(goal::settled_how(c))).unwrap(), Some("landed"));
}

// ---- item 13: the older target frame starts a goal not settled ----

#[test]
fn the_older_target_frame_clears_a_stale_landed() {
    let mut r = rig("fix3-shim");
    r.co.set_target(target::Target { kind: "new".into(), name: Some("feat/swarm".into()), from: Some("main".into()), ..Default::default() }, false).expect("target");
    start(&mut r, three_tasks(), PASSING);
    drive(&mut r, &three_edits, "t2", &[]);
    land_now(&mut r);
    assert_eq!(state(&r), GoalState::Settled);
    r.co.clear_goal_by_chief().expect("the chief empties the slot");
    assert_eq!(state(&r), GoalState::None);
    r.co.set_target(target::Target { kind: "branch".into(), name: Some("main".into()), ..Default::default() }, true).expect("a new target");
    assert_eq!(state(&r), GoalState::Set, "the old land does not carry over");
    assert_eq!(meta(&r, goal::META_GOAL_STATE), None);
}

// ---- item 4: land after a git init from zero repos ----

#[test]
fn git_init_then_goal_plan_integrate_and_land_succeeds() {
    let mut r = rig_multi("fix3-init", &[]);
    assert!(r.room.repos.is_empty());
    let dir = r.repo.join("app");
    std::fs::create_dir_all(&dir).unwrap();
    init_repo_at(&dir);
    assert_eq!(r.co.rediscover(), Ok(1));
    // The rig runs git ops on its own copy of the room: bring it up to date, as the actor does from the database.
    r.room = r.co.room_now().expect("room");
    super::land_multi_tests::integrate(&mut r, &["app"]);
    let fx = r.co.land(true).expect("land is journaled: the room's repos are the live ones, not the ones at open");
    r.apply(fx);
    let env = r.room.env("app").expect("app");
    assert_eq!(git(&env.repo, &["rev-parse", "main"]), git(&env.repo, &["rev-parse", &format!("refs/heads/{}", env.integration_branch())]));
    assert_eq!(state(&r), GoalState::Settled);
}

// ---- item 6: a new branch starts where the user saw it ----

#[test]
fn a_new_branch_starts_at_the_sha_the_goal_checked() {
    let mut r = rig_multi("fix3-base", &["alpha"]);
    let seen = git(&r.room.env("alpha").unwrap().repo, &["rev-parse", "HEAD"]);
    r.co.set_goal(&GoalDraft { branch: "feat/n".into(), scope: vec!["alpha".into()], ..Default::default() }, false).expect("goal");
    // The starting branch moves before the plan is made.
    let repo = r.room.env("alpha").unwrap().repo.clone();
    std::fs::write(repo.join("later.txt"), "later\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "later"]);
    assert_ne!(git(&repo, &["rev-parse", "HEAD"]), seen);
    ok(&r.plan(json!([{ "id": "ta", "title": "t", "spec": "s", "owned_paths": ["alpha/src/a"] }])));
    let base = r.co.store().with_tx(|c| Ok(store::repo_get(c, "alpha", store::RepoCol::BaseCommit))).unwrap();
    assert_eq!(base, Some(seen));
}

// ---- item 7: paths are repo-relative once ----

#[test]
fn local_paths_keep_a_folder_named_like_the_repo() {
    let mut r = rig_multi("fix3-paths", &["app", "lib"]);
    r.set_target();
    ok(&r.plan(json!([{ "id": "ta", "title": "t", "spec": "s", "owned_paths": ["app/app/x"] }])));
    let t = r.task("ta");
    assert_eq!((t.repo.as_str(), t.owned_paths.clone(), t.local_paths()), ("app", vec!["app/x".to_string()], vec!["app/x".to_string()]));
}

// ---- item 8: a missing repo is not offered, but the wipe still reaches it ----

#[test]
fn a_missing_repo_is_not_in_the_scope_or_the_list_but_stays_for_the_wipe() {
    let r = rig_multi("fix3-missing", &["alpha", "beta"]);
    let only_alpha = {
        let mut room = r.room.clone();
        room.repos.remove("beta");
        room
    };
    r.co.store().with_tx(|c| write_room(c, &only_alpha)).unwrap();
    let now = r.co.room_now().expect("room");
    assert_eq!(now.repos.keys().cloned().collect::<Vec<_>>(), ["alpha"]);
    let p = r.co.goal_preview(&GoalDraft { branch: "feat/x".into(), scope: vec!["beta".into()], ..Default::default() });
    assert!(p.refusal.contains("no repo called beta") && p.available.iter().all(|(id, _)| id != "beta"), "{p:?}");
    let all = r.co.store().with_tx(|c| Ok(room_of_all(c))).unwrap().expect("room");
    assert_eq!(all.repos.keys().cloned().collect::<Vec<_>>(), ["alpha", "beta"]);
}

// ---- item 14: two repos' paths never clash ----

#[test]
fn the_same_path_in_another_repo_does_not_make_a_task_wait() {
    let mut r = rig_multi("fix3-order", &["a", "b"]);
    r.set_target();
    let cmds = json!({ "a": PASSING, "b": PASSING });
    ok(&r.plan_args(json!({ "key": "plan/g1", "goal": "g", "expected_revision": 0, "test_commands": cmds,
        "tasks": [
            { "id": "a0", "title": "t", "spec": "s", "owned_paths": ["a/src/q"] },
            { "id": "a1", "title": "t", "spec": "s", "owned_paths": ["a/src/x"] },
        ] })));
    r.settle();
    assert!(r.task("a0").owner.is_some() && r.task("a1").owner.is_some());
    // Two more are ready, one coder is free: b/src/x comes first by plan order, since a/src/x is another repo.
    ok(&r.plan_args(json!({ "key": "plan/g1", "goal": "g", "expected_revision": 1, "test_commands": cmds,
        "tasks": [
            { "id": "a0", "title": "t", "spec": "s", "owned_paths": ["a/src/q"] },
            { "id": "a1", "title": "t", "spec": "s", "owned_paths": ["a/src/x"] },
            { "id": "b1", "title": "t", "spec": "s", "owned_paths": ["b/src/x"] },
            { "id": "a2", "title": "t", "spec": "s", "owned_paths": ["a/src/y"] },
        ] })));
    r.settle();
    assert!(r.task("b1").owner.is_some(), "b1 was cut first");
    assert!(r.task("a2").owner.is_none(), "a2 waits for a free coder");
}

// ---- the real single-repo flow through the goal overlay ----

struct Quiet;

impl ModelClient for Quiet {
    fn stream<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        Box::pin(async { ModelReply { text: "ok".into(), ..Default::default() } })
    }
}

struct Live {
    handle: RoomHandle,
}

impl Live {
    fn send(&self, msg: ActorMsg) {
        self.handle.to_actor.send(msg).expect("actor alive");
    }

    async fn wait(&mut self, label: &str, mut want: impl FnMut(&RoomEvent) -> bool) -> RoomEvent {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let mut seen = Vec::new();
        loop {
            self.send(ActorMsg::Tick);
            match tokio::time::timeout(Duration::from_millis(50), self.handle.events.recv()).await {
                Ok(Some(event)) if want(&event) => return event,
                Ok(Some(event)) => seen.push(event),
                Ok(None) => panic!("{label}: the room closed; saw {seen:?}"),
                Err(_) => {}
            }
            assert!(tokio::time::Instant::now() < deadline, "{label}: timed out; saw {seen:?}");
        }
    }
}

#[tokio::test]
async fn single_repo_flow_through_the_overlay_propose_set_plan_integrate_land() {
    use crate::room::actor::{LaneRef, RoomToolRouter};
    use crate::room::lane::{LaneKind, ToolRouter};
    let mut r = rig("fix3-overlay");
    assert!(r.room.repos.len() == 1 && r.room.repos.contains_key(crate::room::git::DOT));
    let registry = Arc::new(crate::room::registry::RegistryHandle::from_registry(r.co.registry_for_tests().as_ref().clone()));
    let config = RoomConfig { git: Some(r.room.clone()), workspace: Some(r.repo.clone()), ..RoomConfig::default() };
    let handle = spawn_room(Arc::clone(&r.co), r.co.shelf_for_tests(), registry, Arc::new(Quiet), Arc::new(NoBuiltins), config);
    let mut live = Live { handle };
    // The chief proposes through its own tool; the room opens the overlay.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let chief = RoomToolRouter::new(
        LaneRef { avatar: "chief".into(), kind: LaneKind::Chat, assignment_id: None, is_chief: true, is_clerk: false },
        Arc::clone(&r.co),
        r.co.shelf_for_tests(),
        Arc::new(std::sync::Mutex::new(crate::room::clerk::Clerk::new())),
        r.co.registry_for_tests(),
        Arc::new(NoBuiltins),
        tx,
    );
    let out = chief
        .run(&crate::dto::chat::ToolCall {
            id: "c1".into(),
            kind: "function".into(),
            function: crate::dto::chat::FunctionCall { name: "propose_goal".into(), arguments: json!({ "repos": ["*"], "branch": "feat/overlay", "reason": "ship it" }).to_string() },
        })
        .result;
    assert!(out.contains("\"ok\":true"), "{out}");
    live.send(rx.try_recv().expect("the proposal reaches the room"));
    let RoomEvent::GoalProposal(p) = live.wait("the overlay", |e| matches!(e, RoomEvent::GoalProposal(_))).await else { unreachable!() };
    assert!(p.refusal.is_empty() && p.by_chief && p.branch == "feat/overlay", "{p:?}");
    assert_eq!(state(&r), GoalState::None, "the chief's proposal wrote nothing");
    live.send(ActorMsg::SetGoal { token: p.token.clone(), confirm_default_branch: false });
    live.wait("set", |e| matches!(e, RoomEvent::GoalProposalClosed { outcome, .. } if outcome == "set")).await;
    let _ = live.handle.to_actor.send(ActorMsg::Shutdown);
    assert_eq!(state(&r), GoalState::Set);
    // The plan, the swarm and the land, as users ran them before the overlay existed.
    start(&mut r, three_tasks(), PASSING);
    drive(&mut r, &three_edits, "t2", &[]);
    for t in r.tasks() {
        assert_eq!(t.phase, phase::INTEGRATED, "{}: {:?}", t.id, t.drop_reason);
    }
    let head = int_head(&r);
    let fx: Vec<Effect> = r.co.land(false).expect("land");
    r.apply(fx);
    assert_eq!(git(&r.repo, &["rev-parse", "feat/overlay"]).trim(), head);
    assert_eq!(git(&r.repo, &["branch", "--show-current"]).trim(), "main");
    assert_eq!(state(&r), GoalState::Settled);
}
