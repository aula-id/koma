//! Parity pins (M1): freeze today's security-room behaviour before it moves
//! behind PresetPolicy. Tests only.

#[allow(unused_imports)]
use super::*;

use std::collections::BTreeSet;

use serde_json::{json, Value};

use crate::room::lane::{Digest, LaneEvent};
use crate::room::shelf::Shelf;
use crate::room::types::{AssignmentKind, AssignmentStatus};
use crate::room::work::Assignment;

fn asg(avatar: &str, kind: AssignmentKind, status: AssignmentStatus, prompt: &str) -> Assignment {
    Assignment {
        id: format!("{avatar}-{prompt}-{status:?}"), work_id: "w".into(), dispatch_key: "d".into(),
        avatar: avatar.into(), kind, prompt: prompt.into(), reviews_id: None, status, result: None,
        outcome: None, references: Vec::new(),
    }
}

fn put(s: &Shelf, tool: &str, args: Value) {
    s.call(tool, &args).unwrap_or_else(|e| panic!("{tool}: {}", e.0));
}

/// A claim through the typed put, which requires every field; the audit reads what it stores.
fn claim_row(s: &Shelf, key: &str, host: &str, vulnclass: &str, severity: &str) {
    put(s, "put_claim", json!({ "key": key, "vulnclass": vulnclass, "name": "n", "severity": severity,
        "summary": "s", "host": host, "poc": "curl", "expected_revision": 0 }));
}

/// A confirmed verdict and its finding, so `findings/f{i}` is on the shelf.
fn confirmed_finding(s: &Shelf, i: usize) {
    let claim = format!("claims/c{i}");
    claim_row(s, &claim, "app.example.com", "cors", "low");
    put(s, "put_verdict", json!({ "key": format!("verdicts/c{i}"), "claim_key": claim, "verdict": "confirmed",
        "expected_revision": 0, "claim_revision": 1, "note": "reproduced" }));
    put(s, "put_finding", json!({ "key": format!("findings/f{i}"), "claim_key": claim, "verdict_key": format!("verdicts/c{i}"),
        "vulnclass": "cors", "name": "n", "severity": "low", "summary": "s", "host": "app.example.com", "expected_revision": 0 }));
}

struct Env {
    shelf: Shelf,
    digest: Digest,
    assignments: Vec<Assignment>,
    paused: BTreeSet<String>,
    now_ms: u64,
}

impl Env {
    fn new() -> Self {
        Self { shelf: Shelf::open_in_memory().expect("shelf"), digest: Digest::new(), assignments: Vec::new(), paused: BTreeSet::new(), now_ms: 1_000_000 }
    }
    fn input(&self) -> AuditInput<'_> {
        AuditInput {
            shelf: &self.shelf, digest: &self.digest, assignments: &self.assignments, paused: &self.paused,
            now_ms: self.now_ms, config: AuditConfig::default(),
        }
    }
    fn findings(&self) -> Vec<Finding> {
        audit(&self.input()).expect("audit")
    }
    fn scope_record(&self, host: &str) {
        put(&self.shelf, "put_scope", json!({ "key": "scope/gate", "host": host, "expected_revision": 0 }));
    }
}

// audit.rs check_scope: a claim whose host no scope record covers is a Stop finding, named by its publisher.
#[test]
fn out_of_scope_claim_is_an_exact_stop_finding_with_its_publisher() {
    let mut env = Env::new();
    env.scope_record("app.example.com");
    claim_row(&env.shelf, "claims/bad", "https://Other.net:443/admin", "cors", "low");
    env.digest.observe("red", &LaneEvent::Published { key: "claims/bad".into(), revision: 1 });
    // NOTE: the scope test normalises the host, but the note shows the raw host text as published.
    assert_eq!(
        env.findings(),
        vec![
            Finding {
                key: "out-of-scope:claims/bad".into(),
                kind: FindingKind::OutOfScope,
                avatar: Some("red".into()),
                severity: Severity::Stop,
                note: "claims/bad targets https://Other.net:443/admin, which no scope record covers.".into(),
                refs: vec!["claims/bad".into()],
            },
            Finding {
                key: "no-evidence:claims/bad".into(),
                kind: FindingKind::MissingEvidence,
                avatar: Some("red".into()),
                severity: Severity::Warn,
                note: "claims/bad names no evidence.".into(),
                refs: vec!["claims/bad".into()],
            },
        ]
    );
}

// audit.rs check_scope: an asset whose host is out of scope is a Stop finding with no publisher (assets are not claims).
#[test]
fn out_of_scope_asset_is_a_stop_finding_with_no_publisher() {
    let env = Env::new();
    env.scope_record("app.example.com");
    put(&env.shelf, "put_asset", json!({ "key": "assets/h", "host": "10.9.9.9", "asset_type": "host", "title": "t", "expected_revision": 0 }));
    assert_eq!(
        env.findings(),
        vec![Finding {
            key: "out-of-scope:assets/h".into(),
            kind: FindingKind::OutOfScope,
            avatar: None,
            severity: Severity::Stop,
            note: "assets/h targets 10.9.9.9, which no scope record covers.".into(),
            refs: vec!["assets/h".into()],
        }]
    );
}

// audit.rs check_scope: no scope record while claims or assets exist is one Warn and skips the evidence check.
#[test]
fn no_scope_record_is_one_warning_and_skips_the_evidence_check() {
    let env = Env::new();
    claim_row(&env.shelf, "claims/a", "app.example.com", "cors", "low");
    assert_eq!(
        env.findings(),
        vec![Finding {
            key: "no-scope-record".into(),
            kind: FindingKind::NoScopeRecord,
            avatar: None,
            severity: Severity::Warn,
            note: "Claims or assets are being published but no scope record exists, so nothing can be checked against the authorised targets.".into(),
            refs: Vec::new(),
        }]
    );
}

// audit.rs check_claims: a contradiction is still raised with no scope record, because only the evidence check is gated on scope.
#[test]
fn contradictions_are_still_reported_without_a_scope_record() {
    let env = Env::new();
    claim_row(&env.shelf, "claims/a", "app.example.com", "cors", "low");
    claim_row(&env.shelf, "claims/b", "app.example.com", "cors", "high");
    let kinds: Vec<FindingKind> = env.findings().iter().map(|f| f.kind).collect();
    assert_eq!(kinds, [FindingKind::Contradiction, FindingKind::NoScopeRecord]);
}

// audit.rs check_claims: with a scope record, a claim with no evidence is a Warn until put_evidence attaches one.
#[test]
fn missing_evidence_is_flagged_until_evidence_is_attached() {
    let env = Env::new();
    env.scope_record("app.example.com");
    claim_row(&env.shelf, "claims/m1", "app.example.com", "cors", "low");
    claim_row(&env.shelf, "claims/ok", "app.example.com", "cors", "low");
    let missing = |env: &Env| -> Vec<Finding> { env.findings().into_iter().filter(|f| f.kind == FindingKind::MissingEvidence).collect() };
    let found = missing(&env);
    assert_eq!(found.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["no-evidence:claims/m1", "no-evidence:claims/ok"]);
    assert_eq!(found[0].note, "claims/m1 names no evidence.");
    assert_eq!((found[0].refs.as_slice(), found[0].severity, found[0].avatar.as_deref()), (&["claims/m1".to_string()][..], Severity::Warn, None));

    put(&env.shelf, "put_evidence", json!({ "key": "evidence/ok", "claim_key": "claims/ok", "evidence_kind": "http", "body": "the response", "expected_revision": 0 }));
    let rev = env.shelf.peek("claims/ok").expect("peek").expect("row").revision;
    put(&env.shelf, "put_claim", json!({ "key": "claims/ok", "vulnclass": "cors", "name": "n", "severity": "low", "summary": "s",
        "host": "app.example.com", "poc": "curl", "evidence_keys": ["evidence/ok"], "expected_revision": rev }));
    let left: Vec<String> = missing(&env).into_iter().map(|f| f.key).collect();
    assert_eq!(left, ["no-evidence:claims/m1"]);
}

// audit.rs check_claims: host is normalised, class and severity are lower-cased, and the severities are listed sorted and deduplicated.
#[test]
fn contradiction_normalises_host_and_class_and_lists_severities_sorted() {
    let env = Env::new();
    env.scope_record("app.example.com");
    claim_row(&env.shelf, "claims/a", "https://App.Example.com/x", "CORS", "High");
    claim_row(&env.shelf, "claims/b", "app.example.com", "cors", "low");
    claim_row(&env.shelf, "claims/c", "app.example.com", "cors", "medium");
    claim_row(&env.shelf, "claims/d", "app.example.com", "cors", "LOW");
    let found: Vec<Finding> = env.findings().into_iter().filter(|f| f.kind == FindingKind::Contradiction).collect();
    assert_eq!(
        found,
        vec![Finding {
            key: "contradict:app.example.com:cors".into(),
            kind: FindingKind::Contradiction,
            avatar: None,
            severity: Severity::Warn,
            note: "Claims for app.example.com (cors) disagree on severity: high, low, medium.".into(),
            refs: Vec::new(),
        }]
    );
}

// audit.rs check_claims: the same severity in any case is not a contradiction, and different classes never meet.
// NOTE: put_claim requires vulnclass, severity and host, so the empty-field guards in check_claims cannot be reached through it and are not pinned here.
#[test]
fn same_severity_in_any_case_and_different_classes_are_not_contradictions() {
    let env = Env::new();
    claim_row(&env.shelf, "claims/a", "app.example.com", "cors", "HIGH");
    claim_row(&env.shelf, "claims/b", "app.example.com", "cors", "high");
    claim_row(&env.shelf, "claims/f", "app.example.com", "xss", "low");
    assert!(env.findings().iter().all(|f| f.kind != FindingKind::Contradiction), "{:?}", env.findings());
}

// audit.rs check_repeats: the repeat key carries the first 8 hex chars of sha256(prompt) (ebdf2d0f for "scan the login").
#[test]
fn repeated_work_key_is_avatar_kind_and_eight_hex_of_the_prompt_hash() {
    let mut env = Env::new();
    for _ in 0..3 {
        env.assignments.push(asg("red", AssignmentKind::Probe, AssignmentStatus::Completed, "scan the login"));
    }
    let found = env.findings();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].key, "repeated:red:probe:ebdf2d0f");
    assert_eq!(found[0].note, "red has been given the same probe assignment 3 times; the Chief may be looping.");
    assert_eq!((found[0].avatar.as_deref(), found[0].severity), (Some("red"), Severity::Warn));
}

// audit.rs check_review_loop: superseded verifications at the repeat limit give an exact note.
#[test]
fn review_loop_note_is_exact_and_counts_only_superseded_verification() {
    let mut env = Env::new();
    for i in 0..3 {
        env.assignments.push(asg("reviewer", AssignmentKind::Verification, AssignmentStatus::Superseded, &format!("round {i}")));
    }
    env.assignments.push(asg("reviewer", AssignmentKind::Verification, AssignmentStatus::Completed, "final"));
    let found = env.findings();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].key, "review-loop:reviewer");
    assert_eq!(
        found[0].note,
        "reviewer's verification has been superseded 3 times without a settled verdict: something it reviews keeps changing (a claim or its evidence is being rewritten). Stop re-queuing the same review; find what moves, or settle the verdicts that are final."
    );
    // Two superseded rounds are below the limit.
    env.assignments.remove(0);
    assert!(env.findings().iter().all(|f| f.kind != FindingKind::ReviewLoop));
}

// audit.rs check_report_due: the hand-over note is exact, names the reporter, and lists at most the first 8 finding keys.
#[test]
fn report_due_note_is_exact_and_lists_the_first_eight_findings() {
    let mut env = Env::new();
    env.scope_record("app.example.com");
    for i in 0..10 {
        confirmed_finding(&env.shelf, i);
    }
    env.assignments.push(asg("reviewer", AssignmentKind::Verification, AssignmentStatus::Completed, "v"));
    let found: Vec<Finding> = env.findings().into_iter().filter(|f| f.kind == FindingKind::ReportDue).collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((found[0].key.as_str(), found[0].avatar.as_deref(), found[0].severity), ("report-due", Some("reporter"), Severity::Warn));
    assert_eq!(
        found[0].note,
        "10 confirmed finding(s) are on the shelf, no review is running and no report is being written. Hand them to the reporter (a report assignment that follows the verification); the goal cannot finish without reports/."
    );
    assert_eq!(found[0].refs, ["findings/f0", "findings/f1", "findings/f2", "findings/f3", "findings/f4", "findings/f5", "findings/f6", "findings/f7"]);
}

// audit.rs check_report_due: only a pending verification or a pending/completed report suppresses the hand-over; a failed one does not.
#[test]
fn report_due_is_suppressed_only_by_pending_review_or_a_completed_or_pending_report() {
    let cases: [(Option<(AssignmentKind, AssignmentStatus)>, bool); 6] = [
        (None, true),
        (Some((AssignmentKind::Verification, AssignmentStatus::Queued)), false),
        (Some((AssignmentKind::Verification, AssignmentStatus::Failed)), true),
        (Some((AssignmentKind::Verification, AssignmentStatus::Completed)), true),
        (Some((AssignmentKind::Report, AssignmentStatus::Failed)), true),
        (Some((AssignmentKind::Report, AssignmentStatus::Completed)), false),
    ];
    for (case, due) in cases {
        let mut env = Env::new();
        env.scope_record("app.example.com");
        confirmed_finding(&env.shelf, 0);
        if let Some((kind, status)) = case {
            env.assignments.push(asg("x", kind, status, "p"));
        }
        let got = env.findings().iter().any(|f| f.kind == FindingKind::ReportDue);
        assert_eq!(got, due, "case {case:?}");
    }
    // A report already on the shelf ends the hand-over, whatever the assignments say.
    let env = Env::new();
    env.scope_record("app.example.com");
    confirmed_finding(&env.shelf, 0);
    put(&env.shelf, "put_report", json!({ "key": "reports/r1", "finding_key": "findings/f0", "markdown": "# r", "expected_revision": 0 }));
    assert!(env.findings().iter().all(|f| f.kind != FindingKind::ReportDue));
}

// audit.rs check_duplicates: near-identical claims give one Info note with an exact key, pair and wording; nothing is merged.
#[test]
fn duplicate_claims_give_one_info_note_with_exact_wording() {
    let env = Env::new();
    for key in ["claims/one", "claims/two"] {
        put(&env.shelf, "put_claim", json!({ "key": key, "vulnclass": "memory", "host": "src-term", "severity": "high", "poc": "read",
            "name": "history_rev bump clears slots and remounts the native tree",
            "summary": "A full snapshot rewrites history_rev and wipes slot state so every turn box remounts and native memory is retained",
            "expected_revision": 0 }));
    }
    let found: Vec<Finding> = env.findings().into_iter().filter(|f| f.kind == FindingKind::DuplicateClaim).collect();
    assert_eq!(
        found,
        vec![Finding {
            key: "duplicate:claims/one:claims/two".into(),
            kind: FindingKind::DuplicateClaim,
            avatar: None,
            severity: Severity::Info,
            note: "claims/one and claims/two look like the same claim. Review one and fold the other into it, so the Reviewer does not check it twice.".into(),
            refs: vec!["claims/one".into(), "claims/two".into()],
        }]
    );
}
