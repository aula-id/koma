//! Parity pins (M1): freeze today's security-room behaviour before it moves
//! behind PresetPolicy. Tests only.

#[allow(unused_imports)]
use super::*;
use serde_json::{json, Value};

use crate::room::shelf::Shelf;

fn shelf() -> Shelf {
    Shelf::open_in_memory().expect("shelf")
}

/// Write through the same tool surface the room uses, with the allow list the
/// report tests need.
fn put(shelf: &Shelf, tool: &str, args: Value) {
    let allow: Vec<String> = ["put_report", "put"].iter().map(|s| s.to_string()).collect();
    shelf.call_as(&allow, tool, &args).unwrap_or_else(|e| panic!("{tool}: {e}"));
}

#[test]
fn a_full_manager_report_projects_every_field_exactly() {
    // browse.rs:147-164: report_of copies each stored field; the shelf key and revision come from the entry.
    let shelf = shelf();
    put(
        &shelf,
        "put_report",
        json!({
            "key": "reports/final", "audience": "manager", "finding_key": "findings/x",
            "finding_keys": ["findings/y"], "title": "Final report", "severity_summary": "1 high",
            "go_no_go": "no-go", "markdown": "# Final\n\nDo not ship.\n", "expected_revision": 0
        }),
    );
    let entry = shelf.scan("reports/").expect("scan").into_iter().find(|e| e.key == "reports/final").expect("entry");
    let browse = build(&shelf);
    assert_eq!(browse.reports.len(), 1);
    assert_eq!(
        browse.reports[0],
        Report {
            key: "reports/final".into(),
            revision: entry.revision,
            updated: entry.updated,
            title: "Final report".into(),
            audience: "manager".into(),
            severity_summary: "1 high".into(),
            go_no_go: "no-go".into(),
            finding_keys: vec!["findings/x".into(), "findings/y".into()],
            markdown: "# Final\n\nDo not ship.\n".into(),
        }
    );
}

#[test]
fn the_finding_key_is_prepended_to_the_list_only_when_missing() {
    // browse.rs:160-161 with record.rs:163-173: finding_key is inserted at the front only when absent; a listed one keeps its position.
    let shelf = shelf();
    put(&shelf, "put_report", json!({ "key": "reports/a", "finding_key": "findings/x", "finding_keys": ["findings/y", "findings/x"], "markdown": "# A\nbody", "expected_revision": 0 }));
    put(&shelf, "put_report", json!({ "key": "reports/b", "finding_keys": ["findings/q"], "markdown": "# B\nbody", "expected_revision": 0 }));
    put(&shelf, "put_report", json!({ "key": "reports/c", "finding_key": "findings/x", "finding_keys": ["findings/y"], "markdown": "# C\nbody", "expected_revision": 0 }));
    let browse = build(&shelf);
    let keys = |key: &str| browse.reports.iter().find(|r| r.key == key).unwrap_or_else(|| panic!("no report {key}")).finding_keys.clone();
    assert_eq!(keys("reports/a"), vec!["findings/y".to_string(), "findings/x".to_string()]);
    assert_eq!(keys("reports/b"), vec!["findings/q".to_string()]);
    assert_eq!(keys("reports/c"), vec!["findings/x".to_string(), "findings/y".to_string()]);
}

#[test]
fn a_missing_audience_reads_manager_and_a_technical_one_stays_technical() {
    // browse.rs:158 with record.rs:152-161: audience defaults to manager and is lowercased; severity and go/no-go default to empty.
    let shelf = shelf();
    put(&shelf, "put_report", json!({ "key": "reports/default", "finding_key": "findings/x", "markdown": "# D\nbody", "expected_revision": 0 }));
    put(&shelf, "put_report", json!({ "key": "reports/tech", "audience": "TECHNICAL", "finding_key": "findings/x", "markdown": "# T\nbody", "expected_revision": 0 }));
    let browse = build(&shelf);
    let by = |key: &str| browse.reports.iter().find(|r| r.key == key).expect(key).clone();
    let default = by("reports/default");
    assert_eq!((default.audience.as_str(), default.severity_summary.as_str(), default.go_no_go.as_str()), ("manager", "", ""));
    assert_eq!(by("reports/tech").audience, "technical");
}

#[test]
fn a_report_without_a_title_takes_its_first_markdown_line_clipped_at_80() {
    // browse.rs:152 and clip() at 89-96: no title, or a blank one, falls back to the first non-blank markdown line, clipped to 80 chars with an ellipsis.
    let shelf = shelf();
    let long = "a".repeat(100);
    put(&shelf, "put_report", json!({ "key": "reports/short", "finding_key": "findings/x", "markdown": "\n\n   # Heading line here  \nbody", "expected_revision": 0 }));
    put(&shelf, "put_report", json!({ "key": "reports/long", "finding_key": "findings/x", "markdown": long, "expected_revision": 0 }));
    put(&shelf, "put_report", json!({ "key": "reports/blank", "title": "   ", "finding_key": "findings/x", "markdown": "Blank title body", "expected_revision": 0 }));
    let browse = build(&shelf);
    let title = |key: &str| browse.reports.iter().find(|r| r.key == key).expect(key).title.clone();
    assert_eq!(title("reports/short"), "# Heading line here");
    assert_eq!(title("reports/long"), format!("{}…", "a".repeat(80)));
    assert_eq!(title("reports/blank"), "Blank title body");
}

#[test]
fn only_reports_keys_project_and_they_list_in_key_order() {
    // browse.rs:170: the reports list is every reports/ entry in key order; other shelf rows are not reports.
    let shelf = shelf();
    put(&shelf, "put", json!({ "key": "notes/plan", "content": "not a report", "expected_revision": 0 }));
    put(&shelf, "put_report", json!({ "key": "reports/zeta", "title": "Zeta", "finding_key": "findings/x", "markdown": "z", "expected_revision": 0 }));
    put(&shelf, "put_report", json!({ "key": "reports/alpha", "title": "Alpha", "finding_key": "findings/x", "markdown": "a", "expected_revision": 0 }));
    let browse = build(&shelf);
    let keys: Vec<&str> = browse.reports.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(keys, vec!["reports/alpha", "reports/zeta"]);
    assert!(browse.shelf.iter().any(|r| r.key == "notes/plan"), "the shelf still lists the note");
}
