//! Hub drive proof: exercise the hub with NO socket and assert (a) the seq'd
//! frame stream — a Snapshot on attach, then a Delta on the next state change
//! with `seq = N+1` (stage 4), and (b) that a controller's mutating request is
//! actually applied through the shared action path, single-writer is enforced,
//! the controller seat passes on detach, and QuitDaemon latches shutdown
//! (stage 5). These stand in for the accept loop so the full drive path is
//! covered without a real socket.

use super::*;
use crate::app::mode::Mode;
use crate::ipc::proto::{
    key_mods, ClientRequest, DaemonEvent, DaemonFrame, KeyCodeWire, KeyWire, StateDelta,
};

/// A keyless client + a current-thread tokio runtime — the minimal context the
/// mutating-request path needs. `client = None` means a `Submit`/`Resend`-style
/// action short-circuits to "no active session" (still `Ok`, so still `Ack`),
/// while a `SendKey` editing the composer mutates `state` with no client at all.
fn ctx() -> (Option<Arc<OpenRouterClient>>, tokio::runtime::Runtime) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("build test runtime");
    (None, rt)
}

/// Attaching a client yields a `Snapshot{seq=1}`; a subsequent status change
/// yields a `Delta{seq=2}` carrying the new global status.
#[test]
fn attach_then_change_emits_snapshot_then_seqd_delta() {
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (frame_tx, frame_rx) = std::sync::mpsc::channel::<DaemonFrame>();

    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::Attach {
                foreground_id: None,
                cwd: None,
                sync: None,
            },
        },
        &mut state,
        &mut client,
        &h,
    );

    let f0 = frame_rx.try_recv().expect("hello frame on attach");
    assert_eq!(f0.seq, 1, "first frame seq");
    assert!(
        matches!(f0.event, DaemonEvent::Hello { .. }),
        "attach emits Hello first, got {:?}",
        f0.event
    );
    let f1 = frame_rx.try_recv().expect("snapshot frame on attach");
    assert_eq!(f1.seq, 2, "snapshot follows hello");
    assert!(
        matches!(f1.event, DaemonEvent::Snapshot(_)),
        "attach emits a Snapshot after Hello, got {:?}",
        f1.event
    );

    state.rest.fg_mut().status = "streaming".into();
    hub.stream_deltas(&mut state);
    let f2 = frame_rx.try_recv().expect("delta frame after change");
    assert_eq!(f2.seq, 3, "delta seq is N+1");
    match f2.event {
        DaemonEvent::Delta(StateDelta::StatusChanged { session_id, text }) => {
            assert_eq!(session_id, None, "global status delta");
            assert_eq!(text, "streaming");
        }
        other => panic!("expected StatusChanged delta, got {other:?}"),
    }

    hub.stream_deltas(&mut state);
    assert!(
        frame_rx.try_recv().is_err(),
        "no frame emitted when state is unchanged"
    );
}

/// A structural change (a session entering tool-approval) resyncs with a full
/// `Snapshot`, not a partial delta.
#[test]
fn structural_change_emits_full_snapshot() {
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (frame_tx, frame_rx) = std::sync::mpsc::channel::<DaemonFrame>();

    hub.handle_inbound(
        HubInbound::Register {
            client_id: 7,
            frame_tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 7,
            req: ClientRequest::Attach {
                foreground_id: None,
                cwd: None,
                sync: None,
            },
        },
        &mut state,
        &mut client,
        &h,
    );
    let _hello = frame_rx.try_recv().expect("attach hello");
    let _snap = frame_rx.try_recv().expect("attach snapshot");

    state.rest.fg_mut().awaiting_approval = true;
    hub.stream_deltas(&mut state);
    let f = frame_rx.try_recv().expect("frame after structural change");
    assert_eq!(f.seq, 3);
    assert!(
        matches!(f.event, DaemonEvent::Snapshot(_)),
        "structural change must resync with a full Snapshot, got {:?}",
        f.event
    );
}

/// Build-skew handshake (task #142): an attaching client's VERY FIRST frame is a
/// `Hello` carrying the hub's stored fingerprint, ahead of the initial Snapshot.
#[test]
fn attach_emits_hello_then_snapshot() {
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (frame_tx, frame_rx) = std::sync::mpsc::channel::<DaemonFrame>();

    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::Attach {
                foreground_id: None,
                cwd: None,
                sync: None,
            },
        },
        &mut state,
        &mut client,
        &h,
    );

    let f0 = frame_rx.try_recv().expect("hello frame on attach");
    assert_eq!(f0.seq, 1);
    match f0.event {
        DaemonEvent::Hello { version, protocol, capabilities } => {
            assert_eq!(protocol, crate::ipc::proto::IPC_PROTOCOL_VERSION);
            assert_eq!(capabilities, vec!["submit_turn", "interrupt_turn", "session_policy", "session_policy_readback", "enqueue_follow_up", "interrupt_and_submit", "turn_attachments", "session_progress", "session_patch", "history_window"]);
            assert_eq!(
                version,
                crate::model::store::build_fingerprint(),
                "Hello carries the hub's stored fingerprint"
            );
        }
        other => panic!("expected Hello first, got {other:?}"),
    }
    let f1 = frame_rx.try_recv().expect("snapshot frame after hello");
    assert_eq!(f1.seq, 2);
    assert!(matches!(f1.event, DaemonEvent::Snapshot(_)));
}

/// C2: observers may now submit against their own foreground (the single-writer
/// gate was relaxed). Both controller and observer get an Ack.
#[test]
fn observer_mutation_is_allowed_controller_acked() {
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (ctl_tx, ctl_rx) = std::sync::mpsc::channel::<DaemonFrame>();
    let (obs_tx, obs_rx) = std::sync::mpsc::channel::<DaemonFrame>();

    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx: ctl_tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Register {
            client_id: 2,
            frame_tx: obs_tx,
        },
        &mut state,
        &mut client,
        &h,
    );

    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::SubmitInput { text: "hi".into() },
        },
        &mut state,
        &mut client,
        &h,
    );
    assert!(matches!(
        ctl_rx.try_recv().expect("controller reply").event,
        DaemonEvent::Ack
    ));

    hub.handle_inbound(
        HubInbound::Request {
            client_id: 2,
            req: ClientRequest::SubmitInput {
                text: "nope".into(),
            },
        },
        &mut state,
        &mut client,
        &h,
    );
    assert!(matches!(
        obs_rx.try_recv().expect("observer reply").event,
        DaemonEvent::Ack
    ));
}

/// An unknown session UUID on a UUID-keyed control request is an Error + no-op.
#[test]
fn unknown_session_uuid_errors_not_panics() {
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (tx, rx) = std::sync::mpsc::channel::<DaemonFrame>();
    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx: tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::SwitchForeground {
                session_id: "does-not-exist".into(),
            },
        },
        &mut state,
        &mut client,
        &h,
    );
    assert!(matches!(
        rx.try_recv().expect("reply").event,
        DaemonEvent::Error(_)
    ));
}

/// A controller's `SendKey` is routed through the SAME local input pipeline.
#[test]
fn controller_sendkey_edits_composer() {
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (tx, rx) = std::sync::mpsc::channel::<DaemonFrame>();

    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx: tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::SendKey(KeyWire {
                code: KeyCodeWire::Char('z'),
                mods: 0,
            }),
        },
        &mut state,
        &mut client,
        &h,
    );

    assert_eq!(
        state.rest.fg().input,
        "z",
        "key reached the composer via apply_action"
    );
    assert!(matches!(
        rx.try_recv().expect("reply").event,
        DaemonEvent::Ack
    ));
}

/// When the controller detaches, the seat passes to the next remaining client.
#[test]
fn controller_seat_passes_on_detach() {
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (c1_tx, _c1_rx) = std::sync::mpsc::channel::<DaemonFrame>();
    let (c2_tx, c2_rx) = std::sync::mpsc::channel::<DaemonFrame>();

    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx: c1_tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Register {
            client_id: 2,
            frame_tx: c2_tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::Detach,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 2,
            req: ClientRequest::SendKey(KeyWire {
                code: KeyCodeWire::Char('q'),
                mods: key_mods::CONTROL,
            }),
        },
        &mut state,
        &mut client,
        &h,
    );
    assert!(matches!(
        c2_rx.try_recv().expect("promoted controller reply").event,
        DaemonEvent::Ack
    ));
}

/// `QuitDaemon` from the controller latches the shutdown flag the loop polls.
#[test]
fn quit_daemon_latches_shutdown() {
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (tx, rx) = std::sync::mpsc::channel::<DaemonFrame>();

    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx: tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    assert!(
        !hub.should_shutdown(),
        "shutdown not latched before QuitDaemon"
    );
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::QuitDaemon,
        },
        &mut state,
        &mut client,
        &h,
    );
    assert!(hub.should_shutdown(), "QuitDaemon latches shutdown");
    assert!(matches!(
        rx.try_recv().expect("reply").event,
        DaemonEvent::Ack
    ));
}

/// A `Disconnect` (socket EOF) deregisters the client and passes the controller seat.
#[test]
fn disconnect_deregisters_and_passes_seat() {
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (c1_tx, _c1_rx) = std::sync::mpsc::channel::<DaemonFrame>();
    let (c2_tx, c2_rx) = std::sync::mpsc::channel::<DaemonFrame>();

    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx: c1_tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Register {
            client_id: 2,
            frame_tx: c2_tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Disconnect { client_id: 1 },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 2,
            req: ClientRequest::SubmitInput { text: "x".into() },
        },
        &mut state,
        &mut client,
        &h,
    );
    assert!(matches!(
        c2_rx.try_recv().expect("promoted controller reply").event,
        DaemonEvent::Ack
    ));
}

// ─── daemon stage 10: tombstone close + self-exit ────────────────────────

use crate::app::state::SessionRuntime;

/// Append a fresh (live) session to `state` and return its stable id.
fn push_session(state: &mut AppState) -> String {
    let rt = SessionRuntime::new();
    let id = rt.id.clone();
    state.rest.sessions.push(rt);
    id
}

/// `QuitSession` on a known id TOMBSTONES that session and Acks; the other stays live.
#[test]
fn quit_session_tombstones_keeps_slot_and_acks() {
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (tx, rx) = std::sync::mpsc::channel::<DaemonFrame>();

    let id1 = push_session(&mut state);
    let id0 = state.rest.sessions[0].id.clone();
    let len_before = state.rest.sessions.len();

    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx: tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::QuitSession {
                session_id: id1.clone(),
            },
        },
        &mut state,
        &mut client,
        &h,
    );

    assert!(matches!(
        rx.try_recv().expect("reply").event,
        DaemonEvent::Ack
    ));
    assert_eq!(
        state.rest.sessions.len(),
        len_before,
        "tombstone keeps the slot"
    );
    let s1 = state
        .rest
        .sessions
        .iter()
        .find(|s| s.id == id1)
        .expect("slot kept");
    assert!(s1.closed, "quit session is tombstoned");
    let s0 = state
        .rest
        .sessions
        .iter()
        .find(|s| s.id == id0)
        .expect("other slot");
    assert!(!s0.closed, "the other session stays live");
}

/// `QuitSession` on an unknown id is an Error + no-op.
#[test]
fn quit_session_unknown_id_errors_no_close() {
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (tx, rx) = std::sync::mpsc::channel::<DaemonFrame>();

    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx: tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::QuitSession {
                session_id: "nope".into(),
            },
        },
        &mut state,
        &mut client,
        &h,
    );

    assert!(matches!(
        rx.try_recv().expect("reply").event,
        DaemonEvent::Error(_)
    ));
    assert!(
        state.rest.sessions.iter().all(|s| !s.closed),
        "no session closed on unknown id"
    );
}

/// Closing the FOREGROUND session repoints `foreground` onto a still-live one.
#[test]
fn quit_foreground_repoints_to_live_session() {
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (tx, _rx) = std::sync::mpsc::channel::<DaemonFrame>();

    let id1 = push_session(&mut state);
    state.rest.foreground = 1;

    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx: tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::QuitSession { session_id: id1 },
        },
        &mut state,
        &mut client,
        &h,
    );

    assert_eq!(
        state.rest.foreground, 0,
        "foreground repointed to the live session"
    );
    assert!(!state.rest.fg().closed, "foreground is a live session");
}

/// A CLOSED session is SKIPPED by `service_all_sessions`.
#[test]
fn closed_session_is_skipped_by_servicer() {
    let mut state = AppState::new(Mode::Chat);
    let (client, rt) = ctx();
    let h = rt.handle().clone();

    let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel::<crate::service::StreamEvent>();
    ev_tx
        .send(crate::service::StreamEvent::Token("hi".into()))
        .expect("queue a token");
    state.rest.sessions[0].active_rx = Some(ev_rx);
    state.rest.sessions[0].begin_stream();
    state.rest.sessions[0].closed = true;

    let _ = service_all_sessions(&mut state, &client, &h);

    assert_eq!(
        state.rest.sessions[0].streaming.as_deref(),
        Some(""),
        "closed session was skipped: its streaming buffer stayed empty"
    );
    assert!(
        state.rest.sessions[0].active_rx.is_some(),
        "closed session was skipped: its receiver was never taken/drained"
    );
    drop(ev_tx);
}

/// `close_all_sessions` tombstones every session; `all_sessions_closed` then reports true.
#[test]
fn close_all_then_all_closed_true() {
    let mut state = AppState::new(Mode::Chat);
    let _id1 = push_session(&mut state);
    let _id2 = push_session(&mut state);
    assert!(!all_sessions_closed(&state), "not closed before kill-all");

    // `close_all_sessions` is now a method on the hub (C1.5: it also repoints the
    // per-client foreground pointers). With no clients enrolled the per-client repoint
    // is a no-op, so the `state` outcome asserted here is identical to before.
    let (mut hub, _runner_tx) = DaemonHub::new();
    hub.close_all_sessions(&mut state);

    assert!(
        all_sessions_closed(&state),
        "every session closed after kill-all"
    );
    assert!(
        state.rest.sessions.iter().all(|s| !s.is_working()),
        "no tombstone reads as working"
    );
}

/// The daemon-side `should_quit` sweep simulation (daemon/mod.rs ~363-366): a
/// landing/onboarding `request_quit` (or any other daemon-side path) setting
/// `state.rest.should_quit` must latch a REAL daemon shutdown — the same flag
/// `ClientRequest::QuitDaemon` sets — not merely close sessions with nothing left
/// to break the loop or unlink the socket.
#[test]
fn should_quit_flag_drives_shutdown() {
    let mut state = AppState::new(Mode::Chat);
    let _id1 = push_session(&mut state);
    let (mut hub, _runner_tx) = DaemonHub::new();

    state.rest.should_quit = true;
    assert!(!hub.should_shutdown(), "not yet latched before the sweep");

    if state.rest.should_quit {
        state.rest.should_quit = false;
        hub.request_shutdown();
    }

    assert!(!state.rest.should_quit, "flag cleared by the sweep");
    assert!(
        hub.should_shutdown(),
        "sweep latches the same flag QuitDaemon sets"
    );
}

// ─── daemon stage 11: detached-approval park timeout + parked cadence ─────

/// Put session `idx` into the PARKED-on-approval state with one unanswered risky tool call.
fn park_on_approval(state: &mut AppState, idx: usize) {
    use crate::dto::chat::{FunctionCall, ToolCall};
    let s = &mut state.rest.sessions[idx];
    s.waiting = true;
    s.awaiting_approval = true;
    s.approval_reason = Some("writes outside workspace".into());
    s.pending_tool_calls = vec![ToolCall {
        id: "call-1".into(),
        kind: "function".into(),
        function: FunctionCall {
            name: "bash".into(),
            arguments: "{}".into(),
        },
    }];
    s.tool_idx = 0;
}

/// Detached + awaiting: the first pass STAMPS the park timer but does NOT deny before the window elapses.
#[test]
fn park_timer_stamps_when_detached_no_premature_deny() {
    let mut state = AppState::new(Mode::Chat);
    park_on_approval(&mut state, 0);
    assert!(
        state.rest.sessions[0].park_started_at.is_none(),
        "no timer yet"
    );

    let denied = service_approval_park_timeouts(&mut state, false);

    assert!(!denied, "nothing denied on the first detached tick");
    assert!(
        state.rest.sessions[0].park_started_at.is_some(),
        "the park timer is stamped on the first detached+awaiting tick"
    );
    assert!(
        state.rest.sessions[0].awaiting_approval,
        "still parked — the window has not elapsed"
    );
}

/// While a client IS attached, the timer never runs.
#[test]
fn park_timer_cleared_while_client_attached() {
    let mut state = AppState::new(Mode::Chat);
    park_on_approval(&mut state, 0);
    state.rest.sessions[0].park_started_at = Some(Instant::now());

    let denied = service_approval_park_timeouts(&mut state, true);

    assert!(!denied, "an attached operator is never auto-denied");
    assert!(
        state.rest.sessions[0].park_started_at.is_none(),
        "the timer is cleared while a client is attached"
    );
    assert!(
        state.rest.sessions[0].awaiting_approval,
        "still parked, waiting for the operator"
    );
}

/// Once a DETACHED park exceeds `APPROVAL_PARK_TIMEOUT`, the pending call is auto-denied.
#[test]
fn park_timeout_auto_denies_after_window() {
    let mut state = AppState::new(Mode::Chat);
    park_on_approval(&mut state, 0);
    let past = Instant::now()
        .checked_sub(APPROVAL_PARK_TIMEOUT + Duration::from_secs(1))
        .expect("instant far enough in the past");
    state.rest.sessions[0].park_started_at = Some(past);

    let denied = service_approval_park_timeouts(&mut state, false);

    assert!(denied, "the expired park was auto-denied");
    let s = &state.rest.sessions[0];
    assert!(!s.awaiting_approval, "auto-deny clears the approval park");
    assert!(
        s.pending_tool_calls.is_empty(),
        "pending calls were answered/drained"
    );
    assert!(!s.waiting, "the session goes idle after the auto-deny");
    assert!(
        s.park_started_at.is_none(),
        "the park timer is cleared after the deny"
    );
}

/// A session that is NOT awaiting approval has its timer cleared every pass.
#[test]
fn park_timer_reset_when_not_awaiting() {
    let mut state = AppState::new(Mode::Chat);
    state.rest.sessions[0].park_started_at = Some(Instant::now());
    state.rest.sessions[0].awaiting_approval = false;

    let denied = service_approval_park_timeouts(&mut state, false);

    assert!(!denied, "an idle session is never denied");
    assert!(
        state.rest.sessions[0].park_started_at.is_none(),
        "a non-awaiting session's timer is cleared"
    );
}

/// A CLOSED session is ignored by the park timer.
#[test]
fn park_timeout_skips_closed_session() {
    let mut state = AppState::new(Mode::Chat);
    park_on_approval(&mut state, 0);
    let stamp = Instant::now()
        .checked_sub(APPROVAL_PARK_TIMEOUT + Duration::from_secs(1))
        .expect("past instant");
    state.rest.sessions[0].park_started_at = Some(stamp);
    state.rest.sessions[0].closed = true;

    let denied = service_approval_park_timeouts(&mut state, false);

    assert!(!denied, "a closed session is skipped, never auto-denied");
    assert!(
        state.rest.sessions[0].park_started_at.is_some(),
        "a closed session's fields are left untouched"
    );
}

/// Cadence predicate: detached + parked-on-approval → slow; attached → fast.
#[test]
fn cadence_slow_when_parked_detached_fast_when_attached() {
    let mut state = AppState::new(Mode::Chat);
    park_on_approval(&mut state, 0);

    assert!(
        all_idle_or_parked_detached(&state, false),
        "detached + parked-on-approval should nap on the slow cadence"
    );
    assert!(
        !all_idle_or_parked_detached(&state, true),
        "an attached client over a parked session keeps the fast cadence"
    );
}

/// Cadence predicate: a streaming session keeps the daemon fast.
#[test]
fn cadence_fast_when_session_streaming() {
    let mut state = AppState::new(Mode::Chat);
    state.rest.sessions[0].begin_stream();

    assert!(
        !all_idle_or_parked_detached(&state, false),
        "a streaming session keeps the daemon on the fast cadence (detached)"
    );
    assert!(
        !all_idle_or_parked_detached(&state, true),
        "a streaming session keeps the daemon on the fast cadence (attached)"
    );
}

/// Cadence predicate: a fully idle daemon naps slow.
#[test]
fn cadence_slow_when_fully_idle() {
    let state = AppState::new(Mode::Chat);
    assert!(
        all_idle_or_parked_detached(&state, false),
        "idle + detached naps slow"
    );
    assert!(
        all_idle_or_parked_detached(&state, true),
        "idle + an attached-but-quiet client still naps slow"
    );
}

#[test]
fn setup_menu_exit_is_correlated_and_navigation_does_not_quit() {
    use crate::ipc::proto::MenuAction;
    for (code, mods, exits) in [
        (KeyCodeWire::Esc, 0, true),
        (KeyCodeWire::Char('q'), 0, true),
        (KeyCodeWire::Char('c'), key_mods::CONTROL, true),
        (KeyCodeWire::Down, 0, false),
    ] {
        let mut state = AppState::new(Mode::Onboard(Box::default()));
        let (mut client, rt) = ctx();
        let (mut hub, runner_tx) = DaemonHub::new();
        let (frame_tx, frame_rx) = std::sync::mpsc::channel();
        hub.handle_inbound(
            HubInbound::Register {
                client_id: 1,
                frame_tx,
            },
            &mut state,
            &mut client,
            rt.handle(),
        );
        hub.handle_inbound(
            HubInbound::Request {
                client_id: 1,
                req: ClientRequest::Attach {
                    foreground_id: None,
                    cwd: None,
                    sync: None,
                },
            },
            &mut state,
            &mut client,
            rt.handle(),
        );
        hub.handle_inbound(
            HubInbound::Request {
                client_id: 1,
                req: ClientRequest::Menu {
                    request_id: "setup-key".into(),
                    mode: "Onboard".into(),
                    action: MenuAction::Key(KeyWire { code, mods }),
                },
            },
            &mut state,
            &mut client,
            rt.handle(),
        );
        assert!(frame_rx.try_iter().any(|frame| matches!(frame.event,
            DaemonEvent::MenuResult { request_id, error: None, exit } if request_id == "setup-key" && exit == exits)));
        assert_eq!(state.rest.should_quit, exits);
        if exits {
            runner_tx
                .send(HubInbound::Request {
                    client_id: 1,
                    req: ClientRequest::Detach,
                })
                .unwrap();
            hub.flush_exit_response();
            hub.flush_exit_response();
        }
    }
}

#[test]
fn setup_enter_and_nested_escape_keep_the_wizard_usable() {
    use crate::app::mode::OnboardState;
    use crate::ipc::proto::MenuAction;
    let mut state = AppState::new(Mode::Onboard(Box::new(OnboardState { cursor: 2 })));
    let (mut client, rt) = ctx();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (frame_tx, frame_rx) = std::sync::mpsc::channel();
    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx,
        },
        &mut state,
        &mut client,
        rt.handle(),
    );
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::Attach {
                foreground_id: None,
                cwd: None,
                sync: None,
            },
        },
        &mut state,
        &mut client,
        rt.handle(),
    );
    for (mode, code, exit) in [
        ("Onboard", KeyCodeWire::Enter, false),
        ("KeyInput", KeyCodeWire::Enter, false),
        ("KeyInput", KeyCodeWire::Esc, false),
        ("KeyInput", KeyCodeWire::Esc, true),
    ] {
        hub.handle_inbound(
            HubInbound::Request {
                client_id: 1,
                req: ClientRequest::Menu {
                    request_id: mode.into(),
                    mode: mode.into(),
                    action: MenuAction::Key(KeyWire { code, mods: 0 }),
                },
            },
            &mut state,
            &mut client,
            rt.handle(),
        );
        assert!(frame_rx.try_iter().any(|frame| matches!(frame.event,
            DaemonEvent::MenuResult { error: None, exit: requested, .. } if requested == exit)));
        assert!(matches!(state.mode(), Mode::KeyInput(_)));
        assert_eq!(state.rest.should_quit, exit);
    }
}

/// In-process hub fixture: current-thread tasks never contact a model provider.
struct TurnFixture {
    state: AppState,
    client: Option<Arc<OpenRouterClient>>,
    runtime: tokio::runtime::Runtime,
    hub: DaemonHub,
    replies: Vec<std::sync::mpsc::Receiver<DaemonFrame>>,
    path: std::path::PathBuf,
}

impl TurnFixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("koma-ipc-turn-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        let session = crate::model::session::Session::new(
            uuid::Uuid::new_v4().to_string(), path.clone(), "ipc-test".into(),
            crate::model::settings::Settings::default(),
            crate::model::conversation::Conversation::new("test"),
        );
        let mut state = AppState::new(Mode::Chat);
        state.rest.fg_mut().session = Some(session);
        let (hub, _) = DaemonHub::new();
        let mut fixture = Self {
            state, client: Some(Arc::new(OpenRouterClient::new())),
            runtime: tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap(),
            hub, replies: Vec::new(), path,
        };
        for client_id in [1, 2] {
            let (frame_tx, frame_rx) = std::sync::mpsc::channel();
            fixture.hub.handle_inbound(HubInbound::Register { client_id, frame_tx },
                &mut fixture.state, &mut fixture.client, fixture.runtime.handle());
            fixture.replies.push(frame_rx);
            fixture.request(client_id, ClientRequest::Attach { foreground_id: None, cwd: None, sync: None });
            fixture.replies[(client_id - 1) as usize].try_iter().for_each(drop);
        }
        fixture
    }

    fn request(&mut self, client_id: u64, req: ClientRequest) {
        self.hub.handle_inbound(HubInbound::Request { client_id, req },
            &mut self.state, &mut self.client, self.runtime.handle());
    }

    fn result(&self) -> DaemonEvent {
        self.replies[0].try_recv().expect("requester reply").event
    }
}

impl Drop for TurnFixture {
    fn drop(&mut self) {
        self.state.rest.fg_mut().interrupt();
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn tracked_submit_starts_once_rejects_busy_and_never_broadcasts() {
    use crate::ipc::proto::turn::{TurnDisposition, TurnState};
    let mut f = TurnFixture::new();
    f.request(1, ClientRequest::SubmitTurn { request_id: "first".into(), text: "hello".into() });
    let id = match f.result() {
        DaemonEvent::TurnResult { request_id, disposition: TurnDisposition::Started, turn_id: Some(id), reason: None } => {
            assert_eq!(request_id, "first");
            id
        }
        other => panic!("expected started, got {other:?}"),
    };
    assert_eq!(f.state.rest.fg().active_turn.as_ref().unwrap().id, id);
    assert_eq!(f.state.rest.fg().active_turn.as_ref().unwrap().state, TurnState::Running);
    f.request(1, ClientRequest::SubmitTurn { request_id: "busy".into(), text: "not a steer".into() });
    assert!(matches!(f.result(), DaemonEvent::TurnResult { disposition: TurnDisposition::Rejected, .. }));
    assert!(f.state.rest.fg().pending_steer.is_empty());
    f.request(1, ClientRequest::SubmitInput { text: "legacy steer".into() });
    assert_eq!(f.result(), DaemonEvent::Ack);
    assert_eq!(f.state.rest.fg().pending_steer.len(), 1);
    f.hub.stream_deltas(&mut f.state);
    assert!(!f.replies[1].try_iter().any(|frame| matches!(frame.event, DaemonEvent::TurnResult { .. })));
}

#[test]
fn targeted_interrupt_rejects_stale_id_while_unit_interrupt_still_cuts() {
    use crate::ipc::proto::turn::{TurnDisposition, TurnState};
    let mut f = TurnFixture::new();
    let id = f.state.rest.fg_mut().begin_turn();
    f.state.rest.fg_mut().waiting = true;
    f.request(1, ClientRequest::InterruptTurn { request_id: "stale".into(), turn_id: "older".into() });
    assert!(matches!(f.result(), DaemonEvent::TurnResult { disposition: TurnDisposition::Rejected, reason: Some(reason), .. } if reason == "stale_turn"));
    assert!(f.state.rest.fg().waiting);
    assert_eq!(f.state.rest.fg().active_turn.as_ref().unwrap().id, id);
    f.request(1, ClientRequest::InterruptTurn { request_id: "stop".into(), turn_id: id.clone() });
    assert!(matches!(f.result(), DaemonEvent::TurnResult { disposition: TurnDisposition::Interrupted, turn_id: Some(actual), .. } if actual == id));
    assert!(!f.state.rest.fg().waiting);
    assert_eq!(f.state.rest.fg().last_turn.as_ref().unwrap().state, TurnState::Interrupted);
    f.state.rest.fg_mut().begin_turn();
    f.state.rest.fg_mut().waiting = true;
    f.request(1, ClientRequest::Interrupt);
    assert_eq!(f.result(), DaemonEvent::Ack);
    assert!(f.state.rest.fg().active_turn.is_none());
    assert!(!f.state.rest.fg().waiting);
    assert!(f.replies[1].try_recv().is_err());
}

#[test]
fn tracked_submit_rejects_empty_and_shell_or_approval_parks() {
    use crate::ipc::proto::turn::TurnDisposition;
    let mut f = TurnFixture::new();
    for (text, shell, approval) in [("  ", false, false), ("hello", true, false), ("hello", false, true)] {
        f.state.rest.fg_mut().awaiting_shell = shell;
        f.state.rest.fg_mut().awaiting_approval = approval;
        f.request(1, ClientRequest::SubmitTurn { request_id: "reject".into(), text: text.into() });
        assert!(matches!(f.result(), DaemonEvent::TurnResult { disposition: TurnDisposition::Rejected, .. }));
        assert!(f.state.rest.fg().active_turn.is_none());
        assert!(f.state.rest.fg().pending_steer.is_empty());
    }
}

#[test]
fn session_policy_is_explicit_idle_only_and_persists_before_activation() {
    use crate::ipc::proto::turn::{PlanPolicy, ApprovalPolicy, SessionPolicy};
    let mut f = TurnFixture::new();
    let policy_request = || ClientRequest::SetSessionPolicy { request_id: "policy".into(), plan: PlanPolicy::Forbid, approval: ApprovalPolicy::Reject };
    f.state.rest.fg_mut().waiting = true;
    f.request(1, policy_request());
    assert!(matches!(f.result(), DaemonEvent::Error(_)));
    assert!(!f.path.join("unattended.json").exists());
    f.state.rest.fg_mut().waiting = false;
    f.state.rest.fg_mut().agent_mode = crate::app::state::AgentMode::Plan;
    f.request(1, policy_request());
    assert!(matches!(f.result(), DaemonEvent::Error(reason) if reason.contains("leave plan mode first")));
    f.state.rest.fg_mut().agent_mode = crate::app::state::AgentMode::Normal;
    f.request(1, policy_request());
    assert_eq!(f.result(), DaemonEvent::Ack);
    assert_eq!(f.state.rest.fg().policy, SessionPolicy { plan: PlanPolicy::Forbid, approval: ApprovalPolicy::Reject });
    let loaded = crate::model::session::Session::load(&f.path).unwrap();
    assert_eq!(loaded.unattended.policy, f.state.rest.fg().policy);
    f.request(1, ClientRequest::GetRunState { req_seq: 42 });
    assert!(matches!(f.result(), DaemonEvent::RunState { req_seq: 42, state }
        if state.policy == Some(SessionPolicy { plan: PlanPolicy::Forbid, approval: ApprovalPolicy::Reject })));
    assert!(f.replies[1].try_recv().is_err());
}

#[test]
fn tracked_submit_reports_synchronous_kickoff_failure_not_started() {
    use crate::ipc::proto::turn::{TurnDisposition, TurnState};
    let mut f = TurnFixture::new();
    f.state.rest.fg_mut().session.as_mut().unwrap().conversation =
        crate::model::conversation::Conversation::from_messages(Vec::new());
    f.request(1, ClientRequest::SubmitTurn { request_id: "bad-history".into(), text: "hello".into() });
    assert!(matches!(f.result(), DaemonEvent::TurnResult { disposition: TurnDisposition::Rejected, reason: Some(reason), .. } if reason.contains("leading system message")));
    assert!(!f.state.rest.fg().waiting);
    assert!(f.state.rest.fg().active_turn.is_none());
    assert_eq!(f.state.rest.fg().last_turn.as_ref().unwrap().state, TurnState::Failed);
}

#[test]
fn tracked_submit_save_failure_rejects_and_legacy_still_acks() {
    use crate::ipc::proto::turn::TurnDisposition;
    let mut f = TurnFixture::new();
    let blocked = f.path.join("not-a-directory");
    std::fs::write(&blocked, "file").unwrap();
    f.state.rest.fg_mut().session.as_mut().unwrap().path = blocked;
    f.request(1, ClientRequest::SubmitTurn { request_id: "save-fails".into(), text: "hello".into() });
    assert!(matches!(f.result(), DaemonEvent::TurnResult { disposition: TurnDisposition::Rejected, reason: Some(_), .. }));
    assert!(!f.state.rest.fg().waiting);
    assert!(f.state.rest.fg().active_turn.is_none());
    f.request(1, ClientRequest::SubmitInput { text: "legacy".into() });
    assert_eq!(f.result(), DaemonEvent::Ack);
}

#[test]
fn normal_final_answer_completes_old_id_before_queued_steer_starts_fresh() {
    use crate::ipc::proto::turn::{TurnDisposition, TurnState};
    let mut f = TurnFixture::new();
    let old_id = f.state.rest.fg_mut().begin_turn();
    f.state.rest.fg_mut().waiting = true;
    f.state.rest.fg_mut().streaming = Some("Implemented the requested change.".into());
    f.state.rest.fg_mut().pending_steer.push("Next request".to_string().into());
    crate::app::runtime::stream::advance_turn(&mut f.state, 0, &f.client, f.runtime.handle());
    let previous = f.state.rest.fg().last_turn.as_ref().unwrap();
    assert_eq!(previous.id, old_id);
    assert_eq!(previous.state, TurnState::Finished);
    let fresh = f.state.rest.fg().active_turn.as_ref().unwrap().id.clone();
    assert_ne!(fresh, old_id);
    f.request(1, ClientRequest::InterruptTurn { request_id: "late-stop".into(), turn_id: old_id });
    assert!(matches!(f.result(), DaemonEvent::TurnResult { disposition: TurnDisposition::Rejected, reason: Some(reason), .. } if reason == "stale_turn"));
    assert_eq!(f.state.rest.fg().active_turn.as_ref().unwrap().id, fresh);
}

#[test]
fn stream_failure_completes_addressed_session_without_touching_foreground() {
    use crate::ipc::proto::turn::TurnState;
    let mut f = TurnFixture::new();
    let fg_id = f.state.rest.fg_mut().begin_turn();
    let mut other = crate::app::state::SessionRuntime::new();
    let other_id = other.begin_turn();
    other.waiting = true;
    f.state.rest.sessions.push(other);
    crate::app::runtime::stream::finish_stream(&mut f.state.rest, 1, Some("producer disconnected".into()));
    assert_eq!(f.state.rest.fg().active_turn.as_ref().unwrap().id, fg_id);
    let completed = f.state.rest.sessions[1].last_turn.as_ref().unwrap();
    assert_eq!(completed.id, other_id);
    assert_eq!(completed.state, TurnState::Failed);
    assert_eq!(completed.error.as_deref(), Some("producer disconnected"));
}

#[test]
fn owned_enqueue_admission_is_bounded_ordered_and_requester_only() {
    use crate::ipc::proto::TurnDisposition;
    let mut f = TurnFixture::new();
    let enqueue = |text: String| ClientRequest::EnqueueFollowUp {
        request_id: text.clone(), text, attachments: vec![],
    };
    f.request(1, enqueue("idle".into()));
    assert!(matches!(f.result(), DaemonEvent::TurnResult { disposition: TurnDisposition::Rejected, .. }));
    assert!(f.state.rest.fg().active_turn.is_none());
    let id = f.state.rest.fg_mut().begin_turn();
    f.state.rest.fg_mut().waiting = true;
    f.state.rest.fg_mut().awaiting_approval = true;
    f.request(1, enqueue("  ".into()));
    assert!(matches!(f.result(), DaemonEvent::TurnResult { disposition: TurnDisposition::Rejected, .. }));
    for n in 0..5 {
        f.request(1, enqueue(n.to_string()));
        assert!(matches!(f.result(), DaemonEvent::TurnResult {
            disposition: TurnDisposition::Queued, turn_id: None, reason: None, request_id,
        } if request_id == n.to_string()));
    }
    f.request(1, enqueue("sixth".into()));
    assert!(matches!(f.result(), DaemonEvent::TurnResult {
        disposition: TurnDisposition::Rejected, reason: Some(reason), ..
    } if reason == "queue_full"));
    assert_eq!(f.state.rest.fg().pending_steer.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["0", "1", "2", "3", "4"]);
    assert_eq!(f.state.rest.pending_steer_sel, 4);
    assert_eq!(f.state.rest.fg().active_turn.as_ref().unwrap().id, id);
    f.hub.stream_deltas(&mut f.state);
    assert!(!f.replies[1].try_iter().any(|frame| matches!(frame.event,
        DaemonEvent::TurnResult { .. } | DaemonEvent::InterruptAndSubmitResult { .. })));
}

#[test]
fn owned_replacement_starts_new_id_preserves_queue_and_rejects_stale_stop() {
    use crate::ipc::proto::{TurnDisposition, TurnState};
    let mut f = TurnFixture::new();
    let old = f.state.rest.fg_mut().begin_turn();
    f.state.rest.fg_mut().waiting = true;
    f.state.rest.fg_mut().streaming = Some("partial".into());
    f.state.rest.fg_mut().pending_steer.push("keep queued".to_string().into());
    f.request(1, ClientRequest::InterruptAndSubmit {
        request_id: "replace".into(), turn_id: old.clone(), text: "replacement".into(), attachments: vec![],
    });
    let fresh = match f.result() {
        DaemonEvent::InterruptAndSubmitResult { request_id, disposition: TurnDisposition::Started,
            interrupted_turn_id: Some(id), turn_id: Some(fresh), reason: None } => {
            assert_eq!(request_id, "replace"); assert_eq!(id, old); fresh
        }
        other => panic!("expected replacement started, got {other:?}"),
    };
    assert_ne!(fresh, old);
    assert_eq!(f.state.rest.fg().last_turn.as_ref().unwrap().state, TurnState::Interrupted);
    assert_eq!(f.state.rest.fg().pending_steer[0].text, "keep queued");
    assert!(f.state.rest.fg().session.as_ref().unwrap().conversation.messages().iter()
        .any(|m| m.content.contains("partial") && m.content.contains("[interrupted]")));
    f.request(1, ClientRequest::InterruptAndSubmit {
        request_id: "stale".into(), turn_id: old, text: "too late".into(), attachments: vec![],
    });
    assert!(matches!(f.result(), DaemonEvent::InterruptAndSubmitResult {
        disposition: TurnDisposition::Rejected, interrupted_turn_id: None, reason: Some(reason), ..
    } if reason == "stale_turn"));
    assert_eq!(f.state.rest.fg().active_turn.as_ref().unwrap().id, fresh);
    assert!(f.state.rest.fg().waiting);
    f.hub.stream_deltas(&mut f.state);
    assert!(!f.replies[1].try_iter().any(|frame| matches!(frame.event, DaemonEvent::InterruptAndSubmitResult { .. })));
}

#[test]
fn owned_replacement_preflight_keeps_execution_queue_and_composer() {
    use crate::ipc::proto::{TurnAttachmentInput, TurnDisposition};
    let mut f = TurnFixture::new();
    let old = f.state.rest.fg_mut().begin_turn();
    f.state.rest.fg_mut().waiting = true;
    f.state.rest.fg_mut().streaming = Some("still running".into());
    f.state.rest.fg_mut().input = "draft".into();
    f.state.rest.fg_mut().cursor = 2;
    f.state.rest.fg_mut().pending_steer.push("keep".to_string().into());
    let (staged, _) = crate::model::attachment::ingest_paste_text(&f.path.join("pastes"), "staged").unwrap();
    f.state.rest.fg_mut().pending_attachments.push(staged.clone());
    for (target, text, attachments) in [
        ("stale".to_string(), "hello", vec![]),
        (old.clone(), " \n", vec![]),
        (old.clone(), "hello", vec![
            TurnAttachmentInput::PastedText { text: "valid first".into(), name: None },
            TurnAttachmentInput::ImageFile { path: "relative.png".into() },
        ]),
    ] {
        f.request(1, ClientRequest::InterruptAndSubmit { request_id: "reject".into(), turn_id: target, text: text.into(), attachments });
        assert!(matches!(f.result(), DaemonEvent::InterruptAndSubmitResult {
            disposition: TurnDisposition::Rejected, interrupted_turn_id: None, turn_id: None, reason: Some(_), ..
        }));
        let rt = f.state.rest.fg();
        assert_eq!(rt.active_turn.as_ref().unwrap().id, old);
        assert!(rt.waiting);
        assert_eq!(rt.streaming.as_deref(), Some("still running"));
        assert_eq!(rt.input, "draft"); assert_eq!(rt.cursor, 2);
        assert_eq!(rt.pending_attachments, std::slice::from_ref(&staged));
        assert_eq!(rt.pending_steer[0].text, "keep");
        assert!(rt.last_turn.is_none());
    }
}

#[test]
fn owned_replacement_startup_failure_records_interruption_not_started() {
    use crate::ipc::proto::{TurnDisposition, TurnState};
    for save_failure in [true, false] {
        let mut f = TurnFixture::new();
        let old = f.state.rest.fg_mut().begin_turn();
        f.state.rest.fg_mut().waiting = true;
        if save_failure {
            let blocked = f.path.join("not-a-directory");
            std::fs::write(&blocked, "file").unwrap();
            f.state.rest.fg_mut().session.as_mut().unwrap().path = blocked;
        } else {
            f.state.rest.fg_mut().session.as_mut().unwrap().conversation =
                crate::model::conversation::Conversation::from_messages(Vec::new());
        }
        f.request(1, ClientRequest::InterruptAndSubmit { request_id: "fails".into(), turn_id: old.clone(), text: "replacement".into(), attachments: vec![] });
        assert!(matches!(f.result(), DaemonEvent::InterruptAndSubmitResult {
            disposition: TurnDisposition::Rejected, interrupted_turn_id: Some(id), turn_id: None, reason: Some(_), ..
        } if id == old));
        assert!(f.state.rest.fg().active_turn.is_none());
        assert!(!f.state.rest.fg().waiting);
        assert_eq!(f.state.rest.fg().last_turn.as_ref().unwrap().state,
            if save_failure { TurnState::Interrupted } else { TurnState::Failed });
    }
}

#[test]
fn owned_attachments_are_explicit_and_never_capture_composer_media() {
    use crate::ipc::proto::{TurnAttachmentInput, TurnDisposition};
    for operation in ["submit", "enqueue", "replace"] {
        for with_attachments in [false, true] {
            let mut f = TurnFixture::new();
            let (staged, marker) = crate::model::attachment::ingest_paste_text(&f.path.join("pastes"), "COMPOSER ONLY").unwrap();
            f.state.rest.fg_mut().input = format!("draft {marker}");
            f.state.rest.fg_mut().cursor = 3;
            f.state.rest.fg_mut().pending_attachments.push(staged.clone());
            let draft = f.state.rest.fg().input.clone();
            let image = f.path.join("tiny.png");
            let image_bytes = b"\x89PNG\r\n\x1a\n";
            std::fs::write(&image, image_bytes).unwrap();
            let text = format!("owned @{}", image.display());
            let attachments = if with_attachments { vec![
                TurnAttachmentInput::ImageFile { path: image.to_string_lossy().into_owned() },
                TurnAttachmentInput::PastedText { text: "OWNED BODY".into(), name: Some("/tmp/notes\n.txt".into()) },
            ] } else { vec![] };
            let old = if operation != "submit" {
                let id = f.state.rest.fg_mut().begin_turn();
                f.state.rest.fg_mut().waiting = true;
                Some(id)
            } else { None };
            let request = match operation {
                "enqueue" => ClientRequest::EnqueueFollowUp { request_id: "owned".into(), text: text.clone(), attachments },
                "replace" => ClientRequest::InterruptAndSubmit { request_id: "owned".into(), turn_id: old.unwrap(), text: text.clone(), attachments },
                _ => ClientRequest::SubmitTurnWithAttachments { request_id: "owned".into(), text: text.clone(), attachments },
            };
            f.request(1, request);
            assert!(matches!(f.result(),
                DaemonEvent::TurnResult { disposition: TurnDisposition::Started | TurnDisposition::Queued, reason: None, .. }
                | DaemonEvent::InterruptAndSubmitResult { disposition: TurnDisposition::Started, reason: None, .. }));
            let rt = f.state.rest.fg();
            assert_eq!(rt.input, draft); assert_eq!(rt.cursor, 3);
            assert_eq!(rt.pending_attachments, std::slice::from_ref(&staged));
            let (content, media) = if operation == "enqueue" {
                let followup = &rt.pending_steer[0];
                (followup.text.as_str(), followup.attachments.as_slice())
            } else {
                let message = rt.session.as_ref().unwrap().conversation.messages().last().unwrap();
                (message.content.as_str(), message.attachments.as_slice())
            };
            assert!(content.starts_with(&text)); // @image tokens are not scanned.
            assert!(!content.contains("COMPOSER ONLY"));
            assert!(!media.contains(&staged));
            assert_eq!(media.len(), if with_attachments { 2 } else { 0 });
            if with_attachments {
                assert!(media[0].is_image()); assert!(media[1].is_pasted_text());
                assert_eq!(media[1].label.as_deref(), Some("notes.txt"));
                assert_eq!(std::fs::read(f.path.join(&media[0].rel_path)).unwrap(), image_bytes);
                assert_eq!(std::fs::read_to_string(f.path.join(&media[1].rel_path)).unwrap(), "OWNED BODY");
                assert!(content.contains(&format!("[Image #{}]", media[0].marker_n)));
                assert!(content.contains(if operation == "enqueue" { "[Pasted Text #" } else { "OWNED BODY" }));
            }
            assert!(f.replies[1].try_recv().is_err());
        }
    }
    let mut f = TurnFixture::new();
    let paste = TurnAttachmentInput::PastedText { text: "body".into(), name: None };
    f.request(1, ClientRequest::SubmitTurnWithAttachments { request_id: "limit".into(), text: "hello".into(), attachments: vec![paste.clone(); 17] });
    assert!(matches!(f.result(), DaemonEvent::TurnResult { disposition: TurnDisposition::Rejected, .. }));
    assert!(crate::app::runtime::actions::turn_input::prepare_with_limit(&f.state, "hello".into(), vec![paste], 3).is_err());
    let image = f.path.join("bounded.png");
    std::fs::write(&image, b"12345678").unwrap();
    assert!(crate::app::runtime::actions::turn_input::prepare_with_limit(&f.state, "hello".into(),
        vec![TurnAttachmentInput::ImageFile { path: image.to_string_lossy().into_owned() }], 4).is_err());
    assert!(!f.path.join("images").exists());
    assert!(!f.path.join("pastes").exists());
    assert!(f.state.rest.fg().active_turn.is_none());
}

// ─── subagent_risky = parent: a sub-agent's parked call over the daemon ──

/// Park one sub-agent call on session 0; returns the receiver the sub-agent
/// would read the owner's answer from.
fn park_subagent_call(
    state: &mut AppState,
    runtime: &tokio::runtime::Runtime,
) -> tokio::sync::mpsc::UnboundedReceiver<crate::app::subagent::ApprovalDecision> {
    use crate::app::subagent::{SubAgent, SubAgentApproval, SubAgentStatus};
    use crate::dto::chat::{FunctionCall, ToolCall};
    let abort = runtime.spawn(std::future::pending::<()>()).abort_handle();
    let (_events, rx) = tokio::sync::mpsc::unbounded_channel();
    let (inject_tx, _inject_rx) = tokio::sync::mpsc::unbounded_channel();
    let (approval_tx, decisions) = tokio::sync::mpsc::unbounded_channel();
    state.rest.sessions[0].subagents.push(SubAgent {
        id: 3,
        agent_name: "general".into(),
        label: "task".into(),
        model_id: String::new(),
        status: SubAgentStatus::Running,
        abort,
        rx,
        inject_tx,
        approval_tx,
        pending_approval: Some(SubAgentApproval {
            call: ToolCall {
                id: "w1".into(),
                kind: "function".into(),
                function: FunctionCall { name: "write".into(), arguments: "{}".into() },
            },
        }),
        transcript: Vec::new(),
        messages: Vec::new(),
        live_text: String::new(),
        tool_call_id: None,
        detached: true,
        nudged: true,
        ext_owned: false,
        usage_tokens_in: 0,
        usage_tokens_out: 0,
        usage_cost: 0.0,
        sdlc_active_node_id: None,
    });
    decisions
}

#[test]
fn approve_tool_answers_a_parked_sub_agent_call_by_its_projected_id() {
    use crate::app::subagent::ApprovalDecision;
    let mut f = TurnFixture::new();
    let mut decisions = park_subagent_call(&mut f.state, &f.runtime);
    // The model's own call id is not what the session shows; a stale or
    // foreign id is refused and leaves the call parked.
    for wrong in ["w1", "subagent-9:w1", "other"] {
        f.request(1, ClientRequest::ApproveTool { approve: true, call_id: Some(wrong.into()) });
        assert!(matches!(f.result(), DaemonEvent::Error(_)), "{wrong}");
        assert!(decisions.try_recv().is_err(), "{wrong}");
    }
    f.request(1, ClientRequest::ApproveTool { approve: true, call_id: Some("subagent-3:w1".into()) });
    assert_eq!(f.result(), DaemonEvent::Ack);
    assert!(matches!(decisions.try_recv(), Ok(ApprovalDecision::Approve { call_id }) if call_id == "w1"));
    assert!(!f.state.rest.fg().approval_parked());
}

#[test]
fn detached_park_timeout_denies_a_sub_agent_call_and_keeps_the_agent_running() {
    use crate::app::subagent::{ApprovalDecision, SubAgentStatus};
    let mut state = AppState::new(Mode::Chat);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut decisions = park_subagent_call(&mut state, &runtime);

    // Attached: never denied. Detached and inside the window: stamped, not denied.
    assert!(!service_approval_park_timeouts(&mut state, true));
    assert!(!service_approval_park_timeouts(&mut state, false));
    assert!(state.rest.sessions[0].park_started_at.is_some());
    assert!(decisions.try_recv().is_err());

    let past = Instant::now()
        .checked_sub(APPROVAL_PARK_TIMEOUT + Duration::from_secs(1))
        .expect("instant far enough in the past");
    state.rest.sessions[0].park_started_at = Some(past);
    assert!(service_approval_park_timeouts(&mut state, false));
    assert!(matches!(decisions.try_recv(), Ok(ApprovalDecision::Deny { .. })));
    let s = &state.rest.sessions[0];
    assert!(!s.approval_parked());
    assert!(s.park_started_at.is_none());
    assert!(matches!(s.subagents[0].status, SubAgentStatus::Running));
}

// ─── session_patch opt-in: lean first snapshot, silent token churn ──

#[test]
fn session_patch_client_gets_lean_snapshots_and_no_frames_for_hidden_token_churn() {
    use crate::app::subagent::{SubAgent, SubAgentStatus};
    use crate::dto::chat::{ChatMessage, Role};
    use crate::ipc::proto::ClientSync;
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let abort = rt.spawn(std::future::pending::<()>()).abort_handle();
    let (_events, rx) = tokio::sync::mpsc::unbounded_channel();
    let (inject_tx, _inject_rx) = tokio::sync::mpsc::unbounded_channel();
    let (approval_tx, _decisions) = tokio::sync::mpsc::unbounded_channel();
    state.rest.sessions[0].subagents.push(SubAgent {
        id: 0,
        agent_name: "general".into(),
        label: "task".into(),
        model_id: String::new(),
        status: SubAgentStatus::Running,
        abort,
        rx,
        inject_tx,
        approval_tx,
        pending_approval: None,
        transcript: vec!["step one".into(), "step two".into()],
        messages: vec![
            ChatMessage::new(Role::User, "go"),
            ChatMessage::new(Role::Assistant, "working"),
        ],
        live_text: "x".repeat(300),
        tool_call_id: None,
        detached: false,
        nudged: false,
        ext_owned: false,
        usage_tokens_in: 0,
        usage_tokens_out: 0,
        usage_cost: 0.0,
        sdlc_active_node_id: None,
    });
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (lean_tx, lean_rx) = std::sync::mpsc::channel::<DaemonFrame>();
    let (plain_tx, plain_rx) = std::sync::mpsc::channel::<DaemonFrame>();
    for (client_id, frame_tx, sync) in [
        (1, lean_tx, Some(ClientSync { session_patch: true, progress_deltas: true, history_window: None })),
        (2, plain_tx, None),
    ] {
        hub.handle_inbound(HubInbound::Register { client_id, frame_tx }, &mut state, &mut client, &h);
        hub.handle_inbound(
            HubInbound::Request {
                client_id,
                req: ClientRequest::Attach { foreground_id: None, cwd: None, sync },
            },
            &mut state,
            &mut client,
            &h,
        );
    }
    let first_snapshot = |rx: &std::sync::mpsc::Receiver<DaemonFrame>| {
        match rx.try_recv().expect("hello").event {
            DaemonEvent::Hello { capabilities, .. } => {
                assert!(capabilities.iter().any(|c| c == "session_patch"));
            }
            other => panic!("expected Hello, got {other:?}"),
        }
        match rx.try_recv().expect("snapshot").event {
            DaemonEvent::Snapshot(snap) => snap,
            other => panic!("expected Snapshot, got {other:?}"),
        }
    };
    let lean = first_snapshot(&lean_rx);
    let agent = &lean.sessions[0].subagents[0];
    assert!(agent.messages.is_empty() && agent.transcript.is_empty());
    assert!(agent.live_text.chars().count() <= 256);
    assert_eq!(agent.steps, 0, "hidden agent steps are zeroed while the panel is closed");
    let plain = first_snapshot(&plain_rx);
    let agent = &plain.sessions[0].subagents[0];
    assert_eq!(agent.messages.len(), 2);
    assert_eq!(agent.transcript.len(), 2);
    assert_eq!(agent.live_text.len(), 300);

    for _ in 0..3 {
        state.rest.sessions[0].subagents[0].live_text.push_str(&"y".repeat(100));
        hub.stream_deltas(&mut state);
        assert!(lean_rx.try_recv().is_err(), "past the head the patch client hears nothing");
        assert!(
            matches!(plain_rx.try_recv().map(|f| f.event), Ok(DaemonEvent::Snapshot(_))),
            "a plain client still resyncs on every token"
        );
    }

    // A tool step on the main session: a small patch, not a snapshot.
    state.rest.sessions[0].tool_idx += 1;
    hub.stream_deltas(&mut state);
    assert!(matches!(
        lean_rx.try_recv().map(|f| f.event),
        Ok(DaemonEvent::Delta(StateDelta::SessionPatch(p))) if p.tool_idx == 1
    ));
    assert!(matches!(plain_rx.try_recv().map(|f| f.event), Ok(DaemonEvent::Snapshot(_))));
}

// ─── history_window opt-in: windowed snapshots, absolute progress, epochs, paging ──

#[test]
fn history_window_client_gets_tail_window_epochs_and_history_pages() {
    use crate::dto::chat::{ChatMessage, Role};
    use crate::ipc::proto::{ClientSync, HistoryWindow, StateSnapshot};
    use std::sync::mpsc::Receiver;

    // 500 messages: system, then user / assistant / tool / assistant repeating.
    let history: Vec<ChatMessage> = (0..500)
        .map(|i| {
            let role = match i % 4 {
                _ if i == 0 => Role::System,
                1 => Role::User,
                3 => Role::Tool,
                _ => Role::Assistant,
            };
            ChatMessage::new(role, format!("message {i} {}", "x".repeat(100)))
        })
        .collect();
    let path = std::env::temp_dir().join(format!("koma-ipc-window-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&path).unwrap();
    let session = crate::model::session::Session::new(
        uuid::Uuid::new_v4().to_string(),
        path.clone(),
        "window-test".into(),
        crate::model::settings::Settings::default(),
        crate::model::conversation::Conversation::from_messages(history.clone()),
    );
    let mut state = AppState::new(Mode::Chat);
    state.rest.fg_mut().session = Some(session);
    let session_id = state.rest.fg().id.clone();
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();

    // 101 messages walk back to index 399, a tool result, so the window opens at 400.
    let windowed = || {
        Some(ClientSync {
            progress_deltas: true,
            session_patch: true,
            history_window: Some(HistoryWindow { tail_messages: 101, tail_bytes: 1 << 20 }),
        })
    };
    let connect = |hub: &mut DaemonHub,
                   state: &mut AppState,
                   client: &mut Option<Arc<OpenRouterClient>>,
                   client_id: u64,
                   sync: Option<ClientSync>| {
        let (frame_tx, frame_rx) = std::sync::mpsc::channel::<DaemonFrame>();
        hub.handle_inbound(HubInbound::Register { client_id, frame_tx }, state, client, &h);
        hub.handle_inbound(
            HubInbound::Request {
                client_id,
                req: ClientRequest::Attach { foreground_id: None, cwd: None, sync },
            },
            state,
            client,
            &h,
        );
        match frame_rx.try_recv().expect("hello").event {
            DaemonEvent::Hello { capabilities, .. } => {
                assert!(capabilities.iter().any(|c| c == "history_window"));
            }
            other => panic!("expected Hello, got {other:?}"),
        }
        frame_rx
    };
    let snapshot = |rx: &Receiver<DaemonFrame>| -> Box<StateSnapshot> {
        match rx.try_recv().map(|f| f.event) {
            Ok(DaemonEvent::Snapshot(snap)) => snap,
            other => panic!("expected Snapshot, got {other:?}"),
        }
    };

    let win_rx = connect(&mut hub, &mut state, &mut client, 1, windowed());
    let plain_rx = connect(&mut hub, &mut state, &mut client, 2, None);

    // Windowed first snapshot.
    let snap = snapshot(&win_rx);
    let s = &snap.sessions[0];
    assert_eq!(s.id, session_id);
    assert_eq!(s.messages_base, 400);
    assert!(s.messages_base > 0);
    assert_eq!(s.messages_base + s.messages.len(), s.messages_total);
    assert_eq!(s.messages_total, 500);
    assert_ne!(s.messages[0].role, Role::Tool, "no orphaned tool result first");
    assert_eq!(s.messages[..], history[400..]);
    let epoch0 = s.history_epoch;
    assert_ne!(epoch0, 0);

    // The plain client sees every message and none of the new fields.
    let plain = snapshot(&plain_rx);
    assert_eq!(plain.sessions[0].messages.len(), 500);
    let json = serde_json::to_value(&plain.sessions[0]).unwrap();
    for key in ["messages_base", "messages_total", "history_epoch"] {
        assert!(json.get(key).is_none(), "plain client wire carries no {key}");
    }

    // An append: absolute SessionProgress for the windowed client.
    fn conv(state: &mut AppState) -> &mut crate::model::conversation::Conversation {
        &mut state.rest.fg_mut().session.as_mut().unwrap().conversation
    }
    conv(&mut state).push_user("next");
    hub.stream_deltas(&mut state);
    match win_rx.try_recv().map(|f| f.event) {
        Ok(DaemonEvent::Delta(StateDelta::SessionProgress { from_index, messages, .. })) => {
            assert_eq!(from_index, 500);
            assert_eq!(messages.len(), 1);
        }
        other => panic!("expected SessionProgress, got {other:?}"),
    }
    assert!(win_rx.try_recv().is_err());
    plain_rx.try_iter().for_each(drop);

    // A non-history full snapshot (theme change): windowed, epoch kept.
    state.rest.config.theme = crate::model::app_config::ThemeMode::Light;
    hub.stream_deltas(&mut state);
    let snap = snapshot(&win_rx);
    let s = &snap.sessions[0];
    assert_eq!((s.messages_base, s.messages_total), (400, 501));
    assert_eq!(s.messages_base + s.messages.len(), 501);
    assert_eq!(s.history_epoch, epoch0, "a non-rewrite full snapshot keeps the epoch");
    assert_eq!(plain_rx.try_iter().count(), 1);

    // A plain client's SetStreamView forces a resync for everyone; the windowed
    // client's history was not rewritten, so its epoch must hold.
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 2,
            req: ClientRequest::SetStreamView { subagent: Some(0), bash: None, session: None },
        },
        &mut state,
        &mut client,
        &h,
    );
    hub.stream_deltas(&mut state);
    let snap = snapshot(&win_rx);
    assert_eq!(snap.sessions[0].history_epoch, epoch0, "a forced resync is not a rewrite");
    plain_rx.try_iter().for_each(drop);

    // GetHistory before the window: the adjacent older page, and nothing else.
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::GetHistory {
                request_id: "older".into(),
                session_id: session_id.clone(),
                before: Some(400),
                after: None,
                max_messages: 50,
                max_bytes: 1 << 20,
            },
        },
        &mut state,
        &mut client,
        &h,
    );
    match win_rx.try_recv().map(|f| f.event) {
        Ok(DaemonEvent::HistoryPage { request_id, session_id: sid, from_index, total, history_epoch, messages }) => {
            assert_eq!(request_id, "older");
            assert_eq!(sid, session_id);
            assert_eq!(from_index, 350);
            assert_eq!(from_index + messages.len(), 400);
            assert_eq!(messages[..], history[350..400]);
            assert_eq!(total, 501);
            assert_eq!(history_epoch, epoch0);
        }
        other => panic!("expected HistoryPage, got {other:?}"),
    }
    assert!(win_rx.try_recv().is_err());
    assert!(plain_rx.try_recv().is_err(), "the page goes to the requester only");
    // GetHistory leaves the stream untouched: nothing changed, nothing sent.
    hub.stream_deltas(&mut state);
    assert!(win_rx.try_recv().is_err());
    // An unknown session answers with an empty page.
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::GetHistory {
                request_id: "nope".into(),
                session_id: "missing".into(),
                before: None,
                after: Some(0),
                max_messages: 50,
                max_bytes: 1 << 20,
            },
        },
        &mut state,
        &mut client,
        &h,
    );
    assert!(matches!(
        win_rx.try_recv().map(|f| f.event),
        Ok(DaemonEvent::HistoryPage { total: 0, ref messages, .. }) if messages.is_empty()
    ));

    // GetHistory serves the client's baseline, not live state that has moved on.
    conv(&mut state).push_user("live only");
    hub.handle_inbound(
        HubInbound::Request {
            client_id: 1,
            req: ClientRequest::GetHistory {
                request_id: "baseline".into(),
                session_id: session_id.clone(),
                before: Some(400),
                after: None,
                max_messages: 50,
                max_bytes: 1 << 20,
            },
        },
        &mut state,
        &mut client,
        &h,
    );
    match win_rx.try_recv().map(|f| f.event) {
        Ok(DaemonEvent::HistoryPage { total, .. }) => assert_eq!(total, 501),
        other => panic!("expected HistoryPage, got {other:?}"),
    }
    hub.stream_deltas(&mut state);
    win_rx.try_iter().for_each(drop);
    plain_rx.try_iter().for_each(drop);
    conv(&mut state).truncate_to_before_index(501);
    hub.stream_deltas(&mut state);
    let snap = snapshot(&win_rx);
    assert_eq!(snap.sessions[0].messages_total, 501);
    assert_eq!(snap.sessions[0].history_epoch, epoch0 + 1);
    plain_rx.try_iter().for_each(drop);
    let epoch0 = epoch0 + 1;

    // A rewind bumps the epoch.
    conv(&mut state).truncate_to_before_index(450);
    hub.stream_deltas(&mut state);
    let snap = snapshot(&win_rx);
    let s = &snap.sessions[0];
    assert_eq!(s.messages_total, 450);
    assert_eq!(s.messages_base + s.messages.len(), 450);
    assert_eq!(s.history_epoch, epoch0 + 1);
    plain_rx.try_iter().for_each(drop);

    // ListSessions replaces the baseline like Resync, so it bumps too.
    hub.handle_inbound(HubInbound::Request { client_id: 1, req: ClientRequest::ListSessions }, &mut state, &mut client, &h);
    let snap = snapshot(&win_rx);
    assert_eq!(snap.sessions[0].history_epoch, epoch0 + 2);
    win_rx.try_iter().for_each(drop);

    // Resync bumps it again.
    hub.handle_inbound(HubInbound::Request { client_id: 1, req: ClientRequest::Resync }, &mut state, &mut client, &h);
    let snap = snapshot(&win_rx);
    assert_eq!(snap.sessions[0].history_epoch, epoch0 + 3);
    assert_eq!(snap.sessions[0].messages_total, 450);

    // A second windowed connection gets its own epoch.
    let other_rx = connect(&mut hub, &mut state, &mut client, 3, windowed());
    let other = snapshot(&other_rx);
    let other_epoch = other.sessions[0].history_epoch;
    assert_ne!(other_epoch, 0);
    for seen in [epoch0, epoch0 + 1, epoch0 + 2, epoch0 + 3] {
        assert_ne!(other_epoch, seen);
    }
    // The plain client still gets the whole history.
    hub.handle_inbound(HubInbound::Request { client_id: 2, req: ClientRequest::Resync }, &mut state, &mut client, &h);
    let plain = snapshot(&plain_rx);
    assert_eq!(plain.sessions[0].messages.len(), 450);
    assert_eq!(
        (plain.sessions[0].messages_base, plain.sessions[0].messages_total, plain.sessions[0].history_epoch),
        (0, 0, 0)
    );
    let _ = std::fs::remove_dir_all(&path);
}

/// A cursor-only `ReplaceInput` (the client moving the caret inside a recalled
/// prompt) keeps history recall, so the next Up reaches the older entry. A real
/// text change still leaves recall.
#[test]
fn cursor_only_replace_input_keeps_history_recall() {
    use crate::app::state::HistoryRecallEntry;
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (tx, _rx) = std::sync::mpsc::channel::<DaemonFrame>();
    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx: tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    let users: Vec<HistoryRecallEntry> = ["older", "newest\nsecond line"]
        .iter()
        .map(|text| HistoryRecallEntry {
            content: (*text).to_string(),
            attachments: Vec::new(),
        })
        .collect();
    state.rest.fg_mut().history_prev(&users);
    assert_eq!(state.rest.fg().input, "newest\nsecond line");
    let replace = |hub: &mut DaemonHub, state: &mut AppState, client: &mut _, text: &str, cursor| {
        hub.handle_inbound(
            HubInbound::Request {
                client_id: 1,
                req: ClientRequest::ReplaceInput {
                    text: text.to_string(),
                    cursor,
                },
            },
            state,
            client,
            &h,
        );
    };
    replace(&mut hub, &mut state, &mut client, "newest\nsecond line", 2);
    assert_eq!(state.rest.fg().hist_idx, Some(1), "cursor-only flush keeps recall");
    assert_eq!(state.rest.fg().cursor, 2);
    state.rest.fg_mut().history_prev(&users);
    assert_eq!(state.rest.fg().input, "older", "the next Up reaches the older entry");
    replace(&mut hub, &mut state, &mut client, "older!", 6);
    assert_eq!(state.rest.fg().hist_idx, None, "a text change leaves recall");
}

/// A cursor-only `ReplaceInput` disarms a pending double-Esc, as any non-Esc key
/// does. Esc, Left, Esc must not clear the draft: the client flushes the caret
/// move before the second Esc and counts that Esc as a first press.
#[test]
fn cursor_only_replace_input_disarms_double_esc() {
    let mut state = AppState::new(Mode::Chat);
    let (mut client, rt) = ctx();
    let h = rt.handle().clone();
    let (mut hub, _runner_tx) = DaemonHub::new();
    let (tx, _rx) = std::sync::mpsc::channel::<DaemonFrame>();
    hub.handle_inbound(
        HubInbound::Register {
            client_id: 1,
            frame_tx: tx,
        },
        &mut state,
        &mut client,
        &h,
    );
    let replace = |hub: &mut DaemonHub, state: &mut AppState, client: &mut _, text: &str, cursor| {
        hub.handle_inbound(
            HubInbound::Request {
                client_id: 1,
                req: ClientRequest::ReplaceInput {
                    text: text.to_string(),
                    cursor,
                },
            },
            state,
            client,
            &h,
        );
    };
    replace(&mut hub, &mut state, &mut client, "abc", 3);
    state.rest.last_esc = Some(std::time::Instant::now());
    replace(&mut hub, &mut state, &mut client, "abc", 3);
    assert!(state.rest.last_esc.is_some(), "an unchanged flush keeps the Esc armed");
    replace(&mut hub, &mut state, &mut client, "abc", 2);
    assert!(state.rest.last_esc.is_none(), "a caret move disarms the double Esc");
    assert_eq!(state.rest.fg().input, "abc");
    assert_eq!(state.rest.fg().cursor, 2);
}
