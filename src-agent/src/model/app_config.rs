//! Global application configuration persisted to `~/.koma/config.json`.
//!
//! Unlike per-session `settings.json`, this file stores user-wide preferences
//! that apply across all sessions: visual theme, accent colour, and any future
//! global knobs. It is loaded once at startup (after `ensure_dirs`). A load that
//! still finds a plain-text credential, or a file other users can read, rewrites
//! it sealed and owner-only. `save()` does the same when settings are stored.
//!
//! On-disk format (pretty-printed JSON):
//! ```json
//! {
//!   "theme": "dark",
//!   "accent": "green"
//! }
//! ```
//!
//! Unknown keys are silently ignored (forward-compat); missing keys fall back
//! to defaults (back-compat). Any read error — file absent, parse failure,
//! permission denied — returns `AppConfig::default()` instead of propagating,
//! so a corrupt or missing config never prevents startup.

use crate::model::secret_box;
use crate::model::store::base_dir;
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Visual colour scheme.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

fn default_accent() -> String {
    "green".to_string()
}

fn default_palette() -> String {
    "dark".to_string()
}

/// serde default for boolean fields that should be `true` when absent from an
/// older config (e.g. [`InstalledExtension::enabled`]): a freshly-installed
/// extension is enabled unless explicitly disabled.
fn default_true() -> bool {
    true
}

/// Mint a fresh random UUID (v4) as a `String`. Used as the serde default for
/// the `uuid` field of [`ProviderConn`] / [`ModelEntry`] / [`McpServerEntry`] so
/// entries read from an old config file without a uuid get a stable identity on
/// load, and so new entries can be minted in Rust without a hand-rolled scheme.
///
/// `pub(crate)` so the `/mcp` dashboard can mint a uuid for a freshly-created
/// server entry through the same canonical config-layer helper (mirrors the
/// settings UI's own `new_uuid`).
pub(crate) fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Wire protocol an API provider connection speaks. Mirrors the UI-side
/// `ApiType`; this is the persisted form (serde snake_case).
///
/// `OpenAiCompatible` is the default — the OpenRouter/OpenAI chat-completions
/// wire is what the runtime currently speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiType {
    #[default]
    OpenAiCompatible,
    AnthropicCompatible,
    /// The OpenAI Responses API ("Codex") transport used by ChatGPT-subscription
    /// OAuth connections. Speaks a DIFFERENT wire protocol than
    /// `OpenAiCompatible` (`/responses`, typed SSE events, encrypted reasoning
    /// continuity) — dispatched by the dedicated `service::openrouter::codex`
    /// submodule. Set only via OAuth resolution, never user-selectable in the
    /// providers modal (serde `"codex"`).
    Codex,
    /// The koma-free keyless free tier: an OpenAI chat-completions endpoint
    /// (`service::koma_free::KOMA_FREE_ENDPOINT`) reached with two custom headers
    /// (`X-Koma` install id + `X-Session`) and NO `Authorization`, pinning the
    /// `koma/apple` model. Speaks the same chat-completions wire as
    /// `OpenAiCompatible`; only auth + the forced endpoint/model differ. Set only
    /// via the first-run chooser / `/free` toggle, never user-selectable in the
    /// providers modal (serde `"koma_free"`).
    KomaFree,
    /// Command Code's `/alpha/generate` NDJSON transport. Used when a Command Code
    /// connection's remembered preference is `"ndjson"` (Go plan — provider/v1 chat
    /// returns 403). Provider-plan keys stay on `OpenAiCompatible` against
    /// `/provider/v1`. Set only via OAuth resolution, never user-selectable
    /// (serde `"command_code"`).
    CommandCode,
    /// "ClaudeAI (Plan)": the user's own `claude` CLI driven as a child process,
    /// billed to their claude.ai plan (see `service::claude_sub`). Stored on a
    /// KEYLESS `ProviderConn` (endpoint `claude_sub::ENDPOINT`); dispatched ONLY via
    /// `OpenRouterClient::stream_complete_plan` (serde `"claude_sub"`).
    ClaudeSub,
}

impl ApiType {
    /// Whether the runtime can actually dispatch a request against this wire type.
    pub fn is_routable(self) -> bool {
        matches!(
            self,
            ApiType::OpenAiCompatible
                | ApiType::AnthropicCompatible
                | ApiType::Codex
                | ApiType::KomaFree
                | ApiType::CommandCode
                | ApiType::ClaudeSub
        )
    }
}

/// Which OAuth-backed provider an [`OAuthConn`] authenticates against. Distinct
/// from [`ApiType`]: OAuth connections carry their own token lifecycle (access/
/// refresh/id tokens, expiry) rather than a static `api_key`, so they are kept
/// in a separate catalogue (`AppConfig::oauth_conns`) instead of `providers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OAuthProvider {
    #[default]
    Codex,
    Kilocode,
    /// xAI (Grok): an RFC 8628 device-code grant (like Kilo Code) but with a
    /// discovered token endpoint + refresh tokens (see `service::oauth::xai`).
    /// Resolves to an `OpenAiCompatible` chat route with an EMPTY `account_id`
    /// (no org concept), so the Kilo org header never fires for it.
    Xai,
    /// Claude (Anthropic) via claude.ai OAuth: a PKCE authorization-code grant with a
    /// local loopback callback (see `service::oauth::claude`), mirroring Codex's flow
    /// shape but against Anthropic's own endpoints.
    ClaudeAI,
    /// Koma (koma.run) account login: a PKCE authorization-code grant with a local
    /// loopback callback (see `service::oauth::komarun`), cloned from the Claude flow
    /// shape but against koma.run's native-client OAuth endpoints (form-encoded token
    /// exchange, no client_id/scope). Account login only — not a model provider yet.
    KomaRun,
    /// Command Code: browser posts API key to localhost callback (NOT auth-code PKCE).
    /// Chat: try OpenAI-compat `provider/v1` first; on plan rejection fall back to
    /// NDJSON `/alpha/generate` and remember the working transport on the conn.
    /// Catalogue: https://api.commandcode.ai/provider/v1 (`/models`).
    /// Flow kind: "callback".
    CommandCode,
    /// W11: a token stored by an EXTENSION-delegated OAuth flow. The actual provider
    /// identity lives in the connection's `ext_id`/`provider_id` fields, not this enum
    /// (which stays `Copy` + closed) — this variant is just the "backed by an extension"
    /// marker. Account login / token storage ONLY in v1: it is NOT a model provider yet,
    /// so every native code path treats it as an inert placeholder (W12 wires ext tokens
    /// as resolvable model providers). Serde tag `"extension"`; deliberately NOT mapped
    /// back by [`Self::from_wire_id`] (ext flows route through the `ext:<id>:<provider>`
    /// picker id, never a bare wire token).
    Extension,
}

impl OAuthProvider {
    /// Human-facing label for the `/settings` OAuth submenu.
    pub fn label(&self) -> &'static str {
        match self {
            OAuthProvider::Codex => "Codex",
            OAuthProvider::Kilocode => "Kilo Code",
            OAuthProvider::Xai => "xAI",
            // Relabelled to tell it apart from "ClaudeAI (Plan)" (the claude CLI
            // transport, a keyless ProviderConn — not an OAuthProvider). Wire id
            // `claudeai` is unchanged.
            OAuthProvider::ClaudeAI => "ClaudeAI (Credit)",
            OAuthProvider::KomaRun => "Koma",
            OAuthProvider::CommandCode => "Command Code",
            // W11: generic marker label; a real ext-backed conn's picker row uses the
            // extension manifest's provider `name`, never this (see
            // `requests_oauth::ext_oauth_rows_for`).
            OAuthProvider::Extension => "Extension",
        }
    }

    /// The stable wire id token (`"codex"` / `"kilocode"`) — identical to the serde
    /// `snake_case` tag, but available as a `&str` WITHOUT serializing. The `StartOAuth`
    /// GUI request keys on this, and the tokenless [`OAuthConn`]→wire projection stamps
    /// it as the connection's `provider`, so the webview never needs to see the raw enum.
    pub fn wire_id(&self) -> &'static str {
        match self {
            OAuthProvider::Codex => "codex",
            OAuthProvider::Kilocode => "kilocode",
            OAuthProvider::Xai => "xai",
            OAuthProvider::ClaudeAI => "claudeai",
            OAuthProvider::KomaRun => "komarun",
            OAuthProvider::CommandCode => "commandcode",
            // W11: stamped as the `provider` on an ext-backed conn's tokenless wire
            // projection (so the webview sees a stable marker); the connection's real
            // identity is its `ext_id`/`provider_id`. NOT a `from_wire_id` input.
            OAuthProvider::Extension => "extension",
        }
    }

    /// The exact inverse of [`Self::wire_id`] for the NATIVE flow-driving variants:
    /// resolve a `StartOAuth` wire string
    /// (`"codex"` / `"kilocode"` / `"xai"` / `"claudeai"` / `"komarun"`) back to its
    /// [`OAuthProvider`]. `None` for anything else, INCLUDING `"codex_paste"` — that
    /// token selects the paste-token input screen, not a real flow-driving provider,
    /// so it is deliberately not an `OAuthProvider` variant (see
    /// [`Self::flow_kind`]'s doc) — AND `"extension"` (the W11 storage marker), whose
    /// flows route through the `ext:<extension_id>:<provider_id>` picker id in
    /// `start_oauth`, never a bare wire token. Shared by every `StartOAuth` caller that needs the
    /// mapping (the daemon's `hub::requests_oauth::start_oauth` and the GUI host-
    /// relay's detached `HostCtl::StartOAuth` handler) so the wire contract has one
    /// source of truth instead of two hand-written `match`es drifting apart.
    pub fn from_wire_id(id: &str) -> Option<Self> {
        match id {
            "codex" => Some(OAuthProvider::Codex),
            "kilocode" => Some(OAuthProvider::Kilocode),
            "xai" => Some(OAuthProvider::Xai),
            "claudeai" => Some(OAuthProvider::ClaudeAI),
            "komarun" => Some(OAuthProvider::KomaRun),
            "commandcode" => Some(OAuthProvider::CommandCode),
            _ => None,
        }
    }

    /// The login flow SHAPE, for the data-driven GUI provider list: `"pkce"` (Codex's
    /// browser loopback authorization-code grant) or `"device"` (Kilo Code's device-code
    /// grant). The Codex paste-token option is NOT an `OAuthProvider` variant (it reuses
    /// Codex's connection shape), so its `"paste"` kind is carried separately by
    /// [`crate::service::oauth::registry::oauth_providers`].
    pub fn flow_kind(&self) -> &'static str {
        match self {
            OAuthProvider::Codex => "pkce",
            OAuthProvider::Kilocode => "device",
            OAuthProvider::Xai => "device",
            OAuthProvider::ClaudeAI => "pkce",
            OAuthProvider::KomaRun => "pkce",
            OAuthProvider::CommandCode => "callback",
            // W11: never surfaced through the enum-driven `oauth_providers()` list (ext
            // rows carry their own kind, mapped from the manifest `method` — see
            // `requests_oauth::method_to_kind`), so this value is exhaustiveness-only and
            // never reaches the picker. An inert placeholder.
            OAuthProvider::Extension => "paste",
        }
    }
}

/// One OAuth-authenticated connection, keyed by `uuid`. Populated by the login
/// flow in `crate::service::oauth` and persisted alongside `providers`/`models`.
///
/// Every field carries `#[serde(default)]` so a partially-written or
/// older-schema config loads cleanly; `uuid` defaults to a freshly minted v4.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OAuthConn {
    #[serde(default = "new_uuid")]
    pub uuid: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub provider: OAuthProvider,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub id_token: String,
    /// Unix seconds the access token expires at; `0` = never expires.
    #[serde(default)]
    pub expires_at: u64,
    /// Unix seconds of the last successful refresh; `0` = never refreshed.
    #[serde(default)]
    pub last_refresh: u64,
    /// Codex ChatGPT account id.
    #[serde(default)]
    pub account_id: String,
    /// Kilo Code organization id.
    #[serde(default)]
    pub org_id: String,
    #[serde(default)]
    pub email: String,
    /// Codex plan type (e.g. "plus", "pro").
    #[serde(default)]
    pub plan: String,
    /// W11: for an EXTENSION-delegated connection (`provider == Extension`), the id of
    /// the extension that owns this token's login flow. `None` for every native conn.
    /// `skip_serializing_if` keeps a native conn's on-disk JSON BYTE-IDENTICAL to the
    /// pre-W11 shape (the field is simply absent), and `default` lets an older config
    /// without the key load cleanly. W12 adds `chat_endpoint`/`api_type` alongside these
    /// to make an ext token a resolvable model provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext_id: Option<String>,
    /// W11: the extension-local provider id (its manifest `oauth_providers[].id`) this
    /// token was minted for. `None` for every native conn (see [`Self::ext_id`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// W12: the chat-completions endpoint an ext-backed token resolves to (captured at
    /// login from the extension manifest's `OAuthProviderDef.chat_endpoint`). Present
    /// only when the extension declared this provider as a MODEL provider (not
    /// account-login-only). `None` for every native conn and every account-login-only
    /// ext conn. Flat `Option` with `skip_serializing_if` so a native conn's on-disk
    /// JSON stays BYTE-IDENTICAL (the field is simply absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_endpoint: Option<String>,
    /// W12: the wire protocol that endpoint speaks, NORMALIZED at storage time to one of
    /// `"openai"` / `"anthropic"` (an unrecognised or absent manifest `api_type` stores
    /// `None`, which makes the conn account-login-only — `models.register` refuses it and
    /// resolution treats a referencing entry as dangling). `None` for every native conn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_type: Option<String>,
    /// W12: the token endpoint koma POSTs a generic OAuth2 `refresh_token` grant to when an
    /// ext-backed token nears expiry (from the manifest's `OAuthRefreshDef.token_url`).
    /// `None` = koma never refreshes this conn itself (the extension owns the lifecycle, or
    /// the token never expires). `None` for every native conn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token_url: Option<String>,
    /// W12: the `client_id` sent with the ext token-refresh grant, when the manifest
    /// declared one (some token endpoints require it; others identify the client by the
    /// refresh token alone). `None` for every native conn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_client_id: Option<String>,
    /// Command Code only: remembered working chat transport after the first successful
    /// probe. `"provider_v1"` (OpenAI-compat `/provider/v1/chat/completions`, Provider+
    /// plans) or `"ndjson"` (`POST /alpha/generate`, Go plan). `None` = unknown — try
    /// provider/v1 first, fall back to NDJSON on plan/API rejection, and persist the
    /// winner. `None` for every non-CommandCode conn; `skip_serializing_if` keeps their
    /// on-disk JSON byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commandcode_chat: Option<String>,
}

impl OAuthConn {
    /// The connection's display name. Stored names are never migrated: a claude.ai
    /// OAuth conn saved as `"claude (<ident>)"` (or with no name) renders as
    /// `"ClaudeAI (Credit) · <ident>"`; a custom name is kept. Every other conn
    /// shows its stored name, else its provider label.
    pub fn display_name(&self) -> String {
        let name = self.name.trim();
        if self.provider == OAuthProvider::ClaudeAI {
            let legacy = name.is_empty() || name == "claude" || name.starts_with("claude (");
            if legacy {
                let ident = name
                    .strip_prefix("claude (")
                    .and_then(|s| s.strip_suffix(')'))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| (!self.email.is_empty()).then(|| self.email.clone()));
                return match ident {
                    Some(ident) => format!("{} · {ident}", self.provider.label()),
                    None => self.provider.label().to_string(),
                };
            }
        }
        if name.is_empty() {
            self.provider.label().to_string()
        } else {
            self.name.clone()
        }
    }

    /// W12: this ext-backed conn's chat route parts IFF it is a usable MODEL provider — a
    /// non-empty stored `chat_endpoint` AND a recognised `api_type`
    /// (`"openai"` → [`ApiType::OpenAiCompatible`], `"anthropic"` →
    /// [`ApiType::AnthropicCompatible`], the two wire types the native OAuth arms produce).
    /// `None` for an account-login-only ext conn (no endpoint / unrecognised or absent
    /// api_type) and for every native conn (whose W12 meta fields are always `None`).
    ///
    /// The SINGLE source of truth for "is this ext conn a model provider": the resolution
    /// boundary ([`crate::app::resolve`]) builds the route from this, and the
    /// `models.register` broker verb gates on it, so the two can never disagree about which
    /// conns can serve a registered model.
    pub fn ext_model_route(&self) -> Option<(&str, ApiType)> {
        let endpoint = self
            .chat_endpoint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let api_type = match self.api_type.as_deref().map(str::trim) {
            Some("openai") => ApiType::OpenAiCompatible,
            Some("anthropic") => ApiType::AnthropicCompatible,
            _ => return None,
        };
        Some((endpoint, api_type))
    }
}

/// Runtime role slot a model can be assigned to. Each role is GLOBALLY exclusive
/// (a given role is held by at most ONE model), but a single model may carry
/// SEVERAL roles (e.g. Main + Awareness + Compactor). Persisted in lowercase
/// (`"main"`, `"awareness"`, …).
///
/// `Planner` drives the MAIN turn instead of `Main` while the session is in
/// `AgentMode::Plan` (see `app::resolve::resolve_turn_model`). It has no config
/// slot of its own beyond the assignment, no legacy fallback, and does NOT
/// inherit Main's route the way Compactor/Awareness do — an unassigned or
/// unresolved Planner simply means the turn stays on Main.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelRole {
    Main,
    Awareness,
    Safeguard,
    Compactor,
    Planner,
    /// Cyber lanes. Unassigned, they inherit Main's route: the capability rules
    /// live on the lane (`app::sec::lane`), not on the model, so a lane is usable
    /// without a dedicated model.
    CyberRed,
    CyberBlue,
    CyberResearch,
}

/// One API provider connection: a base URL + auth + wire type, keyed by `uuid`.
///
/// Every field carries `#[serde(default)]` so a partially-written or
/// older-schema config loads cleanly; `uuid` defaults to a freshly minted v4.
///
/// `Default` (all fields empty) backs the daemon thin client's KEYLESS
/// reconstruction of the `/agents` provider catalogue — it builds a `ProviderConn`
/// with just the `uuid`/`name`/`endpoint` the model label needs and an empty
/// `api_key` (no key ever crosses the wire). Note `Default::default()` yields an
/// EMPTY `uuid` (the `new_uuid` serde default is a deserialize-only fallback), so
/// callers that need a real id set it explicitly.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderConn {
    #[serde(default = "new_uuid")]
    pub uuid: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub api_type: ApiType,
    /// Base URL, e.g. `https://openrouter.ai/api/v1`.
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub api_key: String,
    /// W12b: for a KEY-BACKED provider injected by an extension via the `providers.register`
    /// broker verb (a first-party gateway the extension owns), the id of the owning extension.
    /// `None` for every user-authored / native provider (the settings modal, `/free`, first-run
    /// onboarding, the koma-free mint). The ownership tag the host-enforced delete guard checks
    /// (a user cannot delete an ext-managed provider — only uninstall removes it) and the
    /// uninstall purge sweeps by. `skip_serializing_if = "Option::is_none"` keeps a native
    /// provider's on-disk JSON BYTE-IDENTICAL to the pre-W12b shape (the field is simply
    /// absent), and `default` lets an older config without the key load cleanly. Never affects
    /// resolution: `app::resolve::from_entry` keys purely on `provider_uuid`, so an ext-owned
    /// key-backed provider flows through the identical native `config.providers` route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext_id: Option<String>,
}

/// One model entry in the global catalogue. References its serving provider by
/// `provider_uuid`. `route` pins an OpenRouter upstream provider name; `roles`
/// lists the runtime slots this model holds (a model may hold several; each role
/// is globally unique, held by at most one model).
///
/// Back-compat: an older config wrote a single `role: Option<ModelRole>`. That
/// field is still READ (hidden, never re-serialized) so old entries migrate;
/// always go through [`Self::effective_roles`] to fold the legacy field into the
/// new list. On save we write `roles` and leave `role` `None`, so the legacy key
/// stops being emitted once a config is re-saved.
///
/// Every field carries `#[serde(default)]`; `uuid` defaults to a freshly minted
/// v4 and `route` is omitted from the JSON when `None`.
///
/// `Default` (all fields empty) backs the daemon thin client's KEYLESS
/// reconstruction of the `/agents` model catalogue (just `uuid`/`name`/`model_id`/
/// `provider_uuid`). As with [`ProviderConn`], `Default::default()` yields an empty
/// `uuid`; the reconstruction sets it explicitly.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ModelEntry {
    #[serde(default = "new_uuid")]
    pub uuid: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub provider_uuid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// Runtime roles this model holds. Empty = unassigned. Serialized as-is.
    #[serde(default)]
    pub roles: Vec<ModelRole>,
    /// LEGACY single-role field: READ-ONLY back-compat. Deserialized from old
    /// configs but never written back (`skip_serializing`), so it silently
    /// migrates into `roles` via [`Self::effective_roles`].
    #[serde(default, skip_serializing)]
    pub role: Option<ModelRole>,
    /// For a session-local override CLONED from a global entry, the `uuid` of that
    /// global — the EXACT identity the GUI model quick-picker matches against to
    /// light the active row (rather than a fuzzy name/model_id compare). `None` for
    /// a directly-authored entry (every global catalogue entry, a TUI/settings-
    /// authored model, a koma-free mint). `#[serde(default)]` so an older config
    /// lacking the key deserializes to `None` (backward-compatible); omitted from the
    /// JSON when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_uuid: Option<String>,
    /// The context window, in tokens, the user chose for this model (presets and labels:
    /// [`crate::model::context_window`]). `None` = not set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
}

impl Serialize for ModelEntry {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut fields = serializer.serialize_struct(
            "ModelEntry",
            5 + usize::from(self.route.is_some())
                + usize::from(self.source_uuid.is_some())
                + usize::from(self.context_window.is_some()),
        )?;
        fields.serialize_field("uuid", &self.uuid)?;
        fields.serialize_field("name", &self.name)?;
        fields.serialize_field("model_id", &self.model_id)?;
        fields.serialize_field("provider_uuid", &self.provider_uuid)?;
        fields.serialize_field("roles", &self.effective_roles())?;
        if let Some(route) = &self.route {
            fields.serialize_field("route", route)?;
        }
        if let Some(source) = &self.source_uuid {
            fields.serialize_field("source_uuid", source)?;
        }
        if let Some(window) = self.context_window {
            fields.serialize_field("context_window", &window)?;
        }
        fields.end()
    }
}

impl ModelEntry {
    /// The roles this entry effectively holds, folding in the legacy single-role
    /// field for back-compat: if `roles` is non-empty it wins; otherwise the
    /// legacy `role` (when `Some`) is promoted to a one-element list; otherwise
    /// empty. Every roles READ (resolver + load mapping) goes through this so a
    /// pre-multi-role config behaves identically until it's re-saved.
    pub fn effective_roles(&self) -> Vec<ModelRole> {
        if !self.roles.is_empty() {
            self.roles.clone()
        } else if let Some(r) = self.role {
            vec![r]
        } else {
            Vec::new()
        }
    }

    /// Normalize a raw `route` string before persisting it onto a `ModelEntry`:
    /// trims whitespace, then maps both an empty string and the literal `"auto"`
    /// sentinel (case-insensitive) to `None` (automatic OpenRouter routing). The
    /// GUI's Auto row round-trips the literal string `"auto"` through this same
    /// path that empty-route already went through — collapse both to `None` so
    /// nothing ever persists an `only: ["auto"]` provider pin (which upstream
    /// 404s: "No allowed providers are available for the selected model").
    ///
    /// Also self-heals a route poisoned with an OpenRouter endpoint's display
    /// LABEL instead of its provider name: OpenRouter's `/endpoints` `name`
    /// field is formatted `"Provider | model-variant"` (e.g.
    /// `"Xiaomi | xiaomi/mimo-v2.5-20260422"`), and a provider name itself never
    /// contains `" | "` — so when the separator is present, only the trimmed
    /// prefix is kept as the canonical pin. `helpers::provider_routing_for`
    /// (openrouter service) calls back into this same function so the
    /// live-request pin and the persisted config can never drift apart.
    pub fn normalize_route(route: Option<String>) -> Option<String> {
        let trimmed = route?;
        let trimmed = trimmed.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
            return None;
        }
        let stripped = match trimmed.split_once(" | ") {
            Some((prefix, _)) => prefix.trim(),
            None => trimmed,
        };
        if stripped.is_empty() || stripped.eq_ignore_ascii_case("auto") {
            None
        } else {
            Some(stripped.to_string())
        }
    }
}

/// Wire transport an MCP server speaks. `Stdio` (the default) launches a child
/// process and talks over its stdin/stdout; `Http` connects to a streamable-HTTP
/// MCP endpoint. Persisted serde snake_case (`"stdio"` / `"http"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    #[default]
    Stdio,
    Http,
}

/// One configured MCP (Model Context Protocol) server, keyed by `uuid`.
///
/// koma connects to each ENABLED entry as an MCP client, discovers its tools, and
/// advertises them to the model (see [`crate::app::mcp`]). For now these entries
/// are managed by hand-editing `config.json`; there is no UI.
///
/// Every field carries `#[serde(default)]` so an older `config.json` (which had no
/// `mcp_servers` at all) — or a partially-written entry — loads cleanly. `uuid`
/// defaults to a freshly minted v4 so a hand-written entry without one still gets a
/// stable identity on load.
///
/// Transport-specific fields are unioned: a `Stdio` server uses `command` / `args`
/// / `env`; an `Http` server uses `url`. Unused fields for a given transport are
/// simply ignored.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpServerEntry {
    #[serde(default = "new_uuid")]
    pub uuid: String,
    /// Human-facing name; also the source of the `mcp__<name>__<tool>` namespace
    /// (sanitised at advertise time).
    #[serde(default)]
    pub name: String,
    /// When false, the server is skipped entirely (no connection, no tools).
    #[serde(default)]
    pub enabled: bool,
    /// Wire transport (`Stdio` default, or `Http`).
    #[serde(default)]
    pub transport: McpTransport,
    /// Stdio transport: the executable to launch (e.g. `npx`).
    #[serde(default)]
    pub command: String,
    /// Stdio transport: arguments passed to `command`.
    #[serde(default)]
    pub args: Vec<String>,
    /// Stdio transport: extra environment variables (`[["KEY","value"], …]`) set on
    /// the child process. A list of pairs (not a map) so the on-disk order is stable
    /// and round-trips predictably.
    #[serde(default)]
    pub env: Vec<(String, String)>,
    /// Http transport: the streamable-HTTP MCP endpoint URL.
    #[serde(default)]
    pub url: String,
    /// Http transport: extra request headers (`[["Authorization","Bearer ${TOKEN}"], …]`).
    /// Values may use `${VAR}`; sealed on disk like `env`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<(String, String)>,
    /// Stdio transport: working directory for the child (may use `${VAR}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Connect budget (spawn + initialize + first tool list). None = 20 s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_timeout_ms: Option<u64>,
    /// Per tool-call budget. None = 60 s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_timeout_ms: Option<u64>,
    /// When non-empty, only tools whose ORIGINAL name matches one of these globs are offered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
    /// Tools whose original name matches one of these globs are never offered
    /// (applied after `allowed_tools`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_tools: Vec<String>,
    /// Provenance: the reverse-DNS id of the extension that registered this server, or
    /// `None` for a user-configured / hand-written one. Added for FUTURE provenance so
    /// [`AppConfig::remove_ext_mcp_servers`] can deregister exactly an extension's rows on
    /// uninstall; a row with no provenance (every row today) is still matched by its
    /// `command` path living under `extensions/<id>/`. `skip_serializing_if` keeps a
    /// user-configured row's on-disk JSON byte-identical to before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext_id: Option<String>,
}

/// A project `.mcp.json` server the user allowed to run, for one workspace root.
/// `fingerprint` covers what runs (transport, command, args, env, url, headers, cwd), so
/// an edited file needs a fresh approval.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpProjectApproval {
    pub root: String,
    pub name: String,
    pub fingerprint: String,
}

/// Whether an installed extension is exposed to every session or selected locally.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionActivation {
    Global,
    #[default]
    OnDemand,
}

impl ExtensionActivation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::OnDemand => "on-demand",
        }
    }
}

/// One installed extension's persisted registry entry.
///
/// Written by the install path ([`crate::app::ext::install`]) after a signed
/// package is verified and unpacked into `~/.koma/extensions/<id>/`, and read at
/// boot to auto-start enabled daemon-kind extensions. Deliberately a FLAT, string-
/// typed projection of the extension's manifest (not the manifest itself): `tier`,
/// `kind`, and `granted` store the serde WIRE strings (`"free"`/`"paid"`,
/// `"daemon"`/`"oneshot"`, `"agents:read"`, …) rather than the
/// [`koma_extension`](koma_extension::protocol) enums, so persistence never couples
/// to the wire crate's serde shape (no cross-crate serde cycle) and an unknown
/// future variant degrades to an opaque string instead of failing the whole config
/// load.
///
/// Every field carries `#[serde(default)]` (with `enabled` defaulting to `true`) so
/// an older `config.json` — or a partially-written entry — loads cleanly.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct InstalledExtension {
    /// Reverse-DNS manifest id, e.g. `"run.koma.example.echo-tool-daemon"`. The key
    /// for every registry op and the on-disk `extensions/<id>/` directory name.
    pub id: String,
    /// Manifest version string.
    pub version: String,
    /// Manifest tier as a wire string: `"free"` | `"paid"`.
    pub tier: String,
    /// Grants koma has extended to this extension, as wire strings (e.g.
    /// `"agents:read"`). Echoed from the manifest `requires` for now; real
    /// grant enforcement is a later wave.
    #[serde(default)]
    pub granted: Vec<String>,
    /// When false, the extension cannot activate. Defaults to true on deserialization;
    /// activation scope still defaults to on-demand.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Installation is global; on-demand contributions belong only to sessions
    /// that explicitly select the extension. Old entries default to on-demand.
    #[serde(default)]
    pub activation: ExtensionActivation,
    /// Manifest kind as a wire string: `"daemon"` | `"oneshot"`.
    #[serde(default)]
    pub kind: String,
    /// Manifest `runtime.exec`, relative to the package root (e.g.
    /// `"bin/echo-tool-daemon"`). Resolved against `extensions/<id>/` at spawn.
    #[serde(default)]
    pub exec: String,
}

impl InstalledExtension {
    pub fn active_in(&self, selected: &[String]) -> bool {
        self.enabled
            && (self.activation == ExtensionActivation::Global || selected.contains(&self.id))
    }
}

/// W12b: the outcome of [`AppConfig::purge_extension`] — how many catalogue entries an
/// uninstall removed, and whether the removal reset the GLOBAL Main role (so the uninstall
/// handler can surface the "main model reset" toast). Purely a report; the mutation already
/// happened on the `config`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtPurge {
    /// Key-backed `providers` (ext-owned) removed.
    pub providers_removed: usize,
    /// `models` removed because their `provider_uuid` pointed at a dead ext anchor.
    pub models_removed: usize,
    /// UUIDs of the models removed (for consumer rebind → inherit).
    pub model_uuids: Vec<String>,
    /// `oauth_conns` (ext-owned) removed.
    pub conns_removed: usize,
    /// Dead provider/oauth anchor uuids (for scrubbing session_models by provider).
    pub dead_anchors: Vec<String>,
    /// A removed model held the GLOBAL Main role → Main is now unassigned (self-heals to
    /// koma-free at dispatch). The caller toasts the reset.
    pub main_reset: bool,
}

/// Result of cascading a provider / oauth-conn / model removal through the global catalogue.
/// Callers pass [`CascadePurge::models_removed`] into the consumer-rebind helper so agents
/// and session overrides fall back to inherit instead of dangling.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CascadePurge {
    /// Model uuids that were dropped from `config.models`.
    pub models_removed: Vec<String>,
    /// A removed model held the GLOBAL Main role.
    pub main_reset: bool,
}

/// What a sub-agent's risky tool call (write, edit, delete, bash and the other
/// tools in [`crate::tool::tool_is_risky`]) goes through before it runs.
///
/// - `Classifier` (default): the tool-call classifier decides, no human is asked.
/// - `Parent`: the call parks on the parent session's approval prompt and runs
///   only after the owner approves it.
/// - `Deny`: the call is refused without running.
///
/// An unknown or non-string value in `config.json` reads as `Deny`, so a typo
/// closes the gate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SubagentRisky {
    #[default]
    Classifier,
    Parent,
    Deny,
}

impl SubagentRisky {
    pub fn is_default(&self) -> bool {
        *self == Self::Classifier
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "classifier" => Some(Self::Classifier),
            "parent" => Some(Self::Parent),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Classifier => "classifier",
            Self::Parent => "parent",
            Self::Deny => "deny",
        }
    }
}

impl<'de> Deserialize<'de> for SubagentRisky {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(value
            .as_str()
            .and_then(Self::parse)
            .unwrap_or(Self::Deny))
    }
}

/// `tool_policy` in `config.json`: tool names and globs that never run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPolicy {
    #[serde(default)]
    pub deny: Vec<String>,
}

impl ToolPolicy {
    pub fn is_empty(&self) -> bool {
        self.deny.is_empty()
    }
}

/// Global user-facing configuration (theme + accent + provider/model catalogue).
///
/// All fields carry `#[serde(default)]` so the struct round-trips cleanly
/// when the on-disk file was written by an older version that lacked a field,
/// or when the file is absent entirely.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub web_search: super::web_search::WebSearchConfig,
    /// Active theme palette name (see view::theme::PALETTES). Replaces `theme`+`accent`.
    #[serde(default = "default_palette")]
    pub palette: String,
    /// DEPRECATED (kept for back-compat / old config.json round-trip; no longer read
    /// by the renderer — palette selection now lives in `palette`). Do not remove yet.
    #[serde(default)]
    pub theme: ThemeMode,
    /// DEPRECATED — see `palette`. Kept for back-compat; no longer drives rendering.
    #[serde(default = "default_accent")]
    pub accent: String,
    /// Global catalogue of API provider connections, keyed by uuid.
    #[serde(default)]
    pub providers: Vec<ProviderConn>,
    /// Global catalogue of named models; each references a provider by uuid.
    #[serde(default)]
    #[serde(
        serialize_with = "serialize_models",
        deserialize_with = "deserialize_models"
    )]
    pub models: Vec<ModelEntry>,
    /// Configured MCP servers. Empty by default; old config files (no such key)
    /// load with an empty vec, so behaviour is unchanged until a server is added.
    #[serde(default)]
    pub mcp_servers: Vec<McpServerEntry>,
    /// Project `.mcp.json` servers the user approved, per workspace root.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_project_approvals: Vec<McpProjectApproval>,
    /// OAuth-authenticated connections (Codex / Kilo Code). Empty by default;
    /// old config files (no such key) load with an empty vec.
    #[serde(default)]
    pub oauth_conns: Vec<OAuthConn>,
    /// Stable per-install identity sent as the `X-Koma` header on koma-free
    /// requests (the keyless free tier's rate-limit bucket). Minted once (serde
    /// default on an older config lacking the key; the manual `Default` for a
    /// missing/corrupt file) and persisted on the next `save()` — never cleared.
    #[serde(default = "new_uuid")]
    pub install_id: String,
    /// Installed extensions (the on-disk registry). Empty by default; old config
    /// files (no such key) load with an empty vec, so behaviour is unchanged until
    /// an extension is installed. Read at boot to auto-start enabled daemons.
    #[serde(default)]
    pub installed_extensions: Vec<InstalledExtension>,
    /// W12b: each extension's PREFERRED (recommended-default) model, keyed by extension id →
    /// the `ModelEntry::uuid` it marked `default: true` in a `models.register` call. Drives two
    /// things: the one-shot VACUUM-FILL of the Main role (when Main is unset / only the keyless
    /// koma-free placeholder, the first extension's preferred model is auto-assigned Main), and
    /// the additive `recommendedBy` hint on the model wire projection so the GUI picker can flag
    /// an extension-recommended model even when Main is already a real user choice. A `BTreeMap`
    /// for deterministic on-disk ordering. `skip_serializing_if = "BTreeMap::is_empty"` keeps a
    /// zero-extension config's JSON BYTE-IDENTICAL (the key is simply absent), and `default`
    /// loads an older config without it cleanly. Cleared for an extension on uninstall.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub ext_preferred_models: std::collections::BTreeMap<String, String>,
    /// Additional read-only skill discovery roots. They are normalized,
    /// deduplicated, and ownership-checked before discovery; invalid entries
    /// remain in config so Settings can explain the problem.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_skill_roots: Vec<std::path::PathBuf>,
    /// How a sub-agent's risky tool call is gated. Absent from the file while
    /// it is the default, so an unchanged install keeps a byte-identical config.
    #[serde(default, skip_serializing_if = "SubagentRisky::is_default")]
    pub subagent_risky: SubagentRisky,
    /// Global /settings override for how many heavy (`/ultra`) build commands
    /// run at once on this machine. `Some(n > 0)` beats
    /// `KOMA_ULTRA_HEAVY_SLOTS`, which beats the auto formula
    /// `max(1, min(cores/4, ram_gb/8))`. No cap: any positive value is kept.
    /// Absent (None) while unset, so an unchanged install keeps a
    /// byte-identical config; a stored `0` reads back as unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heavy_slots: Option<u32>,
    /// The hard tool deny list (see `tool::policy`). Absent from the file while
    /// empty, so an unchanged install keeps a byte-identical config.
    #[serde(default, skip_serializing_if = "ToolPolicy::is_empty")]
    pub tool_policy: ToolPolicy,
    /// Ciphertext this process could not open. A later save writes it back
    /// instead of the empty string left in memory. Not persisted.
    #[serde(skip)]
    pub(crate) kept_unreadable: Vec<(SecretId, String)>,
}

/// Which credential a failed open came from, so a later save can put the
/// ciphertext back on that same field.
#[derive(Clone, Debug)]
pub(crate) enum SecretId {
    Provider(String),
    Access(String),
    Refresh(String),
    Id(String),
    Firecrawl,
    Tavily,
    Exa,
    Mcp { server: String, name: String },
    McpHeader { server: String, name: String },
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            web_search: Default::default(),
            palette: default_palette(),
            theme: ThemeMode::default(),
            accent: default_accent(),
            providers: Vec::new(),
            models: Vec::new(),
            mcp_servers: Vec::new(),
            mcp_project_approvals: Vec::new(),
            oauth_conns: Vec::new(),
            // Mint a stable install id even on the missing/corrupt-config fallback
            // path, so the koma-free `X-Koma` header is never empty; it is
            // persisted on the first `save()` and read back stably thereafter.
            install_id: new_uuid(),
            installed_extensions: Vec::new(),
            ext_preferred_models: std::collections::BTreeMap::new(),
            extra_skill_roots: Vec::new(),
            subagent_risky: SubagentRisky::default(),
            heavy_slots: None,
            tool_policy: ToolPolicy::default(),
            kept_unreadable: Vec::new(),
        }
    }
}

impl AppConfig {
    /// Load from `~/.koma/config.json`.
    ///
    /// Strips removed `clinepass` connections, and seals any credential that is
    /// still plain text. A sealed credential that cannot be opened is left on
    /// disk (and copied to `config.json.undecrypted.bak`) and comes back empty
    /// in memory.
    ///
    /// Returns `AppConfig::default()` on any error so startup is never blocked
    /// by a missing or corrupt config file.
    pub fn load() -> Self {
        Self::try_load().unwrap_or_default()
    }

    /// Reload without treating a corrupt catalogue as deletion.
    ///
    /// Under `cfg(test)` this does not rewrite the file. Unit tests reach it
    /// through code that loads the developer's real config, and the key in a
    /// test build is the fixed test key.
    pub(crate) fn try_load() -> Result<Self> {
        let path = base_dir()?.join("config.json");
        let read = secret_box::key_for_read();
        Self::load_at(
            &path,
            read.as_ref(),
            !cfg!(test),
            !cfg!(test),
            secret_box::key_for_write,
        )
    }

    /// Open `path` and, when `allow_write` is set, seal plain-text credentials
    /// under the key from `write_key`. `write_key` is called only when the file
    /// needs a rewrite, so a key is not created for a file that is already sealed.
    ///
    /// A value that cannot be opened is not stored back as empty. The original
    /// file is copied beside it first, and a rewrite puts that ciphertext back.
    pub(crate) fn load_at(
        path: &std::path::Path,
        read_key: Option<&secret_box::Key>,
        allow_write: bool,
        report: bool,
        write_key: impl FnOnce() -> Result<secret_box::Key>,
    ) -> Result<Self> {
        let bytes = std::fs::read(path)?;
        let mut value: serde_json::Value = serde_json::from_slice(&bytes)?;
        let stripped = Self::strip_clinepass(&mut value);
        let mut config: Self = serde_json::from_value(value)?;
        let opened = config.open_secrets(read_key);
        let exposed = secret_box::is_exposed(path) == Some(true);
        if opened.lost > 0 && allow_write {
            let kept = secret_box::keep_unreadable_copy(path);
            if report {
                crate::model::store::append_global_error_log(
                    "config secrets",
                    &format!(
                        "{} saved credential(s) could not be decrypted (machine key missing or \
                         replaced); enter them again. {}",
                        opened.lost,
                        match kept {
                            Ok(copy) => format!("The previous file is kept at {}", copy.display()),
                            Err(error) => {
                                format!("Could not keep a copy of the previous file: {error}")
                            }
                        }
                    ),
                );
            }
        }
        if allow_write && (stripped || opened.plain > 0 || exposed) {
            match write_key() {
                Ok(key) => {
                    if let Err(error) = config.write_sealed(path, &key) {
                        if report {
                            crate::model::store::append_global_error_log(
                                "config migration",
                                &format!("save failed: {error}"),
                            );
                        }
                    }
                }
                Err(error) => {
                    if report {
                        crate::model::store::append_global_error_log(
                            "config migration",
                            &format!("save failed: {error}"),
                        );
                    }
                }
            }
        }
        Ok(config)
    }

    /// Parse a config document as stored on disk, opening its sealed credentials.
    /// Every reader of `config.json` that uses the credentials goes through here
    /// or [`Self::try_load`], so a sealed value never reaches a provider request.
    pub(crate) fn from_disk_bytes(bytes: &[u8]) -> serde_json::Result<Self> {
        let mut config: Self = serde_json::from_slice(bytes)?;
        config.open_secrets(secret_box::key_for_read().as_ref());
        Ok(config)
    }

    /// The document to store: this config with every credential sealed.
    /// Ciphertext this process could not open is written back unchanged.
    pub(crate) fn to_disk_bytes(&self, key: &secret_box::Key) -> Result<Vec<u8>> {
        let mut sealed = self.clone();
        sealed.put_back_unreadable();
        sealed.seal_secrets(key)?;
        Ok(serde_json::to_vec_pretty(&sealed)?)
    }

    fn write_sealed(&self, path: &std::path::Path, key: &secret_box::Key) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = self.to_disk_bytes(key)?;
        secret_box::write_private(path, &json)?;
        Ok(())
    }

    /// Every credential field, with a stable id. MCP `env` values are included
    /// because that is where server tokens are configured.
    fn for_each_secret(&mut self, mut visit: impl FnMut(SecretId, &mut String)) {
        for provider in &mut self.providers {
            visit(
                SecretId::Provider(provider.uuid.clone()),
                &mut provider.api_key,
            );
        }
        for conn in &mut self.oauth_conns {
            let uuid = conn.uuid.clone();
            visit(SecretId::Access(uuid.clone()), &mut conn.access_token);
            visit(SecretId::Refresh(uuid.clone()), &mut conn.refresh_token);
            visit(SecretId::Id(uuid), &mut conn.id_token);
        }
        visit(SecretId::Firecrawl, &mut self.web_search.firecrawl_key.0);
        visit(SecretId::Tavily, &mut self.web_search.tavily_key.0);
        visit(SecretId::Exa, &mut self.web_search.exa_key.0);
        for server in &mut self.mcp_servers {
            let uuid = server.uuid.clone();
            for (name, value) in &mut server.env {
                visit(
                    SecretId::Mcp {
                        server: uuid.clone(),
                        name: name.clone(),
                    },
                    value,
                );
            }
            for (name, value) in &mut server.headers {
                visit(
                    SecretId::McpHeader {
                        server: uuid.clone(),
                        name: name.clone(),
                    },
                    value,
                );
            }
        }
    }

    fn seal_secrets(&mut self, key: &secret_box::Key) -> Result<()> {
        let mut error = None;
        self.for_each_secret(|_, field| {
            if error.is_none() {
                if let Err(err) = secret_box::seal_field(key, field) {
                    error = Some(err);
                }
            }
        });
        match error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn open_secrets(&mut self, key: Option<&secret_box::Key>) -> secret_box::Opened {
        let mut opened = secret_box::Opened::default();
        let mut kept = Vec::new();
        self.for_each_secret(|id, field| {
            let previous = field.clone();
            let before = opened.lost;
            secret_box::open_field(key, field, &mut opened);
            if opened.lost > before {
                kept.push((id, previous));
            }
        });
        self.kept_unreadable = kept;
        opened
    }

    fn put_back_unreadable(&mut self) {
        for (id, ciphertext) in self.kept_unreadable.clone() {
            let Some(field) = self.secret_field_mut(&id) else {
                continue;
            };
            if field.is_empty() {
                *field = ciphertext;
            }
        }
    }

    fn secret_field_mut(&mut self, id: &SecretId) -> Option<&mut String> {
        match id {
            SecretId::Provider(uuid) => self
                .providers
                .iter_mut()
                .find(|provider| provider.uuid == *uuid)
                .map(|provider| &mut provider.api_key),
            SecretId::Access(uuid) => self
                .oauth_conns
                .iter_mut()
                .find(|conn| conn.uuid == *uuid)
                .map(|conn| &mut conn.access_token),
            SecretId::Refresh(uuid) => self
                .oauth_conns
                .iter_mut()
                .find(|conn| conn.uuid == *uuid)
                .map(|conn| &mut conn.refresh_token),
            SecretId::Id(uuid) => self
                .oauth_conns
                .iter_mut()
                .find(|conn| conn.uuid == *uuid)
                .map(|conn| &mut conn.id_token),
            SecretId::Firecrawl => Some(&mut self.web_search.firecrawl_key.0),
            SecretId::Tavily => Some(&mut self.web_search.tavily_key.0),
            SecretId::Exa => Some(&mut self.web_search.exa_key.0),
            SecretId::Mcp { server, name } => self
                .mcp_servers
                .iter_mut()
                .find(|entry| entry.uuid == *server)
                .and_then(|entry| {
                    entry
                        .env
                        .iter_mut()
                        .find(|(key, _)| key == name)
                        .map(|(_, value)| value)
                }),
            SecretId::McpHeader { server, name } => self
                .mcp_servers
                .iter_mut()
                .find(|entry| entry.uuid == *server)
                .and_then(|entry| {
                    entry
                        .headers
                        .iter_mut()
                        .find(|(key, _)| key == name)
                        .map(|(_, value)| value)
                }),
        }
    }

    /// Remove every OAuth conn whose `provider` field is `"clinepass"` and every
    /// model whose `provider_uuid` matches one of the stripped conn uuids. Operates
    /// on a `serde_json::Value` so it runs BEFORE enum deserialization (the
    /// `ClinePass` variant still exists in the type-level enum — this only strips
    /// it from the JSON document). Returns `true` if anything was removed.
    fn strip_clinepass(doc: &mut serde_json::Value) -> bool {
        let mut stripped_uuids: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        // 1) Strip clinepass oauth conns; collect their uuids.
        if let Some(conns) = doc.get_mut("oauth_conns").and_then(|c| c.as_array_mut()) {
            let before = conns.len();
            conns.retain(|c| {
                let is_clinepass = c.get("provider").and_then(|v| v.as_str()) == Some("clinepass");
                if is_clinepass {
                    if let Some(uuid) = c.get("uuid").and_then(|v| v.as_str()) {
                        stripped_uuids.insert(uuid.to_string());
                    }
                }
                !is_clinepass
            });
            if conns.len() == before {
                return false; // nothing stripped; no need to check models
            }
        } else {
            return false; // no oauth_conns key at all
        }

        // 2) Strip orphaned models whose provider_uuid referenced a stripped conn.
        if let Some(models) = doc.get_mut("models").and_then(|m| m.as_array_mut()) {
            models.retain(|m| {
                let uuid = m
                    .get("provider_uuid")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                !stripped_uuids.contains(uuid)
            });
        }

        true
    }

    /// Index of the provider whose `uuid` matches, if any. Used by the
    /// `/settings` load/save mapping to resolve a [`ModelEntry::provider_uuid`]
    /// back to the UI draft's positional `provider_idx`.
    pub fn provider_index_by_uuid(&self, uuid: &str) -> Option<usize> {
        self.providers.iter().position(|p| p.uuid == uuid)
    }

    /// Index of the OAuth connection whose `uuid` matches, if any. Mirrors
    /// [`Self::provider_index_by_uuid`] for the OAuth catalogue.
    pub fn oauth_index_by_uuid(&self, uuid: &str) -> Option<usize> {
        self.oauth_conns.iter().position(|c| c.uuid == uuid)
    }

    /// Upsert a model into the GLOBAL catalogue by uuid, with per-role steal (see
    /// [`upsert_model_entry`]). The caller persists via [`Self::save`] afterwards.
    pub fn upsert_model(&mut self, entry: ModelEntry) {
        upsert_model_entry(&mut self.models, entry);
    }

    /// Remove the global model with `uuid` (no-op if none matches). Catalogue-only —
    /// callers that need agents/sessions nudged back to inherit should use
    /// [`Self::cascade_remove_models`] + the app-level consumer rebind.
    #[allow(dead_code)] // public catalogue primitive; cascade path is preferred at call sites
    pub fn remove_model_by_uuid(&mut self, uuid: &str) {
        self.models.retain(|m| m.uuid != uuid);
    }

    /// Drop every model whose uuid is in `dead`. Returns the uuids that actually existed
    /// and whether any held global Main. Catalogue-only; pair with consumer rebind.
    pub fn cascade_remove_models(
        &mut self,
        dead: &std::collections::HashSet<String>,
    ) -> CascadePurge {
        if dead.is_empty() {
            return CascadePurge::default();
        }
        let main_reset = self
            .models
            .iter()
            .any(|m| dead.contains(&m.uuid) && m.effective_roles().contains(&ModelRole::Main));
        let mut models_removed = Vec::new();
        self.models.retain(|m| {
            if dead.contains(&m.uuid) {
                models_removed.push(m.uuid.clone());
                false
            } else {
                true
            }
        });
        CascadePurge {
            models_removed,
            main_reset,
        }
    }

    /// Remove provider `provider_uuid` and every model whose `provider_uuid` points at it.
    /// No-op if the provider is missing. Catalogue-only; pair with consumer rebind.
    pub fn cascade_remove_provider(&mut self, provider_uuid: &str) -> CascadePurge {
        if !self.providers.iter().any(|p| p.uuid == provider_uuid) {
            return CascadePurge::default();
        }
        let mut dead = std::collections::HashSet::new();
        dead.insert(provider_uuid.to_string());
        let purge = self.remove_models_by_providers(&dead);
        self.providers.retain(|p| p.uuid != provider_uuid);
        purge
    }

    /// Remove oauth connection `conn_uuid` and every model whose `provider_uuid` points
    /// at it (models can anchor on oauth uuids). No-op if the conn is missing.
    /// Catalogue-only; pair with consumer rebind.
    pub fn cascade_remove_oauth_conn(&mut self, conn_uuid: &str) -> CascadePurge {
        if !self.oauth_conns.iter().any(|c| c.uuid == conn_uuid) {
            return CascadePurge::default();
        }
        let mut dead = std::collections::HashSet::new();
        dead.insert(conn_uuid.to_string());
        let purge = self.remove_models_by_providers(&dead);
        self.oauth_conns.retain(|c| c.uuid != conn_uuid);
        purge
    }

    /// Upsert an API provider by uuid (the GUI Connector ProviderForm). A `Some(uuid)`
    /// matching an existing provider EDITS it in place — updating `name`/`endpoint`/
    /// `api_key` while PRESERVING its `api_type` (the form doesn't expose the wire type,
    /// so an OAuth/Codex/koma-free provider keeps its transport). A `None`/empty uuid, or
    /// a uuid with no match, CREATES a new [`ApiType::OpenAiCompatible`] provider (the
    /// default the TUI providers modal also starts from). The caller persists via
    /// [`Self::save`] afterwards.
    ///
    /// The plaintext key is never round-tripped to the webview (see [`PushProvider`] in
    /// `client::render`), so an EMPTY incoming `api_key` on edit means "unchanged" — the
    /// existing stored key is preserved. Only a non-empty incoming key overwrites it. On
    /// create, an empty key just stores empty (nothing to preserve).
    pub fn upsert_provider(
        &mut self,
        uuid: Option<String>,
        name: String,
        endpoint: String,
        api_key: String,
    ) {
        let uuid = uuid.filter(|u| !u.is_empty());
        if let Some(u) = uuid.as_deref() {
            if let Some(slot) = self.providers.iter_mut().find(|p| p.uuid == u) {
                slot.name = name;
                slot.endpoint = endpoint;
                if !api_key.is_empty() {
                    slot.api_key = api_key;
                }
                // `api_type` intentionally preserved (not exposed by the GUI form).
                return;
            }
        }
        self.providers.push(ProviderConn {
            uuid: uuid.unwrap_or_else(new_uuid),
            name,
            api_type: ApiType::OpenAiCompatible,
            endpoint,
            api_key,
            // A user-authored provider (the GUI Connector form) is never ext-managed.
            ext_id: None,
        });
    }

    /// Remove the provider with `uuid` and cascade-drop every model that pointed at it.
    /// No-op if none matches. Catalogue-only; callers that also need agents/sessions
    /// rewritten to inherit should follow with the app-level consumer rebind helper.
    #[allow(dead_code)]
    pub fn remove_provider_by_uuid(&mut self, uuid: &str) {
        let _ = self.cascade_remove_provider(uuid);
    }

    /// Upsert an MCP server by uuid: replace the entry whose uuid matches, else append.
    /// An entry arriving with an EMPTY uuid is treated as brand-new (a fresh uuid is
    /// minted). Config-layer setter shared by the GUI `SetMcpServer` handler; the caller
    /// persists via [`Self::save`] afterwards.
    pub fn upsert_mcp_server(&mut self, mut entry: McpServerEntry) {
        if entry.uuid.is_empty() {
            entry.uuid = new_uuid();
        }
        match self.mcp_servers.iter_mut().find(|s| s.uuid == entry.uuid) {
            Some(slot) => *slot = entry,
            None => self.mcp_servers.push(entry),
        }
    }

    /// Remove the MCP server with `uuid` (no-op if none matches).
    pub fn remove_mcp_server_by_uuid(&mut self, uuid: &str) {
        self.mcp_servers.retain(|s| s.uuid != uuid);
    }

    /// Upsert an installed extension by `id`: replace the entry whose id matches,
    /// else append. Mirrors [`Self::upsert_mcp_server`] but keyed by the extension's
    /// reverse-DNS id (not a uuid). The caller persists via [`Self::save`] afterwards.
    // Registry building block for the install/uninstall command wiring (a later wave);
    // dead until then, like `seed_from_settings`.
    #[allow(dead_code)]
    pub fn upsert_extension(&mut self, mut ext: InstalledExtension) {
        match self
            .installed_extensions
            .iter_mut()
            .find(|e| e.id == ext.id)
        {
            Some(slot) => {
                ext.enabled = slot.enabled;
                ext.activation = slot.activation;
                *slot = ext;
            }
            None => self.installed_extensions.push(ext),
        }
    }

    /// Remove the installed extension with `id` (no-op if none matches). Used by the
    /// uninstall path to purge the registry entry (the on-disk `extensions/<id>/`
    /// dir is removed separately, mirroring the internet/security uninstall shape).
    #[allow(dead_code)]
    pub fn remove_extension_by_id(&mut self, id: &str) {
        self.installed_extensions.retain(|e| e.id != id);
    }

    /// Deregister every configured MCP server that BELONGS to extension `ext_id` (uninstall
    /// step 5): a row whose `ext_id` provenance matches, OR whose stdio `command` path lives
    /// under `extensions/<ext_id>/` — an extension that bundled its own MCP-server binary,
    /// now a dead orphan once that binary is deleted. Returns the count removed; the caller
    /// persists via [`Self::save`] and triggers the live MCP reload afterwards.
    ///
    /// The path test is a LEXICAL, component-wise prefix ([`std::path::Path::starts_with`])
    /// on the CONFIGURED command string — deliberately NOT canonicalized (the binary may
    /// already be gone, so `canonicalize` would fail), and component-wise so
    /// `extensions/<id>` can never match `extensions/<id>-other`. A blank command, or an
    /// unresolved extensions dir, matches nothing (kept).
    pub fn remove_ext_mcp_servers(&mut self, ext_id: &str) -> usize {
        let ext_prefix = crate::model::store::extensions_dir()
            .ok()
            .map(|d| d.join(ext_id));
        let before = self.mcp_servers.len();
        self.mcp_servers.retain(|s| {
            let by_provenance = s.ext_id.as_deref() == Some(ext_id);
            let by_command_path = match &ext_prefix {
                Some(prefix) => {
                    let cmd = s.command.trim();
                    !cmd.is_empty() && std::path::Path::new(cmd).starts_with(prefix)
                }
                None => false,
            };
            // Keep the row UNLESS it belongs to this extension by either signal.
            !(by_provenance || by_command_path)
        });
        before - self.mcp_servers.len()
    }

    /// The installed extension with `id`, if any. Mirrors the `*_by_uuid` lookups.
    #[allow(dead_code)]
    pub fn extension_by_id(&self, id: &str) -> Option<&InstalledExtension> {
        self.installed_extensions.iter().find(|e| e.id == id)
    }

    /// Remove every model whose `provider_uuid` is in `dead` (orphan prevention when the
    /// serving provider/conn is removed). The SINGLE sweep shared by the
    /// `providers.unregister` broker verb, [`Self::cascade_remove_provider`],
    /// [`Self::cascade_remove_oauth_conn`], and [`Self::purge_extension`], so a removed
    /// anchor never leaves a model pointing at a vanished provider.
    pub(crate) fn remove_models_by_providers(
        &mut self,
        dead: &std::collections::HashSet<String>,
    ) -> CascadePurge {
        if dead.is_empty() {
            return CascadePurge::default();
        }
        let main_reset = self.models.iter().any(|m| {
            dead.contains(&m.provider_uuid) && m.effective_roles().contains(&ModelRole::Main)
        });
        let mut models_removed = Vec::new();
        self.models.retain(|m| {
            if dead.contains(&m.provider_uuid) {
                models_removed.push(m.uuid.clone());
                false
            } else {
                true
            }
        });
        CascadePurge {
            models_removed,
            main_reset,
        }
    }

    /// W12b: purge every trace of extension `ext_id` from the global catalogue, on-loop, as one
    /// PURE mutation (the caller persists via [`Self::save`] afterwards). Removes:
    /// - `providers` whose `ext_id == Some(ext_id)` (W12b key-backed gateways),
    /// - `models` whose `provider_uuid` pointed at ANY of those providers OR at one of this
    ///   extension's `oauth_conns` (orphan prevention — the same [`Self::remove_models_by_providers`]
    ///   sweep `providers.unregister` uses),
    /// - `oauth_conns` whose `ext_id == Some(ext_id)` (W11/W12 delegated tokens),
    /// - the extension's `ext_preferred_models` record.
    ///
    /// Order matters: the dead-anchor set (providers ∪ conns) is captured, and the Main-reset
    /// flag computed, BEFORE any removal — so [`ExtPurge::main_reset`] reports whether a model
    /// that held the GLOBAL Main role referenced a now-dead anchor (the caller surfaces the
    /// "main model reset" toast off it; resolution self-heals to koma-free exactly as it does
    /// for any other dangling Main provider). Returns the counts + that flag. Never touches
    /// per-session `session_models` (those live in `AppState`, not `config`).
    pub fn purge_extension(&mut self, ext_id: &str) -> ExtPurge {
        use std::collections::HashSet;
        // Dead anchors: this extension's key-backed providers ∪ its oauth conns.
        let mut dead: HashSet<String> = self
            .providers
            .iter()
            .filter(|p| p.ext_id.as_deref() == Some(ext_id))
            .map(|p| p.uuid.clone())
            .collect();
        dead.extend(
            self.oauth_conns
                .iter()
                .filter(|c| c.ext_id.as_deref() == Some(ext_id))
                .map(|c| c.uuid.clone()),
        );
        // Model sweep (also computes main_reset from dead anchors).
        let model_purge = self.remove_models_by_providers(&dead);
        let before_providers = self.providers.len();
        self.providers
            .retain(|p| p.ext_id.as_deref() != Some(ext_id));
        let providers_removed = before_providers - self.providers.len();
        let before_conns = self.oauth_conns.len();
        self.oauth_conns
            .retain(|c| c.ext_id.as_deref() != Some(ext_id));
        let conns_removed = before_conns - self.oauth_conns.len();
        self.ext_preferred_models.remove(ext_id);
        ExtPurge {
            providers_removed,
            models_removed: model_purge.models_removed.len(),
            model_uuids: model_purge.models_removed,
            conns_removed,
            dead_anchors: dead.into_iter().collect(),
            main_reset: model_purge.main_reset,
        }
    }

    /// Set the `enabled` flag on the MCP server with `uuid`; returns whether one matched.
    pub fn set_mcp_enabled_by_uuid(&mut self, uuid: &str, enabled: bool) -> bool {
        match self.mcp_servers.iter_mut().find(|s| s.uuid == uuid) {
            Some(s) => {
                s.enabled = enabled;
                true
            }
            None => false,
        }
    }

    /// Idempotent migration seed: synthesize the global provider/model catalogue
    /// from the legacy per-session `settings.*` fields the first time it's empty.
    ///
    /// Guard (returns `false`, no mutation): the catalogue is already configured
    /// (`providers` OR `models` non-empty), or there's nothing to seed from
    /// (`settings.api_key` empty — a fresh install with no key yet). Otherwise
    /// synthesizes ONE OpenRouter [`ProviderConn`] (endpoint [`DEFAULT_BASE_URL`],
    /// [`ApiType::OpenAiCompatible`], `api_key` from `settings.api_key`) plus a
    /// Main-role [`ModelEntry`] (`model_id` from `settings.model`, referencing the
    /// new provider's uuid, `route` from `settings.provider` when non-empty), and
    /// returns `true` so the caller persists `config.json`.
    ///
    /// The old `settings.*` fields are left untouched (downgrade-safe); the
    /// resolver's legacy fallback keeps working until this seed runs, after which
    /// the role-resolution path engages. Safe to call repeatedly — the guard makes
    /// every call after the first a no-op.
    ///
    /// Retained for the legacy/migration path: the first-run wizard now writes the
    /// catalogue directly from the entered endpoint, so the wizard no longer calls
    /// this — but it stays as the seed-from-`settings.*` migration entry point.
    #[allow(dead_code)] // legacy/migration seed; wizard writes config directly now
    pub fn seed_from_settings(&mut self, settings: &crate::model::settings::Settings) -> bool {
        if !self.providers.is_empty() || !self.models.is_empty() {
            return false; // already configured
        }
        if settings.api_key.is_empty() {
            return false; // nothing to seed from (fresh install, no key)
        }
        let provider_uuid = new_uuid();
        self.providers.push(ProviderConn {
            uuid: provider_uuid.clone(),
            name: "OpenRouter".to_string(),
            api_type: ApiType::OpenAiCompatible,
            endpoint: crate::config::DEFAULT_BASE_URL.to_string(),
            api_key: settings.api_key.clone(),
            // A migration-seeded provider is native (user's own key).
            ext_id: None,
        });
        self.models.push(ModelEntry {
            uuid: new_uuid(),
            name: "Main".to_string(),
            model_id: settings.model.clone(),
            provider_uuid,
            // Empty provider slug = OpenRouter default routing → no `route` pin.
            route: if settings.provider.is_empty() {
                None
            } else {
                Some(settings.provider.clone())
            },
            roles: vec![ModelRole::Main],
            role: None,
            source_uuid: None,
            context_window: None,
        });
        true
    }

    /// Serialise (pretty-printed) to `~/.koma/config.json`, credentials sealed
    /// and the file readable by its owner only.
    pub fn save(&self) -> Result<()> {
        let directory = base_dir()?;
        std::fs::create_dir_all(&directory)?;
        self.write_sealed(
            &directory.join("config.json"),
            &secret_box::key_for_write()?,
        )
    }
}

/// Strip `role` from `entry`'s EFFECTIVE role set so [`ModelEntry::effective_roles`]
/// can never surface it again — regardless of which field carried it. The role is
/// removed from the `roles` vec, AND when the LEGACY single-`role` field equals `role`
/// it is cleared to `None`.
///
/// The dual clear is load-bearing: `effective_roles` folds the legacy field in ONLY
/// when `roles` is empty, so demoting via the vec alone would leave a role carried
/// solely by an OLD config's legacy field intact — and [`resolve_role`]'s first-wins
/// scan would then still find that stale second holder and shadow the intended one.
///
/// [`resolve_role`]: crate::app::resolve::resolve_role
pub(crate) fn strip_role(entry: &mut ModelEntry, role: ModelRole) {
    entry.roles = entry.effective_roles();
    entry.role = None;
    entry.roles.retain(|r| *r != role);
}

/// Normalize legacy roles and duplicate ownership without changing the first winner.
pub(crate) fn normalize_models(models: &mut [ModelEntry]) {
    let mut seen = Vec::new();
    for entry in models {
        entry.roles = entry.effective_roles();
        entry.role = None;
        entry.roles.retain(|role| {
            if seen.contains(role) {
                false
            } else {
                seen.push(*role);
                true
            }
        });
    }
}

pub(crate) fn serialize_models<S: serde::Serializer>(
    models: &[ModelEntry],
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    let mut models = models.to_vec();
    normalize_models(&mut models);
    models.serialize(serializer)
}

pub(crate) fn deserialize_models<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<ModelEntry>, D::Error> {
    let mut models = Vec::<ModelEntry>::deserialize(deserializer)?;
    normalize_models(&mut models);
    Ok(models)
}

/// Assign exactly one role within a scope. None releases only that role.
/// Catalogue selections remain live references; directly authored entries use upsert.
pub(crate) fn assign_role(
    models: &mut Vec<ModelEntry>,
    role: ModelRole,
    source: Option<&ModelEntry>,
) {
    for entry in models.iter_mut() {
        strip_role(entry, role);
    }
    if let Some(source) = source {
        if let Some(entry) = models
            .iter_mut()
            .find(|e| e.source_uuid.as_deref() == Some(&source.uuid))
        {
            entry.roles.push(role);
        } else {
            let mut entry = source.clone();
            entry.uuid = new_uuid();
            entry.roles = vec![role];
            entry.role = None;
            entry.source_uuid = Some(source.uuid.clone());
            models.push(entry);
        }
    }
}

/// The context window a model upsert stores: the requested one, else whatever the
/// edited entry already has, so a client that sends none never wipes it. `scope` is
/// the catalogue being written; a session clone reads through to its live `global`.
pub(crate) fn kept_context_window(
    scope: &[ModelEntry],
    global: &[ModelEntry],
    uuid: Option<&str>,
    requested: Option<u64>,
) -> Option<u64> {
    requested.filter(|tokens| *tokens > 0).or_else(|| {
        let entry = scope.iter().chain(global).find(|m| Some(m.uuid.as_str()) == uuid)?;
        let live = entry
            .source_uuid
            .as_deref()
            .and_then(|source| global.iter().find(|m| m.uuid == source));
        live.unwrap_or(entry).context_window
    })
}

/// Upsert `entry` into a model `list` by uuid with per-role STEAL (the invariant that
/// each role is held by at most ONE model within a given scope): every role `entry` now
/// holds is first removed from every OTHER model in `list` — from BOTH its `roles` vec
/// and its legacy `role` field (via [`strip_role`]) — then `entry` replaces its
/// uuid-match (or is appended). An `entry` arriving with an EMPTY uuid is treated as
/// brand-new (a fresh uuid is minted).
///
/// The legacy-field clear is what makes the FIRST-WINS resolver correct: without it, an
/// OTHER model that held the stolen role only through its legacy single-`role` field
/// (an old config) would stay an effective holder, and `resolve_role` could pick it over
/// the just-saved entry.
///
/// Scope-agnostic on purpose: the GLOBAL catalogue (`AppConfig::models`, via
/// [`AppConfig::upsert_model`]) and each session's LOCAL override layer
/// (`settings.session_models`, called directly by the GUI `SetModel` handler) each keep
/// the invariant INDEPENDENTLY, so a global Main and a session Main can coexist (session
/// wins at resolve). Mirrors the TUI settings modal's per-scope role-steal, lifted to the
/// config layer so the daemon's gui handler and the mode share one implementation.
pub(crate) fn upsert_model_entry(list: &mut Vec<ModelEntry>, mut entry: ModelEntry) {
    if entry.uuid.is_empty() {
        entry.uuid = new_uuid();
    }
    // The roles the incoming entry claims — folded through `effective_roles` so a
    // (hypothetical) legacy-field entry still steals the right role from others.
    let claimed = entry.effective_roles();
    entry.roles = claimed.clone();
    entry.role = None;
    for other in list.iter_mut() {
        if other.uuid != entry.uuid {
            for role in &claimed {
                strip_role(other, *role);
            }
        }
    }
    match list.iter_mut().find(|m| m.uuid == entry.uuid) {
        Some(slot) => *slot = entry,
        None => list.push(entry),
    }
}

#[cfg(test)]
#[path = "app_config_mcp_serde_tests.rs"]
mod mcp_serde_tests;

#[cfg(test)]
#[path = "app_config_oauth_provider_wire_tests.rs"]
mod oauth_provider_wire_tests;

#[cfg(test)]
#[path = "app_config_oauth_conn_serde_tests.rs"]
mod oauth_conn_serde_tests;

#[cfg(test)]
#[path = "app_config_provider_conn_serde_tests.rs"]
mod provider_conn_serde_tests;

#[cfg(test)]
#[path = "app_config_ext_purge_tests.rs"]
mod ext_purge_tests;

#[cfg(test)]
#[path = "app_config_clinepass_migration_tests.rs"]
mod clinepass_migration_tests;

// W13: additional regression suite — pure addition, sibling file, never touches any module
// above.
#[cfg(test)]
#[path = "app_config_test.rs"]
mod app_config_test;

#[cfg(test)]
#[path = "model_ownership_test.rs"]
mod model_ownership_test;
