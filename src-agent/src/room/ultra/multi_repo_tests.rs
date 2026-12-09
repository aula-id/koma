//! The engine over a room with more than one repo: each repo has its own integration branch, test
//! lease, merge queue and worktrees; an op never crosses into the other repo; the wipe reaches all.

use serde_json::json;

use super::gate_tests::{ok, pending_of, PASSING};
use super::*;
use crate::room::git::{ops, GitEnv, GitKind, GitOp, RoomGit};
use crate::room::types::AssignmentKind as K;

fn plan_two(r: &mut Rig) {
    r.set_target();
    let tasks = json!([
        { "id": "ta", "title": "in alpha", "spec": "do a", "owned_paths": ["alpha/src/one"] },
        { "id": "tb", "title": "in beta", "spec": "do b", "owned_paths": ["beta/src/two"] },
    ]);
    let out = r.plan_args(json!({
        "key": "plan/g1", "goal": "two repos", "tasks": tasks,
        "test_commands": { "alpha": PASSING, "beta": PASSING }, "expected_revision": 0,
    }));
    ok(&out);
}

/// The tester of `task` reports a pass, working in the test worktree of the task's repo.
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

/// Drive every task to the end: code, review, test.
fn drive_all(r: &mut Rig, edits: &dyn Fn(&str) -> (&'static str, &'static str)) {
    for _ in 0..80 {
        r.settle();
        let mut acted = false;
        for t in r.tasks() {
            match t.phase.as_str() {
                phase::CODING if pending_of(r, &t.id, K::Code).is_some() => {
                    let (path, text) = edits(&t.id);
                    r.code(&t.id, &[(path, text)]);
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

fn branches(repo: &std::path::Path) -> Vec<String> {
    git(repo, &["for-each-ref", "--format=%(refname:short)", "refs/heads/ultra"]).lines().map(str::to_string).collect()
}

#[test]
fn lane_worktree_names_per_repo_use_the_slug_and_dot_stays_unchanged() {
    let dot = GitEnv::new("/r".into(), "abcd1234".into(), "/wt".into());
    assert_eq!(dot.lane_worktree_name("Ab"), "ultra-abcd1234-ab");
    assert_eq!(dot.test_worktree_name(), "ultra-abcd1234-test");
    assert_eq!(dot.int_worktree_name(), "ultra-abcd1234-int");
    let room = RoomGit::empty("/root".into(), "abcd1234".into(), "/wt".into()).with_repo("alpha", "/root/alpha".into()).with_repo("rpx/kantara-player", "/root/rpx/kantara-player".into());
    let nested = room.env("rpx/kantara-player").unwrap();
    assert_eq!(nested.slug, "rpx-kantara-player-35c4");
    assert_eq!(nested.lane_worktree_name("Ab"), "ultra-abcd1234-ab.rpx-kantara-player-35c4");
    assert_eq!(nested.test_worktree_name(), "ultra-abcd1234-test.rpx-kantara-player-35c4");
    assert_eq!(nested.int_worktree_name(), "ultra-abcd1234-int.rpx-kantara-player-35c4");
    // Every name of every repo is one safe component under the room's prefix.
    for env in room.repos.values() {
        for name in [env.lane_worktree_name("zz9"), env.test_worktree_name(), env.int_worktree_name()] {
            assert!(crate::room::git::safe_component(&name) && name.starts_with(&env.worktree_prefix()), "{name}");
        }
    }
    // Branch names do not change: each repo is its own database.
    assert_eq!(nested.integration_branch(), dot.integration_branch());
    // The short name is the folder, the whole id when two share it.
    assert_eq!(room.short("alpha"), "alpha");
    let twins = RoomGit::empty("/root".into(), "abcd1234".into(), "/wt".into()).with_repo("a/player", "/root/a/player".into()).with_repo("b/player", "/root/b/player".into());
    assert_eq!(twins.short("a/player"), "a/player");
}

#[test]
fn two_repos_each_get_their_own_integration_branch_test_lease_and_queue() {
    let mut r = rig_multi("mr-two", &["alpha", "beta"]);
    plan_two(&mut r);
    // One integration branch per repo, each journaled under its repo.
    for id in ["alpha", "beta"] {
        let env = r.room.env(id).unwrap();
        assert!(crate::gitx::ref_exists(&env.repo, &format!("refs/heads/{}", env.integration_branch())), "{id}");
        let row = r.co.store().with_tx(|c| store::repo_row(c, id)).unwrap().expect("row");
        assert_eq!(row.integration_branch.as_deref(), Some(env.integration_branch().as_str()));
        assert_eq!(row.test_command.as_deref(), Some(PASSING));
        assert_eq!(row.int_head, crate::gitx::rev_parse(&env.repo, "refs/heads/main"));
    }
    let created: Vec<(String, String)> = r.rows().iter().filter(|x| x.op.kind == GitKind::CreateBranch).map(|x| (x.op.op_id.clone(), x.op.repo().to_string())).collect();
    assert_eq!(created, [("integration:alpha:1".to_string(), "alpha".to_string()), ("integration:beta:1".to_string(), "beta".to_string())]);
    assert_eq!((r.task("ta").repo.as_str(), r.task("tb").repo.as_str()), ("alpha", "beta"));

    // Both tasks start at once, each in a lane worktree of its own repo.
    r.settle();
    assert_eq!(r.task("ta").phase, phase::CODING);
    assert_eq!(r.task("tb").phase, phase::CODING);
    for (task, id) in [("ta", "alpha"), ("tb", "beta")] {
        let owner = r.task(task).owner.expect("owner");
        let wt = r.worktree_in(&owner, id);
        assert!(wt.is_dir(), "{}", wt.display());
        assert!(crate::gitx::is_worktree(&r.room.env(id).unwrap().repo, &wt));
    }

    // Past review, each repo has its own test lease: both tasks are testing at once.
    r.code("ta", &[("src/one/x.txt", "a\n")]);
    r.code("tb", &[("src/two/y.txt", "b\n")]);
    r.settle();
    r.review("ta", "approve", &[]);
    r.settle();
    r.review("tb", "approve", &[]);
    r.settle();
    assert_eq!((r.task("ta").phase.as_str(), r.task("tb").phase.as_str()), (phase::TESTING, phase::TESTING), "one lease per repo");

    drive_all(&mut r, &|id| if id == "ta" { ("src/one/x.txt", "a\n") } else { ("src/two/y.txt", "b\n") });
    for id in ["ta", "tb"] {
        assert_eq!(r.task(id).phase, phase::INTEGRATED, "{id}: {:?}", r.task(id).drop_reason);
    }
    for (id, file) in [("alpha", "src/one/x.txt"), ("beta", "src/two/y.txt")] {
        let env = r.room.env(id).unwrap();
        let head = crate::gitx::rev_parse(&env.repo, &format!("refs/heads/{}", env.integration_branch())).unwrap();
        assert_eq!(git(&env.repo, &["show", &format!("{head}:{file}")]).trim(), if id == "alpha" { "a" } else { "b" });
        let row = r.co.store().with_tx(|c| store::repo_row(c, id)).unwrap().unwrap();
        assert_eq!(row.int_head.as_deref(), Some(head.as_str()), "the recorded head follows each repo's fast-forward");
    }
    // The queue is empty in both, and the test runs were journaled under their own repo.
    assert!(r.co.store().with_tx(store::queue).unwrap().is_empty());
    let runs: Vec<String> = r.rows().iter().filter(|x| x.op.kind == GitKind::RunTests).map(|x| x.op.repo().to_string()).collect();
    assert!(runs.contains(&"alpha".to_string()) && runs.contains(&"beta".to_string()), "{runs:?}");
}

#[test]
fn ops_in_one_repo_never_touch_the_other() {
    let r = rig_multi("mr-iso", &["alpha", "beta"]);
    let alpha = r.room.env("alpha").unwrap().clone();
    let beta = r.room.env("beta").unwrap().clone();
    let op = GitOp { op_id: "integration:alpha:1".into(), kind: GitKind::CreateBranch, args: json!({ "name": alpha.integration_branch(), "at": "main" }) }.in_repo("alpha");
    ops::execute_room(&r.room, &op).expect("create in alpha");
    assert_eq!(branches(&alpha.repo), [alpha.integration_branch()]);
    assert!(branches(&beta.repo).is_empty(), "beta was not touched");
    // The same name in beta is its own branch, made by its own op.
    let op_b = GitOp { op_id: "integration:beta:1".into(), kind: GitKind::CreateBranch, args: json!({ "name": beta.integration_branch(), "at": "main" }) }.in_repo("beta");
    ops::execute_room(&r.room, &op_b).expect("create in beta");
    assert_eq!(branches(&beta.repo), [beta.integration_branch()]);
    // resolve answers from the repo the op names.
    assert!(ops::resolve_room(&r.room, &op).is_some());
    let only_alpha = GitOp { op_id: "x".into(), kind: GitKind::DeleteBranch, args: json!({ "name": alpha.integration_branch() }) }.in_repo("beta");
    ops::execute_room(&r.room, &only_alpha).expect("delete in beta");
    assert!(branches(&beta.repo).is_empty() && branches(&alpha.repo) == [alpha.integration_branch()]);
    // An op for a repo the room does not have fails by name.
    let lost = GitOp { op_id: "y".into(), kind: GitKind::DeleteBranch, args: json!({ "name": "ultra/r00m1234/x" }) }.in_repo("gone");
    assert_eq!(ops::execute_room(&r.room, &lost).unwrap_err(), "repo gone is not available");
    assert!(ops::resolve_room(&r.room, &lost).is_none());
    // An op for the repo `.` carries no repo in its args: today's journal bytes.
    let dot = GitOp { op_id: "z".into(), kind: GitKind::DeleteBranch, args: json!({ "name": "n" }) }.in_repo(".");
    assert_eq!(dot.args, json!({ "name": "n" }));
    assert_eq!(dot.repo(), ".");
}

#[test]
fn the_wipe_removes_room_worktrees_and_branches_in_every_repo() {
    let mut r = rig_multi("mr-wipe", &["alpha", "beta"]);
    plan_two(&mut r);
    r.settle();
    let wt = r.worktree_in(&r.task("tb").owner.expect("owner"), "beta");
    std::fs::write(wt.join("uncommitted.txt"), "lost on wipe\n").unwrap();
    git(&r.room.env("alpha").unwrap().repo, &["branch", "keep-me"]);
    for id in ["alpha", "beta"] {
        assert!(!branches(&r.room.env(id).unwrap().repo).is_empty(), "{id} has ultra branches before the wipe");
    }
    let db = r.root.join("room.sqlite");
    let removed = crate::room::lifecycle::destroy_git(&db).expect("wipe");
    assert!(removed >= 2, "{removed}");
    for id in ["alpha", "beta"] {
        let env = r.room.env(id).unwrap();
        assert!(branches(&env.repo).is_empty(), "{id}");
        assert!(!git(&env.repo, &["worktree", "list"]).contains("ultra-r00m1234"), "{id}");
    }
    assert!(!wt.exists());
    assert!(crate::gitx::ref_exists(&r.room.env("alpha").unwrap().repo, "refs/heads/keep-me"), "the user's own branch stays");
    // The summary counts the integration work of every repo.
    let summary = crate::room::lifecycle::summarize(&db);
    assert!(summary.tasks_unmerged >= 2);
}
