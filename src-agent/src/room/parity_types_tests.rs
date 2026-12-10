//! Parity pins (M1): freeze today's security-room behaviour before it moves
//! behind PresetPolicy. Tests only.

#[allow(unused_imports)]
use super::*;

const ALL_KINDS: [AssignmentKind; 5] = [
    AssignmentKind::Probe,
    AssignmentKind::Investigation,
    AssignmentKind::Verification,
    AssignmentKind::Report,
    AssignmentKind::Execution,
];

// types.rs:39-46 (`roles`), every variant, exact order.
#[test]
fn roles_table_is_exact_for_every_kind() {
    let table: [(AssignmentKind, &[&str]); 5] = [
        (AssignmentKind::Probe, &["red", "re"]),
        (AssignmentKind::Investigation, &["reviewer", "researcher", "blue"]),
        (AssignmentKind::Verification, &["reviewer"]),
        (AssignmentKind::Report, &["reporter"]),
        (AssignmentKind::Execution, &["builder", "blue"]),
    ];
    for (kind, expected) in table {
        assert_eq!(kind.roles(), expected, "roles of {}", kind.as_str());
    }
}

// types.rs:49-51 (`allows`): membership in `roles`, case-sensitive, exact match only.
#[test]
fn allows_agrees_with_roles_and_is_exact_match() {
    let probe_roles = ["red", "re", "RED", "re ", "red-web", "reviewer", "chief", ""];
    for role in probe_roles {
        let expected = AssignmentKind::Probe.roles().contains(&role);
        assert_eq!(AssignmentKind::Probe.allows(role), expected, "probe allows {role:?}");
    }
    assert!(AssignmentKind::Probe.allows("red"));
    assert!(!AssignmentKind::Probe.allows("red-web"));
    assert!(!AssignmentKind::Probe.allows("RED"));
    assert!(AssignmentKind::Investigation.allows("researcher"));
    assert!(!AssignmentKind::Verification.allows("researcher"));
    assert!(!AssignmentKind::Report.allows("reviewer"));
    assert!(AssignmentKind::Execution.allows("blue"));
    assert!(!AssignmentKind::Execution.allows("red"));
}

// types.rs:54-61 (`is_production`): only Probe is production work.
#[test]
fn is_production_is_true_only_for_probe() {
    let table: [(AssignmentKind, bool); 5] = [
        (AssignmentKind::Probe, true),
        (AssignmentKind::Investigation, false),
        (AssignmentKind::Verification, false),
        (AssignmentKind::Report, false),
        (AssignmentKind::Execution, false),
    ];
    for (kind, expected) in table {
        assert_eq!(kind.is_production(), expected, "is_production of {}", kind.as_str());
    }
}

// types.rs:63-66 (`may_reference`): exhaustive over all five kinds. Only verification and report may cite earlier results.
#[test]
fn may_reference_table_is_exhaustive_over_all_kinds() {
    let table: [(AssignmentKind, bool); 5] = [
        (AssignmentKind::Probe, false),
        (AssignmentKind::Investigation, false),
        (AssignmentKind::Verification, true),
        (AssignmentKind::Report, true),
        (AssignmentKind::Execution, false),
    ];
    assert_eq!(table.len(), ALL_KINDS.len());
    for (kind, expected) in table {
        assert!(ALL_KINDS.contains(&kind));
        assert_eq!(kind.may_reference(), expected, "may_reference of {}", kind.as_str());
    }
}

// types.rs:63-66 plus the `is_production` / `roles` pair: an Execution (builder) assignment never references and is never production.
#[test]
fn execution_is_neither_production_nor_referencing() {
    assert!(!AssignmentKind::Execution.is_production());
    assert!(!AssignmentKind::Execution.may_reference());
    assert_eq!(AssignmentKind::Execution.roles(), &["builder", "blue"]);
}
