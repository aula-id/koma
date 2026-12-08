//! Session-lifecycle methods (sub-agent teardown, tombstone-close, turn-halt
//! interrupt, busy predicates, effective cwd), split out of
//! [`super::SessionRuntime`] for file size. Same `impl SessionRuntime` type as
//! `mod.rs`; every method here was already `pub fn`, so this is a pure lift —
//! no visibility bumps, no behaviour change.

use std::path::{Path, PathBuf};

use super::SessionRuntime;

/// Call ids of a sub-agent's parked call start with this, then the sub-agent id
/// and the model's own call id: `subagent-<id>:<call_id>`.
pub const SUBAGENT_CALL_PREFIX: &str = "subagent-";

/// A sub-agent's risky call waiting on the owner, as projected to clients.
pub struct SubagentGate {
    pub agent_id: usize,
    /// The call with its id rewritten to `subagent-<id>:<call_id>`.
    pub call: crate::dto::chat::ToolCall,
    pub reason: String,
}

impl SessionRuntime {
    /// Mint only for a fresh user turn, never for a tool round or synthetic wake.
    pub fn begin_turn(&mut self) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.active_turn = Some(crate::ipc::proto::turn::TurnRecord {
            id: id.clone(),
            state: crate::ipc::proto::turn::TurnState::Running,
            error: None,
        });
        id
    }

    /// Terminal transition, idempotent; synthetic work has no active record.
    ///
    /// Every turn-ending path goes through here (final answer, stream error,
    /// deny-all, step limit, an intercept that stops the turn, interrupt, close),
    /// so this is also where a "ClaudeAI (Plan)" child still parked on tool calls
    /// koma will never answer is released (review #15). A no-op for every other
    /// provider (no child for the scope).
    pub fn complete_turn(&mut self, state: crate::ipc::proto::turn::TurnState, error: Option<String>) {
        debug_assert!(state != crate::ipc::proto::turn::TurnState::Running);
        if let Some(mut turn) = self.active_turn.take() {
            turn.state = state;
            turn.error = error;
            self.last_turn = Some(turn);
            if let Some(scope) = self.plan_scope() {
                crate::service::claude_sub::end_turn(&scope);
            }
        }
    }

    /// The "ClaudeAI (Plan)" child registry scope of this session (`sess:<id>`).
    pub fn plan_scope(&self) -> Option<String> {
        self.session
            .as_ref()
            .map(|s| crate::service::claude_sub::session_scope(&s.id))
    }

    /// The next risky call a running sub-agent has parked on this session's
    /// approval prompt (`subagent_risky = parent`), lowest sub-agent id first.
    /// `None` while the session itself waits on an approval: its own call is
    /// answered first and the sub-agent keeps waiting.
    pub fn subagent_gate(&self) -> Option<SubagentGate> {
        if self.awaiting_approval {
            return None;
        }
        self.subagents
            .iter()
            .filter(|sa| matches!(sa.status, crate::app::subagent::SubAgentStatus::Running))
            .filter_map(|sa| sa.pending_approval.as_ref().map(|p| (sa, p)))
            .min_by_key(|(sa, _)| sa.id)
            .map(|(sa, pending)| {
                let args = crate::dto::chat::sanitize_tool_arguments(&pending.call.function.arguments);
                let shown: String = args.chars().take(200).collect();
                SubagentGate {
                    agent_id: sa.id,
                    call: crate::dto::chat::ToolCall {
                        id: format!("{SUBAGENT_CALL_PREFIX}{}:{}", sa.id, pending.call.id),
                        kind: pending.call.kind.clone(),
                        function: pending.call.function.clone(),
                    },
                    reason: format!(
                        "sub-agent #{} ({}) wants to run {}: {shown}",
                        sa.id, sa.agent_name, pending.call.function.name
                    ),
                }
            })
    }

    /// True while this session needs an answer from its owner: its own parked
    /// call, or a sub-agent's.
    pub fn approval_parked(&self) -> bool {
        self.awaiting_approval || self.subagent_gate().is_some()
    }

    /// `(awaiting, reason, calls, idx)` as shown to clients. A sub-agent's call
    /// is projected as the one pending call, with an id naming its sub-agent.
    pub fn approval_view(&self) -> (bool, Option<String>, Vec<crate::dto::chat::ToolCall>, usize) {
        match self.subagent_gate() {
            Some(gate) => (true, Some(gate.reason), vec![gate.call], 0),
            None => (
                self.awaiting_approval,
                self.approval_reason.clone(),
                self.pending_tool_calls.clone(),
                self.tool_idx,
            ),
        }
    }

    /// The call an `ApproveTool`/`DenyTool` answers right now.
    pub fn approval_call(&self) -> Option<crate::dto::chat::ToolCall> {
        match self.subagent_gate() {
            Some(gate) => Some(gate.call),
            None => self.pending_tool_calls.get(self.tool_idx).cloned(),
        }
    }

    /// Tool result a sub-agent gets when the owner's session rejects approvals.
    pub fn subagent_reject_result() -> String {
        serde_json::json!({
            "error": "approval_rejected", "executed": false,
            "reason": "session policy rejects human approval requests"
        })
        .to_string()
    }

    /// Answer the parked sub-agent call [`Self::subagent_gate`] shows. Approving
    /// lets that one call run; denying refuses only that call, and the sub-agent
    /// carries on. Returns false when no sub-agent call is parked.
    pub fn answer_subagent_approval(&mut self, approve: bool, denial: &str) -> bool {
        let Some(gate) = self.subagent_gate() else {
            return false;
        };
        let Some(sa) = self.subagents.iter_mut().find(|sa| sa.id == gate.agent_id) else {
            return false;
        };
        let Some(pending) = sa.pending_approval.take() else {
            return false;
        };
        let call_id = pending.call.id;
        let decision = if approve {
            crate::app::subagent::ApprovalDecision::Approve { call_id }
        } else {
            crate::app::subagent::ApprovalDecision::Deny {
                call_id,
                result: denial.to_string(),
            }
        };
        let _ = sa.approval_tx.send(decision);
        sa.transcript.push(if approve {
            "» approved by the parent".to_string()
        } else {
            "» denied by the parent".to_string()
        });
        true
    }

    /// Deny every sub-agent call parked on this session.
    pub fn deny_all_subagent_approvals(&mut self, denial: &str) {
        while self.answer_subagent_approval(false, denial) {}
    }

    /// Kill running sub-agents that belong to THIS session, drop model-delegated
    /// queued sub-agents, but PRESERVE user-initiated /task jobs
    /// (tool_call_id == None).
    ///
    /// `include_detached` controls whether detached background sub-agents
    /// (`sub.detached == true`) are killed along with blocking ones:
    ///
    /// - `false` (turn-halt / Esc / deny): SKIP detached agents — they are
    ///   background jobs the user explicitly asked to run independently, and they
    ///   must survive an Esc/interrupt just as bg-bash jobs do (bg-bash: `bash_jobs`
    ///   are never touched by `interrupt()`, only dropped with the session on
    ///   `close()`). Only blocking (non-detached) Running sub-agents are killed.
    ///   `pending_subagent_nudges` is left INTACT because that buffer is exclusively
    ///   fed by detached agents; clearing it would drop a completion notification
    ///   that arrived just before the interrupt.
    ///
    /// - `true` (session close / tombstone): kill ALL Running sub-agents including
    ///   detached ones — the session is going away entirely, nothing survives.
    ///   `pending_subagent_nudges` is cleared (the session can no longer fire them).
    ///
    /// - Running (non-detached) sub-agents: `abort.abort()` kills the tokio task;
    ///   status is flipped to `Killed` immediately so the `$` panel reflects it
    ///   without waiting for a terminal event that will never arrive.
    /// - Model-delegated queued sub-agents (tool_call_id == Some): dropped to
    ///   halt the interrupted turn's work (always, regardless of `include_detached`).
    /// - User-initiated /task entries (tool_call_id == None): retained so the
    ///   user's independent pending commands survive the turn halt.
    /// - `pending_subagent_calls` / `awaiting_subagents`: cleared here so the
    ///   caller does NOT need to do it separately (keeps the halt paths consistent).
    ///
    /// This method ONLY touches the session it is called on — it is always
    /// invoked via `state.rest.fg_mut()` (or a named session slot), so other
    /// sessions are not affected.
    pub fn abort_running_subagents(&mut self, include_detached: bool) {
        for sub in &mut self.subagents {
            if matches!(sub.status, crate::app::subagent::SubAgentStatus::Running) {
                // When NOT including detached agents, skip detached ones so they
                // keep running independently (mirrors bg-bash surviving Esc).
                if !include_detached && sub.detached {
                    continue;
                }
                sub.abort.abort();
                sub.status = crate::app::subagent::SubAgentStatus::Killed;
                // Suppress the detached-completion nudge for an agent killed here:
                // the user stopped this turn (or the session closed), so the session
                // must NOT auto-wake to announce "your background agent finished".
                // Latching `nudged` stops the next-tick terminal-fold in
                // `drain_subagents` from buffering a nudge for it.
                sub.nudged = true;
            }
        }
        self.pending_subagents.retain(|p| p.tool_call_id.is_none());
        self.pending_subagent_calls.clear();
        self.awaiting_subagents = false;
        // `pending_subagent_nudges` is exclusively fed by DETACHED agents. When
        // `include_detached == false` (turn-halt/Esc), preserved detached agents
        // may have already buffered a nudge that arrived just before the interrupt —
        // keep it so the session auto-wakes to announce completion when next idle.
        // When `include_detached == true` (session close), clear it: the session is
        // going away and can no longer fire the nudge.
        if include_detached {
            self.pending_subagent_nudges.clear();
        }
    }

    /// TOMBSTONE this session (daemon stage 10): tear down ALL of its in-flight work
    /// and latch [`closed`](Self::closed) so the per-session servicer skips it from
    /// now on, WITHOUT removing it from the sessions Vec (a `Vec::remove` would shift
    /// every later index and cross-wire index-routed async — see `ipc::proto`
    /// critique #2). After this returns the slot is inert: `is_working()` is false,
    /// no receiver is live, no lock is held.
    ///
    /// Steps (a superset of `abort_current` + `abort_running_subagents`, applied to
    /// THIS session rather than the foreground):
    /// - abort the in-flight stream task + drop its receiver (late events vanish),
    /// - drop the advisory prompt-classifier channel,
    /// - abort every running sub-agent + drop queued model delegations,
    /// - clear `waiting` and the parked-lane flags so nothing reads as busy,
    /// - RELEASE this session's on-disk `session.lock` (so a closed session frees its
    ///   lock immediately, not only at daemon teardown — another process may reopen
    ///   it); the path is unlinked here and dropped from `held_lock`.
    ///
    /// Idempotent: closing an already-closed session is a harmless no-op (everything
    /// is already torn down). Does NOT touch foreground — the caller repoints
    /// foreground off a tombstone (only it knows the session set).
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.complete_turn(crate::ipc::proto::turn::TurnState::Interrupted, None);
        // "ClaudeAI (Plan)": kill this session's claude child and forget its scope
        // (the on-disk cursor stays, so reopening the session resumes).
        if let Some(scope) = self.plan_scope() {
            crate::service::claude_sub::close(&scope);
        }
        // In-flight stream task: abort + drop the receiver so late events vanish.
        if let Some(h) = self.current_task.take() {
            h.abort();
        }
        self.active_rx = None;
        self.harness_rx = None;
        self.waiting = false;
        self.awaiting_approval = false;
        self.approval_reason = None;
        // Drop any detached-park timer (daemon stage 11) — a tombstone is never
        // awaiting, and the loop only inspects non-closed sessions, so this just
        // keeps the inert slot fully clean.
        self.park_started_at = None;
        self.awaiting_tool_tasks = false;
        // Drop any TAC-classify park too (a tombstone is never awaiting); a late
        // verdict to this inert slot is discarded because the servicer skips a
        // closed session's drain.
        self.awaiting_classify = false;
        self.pending_classify_verdict = None;
        self.classify_tx = None;
        self.classify_rx = None;
        // A `!` shell may be draining off-thread; clear the park flag so a late
        // delivery to this tombstone is discarded by the gated drain (the OS child
        // finishes on its own — we never block close() on it).
        self.awaiting_shell = false;
        // Sub-agents: kill running, drop model-delegated queued work, clear the
        // parked-delegation bookkeeping. (Unlike a turn-halt, a CLOSE also drops
        // user-initiated /task entries — the session is going away entirely.)
        // include_detached = true: session is gone, all background agents die with it.
        self.abort_running_subagents(true);
        self.pending_subagents.clear();
        // Release this session's on-disk lock right away (unlink + forget the path).
        if let Some(path) = self.held_lock.take() {
            crate::model::store::remove_lock(&path);
        }
        // Shut down the browser daemon for this session so the subprocess is
        // not leaked. Best-effort: a missing session dir or a missing daemon
        // is not an error.
        if let Some(sess) = self.session.as_ref() {
            crate::internet::browser_daemon::cleanup(&sess.path);
        }
        self.closed = true;
    }

    /// Stop this session's in-flight turn WITHOUT tombstoning it: abort the
    /// stream task + sub-agents, drop all parked agentic state, and commit any
    /// partial assistant buffer with an `[interrupted]` marker. Idempotent and
    /// safe on an idle session (nothing in flight → no-op commit). Used both by
    /// the foreground Esc-interrupt and by the session hub's Ctrl+X "stop".
    ///
    /// This is the per-session half of the old `handle_interrupt`: every step here
    /// operated on `fg_mut()` before, so it works on ANY session now. The partial
    /// buffer is committed to THIS session's own `session` (path/conversation/log),
    /// and only THIS session's counters are touched. The rest-GLOBAL compaction
    /// cleanup + status line stay with the caller (`actions::chat::handle_interrupt`).
    pub fn interrupt(&mut self) {
        // "ClaudeAI (Plan)": a turn in flight (streaming, or parked on a tool
        // round where no stream future is alive) kills the claude child; parked
        // tool calls fail and the next turn resumes with a "cancelled" note. An
        // idle session keeps its warm child.
        let in_flight = self.waiting
            || self.current_task.is_some()
            || self.active_turn.is_some()
            || self.awaiting_approval
            || self.awaiting_classify
            || self.awaiting_tool_tasks
            || !self.pending_tool_calls.is_empty();
        if in_flight {
            if let Some(scope) = self.plan_scope() {
                crate::service::claude_sub::interrupt(&scope);
            }
        }
        self.complete_turn(crate::ipc::proto::turn::TurnState::Interrupted, None);
        // Sharing stays on. The generation bump cancels the in-flight click
        // on the GUI worker; the square stop control is what turns sharing off.
        self.computer.halt_turn();
        // Abort the in-flight stream task + stop listening to it (the per-session
        // part of `abort_current`): abort the handle, drop the active receiver so
        // any late events from the aborted task vanish, and clear `waiting`.
        if let Some(h) = self.current_task.take() {
            h.abort();
        }
        self.active_rx = None;
        self.waiting = false;
        // Halt the agentic loop: drop any stashed tool calls, reset the step
        // counter, and clear the approval machine so a halt mid-approval doesn't
        // leave the turn wedged.
        self.pending_tool_calls.clear();
        self.agent_steps = 0;
        self.awaiting_approval = false;
        self.approval_reason = None;
        self.tool_idx = 0;
        self.tool_results.clear();
        // Kill every BLOCKING running sub-agent spawned by this turn and drop the
        // pending queue. `abort_running_subagents` also clears
        // `pending_subagent_calls` and `awaiting_subagents`, so the halt path is
        // complete. Detached (background) sub-agents are PRESERVED — they are the
        // user's independent background jobs and survive Esc exactly as true-BG
        // bash jobs do.
        // include_detached = false: Esc/turn-halt, preserve background agents.
        self.abort_running_subagents(false);
        // Kill still-blocking foreground bash jobs (tool_call_id Some) so Esc does
        // not leave orphan children. True BG / already-promoted jobs
        // (tool_call_id None) are left running. Suppress completion nudges for the
        // killed FG jobs so an abandoned turn does not auto-wake.
        {
            let mut killed_any = false;
            for job in &mut self.bash_jobs {
                if job.tool_call_id.is_some()
                    && matches!(
                        job.snapshot_status(),
                        crate::app::bgbash::BashJobStatus::Running
                    )
                {
                    job.tool_call_id = None;
                    job.suppress_completion_nudge = true;
                    job.clear_deadline();
                    crate::app::bgbash::kill_bash_job(job);
                    killed_any = true;
                }
            }
            if killed_any {
                // Persist so restored records aren't stuck "running".
                // Caller may also persist; best-effort here needs session path —
                // leave to next persist_bash_jobs from drain/done if any remain.
            }
        }
        // Abandon any round parked on a deferred tool task. The off-thread worker
        // keeps running but its result lands with no matching pending id, so the
        // next-turn machine reset discards it; it can't resume a turn that was
        // killed. The channel itself is left intact for reuse by later deferred
        // tools. We deliberately do NOT join the worker here.
        // (FG bash parks reuse pending_tool_tasks; those call ids are cleared here
        // after the kill loop above already took them off the jobs.)
        self.pending_tool_tasks.clear();
        self.awaiting_tool_tasks = false;
        // Abandon any round parked on the TAC classifier the same way: the
        // off-thread classify task keeps running but its verdict lands with no
        // matching parked id (pending_tool_calls is cleared above), so the drain
        // drops it. Channel ends are left intact for reuse (mirrors the tool-task
        // lane); a stale staged verdict is cleared so it can't be mis-consumed.
        self.awaiting_classify = false;
        self.pending_classify_verdict = None;
        self.classify_tx = None;
        self.classify_rx = None;
        // Take any captured usage unconditionally so a partial turn's usage can't
        // leak into the next response.
        let usage = self.pending_usage.take();
        // Likewise drain the reasoning buffer unconditionally so a half-streamed
        // thinking block can't bleed into the next turn; it's folded onto the
        // interrupted message (display-only).
        let reasoning = self.take_reasoning();
        self.stream_reasoning_details.clear();
        let buf = self.take_stream();
        if let Some(b) = buf {
            if !b.is_empty() {
                let mut committed = false;
                if let Some(sess) = self.session.as_mut() {
                    // Decode any echoed-back escaped reasoning tag BEFORE persisting,
                    // so both the msglog append and push_assistant store the REAL
                    // `<think>` (mirrors turn.rs's tool-call-turn decode; this path
                    // bypasses `final_answer` too).
                    let b = crate::dto::chat::unescape_reasoning_tags(&b).into_owned();
                    let content = format!("{b}  [interrupted]");
                    let _ = crate::model::msglog::append(
                        &sess.path,
                        crate::dto::chat::Role::Assistant,
                        &content,
                        reasoning.as_deref(),
                        usage,
                    );
                    sess.conversation.push_assistant(content, reasoning, false);
                    let _ = sess.save();
                    committed = true;
                }
                // Update THIS session's own counters once the `sess` borrow above
                // has ended (mirrors the foreground-interrupt accounting).
                if committed {
                    if let Some((pt, ct, cost)) = usage {
                        self.tokens_in = pt; // current context size, not a sum
                        self.tokens_out += ct;
                        self.cost += cost;
                    }
                }
            }
        }
    }

    /// True when this session has work in flight: a turn waiting / streaming, a
    /// paused approval, a parked deferred lane (tool tasks or sub-agent
    /// delegations), or any still-running sub-agent. Used by the session hub's
    /// cooking pane to flag busy sessions, by the foreground status line, and by
    /// the background-finish nudge.
    ///
    /// A CLOSED (tombstoned) session is NEVER working: `close()` already tore down
    /// every lane, but short-circuit here so a stray flag can't keep a tombstone
    /// reading as busy (the self-exit grace timer treats `!is_working()` as quiesced).
    pub fn is_working(&self) -> bool {
        if self.closed {
            return false;
        }
        self.waiting
            || self.streaming.is_some()
            || self.awaiting_approval
            || self.awaiting_tool_tasks
            || self.awaiting_classify
            || self.awaiting_shell
            || self.awaiting_subagents
            || self
                .subagents
                .iter()
                .any(|s| matches!(s.status, crate::app::subagent::SubAgentStatus::Running))
    }

    /// UI-activity twin of [`is_working`](Self::is_working): identical busy-flag set,
    /// except a DETACHED (backgrounded) sub-agent does NOT count. A detached agent
    /// runs off to the side while the main turn is idle, so the UI must read 'ready'.
    ///
    /// The split exists because `is_working` serves two masters that need different
    /// answers for detached agents:
    /// - LIVENESS (daemon quiescence / self-exit grace / hub-kill abort-vs-close /
    ///   quit warning / completion-nudge gating) — a detached agent MUST count, else
    ///   the daemon could self-exit and kill the running background agent. That is
    ///   `is_working`; leave those callers on it.
    /// - UI ACTIVITY (projected `working` → client `waiting` → comet shimmer + fast
    ///   redraw cadence, the session-hub ●/○ marker, the foreground status line) — a
    ///   detached agent must NOT count. Those callers read this.
    pub fn is_ui_busy(&self) -> bool {
        if self.closed {
            return false;
        }
        self.waiting
            || self.streaming.is_some()
            || self.awaiting_approval
            || self.awaiting_tool_tasks
            || self.awaiting_classify
            || self.awaiting_shell
            || self.awaiting_subagents
            || self.subagents.iter().any(|s| {
                matches!(s.status, crate::app::subagent::SubAgentStatus::Running) && !s.detached
            })
    }

    /// The main turn is still walking tool calls, a stream, or a computer
    /// operation. A closed window during this window is a reconnect, not a
    /// stop: sharing stays armed until the turn ends or the GUI comes back.
    pub fn agent_iterating(&self) -> bool {
        if self.closed {
            return false;
        }
        self.is_ui_busy()
            || self.current_task.is_some()
            || self.active_rx.is_some()
            || self.computer.status.busy
            || self.computer.pending.is_some()
            || self.agent_steps > 0
    }

    /// True once this session has been tombstoned via [`close()`](Self::close) —
    /// its slot stays in `sessions` (so no index shifts) but it is inert. Read by
    /// the session-hub cooking builder (a closed session must not reappear) and by
    /// the kill handler's foreground reassignment (never repoint onto a tombstone).
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// This session's EFFECTIVE working directory: the live `cd` override
    /// ([`active_cwd`](Self::active_cwd)) when set, else the session's configured
    /// workdir (`Session::workdir()` — the first `settings.workdir` entry), else
    /// the process cwd when there is no session at all.
    ///
    /// The single source of truth for "where this session is right now". Read by
    /// `build_tool_ctx` (→ `ToolCtx::workspace`, so `bash` + the dir cache follow
    /// `cd`), by the harness workspace check (so a `cd` outside every allowed root
    /// blocks the next MODEL tool turn), and by the IPC snapshot. The configured
    /// allow-list / `[N]` roots in `Session::workdirs()` are deliberately NOT
    /// affected — cd moves only the cwd.
    pub fn effective_cwd(&self) -> PathBuf {
        if let Some(cwd) = self.active_cwd.as_ref() {
            return cwd.clone();
        }
        self.session
            .as_ref()
            .map(|s| s.workdir())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    }

    /// Reset `active_cwd` back to `None` (fall back to the primary workdir) when
    /// it has fallen outside every allowed root — e.g. the user just removed it
    /// from `settings.workdir` on a save (TUI `/settings` or GUI
    /// `SetSessionPrefs`). Removing the active workspace must not leave
    /// [`effective_cwd`](Self::effective_cwd) outside the allow-set, or every
    /// subsequent tool spawn fails the harness containment guard
    /// (`workspace_allowed`) until a manual `/cd` — checked unconditionally,
    /// regardless of `classifier_enabled` (a stale cwd is wrong either way).
    ///
    /// No-op (returns `false`) when there is no active override, no session, or
    /// the override is still contained. Toasts on an actual reset so the user
    /// knows why their cwd moved out from under them.
    pub fn clamp_active_cwd(&mut self, launch_dir: &Path) -> bool {
        let Some(cwd) = self.active_cwd.clone() else {
            return false;
        };
        let Some(sess) = self.session.as_ref() else {
            return false;
        };
        if crate::app::harness::workspace_allowed(&sess.settings, &cwd, launch_dir) {
            return false;
        }
        self.active_cwd = None;
        self.set_toast("active workspace no longer allowed — reset to primary workdir".into());
        true
    }
}

#[cfg(test)]
mod turn_tests {
    use super::*;
    use crate::ipc::proto::turn::{SessionPolicy, TurnState};

    #[test]
    fn logical_turn_is_stable_across_stream_rounds_and_completes_once() {
        let mut rt = SessionRuntime::new();
        assert_eq!(rt.policy, SessionPolicy::default());
        rt.begin_stream();
        assert!(rt.active_turn.is_none(), "synthetic streams do not mint ids");
        let id = rt.begin_turn();
        assert!(uuid::Uuid::parse_str(&id).is_ok());
        rt.begin_stream();
        rt.take_stream();
        rt.begin_stream();
        assert_eq!(rt.active_turn.as_ref().unwrap().id, id);
        rt.complete_turn(TurnState::Finished, None);
        rt.complete_turn(TurnState::Failed, Some("late".into()));
        assert_eq!(rt.last_turn.as_ref().unwrap().state, TurnState::Finished);
        assert_eq!(rt.last_turn.as_ref().unwrap().id, id);
        assert_ne!(rt.begin_turn(), id);
        rt.interrupt();
        assert_eq!(rt.last_turn.as_ref().unwrap().state, TurnState::Interrupted);
    }

    #[test]
    fn closing_active_turn_is_terminal_and_idle_close_keeps_last() {
        let mut rt = SessionRuntime::new();
        let id = rt.begin_turn();
        rt.close();
        assert!(rt.active_turn.is_none());
        assert_eq!(rt.last_turn.as_ref().unwrap().id, id);
        assert_eq!(rt.last_turn.as_ref().unwrap().state, TurnState::Interrupted);
        rt.close();
        assert_eq!(rt.last_turn.as_ref().unwrap().id, id);
    }
}
