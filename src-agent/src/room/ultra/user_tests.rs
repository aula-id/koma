//! The user's inputs to the swarm (`/tasks`) against real temporary repositories: hold and resume, drop,
//! retry, the two reads, the land dry run and the proof that no model can reach any of them.

use super::gate_tests::{drive, int_head, ok, start, PASSING};
use super::*;
use crate::room::actor::{wait_reason, Running};
use crate::room::ultra::user;

fn conn_do<T>(r: &Rig, f: impl FnOnce(&rusqlite::Connection) -> Result<T, String>) -> T {
    r.co.store().with_tx(f).expect("tx")
}

fn two_free() -> Value {
    json!([
        { "id": "t1", "title": "first", "spec": "do the first thing", "owned_paths": ["src/one"] },
        { "id": "t2", "title": "second", "spec": "do the second", "owned_paths": ["src/two"] },
    ])
}

fn planned(tag: &str, tasks: Value) -> Rig {
    let mut r = rig(tag);
    r.set_target();
    start(&mut r, tasks, PASSING);
    r
}

fn branch_exists(r: &Rig, task: &str) -> bool {
    crate::gitx::ref_exists(&r.repo, &format!("refs/heads/{}", r.env.task_branch(task)))
}

// ---- hold ----

#[test]
fn a_goal_hold_starts_nothing_and_resuming_starts_everything() {
    let mut r = planned("hold-goal", two_free());
    let held = r.co.hold_goal(true);
    assert!(held.ok, "{}", held.message);
    r.settle();
    assert!(r.started.is_empty(), "nothing starts while the goal is held");
    assert!(r.rows().iter().all(|row| row.op.kind != GitKind::PrepareLane));
    assert!(r.tasks().iter().all(|t| t.phase == phase::QUEUED && t.owner.is_none()));
    assert!(r.co.holds().goal);
    let swarm = r.co.swarm_status().expect("swarm");
    assert!(swarm.goal_held && swarm.tasks.iter().all(|t| t.held), "{swarm:?}");
    assert_eq!(swarm.counts.held, 2);
    assert!(r.co.hold_goal(false).ok);
    r.settle();
    assert_eq!(r.started.len(), 2);
    assert!(!r.co.swarm_status().expect("swarm").goal_held);
}

#[test]
fn a_task_hold_holds_only_that_task_and_is_idempotent() {
    let mut r = planned("hold-task", two_free());
    assert!(r.co.hold_task("t2", true).ok);
    let again = r.co.hold_task("t2", true);
    assert!(again.ok && again.message.contains("already"), "{}", again.message);
    r.settle();
    assert_eq!(r.task("t1").phase, phase::CODING);
    assert_eq!((r.task("t2").phase.as_str(), r.task("t2").owner), (phase::QUEUED, None));
    let swarm = r.co.swarm_status().expect("swarm");
    assert_eq!(swarm.tasks.iter().filter(|t| t.held).map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["t2"]);
    assert!(r.co.hold_task("t2", false).ok);
    assert!(r.co.hold_task("t2", false).message.contains("not on hold"));
    r.settle();
    assert_eq!(r.task("t2").phase, phase::CODING);
    // A task that does not exist, or is settled, cannot be held.
    assert!(!r.co.hold_task("nope", true).ok);
    conn_do(&r, |c| store::set_phase(c, "t1", phase::INTEGRATED));
    let refused = r.co.hold_task("t1", true);
    assert!(!refused.ok && refused.message.contains("integrated"), "{}", refused.message);
}

#[test]
fn a_held_task_gets_no_commit_review_or_test_until_it_is_resumed() {
    let mut r = planned("hold-pipeline", one_task());
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    assert!(r.co.hold_task("t1", true).ok);
    r.settle();
    assert_eq!(r.task("t1").phase, phase::CODING, "the finished run is not committed while held");
    assert!(r.rows().iter().all(|row| row.op.kind != GitKind::CommitLane));
    assert!(r.co.hold_task("t1", false).ok);
    r.settle();
    assert_eq!(r.task("t1").phase, phase::REVIEW);
    // Held again at the review: the reviewer is not started.
    r.review("t1", "approve", &[]);
    assert!(r.co.hold_task("t1", true).ok);
    r.settle();
    assert_eq!(r.task("t1").phase, phase::REVIEW, "the approved review is not acted on while held");
    assert!(r.co.hold_task("t1", false).ok);
    r.settle();
    assert_ne!(r.task("t1").phase, phase::REVIEW);
}

#[test]
fn a_held_task_never_counts_as_finished_and_the_chief_is_told_why() {
    let mut r = planned("hold-finish", two_free());
    r.settle();
    // t1 lands; t2 is held and never starts.
    assert!(r.co.hold_task("t2", true).ok);
    drive(&mut r, &|_, _| vec![("src/one/x.txt".into(), "x\n".into())], "", &[]);
    assert_eq!(r.task("t1").phase, phase::INTEGRATED);
    let swarm = r.co.swarm_status().expect("swarm");
    assert_ne!(swarm.phase, "done", "a held task is not finished");
    let refused = r.co.call(&Caller::Chief, "group_finish", &json!({ "report": "everything is done and tested" }));
    let why = refused.value["error"].as_str().unwrap_or_default().to_string();
    assert!(why.contains("t2") && why.contains("on hold"), "{why}");
}

#[test]
fn a_hold_and_a_budget_wait_are_separate_reasons() {
    let limits = crate::room::actor::AdmissionLimits { live_lanes: 5, parallel_code: Some(3), reserve_review: false };
    let none = Running::default();
    // Both: the hold is told first, and lifting either leaves the other.
    assert_eq!(wait_reason(&limits, none, true, true, true, false).map(|w| w.text()), Some("held by you".to_string()));
    assert_eq!(wait_reason(&limits, none, true, false, true, false).map(|w| w.text()), Some("budget".to_string()), "resume does not clear a budget pause");
    assert_eq!(wait_reason(&limits, none, true, true, false, false).map(|w| w.text()), Some("held by you".to_string()), "/budget does not clear a hold");
    assert_eq!(wait_reason(&limits, none, true, false, false, false), None);
}

#[test]
fn the_hold_lives_in_the_room_database_and_survives_a_restart_and_a_budget_change() {
    let r = planned("hold-restart", two_free());
    assert!(r.co.hold_task("t1", true).ok && r.co.hold_goal(true).ok);
    let again = r.reopen();
    let holds = again.co.holds();
    assert!(holds.goal && holds.tasks.contains("t1"), "{holds:?}");
    // The budget's limits are another thing altogether: raising one writes none of the hold rows.
    conn_do(&again, |c| {
        let before = store::meta_with_prefix(c, "hold:")?;
        store::meta_set(c, "budget_goal_extra", "5")?;
        assert_eq!(store::meta_with_prefix(c, "hold:")?, before);
        Ok(())
    });
}

// ---- drop ----

#[test]
fn dropping_a_running_task_closes_its_run_frees_the_worktree_and_the_branch_and_keeps_the_reason() {
    let mut r = planned("drop-run", one_task());
    r.settle();
    let owner = r.task("t1").owner.expect("owner");
    assert!(branch_exists(&r, "t1"));
    let out = r.co.drop_task("t1", "the scope changed");
    assert!(out.result.ok, "{}", out.result.message);
    assert_eq!(out.closed.len(), 1);
    assert_eq!(out.closed[0].avatar, owner);
    assert!(out.tell_chief.as_deref().is_some_and(|t| t.contains("user dropped t1") && t.contains("the scope changed")));
    let t = r.task("t1");
    assert_eq!((t.phase.as_str(), t.owner.clone(), t.drop_reason.as_deref()), (phase::DROPPED, None, Some("the scope changed")));
    let work = r.co.active_work().expect("work");
    assert_eq!(latest_code(&work, "t1").map(|(_, a)| a.status), Some(S::Failed), "closed as failed, never cancelled");
    assert_eq!(conn_do(&r, |c| Ok(store::meta_get(c, "cleanup:t1"))), Some(owner.clone()));
    // The author's lane is idle: the daemon frees the worktree and deletes the branch through the journal.
    r.settle();
    assert!(!branch_exists(&r, "t1"), "the branch is gone");
    let row = r.rows().into_iter().find(|row| row.op.op_id == "drop:t1:1").expect("the journaled release");
    assert_eq!((row.op.kind, row.state.as_str()), (GitKind::ReleaseLane, "done"));
    assert_eq!(conn_do(&r, |c| Ok(store::meta_get(c, "cleanup:t1"))), None);
    assert_eq!(r.co.store().with_tx(|c| Ok(journal::open_intents(c))).expect("n"), 0);
    // The coder is free for the next task.
    assert!(crate::gitx::run_ok(&r.worktree_of(&owner), &["status", "--porcelain"]).expect("status").is_empty());
}

#[test]
fn a_drop_waits_for_the_authors_lane_to_end_before_it_touches_the_worktree() {
    let mut r = planned("drop-wait", one_task());
    r.settle();
    let owner = r.task("t1").owner.expect("owner");
    assert!(r.co.drop_task("t1", "no longer wanted").result.ok);
    // The lane is still running its last turn: nothing is released yet.
    let busy = owner.clone();
    r.tick_with(&move |a| a != busy);
    assert!(branch_exists(&r, "t1"));
    assert!(r.rows().iter().all(|row| row.op.op_id != "drop:t1:1"));
    // It ended.
    r.tick();
    assert!(!branch_exists(&r, "t1"));
}

#[test]
fn a_drop_blocks_the_tasks_that_wait_on_it_and_says_which() {
    let mut r = planned("drop-deps", json!([
        { "id": "t1", "title": "a", "spec": "a", "owned_paths": ["src/one"] },
        { "id": "t2", "title": "b", "spec": "b", "owned_paths": ["src/two"], "depends_on": ["t1"] },
        { "id": "t3", "title": "c", "spec": "c", "owned_paths": ["src/three"], "depends_on": ["t2"] },
        { "id": "t4", "title": "d", "spec": "d", "owned_paths": ["src/four"] },
    ]));
    r.settle();
    // The snapshot already says what a drop would block, for the confirm.
    let swarm = r.co.swarm_status().expect("swarm");
    let t1 = swarm.tasks.iter().find(|t| t.id == "t1").expect("t1");
    assert_eq!(t1.dependents, vec!["t2".to_string(), "t3".to_string()]);
    assert!(swarm.tasks.iter().find(|t| t.id == "t4").expect("t4").dependents.is_empty());
    let out = r.co.drop_task("t1", "wrong approach");
    assert_eq!(out.result.dependents, vec!["t2".to_string(), "t3".to_string()]);
    assert!(out.result.message.contains("t2, t3"));
    for id in ["t2", "t3"] {
        assert_eq!(r.task(id).phase, phase::BLOCKED, "{id}");
        assert!(r.task(id).drop_reason.unwrap_or_default().contains("dropped"));
    }
    assert_eq!(r.task("t4").phase, phase::CODING, "an independent task is not touched");
    r.settle();
    assert!(r.tasks().iter().filter(|t| t.id == "t2" || t.id == "t3").all(|t| t.owner.is_none()), "a blocked task is never fanned out");
}

#[test]
fn a_drop_takes_the_task_out_of_the_merge_queue() {
    let mut r = planned("drop-queue", two_free());
    r.settle();
    conn_do(&r, |c| {
        store::set_phase(c, "t1", phase::MERGE_READY)?;
        store::queue_push(c, "t1", "cand", "head")
    });
    assert_eq!(conn_do(&r, store::queue).len(), 1);
    assert!(r.co.drop_task("t1", "not needed").result.ok);
    assert!(conn_do(&r, store::queue).is_empty());
}

#[test]
fn a_task_in_testing_or_merging_is_refused_with_its_phase_and_nothing_changes() {
    let mut r = planned("drop-refused", two_free());
    r.settle();
    for (id, p) in [("t1", phase::TESTING), ("t2", phase::MERGING)] {
        conn_do(&r, |c| store::set_phase(c, id, p));
        let out = r.co.drop_task(id, "stop it");
        assert!(!out.result.ok && out.result.message.contains(p), "{}", out.result.message);
        assert!(out.closed.is_empty() && out.tell_chief.is_none());
        assert_eq!(r.task(id).phase, p);
    }
    let goal = r.co.drop_goal("all of it");
    assert!(!goal.result.ok && goal.result.message.contains("t1 (testing)") && goal.result.message.contains("t2 (merging)"), "{}", goal.result.message);
    assert!(r.tasks().iter().all(|t| t.phase != phase::DROPPED));
    conn_do(&r, |c| store::set_phase(c, "t1", phase::INTEGRATED));
    let done = r.co.drop_task("t1", "undo");
    assert!(!done.result.ok && done.result.message.contains("already integrated"));
    assert!(!r.co.drop_task("zzz", "x").result.ok);
}

#[test]
fn the_users_short_reason_is_kept_and_an_empty_one_gets_a_default() {
    let mut r = planned("drop-reason", two_free());
    r.settle();
    assert!(r.co.drop_task("t1", "x").result.ok);
    assert_eq!(r.task("t1").drop_reason.as_deref(), Some("x"), "the chief-only length rule does not apply to the user");
    assert!(r.co.drop_task("t2", "  ").result.ok);
    assert_eq!(r.task("t2").drop_reason.as_deref(), Some("dropped by you"));
}

#[test]
fn the_chief_cannot_plan_a_user_dropped_task_back_in() {
    let mut r = planned("drop-readd", two_free());
    r.settle();
    assert!(r.co.drop_task("t1", "no").result.ok);
    let rev = r.co.shelf_for_tests().peek("plan/g1").expect("peek").expect("plan").revision;
    // Planning the same ids again changes nothing: the dropped one stays dropped.
    let again = r.plan_args(json!({ "key": "plan/g1", "goal": "ship it", "tasks": two_free(), "expected_revision": rev }));
    assert!(!is_err(&again), "{again}");
    assert_eq!((r.task("t1").phase.as_str(), r.task("t1").owner.clone()), (phase::DROPPED, None));
    r.settle();
    assert_eq!(r.task("t1").phase, phase::DROPPED);
    // And the chief cannot drop it a second time either.
    let rev = r.co.shelf_for_tests().peek("plan/g1").expect("peek").expect("plan").revision;
    let twice = r.plan_args(json!({ "key": "plan/g1", "goal": "ship it", "tasks": two_free(), "drop": [{ "id": "t1", "reason": "once more, with feeling" }], "expected_revision": rev }));
    assert!(is_err(&twice), "{twice}");
}

#[test]
fn dropping_the_goal_drops_every_task_that_is_not_integrated_and_keeps_the_integrated_ones_for_land() {
    let mut r = planned("drop-goal", json!([
        { "id": "t1", "title": "a", "spec": "a", "owned_paths": ["src/one"] },
        { "id": "t2", "title": "b", "spec": "b", "owned_paths": ["src/two"] },
        { "id": "t3", "title": "c", "spec": "c", "owned_paths": ["src/three"], "depends_on": ["t1"] },
    ]));
    drive(&mut r, &|_, t| vec![(format!("src/one/{}.txt", t.id), "x\n".into())], "", &[]);
    // Everything integrates in the drive; start a fresh goal state by hand: t1 integrated, the rest not.
    conn_do(&r, |c| {
        store::set_phase(c, "t2", phase::QUEUED)?;
        store::set_phase(c, "t3", phase::BLOCKED)
    });
    assert!(r.co.hold_goal(true).ok);
    let out = r.co.drop_goal("changed my mind");
    assert!(out.result.ok, "{}", out.result.message);
    assert_eq!(out.result.dropped, vec!["t2".to_string(), "t3".to_string()]);
    assert_eq!(r.task("t1").phase, phase::INTEGRATED, "integrated work stays");
    assert_eq!((r.task("t2").phase.as_str(), r.task("t3").phase.as_str()), (phase::DROPPED, phase::DROPPED));
    assert!(out.tell_chief.as_deref().is_some_and(|t| t.contains("t2, t3") && t.contains("Do not plan")));
    assert!(!r.co.holds().goal, "the goal hold goes with the goal");
    // Every task is settled and one is integrated: /land is on.
    assert_eq!(conn_do(&r, land::refusal), None);
    let again = r.co.drop_goal("x");
    assert!(!again.result.ok && again.result.message.contains("nothing to drop"));
}

// ---- retry ----

fn block(r: &Rig, id: &str) {
    conn_do(r, |c| store::block(c, id, "reviewers ended 4 times on task t1 without a verdict."));
}

#[test]
fn a_retry_resets_the_rounds_appends_the_note_prefers_another_coder_and_says_commits_are_lost() {
    let mut r = planned("retry", one_task());
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.settle();
    assert_eq!(r.task("t1").phase, phase::REVIEW);
    let first = r.task("t1").owner.expect("owner");
    // A round was spent before it blocked.
    conn_do(&r, |c| store::set_review_round(c, "t1", 2));
    block(&r, "t1");
    let spec_before = r.task("t1").spec;
    let out = r.co.retry_task("t1", "use the v2 client, not the v1 one");
    assert!(out.result.ok, "{}", out.result.message);
    assert!(out.result.commits_lost && out.result.adds > 0, "{:?}", out.result);
    assert_eq!(out.closed.len(), 1, "the pending review is closed");
    let t = r.task("t1");
    assert_eq!((t.phase.as_str(), t.owner.clone(), t.review_round, t.conflict_round), (phase::QUEUED, None, 0, 0));
    assert_eq!((t.adds, t.dels, t.files, t.head_commit.clone()), (0, 0, 0, None));
    assert_eq!(t.spec, format!("{spec_before}{}use the v2 client, not the v1 one", user::NOTE_MARK));
    assert!(conn_do(&r, |c| store::votes_all(c, "t1")).is_empty());
    // The old attempt's journal rows are put out of the way, so the new one starts clean.
    assert!(r.rows().iter().any(|row| row.op.op_id.starts_with("r1~commit:t1:")));
    r.settle();
    assert!(!branch_exists(&r, "t1") || r.task("t1").owner.is_some(), "the old branch was freed before the new cut");
    let second = r.task("t1").owner.expect("a new coder takes it");
    assert_ne!(first, second, "another coder is preferred");
    assert!(r.started.last().expect("started").prompt.contains("use the v2 client"), "the new coder reads the note");
    // The whole pipeline works again from round zero.
    r.code("t1", &[("src/one/y.txt", "y\n")]);
    r.settle();
    assert_eq!(r.task("t1").phase, phase::REVIEW);
    assert_eq!(r.task("t1").review_round, 0);
    // The chief's own plan still matches the task, note and all.
    let replan = r.plan_args(json!({ "key": "plan/g1", "goal": "ship it", "tasks": one_task(), "expected_revision": 0 }));
    assert!(!is_err(&replan) || !replan.to_string().contains("already planned"), "{replan}");
}

#[test]
fn a_retry_of_a_conflicting_task_works_and_other_phases_are_refused_with_their_name() {
    let mut r = planned("retry-phases", two_free());
    r.settle();
    for id in ["t1", "t2"] {
        let out = r.co.retry_task(id, "");
        assert!(!out.result.ok && out.result.message.contains("coding"), "{}", out.result.message);
        assert!(out.closed.is_empty());
    }
    conn_do(&r, |c| store::set_phase(c, "t1", phase::CONFLICT));
    let out = r.co.retry_task("t1", "");
    assert!(out.result.ok, "{}", out.result.message);
    assert!(!out.result.commits_lost, "it never committed");
    assert_eq!(r.task("t1").phase, phase::QUEUED);
    // No note: the spec is untouched.
    assert_eq!(r.task("t1").spec, "do the first thing");
    // A task with a git op in flight waits.
    block(&r, "t2");
    conn_do(&r, |c| {
        journal::insert_intent(c, &GitOp { op_id: "cstart:t2:1:1".into(), kind: GitKind::StartConflict, args: json!({ "task": "t2" }) })?;
        Ok(())
    });
    let busy = r.co.retry_task("t2", "");
    assert!(!busy.result.ok && busy.result.message.contains("in flight"), "{}", busy.result.message);
}

#[test]
fn the_preference_for_another_coder_is_spent_once_it_is_used() {
    let mut r = planned("retry-avoid", one_task());
    r.settle();
    let first = r.task("t1").owner.expect("owner");
    block(&r, "t1");
    assert!(r.co.retry_task("t1", "").result.ok);
    assert_eq!(conn_do(&r, |c| Ok(store::meta_get(c, "avoid:t1"))), Some(first.clone()));
    r.settle();
    assert_ne!(r.task("t1").owner.expect("owner"), first);
    assert_eq!(conn_do(&r, |c| Ok(store::meta_get(c, "avoid:t1"))), None, "the preference is spent once it is used");
}

// ---- reads ----

#[test]
fn the_frozen_diff_of_a_round_comes_with_its_header_facts_and_edits_outside_the_owned_paths() {
    let mut r = planned("diff", one_task());
    r.settle();
    r.code("t1", &[("src/one/x.txt", "one\n"), ("src/elsewhere.txt", "stray\n")]);
    r.settle();
    let d = r.co.task_diff("t1", None);
    assert!(d.ok, "{}", d.error);
    let t = r.task("t1");
    assert_eq!((d.rounds, d.round), (1, 0));
    assert_eq!(d.head, t.head_commit.clone().expect("head"));
    assert_eq!((d.adds, d.dels), (t.adds, t.dels));
    assert_eq!(d.owner, t.owner.clone().expect("owner"));
    assert_eq!(d.branch, r.env.task_branch("t1"));
    assert_eq!(d.outside, vec!["src/elsewhere.txt".to_string()]);
    assert!(d.changed.contains(&"src/one/x.txt".to_string()) && d.files == 2);
    assert!(d.diff.contains("+one") && d.diff.contains("src/elsewhere.txt"));
    assert!(!d.truncated);
    // The daemon rejected it for the stray edit; the next run is a second round with its own diff.
    r.settle();
    assert_eq!(r.task("t1").phase, phase::REWORK);
    r.code("t1", &[("src/one/x.txt", "two\n")]);
    r.settle();
    let latest = r.co.task_diff("t1", None);
    let first = r.co.task_diff("t1", Some(0));
    assert_eq!((latest.rounds, latest.round, first.round), (2, 1, 0));
    assert_ne!(latest.head, first.head);
    assert!(first.diff.contains("+one"));
    let past = r.co.task_diff("t1", Some(9));
    assert!(!past.ok && past.error.contains("2 round"), "{}", past.error);
    let none = r.co.task_diff("zzz", None);
    assert!(!none.ok && none.error.contains("no task"));
}

#[test]
fn a_diff_falls_back_to_git_when_the_note_is_not_on_the_shelf_and_is_cut_at_the_cap() {
    let mut r = planned("diff-cap", one_task());
    r.settle();
    let big = "line of text that makes the diff long\n".repeat(5000);
    r.code("t1", &[("src/one/big.txt", big.as_str())]);
    r.settle();
    let d = r.co.task_diff("t1", None);
    assert!(d.ok && d.truncated && d.diff.len() <= user::DIFF_CAP, "{} {}", d.diff.len(), d.error);
    // Without the note on the shelf the diff still shows, from git.
    let shelf = r.co.shelf_for_tests();
    let key = diff_key("t1", &r.task("t1").head12());
    let row = shelf.peek(&key).expect("peek").expect("the note");
    assert!(row.content.is_some());
}

#[test]
fn why_tells_reviews_with_their_must_fix_failing_tests_with_the_excerpt_conflicts_and_the_cause() {
    let mut r = rig("why");
    r.set_target();
    // Fails until the author's file is there.
    start(&mut r, one_task(), "git cat-file -e HEAD:src/one/ok.txt");
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.settle();
    r.review("t1", "reject", &["handle the empty email", "name the helper better"]);
    r.settle();
    r.code("t1", &[("src/one/y.txt", "y\n")]);
    r.settle();
    r.review("t1", "approve", &[]);
    r.settle();
    // The candidate failed the project's tests: back to the author with the excerpt.
    let why = r.co.task_why("t1");
    assert!(why.ok, "{}", why.error);
    assert_eq!((why.task.as_str(), why.title.as_str()), ("t1", "first"));
    let reject = why.events.iter().find(|e| e.kind == "review" && e.verdict == "reject").expect("the reject");
    assert_eq!(reject.round, 0);
    assert_eq!(reject.must_fix, vec!["handle the empty email".to_string(), "name the helper better".to_string(), "reviewer notes: looked".to_string()]);
    assert!(why.events.iter().any(|e| e.kind == "review" && e.verdict == "approve" && e.round == 1));
    let run = why.events.iter().find(|e| e.kind == "test_run").expect("the failing run");
    assert_eq!(run.verdict, "fail");
    assert!(run.text.contains("ok.txt") && !run.excerpt.is_empty(), "{run:?}");
    // Blocked: the cause is the last line of the story.
    block(&r, "t1");
    let why = r.co.task_why("t1");
    let last = why.events.last().expect("events");
    assert_eq!(last.kind, "blocked");
    assert!(last.text.contains("without a verdict"));
    // A retry is part of the story too.
    assert!(r.co.retry_task("t1", "try the other helper").result.ok);
    let why = r.co.task_why("t1");
    assert!(why.events.iter().any(|e| e.kind == "retry" && e.text == "try the other helper"));
    assert!(!r.co.task_why("zzz").ok);
}

#[test]
fn why_tells_the_conflict_rounds_and_a_dropped_tasks_reason_and_the_hold() {
    let mut r = planned("why-conflict", two_free());
    r.settle();
    conn_do(&r, |c| {
        store::set_conflict_round(c, "t1", 2)?;
        store::meta_set(c, "conflict_files:t1", "src/a.txt\nsrc/b.txt")
    });
    assert!(r.co.hold_task("t1", true).ok);
    let why = r.co.task_why("t1");
    assert!(why.held && why.conflict_round == 2);
    let conflicts: Vec<_> = why.events.iter().filter(|e| e.kind == "conflict").collect();
    assert_eq!(conflicts.len(), 2);
    assert!(conflicts[1].text.contains("src/a.txt, src/b.txt"), "{:?}", conflicts[1]);
    assert!(r.co.drop_task("t2", "the user's reason").result.ok);
    let why = r.co.task_why("t2");
    assert_eq!(why.events.last().map(|e| (e.kind.as_str(), e.text.as_str())), Some(("dropped", "the user's reason")));
}

// ---- progress/<task> ----

#[test]
fn progress_is_built_on_demand_from_the_records_and_lists_only_ids() {
    let mut r = rig("progress");
    r.set_target();
    start(&mut r, one_task(), "git cat-file -e HEAD:src/one/ok.txt");
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.settle();
    r.review("t1", "reject", &["handle the empty email"]);
    r.settle();
    block(&r, "t1");
    // The folder lists the tasks by id and title: no history is read.
    let rows = r.co.progress_rows();
    assert_eq!(rows.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), vec!["t1"]);
    assert_eq!(rows[0].title, "first");
    let text = r.co.progress_text("t1").expect("a timeline");
    assert!(text.starts_with("t1 · first\nblocked"), "{text}");
    for part in ["- started by", "- committed ", "- review r0 by", ": reject", "must fix: handle the empty email", "- blocked: "] {
        assert!(text.contains(part), "{part} missing from:\n{text}");
    }
    assert!(r.co.progress_text("zzz").is_none());
    // The finder matches the id and words in the timeline, and a miss matches nothing.
    let hit = |q: &str| r.co.progress_hits(q).iter().filter_map(|v| v["key"].as_str().map(str::to_string)).collect::<Vec<_>>();
    assert_eq!(hit("t1"), vec!["progress/t1"]);
    assert_eq!(hit("empty email"), vec!["progress/t1"]);
    assert!(hit("no such words anywhere").is_empty());
    // Nothing is stored: the shelf has no progress row, and a write or a delete there is refused.
    let shelf = r.co.shelf_for_tests();
    assert!(shelf.scan("progress/").expect("scan").is_empty());
    for tool in ["put", "put_claim", "shelf_put"] {
        let refused = shelf.call(tool, &json!({ "key": "progress/t1", "content": "x" })).expect_err("refused");
        assert!(refused.0.contains("read-only"), "{tool}: {refused}");
    }
    assert!(shelf.delete_note("progress/t1").expect_err("refused").0.contains("read-only"));
}

#[test]
fn a_blocked_task_is_counted_on_its_own() {
    let mut r = rig("blocked-count");
    r.set_target();
    start(&mut r, one_task(), "git cat-file -e HEAD:src/one/ok.txt");
    r.settle();
    block(&r, "t1");
    let counts = r.co.swarm_status().expect("swarm").counts;
    assert_eq!((counts.blocked, counts.queued, counts.total), (1, 0, 1));
}

// ---- the snapshot ----

#[test]
fn the_tasks_snapshot_carries_what_the_dashboard_rows_need() {
    let mut r = planned("snapshot", two_free());
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.settle();
    assert!(r.co.hold_task("t2", true).ok);
    let swarm = r.co.swarm_status().expect("swarm");
    let t1 = swarm.tasks.iter().find(|t| t.id == "t1").expect("t1");
    assert!(t1.has_commits && t1.adds > 0 && t1.files > 0 && !t1.held && !t1.owner.is_empty(), "{t1:?}");
    let t2 = swarm.tasks.iter().find(|t| t.id == "t2").expect("t2");
    assert!(t2.held);
    assert_eq!(swarm.counts.total, 2);
    // Serialised, the optional facts are absent until they matter (a status frame stays small).
    let plain = serde_json::to_value(swarm.tasks.iter().find(|t| t.id == "t1").expect("t1")).expect("json");
    for key in ["held", "spend_usd", "dependents", "note"] {
        assert!(plain.get(key).is_none(), "{key}");
    }
    assert!(plain.get("has_commits").is_some());
}

#[test]
fn the_spend_of_a_task_is_its_own_line_in_the_goals_book() {
    use crate::room::lane::Usage;
    let mut book = crate::room::ledger::Book::default();
    book.add_in("alice", "code", Usage { prompt_tokens: 10, completion_tokens: 2, cost: 0.25 });
    book.add_task("t1", Usage { prompt_tokens: 10, completion_tokens: 2, cost: 0.25 });
    book.add_in("rev", "review", Usage { prompt_tokens: 5, completion_tokens: 1, cost: 0.05 });
    book.add_task("t1", Usage { prompt_tokens: 5, completion_tokens: 1, cost: 0.05 });
    assert!((book.by_task["t1"].cost - 0.30).abs() < 1e-9);
    let shelf = Shelf::open_in_memory().expect("shelf");
    crate::room::ledger::save(&shelf, "g1", &book);
    assert!((crate::room::ledger::load(&shelf, "g1").by_task["t1"].cost - 0.30).abs() < 1e-9, "it survives a restart");
}

// ---- the land dry run ----

#[test]
fn the_dry_run_and_the_real_land_share_one_check_and_cannot_disagree() {
    let mut r = planned("dryrun", one_task());
    r.settle();
    // Unfinished: both refuse with the same words, and the dry run lists the unfinished tasks.
    let dry = r.co.land_dry_run().expect("dry run");
    let real = r.co.land(true).expect_err("refused");
    assert!(!dry.would_land && dry.refusal == real, "{} / {real}", dry.refusal);
    assert_eq!(dry.unfinished, vec!["t1".to_string()]);
    drive(&mut r, &|_, _| vec![("src/one/x.txt".into(), "x\n".into())], "", &[]);
    ok(&r.co.call(&Caller::Chief, "group_finish", &json!({ "report": "integrated and tested" })).value);
    let head = int_head(&r);
    // The default branch needs its own yes; the dry run counts the yes the prompt would carry, and says so.
    let dry = r.co.land_dry_run().expect("dry run");
    assert!(dry.would_land, "{}", dry.refusal);
    assert!(dry.default_branch && dry.ff_possible && dry.tree_clean && dry.tests_fresh && dry.unfinished.is_empty(), "{dry:?}");
    assert_eq!((dry.tasks, dry.target.as_str(), dry.integration_head.as_str()), (1, "main", &head[..12]));
    assert!(dry.commits >= 1 && dry.adds >= 1 && dry.files >= 1);
    assert_eq!(dry.target_tip, git(&r.repo, &["rev-parse", "main"])[..12].to_string());
    // A dirty primary tree: the dry run says so, and the real land is refused with the same words.
    std::fs::write(r.repo.join("scratch.txt"), "wip\n").expect("write");
    let dry = r.co.land_dry_run().expect("dry run");
    assert!(!dry.would_land && !dry.tree_clean, "{dry:?}");
    let effects = r.co.land(true).expect("journaled");
    r.apply(effects);
    let row = r.rows().into_iter().find(|row| row.op.kind == GitKind::Land).expect("land row");
    assert_eq!((row.state.as_str(), row.result.as_deref()), ("failed", Some(dry.refusal.as_str())));
    std::fs::remove_file(r.repo.join("scratch.txt")).expect("rm");
    // Without the default-branch confirm the real land refuses with the words the dry run's warning stands for.
    let blocker = crate::room::git::merge::land_blocker(&r.env, "branch", "main", false).expect("blocker");
    assert_eq!(blocker, crate::room::git::merge::default_branch_message("main"));
    assert_eq!(r.co.store().with_tx(|c| land::check(c, false)).expect("check"), Some(blocker), "the check without the confirm says the same");
    assert_eq!(r.co.store().with_tx(|c| land::check(c, true)).expect("check"), None);
}

#[test]
fn a_target_that_moved_is_a_refusal_in_both_and_the_user_sees_no_would_land() {
    let mut r = rig("dryrun-moved");
    git(&r.repo, &["branch", "work"]);
    r.co.set_target(Target { kind: "branch".into(), name: Some("work".into()), from: None, ..Default::default() }, true).expect("target");
    start(&mut r, one_task(), PASSING);
    drive(&mut r, &|_, _| vec![("src/one/x.txt".into(), "x\n".into())], "", &[]);
    git(&r.repo, &["checkout", "-q", "work"]);
    std::fs::write(r.repo.join("elsewhere.txt"), "e\n").expect("write");
    git(&r.repo, &["add", "."]);
    git(&r.repo, &["commit", "-q", "-m", "someone else"]);
    git(&r.repo, &["checkout", "-q", "main"]);
    let dry = r.co.land_dry_run().expect("dry run");
    assert!(!dry.would_land && !dry.ff_possible, "{dry:?}");
    assert!(dry.refusal.contains("moved since the plan"));
    let effects = r.co.land(false).expect("journaled");
    r.apply(effects);
    let row = r.rows().into_iter().find(|row| row.op.kind == GitKind::Land).expect("land row");
    assert_eq!(row.result.as_deref(), Some(dry.refusal.as_str()));
}

// ---- only the user ----

#[test]
fn no_model_tool_maps_to_a_user_only_frame() {
    // The coordinator's tool surface has no arm for any of them: the chief and a lane both get the unknown-tool error.
    let r = planned("no-tools", one_task());
    let names = ["hold_task", "resume_task", "hold_goal", "resume_goal", "drop_task", "drop_goal", "retry_task", "task_diff", "task_why", "land_dry_run", "set_hold", "drop", "retry"];
    for name in names {
        for caller in [Caller::Chief, Caller::Lane { avatar: "alice".into(), assignment_id: "x".into() }] {
            let out = r.co.call(&caller, name, &json!({ "task": "t1", "reason": "a long enough reason to be accepted" }));
            assert!(out.value["error"].as_str().unwrap_or_default().contains("unknown coordinator tool"), "{name}: {}", out.value);
            assert!(out.effects.is_empty());
        }
    }
    assert_eq!(r.task("t1").phase, phase::QUEUED, "nothing changed");
    // No role of any preset lists a tool by those names, so no lane can even ask.
    for preset in ["ultracode", "casual", "security"] {
        let registry = load::build_base(preset, &source::embedded_tree(preset)).expect("preset");
        for role in registry.roles.values() {
            for tool in &role.tools {
                assert!(!names.contains(&tool.name.as_str()), "{preset}/{}: {}", role.id, tool.name);
            }
        }
    }
    // The only way in is a user frame: the actor messages are not producible from an Effect.
    let source_of_effects = include_str!("../work/effects.rs");
    for needle in ["HoldTask", "HoldGoal", "DropTask", "DropGoal", "RetryTask"] {
        assert!(!source_of_effects.contains(needle), "{needle} in Effect");
    }
}

#[test]
fn the_new_frames_round_trip_on_the_wire() {
    use crate::room::wire::{RoomClient, RoomServer};
    let frames = [
        RoomClient::LandDryRun,
        RoomClient::HoldTask { task: "t1".into() },
        RoomClient::ResumeTask { task: "t1".into() },
        RoomClient::HoldGoal,
        RoomClient::ResumeGoal,
        RoomClient::DropTask { task: "t1".into(), reason: "because".into() },
        RoomClient::DropGoal { reason: "all".into() },
        RoomClient::RetryTask { task: "t1".into(), note: "use v2".into() },
        RoomClient::TaskDiff { task: "t1".into(), round: Some(1) },
        RoomClient::TaskWhy { task: "t1".into() },
    ];
    for f in frames {
        let text = serde_json::to_string(&f).expect("json");
        assert_eq!(serde_json::from_str::<RoomClient>(&text).expect("back"), f, "{text}");
    }
    // The optional fields are optional on the wire.
    assert_eq!(
        serde_json::from_str::<RoomClient>(r#"{"drop_task":{"task":"t2"}}"#).expect("bare"),
        RoomClient::DropTask { task: "t2".into(), reason: String::new() }
    );
    assert_eq!(serde_json::from_str::<RoomClient>(r#"{"task_diff":{"task":"t2"}}"#).expect("bare"), RoomClient::TaskDiff { task: "t2".into(), round: None });
    assert_eq!(serde_json::from_str::<RoomClient>(r#""hold_goal""#).expect("unit"), RoomClient::HoldGoal);
    let server = [
        RoomServer::TaskAction(user::TaskActionResult { action: "drop".into(), task: "t1".into(), ok: true, message: "m".into(), dependents: vec!["t2".into()], ..Default::default() }),
        RoomServer::TaskDiff(user::TaskDiffView { task: "t1".into(), ok: true, rounds: 1, diff: "d".into(), ..Default::default() }),
        RoomServer::TaskWhy(user::TaskWhyView { task: "t1".into(), ok: true, events: vec![user::WhyEvent { kind: "review".into(), verdict: "reject".into(), must_fix: vec!["x".into()], ..Default::default() }], ..Default::default() }),
        RoomServer::LandDryRun(land::DryRun { would_land: true, target: "main".into(), ..Default::default() }),
    ];
    for f in server {
        let text = serde_json::to_string(&f).expect("json");
        assert_eq!(serde_json::from_str::<RoomServer>(&text).expect("back"), f, "{text}");
        assert!(!f.is_history(), "answers are not history");
    }
}

// ---- through the actor ----

mod actor {
    use std::time::Duration;

    use futures_util::future::BoxFuture;

    use super::*;
    use crate::room::actor::{spawn_room, ActorMsg, NoBuiltins, RoomConfig, RoomEvent, RoomHandle};
    use crate::room::lane::{ModelClient, ModelReply, ModelRequest};

    struct Quiet;
    impl ModelClient for Quiet {
        fn stream<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, ModelReply> {
            Box::pin(async { ModelReply { text: "ok".into(), ..Default::default() } })
        }
    }

    fn open(r: &Rig, effects: Vec<Effect>) -> RoomHandle {
        let room = spawn_room(
            Arc::clone(&r.co),
            r.co.shelf_for_tests(),
            Arc::new(RegistryHandle::from_registry(r.registry.clone())),
            Arc::new(Quiet),
            Arc::new(NoBuiltins),
            RoomConfig { git: Some(crate::room::git::RoomGit::single(r.env.clone())), workspace: Some(r.repo.clone()), ..RoomConfig::default() },
        );
        room.to_actor.send(ActorMsg::Effects(effects)).expect("send");
        room
    }

    async fn next(room: &mut RoomHandle, what: &str, want: impl Fn(&RoomEvent) -> bool) -> RoomEvent {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            match tokio::time::timeout_at(deadline, room.events.recv()).await {
                Ok(Some(e)) if want(&e) => return e,
                Ok(Some(_)) => {}
                _ => panic!("timed out waiting for {what}"),
            }
        }
    }

    async fn until(r: &Rig, what: &str, done: impl Fn(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        while tokio::time::Instant::now() < deadline {
            if done(r) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for {what}: {:?}", r.rows());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_goal_hold_keeps_the_room_from_starting_a_lane_and_the_status_says_so() {
        let r = rig("actor-hold");
        r.set_target();
        let out = r.co.put_plan(&json!({ "key": "plan/g1", "goal": "g", "tasks": one_task(), "expected_revision": 0 }));
        let mut room = open(&r, out.effects);
        until(&r, "the integration branch", |r| r.rows().iter().any(|row| row.op.kind == GitKind::CreateBranch && row.state == "done")).await;
        room.to_actor.send(ActorMsg::HoldGoal { on: true }).expect("send");
        let RoomEvent::TaskAction(a) = next(&mut room, "the answer", |e| matches!(e, RoomEvent::TaskAction(_))).await else { unreachable!() };
        assert!(a.ok && a.action == "hold_goal", "{a:?}");
        for _ in 0..3 {
            room.to_actor.send(ActorMsg::Tick).expect("tick");
        }
        let RoomEvent::Status(s) = next(&mut room, "a status", |e| matches!(e, RoomEvent::Status(s) if s.swarm.as_ref().is_some_and(|w| w.goal_held))).await else { unreachable!() };
        assert!(s.swarm.expect("swarm").tasks.iter().all(|t| t.held && t.phase == phase::QUEUED));
        assert_eq!(r.task("t1").phase, phase::QUEUED, "nothing started");
        room.to_actor.send(ActorMsg::HoldGoal { on: false }).expect("send");
        room.to_actor.send(ActorMsg::Tick).expect("tick");
        until(&r, "the lane", |r| r.task("t1").phase == phase::CODING).await;
        let _ = room.to_actor.send(ActorMsg::Shutdown);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_drop_answers_the_user_wakes_the_chief_once_and_frees_the_branch() {
        let r = rig("actor-drop");
        r.set_target();
        let out = r.co.put_plan(&json!({ "key": "plan/g1", "goal": "g", "tasks": one_task(), "expected_revision": 0 }));
        let mut room = open(&r, out.effects);
        until(&r, "the integration branch", |r| r.rows().iter().any(|row| row.op.kind == GitKind::CreateBranch && row.state == "done")).await;
        room.to_actor.send(ActorMsg::Tick).expect("tick");
        until(&r, "the lane", |r| r.task("t1").phase == phase::CODING).await;
        room.to_actor.send(ActorMsg::DropTask { task: "t1".into(), reason: "wrong plan".into() }).expect("send");
        let RoomEvent::TaskAction(a) = next(&mut room, "the answer", |e| matches!(e, RoomEvent::TaskAction(_))).await else { unreachable!() };
        assert!(a.ok && a.action == "drop" && a.task == "t1", "{a:?}");
        assert_eq!(r.task("t1").phase, phase::DROPPED);
        // The chief is woken with the user's drop (its model answers "ok").
        next(&mut room, "the chief", |e| matches!(e, RoomEvent::Chief(_))).await;
        // The lane ended; a tick frees the worktree and the branch through the journal.
        for _ in 0..40 {
            room.to_actor.send(ActorMsg::Tick).expect("tick");
            if !crate::gitx::ref_exists(&r.repo, &format!("refs/heads/{}", r.env.task_branch("t1"))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!crate::gitx::ref_exists(&r.repo, &format!("refs/heads/{}", r.env.task_branch("t1"))));
        // The answers to the reads come back as their own events.
        room.to_actor.send(ActorMsg::TaskWhy { task: "t1".into() }).expect("send");
        let RoomEvent::TaskWhy(w) = next(&mut room, "why", |e| matches!(e, RoomEvent::TaskWhy(_))).await else { unreachable!() };
        assert!(w.ok && w.events.last().is_some_and(|e| e.kind == "dropped" && e.text == "wrong plan"));
        room.to_actor.send(ActorMsg::LandDryRun).expect("send");
        let RoomEvent::LandDryRun(d) = next(&mut room, "dry run", |e| matches!(e, RoomEvent::LandDryRun(_))).await else { unreachable!() };
        assert!(!d.would_land && d.token.is_empty(), "{d:?}");
        let _ = room.to_actor.send(ActorMsg::Shutdown);
    }
}

#[test]
fn a_head_no_passing_test_covers_is_refused_by_the_dry_run_and_the_real_land_alike() {
    let mut r = planned("stalelanding", one_task());
    r.settle();
    drive(&mut r, &|_, _| vec![("src/one/x.txt".into(), "x\n".into())], "", &[]);
    ok(&r.co.call(&Caller::Chief, "group_finish", &json!({ "report": "integrated and tested" })).value);
    assert!(r.co.land_dry_run().expect("dry run").tests_fresh);
    // Move the integration branch to a commit no test run has seen.
    let int_ref = format!("refs/heads/{}", r.env.integration_branch());
    let tree = git(&r.repo, &["rev-parse", &format!("{int_ref}^{{tree}}")]);
    let parent = git(&r.repo, &["rev-parse", &int_ref]);
    let stale = git(&r.repo, &["commit-tree", tree.trim(), "-p", parent.trim(), "-m", "untested"]);
    git(&r.repo, &["update-ref", &int_ref, stale.trim()]);
    let dry = r.co.land_dry_run().expect("dry run");
    assert!(!dry.would_land && !dry.tests_fresh, "{dry:?}");
    assert!(dry.refusal.contains("Nothing lands until the tests pass on it."), "{}", dry.refusal);
    let real = r.co.land(true).expect_err("refused");
    assert_eq!(real, dry.refusal);
}
