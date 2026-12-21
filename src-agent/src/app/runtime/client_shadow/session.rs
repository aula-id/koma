//! Session-level shadow reconstruction: `SessionRuntime`, `Session`, and `SubAgent`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::app::bgbash::{BashJob, BashJobShared};
use crate::app::mode::editor::TextEditorState;
use crate::app::mode::{
    CookingEntry, EffortPickerState, HistoryEntry, HubPane, KeyInputForm, LoadingState,
    PickerState, RewindEntry, RewindState, SessionHub, SessionKind, UsageMetric, UsageNavState,
    UsageRange, UsageView, WarmStatus,
};
use crate::app::state::{SessionRuntime, ToastKind};
use crate::app::subagent::{PendingSubagent, SubAgent, SubAgentStatus};
use crate::ipc::proto::{
    AgentEntry, AgentModelPickerSnapshot, AgentsSnapshot, BashJobSnapshot, EffortSnapshot,
    KeyInputSnapshot, LoadingSnapshot, ModelModalSnapshot, PathPickerSnapshot, PickerSnapshot,
    RewindSnapshot, SessionHubSnapshot, SessionSnapshot, SettingsSnapshot, SubAgentSnapshot,
    TextEditorSnapshot, ToolPickerSnapshot, WarmStatusWire,
};
use crate::model::conversation::Conversation;
use crate::model::session::Session;
use crate::model::settings::Settings;
use crate::model::store::SessionMeta;

/// Map a wire toast `kind` string ("error" / "info") to the local [`ToastKind`].
/// Anything unexpected degrades to `Info` (a neutral box, never a false error).
pub(crate) fn toast_kind(kind: &str) -> ToastKind {
    match kind {
        "error" => ToastKind::Error,
        _ => ToastKind::Info,
    }
}

/// Build a shadow [`SessionRuntime`] from one [`SessionSnapshot`].
///
/// Carries the stable id + the render-relevant fields (streaming buffers, token /
/// cost counters, approval flags, working/finished-unseen). The committed messages +
/// name + model are reconstructed into a minimal [`Session`] so the unmodified chat
/// transcript/header/input renderers consume it exactly as they do a live session.
/// Every NON-render field stays at `Default` — the client never advances a turn, so
/// the tool/sub-agent state machines and channels are never read.
///
/// Both the QUEUED [`PendingSubagent`]s and the RUNNING/finished `subagents` are
/// reconstructed from their plain-data projections, so the `$` panel rows AND the
/// full-screen sub-agent viewer (both rendered FROM Chat mode) draw off real shadow
/// data. A live [`crate::app::subagent::SubAgent`] needs a tokio `AbortHandle` +
/// receiver, which require a runtime in scope — `client_run` enters the runtime
/// context for the render loop so [`shadow_subagent`] can mint inert ones (the
/// client never drives a sub-agent; the handle/rx exist only to satisfy the type).
pub(crate) fn shadow_session_runtime(s: &SessionSnapshot) -> SessionRuntime {
    let mut rt = SessionRuntime::new();
    rt.id = s.id.clone();
    if let Some(turn) = &s.turn {
        if turn.state == crate::ipc::proto::TurnState::Running {
            rt.active_turn = Some(turn.clone());
        } else {
            rt.last_turn = Some(turn.clone());
        }
    }
    rt.model_routes = s.model_routes.clone();
    rt.session = Some(shadow_session(s));
    // Mirror the daemon's effective cwd onto the shadow as the live override, so
    // the reconstructed runtime's `effective_cwd()` matches (the shadow session's
    // own `settings.workdir` isn't projected, so this is the only cwd source).
    // Empty only when the daemon had no session; leave the default `None` then.
    if !s.cwd.is_empty() {
        rt.active_cwd = Some(std::path::PathBuf::from(&s.cwd));
    }
    rt.streaming = s.streaming.clone();
    rt.stream_reasoning = s.stream_reasoning.clone();
    rt.tokens_in = s.tokens_in;
    rt.tokens_out = s.tokens_out;
    rt.cost = s.cost;
    rt.tokens_cached = s.tokens_cached;
    rt.context_usage = s.context_usage;
    // `waiting` drives the local input-poll cadence + the comet; mirror the snapshot's
    // composite `working` so a parked/streaming background session keeps the shadow
    // ticking fast and shimmering, matching the daemon.
    rt.waiting = s.working;
    rt.status = s.status.clone();
    rt.awaiting_approval = s.awaiting_approval;
    rt.approval_reason = s.approval_reason.clone();
    // The pending tool-call round + cursor so the Chat-mode approval overlay (gated
    // on `awaiting_approval`) renders the real paused call — name, args, payload
    // preview — exactly as the local TUI does. `ToolCall` is plain data; the client
    // never executes it (the y/n is forwarded as `ApproveTool`).
    rt.pending_tool_calls = s.pending_tool_calls.clone();
    rt.tool_idx = s.tool_idx;
    rt.finished_unseen = s.finished_unseen;
    rt.projected_loaded_skill_names = s.loaded_skill_names.iter().cloned().collect();
    // Reconstruct the queued delegations (plain data) so the remote `$` panel can
    // list the same "pending" rows the local TUI shows. FIFO order is preserved.
    rt.pending_subagents = s
        .pending_subagents
        .iter()
        .map(|p| PendingSubagent {
            id: p.id,
            agent_name: p.agent_name.clone(),
            prompt: p.prompt.clone(),
            // The turn-bookkeeping call id is daemon-internal + never rendered, and the
            // client never advances a turn, so a shadow pending entry carries `None`.
            tool_call_id: None,
            // Detachment drives turn bookkeeping only (never rendered); the client
            // never advances a turn, so a shadow pending entry is left non-detached.
            detached: false,
            // `ext_owned` drives the daemon-side completion-suppression only (never
            // rendered); the client never runs the terminal fold, so a shadow pending
            // entry keeps the inert default.
            ext_owned: false,
            // Spawn overrides drive route RESOLUTION only (never rendered); the
            // client never spawns/resolves, so a shadow pending entry carries none.
            overrides: None,
            // Queued injects drive daemon-side promotion delivery only (never
            // rendered); the client never promotes, so a shadow entry carries none.
            pending_injects: Vec::new(),
        })
        .collect();
    // Reconstruct the running/finished sub-agents (plain data + an inert handle/rx)
    // so the `$` panel list AND the full-screen viewer render off real shadow data.
    rt.subagents = s.subagents.iter().map(shadow_subagent).collect();
    // Reconstruct the background-bash jobs as INERT `BashJob`s (no worker thread) so the
    // GUI sidepanel's `bash[]` renders — its only reader (`render::serialize_and_push`)
    // reads id/command/`snapshot_status()`, all baked in here from the projection.
    rt.bash_jobs = s.bash_jobs.iter().map(shadow_bash_job).collect();
    // Rebuild the cumulative file-change log (#24) from its projection so the GUI
    // Explore "File changed" panel renders off real shadow data (the host projects
    // it from its persisted per-session store; the client owns no store).
    rt.file_changes = s
        .file_changes
        .iter()
        .map(|c| crate::model::msglog::FileChange {
            path: c.path.clone(),
            status: c.status.clone(),
        })
        .collect();
    // Rebuild the Plan-mode todo checklist from its projection so the GUI
    // Explore "PLAN" section renders off real shadow data. `locked` now rides
    // the wire (see `ipc::snapshot::projection::core`) and is threaded through
    // here; priority is still inert on the client (never rendered), so it's
    // filled with a harmless default.
    rt.plan_todos = s
        .plan_todos
        .iter()
        .map(|t| crate::app::mode::todo::TodoItem {
            content: t.content.clone(),
            status: t.status.clone(),
            priority: crate::app::mode::todo::TodoPriority::Medium,
            locked: t.locked,
            node_id: t.node_id.clone(),
        })
        .collect();
    // Mirror the projected steer previews so the pending panel (and the Ctrl+X gate
    // in `handle_chat`) can read them from the shadow without a daemon round-trip.
    rt.pending_steer = s
        .pending_steer
        .iter()
        .enumerate()
        .map(|(i, text)| crate::app::state::FollowUp {
            text: text.clone(),
            attachments: s
                .pending_steer_attachments
                .get(i)
                .cloned()
                .unwrap_or_default(),
        })
        .collect();
    // Mirror SDLC fields from the snapshot so the TUI thin-client shadow can
    // reconstruct the foreground state for mode-isolation rendering.
    // Carries ALL projected SDLC fields — including goal/open/sealed that were
    // previously reconstructed from blocking DB reads in project.rs.
    rt.sdlc_phase = s.sdlc_phase.clone();
    rt.ultra = s.ultra.clone();
    rt.sdlc_branch = s.sdlc_branch.clone();
    rt.sdlc_goal = s.sdlc_goal.clone();
    rt.sdlc_open = s.sdlc_open;
    rt.sdlc_sealed = s.sdlc_sealed;
    rt.plan_limits = s.plan_limits.clone();
    rt
}

/// Rebuild a render-only, INERT [`BashJob`] from its projection.
///
/// A live [`BashJob`] owns an `Arc<`[`BashJobShared`]`>` whose mutexes are mutated by a
/// spawned worker thread that CANNOT cross the wire; the client never runs a job, so this
/// mints a job with NO worker — the shared state is pre-set from the projection (status
/// baked into its `Mutex`, no pid/ended/tee). The sidepanel reader takes `id`, `command`,
/// and `snapshot_status()`; the stream-tab fold additionally reads `output_snapshot()`,
/// so the projection's `output_tail` (populated ONLY for the job THIS client is streaming,
/// `None` otherwise) is baked into the output `Mutex` — the viewed job carries its live
/// tail, every other job stays empty. Mirrors how [`shadow_subagent`] mints inert sub-agents.
pub(crate) fn shadow_bash_job(v: &BashJobSnapshot) -> BashJob {
    let started = Instant::now();
    // Terminal jobs must freeze the /bash elapsed timer. Without ended_at the
    // counter climbs from Instant::now() forever (restored/shadow path bug).
    let ended = match &v.status {
        crate::app::bgbash::BashJobStatus::Running => None,
        _ => Some(started),
    };
    BashJob {
        id: v.id,
        command: v.command.clone(),
        started_at: started,
        tool_call_id: if v.blocking {
            Some(String::from("blocking"))
        } else {
            None
        },
        suppress_completion_nudge: false,
        shared: Arc::new(BashJobShared {
            // Baked from the projection: the viewed job's captured output tail, else empty.
            output: Mutex::new(v.output_tail.clone().unwrap_or_default()),
            status: Mutex::new(v.status.clone()),
            pid: Mutex::new(None),
            ended_at: Mutex::new(ended),
            tee_path: Mutex::new(None),
            delivered: Mutex::new(String::new()),
            deadline: Mutex::new(None),
        }),
    }
}

/// Rebuild a render-only [`SubAgent`] from its projection.
///
/// Carries every field the `$` panel + the full-screen viewer read (id, agent name,
/// label, status, transcript, structured messages). The two runtime-bound fields a
/// live `SubAgent` requires — the `abort` [`tokio::task::AbortHandle`] and the `rx`
/// event receiver — are minted INERT here: the client never drains `rx` and never
/// aborts (it forwards every key to the daemon, which owns the real sub-agent), so a
/// no-op aborted task's handle + a fresh unused channel satisfy the type without ever
/// being driven. `tokio::spawn` needs a runtime in scope, which `client_run` enters
/// for the render loop. The non-rendered bookkeeping (`model_id`, `tool_call_id`,
/// usage counters) is left empty/zero — the viewer and panel never read it.
pub(crate) fn shadow_subagent(sa: &SubAgentSnapshot) -> SubAgent {
    // Inert abort handle: a task that completes immediately; its handle is never used
    // to abort anything (the daemon owns the real task). Cheap + completes at once.
    let abort = tokio::spawn(std::future::ready(())).abort_handle();
    // Fresh receiver the client never drains (the daemon folds real events; a shadow
    // sub-agent's content arrives wholesale via the next snapshot's `messages`).
    let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
    // Inert injection sender: the client never steers a sub-agent (it forwards
    // every key to the daemon, which owns the real loop + injection channel), so
    // this sender is never drained — present only to satisfy the field's type.
    let (inject_tx, _inject_rx) = tokio::sync::mpsc::unbounded_channel();
    let (approval_tx, _approval_rx) = tokio::sync::mpsc::unbounded_channel();
    // Re-attach the display-only reasoning the wire carried out-of-band:
    // `ChatMessage::reasoning` is `#[serde(skip)]`, so every deserialised message
    // arrives with `reasoning: None`. The side-channel is index-aligned with
    // `messages`; a missing/short entry (no-reasoning case ships an empty vec)
    // leaves `reasoning` at None. Without this the viewer's thinking block for a
    // sub-agent turn would never render on the client.
    let mut messages = sa.messages.clone();
    for (i, msg) in messages.iter_mut().enumerate() {
        if let Some(Some(reasoning)) = sa.committed_reasoning.get(i) {
            msg.reasoning = Some(reasoning.clone());
        }
    }
    SubAgent {
        id: sa.id,
        agent_name: sa.name.clone(),
        label: sa.label.clone(),
        // Not rendered by the panel/viewer; left blank (the wire omits it).
        model_id: String::new(),
        status: shadow_subagent_status(&sa.status),
        abort,
        rx,
        inject_tx,
        approval_tx,
        pending_approval: None,
        transcript: sa.transcript.clone(),
        messages,
        // Carry the projected live in-progress report text so the full-screen
        // viewer renders the streaming report on the client exactly as the daemon
        // does. Empty between turns (cleared on each committed Snapshot).
        live_text: sa.live_text.clone(),
        tool_call_id: if sa.blocking {
            Some(String::from("blocking"))
        } else {
            None
        },
        // Detachment IS rendered client-side (the transcript footer + cadence
        // predicate filter on `!detached`), so carry the projected flag. The
        // nudge-latch is daemon-only bookkeeping, so it keeps its inert default.
        detached: sa.detached,
        nudged: false,
        // Daemon-only bookkeeping (drives the terminal-fold suppression inside
        // `drain_subagents`); the client shadow never runs that drain, so it keeps
        // the inert default.
        ext_owned: false,
        usage_tokens_in: 0,
        usage_tokens_out: 0,
        usage_cost: 0.0,
        // Daemon-only; shadow carries no SDLC claim.
        sdlc_active_node_id: None,
    }
}

/// Map a wire sub-agent status string back to a [`SubAgentStatus`].
///
/// The daemon flattens the lifecycle enum to a short string (see
/// `ipc::snapshot::subagent_snapshot`): `"running"` / `"done"` / `"killed"` /
/// `"error: <detail>"`. The `Done` final-answer payload is NOT carried (the viewer —
/// the projection's target — renders the transcript + the short status tag, neither of
/// which uses it), so a reconstructed `Done` carries an empty answer; an `Error`
/// keeps its detail (the panel's status line shows it). Unknown → `Running` (the
/// safe "still going" default, never lost).
fn shadow_subagent_status(status: &str) -> SubAgentStatus {
    match status {
        "done" => SubAgentStatus::Done(String::new()),
        "killed" => SubAgentStatus::Killed,
        s if s.starts_with("error:") => {
            SubAgentStatus::Error(s.trim_start_matches("error:").trim().to_string())
        }
        _ => SubAgentStatus::Running,
    }
}

/// Reconstruct a minimal [`Session`] from a [`SessionSnapshot`] for rendering.
///
/// Only the fields the chat view reads are meaningful: `name` (the input-tab label),
/// `conversation` (the transcript), and `settings.model` (the model-name row). The
/// path / pwd_hash / api_key are render-irrelevant on the client and left empty —
/// the client never saves, sends, or locks anything.
pub(crate) fn shadow_session(s: &SessionSnapshot) -> Session {
    // Seed `settings.model` with the daemon-side resolved model id projected in the
    // snapshot. The client's shadow config is keyless + catalogue-cleared, so
    // resolve_role on the client would return empty; using the projected id means
    // the chat header always shows the same model name the daemon resolved.
    let settings = Settings {
        name: s.name.clone(),
        model: s.resolved_model_id.clone(),
        ..Default::default()
    };

    // Re-attach the display-only reasoning the wire carried out-of-band. The
    // `ChatMessage::reasoning` field is `#[serde(skip)]`, so every deserialised
    // message arrives with `reasoning: None`; without this fold-back a committed
    // turn's thinking block would never render on the client (it would only show
    // while the live `stream_reasoning` buffer streamed, then vanish on finalize).
    // The side-channel is index-aligned with `messages`; a missing/short entry
    // (the common no-reasoning case ships an empty vec) leaves `reasoning` at None.
    let mut messages = s.messages.clone();
    for (i, msg) in messages.iter_mut().enumerate() {
        if let Some(Some(reasoning)) = s.committed_reasoning.get(i) {
            msg.reasoning = Some(reasoning.clone());
        }
    }

    Session::new(
        s.id.clone(),
        std::path::PathBuf::new(),
        String::new(),
        settings,
        Conversation::from_messages(messages),
    )
}

#[cfg(test)]
mod ultra_chip_tests {
    use super::shadow_session_runtime;
    use crate::app::mode::Mode;
    use crate::app::state::AppState;

    #[test]
    fn shadow_mirrors_the_ultra_mark_for_the_gui_chip() {
        let state = AppState::new(Mode::Chat);
        let mut snap = crate::ipc::snapshot::build_snapshot(&state);
        assert!(shadow_session_runtime(&snap.sessions[0]).ultra.is_none(), "no mark on the wire, no chip");
        snap.sessions[0].ultra = Some(crate::room::ultra::entry::UltraMark {
            preset: "casual".into(),
            room: "r1".into(),
            since: String::new(),
            wiping: None,
            next: None,
        });
        let rt = shadow_session_runtime(&snap.sessions[0]);
        assert_eq!(rt.ultra.as_ref().map(|m| m.preset.as_str()), Some("casual"));
    }
}
