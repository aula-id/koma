//! The `/ultra` command (dev gate): ask the OpenTUI client to open the preset picker or the
//! remembered room. The parser yields `Command::Ultra` only under the gate.

use anyhow::Result;

use crate::app::state::AppState;

/// `/ultra` hands this chat to a room. With a remembered preset (`<parent>/ultra.toml`) the client
/// opens it straight in; with none it opens the picker. A wipe an earlier crash left half done is
/// finished first.
pub(super) fn handle_ultra(state: &mut AppState) -> Result<()> {
    let Some((dir, pwd_hash)) = state.rest.fg().session.as_ref().map(|s| (s.path.clone(), s.pwd_hash.clone())) else {
        state.rest.fg_mut().status = "/ultra needs an open chat".into();
        return Ok(());
    };
    match crate::app::runtime::ultra_entry::resolve_entry(&dir, &pwd_hash) {
        Ok(preset) => {
            state.rest.fg_mut().status = "/ultra is not part of legacy".into();
            state.rest.ultra_handoff_pending = Some((preset, false));
        }
        Err(e) => state.rest.fg_mut().status = format!("Could not finish the earlier wipe: {e}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::mode::Mode;

    fn state_in(dir: &std::path::Path) -> AppState {
        let mut state = AppState::new(Mode::Chat);
        state.rest.fg_mut().session = Some(crate::model::session::Session::new(
            "parent".into(),
            dir.to_path_buf(),
            "hash".into(),
            Default::default(),
            crate::model::conversation::Conversation::new(""),
        ));
        state
    }

    fn tmp(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("koma-cmd-ultra-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn without_a_marker_the_picker_opens_and_with_one_the_remembered_room_does() {
        let dir = tmp("handoff");
        let mut state = state_in(&dir);
        handle_ultra(&mut state).unwrap();
        assert_eq!(state.rest.ultra_handoff_pending, Some((None, false)), "no marker: the picker");
        state.rest.ultra_handoff_pending = None;
        crate::room::ultra::entry::write_mark(&dir, "ultracode", "r1").unwrap();
        handle_ultra(&mut state).unwrap();
        assert_eq!(state.rest.ultra_handoff_pending, Some((Some("ultracode".to_string()), false)));
        assert_eq!(state.rest.fg().status, "/ultra is not part of legacy");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/security` is today's flow, byte for byte: the same status line, the same flag, and nothing
    /// of /ultra is touched. Whether or not the dev gate is on, the command parses the same.
    #[test]
    fn security_is_todays_flow_and_never_touches_ultra() {
        for gate in [false, true] {
            assert_eq!(crate::controller::command::parse_with("/security", gate), crate::controller::command::Command::Security);
        }
        let mut state = AppState::new(Mode::Chat);
        super::super::security::handle_security(&mut state).unwrap();
        assert_eq!(state.rest.fg().status, "/security is not part of legacy");
        assert!(state.rest.secure_handoff_pending);
        assert_eq!(state.rest.ultra_handoff_pending, None);
    }

    #[test]
    fn ultra_is_an_ordinary_unknown_command_without_the_gate_and_not_in_the_palette() {
        use crate::controller::command::{palette_matches_with, parse_with, Command};
        assert_eq!(parse_with("/ultra", false), Command::Unknown("ultra".into()));
        assert_eq!(parse_with("/ULTRA now", false), Command::Unknown("ultra".into()));
        assert_eq!(parse_with("/ultra", true), Command::Ultra);
        assert!(palette_matches_with("/ul", false).is_empty());
        assert!(palette_matches_with("/ul", true).iter().any(|(n, _)| *n == "/ultra"));
        // the shipping list is untouched: /security stays in it either way
        assert!(palette_matches_with("/sec", false).iter().any(|(n, _)| *n == "/security"));
        assert!(!crate::controller::command::COMMANDS.iter().any(|(n, _)| *n == "/ultra"));
    }

    #[test]
    fn without_the_gate_the_snapshots_carry_nothing_of_ultra() {
        assert!(!crate::room::ultra::entry::dev_gate(), "tests run without KOMA_ULTRA_DEV");
        let state = state_in(&tmp("snap"));
        assert!(crate::ipc::snapshot::projection::ultra::preset_cards(&state).is_empty());
        let (mark, plan) = crate::ipc::snapshot::projection::ultra::session_fields(state.rest.fg(), &state.rest.config);
        assert_eq!((mark, plan), (None, false));
    }
}
