use std::sync::Arc;

use crate::app::state::AppState;
use crate::service::{openrouter::OpenRouterClient, StreamEvent};

use super::super::super::stream::{advance_turn, finish_stream};
use super::super::drains::apply_compaction_result;
use super::super::MIN_COMPACT_ANIM;

/// Drain this session's `active_rx` stream (Token/Reasoning/Usage/ToolCalls/Done/Error/Retrying/Compacted).
/// Returns true if any event was processed.
pub(super) fn drain_stream(
    state: &mut AppState,
    idx: usize,
    client: &Option<Arc<OpenRouterClient>>,
    handle: &tokio::runtime::Handle,
) -> bool {
    let mut dirty = false;

    if let Some(mut rx) = state.rest.sessions[idx].active_rx.take() {
        let mut still_streaming = true;
        loop {
            let event = match rx.try_recv() {
                Ok(event) => event,
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    // A dropped/panicked producer is not an idle stream. Reuse
                    // the error path so the turn cannot wait forever silently.
                    StreamEvent::Error("Model stream closed without a completion event. The turn was interrupted; no pending input was replayed.".into())
                }
            };
            dirty = true;
            match event {
                StreamEvent::Token(t) => {
                    state.rest.sessions[idx].append_token(&t);
                    // Status is per-session (C6): set it on THIS session's slot. The
                    // projection reads `fg().status` per client, so a background session's
                    // stream only flashes "streaming" in the client(s) viewing it.
                    state.rest.sessions[idx].status = "streaming".into();
                }
                StreamEvent::Reasoning(t) => {
                    // Accumulate the model's thinking into the parallel buffer;
                    // `dirty` is already set so it animates in like content.
                    state.rest.sessions[idx].append_reasoning(&t);
                    state.rest.sessions[idx].status = "thinking".into();
                }
                StreamEvent::ReasoningDetails(d) => {
                    // Merge structured reasoning_details (by index) into this
                    // session's replay buffer; drained on the tool-call commit and
                    // echoed back on tool-continuation requests (OpenRouter only).
                    crate::dto::chat::merge_reasoning_details(
                        &mut state.rest.sessions[idx].stream_reasoning_details,
                        d,
                    );
                }
                StreamEvent::ContextPrepared {
                    prompt_tokens,
                    effective_window,
                    drss_active,
                } => {
                    let rt = &mut state.rest.sessions[idx];
                    if rt.status == "folding..." {
                        rt.status = "thinking".into();
                    }
                    let prepared = crate::service::context_limits::ContextUsage {
                        prompt_tokens,
                        effective_window,
                        estimated: true,
                        cached_tokens: None,
                        drss_active,
                    };
                    rt.pending_context_usage = Some(prepared);
                    match rt.context_usage.as_mut() {
                        // Keep the reported input/cache/window together while the
                        // new request runs. Only its DRSS activity changes now.
                        Some(shown) if !shown.estimated => shown.drss_active = drss_active,
                        // Restored counts are still reported data, even when
                        // their original window is unavailable. Keep them and
                        // show an unknown percentage until fresh usage arrives.
                        None if rt.tokens_in > 0 => {
                            rt.context_usage = Some(crate::service::context_limits::ContextUsage {
                                prompt_tokens: rt.tokens_in,
                                effective_window: 0,
                                estimated: false,
                                cached_tokens: Some(rt.tokens_cached),
                                drss_active,
                            });
                        }
                        _ => rt.context_usage = Some(prepared),
                    }
                }
                StreamEvent::Folding => {
                    state.rest.sessions[idx].status = "folding...".into();
                }
                StreamEvent::FoldFailed(reason) => {
                    state.rest.sessions[idx].set_toast(format!(
                        "context fold failed, older history trimmed: {reason}"
                    ));
                }
                StreamEvent::Usage {
                    prompt_tokens,
                    completion_tokens,
                    cached_tokens,
                    cost,
                } => {
                    // Stash for the assistant-commit step; do NOT break — usage
                    // arrives just before Done.
                    state.rest.sessions[idx].pending_usage =
                        Some((prompt_tokens, completion_tokens, cost));
                    // Cached-prompt-token count for THIS prompt (current context,
                    // like tokens_in — not cumulative). Set straight away on THIS
                    // session so its readout can show the cache hit even on a tool
                    // round-trip that commits no assistant text.
                    state.rest.sessions[idx].tokens_cached = cached_tokens;
                    if prompt_tokens > 0 {
                        let rt = &mut state.rest.sessions[idx];
                        if let Some(mut usage) = rt.pending_context_usage {
                            usage.prompt_tokens = prompt_tokens;
                            usage.cached_tokens = Some(cached_tokens);
                            usage.estimated = false;
                            rt.context_usage = Some(usage);
                        }
                    }
                    // Latch: once any response reports cache hits we know this
                    // provider supports prompt caching. Never reset.
                    if cached_tokens > 0 {
                        state.rest.sessions[idx].provider_caches = true;
                    }
                }
                StreamEvent::ToolCalls(calls) => {
                    // Stash the requested tool calls; do NOT break — Done follows
                    // and `advance_turn` consumes them there.
                    state.rest.sessions[idx].pending_tool_calls = calls;
                }
                StreamEvent::Done => {
                    // Drive the turn: commit the assistant message and either end
                    // the turn or run tools + continue (which spawns the next task
                    // into a fresh active_rx).
                    advance_turn(state, idx, client, handle);
                    still_streaming = false;
                    break;
                }
                StreamEvent::Error(e) => {
                    if state.rest.sessions[idx].compact_anim_start.is_some() {
                        super::super::drains::fail_compaction(state, idx, e);
                        still_streaming = false;
                        break;
                    }
                    // Surface the error and halt the whole turn (drop any
                    // half-stashed tool calls / step count / approval machine).
                    finish_stream(&mut state.rest, idx, Some(e));
                    state.rest.sessions[idx].agent_steps = 0;
                    state.rest.sessions[idx].main_stall_nudges = 0;
                    state.rest.sessions[idx].pending_tool_calls.clear();
                    state.rest.sessions[idx].awaiting_approval = false;
                    state.rest.sessions[idx].approval_reason = None;
                    state.rest.sessions[idx].tool_idx = 0;
                    state.rest.sessions[idx].tool_results.clear();
                    // Drop any TAC-classify park so a stream error can't leave the
                    // round parked on a verdict that will never resume.
                    state.rest.sessions[idx].awaiting_classify = false;
                    state.rest.sessions[idx].pending_classify_verdict = None;
                    // Clear THIS session's in-flight compaction animation so a failed
                    // compaction (e.g. null content decode error) doesn't leave the
                    // spinner stuck driving per-tick redraws indefinitely. Per-session (C4).
                    state.rest.sessions[idx].compact_anim_start = None;
                    state.rest.sessions[idx].compact_apply_at = None;
                    state.rest.sessions[idx].compact_pending = None;
                    // A stream error during a plan/mission-approval compaction flow (the
                    // post-approval turn OR the compactor call) aborts it: drop the
                    // one-shot seeds so they can't fire on a later `/compact`.
                    // No-op when no plan/mission flow is armed.
                    state.rest.sessions[idx].pending_plan_seed = false;
                    state.rest.sessions[idx].pending_plan_seed_body = None;
                    state.rest.sessions[idx].pending_mission_seed = None;
                    still_streaming = false;
                    break;
                }
                StreamEvent::Retrying {
                    attempt,
                    max,
                    delay_ms: _,
                } => {
                    // Transient upstream failure; the stream task is sleeping
                    // and will re-POST.  Update the status line but do NOT
                    // finish the stream or clear any tool/approval state.
                    state.rest.sessions[idx].status = format!("retrying {attempt}/{max}\u{2026}");
                    // still_streaming remains true — keep draining.
                }
                StreamEvent::Compacted { summary, kept_tail } => {
                    // The model is done; the task is finished either way.
                    state.rest.sessions[idx].current_task = None;
                    // Enforce a short cosmetic minimum so a fast compaction doesn't
                    // flash the animation. If we haven't shown the animation long
                    // enough yet, stash the result and defer the apply to a later
                    // tick (NON-blocking — never sleep).
                    // Per-session (C4): read/write THIS session's own animation clock,
                    // never the transient foreground — so a fast compaction on a
                    // background session defers + applies to ITS OWN slot.
                    let elapsed = state.rest.sessions[idx]
                        .compact_anim_start
                        .map(|t| t.elapsed())
                        .unwrap_or(MIN_COMPACT_ANIM);
                    if elapsed < MIN_COMPACT_ANIM {
                        if let Some(start) = state.rest.sessions[idx].compact_anim_start {
                            state.rest.sessions[idx].compact_apply_at =
                                Some(start + MIN_COMPACT_ANIM);
                            state.rest.sessions[idx].compact_pending = Some((summary, kept_tail));
                        } else {
                            apply_compaction_result(state, idx, client, handle, summary, kept_tail);
                        }
                    } else {
                        apply_compaction_result(state, idx, client, handle, summary, kept_tail);
                    }
                    still_streaming = false;
                    break;
                }
                // The advisory PC verdict is delivered on the dedicated
                // `harness_rx` channel (drained per-session below), and the
                // per-model provider endpoints on `endpoints_rx` (drained in
                // run_loop) — never on a streaming request's channel. So these arms
                // are unreachable here; ignore them to keep the match exhaustive
                // without affecting the stream.
                StreamEvent::HarnessVerdict { .. }
                | StreamEvent::EndpointsLoaded { .. }
                | StreamEvent::EndpointsError { .. } => {}
                // "ClaudeAI (Plan)" usage windows: the session's readout
                // ("5h N% · week M%"). Telemetry only; never affects the turn.
                StreamEvent::PlanLimits(limits) => {
                    state.rest.sessions[idx].plan_limits = Some(limits);
                }
            }
        }
        if still_streaming {
            state.rest.sessions[idx].active_rx = Some(rx);
        }
    }

    // 1.5. Drain THIS session's advisory prompt-classifier (PC) verdict channel.
    //      Fully independent of streaming: a BLOCK verdict never cancels the turn
    //      (it already proceeded) — it only raises an advisory toast. This is
    //      PER-SESSION so a background session's verdict is drained promptly
    //      instead of being stuck until the user swaps to it. The advisory toast is
    //      now per-session too (C6): raise it on `sessions[idx]` itself so the
    //      projection (`fg().toast`) surfaces it ONLY in the client(s) viewing this
    //      session — a verdict for a session no one is looking at lands on that
    //      session's slot and is shown when (if) a client foregrounds it, never
    //      hijacking another window. take() the receiver so the arm can mutate
    //      `state.rest`; put it back unless the PC task finished / delivered.
    if let Some(mut hrx) = state.rest.sessions[idx].harness_rx.take() {
        let mut keep = true;
        while let Ok(event) = hrx.try_recv() {
            if let StreamEvent::HarnessVerdict { allow, reason } = event {
                if !allow {
                    let reason = if reason.is_empty() {
                        "flagged".into()
                    } else {
                        reason
                    };
                    state.rest.sessions[idx].set_toast(format!("harness flagged: {reason}"));
                    dirty = true;
                }
                // One verdict per turn; stop listening on this channel.
                keep = false;
                break;
            }
        }
        if keep {
            state.rest.sessions[idx].harness_rx = Some(hrx);
        }
    }

    dirty
}

#[cfg(test)]
mod context_usage_tests {
    use super::*;
    use crate::app::{mode::Mode, state::SessionRuntime};

    #[test]
    fn disconnected_model_stream_ends_turn_without_executing_stashed_tools() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut state = AppState::new(Mode::Chat);
        state.rest.sessions.push(SessionRuntime::new());
        state.rest.sessions[0].waiting = true;
        state.rest.sessions[0].status = "other session".into();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let rt = &mut state.rest.sessions[1];
        rt.begin_stream();
        rt.waiting = true;
        rt.active_rx = Some(rx);
        assert!(!drain_stream(&mut state, 1, &None, runtime.handle()));
        assert!(
            state.rest.sessions[1].waiting,
            "an idle but open stream is healthy"
        );
        tx.send(StreamEvent::Token("Observing again.".into()))
            .unwrap();
        tx.send(StreamEvent::ToolCalls(vec![crate::dto::chat::ToolCall {
            id: "unfinished".into(),
            kind: "function".into(),
            function: crate::dto::chat::FunctionCall {
                name: "computer_act".into(),
                arguments: "{}".into(),
            },
        }]))
        .unwrap();
        drop(tx);
        assert!(drain_stream(&mut state, 1, &None, runtime.handle()));
        let rt = &state.rest.sessions[1];
        assert!(!rt.waiting);
        assert!(rt.active_rx.is_none());
        assert!(rt.status.contains("closed without a completion event"));
        assert!(rt.pending_tool_calls.is_empty());
        assert!(rt.computer.outbound.is_none());
        assert!(state.rest.sessions[0].waiting);
        assert_eq!(state.rest.sessions[0].status, "other session");
        assert!(
            !drain_stream(&mut state, 1, &None, runtime.handle()),
            "report only once"
        );
    }

    #[test]
    fn terminal_model_event_is_not_a_disconnection_error() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut state = AppState::new(Mode::Chat);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        state.rest.fg_mut().active_rx = Some(rx);
        state.rest.fg_mut().waiting = true;
        tx.send(StreamEvent::Done).unwrap();
        drop(tx);
        assert!(drain_stream(&mut state, 0, &None, runtime.handle()));
        assert!(!state.rest.fg().waiting);
        assert!(!state.rest.fg().status.contains("closed without"));
        assert!(state.rest.fg().active_rx.is_none());
    }

    #[test]
    fn request_context_is_session_local_and_provider_usage_replaces_estimate() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut state = AppState::new(Mode::Chat);
        state.rest.sessions.push(SessionRuntime::new());
        state.rest.sessions[1].tokens_out = 1_300_000;
        state.rest.sessions[1].cost = 232.9321;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        state.rest.sessions[1].active_rx = Some(rx);
        tx.send(StreamEvent::ContextPrepared {
            prompt_tokens: 180_000,
            effective_window: 300_000,
            drss_active: true,
        })
        .unwrap();
        assert!(drain_stream(&mut state, 1, &None, runtime.handle()));
        let estimate = state.rest.sessions[1].context_usage.unwrap();
        assert_eq!(estimate.prompt_tokens, 180_000);
        assert_eq!(estimate.effective_window, 300_000);
        assert!(estimate.estimated);
        assert!(estimate.drss_active);
        assert_eq!(state.rest.sessions[1].tokens_cached, 0);
        assert!(state.rest.sessions[0].context_usage.is_none());

        // A provider omitting prompt usage must not turn the estimate into 0%.
        tx.send(StreamEvent::Usage {
            prompt_tokens: 0,
            completion_tokens: 0,
            cached_tokens: 0,
            cost: 0.0,
        })
        .unwrap();
        drain_stream(&mut state, 1, &None, runtime.handle());
        assert_eq!(state.rest.sessions[1].context_usage, Some(estimate));

        // Even an empty/tool-only response can confirm the latest prompt.
        tx.send(StreamEvent::Usage {
            prompt_tokens: 164_600,
            completion_tokens: 25,
            cached_tokens: 161_700,
            cost: 0.01,
        })
        .unwrap();
        drain_stream(&mut state, 1, &None, runtime.handle());
        let reported = state.rest.sessions[1].context_usage.unwrap();
        assert_eq!(reported.prompt_tokens, 164_600);
        assert_eq!(reported.effective_window, 300_000);
        assert!(!reported.estimated);
        assert_eq!(reported.cached_tokens, Some(161_700));
        assert!(reported.drss_active);
        assert_eq!(state.rest.sessions[1].tokens_cached, 161_700);
        let snapshot = crate::ipc::snapshot::build_snapshot(&state);
        let shadow =
            crate::app::runtime::client_shadow::shadow_session_runtime(&snapshot.sessions[1]);
        assert_eq!(shadow.context_usage, Some(reported));
        assert_eq!(shadow.tokens_cached, 161_700);
        // Display telemetry never changes the billed/cumulative ledger counters.
        assert_eq!(state.rest.sessions[1].tokens_in, 0);
        assert_eq!(state.rest.sessions[1].tokens_out, 1_300_000);
        assert_eq!(state.rest.sessions[1].cost, 232.9321);

        // Regression: the next local estimate must not make 55%/164.6K jump
        // to ~75%/224.9K or erase [161.7K] between tool rounds.
        tx.send(StreamEvent::ContextPrepared {
            prompt_tokens: 224_900,
            effective_window: 300_000,
            drss_active: false,
        })
        .unwrap();
        drain_stream(&mut state, 1, &None, runtime.handle());
        let shown = state.rest.sessions[1].context_usage.unwrap();
        assert_eq!(shown.prompt_tokens, 164_600);
        assert_eq!(shown.cached_tokens, Some(161_700));
        assert_eq!(shown.effective_window, 300_000);
        assert!(!shown.estimated);
        assert!(!shown.drss_active);
        assert_eq!(state.rest.sessions[1].tokens_cached, 161_700);
        assert_eq!(
            state.rest.sessions[1]
                .pending_context_usage
                .unwrap()
                .prompt_tokens,
            224_900
        );

        // A missing/zero usage placeholder cannot overwrite the displayed pair.
        // Raw accounting still receives the provider's actual values.
        tx.send(StreamEvent::Usage {
            prompt_tokens: 0,
            completion_tokens: 25,
            cached_tokens: 0,
            cost: 0.0,
        })
        .unwrap();
        drain_stream(&mut state, 1, &None, runtime.handle());
        assert_eq!(state.rest.sessions[1].tokens_cached, 0);
        assert_eq!(state.rest.sessions[1].context_usage, Some(shown));
        let snapshot = crate::ipc::snapshot::build_snapshot(&state);
        let shadow =
            crate::app::runtime::client_shadow::shadow_session_runtime(&snapshot.sessions[1]);
        assert_eq!(shadow.context_usage.unwrap().cached_tokens, Some(161_700));

        // A model/window change keeps the old denominator until that request
        // reports usage, then replaces input/cache/window as a single sample.
        tx.send(StreamEvent::ContextPrepared {
            prompt_tokens: 16_000,
            effective_window: 128_000,
            drss_active: false,
        })
        .unwrap();
        drain_stream(&mut state, 1, &None, runtime.handle());
        assert_eq!(state.rest.sessions[1].context_usage, Some(shown));
        tx.send(StreamEvent::Usage {
            prompt_tokens: 12_800,
            completion_tokens: 25,
            cached_tokens: 0,
            cost: 0.01,
        })
        .unwrap();
        drain_stream(&mut state, 1, &None, runtime.handle());
        let next = state.rest.sessions[1].context_usage.unwrap();
        assert_eq!(next.prompt_tokens, 12_800);
        assert_eq!(next.effective_window, 128_000);
        assert_eq!(next.cached_tokens, Some(0));
        assert!(!next.estimated);
        assert!(!next.drss_active);
        assert!(state.rest.sessions[0].context_usage.is_none());
    }

    #[test]
    fn restored_reported_counts_do_not_get_replaced_by_a_new_estimate() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut state = AppState::new(Mode::Chat);
        state.rest.sessions[0].tokens_in = 164_600;
        state.rest.sessions[0].tokens_cached = 161_700;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        state.rest.sessions[0].active_rx = Some(rx);
        tx.send(StreamEvent::ContextPrepared {
            prompt_tokens: 224_900,
            effective_window: 300_000,
            drss_active: true,
        })
        .unwrap();
        drain_stream(&mut state, 0, &None, runtime.handle());
        let shown = state.rest.sessions[0].context_usage.unwrap();
        assert_eq!(shown.prompt_tokens, 164_600);
        assert_eq!(shown.cached_tokens, Some(161_700));
        assert_eq!(shown.effective_window, 0); // don't invent a historical limit
        assert!(!shown.estimated);
        assert!(shown.drss_active);
    }
}
