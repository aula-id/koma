//! The security room's deterministic checks: scope, claims, the report hand-over
//! and duplicate claims. The checks every preset shares (stalls, repeats, review
//! loops) stay in `clerk::audit` as `generic_checks`.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::room::clerk::audit::{generic_checks, AuditInput, Finding, FindingKind, Severity};
use crate::room::clerk::scope::{in_scope, normalize_host, parse_scopes};
use crate::room::types::{AssignmentKind, AssignmentStatus};

/// Run every deterministic check. The result is ordered, most severe first.
pub fn audit(input: &AuditInput<'_>) -> Result<Vec<Finding>, String> {
    let mut findings = Vec::new();
    let scopes_present = check_scope(input, &mut findings)?;
    check_claims(input, scopes_present, &mut findings)?;
    generic_checks(input, &mut findings);
    check_report_due(input, &mut findings)?;
    check_duplicates(input, &mut findings)?;
    findings.sort_by(|a, b| b.severity.cmp(&a.severity).then_with(|| a.key.cmp(&b.key)));
    Ok(findings)
}

fn host_of(entry_content: &str) -> Option<String> {
    let body: Value = serde_json::from_str(entry_content).ok()?;
    body.get("host").and_then(Value::as_str).map(str::to_string)
}

fn check_scope(input: &AuditInput<'_>, out: &mut Vec<Finding>) -> Result<bool, String> {
    let shelf_err = |e: crate::room::shelf::ShelfError| e.0;
    let scopes = parse_scopes(&input.shelf.scan("scope/").map_err(shelf_err)?);
    let mut targets = input.shelf.scan("claims/").map_err(shelf_err)?;
    targets.extend(input.shelf.scan("assets/").map_err(shelf_err)?);
    if targets.is_empty() {
        return Ok(false);
    }
    if scopes.is_empty() {
        out.push(Finding {
            key: "no-scope-record".to_string(),
            kind: FindingKind::NoScopeRecord,
            avatar: None,
            severity: Severity::Warn,
            note: "Claims or assets are being published but no scope record exists, so nothing can be checked against the authorised targets.".to_string(),
            refs: Vec::new(),
        });
        return Ok(false);
    }
    for entry in targets {
        let Some(host) = host_of(entry.content.as_deref().unwrap_or("")) else {
            continue;
        };
        if !in_scope(&host, &scopes) {
            out.push(Finding {
                key: format!("out-of-scope:{}", entry.key),
                kind: FindingKind::OutOfScope,
                avatar: input.digest.publisher_of(&entry.key).map(str::to_string),
                severity: Severity::Stop,
                note: format!("{} targets {host}, which no scope record covers.", entry.key),
                refs: vec![entry.key.clone()],
            });
        }
    }
    Ok(true)
}

fn check_claims(input: &AuditInput<'_>, scopes_present: bool, out: &mut Vec<Finding>) -> Result<(), String> {
    let shelf_err = |e: crate::room::shelf::ShelfError| e.0;
    let claims = input.shelf.scan("claims/").map_err(shelf_err)?;
    if claims.is_empty() {
        return Ok(());
    }
    let mut by_subject: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for entry in &claims {
        let Some(body) = entry.content.as_deref().and_then(|raw| serde_json::from_str::<Value>(raw).ok()) else {
            continue;
        };
        if scopes_present && string_list(&body, "evidence_keys").is_empty() {
            out.push(Finding {
                key: format!("no-evidence:{}", entry.key),
                kind: FindingKind::MissingEvidence,
                avatar: input.digest.publisher_of(&entry.key).map(str::to_string),
                severity: Severity::Warn,
                note: format!("{} names no evidence.", entry.key),
                refs: vec![entry.key.clone()],
            });
        }
        let host = body.get("host").and_then(Value::as_str).map(normalize_host).unwrap_or_default();
        let class = body.get("vulnclass").and_then(Value::as_str).unwrap_or("").to_lowercase();
        let severity = body.get("severity").and_then(Value::as_str).unwrap_or("").to_lowercase();
        if !host.is_empty() && !class.is_empty() && !severity.is_empty() {
            by_subject.entry((host, class)).or_default().insert(severity);
        }
    }
    for ((host, class), severities) in by_subject {
        if severities.len() < 2 {
            continue;
        }
        let list = severities.into_iter().collect::<Vec<_>>().join(", ");
        out.push(Finding {
            key: format!("contradict:{host}:{class}"),
            kind: FindingKind::Contradiction,
            avatar: None,
            severity: Severity::Warn,
            note: format!("Claims for {host} ({class}) disagree on severity: {list}."),
            refs: Vec::new(),
        });
    }
    Ok(())
}

fn string_list(body: &Value, field: &str) -> Vec<String> {
    body.get(field)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

/// Confirmed findings with no report under way. The goal cannot finish without `reports/`, and the
/// Reviewer is done once its verdicts and findings are in: the hand-over is to the Reporter.
fn check_report_due(input: &AuditInput<'_>, out: &mut Vec<Finding>) -> Result<(), String> {
    let shelf_err = |e: crate::room::shelf::ShelfError| e.0;
    let findings = input.shelf.scan("findings/").map_err(shelf_err)?;
    if findings.is_empty() || !input.shelf.scan("reports/").map_err(shelf_err)?.is_empty() {
        return Ok(());
    }
    let reviewing = input.assignments.iter().any(|a| a.kind == AssignmentKind::Verification && a.status.is_pending());
    let reporting = input.assignments.iter().any(|a| a.kind == AssignmentKind::Report && (a.status.is_pending() || a.status == AssignmentStatus::Completed));
    if reviewing || reporting {
        return Ok(());
    }
    out.push(Finding {
        key: "report-due".into(),
        kind: FindingKind::ReportDue,
        avatar: Some("reporter".into()),
        severity: Severity::Warn,
        note: format!("{} confirmed finding(s) are on the shelf, no review is running and no report is being written. Hand them to the reporter (a report assignment that follows the verification); the goal cannot finish without reports/.", findings.len()),
        refs: findings.iter().take(8).map(|e| e.key.clone()).collect(),
    });
    Ok(())
}

/// Two claims about the same host and class that say the same thing waste a review each. Only noted; nothing is merged.
fn check_duplicates(input: &AuditInput<'_>, out: &mut Vec<Finding>) -> Result<(), String> {
    let shelf_err = |e: crate::room::shelf::ShelfError| e.0;
    let claims: Vec<(String, Value)> = input
        .shelf
        .scan("claims/")
        .map_err(shelf_err)?
        .into_iter()
        .filter_map(|e| Some((e.key, serde_json::from_str::<Value>(e.content.as_deref()?).ok()?)))
        .take(200)
        .collect();
    for (i, (a, body_a)) in claims.iter().enumerate() {
        for (b, body_b) in &claims[i + 1..] {
            if crate::room::shelf::claims_are_near(body_a, body_b) {
                out.push(Finding {
                    key: format!("duplicate:{a}:{b}"),
                    kind: FindingKind::DuplicateClaim,
                    avatar: None,
                    severity: Severity::Info,
                    note: format!("{a} and {b} look like the same claim. Review one and fold the other into it, so the Reviewer does not check it twice."),
                    refs: vec![a.clone(), b.clone()],
                });
            }
        }
    }
    Ok(())
}
