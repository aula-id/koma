//! Parity pins (M1): freeze today's security-room behaviour before it moves
//! behind PresetPolicy. Tests only.

#[allow(unused_imports)]
use super::*;

// models.rs:256-258 (`lane_exists`): chief has no Work lane, clerk has no Chat lane, every other avatar has both.
#[test]
fn lane_exists_matrix_for_chief_clerk_and_others() {
    let table: [(&str, LaneKind, bool); 6] = [
        ("chief", LaneKind::Chat, true),
        ("chief", LaneKind::Work, false),
        ("clerk", LaneKind::Chat, false),
        ("clerk", LaneKind::Work, true),
        ("red", LaneKind::Chat, true),
        ("red", LaneKind::Work, true),
    ];
    for (avatar, lane, expected) in table {
        assert_eq!(lane_exists(avatar, lane), expected, "lane_exists({avatar}, {lane:?})");
    }
}

// models.rs:256-258: any avatar that is not exactly "chief" or "clerk" keeps both lanes, including look-alike names (the match is case-sensitive and exact).
#[test]
fn lane_exists_keeps_both_lanes_for_other_and_lookalike_avatars() {
    for avatar in ["re", "builder", "blue", "reviewer", "reporter", "researcher", "CHIEF", "Clerk", "chief ", "clerks", ""] {
        assert!(lane_exists(avatar, LaneKind::Chat), "{avatar:?} chat lane");
        assert!(lane_exists(avatar, LaneKind::Work), "{avatar:?} work lane");
    }
}
