//! Parity pins (M1): freeze today's security-room behaviour before it moves
//! behind PresetPolicy. Tests only.

#[allow(unused_imports)]
use super::*;

use serde_json::{json, Value};

use crate::room::lane::InboxItem;
use crate::room::registry::RegistryHandle;
use crate::room::shelf::Shelf;

const NOT_SPECIALIST: &str = "The Clerk flags specialist lanes only";

fn flag_args(avatar: &str) -> Value {
    json!({ "avatar": avatar, "severity": "warn", "note": "x", "refs": [] })
}

/// clerk/mod.rs flag: the avatar's role must be red, reviewer or reporter. Checked by role, so red-web and red-api count.
#[test]
fn flag_accepts_exactly_the_red_reviewer_and_reporter_roles() {
    let registry = RegistryHandle::embedded().expect("registry").current();
    let s = Shelf::open_in_memory().expect("shelf");
    let mut clerk = Clerk::new();
    let mut seq = 0u64;
    for (avatar, role) in [
        ("red", "red"), ("red-web", "red"), ("red-api", "red"), ("reviewer", "reviewer"), ("reporter", "reporter"),
        ("chief", "chief"), ("clerk", "clerk"), ("researcher", "researcher"), ("re", "re"), ("builder", "builder"), ("blue", "blue"),
    ] {
        assert_eq!(registry.avatar(avatar).map(|a| a.role.as_str()), Some(role), "registry role of {avatar}");
        seq += 1;
        let got = clerk.flag(&registry, &s, &flag_args(avatar), seq);
        let accepted = matches!(role, "red" | "reviewer" | "reporter");
        match (accepted, got) {
            (true, Ok(_)) => {}
            (false, Err(e)) => assert_eq!(e, NOT_SPECIALIST, "{avatar}"),
            (want, got) => panic!("{avatar}: accepted={want} but got {:?}", got.map(|(v, _)| v)),
        }
    }
    assert_eq!(clerk.flag(&registry, &s, &flag_args("ghost"), 1).expect_err("unknown"), NOT_SPECIALIST);
}

/// clerk/mod.rs flag: an avatar with no registry entry is refused with the same specialist error, and leaves nothing on the shelf.
#[test]
fn a_refused_flag_writes_nothing_to_the_shelf() {
    let registry = RegistryHandle::embedded().expect("registry").current();
    let s = Shelf::open_in_memory().expect("shelf");
    let mut clerk = Clerk::new();
    assert_eq!(clerk.flag(&registry, &s, &flag_args("chief"), 7).expect_err("chief"), NOT_SPECIALIST);
    assert!(s.scan("notes/clerk/").expect("scan").is_empty());
}

/// clerk/mod.rs flag: refs allow at most 16 entries, each 1..128 chars (counted in chars, not bytes).
#[test]
fn refs_limits_are_16_entries_of_1_to_128_chars() {
    let registry = RegistryHandle::embedded().expect("registry").current();
    let s = Shelf::open_in_memory().expect("shelf");
    let with_refs = |refs: Vec<String>| json!({ "avatar": "red", "severity": "warn", "note": "x", "refs": refs });
    let mut clerk = Clerk::new();
    let mut ok = |refs: Vec<String>| clerk.flag(&registry, &s, &with_refs(refs), 1).map(|_| ());
    assert!(ok(vec!["k".into(); 16]).is_ok(), "16 entries is the most");
    assert!(ok(vec!["k".into(); 17]).expect_err("17").contains("refs must be at most 16 keys of 1..128 chars"));
    assert!(ok(vec![String::new()]).expect_err("empty").contains("refs must be"), "an empty key is refused");
    assert!(ok(vec!["k".repeat(128)]).is_ok(), "128 chars is allowed");
    assert!(ok(vec!["k".repeat(129)]).expect_err("129").contains("refs must be"));
    assert!(ok(vec!["é".repeat(128)]).is_ok(), "128 chars, 256 bytes: counted in chars");
}

/// clerk/mod.rs flag: note is trimmed, then must be 1..2000 chars.
#[test]
fn note_is_trimmed_then_limited_to_2000_chars() {
    let registry = RegistryHandle::embedded().expect("registry").current();
    let s = Shelf::open_in_memory().expect("shelf");
    let mut clerk = Clerk::new();
    let note = |n: String| json!({ "avatar": "red", "severity": "info", "note": n });
    assert!(clerk.flag(&registry, &s, &note("x".repeat(2000)), 1).is_ok(), "2000 is allowed");
    let err = clerk.flag(&registry, &s, &note("x".repeat(2001)), 1).expect_err("2001");
    assert_eq!(err, "note must be 1..2000 chars");
    let (_, item) = clerk.flag(&registry, &s, &note("  padded  ".into()), 1).expect("padded");
    assert_eq!(item, InboxItem::ClerkFlag { avatar: "red".into(), severity: "info".into(), note: "padded".into() }, "the note is trimmed before it is sent");
    assert_eq!(clerk.flag(&registry, &s, &note("   ".into()), 1).expect_err("blank"), "note must be 1..2000 chars");
}

/// clerk/mod.rs flag: checks run in order severity, note, refs, then role. A bad role with bad refs reports the refs error.
#[test]
fn checks_run_severity_then_note_then_refs_then_role() {
    let registry = RegistryHandle::embedded().expect("registry").current();
    let s = Shelf::open_in_memory().expect("shelf");
    let mut clerk = Clerk::new();
    let err = |clerk: &mut Clerk, args: Value| clerk.flag(&registry, &s, &args, 1).expect_err("rejected");
    assert_eq!(err(&mut clerk, json!({ "avatar": "chief", "severity": "panic", "note": "" })), "severity must be info, warn or stop");
    assert_eq!(err(&mut clerk, json!({ "avatar": "chief", "severity": "warn", "note": "" })), "note must be 1..2000 chars");
    assert_eq!(
        err(&mut clerk, json!({ "avatar": "chief", "severity": "warn", "note": "x", "refs": vec!["k"; 17] })),
        "refs must be at most 16 keys of 1..128 chars"
    );
    assert_eq!(err(&mut clerk, json!({ "avatar": "chief", "severity": "warn", "note": "x" })), NOT_SPECIALIST);
}

/// clerk/mod.rs flag: the Chief's inbox text is the note alone, or the note with " (see k1, k2)" appended in order.
#[test]
fn inbox_text_is_note_with_refs_appended_in_order() {
    let registry = RegistryHandle::embedded().expect("registry").current();
    let s = Shelf::open_in_memory().expect("shelf");
    let mut clerk = Clerk::new();
    let (_, bare) = clerk.flag(&registry, &s, &json!({ "avatar": "reporter", "severity": "stop", "note": "halt" }), 1).expect("bare");
    assert_eq!(bare, InboxItem::ClerkFlag { avatar: "reporter".into(), severity: "stop".into(), note: "halt".into() });
    let (_, cited) = clerk
        .flag(&registry, &s, &json!({ "avatar": "reviewer", "severity": "warn", "note": "check", "refs": ["claims/b", "claims/a"] }), 1)
        .expect("cited");
    assert_eq!(cited, InboxItem::ClerkFlag { avatar: "reviewer".into(), severity: "warn".into(), note: "check (see claims/b, claims/a)".into() });
}
