//! Stream task management: start, abort, and manage the async streaming task.

use std::sync::Arc;
use std::time::Instant;

use tokio::sync::mpsc;

use crate::app::state::{AgentMode, AppState, AppStateRest};
use crate::dto::chat::{ChatMessage, Role};
use crate::service::openrouter::OpenRouterClient;

/// Wire-only tool-nudge appended to the last User message on first hop.
/// Never persisted — only mutates the local `history` Vec before POST.
const TOOL_NUDGE: &str = "\n\nIMPORTANT (auto message, ignore if no need):\n\
- If unsure (for example does not know how to implement, or does not know what is this or you really unsure what does the code mean or there is unclear documentation of certain module or api and other thing that IS UNSURE but NON BLOCKING), USE web_search/web_fetch rather than guessing.\n\
- If you need prior conversation context, use message_find for short previews, then message_load with a selected ref for exact text. Add scope project only when searching sibling sessions in this project.\n\
- If necessary information is still missing after relevant searches, pagination and selected archive reads, ask the user for that information.";

/// Names of SDLC lifecycle tools that are INTERNAL_ONLY (never part of
/// `main_tool_names`). Used by [`mode_advertised_lifecycle_tools`] and by the
/// dedup-retain filter in callers.
pub(crate) const SDLC_LIFECYCLE_TOOLS: &[&str] = &[
    "mission_ready",
    "mission_draft",
    "mission_clear",
    "mission_verify",
    "mission_prepare",
    "mission_integrate",
];

/// Drop desktop and on-screen browser tools unless that surface is on.
pub(crate) fn hide_inactive_runtime_tools(
    names: &mut Vec<String>,
    computer_on: bool,
    browser_on: bool,
) {
    if !computer_on {
        names.retain(|name| !name.starts_with("computer_"));
    }
    if !browser_on {
        names.retain(|name| !name.starts_with("screen_browser_"));
    }
}

/// Pure, stateless function that returns the mode/phase-specific lifecycle
/// tool names to *append* to the advertised tool list. The base list is
/// `main_tool_names()` (+ MCP/security); this function decides which
/// INTERNAL_ONLY tools (if any) the current mode+phase wants.
///
/// # Exact matrix
///
/// | AgentMode | sdlc_phase   | Appended tools                                           |
/// |-----------|------------- |---------------------------------------------------------|
/// | Auto      | *            | `plan_enter`                                             |
/// | Normal    | *            | `plan_enter`                                             |
/// | Yolo      | *            | `plan_enter`                                             |
/// | Plan      | *            | `seqthink`, `plan_ready`                                 |
/// | Sdlc      | assess       | `seqthink`, `mission_draft`, `mission_ready`, `mission_clear` |
/// | Sdlc      | prepare      | `mission_ready`, `mission_prepare`, `mission_clear`      |
/// | Sdlc      | execute      | `mission_ready`, `mission_verify`, `mission_integrate`, `mission_clear` |
/// | Sdlc      | integrate    | `mission_ready`, `mission_verify`, `mission_integrate`, `mission_clear` |
/// | Sdlc      | done/paused  | `mission_ready`, `mission_clear`                         |
/// | Sdlc      | None/other   | `mission_ready`, `mission_clear`                         |
///
/// # Uniqueness guarantee
///
/// The returned names are never in `main_tool_names()` (they live in
/// `INTERNAL_ONLY`), so callers that append-then-retain on the advertise
/// list never produce duplicates.
pub(crate) fn mode_advertised_lifecycle_tools(
    mode: crate::app::state::AgentMode,
    sdlc_phase: Option<&str>,
) -> Vec<&'static str> {
    use crate::app::state::AgentMode;
    match mode {
        AgentMode::Plan => vec!["seqthink", "plan_ready"],
        AgentMode::Sdlc => match sdlc_phase {
            Some("assess") => vec![
                "seqthink",
                "mission_draft",
                "mission_ready",
                "mission_clear",
            ],
            Some("prepare") => vec!["mission_ready", "mission_prepare", "mission_clear"],
            Some("execute") | Some("integrate") => {
                vec![
                    "mission_ready",
                    "mission_verify",
                    "mission_integrate",
                    "mission_clear",
                ]
            }
            _ => vec!["mission_ready", "mission_clear"],
        },
        _ => vec!["plan_enter"],
    }
}

/// True when a tool name belongs to any SDLC lifecycle set.
pub(crate) fn is_sdlc_lifecycle_tool(name: &str) -> bool {
    SDLC_LIFECYCLE_TOOLS.contains(&name)
}

/// Fully cancel the foreground session's in-flight turn before its conversation is
/// cut/replaced: abort the stream task, drop the active receiver (so late events
/// vanish), clear `waiting`, AND tear down the whole agentic round — approval,
/// deferred-tool, sub-agent, and classifier lanes — via
/// [`SessionRuntime::interrupt`]. Delegating to `interrupt()` keeps ONE source of
/// truth for round teardown, so a parked classifier verdict (or a deferred tool /
/// a delegated sub-agent) can never resume onto the truncated conversation after
/// the caller cuts it. Also clears THIS session's compaction animation/timer, which
/// `interrupt()` deliberately leaves to the caller (exactly as `handle_interrupt`
/// does), so a mid-`/compact` abort can't wedge the spinner.
///
/// Sole caller: the message-rewind picker ([`crate::app::runtime::actions`]'s
/// `handle_rewind_to_message`), which needs exactly this full cancellation before
/// it truncates the conversation.
pub(crate) fn abort_current(rest: &mut AppStateRest) {
    let rt = rest.fg_mut();
    // Round teardown: interrupt() aborts the task handle, drops active_rx, clears
    // waiting, tears down the approval / deferred-tool / sub-agent / classifier
    // state, and commits any partial assistant buffer with an [interrupted] marker
    // (the rewind caller truncates that away). This is what closes the "rewind
    // during a classifier/deferred park executes the abandoned tool" hole.
    rt.interrupt();
    // Compaction anim/timer are NOT touched by interrupt(); clear them here so a
    // mid-`/compact` abort doesn't leave the spinner stuck (per-session, C4).
    rt.compact_anim_start = None;
    rt.compact_apply_at = None;
    rt.compact_pending = None;
}

fn apply_plan_policy(advertise: &mut Vec<String>, policy: crate::ipc::proto::turn::PlanPolicy) {
    if policy == crate::ipc::proto::turn::PlanPolicy::Forbid {
        advertise.retain(|name| name != "plan_enter");
    }
}

/// Spawn a streaming task for `history`. Opens a fresh channel, stashes the
/// receiver in state, and hands the sender to the task — so this request's
/// events are isolated from any previous one (no generation tagging needed).
pub(crate) fn start_stream_task(
    mut history: Vec<ChatMessage>,
    state: &mut AppState,
    sess_idx: usize,
    client: &Option<Arc<OpenRouterClient>>,
    handle: &tokio::runtime::Handle,
) {
    state.rest.config.installed_extensions =
        crate::model::app_config::AppConfig::load().installed_extensions;
    let refreshed = match super::super::commands::extensions::refresh_session_if_needed(
        state, sess_idx, handle,
    ) {
        Ok(changed) => changed,
        Err(error) => {
            state.rest.sessions[sess_idx].waiting = false;
            state.rest.sessions[sess_idx].complete_turn(
                crate::ipc::proto::turn::TurnState::Failed, Some(error.to_string()),
            );
            state.rest.sessions[sess_idx].set_toast(error.to_string());
            return;
        }
    };
    if refreshed {
        if let (Some(first), Some(system)) = (
            history.first_mut(),
            state.rest.sessions[sess_idx]
                .session
                .as_ref()
                .and_then(|s| s.conversation.messages().first()),
        ) {
            if first.role == Role::System {
                *first = system.clone();
            }
        }
    }
    super::mode_contract::sync_system(&mut history, &mut state.rest.sessions[sess_idx]);
    // Assemble the System message so the prompt-caching breakpoint covers only the
    // STABLE head (which is byte-identical across the session, so the cache hits):
    //
    //   [ stable base system prompt (already in history[0]) ]
    // + [ plan-word steer (same word every request, chosen once per client) ]
    // + CACHE_SPLIT_MARK                                     <- cache breakpoint here
    // + [ "\n\n# Project files (top level)" listing ]       (volatile: changes with files)
    // + [ "\n\n# Project summary" awareness block ]          (volatile: project-dependent)
    //
    // The plan-word steer + the mark go in FIRST, before the volatile tail, so the
    // head ends at the mark and the listing/awareness land after it. `to_wire`
    // splits on the mark and attaches `cache_control` to the head only; the tail
    // rides as a second, uncached content part. Injecting here (BEFORE `to_wire`)
    // keeps the steer inside the cached block. The tail may be empty (no listing /
    // no summary) — `to_wire` handles that by emitting a single cached part.
    if let Some(first) = history.first_mut() {
        if first.role == Role::System {
            // Plan-word steer: lead the FIRST plan with the session's whimsical
            // word instead of "Plan:". `plan_word` is chosen once per client, so
            // the SAME word every request keeps the cached head byte-stable.
            if let Some(c) = client.as_ref() {
                let word = c.plan_word();
                first.content.push_str(&format!(
                    "\n\nWhen you write your plan for this task, lead with the single word \"{word}:\" (a whimsical lead-in) instead of \"Plan:\"."
                ));
            }
            // Boundary between the stable cached head (everything above) and the
            // volatile tail (everything below). Inserted unconditionally so the
            // split point always exists, even when the tail ends up empty.
            first.content.push_str(crate::dto::chat::CACHE_SPLIT_MARK);
            // Volatile tail begins here — project layout + awareness summary. Sent
            // every request (so they survive compaction too) but kept AFTER the
            // cache breakpoint so file changes never bust the cached prefix.
            if let Ok(cache) = state.rest.sessions[sess_idx].dir_cache.read() {
                let mut listing = cache.children(".", 0);
                // When multi-workspace, also list entries from other workspaces.
                if cache.is_multi() {
                    for i in 1.. {
                        let more = cache.children(".", i);
                        if more.is_empty() {
                            break;
                        }
                        listing.extend(more);
                    }
                }
                if !listing.is_empty() {
                    // Convert [N]rel entries to model-facing paths.
                    let workspaces = state.rest.sessions[sess_idx]
                        .session
                        .as_ref()
                        .map(|s| s.workdirs())
                        .unwrap_or_default();
                    first.content.push_str("\n\n# Project files (top level)\n");
                    // In multi-workspace mode, emit an explicit idx→path mapping
                    // table so the model can resolve @N workspace references
                    // without guessing.
                    if cache.is_multi() && !workspaces.is_empty() {
                        first.content.push_str("|idx|path|\n|---|---|\n");
                        for (i, ws) in workspaces.iter().enumerate() {
                            first.content.push_str(&format!("|{i}|{}|\n", ws.display()));
                        }
                        first.content.push('\n');
                    }
                    let model_listing: Vec<_> = listing
                        .iter()
                        .map(|e| crate::tool::model_path_from_entry(&workspaces, e))
                        .collect();
                    first.content.push_str(&model_listing.join("\n"));
                }
            }
            if let Some(summary) = state.rest.sessions[sess_idx].awareness_summary.as_deref() {
                if !summary.is_empty() {
                    first.content.push_str("\n\n# Project summary\n");
                    first.content.push_str(summary);
                }
            }
            // Code graph summary (L1): volatile, only when the linker daemon has
            // produced a summary. Lives in the volatile tail (after CACHE_SPLIT_MARK)
            // so it never busts the provider-cached head.
            #[cfg(feature = "linker")]
            if let Some(graph_text) = state.rest.sessions[sess_idx].graph_summary.as_deref() {
                if !graph_text.is_empty() {
                    first.content.push_str("\n\n# Code graph\n");
                    first.content.push_str(graph_text);
                }
            }
            // Extension-published context (`context.set`): each granted extension's
            // blob rides the VOLATILE tail (after the cache split) so it never busts
            // the provider-cached head. Iterated in BTreeMap key order → a byte-stable
            // tail across turns. Empty map = no-op (byte-identical to before).
            append_session_ext_context(&mut first.content, &state.rest, sess_idx);
            // Active skill bodies: injected into the volatile tail (after cache
            // split) so they never bust the cached head. BTreeMap key order is
            // byte-stable across turns.
            append_active_skills(
                &mut first.content,
                &state.rest.sessions[sess_idx].active_skills,
            );
        }
        // Screenshot catalog context: inject the top-10 newest screenshot records into the
        // volatile tail so the model knows what screenshots have been captured. Read-only;
        // rides the uncached tail so catalog changes never bust the prompt cache.
        if let Some(sessions_dir) = state.rest.sessions[sess_idx]
            .session
            .as_ref()
            .map(|s| std::path::PathBuf::from(s.settings.workdir.first().unwrap_or(&String::new())))
        {
            if let Some(block) =
                crate::model::screenshot_catalog::screenshot_context_block(&sessions_dir, 10)
            {
                first.content.push_str("\n\n");
                first.content.push_str(&block);
            }
        }
    }

    // Current mode is request-local system context, outside the stable cache
    // prefix and outside B. Shape and budget only after it has been appended.
    // The System length before the mode block splits it off for "ClaudeAI (Plan)",
    // which sends the mode note separately (only when it changes).
    let pre_mode_len = history
        .first()
        .filter(|m| m.role == Role::System)
        .map(|m| m.content.len());
    if let Err(error) = super::mode_contract::append(&mut history, &state.rest.sessions[sess_idx]) {
        let rt = &mut state.rest.sessions[sess_idx];
        rt.waiting = false;
        rt.complete_turn(crate::ipc::proto::turn::TurnState::Failed, Some(error.to_string()));
        rt.set_toast(error.to_string());
        return;
    }
    state.rest.sessions[sess_idx]
        .computer
        .preserve_observation(&mut history);
    let expected_system = history[0].clone();

    // Snapshot only the archive path, settings, raw user intent and objective.
    // DRSS shapes the request in the spawned task; the visible history is untouched.
    let reshape = {
        use crate::app::runtime::shortsend::{load_mission_snap, refresh_goal_state};
        state.rest.sessions[sess_idx].session.as_mut().map(|sess| {
            let user = sess.conversation.last_user_content().unwrap_or_default();
            let mission = load_mission_snap(&sess.path);
            // Stall and desktop nudges are synthetic user turns. Seeding the
            // charter from one of them stores the reminder as the session objective.
            let goal_user = (!super::turn::is_goal_inert_user_text(&user)).then_some(user.as_str());
            let refresh = refresh_goal_state(&mut sess.settings, goal_user, mission.as_ref());
            if refresh.settings_changed {
                let _ = sess.save();
            }
            (sess.path.clone(), sess.settings.clone(), user, refresh.wire)
        })
    };

    // Resolve the model driving THIS turn: its connection (endpoint + key),
    // model id, upstream-route slug, and effort. EFFORT ISOLATION: effort flows
    // ONLY here, into the streaming path. Resolved BEFORE the spawn into an owned
    // `Resolved` so the moved-into-task value carries no borrow of `state.rest`.
    // Main always resolves (legacy fallback), but keep it `Option` and treat a
    // `None` as "no session" below.
    //
    // `resolve_turn_model` folds in Plan mode: while `state.rest.agent_mode` is
    // `AgentMode::Plan`, an assigned Planner model drives the turn instead of
    // Main (unless it resolves to the exact same route as Main, in which case
    // Main's `Resolved` is kept unchanged to preserve prompt-cache continuity).
    // Leaving Plan mode reverts to Main automatically — this is a per-turn
    // resolution, not swap state. Every downstream use below (window sizing,
    // image capability, effort, the final dispatch) reads off THIS `main`
    // binding, so whichever route was chosen flows through consistently.
    let main = state.rest.sessions[sess_idx]
        .session
        .as_ref()
        .and_then(|sess| {
            crate::app::resolve::resolve_turn_model(
                &state.rest.config,
                &sess.settings,
                state.rest.sessions[sess_idx].agent_mode,
            )
        });
    // Snapshot the model id that will actually be dispatched onto the session's
    // runtime state, for the usage-ledger write in `finish_stream`/`advance_turn`
    // to read once this response completes. Captured HERE (dispatch time), not
    // re-resolved at ledger-write time: a stream can run for seconds, during
    // which `agent_mode` can leave Plan (user toggle, or the model's own
    // `plan_ready`) or the role assignments can change — re-resolving later
    // would then attribute cost to whatever is configured NOW rather than the
    // model that actually served this request.
    state.rest.sessions[sess_idx].pending_dispatch_model_id =
        main.as_ref().map(|m| m.model_id.clone());
    // Snapshot the endpoint alongside the model id (same dispatch-time
    // rationale) so the usage-ledger write can look up curated overlay
    // pricing (W3) when the provider reports cost as 0.0.
    state.rest.sessions[sess_idx].pending_dispatch_endpoint =
        main.as_ref().map(|m| m.endpoint.clone());
    // "ClaudeAI (Plan)": the user's claude CLI owns the API history, so this turn
    // sends only the delta (see `claude_sub`). Built here, before the spawn, from
    // the session's cached per-message hashes.
    let plan_ctx = if main
        .as_ref()
        .is_some_and(|m| crate::service::claude_sub::is_plan(m.api_type))
    {
        // Sticky context key: active skills + extension context, so a mid-session
        // activation re-sends `<koma-context>` to a warm child.
        let mut sticky = String::new();
        append_session_ext_context(&mut sticky, &state.rest, sess_idx);
        append_active_skills(&mut sticky, &state.rest.sessions[sess_idx].active_skills);
        let key = plan_context_key(&sticky);
        drop(sticky);
        plan_ctx(&mut state.rest.sessions[sess_idx], &history, pre_mode_len).map(|mut c| {
            c.context_key = key;
            c
        })
    } else {
        None
    };

    // Surface the SILENT koma-free downgrade — but only ONCE per user-visible turn,
    // on its FIRST dispatch. `start_stream_task` re-enters on every tool-round
    // continuation (`tools::dispatch` re-streams after each round), so an unguarded
    // toast would fire N identical times for one N-round turn. `agent_steps` is the
    // per-turn round counter: it is 0 on the fresh dispatch of every new turn (the
    // submit/resend paths and the nudge/compaction-continue auto-wakes all reset it
    // to 0 before dispatching) and is bumped to >0 in `turn.rs` the moment a round
    // has tool calls — BEFORE that round re-streams — so `== 0` fires exactly on the
    // first dispatch and suppresses the same-turn continuations. Also gate on
    // `main.api_type == KomaFree` so an active Planner that resolved to its own real
    // route (Plan mode) is never wrongly flagged — the effective turn route isn't
    // koma-free there. `main_fallback_reason` then filters an EXPLICITLY selected
    // koma-free (returns `None`) from a genuine fallback. Computed off an immutable
    // borrow into an owned `Option<MainFallback>` BEFORE the mutable `set_toast`,
    // mirroring the pending-dispatch write above, so no borrow conflict. `sess_idx`
    // is the foreground session for a normal user send, and the toast projection/
    // PushEnvelope read the foreground toast — so this reaches the GUI (and the TUI
    // status line) exactly like the agent-unresolved warning.
    let fallback = if state.rest.sessions[sess_idx].agent_steps == 0
        && main
            .as_ref()
            .is_some_and(|m| m.api_type == crate::model::app_config::ApiType::KomaFree)
    {
        state.rest.sessions[sess_idx]
            .session
            .as_ref()
            .and_then(|sess| {
                crate::app::resolve::main_fallback_reason(&state.rest.config, &sess.settings)
            })
    } else {
        None
    };
    if let Some(reason) = fallback {
        let msg = match reason {
            crate::app::resolve::MainFallback::Unconfigured => {
                "WARNING: no Main model configured — using free tier koma/apple. \
                 Set a Main model in /settings (or /free to pin free tier on purpose)."
            }
            crate::app::resolve::MainFallback::ProviderRemoved => {
                "WARNING: selected model's provider was removed — using free tier koma/apple. \
                 Fix the model binding in /settings."
            }
            crate::app::resolve::MainFallback::NoKey => {
                "WARNING: selected model has no API key — using free tier koma/apple. \
                 Add a key in /settings or sign in via OAuth."
            }
            crate::app::resolve::MainFallback::NotSignedIn => {
                "WARNING: selected model needs sign-in — using free tier koma/apple. \
                 Re-authenticate the OAuth connection in /settings."
            }
        };
        // Hard warning toast (error style, ~6s).
        state.rest.sessions[sess_idx].set_toast(msg.to_string());
        // Mirror into error.log so the free-tier auto-route is auditable after
        // the toast disappears. Prefer the session log; also stamp the global
        // log so operators who only tail ~/.koma/error.log still see it.
        let detail = match reason {
            crate::app::resolve::MainFallback::Unconfigured => {
                "no Main model assigned; dispatch auto-routed to koma/apple (free tier)"
            }
            crate::app::resolve::MainFallback::ProviderRemoved => {
                "Main provider_uuid missing from providers/oauth_conns; dispatch auto-routed to koma/apple"
            }
            crate::app::resolve::MainFallback::NoKey => {
                "Main provider api_key empty; dispatch auto-routed to koma/apple"
            }
            crate::app::resolve::MainFallback::NotSignedIn => {
                "Main OAuth access_token empty; dispatch auto-routed to koma/apple"
            }
        };
        if let Some(sess) = state.rest.sessions[sess_idx].session.as_ref() {
            crate::model::store::append_error_log(&sess.path, "main fallback → koma/apple", detail);
        }
        crate::model::store::append_global_error_log("main fallback → koma/apple", detail);
    }

    // Never borrow a cached capability record from a different endpoint.
    let native_models = main
        .as_ref()
        .filter(|m| state.rest.models_cache_endpoint.as_deref() == Some(m.endpoint.as_str()))
        .and_then(|_| state.rest.models_cache.clone())
        .unwrap_or_default();
    // OAuth connections have no native /models list, so a model the public catalogue
    // does not know would fall back to a 128k window and a 128k output wish. A Koma
    // account's catalogue carries each model's real context length; use it. Koma
    // only: every other OAuth provider keeps its current behaviour.
    let native_models = if native_models.is_empty() {
        main.as_ref()
            .filter(|m| {
                crate::app::runtime::commands::effort::route_provider(&state.rest.config, m)
                    == Some(crate::model::app_config::OAuthProvider::KomaRun)
            })
            .map(|m| {
                crate::service::catalogue_overlay::oauth_catalogue_for(
                    &m.oauth_uuid,
                    crate::model::app_config::OAuthProvider::KomaRun,
                )
            })
            .unwrap_or(native_models)
    } else {
        native_models
    };
    // Image-attachment send context: the session dir (source of record for image
    // bytes), whether the resolved Main model can read images, and its id (named
    // in the strip-warning). Built BEFORE the spawn so the task holds no borrow of
    // `state`. Capability: use the tri-state `model_image_capability` helper so
    // an unknown/missing/stale catalogue never wrongly strips images (fail-open).
    // Only trust `models_cache` when `models_cache_endpoint` matches this model's
    // endpoint — otherwise assume capable (mirrors the submit-time guard).
    let image_ctx: Option<crate::dto::openrouter::ImageWireCtx> = match (
        state.rest.sessions[sess_idx].session.as_ref(),
        main.as_ref(),
    ) {
        (Some(sess), Some(m)) => {
            // Codex Responses + Anthropic Claude models are image-capable and have
            // no static OpenRouter catalogue to consult, so never strip on a lookup
            // that would necessarily miss; every other route uses the tri-state check.
            let takes = if m.api_type == crate::model::app_config::ApiType::Codex
                || m.api_type == crate::model::app_config::ApiType::AnthropicCompatible
            {
                true
            } else {
                match state.rest.models_cache.as_deref() {
                    Some(models)
                        if state.rest.models_cache_endpoint.as_deref()
                            == Some(m.endpoint.as_str()) =>
                    {
                        use crate::service::openrouter::ImageCapability;
                        matches!(
                            crate::service::openrouter::model_image_capability(models, &m.model_id),
                            ImageCapability::Supports | ImageCapability::Unknown
                        )
                    }
                    _ => true, // cold/wrong-endpoint catalogue → assume capable
                }
            };
            Some(crate::dto::openrouter::ImageWireCtx {
                session_dir: sess.path.clone(),
                model_takes_images: takes,
            })
        }
        _ => None,
    };
    let max_output_settings = reshape
        .as_ref()
        .map(|(_, settings, _, _)| settings.max_output_tokens)
        .unwrap_or(0);
    let context_limit = reshape
        .as_ref()
        .map(|(_, settings, _, _)| settings.context_window_limit)
        .unwrap_or(0);
    let context_alias = reshape
        .as_ref()
        .map(|(_, settings, _, _)| settings.context_model_alias.clone())
        .unwrap_or_default();
    state.rest.sessions[sess_idx].last_send_at = Some(Instant::now());

    // MCP tools for the MAIN agent. Snapshot the global manager's discovered tools
    // BEFORE the spawn (the task holds no borrow of `state`): the wire `ToolDef`s to
    // advertise, plus their namespaced names appended to the main allow-list so the
    // stream's advertise filter keeps the model's calls to them. With no MCP servers
    // (or none connected yet) both are empty and the request is byte-identical to the
    // pre-MCP path. Sub-agents get NO MCP tools (kept simple) — only the main agent.
    let mode = state.rest.sessions[sess_idx].agent_mode;
    let sdlc_phase = state.rest.sessions[sess_idx].sdlc_phase.as_deref();
    let (mut mcp_tools, mut advertise): (Vec<crate::dto::openrouter::ToolDef>, Vec<String>) =
        match state.rest.mcp_manager.as_ref() {
            Some(mgr) => {
                let (defs, mcp_names) = mgr.advertise_cached();
                let mut names = crate::tool::main_tool_names();
                names.extend(mcp_names);
                (defs, names)
            }
            None => (Vec::new(), crate::tool::main_tool_names()),
        };
    // A parked seat (the window dropped mid-turn) still owns the desktop.
    // Keep the tools so the next hop can observe instead of ending the turn.
    // The same gate sends only the latest computer frame.
    let computer_frames = {
        let computer = &state.rest.sessions[sess_idx].computer;
        computer.status.enabled && (computer.owner.is_some() || computer.detached_at.is_some())
    };
    hide_inactive_runtime_tools(
        &mut advertise,
        computer_frames,
        state.rest.sessions[sess_idx].screen_browser.status.enabled,
    );
    // Mode-gated lifecycle tools. Use the pure helper so the matrix is
    // independently testable. Plan/SDLC assess fold the advertise list down
    // to the read-only / reasoning / delegation whitelist first.
    {
        let lifecycle = mode_advertised_lifecycle_tools(mode, sdlc_phase);
        // Lifecycle names are phase-scoped and must come only from the matrix,
        // even if an extension accidentally contributes one to the base list.
        advertise.retain(|name| !is_sdlc_lifecycle_tool(name));
        if mode == AgentMode::Plan {
            advertise.retain(|n| crate::tool::tool_allowed_in_plan(n));
        } else if mode == AgentMode::Sdlc && matches!(sdlc_phase, Some("assess")) {
            // Assess is fail-closed: no MCP advertise (runtime also denies mcp__).
            advertise.retain(|n| crate::tool::tool_allowed_in_sdlc_assess(n));
        }
        for tool_name in lifecycle {
            advertise.push(tool_name.to_string());
        }
    }
    apply_plan_policy(&mut advertise, state.rest.sessions[sess_idx].policy.plan);
    // Hard deny list last, so lifecycle tools and MCP names cannot slip back in.
    crate::tool::policy::retain_allowed(&mut advertise);
    // Provider schema generation requires unique function names. Preserve the
    // first definition while deduplicating the fully composed built-in + MCP +
    // lifecycle allow-list.
    let mut advertised_names = std::collections::HashSet::new();
    let selected = state.rest.sessions[sess_idx]
        .session
        .as_ref()
        .map(|s| s.settings.active_extensions.as_slice())
        .unwrap_or_default();
    advertise
        .retain(|name| crate::app::mcp::tool_active_in_session(name, &state.rest.config, selected));
    advertise.retain(|name| advertised_names.insert(name.clone()));
    // Definitions must obey the same mode filter as names. Otherwise an MCP
    // schema could remain callable even after its name left the advertise list.
    mcp_tools.retain(|def| advertised_names.contains(&def.function.name));

    let agent_steps = state.rest.sessions[sess_idx].agent_steps;
    // Interactive max_tokens settings (0=auto). Actual clamp runs AFTER reshape
    // inside the spawn on the wire history — pre-reshape body/4 under-counts
    // (system + tool schemas + code density) and still 400'd on vLLM with 8k.
    let kind = main
        .as_ref()
        .map_or(super::super::shortsend::tokenizer::Kind::O200k, |m| {
            super::super::shortsend::tokenizer::Kind::for_model(&m.model_id)
        });
    let schemas =
        super::super::shortsend::budget::schema_tokens_kind(&advertise, &mcp_tools, kind);
    // Fold lane inputs, owned so the task borrows nothing from `state`.
    let fold_lane = state.rest.sessions[sess_idx].fold.clone();
    let approved_plan = state.rest.sessions[sess_idx].approved_plan.clone();
    let compactor = reshape.as_ref().and_then(|(_, settings, _, _)| {
        crate::app::resolve::resolve_background_role(
            &state.rest.config,
            settings,
            crate::model::app_config::ModelRole::Compactor,
        )
    });
    let (tx, rx) = mpsc::unbounded_channel();
    state.rest.sessions[sess_idx].active_rx = Some(rx);
    let Some(c) = client.as_ref().cloned() else {
        let _ = tx.send(crate::service::StreamEvent::Error(
            "no OpenRouter client available; configure a model in /settings".into(),
        ));
        return;
    };
    let jh = handle.spawn(async move {
        let Some(ref model) = main else {
            return;
        };
        let limits = crate::service::context_limits::discover(
            &model.model_id,
            &model.endpoint,
            &context_alias,
            crate::service::context_limits::configured_window(model.context_window, context_limit),
            &native_models,
        )
        .await;
        if let Some((session_dir, _, _, _)) = &reshape {
            // Diagnostic metadata contains model names/limits, never credentials.
            if let Ok(bytes) = serde_json::to_vec_pretty(&limits) {
                let _ = std::fs::write(session_dir.join("drss-context.json"), bytes);
            }
        }
        // Reserve the first-hop nudge before shaping; append only afterward so
        // original user text can still be matched to its exact archive record.
        let shape_schemas = schemas
            + if agent_steps == 0 {
                super::super::shortsend::budget::text_tokens_kind(TOOL_NUDGE, kind)
            } else {
                0
            };
        // "ClaudeAI (Plan)": no DRSS shaping (the child holds the whole history;
        // koma owns compaction) and no first-hop tool nudge (it would change the
        // user message the child already received). ContextPrepared still goes
        // out so the context % has a window until the child reports usage.
        if let Some(plan) = plan_ctx {
            let prompt_est =
                super::super::shortsend::budget::prompt_tokens_kind(&history, schemas, kind);
            let _ = tx.send(crate::service::StreamEvent::ContextPrepared {
                prompt_tokens: prompt_est,
                effective_window: limits.effective_window,
                drss_active: false,
            });
            if let Err(error) = c
                .stream_complete_plan(
                    model.conn(),
                    plan,
                    &model.model_id,
                    &model.effort,
                    history,
                    &advertise,
                    &mcp_tools,
                    image_ctx,
                    tx.clone(),
                )
                .await
            {
                let _ = tx.send(crate::service::StreamEvent::Error(format!(
                    "Model request failed: {error:#}"
                )));
            }
            return;
        }
        let (mut history, drss_active) = match reshape {
            Some((session_dir, settings, user_intent, goal_wire)) => {
                use super::super::shortsend::{self, Readiness, Trim};
                let mut trim = Trim::Fit;
                if settings.short_send_enabled {
                    let writer = shortsend::Writer {
                        client: c.clone(),
                        main: model.clone(),
                        main_window: limits.effective_window,
                        compactor,
                        native_models,
                        kind,
                    };
                    let outgoing = shortsend::Outgoing {
                        history: &history,
                        session_dir: &session_dir,
                        reserve: limits.reserved_output(settings.max_output_tokens),
                        schemas: shape_schemas,
                        computer_frames,
                    };
                    let waiting = tx.clone();
                    let ready = shortsend::prepare(&fold_lane, writer, outgoing, move || {
                        let _ = waiting.send(crate::service::StreamEvent::Folding);
                    })
                    .await;
                    match ready {
                        Readiness::Ready => {}
                        Readiness::Failed(reason) => {
                            trim = Trim::Fallback;
                            let _ = tx.send(crate::service::StreamEvent::FoldFailed(reason));
                        }
                        Readiness::Blocked(reason) => {
                            let _ = tx.send(crate::service::StreamEvent::Error(format!(
                                "Model request failed: {reason}"
                            )));
                            return;
                        }
                    }
                }
                let shaped = shortsend::shape_live(
                    history,
                    &session_dir,
                    &settings,
                    &user_intent,
                    &goal_wire,
                    &limits,
                    shortsend::LiveSend {
                        schemas: shape_schemas,
                        computer_frames,
                        trim,
                        plan: approved_plan,
                        kind,
                    },
                );
                match shaped {
                    Ok(shaped) => (shaped.history, shaped.drss_active),
                    Err(error) => {
                        let _ = tx.send(crate::service::StreamEvent::Error(error.to_string()));
                        return;
                    }
                }
            }
            None => {
                if computer_frames {
                    super::super::shortsend::retain_latest_computer_frame(&mut history);
                }
                (history, false)
            }
        };
        if history.first() != Some(&expected_system) {
            let _ = tx.send(crate::service::StreamEvent::Error(
                "Outgoing context lost its system/mode contract; request stopped.".into(),
            ));
            return;
        }
        if agent_steps == 0 {
            if let Some(msg) = history.iter_mut().rev().find(|m| m.role == Role::User) {
                msg.content.push_str(TOOL_NUDGE);
            }
        }
        let prompt_est =
            super::super::shortsend::budget::prompt_tokens_kind(&history, schemas, kind);
        let max_tokens = match limits.output_tokens(max_output_settings, prompt_est) {
            Ok(tokens) => tokens,
            Err(error) => {
                let _ = tx.send(crate::service::StreamEvent::Error(error.to_string()));
                return;
            }
        };
        // Send on the resolved MAIN route: its connection (endpoint + key), model
        // id, upstream-route slug, and effort. The owned `Resolved` was moved into
        // this task; borrow it for the call. A `None` (no session) can't reach here
        // — the client only exists when Main resolves — but guard defensively.
        if let Some(m) = main {
            // Call-boundary gate (FAIL LOUD): never POST if the resolved Main
            // route is not routable (`ApiType::is_routable`). Surface a clear
            // error on the stream channel and DON'T dispatch; the drain folds it
            // into the status line + toast exactly like any stream failure.
            if !m.is_routable() {
                let _ = tx.send(crate::service::StreamEvent::Error(format!(
                    "provider wire type {:?} is not routable",
                    m.api_type
                )));
            } else {
                let _ = tx.send(crate::service::StreamEvent::ContextPrepared {
                    prompt_tokens: prompt_est,
                    effective_window: limits.effective_window,
                    drss_active,
                });
                if let Err(error) = c
                    .stream_complete(
                        m.conn(),
                        &m.model_id,
                        m.provider(),
                        &m.effort,
                        history,
                        &advertise,
                        &mcp_tools,
                        image_ctx,
                        max_tokens,
                        tx.clone(),
                    )
                    .await
                {
                    let _ = tx.send(crate::service::StreamEvent::Error(format!(
                        "Model request failed: {error:#}"
                    )));
                }
            }
        }
    });
    state.rest.sessions[sess_idx].current_task = Some(jh.abort_handle());
}

/// Build the "ClaudeAI (Plan)" request context for this session's turn.
///
/// - `chain`: the conversation's cached per-message hashes, used only when it
///   lines up with the outgoing history (same non-system count and roles);
///   otherwise empty, and the transport hashes the history itself.
/// - `mode_note`: the runtime mode block `mode_contract::append` added (sent on
///   change); `volatile`: the System tail after the cache mark, without it.
/// - `interrupted`: the previous turn was interrupted, so the interrupted
///   assistant/tool range may have vanished from history (review #2).
fn plan_ctx(
    rt: &mut crate::app::state::SessionRuntime,
    history: &[ChatMessage],
    pre_mode_len: Option<usize>,
) -> Option<crate::service::claude_sub::PlanCtx> {
    let interrupted = rt.agent_steps == 0
        && rt
            .last_turn
            .as_ref()
            .is_some_and(|t| t.state == crate::ipc::proto::turn::TurnState::Interrupted);
    let sess = rt.session.as_mut()?;
    let chain = sess.conversation.plan_chain();
    let body: Vec<&ChatMessage> = history.iter().filter(|m| m.role != Role::System).collect();
    let chain = if chain.len() == body.len() {
        chain
    } else {
        Vec::new()
    };
    let (mode_note, volatile) = match (history.first(), pre_mode_len) {
        (Some(sys), Some(at)) if sys.role == Role::System && at <= sys.content.len() => {
            let before = &sys.content[..at];
            let volatile = before
                .split_once(crate::dto::chat::CACHE_SPLIT_MARK)
                .map(|(_, tail)| tail.trim().to_string())
                .unwrap_or_default();
            (sys.content[at..].trim().to_string(), volatile)
        }
        _ => (String::new(), String::new()),
    };
    Some(crate::service::claude_sub::PlanCtx {
        scope: crate::service::claude_sub::session_scope(&sess.id),
        chain,
        mode_note,
        volatile,
        cwd: Some(sess.workdir()),
        session_dir: Some(sess.path.clone()),
        interrupted,
        context_key: 0,
    })
}

/// [`PlanCtx::context_key`](crate::service::claude_sub::PlanCtx::context_key) of
/// the sticky tail text; 0 when there is none.
fn plan_context_key(sticky: &str) -> u64 {
    if sticky.trim().is_empty() {
        return 0;
    }
    let mut h = crate::service::claude_sub::session::Fnv::default();
    h.field(sticky);
    h.finish().max(1)
}

/// Filter published context by this session's activation before appending it.
fn append_session_ext_context(
    dst: &mut String,
    rest: &crate::app::state::AppStateRest,
    idx: usize,
) {
    let selected = rest.sessions[idx]
        .session
        .as_ref()
        .map(|s| s.settings.active_extensions.as_slice())
        .unwrap_or_default();
    let active = rest
        .ext_context
        .iter()
        .filter(|(id, _)| {
            rest.config
                .installed_extensions
                .iter()
                .any(|e| &e.id == *id && e.active_in(selected))
        })
        .map(|(id, text)| (id.clone(), text.clone()))
        .collect();
    append_ext_context(dst, &active);
}

/// Append each active extension's published context blob (`context.set`) to the volatile
/// System tail. Iterated in `BTreeMap` KEY ORDER (deterministic) so the resulting
/// tail is byte-STABLE across turns; a blank/whitespace blob is skipped. MUST be
/// called AFTER the `CACHE_SPLIT_MARK` so these ride the UNCACHED tail — an
/// extension updating its context never busts the provider-cached head. An empty
/// map appends nothing (byte-identical to before this feature). Pure + free of any
/// `state` borrow so the volatile-tail assembly stays testable.
fn append_ext_context(dst: &mut String, ctx: &std::collections::BTreeMap<String, String>) {
    for (ext_id, text) in ctx {
        if text.trim().is_empty() {
            continue;
        }
        dst.push_str("\n\n# Extension context: ");
        dst.push_str(ext_id);
        dst.push('\n');
        dst.push_str(text);
    }
}

/// Append each active skill's body to the volatile system tail. Iterated in
/// `BTreeMap` KEY ORDER (deterministic). Empty map = no-op.
fn append_active_skills(
    dst: &mut String,
    skills: &std::collections::BTreeMap<String, crate::app::state::ActiveSkill>,
) {
    for (name, skill) in skills {
        if skill.body.trim().is_empty() {
            continue;
        }
        dst.push_str("\n\n# Skill: ");
        dst.push_str(name);
        dst.push('\n');
        dst.push_str(&skill.body);
    }
}

#[cfg(test)]
#[path = "run_ext_context_tests.rs"]
mod ext_context_tests;

#[cfg(test)]
#[path = "run_skill_tail_tests.rs"]
mod skill_tail_tests;

// ── Mode-advertised lifecycle tool matrix tests ─────────────────────────────

#[cfg(test)]
#[path = "run_lifecycle_tool_matrix_tests.rs"]
mod lifecycle_tool_matrix_tests;

#[cfg(test)]
mod hide_runtime_tools_tests {
    use super::hide_inactive_runtime_tools;

    #[test]
    fn disabled_browser_drops_screen_browser_tools() {
        let mut names = vec![
            "read".into(),
            "computer_observe".into(),
            "screen_browser_observe".into(),
            "screen_browser_act".into(),
        ];
        hide_inactive_runtime_tools(&mut names, false, false);
        assert_eq!(names, vec!["read".to_string()]);
        names.push("screen_browser_read".into());
        hide_inactive_runtime_tools(&mut names, false, true);
        assert!(names.iter().any(|n| n.starts_with("screen_browser_")));
        assert!(names.iter().all(|n| !n.starts_with("computer_")));
    }
}

#[cfg(test)]
mod unattended_policy_tests {
    #[test]
    fn unattended_forbid_omits_only_plan_enter() {
        use crate::ipc::proto::turn::PlanPolicy;
        let mut names = vec!["read".into(), "plan_enter".into(), "mission_ready".into()];
        super::apply_plan_policy(&mut names, PlanPolicy::Allow);
        assert_eq!(names.len(), 3);
        super::apply_plan_policy(&mut names, PlanPolicy::Forbid);
        assert_eq!(names, vec!["read", "mission_ready"]);
    }
}
