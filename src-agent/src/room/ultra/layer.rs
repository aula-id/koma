//! The store's two files read into a registry, and the model rules every reader shares.
//!
//! Reading is lenient (design §5): a bad entry is skipped with a warning, and a file that cannot
//! be read or parsed at all leaves the last good layer in force, so a torn or hand-edited file
//! never empties the room. Writing is strict and lives in [`super::store`].

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde::Deserialize;

use super::preset_store::{PresetStore, Stamp};
use super::{no_default_refusal, PLAN_REFUSAL};
use crate::model::app_config::{ApiType, AppConfig, ModelEntry, OAuthProvider};
use crate::model::settings::Settings;
use crate::room::registry::load::merge_lane;
use crate::room::registry::user_layer::{apply_user_layer, parse_minions, UserLayer};
use crate::room::registry::{LaneKind, LaneModel, Registry};

/// One avatar's stored models.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AvatarModels {
    pub chat: Option<LaneModel>,
    pub work: Option<LaneModel>,
}

impl AvatarModels {
    pub fn lane(&self, lane: LaneKind) -> Option<&LaneModel> {
        match lane {
            LaneKind::Chat => self.chat.as_ref(),
            LaneKind::Work => self.work.as_ref(),
        }
    }

    pub fn set(&mut self, lane: LaneKind, model: Option<LaneModel>) {
        match lane {
            LaneKind::Chat => self.chat = model,
            LaneKind::Work => self.work = model,
        }
    }

    fn is_empty(&self) -> bool {
        self.chat.is_none() && self.work.is_none()
    }
}

/// A parsed `models.toml`: avatar id to its lane models.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelsLayer {
    pub avatars: BTreeMap<String, AvatarModels>,
}

impl ModelsLayer {
    pub fn lane(&self, avatar: &str, lane: LaneKind) -> Option<&LaneModel> {
        self.avatars.get(avatar)?.lane(lane)
    }

    /// Set or clear one lane; an avatar left with no lane is dropped.
    pub fn set(&mut self, avatar: &str, lane: LaneKind, model: Option<LaneModel>) {
        self.avatars.entry(avatar.to_string()).or_default().set(lane, model);
        if self.avatars.get(avatar).is_some_and(AvatarModels::is_empty) {
            self.avatars.remove(avatar);
        }
    }
}

/// Parse `models.toml`. A wrong `schema` or `preset` or an unknown top-level key rejects the whole
/// file; one unreadable avatar entry is returned in the warnings and skipped.
pub fn parse_models(preset_id: &str, text: &str) -> Result<(ModelsLayer, Vec<String>), String> {
    let doc: toml::Table = toml::from_str(text).map_err(|e| format!("models.toml: {e}"))?;
    if doc.get("schema").and_then(toml::Value::as_integer) != Some(1) {
        return Err("models.toml: unsupported schema".into());
    }
    if let Some(p) = doc.get("preset").and_then(toml::Value::as_str) {
        if p != preset_id {
            return Err(format!("models.toml: written for preset '{p}', not '{preset_id}'"));
        }
    }
    if let Some(k) = doc.keys().find(|k| !["schema", "preset", "avatar"].contains(&k.as_str())) {
        return Err(format!("models.toml: unknown key '{k}'"));
    }
    let mut layer = ModelsLayer::default();
    let mut warnings = Vec::new();
    match doc.get("avatar") {
        None => {}
        Some(toml::Value::Table(avatars)) => {
            for (id, entry) in avatars {
                match entry.clone().try_into::<AvatarModels>() {
                    Ok(m) => {
                        layer.avatars.insert(id.clone(), m);
                    }
                    Err(e) => warnings.push(format!("models of '{id}' skipped: {}", e.message())),
                }
            }
        }
        Some(_) => return Err("models.toml: 'avatar' must be a table".into()),
    }
    Ok((layer, warnings))
}

fn lane_table(model: &LaneModel) -> toml::Table {
    let mut t = toml::Table::new();
    for (key, value) in [("provider", &model.provider), ("model", &model.model), ("effort", &model.effort)] {
        if let Some(v) = value.as_deref().filter(|v| !v.is_empty()) {
            t.insert(key.into(), v.to_string().into());
        }
    }
    t
}

/// The canonical `models.toml`: the same layer always gives the same bytes.
pub fn models_text(preset_id: &str, layer: &ModelsLayer) -> String {
    let mut avatars = toml::Table::new();
    for (id, m) in &layer.avatars {
        let mut t = toml::Table::new();
        for (name, lane) in [("chat", &m.chat), ("work", &m.work)] {
            if let Some(lane) = lane {
                t.insert(name.into(), toml::Value::Table(lane_table(lane)));
            }
        }
        if !t.is_empty() {
            avatars.insert(id.clone(), toml::Value::Table(t));
        }
    }
    let mut body = toml::Table::new();
    if !avatars.is_empty() {
        body.insert("avatar".into(), toml::Value::Table(avatars));
    }
    format!("{}{}", header(preset_id, "/model"), toml::to_string(&body).unwrap_or_default())
}

pub(super) fn header(preset_id: &str, edit_with: &str) -> String {
    format!("schema = 1\npreset = \"{preset_id}\"\n# managed by koma; edit with {edit_with}\n\n")
}

/// What the room knows about the user's configured models, enough to apply rule L4.
#[derive(Debug, Clone, Default)]
pub struct RouteInfo {
    providers: Vec<(String, String, bool)>,
    /// `(id shown, entry uuid, model id, name, provider uuid)` in picker order, copies deduped.
    models: Vec<ModelRef>,
    /// The room's default (Main) route is ClaudeAI (Plan).
    main_is_plan: bool,
}

#[derive(Debug, Clone)]
struct ModelRef {
    id: String,
    uuid: String,
    model_id: String,
    name: String,
    provider_uuid: String,
}

impl RouteInfo {
    /// `main_is_plan`: the session's Main route is ClaudeAI (Plan), so a lane with no model of its
    /// own would run on Plan.
    pub fn from_config(config: &AppConfig, settings: &Settings, main_is_plan: bool) -> Self {
        // An OAuth login is a connection too. Plan is the keyless `ClaudeSub` transport, which only
        // a provider entry has. koma's own ClaudeAI login is treated exactly like Plan here; every
        // other OAuth login resolves to a real endpoint (`from_entry`) and stays usable.
        let providers = config
            .providers
            .iter()
            .map(|p| (p.uuid.clone(), p.name.clone(), p.api_type == ApiType::ClaudeSub))
            .chain(config.oauth_conns.iter().map(|c| (c.uuid.clone(), c.name.clone(), c.provider == OAuthProvider::ClaudeAI)))
            .collect();
        let mut models: Vec<ModelRef> = Vec::new();
        for e in settings.session_models.iter().chain(config.models.iter()) {
            // A session copy of a global entry stands for it once.
            let id = e.source_uuid.clone().unwrap_or_else(|| e.uuid.clone());
            if models.iter().any(|m| m.id == id || m.id == e.uuid) {
                continue;
            }
            models.push(model_ref(id, e));
        }
        Self { providers, models, main_is_plan }
    }

    pub fn main_is_plan(&self) -> bool {
        self.main_is_plan
    }

    /// Whether a provider connection (by uuid) is ClaudeAI (Plan).
    pub fn provider_is_plan(&self, uuid: &str) -> bool {
        self.providers.iter().any(|(u, _, plan)| u == uuid && *plan)
    }

    fn provider(&self, needle: &str) -> Option<&(String, String, bool)> {
        let needle = needle.trim();
        self.providers.iter().find(|(u, n, _)| u == needle || n.eq_ignore_ascii_case(needle))
    }

    /// The route is decided the way `route_for` decides it: a named provider connection is that
    /// connection; a bare model overrides the session's Main route.
    pub fn is_plan(&self, lane: &LaneModel) -> bool {
        match lane.provider.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            // A named connection that is not configured is refused too, never run on Main.
            Some(p) => self.provider(p).is_none_or(|c| c.2),
            None => lane.model.is_some() && self.main_is_plan,
        }
    }

    fn matches(m: &ModelRef, want: &str) -> bool {
        m.uuid == want || m.id == want || m.model_id.eq_ignore_ascii_case(want) || m.name.eq_ignore_ascii_case(want)
    }

    /// Rule L4: a configured choice, and never ClaudeAI (Plan).
    pub fn check(&self, lane: &LaneModel) -> Result<(), String> {
        let model = lane.model.as_deref().map(str::trim).filter(|m| !m.is_empty());
        let conn = match lane.provider.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => Some(self.provider(p).ok_or_else(|| format!("Provider {p} isn't configured."))?),
            None => None,
        };
        if self.is_plan(lane) {
            return Err(PLAN_REFUSAL.to_string());
        }
        if let Some(want) = model {
            let found = self.models.iter().any(|m| {
                Self::matches(m, want) && conn.is_none_or(|c| m.provider_uuid == c.0)
            });
            if !found {
                return Err(format!("Model {want} isn't registered in the coding agent."));
            }
        }
        Ok(())
    }

    /// Why a choice is refused, told apart: Plan is a fixed rule, while a connection or model that
    /// is gone is a fault the user can mend (the lane then asks before using the free model).
    pub fn refusal(&self, lane: &LaneModel) -> Option<Refusal> {
        let model = lane.model.as_deref().map(str::trim).filter(|m| !m.is_empty());
        let conn = lane.provider.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(|p| self.provider(p));
        if matches!(conn, Some(None)) {
            return Some(Refusal::ProviderGone);
        }
        if self.is_plan(lane) {
            return Some(Refusal::Plan);
        }
        let conn = conn.flatten();
        let want = model?;
        let found = self.models.iter().any(|m| Self::matches(m, want) && conn.is_none_or(|c| m.provider_uuid == c.0));
        (!found).then_some(Refusal::ModelGone)
    }

    /// The first configured model that is not Plan.
    pub fn fallback(&self) -> Option<LaneModel> {
        self.models
            .iter()
            .find(|m| {
                if m.provider_uuid.is_empty() {
                    !self.main_is_plan
                } else {
                    self.provider(&m.provider_uuid).is_some_and(|c| !c.2)
                }
            })
            .map(|m| LaneModel {
                provider: (!m.provider_uuid.is_empty()).then(|| m.provider_uuid.clone()),
                model: Some(m.id.clone()),
                effort: None,
            })
    }

    /// What a lane with no model of its own runs: `None` when the session's own route does,
    /// the first non-Plan model when the chat is on Plan, and the refusal when there is none.
    pub fn default_route(&self) -> Result<Option<LaneModel>, String> {
        if !self.main_is_plan {
            return Ok(None);
        }
        self.fallback().map(Some).ok_or_else(no_default_refusal)
    }

    /// The line shown when defaults were moved off Plan (§3.9).
    pub fn default_notice(&self) -> Option<String> {
        let fb = self.default_route().ok().flatten()?;
        let id = fb.model.as_deref()?;
        let name = self.models.iter().find(|m| m.id == id).map(|m| if m.name.trim().is_empty() { m.model_id.clone() } else { m.name.clone() })?;
        Some(format!("Default lanes use {name}; your chat is on ClaudeAI (Plan), which /ultra can't use."))
    }
}

/// What [`RouteInfo::refusal`] found wrong with a stored choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Plan,
    ProviderGone,
    ModelGone,
}

fn model_ref(id: String, e: &ModelEntry) -> ModelRef {
    ModelRef {
        id,
        uuid: e.uuid.clone(),
        model_id: e.model_id.clone(),
        name: e.name.clone(),
        provider_uuid: e.provider_uuid.clone(),
    }
}

/// `base` with the stored models applied. A choice that is Plan is skipped with a warning and the lane
/// keeps what is below it. A choice whose connection or model was removed is kept, with a warning, so the
/// lane holds and asks the user instead of silently running something else.
pub fn apply_models(reg: &mut Registry, layer: &ModelsLayer, route: &RouteInfo, warnings: &mut Vec<String>) {
    for (id, models) in &layer.avatars {
        if reg.avatar(id).is_none() {
            warnings.push(format!("Skipped models of {id}: no such member."));
            continue;
        }
        for kind in [LaneKind::Chat, LaneKind::Work] {
            let Some(choice) = models.lane(kind) else { continue };
            let name = if kind == LaneKind::Chat { "chat" } else { "work" };
            if !Registry::lane_exists(id, kind) {
                warnings.push(format!("Skipped {id} {name} model: {id} has no {name} lane."));
                continue;
            }
            if let Err(why) = route.check(choice) {
                // A model or connection that was removed stays on the lane, so the room can ask
                // before it falls back to the free model. Plan is refused outright.
                if matches!(route.refusal(choice), Some(Refusal::ProviderGone | Refusal::ModelGone)) {
                    warnings.push(format!("{id} {name} model is unavailable: {why} The room asks before using another."));
                } else {
                    warnings.push(format!("Skipped {id} {name} model: {why}"));
                    continue;
                }
            }
            if let Some(a) = reg.avatars.get_mut(id) {
                let slot = if kind == LaneKind::Chat { &mut a.chat } else { &mut a.work };
                *slot = merge_lane(slot, choice.clone());
            }
        }
    }
}

/// With the chat on Plan, every lane that would run the session default runs the first non-Plan
/// model instead (§3.9). Returns false when there is no such model.
pub fn resolve_defaults(reg: &mut Registry, route: &RouteInfo) -> bool {
    let fb = match route.default_route() {
        Ok(Some(fb)) => fb,
        Ok(None) => return true,
        Err(_) => return false,
    };
    let ids: Vec<String> = reg.avatars.keys().cloned().collect();
    for id in ids {
        for kind in [LaneKind::Chat, LaneKind::Work] {
            if !Registry::lane_exists(&id, kind) {
                continue;
            }
            let own = reg.lane_model(&id, kind);
            if own.model.is_some() || own.provider.is_some() {
                continue;
            }
            if let Some(a) = reg.avatars.get_mut(&id) {
                let slot = if kind == LaneKind::Chat { &mut a.chat } else { &mut a.work };
                *slot = LaneModel { provider: fb.provider.clone(), model: fb.model.clone(), effort: own.effort };
            }
        }
    }
    true
}

#[derive(Default)]
struct Loaded {
    stamp: Option<Stamp>,
    minions: UserLayer,
    models: ModelsLayer,
}

/// A live view of one preset's store: what a room polls to pick up another room's save.
pub struct UserSource {
    store: PresetStore,
    route: std::sync::Arc<RouteInfo>,
    loaded: Mutex<Loaded>,
}

impl UserSource {
    pub fn new(store: PresetStore, route: std::sync::Arc<RouteInfo>) -> Self {
        Self { store, route, loaded: Mutex::new(Loaded::default()) }
    }

    pub fn store(&self) -> &PresetStore {
        &self.store
    }

    pub fn route(&self) -> &RouteInfo {
        &self.route
    }

    /// Whether either file looks different from what was last loaded. A stat of two files; the
    /// bytes are read and hashed only when this says yes.
    pub fn changed(&self) -> bool {
        let now = self.store.stamp();
        self.loaded.lock().unwrap_or_else(|e| e.into_inner()).stamp.as_ref() != Some(&now)
    }

    /// `base` with the stored minions and models applied, and the warnings of this read.
    pub fn load(&self, base: &Registry) -> (Registry, Vec<String>) {
        let stamp = self.store.stamp();
        let mut warnings = Vec::new();
        let mut loaded = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        let preset = self.store.preset().to_string();
        match self.store.read_text(super::preset_store::Part::Minions) {
            Ok(None) => loaded.minions = UserLayer::default(),
            Ok(Some(text)) => match parse_minions(&preset, &text) {
                Ok(layer) => loaded.minions = layer,
                Err(e) => warnings.push(format!("{e}; keeping the last good team")),
            },
            Err(e) => warnings.push(format!("minions.toml: {e}; keeping the last good team")),
        }
        match self.store.read_text(super::preset_store::Part::Models) {
            Ok(None) => loaded.models = ModelsLayer::default(),
            Ok(Some(text)) => match parse_models(&preset, &text) {
                Ok((layer, mut warned)) => {
                    loaded.models = layer;
                    warnings.append(&mut warned);
                }
                Err(e) => warnings.push(format!("{e}; keeping the last good models")),
            },
            Err(e) => warnings.push(format!("models.toml: {e}; keeping the last good models")),
        }
        loaded.stamp = Some(stamp);
        let (mut reg, mut warned) = apply_user_layer(base, &loaded.minions);
        warnings.append(&mut warned);
        apply_models(&mut reg, &loaded.models, &self.route, &mut warnings);
        if resolve_defaults(&mut reg, &self.route) {
            warnings.extend(self.route.default_notice());
        } else {
            warnings.push(no_default_refusal());
        }
        (reg, warnings)
    }

    /// The models layer as last read.
    pub fn stored_models(&self) -> ModelsLayer {
        self.loaded.lock().unwrap_or_else(|e| e.into_inner()).models.clone()
    }
}

/// Rule L14: a session overlay `<session>/room/` is never read by an ultra room. If one is found
/// it is renamed once to `room.dropped-<ts>/` and the returned line is shown to the user.
pub fn retire_session_overlay(session_dir: &std::path::Path) -> Option<String> {
    let overlay = crate::room::registry::overlay_dir_for(session_dir);
    if std::fs::symlink_metadata(&overlay).ok()?.file_type().is_symlink() || !overlay.is_dir() {
        return None;
    }
    let stamp = super::preset_store::compact_timestamp();
    let target = session_dir.join(format!("room.dropped-{stamp}"));
    std::fs::rename(&overlay, &target).ok()?;
    Some(format!(
        "This room's old team files were set aside in {} and are no longer read. Models and minions now live in /model and /minion for every project.",
        target.display()
    ))
}
