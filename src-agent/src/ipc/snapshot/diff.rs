//! Pure render-state DIFF for the daemon stage-4 streaming layer.
//!
//! [`diff`] compares a freshly-built snapshot against the previously-sent one and
//! yields the minimal set of [`StateDelta`]s for the high-frequency per-tick
//! changes, OR signals (`needs_full`) that a STRUCTURAL change happened that is
//! not worth diffing incrementally — in which case the caller resends a full
//! [`StateSnapshot`] instead. Correctness-first (daemon stage 4): when in doubt,
//! ask for a full snapshot; a full snapshot is ALWAYS a valid update.

use crate::ipc::proto::{
    GlobalPatch, SessionPatch, SessionSnapshot, StateDelta, StateSnapshot, SubAgentSnapshot,
};

use crate::dto::chat::Role;
use super::lean::{body_for_wire, row_for_wire, viewed_agent};

/// One client's delta opt-ins (`HubClient::{progress_deltas, session_patch}`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DiffOpts {
    /// Append-only history steps become [`StateDelta::SessionProgress`].
    pub progress_deltas: bool,
    /// The client's baselines are lean (`lean_for_client`); small per-session and
    /// global changes become [`StateDelta::SessionPatch`] / [`StateDelta::SubagentToken`]
    /// / [`StateDelta::GlobalPatch`] instead of a full snapshot.
    pub session_patch: bool,
    /// The client negotiated `history_window`: only then is [`DiffResult::rewritten`]
    /// computed (it drives the client's history-epoch bumps); otherwise it stays empty.
    pub history_window: bool,
}

/// The outcome of diffing the current snapshot against the previously-sent one.
///
/// Either a set of fine-grained [`StateDelta`]s to fan out (each becomes one
/// seq-tagged `Delta` frame), or `needs_full` — a STRUCTURAL change the daemon
/// answers with a fresh full `Snapshot` frame instead (and the `deltas` are then
/// ignored). The two are mutually exclusive by construction: the moment a
/// structural change is detected, diffing stops and `needs_full` is set.
#[derive(Debug, Default, PartialEq)]
pub struct DiffResult {
    /// When true, the incremental `deltas` are INSUFFICIENT (a session was
    /// added/removed, the id set changed, or a hard-to-diff field moved); the
    /// caller must resend a full [`StateSnapshot`] instead.
    pub needs_full: bool,
    /// Fine-grained updates to fan out, in emission order. Empty + `!needs_full`
    /// means nothing changed this tick (no frame is emitted).
    pub deltas: Vec<StateDelta>,
    /// Ids of the sessions whose committed history changed in a way that is NOT a pure
    /// append (rewind, compaction, an in-place edit of a message or its reasoning).
    /// Only ever non-empty alongside `needs_full`; a `history_window` client bumps its
    /// history epoch for each before sending the full snapshot.
    pub rewritten: Vec<String>,
}

impl DiffResult {
    /// The "resend a full snapshot" outcome (deltas are irrelevant then).
    fn full() -> Self {
        Self {
            needs_full: true,
            deltas: Vec::new(),
            rewritten: Vec::new(),
        }
    }
}

/// Diff `prev` -> `next` into the minimal [`StateDelta`]s, or request a full
/// snapshot for a structural change.
///
/// High-frequency per-tick changes are diffed incrementally (streamed token /
/// reasoning appends, working / finished-unseen flips, the global + per-session
/// status line, the foreground switch, the toast). Anything STRUCTURAL or awkward
/// to fold incrementally — the session list changing, a session's committed
/// history / token counters / approval state / sub-agent set moving — short-
/// circuits to `needs_full` so the client rebuilds from a fresh snapshot. This is
/// the correctness-first stance the stage calls for: a full snapshot is always a
/// valid update, so when in doubt we send one rather than risk a wrong shadow.
///
/// `stream_subagent` is THIS client's read-only stream view (`ClientRequest::SetStreamView`
/// → `HubClient::stream_subagent`): the id of the sub-agent it is live-streaming into a GUI
/// stream tab, or `None`. A stream-VIEWED detached sub-agent is treated exactly like a
/// visible/attached one — its per-step content churn forces a full resync so the transcript
/// streams live — instead of being suppressed like a hidden background agent. Passing `None`
/// (every TUI client, and any GUI client with no stream tab open) reproduces the prior
/// behaviour byte-for-byte, so the TUI is unaffected.
///
/// `stream_session` is the UUID of the session that view is PINNED to (`HubClient::stream_session`).
/// Because sub-agent ids are per-session counters (agent 0 exists in every session), the
/// override is applied ONLY within the session whose snapshot `id` equals `stream_session`;
/// for every other session the effective view is `None`, so viewing agent N in one session
/// never un-suppresses agent N in another. `None` (unpinned) applies the override nowhere.
#[cfg(test)]
pub fn diff(
    prev: &StateSnapshot,
    next: &StateSnapshot,
    stream_subagent: Option<usize>,
    stream_session: Option<&str>,
) -> DiffResult {
    diff_for_client(prev, next, stream_subagent, stream_session, DiffOpts::default())
}

/// [`diff`] for one client. With `progress_deltas`, an agent step whose committed history
/// only grew (new messages, counters, a stream starting or ending) becomes one
/// [`StateDelta::SessionProgress`] instead of a full snapshot. Rewind, compaction, and any
/// other non-append history change still resync wholesale.
///
/// With `session_patch` (both snapshots already passed through `lean_for_client`), the
/// composer-picker / sub-agent viewer globals become one [`StateDelta::GlobalPatch`], and
/// a session's small fields (approval, pending tool calls, name, cwd, sub-agents, bash
/// jobs, model, steer queue, plan, file changes, SDLC) become one
/// [`StateDelta::SessionPatch`] — or a [`StateDelta::SubagentToken`] when the only change
/// is text appended to the viewed agent's `live_text`. Everything else is unchanged.
pub fn diff_for_client(
    prev: &StateSnapshot,
    next: &StateSnapshot,
    stream_subagent: Option<usize>,
    stream_session: Option<&str>,
    opts: DiffOpts,
) -> DiffResult {
    let mut result = diff_changes(prev, next, stream_subagent, stream_session, opts);
    // A rewrite always forces a full snapshot (it is a `progressed` change with no
    // `SessionProgress` form), so only a full result needs the history scan.
    if result.needs_full && opts.history_window {
        result.rewritten = rewritten_sessions(prev, next);
    }
    result
}

/// The body of [`diff_for_client`], without [`DiffResult::rewritten`].
fn diff_changes(
    prev: &StateSnapshot,
    next: &StateSnapshot,
    stream_subagent: Option<usize>,
    stream_session: Option<&str>,
    opts: DiffOpts,
) -> DiffResult {
    let progress_deltas = opts.progress_deltas;
    // --- structural: the mode VARIANT or its payload changed ---
    // `ModeSnapshot` is now a pure-data projection (not a bare tag), so this `!=`
    // fires on BOTH a variant switch (Chat -> QuitConfirm) AND a payload change
    // within a variant (e.g. QuitConfirm's busy/total counts moving). Neither is
    // carried by any incremental delta, and an idle session has no other structural
    // change to coincidentally trigger a full snapshot, so without this the client
    // shadow stays in the old mode/payload (e.g. never enters QuitConfirm, so its
    // key-interception branch never fires; or shows a stale overlay header). A full
    // snapshot rebuilds the screen and is always a valid update, so force one the
    // instant the mode projection moves. (The per-tick `work_elapsed_ms` is
    // deliberately NOT diffed — see the note where the global fields are compared.)
    if prev.global.mode != next.global.mode {
        return DiffResult::full();
    }

    // --- structural: theme / accent / palette changed ---
    // The daemon builds the outer palette via `theme::palette(&state.rest.config)` BEFORE
    // dispatching to any mode renderer, so without this the client stays in the default
    // palette (Dark/green) until the next structural change forces a full resync. A full
    // snapshot ensures the client's `rest.config` palette stays in sync with the daemon's.
    // `palette` is the registry key (`config.palette`) picked live in the Appearance
    // settings; gating on it here lets Enter-apply repaint the whole UI while STAYING in
    // Settings (no mode change to piggyback on).
    if prev.global.theme != next.global.theme
        || prev.global.accent != next.global.accent
        || prev.global.palette != next.global.palette
        || prev.global.agent_mode != next.global.agent_mode
        || prev.global.latest_version != next.global.latest_version
        || prev.global.current_version != next.global.current_version
    {
        return DiffResult::full();
    }

    // --- structural: the sub-agent viewer / `$` panel state changed ---
    // These global flags (the full-screen viewer's open-index + scroll + follow, and
    // the `$` panel's open-state + selection) are rendered FROM Chat mode, so a change
    // doesn't move `global.mode` and no incremental delta carries them. They flip only
    // on discrete user actions (open/scroll the viewer, open/navigate the panel), so a
    // full snapshot on a change is cheap-correct — without it the client's viewer/panel
    // would lag until the next structural change. (The viewer's CONTENT updates already
    // force a full snapshot via the per-session `subagents` comparison below.)
    // The `@` file-picker + `/` command-picker selection index (`palette_sel`) is in
    // the same boat: it renders from Chat mode, rides no incremental delta, and changes
    // only on discrete Up/Down, so a full snapshot on change is cheap-correct.
    //
    // A `session_patch` client gets this group (and the attachment / palette group
    // below) as one `GlobalPatch` instead, emitted first once nothing else forces a full.
    let mut global_patch = false;
    if prev.global.agent_viewer != next.global.agent_viewer
        || prev.global.agent_viewer_scroll != next.global.agent_viewer_scroll
        || prev.global.agent_viewer_follow != next.global.agent_viewer_follow
        || prev.global.subagents_open != next.global.subagents_open
        || prev.global.subagent_sel != next.global.subagent_sel
        || prev.global.palette_sel != next.global.palette_sel
        || prev.global.pending_steer_sel != next.global.pending_steer_sel
        || prev.global.pending_steer_focus != next.global.pending_steer_focus
    {
        if !opts.session_patch {
            return DiffResult::full();
        }
        global_patch = true;
    }

    // --- structural: staged composer attachments / `@`-file palette changed ---
    // Neither rides an incremental delta. `pending_attachments` flips only on a
    // discrete attach/submit/clear; `file_palette` changes as an `@token` is typed
    // (the match set narrows) — both infrequent relative to streaming, so a full
    // snapshot on a change is cheap-correct. Without this the client's `[Image #N]`
    // card data lags and (crucially) its `@` dropdown — which renders ONLY from the
    // projected `file_palette` on a thin client — never updates as the user types
    // the partial. (The `[Image #N]` marker TEXT still rides `input` via InputChanged,
    // but the palette + attachment records need the snapshot.)
    if prev.global.pending_attachments != next.global.pending_attachments
        || prev.global.file_palette != next.global.file_palette
        || prev.global.command_palette != next.global.command_palette
    {
        if !opts.session_patch {
            return DiffResult::full();
        }
        global_patch = true;
    }

    // --- structural: the on-demand model catalogue changed ---
    // The omnisearch cache (and the endpoint it was fetched for) feeds the Settings
    // model modal + the KeyInput search dropdowns. It changes only when a fetch
    // lands (infrequent) and no incremental delta carries it, so a change forces a
    // full snapshot — the screen that reads it (Settings/KeyInput) then re-renders
    // with the populated dropdown instead of a stale `searching models…`.
    if prev.global.models_cache != next.global.models_cache
        || prev.global.models_cache_endpoint != next.global.models_cache_endpoint
        || prev.global.models_cache_failed != next.global.models_cache_failed
    {
        return DiffResult::full();
    }

    // --- structural: the GLOBAL config catalogue changed (GUI Connector/MCP) ---
    // The projected provider/model/MCP catalogue (+ the foreground session's local
    // model overrides) rides no incremental delta and changes only on a discrete
    // config edit (a GUI setter, or a Settings/MCP save). A change forces a full
    // snapshot so the GUI host re-derives + re-pushes its `Config` envelope; the TUI
    // client simply rebuilds (it ignores these fields). Cheap-correct: config edits
    // are rare relative to streaming.
    if prev.global.providers != next.global.providers
        || prev.global.config_models != next.global.config_models
        || prev.global.session_models != next.global.session_models
        || prev.global.main_configured != next.global.main_configured
        || prev.global.mcp_servers != next.global.mcp_servers
        || prev.global.mcp_project != next.global.mcp_project
        || prev.global.ultra_presets != next.global.ultra_presets
    {
        return DiffResult::full();
    }

    // --- structural: the session SET (count or id order) changed ---
    // A different length or a reordered/replaced id list can't be expressed by the
    // per-session deltas (which address sessions by id and assume the set is
    // stable), so rebuild wholesale. SessionAdded exists in the vocabulary, but a
    // full snapshot is simpler AND always correct for any list change.
    if prev.sessions.len() != next.sessions.len()
        || prev
            .sessions
            .iter()
            .zip(next.sessions.iter())
            .any(|(a, b)| a.id != b.id)
    {
        return DiffResult::full();
    }

    let mut deltas: Vec<StateDelta> = Vec::new();
    if global_patch {
        deltas.push(StateDelta::GlobalPatch(Box::new(GlobalPatch::of(&next.global))));
    }
    if opts.session_patch {
        for (p, n) in prev.sessions.iter().zip(next.sessions.iter()) {
            if let Some(d) = session_patch(p, n, viewed_agent(next, &n.id)) {
                deltas.push(d);
            }
        }
    }

    // A sub-agent viewer being open means the client is actively rendering agent
    // content, so EVERY field of a detached agent must stream (live updates). This
    // is true when the `$` sub-agents panel is open OR the full-screen agent viewer
    // is open (`agent_viewer` = `Some(idx)`). When BOTH are closed, a hidden detached
    // agent stays IPC-silent (see `subagents_differ_for_client`) — its per-step churn
    // no longer forces a full snapshot, so the client stops redrawing every step.
    let viewer_open = next.global.subagents_open || next.global.agent_viewer.is_some();

    // --- per-session, id-keyed (the set is identical + in the same order here) ---
    for (p, n) in prev.sessions.iter().zip(next.sessions.iter()) {
        // The stream-view sub-agent override applies ONLY to the PINNED session — sub-agent
        // ids are per-session counters, so for any OTHER session the effective view is
        // `None` and a same-numbered hidden detached agent there stays suppressed.
        let sa_view = if stream_session == Some(n.id.as_str()) {
            stream_subagent
        } else {
            None
        };
        // Any of these moving is either hard to fold incrementally or rare enough
        // that a full resync is the honest, cheap-correct answer.
        // A `session_patch` client got these as a SessionPatch above instead.
        let structural = !opts.session_patch
            && (p.awaiting_approval != n.awaiting_approval
            || p.approval_reason != n.approval_reason
            // The pending tool-call set / cursor moving changes what the approval
            // overlay draws; no incremental delta carries it, so resync wholesale.
            || p.pending_tool_calls != n.pending_tool_calls
            || p.tool_idx != n.tool_idx
            || p.name != n.name
            // A `cd` (the effective cwd moving) has no incremental delta, so a
            // change forces a full resync — the client rebuilds with the new cwd.
            || p.cwd != n.cwd
            // Sub-agent set: a HIDDEN detached agent's per-step content churn is
            // ignored (only structural id/name/status/detached changes fire) so it
            // stays IPC-silent; a visible, attached, or STREAM-VIEWED agent still
            // resyncs on any change. `sa_view` is the session-gated stream view (only
            // the pinned session sees it). See `subagents_differ_for_client`.
            || subagents_differ_for_client(&p.subagents, &n.subagents, viewer_open, sa_view)
            || p.pending_subagents != n.pending_subagents
            // Background-bash set: id/command/STATUS changes (a job spawned, finished,
            // failed, or was killed) have no incremental delta, so resync. The shared
            // projection carries no output, so an UN-VIEWED job's per-line output churn
            // does NOT fire this — it stays as quiet as a hidden sub-agent. The ONE
            // exception is the client's STREAM-VIEWED job: the hub's per-client post-pass
            // stamps its `output_tail`, which IS part of `BashJobSnapshot`'s equality, so a
            // viewed job's growing tail deliberately fires this → a full resync (the same
            // accepted cost as a viewed sub-agent's transcript churn).
            || p.bash_jobs != n.bash_jobs
            // A model change (settings override or global catalogue edit) has no
            // incremental delta; resync so the header updates immediately.
            || p.resolved_model_id != n.resolved_model_id
            || p.effort != n.effort
            // Loaded names are session-scoped structural context.
            || p.loaded_skill_names != n.loaded_skill_names
            || p.model_routes != n.model_routes
            // Plan limit windows change once per CLI process or on a rate-limit
            // event: rare, so a full resync is the cheap-correct answer.
            || p.plan_limits != n.plan_limits
            // The remembered ultra room and the Plan flag change on a discrete user action
            // (dev gate only), so a full snapshot is the cheap-correct answer.
            || p.ultra != n.ultra
            || p.main_is_plan != n.main_is_plan
            || p.pending_steer != n.pending_steer
            || p.pending_steer_attachments != n.pending_steer_attachments);
        if structural {
            return DiffResult::full();
        }

        // Per-step progress: committed history, its derived reasoning, the turn record,
        // and the usage counters. Without `progress_deltas` any of these resyncs.
        let progressed = p.turn != n.turn
            || p.messages != n.messages
            || p.committed_reasoning != n.committed_reasoning
            || p.tokens_in != n.tokens_in
            || p.tokens_out != n.tokens_out
            || p.tokens_cached != n.tokens_cached
            || p.context_usage != n.context_usage
            || p.cost != n.cost;
        // Streaming buffers: only a pure APPEND is expressible as Token/ReasoningAppended.
        // A reset (stream start, end, or replacement at a turn boundary) is not.
        let stream = append_suffix(p.streaming.as_deref(), n.streaming.as_deref());
        let reasoning = append_suffix(
            Some(p.stream_reasoning.as_str()),
            Some(n.stream_reasoning.as_str()),
        );
        let reset = matches!(stream, AppendDiff::Reset) || matches!(reasoning, AppendDiff::Reset);

        if progressed || reset {
            if !progress_deltas {
                return DiffResult::full();
            }
            let Some(from_index) = append_tail(&p.messages, &n.messages) else {
                return DiffResult::full();
            };
            if p.messages.len() == n.messages.len()
                && p.committed_reasoning != n.committed_reasoning
            {
                return DiffResult::full();
            }
            deltas.push(StateDelta::SessionProgress {
                session_id: n.id.clone(),
                from_index,
                messages: n.messages[from_index..].to_vec(),
                streaming: n.streaming.clone(),
                stream_reasoning: n.stream_reasoning.clone(),
                turn: n.turn.clone(),
                tokens_in: n.tokens_in,
                tokens_out: n.tokens_out,
                tokens_cached: n.tokens_cached,
                cost: n.cost,
                context_usage: n.context_usage,
            });
        } else {
            if let AppendDiff::Appended(text) = stream {
                deltas.push(StateDelta::TokenAppended {
                    session_id: n.id.clone(),
                    text,
                });
            }
            if let AppendDiff::Appended(text) = reasoning {
                deltas.push(StateDelta::ReasoningAppended {
                    session_id: n.id.clone(),
                    text,
                });
            }
        }

        // Working / finished-unseen flags (the sticky marker rides here).
        if p.working != n.working || p.finished_unseen != n.finished_unseen {
            deltas.push(StateDelta::SessionStatusChanged {
                session_id: n.id.clone(),
                working: n.working,
                finished_unseen: n.finished_unseen,
            });
        }
    }

    // --- global status line ---
    if prev.global.status != next.global.status {
        deltas.push(StateDelta::StatusChanged {
            session_id: None,
            text: next.global.status.clone(),
        });
    }

    // --- transcript scroll + follow (global view state) ---
    // A daemon-side scroll (forwarded PageUp/Home/End, or new content re-pinning
    // follow) moves these every-so-often; carry an incremental delta so a controller
    // client's rendered scroll tracks the daemon between full snapshots instead of
    // freezing until the next structural change. Both fields ride together since
    // they move together (a scroll up clears follow; reaching bottom re-sets it).
    if prev.global.scroll != next.global.scroll || prev.global.follow != next.global.follow {
        deltas.push(StateDelta::ScrollChanged {
            scroll: next.global.scroll,
            follow: next.global.follow,
        });
    }

    // NOTE: `global.work_elapsed_ms` is intentionally NOT diffed. It is the comet's
    // clock and ticks up every render while a session works — diffing it would force
    // a delta (or worse, a full snapshot) on EVERY tick. The client re-anchors its
    // own `work_since` clock from each full snapshot and lets it tick locally in
    // between, so the comet stays smooth without per-tick wire traffic (same stance
    // as the toast TTL `Instant`, which is also not carried).

    // --- shared composer (text + caret) ---
    // The composer is NOT append-only (mid-string insert/delete, arrow-key caret
    // moves), so unlike the streaming buffers it can't be expressed as a suffix
    // append — carry the whole input string. A caret-only move (text unchanged,
    // cursor changed) still emits so the rendered caret tracks the daemon. Without
    // this the controller client's composer stays blank while the user types, until
    // the next structural change forces a full snapshot.
    if prev.global.input != next.global.input || prev.global.cursor != next.global.cursor {
        deltas.push(StateDelta::InputChanged {
            text: next.global.input.clone(),
            cursor: next.global.cursor,
        });
    }

    // --- foreground switch (by stable id) ---
    if prev.foreground_id != next.foreground_id {
        if let Some(id) = next.foreground_id.clone() {
            deltas.push(StateDelta::ForegroundChanged { session_id: id });
        } else {
            // Foreground became "none" — unusual (there is always >=1 session
            // today); resync rather than invent a delta the vocabulary lacks.
            return DiffResult::full();
        }
    }

    // --- toast (kind, text) ---
    // A new or changed toast emits a Toast delta. A toast CLEARING has no dedicated
    // delta in this stage's vocabulary; it is purely cosmetic (the client's own TTL
    // would dismiss it anyway), so a clear is intentionally NOT forced to a full
    // resync — favouring cheap per-tick deltas over a snapshot for a fading toast.
    if prev.global.toast != next.global.toast
        || prev.global.toast_event_id != next.global.toast_event_id
    {
        if let Some((kind, text)) = next.global.toast.clone() {
            deltas.push(StateDelta::Toast {
                session: next.global.toast_session.clone(),
                id: next.global.toast_event_id.clone(),
                kind,
                text,
            });
        }
    }

    DiffResult {
        needs_full: false,
        deltas,
        rewritten: Vec::new(),
    }
}

/// Ids of the sessions present in both snapshots whose history was rewritten rather
/// than appended to (see [`DiffResult::rewritten`]). These are exactly the sessions
/// whose progress the differ cannot express as a `SessionProgress`.
fn rewritten_sessions(prev: &StateSnapshot, next: &StateSnapshot) -> Vec<String> {
    next.sessions
        .iter()
        .filter_map(|n| {
            let p = prev.sessions.iter().find(|p| p.id == n.id)?;
            // A leading system prompt is rebuilt in place (model switch, plan mode,
            // memory edits, settings reload) without touching the rest of the history:
            // the full snapshot still carries it, but it is not a rewrite.
            let skip = usize::from(
                matches!(p.messages.first(), Some(m) if m.role == Role::System)
                    && matches!(n.messages.first(), Some(m) if m.role == Role::System),
            );
            let rewritten = append_tail(&p.messages[skip..], &n.messages[skip..]).is_none()
                || (p.messages.len() == n.messages.len()
                    && p.committed_reasoning != n.committed_reasoning);
            rewritten.then(|| n.id.clone())
        })
        .collect()
}

/// The `SessionPatch` / `SubagentToken` for one session of a `session_patch` client, or
/// `None` when none of the patch fields moved. `prev` / `next` are lean projections;
/// `viewed` is the index of the agent this client views in this session.
fn session_patch(
    p: &SessionSnapshot,
    n: &SessionSnapshot,
    viewed: Option<usize>,
) -> Option<StateDelta> {
    let fields_differ = p.name != n.name
        || p.cwd != n.cwd
        || p.waiting != n.waiting
        || p.awaiting_approval != n.awaiting_approval
        || p.approval_reason != n.approval_reason
        || p.pending_tool_calls != n.pending_tool_calls
        || p.tool_idx != n.tool_idx
        || p.pending_subagents != n.pending_subagents
        || p.bash_jobs != n.bash_jobs
        || p.resolved_model_id != n.resolved_model_id
        || p.effort != n.effort
        || p.loaded_skill_names != n.loaded_skill_names
        || p.model_routes != n.model_routes
        || p.plan_limits != n.plan_limits
        || p.pending_steer != n.pending_steer
        || p.pending_steer_attachments != n.pending_steer_attachments
        || p.plan_todos != n.plan_todos
        || p.file_changes != n.file_changes
        || p.sdlc_phase != n.sdlc_phase
        || p.sdlc_goal != n.sdlc_goal
        || p.sdlc_branch != n.sdlc_branch
        || p.sdlc_open != n.sdlc_open
        || p.sdlc_sealed != n.sdlc_sealed;
    let same_len = p.subagents.len() == n.subagents.len();
    let rows_differ = !same_len
        || p
            .subagents
            .iter()
            .zip(&n.subagents)
            .any(|(a, b)| !same_row(a, b) || a.live_text != b.live_text);
    // A body rides only for an agent whose lean body moved: in practice the viewed one
    // (or one that just stopped being viewed, whose body is now empty).
    let bodies: Vec<_> = n
        .subagents
        .iter()
        .filter(|b| match p.subagents.iter().find(|a| a.id == b.id) {
            Some(a) => {
                a.messages_base != b.messages_base
                    || a.messages != b.messages
                    || a.committed_reasoning != b.committed_reasoning
            }
            None => !b.messages.is_empty() || !b.committed_reasoning.is_empty(),
        })
        .map(body_for_wire)
        .collect();
    if !fields_differ && !rows_differ && bodies.is_empty() {
        return None;
    }
    // Text appended to the viewed agent's live report, and nothing else: a token.
    if !fields_differ && bodies.is_empty() && same_len {
        let mut changed = p
            .subagents
            .iter()
            .zip(&n.subagents)
            .enumerate()
            .filter(|(_, (a, b))| a.live_text != b.live_text || !same_row(a, b));
        if let (Some((i, (a, b))), None) = (changed.next(), changed.next()) {
            if viewed == Some(i) && same_row(a, b) {
                if let AppendDiff::Appended(text) =
                    append_suffix(Some(a.live_text.as_str()), Some(b.live_text.as_str()))
                {
                    return Some(StateDelta::SubagentToken {
                        session_id: n.id.clone(),
                        id: b.id,
                        text,
                    });
                }
            }
        }
    }
    Some(StateDelta::SessionPatch(Box::new(SessionPatch {
        session_id: n.id.clone(),
        name: n.name.clone(),
        cwd: n.cwd.clone(),
        waiting: n.waiting,
        awaiting_approval: n.awaiting_approval,
        approval_reason: n.approval_reason.clone(),
        pending_tool_calls: n.pending_tool_calls.clone(),
        tool_idx: n.tool_idx,
        subagents: rows_differ.then(|| n.subagents.iter().map(row_for_wire).collect()),
        subagent_bodies: bodies,
        pending_subagents: n.pending_subagents.clone(),
        bash_jobs: n.bash_jobs.clone(),
        resolved_model_id: n.resolved_model_id.clone(),
        effort: n.effort.clone(),
        loaded_skill_names: n.loaded_skill_names.clone(),
        model_routes: n.model_routes.clone(),
        plan_limits: n.plan_limits.clone(),
        pending_steer: n.pending_steer.clone(),
        pending_steer_attachments: n.pending_steer_attachments.clone(),
        plan_todos: n.plan_todos.clone(),
        file_changes: n.file_changes.clone(),
        sdlc_phase: n.sdlc_phase.clone(),
        sdlc_goal: n.sdlc_goal.clone(),
        sdlc_branch: n.sdlc_branch.clone(),
        sdlc_open: n.sdlc_open,
        sdlc_sealed: n.sdlc_sealed,
    })))
}

/// Two sub-agent rows match on everything except the body (`messages`,
/// `committed_reasoning`, `messages_base`) and `live_text`.
fn same_row(a: &SubAgentSnapshot, b: &SubAgentSnapshot) -> bool {
    a.id == b.id
        && a.name == b.name
        && a.label == b.label
        && a.status == b.status
        && a.detached == b.detached
        && a.blocking == b.blocking
        && a.latest == b.latest
        && a.steps == b.steps
        && a.transcript == b.transcript
}

/// Decide whether a session's sub-agent set changed in a way the CLIENT must be
/// told about (forcing a full snapshot).
///
/// A backgrounded (detached) sub-agent that is NOT being viewed must be IPC-silent:
/// its transcript / messages / steps grow every step, and re-sending on that churn
/// makes the client redraw every step (composer lag + the chat rams to the bottom).
/// So while such an agent is HIDDEN, we ignore ALL content churn and fire only on
/// STRUCTURAL changes — status (Running -> Done/Killed/Error, which drives the
/// completion nudge), identity (`id`/`name`), and the `detached` flag (so a Ctrl+B
/// detach pushes exactly once). When the viewer is open, or the agent is attached
/// (foreground delegation), every field matters and we compare full equality.
///
/// This is a strict WHITELIST for the hidden-detached case (compare ONLY
/// id/name/status/detached) — any content field, present or future, is ignored while
/// hidden, mirroring how background bash stays quiet.
///
/// `stream_subagent` is THIS client's stream-tab view: an agent whose id it names is
/// treated as visible even while detached, so its transcript streams live (the GUI stream
/// tab). Every other client passes `None` and keeps the exact prior behaviour.
fn subagents_differ_for_client(
    prev: &[SubAgentSnapshot],
    next: &[SubAgentSnapshot],
    viewer_open: bool,
    stream_subagent: Option<usize>,
) -> bool {
    if prev.len() != next.len() {
        return true;
    }
    prev.iter().zip(next).any(|(p, n)| {
        if viewer_open || !n.detached || stream_subagent == Some(n.id) {
            // Visible (viewer open), attached (foreground), or STREAM-VIEWED by this
            // client -> any change matters (live transcript/report streaming).
            p != n
        } else {
            // Hidden detached agent -> ignore ALL content churn; only STRUCTURAL
            // changes matter: status (Running -> Done/Killed/Error drives the nudge),
            // identity, and the detached flag (a Ctrl+B detach pushes once).
            p.id != n.id || p.name != n.name || p.status != n.status || p.detached != n.detached
        }
    })
}

/// `Some(prev.len())` when `next` is `prev` with zero or more messages appended,
/// else `None`. The last shared message is compared first: an in-place edit of the
/// newest entry is the common non-append case and fails without scanning history.
fn append_tail<T: PartialEq>(prev: &[T], next: &[T]) -> Option<usize> {
    let shared = prev.len();
    if next.len() < shared {
        return None;
    }
    if shared > 0 && prev[shared - 1] != next[shared - 1] {
        return None;
    }
    (prev == &next[..shared]).then_some(shared)
}

/// Result of comparing an old vs new append-only string buffer.
enum AppendDiff {
    /// Unchanged.
    Same,
    /// `next` is `prev` plus this non-empty suffix.
    Appended(String),
    /// `next` is NOT an extension of `prev` (shrunk, cleared, or diverged) — the
    /// buffer was reset at a turn boundary; the caller must resync.
    Reset,
}

/// Classify `prev` -> `next` for an APPEND-ONLY buffer (the streaming content /
/// reasoning buffers only ever grow within a turn, then reset between turns).
///
/// A `None`/`Some` FLIP (either direction) always yields `Reset`, even when the
/// `Some` side is `""` — `Some("")` and `None` compare equal as strings, but they
/// are NOT the same client-visible state: `None` means "no buffer" while `Some("")`
/// means "a buffer exists (possibly an in-flight stream that errored before any
/// token)". Collapsing that flip to `Same` (comparing via `unwrap_or("")`) would
/// silently drop the transition — e.g. a zero-token stream error takes the buffer
/// `Some("") -> None` and, treated as `Same`, the client shadow keeps stale
/// `Some("")` forever (the stop button / cooking indicator never clears). The
/// symmetric `None -> Some("")` (a stream begins but no structural change
/// accompanies it) would likewise never show the cooking state. So any flip in
/// `is_some()` forces a resync; only once both sides agree on Some/None do we fall
/// through to the ordinary append-only comparison.
fn append_suffix(prev: Option<&str>, next: Option<&str>) -> AppendDiff {
    if prev.is_some() != next.is_some() {
        return AppendDiff::Reset;
    }
    let p = prev.unwrap_or("");
    let n = next.unwrap_or("");
    if p == n {
        AppendDiff::Same
    } else if let Some(rest) = n.strip_prefix(p) {
        // Pure extension of the previous buffer (covers the empty-prefix start).
        AppendDiff::Appended(rest.to_string())
    } else {
        // Shrunk or diverged: a turn boundary reset the buffer.
        AppendDiff::Reset
    }
}
