//! Fix round 5: the chief acts as the leader. It reads task phases, is woken for a blocked task, can
//! retry one, and a test run that was never about the code is not blamed on the coder.

use super::gate::{self, BASELINE};
use super::gate_tests::{drive, pending_of, run_until_held, start, tick_effects, PASSING};
use super::*;
use crate::room::policy;
use crate::room::transition::{classify_with_tasks, BatchState};
use crate::room::work::Effect;

/// A test command git refuses before it runs anything: `error: unknown option`, exit 129.
const BROKEN: &str = "git cat-file --nonsense";
/// Passes only once a coder wrote `src/one/ok.txt`.
const NEEDS_OK: &str = "git cat-file -e HEAD:src/one/ok.txt";

fn one() -> Value {
    json!([{ "id": "t1", "title": "first", "spec": "do the first thing", "owned_paths": ["src/one"] }])
}

fn fails(r: &Rig) -> u32 {
    r.co.store().with_tx(|c| Ok(super::chief_view::test_failures(c, "t1"))).expect("count")
}

fn status(r: &Rig, args: Value) -> Value {
    r.co.call(&Caller::Chief, "group_status", &args).value
}

fn retry(r: &mut Rig, args: Value) -> Value {
    let out = r.co.call(&Caller::Chief, "task_retry", &args);
    r.apply(out.effects);
    out.value
}

/// One reconcile pass, returning the work ids it woke the chief for.
fn wakes(r: &mut Rig) -> Vec<String> {
    let busy = r.pending_avatars();
    let observe = |_: &str| Observation { queued: true, ..Observation::default() };
    let out = r.co.reconcile(&mut r.rec, observe, &move |a: &str| !busy.iter().any(|b| b == a), 1).expect("reconcile");
    r.apply(out.effects);
    out.wakes
}

fn wakes_over(r: &mut Rig, passes: usize) -> usize {
    (0..passes).map(|_| wakes(r).len()).sum()
}

/// A task with a committed head, reviewed and approved, on a room whose test command is `command`.
fn reviewed(tag: &str, command: &str) -> Rig {
    let mut r = rig(tag);
    r.set_target();
    start(&mut r, one(), command);
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x\n")]);
    r.settle();
    r.review("t1", "approve", &[]);
    r
}

/// Run the gate until the task leaves testing for good, counting what woke the chief on the way.
fn until_blocked(r: &mut Rig) -> usize {
    let mut woken = 0;
    for _ in 0..10 {
        woken += wakes(r).len();
        if r.task("t1").phase == phase::BLOCKED {
            break;
        }
    }
    woken += wakes_over(r, 3);
    woken
}

// ---- 1. group_status ----

#[test]
fn the_chiefs_status_lists_every_task_with_its_phase_and_cuts_assignment_prompts_to_a_line() {
    let mut r = rig("f5-status");
    r.set_target();
    r.plan(json!([
        { "id": "t1", "title": "first", "spec": "do the first thing", "owned_paths": ["src/one"] },
        { "id": "t2", "title": "second", "spec": "do the second", "owned_paths": ["src/two"], "depends_on": ["t1"] },
    ]));
    r.settle();
    let s = status(&r, json!({}));
    let tasks = s["tasks"].as_array().expect("tasks");
    let t1 = tasks.iter().find(|t| t["id"] == "t1").expect("t1");
    assert_eq!((t1["phase"].as_str(), t1["owner"].as_str(), t1["review_round"].as_u64(), t1["test_failures"].as_u64()), (Some("coding"), Some("coder-alice"), Some(0), Some(0)));
    assert_eq!(t1["dependents"], json!(["t2"]));
    let t2 = tasks.iter().find(|t| t["id"] == "t2").expect("t2");
    assert_eq!((t2["phase"].as_str(), t2["depends_on"].clone()), (Some("queued"), json!(["t1"])));
    // The coder's prompt is many lines; the status keeps the first.
    let prompts: Vec<&str> = s["work"]["assignments"].as_array().expect("assignments").iter().filter_map(|a| a["prompt"].as_str()).collect();
    assert!(!prompts.is_empty() && prompts.iter().all(|p| !p.contains('\n')), "{prompts:?}");
    assert!(prompts[0].starts_with("Task t1"), "{prompts:?}");
}

#[test]
fn a_blocked_task_shows_why_in_at_most_500_characters_and_task_returns_its_history() {
    let mut r = rig("f5-why");
    r.set_target();
    r.plan(one());
    r.settle();
    for round in 0..3 {
        r.code("t1", &[("src/one/x.txt", &format!("v{round}"))]);
        r.settle();
        let reasons: Vec<String> = (0..20).map(|n| format!("still wrong, reason number {n} in some detail")).collect();
        r.review("t1", "reject", &reasons.iter().map(String::as_str).collect::<Vec<_>>());
        r.settle();
    }
    let s = status(&r, json!({}));
    let t1 = &s["tasks"][0];
    assert_eq!(t1["phase"], "blocked");
    let why = t1["why"].as_str().expect("why");
    assert!(why.contains("rejected") && why.chars().count() <= 500, "{} chars", why.chars().count());
    let one = status(&r, json!({ "task": "t1" }));
    assert_eq!(one["task"]["id"], "t1");
    assert!(one["history"]["events"].as_array().is_some_and(|e| e.iter().any(|x| x["kind"] == "review")), "{one}");
    assert!(status(&r, json!({ "task": "nope" })).get("error").is_some());
}

// ---- 3. the wake ----

#[test]
fn a_blocked_task_wakes_the_chief_once_and_a_retry_that_blocks_again_wakes_it_again() {
    let mut r = reviewed("f5-wake", BROKEN);
    // While the task is being tested the batch is not settled: nothing wakes the chief yet.
    assert_eq!(wakes(&mut r).len(), 0, "the lease was just granted");
    assert_eq!(until_blocked(&mut r), 1, "one wake for the block, none for the testing before it");
    assert_eq!(r.task("t1").phase, phase::BLOCKED);
    assert_eq!(wakes_over(&mut r, 3), 0, "the same block does not wake it twice");
    // A retest that blocks again is a new block.
    assert_eq!(retry(&mut r, json!({ "id": "t1", "mode": "retest" }))["ok"], true);
    assert_eq!(until_blocked(&mut r), 1);
    assert_eq!(wakes_over(&mut r, 3), 0);
}

#[test]
fn the_three_presets_classify_a_blocked_task_by_their_own_policy() {
    let tmp = temp("f5-presets");
    let store = WorkStore::open(&tmp.join("room.sqlite")).expect("store");
    let shelf = crate::room::shelf::Shelf::open(&tmp.join("room.sqlite")).expect("shelf");
    let done = [S::Completed, S::Completed];
    for (workflow, wakes_for_blocked) in [("casual", false), ("security", false), ("ultracode", true)] {
        let p = policy::resolve(workflow).expect("policy");
        let (signals, tasks) = store
            .with_tx(|c| {
                store::migrate(c)?;
                let work = wstore::insert_work(c, &format!("g-{workflow}"), "goal")?;
                let before = p.task_signals(c, &work)?;
                store::insert_task(c, &store::NewTask { id: &format!("t-{workflow}"), work_id: &work.id, seq: 1, title: "t", spec: "s", owned_paths: &[], depends_on: &[], repo: "." })?;
                store::block(c, &format!("t-{workflow}"), "because")?;
                assert_eq!(before, Default::default(), "{workflow}: nothing to say without a task");
                Ok((p.task_signals(c, &work)?, p.task_status(c, &shelf, None)?))
            })
            .expect("tx");
        assert_eq!(!signals.waiting.is_empty(), wakes_for_blocked, "{workflow}");
        assert_eq!(tasks.is_some(), wakes_for_blocked, "{workflow}: only ultracode reports tasks");
        // Settled assignments wake the chief in every preset; the task makes ultracode's wake name the block.
        assert_eq!(classify_with_tasks(&done, &signals), BatchState::NeedsChief, "{workflow}");
        let busy = crate::room::transition::TaskSignals { waiting: Vec::new(), busy: true };
        assert_eq!(classify_with_tasks(&done, &busy), BatchState::Healthy, "{workflow}: a task still testing is not settled");
        assert_eq!(classify_with_tasks(&[], &signals) == BatchState::NeedsChief, wakes_for_blocked, "{workflow}: no assignment at all");
    }
}

#[test]
fn a_held_task_does_not_wake_the_chief() {
    let mut r = reviewed("f5-held", BROKEN);
    until_blocked(&mut r);
    assert_eq!(r.task("t1").phase, phase::BLOCKED);
    let work = r.co.active_work().expect("work");
    let signals = |r: &Rig| r.co.store().with_tx(|c| super::chief_view::signals(c, &work)).expect("signals");
    assert_eq!(signals(&r).waiting.len(), 1);
    assert!(r.co.hold_task("t1", true).ok);
    assert!(signals(&r).waiting.is_empty());
    let refused = retry(&mut r, json!({ "id": "t1", "mode": "redo" }));
    assert!(refused["error"].as_str().unwrap_or("").contains("holding"), "{refused}");
    assert_eq!(r.task("t1").phase, phase::BLOCKED, "untouched");
}

// ---- 4. setup failures against code failures ----

#[test]
fn a_test_command_that_never_ran_blocks_the_task_for_the_room_and_does_not_rework_the_coder() {
    let mut r = reviewed("f5-setup", BROKEN);
    let coder_runs = r.started.iter().filter(|a| a.kind == K::Code).count();
    until_blocked(&mut r);
    let t = r.task("t1");
    assert_eq!(t.phase, phase::BLOCKED);
    assert_eq!(r.started.iter().filter(|a| a.kind == K::Code).count(), coder_runs, "no rework run");
    assert_eq!((t.review_round, fails(&r)), (0, 0), "nothing counted against the coder");
    let reason = t.drop_reason.expect("reason");
    assert!(reason.contains("test setup") && reason.contains("task t1"), "{reason}");
    assert!(r.flags.iter().any(|f| f.contains("test setup")), "{:?}", r.flags);
}

#[test]
fn test_failures_are_counted_apart_from_review_rejections() {
    let mut r = reviewed("f5-counters", NEEDS_OK);
    // The first run fails (the coder never wrote ok.txt): a code failure, one test failure.
    r.settle();
    r.settle();
    let t = r.task("t1");
    assert_eq!((t.phase.as_str(), t.review_round), (phase::REWORK, 1), "{:?}", r.flags);
    assert_eq!(fails(&r), 1);
    // It reaches the chief as a note, once, and starts no turn (it is a note, not a flag).
    assert_eq!(r.chief_notes.len(), 1);
    assert!(r.chief_notes[0].starts_with("Tests failed on task t1") && r.chief_notes[0].chars().count() < 700, "{}", r.chief_notes[0]);
    // Two review rejections after it still leave the task alive: the limit is 2 for each kind.
    for round in 0..2 {
        r.code("t1", &[("src/one/ok.txt", &format!("ok{round}"))]);
        r.settle();
        r.review("t1", "reject", &["rename it"]);
        r.settle();
        assert_eq!(r.task("t1").phase, phase::REWORK, "rejection {}", round + 1);
    }
    // The third rejection is over the limit.
    r.code("t1", &[("src/one/ok.txt", "ok9")]);
    r.settle();
    r.review("t1", "reject", &["rename it"]);
    r.settle();
    assert_eq!(r.task("t1").phase, phase::BLOCKED);
    assert!(r.task("t1").drop_reason.unwrap_or_default().contains("rejected 3 times"));
}

#[test]
fn the_same_failure_on_an_unchanged_head_is_a_setup_problem_the_second_time() {
    let mut r = reviewed("f5-repeat", PASSING);
    r.settle();
    let work = r.co.active_work().expect("work");
    let task = r.task("t1");
    let shelf = r.co.shelf_for_tests();
    let registry = r.registry.clone();
    let idle = |_: &str| true;
    let seen = r
        .co
        .store()
        .with_tx(|conn| {
            let c = stepper::StepCtx { conn, shelf: &shelf, registry: &registry, work: &work, lane_idle: &idle };
            let first = gate::repeated_failure(&c, &task, "onto1", "FAILED in 0.31s")?;
            let again = gate::repeated_failure(&c, &task, "onto1", "FAILED in 0.45s")?;
            let moved = gate::repeated_failure(&c, &task, "onto2", "FAILED in 0.45s")?;
            Ok((first, again.is_some(), moved))
        })
        .expect("tx");
    assert_eq!(seen, (None, true, None));
}

#[test]
fn a_run_of_zero_tests_passes_with_a_note_for_the_chief_and_no_wake() {
    let mut r = rig("f5-zero");
    r.set_target();
    start(&mut r, one(), "git cat-file -e HEAD:README.md && echo running 0 tests");
    drive(&mut r, &|_, _| vec![("src/one/x.txt".to_string(), "x\n".to_string())], "", &[]);
    let t = r.task("t1");
    assert_eq!(t.phase, phase::INTEGRATED, "{:?}", r.flags);
    assert!(r.chief_notes.iter().any(|n| n.contains("without a test to prove it") && n.contains("0 tests")), "{:?}", r.chief_notes);
    assert!(r.flags.iter().any(|f| f.contains("the test command is broken on the unchanged code") && f.contains("0 tests")), "the baseline still says so: {:?}", r.flags);
    assert!(r.notes.iter().any(|n| n.contains("0 tests ran")), "{:?}", r.notes);
}

#[test]
fn a_killed_test_run_is_rerun_once_then_blocks_the_room_naming_the_memory_budget_and_never_blames_the_coder() {
    let mut r = reviewed("f5-kill", "@fake-kill");
    let coder_runs = r.started.iter().filter(|a| a.kind == K::Code).count();
    until_blocked(&mut r);
    let t = r.task("t1");
    assert_eq!(t.phase, phase::BLOCKED, "{:?}", r.flags);
    let runs = r.rows().into_iter().filter(|row| row.op.op_id.starts_with("tests:t1:")).count();
    assert_eq!(runs, 2, "one run and one more");
    assert_eq!(r.started.iter().filter(|a| a.kind == K::Code).count(), coder_runs, "no rework run");
    assert_eq!((t.review_round, fails(&r)), (0, 0));
    assert!(t.drop_reason.unwrap_or_default().contains("memory budget"));
    assert!(r.flags.iter().any(|f| f.contains("memory budget") && f.contains("task t1")), "{:?}", r.flags);
    assert_eq!(r.co.store().with_tx(|c| Ok(store::block_cause(c, "t1"))).expect("cause"), "setup");
}

#[test]
fn one_block_is_one_chief_turn_and_a_conflict_is_none() {
    let mut r = reviewed("f5-oneturn", BROKEN);
    assert_eq!(until_blocked(&mut r), 1, "one wake");
    // The flag rides in the wake's turn: it is of the kind that starts no turn by itself.
    // (The baseline's own flag, "warn", is not a block.)
    assert_eq!(r.flag_severities.iter().filter(|s| *s == "block").count(), 1, "{:?}", r.flag_severities);
    // A conflict is the author's merge flow: it is no signal for the chief.
    r.co.store().with_tx(|c| store::set_phase(c, "t1", phase::CONFLICT)).expect("phase");
    assert_eq!(wakes_over(&mut r, 3), 0);
    let work = r.co.active_work().expect("work");
    let waiting = r.co.store().with_tx(|c| Ok(super::chief_view::signals(c, &work)?.waiting)).expect("signals");
    assert!(waiting.is_empty(), "{waiting:?}");
}

// ---- the baseline ----

#[test]
fn a_broken_test_command_is_found_on_the_unchanged_head_before_any_coder_is_blamed() {
    let mut r = rig("f5-base");
    r.set_target();
    start(&mut r, one(), BROKEN);
    r.settle();
    r.settle();
    let base: Vec<_> = r.rows().into_iter().filter(|row| row.op.op_id.starts_with(BASELINE)).collect();
    assert_eq!(base.len(), 1, "one baseline run");
    assert_eq!(base[0].state, "done");
    assert_eq!(base[0].op.arg("candidate"), int_head_of(&r));
    let said: Vec<&String> = r.flags.iter().filter(|f| f.contains("broken on the unchanged code")).collect();
    assert_eq!(said.len(), 1, "{:?}", r.flags);
    assert!(said[0].contains("exited 129"), "{}", said[0]);
    // Coding was not held up, and a settled baseline is not run again.
    assert!(r.started.iter().any(|a| a.kind == K::Code));
    r.settle();
    assert_eq!(r.rows().iter().filter(|row| row.op.op_id.starts_with(BASELINE)).count(), 1);
}

fn int_head_of(r: &Rig) -> String {
    super::gate_tests::int_head(r)
}

#[test]
fn a_sound_baseline_says_nothing_and_is_never_taken_for_a_task_run_by_the_finish_check() {
    let mut r = rig("f5-base-ok");
    r.set_target();
    start(&mut r, one(), PASSING);
    r.settle();
    r.settle();
    assert!(r.flags.is_empty(), "{:?}", r.flags);
    let done = r.rows().into_iter().find(|row| row.op.op_id.starts_with(BASELINE)).expect("baseline");
    assert_eq!(done.state, "done");
    // It tested the integration head, but only a task's run counts toward the finish rule.
    let refusal = r.co.store().with_tx(|c| Ok(gate::final_test_refusal_of(c, "."))).expect("tx");
    assert!(refusal.is_err(), "the baseline is not a run of a task: {refusal:?}");
}

#[test]
fn a_restart_while_the_baseline_runs_runs_it_once_and_flags_once() {
    let mut r = rig("f5-base-crash");
    r.set_target();
    start(&mut r, one(), BROKEN);
    let op = run_until_held(&mut r, GitKind::RunTests);
    assert!(op.op_id.starts_with(BASELINE), "{}", op.op_id);
    let mut r2 = r.reopen();
    let fx = r2.co.recover();
    assert!(matches!(fx.as_slice(), [Effect::Git(o)] if o.op_id == op.op_id), "{fx:?}");
    assert!(tick_effects(&mut r2).iter().all(|e| !matches!(e, Effect::Git(o) if o.kind == GitKind::RunTests)), "no duplicate while the intent stands");
    r2.apply(fx);
    r2.settle();
    r2.settle();
    assert_eq!(r2.rows().iter().filter(|row| row.op.op_id.starts_with(BASELINE)).count(), 1);
    assert_eq!(r2.flags.iter().filter(|f| f.contains("broken on the unchanged code")).count(), 1);
    // A replayed result does nothing more.
    let replay = r2.co.git_done(&op.op_id, &Ok(json!({ "exit_code": 129, "output": "x" })));
    assert!(replay.is_empty());
}

// ---- 2. the chief retries ----

#[test]
fn the_chief_may_retest_a_blocked_task_twice_and_is_then_sent_to_the_user() {
    let mut r = reviewed("f5-retest", BROKEN);
    until_blocked(&mut r);
    let head = r.task("t1").head_commit.clone();
    let first = retry(&mut r, json!({ "id": "t1", "mode": "retest", "note": "fixed the command" }));
    assert_eq!((first["ok"].clone(), first["retries_left"].clone()), (json!(true), json!(1)), "{first}");
    assert_eq!(r.task("t1").phase, phase::REVIEW_PASSED, "back at the gate");
    assert_eq!(r.task("t1").head_commit, head, "the branch head is kept");
    assert!(r.notes.iter().any(|n| n.contains("chief sent t1 on again")), "{:?}", r.notes);
    until_blocked(&mut r);
    assert_eq!(r.task("t1").phase, phase::BLOCKED, "the command is still broken");
    let second = retry(&mut r, json!({ "id": "t1", "mode": "retest" }));
    assert_eq!(second["retries_left"], 0, "{second}");
    until_blocked(&mut r);
    let third = retry(&mut r, json!({ "id": "t1", "mode": "retest" }));
    let said = third["error"].as_str().unwrap_or("");
    assert!(said.contains("message_user") && said.contains("2 times"), "{third}");
    assert_eq!(r.task("t1").phase, phase::BLOCKED, "the cap left it alone");
    // The user's own retry starts the allowance over.
    assert!(r.co.retry_task("t1", "try the other way").result.ok);
    assert_eq!(r.co.store().with_tx(|c| Ok(super::chief_view::chief_retries(c, "t1"))).expect("count"), 0);
}

#[test]
fn a_retested_task_that_the_command_now_passes_goes_on_to_integrate() {
    let mut r = reviewed("f5-retest-fix", BROKEN);
    until_blocked(&mut r);
    // The chief fixes the test command (put_plan carries it), then retests.
    r.co.store().with_tx(|c| store::repo_set(c, ".", store::RepoCol::TestCommand, PASSING)).expect("fix");
    assert_eq!(retry(&mut r, json!({ "id": "t1", "mode": "retest" }))["ok"], true);
    drive(&mut r, &|_, _| vec![("src/one/x.txt".to_string(), "x\n".to_string())], "", &[]);
    assert_eq!(r.task("t1").phase, phase::INTEGRATED, "{:?}", r.flags);
}

#[test]
fn a_redo_starts_the_task_over_but_keeps_the_chiefs_count_and_only_a_stuck_task_may_be_retried() {
    let mut r = rig("f5-redo");
    r.set_target();
    r.plan(one());
    r.settle();
    let live = retry(&mut r, json!({ "id": "t1", "mode": "redo" }));
    assert!(live["error"].as_str().unwrap_or("").contains("only a blocked or conflicting task"), "{live}");
    for round in 0..3 {
        r.code("t1", &[("src/one/x.txt", &format!("v{round}"))]);
        r.settle();
        r.review("t1", "reject", &["still wrong"]);
        r.settle();
    }
    assert_eq!(r.task("t1").phase, phase::BLOCKED);
    let out = retry(&mut r, json!({ "id": "t1", "mode": "redo", "note": "keep it small" }));
    assert_eq!((out["ok"].clone(), out["retries_left"].clone()), (json!(true), json!(1)), "{out}");
    let t = r.task("t1");
    assert_eq!((t.phase.as_str(), t.review_round), (phase::QUEUED, 0));
    assert!(t.spec.contains("from the chief: keep it small"));
    assert_eq!(r.co.store().with_tx(|c| Ok(super::chief_view::chief_retries(c, "t1"))).expect("count"), 1, "the retire step did not wipe it");
    assert!(retry(&mut r, json!({ "id": "t1", "mode": "sideways" }))["error"].as_str().unwrap_or("").contains("mode"));
    assert!(retry(&mut r, json!({ "id": "zz", "mode": "redo" }))["error"].as_str().unwrap_or("").contains("no task"));
}

#[test]
fn only_the_chief_and_only_ultracode_has_task_retry() {
    let mut r = rig("f5-who");
    r.set_target();
    r.plan(one());
    r.settle();
    let a = r.co.active_work().expect("work").assignments[0].clone();
    let lane = r.co.call(&Caller::Lane { avatar: a.avatar, assignment_id: a.id }, "task_retry", &json!({ "id": "t1", "mode": "redo" }));
    assert!(lane.value.get("error").is_some());
    let tmp = temp("f5-who-policy");
    let store = WorkStore::open(&tmp.join("room.sqlite")).expect("store");
    for workflow in ["casual", "security"] {
        let p = policy::resolve(workflow).expect("policy");
        let refused = store.with_tx(|c| Ok(p.task_retry(c, &json!({ "id": "t1", "mode": "redo" })).is_err())).expect("tx");
        assert!(refused, "{workflow}");
    }
    // The tool is the chief's, in ultracode's role file.
    let chief = ultracode_with(|_| {});
    assert!(chief.role("chief").is_some_and(|c| c.tools.iter().any(|t| t.handler == "task_retry")));
    let casual = load::build_base("casual", &source::embedded_tree("casual")).expect("casual");
    assert!(casual.role("chief").is_some_and(|c| c.tools.iter().all(|t| t.handler != "task_retry")));
}

// ---- 5. wording ----

#[test]
fn the_plan_reply_tells_the_chief_to_act_on_blocked_tasks_instead_of_ending_its_turn() {
    let mut r = rig("f5-note");
    r.set_target();
    r.plan(one());
    let mut t = r.task("t1");
    assert!(super::plan::plan_note(std::slice::from_ref(&t)).contains("End your turn"));
    t.phase = phase::BLOCKED.to_string();
    let note = super::plan::plan_note(&[t.clone(), t]);
    assert!(note.contains("2 task(s) are still blocked: retry or drop them") && !note.contains("End your turn"), "{note}");
}

#[test]
fn block_flags_name_the_task_and_the_room_not_the_coder() {
    let mut r = rig("f5-flags");
    r.set_target();
    r.plan(one());
    r.settle();
    for round in 0..3 {
        r.code("t1", &[("src/one/x.txt", &format!("v{round}"))]);
        r.settle();
        r.review("t1", "reject", &["still wrong"]);
        r.settle();
    }
    assert!(r.flags.iter().any(|f| f.contains("task t1")), "{:?}", r.flags);
}

// ---- retest rules ----

fn set_cause(r: &Rig, cause: store::BlockCause) {
    r.co.store().with_tx(|c| store::meta_set(c, "block_cause:t1", cause.as_str())).expect("cause");
}

#[test]
fn a_retest_is_refused_for_a_block_that_review_or_the_coder_caused() {
    let mut r = reviewed("f5-retest-cause", BROKEN);
    until_blocked(&mut r);
    assert_eq!(r.co.store().with_tx(|c| Ok(store::block_cause(c, "t1"))).expect("cause"), "setup");
    for cause in [store::BlockCause::Review, store::BlockCause::Coder, store::BlockCause::Other] {
        set_cause(&r, cause);
        let out = retry(&mut r, json!({ "id": "t1", "mode": "retest" }));
        assert!(out["error"].as_str().unwrap_or("").contains("redo"), "{cause:?}: {out}");
        assert_eq!(r.task("t1").phase, phase::BLOCKED);
    }
    // Tests as the cause is fine while the head is approved; an approval of another round is not.
    set_cause(&r, store::BlockCause::Tests);
    r.co.store().with_tx(|c| store::clear_votes(c, "t1", 0)).expect("clear");
    let out = retry(&mut r, json!({ "id": "t1", "mode": "retest" }));
    assert!(out["error"].as_str().unwrap_or("").contains("approved review"), "{out}");
    assert_eq!(chief_retries_of(&r), 0, "a refusal costs nothing");
}

fn chief_retries_of(r: &Rig) -> usize {
    r.co.store().with_tx(|c| Ok(super::chief_view::chief_retries(c, "t1"))).expect("count")
}

#[test]
fn a_user_retry_then_two_chief_retests_never_collide_on_the_rename_tag() {
    let mut r = reviewed("f5-retest-seq", BROKEN);
    until_blocked(&mut r);
    assert_eq!(retry(&mut r, json!({ "id": "t1", "mode": "retest" }))["ok"], true);
    until_blocked(&mut r);
    // The user's retry deletes the chief's count and sets the attempt aside, renamed rows included.
    assert!(r.co.retry_task("t1", "again").result.ok);
    assert_eq!(chief_retries_of(&r), 0);
    for _ in 0..2 {
        drive_to_block(&mut r);
        let out = retry(&mut r, json!({ "id": "t1", "mode": "retest" }));
        assert_eq!(out["ok"], true, "{out}");
    }
    let tagged: Vec<String> = r.rows().into_iter().map(|row| row.op.op_id).filter(|id| id.contains("c1~") || id.contains("c2~") || id.contains("c3~")).collect();
    let mut sorted = tagged.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), tagged.len(), "{tagged:?}");
    assert!(tagged.iter().any(|id| id.contains("c3~")), "{tagged:?}");
}

/// Take the task from queued through coding and review to its next block on the broken command.
fn drive_to_block(r: &mut Rig) {
    for _ in 0..40 {
        if r.task("t1").phase == phase::BLOCKED {
            return;
        }
        r.settle();
        let t = r.task("t1");
        match t.phase.as_str() {
            phase::CODING | phase::REWORK if pending_of(r, "t1", K::Code).is_some() => {
                r.code("t1", &[("src/one/x.txt", "y\n")]);
            }
            phase::REVIEW if pending_of(r, "t1", K::Review).is_some() => {
                r.review("t1", "approve", &[]);
            }
            _ => {
                wakes(r);
            }
        }
    }
    panic!("never blocked: {:?}", r.task("t1"));
}
