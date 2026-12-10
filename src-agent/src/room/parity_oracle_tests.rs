//! Parity pins (M1): freeze today's security-room behaviour before it moves
//! behind PresetPolicy. Tests only.

#[allow(unused_imports)]
use super::*;

use std::path::PathBuf;

use serde_json::json;

const SOURCE: &str = "export function pressureTick(state) {\n  if (rss > limits.high) {\n    return reduce(state)\n  }\n}\n";

/// A workspace with one source file, named after the test so parallel tests never share a directory.
fn tree(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("koma-oracle-parity-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/pressure.ts"), SOURCE).unwrap();
    let outside = dir.parent().unwrap().join(format!("koma-oracle-parity-{name}-outside.txt"));
    std::fs::write(&outside, "secret outside the workspace").unwrap();
    (dir, outside)
}

fn claim(proof: serde_json::Value) -> serde_json::Value {
    json!({ "kind": "claim", "proof": proof })
}

fn report(verdict: Verdict, lines: &[&str]) -> Report {
    Report { verdict, lines: lines.iter().map(|l| l.to_string()).collect() }
}

// oracle.rs check: no proof is checked before the workspace, and both messages are exact.
#[test]
fn no_proof_or_no_workspace_is_unproven_with_these_exact_lines() {
    let (dir, _) = tree("no-proof");
    assert_eq!(
        check(&claim(json!([])), std::slice::from_ref(&dir)),
        report(Verdict::Unproven, &["no proof was given, so nothing could be checked against the code"])
    );
    assert_eq!(
        check(&claim(json!([{ "path": "src/pressure.ts", "needle": "return reduce(state)" }])), &[]),
        report(Verdict::Unproven, &["no workspace to check against"])
    );
    assert_eq!(check(&claim(json!([])), &[]).lines, ["no proof was given, so nothing could be checked against the code"]);
}

// oracle.rs check: a found needle reports its 1-based start line in this exact form.
#[test]
fn a_found_needle_reports_its_one_based_line_in_an_exact_line() {
    let (dir, _) = tree("found");
    let r = check(&claim(json!([{ "path": "src/pressure.ts", "needle": "if (rss > limits.high)" }])), &[dir]);
    assert_eq!(r, report(Verdict::Grounded, &["found: src/pressure.ts · \"if (rss > limits.high)\" at line 2"]));
}

// oracle.rs check: needles under 8 chars (after trimming) are unproven before any file is looked at, so a missing file is not refuted.
#[test]
fn needles_under_eight_characters_are_unproven_and_checked_before_the_file() {
    let (dir, _) = tree("short");
    let r = check(&claim(json!([{ "path": "src/pressure.ts", "needle": "  reduce " }])), std::slice::from_ref(&dir));
    assert_eq!(r, report(Verdict::Unproven, &["unproven: src/pressure.ts · \"reduce\" is too short to prove anything"]));
    let r = check(&claim(json!([{ "path": "src/none.ts", "needle": "abcdefg" }])), std::slice::from_ref(&dir));
    assert_eq!(r.verdict, Verdict::Unproven, "{:?}", r.lines);
    // Exactly 8 characters is enough to be checked, and "pressure" is in the file.
    let r = check(&claim(json!([{ "path": "src/pressure.ts", "needle": "pressure" }])), &[dir]);
    assert_eq!(r, report(Verdict::Grounded, &["found: src/pressure.ts · \"pressure\" at line 1"]));
}

// oracle.rs check: a missing file or a missing needle refutes, with these exact lines.
#[test]
fn a_missing_file_or_needle_is_refuted_with_exact_lines() {
    let (dir, _) = tree("refute");
    let r = check(&claim(json!([{ "path": "src/pressure.ts", "needle": "Bun.gc(true) never called" }])), std::slice::from_ref(&dir));
    assert_eq!(r, report(Verdict::Refuted, &["refuted: src/pressure.ts · \"Bun.gc(true) never called\" is not in the file"]));
    let r = check(&claim(json!([{ "path": "src/nothing.ts", "needle": "does not matter at all" }])), &[dir]);
    assert_eq!(r, report(Verdict::Refuted, &["refuted: src/nothing.ts does not exist"]));
}

// oracle.rs check: refuted beats unproven, and grounded needs every proof found.
#[test]
fn refuted_beats_unproven_and_grounded_needs_every_proof_found() {
    let (dir, _) = tree("mix");
    let found = json!({ "path": "src/pressure.ts", "needle": "return reduce(state)" });
    let short = json!({ "path": "src/pressure.ts", "needle": "short" });
    let missing = json!({ "path": "src/nothing.ts", "needle": "does not matter at all" });
    let outside = json!({ "path": "../koma-oracle-parity-mix-outside.txt", "needle": "secret outside the workspace" });
    let roots = std::slice::from_ref(&dir);
    assert_eq!(check(&claim(json!([found.clone(), found.clone()])), roots).verdict, Verdict::Grounded);
    assert_eq!(check(&claim(json!([found.clone(), short.clone()])), roots).verdict, Verdict::Unproven);
    assert_eq!(check(&claim(json!([found.clone(), outside])), roots).verdict, Verdict::Unproven);
    assert_eq!(check(&claim(json!([found.clone(), missing.clone()])), roots).verdict, Verdict::Refuted);
    assert_eq!(check(&claim(json!([short, missing])), roots).verdict, Verdict::Refuted);
}

// oracle.rs locate: an existing path outside the workspace is unproven with this exact line, never refuted.
#[test]
fn paths_outside_the_workspace_and_directories_are_unproven_with_exact_lines() {
    let (dir, outside) = tree("outside");
    let name = outside.file_name().unwrap().to_string_lossy().to_string();
    let r = check(&claim(json!([{ "path": format!("../{name}"), "needle": "secret outside the workspace" }])), std::slice::from_ref(&dir));
    let shown = format!("unproven: ../{name} is outside the workspace");
    assert_eq!(r, report(Verdict::Unproven, &[shown.as_str()]));
    let r = check(&claim(json!([{ "path": "src", "needle": "export function pressureTick" }])), &[dir]);
    assert_eq!(r, report(Verdict::Unproven, &["unproven: src is not a file of a size that can be checked"]));
}

// oracle.rs check/clip: the shown needle is whitespace-collapsed and clipped to 60 chars plus an ellipsis.
#[test]
fn shown_needle_is_collapsed_and_clipped_at_sixty_characters() {
    let (dir, _) = tree("clip");
    let long = "z".repeat(70);
    let r = check(&claim(json!([{ "path": "src/pressure.ts", "needle": long }])), std::slice::from_ref(&dir));
    assert_eq!(r.lines, [format!("refuted: src/pressure.ts · \"{}…\" is not in the file", "z".repeat(60))]);
    let r = check(&claim(json!([{ "path": "src/pressure.ts", "needle": "return\n   reduce(state)" }])), &[dir]);
    assert_eq!(r.verdict, Verdict::Grounded, "{:?}", r.lines);
    // NOTE: a multi-line match reports the line its window starts on (line 2), not the line holding "return".
    assert_eq!(r.lines, ["found: src/pressure.ts · \"return reduce(state)\" at line 2"]);
}

// oracle.rs proofs: malformed entries are skipped, and only the first 16 are kept.
#[test]
fn proofs_skip_malformed_entries_and_keep_at_most_sixteen() {
    let good = json!({ "path": " src/a.ts ", "needle": "a needle of text" });
    let list = json!([
        good,
        { "path": "", "needle": "a needle of text" },
        { "path": "src/a.ts", "needle": "   " },
        { "path": "src/a.ts" },
        { "path": "src/a.ts", "needle": 5 },
        "not an object",
    ]);
    assert_eq!(proofs(&claim(list)), vec![Proof { path: "src/a.ts".into(), needle: "a needle of text".into() }]);
    assert!(proofs(&json!({ "kind": "claim" })).is_empty());
    let many: Vec<_> = (0..20).map(|i| json!({ "path": format!("src/{i}.ts"), "needle": "needle text" })).collect();
    assert_eq!(proofs(&claim(json!(many))).len(), 16);
}

// oracle.rs key_of: the notes key drops one leading "claims/" or "claim/" prefix. NOTE: prefixes repeat-trim, so "claims/claim/x" becomes "x".
#[test]
fn key_of_strips_the_claim_prefix_under_notes_oracle() {
    assert_eq!(key_of("claims/web/ssrf"), "notes/oracle/web/ssrf");
    assert_eq!(key_of("claim/web/ssrf"), "notes/oracle/web/ssrf");
    assert_eq!(key_of("claims/claim/x"), "notes/oracle/x", "NOTE: trim_start_matches repeats, so both prefixes are removed");
}

// oracle.rs feedback: only refuted lines are sent back, joined in order, with this exact wording.
#[test]
fn feedback_names_only_the_refuted_lines_with_exact_wording() {
    let lines = vec![
        "found: src/x.ts · \"abcdefgh\" at line 1".to_string(),
        "refuted: src/x.ts does not exist".to_string(),
        "unproven: y is outside the workspace".to_string(),
        "refuted: z · \"q\" is not in the file".to_string(),
    ];
    assert_eq!(
        feedback(&lines),
        "A program checked the code your claim cites and it is not there: src/x.ts does not exist; z · \"q\" is not in the file. Quote the real text from the file, or fix the path, then publish the claim again."
    );
}

// oracle.rs stored/save/mark_pending: a result is kept per claim revision; a newer revision replaces it and the old one reads as absent.
#[test]
fn stored_result_is_pending_then_final_and_scoped_to_one_revision() {
    let shelf = Shelf::open_in_memory().unwrap();
    mark_pending(&shelf, "claims/web/ssrf", 1);
    assert_eq!(stored(&shelf, "claims/web/ssrf", 1), Some(Stored { revision: 1, pending: true, verdict: None, lines: vec![] }));
    save(&shelf, "claims/web/ssrf", 2, &report(Verdict::Grounded, &["found: a"]));
    assert!(stored(&shelf, "claims/web/ssrf", 1).is_none(), "the row now belongs to revision 2");
    assert_eq!(
        stored(&shelf, "claims/web/ssrf", 2),
        Some(Stored { revision: 2, pending: false, verdict: Some(Verdict::Grounded), lines: vec!["found: a".into()] })
    );
    mark_pending(&shelf, "claims/web/ssrf", 3);
    assert!(stored(&shelf, "claims/web/ssrf", 2).is_none());
    assert!(stored(&shelf, "claims/web/ssrf", 3).is_some_and(|s| s.pending));
}

// oracle.rs stored: a verdict string that is not one of the three reads as no verdict, but the row still counts as final.
#[test]
fn an_unknown_verdict_in_the_row_reads_as_no_verdict() {
    let shelf = Shelf::open_in_memory().unwrap();
    shelf
        .call("put", &json!({ "key": "notes/oracle/web/x", "content": json!({ "claim_revision": 4, "pending": false, "verdict": "maybe", "lines": [] }).to_string(), "expected_revision": 0 }))
        .unwrap_or_else(|e| panic!("put: {}", e.0));
    assert_eq!(stored(&shelf, "claims/web/x", 4), Some(Stored { revision: 4, pending: false, verdict: None, lines: vec![] }));
}
