//! Key handler for the guided provider onboarding wizard (`Mode::OnboardProvider`).
//!
//! Two steps:
//!
//! - `Login` mirrors the `/settings` OAuth connect-flow routing
//!   ([`handle_oauth_flow`](super::settings)) but is bound to
//!   [`OnboardProviderState`] and emits the SAME generic OAuth actions
//!   (`OAuthStart` / `OAuthPaste` / `OAuthCancel` / `OAuthCopyUrl` / `OAuthOpenUrl`).
//!   There is no idle "connections list" here, so Esc on the provider picker backs
//!   out to the chooser ([`Action::OnboardProviderBack`]) instead.
//! - `ModelSelect` is a model omnisearch over the signed-in provider's catalogue
//!   (`candidate_model_ids`); Enter commits the highlighted (or raw-typed) id via
//!   [`Action::OnboardProviderSaveModel`].

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::Action;
use crate::app::mode::onboard_provider::{
    candidate_model_ids, OnboardProviderState, OnboardProviderStep,
};
use crate::app::mode::settings::{OAuthFlowState, OAuthPick};
use crate::app::state::AppStateRest;
use crate::model::app_config::OAuthProvider;

/// Handle a key press while the guided provider wizard is active.
pub fn handle_onboard_provider(
    s: &mut OnboardProviderState,
    rest: &mut AppStateRest,
    key: KeyEvent,
) -> Action {
    match s.step {
        OnboardProviderStep::Login => handle_login(s, key),
        OnboardProviderStep::ModelSelect => handle_model_select(s, rest, key),
    }
}

/// Login step: reuse the OAuth connect-flow key routing (spinner/paste/failed/pick),
/// but Esc on the picker backs out to the chooser (no idle connections list here).
fn handle_login(s: &mut OnboardProviderState, key: KeyEvent) -> Action {
    match s.oauth_flow.clone() {
        OAuthFlowState::Detecting => match key.code {
            KeyCode::Esc => Action::OAuthCancel,
            _ => Action::None,
        },
        OAuthFlowState::Starting { .. }
        | OAuthFlowState::CodexWait { .. }
        | OAuthFlowState::KiloWait { .. } => match key.code {
            KeyCode::Esc => Action::OAuthCancel,
            KeyCode::Char('c') => Action::OAuthCopyUrl,
            KeyCode::Char('o') => Action::OAuthOpenUrl,
            _ => Action::None,
        },
        // `Idle` shouldn't occur mid-Login; treat it like the picker defensively.
        OAuthFlowState::Idle => match key.code {
            KeyCode::Esc => Action::OnboardProviderBack,
            _ => {
                s.oauth_flow = OAuthFlowState::Pick(0);
                Action::None
            }
        },
        OAuthFlowState::Pick(cursor) => match key.code {
            KeyCode::Esc => Action::OnboardProviderBack,
            KeyCode::Up => {
                s.pick_up();
                Action::None
            }
            KeyCode::Down => {
                s.pick_down();
                Action::None
            }
            KeyCode::Enter => match crate::app::mode::settings::oauth_pick(cursor) {
                Some(OAuthPick::Start(provider)) => Action::OAuthStart(provider),
                Some(OAuthPick::ClaudeSub) => Action::ClaudeSubConnect,
                Some(OAuthPick::Paste(provider)) => {
                    s.oauth_flow = OAuthFlowState::CodexPaste {
                        input: String::new(),
                        provider,
                    };
                    Action::None
                }
                // Fallback: switch to the paste-token screen (no task).
                None => {
                    s.oauth_flow = OAuthFlowState::CodexPaste {
                        input: String::new(),
                        provider: OAuthProvider::Codex,
                    };
                    Action::None
                }
            },
            _ => Action::None,
        },
        OAuthFlowState::CodexPaste { input, provider } => match key.code {
            // Discard the draft, back to the provider picker (on the paste-token row).
            KeyCode::Esc => {
                s.oauth_flow =
                    OAuthFlowState::Pick(crate::app::mode::settings::oauth_paste_row(provider));
                Action::None
            }
            KeyCode::Enter => {
                if input.trim().is_empty() {
                    Action::None
                } else {
                    Action::OAuthPaste {
                        provider,
                        token: input,
                    }
                }
            }
            KeyCode::Backspace => {
                s.paste_backspace();
                Action::None
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                s.paste_push_char(c);
                Action::None
            }
            _ => Action::None,
        },
        OAuthFlowState::Failed(_) => match key.code {
            // Dismiss the failure back to the provider picker to retry.
            KeyCode::Enter | KeyCode::Esc => {
                s.oauth_flow = OAuthFlowState::Pick(0);
                Action::None
            }
            _ => Action::None,
        },
    }
}

/// ModelSelect step: type-to-filter omnisearch over the signed-in provider's
/// catalogue; Up/Down move the highlight; Enter commits; Esc returns to Login.
fn handle_model_select(
    s: &mut OnboardProviderState,
    rest: &mut AppStateRest,
    key: KeyEvent,
) -> Action {
    // Filtered candidate ids for the CURRENT query. Owned (no borrow held after), so
    // the mutating arms below can freely touch `s` and `rest`.
    let ids = candidate_model_ids(
        s.provider,
        s.plan,
        &s.query,
        rest.models_cache.as_deref().unwrap_or(&[]),
        rest.models_cache_endpoint.as_deref(),
    );
    match key.code {
        // Back to the Login step (re-pick / re-login the provider).
        KeyCode::Esc => {
            s.step = OnboardProviderStep::Login;
            s.oauth_flow = OAuthFlowState::Pick(0);
            s.query.clear();
            s.result_sel = 0;
            Action::None
        }
        KeyCode::Up => {
            s.result_up();
            Action::None
        }
        KeyCode::Down => {
            s.result_down(ids.len().saturating_sub(1));
            Action::None
        }
        KeyCode::Enter => {
            let sel = s.result_sel.min(ids.len().saturating_sub(1));
            match ids.get(sel) {
                Some(id) => Action::OnboardProviderSaveModel(id.clone()),
                // No-trap fallback (empty / not-yet-fetched cache): commit the raw
                // typed id when non-empty, mirroring the settings omnisearch.
                None => {
                    let typed = s.query.trim().to_string();
                    if typed.is_empty() {
                        Action::None
                    } else {
                        Action::OnboardProviderSaveModel(typed)
                    }
                }
            }
        }
        KeyCode::Backspace => {
            s.backspace_query();
            Action::None
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            s.push_query_char(c);
            Action::None
        }
        _ => Action::None,
    }
}

#[cfg(test)]
mod picker_tests {
    use super::*;
    use crate::app::mode::settings::OAUTH_OPTIONS;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn row(prefix: &str) -> usize {
        OAUTH_OPTIONS
            .iter()
            .position(|l| l.starts_with(prefix))
            .unwrap()
    }

    #[test]
    fn plan_and_credit_rows_dispatch_their_own_actions() {
        let mut s = OnboardProviderState::new();
        // The Plan row exists on macOS and Linux only.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            s.oauth_flow = OAuthFlowState::Pick(row("ClaudeAI (Plan)"));
            assert!(matches!(
                handle_login(&mut s, key(KeyCode::Enter)),
                Action::ClaudeSubConnect
            ));
        }
        s.oauth_flow = OAuthFlowState::Pick(row("ClaudeAI (Credit)"));
        assert!(matches!(
            handle_login(&mut s, key(KeyCode::Enter)),
            Action::OAuthStart(OAuthProvider::ClaudeAI)
        ));
        s.oauth_flow = OAuthFlowState::Pick(row("Command Code (paste"));
        assert!(matches!(handle_login(&mut s, key(KeyCode::Enter)), Action::None));
        assert!(matches!(
            s.oauth_flow,
            OAuthFlowState::CodexPaste {
                provider: OAuthProvider::CommandCode,
                ..
            }
        ));
        // Esc on the paste screen lands back on ITS row.
        handle_login(&mut s, key(KeyCode::Esc));
        assert_eq!(s.oauth_flow, OAuthFlowState::Pick(row("Command Code (paste")));
    }

    #[test]
    fn detecting_only_cancels() {
        let mut s = OnboardProviderState::new();
        s.oauth_flow = OAuthFlowState::Detecting;
        assert!(matches!(
            handle_login(&mut s, key(KeyCode::Esc)),
            Action::OAuthCancel
        ));
        assert!(matches!(
            handle_login(&mut s, key(KeyCode::Char('c'))),
            Action::None
        ));
    }

    #[test]
    fn cursor_clamps_at_the_last_row() {
        let mut s = OnboardProviderState::new();
        for _ in 0..20 {
            s.pick_down();
        }
        assert_eq!(s.oauth_flow, OAuthFlowState::Pick(OAUTH_OPTIONS.len() - 1));
    }
}
