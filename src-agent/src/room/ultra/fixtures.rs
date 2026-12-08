//! Shared test setup: a temp directory, a configured model list with one ClaudeAI (Plan)
//! connection, and ultra registries over a throwaway store.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::layer::{RouteInfo, UserSource};
use super::preset_store::PresetStore;
use crate::model::app_config::AppConfig;
use crate::model::settings::Settings;
use crate::room::registry::{load, source, RegistryHandle, Registry};

/// A temp directory removed on drop.
pub struct Tmp(pub PathBuf);

impl Tmp {
    pub fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("koma-ultra-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// `<tmp>/ultra`, the store root.
    pub fn ultra(&self) -> PathBuf {
        self.0.join("ultra")
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `p1` (acme) holds Fast and Strong; `p2` is a ClaudeAI (Plan) connection holding PlanM.
pub fn config() -> AppConfig {
    let mut config = AppConfig {
        providers: vec![
            serde_json::from_value(serde_json::json!({"uuid": "p1", "name": "acme"})).expect("provider"),
            serde_json::from_value(serde_json::json!({"uuid": "p2", "name": "claude-plan", "api_type": "claude_sub"})).expect("provider"),
        ],
        ..AppConfig::default()
    };
    config.models = vec![
        serde_json::from_value(serde_json::json!({"uuid": "m1", "name": "Fast", "model_id": "fast-1", "provider_uuid": "p1"})).expect("model"),
        serde_json::from_value(serde_json::json!({"uuid": "m2", "name": "Strong", "model_id": "strong-1", "provider_uuid": "p1"})).expect("model"),
        serde_json::from_value(serde_json::json!({"uuid": "m9", "name": "PlanM", "model_id": "plan-1", "provider_uuid": "p2"})).expect("model"),
    ];
    config
}

/// The same list without the acme models: only Plan is configured.
pub fn plan_only_config() -> AppConfig {
    let mut config = config();
    config.models.retain(|m| m.provider_uuid == "p2");
    config
}

pub fn route(main_is_plan: bool) -> Arc<RouteInfo> {
    Arc::new(RouteInfo::from_config(&config(), &Settings::default(), main_is_plan))
}

pub fn base(preset: &str) -> Registry {
    load::build_base(preset, &source::embedded_tree(preset)).expect("embedded preset")
}

pub fn store(tmp: &Tmp, preset: &str) -> PresetStore {
    PresetStore::at(&tmp.ultra(), preset)
}

/// An ultra registry for `preset` over the temp store.
pub fn registry(tmp: &Tmp, preset: &str, main_is_plan: bool) -> Arc<RegistryHandle> {
    Arc::new(RegistryHandle::for_user_layer(preset, UserSource::new(store(tmp, preset), route(main_is_plan))).expect("ultra registry"))
}

pub fn any_route(_: &crate::room::registry::LaneModel) -> Result<(), String> {
    Ok(())
}

pub fn write_store_file(tmp: &Tmp, preset: &str, name: &str, text: &str) {
    let dir = tmp.ultra().join("presets").join(preset);
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join(name), text).expect("write");
}

pub fn read_store_file(tmp: &Tmp, preset: &str, name: &str) -> Option<String> {
    std::fs::read_to_string(tmp.ultra().join("presets").join(preset).join(name)).ok()
}
