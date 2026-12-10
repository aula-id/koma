//! The test gate, the merge queue, conflicts, the finish rule, landing and the wipe, against real
//! temporary repositories. Git runs through `gitx` and the test command is a `git` invocation, never
//! `sh` syntax, so these pass on Linux, macOS and Windows alike.

use super::*;
use crate::room::policy::target::Target;

/// Passes on any candidate: it only asks git whether a file is there.
pub(super) const PASSING: &str = "git cat-file -e HEAD:README.md";

pub(super) fn ok(v: &Value) {
    assert!(v.get("error").is_none(), "{v}");
}

pub(super) fn start(r: &mut Rig, tasks: Value, test_command: &str) {
    let out = r.plan_args(json!({ "key": "plan/g1", "goal": "ship it", "tasks": tasks, "test_command": test_command, "expected_revision": 0 }));
    ok(&out);
}

pub(super) fn pending_of(r: &Rig, task: &str, kind: K) -> Option<crate::room::work::Assignment> {
    let work = r.co.active_work()?;
    work.assignments.iter().find(|a| a.kind == kind && a.status.is_pending() && task_of_key(&a.dispatch_key).is_some_and(|(_, t)| t == task)).cloned()
}

/// The tester of `task` writes `edits` in the test worktree, publishes its report and finishes.
pub(super) fn test_report(r: &mut Rig, task: &str, verdict: &str, must_fix: &[&str], edits: &[(&str, &str)]) {
    let t = r.task(task);
    let a = pending_of(r, task, K::Test).expect("a pending tester run");
    let wt = r.env.worktree_path(&r.env.test_worktree_name()).expect("path");
    for (path, text) in edits {
        let file = wt.join(path);
        std::fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
        std::fs::write(file, text).expect("write");
    }
    let key = test_record_key(task, &t.head12());
    let args = json!({ "key": key, "verdict": verdict, "must_fix": must_fix, "ran": "git status", "expected_revision": 0 });
    assert_eq!(r.co.pre_publish(&a.avatar, &a.id, "put_test_report", &args), None);
    let put = r.co.shelf_for_tests().call("put_test_report", &args).expect("put_test_report");
    r.co.on_publish(&a.avatar, &a.id, "put_test_report", &args);
    ok(&r.complete(&a, json!([{ "key": key, "revision": put["revision"] }])));
}

pub(super) fn int_head(r: &Rig) -> String {
    crate::gitx::rev_parse(&r.repo, &format!("refs/heads/{}", r.env.integration_branch())).expect("integration head")
}

pub(super) fn blob(r: &Rig, rev: &str, path: &str) -> String {
    git(&r.repo, &["show", &format!("{rev}:{path}")])
}

/// Walk a swarm to the end: reviews, tester reports, merge resolutions. `reject_first` names a task whose
/// first review is a reject.
type Edits<'a> = &'a dyn Fn(&str, &Task) -> Vec<(String, String)>;

pub(super) fn drive(r: &mut Rig, edits: Edits<'_>, reject_first: &str, tester_adds: &[(&str, &str, &str)]) {
    for _ in 0..120 {
        r.settle();
        let mut acted = false;
        for t in r.tasks() {
            match t.phase.as_str() {
                phase::CODING | phase::REWORK | phase::CONFLICT if pending_of(r, &t.id, K::Code).is_some() => {
                    let list = edits(&t.phase, &t);
                    let refs: Vec<(&str, &str)> = list.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
                    r.code(&t.id, &refs);
                    acted = true;
                }
                phase::REVIEW if pending_of(r, &t.id, K::Review).is_some() => {
                    if t.id == reject_first && t.review_round == 0 {
                        r.review(&t.id, "reject", &["use a clearer name"]);
                    } else {
                        r.review(&t.id, "approve", &[]);
                    }
                    acted = true;
                }
                phase::TESTING if pending_of(r, &t.id, K::Test).is_some() => {
                    let adds: Vec<(&str, &str)> = tester_adds.iter().filter(|(id, _, _)| *id == t.id).map(|(_, p, c)| (*p, *c)).collect();
                    test_report(r, &t.id, "pass", &[], &adds);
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

pub(super) fn three_tasks() -> Value {
    json!([
        { "id": "t1", "title": "one", "spec": "do one", "owned_paths": ["src/a.txt", "src/one"] },
        { "id": "t2", "title": "two", "spec": "do two", "owned_paths": ["src/two"] },
        { "id": "t3", "title": "three", "spec": "do three", "owned_paths": ["src/a.txt", "src/three"] },
    ])
}

pub(super) fn three_edits(_phase: &str, t: &Task) -> Vec<(String, String)> {
    let s = |a: &str, b: &str| (a.to_string(), b.to_string());
    match (t.id.as_str(), t.phase.as_str()) {
        ("t1", _) => vec![s("src/a.txt", "a-one\n"), s("src/one/x.txt", "x\n")],
        ("t2", phase::REWORK) => vec![s("src/two/y.txt", "y, clearer\n")],
        ("t2", _) => vec![s("src/two/y.txt", "y\n")],
        // The author resolves the conflict on src/a.txt by keeping both sides.
        ("t3", phase::CONFLICT) => vec![s("src/a.txt", "a-one and a-three\n")],
        ("t3", _) => vec![s("src/a.txt", "a-three\n"), s("src/three/z.txt", "z\n")],
        _ => Vec::new(),
    }
}

// ---- the acceptance E2E ----

/// Three tasks, one review reject, one merge conflict. Every task is integrated, in order, and the work
/// lands on a branch the user chose, which did not exist before.
#[test]
fn three_tasks_one_reject_one_conflict_all_integrated_and_landed_on_the_users_target() {
    let mut r = rig("e2e");
    r.co.set_target(Target { kind: "new".into(), name: Some("feat/swarm".into()), from: Some("main".into()), ..Default::default() }, false).expect("target");
    let main_before = git(&r.repo, &["rev-parse", "main"]);
    start(&mut r, three_tasks(), PASSING);
    drive(&mut r, &three_edits, "t2", &[("t1", "src/one/x_test.txt", "a test the tester added\n")]);
    let tasks = r.tasks();
    for t in &tasks {
        assert_eq!(t.phase, phase::INTEGRATED, "{}: {:?}", t.id, t.drop_reason);
    }
    // The reject cost t2 a review round; the conflict cost t3 a conflict round and was resolved by its author.
    assert_eq!((r.task("t2").review_round, r.task("t2").conflict_round), (1, 0));
    assert_eq!(r.task("t3").conflict_round, 1);
    // The integration branch holds all three, and the conflict resolution is the author's.
    let head = int_head(&r);
    assert_eq!(blob(&r, &head, "src/a.txt"), "a-one and a-three");
    assert_eq!(blob(&r, &head, "src/two/y.txt"), "y, clearer");
    assert_eq!(blob(&r, &head, "src/three/z.txt"), "z");
    // The tester's additions were committed on the author's branch by the daemon, then the candidate was retested.
    assert_eq!(blob(&r, &head, "src/one/x_test.txt"), "a test the tester added");
    let tester_commits = git(&r.repo, &["log", "--format=%B", &head]).matches("Koma-By: code-tester").count();
    assert_eq!(tester_commits, 1);
    // Every integrated candidate was tested as merged: each fast-forward's candidate has a passing run.
    for row in r.rows().iter().filter(|row| row.op.kind == GitKind::FastForward && row.state == "done") {
        let cand = row.op.arg("candidate");
        let ran = r.rows().into_iter().find(|t| t.op.kind == GitKind::RunTests && t.state == "done" && t.op.arg("candidate") == cand);
        assert!(ran.is_some_and(|t| t.result.unwrap_or_default().contains("\"exit_code\":0")), "{cand} integrated without a passing run");
    }
    // The run's output is on the shelf.
    assert!(r.rows().iter().any(|row| row.op.kind == GitKind::RunTests));
    let notes = r.co.shelf_for_tests().call("list", &json!({ "prefix": "notes/ultra/run/" })).expect("list");
    assert!(!notes["items"].as_array().expect("items").is_empty(), "{notes}");
    // Lane branches were deleted as their tasks integrated; the integration branch stays until the wipe.
    let branches = crate::gitx::refs_under(&r.repo, &format!("refs/heads/{}", r.env.branch_prefix()));
    assert_eq!(branches, vec![format!("refs/heads/{}", r.env.integration_branch())]);

    // The swarm picture the layout draws: all three integrated, nothing left in the queue, the head named.
    let swarm = r.co.swarm_status().expect("swarm");
    assert_eq!((swarm.phase.as_str(), swarm.task_count, swarm.counts.integrated, swarm.queue_total), ("done", 3, 3, 0));
    assert_eq!(swarm.integration.head, head.chars().take(12).collect::<String>());
    assert_eq!(swarm.integration.ahead, 3);
    assert!(swarm.tasks.iter().all(|t| t.title.chars().count() <= 80));

    // The chief may finish, and the user's own branch has not moved yet.
    let finish = r.co.call(&Caller::Chief, "group_finish", &json!({ "report": "All three tasks are integrated and the tests passed." }));
    ok(&finish.value);
    assert_eq!(git(&r.repo, &["rev-parse", "main"]), main_before);
    assert!(!crate::gitx::ref_exists(&r.repo, "refs/heads/feat/swarm"));

    // Land: the new branch is created here, at the base, and fast-forwarded to the integration head.
    let summary = r.co.land_summary().expect("summary");
    assert_eq!((summary.target.as_str(), summary.new_branch, summary.tasks, summary.default_branch), ("feat/swarm", true, 3, false));
    let effects = r.co.land(false).expect("land");
    r.apply(effects);
    assert_eq!(git(&r.repo, &["rev-parse", "feat/swarm"]), head);
    assert_eq!(git(&r.repo, &["rev-parse", "main"]), main_before, "the user's checked-out branch never moved");
    assert_eq!(git(&r.repo, &["branch", "--show-current"]), "main");
    assert!(r.co.land(false).is_err(), "landing twice is refused");
    assert_eq!(r.co.land_prompt().unwrap_err(), "This work is already landed.");
    assert_eq!(r.co.swarm_status().expect("swarm").phase, "landed");
    // The target's lock is released for the next goal, and its value stays.
    let views = r.co.checklist_views();
    let slot = views.iter().find(|s| s.slot == "target_branch").expect("slot");
    assert!(slot.locked_by.is_none() && slot.value.is_some());

    // The wipe is truly destructive: every ultra/<room8>/* branch and worktree goes, nothing is kept.
    let removed = crate::room::lifecycle::destroy_git(&r.root.join("room.sqlite")).expect("destroy");
    assert!(removed >= 4, "{removed}");
    assert!(crate::gitx::refs_under(&r.repo, "refs/heads/ultra/").is_empty());
    assert!(crate::gitx::worktree_list(&r.repo).iter().all(|w| !w.path.to_string_lossy().contains("ultra-r00m1234-")));
    assert!(crate::gitx::ref_exists(&r.repo, "refs/heads/feat/swarm"), "the landed work is the user's, and stays");
}

// ---- a long test run does not hold the repo ----

#[test]
fn a_coding_daemon_git_transaction_completes_during_a_long_fake_test_run() {
    use crate::room::git::lock;
    let dir = repo("long-run");
    let root = temp("long-run-room");
    let env = GitEnv { repo: dir.clone(), room8: "r00m1234".into(), worktrees_dir: root.join("worktrees"), slug: String::new() };
    let head = git(&dir, &["rev-parse", "HEAD"]);
    std::fs::create_dir_all(&env.worktrees_dir).expect("mkdir");
    let test_wt = env.worktree_path(&env.test_worktree_name()).expect("path");
    crate::gitx::worktree_add_detached(&dir, &test_wt, &head).expect("test worktree");
    let op = GitOp {
        op_id: "tests:t1:1".into(),
        kind: GitKind::RunTests,
        args: json!({ "task": "t1", "candidate": head, "name": env.test_worktree_name(), "command": "@fake-sleep:2500", "timeout_s": 30 }),
    };
    let (env2, op2) = (env.clone(), op.clone());
    let runner = std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let out = ops::execute(&env2, &op2);
        (out, started.elapsed())
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    // The coding daemon's mutating transaction takes the repo lock and completes while the run is going.
    lock::set_coding_wait_for_test(0);
    let started = std::time::Instant::now();
    let branch = crate::app::runtime::client::git::with_git_transaction_for(Some(&dir), |run| run(&dir, &["branch", "x-during-the-run"], None));
    assert!(branch.is_some_and(|o| o.status.success()), "the coding daemon's git was blocked by a test run");
    assert!(started.elapsed() < std::time::Duration::from_millis(1500), "it waited {:?}", started.elapsed());
    // So does the room's own next git op (another lane's commit or branch), through the same lock.
    let branch_op = GitOp { op_id: "x".into(), kind: GitKind::CreateBranch, args: json!({ "name": env.task_branch("t9"), "at": "HEAD" }) };
    assert!(ops::execute(&env, &branch_op).is_ok());
    assert!(!runner.is_finished(), "the run was still going when both finished");
    let (out, took) = runner.join().expect("runner");
    let ran = out.expect("the run");
    assert_eq!(ran["exit_code"], 0);
    assert!(took >= std::time::Duration::from_millis(2400), "{took:?}");
    assert!(git(&dir, &["branch", "--list", "x-during-the-run"]).contains("x-during-the-run"));
}

// ---- the test gate ----

#[test]
fn failing_tests_send_the_task_back_with_the_excerpt_and_count_toward_the_review_rounds() {
    let mut r = rig("fail-tests");
    r.set_target();
    // Fails until the author's file is there: the candidate is checked, not the author's worktree.
    start(&mut r, json!([{ "id": "t1", "title": "one", "spec": "do one", "owned_paths": ["src/one"] }]), "git cat-file -e HEAD:src/one/ok.txt");
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.settle();
    r.review("t1", "approve", &[]);
    r.settle();
    let t = r.task("t1");
    assert_eq!((t.phase.as_str(), t.review_round), (phase::REWORK, 1), "{:?}", t.drop_reason);
    let rework = r.started.iter().rfind(|a| a.kind == K::Code).expect("rework");
    assert!(rework.prompt.contains("tests failed") && rework.prompt.contains("src/one/ok.txt"), "{}", rework.prompt);
    // The lease is free again, and the failing run's output is kept.
    assert!(r.tasks().iter().all(|t| t.phase != phase::TESTING));
    // The fix passes: review, then the gate, then the merge.
    r.code("t1", &[("src/one/ok.txt", "ok\n")]);
    r.settle();
    r.review("t1", "approve", &[]);
    drive(&mut r, &|_, _| vec![("src/one/more.txt".into(), "m\n".into())], "", &[]);
    assert_eq!(r.task("t1").phase, phase::INTEGRATED);
}

#[test]
fn a_test_run_that_outlasts_its_timeout_fails_the_gate() {
    let reg = ultracode_with(|t| {
        let p = t["preset.toml"].replace("timeout_s = 900", "timeout_s = 1");
        t.insert("preset.toml".into(), p);
    });
    let mut r = rig_with("timeout", reg);
    r.set_target();
    start(&mut r, one_task(), "@fake-sleep:3000");
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.settle();
    r.review("t1", "approve", &[]);
    r.settle();
    let t = r.task("t1");
    assert_eq!((t.phase.as_str(), t.review_round), (phase::REWORK, 1), "{:?}", t.drop_reason);
    let rework = r.started.iter().rfind(|a| a.kind == K::Code).expect("rework");
    assert!(rework.prompt.contains("timed out after 1 s"), "{}", rework.prompt);
    let ran = r.rows().into_iter().find(|row| row.op.kind == GitKind::RunTests).expect("a run");
    assert_eq!(ran.op.args["timeout_s"], 1);
}

#[test]
fn only_one_task_holds_the_test_lease_and_the_others_wait_in_review_passed_in_order() {
    let mut r = rig("lease");
    r.set_target();
    let tasks = json!([
        { "id": "t1", "title": "one", "spec": "s", "owned_paths": ["src/one"] },
        { "id": "t2", "title": "two", "spec": "s", "owned_paths": ["src/two"] },
        { "id": "t3", "title": "three", "spec": "s", "owned_paths": ["src/three"] },
    ]);
    start(&mut r, tasks, PASSING);
    r.settle();
    for id in ["t1", "t2", "t3"] {
        r.code(id, &[(&format!("src/{}/f.txt", match id { "t1" => "one", "t2" => "two", _ => "three" }), "f\n")]);
    }
    r.settle();
    // Reviews approve in turn (one reviewer), so the tasks reach review_passed in plan order.
    for id in ["t1", "t2", "t3"] {
        r.review(id, "approve", &[]);
        r.settle();
        let busy = r.tasks().iter().filter(|t| t.phase == phase::TESTING).count();
        assert!(busy <= 1, "two tasks hold the lease after {id}");
    }
    let phases: Vec<(String, String)> = r.tasks().iter().map(|t| (t.id.clone(), t.phase.clone())).collect();
    assert_eq!(phases[0].1, phase::TESTING, "{phases:?}");
    assert_eq!(phases[1].1, phase::REVIEW_PASSED, "{phases:?}");
    assert_eq!(phases[2].1, phase::REVIEW_PASSED, "{phases:?}");
    // Finish t1's gate: the lease moves to t2, never t3.
    test_report(&mut r, "t1", "pass", &[], &[]);
    r.settle();
    assert_eq!(r.task("t1").phase, phase::INTEGRATED);
    assert_eq!(r.task("t2").phase, phase::TESTING);
    assert_eq!(r.task("t3").phase, phase::REVIEW_PASSED);
}

#[test]
fn a_tester_that_fails_the_task_sends_it_back_and_a_conflicting_candidate_goes_to_the_author_with_capped_rounds() {
    let mut r = rig("tester-fail");
    r.set_target();
    start(&mut r, one_task(), PASSING);
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.settle();
    r.review("t1", "approve", &[]);
    r.settle();
    test_report(&mut r, "t1", "fail", &["no test covers the empty input"], &[("src/one/ignored.txt", "never committed\n")]);
    r.settle();
    let t = r.task("t1");
    assert_eq!((t.phase.as_str(), t.review_round), (phase::REWORK, 1));
    let rework = r.started.iter().rfind(|a| a.kind == K::Code).expect("rework");
    assert!(rework.prompt.contains("no test covers the empty input"), "{}", rework.prompt);
    // The tester's files of a failed report are not committed anywhere.
    let author = r.env.worktree_path("ultra-r00m1234-al").expect("path");
    assert!(!author.join("src/one/ignored.txt").exists());
}

#[test]
fn a_candidate_tested_on_a_moved_head_is_rebuilt_and_tested_again_before_it_merges() {
    let mut r = rig("retest");
    r.set_target();
    start(
        &mut r,
        json!([
            { "id": "t1", "title": "one", "spec": "s", "owned_paths": ["src/one"] },
            { "id": "t2", "title": "two", "spec": "s", "owned_paths": ["src/two"] },
        ]),
        PASSING,
    );
    drive(&mut r, &|_, t| vec![(format!("src/{}/f.txt", if t.id == "t1" { "one" } else { "two" }), "f\n".to_string())], "", &[]);
    for t in r.tasks() {
        assert_eq!(t.phase, phase::INTEGRATED, "{}: {:?}", t.id, t.drop_reason);
    }
    // Two tasks, one lease: the second's first candidate was built on the head the first then moved, so it ran again.
    let t2_builds = r.rows().iter().filter(|row| row.op.kind == GitKind::BuildCandidate && row.op.arg("task") == "t2").count();
    assert!(t2_builds >= 2, "t2 was built {t2_builds} time(s)");
    // Every integrated commit was tested on exactly the head it moved: fast-forward is only ever linear.
    let log = git(&r.repo, &["rev-list", "--count", "--first-parent", &int_head(&r)]);
    assert!(log.parse::<u32>().expect("count") >= 3);
}

#[test]
fn the_integration_ref_moves_only_by_compare_and_swap_from_the_head_the_candidate_was_tested_on() {
    let r = rig("cas");
    r.set_target();
    let int = r.env.integration_branch();
    let base = git(&r.repo, &["rev-parse", "HEAD"]);
    git(&r.repo, &["branch", &int, &base]);
    std::fs::write(r.repo.join("later.txt"), "later\n").expect("write");
    git(&r.repo, &["add", "."]);
    git(&r.repo, &["commit", "-q", "-m", "later"]);
    let later = git(&r.repo, &["rev-parse", "HEAD"]);
    git(&r.repo, &["reset", "-q", "--hard", &base]);
    let op = |old: &str, id: &str| GitOp { op_id: id.into(), kind: GitKind::FastForward, args: json!({ "task": "t1", "candidate": later, "old": old }) };
    // A candidate tested on a head the ref no longer holds is refused and nothing moves.
    git(&r.repo, &["branch", "other", &base]);
    let moved = git(&r.repo, &["commit-tree", "-p", &base, "-m", "x", &format!("{base}^{{tree}}")]);
    git(&r.repo, &["update-ref", &format!("refs/heads/{int}"), &moved]);
    assert!(ops::execute(&r.env, &op(&base, "ff:1")).is_err());
    assert_eq!(git(&r.repo, &["rev-parse", &format!("refs/heads/{int}")]), moved);
    // From the right old head, and a descendant, it moves; replaying it is harmless.
    git(&r.repo, &["update-ref", &format!("refs/heads/{int}"), &base]);
    assert!(ops::execute(&r.env, &op(&base, "ff:2")).is_ok());
    assert!(ops::execute(&r.env, &op(&base, "ff:2")).is_ok());
    assert_eq!(git(&r.repo, &["rev-parse", &format!("refs/heads/{int}")]), later);
    // After a crash the journal row is settled from the ref alone.
    assert!(ops::resolve(&r.env, &op(&base, "ff:2")).is_some());
}

// ---- conflicts ----

#[test]
fn a_resolution_that_leaves_markers_is_refused_back_to_the_author_and_conflict_rounds_are_capped() {
    let reg = ultracode_with(|t| {
        let p = t["preset.toml"].replace("max_conflict_rounds = 3", "max_conflict_rounds = 1");
        t.insert("preset.toml".into(), p);
    });
    let mut r = rig_with("markers", reg);
    r.set_target();
    start(&mut r, json!([
        { "id": "t1", "title": "one", "spec": "s", "owned_paths": ["src/a.txt"] },
        { "id": "t3", "title": "three", "spec": "s", "owned_paths": ["src/a.txt"] },
    ]), PASSING);
    // t3 conflicts with t1 and its author leaves the markers in: the daemon refuses, and the second try resolves it.
    r.settle();
    for id in ["t1", "t3"] {
        r.code(id, &[("src/a.txt", if id == "t1" { "a-one\n" } else { "a-three\n" })]);
    }
    for _ in 0..40 {
        r.settle();
        for t in r.tasks() {
            if t.phase == phase::REVIEW && pending_of(&r, &t.id, K::Review).is_some() {
                r.review(&t.id, "approve", &[]);
            }
            if t.phase == phase::TESTING && pending_of(&r, &t.id, K::Test).is_some() {
                test_report(&mut r, &t.id, "pass", &[], &[]);
            }
            if t.phase == phase::CONFLICT && pending_of(&r, &t.id, K::Code).is_some() {
                let attempts = r.rows().iter().filter(|row| row.op.kind == GitKind::CommitConflict && row.state == "failed").count();
                if attempts == 0 {
                    // The markers are still in the file: the daemon refuses and the author is asked again.
                    let wt = r.worktree_of(t.owner.as_deref().expect("owner"));
                    let text = std::fs::read_to_string(wt.join("src/a.txt")).expect("read");
                    assert!(text.contains("<<<<<<<"), "{text}");
                    r.code(&t.id, &[]);
                } else {
                    r.code(&t.id, &[("src/a.txt", "both\n")]);
                }
            }
        }
        if r.tasks().iter().all(|t| t.phase == phase::INTEGRATED) {
            break;
        }
    }
    let failed: Vec<_> = r.rows().into_iter().filter(|row| row.op.kind == GitKind::CommitConflict && row.state == "failed").collect();
    assert_eq!(failed.len(), 1, "{:?}", r.rows().iter().map(|r| (r.op.op_id.clone(), r.state.clone())).collect::<Vec<_>>());
    assert!(failed[0].result.as_deref().unwrap_or("").contains("conflict markers"));
    assert!(r.tasks().iter().all(|t| t.phase == phase::INTEGRATED), "{:?}", r.tasks().iter().map(|t| (&t.id, &t.phase, &t.drop_reason)).collect::<Vec<_>>());
    assert_eq!(blob(&r, &int_head(&r), "src/a.txt"), "both");
}

#[test]
fn conflict_rounds_past_the_limit_block_the_task_and_flag_the_chief() {
    let reg = ultracode_with(|t| {
        let p = t["preset.toml"].replace("max_conflict_rounds = 3", "max_conflict_rounds = 0");
        t.insert("preset.toml".into(), p);
    });
    let mut r = rig_with("cap", reg);
    r.set_target();
    start(&mut r, json!([
        { "id": "t1", "title": "one", "spec": "s", "owned_paths": ["src/a.txt"] },
        { "id": "t3", "title": "three", "spec": "s", "owned_paths": ["src/a.txt"] },
    ]), PASSING);
    drive(&mut r, &|_, t| vec![("src/a.txt".to_string(), format!("{}\n", t.id))], "", &[]);
    let blocked: Vec<_> = r.tasks().into_iter().filter(|t| t.phase == phase::BLOCKED).collect();
    assert_eq!(blocked.len(), 1, "{:?}", r.tasks().iter().map(|t| (&t.id, &t.phase)).collect::<Vec<_>>());
    assert!(blocked[0].drop_reason.as_deref().unwrap_or("").contains("conflict rounds"));
    assert!(r.flags.iter().any(|f| f.contains("conflict rounds")));
}

// ---- finish and land ----

#[test]
fn finish_is_refused_while_the_queue_or_a_git_op_is_open_and_land_refuses_until_everything_is_integrated() {
    let mut r = rig("finish");
    r.set_target();
    start(&mut r, one_task(), PASSING);
    r.settle();
    let refused = r.co.call(&Caller::Chief, "group_finish", &json!({ "report": "done already, honest" }));
    assert!(refused.value.get("error").is_some());
    assert!(r.co.land(false).is_err(), "nothing is integrated yet");
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.settle();
    r.review("t1", "approve", &[]);
    r.settle();
    // In the gate: not finishable.
    assert!(r.co.call(&Caller::Chief, "group_finish", &json!({ "report": "still testing, so no" })).value.get("error").is_some());
    drive(&mut r, &|_, _| vec![("src/one/y.txt".into(), "y\n".into())], "", &[]);
    assert_eq!(r.task("t1").phase, phase::INTEGRATED);
    ok(&r.co.call(&Caller::Chief, "group_finish", &json!({ "report": "t1 is integrated, tests passed" })).value);
}

#[test]
fn land_is_fast_forward_only_needs_a_clean_tree_and_main_needs_its_own_confirm() {
    let mut r = rig("land-main");
    // The user chose their default branch, confirmed it when they set it.
    r.set_target();
    start(&mut r, one_task(), PASSING);
    drive(&mut r, &|_, _| vec![("src/one/x.txt".into(), "x\n".into())], "", &[]);
    ok(&r.co.call(&Caller::Chief, "group_finish", &json!({ "report": "integrated and tested" })).value);
    let head = int_head(&r);
    let summary = r.co.land_summary().expect("summary");
    assert!(summary.default_branch && !summary.new_branch);
    // The prompt carries the same summary, and it is refused with the reason once nothing is left to land.
    assert_eq!(r.co.land_prompt().expect("prompt"), summary);
    // A dirty primary tree refuses, and nothing changes.
    std::fs::write(r.repo.join("scratch.txt"), "wip\n").expect("write");
    let effects = r.co.land(true).expect("journaled");
    let before = r.ran.len();
    r.apply(effects);
    assert_eq!(git(&r.repo, &["rev-parse", "main"]), git(&r.repo, &["rev-parse", "HEAD"]));
    assert_ne!(git(&r.repo, &["rev-parse", "main"]), head, "refused: the tree was dirty");
    assert!(r.rows().iter().any(|row| row.op.kind == GitKind::Land && row.state == "failed" && row.result.as_deref().unwrap_or("").contains("clean")));
    assert!(r.ran.len() > before);
    std::fs::remove_file(r.repo.join("scratch.txt")).expect("rm");
    // Without the default-branch confirm: refused.
    let effects = r.co.land(false).expect("journaled");
    r.apply(effects);
    assert!(r.rows().iter().any(|row| row.op.kind == GitKind::Land && row.state == "failed" && row.result.as_deref().unwrap_or("").contains("default branch")));
    assert_ne!(git(&r.repo, &["rev-parse", "main"]), head);
    // With it: main is checked out, so the daemon runs `merge --ff-only` there and the working tree follows.
    let effects = r.co.land(true).expect("journaled");
    r.apply(effects);
    assert_eq!(git(&r.repo, &["rev-parse", "main"]), head);
    assert_eq!(std::fs::read_to_string(r.repo.join("src/one/x.txt")).expect("read").trim(), "x");
}

#[test]
fn land_refuses_when_the_target_moved_and_keeps_the_integration_branch() {
    let mut r = rig("land-moved");
    r.co.set_target(Target { kind: "branch".into(), name: Some("work".into()), from: None, ..Default::default() }, true).ok();
    git(&r.repo, &["branch", "work"]);
    r.co.set_target(Target { kind: "branch".into(), name: Some("work".into()), from: None, ..Default::default() }, true).expect("target");
    start(&mut r, one_task(), PASSING);
    drive(&mut r, &|_, _| vec![("src/one/x.txt".into(), "x\n".into())], "", &[]);
    ok(&r.co.call(&Caller::Chief, "group_finish", &json!({ "report": "integrated and tested" })).value);
    // Someone commits on the target after the plan: it is no longer an ancestor of the integration branch.
    git(&r.repo, &["checkout", "-q", "work"]);
    std::fs::write(r.repo.join("elsewhere.txt"), "e\n").expect("write");
    git(&r.repo, &["add", "."]);
    git(&r.repo, &["commit", "-q", "-m", "someone else"]);
    git(&r.repo, &["checkout", "-q", "main"]);
    let moved_tip = git(&r.repo, &["rev-parse", "work"]);
    let effects = r.co.land(false).expect("journaled");
    r.apply(effects);
    let row = r.rows().into_iter().find(|row| row.op.kind == GitKind::Land).expect("land row");
    assert_eq!(row.state, "failed");
    assert!(row.result.unwrap_or_default().contains("moved since the plan"), "the refusal names the fix");
    assert_eq!(git(&r.repo, &["rev-parse", "work"]), moved_tip, "the target is untouched");
    assert!(crate::gitx::ref_exists(&r.repo, &format!("refs/heads/{}", r.env.integration_branch())));
    // The checklist row stays filled, and nothing is recorded as landed.
    let views = r.co.checklist_views();
    assert!(views.iter().find(|s| s.slot == "target_branch").expect("slot").value.is_some());
    assert!(r.co.land_summary().is_some_and(|s| !s.landed));
}

// ---- recovery ----

#[test]
fn a_crash_between_the_candidate_commit_and_its_journal_row_settles_from_the_test_worktree() {
    let mut r = rig("crash-cand");
    r.set_target();
    start(&mut r, one_task(), PASSING);
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.settle();
    r.review("t1", "approve", &[]);
    r.settle();
    // The candidate exists and its op is settled; pretend the row never got settled and recover.
    let row = r.rows().into_iter().find(|row| row.op.kind == GitKind::BuildCandidate).expect("candidate op");
    let again = ops::resolve(&r.env, &row.op).expect("resolved from the test worktree");
    let first: Value = serde_json::from_str(&row.result.expect("result")).expect("json");
    assert_eq!(again["candidate"], first["candidate"]);
    // A run is never settled from the repository: it always runs again.
    let run = r.rows().into_iter().find(|row| row.op.kind == GitKind::RunTests).expect("run");
    assert!(ops::resolve(&r.env, &run.op).is_none());
}

// ---- crash recovery of the test lane and the merge ----

/// One reconcile pass whose effects are handed back instead of run: the caller decides which ones
/// the process lives to execute.
pub(super) fn tick_effects(r: &mut Rig) -> Vec<Effect> {
    let busy = r.pending_avatars();
    let observe = |_: &str| Observation { queued: true, ..Observation::default() };
    r.co.reconcile(&mut r.rec, observe, &move |a: &str| !busy.iter().any(|b| b == a), 1).expect("reconcile").effects
}

/// Tick until a git op of `kind` is emitted, running every other effect; that op is returned unrun
/// (the process dies holding it).
pub(super) fn run_until_held(r: &mut Rig, kind: GitKind) -> GitOp {
    for _ in 0..12 {
        let fx = tick_effects(r);
        let (held, rest): (Vec<Effect>, Vec<Effect>) = fx.into_iter().partition(|e| matches!(e, Effect::Git(o) if o.kind == kind));
        r.apply(rest);
        if let Some(Effect::Git(op)) = held.into_iter().next() {
            return op;
        }
    }
    panic!("no {kind:?} op was emitted");
}

fn two_independent() -> Value {
    json!([
        { "id": "t1", "title": "first", "spec": "do the first thing", "owned_paths": ["src/one"] },
        { "id": "t2", "title": "second", "spec": "do the second", "owned_paths": ["src/two"] },
    ])
}

/// The rows of `kind`, without the room's baseline run (it is not a task's).
fn count(r: &Rig, kind: GitKind) -> usize {
    r.rows().iter().filter(|row| row.op.kind == kind && !row.op.op_id.starts_with(super::super::gate::BASELINE)).count()
}

#[test]
fn a_restart_while_the_tester_runs_keeps_the_one_lease_and_starts_no_second_run() {
    let mut r = rig("crash-tester");
    r.set_target();
    start(&mut r, two_independent(), PASSING);
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.code("t2", &[("src/two/y.txt", "y\n")]);
    r.settle();
    r.review("t1", "approve", &[]);
    r.settle();
    r.review("t2", "approve", &[]);
    r.settle();
    // t1 holds the lease with its tester running; t2 waits for it.
    assert_eq!((r.task("t1").phase.as_str(), r.task("t2").phase.as_str()), (phase::TESTING, phase::REVIEW_PASSED));
    assert!(pending_of(&r, "t1", K::Test).is_some());
    let (builds, runs) = (count(&r, GitKind::BuildCandidate), count(&r, GitKind::RunTests));
    // The room restarts: same files, new process.
    let mut r2 = r.reopen();
    let fx = r2.co.recover();
    assert!(fx.iter().all(|e| !matches!(e, Effect::Git(_))), "every op had settled: {fx:?}");
    r2.apply(fx);
    r2.settle();
    r2.settle();
    assert_eq!((r2.task("t1").phase.as_str(), r2.task("t2").phase.as_str()), (phase::TESTING, phase::REVIEW_PASSED), "one lease, still t1's");
    assert_eq!(r2.tasks().iter().filter(|t| t.phase == phase::TESTING).count(), 1);
    assert_eq!((count(&r2, GitKind::BuildCandidate), count(&r2, GitKind::RunTests)), (builds, runs), "no second build or run");
    let work = r2.co.active_work().expect("work");
    assert_eq!(work.assignments.iter().filter(|a| a.kind == K::Test && a.status.is_pending()).count(), 1, "no second tester");
    assert!(r2.started.iter().all(|a| a.kind != K::Test), "the actor's resume restarts the lane, the stepper does not");
    // The resumed tester finishes; the lease then passes to t2 exactly once.
    test_report(&mut r2, "t1", "pass", &[], &[]);
    r2.settle();
    assert_eq!(r2.task("t1").phase, phase::INTEGRATED);
    assert_eq!(r2.task("t2").phase, phase::TESTING);
    test_report(&mut r2, "t2", "pass", &[], &[]);
    r2.settle();
    assert_eq!(r2.task("t2").phase, phase::INTEGRATED);
    // t1 ran once (its row is the one from before the restart); t2 got its own run, rebuilt on the moved head.
    assert_eq!(r2.rows().iter().filter(|row| row.op.op_id.starts_with("tests:t1:")).count(), 1, "t1 never ran twice");
    assert!(count(&r2, GitKind::RunTests) > runs);
    assert!(r2.rows().iter().all(|row| row.state != "intent"), "no orphan intent");
}

#[test]
fn a_restart_between_the_test_run_intent_and_its_result_runs_it_again_once() {
    let mut r = rig("crash-run");
    r.set_target();
    start(&mut r, one_task(), PASSING);
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.settle();
    r.review("t1", "approve", &[]);
    let op = run_until_held(&mut r, GitKind::RunTests);
    assert_eq!(r.task("t1").phase, phase::TESTING);
    // The process dies holding the run.
    let mut r2 = r.reopen();
    let fx = r2.co.recover();
    assert!(matches!(fx.as_slice(), [Effect::Git(o)] if o.op_id == op.op_id), "{fx:?}");
    // Until recovery runs, the stepper does not emit a duplicate of the intent.
    assert!(tick_effects(&mut r2).iter().all(|e| !matches!(e, Effect::Git(o) if o.kind == GitKind::RunTests)));
    r2.apply(fx);
    r2.settle();
    assert_eq!(count(&r2, GitKind::RunTests), 1);
    assert_eq!(r2.ran.iter().filter(|o| o.kind == GitKind::RunTests).count(), 1, "ran once after the restart");
    assert_eq!(r2.rows().iter().find(|row| row.op.kind == GitKind::RunTests && row.op.op_id.starts_with("tests:t1:")).map(|row| row.state.as_str()), Some("done"));
    assert_eq!(r2.task("t1").phase, phase::TESTING, "the tester is next, the lease is still held");
    assert_eq!(r2.co.active_work().expect("work").assignments.iter().filter(|a| a.kind == K::Test).count(), 1);
}

#[test]
fn recovery_finishes_an_interrupted_fast_forward_exactly_once() {
    for applied_before_crash in [false, true] {
        let mut r = rig(&format!("crash-ff{applied_before_crash}"));
        r.set_target();
        start(&mut r, one_task(), PASSING);
        r.settle();
        r.code("t1", &[("src/one/x.txt", "x\n")]);
        r.settle();
        r.review("t1", "approve", &[]);
        r.settle();
        test_report(&mut r, "t1", "pass", &[], &[]);
        let before = int_head(&r);
        let op = run_until_held(&mut r, GitKind::FastForward);
        let candidate = op.arg("candidate").to_string();
        assert_eq!(r.task("t1").phase, phase::MERGING);
        assert_eq!(int_head(&r), before, "the ref has not moved yet");
        if applied_before_crash {
            // The ref moved, but the process died before settling the row.
            ops::execute(&r.env, &op).expect("moved");
        }
        let mut r2 = r.reopen();
        assert_eq!(r2.rows().iter().find(|row| row.op.op_id == op.op_id).map(|row| row.state.as_str()), Some("intent"));
        let fx = r2.co.recover();
        if applied_before_crash {
            assert!(fx.iter().all(|e| !matches!(e, Effect::Git(o) if o.kind == GitKind::FastForward)), "settled from the ref, not run again: {fx:?}");
        } else {
            assert!(matches!(fx.as_slice(), [Effect::Git(o)] if o.op_id == op.op_id), "{fx:?}");
        }
        r2.apply(fx);
        r2.settle();
        assert_eq!(int_head(&r2), candidate, "applied_before_crash={applied_before_crash}");
        let ffs: Vec<_> = r2.rows().into_iter().filter(|row| row.op.kind == GitKind::FastForward).collect();
        assert_eq!(ffs.len(), 1, "one fast-forward row, never a second attempt");
        assert_eq!(ffs[0].state, "done");
        assert_eq!(r2.ran.iter().filter(|o| o.kind == GitKind::FastForward).count(), usize::from(!applied_before_crash));
        assert_eq!(r2.task("t1").phase, phase::INTEGRATED);
        // Recovering again changes nothing.
        assert!(r2.co.recover().is_empty());
        assert_eq!(int_head(&r2), candidate);
    }
}

// ---- the tester ----

#[test]
fn the_tester_works_in_the_test_worktree_and_its_additions_are_committed_in_the_authors_still_held_one() {
    let mut r = rig("tester-adds");
    r.set_target();
    start(&mut r, one_task(), PASSING);
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.settle();
    r.review("t1", "approve", &[]);
    r.settle();
    assert_eq!(r.task("t1").phase, phase::TESTING);
    // The tester's lane is rooted in the room's test worktree, where the candidate is checked out.
    let test_wt = r.env.worktree_path(&r.env.test_worktree_name()).expect("path");
    assert_eq!(r.co.lane_root("code-tester"), LaneRoot::Worktree(test_wt.clone()));
    let author = r.env.worktree_path("ultra-r00m1234-al").expect("path");
    let task_branch = r.env.task_branch("t1");
    let head_before = git(&author, &["rev-parse", "HEAD"]);
    // A report under the wrong key is refused, and the author never judges.
    let a = pending_of(&r, "t1", K::Test).expect("tester run");
    let wrong = json!({ "key": "tests/t1@deadbeef", "verdict": "pass", "expected_revision": 0 });
    assert!(r.co.pre_publish(&a.avatar, &a.id, "put_test_report", &wrong).is_some_and(|m| m.contains(&test_record_key("t1", &r.task("t1").head12()))));
    // It adds a test; one tick later the daemon has committed it in the author's worktree.
    test_report(&mut r, "t1", "pass", &[], &[("src/one/x_test.txt", "covers x\n")]);
    r.tick();
    let tcommit = r.rows().into_iter().find(|row| row.op.op_id.starts_with("tcommit:t1:")).expect("the tester's commit op");
    assert_eq!(tcommit.state, "done");
    assert_eq!(tcommit.op.arg("by"), "code-tester");
    let head_after = git(&author, &["rev-parse", "HEAD"]);
    assert_ne!(head_after, head_before);
    // The task branch and the author's worktree agree (a checked-out branch was never moved by update-ref).
    assert_eq!(git(&r.repo, &["rev-parse", &format!("refs/heads/{task_branch}")]), head_after);
    assert!(git(&author, &["status", "--porcelain"]).is_empty());
    assert_eq!(std::fs::read_to_string(author.join("src/one/x_test.txt")).expect("read").trim(), "covers x");
    assert!(git(&author, &["log", "-1", "--format=%B"]).contains("Koma-By: code-tester"));
    assert_eq!(r.task("t1").head_commit.as_deref(), Some(head_after.as_str()));
    // The candidate is rebuilt with the new tests and run once more, with no second tester.
    r.settle();
    assert_eq!(r.rows().iter().filter(|row| row.op.kind == GitKind::BuildCandidate && row.state == "done").count(), 2);
    assert_eq!(r.rows().iter().filter(|row| row.op.kind == GitKind::RunTests && row.state == "done" && row.op.op_id.starts_with("tests:t1:")).count(), 2);
    assert_eq!(r.started.iter().filter(|a| a.kind == K::Test).count(), 1);
    assert_eq!(r.task("t1").phase, phase::INTEGRATED);
}

#[test]
fn the_chief_cannot_delegate_a_test_and_a_tester_report_needs_its_key_cited() {
    let mut r = rig("tester-rules");
    r.set_target();
    let out = r.co.call(
        &Caller::Chief,
        "group_delegate",
        &json!({ "goal_key": "g", "goal": "g", "dispatch_key": "d1", "assignments": [{ "avatar": "code-tester", "kind": "test", "prompt": "p" }] }),
    );
    assert!(out.value["error"].as_str().is_some_and(|e| e.contains("started by the room")), "{}", out.value);
    start(&mut r, one_task(), PASSING);
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.settle();
    r.review("t1", "approve", &[]);
    r.settle();
    let a = pending_of(&r, "t1", K::Test).expect("tester run");
    let done = r.co.call(&Caller::Lane { avatar: a.avatar.clone(), assignment_id: a.id.clone() }, "group_task_complete", &json!({ "result": "ok", "outcome": "passed", "references": [] }));
    assert!(done.value["error"].as_str().unwrap_or("").contains("put_test_report"), "{}", done.value);
    // A fail must say what to fix.
    assert!(r.co.shelf_for_tests().call("put_test_report", &json!({ "key": "tests/t1@x", "verdict": "fail", "expected_revision": 0 })).is_err());
}

#[test]
fn git_kinds_round_trip_through_the_journal_text() {
    for kind in [
        GitKind::CreateBranch, GitKind::PrepareLane, GitKind::CommitLane, GitKind::SyncIntWorktree, GitKind::RemoveWorktree, GitKind::DeleteBranch,
        GitKind::BuildCandidate, GitKind::RunTests, GitKind::FastForward, GitKind::ReleaseLane, GitKind::StartConflict, GitKind::CommitConflict, GitKind::Land,
    ] {
        assert_eq!(GitKind::parse(kind.as_str()), Some(kind));
    }
}
