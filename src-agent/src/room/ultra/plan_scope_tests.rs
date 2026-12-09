//! `put_plan` over a goal's scope: a task lives in exactly one repo of the scope, owned paths are
//! relative to the workspace folder and stored relative to the repo.

use super::gate_tests::{ok, PASSING};
use super::goal::GoalDraft;
use super::*;

/// A room over alpha, beta and gamma with a goal on `main` in alpha and beta only.
fn scoped(tag: &str) -> Rig {
    let r = rig_multi(tag, &["alpha", "beta", "gamma"]);
    let draft = GoalDraft { branch: "main".into(), scope: vec!["alpha".into(), "beta".into()], ..Default::default() };
    r.co.set_goal(&draft, true).expect("goal");
    r
}

fn plan_of(r: &mut Rig, tasks: Value) -> Value {
    r.plan_args(json!({ "key": "plan/g1", "goal": "g", "tasks": tasks, "expected_revision": 0 }))
}

fn err_of(v: &Value) -> String {
    v.get("error").and_then(Value::as_str).unwrap_or_else(|| panic!("expected a refusal, got {v}")).to_string()
}

fn nothing_written(r: &Rig) {
    assert!(r.tasks().is_empty(), "no task row");
    assert!(r.rows().is_empty(), "no journal row");
}

#[test]
fn put_plan_refuses_a_task_outside_the_scope() {
    let mut r = scoped("scope-out");
    let out = plan_of(&mut r, json!([{ "id": "tg", "title": "t", "spec": "s", "owned_paths": ["gamma/src/x"] }]));
    let e = err_of(&out);
    assert!(e.contains("task 'tg'") && e.contains("gamma/src/x") && e.contains("is in gamma, which is not in this goal's scope (alpha, beta)"), "{e}");
    assert!(e.contains("propose a new goal that includes gamma"), "{e}");
    nothing_written(&r);
}

#[test]
fn put_plan_refuses_a_task_spanning_two_repos() {
    let mut r = scoped("scope-span");
    let out = plan_of(&mut r, json!([{ "id": "tx", "title": "t", "spec": "s", "owned_paths": ["alpha/src/a", "beta/src/b"] }]));
    let e = err_of(&out);
    assert!(e.contains("task 'tx' owns paths in alpha and beta") && e.contains("exactly one repo"), "{e}");
    nothing_written(&r);
}

#[test]
fn owned_paths_are_root_relative_and_stored_repo_relative() {
    let mut r = scoped("scope-rel");
    let out = plan_of(
        &mut r,
        json!([
            { "id": "ta", "title": "a", "spec": "s", "owned_paths": ["alpha/src/one", "./alpha/README.md"] },
            { "id": "tb", "title": "b", "spec": "s", "owned_paths": ["beta/src"] },
        ]),
    );
    ok(&out);
    let (ta, tb) = (r.task("ta"), r.task("tb"));
    assert_eq!((ta.repo.as_str(), ta.owned_paths.clone()), ("alpha", vec!["src/one".to_string(), "README.md".to_string()]));
    assert_eq!((tb.repo.as_str(), tb.owned_paths.clone()), ("beta", vec!["src".to_string()]));
    // The same relative path in two repos never counts as an overlap.
    let again = r.plan_args(json!({ "key": "plan/g1", "goal": "g", "expected_revision": 1, "tasks": json!([{ "id": "ta", "title": "a", "spec": "s", "owned_paths": ["alpha/src/one", "alpha/README.md"] }, { "id": "tb", "title": "b", "spec": "s", "owned_paths": ["beta/src"] }, { "id": "tc", "title": "c", "spec": "s", "owned_paths": ["beta/docs"] }]) }));
    ok(&again);
    assert_eq!(r.tasks().len(), 3);
    // The goal says "plan recorded ... in alpha, beta".
    assert_eq!(out["bases"]["alpha"]["branch"], "main");
    assert!(out["integration_branches"]["beta"].as_str().is_some());
}

#[test]
fn a_path_outside_every_repo_a_whole_repo_and_a_wrong_repo_name_are_refused() {
    let mut r = scoped("scope-bad");
    let e = err_of(&plan_of(&mut r, json!([{ "id": "t1", "title": "t", "spec": "s", "owned_paths": ["docs/x.md"] }])));
    assert!(e.contains("'docs/x.md' is not inside any repo") && e.contains("start with the repo folder, e.g. alpha/src"), "{e}");
    let e = err_of(&plan_of(&mut r, json!([{ "id": "t1", "title": "t", "spec": "s", "owned_paths": ["alpha"] }])));
    assert!(e.contains("whole repo"), "{e}");
    let e = err_of(&plan_of(&mut r, json!([{ "id": "t1", "title": "t", "spec": "s", "repo": "beta", "owned_paths": ["alpha/src/x"] }])));
    assert!(e.contains("says repo 'beta' but owns 'alpha/src/x', which is in alpha"), "{e}");
    let e = err_of(&plan_of(&mut r, json!([{ "id": "t1", "title": "t", "spec": "s", "repo": "nowhere", "owned_paths": ["alpha/src/x"] }])));
    assert!(e.contains("unknown repo 'nowhere'") && e.contains("alpha, beta, gamma"), "{e}");
    nothing_written(&r);
}

#[test]
fn a_task_may_name_its_repo_by_short_name_when_the_paths_agree() {
    let mut r = scoped("scope-named");
    ok(&plan_of(&mut r, json!([{ "id": "t1", "title": "t", "spec": "s", "repo": "alpha", "owned_paths": ["alpha/src/x"] }])));
    assert_eq!(r.task("t1").repo, "alpha");
}

#[test]
fn test_commands_per_repo() {
    let mut r = scoped("scope-tests");
    let task = json!([{ "id": "ta", "title": "a", "spec": "s", "owned_paths": ["alpha/src/a"] }, { "id": "tb", "title": "b", "spec": "s", "owned_paths": ["beta/src/b"] }]);
    // One plain command cannot serve two repos.
    let e = err_of(&r.plan_args(json!({ "key": "plan/g1", "goal": "g", "tasks": task, "test_command": PASSING, "expected_revision": 0 })));
    assert!(e.contains("with several repos, give test_commands per repo"), "{e}");
    // A command for a repo outside the scope, or an unknown one, is refused.
    let e = err_of(&r.plan_args(json!({ "key": "plan/g1", "goal": "g", "tasks": task, "test_commands": { "gamma": PASSING }, "expected_revision": 0 })));
    assert!(e.contains("gamma") && e.contains("not in this goal's scope"), "{e}");
    let e = err_of(&r.plan_args(json!({ "key": "plan/g1", "goal": "g", "tasks": task, "test_commands": { "nowhere": PASSING }, "expected_revision": 0 })));
    assert!(e.contains("unknown repo 'nowhere'"), "{e}");
    nothing_written(&r);
    ok(&r.plan_args(json!({ "key": "plan/g1", "goal": "g", "tasks": task, "test_commands": { "alpha": PASSING, "beta": "git cat-file -e HEAD:src/a.txt" }, "expected_revision": 0 })));
    let cmd = |id: &str| r.co.store().with_tx(|c| Ok(store::repo_get(c, id, store::RepoCol::TestCommand))).unwrap();
    assert_eq!(cmd("alpha").as_deref(), Some(PASSING));
    assert_eq!(cmd("beta").as_deref(), Some("git cat-file -e HEAD:src/a.txt"));
    assert_eq!(cmd("gamma"), None);
}

#[test]
fn a_room_inside_one_repo_keeps_the_plain_test_command_and_its_paths_as_they_are() {
    let mut r = rig("scope-single");
    r.set_target();
    let out = r.plan_args(json!({ "key": "plan/g1", "goal": "g", "tasks": [{ "id": "t1", "title": "t", "spec": "s", "owned_paths": ["src/a.txt"] }], "test_command": PASSING, "expected_revision": 0 }));
    ok(&out);
    assert_eq!(r.task("t1").repo, ".");
    assert_eq!(r.task("t1").owned_paths, vec!["src/a.txt".to_string()]);
    assert_eq!(out["base"]["branch"], "main");
    assert!(out.get("bases").is_none(), "{out}");
}
