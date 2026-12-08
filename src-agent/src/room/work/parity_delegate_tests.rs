//! Parity pins (M1): freeze today's security-room behaviour before it moves
//! behind PresetPolicy. Tests only.
//!
//! Pins `work/coordinator.rs`: `SPECIALISTS`, `validate_delegate`, the role and
//! membership errors in `delegate`, the batch rules (confirmation queue,
//! additive-while-running, one assignment per avatar, first batch).

#[allow(unused_imports)]
use super::*;

use crate::room::types::AssignmentKind;

struct Fx {
    co: Coordinator,
    shelf: Arc<Shelf>,
}

fn fx() -> Fx {
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let registry = Arc::new(RegistryHandle::embedded().expect("registry"));
    let co = Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), registry);
    Fx { co, shelf }
}

impl Fx {
    fn chief(&self, tool: &str, args: Value) -> ToolOutcome {
        self.co.call(&Caller::Chief, tool, &args)
    }

    fn lane(&self, avatar: &str, id: &str, tool: &str, args: Value) -> ToolOutcome {
        self.co.call(&Caller::Lane { avatar: avatar.into(), assignment_id: id.into() }, tool, &args)
    }

    fn work(&self) -> Work {
        self.co
            .store()
            .with_tx(|c| Ok(store::latest_work(c)?.expect("a work item")))
            .expect("work")
    }

    fn no_work(&self) -> bool {
        self.co.store().with_tx(store::latest_work).expect("q").is_none()
    }

    fn settle(&self, id: &str, status: AssignmentStatus) {
        self.co.store().with_tx(|c| store::set_assignment_status(c, id, status)).expect("settle");
    }

    fn put(&self, tool: &str, args: Value) -> Value {
        self.shelf.call(tool, &args).unwrap_or_else(|e| panic!("{tool}: {}", e.0))
    }

    /// Delegate one assignment on goal key `g1`, goal `Scan`.
    fn delegate_one(&self, dispatch: &str, avatar: &str, kind: &str) -> ToolOutcome {
        self.chief(
            "group_delegate",
            json!({ "goal_key": "g1", "goal": "Scan", "dispatch_key": dispatch,
                    "assignments": [{ "avatar": avatar, "kind": kind, "prompt": "p" }] }),
        )
    }

    fn delegate_batch(&self, dispatch: &str, assignments: Value) -> ToolOutcome {
        self.chief("group_delegate", json!({ "goal_key": "g1", "goal": "Scan", "dispatch_key": dispatch, "assignments": assignments }))
    }
}

fn ok(out: &ToolOutcome) -> &Value {
    assert!(out.value.get("error").is_none(), "unexpected error: {}", out.value);
    &out.value
}

fn error(out: &ToolOutcome) -> String {
    out.value["error"].as_str().unwrap_or_else(|| panic!("expected an error, got {}", out.value)).to_string()
}

fn is_pending(out: &ToolOutcome) -> bool {
    ok(out)["pending"] == true && out.effects.is_empty()
}

/// A probe by `red` that has passed, with its claim and evidence published and the claim queued
/// for review. The review item stays Queued: no reviewer has been dispatched yet.
fn queued_claim(f: &Fx) -> Assignment {
    ok(&f.delegate_one("r1", "red", "probe"));
    f.put("put_claim", json!({ "key": "claims/a", "vulnclass": "cors", "name": "CORS", "severity": "high",
        "summary": "s", "host": "h", "poc": "curl", "expected_revision": 0 }));
    f.put("put_evidence", json!({ "key": "evidence/e", "claim_key": "claims/a", "evidence_kind": "http",
        "body": "b", "expected_revision": 0 }));
    let probe = f.work().assignments[0].clone();
    ok(&f.lane("red", &probe.id, "group_task_complete", json!({ "result": "found", "outcome": "passed",
        "references": [{ "key": "claims/a", "revision": 2 }, { "key": "evidence/e", "revision": 1 }] })));
    f.settle(&probe.id, AssignmentStatus::Completed);
    let probe = f.work().assignments[0].clone();
    f.co.store()
        .with_tx(|c| enqueue_claim(c, &f.shelf, &probe, "claims/a").map(|skip| assert!(skip.is_none(), "{skip:?}")))
        .expect("enqueue");
    probe
}

// coordinator.rs:34 (SPECIALISTS)
#[test]
fn specialists_are_exactly_these_seven_roles_in_this_order() {
    assert_eq!(SPECIALISTS, ["red", "re", "reviewer", "researcher", "reporter", "builder", "blue"]);
}

// coordinator.rs:223-226: the caller check runs before argument parsing.
#[test]
fn delegate_is_chief_only_and_the_caller_is_checked_before_the_arguments() {
    let f = fx();
    let lane = |args: Value| f.co.call(&Caller::Lane { avatar: "red".into(), assignment_id: "a1".into() }, "group_delegate", &args);
    assert_eq!(error(&lane(json!({}))), "Only the coordinator may delegate");
    let valid = json!({ "goal_key": "g1", "goal": "g", "dispatch_key": "d", "assignments": [{ "avatar": "red", "kind": "probe", "prompt": "p" }] });
    assert_eq!(error(&lane(valid)), "Only the coordinator may delegate");
    assert!(f.no_work(), "a refused caller leaves no work behind");
}

// validate_delegate, coordinator.rs:107-121: exact messages, character (not byte) counts.
#[test]
fn delegate_argument_limits_and_their_exact_messages() {
    // coordinator.rs:107-121 (validate_delegate, len_between at 99-105)
    let one = |goal_key: String, goal: String, dispatch: String, prompt: String| {
        let f = fx();
        f.chief("group_delegate", json!({ "goal_key": goal_key, "goal": goal, "dispatch_key": dispatch,
            "assignments": [{ "avatar": "red", "kind": "probe", "prompt": prompt }] }))
    };
    let s = |n: usize| "x".repeat(n);
    assert_eq!(error(&one(String::new(), "g".into(), "d".into(), "p".into())), "goal_key must be 1..128 chars");
    assert_eq!(error(&one(s(129), "g".into(), "d".into(), "p".into())), "goal_key must be 1..128 chars");
    assert_eq!(error(&one("g".into(), String::new(), "d".into(), "p".into())), "goal must be 1..20000 chars");
    assert_eq!(error(&one("g".into(), s(20_001), "d".into(), "p".into())), "goal must be 1..20000 chars");
    assert_eq!(error(&one("g".into(), "g".into(), String::new(), "p".into())), "dispatch_key must be 1..128 chars");
    assert_eq!(error(&one("g".into(), "g".into(), s(129), "p".into())), "dispatch_key must be 1..128 chars");
    assert_eq!(error(&one("g".into(), "g".into(), "d".into(), String::new())), "prompt must be 1..20000 chars");
    assert_eq!(error(&one("g".into(), "g".into(), "d".into(), s(20_001))), "prompt must be 1..20000 chars");
    // The limit is in characters: 128 two-byte characters are accepted, 129 are not.
    assert!(ok(&one("é".repeat(128), "g".into(), "d".into(), "p".into())).get("assignments").is_some());
    assert_eq!(error(&one("é".repeat(129), "g".into(), "d".into(), "p".into())), "goal_key must be 1..128 chars");
}

// coordinator.rs:110-112: the batch size is checked before any avatar.
#[test]
fn an_empty_or_oversized_batch_is_refused_before_anything_else() {
    let f = fx();
    assert_eq!(error(&f.delegate_batch("d", json!([]))), "assignments must have 1..32 entries");
    let many: Vec<Value> = (0..33).map(|_| json!({ "avatar": "red", "kind": "probe", "prompt": "p" })).collect();
    assert_eq!(error(&f.delegate_batch("d", Value::Array(many))), "assignments must have 1..32 entries");
    assert!(f.no_work());
}

// coordinator.rs:95-97 (parse) and the deny_unknown_fields inputs at coordinator.rs:37-62: bad input comes back as "invalid arguments: ...".
#[test]
fn unknown_fields_and_unknown_kinds_are_invalid_arguments() {
    let f = fx();
    assert!(error(&f.delegate_batch("d", json!([{ "avatar": "red", "kind": "bogus", "prompt": "p" }]))).starts_with("invalid arguments: "));
    assert!(error(&f.delegate_batch("d", json!([{ "avatar": "red", "kind": "probe", "prompt": "p", "extra": 1 }]))).starts_with("invalid arguments: "));
    assert!(f.no_work());
}

// coordinator.rs:489-495: the clerk, the chief, and unknown avatars are not specialists.
#[test]
fn the_clerk_the_chief_and_unknown_avatars_are_refused_with_their_own_messages() {
    let f = fx();
    assert_eq!(error(&f.delegate_one("d", "clerk", "probe")), "The Clerk keeps its own loop");
    assert_eq!(error(&f.delegate_one("d", "chief", "probe")), "Specialist membership required");
    assert_eq!(error(&f.delegate_one("d", "ghost", "probe")), "Specialist membership required");
    assert!(f.no_work(), "failed calls leave no work behind");
}

// coordinator.rs:496-504: the allowed role per kind, with the exact message for each.
#[test]
fn each_kind_names_its_allowed_roles_in_its_refusal() {
    // (batch, expected message). Each batch is valid on its first-batch rule, so only the role check fails.
    let cases: [(Value, &str); 4] = [
        (json!([{ "avatar": "reviewer", "kind": "probe", "prompt": "p" }]),
            "Only Lab Red or Lab RE may take probe"),
        (json!([{ "avatar": "red", "kind": "probe", "prompt": "p" }, { "avatar": "builder", "kind": "investigation", "prompt": "p" }]),
            "Only Reviewer, Lab Researcher or Lab Blue may take investigation"),
        (json!([{ "avatar": "builder", "kind": "execution", "prompt": "p" }, { "avatar": "red", "kind": "verification", "prompt": "p" }]),
            "Only Reviewer may take verification"),
        (json!([{ "avatar": "re", "kind": "probe", "prompt": "p" }, { "avatar": "red", "kind": "execution", "prompt": "p" }]),
            "Only Lab Builder or Lab Blue may take execution"),
    ];
    for (batch, expected) in cases {
        let f = fx();
        assert_eq!(error(&f.delegate_batch("d", batch)), expected);
        assert!(f.no_work(), "a refused batch leaves no work behind: {expected}");
    }
}

// coordinator.rs:446-448: one assignment per avatar per batch, checked before any lane starts.
#[test]
fn one_assignment_per_avatar_per_batch_even_with_different_kinds() {
    let f = fx();
    let dup = f.delegate_batch("d", json!([
        { "avatar": "re", "kind": "probe", "prompt": "a" },
        { "avatar": "re", "kind": "probe", "prompt": "b" }]));
    assert_eq!(error(&dup), "One assignment per specialist per batch");
    let mixed = f.delegate_batch("d", json!([
        { "avatar": "red", "kind": "probe", "prompt": "a" },
        { "avatar": "red", "kind": "investigation", "prompt": "b" }]));
    assert_eq!(error(&mixed), "One assignment per specialist per batch");
    assert!(f.no_work());
}

// coordinator.rs:461-468: the first batch must contain a probe or execution; a report or a lone
// investigation is refused with a fixed message.
#[test]
fn the_first_batch_needs_a_probe_or_execution_and_no_report() {
    let f = fx();
    assert_eq!(error(&f.delegate_batch("d", json!([{ "avatar": "reporter", "kind": "report", "prompt": "p" }]))),
        "Manager report follows verification; start a probe first");
    assert_eq!(error(&f.delegate_batch("d", json!([{ "avatar": "reviewer", "kind": "investigation", "prompt": "p" }]))),
        "Start a probe or an execution; Reviewer verifies the published results afterward");
    assert_eq!(error(&f.delegate_batch("d", json!([{ "avatar": "reviewer", "kind": "verification", "prompt": "p" }]))),
        "Start a probe or an execution; Reviewer verifies the published results afterward");
    assert!(f.no_work());
    // A probe or an execution anywhere in the first batch is enough, even beside an investigation.
    ok(&f.delegate_batch("d", json!([
        { "avatar": "reviewer", "kind": "investigation", "prompt": "p" },
        { "avatar": "builder", "kind": "execution", "prompt": "q" }])));
    assert_eq!(f.work().assignments.len(), 2);
}

// coordinator.rs:461-463 and 498-504: a report is refused by role once work exists; with no work it
// is refused by the first-batch rule instead.
#[test]
fn a_report_from_a_non_reporter_is_refused_once_work_exists() {
    let f = fx();
    queued_claim(&f); // a passed, completed probe; the queue item stays Queued, so the batch is not running
    assert_eq!(error(&f.delegate_one("r2", "red", "report")), "Only Lab Reporter may take report");
    assert_eq!(f.work().assignments.len(), 1);
}

// coordinator.rs:424-438: a running batch with non-additive work answers pending and creates nothing.
#[test]
fn a_running_batch_refuses_new_work_with_the_exact_pending_note() {
    let f = fx();
    ok(&f.delegate_one("r1", "red", "probe"));
    let out = f.delegate_one("r2", "reporter", "report");
    assert!(is_pending(&out));
    assert!(ok(&out)["note"].as_str().expect("note").starts_with("A batch is still running. End your turn now"));
    assert_eq!(f.work().assignments.len(), 1, "nothing was created");
    assert!(is_pending(&f.delegate_one("r3", "builder", "execution")), "execution is not additive");
    assert!(is_pending(&f.delegate_batch("r4", json!([
        { "avatar": "reviewer", "kind": "investigation", "prompt": "p" },
        { "avatar": "reporter", "kind": "report", "prompt": "p" }]))), "one non-additive kind makes the whole batch wait");
    assert_eq!(f.work().assignments.len(), 1);
}

// coordinator.rs:424-441: probe and investigation may join a running batch, one per idle avatar.
#[test]
fn a_running_batch_takes_probe_and_investigation_for_idle_avatars_only() {
    let f = fx();
    ok(&f.delegate_one("r1", "red", "probe"));
    ok(&f.delegate_one("r2", "reviewer", "investigation"));
    ok(&f.delegate_one("r3", "re", "probe"));
    let work = f.work();
    let got: Vec<(&str, AssignmentKind)> = work.assignments.iter().map(|a| (a.avatar.as_str(), a.kind)).collect();
    assert_eq!(got, [("red", AssignmentKind::Probe), ("reviewer", AssignmentKind::Investigation), ("re", AssignmentKind::Probe)]);
    // Red is busy, so another probe for red waits even though probe is additive.
    assert!(is_pending(&f.delegate_one("r4", "red", "probe")));
    assert_eq!(f.work().assignments.len(), 3);
}

// coordinator.rs:424-441: an additive batch that names a busy avatar waits; an idle avatar with
// the wrong role for the kind still gets the role error, not the pending answer.
#[test]
fn a_running_batch_checks_busy_avatars_before_roles() {
    let f = fx();
    ok(&f.delegate_one("r1", "red", "probe"));
    assert!(is_pending(&f.delegate_batch("r2", json!([
        { "avatar": "red", "kind": "investigation", "prompt": "p" }]))), "red is busy");
    assert_eq!(error(&f.delegate_one("r3", "builder", "investigation")),
        "Only Reviewer, Lab Researcher or Lab Blue may take investigation");
    assert_eq!(f.work().assignments.len(), 1);
}

// coordinator.rs:424-448: in a running batch the duplicate check runs after the pending check,
// so a duplicate of two idle avatars is an error, not a pending answer.
#[test]
fn a_duplicate_avatar_in_a_running_batch_is_an_error_when_nobody_is_busy() {
    let f = fx();
    ok(&f.delegate_one("r1", "red", "probe"));
    let dup = f.delegate_batch("r2", json!([
        { "avatar": "reviewer", "kind": "investigation", "prompt": "a" },
        { "avatar": "reviewer", "kind": "investigation", "prompt": "b" }]));
    assert_eq!(error(&dup), "One assignment per specialist per batch");
    assert_eq!(f.work().assignments.len(), 1);
}

// coordinator.rs:391-402: while a confirmation queue review is open, a verification batch answers
// pending, names the queue in its note, and creates no reviewer assignment.
#[test]
fn an_open_confirmation_queue_item_holds_back_verification() {
    let f = fx();
    queued_claim(&f);
    let out = f.delegate_one("v1", "reviewer", "verification");
    assert!(is_pending(&out));
    assert!(ok(&out)["note"].as_str().expect("note").starts_with("The confirmation queue owns these reviews"));
    assert_eq!(f.work().assignments.len(), 1, "no duplicate verification was dispatched");
}

// coordinator.rs:403-421: once every queue item is Completed, explicit references already covered by
// the queue are refused with the exact message.
#[test]
fn verification_of_revisions_the_queue_already_completed_is_refused() {
    let f = fx();
    let probe = queued_claim(&f);
    let review_id = "review-1".to_string();
    f.co.store()
        .with_tx(|c| {
            let item = store::review_items(c, &probe.work_id)?.remove(0);
            store::insert_assignment(c, &Assignment {
                id: review_id.clone(), work_id: probe.work_id.clone(), dispatch_key: "q:1".into(), avatar: "reviewer".into(),
                kind: AssignmentKind::Verification, prompt: "verify".into(), reviews_id: Some(probe.id.clone()),
                status: AssignmentStatus::Completed, result: None, outcome: None, references: item.references.clone(),
            })?;
            store::update_item(c, &item.id, ReviewStatus::Completed, Some(&review_id), None)
        })
        .expect("complete the queue item");
    let again = f.chief("group_delegate", json!({ "goal_key": "g1", "goal": "Scan", "dispatch_key": "v2",
        "assignments": [{ "avatar": "reviewer", "kind": "verification", "prompt": "p",
            "references": [{ "key": "claims/a", "revision": 2 }, { "key": "evidence/e", "revision": 1 }] }] }));
    assert_eq!(error(&again), "These claim/evidence revisions are already verified by the confirmation queue. Continue reporting or group_finish; do not review them again.");
}
