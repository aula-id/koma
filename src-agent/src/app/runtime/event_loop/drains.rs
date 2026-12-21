//! Private drain helpers for the central event loop.
//!
//! Functions here are called only from [`super::run_loop`]; they are `pub(super)`
//! so they cross the module boundary without leaking into the crate public API.

use std::io::{stdout, Write};
use std::sync::Arc;

use anyhow::Result;

use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};

use crate::app::state::AppState;
use crate::dto::chat::Role;
use crate::service::openrouter::OpenRouterClient;

use super::Term;

/// Leave the alternate screen, then print the full
/// conversation as plain text so the user can select/copy with the terminal's
/// native selection. Raw mode stays on (we read a single key to return), so
/// lines are terminated with `\r\n`.
pub(super) fn enter_select(rest: &crate::app::state::AppStateRest) -> Result<()> {
    // Disable mouse capture so native terminal selection works during the
    // plain-text dump (crossterm intercepts all mouse events otherwise).
    use ratatui::crossterm::event::DisableMouseCapture;
    let _ = execute!(stdout(), DisableMouseCapture);
    execute!(stdout(), LeaveAlternateScreen)?;
    let mut out = stdout();
    if let Some(sess) = rest.fg().session.as_ref() {
        for m in sess.conversation.messages() {
            let label = match m.role {
                Role::System | Role::Tool => continue,
                Role::User => "you",
                Role::Assistant => "ai",
            };
            write!(out, "\r\n{label}:\r\n")?;
            for line in m.content.split('\n') {
                write!(out, "{line}\r\n")?;
            }
        }
    }
    write!(
        out,
        "\r\n-- copy with your mouse, then press any key to return --\r\n"
    )?;
    out.flush()?;
    Ok(())
}

/// Re-enter the alternate screen and force a full repaint.
pub(super) fn exit_select(
    terminal: &mut Term,
    mouse_capture: crate::model::settings::MouseCapture,
) -> Result<()> {
    execute!(stdout(), EnterAlternateScreen)?;
    // Re-apply the session's mouse capture setting after returning from the
    // plain-text /select screen — don't unconditionally enable.
    crate::app::runtime::actions::apply_mouse_capture(mouse_capture);
    terminal.clear()?;
    Ok(())
}

/// Clear a failed request without writing or changing the active conversation.
pub(super) fn fail_compaction(state: &mut AppState, idx: usize, reason: String) {
    if let Some(rt) = state.rest.sessions.get_mut(idx) {
        rt.waiting = false;
        rt.complete_turn(crate::ipc::proto::turn::TurnState::Failed, Some(reason.clone()));
        rt.compact_anim_start = None;
        rt.compact_apply_at = None;
        rt.compact_pending = None;
        rt.active_rx = None;
        if let Some(task) = rt.current_task.take() {
            task.abort();
        }
        rt.pending_plan_seed = false;
        rt.pending_plan_seed_body = None;
        rt.pending_mission_seed = None;
        rt.status = format!("compaction failed: {reason}; context preserved");
    }
}

/// Apply a finished compaction to session `idx` and finalize its UI.
///
/// This is the single apply path shared by both the immediate case (the model
/// already took >= the minimum animation time) and the deferred case (a fast
/// compaction held back by [`super::MIN_COMPACT_ANIM`]). It:
/// - rebuilds the conversation (`apply_compaction` + `rebuild_system`) and saves,
/// - refreshes the project-awareness summary (best-effort, gated by the setting),
/// - invalidates the transcript cache so the same-length REPLACE doesn't leave a
///   stale prefix (the summary is the new first block),
/// - scrolls that session to the TOP so the user sees the fresh summary,
/// - surfaces the summary text as a neutral (info) toast under the finish, and
/// - clears that session's waiting/animation state.
///
/// `idx` is the session whose `/compact` just finished (C4) — NOT the transient
/// foreground cursor. Both call sites know it: the immediate path
/// (`StreamEvent::Compacted`) is per-session and the deferred path iterates
/// sessions whose own `compact_apply_at` is due. Operating by index keeps two
/// clients compacting different sessions from cross-corrupting each other.
pub(super) fn apply_compaction_result(
    state: &mut AppState,
    idx: usize,
    client: &Option<Arc<OpenRouterClient>>,
    handle: &tokio::runtime::Handle,
    summary: String,
    kept_tail: Vec<crate::dto::chat::ChatMessage>,
) {
    let Some(summary) = crate::model::conversation::clean_compaction_summary(&summary) else {
        fail_compaction(state, idx, "empty summary".into());
        return;
    };
    if state
        .rest
        .sessions
        .get(idx)
        .is_none_or(|rt| rt.compact_anim_start.is_none())
    {
        return; // request cancelled or superseded; never apply a late result
    }

    // Consume the exact body captured by approval, not mutable plan.md or a
    // historical approval. Re-entering Plan or SDLC invalidates execution;
    // discard the one-shot arm in every case so a later compact cannot revive it.
    let plan_seed = state.rest.sessions.get_mut(idx).and_then(|rt| {
        let armed = std::mem::take(&mut rt.pending_plan_seed);
        let body = rt.pending_plan_seed_body.take();
        if armed
            && matches!(
                rt.agent_mode,
                crate::app::state::AgentMode::Auto
                    | crate::app::state::AgentMode::Normal
                    | crate::app::state::AgentMode::Yolo
            )
        {
            body.filter(|body| !body.trim().is_empty())
                .map(|body| format!("Approved plan (execute now):\n\n{}", body.trim()))
        } else {
            None
        }
    });
    // Mission-approval seed: full OPEN+SEALED capsule (force continuity).
    // Gated on SDLC mode AND a valid MissionSeedArm — stale seeds from a mode
    // transition out of SDLC, a different session, a different mission, or a
    // different generation must never inject a mission capsule.
    //
    // Pre-flight: snapshot the arm fields + session path into locals so we can
    // drop the immutable borrow before the `get_mut` clear.
    let mission_seed: Option<String> = {
        let preflight = state.rest.sessions.get(idx).and_then(|rt| {
            let arm = rt.pending_mission_seed.as_ref()?;
            if rt.agent_mode != crate::app::state::AgentMode::Sdlc {
                return None;
            }
            if arm.session_id != rt.id {
                return None;
            }
            if arm.generation != rt.sdlc_mission_generation {
                return None;
            }
            if !matches!(arm.phase.as_str(), "prepare" | "execute" | "integrate")
                || rt.sdlc_phase.as_deref() != Some(arm.phase.as_str())
            {
                return None;
            }
            let path = rt.session.as_ref().map(|s| s.path.clone())?;
            Some((
                arm.mission_id.clone(),
                arm.mission_hash.clone(),
                arm.phase.clone(),
                path,
            ))
        });
        // Clear the one-shot arm unconditionally (valid or stale).
        if let Some(rt) = state.rest.sessions.get_mut(idx) {
            rt.pending_mission_seed = None;
        }
        if let Some((arm_mission_id, arm_mission_hash, arm_phase, _sess_path)) = preflight {
            state
                .rest
                .sessions
                .get(idx)
                .and_then(|rt| rt.session.as_ref())
                .and_then(|s| {
                    let mission = crate::model::sdlc::Mission::load(&s.path)?;
                    if mission.id != arm_mission_id
                        || mission.hash != arm_mission_hash
                        || mission.phase != arm_phase
                    {
                        return None;
                    }
                    let valid_for_phase = match arm_phase.as_str() {
                        "prepare" => mission.validate_prepare_ready(),
                        "execute" | "integrate" => mission.validate_active(),
                        _ => return None,
                    };
                    if valid_for_phase.is_err() {
                        return None;
                    }
                    let (open, sealed, all, sealed_commit_shas) =
                        crate::model::msglog::open(&s.path)
                            .ok()
                            .map(|conn| {
                                if crate::model::sdlc::graph::ensure_tables(&conn).is_err() {
                                    return (
                                        Vec::new(),
                                        Vec::new(),
                                        Vec::new(),
                                        std::collections::HashMap::new(),
                                    );
                                }
                                let open =
                                    crate::model::sdlc::graph::list_open(&conn).unwrap_or_default();
                                let sealed = crate::model::sdlc::graph::list_sealed(&conn)
                                    .unwrap_or_default();
                                let all =
                                    crate::model::sdlc::graph::list_all(&conn).unwrap_or_default();
                                let sealed_ids: Vec<String> =
                                    sealed.iter().map(|n| n.id.clone()).collect();
                                let sealed_commit_shas =
                                    crate::model::sdlc::graph::latest_verified_commit_shas(
                                        &conn,
                                        &sealed_ids,
                                    )
                                    .unwrap_or_default();
                                (open, sealed, all, sealed_commit_shas)
                            })
                            .unwrap_or_default();
                    Some(format!(
                        "Approved mission (execute now):\n\n{}",
                        crate::model::sdlc::mission::build_seed_capsule_with_all(
                            &mission,
                            &open,
                            &sealed,
                            &all,
                            &sealed_commit_shas
                        )
                    ))
                })
        } else {
            None
        }
    };
    let seeded = plan_seed.is_some() || mission_seed.is_some();

    // A fold still running was planned against the conversation being replaced.
    if let Some(rt) = state.rest.sessions.get(idx) {
        rt.fold.cancel();
    }
    if let Some(sess) = state
        .rest
        .sessions
        .get_mut(idx)
        .and_then(|rt| rt.session.as_mut())
    {
        // No session-wide images/pastes inventory footer. Disk files may outlive
        // context, but dumping every `images/NN-*` confuses the model (and many
        // are orphans). Attachments stay message-bound; re-discover via
        // message_find → message_load → load_image / read when curious.
        // Clone: `summary` is still needed below for the compact toast.
        let previous = sess.conversation.messages().to_vec();
        sess.conversation
            .apply_compaction(summary.clone(), kept_tail);
        // Append the approved plan/mission AFTER the summary.
        if let Some(seed) = plan_seed {
            sess.conversation.push_user(seed);
        }
        if let Some(seed) = mission_seed {
            sess.conversation.push_user(seed);
        }
        sess.rebuild_system();
        if let Err(error) = sess.save() {
            sess.conversation = crate::model::conversation::Conversation::from_messages(previous);
            fail_compaction(state, idx, format!("save failed: {error}"));
            return;
        }
        // Nothing left in the rewritten chat is covered by a fold or trim.
        let _ = crate::model::msglog::drss::drop_fold(&sess.path);
    }
    // Refresh the project-awareness summary post-compaction: the project is often
    // better understood after a compact, and this also satisfies the "applies on
    // compaction" requirement. Best-effort; gated by `awareness_enabled` inside
    // `summarize`. Clone the inputs out first (including `config` for the role
    // resolution) so the spawn doesn't hold a borrow of `state.rest`. Runs OFF the
    // event-loop thread (`spawn_awareness_recompute`) rather than `block_on`; the
    // result lands asynchronously via the `awareness_rx` drain in `service_global`.
    let aware_inputs = match (
        client.as_ref(),
        state
            .rest
            .sessions
            .get(idx)
            .and_then(|rt| rt.session.as_ref()),
    ) {
        (Some(c), Some(sess)) if sess.settings.awareness_enabled => Some((
            Arc::clone(c),
            state.rest.config.clone(),
            sess.settings.clone(),
            state.rest.sessions[idx].effective_cwd(),
        )),
        _ => None,
    };
    if let Some((c, config, settings, workdir)) = aware_inputs {
        // Resolve the Awareness role (endpoint + key + model + upstream-route slug)
        // for the summary call; Awareness always resolves, but guard defensively.
        // Also resolve the Main route as a fallback: when the Awareness model call
        // itself fails (e.g. bad/typo'd model name) we retry once on the trusted
        // Main route before giving up.
        let r = crate::app::resolve::resolve_role_dispatch(
            &config,
            &settings,
            crate::model::app_config::ModelRole::Awareness,
        );
        {
            let main_route = crate::app::resolve::resolve_role_dispatch(
                &config,
                &settings,
                crate::model::app_config::ModelRole::Main,
            );
            if let Some(session_id) = state.rest.sessions.get(idx).map(|rt| rt.id.clone()) {
                crate::app::runtime::spawn_awareness_recompute(
                    state, handle, session_id, c, settings, workdir, r, main_route,
                );
            }
        }
    }

    // The transcript cache only rebuilds on a length SHRINK; compaction can be a
    // same-length REPLACE, which would leave a stale prefix. Force a full rebuild
    // so the new summary (first Assistant block) + kept tail render correctly. The
    // cache is a single GLOBAL view scratch keyed to whatever session is rendered;
    // clearing it just forces the next paint to rebuild, harmless for any other
    // rendered session (it re-derives its own blocks).
    state.rest.transcript_cache.borrow_mut().blocks.clear();
    // Jump to the top of the COMPACTED session's transcript so the freshly-written
    // summary is what the user sees once the animation clears (instead of the kept
    // tail at the bottom). Transcript view state is per-session — target `idx`, not
    // the transient foreground.
    if let Some(rt) = state.rest.sessions.get_mut(idx) {
        rt.follow = false;
        rt.scroll = 0;
    }

    // Surface the generated summary "under the finish animation" as a neutral,
    // multi-line info toast (capped so a long summary stays contained). Toast is
    // per-session now (C6) and this applies per-session unbracketed, so raise it on
    // `sessions[idx]` — the session that compacted — not the stale foreground.
    state.rest.sessions[idx].set_toast_info(format!("compacted ✓\n{}", cap_summary(&summary, 400)));

    // Clear THIS session's waiting + animation/deferral bookkeeping (per-session, C4):
    // the animation is done, so stop the per-tick redraw + drop any deferral state for
    // exactly the session that finished — never the transient foreground.
    if let Some(rt) = state.rest.sessions.get_mut(idx) {
        rt.waiting = false;
        rt.compact_anim_start = None;
        rt.compact_apply_at = None;
        rt.compact_pending = None;
        // Per-session status (C6): "ready" belongs on the compacted session's slot.
        rt.status = "ready".into();
    }

    // Plan-approval auto-continue: when this compaction was plan-seeded, the
    // approved plan is now the last user turn, so kick a fresh stream immediately
    // (mirroring the bg-bash / detached-sub-agent nudge auto-wake) rather than
    // leaving it pending for a manual Enter. `apply_compaction_result` just set
    // `waiting = false` above, so this cleanly re-enters the streaming state.
    if seeded && client.is_some() && state.rest.sessions[idx].session.is_some() {
        let Some(sess) = state.rest.sessions[idx].session.as_mut() else {
            return;
        };
        let history = sess.conversation.history();
        // Per-turn reset + start stream, mirroring handle_submit's kickoff. The
        // session is idle here (waiting was just cleared), so these are clean-state.
        {
            let rt = &mut state.rest.sessions[idx];
            rt.begin_stream();
            rt.waiting = true;
            rt.agent_steps = 0;
            rt.pending_tool_calls.clear();
            rt.awaiting_approval = false;
            rt.tool_idx = 0;
            rt.tool_results.clear();
            rt.pending_tool_tasks.clear();
            rt.awaiting_tool_tasks = false;
            rt.awaiting_classify = false;
            rt.pending_classify_verdict = None;
        }
        state.rest.reset_scroll_at(idx);
        state.rest.sessions[idx].status = "thinking".into();
        crate::app::runtime::stream::start_stream_task(history, state, idx, client, handle);
    }
}

/// Trim and cap a summary for toast display: collapse leading/trailing
/// whitespace, then keep at most `max` characters, appending an ellipsis when cut.
pub(super) fn cap_summary(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
#[path = "drains_mission_seed_tests.rs"]
mod mission_seed_tests;
