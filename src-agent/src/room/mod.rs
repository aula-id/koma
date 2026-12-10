//! Secure room: the Orpheus-style coordinated room (Chief, lanes, shelf, clerk).
//!
//! Design notes: `/Users/agungnd/Projects/retas/koma-orpheus/*.md` and the approved plan.
//! This module is isolated from the coding chat: nothing under `app/` or `tool/`
//! imports it, and it only reads the registry files under `src-misc/ultra/presets`.
//!
//! The pieces land in stages, so items stay unused in the binary until the
//! secure daemon is wired in.
#![allow(dead_code)]

pub mod actor;
pub mod browse;
pub mod clerk;
pub mod cli;
pub mod daemon;
pub mod git;
pub mod heavy;
pub mod hello;
pub mod lane;
pub mod ledger;
pub mod lifecycle;
pub mod oracle;
pub mod policy;
pub mod registry;
pub mod shelf;
pub mod trajectory;
pub mod transition;
pub mod types;
pub mod ultra;
pub mod wire;
pub mod work;

/// Where a session keeps the room's database: `<session dir>/room.sqlite`.
/// The shelf and the work tables share this one file.
pub fn room_db_path(session_dir: &std::path::Path) -> std::path::PathBuf {
    session_dir.join("room.sqlite")
}

/// The session id of the secure room opened from coding session `parent`: the
/// UUID v5 (OID namespace) of `"secure-room:" + parent`, in simple (no-hyphen)
/// form. The terminal derives the same id in `roomSessionId` (`src-term/src/paths.ts`),
/// so a room started from either side lands in the same session.
pub fn room_session_id(parent: &str) -> String {
    let name = format!("secure-room:{parent}");
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, name.as_bytes())
        .simple()
        .to_string()
}

/// The session id of the ultra room of `preset` opened from coding session `parent`: the UUID v5
/// (OID namespace) of `"ultra:" + preset + ":" + parent`, in simple form (design §7.9). The terminal
/// derives the same id in `ultraRoomId` (`src-term/src/paths.ts`); both sides pin the same literals.
pub fn ultra_room_id(parent: &str, preset: &str) -> String {
    let name = format!("ultra:{preset}:{parent}");
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, name.as_bytes())
        .simple()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::{room_session_id, ultra_room_id};

    /// Pinned in `src-term/src/paths.test.ts` with the same literals.
    #[test]
    fn ultra_room_ids_match_the_terminal_derivation() {
        let parent = "0123456789abcdef0123456789abcdef";
        let ids: Vec<String> = ["casual", "ultracode", "security"].iter().map(|p| ultra_room_id(parent, p)).collect();
        assert_eq!(ids[0], "200380da86f6586abd285885eb13e5ea");
        assert_eq!(ids[1], "6b574b22d1bf510c878fbe4b6b8dcc63");
        assert_eq!(ids[2], "b0d36506b8265305be2230661918edbb");
        assert_eq!(ultra_room_id("parent", "casual"), "86296b7df3ae591285da2d26f9f0149e");
        assert_ne!(ultra_room_id(parent, "security"), room_session_id(parent));
    }

    /// Values computed by `roomSessionId` in `src-term/src/paths.ts`; both sides
    /// must keep producing them.
    #[test]
    fn room_session_id_matches_terminal_derivation() {
        assert_eq!(
            room_session_id("0123456789abcdef0123456789abcdef"),
            "1cd5bb4cb5e553e58e48d7af38d06b6e"
        );
        assert_eq!(room_session_id("parent"), "1cfeabde529a5e938c6323c4b9cd866b");
    }
}
