#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures_util::future::BoxFuture;
use tokio::sync::mpsc::unbounded_channel;

use crate::ipc::client;
use crate::ipc::frame::{read_frame_from, write_frame_to, FrameReader};
use crate::ipc::proto::{ClientRequest, DaemonEvent, DaemonFrame, SessionStatus};
use crate::ipc::split_stream;
use crate::room::actor::{ActorMsg, NoBuiltins, RoomConfig, RoomEvent, StatusSnapshot};
use crate::room::lane::{ModelClient, ModelReply, ModelRequest};
use crate::room::wire::{RoomAck, RoomClient, RoomServer, SdkAttachment};

use super::assemble::RoomSession;

struct Scripted {
    text: String,
}

impl ModelClient for Scripted {
    fn stream<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        let text = self.text.clone();
        Box::pin(async move { ModelReply { text, ..Default::default() } })
    }
}

/// A name no other test in this process has, even when two start in the same clock tick.
fn unique() -> String {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{nanos}-{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

fn sock_path() -> PathBuf {
    let nanos = unique();
    #[cfg(unix)]
    {
        let dir = std::env::temp_dir().join(format!("koma-room-wire-{nanos}"));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir.join("room.sock")
    }
    #[cfg(windows)]
    {
        PathBuf::from(format!(r"\\.\pipe\koma-room-wire-{nanos}"))
    }
}

async fn write<T: serde::Serialize>(write: &mut crate::ipc::IpcWriteHalf, value: &T) {
    let bytes = serde_json::to_vec(value).expect("json");
    write_frame_to(write, &bytes).await.expect("write");
}

async fn read<T: serde::de::DeserializeOwned>(
    read: &mut crate::ipc::IpcReadHalf,
    reader: &mut FrameReader,
) -> T {
    let bytes = read_frame_from(read, reader).await.expect("read");
    serde_json::from_slice(&bytes).expect("decode")
}

#[tokio::test]
async fn a_client_sends_a_line_and_reads_the_chief() {
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("koma-room-wire-sess-{nanos}"));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let sock = sock_path();
    let listener = crate::ipc::server::bind(&sock).expect("bind");
    let model = Arc::new(Scripted { text: "Hello, I am the Chief.".into() });
    let mut session = RoomSession::open(&dir, model, Arc::new(NoBuiltins), RoomConfig::default()).expect("open");
    let (dummy_tx, dummy_rx) = unbounded_channel();
    drop(dummy_tx);
    let events = std::mem::replace(&mut session.room.events, dummy_rx);
    let to_actor = session.room.to_actor.clone();
    let status = SessionStatus {
        session_id: "sess-1".into(),
        name: "secure".into(),
        pwd: dir.display().to_string(),
        working: false,
    };
    let shutting_down = Arc::new(AtomicBool::new(false));
    let serve = tokio::spawn(super::serve::run(
        listener,
        to_actor,
        events,
        status,
        Arc::clone(&shutting_down),
        super::models::test_book(&dir),
        Arc::new(super::stage::Staging::new(&dir)),
    ));

    let probe = client::connect(&sock).await.expect("probe connect");
    let (mut probe_read, mut probe_write) = split_stream(probe);
    write(&mut probe_write, &ClientRequest::Status).await;
    let mut probe_reader = FrameReader::new();
    let frame: DaemonFrame = read(&mut probe_read, &mut probe_reader).await;
    match frame.event {
        DaemonEvent::Status(got) => {
            assert_eq!(got.session_id, "sess-1");
            assert_eq!(got.name, "secure");
        }
        other => panic!("status probe got {other:?}"),
    }
    drop(probe_read);
    drop(probe_write);

    let stream = client::connect(&sock).await.expect("attach connect");
    let (mut read_half, mut write_half) = split_stream(stream);
    let mut reader = FrameReader::new();
    write(&mut write_half, &RoomClient::Hello).await;
    let welcome: RoomServer = read(&mut read_half, &mut reader).await;
    assert!(matches!(&welcome, RoomServer::Hello { kind, .. } if kind == "secure"), "{welcome:?}");
    write(&mut write_half, &RoomClient::User { text: "hi".into() }).await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let chief = loop {
        let frame: RoomServer = tokio::time::timeout_at(deadline, read_frame_from(&mut read_half, &mut reader))
            .await
            .expect("chief timed out")
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .expect("chief frame");
        if let RoomServer::Chief { text } = frame {
            break text;
        }
    };
    assert!(chief.contains("Chief"), "{chief}");

    write(&mut write_half, &RoomClient::Quit).await;
    let closing: RoomServer = read(&mut read_half, &mut reader).await;
    assert_eq!(closing, RoomServer::Closed);

    let stop = client::connect(&sock).await.expect("quit connect");
    let (_stop_read, mut stop_write) = split_stream(stop);
    write(&mut stop_write, &ClientRequest::QuitDaemon).await;
    drop(_stop_read);
    drop(stop_write);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !shutting_down.load(Ordering::Relaxed) {
        if tokio::time::Instant::now() > deadline {
            panic!("QuitDaemon did not stop the secure daemon");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    serve.abort();
    let _ = session.room.to_actor.send(ActorMsg::Shutdown);
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
    #[cfg(unix)]
    let _ = std::fs::remove_file(&sock);
}

/// A serve loop fed by hand, with no actor, so the test controls what was said and when.
struct Bench {
    sock: PathBuf,
    dir: PathBuf,
    events: tokio::sync::mpsc::UnboundedSender<RoomEvent>,
    from_clients: tokio::sync::mpsc::UnboundedReceiver<ActorMsg>,
    serve: tokio::task::JoinHandle<()>,
}

/// A named pipe has no folder of its own, so the room's files go in a real temp directory.
fn bench_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("koma-room-bench-{}", unique()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn bench() -> Bench {
    let dir = bench_dir();
    let book = super::models::test_book(&dir);
    bench_with(dir, book)
}

fn bench_with(dir: PathBuf, book: Arc<super::models::ModelBook>) -> Bench {
    let sock = sock_path();
    let listener = crate::ipc::server::bind(&sock).expect("bind");
    let (events, events_rx) = unbounded_channel();
    let (to_actor, from_clients) = unbounded_channel();
    let status = SessionStatus { session_id: "s".into(), name: "secure".into(), pwd: String::new(), working: false };
    let serve = tokio::spawn(super::serve::run(listener, to_actor, events_rx, status, Arc::new(AtomicBool::new(false)), book, Arc::new(super::stage::Staging::new(&dir))));
    Bench { sock, dir, events, from_clients, serve }
}

impl Bench {
    fn say(&self, text: &str) {
        self.events.send(RoomEvent::Chief(text.into())).expect("serve alive");
    }

    fn status(&self, open: usize) {
        let mut snapshot = StatusSnapshot::default();
        snapshot.counts.open = open;
        self.events.send(RoomEvent::Status(snapshot)).expect("serve alive");
    }

    /// Let the serve loop take what was sent before anyone attaches.
    async fn settle(&self) {
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    async fn attach(&self) -> (crate::ipc::IpcReadHalf, crate::ipc::IpcWriteHalf, FrameReader, usize) {
        let (read_half, write_half, reader, welcome) = self.attach_hello().await;
        let RoomServer::Hello { replayed, .. } = welcome else { panic!("first frame was {welcome:?}") };
        (read_half, write_half, reader, replayed)
    }

    async fn attach_hello(&self) -> (crate::ipc::IpcReadHalf, crate::ipc::IpcWriteHalf, FrameReader, RoomServer) {
        let stream = client::connect(&self.sock).await.expect("attach");
        let (mut read_half, mut write_half) = split_stream(stream);
        let mut reader = FrameReader::new();
        write(&mut write_half, &RoomClient::Hello).await;
        let welcome: RoomServer = read(&mut read_half, &mut reader).await;
        (read_half, write_half, reader, welcome)
    }

    /// The next message for the actor other than the status request an attach makes.
    async fn delivered(&mut self) -> ActorMsg {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(5), self.from_clients.recv())
                .await
                .expect("timed out waiting for the actor")
                .expect("serve alive");
            if message != ActorMsg::Resync {
                return message;
            }
        }
    }

    /// Nothing but status requests reached the actor.
    fn nothing_delivered(&mut self) {
        while let Ok(message) = self.from_clients.try_recv() {
            assert_eq!(message, ActorMsg::Resync, "nothing is delivered");
        }
    }

    fn stop(self) {
        self.serve.abort();
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.sock);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn next(read_half: &mut crate::ipc::IpcReadHalf, reader: &mut FrameReader) -> RoomServer {
    let deadline = Duration::from_secs(5);
    let bytes = tokio::time::timeout(deadline, read_frame_from(read_half, reader))
        .await
        .expect("timed out waiting for a frame")
        .expect("read");
    serde_json::from_slice(&bytes).expect("decode")
}

#[tokio::test]
async fn a_client_that_attaches_late_gets_what_was_said_while_nobody_listened() {
    let mut b = bench();
    b.say("good morning");
    b.say("scanning now");
    b.status(1);
    b.status(2);
    b.settle().await;

    let (mut r, _w, mut reader, replayed) = b.attach().await;
    assert_eq!(replayed, 3, "the latest status and two lines");
    assert!(matches!(next(&mut r, &mut reader).await, RoomServer::Status { open: 2, .. }));
    assert_eq!(next(&mut r, &mut reader).await, RoomServer::Chief { text: "good morning".into() });
    assert_eq!(next(&mut r, &mut reader).await, RoomServer::Chief { text: "scanning now".into() });
    assert_eq!(b.from_clients.recv().await, Some(ActorMsg::Resync), "an attach asks for a current status");

    b.say("live line");
    assert_eq!(next(&mut r, &mut reader).await, RoomServer::Chief { text: "live line".into() });
    b.stop();
}

#[tokio::test]
async fn a_second_attach_sees_the_history_once_and_in_order() {
    let b = bench();
    b.say("one");
    b.settle().await;
    let (r1, w1, _reader1, replayed) = b.attach().await;
    assert_eq!(replayed, 1);
    drop((r1, w1));

    b.say("two while detached");
    b.settle().await;
    let (mut r, _w, mut reader, replayed) = b.attach().await;
    assert_eq!(replayed, 2);
    assert_eq!(next(&mut r, &mut reader).await, RoomServer::Chief { text: "one".into() });
    assert_eq!(next(&mut r, &mut reader).await, RoomServer::Chief { text: "two while detached".into() });
    b.stop();
}

#[tokio::test]
async fn an_attach_to_a_quiet_room_replays_nothing() {
    let b = bench();
    let (_r, _w, _reader, replayed) = b.attach().await;
    assert_eq!(replayed, 0);
    b.stop();
}

#[tokio::test]
async fn a_client_lists_models_and_sets_one() {
    let bench = bench();
    let (mut read_half, mut write_half, mut reader, _) = bench.attach().await;
    write(&mut write_half, &RoomClient::Models).await;
    let RoomServer::Models { choices, lanes } = next_matching(&mut read_half, &mut reader, |f| matches!(f, RoomServer::Models { .. })).await else { unreachable!() };
    assert_eq!(choices.len(), 2);
    assert!(lanes.iter().any(|l| l.avatar == "red" && l.lane == "work"));
    write(&mut write_half, &RoomClient::SetModel { avatar: "red".into(), lane: "work".into(), model: "m2".into() }).await;
    // An older list may still be on its way; wait for the one that carries the change. A refusal
    // arrives as a notice, and says why.
    let lanes = loop {
        match next(&mut read_half, &mut reader).await {
            RoomServer::Models { lanes, .. } if lanes.iter().any(|l| l.avatar == "red" && l.lane == "work" && l.model == "Strong") => break lanes,
            RoomServer::Notice { text } => panic!("the model was refused: {text}"),
            _ => {}
        }
    };
    assert_eq!(lanes.iter().find(|l| l.avatar == "red" && l.lane == "work").expect("row").model, "Strong");
    write(&mut write_half, &RoomClient::SetModel { avatar: "red".into(), lane: "work".into(), model: "nope".into() }).await;
    let note = next_matching(&mut read_half, &mut reader, |f| matches!(f, RoomServer::Notice { .. })).await;
    assert_eq!(note, RoomServer::Notice { text: "that model is not registered".into() });
    bench.stop();
}

// Pastes a file path, which the shared helper cannot read on Windows (backslash escapes).
#[cfg(unix)]
#[tokio::test]
async fn a_paste_is_answered_with_what_goes_in_the_draft_and_the_message_carries_the_image() {
    let mut bench = bench();
    let (mut read_half, mut write_half, mut reader, _) = bench.attach().await;
    write(&mut write_half, &RoomClient::Paste { text: "pwd".into() }).await;
    let pasted = next_matching(&mut read_half, &mut reader, |f| matches!(f, RoomServer::Pasted { .. })).await;
    assert_eq!(pasted, RoomServer::Pasted { insert: "pwd".into() });
    let long = "row\n".repeat(20);
    write(&mut write_half, &RoomClient::Paste { text: long.clone() }).await;
    let pasted = next_matching(&mut read_half, &mut reader, |f| matches!(f, RoomServer::Pasted { .. })).await;
    assert_eq!(pasted, RoomServer::Pasted { insert: "[Pasted Text #1]".into() });
    write(&mut write_half, &RoomClient::User { text: "read [Pasted Text #1]".into() }).await;
    let text = loop {
        match bench.from_clients.recv().await.expect("the actor was told") {
            ActorMsg::User(text) => break text,
            ActorMsg::Resync => {}
            other => panic!("expected a plain user message, got {other:?}"),
        }
    };
    assert!(text.contains("<<<pasted_text n=1") && text.contains(&long), "the chip is expanded for the model");
    bench.stop();
}

#[tokio::test]
async fn browse_and_open_reach_the_actor_and_a_browse_event_becomes_a_frame() {
    let mut bench = bench();
    let (_read, mut write_half, _reader, _) = bench.attach().await;
    write(&mut write_half, &RoomClient::Browse).await;
    write(&mut write_half, &RoomClient::Open { key: "claims/a".into() }).await;
    let (mut browse, mut open) = (false, false);
    while !(browse && open) {
        match bench.from_clients.recv().await.expect("the actor was told") {
            ActorMsg::Browse => browse = true,
            ActorMsg::Open { key } => open = key == "claims/a",
            _ => {}
        }
    }
    let frame = RoomServer::from_event(RoomEvent::Browse(crate::room::browse::Browse::default()));
    assert_eq!(frame, RoomServer::Browse { shelf: Vec::new(), goals: Vec::new(), reports: Vec::new() });
    assert!(!frame.is_history(), "a browse answer is not replayed to a late client");
    bench.stop();
}

#[tokio::test]
async fn the_notes_frames_have_their_wire_shape_and_reach_the_actor() {
    assert_eq!(serde_json::to_value(RoomClient::Notes).unwrap(), serde_json::json!("notes"));
    assert_eq!(serde_json::to_value(RoomClient::DeleteNote { key: "kb/a".into() }).unwrap(), serde_json::json!({"delete_note": {"key": "kb/a"}}));
    let note = crate::room::shelf::Note { key: "kb/a".into(), revision: 1, updated: 2, kind: "gotcha".into(), title: "T".into(), body: "B".into(), files: vec!["a.rs".into()], author: "coder".into() };
    let frame = RoomServer::from_event(RoomEvent::Notes(vec![note]));
    assert_eq!(
        serde_json::to_value(&frame).unwrap(),
        serde_json::json!({"notes": {"notes": [{"key": "kb/a", "revision": 1, "updated": 2, "kind": "gotcha", "title": "T", "body": "B", "files": ["a.rs"], "author": "coder"}]}})
    );
    assert!(!frame.is_history(), "a notes answer is not replayed to a late client");
    let mut bench = bench();
    let (_read, mut write_half, _reader, _) = bench.attach().await;
    write(&mut write_half, &RoomClient::Notes).await;
    write(&mut write_half, &RoomClient::DeleteNote { key: "kb/a".into() }).await;
    let (mut listed, mut deleted) = (false, false);
    while !(listed && deleted) {
        match bench.from_clients.recv().await.expect("the actor was told") {
            ActorMsg::Notes => listed = true,
            ActorMsg::DeleteNote { key } => deleted = key == "kb/a",
            _ => {}
        }
    }
    bench.stop();
}

async fn next_matching(read_half: &mut crate::ipc::IpcReadHalf, reader: &mut FrameReader, want: impl Fn(&RoomServer) -> bool) -> RoomServer {
    loop {
        let frame = next(read_half, reader).await;
        if want(&frame) {
            return frame;
        }
    }
}

#[test]
fn a_part_frame_round_trips_and_is_kept_as_history() {
    use crate::room::actor::LanePart;
    let frame = RoomServer::Part {
        author: "chief".into(),
        lane: "chat".into(),
        part: LanePart::ToolCall { id: "c1".into(), name: "bash".into(), args: "{\"command\":\"pwd\"}".into() },
        audience: Some(crate::room::work::Audience::User),
    };
    let json = serde_json::to_string(&frame).expect("encode");
    assert!(json.contains("\"part\"") && json.contains("\"kind\":\"tool_call\""), "{json}");
    assert_eq!(serde_json::from_str::<RoomServer>(&json).expect("decode"), frame);
    assert!(frame.is_history(), "a late client replays the tool calls it missed");
}

#[test]
fn live_pieces_are_not_replayed_to_a_late_client() {
    use crate::room::actor::LanePart;
    let live = RoomServer::Part { author: "chief".into(), lane: "chat".into(), part: LanePart::TextDelta { text: "Hel".into() }, audience: None };
    assert!(!live.is_history());
    let json = serde_json::to_string(&live).expect("encode");
    assert_eq!(serde_json::from_str::<RoomServer>(&json).expect("decode"), live);
}

#[test]
fn a_saved_line_with_no_audience_still_loads_and_a_new_one_carries_it() {
    use crate::room::work::Audience;
    let old: RoomServer = serde_json::from_str(r#"{"visible":{"author":"chief","text":"Assignment for Lab Red: probe"}}"#).expect("an old line");
    assert!(matches!(old, RoomServer::Visible { audience: None, .. }));
    let new = RoomServer::Visible { author: "chief".into(), text: "t".into(), audience: Some(Audience::Team) };
    let json = serde_json::to_string(&new).expect("encode");
    assert!(json.contains("\"audience\":\"team\""), "{json}");
    assert_eq!(serde_json::from_str::<RoomServer>(&json).expect("decode"), new);
}

/// The next acknowledgement on the connection, skipping the room's own frames.
async fn next_ack(read_half: &mut crate::ipc::IpcReadHalf, reader: &mut FrameReader) -> RoomAck {
    loop {
        let bytes = tokio::time::timeout(Duration::from_secs(5), read_frame_from(read_half, reader))
            .await
            .expect("timed out waiting for an ack")
            .expect("read");
        if let Ok(ack) = serde_json::from_slice::<RoomAck>(&bytes) {
            return ack;
        }
        serde_json::from_slice::<RoomServer>(&bytes).expect("a room frame");
    }
}

fn sdk_user(id: &str, text: &str, attachments: Vec<SdkAttachment>) -> RoomClient {
    RoomClient::SdkUser { id: id.into(), text: text.into(), attachments }
}

const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0,
    0x1F, 0x15, 0xC4, 0x89, 0, 0, 0, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0, 1, 0, 0, 5, 0, 1, 0x0D, 0x0A, 0x2D, 0xB4, 0, 0, 0, 0,
    0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

#[tokio::test]
async fn the_hello_names_the_optional_frames_the_build_and_the_template() {
    let dir = bench_dir();
    let template = dir.join("template");
    std::fs::create_dir_all(&template).expect("mkdir");
    let overlay = dir.join("room");
    let registry = Arc::new(crate::room::registry::RegistryHandle::with_layers(Some(template), overlay.clone()).expect("registry"));
    let revision = registry.template_revision();
    assert!(revision.is_some());
    let book = Arc::new(super::models::ModelBook::new(
        &crate::model::app_config::AppConfig::default(),
        &crate::model::settings::Settings::default(),
        registry,
        overlay,
    ));
    let with_template = bench_with(dir, book);
    let (_r, _w, _reader, welcome) = with_template.attach_hello().await;
    let RoomServer::Hello { kind, replayed, features, version, template_revision, preset, layout, commands, lineup, lineup_total } = welcome else { panic!("{welcome:?}") };
    assert_eq!((kind.as_str(), replayed), ("secure", 0));
    assert_eq!(features, vec!["sdk_user".to_string(), "sdk_reload".to_string()]);
    assert_eq!(version, crate::model::store::build_fingerprint());
    assert_eq!(template_revision, revision);
    // The security room says so: its layout, its commands and its roster, additively.
    assert_eq!((preset.as_str(), layout.as_str()), ("security", "security"));
    assert!(commands.iter().any(|c| c == "shelf") && !commands.iter().any(|c| c == "target"));
    assert!(lineup.iter().any(|m| m.avatar == "chief") && lineup_total == lineup.len());
    with_template.stop();

    // A room started without a template sends no revision.
    let bench = bench();
    let (_r, _w, _reader, welcome) = bench.attach_hello().await;
    assert!(matches!(welcome, RoomServer::Hello { template_revision: None, .. }), "{welcome:?}");
    bench.stop();
}

#[test]
fn a_hello_from_an_older_room_still_parses_and_the_terminal_frames_are_unchanged() {
    for old in [r#"{"hello":{"kind":"secure","replayed":2}}"#, r#"{"hello":{"kind":"secure"}}"#] {
        let hello: RoomServer = serde_json::from_str(old).expect("an older hello");
        let RoomServer::Hello { kind, features, version, template_revision, .. } = hello else { panic!("{hello:?}") };
        assert_eq!(kind, "secure");
        assert!(features.is_empty() && version.is_empty() && template_revision.is_none());
    }
    let new = RoomServer::hello(1, "v".into(), None);
    let json = serde_json::to_value(&new).expect("encode");
    assert_eq!(json["hello"]["kind"], "secure", "the terminal reads only the kind");
    assert!(json["hello"].get("template_revision").is_none());
    for key in ["preset", "layout", "commands", "lineup", "lineup_total"] {
        assert!(json["hello"].get(key).is_none(), "{key} is omitted when empty");
    }
    assert_eq!(serde_json::to_string(&RoomClient::User { text: "hi".into() }).expect("encode"), r#"{"user":{"text":"hi"}}"#);
    assert_eq!(serde_json::to_string(&RoomClient::Paste { text: "pwd".into() }).expect("encode"), r#"{"paste":{"text":"pwd"}}"#);
    assert_eq!(serde_json::to_string(&RoomClient::Hello).expect("encode"), r#""hello""#);
}

#[test]
fn the_sdk_frames_have_their_wire_shape() {
    let frame: RoomClient = serde_json::from_str(
        r#"{"sdk_user":{"id":"1","text":"hi","attachments":[{"kind":"image_file","path":"/a.png"},{"kind":"pasted_text","text":"x"}]}}"#,
    )
    .expect("sdk_user");
    assert_eq!(
        frame,
        sdk_user("1", "hi", vec![SdkAttachment::ImageFile { path: "/a.png".into() }, SdkAttachment::PastedText { text: "x".into() }])
    );
    assert_eq!(serde_json::from_str::<RoomClient>(r#"{"sdk_user":{"id":"2","text":"hi"}}"#).expect("no attachments"), sdk_user("2", "hi", Vec::new()));
    assert_eq!(serde_json::from_str::<RoomClient>(r#"{"sdk_reload":{"id":"3"}}"#).expect("sdk_reload"), RoomClient::SdkReload { id: "3".into() });
    let sent = serde_json::to_value(RoomAck::sent("1".into(), vec!["[Image #1]".into()])).expect("encode");
    assert_eq!(sent, serde_json::json!({"sdk_ack": {"id": "1", "ok": true, "inserts": ["[Image #1]"], "warnings": []}}));
    let refused = serde_json::to_value(RoomAck::refused("1".into(), "unreadable".into(), "no".into())).expect("encode");
    assert_eq!(refused, serde_json::json!({"sdk_ack": {"id": "1", "ok": false, "code": "unreadable", "error": "no", "inserts": [], "warnings": []}}));
    let reloaded = serde_json::to_value(RoomAck::reloaded("3".into(), 4, vec!["w".into()])).expect("encode");
    assert_eq!(reloaded, serde_json::json!({"sdk_ack": {"id": "3", "ok": true, "inserts": [], "version": 4, "warnings": ["w"]}}));
    assert!(serde_json::from_value::<RoomServer>(sent).is_err(), "an ack is not a room frame");
}

#[tokio::test]
async fn an_sdk_message_is_acked_and_reaches_the_actor_like_a_typed_line() {
    let mut bench = bench();
    let (mut r, mut w, mut reader, _) = bench.attach().await;

    write(&mut w, &sdk_user("a", "hi", Vec::new())).await;
    assert_eq!(next_ack(&mut r, &mut reader).await, RoomAck::sent("a".into(), Vec::new()));
    assert_eq!(bench.delivered().await, ActorMsg::User("hi".into()));

    let long = "row\n".repeat(20);
    write(&mut w, &sdk_user("b", "read this", vec![SdkAttachment::PastedText { text: long.clone() }])).await;
    let RoomAck::SdkAck { id, ok, inserts, .. } = next_ack(&mut r, &mut reader).await;
    assert_eq!((id.as_str(), ok), ("b", true));
    assert_eq!(inserts, vec!["[Pasted Text #1]".to_string()]);
    let ActorMsg::User(text) = bench.delivered().await else { panic!("expected a plain user message") };
    assert!(text.starts_with("read this\n<<<pasted_text n=1") && text.contains(&long), "{text}");

    let file = bench.dir.join("shot.png");
    std::fs::write(&file, PNG).expect("write image");
    let image = SdkAttachment::ImageFile { path: file.to_string_lossy().into_owned() };
    write(&mut w, &sdk_user("c", "what is this?", vec![image])).await;
    assert_eq!(next_ack(&mut r, &mut reader).await, RoomAck::sent("c".into(), vec!["[Image #1]".into()]));
    let ActorMsg::UserWith { text, images } = bench.delivered().await else { panic!("expected a message with an image") };
    assert_eq!(text, "what is this?\n[Image #1]");
    assert_eq!(images.len(), 1);
    assert!(images[0].path.starts_with(bench.dir.join("images")) && images[0].path.is_file());
    bench.stop();
}

#[tokio::test]
async fn a_refused_attachment_delivers_nothing_and_leaves_what_a_paste_staged() {
    let mut bench = bench();
    let (mut r, mut w, mut reader, _) = bench.attach().await;
    let long = "row\n".repeat(20);
    write(&mut w, &RoomClient::Paste { text: long.clone() }).await;
    let pasted = next_matching(&mut r, &mut reader, |f| matches!(f, RoomServer::Pasted { .. })).await;
    assert_eq!(pasted, RoomServer::Pasted { insert: "[Pasted Text #1]".into() });

    let missing = bench.dir.join("missing.png");
    let bad = SdkAttachment::ImageFile { path: missing.to_string_lossy().into_owned() };
    write(&mut w, &sdk_user("x", "look", vec![SdkAttachment::PastedText { text: "a\nb".into() }, bad])).await;
    let RoomAck::SdkAck { id, ok, code, error, inserts, .. } = next_ack(&mut r, &mut reader).await;
    assert_eq!((id.as_str(), ok, code.as_deref()), ("x", false, Some("unreadable")));
    assert!(error.is_some_and(|e| !e.is_empty()) && inserts.is_empty());
    bench.nothing_delivered();

    // A good sdk message does not take the staged paste either.
    write(&mut w, &sdk_user("y", "plain", Vec::new())).await;
    assert!(matches!(next_ack(&mut r, &mut reader).await, RoomAck::SdkAck { ok: true, .. }));
    assert_eq!(bench.delivered().await, ActorMsg::User("plain".into()));

    write(&mut w, &RoomClient::User { text: "read [Pasted Text #1]".into() }).await;
    let ActorMsg::User(text) = bench.delivered().await else { panic!("expected a plain user message") };
    assert!(text.contains("<<<pasted_text n=1") && text.contains(&long), "the paste stayed staged: {text}");
    bench.stop();
}

#[tokio::test]
async fn a_reload_answers_with_the_version_and_the_warnings_of_a_broken_file() {
    let bench = bench();
    let (mut r, mut w, mut reader, _) = bench.attach().await;
    write(&mut w, &RoomClient::SdkReload { id: "r1".into() }).await;
    let RoomAck::SdkAck { id, ok, version, warnings, .. } = next_ack(&mut r, &mut reader).await;
    assert_eq!((id.as_str(), ok), ("r1", true));
    assert!(warnings.is_empty(), "{warnings:?}");
    let before = version.expect("a version");

    let overlay = bench.dir.join("room");
    std::fs::create_dir_all(&overlay).expect("mkdir");
    std::fs::write(overlay.join("avatars.toml"), "this is [not toml").expect("write");
    write(&mut w, &RoomClient::SdkReload { id: "r2".into() }).await;
    let RoomAck::SdkAck { id, ok, version, warnings, .. } = next_ack(&mut r, &mut reader).await;
    assert_eq!((id.as_str(), ok), ("r2", true));
    assert!(!warnings.is_empty(), "a broken overlay file is reported");
    assert!(version.expect("a version") >= before);
    bench.stop();
}

#[tokio::test]
async fn acks_are_never_replayed_or_logged_and_the_line_is() {
    let mut bench = bench();
    let (mut r, mut w, mut reader, _) = bench.attach().await;
    write(&mut w, &sdk_user("a", "scan the login", vec![SdkAttachment::PastedText { text: "pwd".into() }])).await;
    next_ack(&mut r, &mut reader).await;
    write(&mut w, &RoomClient::SdkReload { id: "b".into() }).await;
    next_ack(&mut r, &mut reader).await;
    write(&mut w, &sdk_user("c", "bad", vec![SdkAttachment::ImageFile { path: "relative.png".into() }])).await;
    next_ack(&mut r, &mut reader).await;
    assert_eq!(bench.delivered().await, ActorMsg::User("scan the login\npwd".into()));
    bench.settle().await;

    let (mut r2, _w2, mut reader2, replayed) = bench.attach().await;
    assert_eq!(replayed, 1, "only the line that was said");
    let said = next(&mut r2, &mut reader2).await;
    assert_eq!(said, RoomServer::Visible { author: "you".into(), text: "scan the login\npwd".into(), audience: Some(crate::room::work::Audience::User) });
    let log = std::fs::read_to_string(bench.dir.join(super::serve::LOG_FILE)).expect("the log");
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(!log.contains("sdk_ack"), "{log}");
    bench.stop();
}

#[tokio::test]
async fn an_unknown_frame_still_closes_the_connection() {
    let bench = bench();
    let (mut r, mut w, mut reader, _) = bench.attach().await;
    write(&mut w, &serde_json::json!({"sdk_later": {"id": "1"}})).await;
    let end = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if read_frame_from(&mut r, &mut reader).await.is_err() {
                break;
            }
        }
    })
    .await;
    assert!(end.is_ok(), "the daemon closed the connection");
    bench.stop();
}

#[path = "wire_ultra_test.rs"]
mod ultra;
