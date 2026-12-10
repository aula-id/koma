//! Parity pins (M1): finish gates, verification and report rules in dispatch,
//! and the `task_complete` checks for verification and report. Tests only.

use std::sync::Arc;

use serde_json::{json, Value};

use super::{Caller, Coordinator, ToolOutcome};
use crate::room::registry::RegistryHandle;
use crate::room::shelf::Shelf;
use crate::room::types::{AssignmentKind, AssignmentStatus, Outcome, Reference, WorkStatus};
use crate::room::work::finish::assert_finishable;
use crate::room::work::model::Assignment;
use crate::room::work::store::{self, WorkStore};

const UNRESOLVED: &str = "Required work remains unresolved";
const NEED_VERIFY: &str = "Independent final verification required for every probe result";
const DUAL_PACK: &str = "Verified findings require a completed Lab Reporter dual pack under reports/ (technical per finding + manager executive) before finish";
const RETRY_HINT: &str = "Fix the named gap once, then call group_task_complete a final time. Do not alternate get and complete.";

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

fn r(key: &str, revision: u64) -> Reference {
    Reference { key: key.into(), revision }
}

fn refs(list: &[Reference]) -> Value {
    serde_json::to_value(list).expect("refs")
}

/// A row as the store holds it; `Fx::seed` fills in the work id.
fn row(
    avatar: &str,
    kind: AssignmentKind,
    status: AssignmentStatus,
    outcome: Option<Outcome>,
    reviews: Option<&str>,
    id: &str,
    references: &[Reference],
) -> Assignment {
    Assignment {
        id: id.into(),
        work_id: String::new(),
        dispatch_key: "seed".into(),
        avatar: avatar.into(),
        kind,
        prompt: "p".into(),
        reviews_id: reviews.map(str::to_string),
        status,
        result: None,
        outcome,
        references: references.to_vec(),
    }
}

fn ok(out: &ToolOutcome) -> &Value {
    assert!(out.value.get("error").is_none(), "unexpected error: {}", out.value);
    &out.value
}

fn error(out: &ToolOutcome) -> String {
    out.value["error"].as_str().unwrap_or_else(|| panic!("expected an error, got {}", out.value)).to_string()
}

/// The reason `fail` appends to a rejected `group_task_complete`.
fn gap(msg: &str) -> String {
    format!("{msg} {RETRY_HINT}")
}

impl Fx {
    fn chief(&self, tool: &str, args: Value) -> ToolOutcome {
        self.co.call(&Caller::Chief, tool, &args)
    }

    fn lane(&self, avatar: &str, id: &str, tool: &str, args: Value) -> ToolOutcome {
        self.co.call(&Caller::Lane { avatar: avatar.into(), assignment_id: id.into() }, tool, &args)
    }

    fn work_id(&self) -> String {
        self.co.store().with_tx(|c| Ok(store::latest_work(c)?.expect("a work item").id)).expect("work id")
    }

    fn assignments(&self) -> Vec<Assignment> {
        self.co.store().with_tx(|c| Ok(store::latest_work(c)?.expect("a work item").assignments)).expect("assignments")
    }

    fn assignment(&self, i: usize) -> Assignment {
        self.assignments()[i].clone()
    }

    fn settle(&self, id: &str, status: AssignmentStatus) {
        self.co.store().with_tx(|c| store::set_assignment_status(c, id, status)).expect("settle");
    }

    /// Inserts a specialist row directly, for states the tools cannot reach in one step.
    fn seed(&self, mut a: Assignment) {
        a.work_id = self.work_id();
        a.dispatch_key = format!("seed:{}", a.id);
        self.co.store().with_tx(|c| store::insert_assignment(c, &a)).expect("seed");
    }

    fn delegate(&self, dispatch: &str, assignments: Value) -> ToolOutcome {
        self.chief("group_delegate", json!({ "goal_key": "g1", "goal": "Scan", "dispatch_key": dispatch, "assignments": assignments }))
    }

    /// Opens the goal with one queued Red probe, then supersedes it so it no longer blocks.
    fn open_goal(&self) {
        ok(&self.delegate("r1", json!([{ "avatar": "red", "kind": "probe", "prompt": "Map the login" }])));
        let first = self.assignment(0);
        self.settle(&first.id, AssignmentStatus::Superseded);
    }

    fn put(&self, tool: &str, args: Value) -> Value {
        self.shelf.call(tool, &args).unwrap_or_else(|e| panic!("{tool}: {}", e.0))
    }

    /// Publishes claims/a at revision 2 and evidence/e at revision 1.
    fn publish_claim(&self) {
        self.put("put_claim", json!({ "key": "claims/a", "vulnclass": "cors", "name": "CORS", "severity": "high",
            "summary": "s", "host": "h", "poc": "curl", "expected_revision": 0 }));
        self.put("put_evidence", json!({ "key": "evidence/e", "claim_key": "claims/a", "evidence_kind": "http",
            "body": "b", "expected_revision": 0 }));
    }
}

#[test]
fn finish_gate_refuses_each_unfinished_goal_shape_with_the_exact_reason() {
    // finish.rs:22-69 assert_finishable; the table is the whole decision, in order.
    use AssignmentKind::{Execution, Investigation, Probe, Verification};
    use AssignmentStatus::{Completed, Failed, Running, Superseded};
    let probe = |refs: &[Reference]| row("red", Probe, Completed, Some(Outcome::Passed), None, "p", refs);
    let verify = |reviews: &str, refs: &[Reference]| row("reviewer", Verification, Completed, Some(Outcome::Passed), Some(reviews), "v", refs);
    let cases: Vec<(&str, Vec<Assignment>, Option<&str>)> = vec![
        ("no work at all", vec![], Some(UNRESOLVED)),
        ("probe still running", vec![row("red", Probe, Running, None, None, "p", &[])], Some(UNRESOLVED)),
        ("probe failed", vec![row("red", Probe, Failed, Some(Outcome::Failed), None, "p", &[])], Some(UNRESOLVED)),
        ("probe completed but uncertain", vec![row("red", Probe, Completed, Some(Outcome::Uncertain), None, "p", &[])], Some(UNRESOLVED)),
        ("probe completed without an outcome", vec![row("red", Probe, Completed, None, None, "p", &[])], Some(UNRESOLVED)),
        (
            "running investigation still blocks",
            vec![probe(&[r("claims/a", 1)]), verify("p", &[r("claims/a", 1)]), row("reviewer", Investigation, Running, None, None, "i", &[])],
            Some(UNRESOLVED),
        ),
        // A finished investigation drops out of the live set, so nothing is left to finish.
        ("investigation alone", vec![row("reviewer", Investigation, Completed, Some(Outcome::Passed), None, "i", &[])], Some(UNRESOLVED)),
        ("probe passed, never verified", vec![probe(&[r("claims/a", 1)])], Some(NEED_VERIFY)),
        // Execution is not production, so an execution-only goal never reaches the verified check.
        ("execution only", vec![row("builder", Execution, Completed, Some(Outcome::Passed), None, "e", &[r("results/fix", 1)])], Some(NEED_VERIFY)),
        (
            "verification with no reviews_id",
            vec![probe(&[r("claims/a", 1)]), row("reviewer", Verification, Completed, Some(Outcome::Passed), None, "v", &[r("claims/a", 1)])],
            Some(NEED_VERIFY),
        ),
        ("verification covers an older revision", vec![probe(&[r("claims/a", 2)]), verify("p", &[r("claims/a", 1)])], Some(NEED_VERIFY)),
        ("asset-only probe needs its asset covered", vec![probe(&[r("assets/map", 1)]), verify("p", &[r("claims/a", 1)])], Some(NEED_VERIFY)),
        ("asset is dropped once a result is cited", vec![probe(&[r("claims/a", 1), r("assets/map", 1)]), verify("p", &[r("claims/a", 1)])], None),
        (
            "superseded failed probe is ignored",
            vec![probe(&[r("claims/a", 1)]), verify("p", &[r("claims/a", 1)]), row("red", Probe, Superseded, Some(Outcome::Failed), None, "old", &[])],
            None,
        ),
        (
            "finished investigation is ignored",
            vec![probe(&[r("claims/a", 1)]), verify("p", &[r("claims/a", 1)]), row("reviewer", Investigation, Completed, Some(Outcome::Failed), None, "i", &[])],
            None,
        ),
        (
            "execution beside a verified probe",
            vec![probe(&[r("claims/a", 1)]), verify("p", &[r("claims/a", 1)]), row("builder", Execution, Completed, Some(Outcome::Passed), None, "e", &[r("results/fix", 1)])],
            None,
        ),
        ("verified probe", vec![probe(&[r("claims/a", 1)]), verify("p", &[r("claims/a", 1)])], None),
    ];
    for (name, list, want) in cases {
        assert_eq!(assert_finishable(&list).err().as_deref(), want, "{name}");
    }
}

#[test]
fn verified_findings_need_a_passed_reporter_pack_before_finish() {
    // finish.rs:58-66: a published finding (finding/ or findings/) needs a completed, passed report under reports/.
    use AssignmentKind::{Report, Verification};
    use AssignmentStatus::{Completed, Running};
    let probe = row("red", AssignmentKind::Probe, Completed, Some(Outcome::Passed), None, "p", &[r("claims/a", 1)]);
    for key in ["findings/f", "finding/f"] {
        let review = row("reviewer", Verification, Completed, Some(Outcome::Passed), Some("p"), "v", &[r("claims/a", 1), r(key, 1)]);
        assert_eq!(assert_finishable(&[probe.clone(), review.clone()]).err().as_deref(), Some(DUAL_PACK), "{key}");
        // A passed report that is not under reports/ does not count as the pack.
        let no_pack = row("reporter", Report, Completed, Some(Outcome::Passed), Some("v"), "rep", &[r("results/x", 1)]);
        assert_eq!(assert_finishable(&[probe.clone(), review.clone(), no_pack]).err().as_deref(), Some(DUAL_PACK));
        // A failed report is a live non-passed item, so the goal is unresolved before the pack check.
        let failed = row("reporter", Report, Completed, Some(Outcome::Failed), Some("v"), "rep2", &[r("reports/f", 1)]);
        assert_eq!(assert_finishable(&[probe.clone(), review.clone(), failed]).err().as_deref(), Some(UNRESOLVED));
        let unfinished = row("reporter", Report, Running, None, Some("v"), "rep3", &[r("reports/f", 1)]);
        assert_eq!(assert_finishable(&[probe.clone(), review.clone(), unfinished]).err().as_deref(), Some(UNRESOLVED));
        let report = row("reporter", Report, Completed, Some(Outcome::Passed), Some("v"), "rep4", &[r("reports/f", 1)]);
        assert!(assert_finishable(&[probe.clone(), review, report]).is_ok(), "{key}");
    }
}

#[test]
fn execution_only_goal_can_never_finish_through_the_tools() {
    // NOTE: an execution-only goal is accepted by delegate but can never finish: it has no probe to verify.
    let f = fx();
    ok(&f.delegate("build", json!([{ "avatar": "builder", "kind": "execution", "prompt": "Add the fix" }])));
    let id = f.assignment(0).id;
    f.put("put", json!({ "key": "results/fix", "content": "diff", "expected_revision": 0 }));
    ok(&f.lane("builder", &id, "group_task_complete", json!({ "result": "built and tested", "outcome": "passed",
        "references": refs(&[r("results/fix", 1)]) })));
    f.settle(&id, AssignmentStatus::Completed);

    assert_eq!(
        error(&f.delegate("verify", json!([{ "avatar": "reviewer", "kind": "verification", "prompt": "check" }]))),
        "Verification must follow completed independent probe"
    );
    assert_eq!(error(&f.chief("group_finish", json!({ "report": "done" }))), NEED_VERIFY);
    assert_eq!(f.work_status(), WorkStatus::Active);
}

#[test]
fn probe_pass_without_shelf_references_is_refused_but_a_failed_probe_is_not() {
    // coordinator.rs task_complete: a passed probe must cite shelf references; the outcome decides.
    let f = fx();
    ok(&f.delegate("r1", json!([{ "avatar": "red", "kind": "probe", "prompt": "Map the login" }])));
    let id = f.assignment(0).id;
    let passed = json!({ "result": "found", "outcome": "passed", "references": [] });
    assert_eq!(error(&f.lane("red", &id, "group_task_complete", passed)), gap("Probe must publish claim/evidence shelf references."));
    assert_eq!(f.assignment(0).status, AssignmentStatus::Queued);

    let failed = json!({ "result": "nothing found", "outcome": "failed", "references": [] });
    ok(&f.lane("red", &id, "group_task_complete", failed));
    assert_eq!(f.assignment(0).status, AssignmentStatus::Submitted);
}

#[test]
fn second_complete_failure_is_the_last_and_later_calls_are_refused() {
    // coordinator.rs:33 COMPLETE_FAIL_LIMIT = 2; fail_complete and the prior-count refusal.
    let f = fx();
    ok(&f.delegate("r1", json!([{ "avatar": "red", "kind": "probe", "prompt": "Map the login" }])));
    let id = f.assignment(0).id;
    let passed = json!({ "result": "found", "outcome": "passed", "references": [] });
    let first = error(&f.lane("red", &id, "group_task_complete", passed.clone()));
    assert_eq!(first, gap("Probe must publish claim/evidence shelf references."));
    let second = error(&f.lane("red", &id, "group_task_complete", passed.clone()));
    assert_eq!(
        second,
        "Probe must publish claim/evidence shelf references. This was failure 2/2. Do not call group_task_complete again. Shelf publishes are still allowed — finish those, then end your turn."
    );
    assert_eq!(
        error(&f.lane("red", &id, "group_task_complete", passed)),
        "group_task_complete already failed 2 times for this assignment. Do not call it again. Shelf publishes (put_claim, put_evidence, put_verdict, put_finding, put_result, put_trajectory, put_report) are still allowed — finish those, then end your turn."
    );
}

#[test]
fn verification_submission_must_name_a_reviewed_probe() {
    // coordinator.rs task_complete: a verification with no reviews_id cannot be accepted.
    let f = fx();
    f.open_goal();
    f.seed(row("reviewer", AssignmentKind::Verification, AssignmentStatus::Running, None, None, "rev", &[]));
    let out = f.lane("reviewer", "rev", "group_task_complete", json!({ "result": "checked", "outcome": "passed", "references": [] }));
    assert_eq!(error(&out), gap("Verification must cover the reviewed result revisions and may include its verdicts and findings."));
    assert_eq!(f.assignment(1).status, AssignmentStatus::Running);
}

#[test]
fn report_submission_needs_reports_refs_a_verification_and_a_covering_snapshot() {
    // coordinator.rs task_complete: reports/ refs, then "must follow", then "must cover", in that order.
    let f = fx();
    f.open_goal();
    let markdown = format!("# CORS detail\n\n{}", "detail ".repeat(80));
    f.put("put_report", json!({ "key": "reports/x", "audience": "technical", "finding_key": "findings/x",
        "title": "CORS tech", "markdown": markdown, "expected_revision": 0 }));
    f.seed(row("reviewer", AssignmentKind::Verification, AssignmentStatus::Completed, Some(Outcome::Passed), None, "v", &[]));
    let report = |id: &str, reviews: Option<&str>, own: &[Reference]| {
        f.seed(row("reporter", AssignmentKind::Report, AssignmentStatus::Running, None, reviews, id, own));
    };
    report("rep", Some("v"), &[r("reports/x", 1)]);
    report("rep-unlinked", None, &[r("reports/x", 1)]);
    report("rep-short", Some("v"), &[r("reports/x", 2)]);
    report("rep-ok", Some("v"), &[r("reports/x", 1)]);
    let submit = |id: &str, refs: Value| f.lane("reporter", id, "group_task_complete", json!({ "result": "report", "outcome": "passed", "references": refs }));

    assert_eq!(
        error(&submit("rep", json!([]))),
        gap("Report must publish reports/ shelf references (technical per finding + manager executive).")
    );
    assert_eq!(error(&submit("rep-unlinked", refs(&[r("reports/x", 1)]))), gap("Report must follow the verification assignment it reviews."));
    assert_eq!(error(&submit("rep-short", refs(&[r("reports/x", 1)]))), gap("Report must cover the verified shelf revisions."));
    ok(&submit("rep-ok", refs(&[r("reports/x", 1)])));
    assert_eq!(f.assignments().iter().find(|a| a.id == "rep-ok").map(|a| a.status), Some(AssignmentStatus::Submitted));
}

#[test]
fn verification_is_pending_behind_a_queued_probe_and_refused_after_a_failed_one() {
    // coordinator.rs delegate: a non-additive batch waits while work runs; a failed probe is not reviewable.
    let f = fx();
    ok(&f.delegate("r1", json!([{ "avatar": "red", "kind": "probe", "prompt": "Map the login" }])));
    let waiting = f.delegate("v1", json!([{ "avatar": "reviewer", "kind": "verification", "prompt": "check" }]));
    assert_eq!(ok(&waiting)["pending"], true);
    let probe = f.assignment(0);
    f.settle(&probe.id, AssignmentStatus::Failed);
    assert_eq!(
        error(&f.delegate("v2", json!([{ "avatar": "reviewer", "kind": "verification", "prompt": "check" }]))),
        "Verification must follow completed independent probe"
    );
}

#[test]
fn verification_snapshot_needs_result_keys_not_only_an_asset_map() {
    // coordinator.rs delegate, verification arm: an empty snapshot and an asset-only snapshot are both refused.
    let probe_with = |refs: &[Reference]| {
        let f = fx();
        f.open_goal();
        f.seed(row("red", AssignmentKind::Probe, AssignmentStatus::Completed, Some(Outcome::Passed), None, "p1", refs));
        f.delegate("v", json!([{ "avatar": "reviewer", "kind": "verification", "prompt": "check" }]))
    };
    assert_eq!(error(&probe_with(&[])), "Verification requires published claim, evidence, or result references");
    assert_eq!(
        error(&probe_with(&[r("assets/map", 1)])),
        "Reviewer needs published claims, evidence, or results before verification; an asset map alone is not ready for review"
    );
}

#[test]
fn verification_must_cover_each_probed_revision_and_defaults_to_the_shelf() {
    // coordinator.rs delegate, verification arm: explicit refs must cover the probe; default refs come from the shelf.
    let f = fx();
    f.open_goal();
    f.publish_claim();
    f.seed(row("red", AssignmentKind::Probe, AssignmentStatus::Completed, Some(Outcome::Passed), None, "p1", &[r("claims/a", 2), r("evidence/e", 1)]));
    let mismatch = "Review must cover every published result key at its current revision";
    let before = f.assignments().len();

    let stale = f.delegate("v-stale", json!([{ "avatar": "reviewer", "kind": "verification", "prompt": "check",
        "references": refs(&[r("claims/a", 1), r("evidence/e", 1)]) }]));
    assert_eq!(error(&stale), mismatch);
    let partial = f.delegate("v-partial", json!([{ "avatar": "reviewer", "kind": "verification", "prompt": "check",
        "references": refs(&[r("claims/a", 2)]) }]));
    assert_eq!(error(&partial), mismatch);
    assert_eq!(f.assignments().len(), before, "refused verifications leave no row behind");

    ok(&f.delegate("v-ok", json!([{ "avatar": "reviewer", "kind": "verification", "prompt": "check" }])));
    let review = f.assignments().last().cloned().expect("review");
    let cited: Vec<(String, u64)> = review.references.iter().map(|x| (x.key.clone(), x.revision)).collect();
    assert_eq!(cited, [("claims/a".to_string(), 2), ("evidence/e".to_string(), 1)]);
}

#[test]
fn manager_report_needs_a_passed_verification_by_another_avatar() {
    // coordinator.rs delegate, report arm: the verification must be completed, passed, and not the reporter's own.
    let f = fx();
    f.open_goal();
    let report = |reviews: Option<&str>| {
        f.delegate("rep", json!([{ "avatar": "reporter", "kind": "report", "prompt": "write", "reviews_id": reviews }]))
    };
    let refused = "Manager report must follow a completed independent verification";
    assert_eq!(error(&report(None)), refused);
    f.seed(row("reviewer", AssignmentKind::Verification, AssignmentStatus::Completed, Some(Outcome::Failed), None, "v-failed", &[]));
    assert_eq!(error(&report(Some("v-failed"))), refused);
    f.seed(row("reporter", AssignmentKind::Verification, AssignmentStatus::Completed, Some(Outcome::Passed), None, "v-self", &[]));
    assert_eq!(error(&report(Some("v-self"))), refused, "the reporter cannot verify its own report");
    f.seed(row("reviewer", AssignmentKind::Verification, AssignmentStatus::Completed, Some(Outcome::Passed), None, "v-ok", &[]));
    ok(&report(Some("v-ok")));
    assert_eq!(f.assignments().last().map(|a| a.kind), Some(AssignmentKind::Report));
}

#[test]
fn finish_is_chief_only_and_needs_a_goal_and_a_report() {
    // coordinator.rs routing: require_chief, then report length, then the active goal.
    let f = fx();
    let lane = f.lane("red", "x", "group_finish", json!({ "report": "r" }));
    assert_eq!(error(&lane), "Only the coordinator may finish");
    assert_eq!(error(&f.chief("group_finish", json!({ "report": "" }))), "report must be 1..20000 chars");
    assert_eq!(error(&f.chief("group_finish", json!({ "report": "r" }))), "No active group goal");
}

#[test]
fn finish_closes_a_verified_goal_only_after_open_goals_are_met() {
    // coordinator.rs finish: open trajectory goals block, then the goal completes with its report.
    let f = fx();
    f.open_goal();
    f.publish_claim();
    f.seed(row("red", AssignmentKind::Probe, AssignmentStatus::Completed, Some(Outcome::Passed), None, "p1", &[r("claims/a", 2), r("evidence/e", 1)]));
    f.seed(row("reviewer", AssignmentKind::Verification, AssignmentStatus::Completed, Some(Outcome::Passed), Some("p1"), "v1", &[r("claims/a", 2), r("evidence/e", 1)]));
    let trajectory = |status: &str| {
        f.put("put_trajectory", json!({ "key": "trajectory/g1", "goal_key": "g1", "edges": [],
            "nodes": [{ "id": "goal-cors", "kind": "goal", "label": "CORS on login", "status": status }] }));
    };
    trajectory("open");
    assert_eq!(
        error(&f.chief("group_finish", json!({ "report": "too soon" }))),
        "Open trajectory goals remain: CORS on login. Dispatch another probe round, or mark each met, done, stopped, or budget exhausted. group_finish waits until every goal is exhausted."
    );
    trajectory("Met");
    ok(&f.chief("group_finish", json!({ "report": "All verified." })));
    assert_eq!(f.work_status(), WorkStatus::Completed);
    assert_eq!(f.work_report().as_deref(), Some("All verified."));
}

#[test]
fn finish_rechecks_the_verified_revisions_against_the_shelf() {
    // coordinator.rs finish: the newest revision a passed verification covered must still exist at finish time.
    let f = fx();
    f.open_goal();
    f.publish_claim();
    f.seed(row("red", AssignmentKind::Probe, AssignmentStatus::Completed, Some(Outcome::Passed), None, "p1", &[r("claims/a", 2), r("evidence/e", 1)]));
    f.seed(row("reviewer", AssignmentKind::Verification, AssignmentStatus::Completed, Some(Outcome::Passed), Some("p1"), "v1", &[r("claims/a", 9), r("evidence/e", 1)]));
    let err = error(&f.chief("group_finish", json!({ "report": "r" })));
    assert!(err.starts_with("Shared item changed or missing: claims/a"), "{err}");
    assert_eq!(f.work_status(), WorkStatus::Active);
}

impl Fx {
    fn work_status(&self) -> WorkStatus {
        self.co.store().with_tx(|c| Ok(store::latest_work(c)?.expect("a work item").status)).expect("status")
    }

    fn work_report(&self) -> Option<String> {
        self.co.store().with_tx(|c| Ok(store::latest_work(c)?.expect("a work item").report)).expect("report")
    }
}
