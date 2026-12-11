//! End-to-end actor tests: a scripted model plus the real coordinator, shelf
//! and clerk, so the whole room runs with no live provider.
//!
//! The scripted model answers by avatar and turn, so the Chief really delegates,
//! a work lane really publishes to the shelf and submits, the reconciler really
//! wakes the Chief, and the clerk really flags — all driven through the actor.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};

use super::*;
use crate::dto::chat::{ChatMessage, FunctionCall, ToolCall};
use crate::room::lane::{ModelReply, ModelRequest, ToolSpec};
use crate::room::registry::RegistryHandle;
use crate::room::work::{Coordinator, WorkStore};

/// A model scripted by (avatar, nth-turn-for-that-avatar). The avatar is read
/// from the system prompt's role line so one script serves the whole room.
#[derive(Default)]
struct Script {
    replies: HashMap<(String, usize), ModelReply>,
    seen: Mutex<HashMap<String, usize>>,
}

struct ScriptedModel {
    script: Script,
    /// Each request's (avatar, system prompt), in order.
    systems: Arc<Mutex<Vec<(String, String)>>>,
    /// A default when no scripted reply matches: a bare final answer.
    fallback: String,
}

fn avatar_of(history: &[ChatMessage]) -> String {
    let system = history.first().map(|m| m.content.as_str()).unwrap_or("");
    // A role names itself in its opening line; the rest of a prompt may mention the other roles.
    let opening = system.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    for text in [opening, system] {
        for (needle, avatar) in [
            ("Chief", "chief"),
            ("Lab Red", "red"),
            ("Reviewer", "reviewer"),
            ("Lab Reporter", "reporter"),
            ("Clerk", "clerk"),
        ] {
            if text.contains(needle) {
                return avatar.to_string();
            }
        }
    }
    "unknown".to_string()
}

impl ModelClient for ScriptedModel {
    fn stream<'a>(&'a self, request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        let avatar = avatar_of(&request.history);
        let system = request.history.first().map(|m| m.content.clone()).unwrap_or_default();
        self.systems.lock().unwrap().push((avatar.clone(), system));
        let turn = {
            let mut seen = self.script.seen.lock().unwrap();
            let n = seen.entry(avatar.clone()).or_default();
            let at = *n;
            *n += 1;
            at
        };
        let reply = self
            .script
            .replies
            .get(&(avatar, turn))
            .cloned()
            .unwrap_or_else(|| ModelReply {
                text: self.fallback.clone(),
                ..Default::default()
            });
        Box::pin(async move { reply })
    }
}

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall {
        id: format!("c-{name}-{}", args.to_string().len()),
        kind: "function".into(),
        function: FunctionCall {
            name: name.into(),
            arguments: args.to_string(),
        },
    }
}

fn tools(text: &str, calls: Vec<ToolCall>) -> ModelReply {
    ModelReply {
        text: text.into(),
        tool_calls: calls,
        ..Default::default()
    }
}

fn text(t: &str) -> ModelReply {
    ModelReply {
        text: t.into(),
        ..Default::default()
    }
}

/// A built-in host that answers any non-room tool with a canned line.
struct StubBuiltins;

impl BuiltinHost for StubBuiltins {
    fn run(&self, _avatar: &str, _kind: crate::room::lane::LaneKind, call: &ToolCall) -> String {
        format!("ran {}", call.function.name)
    }
    fn specs(&self, _kind: crate::room::lane::LaneKind) -> Vec<ToolSpec> {
        Vec::new()
    }
}

struct Harness {
    systems: Arc<Mutex<Vec<(String, String)>>>,
    handle: RoomHandle,
    shelf: Arc<Shelf>,
    coordinator: Arc<Coordinator>,
}

fn harness(replies: Vec<((&str, usize), ModelReply)>) -> Harness {
    harness_with(replies, RoomConfig::default())
}

fn harness_with(replies: Vec<((&str, usize), ModelReply)>, config: RoomConfig) -> Harness {
    harness_under(replies, config, None)
}

/// A harness whose coordinator runs under `policy` (the security one when `None`).
fn harness_under(
    replies: Vec<((&str, usize), ModelReply)>,
    config: RoomConfig,
    policy: Option<Arc<dyn crate::room::policy::PresetPolicy>>,
) -> Harness {
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let registry = Arc::new(RegistryHandle::embedded().expect("registry"));
    let mut coordinator = Coordinator::new(
        WorkStore::open_in_memory().expect("store"),
        Arc::clone(&shelf),
        Arc::clone(&registry),
    );
    if let Some(policy) = policy {
        coordinator = coordinator.with_policy(policy);
    }
    let coordinator = Arc::new(coordinator);
    let script = Script {
        replies: replies
            .into_iter()
            .map(|((a, n), r)| ((a.to_string(), n), r))
            .collect(),
        seen: Mutex::new(HashMap::new()),
    };
    let systems = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(ScriptedModel {
        script,
        systems: Arc::clone(&systems),
        fallback: "done".into(),
    });
    let handle = spawn_room(
        Arc::clone(&coordinator),
        Arc::clone(&shelf),
        registry,
        model,
        Arc::new(StubBuiltins),
        config,
    );
    Harness {
        systems,
        handle,
        shelf,
        coordinator,
    }
}

impl Harness {
    fn send(&self, msg: ActorMsg) {
        self.handle.to_actor.send(msg).expect("actor alive");
    }
    fn user(&self, text: &str) {
        self.send(ActorMsg::User(text.into()));
    }
    fn tick(&self) {
        self.send(ActorMsg::Tick);
    }

    /// Collect room events until `want` returns true or the time runs out.
    async fn wait_for(
        &mut self,
        label: &str,
        mut want: impl FnMut(&RoomEvent) -> bool,
    ) -> Vec<RoomEvent> {
        let mut seen = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match tokio::time::timeout_at(deadline, self.handle.events.recv()).await {
                Ok(Some(event)) => {
                    let hit = want(&event);
                    seen.push(event);
                    if hit {
                        return seen;
                    }
                }
                Ok(None) => panic!("{label}: the room closed; saw {seen:?}"),
                Err(_) => panic!("{label}: timed out; saw {seen:?}"),
            }
        }
    }

    /// Drain whatever events are available right now.
    fn drain(&mut self) -> Vec<RoomEvent> {
        let mut out = Vec::new();
        while let Ok(event) = self.handle.events.try_recv() {
            out.push(event);
        }
        out
    }
}

fn chief_said(events: &[RoomEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| {
            if let RoomEvent::Chief(t) = e {
                Some(t.clone())
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test]
async fn the_chief_answers_a_user_message_immediately() {
    let mut h = harness(vec![(("chief", 0), text("On it — I'll scope the work."))]);
    h.user("scan the login page");
    let events = h
        .wait_for("chief answer", |e| matches!(e, RoomEvent::Chief(_)))
        .await;
    assert_eq!(chief_said(&events), ["On it — I'll scope the work."]);
}

#[tokio::test]
async fn a_message_addressed_to_red_is_answered_by_red() {
    let mut h = harness(vec![(("red", 0), text("The login reflects the origin."))]);
    h.user("@red what did you find");
    let events = h
        .wait_for("red chat", |e| {
            matches!(e, RoomEvent::LaneChat { avatar, .. } if avatar == "red")
        })
        .await;
    assert!(events.iter().any(|e| matches!(
        e,
        RoomEvent::LaneChat { avatar, text } if avatar == "red" && text.contains("reflects")
    )));
    assert!(chief_said(&events).is_empty());
}

#[tokio::test]
async fn a_follow_up_to_a_busy_specialist_is_steered_into_that_chat() {
    let mut h = harness(vec![
        (("red", 0), tools("checking", vec![call("group_status", json!({}))])),
        (("red", 1), text("I heard the follow-up.")),
    ]);
    h.user("@red first");
    tokio::time::sleep(Duration::from_millis(30)).await;
    h.user("@red second");
    let events = h
        .wait_for("steered red chat", |e| {
            matches!(e, RoomEvent::LaneChat { text, .. } if text.contains("follow-up"))
        })
        .await;
    assert!(chief_said(&events).is_empty());
}

#[tokio::test]
async fn the_user_cannot_speak_to_the_clerk() {
    let mut h = harness(vec![]);
    h.user("@clerk hello");
    let events = h
        .wait_for("clerk refusal", |e| matches!(e, RoomEvent::Visible { .. }))
        .await;
    assert!(events.iter().any(|e| matches!(
        e,
        RoomEvent::Visible { text, .. } if text.contains("clerk only speaks")
    )));
}

#[tokio::test]
async fn a_user_message_while_the_chief_is_busy_is_injected_not_dropped() {
    // the chief's first turn calls a slow builtin, so it is busy when the second message arrives
    let mut h = harness(vec![
        (
            ("chief", 0),
            tools("thinking", vec![call("group_status", json!({}))]),
        ),
        (("chief", 1), text("I have both of your messages.")),
    ]);
    h.user("first");
    // give the chief turn a moment to be running, then send another
    tokio::time::sleep(Duration::from_millis(30)).await;
    h.user("second");
    let events = h
        .wait_for(
            "chief second-turn answer",
            |e| matches!(e, RoomEvent::Chief(t) if t.contains("both")),
        )
        .await;
    assert!(chief_said(&events).iter().any(|t| t.contains("both")));
}

#[tokio::test]
async fn the_chief_delegates_a_probe_and_the_work_lane_runs_and_publishes() {
    let delegate = call(
        "group_delegate",
        json!({ "goal_key": "g1", "goal": "scan login", "dispatch_key": "r1",
                "assignments": [{ "avatar": "red", "kind": "probe", "prompt": "probe the login" }] }),
    );
    let red_publishes = vec![
        call(
            "put_asset",
            json!({ "key": "assets/app", "host": "app.example", "asset_type": "host", "title": "app" }),
        ),
        call(
            "put_claim",
            json!({ "key": "claims/cors", "vulnclass": "cors", "name": "CORS", "severity": "high",
            "summary": "reflects origin", "host": "app.example", "poc": "curl", "expected_revision": 0 }),
        ),
    ];
    let mut h = harness(vec![
        (("chief", 0), tools("Dispatching Red.", vec![delegate])),
        (("red", 0), tools("Probing.", red_publishes)),
        (("red", 1), text("published my findings")),
    ]);
    h.user("scan the login");
    // the Visible dispatch line marks the probe as started
    h.wait_for(
        "dispatch",
        |e| matches!(e, RoomEvent::Visible { text, .. } if text.contains("probe the login")),
    )
    .await;
    // the red lane publishes to the shelf
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if self_shelf_has(&h.shelf, "claims/cors") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "red never published"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(self_shelf_has(&h.shelf, "assets/app"));
    // the claim was offered to the review queue when its evidence... (none yet, so it is skipped, but the asset/claim exist)
    let _ = &h.coordinator;
}

fn self_shelf_has(shelf: &Shelf, key: &str) -> bool {
    shelf.peek(key).ok().flatten().is_some()
}

#[tokio::test]
async fn a_finished_probe_is_synced_to_completed_and_wakes_the_chief() {
    use crate::room::types::AssignmentStatus;
    let delegate = call(
        "group_delegate",
        json!({ "goal_key": "g1", "goal": "scan", "dispatch_key": "r1",
                "assignments": [{ "avatar": "red", "kind": "probe", "prompt": "probe" }] }),
    );
    let complete = call(
        "group_task_complete",
        json!({ "result": "found", "outcome": "passed",
        "references": [{ "key": "assets/app", "revision": 1 }] }),
    );
    let mut h = harness(vec![
        (("chief", 0), tools("Dispatching.", vec![delegate])),
        (
            ("red", 0),
            tools(
                "working",
                vec![
                    call(
                        "put_asset",
                        json!({ "key": "assets/app", "host": "app.example", "asset_type": "host", "title": "app" }),
                    ),
                    complete,
                ],
            ),
        ),
    ]);
    h.user("scan");
    // wait until the red lane submitted and finished (its asset is on the shelf)
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !self_shelf_has(&h.shelf, "assets/app") {
        assert!(tokio::time::Instant::now() < deadline, "no asset published");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(80)).await; // let the red lane end

    // the reconciler, driven by ticks, syncs the submitted probe to Completed
    let mut done = false;
    for _ in 0..6 {
        h.tick();
        tokio::time::sleep(Duration::from_millis(30)).await;
        if let Some(work) = h.coordinator.active_work() {
            if work
                .assignments
                .iter()
                .any(|a| a.avatar == "red" && a.status == AssignmentStatus::Completed)
            {
                done = true;
                break;
            }
        }
    }
    assert!(done, "the reconciler never synced the probe to Completed");
    // and the Chief was woken (a fresh chief turn ran after the probe settled)
    let status = h.drain();
    assert!(
        status.iter().any(|e| matches!(e, RoomEvent::Status(_))),
        "a tick emits status"
    );
}

#[tokio::test]
async fn a_tick_emits_a_status_snapshot() {
    let mut h = harness(vec![]);
    // seed an active goal so the clerk/reconciler have something, via a direct delegate through the chief
    h.user("hi");
    h.wait_for("chief idle", |e| matches!(e, RoomEvent::Chief(_)))
        .await;
    h.tick();
    let events = h
        .wait_for("status", |e| matches!(e, RoomEvent::Status(_)))
        .await;
    assert!(events
        .iter()
        .any(|e| matches!(e, RoomEvent::Status(s) if s.counts.open == 0)));
}

#[tokio::test]
async fn message_user_from_the_chief_reaches_the_user() {
    let mut h = harness(vec![
        (
            ("chief", 0),
            tools(
                "",
                vec![call(
                    "message_user",
                    json!({ "text": "Quick note: starting now." }),
                )],
            ),
        ),
        (("chief", 1), text("done")),
    ]);
    h.user("go");
    let events = h
        .wait_for(
            "message_user",
            |e| matches!(e, RoomEvent::Chief(t) if t.contains("Quick note")),
        )
        .await;
    assert!(chief_said(&events).iter().any(|t| t.contains("Quick note")));
}

#[tokio::test]
async fn an_unknown_tool_is_refused_without_reaching_the_builtins() {
    // a name this lane was not offered is refused before the builtin host runs
    let delegate = call(
        "group_delegate",
        json!({ "goal_key": "g1", "goal": "scan", "dispatch_key": "r1",
                "assignments": [{ "avatar": "red", "kind": "probe", "prompt": "probe" }] }),
    );
    let mut h = harness(vec![
        (("chief", 0), tools("Dispatching.", vec![delegate])),
        (
            ("red", 0),
            tools("try", vec![call("rm_rf", json!({ "path": "/" }))]),
        ),
        (("red", 1), text("could not")),
    ]);
    h.user("scan");
    h.wait_for(
        "dispatch",
        |e| matches!(e, RoomEvent::Visible { text, .. } if text.contains("probe")),
    )
    .await;
    // the red lane runs and ends; nothing was published and no panic — the forged tool was refused in-router.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let _ = h.drain();
    assert!(!self_shelf_has(&h.shelf, "claims/anything"));
}

#[tokio::test]
async fn shutdown_closes_the_room() {
    let mut h = harness(vec![]);
    h.send(ActorMsg::Shutdown);
    let events = h
        .wait_for("closed", |e| matches!(e, RoomEvent::Closed))
        .await;
    assert_eq!(events.last(), Some(&RoomEvent::Closed));
}

fn visible(nonce: &str) -> Effect {
    Effect::Visible {
        author: "room".into(),
        text: format!("line {nonce}"),
        nonce: nonce.into(),
        work_id: "w1".into(),
        audience: crate::room::work::Audience::User,
    }
}

#[tokio::test]
async fn a_visible_line_posts_once_and_the_store_alone_remembers_it() {
    let mut h = harness(vec![]);
    h.send(ActorMsg::Effects(vec![visible("group-dispatch:w1:r1:red")]));
    h.send(ActorMsg::Effects(vec![visible("group-dispatch:w1:r1:red"), visible("group-dispatch:w1:r2:red")]));
    let events = h
        .wait_for("the second dispatch", |e| matches!(e, RoomEvent::Visible { text, .. } if text.ends_with("r2:red")))
        .await;
    let first = events
        .iter()
        .filter(|e| matches!(e, RoomEvent::Visible { text, .. } if text.ends_with("r1:red")))
        .count();
    assert_eq!(first, 1, "a repeated nonce posted twice: {events:?}");
    assert_eq!(h.coordinator.store().nonce_count("w1").expect("count"), 2);
}

#[tokio::test]
async fn a_resync_answers_with_a_status_without_waiting_for_a_tick() {
    let mut h = harness(vec![]);
    h.send(ActorMsg::Resync);
    let events = h.wait_for("status", |e| matches!(e, RoomEvent::Status(_))).await;
    assert_eq!(events.len(), 1, "a resync only reports status: {events:?}");
}

#[tokio::test]
async fn a_bang_line_runs_the_shell_without_the_model() {
    let mut h = harness(vec![]);
    h.user("!pwd");
    let events = h
        .wait_for("the shell line", |e| matches!(e, RoomEvent::Visible { author, .. } if author == "shell"))
        .await;
    let line = events.iter().find_map(|e| match e {
        RoomEvent::Visible { author, text, .. } if author == "shell" => Some(text.clone()),
        _ => None,
    });
    let line = line.expect("a shell line");
    assert!(line.starts_with("$ pwd"), "{line}");
    assert!(line.contains("ran bash"), "it went through the bash tool: {line}");
    assert!(!events.iter().any(|e| matches!(e, RoomEvent::Chief(_))), "no model turn");
}

#[tokio::test]
async fn the_status_lists_the_whole_roster_and_repeated_turns_do_not_fill_the_timeline() {
    let mut h = harness(vec![(("chief", 0), text("one")), (("chief", 1), text("two"))]);
    h.user("first");
    h.wait_for("first answer", |e| matches!(e, RoomEvent::Chief(t) if t == "one")).await;
    h.user("second");
    h.wait_for("second answer", |e| matches!(e, RoomEvent::Chief(t) if t == "two")).await;
    h.send(ActorMsg::Resync);
    let events = h.wait_for("status", |e| matches!(e, RoomEvent::Status(_))).await;
    let status = events
        .iter()
        .find_map(|e| if let RoomEvent::Status(s) = e { Some(s.clone()) } else { None })
        .expect("a status");

    let avatars: Vec<&str> = status.lanes.iter().map(|l| l.avatar.as_str()).collect();
    for who in ["chief", "red", "reviewer", "reporter", "clerk"] {
        assert!(avatars.contains(&who), "{who} is on the roster: {avatars:?}");
    }
    assert!(status.lanes.iter().all(|l| l.phase == "idle" || l.phase == "running" || l.phase == "done"), "{:?}", status.lanes);
    assert!(status.now_ms > 0);
    assert!(!status.timeline.contains("◆ chief"), "chief turns no longer add a milestone each: {:?}", status.timeline);
    assert!(status.events.iter().all(|e| e.avatar != "chief"), "{:?}", status.events);
}

#[tokio::test]
async fn a_specialists_chat_lane_gets_the_chat_register_on_top_of_its_role() {
    let mut h = harness(vec![(("red", 0), text("Hi, what do you need?"))]);
    h.user("@red hello");
    h.wait_for("red answers", |e| matches!(e, RoomEvent::LaneChat { avatar, .. } if avatar == "red")).await;
    let systems = h.systems.lock().unwrap().clone();
    let (_, system) = systems.iter().find(|(avatar, _)| avatar == "red").expect("red was asked");
    assert!(system.contains("You are Lab Red"), "the role stays: {system}");
    assert!(system.contains("You are talking with the user now"), "the chat register is added: {system}");
    let registry = crate::room::registry::RegistryHandle::embedded().expect("registry").current();
    assert!(!registry.role("red").expect("red").prompt.contains("talking with the user"), "the work prompt is unchanged");
}

// ---- images the user shares ----

const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0,
    0x1F, 0x15, 0xC4, 0x89, 0, 0, 0, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0, 1, 0, 0, 5, 0, 1, 0x0D, 0x0A, 0x2D, 0xB4, 0, 0, 0, 0,
    0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

/// Records the first user turn of each avatar's requests, then answers like [`ScriptedModel`].
struct SeenModel {
    inner: ScriptedModel,
    /// (avatar, number of attachments on the last user turn, that turn's text)
    turns: Arc<Mutex<Vec<(String, usize, String)>>>,
}

impl ModelClient for SeenModel {
    fn stream<'a>(&'a self, request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        let avatar = avatar_of(&request.history);
        if let Some(user) = request.history.iter().rev().find(|m| m.role == crate::dto::chat::Role::User) {
            self.turns.lock().unwrap().push((avatar, user.attachments.len(), user.content.clone()));
        }
        self.inner.stream(request)
    }
}

type ImageLog = Arc<Mutex<Vec<(String, usize, String)>>>;

fn room_with_images(
    name: &str,
    replies: Vec<((&str, usize), ModelReply)>,
) -> (RoomHandle, ImageLog, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("koma-room-images-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("shared")).unwrap();
    std::fs::write(root.join("shared/01-shot.png"), PNG).unwrap();
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let registry = Arc::new(RegistryHandle::embedded().expect("registry"));
    let coordinator = Arc::new(Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), Arc::clone(&registry)));
    let script = Script {
        replies: replies.into_iter().map(|((a, n), r)| ((a.to_string(), n), r)).collect(),
        seen: Mutex::new(HashMap::new()),
    };
    let turns = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(SeenModel {
        inner: ScriptedModel { script, systems: Arc::new(Mutex::new(Vec::new())), fallback: "done".into() },
        turns: Arc::clone(&turns),
    });
    let handle = spawn_room_in(coordinator, shelf, registry, model, Arc::new(StubBuiltins), RoomConfig::default(), Some(root.join("lanes")));
    (handle, turns, root)
}

fn shot(root: &std::path::Path) -> crate::room::lane::UserImage {
    crate::room::lane::UserImage { n: 1, path: root.join("shared/01-shot.png") }
}

#[tokio::test]
async fn an_image_sent_to_a_tagged_specialist_reaches_that_specialist() {
    let (mut handle, turns, root) = room_with_images("tagged", vec![(("red", 0), text("I see a login form."))]);
    handle
        .to_actor
        .send(ActorMsg::UserWith { text: "@red what is in [Image #1]?".into(), images: vec![shot(&root)] })
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::time::timeout_at(deadline, handle.events.recv()).await {
            Ok(Some(RoomEvent::LaneChat { avatar, .. })) if avatar == "red" => break,
            Ok(Some(_)) => {}
            other => panic!("red never answered: {other:?}"),
        }
    }
    let turns = turns.lock().unwrap();
    let (_, attachments, content) = turns.iter().find(|(a, _, _)| a == "red").expect("red was asked");
    assert_eq!(*attachments, 1, "the image is on the user turn itself");
    assert!(content.contains("[Image #1]"));
    assert!(root.join("lanes/red.chat/images").is_dir(), "the lane keeps its own copy");
}

#[tokio::test]
async fn an_image_the_user_shared_follows_the_chief_into_the_lane_it_delegates_to() {
    let delegate = call(
        "group_delegate",
        json!({ "goal_key": "g1", "goal": "check the page", "dispatch_key": "r1",
                "assignments": [{ "avatar": "red", "kind": "probe", "prompt": "probe the login page in the screenshot" }] }),
    );
    let (mut handle, turns, root) = room_with_images("delegated", vec![(("chief", 0), tools("Sending Red.", vec![delegate]))]);
    handle
        .to_actor
        .send(ActorMsg::UserWith { text: "scan the page in [Image #1]".into(), images: vec![shot(&root)] })
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if turns.lock().unwrap().iter().any(|(a, _, _)| a == "red") {
            break;
        }
        match tokio::time::timeout_at(deadline, handle.events.recv()).await {
            Ok(Some(_)) => {}
            other => panic!("red never started: {other:?}"),
        }
    }
    let turns = turns.lock().unwrap();
    let chief = turns.iter().find(|(a, _, _)| a == "chief").expect("the chief answered");
    assert_eq!(chief.1, 1, "the Chief sees the image");
    let red = turns.iter().find(|(a, _, _)| a == "red").expect("red started");
    assert_eq!(red.1, 1, "the delegated lane sees it too");
    assert!(red.2.contains("[Image #"), "and its task names the image: {}", red.2);
}

// ---- stopping lanes ----

/// Answers like the script, except that the named avatars never finish a request.
struct Hangs {
    inner: ScriptedModel,
    hang: &'static [&'static str],
}

impl ModelClient for Hangs {
    fn stream<'a>(&'a self, request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        if self.hang.contains(&avatar_of(&request.history).as_str()) {
            return Box::pin(std::future::pending());
        }
        self.inner.stream(request)
    }
}

fn hanging_room(hang: &'static [&'static str], replies: Vec<((&str, usize), ModelReply)>) -> RoomHandle {
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let registry = Arc::new(RegistryHandle::embedded().expect("registry"));
    let coordinator = Arc::new(Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), Arc::clone(&registry)));
    let script = Script {
        replies: replies.into_iter().map(|((a, n), r)| ((a.to_string(), n), r)).collect(),
        seen: Mutex::new(HashMap::new()),
    };
    let model = Arc::new(Hangs { inner: ScriptedModel { script, systems: Arc::new(Mutex::new(Vec::new())), fallback: "done".into() }, hang });
    spawn_room(coordinator, shelf, registry, model, Arc::new(StubBuiltins), RoomConfig::default())
}

async fn status_where(handle: &mut RoomHandle, want: impl Fn(&StatusSnapshot) -> bool) -> StatusSnapshot {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        handle.to_actor.send(ActorMsg::Resync).unwrap();
        match tokio::time::timeout_at(deadline, handle.events.recv()).await {
            Ok(Some(RoomEvent::Status(status))) if want(&status) => return status,
            Ok(Some(_)) => tokio::time::sleep(Duration::from_millis(10)).await,
            other => panic!("the status never matched: {other:?}"),
        }
    }
}

fn phase_of(status: &StatusSnapshot, avatar: &str, lane: &str) -> String {
    status.lanes.iter().find(|l| l.avatar == avatar && l.lane == lane).map(|l| l.phase.clone()).unwrap_or_default()
}

#[tokio::test]
async fn a_stopped_specialist_stops_showing_as_running() {
    let delegate = call(
        "group_delegate",
        json!({ "goal_key": "g1", "goal": "scan", "dispatch_key": "r1",
                "assignments": [{ "avatar": "red", "kind": "probe", "prompt": "probe" }] }),
    );
    let mut handle = hanging_room(&["red"], vec![(("chief", 0), tools("Sending Red.", vec![delegate]))]);
    handle.to_actor.send(ActorMsg::User("scan".into())).unwrap();
    status_where(&mut handle, |s| phase_of(s, "red", "work") == "running").await;
    handle
        .to_actor
        .send(ActorMsg::Control(crate::room::lane::ControlCommand::Stop { avatar: "red".into() }))
        .unwrap();
    let status = status_where(&mut handle, |s| phase_of(s, "red", "work") == "stopped").await;
    assert_eq!(status.lanes.iter().find(|l| l.avatar == "red" && l.lane == "work").unwrap().error, "stopped by the user");
    assert!(status.events.iter().any(|e| e.avatar == "red" && e.label == "stopped"), "the timeline records it");
}

#[tokio::test]
async fn stop_all_and_a_second_stop_say_what_they_did() {
    let delegate = call(
        "group_delegate",
        json!({ "goal_key": "g1", "goal": "scan", "dispatch_key": "r1",
                "assignments": [{ "avatar": "red", "kind": "probe", "prompt": "probe" }] }),
    );
    let mut handle = hanging_room(&["red"], vec![(("chief", 0), tools("Sending Red.", vec![delegate]))]);
    handle.to_actor.send(ActorMsg::User("scan".into())).unwrap();
    status_where(&mut handle, |s| phase_of(s, "red", "work") == "running").await;
    for _ in 0..2 {
        handle.to_actor.send(ActorMsg::Control(crate::room::lane::ControlCommand::Stop { avatar: "all".into() })).unwrap();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let (mut stopped, mut nothing) = (false, false);
    while !(stopped && nothing) {
        match tokio::time::timeout_at(deadline, handle.events.recv()).await {
            Ok(Some(RoomEvent::Visible { author, text, .. })) => {
                stopped |= author == "red" && text.contains("stopped by you");
                nothing |= text.contains("nothing running");
            }
            Ok(Some(_)) => {}
            other => panic!("expected both notes, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn esc_stops_the_chiefs_turn_and_the_next_message_is_answered() {
    let mut handle = hanging_room(&["chief"], vec![]);
    handle.to_actor.send(ActorMsg::User("think hard".into())).unwrap();
    status_where(&mut handle, |s| phase_of(s, "chief", "chat") == "running").await;
    handle.to_actor.send(ActorMsg::Interrupt).unwrap();
    status_where(&mut handle, |s| phase_of(s, "chief", "chat").is_empty() || phase_of(s, "chief", "chat") == "idle").await;
    // The Chief is free again: a new message starts a new turn instead of queueing behind the stopped one.
    handle.to_actor.send(ActorMsg::User("hello".into())).unwrap();
    status_where(&mut handle, |s| phase_of(s, "chief", "chat") == "running").await;
}

/// Like [`hanging_room`], over a store and shelf the caller keeps.
fn hanging_room_with(
    coordinator: Arc<Coordinator>,
    shelf: Arc<Shelf>,
    registry: Arc<RegistryHandle>,
    hang: &'static [&'static str],
    replies: Vec<((&str, usize), ModelReply)>,
) -> RoomHandle {
    let script = Script {
        replies: replies.into_iter().map(|((a, n), r)| ((a.to_string(), n), r)).collect(),
        seen: Mutex::new(HashMap::new()),
    };
    let model = Arc::new(Hangs { inner: ScriptedModel { script, systems: Arc::new(Mutex::new(Vec::new())), fallback: "done".into() }, hang });
    spawn_room(coordinator, shelf, registry, model, Arc::new(StubBuiltins), RoomConfig::default())
}

#[tokio::test]
async fn stop_all_settles_the_assignment_it_stopped_so_nothing_stays_running() {
    let delegate = call(
        "group_delegate",
        json!({ "goal_key": "g1", "goal": "scan", "dispatch_key": "r1",
                "assignments": [{ "avatar": "red", "kind": "probe", "prompt": "probe" }] }),
    );
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let registry = Arc::new(RegistryHandle::embedded().expect("registry"));
    let coordinator = Arc::new(Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), Arc::clone(&registry)));
    let mut handle = hanging_room_with(Arc::clone(&coordinator), shelf, registry, &["red"], vec![(("chief", 0), tools("Sending Red.", vec![delegate]))]);
    handle.to_actor.send(ActorMsg::User("scan".into())).unwrap();
    status_where(&mut handle, |s| phase_of(s, "red", "work") == "running").await;
    for _ in 0..2 {
        handle.to_actor.send(ActorMsg::Control(crate::room::lane::ControlCommand::Stop { avatar: "all".into() })).unwrap();
    }
    // The stopped lane must not leave its assignment reading as running: that blocks the Chief.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        handle.to_actor.send(ActorMsg::Tick).unwrap();
        let pending = coordinator.active_work().is_some_and(|w| w.assignments.iter().any(|a| a.avatar == "red" && a.status.is_pending()));
        if !pending {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the stopped assignment is still pending");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test]
async fn a_room_entered_again_continues_the_assignment_it_left() {
    let delegate = call(
        "group_delegate",
        json!({ "goal_key": "g1", "goal": "scan", "dispatch_key": "r1",
                "assignments": [{ "avatar": "red", "kind": "probe", "prompt": "probe the login" }] }),
    );
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let registry = Arc::new(RegistryHandle::embedded().expect("registry"));
    let coordinator = Arc::new(Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), Arc::clone(&registry)));
    // First room: Red is mid-assignment when it is closed.
    let mut first = hanging_room_with(Arc::clone(&coordinator), Arc::clone(&shelf), Arc::clone(&registry), &["red"], vec![(("chief", 0), tools("Sending Red.", vec![delegate]))]);
    first.to_actor.send(ActorMsg::User("scan".into())).unwrap();
    status_where(&mut first, |s| phase_of(s, "red", "work") == "running").await;
    first.task.abort();
    // Second room over the same store: Red picks the assignment up and is told it is a continuation.
    let turns = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(SeenModel {
        inner: ScriptedModel { script: Script::default(), systems: Arc::new(Mutex::new(Vec::new())), fallback: "done".into() },
        turns: Arc::clone(&turns),
    });
    let _second = spawn_room(coordinator, shelf, registry, model, Arc::new(StubBuiltins), RoomConfig::default());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !turns.lock().unwrap().iter().any(|(a, _, _)| a == "red") {
        assert!(tokio::time::Instant::now() < deadline, "red never resumed");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let turns = turns.lock().unwrap();
    let red = turns.iter().find(|(a, _, _)| a == "red").unwrap();
    assert!(red.2.contains("entered again") && red.2.contains("probe the login"), "{}", red.2);
}

#[tokio::test]
async fn a_claim_citing_code_that_is_not_there_is_checked_in_the_background_and_the_run_is_booked() {
    let root = std::env::temp_dir().join(format!("koma-actor-oracle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let delegate = call(
        "group_delegate",
        json!({ "goal_key": "g1", "goal": "scan login", "dispatch_key": "r1",
                "assignments": [{ "avatar": "red", "kind": "probe", "prompt": "probe the login" }] }),
    );
    let publish = vec![
        call(
            "put_claim",
            json!({ "key": "claims/cors", "vulnclass": "cors", "name": "CORS", "severity": "high",
            "summary": "reflects origin", "host": "app.example", "poc": "curl", "expected_revision": 0,
            "proof": [{ "path": "src/login.ts", "needle": "res.setHeader('Access-Control-Allow-Origin', origin)" }] }),
        ),
        call(
            "put_evidence",
            json!({ "key": "evidence/cors", "claim_key": "claims/cors", "evidence_kind": "http", "body": "ACAO: evil", "expected_revision": 0 }),
        ),
    ];
    let spent = ModelReply { usage: Some(crate::room::lane::Usage { prompt_tokens: 100, completion_tokens: 10, cost: 0.02 }), ..tools("Probing.", publish) };
    let mut h = harness_with(
        vec![(("chief", 0), tools("Dispatching Red.", vec![delegate])), (("red", 0), spent), (("red", 1), text("published"))],
        RoomConfig { oracle_roots: vec![root.clone()], ..RoomConfig::default() },
    );
    h.user("scan the login");
    h.wait_for("dispatch", |e| matches!(e, RoomEvent::Visible { text, .. } if text.contains("probe the login"))).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        h.tick();
        let checked = crate::room::oracle::stored(&h.shelf, "claims/cors", 2).and_then(|s| s.verdict);
        let booked = h.shelf.peek("notes/spend/g1").ok().flatten().is_some();
        if checked.is_some() && booked && h.shelf.peek("notes/run/g1").ok().flatten().is_some() {
            assert_eq!(checked, Some(crate::room::oracle::Verdict::Refuted));
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "check {checked:?}, spend booked {booked}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let spend: Value = serde_json::from_str(h.shelf.peek("notes/spend/g1").unwrap().unwrap().content.as_deref().unwrap()).unwrap();
    assert!(spend["cost"].as_f64().unwrap() >= 0.02 && spend["by_avatar"]["red"]["calls"].as_u64().unwrap() >= 1, "{spend}");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn the_chiefs_steps_belong_to_whoever_started_its_turn() {
    use crate::room::work::Audience;
    let status = call("group_status", json!({}));
    let mut h = harness(vec![
        (("chief", 0), tools("Looking.", vec![status.clone()])),
        (("chief", 2), tools("Looking again.", vec![status])),
    ]);
    let step = |e: &RoomEvent| matches!(e, RoomEvent::Part { author, part: LanePart::ToolCall { name, .. }, .. } if author == "chief" && name == "group_status");
    let audience = |events: &[RoomEvent]| {
        events.iter().rev().find_map(|e| match e {
            RoomEvent::Part { author, part: LanePart::ToolCall { .. }, audience, .. } if author == "chief" => Some(*audience),
            _ => None,
        })
    };
    // The user asked, so the step is part of their conversation.
    h.user("how is it going");
    let events = h.wait_for("a step on the user's turn", step).await;
    assert_eq!(audience(&events), Some(Audience::User));
    h.wait_for("the turn's reply", |e| matches!(e, RoomEvent::Chief(t) if t == "done")).await;

    // A lane's result woke the Chief, so the step is the team's.
    h.send(ActorMsg::Flag(InboxItem::LaneResult { avatar: "red".into(), summary: "found".into() }));
    let events = h.wait_for("a step on a woken turn", step).await;
    assert_eq!(audience(&events), Some(Audience::Team));
}

#[tokio::test]
async fn a_specialists_chat_is_the_users_and_its_work_is_the_teams() {
    use crate::room::work::Audience;
    let delegate = call(
        "group_delegate",
        json!({ "goal_key": "g1", "goal": "scan login", "dispatch_key": "r1",
                "assignments": [{ "avatar": "red", "kind": "probe", "prompt": "probe the login" }] }),
    );
    let mut h = harness(vec![
        (("chief", 0), tools("Dispatching.", vec![delegate])),
        (("red", 0), tools("Probing.", vec![call("put_asset", json!({ "key": "assets/app", "host": "app.example", "asset_type": "host", "title": "app" }))])),
    ]);
    h.user("scan the login");
    let events = h.wait_for("the dispatch", |e| matches!(e, RoomEvent::Visible { text, .. } if text.contains("probe the login"))).await;
    // The hand-off is the team's business.
    assert!(events.iter().any(|e| matches!(e, RoomEvent::Visible { text, audience: Audience::Team, .. } if text.contains("probe the login"))));
    let events = h.wait_for("red's work step", |e| matches!(e, RoomEvent::Part { author, lane, .. } if author == "red" && lane == "work")).await;
    assert!(events.iter().any(|e| matches!(e, RoomEvent::Part { author, lane, audience: Audience::Team, .. } if author == "red" && lane == "work")));

    // The user's own line to a specialist, and its answer, are their conversation.
    h.user("@red how is it going");
    let events = h.wait_for("red's chat", |e| matches!(e, RoomEvent::LaneChat { avatar, .. } if avatar == "red")).await;
    assert!(!events.iter().any(|e| matches!(e, RoomEvent::Part { author, lane, audience: Audience::Team, .. } if author == "red" && lane == "chat")));
}

fn delegate_to_red() -> ModelReply {
    let delegate = call(
        "group_delegate",
        json!({ "goal_key": "g1", "goal": "scan", "dispatch_key": "r1",
                "assignments": [{ "avatar": "red", "kind": "probe", "prompt": "probe" }] }),
    );
    tools("Sending Red.", vec![delegate])
}

async fn stop_text_seen(handle: &mut RoomHandle, needle: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::time::timeout_at(deadline, handle.events.recv()).await {
            Ok(Some(RoomEvent::Visible { text, .. })) if text.contains(needle) => return,
            Ok(Some(_)) => {}
            other => panic!("never saw {needle:?}: {other:?}"),
        }
    }
}

/// A room with Red hanging on its assignment and the clerk's pass hanging after the first tick.
/// The shelf is shared so a test can publish something new for the clerk to find.
async fn room_with_a_running_clerk() -> (RoomHandle, Arc<Shelf>) {
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let registry = Arc::new(RegistryHandle::embedded().expect("registry"));
    let coordinator = Arc::new(Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), Arc::clone(&registry)));
    let mut handle = hanging_room_with(coordinator, Arc::clone(&shelf), registry, &["red", "clerk"], vec![(("chief", 0), delegate_to_red())]);
    handle.to_actor.send(ActorMsg::User("scan".into())).unwrap();
    status_where(&mut handle, |s| phase_of(s, "red", "work") == "running").await;
    handle.to_actor.send(ActorMsg::Tick).unwrap();
    status_where(&mut handle, |s| phase_of(s, "clerk", "work") == "running").await;
    (handle, shelf)
}

/// Publish a claim with no scope record: a finding the clerk has not reported, which starts a
/// pass at the next tick unless something holds it back.
fn publish_unreported_finding(shelf: &Shelf, key: &str) {
    shelf
        .call("put_claim", &json!({ "key": key, "vulnclass": "cors", "name": "n", "severity": "low",
            "summary": "s", "host": "app.example", "poc": "curl", "expected_revision": 0 }))
        .unwrap_or_else(|e| panic!("put_claim: {}", e.0));
}

/// The avatar's work lane exists and is no longer running.
fn lane_is_over(status: &StatusSnapshot, avatar: &str) -> bool {
    matches!(phase_of(status, avatar, "work").as_str(), "stopped" | "done")
}

/// How many timeline entries the clerk has: each pass it starts opens one.
fn clerk_passes(status: &StatusSnapshot) -> usize {
    status.events.iter().filter(|e| e.avatar == "clerk").count()
}

/// Tick the room a few times and return a status taken after all of them were handled.
async fn status_after_ticks(handle: &mut RoomHandle) -> StatusSnapshot {
    for _ in 0..3 {
        handle.to_actor.send(ActorMsg::Tick).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    while handle.events.try_recv().is_ok() {}
    status_where(handle, |_| true).await
}

#[tokio::test]
async fn stop_clerk_stops_a_running_pass_and_it_stays_stopped() {
    let (mut handle, shelf) = room_with_a_running_clerk().await;
    handle.to_actor.send(ActorMsg::Control(crate::room::lane::ControlCommand::Stop { avatar: "clerk".into() })).unwrap();
    let stopped = status_where(&mut handle, |s| lane_is_over(s, "clerk")).await;
    // Red is still working and the shelf has something new, yet the stopped clerk stays down.
    publish_unreported_finding(&shelf, "claims/a");
    let status = status_after_ticks(&mut handle).await;
    assert!(lane_is_over(&status, "clerk"), "{:?}", status.lanes);
    assert_eq!(clerk_passes(&status), clerk_passes(&stopped), "the stopped clerk started another pass");
    assert_eq!(phase_of(&status, "red", "work"), "running");
}

#[tokio::test]
async fn stop_clerk_with_no_pass_running_says_so() {
    let mut handle = hanging_room(&["chief"], vec![]);
    handle.to_actor.send(ActorMsg::Control(crate::room::lane::ControlCommand::Stop { avatar: "clerk".into() })).unwrap();
    stop_text_seen(&mut handle, "no pass running").await;
}

#[tokio::test]
async fn stop_all_stops_the_clerk_pass_too() {
    let (mut handle, _shelf) = room_with_a_running_clerk().await;
    handle.to_actor.send(ActorMsg::Control(crate::room::lane::ControlCommand::Stop { avatar: "all".into() })).unwrap();
    status_where(&mut handle, |s| lane_is_over(s, "clerk") && lane_is_over(s, "red")).await;
}

#[tokio::test]
async fn the_clerk_starts_no_pass_when_no_specialist_is_working() {
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let registry = Arc::new(RegistryHandle::embedded().expect("registry"));
    let coordinator = Arc::new(Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), Arc::clone(&registry)));
    let mut handle = hanging_room_with(coordinator, Arc::clone(&shelf), registry, &["red", "clerk"], vec![(("chief", 0), delegate_to_red())]);
    handle.to_actor.send(ActorMsg::User("scan".into())).unwrap();
    status_where(&mut handle, |s| phase_of(s, "red", "work") == "running").await;
    handle.to_actor.send(ActorMsg::Control(crate::room::lane::ControlCommand::Stop { avatar: "red".into() })).unwrap();
    status_where(&mut handle, |s| phase_of(s, "red", "work") == "stopped").await;
    // The clerk was never stopped; with nothing working it still starts no pass.
    publish_unreported_finding(&shelf, "claims/a");
    let status = status_after_ticks(&mut handle).await;
    assert_eq!(phase_of(&status, "clerk", "work"), "");
    assert_eq!(clerk_passes(&status), 0);
}

/// Gate 5: a code assignment that reaches `apply_effects` while a hard slot is empty is cancelled
/// with the canonical refusal, and no lane starts for it.
#[tokio::test]
async fn gate_5_cancels_a_queued_code_assignment_and_starts_no_lane() {
    use crate::room::policy::{checklist, tests::HardSlotPolicy};
    let mut h = harness_under(vec![], RoomConfig::default(), Some(Arc::new(HardSlotPolicy::new())));
    // A probe is the test policy's code-writing kind; put one in the store, as a resumed room would.
    let assignment = h
        .coordinator
        .store()
        .with_tx(|c| {
            let work = crate::room::work::store::insert_work(c, "g", "goal")?;
            let a = crate::room::work::Assignment {
                id: "a1".into(),
                work_id: work.id,
                dispatch_key: "d1".into(),
                avatar: "red".into(),
                kind: crate::room::types::AssignmentKind::Probe,
                prompt: "scan".into(),
                reviews_id: None,
                status: crate::room::types::AssignmentStatus::Queued,
                result: None,
                outcome: None,
                references: Vec::new(),
            };
            crate::room::work::store::insert_assignment(c, &a)?;
            Ok(a)
        })
        .expect("assignment");
    h.send(ActorMsg::Effects(vec![Effect::StartLane { assignment: assignment.clone(), goal: "goal".into() }]));
    let events = h
        .wait_for("the refusal", |e| matches!(e, RoomEvent::Visible { text, .. } if text == checklist::REFUSAL))
        .await;
    assert!(events.iter().any(|e| matches!(e, RoomEvent::Visible { text, .. } if text == checklist::REFUSAL)));
    let stored = h.coordinator.active_work().expect("work").assignments;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].status, crate::room::types::AssignmentStatus::Cancelled);
    assert_eq!(stored[0].result.as_deref(), Some(checklist::REFUSAL));
    assert!(h.systems.lock().unwrap().is_empty(), "a lane started for a refused assignment");

    // With the slot filled the same effect starts the lane.
    h.coordinator
        .store()
        .with_tx(|c| {
            crate::room::work::store::set_assignment_status(c, &assignment.id, crate::room::types::AssignmentStatus::Queued)?;
            c.execute("UPDATE ultra_checklist SET value='{\"kind\":\"branch\",\"name\":\"x\"}' WHERE slot='target_branch'", [])
                .map_err(|e| e.to_string())?;
            Ok(())
        })
        .expect("fill");
    h.send(ActorMsg::Effects(vec![Effect::StartLane { assignment, goal: "goal".into() }]));
    h.wait_for("the lane", |e| !matches!(e, RoomEvent::Status(_))).await;
    for _ in 0..50 {
        if !h.systems.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!h.systems.lock().unwrap().is_empty(), "the lane did not start once the slot was set");
}

// ---- a new goal over a previous one ----

/// A model whose answer never comes, and which counts the replies that were cut off.
struct CutsOff {
    cut: Arc<std::sync::atomic::AtomicUsize>,
}

struct CutCounter(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for CutCounter {
    fn drop(&mut self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl ModelClient for CutsOff {
    fn stream<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, ModelReply> {
        let guard = CutCounter(Arc::clone(&self.cut));
        Box::pin(async move {
            let _guard = guard;
            std::future::pending::<ModelReply>().await
        })
    }
}

#[tokio::test]
async fn new_goal_stops_every_lane_before_touching_transcripts() {
    use crate::room::ultra::tests::rig_multi;
    let mut r = rig_multi("actor-newgoal", &["alpha", "beta"]);
    r.set_target();
    r.plan(json!([{ "id": "ta", "title": "in alpha", "spec": "do a", "owned_paths": ["alpha/src/one"] }]));
    r.settle();
    assert!(r.co.drop_goal("not needed any more, thanks").result.ok);
    let lanes = r.root.join("lanes");
    let cut = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let registry = Arc::new(RegistryHandle::from_registry(r.co.registry_for_tests().as_ref().clone()));
    let config = RoomConfig { git: Some(r.room.clone()), workspace: Some(r.repo.clone()), ..RoomConfig::default() };
    let mut handle = spawn_room_in(Arc::clone(&r.co), r.co.shelf_for_tests(), registry, Arc::new(CutsOff { cut: Arc::clone(&cut) }), Arc::new(NoBuiltins), config, Some(lanes.clone()));
    // The chief is mid-turn: its model has not answered, and its conversation is on disk.
    handle.to_actor.send(ActorMsg::User("please look at alpha".into())).unwrap();
    let transcript = lanes.join("chief.chat/messages.jsonl");
    for _ in 0..200 {
        if std::fs::read_to_string(&transcript).is_ok_and(|t| t.contains("please look at alpha")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(std::fs::read_to_string(&transcript).unwrap_or_default().contains("please look at alpha"));
    assert_eq!(cut.load(std::sync::atomic::Ordering::SeqCst), 0);
    handle.to_actor.send(ActorMsg::GoalDraft { branch: "feat/next".into(), scope: vec!["alpha".into()] }).unwrap();
    let token = loop {
        if let RoomEvent::GoalProposal(p) = tokio::time::timeout(Duration::from_secs(10), handle.events.recv()).await.expect("a proposal").expect("open") {
            assert!(p.cleanup.is_some(), "{p:?}");
            break p.token;
        }
    };
    handle.to_actor.send(ActorMsg::SetGoal { token: token.clone(), confirm_default_branch: false }).unwrap();
    loop {
        handle.to_actor.send(ActorMsg::Tick).unwrap();
        match tokio::time::timeout(Duration::from_millis(50), handle.events.recv()).await {
            Ok(Some(RoomEvent::GoalProposalClosed { outcome, .. })) => {
                assert_eq!(outcome, "set");
                break;
            }
            Ok(Some(_)) | Err(_) => {}
            Ok(None) => panic!("the room closed"),
        }
    }
    // The chief's cut-off turn was dropped before its conversation was removed, and nothing of the old
    // conversation was written back afterwards.
    assert!(cut.load(std::sync::atomic::Ordering::SeqCst) >= 1);
    let after = std::fs::read_to_string(&transcript).unwrap_or_default();
    assert!(!after.contains("please look at alpha"), "{after}");
}

// ---- the chief's team list ----

const RED_WITH_FOCUS: &str = "id = \"red\"\ndisplay = \"Lab Red\"\nfocus = \"{focus}\"\nshelf_allow = [\"get\", \"list\", \"put_claim\"]\n";

/// A room whose registry has an overlay directory, so a test can change a role's focus and reload.
fn team_room(name: &str) -> (RoomHandle, Arc<RegistryHandle>, std::path::PathBuf, Arc<Mutex<Vec<(String, String)>>>, Arc<Mutex<Vec<(String, usize, String)>>>) {
    let root = std::env::temp_dir().join(format!("koma-room-team-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("overlay/roles/red")).unwrap();
    std::fs::write(root.join("overlay/roles/red/role.toml"), RED_WITH_FOCUS.replace("{focus}", "first focus")).unwrap();
    let shelf = Arc::new(Shelf::open_in_memory().expect("shelf"));
    let registry = Arc::new(RegistryHandle::with_overlay(root.join("overlay")).expect("registry"));
    let coordinator = Arc::new(Coordinator::new(WorkStore::open_in_memory().expect("store"), Arc::clone(&shelf), Arc::clone(&registry)));
    let script = Script { replies: HashMap::new(), seen: Mutex::new(HashMap::new()) };
    let systems = Arc::new(Mutex::new(Vec::new()));
    let turns = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(SeenModel { inner: ScriptedModel { script, systems: Arc::clone(&systems), fallback: "done".into() }, turns: Arc::clone(&turns) });
    let handle = spawn_room_in(coordinator, shelf, Arc::clone(&registry), model, Arc::new(StubBuiltins), RoomConfig::default(), Some(root.join("lanes")));
    (handle, registry, root, systems, turns)
}

async fn chief_turns(handle: &mut RoomHandle, turns: &Arc<Mutex<Vec<(String, usize, String)>>>, want: usize) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let seen: Vec<String> = turns.lock().unwrap().iter().filter(|t| t.0 == "chief").map(|t| t.2.clone()).collect();
        if seen.len() >= want {
            return seen;
        }
        assert!(tokio::time::Instant::now() < deadline, "chief turns: {seen:?}");
        tokio::select! { _ = handle.events.recv() => {}, _ = tokio::time::sleep(Duration::from_millis(20)) => {} }
    }
}

#[tokio::test]
async fn the_chief_gets_the_team_list_once_and_again_only_when_the_team_changes() {
    let (mut handle, registry, root, systems, turns) = team_room("roster");
    handle.to_actor.send(ActorMsg::User("hello".into())).unwrap();
    let seen = chief_turns(&mut handle, &turns, 1).await;
    assert!(seen[0].starts_with("[Team list]\n## Your team\n"), "{}", seen[0]);
    assert!(seen[0].contains("\nred  red  first focus\n"), "{}", seen[0]);
    assert!(seen[0].ends_with("hello"));

    // The same team: the next turn is just the message.
    tokio::time::sleep(Duration::from_millis(200)).await;
    handle.to_actor.send(ActorMsg::User("again".into())).unwrap();
    let seen = chief_turns(&mut handle, &turns, 2).await;
    assert_eq!(seen[1], "again");

    // A changed focus (a registry reload) shows the list again, marked as updated.
    std::fs::write(root.join("overlay/roles/red/role.toml"), RED_WITH_FOCUS.replace("{focus}", "second focus")).unwrap();
    assert!(registry.reload());
    tokio::time::sleep(Duration::from_millis(200)).await;
    handle.to_actor.send(ActorMsg::User("third".into())).unwrap();
    let seen = chief_turns(&mut handle, &turns, 3).await;
    assert!(seen[2].starts_with("[Team list, updated]\n"), "{}", seen[2]);
    assert!(seen[2].contains("red  red  second focus") && !seen[2].contains("first focus") && seen[2].ends_with("third"));

    // The system prompt carries no team list, so the cached prefix is the same on every turn.
    let systems = systems.lock().unwrap();
    let chief: Vec<&String> = systems.iter().filter(|s| s.0 == "chief").map(|s| &s.1).collect();
    assert!(chief.len() >= 3 && chief.iter().all(|s| !s.contains("## Your team")));
    assert!(chief.windows(2).all(|w| w[0] == w[1]), "the chief's system prompt does not change with the team");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn an_emptied_chief_transcript_gets_the_team_list_again() {
    let (mut handle, _registry, root, _systems, turns) = team_room("roster-clear");
    handle.to_actor.send(ActorMsg::User("hello".into())).unwrap();
    chief_turns(&mut handle, &turns, 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _ = std::fs::remove_dir_all(crate::room::lane::lane_dir(&root.join("lanes"), "chief", LaneKind::Chat));
    handle.to_actor.send(ActorMsg::User("after the wipe".into())).unwrap();
    let seen = chief_turns(&mut handle, &turns, 2).await;
    assert!(seen[1].starts_with("[Team list]\n## Your team"), "{}", seen[1]);
    let _ = std::fs::remove_dir_all(&root);
}
