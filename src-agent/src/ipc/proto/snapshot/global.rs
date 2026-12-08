// ─── mode-independent global UI state + stage-2 core interactive mode payloads ─

use serde::{Deserialize, Serialize};

use crate::ipc::proto::ModeSnapshot;

use super::connector::OAuthFlowSnapshot;

/// One project `.mcp.json` server and whether the user approved it (`approved`,
/// `pending` or `changed`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpProjectServerSnapshot {
    pub entry: crate::model::app_config::McpServerEntry,
    pub approval: String,
}

/// The foreground session's project `.mcp.json`: its path, a read error if any, and rows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpProjectSnapshot {
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub servers: Vec<McpProjectServerSnapshot>,
}

/// Projection of the mode-independent, NON-session global UI state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct GlobalSnapshot {
    pub input: String,
    pub cursor: usize,
    pub scroll: u16,
    pub follow: bool,
    pub status: String,
    pub work_elapsed_ms: Option<u64>,
    pub theme: String,
    pub accent: String,
    /// Active palette registry name (see `view::theme::PALETTES`). Projected verbatim
    /// like `accent`; the thin client rebuilds its palette from this.
    pub palette: String,
    pub mode: ModeSnapshot,
    pub toast: Option<(String, String)>,
    #[serde(default)]
    pub toast_event_id: Option<String>,
    #[serde(default)]
    pub toast_session: Option<String>,
    pub models_cache: Option<Vec<crate::dto::openrouter::ModelInfo>>,
    pub models_cache_endpoint: Option<String>,
    pub models_cache_failed: Option<String>,
    /// GLOBAL config catalogue projected authoritatively for the native-React GUI's
    /// Connector + MCP panels (the daemon owns `AppConfig`; a thin client can't read
    /// `config.json`). `providers`/`config_models`/`mcp_servers` mirror
    /// `AppConfig.{providers,models,mcp_servers}`; `session_models` is the foreground
    /// session's per-session model override layer (`settings.session_models`, the
    /// "local" scope). The GUI host derives a `Config` push envelope from these; a
    /// change to any of them forces a full snapshot (see `ipc::snapshot::diff`). The
    /// TUI client ignores these fields (its Agents view rebuilds a keyless catalogue
    /// separately), so they add wire data only, no shadow behaviour change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<crate::model::app_config::ProviderConn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_models: Vec<crate::model::app_config::ModelEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_configured: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub session_models: Vec<crate::model::app_config::ModelEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<crate::model::app_config::McpServerEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_project: Option<McpProjectSnapshot>,
    /// OAuth-backed connection UUID catalogue (`AppConfig.oauth_conns` — Codex/Kilo/xAI/
    /// ClaudeAI logins), mirrored alongside `providers` so a Main-role model bound to
    /// an OAuth connection (rather than a `providers` entry) resolves as usable the
    /// same way `resolve_role` does. Read by [`crate::app::runtime::client::project_config`]'s
    /// `needs_onboarding` projection gate — without it, an OAuth-only Main model looked
    /// unusable and the GUI bounced back to onboarding on every launch/save. UUIDs only
    /// (never the full `OAuthConn`) — the struct carries plaintext access/refresh/id
    /// tokens that must never hit the wire.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oauth_conn_uuids: Vec<String>,
    /// The `/ultra` picker's rows, built from the compiled preset ids and the embedded manifests.
    /// Filled only under the dev gate; absent from the wire otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ultra_presets: Vec<crate::room::ultra::entry::PresetCard>,
    pub agent_viewer: Option<usize>,
    pub agent_viewer_scroll: u16,
    pub agent_viewer_follow: bool,
    pub subagents_open: bool,
    pub subagent_sel: usize,
    pub palette_sel: usize,
    /// Highlighted row in the pending follow-ups list (index into session
    /// `pending_steer`). Mirrored like `palette_sel` so Up/Down moves the
    /// client highlight without waiting on a separate channel.
    #[serde(default)]
    pub pending_steer_sel: usize,
    /// Whether the follow-ups list currently owns Up/Down/Enter/Esc.
    #[serde(default)]
    pub pending_steer_focus: bool,
    pub pending_attachments: Vec<crate::dto::chat::Attachment>,
    pub file_palette: Option<Vec<String>>,
    /// Slash-command matches for the thin client. Empty unless the draft is a
    /// `/` name with no arguments yet. Filled by `command::palette_matches`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_palette: Vec<(String, String)>,
    pub agent_mode: String,
    /// SDLC phase when mode is sdlc: assess|execute|integrate|done. Optional for back-compat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_phase: Option<String>,
    /// Approved mission goal when in SDLC with a mission on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_goal: Option<String>,
    /// Mission branch (intent or bound) for header/clients when in SDLC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_branch: Option<String>,
    /// Count of open graph nodes (not done/cancelled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_open: Option<usize>,
    /// Count of sealed (done) graph nodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_sealed: Option<usize>,
    /// Latest published koma version when newer than the running one (for the
    /// header update badge), else None. Projected from the daemon's version check.
    pub latest_version: Option<String>,
    #[serde(default)]
    pub current_version: String,
}

/// The composer-picker and sub-agent panel/viewer globals of a [`GlobalSnapshot`],
/// replaced wholesale by the client (`StateDelta::GlobalPatch`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GlobalPatch {
    #[serde(default)]
    pub palette_sel: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_palette: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_palette: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_attachments: Vec<crate::dto::chat::Attachment>,
    #[serde(default)]
    pub subagents_open: bool,
    #[serde(default)]
    pub subagent_sel: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_viewer: Option<usize>,
    #[serde(default)]
    pub agent_viewer_scroll: u16,
    #[serde(default)]
    pub agent_viewer_follow: bool,
    #[serde(default)]
    pub pending_steer_sel: usize,
    #[serde(default)]
    pub pending_steer_focus: bool,
}

impl GlobalPatch {
    /// The patch group of `g`.
    pub fn of(g: &GlobalSnapshot) -> Self {
        Self {
            palette_sel: g.palette_sel,
            file_palette: g.file_palette.clone(),
            command_palette: g.command_palette.clone(),
            pending_attachments: g.pending_attachments.clone(),
            subagents_open: g.subagents_open,
            subagent_sel: g.subagent_sel,
            agent_viewer: g.agent_viewer,
            agent_viewer_scroll: g.agent_viewer_scroll,
            agent_viewer_follow: g.agent_viewer_follow,
            pending_steer_sel: g.pending_steer_sel,
            pending_steer_focus: g.pending_steer_focus,
        }
    }
}

// -- mode payload projections (stage 2: core interactive modes) ----------------

/// A serde-safe projection of the first-run connection chooser (`Mode::Onboard`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct OnboardSnapshot {
    pub cursor: usize,
}

/// A serde-safe projection of the guided provider onboarding wizard
/// (`Mode::OnboardProvider`).
///
/// The filtered model ids are projected in the same order used by the daemon's
/// input handler. Thin clients must not infer OAuth membership from a native cache.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct OnboardProviderSnapshot {
    /// Authoritative filtered model ids; clients must not recreate OAuth catalogues.
    #[serde(default)]
    pub results: Vec<String>,
    /// Wire token for the active step: `"login"` | `"model_select"`.
    pub step: String,
    /// The reused OAuth connect-flow state (picker / wait / paste / failed).
    pub oauth_flow: OAuthFlowSnapshot,
    /// The just-created connection's uuid (set on login success).
    pub new_conn_uuid: String,
    /// Signed-in provider wire token: `Some("codex"|"kilocode"|"xai")`, `None` pre-login.
    pub provider: Option<String>,
    /// Model omnisearch query.
    pub query: String,
    /// Highlighted row in the filtered model list.
    pub result_sel: usize,
}

/// A serde-safe projection of the first-run setup wizard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct KeyInputSnapshot {
    #[serde(default)]
    pub editing: bool,

    #[serde(default)]
    pub results: Vec<String>,
    pub step: usize,
    pub field: usize,
    pub endpoint: String,
    pub api_key: String,
    pub model: String,
    pub query: String,
    pub result_sel: usize,
    pub first_run: bool,
    pub from_picker: bool,
}

/// A serde-safe projection of the startup warming splash.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct LoadingSnapshot {
    pub elapsed_ms: u64,
    pub frame: u64,
    pub workspace: WarmStatusWire,
    pub awareness: WarmStatusWire,
}

/// A serde-safe mirror of WarmStatus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub enum WarmStatusWire {
    Pending,
    Running,
    Done(String),
    Skipped,
    Failed,
}

/// A serde-safe projection of one COOKING row in the session hub.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct CookingEntrySnapshot {
    pub name: String,
    pub kind: String,
    pub working: bool,
    pub is_foreground: bool,
    /// The session's UUID, used by the client-side confirm bar to resolve the armed
    /// target by identity. `None` for the synthetic `[+ new session]` row. Added so
    /// the client renderer can search `cooking` by `session_id` (matching the daemon
    /// handler's identity-based `pending_kill`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// If this session is on a remote host, its display name. `None` for local sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_host: Option<String>,
}

/// A serde-safe projection of one HISTORY row in the session hub.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct HistoryEntrySnapshot {
    pub name: String,
    pub last_active_secs: u64,
}

/// A serde-safe projection of the two-pane session hub.
///
/// `history` carries the ALREADY-FILTERED rows (the daemon projects only the rows
/// matching `history_query`), so `history_selected` indexes straight into it on the
/// client. `pending_kill` carries the targeted session's UUID (identity-based, not an
/// index), so the client's confirm bar resolves the target by searching `cooking` for
/// a matching `session_id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct SessionHubSnapshot {
    #[serde(default)]
    pub pending_delete: Option<String>,
    pub cooking: Vec<CookingEntrySnapshot>,
    pub history: Vec<HistoryEntrySnapshot>,
    pub focus_cooking: bool,
    pub cooking_selected: usize,
    pub history_selected: usize,
    pub history_query: String,
    pub pending_kill: Option<String>,
}
