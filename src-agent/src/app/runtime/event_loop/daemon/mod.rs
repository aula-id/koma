//! Headless daemon event loop — the `koma --daemon` core.
//!
//! [`daemon_loop`] mirrors the STRUCTURE of [`super::run_loop`] but with the
//! terminal stripped: no `terminal.draw(...)`, no crossterm input poll/read, no
//! `/select` copy mode. Per tick it does exactly the render-agnostic half of the
//! interactive loop — [`super::sessions::service_all_sessions`] (advance every
//! session's turn) + [`super::global::service_global`] (every global drain) —
//! then drives the [`DaemonHub`]: it drains inbound client messages (register /
//! attach / detach / resync / control) and STREAMS render-state to every attached
//! client as seq-tagged [`DaemonFrame`]s. Sharing `service_all_sessions` +
//! `service_global` is what keeps the daemon and the TUI client from ever diverging
//! on runtime behaviour; sharing [`crate::ipc::snapshot::build_snapshot`] is what
//! keeps their RENDER state from diverging.
//!
//! # Sync-loop bridge (critique #1)
//!
//! This loop is SYNCHRONOUS (it `try_recv`s, it `thread::sleep`s) — it is NOT
//! rewritten async. The eventual socket server runs per-client tokio tasks on the
//! existing runtime; those tasks talk to THIS loop over plain `std::sync::mpsc`
//! channels carried by [`DaemonHub`]: client messages arrive on `msg_rx` (drained
//! here each tick, exactly like a session's `active_rx`), and per-client frame
//! senders are enrolled into `clients` (each per-client task holds the matching
//! receiver and writes frames to its socket). The accept loop that produces those
//! tasks lands in daemon stage 5; this stage proves the hub EMITS correct seq'd
//! frames (snapshot on attach, deltas thereafter) — exercised by the unit test at
//! the bottom of this module, which drives the hub with no socket at all.
//!
//! # Frame seq + gap recovery (critique #4)
//!
//! Every emitted [`DaemonFrame`] carries a monotonic `seq` (bumped once per frame).
//! A client detecting a gap replies [`ClientRequest::Resync`]; the daemon answers a
//! fresh full [`crate::ipc::proto::DaemonEvent::Snapshot`] so the shadow rebuilds.
//!
//! # Atomic attach (critique #2)
//!
//! A client's frame channel is enrolled NOT-yet-attached; it becomes delta-eligible
//! ONLY in the same tick its `Attach` is handled, where the snapshot is built AND
//! sent AND the client flipped to attached together. So no delta can be born in the
//! gap between building a client's snapshot and that client going live.
//!
//! # Single-writer (DECISIONS)
//!
//! The FIRST enrolled client is the controller; later ones are read-only observers.
//! A mutating request from an observer is rejected with
//! [`crate::ipc::proto::DaemonEvent::Error`]; read-only requests (Attach / Resync /
//! Detach / ListSessions) are honoured for everyone.
//!
//! # Lifecycle (daemon stage 10)
//!
//! The loop self-exits when EVERY session is CLOSED (tombstoned via
//! [`ClientRequest::QuitSession`] or a forwarded `/quit` kill-all) AND no client is
//! enrolled, sustained for [`SELF_EXIT_GRACE_TICKS`] consecutive ticks (~1s grace, so
//! a momentary lull never reaps it). A session is closed by TOMBSTONE — a `closed`
//! marker on its [`crate::app::state::SessionRuntime`] slot, NEVER a `Vec::remove`:
//! `service_session` indexes the sessions Vec by position ~40x/tick, so a remove would
//! shift every later index and silently cross-wire in-flight async. Right before the
//! exit unlinks the socket it ACCEPT-DRAINs (re-checks "no client" after draining the
//! bridge) so a client connecting during the grace window aborts the exit. SIGTERM/
//! SIGINT and a controller's `QuitDaemon` remain as the explicit stop paths.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app::state::AppState;
use crate::service::openrouter::OpenRouterClient;

use super::global::{has_running_subagents, service_global};
use super::sessions::service_all_sessions;
use crate::app::runtime::stream::deny_all_pending;

pub(in crate::app::runtime) use hub::DaemonHub;
pub(crate) use hub::HubInbound;

mod hub;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

/// Number of consecutive QUALIFYING ticks (all sessions quiesced AND no client)
/// required before the daemon self-exits (daemon stage 10). At the idle 100ms
/// cadence this is ~1s of sustained quiet — a grace window so a momentary lull
/// (a session closed but a client about to attach, or a `/new` mid-flight) does
/// NOT reap the daemon. The counter resets to 0 the instant a session is live-
/// working again or a client is enrolled.
const SELF_EXIT_GRACE_TICKS: u32 = 10;

/// How long a session may stay PARKED on tool-approval while DETACHED (no client
/// attached) before the daemon AUTO-DENIES the pending risky call(s) (daemon stage
/// 11, item 1). Rationale (critique): an immortal parked daemon holding a session
/// lock with no operator on the wire is strictly worse than a denied tool — the deny
/// keeps the conversation API-valid and lets the session go idle so the daemon can
/// eventually self-exit and release its lock. The window is generous (30 min) so an
/// operator who merely stepped away has ample time to reattach and answer; while a
/// client IS attached the timer never runs (it is cleared on attach), so an attached
/// operator can leave an approval pending indefinitely — that is the intended
/// pause-till-reattach. Measured from `SessionRuntime::park_started_at`, stamped the
/// first detached+awaiting tick.
const APPROVAL_PARK_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// True when every session is CLOSED (tombstoned) — the "nothing left to run" half
/// of the self-exit condition (daemon stage 10). The documented contract
/// ([`crate::ipc::proto::ClientRequest::Detach`]) is that the daemon self-exits only
/// when ZERO sessions AND no client remain; in the tombstone model a closed session
/// IS the daemon's notion of a removed session (the slot lingers only so positions
/// never shift), so "zero sessions" == "every session closed".
///
/// It deliberately does NOT use `sessions.is_empty()`: the Vec still HOLDS tombstoned
/// slots, so an empty check would never fire. It also does NOT self-exit on a merely
/// IDLE-but-live session — a user who detached a still-open session expects it to
/// persist for the next attach; only an explicit close (per-session quit or kill-all)
/// tombstones it. An empty `sessions` (defensive — there is always >=1) counts as
/// all-closed.
fn all_sessions_closed(state: &AppState) -> bool {
    state.rest.sessions.iter().all(|s| s.closed)
}

/// Drive the DETACHED-approval park timer for every live session and AUTO-DENY any
/// that has been parked-on-approval too long with no operator on the wire (daemon
/// stage 11, item 1). Called once per tick AFTER `drain_inbound` (so a same-tick
/// attach / approve / deny is already reflected) and BEFORE `stream_deltas` (so an
/// auto-deny folds into this tick's frames).
///
/// `client_attached` is `hub.client_count() > 0`. Per live (non-closed) session:
/// - PARKED + DETACHED (`awaiting_approval && !client_attached`): stamp
///   `park_started_at` on the first such tick; once `Instant::elapsed()` crosses
///   [`APPROVAL_PARK_TIMEOUT`], answer the pending risky call(s) as DENIED via the
///   shared [`deny_all_pending`] path — which keeps the conversation API-valid (no
///   dangling `tool_call` ids), resets the agentic machine, clears `awaiting_approval`
///   (so the session goes idle), and tears down any sub-agents — then clear the timer.
/// - NOT parked, OR a client is attached: clear `park_started_at`. An attached client
///   waits for its operator indefinitely (no timeout), so the timer must not run while
///   attached; clearing also restarts the grace from zero on the next detach, so an
///   operator who reattaches then leaves again gets a full fresh window.
///
/// Returns `true` if any session was auto-denied (so the caller flags the loop dirty,
/// purely for symmetry with the other servicers — headless, nothing is drawn).
fn service_approval_park_timeouts(state: &mut AppState, client_attached: bool) -> bool {
    let mut denied_any = false;
    let now = Instant::now();
    // Index-based throughout (no long-lived `&mut` session borrow) so the auto-deny
    // branch can re-borrow `state` for `deny_all_pending` with no borrow-checker
    // gymnastics. Each arm touches only `sessions[idx]` (or hands `idx` to the deny).
    for idx in 0..state.rest.sessions.len() {
        if state.rest.sessions[idx].closed {
            continue;
        }
        let parked_detached = state.rest.sessions[idx].approval_parked() && !client_attached;
        if !parked_detached {
            // Not parked, or a client is attached → no timeout; reset the clock.
            state.rest.sessions[idx].park_started_at = None;
            continue;
        }
        // Detached + parked: start (or keep) the timer, then check expiry. `Instant`
        // is `Copy`, so this reads out the (possibly just-stamped) start instant.
        let started = *state.rest.sessions[idx].park_started_at.get_or_insert(now);
        if now.duration_since(started) >= APPROVAL_PARK_TIMEOUT {
            // Auto-deny via the shared deny path (keeps every tool_call id answered, so
            // the conversation stays API-valid). `deny_all_pending` clears
            // `awaiting_approval`; clear the timer too so a fresh park (should the model
            // somehow re-enter approval) re-stamps from now.
            if state.rest.sessions[idx].awaiting_approval {
                deny_all_pending(
                    state,
                    idx,
                    "auto-denied: approval request timed out while detached",
                );
            } else {
                state.rest.sessions[idx].deny_all_subagent_approvals(
                    "auto-denied: approval request timed out while detached",
                );
            }
            state.rest.sessions[idx].park_started_at = None;
            denied_any = true;
        }
    }
    denied_any
}

/// True when the daemon has NO self-advancing work to do this tick — every live
/// session is either idle or PARKED on tool-approval, no global async (catalogue
/// fetch / loading splash / running sub-agent) is in flight, AND (when any session
/// is parked) no client is attached (daemon stage 11, item 2). In that state the
/// only thing that could change is an operator's approve — which, while DETACHED,
/// can't arrive — so the loop should nap on the SLOW idle cadence instead of spinning
/// the busy 8ms tick.
///
/// "Self-advancing work" is anything that progresses on its own via an async channel:
/// a live stream, a parked deferred tool-task / sub-agent lane, a running sub-agent,
/// or a pending catalogue/loading transition. `awaiting_approval` is the ONE working
/// state that does NOT self-advance (it needs an external answer), so it does NOT
/// count as busy here. While a client IS attached, a parked session keeps the FAST
/// cadence (caller handles that) so a reattached operator's approve is processed
/// with minimal latency.
fn all_idle_or_parked_detached(state: &AppState, client_attached: bool) -> bool {
    // Any global async work pending → not quiescent. The loading-splash check is
    // per-SESSION now (C3): mode lives on each session, and this runs OUTSIDE any client
    // bracket (so the transient foreground cursor is stale scratch). A Loading session
    // ANYWHERE self-advances (its splash ticks + flips to Chat on warm-complete), so keep
    // the fast cadence whenever ANY session is Loading — not just the foreground's mode.
    let any_loading = state
        .rest
        .sessions
        .iter()
        .any(|s| matches!(s.mode, crate::app::mode::Mode::Loading(_)));
    if state.rest.catalogue_pending.is_some()
        || any_loading
        || has_running_subagents(state)
        || state.rest.oauth_rx.is_some()
    {
        return false;
    }
    // Any live session doing self-advancing work (anything working that ISN'T merely
    // awaiting approval) → not quiescent.
    let any_progressing = state
        .rest
        .sessions
        .iter()
        .any(|s| !s.closed && s.is_working() && !s.awaiting_approval);
    if any_progressing {
        return false;
    }
    // Here: nothing is self-advancing. If a client is attached AND a session is parked
    // on approval, keep fast (responsive approve); otherwise (detached, or fully idle)
    // we can nap slow.
    if client_attached
        && state
            .rest
            .sessions
            .iter()
            .any(|s| !s.closed && s.awaiting_approval)
    {
        return false;
    }
    true
}

/// The headless daemon loop. Each tick services every session + every global
/// concern, drives the hub (drain inbound requests + apply mutations + stream
/// deltas), then sleeps on the adaptive cadence. No terminal, no input, no draw.
///
/// Returns on ANY shutdown trigger so the caller's teardown (release every session
/// lock, drop the runtime, unlink socket + pidfile) runs:
/// 1. a controller sends [`ClientRequest::QuitDaemon`] (the hub latches its own
///    flag, observed via [`DaemonHub::should_shutdown`]), or
/// 2. the process receives SIGTERM/SIGINT — the signal task (installed in
///    [`super::super::run_daemon`]) flips `shutting_down`, which this loop polls
///    each tick. The loop stays SYNCHRONOUS: the async signal task only sets the
///    atomic; no awaiting happens in the loop body, or
/// 3. SELF-EXIT (daemon stage 10): every session is CLOSED (tombstoned) AND no
///    client is enrolled, sustained for [`SELF_EXIT_GRACE_TICKS`] CONSECUTIVE ticks
///    (a ~1s grace window so a momentary lull never reaps the daemon). The grace
///    counter resets the instant any session is live OR a client is enrolled. Right
///    before committing to the self-exit the loop does an ACCEPT-DRAIN re-check
///    (critique #3): it drains the bridge once more and re-tests "no client", so a
///    client that connected DURING the grace window aborts the exit rather than being
///    left with a half-open socket.
///
/// `/quit` `[k]` (item 4): the CLIENT (`--attach`) and the LOCAL TUI now DIVERGE — `[k]`
/// is PER-WINDOW for a client (C4) but whole-process for the lone local TUI:
///   - CLIENT: `handle_quit_confirm_key`'s `[k]` does NOT forward a `SendKey` and does
///     NOT send `QuitDaemon` (that would wrongly kill other windows). It sends
///     [`ClientRequest::QuitSession`] of THIS client's foreground session — the same
///     per-session tombstone path `/quit`-a-single-session uses (the hub `close()`s that
///     session + `repoint_foreground_off_closed` fixes every other client's pointer) —
///     then [`ClientRequest::Detach`] to exit this one client. Other windows + their
///     sessions keep running; the daemon self-exits later via the grace timer (3) ONLY
///     once nothing is left. A daemon-wide teardown stays reachable solely via the
///     explicit controller-only [`ClientRequest::QuitDaemon`] (trigger 1 above), never
///     from `[k]`.
///   - LOCAL TUI: there is no IPC; the forwarded-key story does not apply. The `[k]` key
///     runs through `handle_key` -> `QuitKillAll` -> `handle_quit_kill_all`, which sets
///     `state.rest.should_quit`. In the standalone `run_loop` that simply breaks the loop
///     and the process exits (one window, so "close window (quit)" == quit koma). NOTE: in
///     PRACTICE no client reaches `handle_quit_kill_all`/`handle_quit_detach` today (both
///     are intercepted client-side per the bullet above), so the `should_quit` sweep BELOW
///     fires ONLY via the landing/onboarding chokepoint in `request_quit` (a fresh daemon
///     sitting in `Mode::Onboard`/`OnboardProvider`/first-run `KeyInput`) — but the sweep
///     itself is written generically: ANY future daemon-side path that sets `should_quit`
///     gets the SAME real-shutdown treatment, not just that one caller.
///
/// `shutting_down` is the process-level (signal-driven) stop flag; it is ORed with
/// the hub's client-driven `QuitDaemon` flag so either path tears down identically.
/// The daemon-selftest passes a never-set flag (signals don't apply there).
///
/// `client` is `&mut` both to match `service_*`'s signature (a debounced catalogue
/// fetch can replace the keyless client) AND so a controller's mutating request can
/// rebuild it at a session boundary (e.g. `/new`, a foreground switch).
pub(in crate::app::runtime) fn daemon_loop(
    state: &mut AppState,
    client: &mut Option<Arc<OpenRouterClient>>,
    handle: &tokio::runtime::Handle,
    hub: &mut DaemonHub,
    shutting_down: &Arc<AtomicBool>,
) {
    // Consecutive qualifying ticks toward self-exit (all closed AND no client). Reset
    // to 0 whenever a session is live or a client is enrolled (daemon stage 10).
    let mut quiesce_ticks: u32 = 0;

    loop {
        // 0. Refresh the per-tick VIEWED set (C2) from the hub BEFORE servicing sessions:
        //    the UUIDs every attached client currently views. `service_all_sessions` runs
        //    OUTSIDE any client bracket, so `state.rest.foreground` is stale scratch there;
        //    its per-session gates (background-finish toast, finished-unseen clear, harness
        //    toast, stream-start status) test `viewed_sessions` instead. A session viewed
        //    by NOBODY behaves as a pure background session.
        hub.refresh_viewed_sessions(state);

        // 1. Service EVERY session: drain each session's stream / tool-task /
        //    sub-agent channels and advance its turn. Identical to the TUI loop —
        //    the `dirty` return is irrelevant headless (nothing is drawn). Closed
        //    sessions are skipped inside `service_session`.
        let _ = service_all_sessions(state, client, handle);

        // 2. Service every GLOBAL concern (endpoint/warm/clipboard drains, the
        //    loading-splash state machine, deferred compaction apply, missing-root
        //    warning, comet-shimmer reconcile, toast tick). Same shared call the
        //    TUI loop uses, so the daemon never diverges on global handling.
        let _ = service_global(state, client, handle);

        // 3. Drive the hub: handle inbound client messages (register / attach /
        //    detach / resync / control) — atomically snapshotting each attaching
        //    client in THIS tick AND applying a controller's mutating requests
        //    against state/client via the shared action handlers (including
        //    `QuitSession`, which tombstones one session). Stream AFTER the kill-all
        //    handling below so a closed-state snapshot reflects the tombstones.
        hub.drain_inbound(state, client, handle);
        hub.drain_computer(state);
        hub.drain_screen_browser(state);

        // 3-bis. Reply to any async `ListModels` GET that landed since the last tick with
        //     a seq'd `ModelList` frame to the requesting client (the GUI Connector model
        //     picker). Kept off the per-request path (the fetch is a network GET spawned by
        //     the `ListModels` handler) and routed through `send_to` so the per-client seq
        //     stays gap-free.
        hub.drain_list_models();

        // 3-ter. Same one-shot drain for any async `ListRoutes` GET (the GUI Connector
        //     ModelForm ROUTE picker): turn each landed provider-route list into a seq'd
        //     `ModelRoutes` frame to the requesting client.
        hub.drain_list_routes();

        // 3-quat. Drain the GUI OAuth push outbox (`state.rest.oauth_pushes`), queued by the
        //     `drain_oauth` global drain (run in `service_global` above) as an in-flight
        //     `StartOAuth` login progresses: turn each transition into a seq'd `OAuthState`
        //     frame to the initiating client. Same one-shot pattern as the two drains above —
        //     the flow runs off-thread and can't advance the per-client seq itself.
        hub.drain_oauth_pushes(state);

        // 3-quint. Drain the extension-STORE reply channel (`store_rx`), fed by the async
        //     browse/detail/download tasks the `requests_ext` handlers spawn: turn each landed
        //     browse/detail reply into a seq'd `StoreCatalogue`/`StoreItemDetail` frame, and
        //     finish a downloaded install artifact (verify + unpack + register + spawn) ON the
        //     loop — where it has `&mut state` + the managers. Same one-shot pattern as the
        //     drains above; the network fetch runs off-thread and can't advance the per-client
        //     seq itself.
        hub.drain_store_replies(state, handle);

        // 3-sext. Broadcast the daemon→panel push outbox (`state.rest.ext_panel_pushes`), filled
        //     by the `drain_ext_notifies` global drain (run in `service_global` above) when an
        //     extension sends `panel.push`: fan each queued push out to EVERY attached client as a
        //     seq'd `ExtPanelPush` frame (W8 panel bridge). Unlike the store/oauth drains this is
        //     NOT request-correlated — a panel push has no initiating client — so it goes to all
        //     attached shadows, not one by id. Empty except in the ticks a push lands.
        hub.drain_ext_panel_pushes(state);

        // 3a-pre. `/select` hand-off: a just-drained `/select` slash-command (forwarded
        //     by the controller) set `state.rest.select_pending`. The standalone loop
        //     acts on this every tick by dumping the transcript to its OWN terminal; the
        //     daemon owns no TTY, so instead it signals the CONTROLLER client to run the
        //     dump on its terminal via a one-shot `DaemonEvent::EnterSelect`. Consume the
        //     flag here (right after `drain_inbound`, so it observes a same-tick
        //     `/select`) BEFORE `stream_deltas` — the EnterSelect is a control frame, not
        //     a render delta, and its seq is independent of the snapshot stream.
        hub.drain_select_pending(state);

        // 3a-pre2. `/resume` hand-off (daemon-per-session swapper): a just-drained
        //     `/resume` slash-command (or an `OpenSessionHub` attach-request) set
        //     `state.rest.resume_pending` INSTEAD of building a daemon-side hub mode.
        //     Mirror `/select`: signal the CONTROLLER client to open its OWN local
        //     swapper via a one-shot `DaemonEvent::OpenSwapper`, leaving the daemon's
        //     own mode untouched (it stays in Chat). Consume the flag here, right after
        //     `drain_select_pending`, so it observes a same-tick `/resume` and rides the
        //     same control-frame seam BEFORE `stream_deltas`.
        hub.drain_resume_pending(state);

        // 3a-pre3. `/new` hand-off (daemon-per-session spawn): a just-drained `/new`
        //     slash-command set `state.rest.new_pending = Some(kill)` INSTEAD of creating a
        //     session (a daemon owns ONE session, so `/new` makes another DAEMON — a
        //     client-side act). Mirror `/resume`: signal the CONTROLLER client to spawn +
        //     attach a brand-new session-daemon via a one-shot
        //     `DaemonEvent::NewSession { kill }`, leaving the daemon's own mode untouched (it
        //     stays in Chat, cooking, until the client detaches — plain `/new` — or sends
        //     `QuitDaemon` — `/new kill`). Consume the flag here, right after
        //     `drain_resume_pending`, so it observes a same-tick `/new` and rides the same
        //     control-frame seam BEFORE `stream_deltas`.
        hub.drain_new_pending(state);
        hub.drain_update_pending(state);
        hub.drain_secure_handoff(state);
        hub.drain_ultra_handoff(state);

        // 3a-pre3b. `/remote` hand-off: `Action::RemoteConnect` set
        //     `state.rest.connect_remote_pending = Some(target)` INSTEAD of relying on the
        //     thin-client seeing the transient `connect_remote_target` (which is never
        //     propagated through the snapshot/delta protocol). Mirror `/resume` / `/new`:
        //     signal the CONTROLLER client to connect to a remote host via SSH via a
        //     one-shot `DaemonEvent::ConnectRemote { target }`, leaving the daemon's own
        //     mode untouched (it stays in Chat, cooking). Consume the flag here, right
        //     after `drain_new_pending`, so it rides the same control-frame seam BEFORE
        //     `stream_deltas`.
        hub.drain_connect_remote_pending(state);

        // 3a-pre4. Extension `sessions.switch` hand-off (W7): the grant broker set
        //     `state.rest.ext_switch_pending = Some(uuid)` when a `sessions.switch` targeted a
        //     session THIS daemon does not own (a live LOCAL target took the in-daemon
        //     `handle_live_switch` path instead and never set this). Mirror `/new`: broadcast a
        //     one-shot `DaemonEvent::AttachSession { session_id }` to the ATTACHED clients so
        //     they attach that session's OTHER daemon, leaving this daemon's own mode untouched.
        //     Consume the flag here, right after `drain_new_pending`, so it rides the same
        //     control-frame seam BEFORE `stream_deltas`.
        hub.drain_ext_switch_pending(state);

        // 3a. Daemon-side `should_quit` sweep: `should_quit` means "quit the app",
        //     the same intent the LOCAL standalone TUI honours by breaking `run_loop`
        //     immediately (`event_loop/mod.rs`). The daemon has no loop-break of its
        //     own to reuse — its ONE real termination path is `hub.should_shutdown()`
        //     (checked at 3c below), which a controller's `QuitDaemon` latches — so
        //     this sweep LATCHES THAT SAME FLAG via `hub.request_shutdown()` rather
        //     than merely closing sessions. That makes `should_quit` a genuine quit in
        //     daemon mode too: `request_quit`'s landing/onboarding chokepoint (a fresh,
        //     unconfigured daemon sitting in `Mode::Onboard`/`OnboardProvider`/first-run
        //     `KeyInput`, where `q`/Esc set `should_quit` directly with no QuitConfirm
        //     overlay to intercept) previously left `should_quit` closing sessions with
        //     nothing left to break the loop or unlink the socket, so the client never
        //     saw its attached daemon disconnect and the process lingered forever.
        //     `handle_quit_kill_all`/`handle_quit_detach` (the QuitConfirm overlay's
        //     kill-all/detach choices) also set this flag, but are unreachable here in
        //     practice: an ATTACHED client intercepts `k`/`d`/Enter-on-those-buttons
        //     client-side (`client::input::handle_quit_confirm_key`) and never forwards
        //     them as a `SendKey`, so only `Esc` (→ `QuitCancel`, which does not touch
        //     `should_quit`) reaches the daemon's local `handle_quit_confirm` from a
        //     client today. Clear the flag before latching so a stray re-check this same
        //     tick reads it as already handled.
        if state.rest.should_quit {
            crate::model::store::append_global_error_log(
                "daemon-exit",
                &format!(
                    "door: should_quit sweep → request_shutdown [sessions={}, clients={}]",
                    state.rest.sessions.len(),
                    hub.client_count(),
                ),
            );
            state.rest.should_quit = false;
            hub.request_shutdown();
        }

        // 3a-bis. DETACHED-approval park timeout (stage 11, item 1). With the inbound
        //     batch (incl. any attach / approve / deny) already applied above, drive
        //     each live session's park timer: a session parked on tool-approval while
        //     NO client is attached is auto-denied once it crosses
        //     `APPROVAL_PARK_TIMEOUT`, via the shared `deny_all_pending` path (so the
        //     conversation stays API-valid and the session goes idle — freeing the
        //     daemon to eventually self-exit and release its lock). A client being
        //     attached clears the timer (an attached operator waits indefinitely).
        //     Run BEFORE `stream_deltas` so an auto-deny's idle state folds into this
        //     tick's frames.
        let _ = service_approval_park_timeouts(state, hub.client_count() > 0);

        // 3a-todo. Passive todo refresh: for every session whose mode is Todo,
        //     re-read memory/TODO.md periodically (same 500ms cadence as the TUI).
        //     This keeps the daemon's in-memory state current when the agent writes
        //     todos via checklist while the user has /open in a thin-client.
        for s in state.rest.sessions.iter_mut() {
            if s.closed {
                continue;
            }
            if let crate::app::mode::Mode::Todo(t) = &mut s.mode {
                t.maybe_refresh();
            }
        }

        // 3b. Stream this tick's render-state changes to every attached client as
        //     seq'd frames (after kill-all so a tombstoned set folds back).
        hub.stream_deltas(state);

        // 3c. Honour the EXPLICIT shutdown triggers so the caller's teardown runs:
        //       - the hub's client-driven QuitDaemon flag, or
        //       - the process-level signal flag (SIGTERM/SIGINT) the signal task set.
        //     Checked AFTER streaming so a pending QuitDaemon Ack is flushed first.
        //     `Relaxed` is sufficient: this is a single boolean flag with no other
        //     memory it must publish/acquire — teardown reads only owned `state`.
        if hub.should_shutdown() || shutting_down.load(Ordering::Relaxed) {
            hub.flush_exit_response();
            let hub_reason = hub.should_shutdown();
            let sig_reason = shutting_down.load(Ordering::Relaxed);
            crate::model::store::append_global_error_log(
                "daemon-exit",
                &format!(
                    "door: shutdown trigger [hub_shutdown={hub_reason}, signal={sig_reason}, sessions={}, clients={}, all_closed={}]",
                    state.rest.sessions.len(),
                    hub.client_count(),
                    all_sessions_closed(state),
                ),
            );
            break;
        }

        // 3d. SELF-EXIT grace timer (daemon stage 10, items 2+3). Qualify this tick
        //     only when EVERY session is closed AND no client is enrolled. Any live
        //     session or any enrolled client resets the counter (so a lull mid-`/new`,
        //     or a still-attached client, never trips it). Once the counter reaches
        //     the grace threshold, ACCEPT-DRAIN re-check: drain the bridge one more
        //     time and re-test "no client" — a client that connected during the grace
        //     window (its `Register` now sitting on the bridge) aborts the exit, so we
        //     never reap the daemon out from under a just-connected client and leave it
        //     a half-open socket. Only if STILL client-less do we break for teardown
        //     (which unlinks the socket); the re-check + break is the atomic
        //     "no-client-then-unlink" the critique requires.
        if all_sessions_closed(state) && hub.client_count() == 0 {
            quiesce_ticks = quiesce_ticks.saturating_add(1);
            if quiesce_ticks >= SELF_EXIT_GRACE_TICKS {
                // Final accept-drain: observe any connection that landed during grace.
                hub.drain_inbound_only(state, client, handle);
                if hub.client_count() == 0 {
                    crate::model::store::append_global_error_log(
                        "daemon-exit",
                        &format!(
                            "door: self-exit grace timer expired [quiesce_ticks={quiesce_ticks}, sessions={}]",
                            state.rest.sessions.len(),
                        ),
                    );
                    break; // no client raced in → commit to self-exit + teardown
                }
                // A client connected during grace: abort the exit, serve it. Reset the
                // counter and flush it a snapshot next loop (its Attach was queued).
                quiesce_ticks = 0;
            }
        } else {
            // Live session or enrolled client → not quiescing; restart the grace clock.
            quiesce_ticks = 0;
        }

        // 4. Adaptive sleep — the SAME cadence the TUI input poll uses, minus the
        //    terminal: 8ms while there is live work (so background streams flush at
        //    >=60fps and animations advance), 100ms when fully idle so a quiet
        //    daemon burns no CPU. The busy branch keeps in-flight turns + delta
        //    emission prompt; a quiet daemon with an attached idle client still
        //    wakes every 100ms to notice the next change. A closed foreground reads
        //    `waiting == false` (see `SessionRuntime::close`), so a fully-tombstoned
        //    daemon naps at the idle cadence through its grace window.
        //    Stage 11, item 2: an APPROVAL-PARKED session keeps `waiting`/`is_working`
        //    true (so the daemon stays alive), but while DETACHED nothing can advance
        //    it — so don't busy-spin on it. `all_idle_or_parked_detached` is true when
        //    no session has self-advancing async work AND (any parked session has no
        //    client attached); in that case nap slow even though a session is "waiting".
        //    As soon as a client attaches (responsive approve) or any session resumes
        //    real work, the predicate flips false and the fast cadence returns. (This
        //    also tightens the old foreground-only `fg().waiting` check to ALL sessions,
        //    so a background stream now correctly keeps the daemon fast too.)
        let nap = if all_idle_or_parked_detached(state, hub.client_count() > 0) {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(8)
        };
        std::thread::sleep(nap);
    }
}
