//! Config projection for the GUI host-relay bridge (the `Config` envelope both
//! host states push) — split out of `project.rs` for file size (pure code
//! motion, no behaviour change).
//!
//! [`ConfigProjection`] snapshots the daemon's authoritative config
//! (providers/models/mcp/palette) off either an attached [`crate::ipc::proto::GlobalSnapshot`]
//! or a directly-loaded [`crate::model::app_config::AppConfig`] (the swapper's
//! pre-attach path); [`push_config`] serialises it into a [`PushEnvelope::Config`]
//! and dedups on `last.config_json`.
//!
//! `color_hex` moved HERE (not `push_proto.rs`): its only callers
//! (`push_palette_from_config`, `push_config`) both live in this file — the
//! minimal-bump placement. `push_palette_from_config` is bumped to `pub(super)`
//! (not private) because `project.rs`'s `serialize_and_push` — a SIBLING module
//! now, after this split — calls it too (the chat Snapshot's palette uses the
//! SAME resolved colours as the swapper Config palette).

use super::push_loop::PushState;
use super::push_proto::{
    PushEnvelope, PushMcpProject, PushMcpServer, PushModel, PushPalette, PushPaletteInfo,
    PushProvider,
};

/// Resolve a ratatui [`Color`] to a `#rrggbb` string, mirroring the fallbacks the
/// GUI host uses elsewhere (near-black bg, near-white fg for non-Rgb palettes).
fn color_hex(c: ratatui::style::Color, fallback: &str) -> String {
    match c {
        ratatui::style::Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        _ => fallback.to_string(),
    }
}

/// Whether a palette's `bg` reads as a dark background, via relative luminance
/// (ITU-R BT.709 coefficients, threshold at the midpoint). Non-`Rgb` colours fall
/// back to `true` (matches the dark-palette fallback `color_hex` uses for `bg`).
/// This is the SINGLE place `PushPalette::dark` is derived from — both the
/// Snapshot palette and the swapper Config palette route through
/// `push_palette_from_config` below, so every consumer stays in sync automatically.
fn palette_is_dark(bg: ratatui::style::Color) -> bool {
    match bg {
        ratatui::style::Color::Rgb(r, g, b) => {
            let luminance = 0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32;
            luminance < 128.0
        }
        _ => true,
    }
}

/// The GUI-relevant slice of the daemon's authoritative config, cached by
/// [`push_loop`] from each incoming full [`crate::ipc::proto::StateSnapshot`] so the
/// `Config` envelope can be (re)built + diffed independently of the frame stream — e.g.
/// re-emitted on a `Ready` reload without waiting for the next snapshot. Mirrors the
/// four `GlobalSnapshot` config fields: `models` is the GLOBAL scope, `session_models`
/// the foreground session's LOCAL override scope.
pub(super) struct ConfigProjection {
    providers: Vec<crate::model::app_config::ProviderConn>,
    models: Vec<crate::model::app_config::ModelEntry>,
    session_models: Vec<crate::model::app_config::ModelEntry>,
    main_configured: Option<bool>,
    mcp_servers: Vec<crate::model::app_config::McpServerEntry>,
    mcp_project: Option<crate::ipc::proto::McpProjectSnapshot>,
    oauth_conn_uuids: Vec<String>,
    palette: PushPalette,
    palette_name: String,
    /// Live per-server tool counts from `McpManager::server_status_cached()`.
    mcp_status: std::collections::HashMap<String, usize>,
    /// Per-server error strings from `McpManager::server_errors()`.
    mcp_errors: std::collections::HashMap<String, String>,
    /// W12b: model_uuid → the extension id that flagged it its recommended `default`
    /// (inverted from `AppConfig::ext_preferred_models`). Drives the additive `recommendedBy`
    /// hint on the model wire rows. Populated on the `from_app_config` (swapper) path which
    /// holds the full config; empty on the attached `from_global` path (the `GlobalSnapshot`
    /// does not yet carry it — deferred with the React picker-badge rendering).
    ext_recommended: std::collections::HashMap<String, String>,
}

impl ConfigProjection {
    /// Snapshot the config slice off a [`crate::ipc::proto::GlobalSnapshot`].
    pub(super) fn from_global(g: &crate::ipc::proto::GlobalSnapshot) -> Self {
        Self {
            providers: g.providers.clone(),
            models: g.config_models.clone(),
            session_models: g.session_models.clone(),
            main_configured: g.main_configured,
            mcp_servers: g.mcp_servers.clone(),
            mcp_project: g.mcp_project.clone(),
            oauth_conn_uuids: g.oauth_conn_uuids.clone(),
            palette: palette_from_global(g),
            palette_name: g.palette.clone(),
            mcp_status: std::collections::HashMap::new(),
            mcp_errors: std::collections::HashMap::new(),
            // Attached path: the GlobalSnapshot doesn't carry ext_preferred_models yet
            // (deferred with the picker-badge UI); no recommend hints on this path.
            ext_recommended: std::collections::HashMap::new(),
        }
    }

    /// Snapshot the config slice directly off an in-memory [`AppConfig`].
    ///
    /// Used by the GUI SWAPPER (`host_swapper`), which holds no daemon snapshot to
    /// source config from — it reads the loaded global config directly so the Connector
    /// shows the real providers/models/mcp on FIRST open. `session_models` (the per-
    /// session LOCAL override scope) is empty here: the swapper has no foreground session.
    pub(super) fn from_app_config(cfg: &crate::model::app_config::AppConfig) -> Self {
        Self {
            providers: cfg.providers.clone(),
            models: cfg.models.clone(),
            session_models: Vec::new(),
            main_configured: Some(
                crate::app::resolve::resolve_role(
                    cfg,
                    &crate::model::settings::Settings::default(),
                    crate::model::app_config::ModelRole::Main,
                )
                .is_some_and(|r| r.is_usable() && r.is_routable()),
            ),
            mcp_servers: cfg.mcp_servers.clone(),
            mcp_project: None,
            oauth_conn_uuids: cfg.oauth_conns.iter().map(|c| c.uuid.clone()).collect(),
            palette: push_palette_from_config(cfg),
            palette_name: cfg.palette.clone(),
            mcp_status: std::collections::HashMap::new(),
            mcp_errors: std::collections::HashMap::new(),
            // Invert ext_id → model_uuid into model_uuid → ext_id for the recommendedBy hint.
            ext_recommended: cfg
                .ext_preferred_models
                .iter()
                .map(|(ext, model)| (model.clone(), ext.clone()))
                .collect(),
        }
    }

    /// Inject live MCP server status (tool counts + error strings) from the
    /// `McpManager`. Called by the push loop after each `from_global` to
    /// overlay runtime connection state onto the config projection.
    pub(super) fn set_mcp_status(
        &mut self,
        status: std::collections::HashMap<String, usize>,
        errors: std::collections::HashMap<String, String>,
    ) {
        self.mcp_status = status;
        self.mcp_errors = errors;
    }
}

/// Build a [`PushPalette`] (the React chat/chrome palette roles) from an
/// [`crate::model::app_config::AppConfig`], resolving the TUI [`crate::view::theme::Palette`]
/// so a non-default theme's colours (bg/fg/accent/dim/panel) are all correct. Fallbacks
/// mirror the dark palette. Shared by the Snapshot palette + the swapper Config palette.
pub(super) fn push_palette_from_config(cfg: &crate::model::app_config::AppConfig) -> PushPalette {
    let pal = crate::view::theme::palette(cfg);
    PushPalette {
        bg: color_hex(pal.bg, "#000000"),
        fg: color_hex(pal.fg, "#c8d3f5"),
        accent: color_hex(pal.accent, "#39ff14"),
        dim: color_hex(pal.dim, "#adadad"),
        panel: color_hex(pal.panel, "#2b2f38"),
        warn: color_hex(pal.warn, "#ffb43c"),
        success: color_hex(pal.success, "#00c853"),
        info: color_hex(pal.info, "#50c8ff"),
        error: color_hex(pal.error, "#ff3c3c"),
        dark: palette_is_dark(pal.bg),
    }
}

/// Rebuild a [`PushPalette`] from a [`crate::ipc::proto::GlobalSnapshot`] (the ATTACHED
/// path's Config source). The renderer's palette selection lives entirely in the
/// `palette`-registry NAME (theme/accent are deprecated and unread — see `AppConfig`), so a
/// minimal [`crate::model::app_config::AppConfig`] carrying just that name resolves to the
/// exact same [`crate::view::theme::Palette`] the attached Snapshot pushes.
fn palette_from_global(g: &crate::ipc::proto::GlobalSnapshot) -> PushPalette {
    let cfg = crate::model::app_config::AppConfig {
        palette: g.palette.clone(),
        ..Default::default()
    };
    push_palette_from_config(&cfg)
}

/// Map a persisted [`crate::model::app_config::ModelRole`] to its lowercase wire token
/// (matches the React role tokens + the config serde form).
fn role_token(r: crate::model::app_config::ModelRole) -> &'static str {
    use crate::model::app_config::ModelRole;
    match r {
        ModelRole::Main => "main",
        ModelRole::Awareness => "awareness",
        ModelRole::Safeguard => "safeguard",
        ModelRole::Compactor => "compactor",
        ModelRole::Planner => "planner",
        ModelRole::CyberRed => "cyber-red",
        ModelRole::CyberBlue => "cyber-blue",
        ModelRole::CyberResearch => "cyber-researcher",
    }
}

/// Build one [`PushModel`] from a persisted [`crate::model::app_config::ModelEntry`],
/// tagged with its `scope` (`"global"` / `"local"`). Roles fold in the legacy single-
/// role field via `effective_roles`.
fn push_model(m: &crate::model::app_config::ModelEntry, scope: &'static str) -> PushModel {
    PushModel {
        id: m.uuid.clone(),
        name: m.name.clone(),
        model_id: m.model_id.clone(),
        provider: m.provider_uuid.clone(),
        route: m.route.clone().unwrap_or_default(),
        roles: m.effective_roles().into_iter().map(role_token).collect(),
        scope,
        context_window: m.context_window,
        free: false,
        // A local override remembers the global uuid it was cloned from (set by
        // `set_session_main`); `None` on every global entry.
        source_uuid: m.source_uuid.clone(),
        // Set by `push_config` from the projection's ext_recommended map (None by default).
        recommended_by: None,
    }
}

/// Build the SYNTHETIC "advertised free" [`PushModel`] the host prepends to the model
/// quick-picker (wave-3+4 free-pin): the keyless koma-free tier as a special top row.
///
/// Its `id` is the opaque [`crate::service::koma_free::KOMA_FREE_SENTINEL`] (NOT a real
/// `ModelEntry` uuid) so a pick round-trips as `SetSessionMain { model_uuid:
/// Some(sentinel) }` and routes through the `/free` find-or-create flow. `provider` is
/// bound to an EXISTING koma-free `ProviderConn` uuid when one is already provisioned (so
/// React's `modelId`+`provider` active-match lights the checkmark after a free pick),
/// else empty (it is minted lazily on first selection). `scope:"global"` + `free:true`.
fn koma_free_synthetic_model(providers: &[crate::model::app_config::ProviderConn]) -> PushModel {
    let provider = providers
        .iter()
        .find(|p| p.api_type == crate::model::app_config::ApiType::KomaFree)
        .map(|p| p.uuid.clone())
        .unwrap_or_default();
    PushModel {
        id: crate::service::koma_free::KOMA_FREE_SENTINEL.to_string(),
        name: "koma free".to_string(),
        model_id: crate::service::koma_free::KOMA_FREE_MODEL.to_string(),
        provider,
        route: String::new(),
        roles: vec!["main"],
        scope: "global",
        context_window: None,
        free: true,
        // The synthetic free row is not a clone of any global — no source identity.
        source_uuid: None,
        // The synthetic free row is never an extension recommendation.
        recommended_by: None,
    }
}

/// Serialise `cfg` into a [`PushEnvelope::Config`] and push it if it changed since the
/// last call. Called every frame from [`push_loop`]; `last.config_json` dedups so an
/// unchanged catalogue is silent, and a `Ready` reset re-emits the full current config.
/// A `None` projection (no snapshot seen yet) is a no-op.
pub(super) fn push_config(
    cfg: Option<&ConfigProjection>,
    push: &dyn Fn(String),
    last: &mut PushState,
) {
    let Some(cfg) = cfg else { return };
    use crate::model::app_config::McpTransport;

    let providers: Vec<PushProvider> = cfg
        .providers
        .iter()
        .map(|p| PushProvider {
            id: p.uuid.clone(),
            name: p.name.clone(),
            endpoint: p.endpoint.clone(),
            has_key: !p.api_key.is_empty(),
            is_koma_free: p.api_type == crate::model::app_config::ApiType::KomaFree,
        })
        .collect();

    // Resolve the (at most one) koma-free-backed provider so real minted entries
    // (global via `ensure_koma_free_config`, or local via `/free`) can be told apart
    // from an ordinary model that merely happens to share the "koma free" display name.
    let koma_free_provider_uuid: Option<&str> = cfg
        .providers
        .iter()
        .find(|p| p.api_type == crate::model::app_config::ApiType::KomaFree)
        .map(|p| p.uuid.as_str());
    let is_koma_free_backed = |m: &crate::model::app_config::ModelEntry| {
        koma_free_provider_uuid.is_some_and(|uuid| m.provider_uuid == uuid)
    };
    // The quick-picker only lists GLOBAL models. `/free` and the synthetic-row
    // pick write a SESSION-LOCAL override and never a `config.models` entry, so a
    // local koma-free row must not hide the advertised one — otherwise picking
    // koma free (or switching away from it) removes it from the list while the
    // TUI `/free` command still works. A GLOBAL koma-free model (onboarding
    // `ensure_koma_free_config`) does supersede the synthetic row, and that real
    // entry gets `free:true` so the badge moves onto it.
    let has_global_koma_free_entry = cfg.models.iter().any(is_koma_free_backed);
    let mut models: Vec<PushModel> = if has_global_koma_free_entry {
        Vec::new()
    } else {
        vec![koma_free_synthetic_model(&cfg.providers)]
    };
    models.extend(cfg.models.iter().map(|m| {
        let mut pm = push_model(m, "global");
        if is_koma_free_backed(m) {
            pm.free = true;
        }
        // W12b: additive picker hint — which extension recommends this model as its default.
        pm.recommended_by = cfg.ext_recommended.get(&m.uuid).cloned();
        pm
    }));
    models.extend(cfg.session_models.iter().map(|m| {
        let mut pm = push_model(m, "local");
        if let Some(source) = m
            .source_uuid
            .as_ref()
            .and_then(|id| cfg.models.iter().find(|entry| &entry.uuid == id))
        {
            pm.name = source.name.clone();
            pm.model_id = source.model_id.clone();
            pm.provider = source.provider_uuid.clone();
            pm.route = source.route.clone().unwrap_or_default();
            pm.context_window = source.context_window;
        }
        if is_koma_free_backed(m) {
            pm.free = true;
        }
        pm.recommended_by = cfg.ext_recommended.get(&m.uuid).cloned();
        pm
    }));

    // The current session Main override (the quick-picker's selected value): the local
    // entry that holds the Main role, if any (else `null` = inherit the global Main).
    let session_main_uuid = cfg
        .session_models
        .iter()
        .find(|m| {
            m.effective_roles()
                .contains(&crate::model::app_config::ModelRole::Main)
        })
        .map(|m| m.uuid.clone());

    let push_mcp = |s: &crate::model::app_config::McpServerEntry,
                    scope: &'static str,
                    approval: Option<&'static str>,
                    overridden: bool| PushMcpServer {
        id: s.uuid.clone(),
        name: s.name.clone(),
        enabled: s.enabled,
        transport: match s.transport {
            McpTransport::Stdio => "stdio",
            McpTransport::Http => "http",
        },
        command: s.command.clone(),
        args: s.args.join(" "),
        env: s
            .env
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", "),
        url: s.url.clone(),
        argv: s.args.clone(),
        env_pairs: s.env.clone(),
        headers: crate::app::mode::mcp::mask_headers(&s.headers),
        cwd: s.cwd.clone().unwrap_or_default(),
        startup_timeout_ms: s.startup_timeout_ms,
        tool_timeout_ms: s.tool_timeout_ms,
        allowed_tools: s.allowed_tools.clone(),
        disabled_tools: s.disabled_tools.clone(),
        tool_count: cfg.mcp_status.get(&s.uuid).copied().unwrap_or(0),
        error: cfg.mcp_errors.get(&s.uuid).cloned(),
        scope,
        approval,
        overridden,
    };
    let approved_project_names: Vec<String> = cfg
        .mcp_project
        .iter()
        .flat_map(|p| p.servers.iter())
        .filter(|r| r.approval == "approved" && r.entry.enabled)
        .map(|r| crate::app::mcp::sanitize_name(&r.entry.name))
        .collect();
    let mut mcp: Vec<PushMcpServer> = cfg
        .mcp_servers
        .iter()
        .map(|s| {
            let overridden =
                approved_project_names.contains(&crate::app::mcp::sanitize_name(&s.name));
            push_mcp(s, "user", None, overridden)
        })
        .collect();
    if let Some(project) = &cfg.mcp_project {
        mcp.extend(project.servers.iter().map(|r| {
            let approval = match r.approval.as_str() {
                "approved" => "approved",
                "changed" => "changed",
                _ => "pending",
            };
            push_mcp(&r.entry, "project", Some(approval), false)
        }));
    }

    // FIRST-RUN: no usable Main route = a global OR local model that (a) holds the Main
    // role AND (b) is bound to a provider OR an OAuth connection that actually exists.
    // An empty config (no providers/oauth_conns, or a Main model whose backing entry was
    // deleted) → onboarding. This is the projection-level proxy for the daemon's
    // `resolve_role(Main).is_usable()` gate (which needs a `Settings` this config-only
    // projection doesn't carry) — mirroring `resolve.rs`'s `from_entry`, which falls back
    // to `config.oauth_conns` when `config.providers` has no match (Claude/Codex/xAI
    // login-backed Main models).
    let has_usable_main = cfg.models.iter().chain(cfg.session_models.iter()).any(|m| {
        m.effective_roles()
            .contains(&crate::model::app_config::ModelRole::Main)
            && (cfg.providers.iter().any(|p| p.uuid == m.provider_uuid)
                || cfg.oauth_conn_uuids.contains(&m.provider_uuid))
    });
    let needs_onboarding = !cfg.main_configured.unwrap_or(has_usable_main);

    // Available theme registry keys for the onboarding theme step + Settings picker.
    let themes: Vec<&'static str> = crate::view::theme::PALETTES
        .iter()
        .map(|(name, _)| *name)
        .collect();

    // Full palette catalogue WITH resolved colours for the Settings Appearance grid: call
    // each registry constructor and flatten its 11 role colours to `#rrggbb` in the fixed
    // order the GUI paints its movie-strip cards from — reusing the SAME `color_hex`
    // conversion + fallbacks `push_palette_from_config` uses for the chat palette.
    let palettes: Vec<PushPaletteInfo> = crate::view::theme::PALETTES
        .iter()
        .map(|(name, build)| {
            let p = build();
            PushPaletteInfo {
                name: (*name).to_string(),
                colors: vec![
                    color_hex(p.bg, "#000000"),
                    color_hex(p.fg, "#c8d3f5"),
                    color_hex(p.dim, "#adadad"),
                    color_hex(p.accent, "#39ff14"),
                    color_hex(p.panel, "#2b2f38"),
                    color_hex(p.sel_bg, "#39ff14"),
                    color_hex(p.sel_fg, "#000000"),
                    color_hex(p.success, "#00c853"),
                    color_hex(p.warn, "#ffb43c"),
                    color_hex(p.error, "#ff3c3c"),
                    color_hex(p.info, "#50c8ff"),
                ],
            }
        })
        .collect();

    let env = PushEnvelope::Config {
        providers,
        models,
        mcp,
        palette: cfg.palette.clone(),
        session_main_uuid,
        themes,
        palettes,
        theme: cfg.palette_name.clone(),
        needs_onboarding,
        mcp_project: cfg.mcp_project.as_ref().map(|p| PushMcpProject {
            file: p.file.clone(),
            error: p.error.clone(),
        }),
    };
    if let Ok(json) = serde_json::to_string(&env) {
        if last.config_json.as_deref() != Some(json.as_str()) {
            last.config_json = Some(json.clone());
            push(json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::app_config::{ApiType, ModelEntry, ModelRole, ProviderConn};
    use crate::service::koma_free::{KOMA_FREE_MODEL, KOMA_FREE_SENTINEL};

    fn projection(models: Vec<ModelEntry>, session_models: Vec<ModelEntry>) -> ConfigProjection {
        ConfigProjection {
            providers: vec![ProviderConn {
                uuid: "free-prov".into(),
                name: "koma free".into(),
                api_type: ApiType::KomaFree,
                endpoint: crate::service::koma_free::KOMA_FREE_ENDPOINT.into(),
                api_key: String::new(),
                ext_id: None,
            }],
            models,
            session_models,
            main_configured: Some(true),
            mcp_servers: vec![],
            mcp_project: None,
            oauth_conn_uuids: vec![],
            palette: PushPalette {
                bg: "#000000".into(),
                fg: "#ffffff".into(),
                accent: "#39ff14".into(),
                dim: "#888888".into(),
                panel: "#111111".into(),
                warn: "#ffb43c".into(),
                success: "#00c853".into(),
                info: "#50c8ff".into(),
                error: "#ff3c3c".into(),
                dark: true,
            },
            palette_name: "koma".into(),
            mcp_status: std::collections::HashMap::new(),
            mcp_errors: std::collections::HashMap::new(),
            ext_recommended: std::collections::HashMap::new(),
        }
    }

    fn local_free() -> ModelEntry {
        ModelEntry {
            uuid: "local-free".into(),
            name: "koma free".into(),
            model_id: KOMA_FREE_MODEL.into(),
            provider_uuid: "free-prov".into(),
            roles: vec![ModelRole::Main],
            ..Default::default()
        }
    }

    /// Global model ids the quick-picker actually lists (`scope == "global"`).
    fn global_picker_ids(cfg: &ConfigProjection) -> Vec<String> {
        let mut last = PushState::new();
        let json = std::cell::RefCell::new(String::new());
        push_config(Some(cfg), &|s| *json.borrow_mut() = s, &mut last);
        let v: serde_json::Value = serde_json::from_str(&json.borrow()).unwrap();
        v["models"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["scope"] == "global")
            .map(|m| m["id"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn session_local_koma_free_keeps_advertised_picker_row() {
        let ids = global_picker_ids(&projection(vec![], vec![local_free()]));
        assert!(
            ids.iter().any(|id| id == KOMA_FREE_SENTINEL),
            "picker lost koma free after a session pin: {ids:?}"
        );
    }

    #[test]
    fn global_koma_free_model_replaces_synthetic_row() {
        let global = ModelEntry {
            uuid: "global-free".into(),
            ..local_free()
        };
        let ids = global_picker_ids(&projection(vec![global], vec![]));
        assert!(
            !ids.iter().any(|id| id == KOMA_FREE_SENTINEL),
            "synthetic row duplicated a global koma-free model: {ids:?}"
        );
        assert!(ids.iter().any(|id| id == "global-free"));
    }

    #[test]
    fn mcp_header_values_never_reach_the_webview() {
        let mut cfg = projection(vec![], vec![]);
        cfg.mcp_servers = vec![crate::model::app_config::McpServerEntry {
            uuid: "m1".into(),
            name: "gh".into(),
            args: vec!["a b".into()],
            headers: vec![("Authorization".into(), "Bearer sekret-token".into())],
            ..Default::default()
        }];
        let mut last = PushState::new();
        let json = std::cell::RefCell::new(String::new());
        push_config(Some(&cfg), &|s| *json.borrow_mut() = s, &mut last);
        assert!(!json.borrow().contains("sekret-token"));
        let v: serde_json::Value = serde_json::from_str(&json.borrow()).unwrap();
        assert_eq!(v["mcp"][0]["headers"][0][0], "Authorization");
        assert_eq!(
            v["mcp"][0]["headers"][0][1],
            crate::app::mode::mcp::HEADER_KEEP
        );
        assert_eq!(v["mcp"][0]["argv"][0], "a b");
    }

    fn mcp_rows(approval: &str) -> Vec<serde_json::Value> {
        use crate::model::app_config::McpServerEntry;
        let entry = |uuid: &str, name: &str, enabled: bool| McpServerEntry {
            uuid: uuid.into(),
            name: name.into(),
            enabled,
            ..Default::default()
        };
        let mut cfg = projection(vec![], vec![]);
        cfg.mcp_servers = vec![entry("u1", "Fs", true), entry("u2", "other", true)];
        cfg.mcp_project = Some(crate::ipc::proto::McpProjectSnapshot {
            file: "/p/.mcp.json".into(),
            error: None,
            servers: vec![crate::ipc::proto::McpProjectServerSnapshot {
                entry: entry("p1", "fs", approval == "approved"),
                approval: approval.into(),
            }],
        });
        let mut last = PushState::new();
        let json = std::cell::RefCell::new(String::new());
        push_config(Some(&cfg), &|s| *json.borrow_mut() = s, &mut last);
        let v: serde_json::Value = serde_json::from_str(&json.borrow()).unwrap();
        assert_eq!(v["mcpProject"]["file"], "/p/.mcp.json");
        v["mcp"].as_array().unwrap().clone()
    }

    #[test]
    fn project_rows_carry_scope_and_approval_and_override_user_rows_only_when_approved() {
        let rows = mcp_rows("approved");
        assert_eq!(rows[2]["scope"], "project");
        assert_eq!(rows[2]["approval"], "approved");
        assert_eq!(rows[0]["scope"], "user");
        assert_eq!(rows[0]["overridden"], true);
        assert!(rows[1].get("overridden").is_none());

        let rows = mcp_rows("pending");
        assert_eq!(rows[2]["approval"], "pending");
        assert!(rows[0].get("overridden").is_none());
    }
}
