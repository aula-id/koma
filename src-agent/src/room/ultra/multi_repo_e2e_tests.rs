//! The end-to-end run over a folder that is not a repo: three repos below it, a goal on two of them,
//! a conflict in one, an all-or-nothing land that a dirty tree stops and a clean tree lets through, a crash
//! between two fast-forwards, and the next goal cleaning up the old one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::future::BoxFuture;

use super::gate_tests::{ok, pending_of, PASSING};
use super::goal::{self, GoalState};
use super::*;
use crate::room::actor::{spawn_room_in, ActorMsg, NoBuiltins, RoomConfig, RoomEvent, RoomHandle};
use crate::room::git::{ops, GitKind, GitOp};
use crate::room::lane::{ModelClient, ModelReply, ModelRequest};
use crate::room::types::AssignmentKind as K;
use crate::room::work::Effect;

struct Quiet;

impl ModelClient for Quiet {
    fn stream<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        Box::pin(async { ModelReply { text: "ok".into(), ..Default::default() } })
    }
}

/// A live room actor over the rig's room: the user's side of the goal overlay.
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

    /// The user types the goal in chat; the overlay shows the proposal.
    async fn proposal(&mut self, branch: &str, scope: &[&str]) -> goal::GoalPreview {
        self.send(ActorMsg::GoalDraft { branch: branch.into(), scope: scope.iter().map(|s| s.to_string()).collect() });
        match self.wait("a goal proposal", |e| matches!(e, RoomEvent::GoalProposal(_))).await {
            RoomEvent::GoalProposal(p) => *p,
            _ => unreachable!(),
        }
    }

    /// The user's yes, and the room's answer.
    async fn yes(&mut self, p: &goal::GoalPreview) {
        self.send(ActorMsg::SetGoal { token: p.token.clone(), confirm_default_branch: false });
        let closed = self.wait("the goal is set", |e| matches!(e, RoomEvent::GoalProposalClosed { .. })).await;
        assert_eq!(closed, RoomEvent::GoalProposalClosed { token: p.token.clone(), outcome: "set".into() });
    }

    fn stop(self) {
        let _ = self.handle.to_actor.send(ActorMsg::Shutdown);
    }
}

fn test_pass(r: &mut Rig, task: &str) {
    let t = r.task(task);
    let a = pending_of(r, task, K::Test).expect("a pending tester run");
    let key = test_record_key(task, &t.head12());
    let args = json!({ "key": key, "verdict": "pass", "must_fix": [], "ran": "git status", "expected_revision": 0 });
    assert_eq!(r.co.pre_publish(&a.avatar, &a.id, "put_test_report", &args), None);
    let put = r.co.shelf_for_tests().call("put_test_report", &args).expect("put_test_report");
    r.co.on_publish(&a.avatar, &a.id, "put_test_report", &args);
    ok(&r.complete(&a, json!([{ "key": key, "revision": put["revision"] }])));
}

/// What each task writes. The two tasks of `a` both touch `src/f.txt`, so the second one to merge
/// conflicts and its author resolves it by keeping both sides.
fn edits(t: &Task) -> Vec<(&'static str, &'static str)> {
    match (t.id.as_str(), t.phase.as_str()) {
        ("a1" | "a2", phase::CONFLICT) => vec![("src/f.txt", "one and two\n")],
        ("a1", _) => vec![("src/f.txt", "one\n"), ("src/one/x.txt", "x\n")],
        ("a2", _) => vec![("src/f.txt", "two\n"), ("src/two/y.txt", "y\n")],
        _ => vec![("src/b/z.txt", "z\n")],
    }
}

fn drive(r: &mut Rig) {
    for _ in 0..160 {
        r.settle();
        let mut acted = false;
        for t in r.tasks() {
            match t.phase.as_str() {
                phase::CODING | phase::REWORK | phase::CONFLICT if pending_of(r, &t.id, K::Code).is_some() => {
                    r.code(&t.id, &edits(&t));
                    acted = true;
                }
                phase::REVIEW if pending_of(r, &t.id, K::Review).is_some() => {
                    r.review(&t.id, "approve", &[]);
                    acted = true;
                }
                phase::TESTING if pending_of(r, &t.id, K::Test).is_some() => {
                    test_pass(r, &t.id);
                    acted = true;
                }
                _ => {}
            }
        }
        if !acted && r.tasks().iter().all(|t| t.phase == phase::INTEGRATED) {
            break;
        }
    }
}

fn repo_of(r: &Rig, id: &str) -> PathBuf {
    r.room.env(id).expect("repo").repo.clone()
}

fn int_head(r: &Rig, id: &str) -> String {
    let env = r.room.env(id).expect("repo");
    git(&env.repo, &["rev-parse", &format!("refs/heads/{}", env.integration_branch())]).trim().to_string()
}

fn head_of(r: &Rig, id: &str, rev: &str) -> Option<String> {
    crate::gitx::rev_parse(&repo_of(r, id), rev)
}

/// Every tip of the user's side: `main` and `feat/x` in each of the three repos.
fn user_tips(r: &Rig) -> Vec<Option<String>> {
    ["a", "b", "c"].iter().flat_map(|id| ["refs/heads/main", "refs/heads/feat/x"].map(|rev| head_of(r, id, rev))).collect()
}

fn land_rows(r: &Rig) -> Vec<journal::Row> {
    r.rows().into_iter().filter(|row| row.op.kind == GitKind::LandAll).collect()
}

/// Run effects like the actor does, keeping every line the room says to the user.
fn apply_say(r: &mut Rig, effects: Vec<Effect>, said: &mut Vec<String>) {
    for e in effects {
        match e {
            Effect::Git(op) => {
                let result = ops::execute_room(&r.room, &op);
                let next = r.co.git_done(&op.op_id, &result);
                apply_say(r, next, said);
            }
            Effect::Visible { text, .. } => said.push(text),
            _ => {}
        }
    }
}

fn ultra_refs(repo: &Path) -> Vec<String> {
    git(repo, &["for-each-ref", "--format=%(refname:short)", "refs/heads/ultra"]).lines().map(str::to_string).collect()
}

fn ultra_worktrees(repo: &Path) -> usize {
    git(repo, &["worktree", "list", "--porcelain"]).lines().filter(|l| l.starts_with("worktree ") && l.contains("ultra-r00m1234-")).count()
}

/// Steps 1 to 3: three repos under a folder that is not a repo; the user confirms `feat/x` on a and b
/// (GoalDraft then SetGoal); two conflicting tasks in a and one in b are driven to integrated.
async fn integrated_room(tag: &str) -> (Rig, PathBuf) {
    let mut r = rig_multi(tag, &["a", "b", "c"]);
    assert!(!r.repo.join(".git").exists(), "the folder the room opened in is not a repo");
    let lanes = r.root.join("lanes");
    let mut live = spawn(&r, &lanes);
    let p = live.proposal("feat/x", &["a", "b"]).await;
    assert!(p.refusal.is_empty(), "{p:?}");
    live.yes(&p).await;
    live.stop();
    let g = r.co.store().with_tx(|c| Ok(crate::room::policy::target::goal_of(c))).unwrap().expect("the goal is set");
    assert_eq!((g.branch.as_str(), g.scope.clone()), ("feat/x", vec!["a".to_string(), "b".to_string()]));

    ok(&r.plan_args(json!({
        "key": "plan/g1", "goal": "two repos", "expected_revision": 0,
        "tasks": [
            { "id": "a1", "title": "first in a", "spec": "do one", "owned_paths": ["a/src/f.txt", "a/src/one"] },
            { "id": "a2", "title": "second in a", "spec": "do two", "owned_paths": ["a/src/f.txt", "a/src/two"] },
            { "id": "b1", "title": "in b", "spec": "do b", "owned_paths": ["b/src/b"] },
        ],
        "test_commands": { "a": PASSING, "b": PASSING },
    })));
    drive(&mut r);
    for t in r.tasks() {
        assert_eq!(t.phase, phase::INTEGRATED, "{}: {:?}", t.id, t.drop_reason);
    }
    let rounds = |repo: &str| r.tasks().iter().filter(|t| t.repo == repo).map(|t| t.conflict_round).sum::<u32>();
    assert_eq!((rounds("a"), rounds("b")), (1, 0), "one conflict round in a, none in b");
    (r, lanes)
}

#[tokio::test]
async fn three_repos_tasks_in_two_one_conflict_land_blocked_by_dirty_tree_then_lands() {
    let (mut r, _lanes) = integrated_room("e2e-three").await;
    // The conflict was resolved by its author: a's integration branch holds both sides.
    assert_eq!(git(&repo_of(&r, "a"), &["show", &format!("{}:src/f.txt", int_head(&r, "a"))]).trim(), "one and two");
    // Repo c is outside the goal: it has no ultra branch and no worktree.
    assert!(ultra_refs(&repo_of(&r, "c")).is_empty() && ultra_worktrees(&repo_of(&r, "c")) == 0);

    // b's own tree is dirty: the overlay shows b not ready and no Yes, and nothing moves.
    let before = user_tips(&r);
    std::fs::write(repo_of(&r, "b").join("wip.txt"), "wip\n").expect("write");
    let dry = r.co.land_dry_run().expect("dry run");
    assert!(!dry.would_land, "{dry:?}");
    assert_eq!(dry.repos.iter().map(|x| (x.short.as_str(), x.ok)).collect::<Vec<_>>(), [("a", true), ("b", false)], "c carries no row");
    assert!(dry.refusal.starts_with("b: "), "{}", dry.refusal);
    let why = r.co.land(false).expect_err("refused up front");
    assert!(why.starts_with("b: "), "{why}");
    assert!(land_rows(&r).is_empty(), "nothing was journaled");
    assert_eq!(user_tips(&r), before, "neither a nor b moved");

    // b is clean again: one Yes lands a and b.
    std::fs::remove_file(repo_of(&r, "b").join("wip.txt")).expect("rm");
    let dry = r.co.land_dry_run().expect("dry run");
    assert!(dry.would_land && dry.repos.iter().all(|x| x.ok), "{dry:?}");
    let fx = r.co.land(false).expect("journaled");
    assert_eq!(fx.len(), 1, "one op for the whole room");
    let mut said = Vec::new();
    apply_say(&mut r, fx, &mut said);
    for id in ["a", "b"] {
        assert_eq!(head_of(&r, id, "refs/heads/feat/x"), Some(int_head(&r, id)), "{id} landed on feat/x");
        assert_eq!(head_of(&r, id, "refs/heads/main"), before[if id == "a" { 0 } else { 2 }], "{id}: main never moved");
    }
    assert_eq!((head_of(&r, "c", "refs/heads/feat/x"), head_of(&r, "c", "refs/heads/main")), (before[5].clone(), before[4].clone()), "c is untouched");
    assert!(head_of(&r, "c", "refs/heads/feat/x").is_none());
    let rows = land_rows(&r);
    assert_eq!((rows.len(), rows[0].state.as_str()), (1, "done"), "{:?}", rows[0].result);
    // The per-repo report names each repo that landed, and not c.
    assert!(said.iter().any(|s| s.contains("landed on feat/x in a")), "{said:?}");
    assert!(said.iter().any(|s| s.contains("landed on feat/x in b")), "{said:?}");
    assert!(said.iter().any(|s| s.starts_with("Landed in a, b.")), "{said:?}");
    assert!(said.iter().all(|s| !s.contains(" in c")), "{said:?}");
    assert_eq!(r.co.store().with_tx(|c| Ok(goal::state(c))).unwrap(), GoalState::Settled);
    assert!(r.co.land_dry_run().expect("dry").landed);
}

#[tokio::test]
async fn crash_between_two_repo_fast_forwards_recovers_exactly_once() {
    let (r, _lanes) = integrated_room("e2e-crash").await;
    let fx = r.co.land(false).expect("journaled");
    let Some(Effect::Git(op)) = fx.into_iter().next() else { panic!("a git op") };
    // The daemon moved a, then died: b did not move and the result was never recorded.
    let first = &op.args["repos"][0];
    assert_eq!(first["repo"], "a");
    let one = GitOp {
        op_id: op.op_id.clone(),
        kind: GitKind::Land,
        args: json!({ "kind": first["kind"], "name": op.args["branch"], "from_commit": first["from_commit"], "confirm_default": false }),
    };
    let a = r.room.env("a").unwrap().clone();
    ops::execute(&a, &one).expect("a lands");
    assert_eq!(head_of(&r, "a", "refs/heads/feat/x"), Some(int_head(&r, "a")));
    assert!(head_of(&r, "b", "refs/heads/feat/x").is_none(), "b has not moved");
    let reflog_before = git(&a.repo, &["reflog", "show", "feat/x"]).lines().count();

    // A new process: the intent is still open, so recovery runs it again, and only b is left to do.
    let mut r2 = r.reopen();
    let fx = r2.co.recover();
    assert!(fx.iter().any(|e| matches!(e, Effect::Git(o) if o.op_id == op.op_id)), "the land is run again");
    let mut said = Vec::new();
    apply_say(&mut r2, fx, &mut said);
    assert_eq!(head_of(&r2, "b", "refs/heads/feat/x"), Some(int_head(&r2, "b")), "b was finished");
    assert_eq!(git(&a.repo, &["reflog", "show", "feat/x"]).lines().count(), reflog_before, "a moved exactly once");
    assert!(head_of(&r2, "c", "refs/heads/feat/x").is_none());
    let rows = land_rows(&r2);
    assert_eq!((rows.len(), rows[0].state.as_str()), (1, "done"));
    // A second recovery has nothing left to do.
    let again = r2.co.recover();
    assert!(!again.iter().any(|e| matches!(e, Effect::Git(o) if o.op_id == op.op_id)), "the op is settled once");
    for id in ["a", "b"] {
        assert!(r2.co.store().with_tx(|c| store::repo_row(c, id)).unwrap().unwrap().landed.is_some(), "{id}");
    }
}

#[tokio::test]
async fn next_goal_cleans_the_previous_goal_in_both_repos() {
    let (mut r, lanes) = integrated_room("e2e-next").await;
    let fx = r.co.land(false).expect("journaled");
    let mut said = Vec::new();
    apply_say(&mut r, fx, &mut said);
    // The goal is landed and nothing is cleaned: worktrees, branches, tasks, shelf and chat stay.
    std::fs::create_dir_all(lanes.join("chief.chat")).unwrap();
    std::fs::write(lanes.join("chief.chat/messages.jsonl"), "{\"role\":\"user\"}\n").unwrap();
    r.co.set_lanes_dir(Some(lanes.clone()));
    for id in ["a", "b"] {
        assert!(!ultra_refs(&repo_of(&r, id)).is_empty() && ultra_worktrees(&repo_of(&r, id)) > 0, "{id} keeps its work after the land");
    }
    assert_eq!(r.tasks().len(), 3);

    // The next goal's overlay lists the cleanup in every repo of the old goal, and no unmerged work.
    let mut live = spawn(&r, &lanes);
    let p = live.proposal("feat/y", &["c"]).await;
    let c = p.cleanup.clone().expect("the overlay lists the cleanup");
    assert_eq!(c.repos.iter().map(|x| x.short.as_str()).collect::<Vec<_>>(), ["a", "b"], "{c:?}");
    assert!(c.unmerged.is_empty(), "everything was landed: {c:?}");
    // No answer yet: nothing was deleted.
    assert_eq!(r.tasks().len(), 3);
    live.yes(&p).await;
    live.stop();
    for id in ["a", "b"] {
        assert!(ultra_refs(&repo_of(&r, id)).is_empty(), "{id}: {:?}", ultra_refs(&repo_of(&r, id)));
        assert_eq!(ultra_worktrees(&repo_of(&r, id)), 0, "{id}");
        assert!(head_of(&r, id, "refs/heads/feat/x").is_some(), "{id}: the landed work is the user's and stays");
    }
    assert!(r.tasks().is_empty() && r.rows().is_empty());
    assert!(r.co.shelf_for_tests().scan("").unwrap().is_empty(), "the shelf is empty");
    let chat = std::fs::read_to_string(lanes.join("chief.chat/messages.jsonl")).unwrap_or_default();
    assert!(!chat.contains("\"role\":\"user\"}"), "the old conversation is gone: {chat}");
    let g = r.co.store().with_tx(|c| Ok(crate::room::policy::target::goal_of(c))).unwrap().expect("goal");
    assert_eq!((g.branch.as_str(), g.scope.clone()), ("feat/y", vec!["c".to_string()]));
    assert_eq!(r.co.store().with_tx(|c| Ok(goal::state(c))).unwrap(), GoalState::Set);
}

/// The single-repo scenario of `gate_tests.rs` (three tasks, a reject, a conflict, a land), through a
/// room whose git is the single repo `.`: the path users already ran is the scope of one.
#[test]
fn existing_single_repo_e2e_unchanged() {
    use super::gate_tests::{drive, int_head, start, three_edits, three_tasks};
    let mut r = rig("e2e-single");
    assert!(r.room.repos.len() == 1 && r.room.repos.contains_key(crate::room::git::DOT));
    r.co.set_target(crate::room::policy::target::Target { kind: "new".into(), name: Some("feat/swarm".into()), from: Some("main".into()), ..Default::default() }, false).expect("target");
    start(&mut r, three_tasks(), PASSING);
    drive(&mut r, &three_edits, "t2", &[]);
    for t in r.tasks() {
        assert_eq!(t.phase, phase::INTEGRATED, "{}: {:?}", t.id, t.drop_reason);
    }
    assert_eq!((r.task("t2").review_round, r.task("t3").conflict_round), (1, 1));
    let head = int_head(&r);
    let fx = r.co.land(false).expect("land");
    r.apply(fx);
    assert_eq!(git(&r.repo, &["rev-parse", "feat/swarm"]).trim(), head);
    assert_eq!(git(&r.repo, &["branch", "--show-current"]).trim(), "main");
}
