//! The all-or-nothing land over several repos: one check serves the dry run and the real land, one
//! repo that is not ready stops every repo, and a crash between two fast-forwards finishes the rest.

use serde_json::json;

use super::gate_tests::{ok, pending_of, PASSING};
use super::*;
use crate::room::git::{ops, GitKind, GitOp};
use crate::room::types::AssignmentKind as K;

pub(super) fn test_pass(r: &mut Rig, task: &str) {
    let t = r.task(task);
    let a = pending_of(r, task, K::Test).expect("a pending tester run");
    let key = test_record_key(task, &t.head12());
    let args = json!({ "key": key, "verdict": "pass", "must_fix": [], "ran": "git status", "expected_revision": 0 });
    assert_eq!(r.co.pre_publish(&a.avatar, &a.id, "put_test_report", &args), None);
    let put = r.co.shelf_for_tests().call("put_test_report", &args).expect("put_test_report");
    r.co.on_publish(&a.avatar, &a.id, "put_test_report", &args);
    ok(&r.complete(&a, json!([{ "key": key, "revision": put["revision"] }])));
}

/// Fill the slot with a goal on `main` over `scope`, the way the user's yes does.
fn set_scope(r: &Rig, scope: &[&str]) {
    let repos = scope
        .iter()
        .map(|id| (id.to_string(), crate::room::policy::target::RepoBase { exists: true, from: "main".into(), base_sha: git(&repo_of(r, id), &["rev-parse", "main"]), default_branch: true }))
        .collect();
    let goal = crate::room::policy::target::GoalTarget { branch: "main".into(), scope: scope.iter().map(|s| s.to_string()).collect(), repos };
    r.co.store().with_tx(|c| crate::room::policy::target::set_goal(c, &goal, 1)).expect("goal");
}

/// Plan one task in each of `ids` (task `t-<id>`), and drive them all to integrated.
pub(super) fn integrate(r: &mut Rig, ids: &[&str]) {
    set_scope(r, ids);
    let tasks: Vec<_> = ids.iter().map(|id| json!({ "id": format!("t-{id}"), "title": format!("in {id}"), "spec": "do it", "owned_paths": [format!("{id}/src/x")] })).collect();
    let cmds: serde_json::Map<String, serde_json::Value> = ids.iter().map(|id| (id.to_string(), json!(PASSING))).collect();
    ok(&r.plan_args(json!({ "key": "plan/g1", "goal": "land many", "tasks": tasks, "test_commands": cmds, "expected_revision": 0 })));
    for _ in 0..120 {
        r.settle();
        let mut acted = false;
        for t in r.tasks() {
            match t.phase.as_str() {
                phase::CODING if pending_of(r, &t.id, K::Code).is_some() => {
                    r.code(&t.id, &[("src/x/f.txt", "x\n")]);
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
    for t in r.tasks() {
        assert_eq!(t.phase, phase::INTEGRATED, "{}: {:?}", t.id, t.drop_reason);
    }
}

fn repo_of(r: &Rig, id: &str) -> std::path::PathBuf {
    r.room.env(id).expect("repo").repo.clone()
}

fn integration_head(r: &Rig, id: &str) -> String {
    let env = r.room.env(id).expect("repo");
    git(&env.repo, &["rev-parse", &format!("refs/heads/{}", env.integration_branch())])
}

fn main_head(r: &Rig, id: &str) -> String {
    git(&repo_of(r, id), &["rev-parse", "main"])
}

fn land_rows(r: &Rig) -> Vec<journal::Row> {
    r.rows().into_iter().filter(|row| row.op.kind == GitKind::LandAll).collect()
}

#[test]
fn preflight_and_dry_run_agree_row_by_row() {
    let mut r = rig_multi("lm-agree", &["alpha", "beta"]);
    integrate(&mut r, &["alpha", "beta"]);
    std::fs::write(repo_of(&r, "beta").join("wip.txt"), "wip\n").expect("write");
    let room = r.room.clone();
    let (refused, rows) = r.co.store().with_tx(|c| land::preflight(c, &room, true)).expect("preflight");
    assert_eq!(refused, None);
    let dry = r.co.land_dry_run().expect("dry run");
    assert_eq!(dry.repos, rows, "the overlay and the real check read the same rows");
    assert_eq!(rows.iter().map(|x| (x.short.as_str(), x.ok)).collect::<Vec<_>>(), [("alpha", true), ("beta", false)]);
    assert!(rows[1].problems[0].contains("clean") && !rows[1].tree_clean);
    assert!(!dry.would_land && dry.refusal.starts_with("beta: "), "{}", dry.refusal);
    assert_eq!(dry.tasks, 2);
    assert_eq!(dry.tasks, rows.iter().map(|x| x.tasks).sum::<usize>());
    // The real land's check says the same first problem.
    assert_eq!(r.co.store().with_tx(|c| land::check(c, true)).expect("check"), Some(dry.refusal.clone()));
    // Clean again: every row is green and the dry run would land.
    std::fs::remove_file(repo_of(&r, "beta").join("wip.txt")).expect("rm");
    let dry = r.co.land_dry_run().expect("dry run");
    assert!(dry.would_land && dry.repos.iter().all(|x| x.ok && x.tests_fresh && x.ff_possible && x.tree_clean), "{dry:?}");
}

#[test]
fn one_dirty_repo_blocks_every_repo_and_nothing_moves() {
    let mut r = rig_multi("lm-dirty", &["alpha", "beta"]);
    integrate(&mut r, &["alpha", "beta"]);
    let before = (main_head(&r, "alpha"), main_head(&r, "beta"));
    std::fs::write(repo_of(&r, "beta").join("wip.txt"), "wip\n").expect("write");
    let why = r.co.land(true).expect_err("refused up front");
    assert!(why.starts_with("beta: ") && why.contains("clean"), "{why}");
    assert!(land_rows(&r).is_empty(), "nothing was journaled");
    assert_eq!((main_head(&r, "alpha"), main_head(&r, "beta")), before, "no repo moved");
    // The check under the locks refuses too, with every repo untouched, even when the intent exists.
    let op = GitOp {
        op_id: "land:99".into(),
        kind: GitKind::LandAll,
        args: json!({ "repo": "", "branch": "main", "confirm_default": true, "repos": [
            { "repo": "alpha", "kind": "branch", "from_commit": "" }, { "repo": "beta", "kind": "branch", "from_commit": "" } ] }),
    };
    let err = ops::execute_room(&r.room, &op).expect_err("blocked under the locks");
    assert!(err.starts_with("beta: "), "{err}");
    assert_eq!((main_head(&r, "alpha"), main_head(&r, "beta")), before, "alpha did not move for beta's sake");
    // Cleaned: the same yes lands both.
    std::fs::remove_file(repo_of(&r, "beta").join("wip.txt")).expect("rm");
    let fx = r.co.land(true).expect("journaled");
    r.apply(fx);
    assert_eq!(main_head(&r, "alpha"), integration_head(&r, "alpha"));
    assert_eq!(main_head(&r, "beta"), integration_head(&r, "beta"));
}

#[test]
fn all_green_one_yes_fast_forwards_every_touched_repo() {
    let mut r = rig_multi("lm-green", &["alpha", "beta"]);
    integrate(&mut r, &["alpha", "beta"]);
    assert_ne!(main_head(&r, "alpha"), integration_head(&r, "alpha"));
    let fx = r.co.land(true).expect("journaled");
    assert_eq!(fx.len(), 1, "one op for the whole room");
    r.apply(fx);
    let rows = land_rows(&r);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, "done", "{:?}", rows[0].result);
    for id in ["alpha", "beta"] {
        assert_eq!(main_head(&r, id), integration_head(&r, id), "{id}");
        let row = r.co.store().with_tx(|c| store::repo_row(c, id)).unwrap().unwrap();
        assert_eq!(row.landed, Some(integration_head(&r, id)), "{id} is recorded as landed");
    }
    // The work is landed: the prompt says so, and a second yes is refused.
    assert!(r.co.land(true).is_err());
    assert!(r.co.land_dry_run().expect("dry").landed);
}

#[test]
fn crash_after_the_first_repo_lands_recover_finishes_the_rest_exactly_once() {
    let mut r = rig_multi("lm-crash", &["alpha", "beta"]);
    integrate(&mut r, &["alpha", "beta"]);
    let fx = r.co.land(true).expect("journaled");
    let Some(crate::room::work::Effect::Git(op)) = fx.into_iter().next() else { panic!("a git op") };
    // The daemon moved alpha, then died before beta and before the result was recorded.
    let alpha = r.room.env("alpha").unwrap().clone();
    let one = GitOp { op_id: op.op_id.clone(), kind: GitKind::Land, args: json!({ "kind": "branch", "name": "main", "from_commit": "", "confirm_default": true }) };
    ops::execute(&alpha, &one).expect("alpha lands");
    assert_eq!(main_head(&r, "alpha"), integration_head(&r, "alpha"));
    assert_ne!(main_head(&r, "beta"), integration_head(&r, "beta"));
    let reflog_before = git(&alpha.repo, &["reflog", "show", "main"]).lines().count();
    // A new process: the intent is still open, so recover runs it again.
    let mut r2 = r.reopen();
    let fx = r2.co.recover();
    assert!(fx.iter().any(|e| matches!(e, crate::room::work::Effect::Git(o) if o.op_id == op.op_id)), "the op is re-emitted: only beta is left");
    r2.apply(fx);
    assert_eq!(main_head(&r2, "beta"), integration_head(&r2, "beta"));
    assert_eq!(git(&alpha.repo, &["reflog", "show", "main"]).lines().count(), reflog_before, "alpha moved exactly once");
    let rows = land_rows(&r2);
    assert_eq!(rows[0].state, "done");
    for id in ["alpha", "beta"] {
        let row = r2.co.store().with_tx(|c| store::repo_row(c, id)).unwrap().unwrap();
        assert!(row.landed.is_some(), "{id}");
    }
    // Every repo already at its head: resolve settles the op without running it.
    assert!(ops::resolve_room(&r2.room, &op).is_some());
}

#[test]
fn an_untouched_repo_in_scope_is_listed_and_skipped() {
    let mut r = rig_multi("lm-untouched", &["alpha", "beta", "gamma"]);
    integrate(&mut r, &["alpha", "beta"]);
    // gamma has no integrated task: even a dirty tree there does not stop the land, and it does not move.
    std::fs::write(repo_of(&r, "gamma").join("wip.txt"), "wip\n").expect("write");
    let gamma_before = main_head(&r, "gamma");
    let dry = r.co.land_dry_run().expect("dry");
    assert!(dry.would_land, "{}", dry.refusal);
    assert_eq!(dry.repos.iter().map(|x| x.short.as_str()).collect::<Vec<_>>(), ["alpha", "beta"], "only touched repos carry a row");
    let fx = r.co.land(true).expect("journaled");
    r.apply(fx);
    assert_eq!(main_head(&r, "alpha"), integration_head(&r, "alpha"));
    assert_eq!(main_head(&r, "gamma"), gamma_before);
    assert!(r.co.store().with_tx(|c| store::repo_row(c, "gamma")).unwrap().and_then(|x| x.landed).is_none());
}

#[test]
fn git_kind_land_all_round_trips_through_the_journal_text() {
    assert_eq!(GitKind::parse(GitKind::LandAll.as_str()), Some(GitKind::LandAll));
}
