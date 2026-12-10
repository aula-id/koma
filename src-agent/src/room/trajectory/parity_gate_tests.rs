//! Parity pins (M1): freeze today's security-room behaviour before it moves
//! behind PresetPolicy. Tests only.

#[allow(unused_imports)]
use super::*;
use serde_json::{json, Value};

use crate::room::shelf::ShelfEntry;

fn row(key: &str, content: Value) -> ShelfEntry {
    ShelfEntry { key: key.into(), revision: 1, updated: 0, content: Some(content.to_string()) }
}

fn bare(key: &str) -> ShelfEntry {
    ShelfEntry { key: key.into(), revision: 1, updated: 0, content: None }
}

fn node(id: &str, label: &str, kind: &str) -> Node {
    Node::new(id, label, kind)
}

fn with_status(mut n: Node, status: &str) -> Node {
    n.status = Some(status.to_string());
    n
}

fn gate_of(items: &[ShelfEntry], claim: &str, record_status: Option<&str>) -> Gate {
    gate_status_for_claim(claim, &index(items), record_status)
}

/// Node statuses after the gate rewrite, `None` when a node has no status.
fn statuses(nodes: Vec<Node>, items: &[ShelfEntry]) -> Vec<Option<String>> {
    apply_gate_statuses(nodes, items).into_iter().map(|n| n.status).collect()
}

#[test]
fn key_prefixes_decide_the_family_and_nothing_else() {
    // gate.rs:28-42: each predicate takes the plural `family/` or singular `family/` prefix, case-sensitively.
    fn flags(k: &str) -> [bool; 4] {
        [is_claim_key(k), is_verdict_key(k), is_finding_key(k), is_report_key(k)]
    }
    let cases: [(&str, [bool; 4]); 12] = [
        ("claims/a", [true, false, false, false]),
        ("claim/a", [true, false, false, false]),
        ("verdicts/a", [false, true, false, false]),
        ("verdict/a", [false, true, false, false]),
        ("findings/a", [false, false, true, false]),
        ("finding/a", [false, false, true, false]),
        ("reports/a", [false, false, false, true]),
        ("report/a", [false, false, false, true]),
        ("claims", [false, false, false, false]),
        ("Claims/a", [false, false, false, false]),
        ("claimsx/a", [false, false, false, false]),
        ("notes/claims/a", [false, false, false, false]),
    ];
    for (key, expected) in cases {
        assert_eq!(flags(key), expected, "key {key:?}");
    }
}

#[test]
fn parse_object_takes_only_a_json_object() {
    // gate.rs:17-22: absent, malformed or non-object content gives None; surrounding whitespace is fine.
    assert!(parse_object(None).is_none());
    for raw in ["", "{bad", "[1]", "\"text\"", "42", "null"] {
        assert!(parse_object(Some(raw)).is_none(), "{raw:?} should not parse");
    }
    assert_eq!(parse_object(Some(" {\"a\":1} ")).expect("object").get("a"), Some(&json!(1)));
    assert!(parse_object(Some("{}")).expect("empty object").is_empty());
}

#[test]
fn verdict_index_trims_lowercases_and_skips_incomplete_verdicts() {
    // gate.rs:58-63: a verdict counts only with both claim_key and verdict after trimming; a later one overwrites an earlier one.
    let items = [
        row("verdicts/a", json!({ "claim_key": "  claims/a  ", "verdict": " CONFIRMED " })),
        row("verdict/no-claim", json!({ "verdict": "returned" })),
        row("verdicts/no-verdict", json!({ "claim_key": "claims/b", "verdict": "  " })),
        row("verdicts/blank-claim", json!({ "claim_key": " ", "verdict": "returned" })),
        row("verdicts/c1", json!({ "claim_key": "claims/c", "verdict": "returned" })),
        row("verdicts/c2", json!({ "claim_key": "claims/c", "verdict": "confirmed" })),
        row("verdicts/c3", json!({ "claim_key": "claims/c", "verdict": "" })),
        bare("verdicts/d"),
    ];
    let idx = index(&items);
    let got: Vec<(&str, &str)> = idx.verdict_by_claim.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(got, vec![("claims/a", "confirmed"), ("claims/c", "confirmed")]);
}

#[test]
fn a_finding_verifies_only_the_claim_it_names() {
    // gate.rs:64-67: a finding verifies its claim_key; a missing or blank one verifies the finding's own key.
    let items = [
        row("findings/a", json!({ "claim_key": " claims/a " })),
        row("findings/orphan", json!({ "name": "no claim" })),
        row("finding/blank", json!({ "claim_key": "   " })),
    ];
    let idx = index(&items);
    let verified: Vec<&str> = idx.verified_claims.iter().map(String::as_str).collect();
    assert_eq!(verified, vec!["claims/a", "finding/blank", "findings/orphan"]);
    assert_eq!(gate_of(&items, "claims/a", None), Gate::Verified);
    assert_eq!(gate_of(&items, "claims/b", None), Gate::Open);
    // NOTE: an orphan finding also "verifies" any claim whose key equals the finding's own key.
    assert_eq!(gate_of(&items, "findings/orphan", None), Gate::Verified);
}

#[test]
fn a_confirmed_verdict_alone_never_verifies_its_claim() {
    // gate.rs:90-100: verified needs a finding; a verdict alone leaves the claim open whatever the record says.
    let items = [row("verdicts/koma/m", json!({ "claim_key": "claims/koma/m", "verdict": "confirmed" }))];
    for record in [None, Some("open"), Some("verified"), Some("confirmed")] {
        assert_eq!(gate_of(&items, "claims/koma/m", record), Gate::Open, "record status {record:?}");
    }
}

#[test]
fn a_finding_verifies_the_claim_whatever_the_record_status_says() {
    // gate.rs:95: verified comes from the finding; the claim's own status does not block it (only returned values do).
    let items = [row("findings/koma/m", json!({ "claim_key": "claims/koma/m" }))];
    for record in [None, Some("open"), Some("confirmed"), Some("verified")] {
        assert_eq!(gate_of(&items, "claims/koma/m", record), Gate::Verified, "record status {record:?}");
    }
}

#[test]
fn returned_statuses_win_over_a_finding_and_match_loosely() {
    // gate.rs:15,93: a record status or verdict of returned/dismissed/discarded means Returned, even with a finding present.
    let verdict_items = [
        row("verdicts/koma/m", json!({ "claim_key": "claims/koma/m", "verdict": "Dismissed" })),
        row("findings/koma/m", json!({ "claim_key": "claims/koma/m" })),
    ];
    assert_eq!(gate_of(&verdict_items, "claims/koma/m", None), Gate::Returned);
    assert_eq!(gate_of(&verdict_items, "claims/koma/m", Some("open")), Gate::Returned);

    let finding_only = [row("findings/koma/m", json!({ "claim_key": "claims/koma/m" }))];
    for s in ["returned", " Dismissed ", "DISCARDED"] {
        assert_eq!(gate_of(&finding_only, "claims/koma/m", Some(s)), Gate::Returned, "record status {s:?}");
    }
}

#[test]
fn statuses_outside_the_returned_set_leave_the_claim_open() {
    // gate.rs:15,90-99: only the exact words returned/dismissed/discarded (trimmed, lowercased) return a claim.
    let none: [ShelfEntry; 0] = [];
    for s in ["open", "returned_later", "returned-ish", "", "in review", "reject"] {
        assert_eq!(gate_of(&none, "claims/a", Some(s)), Gate::Open, "record status {s:?}");
    }
}

#[test]
fn a_verdict_label_reads_verified_only_once_its_finding_lands() {
    // gate.rs:104-112: confirmed reads review-ok until the claim has a finding; an empty verdict reads "verdict".
    let with = index(&[row("findings/koma/m", json!({ "claim_key": "claims/koma/m" }))]);
    let without = index(&[]);
    assert_eq!(display_status_for_verdict("confirmed", Some("claims/koma/m"), &with), "verified");
    assert_eq!(display_status_for_verdict(" Confirmed ", Some("claims/koma/m"), &without), "review-ok");
    assert_eq!(display_status_for_verdict("confirmed", None, &with), "confirmed");
    assert_eq!(display_status_for_verdict("confirmed", None, &without), "confirmed");
    assert_eq!(display_status_for_verdict("  ", Some("claims/koma/m"), &with), "verdict");
    assert_eq!(display_status_for_verdict("", None, &without), "verdict");
    assert_eq!(display_status_for_verdict(" Returned ", Some("claims/koma/m"), &without), "returned");
    assert_eq!(display_status_for_verdict("Needs-Work", None, &without), "needs-work");
}

#[test]
fn an_unresolved_claim_node_drops_confirmed_and_verified_to_open() {
    // gate.rs:280-287: with no shelf claim behind it, a bot's confirmed or verified stamp becomes open; other statuses stay.
    let nodes = vec![
        with_status(node("draft", "draft", "claim"), "confirmed"),
        with_status(node("draft2", "draft2", "claim"), "VERIFIED"),
        with_status(node("draft3", "draft3", "claim"), "returned"),
        with_status(node("draft4", "draft4", "claim"), "in_progress"),
        node("draft5", "draft5", "claim"),
    ];
    assert_eq!(
        statuses(nodes, &[]),
        vec![Some("open".into()), Some("open".into()), Some("returned".into()), Some("in_progress".into()), None]
    );
}

#[test]
fn a_resolved_claim_node_takes_its_shelf_claims_gate() {
    // gate.rs:288-292: a resolved claim node follows the claim's record and findings, not its own stamp.
    let claim = row("claims/koma/m", json!({ "kind": "claim", "name": "m" }));
    let verdict = row("verdicts/koma/m", json!({ "claim_key": "claims/koma/m", "verdict": "confirmed" }));
    let finding = row("findings/koma/m", json!({ "claim_key": "claims/koma/m" }));
    let returned = row("claims/koma/m", json!({ "kind": "claim", "name": "m", "status": "returned" }));
    let by_id = || with_status(node("claims/koma/m", "m", "claim"), "confirmed");
    let by_resource = || {
        let mut n = with_status(node("step-2", "m", "claim"), "confirmed");
        n.resource_key = Some("claims/koma/m".into());
        n
    };

    assert_eq!(statuses(vec![by_id()], &[claim.clone(), verdict.clone()]), vec![Some("open".into())]);
    assert_eq!(statuses(vec![by_id()], &[claim.clone(), verdict.clone(), finding.clone()]), vec![Some("verified".into())]);
    assert_eq!(statuses(vec![by_resource()], &[claim.clone(), verdict, finding]), vec![Some("verified".into())]);
    assert_eq!(statuses(vec![by_id()], &[returned]), vec![Some("returned".into())]);
}

#[test]
fn finding_and_vuln_nodes_are_always_verified() {
    // gate.rs:294: finding and vuln nodes are stamped verified whatever they carried; kind is matched case-insensitively.
    let nodes = vec![
        with_status(node("f1", "f1", "finding"), "open"),
        with_status(node("v1", "v1", "vuln"), "returned"),
        with_status(node("f2", "f2", "Finding"), "dismissed"),
    ];
    assert_eq!(statuses(nodes, &[]), vec![Some("verified".into()), Some("verified".into()), Some("verified".into())]);
}

#[test]
fn verdict_nodes_are_relabelled_by_the_gate() {
    // gate.rs:295-322: confirmed reads review-ok until its finding lands; a returned status wins and rewrites a confirmed label.
    let vid = "verdicts/koma/m";
    let verdict_items = [row(vid, json!({ "claim_key": "claims/koma/m", "verdict": "confirmed" }))];
    let finding = row("findings/koma/m", json!({ "claim_key": "claims/koma/m" }));
    let label_and_status = |n: Node, items: &[ShelfEntry]| {
        let out = apply_gate_statuses(vec![n], items).pop().expect("one node");
        (out.label, out.status)
    };

    let confirmed = || node(vid, "confirmed", "verdict");
    assert_eq!(label_and_status(confirmed(), &verdict_items), ("review-ok".into(), Some("review-ok".into())));
    assert_eq!(
        label_and_status(confirmed(), &[verdict_items[0].clone(), finding.clone()]),
        ("verified".into(), Some("verified".into()))
    );
    assert_eq!(label_and_status(node(vid, "returned", "verdict"), &verdict_items), ("returned".into(), Some("returned".into())));
    assert_eq!(label_and_status(with_status(confirmed(), "returned"), &[verdict_items[0].clone(), finding]), ("returned".into(), Some("returned".into())));
    let dismissed = [row(vid, json!({ "claim_key": "claims/koma/m", "verdict": "dismissed" }))];
    assert_eq!(label_and_status(node(vid, "needs-work", "verdict"), &dismissed), ("needs-work".into(), Some("dismissed".into())));
}
