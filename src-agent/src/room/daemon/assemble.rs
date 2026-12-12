//! Assembling a room from a session's on-disk state.
//!
//! This opens the session's `room.sqlite` (the shelf and the work tables share
//! it), loads the registry with the optional template and the session overlay,
//! and spawns the actor with a ticker. It takes the model and tool seams as
//! arguments, so it stays free of the daemon's `AppState`: the daemon builds
//! the real seams, and tests pass fakes.

use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinHandle;

use super::super::actor::{spawn_room_in, BuiltinHost, RoomConfig, RoomHandle};
use super::super::lane::ModelClient;
#[cfg(test)]
use super::super::registry::overlay_dir_for;
use super::super::registry::RegistryHandle;
use super::super::ultra::layer::{retire_session_overlay, RouteInfo, UserSource};
use super::super::ultra::preset_store::PresetStore;
use super::super::shelf::Shelf;
use super::super::work::{Coordinator, WorkStore};

/// How often the actor is ticked (reconciler + clerk cadence).
pub const TICK_MS: u64 = 1_000;

/// A running room plus the ticker that drives it. Dropping it, or sending
/// [`ActorMsg::Shutdown`](super::super::actor::ActorMsg::Shutdown), ends both.
pub struct RoomSession {
    pub room: RoomHandle,
    /// The registry the room reads, so the daemon can reload it after an overlay edit.
    pub registry: Arc<RegistryHandle>,
    ticker: JoinHandle<()>,
    /// Set when an ultra room set an old per-session overlay aside (rule L14): a line to show once.
    pub dropped_overlay: Option<String>,
}

impl RoomSession {
    /// Open the room for `session_dir` and start it. `model` and `builtins` are
    /// the live seams (or test fakes).
    #[cfg(test)]
    pub fn open(
        session_dir: &Path,
        model: Arc<dyn ModelClient>,
        builtins: Arc<dyn BuiltinHost>,
        config: RoomConfig,
    ) -> Result<Self, String> {
        Self::open_with_template(session_dir, model, builtins, config, None)
    }

    /// [`open`](Self::open) with the registry template at `template` layered
    /// between the embedded files and the session overlay. The template is
    /// read once, here. `config` is passed to the room unchanged.
    #[cfg(test)]
    pub fn open_with_template(
        session_dir: &Path,
        model: Arc<dyn ModelClient>,
        builtins: Arc<dyn BuiltinHost>,
        config: RoomConfig,
        template: Option<PathBuf>,
    ) -> Result<Self, String> {
        let registry = Arc::new(RegistryHandle::with_layers(template, overlay_dir_for(session_dir))?);
        Self::start(session_dir, registry, model, builtins, config)
    }

    /// Open an ultra room for `preset`: the embedded preset, then the global store `store`. No
    /// template and no session overlay is read; one found in the session is set aside (L14).
    /// The 1 s ticker also polls the store, so another room's save reaches this one.
    pub fn open_ultra(
        session_dir: &Path,
        preset: &str,
        store: PresetStore,
        route: Arc<RouteInfo>,
        model: Arc<dyn ModelClient>,
        builtins: Arc<dyn BuiltinHost>,
        config: RoomConfig,
    ) -> Result<Self, String> {
        let dropped = retire_session_overlay(session_dir);
        let registry = Arc::new(RegistryHandle::for_user_layer(preset, UserSource::new(store, route))?);
        let mut session = Self::start(session_dir, registry, model, builtins, config)?;
        session.dropped_overlay = dropped;
        Ok(session)
    }

    fn start(
        session_dir: &Path,
        registry: Arc<RegistryHandle>,
        model: Arc<dyn ModelClient>,
        builtins: Arc<dyn BuiltinHost>,
        config: RoomConfig,
    ) -> Result<Self, String> {
        // An ultra room reads `budget.toml` before its first admission, then follows it on the ticker.
        let budget_store = registry.user_source().map(|user| user.store().clone());
        let mut config = config;
        if let Some(read) = budget_store.as_ref().and_then(|store| store.read_budget().ok()) {
            config.budget = Some(crate::room::actor::BudgetApply { file: read.file, revision: read.revision });
        }
        let db = super::super::room_db_path(session_dir);
        let shelf = Arc::new(Shelf::open(&db).map_err(|e| e.0)?);
        let store = WorkStore::open(&db)?;
        let policy = crate::room::policy::resolve(&registry.current().preset.workflow)?;
        let coordinator = Arc::new(
            Coordinator::new(store, Arc::clone(&shelf), Arc::clone(&registry)).with_policy(policy).with_workspace(config.workspace.clone()).with_room_git(config.git.clone()),
        );
        let room = spawn_room_in(
            coordinator,
            shelf,
            Arc::clone(&registry),
            model,
            builtins,
            config,
            Some(session_dir.join("lanes")),
        );

        let to_actor = room.to_actor.clone();
        let polled = Arc::clone(&registry);
        let mut budget_stamp = budget_store.as_ref().map(|store| store.budget_stamp());
        let ticker = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(TICK_MS));
            interval.tick().await; // the first tick fires immediately; skip it
            loop {
                interval.tick().await;
                // An ultra room picks up what another room saved (a stat of two files, nothing else).
                polled.poll_user_layer();
                // Another room's save of budget.toml (a stat of one file; sha256 only when it moved).
                if let Some(store) = &budget_store {
                    let stamp = Some(store.budget_stamp());
                    if stamp != budget_stamp {
                        budget_stamp = stamp;
                        // A file that cannot be used leaves the last good limits in force.
                        if let Ok(read) = store.read_budget() {
                            let _ = to_actor.send(super::super::actor::ActorMsg::ApplyBudget(crate::room::actor::BudgetApply { file: read.file, revision: read.revision }));
                        }
                    }
                }
                if to_actor.send(super::super::actor::ActorMsg::Tick).is_err() {
                    break; // the actor is gone
                }
            }
        });
        Ok(Self { room, registry, ticker, dropped_overlay: None })
    }
}

impl Drop for RoomSession {
    fn drop(&mut self) {
        self.ticker.abort();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::{Duration, SystemTime};

    use futures_util::future::BoxFuture;

    use super::*;
    use crate::room::actor::{ActorMsg, NoBuiltins, RoomEvent};
    use crate::room::lane::{ModelClient, ModelReply, ModelRequest};

    /// A model that answers each avatar's first turn, then a bare finish.
    struct OneShot(Mutex<HashMap<String, usize>>, String);

    impl ModelClient for OneShot {
        fn stream<'a>(&'a self, request: ModelRequest) -> BoxFuture<'a, ModelReply> {
            let system = request.history.first().map(|m| m.content.clone()).unwrap_or_default();
            let avatar = if system.contains("Chief") { "chief" } else { "other" };
            let mut seen = self.0.lock().unwrap();
            let n = seen.entry(avatar.to_string()).or_default();
            let first = *n == 0;
            *n += 1;
            let reply = if first && avatar == "chief" {
                ModelReply { text: self.1.clone(), ..Default::default() }
            } else {
                ModelReply { text: "done".into(), ..Default::default() }
            };
            Box::pin(async move { reply })
        }
    }

    fn temp_session(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("koma-room-assemble-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[tokio::test]
    async fn a_room_opens_from_a_session_dir_and_answers_the_user() {
        let dir = temp_session("open");
        let model = Arc::new(OneShot(Mutex::new(HashMap::new()), "Hello, I am the Chief.".into()));
        let mut session = RoomSession::open(&dir, model, Arc::new(NoBuiltins), RoomConfig::default()).expect("open");

        session.room.to_actor.send(ActorMsg::User("hi".into())).expect("send");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let answered = loop {
            match tokio::time::timeout_at(deadline, session.room.events.recv()).await {
                Ok(Some(RoomEvent::Chief(text))) if text.contains("Chief") => break true,
                Ok(Some(_)) => continue,
                _ => break false,
            }
        };
        assert!(answered, "the room never answered from its on-disk session");

        // the database was created in the session dir and the ticker is running
        assert!(crate::room::room_db_path(&dir).is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn opening_a_room_whose_db_cannot_be_created_fails() {
        // a path under a file (not a directory) cannot hold room.sqlite
        let dir = temp_session("bad");
        let file = dir.join("not-a-dir");
        std::fs::write(&file, b"x").expect("write");
        let model = Arc::new(OneShot(Mutex::new(HashMap::new()), "x".into()));
        let result = RoomSession::open(&file, model, Arc::new(NoBuiltins), RoomConfig::default());
        assert!(result.is_err(), "opening under a file should fail");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_room_layers_its_template_under_the_session_overlay() {
        let dir = temp_session("template");
        let template = dir.join("template");
        std::fs::create_dir_all(&template).expect("mkdir");
        std::fs::write(
            template.join("avatars.toml"),
            "[[avatar]]\nid = \"red-web\"\nrole = \"red\"\ndisplay = \"Template Web\"\n",
        )
        .expect("write");
        let overlay = crate::room::registry::overlay_dir_for(&dir);
        std::fs::create_dir_all(&overlay).expect("mkdir");
        std::fs::write(overlay.join("avatars.toml"), "[[avatar]]\nid = \"red-web\"\nrole = \"red\"\nalias = \"tw\"\n")
            .expect("write");

        let model = Arc::new(OneShot(Mutex::new(HashMap::new()), "idle".into()));
        let session = RoomSession::open_with_template(&dir, model, Arc::new(NoBuiltins), RoomConfig::default(), Some(template))
            .expect("open");
        let reg = session.registry.current();
        assert_eq!(reg.display_of("red-web"), "Template Web");
        assert_eq!(reg.alias_of("red-web"), "TW");
        assert!(session.registry.template_revision().is_some_and(|r| r.len() == 16));
        close(session).await;

        // Without a template the room reads the session overlay alone, as before.
        let model = Arc::new(OneShot(Mutex::new(HashMap::new()), "idle".into()));
        let session = RoomSession::open(&dir, model, Arc::new(NoBuiltins), RoomConfig::default()).expect("open");
        let alone = RegistryHandle::with_overlay(overlay).expect("load");
        assert_eq!(session.registry.current(), alone.current());
        assert_eq!(session.registry.template_revision(), None);
        close(session).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn close(mut session: RoomSession) {
        session.ticker.abort();
        let _ = session.room.to_actor.send(ActorMsg::Shutdown);
        let task = std::mem::replace(&mut session.room.task, tokio::spawn(async {}));
        let _ = task.await;
    }

    #[tokio::test]
    async fn a_visible_nonce_is_not_posted_again_after_reopen() {
        let dir = temp_session("nonce");
        let model = Arc::new(OneShot(Mutex::new(HashMap::new()), "idle".into()));
        let mut session = RoomSession::open(&dir, model, Arc::new(NoBuiltins), RoomConfig::default()).expect("open");
        let effect = crate::room::work::Effect::Visible {
            author: "chief".into(),
            text: "Assignment for Red: probe".into(),
            nonce: "group-dispatch:w1:r1:red".into(),
            work_id: "w1".into(),
            audience: crate::room::work::Audience::Team,
        };
        session.room.to_actor.send(ActorMsg::Effects(vec![effect.clone()])).expect("send");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let posted = loop {
            match tokio::time::timeout_at(deadline, session.room.events.recv()).await {
                Ok(Some(RoomEvent::Visible { text, .. })) if text.contains("probe") => break true,
                Ok(Some(_)) => continue,
                _ => break false,
            }
        };
        assert!(posted, "the first room never posted the dispatch");
        close(session).await;

        let model = Arc::new(OneShot(Mutex::new(HashMap::new()), "idle".into()));
        let mut session = RoomSession::open(&dir, model, Arc::new(NoBuiltins), RoomConfig::default()).expect("reopen");
        session.room.to_actor.send(ActorMsg::Effects(vec![effect])).expect("send");
        let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
        let repeated = loop {
            match tokio::time::timeout_at(deadline, session.room.events.recv()).await {
                Ok(Some(RoomEvent::Visible { text, .. })) if text.contains("probe") => break true,
                Ok(Some(_)) => continue,
                _ => break false,
            }
        };
        assert!(!repeated, "reopening posted the same dispatch again");
        close(session).await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
