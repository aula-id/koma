//! The coding daemon's side of `/ultra` (design §12.1): where a chat's ultra room is, finishing a
//! wipe that was interrupted, and `RetireUltra`. Everything here is reachable only under the dev gate.

use std::path::Path;

use crate::room::lifecycle::{self, RetireCtx, RetireHost, EXIT_WAIT};
use crate::room::ultra::entry::{self, UltraMark};

/// Retire `room` of chat `parent_id` (whose session directory is `parent_dir` in bucket
/// `pwd_hash`) and switch to `next` (`None`: no switch). The single retire for the wipe, `koma
/// ultra retire` and SDK `room.retire`.
pub fn retire_room(parent_dir: &Path, pwd_hash: &str, room: &str, preset: &str, next: Option<&str>) -> Result<(), String> {
    let room_dir = crate::model::store::session_dir(pwd_hash, room).map_err(|e| e.to_string())?;
    let run_dir = crate::model::store::run_dir().ok();
    let ctx = RetireCtx { parent_dir, room_id: room, room_dir: &room_dir, preset, run_dir: run_dir.as_deref(), exit_wait: EXIT_WAIT };
    let host = RetireHost {
        stop_daemon: &|id| crate::app::runtime::stop_daemon_quiet(id),
        delete_registry_row: &|id| {
            let _ = crate::model::session_registry::delete_by_uuid(id);
        },
    };
    lifecycle::retire(&ctx, &host, next)
}

/// `RetireUltra{parent, room, next_preset, token}`: the client sends it after the room's
/// `WipeDone`. Refused unless the parent's marker says this very room is being wiped (or is the
/// remembered room), so it cannot delete a room the chat does not own.
pub fn retire_request(parent: &str, room: &str, next: Option<&str>) -> Result<(), String> {
    let (parent_dir, pwd_hash) = lifecycle::parent_dir_of(parent)?;
    let mark = entry::read_mark(&parent_dir).ok_or_else(|| "this chat has no ultra room".to_string())?;
    if mark.wiping.as_deref() != Some(room) && mark.room != room {
        return Err("that room does not belong to this chat".into());
    }
    let next = next.or(mark.next.as_deref()).filter(|n| entry::is_preset(n));
    retire_room(&parent_dir, &pwd_hash, room, &mark.preset, next)
}

/// Before anything opens, finish a wipe a crash left half done (`wiping` in the marker).
pub fn finish_pending_wipe(parent_dir: &Path, pwd_hash: &str, mark: &UltraMark) -> Result<(), String> {
    let Some(room) = mark.wiping.as_deref() else { return Ok(()) };
    retire_room(parent_dir, pwd_hash, room, &mark.preset, mark.next.as_deref())
}

/// What `/ultra` does for the chat in `parent_dir`: the remembered preset (`Some`) to open, or
/// `None` for the picker. A pending wipe is completed first.
pub fn resolve_entry(parent_dir: &Path, pwd_hash: &str) -> Result<Option<String>, String> {
    let Some(mark) = entry::read_mark(parent_dir) else { return Ok(None) };
    if mark.wiping.is_some() {
        finish_pending_wipe(parent_dir, pwd_hash, &mark)?;
        return Ok(entry::read_mark(parent_dir).map(|m| m.preset));
    }
    Ok(Some(mark.preset))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("koma-uentry-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn no_marker_means_the_picker_and_a_marker_means_straight_in() {
        let dir = tmp("resolve");
        assert_eq!(resolve_entry(&dir, "h"), Ok(None));
        entry::write_mark(&dir, "ultracode", "r1").unwrap();
        assert_eq!(resolve_entry(&dir, "h"), Ok(Some("ultracode".to_string())));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
