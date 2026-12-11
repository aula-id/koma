//! A lane whose model cannot be used never runs on the free model without the user's say-so.
//!
//! [`classify`] decides, from the app config, whether the model a lane names is unusable, and why.
//! [`lane_fallbacks`] lists the lanes of a registry that are in that state. The [`FallbackGate`] is
//! what a lane's model call waits on: the lane is held until the user keeps the free model or picks
//! another one, and nothing is sent anywhere meanwhile. A keep is remembered for this room session only.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::sync::{watch, Notify};

use crate::app::resolve::{is_lane_connection, is_lane_plan_connection, resolve_lane_route};
use crate::model::app_config::AppConfig;
use crate::model::settings::Settings;
use crate::room::registry::{LaneKind, LaneModel, Registry, RegistryHandle};
use crate::room::wire::{FallbackLane, FallbackLaneRef};
use crate::service::koma_free::KOMA_FREE_MODEL;

/// Why a lane's model cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackReason {
    ProviderRemoved,
    ModelRemoved,
    NoKey,
    NotSignedIn,
    /// The provider answered a call with 401, 403 or an unknown model.
    KeyRejected,
}

impl FallbackReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::ProviderRemoved => "provider_removed",
            Self::ModelRemoved => "model_removed",
            Self::NoKey => "no_key",
            Self::NotSignedIn => "not_signed_in",
            Self::KeyRejected => "key_rejected",
        }
    }

    pub fn words(self) -> &'static str {
        match self {
            Self::ProviderRemoved => "its provider was removed",
            Self::ModelRemoved => "the model is no longer on its provider",
            Self::NoKey => "no API key",
            Self::NotSignedIn => "not signed in",
            Self::KeyRejected => "the provider turned away its key or model",
        }
    }
}

/// Whether the model a lane names is unusable, and why. `None` for a lane that names no connection
/// (it runs the session's own route), for a usable connection, and for ClaudeAI (Plan), which is a
/// fixed refusal and never a reason to use the free model. A model the user chose that is itself the
/// free model is usable.
pub fn classify(config: &AppConfig, settings: &Settings, model: &LaneModel) -> Option<FallbackReason> {
    let provider = model.provider.as_deref().map(str::trim).filter(|p| !p.is_empty())?;
    if !is_lane_connection(config, provider) {
        return Some(FallbackReason::ProviderRemoved);
    }
    if is_lane_plan_connection(config, provider) {
        return None;
    }
    let Some(route) = resolve_lane_route(config, settings, provider, model.model.as_deref()) else {
        return Some(FallbackReason::ModelRemoved);
    };
    if route.is_usable() {
        return None;
    }
    if config.providers.iter().any(|p| p.uuid == route.provider_uuid) {
        Some(FallbackReason::NoKey)
    } else {
        Some(FallbackReason::NotSignedIn)
    }
}

/// The name the user knows the lane's model by.
pub fn was_label(config: &AppConfig, settings: &Settings, model: &LaneModel) -> String {
    let want = model.model.as_deref().map(str::trim).filter(|m| !m.is_empty());
    let Some(want) = want else { return "its model".to_string() };
    settings
        .session_models
        .iter()
        .chain(config.models.iter())
        .find(|e| e.uuid == want || e.source_uuid.as_deref() == Some(want) || e.model_id.eq_ignore_ascii_case(want) || e.name.eq_ignore_ascii_case(want))
        .map(|e| if e.name.trim().is_empty() { e.model_id.clone() } else { e.name.clone() })
        .unwrap_or_else(|| want.to_string())
}

fn fingerprint(model: &LaneModel, reason: FallbackReason) -> String {
    format!("{}|{}|{}", reason.code(), model.provider.as_deref().unwrap_or(""), model.model.as_deref().unwrap_or(""))
}

fn lane_word(lane: LaneKind) -> &'static str {
    if lane == LaneKind::Chat { "chat" } else { "work" }
}

/// Every lane of `reg` whose model cannot be used, in the preset's order.
pub fn lane_fallbacks(reg: &Registry, config: &AppConfig, settings: &Settings) -> Vec<(String, LaneKind, LaneModel, FallbackReason)> {
    let ids: Vec<&String> = if reg.order.is_empty() {
        reg.avatars.keys().collect()
    } else {
        let mut ids: Vec<&String> = reg.order.iter().filter(|id| reg.avatars.contains_key(*id)).collect();
        ids.extend(reg.avatars.keys().filter(|id| !reg.order.contains(id)));
        ids
    };
    let mut out = Vec::new();
    for id in ids {
        for kind in [LaneKind::Chat, LaneKind::Work] {
            if !Registry::lane_exists(id, kind) {
                continue;
            }
            let model = reg.lane_model(id, kind);
            if let Some(reason) = classify(config, settings, &model) {
                out.push((id.clone(), kind, model, reason));
            }
        }
    }
    out
}

type Key = (String, LaneKind);

struct Pending {
    model: LaneModel,
    reason: FallbackReason,
    was: String,
}

#[derive(Default)]
struct Inner {
    pending: BTreeMap<Key, Pending>,
    /// Lanes the user kept on the free model, with what they were kept for. Lives as long as the room.
    kept: BTreeMap<Key, String>,
}

/// How a held model call ends.
#[derive(Debug, PartialEq)]
pub enum Held {
    /// Run on the free model.
    Keep,
    /// The lane was pointed at another model while it waited.
    Changed(LaneModel),
    /// Nobody can be asked: the call fails.
    Refused(String),
}

/// What a lane's model call waits on, shared between the model client and the sockets.
pub struct FallbackGate {
    inner: Mutex<Inner>,
    wake: Notify,
    rev: watch::Sender<u64>,
    askers: AtomicUsize,
    registry: OnceLock<Arc<RegistryHandle>>,
    load: fn() -> AppConfig,
    settings: Settings,
    /// How often a held lane looks for a changed model and a keep.
    poll: Duration,
    /// How long a held lane waits before the question is put to the user again.
    reask: Duration,
}

impl FallbackGate {
    pub fn new(settings: Settings) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner::default()),
            wake: Notify::new(),
            rev: watch::channel(0).0,
            askers: AtomicUsize::new(0),
            registry: OnceLock::new(),
            load: AppConfig::load,
            settings,
            poll: Duration::from_secs(1),
            reask: Duration::from_secs(120),
        })
    }

    #[cfg(test)]
    pub fn for_test(settings: Settings, load: fn() -> AppConfig, poll: Duration, reask: Duration) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner::default()),
            wake: Notify::new(),
            rev: watch::channel(0).0,
            askers: AtomicUsize::new(0),
            registry: OnceLock::new(),
            load,
            settings,
            poll,
            reask,
        })
    }

    /// The registry the room runs on, to read what a lane runs now. Set once, when the room is up.
    pub fn attach(&self, registry: Arc<RegistryHandle>) {
        let _ = self.registry.set(registry);
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn bump(&self) {
        self.rev.send_modify(|r| *r += 1);
    }

    /// A receiver that changes whenever the question to show changes (or must be asked again).
    pub fn watch(&self) -> watch::Receiver<u64> {
        self.rev.subscribe()
    }

    /// A client that can ask the user is attached; the guard ends it.
    pub fn asker(self: &Arc<Self>) -> AskerGuard {
        self.askers.fetch_add(1, Ordering::SeqCst);
        self.bump();
        AskerGuard { gate: Arc::clone(self) }
    }

    pub fn has_asker(&self) -> bool {
        self.askers.load(Ordering::SeqCst) > 0
    }

    /// Something the gate depends on changed (a saved model, a key): held lanes look again.
    pub fn poke(&self) {
        self.wake.notify_waiters();
        self.bump();
    }

    /// The lanes the user has to decide about: those that would fall back now and those already waiting.
    pub fn lanes(&self) -> Vec<FallbackLane> {
        let config = (self.load)();
        let mut out: Vec<FallbackLane> = Vec::new();
        let state = self.state();
        let kept = |avatar: &str, kind: LaneKind, model: &LaneModel, reason| {
            state.kept.get(&(avatar.to_string(), kind)).is_some_and(|fp| *fp == fingerprint(model, reason))
        };
        let reg = self.registry.get().map(|handle| handle.current());
        let name = |avatar: &str| reg.as_ref().map(|r| r.display_of(avatar).to_string()).unwrap_or_else(|| avatar.to_string());
        if let Some(reg) = &reg {
            for (avatar, kind, model, reason) in lane_fallbacks(reg, &config, &self.settings) {
                if !kept(&avatar, kind, &model, reason) {
                    out.push(row(&name(&avatar), &avatar, kind, was_label(&config, &self.settings, &model), reason));
                }
            }
        }
        for ((avatar, kind), p) in &state.pending {
            let dup = out.iter().any(|l| l.avatar == *avatar && l.lane == lane_word(*kind));
            if !dup && !kept(avatar, *kind, &p.model, p.reason) {
                out.push(row(&name(avatar), avatar, *kind, p.was.clone(), p.reason));
            }
        }
        out
    }

    /// The user keeps the free model for the lanes the prompt showed, for this room session. A lane
    /// that is held now but was not on screen stays held and is asked about again.
    pub fn keep_shown(&self, shown: &[FallbackLaneRef]) {
        let config = (self.load)();
        let on_screen = |avatar: &str, kind: LaneKind| shown.iter().any(|s| s.avatar == avatar && s.lane == lane_word(kind));
        {
            let mut state = self.state();
            if let Some(reg) = self.registry.get().map(|handle| handle.current()) {
                for (avatar, kind, model, reason) in lane_fallbacks(&reg, &config, &self.settings) {
                    if on_screen(&avatar, kind) {
                        state.kept.insert((avatar, kind), fingerprint(&model, reason));
                    }
                }
            }
            let pending: Vec<(Key, String)> = state
                .pending
                .iter()
                .filter(|(k, _)| on_screen(&k.0, k.1))
                .map(|(k, p)| (k.clone(), fingerprint(&p.model, p.reason)))
                .collect();
            state.kept.extend(pending);
        }
        self.wake.notify_waiters();
        self.bump();
    }

    /// [`FallbackGate::lanes`] off the async threads: it reads the config from disk.
    pub async fn lanes_blocking(self: &Arc<Self>) -> Vec<FallbackLane> {
        let gate = Arc::clone(self);
        tokio::task::spawn_blocking(move || gate.lanes()).await.unwrap_or_default()
    }

    /// [`FallbackGate::keep_shown`] off the async threads.
    pub async fn keep_shown_blocking(self: &Arc<Self>, shown: Vec<FallbackLaneRef>) {
        let gate = Arc::clone(self);
        let _ = tokio::task::spawn_blocking(move || gate.keep_shown(&shown)).await;
    }

    /// Whether the user kept the free model for this lane's model and reason.
    pub fn is_kept_for(&self, avatar: &str, lane: LaneKind, model: &LaneModel, reason: FallbackReason) -> bool {
        self.is_kept(&(avatar.to_string(), lane), model, reason)
    }

    fn is_kept(&self, key: &Key, model: &LaneModel, reason: FallbackReason) -> bool {
        self.state().kept.get(key).is_some_and(|fp| *fp == fingerprint(model, reason))
    }

    /// The lane's own model call cannot be made. Waits until the user keeps the free model or the lane
    /// is pointed at another model; with nobody to ask, refuses at once. Dropping the future (a stopped
    /// lane) takes the lane off the question.
    pub async fn hold(&self, avatar: &str, lane: LaneKind, model: &LaneModel, reason: FallbackReason) -> Held {
        let key: Key = (avatar.to_string(), lane);
        if self.is_kept(&key, model, reason) {
            return Held::Keep;
        }
        let was = was_label(&(self.load)(), &self.settings, model);
        if !self.has_asker() {
            return Held::Refused(format!(
                "{was} can't be used ({}). Nothing was sent to the free model; keep it for this room or pick another model.",
                reason.words()
            ));
        }
        self.state().pending.insert(key.clone(), Pending { model: model.clone(), reason, was });
        self.bump();
        let _off = PendingGuard { gate: self, key: key.clone() };
        let mut asked = tokio::time::Instant::now();
        loop {
            let woken = self.wake.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            if self.is_kept(&key, model, reason) {
                return Held::Keep;
            }
            if let Some(handle) = self.registry.get() {
                let now = handle.current().lane_model(avatar, lane);
                if now != *model {
                    return Held::Changed(now);
                }
            }
            if !self.has_asker() {
                return Held::Refused("Nobody is attached to answer, so the lane stopped instead of using the free model.".to_string());
            }
            if asked.elapsed() >= self.reask {
                // Still held; ask again, never decide for the user.
                asked = tokio::time::Instant::now();
                self.bump();
            }
            tokio::select! {
                _ = &mut woken => {}
                _ = tokio::time::sleep(self.poll) => {}
            }
        }
    }
}

fn row(display: &str, avatar: &str, kind: LaneKind, was: String, reason: FallbackReason) -> FallbackLane {
    FallbackLane {
        avatar: avatar.to_string(),
        display: display.to_string(),
        lane: lane_word(kind).to_string(),
        was,
        reason: reason.code().to_string(),
        now: KOMA_FREE_MODEL.to_string(),
    }
}

struct PendingGuard<'a> {
    gate: &'a FallbackGate,
    key: Key,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.gate.state().pending.remove(&self.key);
        self.gate.bump();
    }
}

/// Counts one attached client that can answer the question.
pub struct AskerGuard {
    gate: Arc<FallbackGate>,
}

impl Drop for AskerGuard {
    fn drop(&mut self) {
        self.gate.askers.fetch_sub(1, Ordering::SeqCst);
        self.gate.poke();
    }
}

#[cfg(test)]
#[path = "fallback_tests.rs"]
mod tests;
