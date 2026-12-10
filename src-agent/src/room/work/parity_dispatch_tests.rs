//! Parity pins (M1): freeze today's security-room behaviour before it moves
//! behind PresetPolicy. Tests only.
//!
//! Pins `review_queue` and `report_dispatch` (dispatch.rs): who is handed work,
//! in what order, and when nothing happens. Runs the real store and shelf and
//! calls the two dispatch functions directly inside a transaction.

use std::sync::Arc;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::super::coordinator::{Caller, Coordinator};
use super::super::effects::{Audience, Effect};
use super::super::model::{Assignment, ReviewItem, ReviewStatus, Work};
use super::super::store::{self, WorkStore};
use super::{report_dispatch, review_queue};
use crate::room::oracle;
use crate::room::registry::{Registry, RegistryHandle};
use crate::room::shelf::Shelf;
use crate::room::types::{AssignmentKind, AssignmentStatus, Outcome, Reference};

struct Fx {
    co: Coordinator,
    shelf: Arc<Shelf>,
    registry: Arc<Registry>,
}

fn fx() -> Fx {
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let handle = Arc::new(RegistryHandle::embedded().expect("registry"));
    let registry = handle.current();
    let co = Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), handle);
    Fx { co, shelf, registry }
}

fn r(key: &str, revision: u64) -> Reference {
    Reference { key: key.into(), revision }
}

/// The same digest `dispatch::hash` takes over the batch's item ids.
fn hash_of(ids: &[&str]) -> String {
    format!("{:x}", Sha256::digest(serde_json::to_string(ids).expect("json").as_bytes()))
}

#[allow(clippy::too_many_arguments)]
fn asg(work_id: &str, id: &str, avatar: &str, kind: AssignmentKind, status: AssignmentStatus, outcome: Option<Outcome>, reviews: Option<&str>, refs: Vec<Reference>) -> Assignment {
    Assignment {
        id: id.into(), work_id: work_id.into(), dispatch_key: format!("fixture:{id}"), avatar: avatar.into(), kind,
        prompt: "p".into(), reviews_id: reviews.map(str::to_string), status, result: None, outcome, references: refs,
    }
}

impl Fx {
    fn put(&self, tool: &str, args: Value) {
        self.shelf.call(tool, &args).unwrap_or_else(|e| panic!("{tool}: {}", e.0));
    }

    fn work(&self) -> Work {
        self.co.store().with_tx(|c| Ok(store::latest_work(c)?.expect("a work item"))).expect("work")
    }

    fn assignments(&self) -> Vec<Assignment> {
        self.work().assignments
    }

    fn items(&self) -> Vec<ReviewItem> {
        let id = self.work().id;
        self.co.store().with_tx(|c| store::review_items(c, &id)).expect("items")
    }

    /// A Red probe on goal "Scan", still queued (pending) until a test settles it.
    fn probe(&self) -> Assignment {
        let out = self.co.call(
            &Caller::Chief,
            "group_delegate",
            &json!({ "goal_key": "g1", "goal": "Scan", "dispatch_key": "r1",
                    "assignments": [{ "avatar": "red", "kind": "probe", "prompt": "Map the login" }] }),
        );
        assert!(out.value.get("error").is_none(), "{}", out.value);
        self.assignments()[0].clone()
    }

    fn settle(&self, id: &str, status: AssignmentStatus) {
        self.co.store().with_tx(|c| store::set_assignment_status(c, id, status)).expect("settle");
    }

    fn insert(&self, a: &Assignment) {
        self.co.store().with_tx(|c| store::insert_assignment(c, a)).expect("insert assignment");
    }

    fn add_item(&self, source: &str, claim: &str, revision: u64, refs: Vec<Reference>, status: ReviewStatus) {
        let item = ReviewItem {
            id: format!("item:{claim}@{revision}"), work_id: self.work().id, source_assignment_id: source.into(),
            claim_key: claim.into(), claim_revision: revision, snapshot_hash: "h".into(), references: refs, status,
            review_assignment_id: None, verdict_key: None, feedback_sent: false,
        };
        self.co.store().with_tx(|c| store::insert_item(c, &item)).expect("insert item");
    }

    fn review_pass(&self, idle: impl Fn(&str) -> bool) -> Vec<Effect> {
        self.co
            .store()
            .with_tx(|c| {
                let work = store::latest_work(c)?.expect("a work item");
                review_queue(c, &self.shelf, &self.registry, &work, &idle)
            })
            .expect("review_queue")
    }

    fn report_pass(&self, idle: impl Fn(&str) -> bool) -> Vec<Effect> {
        self.co
            .store()
            .with_tx(|c| {
                let work = store::latest_work(c)?.expect("a work item");
                report_dispatch(c, &self.shelf, &self.registry, &work, &idle)
            })
            .expect("report_dispatch")
    }
}

/// A claim with evidence, a confirmed verdict and a finding `findings/<name>`.
fn confirm(f: &Fx, name: &str) {
    let claim = format!("claims/{name}");
    f.put("put_claim", json!({ "key": claim, "vulnclass": "cors", "name": "CORS", "severity": "high",
        "summary": "s", "host": "h", "poc": "curl", "expected_revision": 0 }));
    f.put("put_evidence", json!({ "key": format!("evidence/{name}"), "claim_key": claim, "evidence_kind": "http",
        "body": "b", "expected_revision": 0 }));
    f.put("put_verdict", json!({ "key": format!("verdicts/{name}"), "claim_key": claim, "claim_revision": 2,
        "verdict": "confirmed", "note": "ok", "expected_revision": 0 }));
    f.put("put_finding", json!({ "key": format!("findings/{name}"), "claim_key": claim,
        "verdict_key": format!("verdicts/{name}"), "vulnclass": "cors", "name": "CORS", "severity": "high",
        "summary": "s", "host": "h", "expected_revision": 0 }));
}

/// A completed verification of the probe, inserted as the lane would leave it.
fn passed_review(f: &Fx, probe: &Assignment, id: &str, outcome: Outcome) -> Assignment {
    let a = asg(&probe.work_id, id, "reviewer", AssignmentKind::Verification, AssignmentStatus::Completed,
        Some(outcome), Some(&probe.id), vec![r("claims/a", 2)]);
    f.insert(&a);
    a
}

/// Two findings, each confirmed by a passed verification, with the given reports already done.
fn two_reviews(reported: &[&str]) -> Fx {
    let f = fx();
    let p = f.probe();
    confirm(&f, "b");
    confirm(&f, "a");
    passed_review(&f, &p, "v1", Outcome::Passed);
    passed_review(&f, &p, "v2", Outcome::Passed);
    for (i, v) in reported.iter().enumerate() {
        let done = asg(&p.work_id, &format!("done{i}"), "reporter", AssignmentKind::Report, AssignmentStatus::Completed,
            Some(Outcome::Passed), Some(v), vec![]);
        f.insert(&done);
    }
    f
}

// ---- review_queue ----

#[test]
fn review_queue_sends_the_batch_to_the_reviewer_only_when_it_is_idle() {
    // dispatch.rs:168-172 and 214-240: one Verification to the idle reviewer, Visible then StartLane, refs sorted
    let f = fx();
    let probe = f.probe();
    f.add_item(&probe.id, "claims/a", 2, vec![r("claims/a", 2), r("evidence/e", 1)], ReviewStatus::Queued);

    assert!(f.review_pass(|avatar| avatar != "reviewer").is_empty(), "no idle reviewer, nothing is sent");
    assert_eq!(f.assignments().len(), 1);
    assert_eq!(f.items()[0].status, ReviewStatus::Queued);

    let effects = f.review_pass(|_| true);
    let work = f.work();
    let review = f.assignments()[1].clone();
    assert_eq!(effects.len(), 2, "{effects:?}");
    assert!(matches!(&effects[0], Effect::Visible { author, audience: Audience::Team, nonce, .. }
        if author == "chief" && *nonce == format!("group-dispatch:{}:{}:reviewer", work.id, review.dispatch_key)));
    assert!(matches!(&effects[1], Effect::StartLane { assignment, goal }
        if assignment.id == review.id && *goal == work.prompt));
    assert_eq!((review.avatar.as_str(), review.kind, review.status), ("reviewer", AssignmentKind::Verification, AssignmentStatus::Queued));
    assert_eq!(review.reviews_id.as_deref(), Some(probe.id.as_str()), "the review points at the batch's first source");
    assert_eq!(review.dispatch_key, format!("review-queue:{}", hash_of(&["item:claims/a@2"])));
    assert_eq!(review.references, [r("claims/a", 2), r("evidence/e", 1)]);
    let item = &f.items()[0];
    assert_eq!((item.status, item.review_assignment_id.as_deref()), (ReviewStatus::Assigned, Some(review.id.as_str())));
}

#[test]
fn a_reviewer_with_pending_work_is_not_picked_and_finished_investigations_are_superseded_on_dispatch() {
    // dispatch.rs:31-39 idle_avatar skips a pending avatar; dispatch.rs:197-203 supersedes its finished Investigations
    let f = fx();
    let probe = f.probe();
    let work_id = f.work().id;
    f.add_item(&probe.id, "claims/a", 2, vec![r("claims/a", 2)], ReviewStatus::Queued);
    f.insert(&asg(&work_id, "inv-done", "reviewer", AssignmentKind::Investigation, AssignmentStatus::Completed, Some(Outcome::Passed), None, vec![]));
    f.insert(&asg(&work_id, "inv-bad", "reviewer", AssignmentKind::Investigation, AssignmentStatus::Failed, Some(Outcome::Failed), None, vec![]));
    f.insert(&asg(&work_id, "inv-run", "reviewer", AssignmentKind::Investigation, AssignmentStatus::Running, None, None, vec![]));

    assert!(f.review_pass(|_| true).is_empty(), "a running task on the reviewer blocks the pick");
    assert_eq!(f.items()[0].status, ReviewStatus::Queued);

    f.settle("inv-run", AssignmentStatus::Completed);
    let effects = f.review_pass(|_| true);
    assert_eq!(effects.len(), 2, "{effects:?}");
    let status = |id: &str| f.assignments().iter().find(|a| a.id == id).expect("row").status;
    assert_eq!(status("inv-done"), AssignmentStatus::Superseded);
    assert_eq!(status("inv-bad"), AssignmentStatus::Superseded);
    assert_eq!(status("inv-run"), AssignmentStatus::Superseded);
}

#[test]
fn a_claim_whose_proof_check_is_pending_waits_while_the_rest_of_the_batch_goes_ahead() {
    // dispatch.rs:176-181: a pending proof check holds its claim back; the batch stays in queue order and refs sort by key
    let f = fx();
    let probe = f.probe();
    f.add_item(&probe.id, "claims/b", 1, vec![r("claims/b", 1), r("evidence/b", 1)], ReviewStatus::Queued);
    f.add_item(&probe.id, "claims/a", 2, vec![r("claims/a", 2), r("evidence/a", 1)], ReviewStatus::Queued);

    oracle::mark_pending(&f.shelf, "claims/a", 2);
    oracle::mark_pending(&f.shelf, "claims/b", 1);
    assert!(f.review_pass(|_| true).is_empty(), "every claim is waiting on its check, so nothing goes out");
    assert_eq!(f.assignments().len(), 1);

    // claims/a's check answers; claims/b is still pending, so only claims/a is reviewed.
    oracle::save(&f.shelf, "claims/a", 2, &oracle::Report { verdict: oracle::Verdict::Unproven, lines: vec![] });
    let effects = f.review_pass(|_| true);
    assert_eq!(effects.len(), 2, "{effects:?}");
    let review = f.assignments()[1].clone();
    assert_eq!(review.references, [r("claims/a", 2), r("evidence/a", 1)]);
    assert!(review.prompt.contains("\"code_check\":\"unproven\""), "{}", review.prompt);
    let status = |key: &str| f.items().into_iter().find(|i| i.claim_key == key).expect("item").status;
    assert_eq!((status("claims/a"), status("claims/b")), (ReviewStatus::Assigned, ReviewStatus::Queued));
}

#[test]
fn a_batch_closes_before_thirty_two_references_and_a_repeated_key_keeps_the_later_revision() {
    // dispatch.rs:14-15 and 186-200: a batch stops before it would pass 32 refs; a repeated key replaces the earlier revision
    let refs = |prefix: &str, n: usize, rev: u64| (0..n).map(|i| r(&format!("evidence/{prefix}{i:02}"), rev)).collect::<Vec<_>>();

    // 20 + 13 new references is 33, one too many, so the second item waits.
    let f = fx();
    let probe = f.probe();
    f.add_item(&probe.id, "claims/a", 1, refs("a", 20, 1), ReviewStatus::Queued);
    f.add_item(&probe.id, "claims/b", 1, refs("b", 13, 1), ReviewStatus::Queued);
    f.review_pass(|_| true);
    let items = f.items();
    assert_eq!((items[0].status, items[1].status), (ReviewStatus::Assigned, ReviewStatus::Queued));
    assert_eq!(f.assignments()[1].references.len(), 20);

    // 20 + 12 new = 32 fits exactly, and the shared evidence/a00 takes the later revision 5.
    let g = fx();
    let probe = g.probe();
    g.add_item(&probe.id, "claims/a", 1, refs("a", 20, 1), ReviewStatus::Queued);
    let mut second = refs("b", 12, 1);
    second.insert(0, r("evidence/a00", 5));
    g.add_item(&probe.id, "claims/b", 1, second, ReviewStatus::Queued);
    g.review_pass(|_| true);
    let review = g.assignments()[1].clone();
    assert_eq!(review.references.len(), 32);
    assert!(review.references.contains(&r("evidence/a00", 5)) && !review.references.contains(&r("evidence/a00", 1)));
    assert!(g.items().iter().all(|i| i.status == ReviewStatus::Assigned));
}

#[test]
fn returned_feedback_goes_out_before_the_next_review_and_steers_a_busy_red() {
    // dispatch.rs:103-132 (step 3) runs before the reviewer pick (step 4); a busy source is steered, not restarted
    let f = fx();
    let probe = f.probe();
    f.add_item(&probe.id, "claims/r", 1, vec![r("claims/r", 1)], ReviewStatus::Returned);
    f.add_item(&probe.id, "claims/q", 1, vec![r("claims/q", 1), r("evidence/q", 1)], ReviewStatus::Queued);

    let effects = f.review_pass(|_| true);
    assert_eq!(effects.len(), 3, "{effects:?}");
    match &effects[0] {
        Effect::Steer { avatar, text } => {
            assert_eq!(avatar, "red");
            assert!(text.contains("claims/r") && text.contains("More evidence is required"), "{text}");
        }
        other => panic!("expected the steer first, got {other:?}"),
    }
    assert!(matches!(&effects[1], Effect::Visible { .. }));
    assert!(matches!(&effects[2], Effect::StartLane { assignment, .. } if assignment.avatar == "reviewer"));
    let items = f.items();
    assert_eq!((items[0].status, items[0].feedback_sent), (ReviewStatus::Returned, true));
    assert_eq!(items[1].status, ReviewStatus::Assigned);
    assert_eq!(f.assignments().len(), 2, "the probe and the review only: the steer creates no assignment");
}

#[test]
fn returned_feedback_waits_for_an_unsettled_lane_and_an_orphaned_item_is_skipped() {
    // dispatch.rs:112-131: an idle-but-unproven source waits; an item whose source row is gone is skipped with no feedback
    let f = fx();
    let probe = f.probe();
    f.settle(&probe.id, AssignmentStatus::Completed);
    f.add_item(&probe.id, "claims/r", 1, vec![], ReviewStatus::Returned);
    f.add_item("gone", "claims/o", 1, vec![], ReviewStatus::Returned);

    let held = f.review_pass(|avatar| avatar != "red");
    assert!(held.is_empty(), "{held:?}");
    assert_eq!(f.assignments().len(), 1, "no restart while the lane is unsettled");
    assert!(f.items().iter().all(|i| !i.feedback_sent));

    let sent = f.review_pass(|_| true);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(matches!(&sent[1], Effect::StartLane { assignment, goal }
        if assignment.avatar == "red" && assignment.kind == AssignmentKind::Probe && *goal == "Scan"));
    let restart = f.assignments()[1].clone();
    assert!(restart.dispatch_key.starts_with("review-return:") && restart.prompt.contains("Original goal: Scan"), "{}", restart.prompt);
    let items = f.items();
    assert!(items[0].feedback_sent, "the real source was answered");
    assert!(!items[1].feedback_sent, "the orphan never is");
    // NOTE: the orphan stays Returned with feedback_sent=false forever; nothing retires it.
}

// ---- report_dispatch ----

#[test]
fn the_report_needs_a_passed_verification_a_finding_and_an_idle_reporter() {
    // dispatch.rs:246-262: no passed verification, a failed one, a pending report, an idle-less reporter or no findings all mean nothing
    let none = fx();
    none.probe();
    confirm(&none, "a");
    assert!(none.report_pass(|_| true).is_empty(), "no verification yet");

    let failed = fx();
    let p = failed.probe();
    confirm(&failed, "a");
    passed_review(&failed, &p, "rv", Outcome::Failed);
    assert!(failed.report_pass(|_| true).is_empty(), "a failed verification hands nothing over");

    let busy = fx();
    let p = busy.probe();
    confirm(&busy, "a");
    passed_review(&busy, &p, "rv", Outcome::Passed);
    assert!(busy.report_pass(|avatar| avatar != "reporter").is_empty(), "the reporter is not idle");

    let pending = fx();
    let p = pending.probe();
    confirm(&pending, "a");
    passed_review(&pending, &p, "rv", Outcome::Passed);
    pending.insert(&asg(&p.work_id, "rep", "reporter", AssignmentKind::Report, AssignmentStatus::Running, None, Some("rv"), vec![]));
    assert!(pending.report_pass(|_| true).is_empty(), "one report at a time");

    let empty = fx();
    let p = empty.probe();
    passed_review(&empty, &p, "rv", Outcome::Passed);
    assert!(empty.report_pass(|_| true).is_empty(), "no findings on the shelf");

    let ready = fx();
    let p = ready.probe();
    confirm(&ready, "a");
    passed_review(&ready, &p, "rv", Outcome::Passed);
    let effects = ready.report_pass(|_| true);
    assert_eq!(effects.len(), 2, "{effects:?}");
    assert!(matches!(&effects[1], Effect::StartLane { assignment, .. }
        if assignment.avatar == "reporter" && assignment.kind == AssignmentKind::Report));
}

#[test]
fn the_report_hands_over_the_newest_unreported_passed_verification_then_falls_back_to_the_last() {
    // dispatch.rs:263-287: reviews_id is the newest passed verification without a passed report; once all are reported it is the last one
    let f = two_reviews(&[]);
    assert!(f.report_pass(|_| true).len() == 2);
    let report = f.assignments().last().cloned().expect("report");
    assert_eq!((report.kind, report.avatar.as_str()), (AssignmentKind::Report, "reporter"));
    assert_eq!(report.reviews_id.as_deref(), Some("v2"));
    assert_eq!(report.references.iter().map(|x| x.key.as_str()).collect::<Vec<_>>(), ["claims/a", "findings/a", "findings/b"]);
    assert!(report.prompt.contains("Findings to cover: findings/a, findings/b"), "{}", report.prompt);

    let g = two_reviews(&["v2"]);
    g.report_pass(|_| true);
    assert_eq!(g.assignments().last().and_then(|a| a.reviews_id.clone()).as_deref(), Some("v1"));

    let h = two_reviews(&["v2", "v1"]);
    h.report_pass(|_| true);
    assert_eq!(h.assignments().last().and_then(|a| a.reviews_id.clone()).as_deref(), Some("v2"));
}
