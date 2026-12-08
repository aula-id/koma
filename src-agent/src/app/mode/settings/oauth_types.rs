//! [`OAuthFlowState`]: the in-progress state machine for the `/settings` OAuth
//! submenu's connect flow (Codex browser login, Codex pasted token, or Kilo
//! Code device login).

use crate::model::app_config::OAuthProvider;

/// Where the OAuth "connect" flow currently is. Lives on [`super::SettingsState`]
/// as `oauth_flow`; `Idle` means the OAuth category screen shows the plain
/// connection list (no overlay).
#[derive(Debug, Clone, PartialEq)]
pub enum OAuthFlowState {
    /// No flow in progress — the connection list/`[+connect]` screen.
    Idle,
    /// A flow was just started (`Action::OAuthStart`) but the background task
    /// hasn't reported its first event yet (no URL/code to show). Transitional —
    /// swapped for `CodexWait`/`KiloWait` the moment the corresponding
    /// [`crate::service::oauth::OAuthEvent`] lands. `provider` carries the
    /// chosen provider so the view can render the correct title/port.
    Starting { provider: OAuthProvider },
    /// "ClaudeAI (Plan)" detect is running (`Action::ClaudeSubConnect`): locating
    /// the claude CLI, checking its version and its `auth status`. Not an OAuth
    /// flow (no browser, no token); projected to the wire as `starting` with
    /// provider `claudesub` so every client renders it like a starting login.
    Detecting,
    /// Provider picker cursor. Row meaning comes from [`OAUTH_PICKS`] (one shared
    /// table for every picker, its snapshot and both key handlers).
    Pick(usize),
    /// Browser-based flow: the loopback listener is up and `url` is the
    /// authorization URL (shown so the user can copy it if the browser didn't
    /// open). Shared by Codex, Claude, Koma, and Command Code browser flows —
    /// `provider` determines the title and port. `frame` drives the braille
    /// spinner, advanced once per tick. `copied` flips to `true` after a
    /// successful `c` (copy-url) press, so the view can show a one-shot
    /// confirmation line.
    CodexWait {
        provider: OAuthProvider,
        url: String,
        frame: u8,
        copied: bool,
    },
    /// Codex manual flow: the user is typing/pasting a raw access token.
    /// `provider` tracks which provider the paste is for (Codex or CommandCode)
    /// so the handler builds the correct conn type.
    CodexPaste {
        input: String,
        provider: OAuthProvider,
    },
    /// Device flow: waiting for the user to approve `user_code` at
    /// `verification_url`. Shared by Kilo Code and xAI device flows —
    /// `provider` determines the title. `frame` drives the braille spinner.
    /// `copied` flips to `true` after a successful `c` (copy-url) press.
    KiloWait {
        provider: OAuthProvider,
        user_code: String,
        verification_url: String,
        frame: u8,
        copied: bool,
    },
    /// The flow failed; `String` is the human-readable reason. Enter/Esc dismiss
    /// back to `Idle`.
    Failed(String),
}

/// What Enter on one provider-picker row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthPick {
    /// Start that provider's browser/device/callback flow (`Action::OAuthStart`).
    Start(OAuthProvider),
    /// Open the paste-token screen for that provider.
    Paste(OAuthProvider),
    /// "ClaudeAI (Plan)": run the claude CLI detect, then ensure the keyless
    /// provider conn (`Action::ClaudeSubConnect`). Not an OAuth provider. No row
    /// carries it off macOS and Linux.
    #[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
    ClaudeSub,
}

/// The ONE provider-picker table: row label + Enter action, in navigation order.
/// Shared by the `/settings` OAuth picker, the onboarding wizard, both key
/// handlers and the snapshot (`OAuthFlowSnapshot.options`), so indices can't drift.
///
/// The "ClaudeAI (Plan)" row exists on macOS and Linux only
/// ([`crate::service::claude_sub::SUPPORTED`]).
pub const OAUTH_PICKS: [(&str, OAuthPick); 8 + crate::service::claude_sub::SUPPORTED as usize] = [
    ("Codex", OAuthPick::Start(OAuthProvider::Codex)),
    ("Kilo Code", OAuthPick::Start(OAuthProvider::Kilocode)),
    ("koma.run", OAuthPick::Start(OAuthProvider::KomaRun)),
    ("xAI", OAuthPick::Start(OAuthProvider::Xai)),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    (crate::service::claude_sub::PICKER_LABEL, OAuthPick::ClaudeSub),
    (
        crate::service::claude_sub::CREDIT_LABEL,
        OAuthPick::Start(OAuthProvider::ClaudeAI),
    ),
    ("Command Code", OAuthPick::Start(OAuthProvider::CommandCode)),
    ("Codex (paste token)", OAuthPick::Paste(OAuthProvider::Codex)),
    (
        "Command Code (paste key)",
        OAuthPick::Paste(OAuthProvider::CommandCode),
    ),
];

/// Row labels of [`OAUTH_PICKS`], in order.
pub const OAUTH_OPTIONS: [&str; OAUTH_PICKS.len()] = {
    let mut out = [""; OAUTH_PICKS.len()];
    let mut i = 0;
    while i < OAUTH_PICKS.len() {
        out[i] = OAUTH_PICKS[i].0;
        i += 1;
    }
    out
};

/// Index of the last picker row (the cursor clamp).
pub const OAUTH_LAST: usize = OAUTH_PICKS.len() - 1;

/// The Enter action of picker row `cursor` (`None` past the end).
pub fn oauth_pick(cursor: usize) -> Option<OAuthPick> {
    OAUTH_PICKS.get(cursor).map(|(_, pick)| *pick)
}

/// The picker row of `provider`'s paste-token option (where Esc on the paste
/// screen returns to). Falls back to the first paste row.
pub fn oauth_paste_row(provider: OAuthProvider) -> usize {
    OAUTH_PICKS
        .iter()
        .position(|(_, pick)| *pick == OAuthPick::Paste(provider))
        .or_else(|| {
            OAUTH_PICKS
                .iter()
                .position(|(_, pick)| matches!(pick, OAuthPick::Paste(_)))
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod picks_tests {
    use super::*;

    #[test]
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn table_has_no_plan_row_off_macos_and_linux() {
        assert!(OAUTH_PICKS.iter().all(|(_, p)| *p != OAuthPick::ClaudeSub));
        assert!(OAUTH_OPTIONS.iter().all(|l| !l.starts_with("ClaudeAI (Plan)")));
        let credit = OAUTH_OPTIONS.iter().position(|l| *l == "ClaudeAI (Credit)").unwrap();
        assert_eq!(OAUTH_OPTIONS[credit - 1], "xAI");
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn table_lists_plan_before_credit_and_labels_match() {
        assert_eq!(OAUTH_OPTIONS.len(), OAUTH_PICKS.len());
        let plan = OAUTH_OPTIONS
            .iter()
            .position(|l| l.starts_with("ClaudeAI (Plan)"))
            .unwrap();
        let credit = OAUTH_OPTIONS
            .iter()
            .position(|l| *l == "ClaudeAI (Credit)")
            .unwrap();
        assert_eq!(credit, plan + 1);
        assert_eq!(OAUTH_OPTIONS[plan - 1], "xAI");
        assert_eq!(OAUTH_OPTIONS[credit + 1], "Command Code");
        assert_eq!(oauth_pick(plan), Some(OAuthPick::ClaudeSub));
        assert_eq!(
            oauth_pick(credit),
            Some(OAuthPick::Start(OAuthProvider::ClaudeAI))
        );
        assert!(oauth_pick(OAUTH_LAST + 1).is_none());
        assert!(OAUTH_OPTIONS.iter().all(|l| !l.contains("Claude Code")));
    }

    #[test]
    fn paste_rows_resolve_per_provider() {
        assert_eq!(
            oauth_pick(oauth_paste_row(OAuthProvider::Codex)),
            Some(OAuthPick::Paste(OAuthProvider::Codex))
        );
        assert_eq!(
            oauth_pick(oauth_paste_row(OAuthProvider::CommandCode)),
            Some(OAuthPick::Paste(OAuthProvider::CommandCode))
        );
    }
}
