// ─── /settings dashboard + stage-3 secondary full-screen view payloads ────────

use serde::{Deserialize, Serialize};

use super::connector::{
    ModelDraftSnapshot, ModelModalSnapshot, OAuthDraftSnapshot, OAuthFlowSnapshot,
    ProviderDraftSnapshot, ProviderModalSnapshot,
};

/// A serde-safe projection of the filesystem directory picker overlay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct PathPickerSnapshot {
    pub query: String,
    pub matches: Vec<String>,
    pub sel: usize,
    pub replace_idx: Option<usize>,
}

/// A serde-safe projection of the /settings dashboard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct SettingsSnapshot {
    #[serde(default)]
    pub model_editing: bool,
    #[serde(default)]
    pub provider_editing: bool,

    #[serde(default)]
    pub model_provider_cursor: Option<usize>,
    #[serde(default)]
    pub model_provider_choices: Vec<ModelProviderChoice>,

    #[serde(default)]
    pub model_loading: bool,
    #[serde(default)]
    pub model_error: Option<String>,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub confirm_leave: bool,
    #[serde(default)]
    pub leave_selected: usize,
    #[serde(default)]
    pub saved_palette: String,
    /// Conditional form fields and filtered catalogue in daemon navigation order.
    #[serde(default)]
    pub model_fields: Vec<String>,
    #[serde(default)]
    pub model_results: Vec<String>,
    #[serde(default)]
    pub model_provider_label: Option<String>,
    /// The open model form's context window as a label (`128k`); `None` while unset.
    #[serde(default)]
    pub model_context_label: Option<String>,
    #[serde(default)]
    pub web_search: crate::model::web_search::SearchStatus,
    #[serde(default)]
    pub search_editor: Option<crate::model::web_search::SearchEditor>,
    /// Wire token for [`SettingsPage`]: "quick" / "menu" / "appearance" / "general" /
    /// "providers" / "provider_form" / "oauth" / "models" / "model_form".
    #[serde(default)]
    pub page: String,
    /// "appearance" or "general" while `page` is quick.
    #[serde(default)]
    pub quick_focus: String,
    /// Selected provider index being replaced by the open provider form.
    #[serde(default)]
    pub prov_replace: Option<usize>,
    pub field: usize,
    pub editing: bool,
    pub api_key: String,
    pub model: String,
    pub provider: String,
    pub name: String,
    pub theme: String,
    pub accent: String,
    /// Active palette name (see `view::theme::PALETTES`). `#[serde(default)]`
    /// keeps an older peer's snapshot (pre-palette) decoding cleanly — a missing
    /// value falls back to the dark palette at render time.
    #[serde(default)]
    pub palette: String,
    pub workdir: Vec<String>,
    pub awareness_enabled: bool,
    pub classifier_enabled: bool,
    pub allowed_folders: Vec<String>,
    pub short_send_enabled: bool,
    /// Legacy snapshot compatibility only; ignored by deterministic DRSS.
    #[serde(default = "default_i64_80")]
    pub short_send_engage_n: i64,
    /// Legacy snapshot compatibility only; ignored by deterministic DRSS.
    #[serde(default = "default_i64_40")]
    pub short_send_tail_n: i64,
    /// Requested reply limit (0 = 128k, bounded by model/context limits).
    #[serde(default)]
    pub max_output_tokens: u32,
    /// Legacy snapshot compatibility only; ignored by deterministic DRSS.
    pub sliding_cache: bool,
    pub bash_saving: bool,
    #[serde(default)]
    pub coding_autosave: bool,
    pub internet_mode: String,
    /// Wire token for [`MouseCapture`]: `"auto"`, `"on"`, `"off"`.
    #[serde(default)]
    pub mouse_capture: String,
    pub cwd: String,
    pub list_editing: bool,
    pub list_sel: usize,
    pub picker: Option<PathPickerSnapshot>,
    pub providers: Vec<ProviderDraftSnapshot>,
    #[serde(default)]
    pub oauth_drafts: Vec<OAuthDraftSnapshot>,
    /// Selected row in the OAuth submenu's connections list (`#[serde(default)]`
    /// keeps an older peer's snapshot decoding cleanly).
    #[serde(default)]
    pub oauth_sel: usize,
    #[serde(default)]
    pub oauth_armed: Option<usize>,
    #[serde(default)]
    pub oauth_flow: OAuthFlowSnapshot,
    pub prov_sel: usize,
    pub prov_delete_armed: bool,
    /// W12b: transient footer message when the user tried to delete an extension-managed
    /// provider (refused). `#[serde(default)]` for older-client compatibility.
    #[serde(default)]
    pub prov_msg: Option<String>,
    pub prov_modal: Option<ProviderModalSnapshot>,
    pub models: Vec<ModelDraftSnapshot>,
    pub model_sel: usize,
    pub model_delete_armed: bool,
    pub model_modal: Option<ModelModalSnapshot>,
    /// Wire token for [`ModelFilterMode`]: `"all"`, `"local"`, or `"global"`.
    #[serde(default)]
    pub model_filter: String,
    /// Cursor index into `view::theme::PALETTES` for the Appearance palette list.
    /// `#[serde(default)]` keeps an older peer's snapshot decoding cleanly (→ 0).
    #[serde(default)]
    pub palette_sel: usize,
    /// Cursor index on the menu page (0-4).
    /// `#[serde(default)]` for older-client compatibility.
    #[serde(default)]
    pub menu_sel: usize,
    /// Max agentic turns per sub-agent. `#[serde(default)]` for older-client
    /// snapshot compatibility.
    #[serde(default = "default_u32_500")]
    pub subagent_max_turns: u32,
    /// Global heavy-slots override draft (`0` = unset: env/auto applies).
    /// `#[serde(default)]` for older-client snapshot compatibility.
    #[serde(default)]
    pub heavy_slots: u32,
}

fn default_u32_500() -> u32 {
    500
}

fn default_i64_80() -> i64 {
    80
}

fn default_i64_40() -> i64 {
    40
}

// -- mode payload projections (stage 3: secondary full-screen views) -----------

/// A serde-safe projection of the /usage dashboard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct UsageSnapshot {
    #[serde(default)]
    pub session_totals: Option<crate::model::usage::RangeTotals>,
    pub view: String,
    pub range: String,
    pub metric: String,
    pub data: crate::model::usage::UsageData,
}

/// A serde-safe projection of one message-rewind entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct RewindEntrySnapshot {
    pub vec_index: usize,
    pub content: String,
}

/// A serde-safe projection of the message-rewind picker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct RewindSnapshot {
    pub entries: Vec<RewindEntrySnapshot>,
    pub selected: usize,
}

/// A serde-safe projection of the /effort reasoning-effort picker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct EffortSnapshot {
    pub options: Vec<String>,
    pub selected: usize,
    pub note: String,
}

/// A serde-safe projection of the `/model` session model switcher.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct ModelCmdSnapshot {
    /// Additive search state; options retain their canonical indices and IDs.
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub filtered_indices: Vec<usize>,
    #[serde(default)]
    pub from_roles: bool,
    /// Submode discriminant: "roles", "help", "role_pick", "agent_list", "agent_pick".
    pub sub: String,
    /// Role token (only meaningful for role_pick submode).
    pub role: Option<String>,
    /// Agent name (only meaningful for agent_pick submode).
    pub agent_name: Option<String>,
    /// The model options list: (uuid_or_none, label).
    pub options: Vec<(Option<String>, String)>,
    /// Cursor position.
    pub cursor: usize,
    /// Note / help text.
    pub note: String,
    /// Help text lines (only populated for help submode).
    #[serde(default)]
    pub lines: Vec<String>,
}

/// A serde-safe projection of one --resume session-picker row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct SessionMetaSnapshot {
    pub id: String,
    pub name: String,
    pub modified_secs: u64,
    pub message_count: usize,
    pub locked: bool,
}

/// A serde-safe projection of the --resume session picker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct PickerSnapshot {
    pub query: String,
    pub all: Vec<SessionMetaSnapshot>,
    pub filtered_idx: Vec<usize>,
    pub selected: usize,
}

/// A serde-safe projection of a registered model entry, KEYLESS.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct CatalogueModelSnapshot {
    pub uuid: String,
    pub name: String,
    pub model_id: String,
    pub provider_uuid: String,
}

/// A serde-safe projection of an API-provider connection, KEYLESS.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct CatalogueProviderSnapshot {
    pub uuid: String,
    pub name: String,
    pub endpoint: String,
}

/// A serde-safe projection of the full-screen nano text editor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct TextEditorSnapshot {
    pub lines: Vec<String>,
    pub row: usize,
    pub col: usize,
    pub scroll: usize,
}

/// A serde-safe projection of the /agents tool multi-select picker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct ToolPickerSnapshot {
    pub options: Vec<String>,
    pub checked: Vec<bool>,
    pub cursor: usize,
    pub filter: String,
}

/// A serde-safe projection of the /agents single-select model picker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct AgentModelPickerSnapshot {
    pub options: Vec<(Option<String>, String)>,
    pub cursor: usize,
}

/// Lightweight agent entry for IPC display.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AgentEntry {
    pub name: String,
    pub description: String,
    pub conditions: String,
    /// "session" | "project" | "global" | "builtin" | "extension"
    pub source: String,
    pub model_uuid: Option<String>,
    pub model: Option<String>,
    pub tools: Vec<String>,
    pub prompt: String,
    /// The owning extension's manifest id, when [`Self::source`] is
    /// `"extension"` — `None` for every other source. Mirrors
    /// [`crate::model::agent_def::AgentDef::ext_id`]; lets the GUI /agents
    /// dashboard group extension-contributed sub-agents under their owning
    /// extension instead of drowning the flat list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext_id: Option<String>,
}

/// Eligible bindings in canonical provider/OAuth order; index is never filtered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelProviderChoice {
    pub id: String,
    pub index: usize,
    pub label: String,
}
