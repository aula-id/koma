//! The goal slot and the gate: the chief is a normal agent with no goal, team machinery waits for the
//! user's yes, only a user frame with a daemon token fills the slot, and a goal that is over takes no plan.

use std::sync::Mutex;
use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio::sync::mpsc::unbounded_channel;

use super::gate_tests::{drive, ok, start, three_edits, three_tasks, PASSING};
use super::goal::{self, GoalDraft, GoalState, Pending, TokenBook};
use super::*;
use crate::dto::chat::{FunctionCall, ToolCall};
use crate::room::actor::{spawn_room, ActorMsg, BuiltinHost, LaneRef, NoBuiltins, RoomConfig, RoomEvent, RoomHandle, RoomToolRouter};
use crate::room::clerk::Clerk;
use crate::room::lane::{LaneKind, ModelClient, ModelReply, ModelRequest, ToolRouter, ToolSpec};
use crate::room::policy::target;

fn tool(name: &str, args: Value) -> ToolCall {
    ToolCall { id: format!("c-{name}"), kind: "function".into(), function: FunctionCall { name: name.into(), arguments: args.to_string() } }
}

/// A host whose tools only say what they ran.
struct Says;

impl BuiltinHost for Says {
    fn run(&self, _a: &str, _k: LaneKind, call: &ToolCall) -> String {
        format!("ran {}", call.function.name)
    }
    fn specs(&self, _k: LaneKind) -> Vec<ToolSpec> {
        ["read", "grep", "write", "edit", "delete", "bash", "cd", "bash_output", "bash_kill"]
            .iter()
            .map(|n| ToolSpec { name: n.to_string(), description: String::new(), parameters: json!({ "type": "object" }) })
            .collect()
    }
}

fn router(r: &Rig, avatar: &str, kind: LaneKind, is_chief: bool) -> (RoomToolRouter, tokio::sync::mpsc::UnboundedReceiver<ActorMsg>) {
    let (tx, rx) = unbounded_channel();
    let router = RoomToolRouter::new(
        LaneRef { avatar: avatar.into(), kind, assignment_id: None, is_chief, is_clerk: false },
        Arc::clone(&r.co),
        r.co.shelf_for_tests(),
        Arc::new(Mutex::new(Clerk::new())),
        r.co.registry_for_tests(),
        Arc::new(Says),
        tx,
    );
    (router, rx)
}

fn slot(r: &Rig) -> Option<target::Target> {
    r.co.store().with_tx(|c| Ok(target::value(c))).unwrap()
}

fn state(r: &Rig) -> GoalState {
    r.co.store().with_tx(|c| Ok(goal::state(c))).unwrap()
}

fn draft(branch: &str, scope: &[&str]) -> GoalDraft {
    GoalDraft { branch: branch.into(), scope: scope.iter().map(|s| s.to_string()).collect(), ..Default::default() }
}

// ---- a model that answers "ok" and remembers the chief's system prompts ----

struct Quiet {
    chief_systems: Arc<Mutex<Vec<String>>>,
    /// Everything the chief was sent, as one text per turn.
    chief_seen: Arc<Mutex<Vec<String>>>,
}

impl ModelClient for Quiet {
    fn stream<'a>(&'a self, request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        let system = request.history.first().map(|m| m.content.clone()).unwrap_or_default();
        if system.contains("Chief") {
            self.chief_systems.lock().unwrap().push(system);
            self.chief_seen.lock().unwrap().push(request.history.iter().map(|m| m.content.clone()).collect::<Vec<_>>().join("\n"));
        }
        Box::pin(async { ModelReply { text: "ok".into(), ..Default::default() } })
    }
}

struct Live {
    handle: RoomHandle,
    chief_systems: Arc<Mutex<Vec<String>>>,
    chief_seen: Arc<Mutex<Vec<String>>>,
}

fn spawn(r: &Rig) -> Live {
    let registry = Arc::new(crate::room::registry::RegistryHandle::from_registry(r.co.registry_for_tests().as_ref().clone()));
    let chief_systems = Arc::new(Mutex::new(Vec::new()));
    let chief_seen = Arc::new(Mutex::new(Vec::new()));
    let config = RoomConfig { git: Some(r.room.clone()), workspace: Some(r.repo.clone()), ..RoomConfig::default() };
    let handle = spawn_room(Arc::clone(&r.co), r.co.shelf_for_tests(), registry, Arc::new(Quiet { chief_systems: Arc::clone(&chief_systems), chief_seen: Arc::clone(&chief_seen) }), Arc::new(NoBuiltins), config);
    Live { handle, chief_systems, chief_seen }
}

impl Live {
    fn send(&self, msg: ActorMsg) {
        self.handle.to_actor.send(msg).expect("actor alive");
    }

    async fn wait(&mut self, label: &str, mut want: impl FnMut(&RoomEvent) -> bool) -> RoomEvent {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut seen = Vec::new();
        loop {
            match tokio::time::timeout_at(deadline, self.handle.events.recv()).await {
                Ok(Some(event)) if want(&event) => return event,
                Ok(Some(event)) => seen.push(event),
                Ok(None) => panic!("{label}: the room closed; saw {seen:?}"),
                Err(_) => panic!("{label}: timed out; saw {seen:?}"),
            }
        }
    }

    async fn proposal(&mut self) -> goal::GoalPreview {
        match self.wait("a goal proposal", |e| matches!(e, RoomEvent::GoalProposal(_))).await {
            RoomEvent::GoalProposal(p) => *p,
            _ => unreachable!(),
        }
    }
}

// ---- the gate ----

#[tokio::test]
async fn chief_edits_and_runs_with_no_goal() {
    let r = rig("goal-chief");
    assert_eq!(state(&r), GoalState::None);
    let (chief, _rx) = router(&r, "chief", LaneKind::Chat, true);
    let offered: Vec<String> = chief.advertised().into_iter().map(|t| t.name).collect();
    for name in ["write", "edit", "delete", "bash", "cd", "bash_output", "bash_kill", "propose_goal", "clear_goal", "propose_git_init"] {
        assert!(offered.iter().any(|n| n == name), "{name} is not offered to the chief: {offered:?}");
    }
    assert!(!offered.iter().any(|n| n == "ask_target_branch"), "the old target question is gone");
    for name in ["write", "edit", "delete", "bash"] {
        assert_eq!(chief.run(&tool(name, json!({}))).result, format!("ran {name}"), "{name}");
    }
    // A coder's chat lane stays read-only, goal or none.
    let (coder, _rx) = router(&r, "coder-alice", LaneKind::Chat, false);
    let refused = coder.run(&tool("write", json!({}))).result;
    assert!(refused.starts_with("Refused") || refused.starts_with("No goal yet"), "{refused}");
    // The chief's own tools never ask for a plan, so nothing was written.
    assert!(slot(&r).is_none() && r.tasks().is_empty() && r.rows().is_empty());
}

#[test]
fn team_tools_are_refused_until_the_users_yes() {
    let mut r = rig("goal-team");
    let tasks = json!([{ "id": "t1", "title": "t", "spec": "s", "owned_paths": ["src/a.txt"] }]);
    let out = r.plan(tasks.clone());
    let e = out["error"].as_str().expect("refused");
    assert!(e.contains("No goal yet") && e.contains("propose_goal") && e.contains("you can read, edit and run commands yourself"), "{e}");
    // The stepper and the journal stay inert: no task, no git op, no orphan intent.
    r.settle();
    assert!(r.tasks().is_empty() && r.rows().is_empty() && r.started.is_empty() && r.ran.is_empty());
    assert!(r.co.checklist_refusal(None, &[K::Code]).is_some());
    // The user's yes opens it.
    r.set_target();
    ok(&r.plan(tasks));
    assert_eq!(r.tasks().len(), 1);
}

#[test]
fn set_goal_rechecks_rows_and_refuses_a_repo_that_went_detached() {
    let r = rig_multi("goal-detached", &["alpha", "beta"]);
    let d = draft("feat/x", &["alpha", "beta"]);
    let p = r.co.goal_preview(&d);
    assert!(p.refusal.is_empty() && p.rows.len() == 2 && p.rows.iter().all(|row| row.ok && !row.exists && row.from == "main"), "{p:?}");
    assert!(!p.needs_default_confirm);
    assert_eq!(p.available.len(), 2);
    // Between the overlay and the yes, beta leaves its branch.
    let head = git(&r.room.env("beta").unwrap().repo, &["rev-parse", "HEAD"]);
    git(&r.room.env("beta").unwrap().repo, &["checkout", "-q", "--detach", &head]);
    let e = r.co.set_goal(&d, false).unwrap_err();
    assert!(e.contains("Switch to a branch in beta first"), "{e}");
    assert!(slot(&r).is_none(), "nothing was written");
    // An existing branch still works detached: its tip is what counts.
    let existing = draft("main", &["beta"]);
    assert!(r.co.goal_preview(&existing).needs_default_confirm, "main is the default branch");
    assert!(r.co.set_goal(&existing, false).unwrap_err().contains("default branch"));
    r.co.set_goal(&existing, true).expect("confirmed");
    let g = r.co.store().with_tx(|c| Ok(target::goal_of(c))).unwrap().expect("goal");
    assert_eq!((g.branch.as_str(), g.scope.clone()), ("main", vec!["beta".to_string()]));
    assert!(g.repos["beta"].exists && !g.repos["beta"].base_sha.is_empty());
}

#[test]
fn the_chief_can_empty_the_gate_when_idle_but_not_in_flight() {
    let mut r = rig("goal-clear");
    r.set_target();
    assert_eq!(state(&r), GoalState::Set);
    r.co.clear_goal_by_chief().expect("idle: allowed");
    assert_eq!(state(&r), GoalState::None);
    assert!(r.co.chief_git_allowed());
    r.set_target();
    ok(&r.plan(json!([{ "id": "t1", "title": "t", "spec": "s", "owned_paths": ["src/a.txt"] }])));
    assert_eq!(state(&r), GoalState::InFlight);
    let e = r.co.clear_goal_by_chief().unwrap_err();
    assert!(e.contains("GOAL_LOCKED") && e.contains("work in flight on main"), "{e}");
    assert!(slot(&r).is_some(), "still set");
    assert!(!r.co.chief_git_allowed(), "no git for the chief while work is in flight");
}

#[test]
fn propose_goal_is_refused_in_flight() {
    let mut r = rig_multi("goal-flight", &["alpha", "beta"]);
    r.set_target();
    ok(&r.plan(json!([{ "id": "ta", "title": "t", "spec": "s", "owned_paths": ["alpha/src/a"] }])));
    let (chief, mut rx) = router(&r, "chief", LaneKind::Chat, true);
    let out = chief.run(&tool("propose_goal", json!({ "repos": ["alpha"], "branch": "feat/x", "reason": "r" }))).result;
    assert!(out.contains("GOAL_LOCKED") && out.contains("landed (/land) or dropped"), "{out}");
    assert!(rx.try_recv().is_err(), "no overlay was opened");
    let out = chief.run(&tool("clear_goal", json!({ "reason": "r" }))).result;
    assert!(out.contains("GOAL_LOCKED"), "{out}");
    let p = r.co.goal_preview(&draft("feat/x", &["alpha"]));
    assert!(p.refusal.contains("GOAL_LOCKED"), "{p:?}");
    assert!(r.co.set_goal(&draft("feat/x", &["alpha"]), false).unwrap_err().contains("GOAL_LOCKED"));
}

#[test]
fn propose_goal_names_the_repos_it_cannot_find() {
    let r = rig_multi("goal-names", &["alpha", "beta"]);
    let (chief, mut rx) = router(&r, "chief", LaneKind::Chat, true);
    let out = chief.run(&tool("propose_goal", json!({ "repos": ["alpha", "nope"], "branch": "feat/x", "reason": "r" }))).result;
    assert!(out.contains("unknown repo 'nope'") && out.contains("Repos here: alpha, beta"), "{out}");
    assert!(rx.try_recv().is_err());
    let out = chief.run(&tool("propose_goal", json!({ "repos": ["*"], "branch": "feat/x", "reason": "r" }))).result;
    assert!(out.contains("\"ok\":true"), "{out}");
    match rx.try_recv().expect("the overlay opens") {
        ActorMsg::ProposeGoal { draft } => assert_eq!((draft.scope, draft.by_chief), (vec!["alpha".to_string(), "beta".to_string()], true)),
        other => panic!("{other:?}"),
    }
    // A coder never gets the tool.
    let (coder, _rx) = router(&r, "coder-alice", LaneKind::Chat, false);
    assert!(coder.run(&tool("propose_goal", json!({ "repos": ["alpha"], "branch": "x", "reason": "r" }))).result.contains("not available"));
}

#[test]
fn a_token_is_single_use_and_expires() {
    let book = TokenBook::default();
    let d = draft("feat/x", &["."]);
    let t = book.mint(Pending::Goal(d.clone()));
    assert_eq!(book.redeem(&t), Some(Pending::Goal(d.clone())));
    assert_eq!(book.redeem(&t), None, "spent");
    let old = book.mint(Pending::Goal(d.clone()));
    // A token is not a one-minute thing: it still stands after a long wait, and ends only at the safety limit.
    book.age(&old, Duration::from_secs(61));
    assert!(book.peek(&old).is_some(), "still valid after 61 seconds");
    book.age(&old, Duration::from_secs(60 * 60 * 24));
    assert_eq!(book.redeem(&old), None, "expired");
    assert_eq!(book.redeem("forged"), None);
    // A newer overlay replaces the goal tokens but not a git-init one.
    let a = book.mint(Pending::Goal(d));
    let g = book.mint(Pending::GitInit { dir: "x".into(), path: "/x".into() });
    book.drop_goals();
    assert_eq!((book.redeem(&a), book.redeem(&g).is_some()), (None, true));
}

#[tokio::test]
async fn propose_goal_opens_a_prefilled_proposal_and_only_set_goal_with_its_token_fills_the_slot() {
    let r = rig_multi("goal-live", &["alpha", "beta"]);
    let mut live = spawn(&r);
    live.send(ActorMsg::ProposeGoal { draft: GoalDraft { branch: "feat/x".into(), scope: vec!["alpha".into(), "beta".into()], reason: "do the thing".into(), by_chief: false } });
    let p = live.proposal().await;
    assert!(p.by_chief && p.reason == "do the thing" && p.branch == "feat/x", "{p:?}");
    assert_eq!(p.rows.iter().map(|row| (row.short.as_str(), row.ok, row.exists)).collect::<Vec<_>>(), [("alpha", true, false), ("beta", true, false)]);
    assert!(!p.token.is_empty() && p.refusal.is_empty());
    // Nothing the chief said or read has filled the slot.
    assert!(slot(&r).is_none());
    // A forged token does nothing.
    live.send(ActorMsg::SetGoal { token: "forged".into(), confirm_default_branch: true });
    let closed = live.wait("expired", |e| matches!(e, RoomEvent::GoalProposalClosed { .. })).await;
    assert_eq!(closed, RoomEvent::GoalProposalClosed { token: "forged".into(), outcome: "expired".into() });
    assert!(slot(&r).is_none());
    // The user's yes with the token does.
    live.send(ActorMsg::SetGoal { token: p.token.clone(), confirm_default_branch: false });
    let closed = live.wait("set", |e| matches!(e, RoomEvent::GoalProposalClosed { .. })).await;
    assert_eq!(closed, RoomEvent::GoalProposalClosed { token: p.token.clone(), outcome: "set".into() });
    let g = r.co.store().with_tx(|c| Ok(target::goal_of(c))).unwrap().expect("goal");
    assert_eq!((g.branch.as_str(), g.scope.clone()), ("feat/x", vec!["alpha".to_string(), "beta".to_string()]));
    assert_eq!(slot(&r).map(|t| t.kind).as_deref(), Some("goal"));
    // The token is spent.
    live.send(ActorMsg::SetGoal { token: p.token, confirm_default_branch: false });
    let again = live.wait("spent", |e| matches!(e, RoomEvent::GoalProposalClosed { .. })).await;
    assert!(matches!(again, RoomEvent::GoalProposalClosed { outcome, .. } if outcome == "expired"));
}

#[tokio::test]
async fn a_no_changes_nothing_and_the_overlay_follows_edits() {
    let r = rig_multi("goal-no", &["alpha", "beta"]);
    let mut live = spawn(&r);
    live.send(ActorMsg::GoalDraft { branch: "feat/x".into(), scope: vec!["alpha".into()] });
    let first = live.proposal().await;
    assert!(!first.by_chief && first.rows.len() == 1);
    // The user adds a repo: a fresh preview, a fresh token, and the old one is dead.
    live.send(ActorMsg::GoalDraft { branch: "feat/x".into(), scope: vec!["alpha".into(), "beta".into()] });
    let second = live.proposal().await;
    assert_ne!(first.token, second.token);
    assert_eq!(second.rows.len(), 2);
    live.send(ActorMsg::SetGoal { token: first.token, confirm_default_branch: false });
    live.wait("old token", |e| matches!(e, RoomEvent::GoalProposalClosed { outcome, .. } if outcome == "expired")).await;
    live.send(ActorMsg::GoalDecline { token: second.token.clone() });
    let closed = live.wait("declined", |e| matches!(e, RoomEvent::GoalProposalClosed { outcome, .. } if outcome == "declined")).await;
    assert_eq!(closed, RoomEvent::GoalProposalClosed { token: second.token.clone(), outcome: "declined".into() });
    assert!(slot(&r).is_none());
    // A declined token cannot be answered with a yes afterwards.
    live.send(ActorMsg::SetGoal { token: second.token, confirm_default_branch: true });
    live.wait("after no", |e| matches!(e, RoomEvent::GoalProposalClosed { outcome, .. } if outcome == "expired")).await;
    assert!(slot(&r).is_none());
}

#[tokio::test]
async fn target_opens_the_overlay_prefilled_from_the_one_repo() {
    let r = rig("goal-target");
    let mut live = spawn(&r);
    live.send(ActorMsg::AskTarget { reason: String::new(), by_chief: false });
    let p = live.proposal().await;
    assert_eq!((p.branch.as_str(), p.rows.len(), p.needs_default_confirm), ("main", 1, true), "{p:?}");
    assert_eq!(p.rows[0].repo, ".");
}

// ---- after a goal is over ----

#[test]
fn put_plan_is_refused_after_land_until_a_new_goal() {
    let mut r = rig("goal-settled");
    r.set_target();
    ok(&r.plan(json!([{ "id": "t1", "title": "t", "spec": "s", "owned_paths": ["src/a.txt"] }])));
    // The user drops the goal: nothing is cleaned, and no plan is taken.
    let out = r.co.drop_goal("not needed any more, thanks");
    assert!(out.result.ok, "{out:?}");
    assert_eq!(state(&r), GoalState::Settled);
    assert_eq!(r.tasks().len(), 1, "nothing was cleaned");
    assert!(r.co.chief_git_allowed());
    let e = r.plan(json!([{ "id": "t2", "title": "t", "spec": "s", "owned_paths": ["src/b.txt"] }]))["error"].as_str().expect("refused").to_string();
    assert!(e.contains("GOAL_SETTLED") && e.contains("dropped") && e.contains("propose a new goal"), "{e}");
    let addon = r.co.chief_addon();
    assert!(addon.contains("dropped, integrated work kept") && addon.contains("propose_goal"), "{addon}");
    // (A landed goal reads the same: see `fix3_tests::a_real_land_settles_the_goal`.)
    // The next goal's yes opens the gate again.
    r.co.set_goal(&draft("main", &["."]), true).expect("a new goal");
    assert_eq!(state(&r), GoalState::Set);
    ok(&r.plan_args(json!({ "key": "plan/g1", "tasks": [{ "id": "t2", "title": "t", "spec": "s", "owned_paths": ["src/b.txt"] }], "expected_revision": 1 })));
}

// ---- git init ----

#[tokio::test]
async fn git_init_needs_the_users_yes_and_the_chief_cannot_run_it() {
    let r = rig_multi("goal-init", &[]);
    let root = r.repo.clone();
    std::fs::create_dir_all(root.join("app")).unwrap();
    let (chief, mut rx) = router(&r, "chief", LaneKind::Chat, true);
    // The tool only asks.
    let out = chief.run(&tool("propose_git_init", json!({ "dir": "app", "reason": "no repo yet" }))).result;
    assert!(out.contains("\"ok\":true"), "{out}");
    assert!(!root.join("app/.git").exists(), "the chief's call ran nothing");
    let ActorMsg::ProposeGitInit { dir, .. } = rx.try_recv().expect("overlay") else { panic!("no proposal") };
    assert_eq!(dir, "app");
    // It refuses a folder that is gone, deep inside, or already a repo.
    assert!(chief.run(&tool("propose_git_init", json!({ "dir": "nope", "reason": "r" }))).result.contains("not a folder"));
    assert!(chief.run(&tool("propose_git_init", json!({ "dir": "../x", "reason": "r" }))).result.starts_with("error"));
    std::fs::create_dir_all(root.join("a/b/c")).unwrap();
    assert!(chief.run(&tool("propose_git_init", json!({ "dir": "a/b/c", "reason": "r" }))).result.contains("too deep"));
    // Only the user's frames run it: a forged token and a No do nothing.
    let mut live = spawn(&r);
    live.send(ActorMsg::GitInit { token: "forged".into(), yes: true });
    live.send(ActorMsg::ProposeGitInit { dir: "app".into(), reason: "no repo yet".into() });
    let RoomEvent::GitInitProposal { token, dir, .. } = live.wait("overlay", |e| matches!(e, RoomEvent::GitInitProposal { .. })).await else { unreachable!() };
    assert_eq!(dir, "app");
    live.send(ActorMsg::GitInit { token: token.clone(), yes: false });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!root.join("app/.git").exists(), "No ran nothing");
    // The token was spent by the No.
    live.send(ActorMsg::GitInit { token, yes: true });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!root.join("app/.git").exists());
    // A Yes runs it and the room finds the new repo.
    live.send(ActorMsg::ProposeGitInit { dir: "app".into(), reason: "no repo yet".into() });
    let RoomEvent::GitInitProposal { token, .. } = live.wait("overlay again", |e| matches!(e, RoomEvent::GitInitProposal { .. })).await else { unreachable!() };
    live.send(ActorMsg::GitInit { token, yes: true });
    live.wait("notice", |e| matches!(e, RoomEvent::Notice(t) if t.contains("Started a git repository"))).await;
    assert!(root.join("app/.git").is_dir());
    assert_eq!(r.co.room_now().map(|room| room.repos.keys().cloned().collect::<Vec<_>>()), Some(vec!["app".to_string()]));
    // It has no commits yet: it cannot be in a goal until it has one.
    let p = r.co.goal_preview(&draft("feat/x", &["app"]));
    assert!(p.refusal.contains("no commits yet"), "{p:?}");
}

// ---- the chief's prompt ----

#[tokio::test]
async fn the_chief_prompt_swaps_add_on_with_the_goal_state() {
    let mut r = rig_multi("goal-addon", &["alpha", "beta"]);
    // No goal: a normal agent, with the repos named.
    let none = r.co.chief_addon();
    assert!(none.contains("There is no goal yet") && none.contains("alpha, beta") && none.contains("propose_goal"), "{none}");
    r.set_target();
    let set = r.co.chief_addon();
    assert!(set.contains("branch main in alpha, beta") && set.contains("confirmed, no plan yet") && set.contains("no plan yet"), "{set}");
    ok(&r.plan(json!([{ "id": "ta", "title": "t", "spec": "s", "owned_paths": ["alpha/src/a"] }])));
    let flight = r.co.chief_addon();
    assert!(flight.contains("in flight (locked") && flight.contains("1 tasks, 0 integrated") && flight.contains("leave code changes to the coders") || flight.contains("Leave code changes to the coders"), "{flight}");
    assert!(!flight.contains("There is no goal yet"));

    // In a running room the system prompt carries it: the base prompt first, then the add-on of the moment.
    let r2 = rig_multi("goal-addon-live", &["alpha", "beta"]);
    let mut live = spawn(&r2);
    live.send(ActorMsg::User("hello".into()));
    live.wait("first chief turn", |e| matches!(e, RoomEvent::Chief(_))).await;
    live.send(ActorMsg::GoalDraft { branch: "feat/x".into(), scope: vec!["alpha".into()] });
    let p = live.proposal().await;
    live.send(ActorMsg::SetGoal { token: p.token, confirm_default_branch: false });
    live.wait("told", |e| matches!(e, RoomEvent::Chief(_))).await;
    let systems = live.chief_systems.lock().unwrap().clone();
    assert!(systems.len() >= 2, "{}", systems.len());
    assert!(systems[0].starts_with("You are the Chief") && systems[0].contains("There is no goal yet"), "{}", systems[0]);
    let last = systems.last().unwrap();
    assert!(last.starts_with("You are the Chief") && last.contains("Goal: branch feat/x in alpha") && !last.contains("There is no goal yet"), "{last}");
}

#[test]
fn the_shim_refuses_when_there_are_several_repos_or_a_goal_to_clean_up() {
    let r = rig_multi("goal-shim", &["alpha", "beta"]);
    let e = r.co.set_target(target::Target { kind: "branch".into(), name: Some("main".into()), ..Default::default() }, true).unwrap_err();
    assert!(e.contains("2 repos") && e.contains("confirm the goal in the terminal"), "{e}");
    assert!(slot(&r).is_none());
    let one = rig("goal-shim-one");
    one.set_target();
    assert_eq!(slot(&one).map(|t| t.kind).as_deref(), Some("branch"), "the older frame still works for one repo");
    let g = one.co.store().with_tx(|c| Ok(target::goal_of(c))).unwrap().expect("goal");
    assert_eq!((g.scope.clone(), g.repos["."].exists), (vec![".".to_string()], true));
    let _ = PASSING;
}

// ---- an open proposal is not lost ----

#[tokio::test]
async fn an_open_proposal_is_shown_again_on_reconnect_and_target_reopens_it_after_a_restart() {
    let r = rig_multi("goal-open", &["alpha", "beta"]);
    let mut live = spawn(&r);
    live.send(ActorMsg::ProposeGoal { draft: GoalDraft { branch: "feat/x".into(), scope: vec!["alpha".into()], reason: "because".into(), by_chief: false } });
    let first = live.proposal().await;
    // A terminal that connects later (or closed its panel) asks for a current picture and gets it again, same token.
    live.send(ActorMsg::Resync);
    let again = live.proposal().await;
    assert_eq!((again.token.as_str(), again.branch.as_str()), (first.token.as_str(), "feat/x"));
    // It also stands after a long wait: nothing about it ran out.
    live.send(ActorMsg::SetGoal { token: first.token.clone(), confirm_default_branch: false });
    live.wait("set", |e| matches!(e, RoomEvent::GoalProposalClosed { outcome, .. } if outcome == "set")).await;
    assert_eq!(r.co.store().with_tx(|c| Ok(target::goal_of(c))).unwrap().map(|g| g.branch), Some("feat/x".to_string()));
    // A set goal leaves nothing to resend.
    live.send(ActorMsg::Resync);
    for _ in 0..6 {
        live.send(ActorMsg::Tick);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    while let Ok(event) = live.handle.events.try_recv() {
        assert!(!matches!(event, RoomEvent::GoalProposal(_)), "{event:?}");
    }

    // A proposal nobody answered survives a restart: /target reopens it prefilled, not empty.
    let r = rig_multi("goal-open-restart", &["alpha", "beta"]);
    let mut live = spawn(&r);
    live.send(ActorMsg::ProposeGoal { draft: GoalDraft { branch: "feat/y".into(), scope: vec!["alpha".into(), "beta".into()], reason: "r".into(), by_chief: false } });
    live.proposal().await;
    let reopened = r.reopen();
    let mut live2 = spawn(&reopened);
    live2.send(ActorMsg::AskTarget { reason: String::new(), by_chief: false });
    let p = live2.proposal().await;
    assert_eq!((p.branch.as_str(), p.rows.len()), ("feat/y", 2), "{p:?}");
}

#[tokio::test]
async fn a_proposal_replaced_by_a_newer_chief_proposal_tells_the_chief() {
    let r = rig_multi("goal-replaced", &["alpha", "beta"]);
    let mut live = spawn(&r);
    live.send(ActorMsg::ProposeGoal { draft: GoalDraft { branch: "feat/a".into(), scope: vec!["alpha".into()], ..Default::default() } });
    live.proposal().await;
    live.send(ActorMsg::ProposeGoal { draft: GoalDraft { branch: "feat/b".into(), scope: vec!["beta".into()], ..Default::default() } });
    live.proposal().await;
    live.wait("the chief hears", |e| matches!(e, RoomEvent::Chief(_))).await;
    let seen = live.chief_seen.lock().unwrap().join("\n");
    assert!(seen.contains("your goal proposal was replaced by a newer one"), "{seen}");
}

#[test]
fn an_unanswered_proposal_is_kept_in_the_db() {
    let r = rig_multi("goal-saved", &["alpha", "beta"]);
    assert_eq!(r.co.goal_draft_now().branch, "");
    let d = GoalDraft { branch: "feat/z".into(), scope: vec!["beta".into()], reason: "why".into(), by_chief: true };
    r.co.save_goal_draft(&d);
    assert_eq!(r.co.goal_draft_now(), d);
    assert_eq!(r.reopen().co.goal_draft_now(), d, "it survives a restart");
}

// ---- git init stays out of folders with repos ----

#[tokio::test]
async fn propose_git_init_refuses_a_folder_that_holds_or_sits_inside_a_repo() {
    let r = rig_multi("goal-init-repos", &["alpha"]);
    let (chief, mut rx) = router(&r, "chief", LaneKind::Chat, true);
    // The root holds the repo alpha: `.` is refused.
    let out = chief.run(&tool("propose_git_init", json!({ "dir": ".", "reason": "r" }))).result;
    assert!(out.starts_with("error") && out.contains("holds a git repository"), "{out}");
    // A folder inside alpha is refused too.
    std::fs::create_dir_all(r.repo.join("alpha/sub")).unwrap();
    let out = chief.run(&tool("propose_git_init", json!({ "dir": "alpha/sub", "reason": "r" }))).result;
    assert!(out.starts_with("error"), "{out}");
    assert!(rx.try_recv().is_err(), "no overlay opened");
    // A sibling folder with no repo is fine.
    std::fs::create_dir_all(r.repo.join("other")).unwrap();
    let out = chief.run(&tool("propose_git_init", json!({ "dir": "other", "reason": "r" }))).result;
    assert!(out.contains("\"ok\":true"), "{out}");
}

// ---- the chief offers to land a finished goal ----

/// A single-repo room whose tasks are all integrated, nothing landed.
fn finished_goal(tag: &str) -> Rig {
    let mut r = rig(tag);
    r.co.set_target(target::Target { kind: "new".into(), name: Some("feat/swarm".into()), from: Some("main".into()), ..Default::default() }, false).expect("target");
    start(&mut r, three_tasks(), PASSING);
    drive(&mut r, &three_edits, "", &[]);
    r
}

async fn offer(live: &mut Live) -> (String, String) {
    match live.wait("a land offer", |e| matches!(e, RoomEvent::LandOffer { .. })).await {
        RoomEvent::LandOffer { summary, token } => (summary, token),
        _ => unreachable!(),
    }
}

#[test]
fn propose_land_is_refused_until_the_goal_is_landable_and_never_lands() {
    let mut r = rig("offer-refused");
    r.co.set_target(target::Target { kind: "new".into(), name: Some("feat/swarm".into()), from: Some("main".into()), ..Default::default() }, false).expect("target");
    let (chief, mut rx) = router(&r, "chief", LaneKind::Chat, true);
    let out = chief.run(&tool("propose_land", json!({ "summary": "done" }))).result;
    assert!(out.starts_with("error:") && out.contains("Nothing is integrated"), "{out}");
    start(&mut r, three_tasks(), PASSING);
    let out = chief.run(&tool("propose_land", json!({}))).result;
    assert!(out.starts_with("error:") && out.contains("still open") && out.contains("t1"), "{out}");
    assert!(rx.try_recv().is_err(), "no offer was made");
    drive(&mut r, &three_edits, "", &[]);
    let long = "x ".repeat(500);
    let out = chief.run(&tool("propose_land", json!({ "summary": long }))).result;
    assert!(out.contains("\"ok\":true"), "{out}");
    match rx.try_recv().expect("the offer is sent to the actor") {
        ActorMsg::ProposeLand { summary } => assert!(summary.chars().count() <= 400 && summary.starts_with("x x"), "{}", summary.len()),
        other => panic!("{other:?}"),
    }
    assert_eq!(state(&r), GoalState::InFlight, "nothing landed");
    let (coder, _rx) = router(&r, "coder-alice", LaneKind::Chat, false);
    assert!(coder.run(&tool("propose_land", json!({}))).result.contains("not available"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_land_offer_is_sent_resent_on_resync_replaced_and_closed_when_the_goal_changes() {
    let r = finished_goal("offer-frames");
    let mut live = spawn(&r);
    live.send(ActorMsg::ProposeLand { summary: "three tasks shipped".into() });
    let (summary, first) = offer(&mut live).await;
    assert_eq!(summary, "three tasks shipped");
    live.send(ActorMsg::Resync);
    let (again, token) = offer(&mut live).await;
    assert_eq!((again.as_str(), token.as_str()), ("three tasks shipped", first.as_str()), "same offer, same token");
    // A second offer replaces the first.
    live.send(ActorMsg::ProposeLand { summary: "newer".into() });
    live.wait("the old one closes", |e| matches!(e, RoomEvent::LandOfferClosed { token } if *token == first)).await;
    let (summary, second) = offer(&mut live).await;
    assert_eq!(summary, "newer");
    assert_ne!(first, second);
    // A task goes back to work: the offer no longer holds.
    r.co.store().with_tx(|c| c.execute("UPDATE ultra_tasks SET phase = 'coding' WHERE id = 't1'", []).map_err(|e| e.to_string())).unwrap();
    live.send(ActorMsg::Tick);
    live.wait("the offer closes", |e| matches!(e, RoomEvent::LandOfferClosed { token } if *token == second)).await;
    live.send(ActorMsg::Resync);
    for _ in 0..4 {
        live.send(ActorMsg::Tick);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    while let Ok(event) = live.handle.events.try_recv() {
        assert!(!matches!(event, RoomEvent::LandOffer { .. }), "a closed offer is not resent: {event:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_on_the_land_offer_leaves_the_chief_a_note_without_waking_it() {
    let r = finished_goal("offer-no");
    let mut live = spawn(&r);
    live.send(ActorMsg::ProposeLand { summary: "shipped".into() });
    let (_, token) = offer(&mut live).await;
    live.send(ActorMsg::LandOfferNo { token: "stale".into() });
    live.send(ActorMsg::LandOfferNo { token });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(live.chief_seen.lock().unwrap().is_empty(), "the note does not wake the chief");
    live.send(ActorMsg::User("hello".into()));
    live.wait("the chief answers", |e| matches!(e, RoomEvent::Chief(_))).await;
    let seen = live.chief_seen.lock().unwrap().join("\n");
    assert!(seen.contains("the user kept the work on the integration branch; /land is there later."), "{seen}");
    assert_eq!(state(&r), GoalState::InFlight, "nothing landed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn yes_on_the_land_offer_lands_through_the_same_path_as_land() {
    let r = finished_goal("offer-yes");
    let mut live = spawn(&r);
    live.send(ActorMsg::ProposeLand { summary: "shipped".into() });
    let (_, token) = offer(&mut live).await;
    // The terminal asks for the dry run as /land does, and its token goes back in the yes.
    live.send(ActorMsg::LandDryRun);
    let RoomEvent::LandDryRun(d) = live.wait("the dry run", |e| matches!(e, RoomEvent::LandDryRun(_))).await else { unreachable!() };
    assert!(d.would_land && !d.token.is_empty(), "{d:?}");
    live.send(ActorMsg::LandConfirm { token: d.token });
    live.wait("the offer closes once landed", |e| matches!(e, RoomEvent::LandOfferClosed { token: t } if *t == token)).await;
    for _ in 0..100 {
        if state(&r) == GoalState::Settled {
            return;
        }
        live.send(ActorMsg::Tick);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the goal did not settle as landed");
}
