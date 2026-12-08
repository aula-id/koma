//! `/model` in an ultra room: a choice is a proposal the user answers yes or no, and a yes saves
//! it to the global store for every project (design §3.6, §6.3).
//!
//! The room's session overlay is never read or written here. A saved choice reaches the other
//! rooms through the store's files, on their next 1 s tick.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{collect_choices, ModelBook};
use crate::model::app_config::AppConfig;
use crate::model::settings::Settings;
use crate::room::registry::{LaneKind, LaneModel, RegistryHandle};
use crate::room::ultra::preset_store::{Change, Proposal, StoreError};
use crate::room::ultra::PLAN_REFUSAL;
use crate::room::wire::RoomServer;

/// How long a proposal waits for its answer. A later answer is refused and nothing is written.
pub const PROPOSAL_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_PENDING: usize = 32;

#[derive(Default)]
pub(super) struct UltraBook {
    pending: Mutex<HashMap<String, Pending>>,
    seq: AtomicU64,
}

struct Pending {
    proposal: Proposal,
    made: Instant,
}

fn closed(id: &str, outcome: &str) -> RoomServer {
    RoomServer::ProposalClosed { id: id.to_string(), outcome: outcome.to_string() }
}

fn notice(text: impl Into<String>) -> RoomServer {
    RoomServer::Notice { text: text.into() }
}

impl ModelBook {
    /// The book of an ultra room. `registry` must be an ultra registry (built with
    /// [`RegistryHandle::for_user_layer`]); its store and route rules are the book's.
    pub fn ultra(config: &AppConfig, settings: &Settings, registry: Arc<RegistryHandle>) -> Result<Self, String> {
        let route = registry.user_source().ok_or("an ultra room needs a registry over the global store")?.route();
        let mut choices = collect_choices(config, settings);
        for (choice, provider_uuid) in &mut choices {
            let plan = if provider_uuid.is_empty() { route.main_is_plan() } else { route.provider_is_plan(provider_uuid) };
            if plan {
                choice.available = false;
                choice.reason = Some(PLAN_REFUSAL.to_string());
            }
        }
        Ok(Self { choices, registry, overlay: std::path::PathBuf::new(), ultra: Some(UltraBook::default()) })
    }

    pub fn is_ultra(&self) -> bool {
        self.ultra.is_some()
    }

    /// Ask what saving `choice` (a model id from [`ModelBook::choices`], or empty for the session
    /// default) for one lane would do. Nothing is written. The `Err` is a one-line refusal.
    pub fn propose_model(&self, avatar: &str, lane: &str, choice: &str) -> Result<RoomServer, String> {
        let ultra = self.ultra.as_ref().ok_or("this room changes models right away with /model")?;
        let user = self.registry.user_source().ok_or("this room has no global store")?;
        let route = user.route();
        let kind = match lane {
            "chat" => LaneKind::Chat,
            "work" => LaneKind::Work,
            _ => return Err(format!("A lane is chat or work, not '{lane}'.")),
        };
        let registry = self.registry.current();
        let who = registry.display_of(avatar).to_string();
        let (change, shown) = if choice.is_empty() {
            // The default must resolve to a non-Plan model (§3.9).
            route.default_route()?;
            (Change::ClearModel { avatar: avatar.to_string(), lane: kind }, "the session default".to_string())
        } else {
            let (picked, provider_uuid) = self.choices.iter().find(|(c, _)| c.id == choice).ok_or("That model isn't registered.")?;
            if !picked.available {
                return Err(picked.reason.clone().unwrap_or_else(|| PLAN_REFUSAL.to_string()));
            }
            // A lane keeps the effort it already had.
            let effort = user.stored_models().lane(avatar, kind).and_then(|m| m.effort.clone());
            let model = LaneModel {
                provider: (!provider_uuid.is_empty()).then(|| provider_uuid.clone()),
                model: Some(if provider_uuid.is_empty() { picked.model_id.clone() } else { picked.id.clone() }),
                effort,
            };
            (Change::SetModel { avatar: avatar.to_string(), lane: kind, choice: model }, picked.name.clone())
        };
        let proposal = user
            .store()
            .check(self.registry.base(), &change, &|lm| route.check(lm))
            .map_err(|e: StoreError| e.to_string())?;

        let id = format!("p{:x}-{:x}", ultra.seq.fetch_add(1, Ordering::Relaxed), nanos());
        let preset = &self.registry.base().preset.display;
        let frame = RoomServer::Proposal {
            id: id.clone(),
            what: "model".into(),
            title: format!("Save {shown} for {who} ({lane}) for every project?"),
            body: format!("Every {preset} room picks it up; rooms already running use it from the next turn."),
            draft: serde_json::json!({ "avatar": avatar, "lane": lane, "choice": choice }),
            warnings: proposal.warnings.clone(),
            base_revision: proposal.base_revision.clone(),
        };
        let mut pending = ultra.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|_, p| p.made.elapsed() < PROPOSAL_TTL);
        while pending.len() >= MAX_PENDING {
            let Some(oldest) = pending.iter().min_by_key(|(_, p)| p.made).map(|(k, _)| k.clone()) else { break };
            pending.remove(&oldest);
        }
        pending.insert(id, Pending { proposal, made: Instant::now() });
        Ok(frame)
    }

    /// The user's answer. The proposal is single-use: whatever the answer, a second `Decide` with
    /// the same id finds nothing. Only a yes on a live proposal with its own `base_revision`
    /// writes, and only if the file still has that revision.
    pub fn decide(&self, id: &str, yes: bool, base_revision: &str) -> Vec<RoomServer> {
        let Some(ultra) = &self.ultra else { return vec![notice("this room has no proposals")] };
        let taken = ultra.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        let Some(Pending { proposal, made }) = taken else {
            return vec![closed(id, "expired"), notice("That proposal is no longer open. Ask again.")];
        };
        if !yes {
            return vec![closed(id, "discarded")];
        }
        if made.elapsed() >= PROPOSAL_TTL {
            return vec![closed(id, "expired"), notice("That proposal expired. Ask again.")];
        }
        if proposal.base_revision != base_revision {
            return vec![closed(id, "stale"), notice(StoreError::Conflict.to_string())];
        }
        let Some(user) = self.registry.user_source() else { return vec![closed(id, "failed")] };
        let route = user.route();
        match user.store().commit(self.registry.base(), &proposal, base_revision, &|lm| route.check(lm)) {
            Ok(_) => {
                // This room picks its own save up now; the others do on their next tick.
                self.registry.reload();
                vec![closed(id, "saved")]
            }
            Err(StoreError::Conflict) => {
                self.registry.reload();
                vec![closed(id, "conflict"), notice(StoreError::Conflict.to_string())]
            }
            Err(e) => vec![closed(id, "failed"), notice(e.to_string())],
        }
    }

    /// The line to show when the chat is on Plan and defaults were moved to another model.
    pub fn default_notice(&self) -> Option<String> {
        let route = self.registry.user_source()?.route();
        match route.default_route() {
            Ok(_) => route.default_notice(),
            Err(refusal) => Some(refusal),
        }
    }
}

fn nanos() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

#[cfg(test)]
impl ModelBook {
    /// Make every open proposal look `by` older.
    pub(super) fn age_proposals(&self, by: Duration) {
        if let Some(ultra) = &self.ultra {
            for p in ultra.pending.lock().unwrap().values_mut() {
                p.made = p.made.checked_sub(by).unwrap_or(p.made);
            }
        }
    }
}
