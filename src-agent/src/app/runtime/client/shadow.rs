use std::time::{Duration, Instant};

use crate::app::state::{AppState, SessionRuntime};
use crate::ipc::proto::{
    ClientRequest, DaemonEvent, DaemonFrame, GlobalPatch, SessionPatch, SessionSnapshot, StateDelta,
    StateSnapshot,
};

use crate::app::runtime::client_shadow::*;

use super::render::{ConnectRemoteRequest, TOAST_TTL};

/// What a single [`apply_frame`] did to the shadow — used by the GUI push loop to
/// skip full transcript projection on stream-only ticks.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct FrameEffect {
    /// Any visual change (stream, status, toast, structural, …).
    pub visual: bool,
    /// Transcript / list / mode structure may have changed — full Snapshot project.
    pub snapshot: bool,
}

impl FrameEffect {
    fn none() -> Self {
        Self {
            visual: false,
            snapshot: false,
        }
    }
    fn light() -> Self {
        Self {
            visual: true,
            snapshot: false,
        }
    }
    fn full() -> Self {
        Self {
            visual: true,
            snapshot: true,
        }
    }
    /// OR-assign another effect (used when draining multiple frames).
    pub(super) fn or_assign(&mut self, other: Self) {
        self.visual |= other.visual;
        self.snapshot |= other.snapshot;
    }
}

/// Apply one incoming [`DaemonFrame`] to the shadow, handling seq-gap recovery.
///
/// Returns a [`FrameEffect`] describing whether the shadow changed and whether a
/// full Snapshot project is needed. On a detected gap it sends
/// [`ClientRequest::Resync`], sets `awaiting_resync`, and drops the frame; while
/// `awaiting_resync` only a fresh `Snapshot` is applied (it reseeds the seq +
/// clears the flag). `Ack` / `Error` frames advance the seq but are non-visual
/// (an `Error` could surface as a toast in a later refinement).
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_frame(
    frame: DaemonFrame,
    shadow: &mut AppState,
    expected: &mut u64,
    seeded: &mut bool,
    awaiting_resync: &mut bool,
    select_requested: &mut bool,
    open_swapper_requested: &mut bool,
    new_session_requested: &mut Option<bool>,
    connect_remote_requested: &mut Option<ConnectRemoteRequest>,
    req_tx: &std::sync::mpsc::Sender<ClientRequest>,
) -> FrameEffect {
    // --- seq-gap detection (critique #1) ---
    if !*seeded {
        // First frame ever: seed the expectation from it (whatever it is) so we
        // don't false-positive a gap on the initial Snapshot's seq.
        *seeded = true;
        *expected = frame.seq;
    } else if frame.seq != *expected {
        // A frame was dropped (or reordered). Ask for a full rebuild and ignore
        // everything until the fresh Snapshot arrives — UNLESS this very frame is a
        // Snapshot, which is itself a valid full rebuild we can take right now.
        if matches!(frame.event, DaemonEvent::Snapshot(_)) {
            // Fall through to apply it; it reseeds the seq below.
        } else {
            if !*awaiting_resync {
                *awaiting_resync = true;
                let _ = req_tx.send(ClientRequest::Resync);
            }
            // Resync the expectation forward so we don't spam Resync on every
            // subsequent gapped frame; the awaited Snapshot will reseed precisely.
            *expected = frame.seq.wrapping_add(1);
            return FrameEffect::none();
        }
    }
    // Next frame should be exactly one past this one.
    *expected = frame.seq.wrapping_add(1);

    match frame.event {
        DaemonEvent::MenuResult { .. } | DaemonEvent::MenuCapabilities { .. } => {
            FrameEffect::none()
        }
        DaemonEvent::Snapshot(snap) => {
            // A full Snapshot is always a valid rebuild — it clears any pending
            // resync and reseeds the shadow wholesale. (`snap` is boxed on the wire
            // to keep the `DaemonEvent` enum small; unbox it for `apply_snapshot`.)
            *awaiting_resync = false;
            apply_snapshot(shadow, *snap);
            FrameEffect::full()
        }
        DaemonEvent::Delta(delta) => {
            // Drop deltas while the shadow is known-stale (waiting on the resync
            // Snapshot) — applying them onto a wrong baseline would corrupt it.
            if *awaiting_resync {
                return FrameEffect::none();
            }
            apply_delta(shadow, delta)
        }
        // The controller's `/select` hand-off: the daemon (which owns no TTY) asks
        // THIS client to run the transcript dump on its own terminal. The dump leaves
        // the alt-screen + blocks on a keypress, which can't happen here (no `terminal`
        // handle, mid-frame-drain); just latch the request so the render loop performs
        // it after this drain pass completes. Non-visual to the shadow itself.
        DaemonEvent::EnterSelect => {
            *select_requested = true;
            FrameEffect::none()
        }
        // The main terminal hands the session to the secure room. This client
        // stays in the coding chat; the status line already says so.
        DaemonEvent::EnterSecure => FrameEffect::none(),
        // The build-skew handshake frame (task #142) is consumed BEFORE the render
        // loop, in the pre-render handshake (see `client_run`). If one still reaches
        // here (a re-attach mid-session re-emits it), it is non-visual: the version was
        // already verified at connect time, so just advance the seq and render nothing.
        DaemonEvent::Hello { .. }
        | DaemonEvent::TurnResult { .. }
        | DaemonEvent::InterruptAndSubmitResult { .. } => FrameEffect::none(),
        // The `/resume` hand-off: the daemon asked THIS client to open its LOCAL
        // swapper. Latch the request so `render_loop` returns `ClientTransition::OpenSwapper`
        // AFTER this drain pass — `apply_frame` owns no terminal / connection and can't
        // detach itself. Non-visual to the shadow, so the redraw flag stays false.
        DaemonEvent::OpenSwapper => {
            *open_swapper_requested = true;
            FrameEffect::none()
        }
        // The `/new` hand-off: the daemon asked THIS client to spawn + attach a brand-new
        // session-daemon (detaching — or killing, then detaching — the current one). Latch
        // the request (carrying the KILL flag) so `render_loop` returns
        // `ClientTransition::NewSession { kill }` AFTER this drain pass — `apply_frame` owns
        // no terminal / connection and can't tear itself down. Non-visual to the shadow, so
        // the redraw flag stays false. Mirrors `OpenSwapper`.
        DaemonEvent::NewSession { kill } => {
            *new_session_requested = Some(kill);
            FrameEffect::none()
        }
        // The `/remote` hand-off: the daemon signalled the controller to connect to a
        // remote host via SSH. Latch the target address so `render_loop` returns
        // `ClientTransition::ConnectRemote { target }` AFTER this drain pass. Mirrors
        // `OpenSwapper` / `NewSession`. Non-visual to the shadow.
        DaemonEvent::ConnectRemote {
            target,
            key,
            new_session,
            session_id,
            host_id,
        } => {
            *connect_remote_requested = Some(ConnectRemoteRequest {
                target,
                key,
                new_session,
                session_id,
                host_id,
            });
            FrameEffect::none()
        }
        // Non-visual control replies. (A future refinement could toast an Error.)
        // `Status` is a discovery-only reply consumed by the SYNC `probe_status` path,
        // never the async attach client — but a frame is a frame, so handle it as a
        // non-visual no-op here for exhaustiveness rather than panic.
        // `FileSearchResults` is intercepted by the GUI host's `push_loop` BEFORE this
        // fold (it re-pushes a `SearchResults` envelope); if it reaches here (the TUI
        // client, which never sends `FileSearch`) it is a non-visual no-op. `ModelList` is
        // the same story: the GUI host intercepts it (re-pushes a `ModelList` envelope),
        // and the TUI client never sends `ListModels`, so it folds as a no-op here.
        // `ModelRoutes` follows `ModelList` exactly (GUI host re-pushes a `RouteList`
        // envelope; the TUI never sends `ListRoutes`), so it too folds as a no-op.
        // `SettingsValues` is likewise a GUI-only reply (the host intercepts it in
        // `push_loop` to re-push a `SettingsValues` envelope; the TUI never sends
        // `GetSettings`), so it also folds as a non-visual no-op here. `EffortOptions`
        // follows the exact same story for the GUI composer's effort picker (the host
        // re-pushes an `EffortOptions` envelope; the TUI opens `Mode::Effort` directly
        // and never sends `GetEffortOptions`). `AgentsValues` follows it too for the GUI
        // /agents dashboard (the host re-pushes an `AgentsValues` envelope; the TUI drives
        // the roster through `Mode::Agents` and never sends `ListAgents`). `OAuthState`
        // follows the same story for the streaming GUI OAuth surface (the host re-pushes an
        // `OAuthState` envelope; the TUI drives login through `Mode::Settings`/
        // `OnboardProvider` and never sends `GetOAuthState`/`StartOAuth`). The extension-STORE
        // replies (`StoreCatalogue` / `StoreItemDetail` / `InstalledExtensions` /
        // `ExtensionOpResult`) follow the same story: the GUI host intercepts each in
        // `push_loop` (re-pushing its own envelope), and the TUI client never sends the store
        // requests, so they fold as non-visual no-ops here. `AttachSession` is the W7 extension
        // `sessions.switch`-to-a-non-local-session hand-off: the TUI MAY ignore it (GUI wiring
        // lands later), so it too folds as a non-visual no-op here rather than latching a
        // client-side attach like `OpenSwapper`/`NewSession` do.
        DaemonEvent::ComputerStatus(_)
        | DaemonEvent::ComputerOperation(_)
        | DaemonEvent::ScreenBrowserStatus(_)
        | DaemonEvent::ScreenBrowserOperation(_)
        | DaemonEvent::Ack
        | DaemonEvent::Error(_)
        | DaemonEvent::Status(_)
        | DaemonEvent::RunState { .. }
        | DaemonEvent::AttachSession { .. }
        | DaemonEvent::RunUpdate
        | DaemonEvent::FileSearchResults { .. }
        | DaemonEvent::HistoryPage { .. }
        | DaemonEvent::PasteBody { .. }
        | DaemonEvent::AttachmentLocated { .. }
        | DaemonEvent::ModelList { .. }
        | DaemonEvent::ModelRoutes { .. }
        | DaemonEvent::WebSearchValues { .. }
        | DaemonEvent::SettingsValues { .. }
        | DaemonEvent::EffortOptions { .. }
        | DaemonEvent::SkillValues { .. }
        | DaemonEvent::SkillDetailValues { .. }
        | DaemonEvent::SkillOp { .. }
        | DaemonEvent::AgentsValues { .. }
        | DaemonEvent::AgentOp { .. }
        | DaemonEvent::OAuthState { .. }
        | DaemonEvent::StoreCatalogue { .. }
        | DaemonEvent::StoreItemDetail { .. }
        | DaemonEvent::InstalledExtensions { .. }
        | DaemonEvent::ExtensionOpResult { .. } => FrameEffect::none(),
        DaemonEvent::McpStatus { .. } => FrameEffect::none(),
        // GUI-only usage/analytics daemon replies (re-pushed by push_intercept).
        DaemonEvent::Notifications { .. }
        | DaemonEvent::UsagePreview { .. }
        | DaemonEvent::Analytics { .. } => FrameEffect::none(),
        // W8 panel bridge: the GUI host intercepts `ExtPanelReply`/`ExtPanelPush` in `push_loop`
        // (re-pushing its own envelope); the TUI client never opens an extension panel, so both
        // fold as non-visual no-ops here (like the store replies / `AttachSession`).
        DaemonEvent::ExtPanelReply { .. } | DaemonEvent::ExtPanelPush { .. } => FrameEffect::none(),
    }
}

/// Rebuild the entire shadow [`AppState`] from a full [`StateSnapshot`].
///
/// Replaces `rest.sessions` with one reconstructed [`SessionRuntime`] per snapshot
/// session, points `foreground` at the `foreground_id`, and copies the global
/// fields. The transcript-render cache is cleared because a snapshot can replace the
/// committed history wholesale (e.g. a foreground switch to a different session) and
/// the cache's incremental-append guard only covers a pure shrink, not a divergence.
pub(super) fn apply_snapshot(shadow: &mut AppState, snap: StateSnapshot) {
    use crate::app::mode::{Mode, QuitConfirmState};
    use crate::app::state::AgentMode;
    use crate::ipc::proto::{ModeSnapshot, UsageSnapshot};
    use crate::model::app_config::{ModelEntry, ProviderConn};

    let StateSnapshot {
        foreground_id,
        sessions,
        global,
    } = snap;

    // Rebuild every session runtime from its projection.
    let runtimes: Vec<SessionRuntime> = sessions.iter().map(shadow_session_runtime).collect();

    // Resolve the foreground index by stable id (never trust an index across the
    // wire). Fall back to 0 if the id is somehow absent — `sessions` is always >=1.
    let fg = foreground_id
        .as_deref()
        .and_then(|id| sessions.iter().position(|s| s.id == id))
        .unwrap_or(0);

    shadow.rest.sessions = if runtimes.is_empty() {
        // Defensive: never leave `sessions` empty (fg()/fg_mut() index it). The
        // daemon always projects >=1 session, so this is belt-and-suspenders.
        vec![SessionRuntime::new()]
    } else {
        runtimes
    };
    shadow.rest.foreground = fg.min(shadow.rest.sessions.len() - 1);

    // Composer + transcript-view fields now live on the foreground session
    // (per-session in C1; still the single global foreground), so copy them onto
    // the shadow's foreground runtime via `fg_mut()`. `status` + `toast` are per-session
    // too (C6) — the snapshot's `global.status`/`global.toast` were projected from the
    // daemon's `fg()`, so they belong on THIS client's foreground session here.
    {
        let fg = shadow.rest.fg_mut();
        fg.input = global.input;
        fg.cursor = global.cursor;
        // Don't reconcile scroll/follow from the daemon — the client owns its own
        // scroll position. Mouse wheel scroll is a local view concern that gives
        // immediate feedback without a round-trip (see render.rs). The daemon's
        // scroll is authoritative only for the daemon's own TUI; the thin-client
        // shadow manages its own offset independently. New content arrives via
        // TokenAppended deltas and the client's renderer handles follow logic.
        fg.status = global.status;
        fg.toast_event_id = global.toast_event_id;
        fg.toast_session = global.toast_session;
        fg.toast = global
            .toast
            .map(|(kind, text)| (text, Instant::now() + TOAST_TTL, toast_kind(&kind)));
    }
    // The on-demand model catalogue + the endpoint it was fetched for. The Settings
    // model modal + KeyInput step-1 search render their omnisearch dropdowns from
    // these; without them a remote client's dropdown would sit on `searching
    // models…` forever (it has no fetch path of its own).
    shadow.rest.models_cache = global.models_cache;
    shadow.rest.models_cache_endpoint = global.models_cache_endpoint;
    shadow.rest.models_cache_failed = global.models_cache_failed;

    // Global theme + accent. `view::draw` frames every screen via
    // `theme::palette(&shadow.rest.config)` BEFORE dispatching to a mode renderer, so
    // without these the shadow's `config` stays at `AppConfig::default()` (Dark/green)
    // and a Light-theme or non-green daemon renders every label/border/highlight in
    // the wrong palette. Theme decodes from its wire token (reusing the Settings
    // helper, unknown → Dark); accent is an opaque palette key copied verbatim.
    shadow.rest.config.theme = shadow_theme(&global.theme);
    shadow.rest.config.accent = global.accent;
    // Palette registry key: copied verbatim (opaque like `accent`), else the shadow
    // config stays at the `dark` default and a `light`/custom daemon renders wrong.
    shadow.rest.config.palette = global.palette;
    // Agent mode: decode from the wire token so the header reflects the current mode.
    // "yolo" must be decoded explicitly — falling to the `_ => Auto` default would
    // silently drop the loud-red Yolo header on the thin client.
    *shadow.rest.agent_mode_mut() = match global.agent_mode.as_str() {
        "normal" => AgentMode::Normal,
        "plan" => AgentMode::Plan,
        "yolo" => AgentMode::Yolo,
        "sdlc" => AgentMode::Sdlc,
        _ => AgentMode::Auto,
    };
    // SDLC fields are per-session on the wire projection; keep shadow header in sync.
    // The global carries the fg session's SDLC values; apply the full set so the
    // shadow runtime stays consistent (the per-session rebuild in `shadow_session_runtime`
    // sets them too, but this covers the case where the global has been mode-gated).
    shadow.rest.fg_mut().sdlc_phase = global.sdlc_phase.clone();
    shadow.rest.fg_mut().sdlc_branch = global.sdlc_branch.clone();
    shadow.rest.fg_mut().sdlc_goal = global.sdlc_goal.clone();
    shadow.rest.fg_mut().sdlc_open = global.sdlc_open;
    shadow.rest.fg_mut().sdlc_sealed = global.sdlc_sealed;
    shadow.rest.latest_version =
        global
            .latest_version
            .as_ref()
            .map(|version| crate::app::version::VersionInfo {
                version: version.clone(),
                message: None,
                sha: None,
            });
    // The shadow `AppConfig`'s registered-model + provider catalogue is populated
    // ONLY for the `/agents` screen (which resolves a chosen `model_uuid` to a
    // `name @ provider` label off `rest.config`), from that mode's KEYLESS projection.
    // Reset it here every snapshot so a stale catalogue from a previous Agents view
    // never lingers into another screen; the Agents arm below refills it when active.
    shadow.rest.config.models.clear();
    shadow.rest.config.providers.clear();

    // Full-screen sub-agent viewer + `$` panel state (rendered FROM Chat mode off the
    // foreground session's reconstructed `subagents`). Mirror the daemon's
    // `agent_viewer` index / scroll / follow + the panel open-state + selection so the
    // unmodified chat renderer takes the same full-screen-viewer / overlay branch.
    // The viewer's OPEN index is daemon-authoritative, but the scroll OFFSET +
    // follow flag are CLIENT-owned (like the main transcript's scroll/follow):
    // reconciling them from the daemon would fight the client's local scrolling,
    // and because the headless daemon never renders, its `last_max_scroll` is 0
    // so its scroll math collapses to top/bottom. Reset the local offset only
    // when the viewer opens or switches to a different sub-agent.
    let viewer_changed = shadow.rest.agent_viewer != global.agent_viewer;
    shadow.rest.agent_viewer = global.agent_viewer;
    if viewer_changed {
        shadow.rest.agent_viewer_scroll = 0;
        shadow.rest.agent_viewer_follow = true;
    }
    shadow.rest.subagents_open = global.subagents_open;
    shadow.rest.subagent_sel = global.subagent_sel;
    // The `@`-file / `/`-command picker highlighted-row index — mirrored like
    // `subagent_sel` so Up/Down on either picker moves the highlight on the client
    // (without this the shadow `palette_sel` stays at 0 and the row never moves).
    shadow.rest.palette_sel = global.palette_sel;
    shadow.rest.pending_steer_sel = global.pending_steer_sel;
    shadow.rest.pending_steer_focus = global.pending_steer_focus;

    // Staged composer attachments (ingested daemon-side via path-paste / clipboard /
    // @-picker). The `[Image #N]` marker text already arrives in `input`; mirror the
    // attachment RECORDS too so the shadow composer matches the daemon's exactly.
    // Lives on the foreground session (alongside `input`) now.
    shadow.rest.fg_mut().pending_attachments = global.pending_attachments;
    // The precomputed `@`-file palette (the daemon ran `dir_cache.search` on its
    // index). The client's reconstructed `dir_cache` is empty, so the unmodified
    // file-palette view renders this projected list instead (see
    // `view::chat::render_file_palette`). `None` when the composer isn't on an
    // `@token`; seeding it every snapshot (including with `None`) means a stale list
    // never lingers after the `@token` is completed/cleared.
    shadow.rest.file_palette = global.file_palette;

    // Re-anchor the comet clock from the projected elapsed-ms (authoritative for
    // this snapshot). `work_since = now - elapsed` makes the status shimmer animate
    // from the SAME phase + elapsed-seconds the daemon is at, rather than restarting
    // at 0 each snapshot. `None` (idle) clears it. This REPLACES the old derive-from-
    // working-flag reconcile on the snapshot path; the delta path still reconciles
    // approximately (a working flip there means work just began, so `now` is right).
    shadow.rest.work_since = global
        .work_elapsed_ms
        .map(|ms| Instant::now() - Duration::from_millis(ms));

    // The committed history may have changed wholesale; drop the rendered-lines
    // cache so the next draw rebuilds it against the new messages.
    shadow.rest.transcript_cache.borrow_mut().blocks.clear();

    // Mode: reconstruct from the pure-data `ModeSnapshot` into REAL mode state so the
    // unmodified `view::draw` renders every screen faithfully — the client never
    // mutates these (input is forwarded), it only needs enough to DRAW. Chat is
    // payload-free. The QuitConfirm overlay is special-cased so the client can ALSO
    // intercept its lifecycle keys ([d] detach / [k] close-window) locally (see
    // `render_loop`). With stage 3 EVERY variant carries its payload, so nothing falls
    // back to a blank Chat render any more.
    //
    // The `/usage` dashboard is special: its numbers come from the daemon's ledger,
    // which the client cannot read, so the projection carries the pre-fetched data —
    // seed `rest.usage_data` from it so the unmodified dashboard renders DB-free.
    // Clear it first so a stale projection never lingers into the next non-Usage mode.
    shadow.rest.usage_data = None;
    // Mode lives on the shadow's FOREGROUND session now (C3), reached via `set_mode` (which
    // borrows `shadow.rest`). Several arms ALSO write `shadow.rest.*` (the Agents catalogue,
    // the Usage `usage_data`), which would overlap a direct `*shadow.mode_mut() = …` borrow.
    // So build the mode into a local — the arms keep their `shadow.rest` writes — then store
    // it onto the foreground session with `set_mode`.
    let new_mode = match global.mode {
        ModeSnapshot::Onboard(o) => Mode::Onboard(Box::new(shadow_onboard(*o))),
        ModeSnapshot::OnboardProvider(o) => {
            Mode::OnboardProvider(Box::new(shadow_onboard_provider(*o)))
        }
        ModeSnapshot::KeyInput(f) => Mode::KeyInput(shadow_key_input(f)),
        ModeSnapshot::SessionPicker(p) => Mode::SessionPicker(shadow_picker(p)),
        ModeSnapshot::SessionHub(h) => Mode::SessionHub(Box::new(shadow_session_hub(h))),
        ModeSnapshot::Chat => Mode::Chat,
        ModeSnapshot::Loading(s) => Mode::Loading(shadow_loading(s)),
        ModeSnapshot::Settings(s) => Mode::Settings(Box::new(shadow_settings(*s))),
        ModeSnapshot::Agents(a) => {
            // Seed the shadow config's KEYLESS catalogue so the agents view resolves
            // the model label (`name @ provider`) off `rest.config`, exactly as the
            // daemon does — without any API key (the reconstructed providers carry an
            // empty `api_key`; the client only resolves labels, never sends a request).
            shadow.rest.config.models = a
                .catalogue_models
                .iter()
                .map(|m| ModelEntry {
                    uuid: m.uuid.clone(),
                    name: m.name.clone(),
                    model_id: m.model_id.clone(),
                    provider_uuid: m.provider_uuid.clone(),
                    ..ModelEntry::default()
                })
                .collect();
            shadow.rest.config.providers = a
                .catalogue_providers
                .iter()
                .map(|p| ProviderConn {
                    uuid: p.uuid.clone(),
                    name: p.name.clone(),
                    endpoint: p.endpoint.clone(),
                    ..ProviderConn::default()
                })
                .collect();
            Mode::Agents(Box::new(shadow_agents(*a)))
        }
        ModeSnapshot::Mcp(m) => Mode::Mcp(Box::new(shadow_mcp(*m))),
        ModeSnapshot::Extensions(e) => Mode::Extensions(Box::new(shadow_extensions(*e))),
        ModeSnapshot::ExtScreen(s) => Mode::ExtScreen(Box::new(shadow_ext_screen(*s))),
        ModeSnapshot::ExtStore(s) => Mode::ExtStore(Box::new(shadow_ext_store(*s))),
        ModeSnapshot::Bash(b) => Mode::Bash(Box::new(shadow_bash(*b))),
        ModeSnapshot::Todo(t) => Mode::Todo(Box::new(shadow_todo(*t))),
        ModeSnapshot::Attachments(a) => Mode::Attachments(Box::new(shadow_attachments(*a))),
        ModeSnapshot::Notifications(n) => Mode::Notifications(n),
        ModeSnapshot::Help(h) => Mode::Help(Box::new(shadow_help(*h))),
        ModeSnapshot::Skill(s) => Mode::Skill(Box::new(shadow_skill_cmd(*s))),
        ModeSnapshot::Remote(s) => Mode::Remote(Box::new(shadow_remote(*s))),
        ModeSnapshot::Effort(e) => Mode::Effort(Box::new(shadow_effort(e))),
        ModeSnapshot::Model(m) => Mode::Model(Box::new(shadow_model_cmd(*m))),
        ModeSnapshot::Usage(u) => {
            let UsageSnapshot {
                view,
                range,
                metric,
                data,
                ..
            } = *u;
            shadow.rest.usage_data = Some(data);
            Mode::Usage(Box::new(shadow_usage_nav(&view, &range, &metric)))
        }
        ModeSnapshot::MessageRewind(rw) => Mode::MessageRewind(Box::new(shadow_rewind(rw))),
        ModeSnapshot::QuitConfirm {
            working,
            total,
            selected,
        } => {
            // Rebuild the overlay state and restore the daemon-owned focus index.
            // `new` defaults `selected` to 2 (the safe cancel); overwrite it with the
            // projected value so arrow/Tab navigation — which mutates `selected` on the
            // daemon — is reflected on the next frame. `button_rects` stays default
            // (Rect::ZERO); the client's draw recomputes the hit-boxes every frame.
            let mut st = QuitConfirmState::new(working, total);
            st.selected = selected;
            Mode::QuitConfirm(Box::new(st))
        }
    };
    // Apply the rebuilt mode onto the shadow's foreground session (the snapshot's mode is
    // the daemon's foreground-session mode, projected at `fg().mode`; C3).
    shadow.set_mode(new_mode);

    // NOTE: the comet clock (`work_since`) was already set authoritatively from the
    // snapshot's `work_elapsed_ms` above, so it is deliberately NOT reconciled here
    // (re-deriving would discard the precise daemon-anchored phase).
}

/// Apply one incremental [`StateDelta`] to the shadow in place.
///
/// Returns `true` if the shadow changed. Session-scoped deltas resolve their target
/// by stable id (never index); an unknown id is a harmless no-op (the next Snapshot
/// reconciles). The differ only emits these for high-frequency per-tick changes;
/// anything structural (history, tokens, approval, sub-agents, the session set)
/// arrives as a full Snapshot instead (see `ipc::snapshot::diff`).
pub(super) fn apply_delta(shadow: &mut AppState, delta: StateDelta) -> FrameEffect {
    match delta {
        // Stream tokens / reasoning: light-only — GUI must NOT rebuild transcript Snapshot.
        StateDelta::TokenAppended { session_id, text } => {
            if let Some(rt) = session_by_id_mut(shadow, &session_id) {
                // A token before any `streaming` buffer means the daemon went
                // None -> Some("…") this turn (the differ treats None/Some("") alike);
                // initialise the buffer so the append lands.
                rt.streaming.get_or_insert_with(String::new).push_str(&text);
                return FrameEffect::light();
            }
            FrameEffect::none()
        }
        StateDelta::ReasoningAppended { session_id, text } => {
            if let Some(rt) = session_by_id_mut(shadow, &session_id) {
                rt.stream_reasoning.push_str(&text);
                return FrameEffect::light();
            }
            FrameEffect::none()
        }
        // Status line text is TUI chrome; GUI Status envelope uses waiting/tokens/toast.
        // Treat as light so we still re-emit Status if needed without full Snapshot.
        StateDelta::StatusChanged { session_id, text } => match session_id {
            None => {
                shadow.rest.fg_mut().status = text;
                FrameEffect::light()
            }
            Some(_) => FrameEffect::none(),
        },
        // Composer input is not on the GUI Snapshot path (React owns the draft).
        StateDelta::InputChanged { text, cursor } => {
            let fg = shadow.rest.fg_mut();
            fg.input = text;
            fg.cursor = cursor.min(fg.input.chars().count());
            FrameEffect::light()
        }
        StateDelta::ScrollChanged { .. } => FrameEffect::none(),
        // Only sent to clients that opt in with `SetProgressDeltas`; this shadow never does.
        StateDelta::SessionProgress { .. } => FrameEffect::none(),
        // working flag → Status envelope only.
        StateDelta::SessionStatusChanged {
            session_id,
            working,
            finished_unseen,
        } => {
            if let Some(rt) = session_by_id_mut(shadow, &session_id) {
                rt.waiting = working;
                rt.finished_unseen = finished_unseen;
                reconcile_work_clock(shadow);
                return FrameEffect::light();
            }
            FrameEffect::none()
        }
        StateDelta::ForegroundChanged { session_id } => {
            if let Some(idx) = shadow.rest.sessions.iter().position(|s| s.id == session_id) {
                shadow.rest.foreground = idx;
                shadow.rest.transcript_cache.borrow_mut().blocks.clear();
                reconcile_work_clock(shadow);
                return FrameEffect::full();
            }
            FrameEffect::none()
        }
        StateDelta::SessionAdded(snap) => {
            if !shadow.rest.sessions.iter().any(|s| s.id == snap.id) {
                shadow.rest.sessions.push(shadow_session_runtime(&snap));
                shadow.rest.transcript_cache.borrow_mut().blocks.clear();
                reconcile_work_clock(shadow);
                return FrameEffect::full();
            }
            FrameEffect::none()
        }
        // The three `session_patch` deltas: this shadow never opts in, so it never
        // receives them, but folds them faithfully anyway.
        StateDelta::SessionPatch(patch) => apply_session_patch(shadow, *patch),
        StateDelta::SubagentToken {
            session_id,
            id,
            text,
        } => {
            if let Some(rt) = session_by_id_mut(shadow, &session_id) {
                if let Some(agent) = rt.subagents.iter_mut().find(|a| a.id == id) {
                    agent.live_text.push_str(&text);
                    return FrameEffect::light();
                }
            }
            FrameEffect::none()
        }
        StateDelta::GlobalPatch(patch) => {
            let GlobalPatch {
                palette_sel,
                file_palette,
                command_palette: _,
                pending_attachments,
                subagents_open,
                subagent_sel,
                agent_viewer,
                // Client-owned, as on the Snapshot path.
                agent_viewer_scroll: _,
                agent_viewer_follow: _,
                pending_steer_sel,
                pending_steer_focus,
            } = *patch;
            if shadow.rest.agent_viewer != agent_viewer {
                shadow.rest.agent_viewer_scroll = 0;
                shadow.rest.agent_viewer_follow = true;
            }
            shadow.rest.agent_viewer = agent_viewer;
            shadow.rest.subagents_open = subagents_open;
            shadow.rest.subagent_sel = subagent_sel;
            shadow.rest.palette_sel = palette_sel;
            shadow.rest.pending_steer_sel = pending_steer_sel;
            shadow.rest.pending_steer_focus = pending_steer_focus;
            shadow.rest.fg_mut().pending_attachments = pending_attachments;
            shadow.rest.file_palette = file_palette;
            FrameEffect::full()
        }
        StateDelta::Toast {
            session,
            id,
            kind,
            text,
        } => {
            shadow.rest.fg_mut().toast_session = session;
            shadow.rest.fg_mut().toast_event_id = id;
            shadow.rest.fg_mut().toast =
                Some((text, Instant::now() + TOAST_TTL, toast_kind(&kind)));
            FrameEffect::light()
        }
    }
}

/// Fold a [`SessionPatch`] into the shadow session it names: replace the small
/// per-session fields, and rebuild the sub-agent rows (when sent) the way the Snapshot
/// path does while keeping each agent's existing body unless the patch supplies one.
fn apply_session_patch(shadow: &mut AppState, patch: SessionPatch) -> FrameEffect {
    let Some(rt) = session_by_id_mut(shadow, &patch.session_id) else {
        return FrameEffect::none();
    };
    let SessionPatch {
        session_id,
        name,
        cwd,
        // The shadow's `waiting` mirrors the composite `working` flag, which rides
        // `SessionStatusChanged`; the projection's own `waiting` has no shadow slot.
        waiting: _,
        awaiting_approval,
        approval_reason,
        pending_tool_calls,
        tool_idx,
        subagents,
        subagent_bodies,
        pending_subagents,
        bash_jobs,
        resolved_model_id,
        effort,
        loaded_skill_names,
        model_routes,
        pending_steer,
        pending_steer_attachments,
        plan_todos,
        file_changes,
        sdlc_phase,
        sdlc_goal,
        sdlc_branch,
        sdlc_open,
        sdlc_sealed,
    } = patch;
    // Reuse the Snapshot-path reconstruction for every list field: project the patch as
    // a body-free session and lift the rebuilt fields off it.
    let built = shadow_session_runtime(&SessionSnapshot {
        id: session_id,
        turn: None,
        name,
        cwd,
        messages: Vec::new(),
        committed_reasoning: Vec::new(),
        messages_base: 0,
        messages_total: 0,
        history_epoch: 0,
        streaming: None,
        stream_reasoning: String::new(),
        tokens_in: 0,
        tokens_out: 0,
        cost: 0.0,
        tokens_cached: 0,
        context_usage: None,
        waiting: false,
        awaiting_approval,
        approval_reason,
        pending_tool_calls,
        tool_idx,
        working: false,
        finished_unseen: false,
        subagents: Vec::new(),
        pending_subagents,
        resolved_model_id,
        effort,
        loaded_skill_names,
        model_routes,
        pending_steer,
        pending_steer_attachments,
        bash_jobs,
        file_changes,
        plan_todos,
        sdlc_phase,
        sdlc_goal,
        sdlc_branch,
        sdlc_open,
        sdlc_sealed,
    });
    if let (Some(session), Some(from)) = (rt.session.as_mut(), built.session.as_ref()) {
        session.name = from.name.clone();
        session.settings.name = from.settings.name.clone();
        session.settings.model = from.settings.model.clone();
    }
    rt.active_cwd = built.active_cwd;
    rt.awaiting_approval = built.awaiting_approval;
    rt.approval_reason = built.approval_reason;
    rt.pending_tool_calls = built.pending_tool_calls;
    rt.tool_idx = built.tool_idx;
    rt.projected_loaded_skill_names = built.projected_loaded_skill_names;
    rt.model_routes = built.model_routes;
    rt.pending_subagents = built.pending_subagents;
    rt.bash_jobs = built.bash_jobs;
    rt.file_changes = built.file_changes;
    rt.plan_todos = built.plan_todos;
    rt.pending_steer = built.pending_steer;
    rt.sdlc_phase = built.sdlc_phase;
    rt.sdlc_branch = built.sdlc_branch;
    rt.sdlc_goal = built.sdlc_goal;
    rt.sdlc_open = built.sdlc_open;
    rt.sdlc_sealed = built.sdlc_sealed;
    if let Some(rows) = subagents {
        let mut old = std::mem::take(&mut rt.subagents);
        rt.subagents = rows
            .iter()
            .map(|row| {
                let mut agent = shadow_subagent(row);
                if let Some(prev) = old.iter_mut().find(|a| a.id == row.id) {
                    agent.messages = std::mem::take(&mut prev.messages);
                    agent.transcript = std::mem::take(&mut prev.transcript);
                }
                agent
            })
            .collect();
    }
    for body in subagent_bodies {
        if let Some(agent) = rt.subagents.iter_mut().find(|a| a.id == body.id) {
            let mut messages = body.messages;
            for (i, msg) in messages.iter_mut().enumerate() {
                if let Some(Some(reasoning)) = body.committed_reasoning.get(i) {
                    msg.reasoning = Some(reasoning.clone());
                }
            }
            agent.messages = messages;
        }
    }
    reconcile_work_clock(shadow);
    FrameEffect::full()
}

/// Find a shadow session runtime by its stable id (mutable).
pub(super) fn session_by_id_mut<'a>(
    shadow: &'a mut AppState,
    id: &str,
) -> Option<&'a mut SessionRuntime> {
    shadow.rest.sessions.iter_mut().find(|s| s.id == id)
}

/// Re-derive the local "comet" animation clock from the FOREGROUND session's working
/// state, mirroring the rising/falling-edge reconcile the daemon/TUI loop does.
///
/// The status-line shimmer renders only when `work_since` is set. The daemon's own
/// `work_since` is daemon-local and not projected (it's a pure animation clock), so
/// the client maintains its own: set it the moment the foreground session is working
/// (and not paused for approval) and it isn't already running; clear it the moment
/// work ends or an approval prompt takes over.
pub(super) fn reconcile_work_clock(shadow: &mut AppState) {
    let fg = shadow.rest.fg();
    let shimmer = fg.waiting && !fg.awaiting_approval;
    if shimmer {
        if shadow.rest.work_since.is_none() {
            shadow.rest.work_since = Some(Instant::now());
        }
    } else {
        shadow.rest.work_since = None;
    }
}

#[cfg(test)]
mod patch_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use crate::app::mode::Mode;
    use crate::dto::chat::{ChatMessage, Role};
    use crate::ipc::proto::{SubAgentSnapshot, SubagentBody};

    fn agent(id: usize, messages: Vec<ChatMessage>) -> SubAgentSnapshot {
        SubAgentSnapshot {
            id,
            name: "general".into(),
            label: "task".into(),
            status: "running".into(),
            detached: false,
            blocking: false,
            steps: 1,
            transcript: vec!["t".into()],
            messages,
            live_text: "live".into(),
            committed_reasoning: Vec::new(),
            messages_base: 0,
        }
    }

    #[test]
    fn shadow_folds_patch_deltas() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let _guard = runtime.enter();
        let mut shadow = AppState::new(Mode::Chat);
        let mut snap = crate::ipc::snapshot::build_snapshot(&AppState::new(Mode::Chat));
        let id = snap.sessions[0].id.clone();
        snap.sessions[0].subagents = vec![agent(4, vec![ChatMessage::new(Role::User, "kept")])];
        apply_snapshot(&mut shadow, snap);

        let mut row = agent(4, Vec::new());
        row.steps = 5;
        row.transcript.clear();
        let patch = SessionPatch {
            session_id: id.clone(),
            name: "renamed".into(),
            cwd: "/w".into(),
            awaiting_approval: true,
            tool_idx: 2,
            subagents: Some(vec![row, agent(5, Vec::new())]),
            pending_steer: vec!["next".into()],
            sdlc_open: Some(3),
            ..SessionPatch::default()
        };
        assert!(apply_delta(&mut shadow, StateDelta::SessionPatch(Box::new(patch))).snapshot);
        let rt = shadow.rest.fg();
        assert!(rt.awaiting_approval && rt.tool_idx == 2 && rt.sdlc_open == Some(3));
        assert_eq!(rt.session.as_ref().unwrap().name, "renamed");
        assert_eq!(rt.pending_steer.len(), 1);
        assert_eq!(rt.subagents.len(), 2);
        assert_eq!(rt.subagents[0].messages[0].content, "kept", "body kept without a new one");
        assert_eq!(rt.subagents[0].transcript, vec!["t".to_string()]);

        let patch = SessionPatch {
            session_id: id.clone(),
            subagent_bodies: vec![SubagentBody {
                id: 5,
                messages_base: 9,
                messages: vec![ChatMessage::new(Role::Assistant, "new")],
                committed_reasoning: vec![Some("why".into())],
            }],
            ..SessionPatch::default()
        };
        apply_delta(&mut shadow, StateDelta::SessionPatch(Box::new(patch)));
        let five = &shadow.rest.fg().subagents[1];
        assert_eq!(five.messages[0].content, "new");
        assert_eq!(five.messages[0].reasoning.as_deref(), Some("why"));

        let effect = apply_delta(&mut shadow, StateDelta::SubagentToken { session_id: id, id: 5, text: "+".into() });
        assert!(effect.visual && !effect.snapshot);
        assert_eq!(shadow.rest.fg().subagents[1].live_text, "live+");

        let global = GlobalPatch { palette_sel: 3, agent_viewer: Some(1), ..GlobalPatch::default() };
        assert!(apply_delta(&mut shadow, StateDelta::GlobalPatch(Box::new(global))).snapshot);
        assert_eq!((shadow.rest.palette_sel, shadow.rest.agent_viewer), (3, Some(1)));
    }
}
