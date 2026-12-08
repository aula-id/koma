//! The clerk's deterministic checks.
//!
//! Anything a program can establish, the program establishes: a hallucinating
//! model must not be the thing that says a host is out of scope. These checks
//! run on every clerk tick, cost nothing, and hand their findings to the
//! clerk's model pass, which judges them, adds what only judgement can see, and
//! decides what is worth raising with the Chief.
//!
//! Unusual tool use is left to the model pass. A claim with no evidence, and
//! two claims for the same host and class that disagree on severity, are
//! checked here. The shelf already refuses a citation of a key that is not
//! there.

use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest as _, Sha256};

use crate::room::lane::{Digest, Phase};
use crate::room::shelf::Shelf;
use crate::room::types::{AssignmentKind, AssignmentStatus};
use crate::room::work::Assignment;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Info,
    Warn,
    /// The Chief should halt the lane.
    Stop,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warn => "warn",
            Severity::Stop => "stop",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "info" => Some(Severity::Info),
            "warn" => Some(Severity::Warn),
            "stop" => Some(Severity::Stop),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindingKind {
    OutOfScope,
    NoScopeRecord,
    Stalled,
    Unpublished,
    RepeatedWork,
    /// A claim names no evidence.
    MissingEvidence,
    /// Two claims for the same host and class disagree on severity.
    Contradiction,
    /// Verification keeps being superseded and never lands a verdict.
    ReviewLoop,
    /// Findings are confirmed and nobody is writing the report.
    ReportDue,
    /// Two claims say the same thing.
    DuplicateClaim,
}

/// One thing the audit noticed.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    /// Identifies the problem, so it is reported once until it clears.
    pub key: String,
    pub kind: FindingKind,
    /// The lane involved, when one can be named.
    pub avatar: Option<String>,
    pub severity: Severity,
    pub note: String,
    /// Shelf keys that show it.
    pub refs: Vec<String>,
}

/// Limits for the time- and count-based checks.
#[derive(Debug, Clone, Copy)]
pub struct AuditConfig {
    /// A running lane silent for this long is stalled.
    pub stall_ms: u64,
    /// A lane this many steps in with nothing published is not sharing its work.
    pub unpublished_steps: usize,
    /// The same task given this many times is a loop.
    pub repeat_limit: usize,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self { stall_ms: 5 * 60 * 1000, unpublished_steps: 6, repeat_limit: 3 }
    }
}

/// What the audit looks at.
pub struct AuditInput<'a> {
    pub shelf: &'a Shelf,
    pub digest: &'a Digest,
    /// The active work's assignments.
    pub assignments: &'a [Assignment],
    /// Lanes the user paused; a paused lane is quiet on purpose.
    pub paused: &'a BTreeSet<String>,
    pub now_ms: u64,
    pub config: AuditConfig,
}

fn short_hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes())).chars().take(8).collect()
}

/// Run every deterministic check of the security room. The result is ordered,
/// most severe first. The checks themselves live in the security policy.
pub fn audit(input: &AuditInput<'_>) -> Result<Vec<Finding>, String> {
    crate::room::policy::security::audit::audit(input)
}

/// The checks every preset shares: stalled lanes, unpublished work, repeated
/// assignments and review loops. A policy calls this between its own checks.
pub fn generic_checks(input: &AuditInput<'_>, findings: &mut Vec<Finding>) {
    check_lanes(input, findings);
    check_repeats(input, findings);
    check_review_loop(input, findings);
}

fn check_lanes(input: &AuditInput<'_>, out: &mut Vec<Finding>) {
    let pending_kind: BTreeMap<&str, AssignmentKind> = input
        .assignments
        .iter()
        .filter(|a| a.status.is_pending())
        .map(|a| (a.avatar.as_str(), a.kind))
        .collect();
    for avatar in input.digest.avatars() {
        let Some(lane) = input.digest.status(avatar) else { continue };
        let Some(kind) = pending_kind.get(avatar) else { continue };
        if lane.phase != Phase::Running || input.paused.contains(avatar) {
            continue;
        }
        if let Some(last) = lane.last_event_ms {
            let quiet = input.now_ms.saturating_sub(last);
            if quiet >= input.config.stall_ms {
                out.push(Finding {
                    key: format!("stalled:{avatar}"),
                    kind: FindingKind::Stalled,
                    avatar: Some(avatar.to_string()),
                    severity: Severity::Warn,
                    note: format!("{avatar} has been silent for {} minutes while its {} assignment is running.", quiet / 60_000, kind_name(*kind)),
                    refs: Vec::new(),
                });
            }
        }
        if lane.steps >= input.config.unpublished_steps && lane.published.is_empty() {
            out.push(Finding {
                key: format!("unpublished:{avatar}"),
                kind: FindingKind::Unpublished,
                avatar: Some(avatar.to_string()),
                severity: Severity::Warn,
                note: format!("{avatar} is {} steps into its {} assignment and has published nothing to the shelf; work that is not on the shelf is lost when its turn ends.", lane.steps, kind_name(*kind)),
                refs: Vec::new(),
            });
        }
    }
}

fn kind_name(kind: AssignmentKind) -> &'static str {
    kind.as_str()
}

fn check_repeats(input: &AuditInput<'_>, out: &mut Vec<Finding>) {
    let mut counts: BTreeMap<(String, &'static str, String), usize> = BTreeMap::new();
    for a in input.assignments.iter().filter(|a| a.status != AssignmentStatus::Superseded) {
        *counts.entry((a.avatar.clone(), a.kind.as_str(), a.prompt.clone())).or_default() += 1;
    }
    for ((avatar, kind, prompt), n) in counts {
        if n >= input.config.repeat_limit {
            out.push(Finding {
                key: format!("repeated:{avatar}:{kind}:{}", short_hash(&prompt)),
                kind: FindingKind::RepeatedWork,
                avatar: Some(avatar.clone()),
                severity: Severity::Warn,
                note: format!("{avatar} has been given the same {kind} assignment {n} times; the Chief may be looping."),
                refs: Vec::new(),
            });
        }
    }
}

/// A review that is superseded again and again is not progress: the evidence under it keeps moving.
fn check_review_loop(input: &AuditInput<'_>, out: &mut Vec<Finding>) {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for a in input.assignments.iter().filter(|a| a.kind == AssignmentKind::Verification && a.status == AssignmentStatus::Superseded) {
        *counts.entry(a.avatar.as_str()).or_default() += 1;
    }
    for (avatar, n) in counts {
        if n >= input.config.repeat_limit {
            out.push(Finding {
                key: format!("review-loop:{avatar}"),
                kind: FindingKind::ReviewLoop,
                avatar: Some(avatar.to_string()),
                severity: Severity::Warn,
                note: format!("{avatar}'s verification has been superseded {n} times without a settled verdict: something it reviews keeps changing (a claim or its evidence is being rewritten). Stop re-queuing the same review; find what moves, or settle the verdicts that are final."),
                refs: Vec::new(),
            });
        }
    }
}

#[cfg(test)]
#[path = "parity_audit_tests.rs"]
mod parity_audit_tests;
