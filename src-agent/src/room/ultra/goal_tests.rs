//! A new goal replaces the old one: nothing is cleaned when a goal ends, the next goal's overlay lists the
//! cleanup, and one yes deletes it and sets the goal.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::future::BoxFuture;

use super::gate_tests::ok;
use super::goal::{self, CleanupProgress, GoalDraft, GoalState};
use super::*;
use crate::room::actor::{spawn_room_in, ActorMsg, NoBuiltins, RoomConfig, RoomEvent, RoomHandle};
use crate::room::lane::{ModelClient, ModelReply, ModelRequest};
use crate::room::policy::target;

fn draft(branch: &str, scope: &[&str]) -> GoalDraft {
    GoalDraft { branch: branch.into(), scope: scope.iter().map(|s| s.to_string()).collect(), ..Default::default() }
}

fn state(r: &Rig) -> GoalState {
    r.co.store().with_tx(|c| Ok(goal::state(c))).unwrap()
}

fn seq(r: &Rig) -> u64 {
    r.co.store().with_tx(|c| Ok(goal::goal_seq(c))).unwrap()
}

/// A room with two repos and a goal that planned and ran its first steps: branches and worktrees exist
/// in both repos. The lane folder holds one conversation.
fn worked_room(tag: &str) -> (Rig, PathBuf) {
    let mut r = rig_multi(tag, &["alpha", "beta"]);
    r.set_target();
    ok(&r.plan(json!([
        { "id": "ta", "title": "in alpha", "spec": "do a", "owned_paths": ["alpha/src/one"] },
        { "id": "tb", "title": "in beta", "spec": "do b", "owned_paths": ["beta/src/two"] },
    ])));
    r.settle();
    let lanes = r.root.join("lanes");
    for lane in ["chief.chat", "coder-alice.work"] {
        std::fs::create_dir_all(lanes.join(lane)).unwrap();
        std::fs::write(lanes.join(lane).join("messages.jsonl"), "{\"role\":\"user\"}\n").unwrap();
    }
    r.co.set_lanes_dir(Some(lanes.clone()));
    (r, lanes)
}

fn ultra_refs(repo: &Path) -> Vec<String> {
    git(repo, &["for-each-ref", "--format=%(refname:short)", "refs/heads/ultra"]).lines().map(str::to_string).collect()
}

fn ultra_worktrees(repo: &Path) -> usize {
    git(repo, &["worktree", "list", "--porcelain"]).lines().filter(|l| l.starts_with("worktree ") && l.contains("ultra-r00m1234-")).count()
}

/// The goal is over: dropped by the user, nothing cleaned.
fn drop_it(r: &Rig) {
    let out = r.co.drop_goal("not needed any more, thanks");
    assert!(out.result.ok, "{out:?}");
    assert_eq!(state(r), GoalState::Settled);
}

struct Quiet;

impl ModelClient for Quiet {
    fn stream<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        Box::pin(async { ModelReply { text: "ok".into(), ..Default::default() } })
    }
}

struct Live {
    handle: RoomHandle,
}

fn spawn(r: &Rig, lanes: &Path) -> Live {
    let registry = Arc::new(crate::room::registry::RegistryHandle::from_registry(r.co.registry_for_tests().as_ref().clone()));
    let config = RoomConfig { git: Some(r.room.clone()), workspace: Some(r.repo.clone()), ..RoomConfig::default() };
    let handle = spawn_room_in(Arc::clone(&r.co), r.co.shelf_for_tests(), registry, Arc::new(Quiet), Arc::new(NoBuiltins), config, Some(lanes.to_path_buf()));
    Live { handle }
}

impl Live {
    fn send(&self, msg: ActorMsg) {
        self.handle.to_actor.send(msg).expect("actor alive");
    }

    /// Tick the room until `want` shows up in its events.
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

    async fn proposal(&mut self, d: GoalDraft) -> goal::GoalPreview {
        self.send(ActorMsg::GoalDraft { branch: d.branch, scope: d.scope });
        match self.wait("a goal proposal", |e| matches!(e, RoomEvent::GoalProposal(_))).await {
            RoomEvent::GoalProposal(p) => *p,
            _ => unreachable!(),
        }
    }
}

#[test]
fn after_land_nothing_is_cleaned_and_the_chief_keeps_context() {
    let (r, lanes) = worked_room("ng-keep");
    let refs_before: Vec<_> = ["alpha", "beta"].iter().map(|n| ultra_refs(&r.room.env(n).unwrap().repo)).collect();
    // The goal lands (the user's land finished in every repo that has work).
    r.co.store()
        .with_tx(|c| {
            store::meta_set(c, goal::META_GOAL_STATE, "landed")?;
            crate::room::policy::target::unlock(c)
        })
        .unwrap();
    assert_eq!(state(&r), GoalState::Settled);
    assert_eq!(r.tasks().len(), 2, "the tasks stay");
    for (n, before) in ["alpha", "beta"].iter().zip(&refs_before) {
        assert_eq!(&ultra_refs(&r.room.env(n).unwrap().repo), before, "{n} keeps its branches");
        assert!(ultra_worktrees(&r.room.env(n).unwrap().repo) > 0, "{n} keeps its worktrees");
    }
    assert!(lanes.join("chief.chat/messages.jsonl").exists(), "the chief keeps its conversation");
    assert!(!r.co.shelf_for_tests().scan("").unwrap().is_empty(), "the shelf stays");
    let g = r.co.store().with_tx(|c| Ok(target::goal_of(c))).unwrap().expect("the goal stays in the slot");
    assert_eq!(g.branch, "main");
    let addon = r.co.chief_addon();
    assert!(addon.contains("landed") && addon.contains("cleans up this one"), "{addon}");
    assert!(r.co.chief_git_allowed());
}

#[test]
fn a_new_goal_preview_lists_worktrees_branches_tasks_context_and_shelf_in_every_old_repo() {
    let (r, _lanes) = worked_room("ng-list");
    drop_it(&r);
    let p = r.co.goal_preview(&draft("feat/next", &["alpha"]));
    assert!(p.refusal.is_empty(), "{p:?}");
    let c = p.cleanup.expect("a cleanup is listed");
    // Every repo of the old goal, not only the new scope.
    let shorts: Vec<&str> = c.repos.iter().map(|x| x.short.as_str()).collect();
    assert_eq!(shorts, ["alpha", "beta"], "{c:?}");
    for repo in &c.repos {
        assert!(repo.branches.iter().any(|b| b == "ultra/r00m1234/integration"), "{repo:?}");
        assert!(!repo.worktrees.is_empty() && repo.worktrees.iter().all(|w| w.starts_with("ultra-r00m1234-")), "{repo:?}");
    }
    assert_eq!((c.tasks, c.lanes_with_context), (2, 2));
    assert!(c.shelf_items > 0, "{c:?}");
}

#[test]
fn unmerged_work_is_named_in_the_preview() {
    let (r, _lanes) = worked_room("ng-unmerged");
    // Over, with one task never merged and the other integrated but not landed.
    r.co.store()
        .with_tx(|c| {
            store::set_phase(c, "tb", phase::INTEGRATED)?;
            store::meta_set(c, goal::META_GOAL_STATE, "dropped")?;
            crate::room::policy::target::unlock(c)
        })
        .unwrap();
    let c = r.co.goal_preview(&draft("feat/next", &["alpha"])).cleanup.expect("cleanup");
    assert!(c.unmerged.iter().any(|u| u.contains("ta")), "{c:?}");
    assert!(c.unmerged.iter().any(|u| u.contains("integrated, not landed in beta")), "{c:?}");
    // A finished, clean goal names nothing.
    let (clean, _l) = worked_room("ng-merged");
    drop_it(&clean);
    let c = clean.co.goal_preview(&draft("feat/next", &["alpha"])).cleanup.expect("cleanup");
    assert!(c.unmerged.is_empty(), "{c:?}");
}

#[test]
fn no_git_work_still_clears_the_chat_and_shelf_but_has_no_git_steps() {
    let r = rig_multi("ng-none", &["alpha", "beta"]);
    let lanes = r.root.join("lanes");
    std::fs::create_dir_all(lanes.join("chief.chat")).unwrap();
    std::fs::write(lanes.join("chief.chat/messages.jsonl"), "x\n").unwrap();
    r.co.set_lanes_dir(Some(lanes));
    // No previous goal: nothing to clear.
    assert!(r.co.goal_preview(&draft("feat/x", &["alpha"])).cleanup.is_none());
    r.set_target();
    // A previous goal that did no git work: a new goal still clears every agent's context and the shelf.
    let c = r.co.goal_preview(&draft("feat/y", &["alpha", "beta"])).cleanup.expect("a previous goal exists, so the overlay lists the cleanup");
    assert_eq!((c.lanes_with_context, c.tasks, c.repos.len()), (1, 0, 0), "{c:?}");
    // Yes: the pending goal is kept and there is no git op to run for a repo with nothing in it.
    r.co.new_goal_begin(&draft("feat/y", &["alpha", "beta"]), false).expect("begin");
    assert!(r.co.new_goal_cleanup_effects(false).is_empty(), "nothing to delete in git");
    assert_eq!(r.co.new_goal_progress(), CleanupProgress::Done);
}

#[test]
fn propose_goal_is_refused_while_in_flight() {
    let mut r = rig_multi("ng-flight", &["alpha", "beta"]);
    r.set_target();
    ok(&r.plan(json!([{ "id": "ta", "title": "t", "spec": "s", "owned_paths": ["alpha/src/a"] }])));
    let p = r.co.goal_preview(&draft("feat/x", &["alpha"]));
    assert!(p.refusal.contains("GOAL_LOCKED") && p.cleanup.is_none(), "{p:?}");
    assert!(r.co.new_goal_begin(&draft("feat/x", &["alpha"]), false).unwrap_err().contains("GOAL_LOCKED"));
    assert!(r.co.pending_new_goal().is_none());
}

#[tokio::test]
async fn no_on_the_new_goal_changes_nothing() {
    let (r, lanes) = worked_room("ng-no");
    drop_it(&r);
    let mut live = spawn(&r, &lanes);
    let p = live.proposal(draft("feat/next", &["alpha"])).await;
    assert!(p.cleanup.is_some());
    live.send(ActorMsg::GoalDecline { token: p.token.clone() });
    live.wait("declined", |e| matches!(e, RoomEvent::GoalProposalClosed { outcome, .. } if outcome == "declined")).await;
    assert_eq!((r.tasks().len(), seq(&r)), (2, 1));
    assert!(r.co.pending_new_goal().is_none());
    assert!(ultra_worktrees(&r.room.env("alpha").unwrap().repo) > 0);
    assert!(lanes.join("chief.chat/messages.jsonl").exists());
    assert_eq!(r.co.store().with_tx(|c| Ok(target::goal_of(c))).unwrap().map(|g| g.branch), Some("main".to_string()));
}

#[tokio::test]
async fn yes_deletes_worktrees_and_branches_in_all_repos_clears_tasks_queue_journal_shelf_and_lane_transcripts_then_sets_the_goal() {
    let (r, lanes) = worked_room("ng-yes");
    drop_it(&r);
    let mut live = spawn(&r, &lanes);
    let p = live.proposal(draft("feat/next", &["alpha"])).await;
    live.send(ActorMsg::SetGoal { token: p.token.clone(), confirm_default_branch: false });
    let closed = live.wait("set", |e| matches!(e, RoomEvent::GoalProposalClosed { .. })).await;
    assert_eq!(closed, RoomEvent::GoalProposalClosed { token: p.token, outcome: "set".into() });
    for n in ["alpha", "beta"] {
        let repo = &r.room.env(n).unwrap().repo;
        assert!(ultra_refs(repo).is_empty(), "{n}: {:?}", ultra_refs(repo));
        assert_eq!(ultra_worktrees(repo), 0, "{n}");
    }
    assert!(r.tasks().is_empty() && r.rows().is_empty());
    assert!(r.co.store().with_tx(|c| Ok(store::queue(c).unwrap().is_empty())).unwrap());
    assert!(r.co.shelf_for_tests().scan("").unwrap().is_empty(), "the shelf is empty");
    // Every lane starts with no conversation: the old one is gone (the chief's new chat has only the new goal).
    assert!(!lanes.join("coder-alice.work").exists());
    let chief = std::fs::read_to_string(lanes.join("chief.chat/messages.jsonl")).unwrap_or_default();
    assert!(!chief.contains("\"role\":\"user\"}"), "the old conversation is gone: {chief}");
    let g = r.co.store().with_tx(|c| Ok(target::goal_of(c))).unwrap().expect("goal");
    assert_eq!((g.branch.as_str(), g.scope.clone()), ("feat/next", vec!["alpha".to_string()]));
    assert_eq!((seq(&r), state(&r)), (2, GoalState::Set));
    assert!(r.co.pending_new_goal().is_none());
    // The user's own tree was never touched: its branch is where it was.
    assert_eq!(git(&r.room.env("alpha").unwrap().repo, &["branch", "--show-current"]).trim(), "main");
    // And the new goal takes a plan again.
    let mut r = r;
    ok(&r.plan(json!([{ "id": "tn", "title": "t", "spec": "s", "owned_paths": ["alpha/src/n"] }])));
}

#[tokio::test]
async fn a_crash_mid_cleanup_resumes_and_finishes_once() {
    let (r, lanes) = worked_room("ng-crash");
    drop_it(&r);
    // The yes was written, alpha was cleaned and journaled done, then the room died before beta.
    r.co.new_goal_begin(&draft("feat/next", &["alpha"]), false).expect("begin");
    let fx = r.co.new_goal_cleanup_effects(false);
    assert_eq!(fx.len(), 2);
    let Some(crate::room::work::Effect::Git(first)) = fx.into_iter().next() else { panic!("a git op") };
    let result = ops::execute_room(&r.room, &first);
    assert!(result.is_ok(), "{result:?}");
    r.co.git_done(&first.op_id, &result);
    assert_eq!(r.co.new_goal_progress(), CleanupProgress::Waiting);
    assert_eq!(ultra_refs(&r.room.env("alpha").unwrap().repo).len(), 0);
    assert!(!ultra_refs(&r.room.env("beta").unwrap().repo).is_empty());
    // A new process picks it up.
    let reopened = r.reopen();
    let mut live = spawn(&reopened, &lanes);
    live.wait("set", |e| matches!(e, RoomEvent::Visible { text, .. } if text.contains("new goal: feat/next"))).await;
    for _ in 0..5 {
        live.send(ActorMsg::Tick);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(ultra_refs(&reopened.room.env("beta").unwrap().repo).is_empty());
    assert_eq!((seq(&reopened), reopened.tasks().len()), (2, 0), "it finished once");
    assert!(reopened.co.pending_new_goal().is_none());
    assert_eq!(reopened.co.store().with_tx(|c| Ok(target::goal_of(c))).unwrap().map(|g| g.branch), Some("feat/next".to_string()));
}

#[tokio::test]
async fn a_new_goal_over_one_that_did_no_git_work_still_clears_every_conversation_and_the_shelf() {
    let r = rig_multi("ng-chat", &["alpha", "beta"]);
    r.set_target();
    let lanes = r.root.join("lanes");
    for lane in ["chief.chat", "coder-alice.work"] {
        std::fs::create_dir_all(lanes.join(lane)).unwrap();
        std::fs::write(lanes.join(lane).join("messages.jsonl"), "{\"role\":\"user\"}\n").unwrap();
    }
    r.co.set_lanes_dir(Some(lanes.clone()));
    let mut live = spawn(&r, &lanes);
    let p = live.proposal(draft("feat/next", &["alpha"])).await;
    let c = p.cleanup.clone().expect("the overlay says what is cleared");
    assert_eq!((c.lanes_with_context, c.repos.len(), c.tasks), (2, 0, 0), "{c:?}");
    live.send(ActorMsg::SetGoal { token: p.token.clone(), confirm_default_branch: false });
    live.wait("set", |e| matches!(e, RoomEvent::GoalProposalClosed { outcome, .. } if outcome == "set")).await;
    assert!(!lanes.join("coder-alice.work").exists(), "every agent's conversation is gone");
    let chief = std::fs::read_to_string(lanes.join("chief.chat/messages.jsonl")).unwrap_or_default();
    assert!(!chief.contains("\"role\":\"user\"}"), "{chief}");
    assert!(r.co.shelf_for_tests().scan("").unwrap().is_empty());
    assert_eq!((seq(&r), r.co.store().with_tx(|c| Ok(target::goal_of(c))).unwrap().map(|g| g.branch)), (2, Some("feat/next".to_string())));
}

#[tokio::test]
async fn a_cleanup_that_keeps_failing_gives_the_new_goal_up_and_does_not_hold_the_team() {
    let (r, lanes) = worked_room("ng-fail");
    drop_it(&r);
    // A branch of this room that is checked out in a folder the room does not own: it cannot be deleted.
    let alpha = r.room.env("alpha").unwrap().repo.clone();
    let ext = temp("ng-fail-ext").join("wt");
    git(&alpha, &["worktree", "add", "-q", "-b", "ultra/r00m1234/zz", &ext.to_string_lossy()]);
    let mut live = spawn(&r, &lanes);
    let p = live.proposal(draft("feat/next", &["alpha"])).await;
    live.send(ActorMsg::SetGoal { token: p.token.clone(), confirm_default_branch: false });
    let notice = live.wait("the user is told", |e| matches!(e, RoomEvent::Notice(t) if t.contains("could not be cleaned up"))).await;
    let RoomEvent::Notice(text) = notice else { unreachable!() };
    assert!(text.contains("Nothing was changed") && text.contains("Confirm the new goal again"), "{text}");
    assert!(r.co.pending_new_goal().is_none(), "the new goal is not pending any more");
    assert_eq!(r.co.store().with_tx(|c| Ok(store::meta_get(c, "hold:goal"))).unwrap(), None, "the team is not held");
    assert_eq!((seq(&r), r.tasks().len()), (1, 2), "the old goal stands");
    // A restart does not pick the cleanup up again unasked.
    live.send(ActorMsg::Shutdown);
    let reopened = r.reopen();
    assert!(reopened.co.pending_new_goal().is_none());
}
