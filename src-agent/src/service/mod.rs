//! Service layer: the async side of the app.
//!
//! Owns the network client (`openrouter`) and defines [`StreamEvent`], the only
//! message type that crosses the async->UI boundary. A spawned request task
//! sends `StreamEvent`s down a per-request channel; the runtime drains the
//! matching receiver each tick and folds the events into `AppState`.
//!
//! Lifecycle of one request: runtime opens a fresh channel, stashes the
//! receiver in `state.rest.active_rx`, spawns a task with the sender. Dropping
//! the receiver (on interrupt / `/new` / a new request) silently discards any
//! events the old task still emits — no generation tagging required.

pub mod catalogue_overlay;
pub mod claude_sub;
pub mod context_limits;
pub mod koma_free;
pub mod oauth;
pub mod openrouter;
pub mod telemetry;

use crate::dto::chat::ChatMessage;

/// A single event on the async->UI channel. One channel exists per in-flight
/// request; the runtime folds each event into `AppState`.
#[derive(Debug, Clone)]
pub enum StreamEvent {
    /// A chunk of assistant text to append to the streaming buffer.
    Token(String),
    /// A chunk of the model's reasoning/thinking text (the `delta.reasoning`
    /// channel, separate from `content`). Appended to a parallel reasoning buffer
    /// and committed onto the assistant message as a display-only block — never
    /// sent back to the API or persisted to disk.
    Reasoning(String),
    /// A batch of `reasoning_details` fragments from one streaming chunk (OpenRouter).
    /// Merged by index into the assistant message's reasoning_details for replay.
    ReasoningDetails(Vec<crate::dto::chat::ReasoningDetail>),
    /// Local estimate after DRSS shaping, paired with the exact effective window
    /// used for this dispatch. Display only; never part of provider usage/cost.
    ContextPrepared {
        prompt_tokens: u64,
        effective_window: u64,
        drss_active: bool,
    },
    /// Dispatch is blocked until the background context fold finishes.
    Folding,
    /// The fold failed, so this request is trimmed without a summary.
    FoldFailed(String),
    /// Token/cost accounting for the in-flight generation. Arrives on the final
    /// streaming chunk, just before [`StreamEvent::Done`]; stashed and committed
    /// with the assistant message. `cached_tokens` is the share of `prompt_tokens`
    /// served from the prompt cache (a cache hit at the discounted rate); 0 on a
    /// cold prefix or a provider that doesn't report cache stats.
    Usage {
        prompt_tokens: u64,
        completion_tokens: u64,
        cached_tokens: u64,
        cost: f64,
    },
    /// The model requested one or more tool calls. Emitted just before
    /// [`StreamEvent::Done`] (after any `Token`/`Usage` events) so the runtime
    /// can stash them and run the tools once the stream finalises.
    ToolCalls(Vec<crate::dto::chat::ToolCall>),
    /// The stream finished cleanly; commit the buffered assistant message.
    Done,
    /// The stream failed; `String` is the error to surface in the status line.
    Error(String),
    /// A transient upstream error (5xx / 429 / connect failure) was detected
    /// on the initial POST; the stream task will sleep and retry. Does NOT
    /// end the turn — the TUI status line updates to show progress.
    /// `attempt` is 1-based (the attempt *about to start* after the delay),
    /// `max` is the total number of attempts allowed, `delay_ms` is the
    /// sleep in milliseconds before the next try.
    Retrying {
        attempt: u32,
        max: u32,
        delay_ms: u64,
    },
    /// `/compact` result: the `summary` plus the `kept_tail` snapshot captured
    /// at dispatch time (so compaction is applied against a stable tail).
    Compacted {
        summary: String,
        kept_tail: Vec<ChatMessage>,
    },
    /// Advisory prompt-classifier (PC) verdict for the current turn. Produced by
    /// a background task spawned at turn start and delivered on the harness
    /// channel. `allow = false` surfaces a toast; the turn is NEVER blocked by it
    /// (the stream already proceeded). `allow = true` is silent.
    HarnessVerdict { allow: bool, reason: String },
    /// "ClaudeAI (Plan)" usage windows from the claude CLI's `rate_limit_event`
    /// (merged; only windows the CLI reported). Display telemetry: folded into the
    /// session's plan readout, never part of the turn's message or cost.
    PlanLimits(claude_sub::PlanLimits),
    /// A model's provider-endpoint list finished loading. Delivered on the
    /// dedicated `endpoints_rx` channel (drained in `run_loop`, independent of
    /// streaming) by a background task spawned when the model modal selects /
    /// opens an OpenRouter model. `model_id` is the model the endpoints belong to
    /// (used as a stale-guard against the modal's `endpoints_for`).
    EndpointsLoaded {
        model_id: String,
        endpoints: Vec<crate::dto::openrouter::ModelEndpoint>,
    },
    /// The provider-endpoint fetch for `model_id` failed; `error` is the cause.
    /// Folded into the modal as an empty endpoint list (rendered as "no
    /// providers found"), so a failed fetch resolves the loading state instead
    /// of spinning forever. `error` is carried for diagnostics (Debug) but the
    /// drain renders the failure as the empty list rather than surfacing the
    /// text, so it is not otherwise read.
    EndpointsError {
        model_id: String,
        #[allow(dead_code)]
        error: String,
    },
}

/// A single event on the warming channel. It carries two unrelated kinds of
/// background result that share one channel (`AppStateRest::warm_rx`):
///
/// - the project-awareness summary, spawned by the non-blocking `warm_session`
///   on a returning-into-Chat session (and folded into `awareness_summary`,
///   advancing the `LoadingState` splash while still in `Mode::Loading`); and
/// - the ON-DEMAND, PER-ENDPOINT model catalogue, spawned by the debounced
///   omnisearch fetch in the event-loop tick. Each catalogue event carries the
///   `endpoint` it was fetched for so the drain can key `models_cache` to it (and
///   ignore a stale endpoint's result).
// The shared `Warm` prefix is intentional: it reads clearly at the call/drain
// site (`WarmEvent::WarmCatalogue`) and matches the dedicated-channel naming.
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone)]
pub enum WarmEvent {
    /// One terminal response on the dedicated lifetime OA detail lane.
    WarmOaDetail {
        catalogue_key: String,
        model_id: String,
        result: Result<catalogue_overlay::OverlayModel, String>,
    },
    /// The catalogue fetch for `endpoint` succeeded; carries the fetched models.
    /// The drain sets `models_cache = Some(models)` and
    /// `models_cache_endpoint = Some(endpoint)`, clears any `models_cache_failed`
    /// for this endpoint, then clears the in-flight guard.
    WarmCatalogue {
        endpoint: String,
        models: Vec<crate::dto::openrouter::ModelInfo>,
    },
    /// The drain records a `models_cache_failed` marker for that endpoint (so
    /// a subsequent explicit catalogue request retries) without poisoning the
    /// cache — the tri-state image helper treats missing/stale cache as
    /// "unknown" (fail-open). `error` is a sanitized diagnostic that never
    /// contains an OAuth bearer or request headers. The in-flight guard is cleared.
    WarmCatalogueFailed { endpoint: String, error: String },
    /// The project-awareness summary resolved for the session identified by
    /// `session_id` (its stable [`crate::app::state::SessionRuntime`] UUID): `summary`
    /// is `Some(text)` on success, `None` when there were no docs / the call failed.
    /// The drain routes it to THAT session's `awareness_summary` by id (C4) — the warm
    /// channel is shared/replaced across sessions, so an untagged result could land on
    /// the wrong session if two warm concurrently. Tagging it makes the routing exact.
    WarmAwareness(crate::app::awareness::AwarenessResult),
    /// The linker daemon graph summary resolved for the session identified by
    /// `session_id`. The drain routes it to THAT session's `graph_summary` by id.
    #[cfg(feature = "linker")]
    WarmGraph {
        session_id: String,
        summary: Option<String>,
        generation: u64,
    },
}
