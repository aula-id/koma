//! "ClaudeAI (Plan)": chat through the user's own `claude` CLI and their own
//! claude.ai plan login. Code name `ClaudeSub` (subscription) so it never collides
//! with `AgentMode::Plan` or the Planner role.
//!
//! koma never reads, copies or stores Claude credentials. It locates the user's
//! `claude` binary, asks it `auth status --json` (parsed into four fields only, see
//! [`detect::AuthStatus`]), and later drives it as a child process. The binary is
//! called "the claude CLI" in every koma UI and doctor string.
//!
//! This module (U1) holds the shared CONTRACTS the other units compile against:
//! - identity constants ([`ENDPOINT`], [`PROVIDER_NAME`], [`MODELS`], [`EFFORTS`], …),
//! - the detect flow ([`detect`]) and the keyless provider conn ([`ensure_provider`]),
//! - the per-request context [`PlanCtx`] and the usage readout [`PlanLimits`],
//! - the dispatch entry point [`OpenRouterClient::stream_complete_plan`].
//!
//! The transport (U2/U3): [`registry`] (children per scope, machine-wide cap, the
//! 0600 Plan MCP socket), [`session`] (persistent stdout reader, sync cursor,
//! round runner), [`map`] (stream-json → `StreamEvent`), [`mcp`] (koma's tools
//! served over MCP, parked `tools/call`), [`shim`] (`koma plan-mcp`), [`spawn`]
//! (the only argv builder), [`env`], [`wire`], [`limits`], [`errors`], [`seed`],
//! [`bin`]. Tests run against `testdata/fake_claude.py`; no real claude.
//!
//! Storage is a KEYLESS [`ProviderConn`] (`api_type = ClaudeSub`, empty key, endpoint
//! [`ENDPOINT`]), like koma-free. It is never an OAuth connection, so the OAuth
//! refresh daemon and the Credit path's code stay out of it.

// Off macOS and Linux every entry point refuses (see `SUPPORTED`), so the
// transport is compiled but unused there.
#![cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]

pub mod bin;
pub mod detect;
pub mod env;
pub mod errors;
pub mod limits;
pub mod map;
pub mod mcp;
pub mod oneshot;
pub mod registry;
pub mod seed;
pub mod session;
pub mod shim;
pub mod spawn;
pub mod wire;

#[allow(unused_imports)] // Contract for U4/U5 (tool results, hashing).
pub use mcp::{Content as ToolContent, ToolOutcome, ToolSpec};
#[allow(unused_imports)]
pub use session::message_hash;

use std::sync::{Mutex, OnceLock};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

use crate::dto::chat::ChatMessage;
use crate::dto::openrouter::{ImageWireCtx, ToolDef};
use crate::model::app_config::{new_uuid, ApiType, AppConfig, ProviderConn};
use crate::service::openrouter::{Conn, OpenRouterClient};
use crate::service::StreamEvent;

/// Sentinel endpoint stored on the keyless provider conn and carried on its route.
/// Nothing is ever POSTed to it; it only identifies the route (catalogue key,
/// context-limit special case, `same_route`).
pub const ENDPOINT: &str = "claude-sub://local";

/// UI label of the provider, its picker row and its stored provider name.
pub const PROVIDER_NAME: &str = "ClaudeAI (Plan)";

/// Picker / `StartOAuth` wire id of the Plan row (not an `OAuthProvider`).
pub const WIRE_ID: &str = "claudesub";

/// UI label of the existing claude.ai OAuth (API credit) provider.
pub const CREDIT_LABEL: &str = "ClaudeAI (Credit)";

/// The picker row text: the label plus the experimental marker.
pub const PICKER_LABEL: &str = "ClaudeAI (Plan) · experimental";

/// One-line note shown the first time the user connects Plan.
pub const FIRST_USE_NOTE: &str =
    "Experimental: ClaudeAI (Plan) runs your own claude CLI with your own claude.ai login.";

/// Oldest claude CLI version the transport was probed against.
pub const MIN_VERSION: (u32, u32, u32) = (2, 1, 339);

/// Static model aliases passed straight to `--model`. The concrete id the CLI
/// resolves (from `system/init.model`) is display-only.
pub const MODELS: [&str; 3] = ["opus", "sonnet", "haiku"];

/// `--effort` values the CLI accepts. An empty effort omits the flag.
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Context window assumed until a `result.modelUsage[*].contextWindow` is seen.
pub const DEFAULT_CONTEXT_WINDOW: u64 = 200_000;

/// Machine-wide cap of live session children (review #12).
#[allow(dead_code)] // Contract for the transport/loop units (U2/U4/U5); wired there.
pub const MAX_LIVE_SESSION_CHILDREN: usize = 2;

/// Idle session children are killed after this many seconds (review #12).
#[allow(dead_code)] // Contract for the transport/loop units (U2/U4/U5); wired there.
pub const IDLE_KILL_SECS: u64 = 600;

/// The error any non-Plan entry point returns for a `ClaudeSub` route: the plain
/// `stream_complete`, the one-shot/classifier calls until they are wired, and rooms.
pub const NO_CTX_ERROR: &str = "ClaudeAI (Plan) runs only in koma chat sessions and sub-agents. \
Pick another model for this role or room.";

/// "ClaudeAI (Plan)" runs on macOS and Linux only. Elsewhere (Windows) the picker
/// has no Plan row, a Plan conn from a synced config is not usable, and every
/// entry point refuses with [`UNSUPPORTED_OS`].
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "linux"));

/// Error on an OS where Plan is gated off (see [`SUPPORTED`]).
pub const UNSUPPORTED_OS: &str = "ClaudeAI (Plan) is available only on macOS and Linux.";

/// Whether this route/conn is the Plan transport.
pub fn is_plan(api_type: ApiType) -> bool {
    api_type == ApiType::ClaudeSub
}

/// Whether the configured Main role resolves to Plan. Background roles that would
/// inherit Main (awareness, skill ranking, the advisory prompt classifier) are
/// SKIPPED when this is true (review #14); only the Safeguard/TAC classifier may
/// use a Plan one-shot.
#[allow(dead_code)] // Contract for the transport/loop units (U2/U4/U5); wired there.
pub fn main_is_plan(config: &AppConfig, settings: &crate::model::settings::Settings) -> bool {
    crate::app::resolve::resolve_role(config, settings, crate::model::app_config::ModelRole::Main)
        .is_some_and(|r| is_plan(r.api_type))
}

// ─── Keyless provider conn ───────────────────────────────────────────────────

/// The connect "flow" behind the picker row: run [`detect::detect`] and report
/// on the shared OAuth event channel (`PlanReady` or `Failed`). Shared by the
/// daemon's `Action::ClaudeSubConnect` and the GUI host's detached start.
pub async fn run_detect_flow(
    tx: tokio::sync::mpsc::UnboundedSender<crate::service::oauth::OAuthEvent>,
) {
    use crate::service::oauth::OAuthEvent;
    let event = match detect::detect().await {
        Ok(detected) => OAuthEvent::PlanReady { detected },
        Err(e) => OAuthEvent::Failed {
            error: e.to_string(),
        },
    };
    let _ = tx.send(event);
}

/// Find the existing Plan provider conn, or mint one (keyless, endpoint
/// [`ENDPOINT`]). Returns its uuid. Does not persist; callers save and report
/// errors. Idempotent: a second call reuses the first conn.
pub fn ensure_provider(cfg: &mut AppConfig) -> String {
    if let Some(p) = cfg.providers.iter().find(|p| p.api_type == ApiType::ClaudeSub) {
        return p.uuid.clone();
    }
    let uuid = new_uuid();
    cfg.providers.push(provider_conn(uuid.clone()));
    uuid
}

/// [`ensure_provider`] and persist with `save`. A conn this call added is rolled
/// back when the save fails, so the in-memory config never holds a Plan conn the
/// UI reported as failed. Returns the uuid and the save error, if any; an
/// existing conn is not re-saved.
pub fn ensure_provider_saved(
    cfg: &mut AppConfig,
    save: impl FnOnce(&AppConfig) -> anyhow::Result<()>,
) -> (String, Option<String>) {
    let existed = cfg.providers.iter().any(|p| p.api_type == ApiType::ClaudeSub);
    let uuid = ensure_provider(cfg);
    if existed {
        return (uuid, None);
    }
    match save(cfg) {
        Ok(()) => (uuid, None),
        Err(e) => {
            cfg.providers.retain(|p| p.uuid != uuid);
            (uuid, Some(e.to_string()))
        }
    }
}

/// The keyless provider conn shape (also used to mirror it into settings drafts).
pub fn provider_conn(uuid: String) -> ProviderConn {
    ProviderConn {
        uuid,
        name: PROVIDER_NAME.to_string(),
        api_type: ApiType::ClaudeSub,
        endpoint: ENDPOINT.to_string(),
        // Keyless: the claude CLI owns its own login. koma never holds a token.
        api_key: String::new(),
        ext_id: None,
    }
}

/// The static catalogue for Plan model pickers.
pub fn catalogue() -> Vec<crate::dto::openrouter::ModelInfo> {
    MODELS
        .iter()
        .filter_map(|id| {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "name": format!("{PROVIDER_NAME} · {id}"),
                "context_length": DEFAULT_CONTEXT_WINDOW,
                "supported_parameters": ["reasoning", "tools"],
                "reasoning": { "mandatory": false, "supported_efforts": EFFORTS },
                "architecture": { "input_modalities": ["text", "image"] },
            }))
            .ok()
        })
        .collect()
}

/// Effort capabilities for any Plan model: thinking is optional and the five
/// CLI levels are offered.
pub fn effort_caps() -> crate::service::openrouter::EffortCaps {
    crate::service::openrouter::EffortCaps {
        supported: true,
        mandatory: false,
        efforts: EFFORTS.iter().map(|e| e.to_string()).collect(),
    }
}

// ─── Context window cache ────────────────────────────────────────────────────

fn windows() -> &'static Mutex<Vec<(String, u64)>> {
    static W: OnceLock<Mutex<Vec<(String, u64)>>> = OnceLock::new();
    W.get_or_init(|| Mutex::new(Vec::new()))
}

/// Record the context window the CLI reported for `model` (from
/// `result.modelUsage[*].contextWindow`). Bounded: one entry per alias.
#[allow(dead_code)] // Contract for the transport/loop units (U2/U4/U5); wired there.
pub fn record_context_window(model: &str, window: u64) {
    if window == 0 {
        return;
    }
    let Ok(mut w) = windows().lock() else { return };
    if let Some(slot) = w.iter_mut().find(|(m, _)| m == model) {
        slot.1 = window;
    } else if w.len() < 16 {
        w.push((model.to_string(), window));
    }
}

/// The context window for `model`: the last reported value, else
/// [`DEFAULT_CONTEXT_WINDOW`].
pub fn context_window(model: &str) -> u64 {
    windows()
        .lock()
        .ok()
        .and_then(|w| w.iter().find(|(m, _)| m == model).map(|(_, n)| *n))
        .unwrap_or(DEFAULT_CONTEXT_WINDOW)
}

// ─── Per-request context ─────────────────────────────────────────────────────

/// Registry scope for a koma chat session.
pub fn session_scope(session_id: &str) -> String {
    format!("sess:{session_id}")
}

/// Registry scope for a sub-agent run.
pub fn subagent_scope(subagent_id: &str) -> String {
    format!("sub:{subagent_id}")
}

/// What the loop (`run.rs`, U4) or the sub-agent engine (U5) hands the Plan
/// transport for one request. Built from the UNSHAPED history; the child owns the
/// API history, so the transport only sends the delta (see the design, A2).
#[derive(Debug, Clone, Default)]
pub struct PlanCtx {
    /// `sess:<koma session id>` or `sub:<subagent id>` (see [`session_scope`],
    /// [`subagent_scope`]). Keys the child registry.
    pub scope: String,
    /// One full-content streaming hash per non-system message of the incoming
    /// history, cached per message at commit time (review #2).
    pub chain: Vec<u64>,
    /// The mode contract text; sent when it changes.
    pub mode_note: String,
    /// The volatile context tail (after `CACHE_SPLIT_MARK`); sent on the first
    /// frame of a claude session, on respawn and on mode change only.
    pub volatile: String,
    /// The child's working directory (the session's project directory).
    pub cwd: Option<std::path::PathBuf>,
    /// The koma session directory: holds `claude-sub.json` and the system-prompt
    /// file. `None` for scopes without one (sub-agents use a temp dir).
    pub session_dir: Option<std::path::PathBuf>,
    /// Set by the loop after an interrupt: the next call may see the interrupted
    /// assistant/tool range removed and must resume, not reseed (review #2).
    pub interrupted: bool,
    /// Hash of the sticky parts of the volatile tail (active skill bodies,
    /// extension `context.set` blobs). When it changes on a warm child the
    /// `<koma-context>` block is re-sent, so a skill or extension context
    /// activated mid-session reaches the model. 0 = not tracked.
    pub context_key: u64,
}

// ─── Usage readout ───────────────────────────────────────────────────────────

/// One plan limit window as the CLI reports it in `rate_limit_event`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanWindow {
    /// CLI window key: `"five_hour"`, `"seven_day"`, or another key verbatim.
    pub kind: String,
    /// Utilisation in percent, 0..=100.
    pub pct: u8,
    /// Unix seconds the window resets at; 0 = unknown.
    pub resets_at: i64,
    /// CLI status, e.g. `"allowed"`, `"allowed_warning"`, `"rejected"`.
    #[serde(default)]
    pub status: String,
}

/// The plan usage readout. Only windows the CLI actually reported are present.
/// Carries no credentials and no account identity.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanLimits {
    #[serde(default)]
    pub windows: Vec<PlanWindow>,
    /// The CLI reported overage (extra usage) in use.
    #[serde(default)]
    pub overage: bool,
}

impl PlanLimits {
    /// Short UI label for a window kind.
    pub fn kind_label(kind: &str) -> &str {
        match kind {
            "five_hour" => "5h",
            "seven_day" => "week",
            other => other,
        }
    }

    /// `"5h 12% · week 62%"`: present windows only, 5h first, expired ones
    /// (`resets_at` in the past) dropped. Empty when nothing is known.
    pub fn readout(&self, now_unix: i64) -> String {
        let mut live: Vec<&PlanWindow> = self
            .windows
            .iter()
            .filter(|w| w.resets_at == 0 || w.resets_at > now_unix)
            .collect();
        live.sort_by_key(|w| match w.kind.as_str() {
            "five_hour" => 0,
            "seven_day" => 1,
            _ => 2,
        });
        live.iter()
            .map(|w| format!("{} {}%", Self::kind_label(&w.kind), w.pct))
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

// ─── Dispatch entry point ────────────────────────────────────────────────────

/// The tool set a Plan child serves: koma's built-ins named in `advertise`
/// (same filter as `stream_complete`) plus the caller's MCP tool definitions.
pub fn tool_specs(advertise: &[String], mcp_tools: &[ToolDef]) -> Vec<ToolSpec> {
    let mut tools: Vec<ToolSpec> = crate::tool::all_tools()
        .iter()
        .filter(|t| advertise.iter().any(|n| n == t.name()))
        .map(|t| ToolSpec {
            name: t.name().to_string(),
            description: t.description().to_string(),
            schema: t.parameters(),
        })
        .collect();
    for d in mcp_tools {
        if tools.iter().any(|t| t.name == d.function.name) {
            continue;
        }
        tools.push(ToolSpec {
            name: d.function.name.clone(),
            description: d.function.description.clone(),
            schema: d.function.parameters.clone(),
        });
    }
    tools
}

impl OpenRouterClient {
    /// The ONLY dispatch entry point for a `ClaudeSub` route. Called from the main
    /// loop (`run.rs`) and the sub-agent engine with a [`PlanCtx`]; every other
    /// caller goes through `stream_complete`, which refuses `ClaudeSub` with
    /// [`NO_CTX_ERROR`].
    ///
    /// Follows `stream_complete`'s contract: never panics, reports every failure
    /// as a [`StreamEvent::Error`] and returns `Ok(())`. A tool round ends with
    /// `Usage → ToolCalls → Done` (names un-prefixed); the NEXT call delivers the
    /// `Role::Tool` results to the parked MCP calls. Dropping the future mid-round
    /// kills the child (the next turn resumes).
    #[allow(clippy::too_many_arguments)]
    pub async fn stream_complete_plan(
        &self,
        conn: Conn<'_>,
        ctx: PlanCtx,
        model: &str,
        effort: &str,
        messages: Vec<ChatMessage>,
        advertise: &[String],
        mcp_tools: &[ToolDef],
        image_ctx: Option<ImageWireCtx>,
        tx: UnboundedSender<StreamEvent>,
    ) -> Result<()> {
        if conn.api_type != ApiType::ClaudeSub {
            let _ = tx.send(StreamEvent::Error(
                "stream_complete_plan called for a route that is not ClaudeAI (Plan).".into(),
            ));
            return Ok(());
        }
        if !crate::service::claude_sub::SUPPORTED {
            let _ = tx.send(StreamEvent::Error(UNSUPPORTED_OS.to_string()));
            return Ok(());
        }
        let Some(reg) = registry_for(&ctx.scope) else {
            let _ = tx.send(StreamEvent::Error(
                "ClaudeAI (Plan) could not start its process registry.".into(),
            ));
            return Ok(());
        };
        let req = registry::PlanRequest {
            ctx,
            model: model.to_string(),
            effort: effort.to_string(),
            messages,
            tools: tool_specs(advertise, mcp_tools),
            image_ctx,
        };
        reg.stream(req, tx).await;
        Ok(())
    }
}

// ─── Registry lookup ─────────────────────────────────────────────────────────

#[cfg(test)]
type TestRoutes = Mutex<Vec<(String, std::sync::Arc<registry::Registry>)>>;

#[cfg(test)]
fn test_registries() -> &'static TestRoutes {
    static T: OnceLock<TestRoutes> = OnceLock::new();
    T.get_or_init(|| Mutex::new(Vec::new()))
}

/// Tests: route every scope that starts with `prefix` to `reg` (a registry on
/// the fake claude) instead of the process-global one, so loop tests never
/// reach a real claude. Returns a guard that removes the route.
#[cfg(test)]
pub(crate) fn route_scopes_for_test(
    prefix: &str,
    reg: std::sync::Arc<registry::Registry>,
) -> TestRoute {
    if let Ok(mut t) = test_registries().lock() {
        t.push((prefix.to_string(), reg));
    }
    TestRoute(prefix.to_string())
}

#[cfg(test)]
pub(crate) struct TestRoute(String);

#[cfg(test)]
impl Drop for TestRoute {
    fn drop(&mut self) {
        if let Ok(mut t) = test_registries().lock() {
            t.retain(|(p, _)| p != &self.0);
        }
    }
}

/// The registry serving `scope` (created on first use).
fn registry_for(scope: &str) -> Option<std::sync::Arc<registry::Registry>> {
    #[cfg(test)]
    {
        if let Some(r) = test_registries()
            .lock()
            .ok()
            .and_then(|t| t.iter().find(|(p, _)| scope.starts_with(p.as_str())).map(|(_, r)| r.clone()))
        {
            return Some(r);
        }
        // Never fall through to the real claude from a unit test.
        let _ = scope;
        None
    }
    #[cfg(not(test))]
    {
        let _ = scope;
        registry::global().cloned()
    }
}

/// The registry serving `scope`, only if it already exists (never creates one).
fn existing_for(scope: &str) -> Option<std::sync::Arc<registry::Registry>> {
    #[cfg(test)]
    {
        registry_for(scope)
    }
    #[cfg(not(test))]
    {
        let _ = scope;
        registry::existing().cloned()
    }
}

// ─── Loop hooks (U4) ─────────────────────────────────────────────────────────

/// Create the registry on the daemon's MAIN runtime (call once at daemon start).
pub fn init(handle: tokio::runtime::Handle) {
    let _ = registry::init(handle);
}

/// `SessionRuntime::interrupt()`: kill the scope's child even when no stream
/// future is alive (a parked tool round). Parked calls fail; the next turn
/// resumes with `--resume`.
pub fn interrupt(scope: &str) {
    if let Some(r) = existing_for(scope) {
        r.interrupt(scope);
    }
}

/// Answer every parked tool call of `scope` with an error (koma ended the turn
/// without delivering results: deny-all, step limit, an intercept, a switch).
#[allow(dead_code)] // Wired by U4.
pub fn fail_all(scope: &str, reason: &str) {
    if let Some(r) = existing_for(scope) {
        r.fail_all(scope, reason);
    }
}

/// Deliver one tool result outside a stream call (normally the next
/// `stream_complete_plan` delivers them from the history delta).
#[allow(dead_code)] // Wired by U4.
pub fn deliver(scope: &str, id: &str, outcome: ToolOutcome) -> bool {
    existing_for(scope).is_some_and(|r| r.deliver(scope, id, outcome))
}

/// Replace the advertised tool set of a live scope (`list_changed` is sent).
#[allow(dead_code)] // Wired by U4.
pub fn set_tools(scope: &str, tools: Vec<ToolSpec>) {
    if let Some(r) = existing_for(scope) {
        r.set_tools(scope, tools);
    }
}

/// Session closed or deleted: kill its child and forget the scope.
pub fn close(scope: &str) {
    if let Some(r) = existing_for(scope) {
        r.close(scope);
    }
}

/// koma ended the turn of `scope` (final answer, error, deny-all, step limit, an
/// intercept that stops the turn, interrupt). A tool call the CLI still waits on
/// would otherwise park it for days (review #15): the child is killed, every
/// parked call gets an error result, and the next turn resumes with the
/// "cancelled" note. A child with nothing parked is left alone. Cheap no-op when
/// the scope has no child.
pub fn end_turn(scope: &str) {
    if let Some(r) = existing_for(scope) {
        r.end_turn(scope);
    }
}

/// Sub-agent children per daemon: a sub-agent on Plan holds one permit for its
/// whole run (its child is closed at loop end), so a third one waits instead of
/// failing with "busy".
pub async fn subagent_permit() -> Option<tokio::sync::OwnedSemaphorePermit> {
    static SEM: OnceLock<std::sync::Arc<tokio::sync::Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(registry::MAX_SUBAGENT_CHILDREN)))
        .clone()
        .acquire_owned()
        .await
        .ok()
}

/// Daemon shutdown: kill every child.
pub fn shutdown() {
    if let Some(r) = registry::existing() {
        r.shutdown();
    }
}

/// Live children of this daemon (doctor).
#[allow(dead_code)] // Wired by U8.
pub fn live_children() -> usize {
    registry::existing().map(|r| r.live_children()).unwrap_or(0)
}

/// The last-known plan usage readout (seeded from `~/.koma/plan-limits.json`).
#[allow(dead_code)] // Wired by U4/U6.
pub fn latest_limits() -> Option<PlanLimits> {
    match registry::existing() {
        Some(r) => r.limits().latest(),
        None => limits::LimitsStore::new(limits::LimitsStore::default_path()).latest(),
    }
}

/// Watch the plan usage readout (changes between rounds included), once the
/// daemon's registry exists. Never creates the registry (the event loop polls
/// this every tick until Plan is first used).
pub fn subscribe_existing_limits() -> Option<tokio::sync::watch::Receiver<Option<PlanLimits>>> {
    registry::existing().map(|r| r.limits().subscribe())
}

/// `koma plan-overage ...` (see [`limits::cli`]).
pub const OVERAGE_SUBCOMMAND: &str = "plan-overage";

/// Whether `pid` is a running process. A zombie (exited, not yet reaped) counts
/// as dead: in a container whose PID 1 never reaps, a killed grandchild stays a
/// zombie forever and `kill(pid, 0)` alone would call it alive.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn pid_alive(pid: i64) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 only probes for existence.
    if unsafe { libc::kill(pid as libc::pid_t, 0) } != 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        return !stat_is_dead(&stat);
    }
    true
}

/// `/proc/<pid>/stat` reports state Z (zombie) or X (dead). The command name in
/// parentheses may itself contain spaces or ')', so the state is read after the
/// last ')'.
#[cfg(any(target_os = "linux", test))]
fn stat_is_dead(stat: &str) -> bool {
    let state = stat
        .rfind(')')
        .and_then(|i| stat[i + 1..].trim_start().chars().next());
    matches!(state, Some('Z' | 'X' | 'x'))
}

#[cfg(test)]
mod tests;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod transport_tests;
#[cfg(test)]
mod mcp_tests;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
pub(crate) mod test_support;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod oneshot_tests;
