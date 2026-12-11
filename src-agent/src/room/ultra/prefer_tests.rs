//! `prefer` on a plan task: validated at put_plan, honoured when the coder is free, waited for a
//! bounded number of passes when it is busy, and always behind the avoid rule of a retried task.

use super::gate_tests::{ok, start, PASSING};
use super::stepper::PREFER_WAIT_ROUNDS;
use super::*;

fn conn_do<T>(r: &Rig, f: impl FnOnce(&rusqlite::Connection) -> Result<T, String>) -> T {
    r.co.store().with_tx(f).expect("tx")
}

fn task(id: &str, prefer: Option<&str>) -> Value {
    let mut t = json!({ "id": id, "title": id, "spec": format!("do {id}"), "owned_paths": [format!("src/{id}")] });
    if let Some(p) = prefer {
        t["prefer"] = json!(p);
    }
    t
}

fn after_t1(id: &str, prefer: Option<&str>) -> Value {
    let mut t = task(id, prefer);
    t["depends_on"] = json!(["t1"]);
    t
}

fn meta(r: &Rig, key: &str) -> Option<String> {
    conn_do(r, |c| Ok(store::meta_get(c, key)))
}

fn planned(tag: &str, tasks: Vec<Value>) -> Rig {
    let mut r = rig(tag);
    r.set_target();
    start(&mut r, Value::Array(tasks), PASSING);
    r
}

#[test]
fn a_prefer_that_is_not_a_coder_lane_is_refused_naming_the_valid_ones_and_nothing_is_written() {
    let mut r = rig("prefer-bad");
    r.set_target();
    for bad in ["nobody", "code-reviewer", "chief"] {
        let out = r.plan(json!([task("t1", Some(bad))]));
        let err = out["error"].as_str().unwrap_or_else(|| panic!("{bad}: {out}"));
        assert!(err.contains("task 't1'") && err.contains(&format!("prefer '{bad}'")), "{err}");
        assert!(err.contains("Valid coder ids: coder-alice, coder-bob, coder-charlie."), "{err}");
    }
    assert!(r.tasks().is_empty(), "a refused plan writes nothing");
    assert_eq!(meta(&r, "prefer:t1"), None);
}

#[test]
fn a_valid_prefer_is_stored_and_shown_in_group_status() {
    let r = planned("prefer-ok", vec![task("t1", Some("coder-charlie")), task("t2", None)]);
    assert_eq!(meta(&r, "prefer:t1").as_deref(), Some("coder-charlie"));
    assert_eq!(meta(&r, "prefer:t2"), None);
    let status = r.co.call(&Caller::Chief, "group_status", &json!({})).value;
    let tasks = status["tasks"].as_array().expect("tasks");
    let find = |id: &str| tasks.iter().find(|t| t["id"] == id).expect("task");
    assert_eq!(find("t1")["prefer"], "coder-charlie");
    assert!(find("t2").get("prefer").is_none());
}

#[test]
fn a_free_preferred_coder_takes_the_task_even_when_an_earlier_coder_is_free() {
    let mut r = planned("prefer-free", vec![task("t1", Some("coder-charlie"))]);
    r.settle();
    assert_eq!(r.task("t1").owner.as_deref(), Some("coder-charlie"));
}

#[test]
fn a_preferring_task_claims_its_coder_before_an_unpreferring_one_in_the_same_pass() {
    // t1 comes first in the plan and has no preference; t2 prefers alice. Without the reorder t1 would take alice.
    let mut r = planned("prefer-order", vec![task("t1", None), task("t2", Some("coder-alice"))]);
    r.settle();
    assert_eq!(r.task("t2").owner.as_deref(), Some("coder-alice"));
    assert_eq!(r.task("t1").owner.as_deref(), Some("coder-bob"));
}

#[test]
fn a_busy_preferred_coder_is_waited_for_a_bounded_number_of_passes_while_other_tasks_proceed() {
    let mut r = planned("prefer-wait", vec![task("t1", Some("coder-charlie")), task("t2", None)]);
    let charlie_busy = |a: &str| a != "coder-charlie";
    for _ in 0..PREFER_WAIT_ROUNDS - 1 {
        r.tick_with(&charlie_busy);
    }
    assert_eq!(r.task("t1").owner, None, "it waits for its coder");
    assert_eq!(r.task("t2").owner.as_deref(), Some("coder-alice"), "the other task is not held up");
    assert_eq!(meta(&r, "prefer_wait:t1").as_deref(), Some(&*(PREFER_WAIT_ROUNDS - 1).to_string()));
    // The next pass reaches the bound: any free coder takes it.
    r.tick_with(&charlie_busy);
    assert_eq!(r.task("t1").owner.as_deref(), Some("coder-bob"));
    assert_eq!(meta(&r, "prefer_wait:t1"), None, "the counter is spent with the assignment");
}

#[test]
fn a_task_waits_without_counting_while_no_other_coder_is_idle_and_goes_to_its_coder_when_it_frees() {
    let mut r = planned("prefer-saturated", vec![task("t1", Some("coder-charlie"))]);
    for _ in 0..PREFER_WAIT_ROUNDS + 5 {
        r.tick_with(&|_| false);
    }
    assert_eq!(r.task("t1").owner, None);
    assert_eq!(meta(&r, "prefer_wait:t1"), None, "nothing was wasted, so nothing is counted");
    r.settle();
    assert_eq!(r.task("t1").owner.as_deref(), Some("coder-charlie"));
}

#[test]
fn avoid_beats_prefer_for_a_retried_task() {
    let mut r = planned("prefer-avoid", vec![task("t1", Some("coder-charlie"))]);
    r.settle();
    assert_eq!(r.task("t1").owner.as_deref(), Some("coder-charlie"));
    conn_do(&r, |c| store::block(c, "t1", "reviewers ended 4 times on task t1 without a verdict."));
    assert!(r.co.retry_task("t1", "").result.ok);
    assert_eq!(meta(&r, "avoid:t1").as_deref(), Some("coder-charlie"));
    assert_eq!(meta(&r, "prefer:t1").as_deref(), Some("coder-charlie"), "the wish stays");
    r.settle();
    let owner = r.task("t1").owner.expect("owner");
    assert_ne!(owner, "coder-charlie", "a retried task does not go back to the coder it failed with");
}

#[test]
fn a_preferred_coder_that_is_gone_means_no_waiting() {
    let mut r = planned("prefer-gone", vec![task("t1", Some("coder-charlie"))]);
    conn_do(&r, |c| store::meta_set(c, "prefer:t1", "coder-ghost"));
    r.tick_with(&|_| true);
    assert!(r.task("t1").owner.is_some(), "it did not wait for a lane that is not there");
}

#[test]
fn a_new_plan_before_any_work_starts_clears_the_old_wishes_and_a_later_one_can_change_a_queued_wish() {
    let mut r = planned("prefer-replan", vec![task("t1", Some("coder-charlie"))]);
    assert_eq!(meta(&r, "prefer:t1").as_deref(), Some("coder-charlie"));
    // A queued task may change whom it prefers while nothing has started: the plan is replaced.
    let out = r.plan_args(json!({ "key": "plan/g1", "goal": "ship it", "tasks": [task("t1", Some("coder-bob")), task("t3", None)], "expected_revision": 1 }));
    ok(&out);
    assert_eq!(meta(&r, "prefer:t1").as_deref(), Some("coder-bob"));
    let again = r.plan_args(json!({ "key": "plan/g1", "goal": "ship it", "tasks": [task("t4", None)], "expected_revision": 2 }));
    ok(&again);
    assert_eq!(meta(&r, "prefer:t1"), None, "the replaced task takes its wish with it");
    assert_eq!(meta(&r, "prefer:t4"), None);
}

#[test]
fn after_work_starts_a_queued_wish_can_be_cleared_and_a_started_one_is_kept() {
    let mut r = planned("prefer-started", vec![task("t1", None), after_t1("t2", Some("coder-charlie"))]);
    r.settle();
    assert!(r.task("t1").owner.is_some() && r.task("t2").owner.is_none());
    // t1 has started: a new wish for it is ignored. t2 is still queued: naming it without a wish clears it.
    let out = r.plan_args(json!({ "key": "plan/g1", "goal": "ship it", "tasks": [task("t1", Some("coder-bob")), after_t1("t2", None)], "expected_revision": 1 }));
    ok(&out);
    assert_eq!(meta(&r, "prefer:t1"), None, "a started task keeps what it had");
    assert_eq!(meta(&r, "prefer:t2"), None);
    assert_eq!(meta(&r, "prefer_wait:t2"), None);
}

#[test]
fn a_task_dropped_through_put_plan_leaves_no_wish_behind() {
    let mut r = planned("prefer-drop", vec![task("t1", None), after_t1("t2", Some("coder-charlie"))]);
    r.settle();
    let out = r.plan_args(json!({ "key": "plan/g1", "goal": "ship it", "tasks": [task("t1", None)], "drop": [{ "id": "t2", "reason": "the user no longer wants this part" }], "expected_revision": 1 }));
    ok(&out);
    assert_eq!(meta(&r, "prefer:t2"), None);
}
