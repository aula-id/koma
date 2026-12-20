//! Shared ownership resolution. Session > global > valid legacy > default.
//! Explicit broken assignments remain configuration errors; dispatch defaults only
//! apply when the role has no owner. Onboarding uses the configured resolver.

use std::collections::HashSet;

use crate::app::state::AgentMode;
use crate::config::DEFAULT_BASE_URL;
use crate::model::agent_def::AgentDef;
use crate::model::app_config::{
    new_uuid, ApiType, AppConfig, ModelEntry, ModelRole, OAuthConn, OAuthProvider,
};
use crate::model::settings::Settings;
use crate::service::koma_free::{KOMA_FREE_ENDPOINT, KOMA_FREE_MODEL};
use crate::service::openrouter::Conn;

/// One fully-resolved route for a runtime role: everything a client call needs to
/// reach the right model on the right provider, with no further config lookups.
///
/// `route` is the OpenRouter upstream-provider pin (`None` = automatic routing).
/// `effort` carries the reasoning-effort token and is only ever non-empty for the
/// Main role (the only role that exposes effort today); every other role resolves
/// it to `String::new()`.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub model_id: String,
    pub provider_uuid: String,
    pub endpoint: String,
    pub api_key: String,
    // The provider's wire type. Consumed at the call boundary via
    // [`Resolved::is_routable`]: all live `ApiType` variants that the runtime
    // can POST (OpenAI-compat, Anthropic Messages, Codex, KomaFree, CommandCode)
    // return true — see [`ApiType::is_routable`]. The client branches on
    // `api_type` at the transport layer; this gate lives one level up at resolution.
    pub api_type: ApiType,
    pub route: Option<String>,
    // Consumed by the MAIN streaming path (passed as the `effort` param of
    // `stream_complete`). Non-empty only for the Main role; every other role
    // resolves it to "".
    pub effort: String,
    /// Provider-specific identity carried onto the [`Conn`]: for a Codex OAuth
    /// route the ChatGPT `chatgpt-account-id`; for a Kilo OAuth route the
    /// organization id; "" for a static-key route. Filled by the OAuth
    /// resolution path (a later wave); every non-OAuth construction site sets "".
    pub account_id: String,
    /// The [`OAuthConn`](crate::model::app_config::OAuthConn) uuid this route
    /// authenticates through, threaded onto the [`Conn`] so the send-time
    /// `fresh_key` hook can refresh a near-expiry token. "" = static key (no
    /// refresh). Filled by the OAuth resolution path (a later wave).
    pub oauth_uuid: String,
    /// The stable per-install id sent as the koma-free `X-Koma` header, carried
    /// onto the [`Conn`]. Non-empty ONLY for an `ApiType::KomaFree` route (copied
    /// from `AppConfig::install_id`); "" for every other route.
    pub install_id: String,
    /// The context window the user set on the model entry, in tokens. 0 = unset, which
    /// is also every route that has no entry (legacy, free fallback).
    pub context_window: u64,
}

impl Resolved {
    /// Borrow this route's `endpoint` + `api_key` (+ wire type + OAuth identity)
    /// as a [`Conn`] for a client call (the connection part of the route —
    /// "where + auth + how").
    pub fn conn(&self) -> Conn<'_> {
        Conn {
            endpoint: &self.endpoint,
            api_key: &self.api_key,
            api_type: self.api_type,
            account_id: &self.account_id,
            oauth_uuid: &self.oauth_uuid,
            install_id: &self.install_id,
        }
    }

    /// The OpenRouter upstream-provider pin as a slug (`""` = automatic routing),
    /// the form the client's `provider_routing_for` expects.
    pub fn provider(&self) -> &str {
        self.route.as_deref().unwrap_or("")
    }

    /// Whether this route can actually be dispatched. Delegates to
    /// [`ApiType::is_routable`] (OpenAI-compat, Anthropic Messages, Codex,
    /// KomaFree, CommandCode). The call boundary checks this BEFORE dispatch:
    /// the interactive Main path emits a [`crate::service::StreamEvent::Error`] and
    /// does not POST if false; secondary roles skip gracefully.
    pub fn is_routable(&self) -> bool {
        self.api_type.is_routable()
    }

    /// Whether this route carries usable auth — the predicate the "is there a
    /// usable Main route?" client-build / first-run gates check.
    ///
    /// A static-key or OAuth route is usable when its `api_key` (bearer /
    /// access-token) is non-empty; a [`ApiType::KomaFree`] route is KEYLESS by
    /// design (auth rides the `X-Koma`/`X-Session` headers, not `Authorization`),
    /// so it is usable with an empty key. Purely a drop-in for the old
    /// `!r.api_key.is_empty()` gate: identical for every other wire type, it only
    /// flips koma-free from "no route" to "usable" so a keyless free-tier user
    /// reaches Chat instead of being re-onboarded.
    ///
    /// A [`ApiType::ClaudeSub`] ("ClaudeAI (Plan)") route is keyless too: the user's
    /// own claude CLI owns its login, so it is usable with an empty key (on macOS and
    /// Linux only: elsewhere a Plan conn from a synced config is never usable). Without this,
    /// `main_fallback_reason` would silently downgrade a Plan Main to koma-free.
    pub fn is_usable(&self) -> bool {
        !self.api_key.trim().is_empty()
            || self.api_type == ApiType::KomaFree
            || (self.api_type == ApiType::ClaudeSub && crate::service::claude_sub::SUPPORTED)
    }
}

/// Find a registered [`ModelEntry`] by `uuid`, checking `settings.session_models`
/// first (per-session overrides win), then the global `config.models`. Returns
/// `None` when no entry with that uuid exists in either catalogue.
fn find_model_entry<'a>(
    config: &'a AppConfig,
    settings: &'a Settings,
    uuid: &str,
) -> Option<&'a ModelEntry> {
    settings
        .session_models
        .iter()
        .find(|e| e.uuid == uuid)
        .or_else(|| config.models.iter().find(|e| e.uuid == uuid))
}

/// Whether `entry` matches `slug`, tried against `model_id`, `name`, and
/// `uuid` — case-insensitively (ASCII). This is deliberately permissive: an
/// agent/extension author may name a model by any of the three identities a
/// user would recognise it by in the catalogue UI.
fn slug_matches(entry: &ModelEntry, slug: &str) -> bool {
    entry.model_id.eq_ignore_ascii_case(slug)
        || entry.name.eq_ignore_ascii_case(slug)
        || entry.uuid.eq_ignore_ascii_case(slug)
}

/// Find a registered [`ModelEntry`] by SLUG (matched against `model_id`,
/// `name`, or `uuid`, case-insensitively), checking `settings.session_models`
/// first (per-session overrides win), then the global `config.models`. This is
/// the spawn-time counterpart to [`find_model_entry`] (which matches by uuid
/// only): a manifest-declared `SubAgentDef::model` or an `agents.spawn`
/// override's `model` is a human-typed SLUG, not a registered uuid, so it needs
/// the broader match.
///
/// `preferred_provider_uuids`, when `Some`, is consulted FIRST: entries whose
/// `provider_uuid` is a member of the set are searched (across both
/// catalogues, session-first) before falling back to the unrestricted scan
/// below. This is a seam for a LATER wave: an extension-contributed sub-agent
/// resolving its own `model:` slug should prefer a model/provider that same
/// extension registered (once `models.register` lands) over an unrelated
/// global entry that happens to share the slug. Every CURRENT caller passes
/// `None` — no ext-scoped preference exists yet.
pub(crate) fn find_model_entry_by_slug<'a>(
    config: &'a AppConfig,
    settings: &'a Settings,
    slug: &str,
    preferred_provider_uuids: Option<&HashSet<String>>,
) -> Option<&'a ModelEntry> {
    if let Some(preferred) = preferred_provider_uuids {
        let hit = settings
            .session_models
            .iter()
            .find(|e| slug_matches(e, slug) && preferred.contains(&e.provider_uuid))
            .or_else(|| {
                config
                    .models
                    .iter()
                    .find(|e| slug_matches(e, slug) && preferred.contains(&e.provider_uuid))
            });
        if hit.is_some() {
            return hit;
        }
    }
    settings
        .session_models
        .iter()
        .find(|e| slug_matches(e, slug))
        .or_else(|| config.models.iter().find(|e| slug_matches(e, slug)))
}

/// W12: the set of OAuth-conn uuids OWNED by the extension that authored `agent` — the
/// `provider_uuid`s an extension-contributed sub-agent should bind its manifest `model:`
/// slug to FIRST (uuid-deterministic, so a same-named global model can't hijack it). Fed to
/// [`find_model_entry_by_slug`]'s `preferred_provider_uuids` seam.
///
/// `None` for a non-extension agent (`ext_id` absent/blank) — no preference, today's
/// behavior unchanged. `Some(set)` for an ext agent, even when the set is EMPTY (the
/// extension has connected no OAuth account / registered no models yet): an empty preferred
/// pass matches nothing and `find_model_entry_by_slug` falls straight through to the general
/// pass, so the semantics are identical to `None` in that case but the intent stays explicit.
fn ext_preferred_provider_uuids(config: &AppConfig, agent: &AgentDef) -> Option<HashSet<String>> {
    let ext_id = agent
        .ext_id
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())?;
    Some(
        config
            .oauth_conns
            .iter()
            .filter(|c| c.ext_id.as_deref() == Some(ext_id))
            .map(|c| c.uuid.clone())
            .collect(),
    )
}

/// Build a [`Resolved`] from an assigned [`ModelEntry`] by resolving its
/// `provider_uuid`, first against `config.providers` (a static-key provider) and
/// then — on a miss — against `config.oauth_conns` (an OAuth-backed connection:
/// Codex / Kilo Code). Returns `None` only when the `provider_uuid` matches
/// NEITHER catalogue (a dangling reference), which the caller treats the same as
/// "no assignment" and falls through to the legacy fallback.
///
/// A static-key provider carries no OAuth identity (`account_id`/`oauth_uuid`
/// empty). An OAuth-backed connection resolves its endpoint from
/// [`registry::meta`](crate::service::oauth::registry::meta), its bearer from the
/// conn's `access_token`, and threads the conn's `uuid` (for the send-time
/// `fresh_key` refresh) plus the provider-specific identity (`account_id` for
/// Codex, `org_id` for Kilo) onto the route.
///
/// `effort` is taken from `settings.effort` for the Main role AND the Planner
/// role (Planner drives the turn exactly like Main while it is active, so it
/// carries the same reasoning-effort knob); every other role gets an empty
/// effort.
fn from_entry(
    config: &AppConfig,
    settings: &Settings,
    entry: &ModelEntry,
    role: ModelRole,
) -> Option<Resolved> {
    let entry = match entry.source_uuid.as_deref() {
        Some(uuid) => config.models.iter().find(|m| m.uuid == uuid)?,
        None => entry,
    };
    let effort = if matches!(role, ModelRole::Main | ModelRole::Planner) {
        settings.effort.clone()
    } else {
        String::new()
    };
    if let Some(provider) = config
        .providers
        .iter()
        .find(|p| p.uuid == entry.provider_uuid)
    {
        // koma-free: keyless dual-header transport. Route the ModelEntry names as-is
        // (no force-override), but send NO api_key and carry the stable install id for
        // the `X-Koma` header — auth rides the X-Koma/X-Session headers, not a bearer.
        if provider.api_type == ApiType::KomaFree {
            return Some(Resolved {
                model_id: entry.model_id.clone(),
                provider_uuid: entry.provider_uuid.clone(),
                endpoint: provider.endpoint.clone(),
                api_key: String::new(),
                api_type: ApiType::KomaFree,
                route: entry.route.clone(),
                effort,
                account_id: String::new(),
                oauth_uuid: String::new(),
                install_id: config.install_id.clone(),
                context_window: entry.context_window.unwrap_or(0),
            });
        }
        return Some(Resolved {
            model_id: entry.model_id.clone(),
            provider_uuid: entry.provider_uuid.clone(),
            endpoint: provider.endpoint.clone(),
            api_key: provider.api_key.clone(),
            api_type: provider.api_type,
            route: entry.route.clone(),
            effort,
            // Static-key provider route: no OAuth identity.
            account_id: String::new(),
            oauth_uuid: String::new(),
            install_id: String::new(),
            context_window: entry.context_window.unwrap_or(0),
        });
    }
    // Fall back to an OAuth-backed connection (Codex / Kilo Code).
    let conn = config
        .oauth_conns
        .iter()
        .find(|c| c.uuid == entry.provider_uuid)?;
    // W12: an EXTENSION-backed conn is data-driven from its OWN stored provider meta
    // (endpoint + wire type captured at login from the manifest `OAuthProviderDef`), NOT the
    // static `registry::meta` table below (which is empty for Extension). Handled here with
    // an early return so the native providers' resolution below stays BYTE-IDENTICAL. A conn
    // that is account-login-only (no usable `chat_endpoint`+`api_type`) resolves to `None`,
    // treated as a dangling reference — the W11 "not a model provider yet" stance preserved,
    // now enforced structurally rather than surfacing a broken empty-endpoint route.
    if conn.provider == OAuthProvider::Extension {
        return ext_conn_route(conn, entry, effort);
    }
    let meta = crate::service::oauth::registry::meta(conn.provider);
    let api_type = match conn.provider {
        OAuthProvider::Codex => ApiType::Codex,
        OAuthProvider::Kilocode => ApiType::OpenAiCompatible,
        // xAI is a plain OpenAI-compatible chat endpoint (bearer JWT).
        OAuthProvider::Xai => ApiType::OpenAiCompatible,
        OAuthProvider::ClaudeAI => ApiType::AnthropicCompatible,
        // koma.run speaks a plain OpenAI-compatible chat endpoint (both the base and
        // premium — see the endpoint routing below — wire tiers).
        OAuthProvider::KomaRun => ApiType::OpenAiCompatible,
        // Command Code: API-first (provider/v1). A remembered
        // `commandcode_chat = "ndjson"` preference (Go plan) switches to the
        // NDJSON `/alpha/generate` transport. Otherwise Claude ids speak
        // Anthropic `/messages`; everything else is OpenAI `/chat/completions`.
        OAuthProvider::CommandCode => {
            let pref = conn
                .commandcode_chat
                .clone()
                .or_else(|| crate::service::oauth::commandcode::chat_pref(&conn.uuid));
            match pref.as_deref() {
                Some(crate::service::oauth::commandcode::CHAT_NDJSON) => ApiType::CommandCode,
                _ if crate::service::oauth::commandcode::is_claude_model(&entry.model_id) => {
                    ApiType::AnthropicCompatible
                }
                _ => ApiType::OpenAiCompatible,
            }
        }
        // W11: an ext-backed conn is not a model provider in v1 — no ModelEntry
        // references it, so this `find` never yields one and this arm never runs.
        // Placeholder wire type; W12 sources the real api_type from the extension
        // manifest (`OAuthProviderDef.api_type`).
        OAuthProvider::Extension => ApiType::OpenAiCompatible,
    };
    let account_id = match conn.provider {
        OAuthProvider::Codex => conn.account_id.clone(),
        OAuthProvider::Kilocode => conn.org_id.clone(),
        // xAI has NO org/account concept — keep account_id empty. This is load-bearing:
        // the OpenAI-compatible transport only stamps `X-Kilocode-OrganizationID` when
        // account_id is non-empty, so an empty one guarantees that Kilo-only header can
        // never leak to api.x.ai.
        OAuthProvider::Xai => String::new(),
        // Claude has no org/account header concept either — keep empty, same as xAI.
        OAuthProvider::ClaudeAI => String::new(),
        // Koma account login has no org/account header concept either.
        OAuthProvider::KomaRun => String::new(),
        // Command Code: no org/account header.
        OAuthProvider::CommandCode => String::new(),
        // W11: ext-backed conns carry no send-time account/org header (not a model
        // provider in v1). Empty, same as the account-login providers.
        OAuthProvider::Extension => String::new(),
    };
    // A single KomaRun connection's OAuth tokens are valid against BOTH koma.run
    // catalogue-overlay endpoints (the base one and the premium one, e.g.
    // `koma/peach`) — see `catalogue_overlay::models_for_provider`, which lists
    // models from both under this one connection. Route THIS model's request to
    // whichever endpoint actually serves it: the premium endpoint when the model
    // id is one of its entries, else the base endpoint. Every other OAuth provider
    // is unaffected (single endpoint, `meta.chat_endpoint` as before).
    //
    // Command Code: when the remembered transport is NDJSON, chat hits the
    // host root (`COMMANDCODE_CHAT_BASE` + `/alpha/generate`); otherwise the
    // provider/v1 base (`COMMANDCODE_API_BASE` + `/chat/completions` or `/messages`).
    // `meta().chat_endpoint` stays the API base (API-first default).
    let endpoint = if conn.provider == OAuthProvider::KomaRun
        && crate::service::catalogue_overlay::is_premium_model(&entry.model_id)
    {
        crate::service::oauth::registry::KOMA_PREMIUM_CHAT_ENDPOINT.to_string()
    } else if conn.provider == OAuthProvider::CommandCode {
        let pref = conn
            .commandcode_chat
            .clone()
            .or_else(|| crate::service::oauth::commandcode::chat_pref(&conn.uuid));
        if pref.as_deref() == Some(crate::service::oauth::commandcode::CHAT_NDJSON) {
            crate::service::oauth::registry::COMMANDCODE_CHAT_BASE.to_string()
        } else {
            crate::service::oauth::registry::COMMANDCODE_API_BASE.to_string()
        }
    } else {
        meta.chat_endpoint.to_string()
    };
    Some(Resolved {
        model_id: entry.model_id.clone(),
        provider_uuid: entry.provider_uuid.clone(),
        endpoint,
        api_key: conn.access_token.clone(),
        api_type,
        route: entry.route.clone(),
        effort,
        account_id,
        oauth_uuid: conn.uuid.clone(),
        install_id: String::new(),
        context_window: entry.context_window.unwrap_or(0),
    })
}

/// W12: build the [`Resolved`] route for an EXTENSION-backed OAuth conn — data-driven from
/// the conn's OWN stored provider meta (captured at login from the manifest
/// [`OAuthProviderDef`](koma_extension::protocol::OAuthProviderDef)), NOT the static
/// `registry::meta` table (which is empty for `Extension`).
///
/// Both a `chat_endpoint` AND a recognised `api_type` (`"openai"` →
/// [`ApiType::OpenAiCompatible`], `"anthropic"` → [`ApiType::AnthropicCompatible`] — the two
/// wire types the native OAuth arms produce) must be present, gated through the single
/// [`OAuthConn::ext_model_route`] source of truth (shared with the `models.register` broker
/// verb). Otherwise the conn is account-login-only and this returns `None`, so the
/// referencing entry is treated as dangling (the W11 inert stance: an ext conn without a
/// declared chat endpoint never routes a model).
///
/// The bearer is the conn's `access_token`; the conn `uuid` is threaded as `oauth_uuid` so
/// the send-time `fresh_key` hook can refresh a near-expiry ext token (see
/// `manager::fresh_key`). No account/org header identity (ext conns carry none), so
/// `account_id` is empty — same as the account-login native providers.
fn ext_conn_route(conn: &OAuthConn, entry: &ModelEntry, effort: String) -> Option<Resolved> {
    let (endpoint, api_type) = conn.ext_model_route()?;
    Some(Resolved {
        model_id: entry.model_id.clone(),
        provider_uuid: entry.provider_uuid.clone(),
        endpoint: endpoint.to_string(),
        api_key: conn.access_token.clone(),
        api_type,
        route: entry.route.clone(),
        effort,
        account_id: String::new(),
        oauth_uuid: conn.uuid.clone(),
        install_id: String::new(),
        context_window: entry.context_window.unwrap_or(0),
    })
}

/// The universal Main soft-fallback: a [`Resolved`] built from the OLD per-field
/// `settings` (api_key + model + provider + effort @ [`DEFAULT_BASE_URL`], the
/// OpenAI-compatible wire). Keeps chat alive when `config` is empty/old or an
/// assigned Main provider is missing, exactly preserving today's behaviour.
fn legacy_main(settings: &Settings) -> Resolved {
    Resolved {
        model_id: settings.model.clone(),
        provider_uuid: "legacy".into(),
        endpoint: DEFAULT_BASE_URL.to_string(),
        api_key: settings.api_key.clone(),
        api_type: ApiType::OpenAiCompatible,
        route: ModelEntry::normalize_route(Some(settings.provider.clone())),
        effort: settings.effort.clone(),
        account_id: String::new(),
        oauth_uuid: String::new(),
        install_id: String::new(),
        context_window: 0,
    }
}

/// Per-role fallback used when no model is assigned to `role`, or the assigned
/// model's provider is dangling. Only handles Main (soft-fallback to legacy
/// settings fields) and Safeguard (fail-closed). Compactor and Awareness inherit
/// the fully-resolved Main route instead — that redirect is handled in
/// [`resolve_role`] before this function is called, so neither role reaches here.
/// Planner has NO fallback at all: an unassigned or unresolved Planner returns
/// `None` here, and the caller (`resolve_turn_model`) treats that identically to
/// "no Planner assigned" — the turn simply stays on Main.
fn legacy_fallback(settings: &Settings, role: ModelRole) -> Option<Resolved> {
    match role {
        // Chat is the product — Main must never go dark.
        ModelRole::Main => Some(legacy_main(settings)),
        // Compactor and Awareness are redirected to resolve_role(Main) before
        // reaching here; these arms are unreachable in practice but kept for
        // exhaustiveness.
        ModelRole::Compactor | ModelRole::Awareness => Some(legacy_main(settings)),
        // Planner has no legacy fallback by design — unassigned means "use Main".
        ModelRole::Planner => None,
        // The cyber roles inherit Main in `resolve_role` (the lane, not the model,
        // carries the capability rules), so these arms are unreachable in practice.
        ModelRole::CyberRed | ModelRole::CyberBlue | ModelRole::CyberResearch => None,
        ModelRole::Safeguard => {
            // FAIL-CLOSED: only the legacy classifier model rescues it; an empty
            // field yields `None`, which the harness caller degrades to a human
            // prompt (TAC) / advisory toast (PC) rather than silently allowing.
            // Also fail-closed when `settings.api_key` is empty: this legacy path
            // always builds an OpenAiCompatible route (never KomaFree), so an
            // empty key means a keyless koma-free ("/free") user with no legacy
            // classifier connection configured — sending that route would POST
            // `Authorization: Bearer ` (empty) and 401 on every classify call.
            // Treat "classifier model set but no key to call it with" the same as
            // "not actually configured" rather than firing a doomed request.
            if settings.classifier_model.is_empty() || settings.api_key.is_empty() {
                None
            } else {
                Some(Resolved {
                    model_id: settings.classifier_model.clone(),
                    provider_uuid: "legacy".into(),
                    endpoint: DEFAULT_BASE_URL.to_string(),
                    api_key: settings.api_key.clone(),
                    api_type: ApiType::OpenAiCompatible,
                    route: ModelEntry::normalize_route(Some(settings.classifier_provider.clone())),
                    effort: String::new(),
                    account_id: String::new(),
                    oauth_uuid: String::new(),
                    install_id: String::new(),
                    context_window: 0,
                })
            }
        }
    }
}

/// Assignment owner, independent of whether its connection is usable.
fn assigned_model<'a>(
    config: &'a AppConfig,
    settings: &'a Settings,
    role: ModelRole,
) -> Option<(&'a ModelEntry, &'static str)> {
    settings
        .session_models
        .iter()
        .find(|e| e.effective_roles().contains(&role))
        .map(|e| (e, "session"))
        .or_else(|| {
            config
                .models
                .iter()
                .find(|e| e.effective_roles().contains(&role))
                .map(|e| (e, "global"))
        })
}

/// A room lane that names its own provider. `provider` is a catalogue provider
/// or OAuth connection, by name or uuid. `model`, when set, selects that
/// connection's entry by model id, display name, or uuid. The route carries that
/// connection's endpoint and key, resolved through [`from_entry`] like a chat's.
/// `None` when the name is not a configured connection, or the model is not one
/// of its entries; [`is_lane_connection`] tells those two apart.
pub fn resolve_lane_route(
    config: &AppConfig,
    settings: &Settings,
    provider: &str,
    model: Option<&str>,
) -> Option<Resolved> {
    let uuid = lane_connection_uuid(config, provider)?;
    let want = model.map(str::trim).filter(|model| !model.is_empty());
    let matches = |entry: &ModelEntry| {
        entry.provider_uuid == uuid
            && match want {
                Some(want) => {
                    entry.model_id.eq_ignore_ascii_case(want)
                        || entry.name.eq_ignore_ascii_case(want)
                        || entry.uuid == want
                }
                None => true,
            }
    };
    let entry = settings
        .session_models
        .iter()
        .find(|entry| matches(entry))
        .or_else(|| config.models.iter().find(|entry| matches(entry)))?;
    // Awareness keeps effort empty here. The lane applies its own effort after.
    from_entry(config, settings, entry, ModelRole::Awareness)
}

/// Whether `provider` names a configured connection (a provider or an OAuth login), by name or
/// uuid. A lane naming one must resolve to it; any other name is only a routing slug.
pub fn is_lane_connection(config: &AppConfig, provider: &str) -> bool {
    lane_connection_uuid(config, provider).is_some()
}

/// Whether the connection a lane names is ClaudeAI (Plan) or koma's own ClaudeAI login, neither of
/// which an `/ultra` lane may use.
pub fn is_lane_plan_connection(config: &AppConfig, provider: &str) -> bool {
    let Some(uuid) = lane_connection_uuid(config, provider) else { return false };
    config.providers.iter().any(|p| p.uuid == uuid && p.api_type == ApiType::ClaudeSub)
        || config.oauth_conns.iter().any(|c| c.uuid == uuid && c.provider == OAuthProvider::ClaudeAI)
}

fn lane_connection_uuid(config: &AppConfig, provider: &str) -> Option<String> {
    let needle = provider.trim();
    if needle.is_empty() {
        return None;
    }
    let named = |uuid: &str, name: &str| uuid == needle || name.eq_ignore_ascii_case(needle);
    config
        .providers
        .iter()
        .find(|p| named(&p.uuid, &p.name))
        .map(|p| p.uuid.clone())
        .or_else(|| config.oauth_conns.iter().find(|c| named(&c.uuid, &c.name)).map(|c| c.uuid.clone()))
}

/// Resolve configured ownership for onboarding. Broken explicit owners never inherit.
pub fn resolve_role(config: &AppConfig, settings: &Settings, role: ModelRole) -> Option<Resolved> {
    if let Some((entry, _)) = assigned_model(config, settings, role) {
        return from_entry(config, settings, entry, role);
    }
    if role == ModelRole::Awareness
        && !settings.awareness_inherit
        && !settings.awareness_model.trim().is_empty()
        && !settings.api_key.trim().is_empty()
    {
        let mut legacy = legacy_main(settings);
        legacy.model_id = settings.awareness_model.clone();
        legacy.route = ModelEntry::normalize_route(Some(settings.awareness_provider.clone()));
        legacy.effort.clear();
        return Some(legacy);
    }
    if matches!(
        role,
        ModelRole::Compactor | ModelRole::Awareness | ModelRole::Planner
    ) || role.is_cyber()
    {
        return resolve_role(config, settings, ModelRole::Main);
    }
    legacy_fallback(settings, role)
}

/// Credential-free diagnosis shared by IPC, UI and dispatch.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RoleResolution {
    pub role: ModelRole,
    pub origin: String,
    pub assignment_uuid: Option<String>,
    pub source_uuid: Option<String>,
    pub configured_model: Option<String>,
    pub provider_uuid: Option<String>,
    pub effective_model: Option<String>,
    pub reason: Option<String>,
}

pub fn role_resolution(config: &AppConfig, settings: &Settings, role: ModelRole) -> RoleResolution {
    let owner = assigned_model(config, settings, role);
    let route = resolve_role_dispatch(config, settings, role);
    let mut report = RoleResolution {
        role,
        origin: "default".into(),
        assignment_uuid: None,
        source_uuid: None,
        configured_model: None,
        provider_uuid: route.as_ref().map(|r| r.provider_uuid.clone()),
        effective_model: route.as_ref().map(|r| r.model_id.clone()),
        reason: None,
    };
    if let Some((entry, origin)) = owner {
        report.origin = origin.into();
        report.assignment_uuid = Some(entry.uuid.clone());
        report.source_uuid = entry.source_uuid.clone();
        let source = match entry.source_uuid.as_deref() {
            Some(uuid) => config.models.iter().find(|m| m.uuid == uuid),
            None => Some(entry),
        };
        if let Some(source) = source {
            report.configured_model = Some(source.model_id.clone());
            report.provider_uuid = Some(source.provider_uuid.clone());
            report.reason = match from_entry(config, settings, entry, role) {
                Some(r)
                    if !r.is_routable()
                        || r.endpoint.trim().is_empty()
                        || r.model_id.trim().is_empty() =>
                {
                    Some("unsupported_route".into())
                }
                Some(r) if !r.is_usable() => Some("credentials_unavailable".into()),
                Some(_) => None,
                None if config
                    .providers
                    .iter()
                    .any(|p| p.uuid == source.provider_uuid)
                    || config
                        .oauth_conns
                        .iter()
                        .any(|p| p.uuid == source.provider_uuid) =>
                {
                    Some("unsupported_route".into())
                }
                None => Some("provider_missing".into()),
            };
        } else {
            report.reason = Some("reference_deleted".into());
        }
    } else if let Some(r) = resolve_role(config, settings, role).filter(route_usable) {
        report.origin = if r.provider_uuid != "legacy"
            && role != ModelRole::Main
            && role != ModelRole::Safeguard
        {
            "inherit_main"
        } else {
            "legacy"
        }
        .into();
        report.configured_model = Some(r.model_id);
    } else {
        report.reason = Some("unassigned".into());
    }
    report
}

pub fn role_resolutions(config: &AppConfig, settings: &Settings) -> Vec<RoleResolution> {
    [
        ModelRole::Main,
        ModelRole::Awareness,
        ModelRole::Safeguard,
        ModelRole::Compactor,
        ModelRole::Planner,
    ]
    .into_iter()
    .map(|role| role_resolution(config, settings, role))
    .collect()
}

fn route_usable(route: &Resolved) -> bool {
    route.is_usable()
        && route.is_routable()
        && !route.endpoint.trim().is_empty()
        && !route.model_id.trim().is_empty()
}

/// Identity of the resolved Main route — model id + endpoint + upstream route
/// pin — used ONLY to detect whether a settings mutation actually SWAPPED the
/// model the session will chat with (vs a no-op re-pick, or a change to some
/// OTHER role). Never used to build a request; see [`AppStateRest::main_identity_now`]
/// / [`AppStateRest::reset_effort_if_main_changed`](crate::app::state::rest::AppStateRest::reset_effort_if_main_changed)
/// for the effort-reset bug fix that consumes this.
pub fn main_identity(
    config: &AppConfig,
    settings: &Settings,
) -> Option<(String, String, Option<String>)> {
    resolve_role(config, settings, ModelRole::Main).map(|r| (r.model_id, r.endpoint, r.route))
}

/// Build the keyless koma-free [`Resolved`] directly (no [`ModelEntry`] /
/// [`crate::model::app_config::ProviderConn`] involved), mirroring the
/// `ApiType::KomaFree` special-case in [`from_entry`]: `KOMA_FREE_ENDPOINT` +
/// `KOMA_FREE_MODEL`, an empty `api_key` (auth rides the `X-Koma`/`X-Session`
/// headers), no upstream route pin. `effort` follows the same rule
/// `from_entry` uses — `settings.effort` for `role == Main` (the only role that
/// exposes it), empty for every other role — so a Main turn that falls back to
/// koma-free doesn't silently lose the user's configured reasoning effort
/// versus an explicitly-configured koma-free Main entry.
///
/// `install_id` is normally `config.install_id` as-is. This function NEVER
/// mutates or persists `config` (it only borrows it) — so on the rare install
/// where `install_id` is still empty (the user has never touched `/free` or the
/// koma-free onboarding path, both of which mint+save one), an empty `X-Koma`
/// header would go out on the wire. Rather than persist a value from a pure
/// resolve-time read path, mint an EPHEMERAL uuid for this `Resolved` only; it
/// is not written back to `config`, so a later real `/free` toggle or koma-free
/// onboarding still mints (and this time persists) the real one.
fn koma_free_dispatch_route(config: &AppConfig, settings: &Settings, role: ModelRole) -> Resolved {
    let install_id = if config.install_id.is_empty() {
        new_uuid()
    } else {
        config.install_id.clone()
    };
    let effort = if role == ModelRole::Main {
        settings.effort.clone()
    } else {
        String::new()
    };
    Resolved {
        model_id: KOMA_FREE_MODEL.to_string(),
        provider_uuid: "default-apple".into(),
        endpoint: KOMA_FREE_ENDPOINT.to_string(),
        api_key: String::new(),
        api_type: ApiType::KomaFree,
        route: None,
        effort,
        account_id: String::new(),
        oauth_uuid: String::new(),
        install_id,
        context_window: 0,
    }
}

/// The keyless free route a room lane runs on once the user has agreed to it (the room never picks it
/// for them). No effort is set, and the install id is never persisted, as for the other roles.
pub(crate) fn koma_free_lane_route(config: &AppConfig, settings: &Settings) -> Resolved {
    koma_free_dispatch_route(config, settings, ModelRole::Awareness)
}

/// [`resolve_role_dispatch`] for a BACKGROUND role (awareness summaries, the SDLC
/// historian, skill re-rank, prompt classifiers): routable routes only, and never
/// "ClaudeAI (Plan)". Each background call on Plan would cold-spawn the claude CLI
/// and spend the user's plan quota, so those roles are skipped, not re-routed
/// (review #14). Only the Safeguard/TAC classifier may use a Plan one-shot, and it
/// resolves its route itself (`harness.rs`). New background callers use this.
pub fn resolve_background_role(
    config: &AppConfig,
    settings: &Settings,
    role: ModelRole,
) -> Option<Resolved> {
    resolve_role_dispatch(config, settings, role)
        .filter(|r| r.is_routable() && !crate::service::claude_sub::is_plan(r.api_type))
}

/// Dispatch default is Apple only for unowned roles. Explicit broken routes fail.
pub fn resolve_role_dispatch(
    config: &AppConfig,
    settings: &Settings,
    role: ModelRole,
) -> Option<Resolved> {
    if assigned_model(config, settings, role).is_some() {
        return resolve_role(config, settings, role).filter(route_usable);
    }
    if role == ModelRole::Awareness && !settings.awareness_inherit {
        if let Some(legacy) = resolve_role(config, settings, role).filter(route_usable) {
            return Some(legacy);
        }
    }
    if matches!(
        role,
        ModelRole::Awareness | ModelRole::Compactor | ModelRole::Planner
    ) || role.is_cyber()
    {
        return resolve_role_dispatch(config, settings, ModelRole::Main);
    }
    resolve_role(config, settings, role)
        .filter(route_usable)
        .or_else(|| Some(koma_free_dispatch_route(config, settings, role)))
}

/// Why a Main turn is being silently downgraded to the keyless koma-free tier by
/// [`resolve_role_dispatch`] — the diagnosis a user-facing "you're on the free
/// tier" toast needs. Each variant is a DISTINCT, user-actionable state:
///
/// - `Unconfigured` — no model holds the Main role (and the legacy soft-fallback
///   is unusable), so dispatch auto-routes to keyless `koma/apple`. This is the
///   free-tier safety net; surface a HARD warning so the user knows chat is not
///   on a configured provider.
/// - `ProviderRemoved` — the assigned model still points at a `provider_uuid` that
///   exists in NEITHER `providers` nor `oauth_conns` (its connection was deleted).
/// - `NoKey` — the assigned model's static provider exists but its `api_key` is empty.
/// - `NotSignedIn` — the assigned model's provider is an OAuth connection whose
///   `access_token` is empty (never signed in / signed out / token cleared).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainFallback {
    Unconfigured,
    ProviderRemoved,
    NoKey,
    NotSignedIn,
}

/// Diagnose whether the CURRENT Main route will be silently downgraded to koma-free
/// by [`resolve_role_dispatch`], and if so WHY — so the dispatch seam (`stream::run`)
/// can surface a toast instead of swapping to the free tier with zero indication.
/// Read-only: never mutates or persists `config`/`settings`.
///
/// Mirrors [`resolve_role`]'s step-1 assignment lookup EXACTLY (session overrides
/// win over the global catalogue) and its usability gate:
///
/// - No model holds the Main role AND the legacy soft-fallback is unusable →
///   `Some(Unconfigured)`. Dispatch will auto-route to `koma/apple`; the stream
///   seam shows a hard warning + logs to `error.log`. (If legacy IS usable, e.g.
///   a still-valid first-run key on `settings.model`, returns `None` — nothing is
///   being substituted.)
/// - The assigned Main resolves to a USABLE route — a real key, a live OAuth token,
///   or a keyless koma-free provider the user chose themselves → `None`. Nothing is
///   downgraded (koma-free either isn't involved or WAS the deliberate choice).
/// - The assigned Main resolves to an UNUSABLE route (koma-free will substitute) →
///   `Some(reason)`, attributed off the assigned entry's `provider_uuid` with
///   `from_entry`'s providers-before-oauth precedence: matches a static provider →
///   `NoKey`; matches an OAuth conn → `NotSignedIn`; matches neither → `ProviderRemoved`.
pub fn main_fallback_reason(config: &AppConfig, settings: &Settings) -> Option<MainFallback> {
    // 1. The Main-assigned entry, resolved with the SAME precedence as
    //    `resolve_role` step 1: per-session overrides first, then the global
    //    catalogue.
    let assigned = settings
        .session_models
        .iter()
        .find(|e| e.effective_roles().contains(&ModelRole::Main))
        .or_else(|| {
            config
                .models
                .iter()
                .find(|e| e.effective_roles().contains(&ModelRole::Main))
        });

    let Some(assigned) = assigned else {
        // No Main holder. Dispatch substitutes koma/apple only when the plain
        // resolve is missing/unusable (legacy soft-fallback empty key, etc.).
        // If legacy IS usable, chat runs on that route — no free-tier swap, no warn.
        if resolve_role(config, settings, ModelRole::Main).is_some_and(|r| r.is_usable()) {
            return None;
        }
        return Some(MainFallback::Unconfigured);
    };

    // 2. koma-free substitutes iff `resolve_role(Main)` is missing or unusable —
    //    the exact gate `resolve_role_dispatch` applies. A usable route (real key,
    //    live OAuth token, or a keyless koma-free the user selected) means NO silent
    //    downgrade, so there is nothing to warn about.
    if resolve_role(config, settings, ModelRole::Main).is_some_and(|r| r.is_usable()) {
        return None;
    }

    // 3. Downgrade confirmed. Attribute the reason off the assigned entry's
    //    provider_uuid, mirroring `from_entry`'s providers-before-oauth order.
    //    Reaching here means the resolved route was unusable, so a matching static
    //    provider necessarily has an empty `api_key`, and a matching OAuth conn an
    //    empty `access_token` (a populated credential would have resolved usable at
    //    step 2 and returned `None`).
    if config
        .providers
        .iter()
        .any(|p| p.uuid == assigned.provider_uuid)
    {
        Some(MainFallback::NoKey)
    } else if config
        .oauth_conns
        .iter()
        .any(|c| c.uuid == assigned.provider_uuid)
    {
        Some(MainFallback::NotSignedIn)
    } else {
        Some(MainFallback::ProviderRemoved)
    }
}

/// Complete connection identity, excluding credentials and per-request effort.
pub(crate) fn same_route(a: &Resolved, b: &Resolved) -> bool {
    a.model_id == b.model_id
        && a.endpoint == b.endpoint
        && a.route == b.route
        && a.api_type == b.api_type
        && a.provider_uuid == b.provider_uuid
        && a.oauth_uuid == b.oauth_uuid
        && a.account_id == b.account_id
}

/// Resolve the model that should drive the CURRENT main turn, honouring
/// Plan-mode's dedicated Planner role.
///
/// This is a pure PER-TURN decision — there is no swap state to track: the
/// instant `mode` leaves `AgentMode::Plan`, the very next call resolves Main
/// again automatically.
///
/// - `mode != AgentMode::Plan`: always Main (today's behaviour, untouched).
/// - `mode == AgentMode::Plan` and no Planner assigned (or its provider is
///   dangling): Main, unchanged.
/// - `mode == AgentMode::Plan` and Planner resolves to the EXACT same route as
///   Main (model id + endpoint + upstream route): return Main's `Resolved`
///   unchanged rather than a structurally-identical copy — this preserves the
///   provider's prompt-cache continuity (the request keeps flowing through the
///   same `Resolved` value the rest of the turn already threads through).
/// - Otherwise: Planner's `Resolved` drives the turn — callers must read
///   effort/endpoint/model id/image-capability etc. off the RETURNED value,
///   never off a separately-resolved Main.
///
/// Returns `None` only when Main itself can't resolve (in practice never,
/// since Main has a legacy soft-fallback, and now also the koma-free
/// last-resort in [`resolve_role_dispatch`]).
///
/// Main is resolved via [`resolve_role_dispatch`], NOT [`resolve_role`] — this
/// is the actual per-turn DISPATCH chokepoint (the route this function returns
/// is what `stream::run` sends the request on), so an unusable Main (no user
/// model holds the role, or its provider is dangling) falls back to koma-free
/// here rather than shipping an empty-key request. This does not affect any
/// "is Main configured?" gate: those call [`resolve_role`] directly (see
/// [`resolve_role_dispatch`]'s doc comment).
pub fn resolve_turn_model(
    config: &AppConfig,
    settings: &Settings,
    mode: AgentMode,
) -> Option<Resolved> {
    let main = resolve_role_dispatch(config, settings, ModelRole::Main)?;
    if mode != AgentMode::Plan {
        return Some(main);
    }
    if assigned_model(config, settings, ModelRole::Planner).is_some() {
        return resolve_role_dispatch(config, settings, ModelRole::Planner).map(|planner| {
            if same_route(&planner, &main) {
                main
            } else {
                planner
            }
        });
    }
    Some(main)
}

/// Resolve the concrete route for a sub-agent ([`AgentDef`]).
///
/// A sub-agent carries its OWN model + provider on the definition, independent of
/// the runtime role catalogue:
///
/// 1. If the agent names a `model_uuid` that resolves to a registered
///    [`ModelEntry`], dispatch via that entry's own provider connection.
///    1b. Else, if the agent names a legacy `model` AND its `provider_uuid`
///    resolves to a known provider connection, dispatch against THAT provider
///    (endpoint + key + wire type), pinning the agent's legacy `provider`
///    routing slug as the upstream route. This is the explicit-assignment path.
///    1c. Else, if the agent names a `model` slug with NO `provider_uuid` (the
///    shape an extension-contributed sub-agent's manifest `model:` field or an
///    `agents.spawn` override produces), look the slug up by model_id/name/uuid
///    against the registered catalogues (see [`find_model_entry_by_slug`]) and
///    dispatch there.
/// 2. Otherwise — none of the above resolved — inherit the fully-resolved Main
///    route so the sub-agent runs on whatever provider the user has actually
///    configured (never silently dark).
///
/// In BOTH cases the agent's own reasoning `effort` overrides the route's effort
/// when set (an agent declares its own thinking budget); an unset effort keeps the
/// inherited one. Returns `None` only when the agent has no usable model AND Main
/// itself can't resolve — practically never, since Main has a legacy soft-fallback.
///
/// True when `agent` declares its own model (model_uuid or legacy model field)
/// that is non-empty. Does NOT test whether the model actually resolves; use
/// [`agent_model_resolves`] for that. This is the "did the agent author set a
/// model at all" predicate used to decide whether a fallback-to-Main is
/// surprising (declared but unresolvable) or expected (no model declared).
pub fn agent_declares_model(agent: &AgentDef) -> bool {
    agent
        .model_uuid
        .as_deref()
        .is_some_and(|u| !u.trim().is_empty())
        || agent.model.as_deref().is_some_and(|m| !m.trim().is_empty())
}

/// True when `agent`'s declared model resolves to a concrete (non-Main-fallback)
/// route. Returns false both when the agent declares NO model and when it declares
/// one that can't be resolved (deleted entry / dangling provider / stale
/// session_models). The caller pairs this with [`agent_declares_model`]: warn when
/// the agent declared a model but this returns false.
pub fn agent_model_resolves(config: &AppConfig, settings: &Settings, agent: &AgentDef) -> bool {
    // 1. Registered model uuid → resolvable entry+provider.
    if let Some(uuid) = agent.model_uuid.as_deref().filter(|u| !u.trim().is_empty()) {
        if let Some(entry) = find_model_entry(config, settings, uuid) {
            if from_entry(config, settings, entry, ModelRole::Main).is_some() {
                return true;
            }
        }
        // uuid unresolved (deleted entry / dangling provider) → fall through to legacy.
    }
    // 2. Legacy explicit model + resolvable provider connection.
    if let Some(model_id) = agent.model.as_deref().filter(|m| !m.trim().is_empty()) {
        if let Some(uuid) = agent
            .provider_uuid
            .as_deref()
            .filter(|u| !u.trim().is_empty())
        {
            if config.providers.iter().any(|p| p.uuid == uuid) {
                return true;
            }
        } else if let Some(entry) = find_model_entry_by_slug(
            config,
            settings,
            model_id,
            ext_preferred_provider_uuids(config, agent).as_ref(),
        ) {
            // 3. Slug reference (model set, no provider_uuid) → resolvable via
            //    find_model_entry_by_slug, mirroring resolve_agent's step 1c (incl. the W12
            //    ext-scoped preference so the resolve-check matches the real spawn route).
            if from_entry(config, settings, entry, ModelRole::Main).is_some() {
                return true;
            }
        }
    }
    false
}

/// Resolve an [`AgentDef`]'s dispatch route: called on EVERY sub-agent spawn
/// (`app::subagent::spawn`, both the model-callable `task` tool and the extension
/// `agents.spawn`/`sessions.spawn_into` broker paths) to pick which
/// provider/model/effort that sub-agent actually runs on. Follows the resolution
/// order documented above [`agent_declares_model`]: 1. a registered `model_uuid`
/// entry; 1b. a legacy `model` + `provider_uuid` pair; 1c. a bare `model` slug
/// looked up against the registered catalogues; else 2. inherit the fully-resolved
/// Main route. The agent's own `effort`, when set, overrides whichever route is
/// picked.
pub fn resolve_agent(
    config: &AppConfig,
    settings: &Settings,
    agent: &AgentDef,
) -> Option<Resolved> {
    // The agent's declared effort, applied on top of whichever route we land on.
    let agent_effort = agent.effort.clone();
    let with_effort = |mut r: Resolved| -> Resolved {
        if let Some(e) = &agent_effort {
            r.effort = e.clone();
        }
        r
    };

    // 1a. Registered model uuid → look up the ModelEntry and resolve via from_entry.
    //     A uuid that no longer exists (deleted entry) falls through gracefully.
    if let Some(uuid) = agent.model_uuid.as_deref().filter(|u| !u.trim().is_empty()) {
        if let Some(entry) = find_model_entry(config, settings, uuid) {
            if let Some(resolved) = from_entry(config, settings, entry, ModelRole::Main) {
                return Some(with_effort(resolved));
            }
            // Entry found but its provider is dangling → fall through to legacy.
        }
        // uuid present but no matching entry (deleted) → fall through.
    }

    // 1b. Legacy explicit model + resolvable provider connection → dispatch there.
    if let Some(model_id) = agent.model.as_deref().filter(|m| !m.trim().is_empty()) {
        if let Some(uuid) = agent
            .provider_uuid
            .as_deref()
            .filter(|u| !u.trim().is_empty())
        {
            if let Some(provider) = config.providers.iter().find(|p| p.uuid == uuid) {
                return Some(with_effort(Resolved {
                    model_id: model_id.to_string(),
                    provider_uuid: provider.uuid.clone(),
                    endpoint: provider.endpoint.clone(),
                    api_key: provider.api_key.clone(),
                    api_type: provider.api_type,
                    // The legacy free-text `provider` field is an OpenRouter
                    // upstream-routing slug (None = automatic routing).
                    route: agent.provider.clone(),
                    effort: String::new(),
                    account_id: String::new(),
                    oauth_uuid: String::new(),
                    install_id: String::new(),
                    context_window: 0,
                }));
            }
        }
        // A named model whose provider is absent/dangling falls through to Main —
        // better to run on the configured Main provider than to go dark.
    }

    // 1c. Slug reference: `model` set, but no `provider_uuid` (the shape an
    //     extension-contributed sub-agent's manifest `model:` field produces, and
    //     what an `agents.spawn` override's `model` param carries). Look the slug
    //     up against the registered catalogues (session_models first) by
    //     model_id/name/uuid and dispatch there — resolved fresh at SPAWN time,
    //     never baked in at registry-merge time. A miss falls through to Main.
    if agent.provider_uuid.is_none() {
        if let Some(slug) = agent.model.as_deref().filter(|m| !m.trim().is_empty()) {
            // W12: an extension-contributed sub-agent prefers a model served by ITS OWN
            // registered OAuth conn(s) FIRST — uuid-deterministic, so a same-named global
            // entry can't hijack the extension's own model. A non-ext agent passes `None`
            // (unchanged general lookup).
            let preferred = ext_preferred_provider_uuids(config, agent);
            if let Some(entry) =
                find_model_entry_by_slug(config, settings, slug, preferred.as_ref())
            {
                if let Some(resolved) = from_entry(config, settings, entry, ModelRole::Main) {
                    return Some(with_effort(resolved));
                }
            }
        }
    }

    // 2. No usable model/provider → inherit the Main route.
    resolve_role_dispatch(config, settings, ModelRole::Main).map(with_effort)
}

#[cfg(test)]
#[path = "resolve_test.rs"]
mod tests;

// W13: additional regression suite for the ext-preferred slug-binding seam — pure addition,
// SEPARATE sibling module from `tests` above (never touches it).
#[cfg(test)]
#[path = "resolve_binding_test.rs"]
mod resolve_binding_test;
