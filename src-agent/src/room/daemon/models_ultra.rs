//! `/model` in an ultra room: a choice is a proposal the user answers yes or no, and a yes saves
//! it to the global store for every project (design §3.6, §6.3).
//!
//! The room's session overlay is never read or written here. A saved choice reaches the other
//! rooms through the store's files, on their next 1 s tick.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{collect_choices, ModelBook};
use crate::model::app_config::AppConfig;
use crate::model::settings::Settings;
use crate::room::registry::{LaneKind, LaneModel, RegistryHandle};
use crate::room::actor::BudgetApply;
use crate::room::ultra::budget::{BudgetEdit, BudgetProposal};
use crate::room::ultra::preset_store::{Change, Proposal, StoreError};
use crate::room::ultra::proposer::{ProposalNote, Proposed, Proposer};
use crate::room::ultra::PLAN_REFUSAL;
use crate::room::wire::{ModelChoice, RoomServer};

/// How long a proposal waits for its answer. A later answer is refused and nothing is written.
pub const PROPOSAL_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub(super) struct UltraBook {
    /// Open proposals in the order they were made. The first one is on screen; the others wait.
    pending: Mutex<VecDeque<Queued>>,
    seq: AtomicU64,
}

/// What an answer settled: the frames for the connection that sent it, a line for the chief per card
/// of its own that was answered or dropped, and the card that comes on screen next.
#[derive(Default)]
pub struct Decided {
    pub frames: Vec<RoomServer>,
    pub told: Vec<String>,
    pub promoted: Option<ProposalNote>,
}

/// One proposal in the queue, with the card it shows.
pub(super) struct Queued {
    note: ProposalNote,
    pending: Pending,
}

/// What a proposal would write.
pub(super) enum Held {
    Model(Proposal),
    Budget(BudgetProposal),
}

impl Held {
    fn base_revision(&self) -> &str {
        match self {
            Held::Model(p) => &p.base_revision,
            Held::Budget(p) => &p.base_revision,
        }
    }
}

pub(super) struct Pending {
    pub(super) held: Held,
    pub(super) made: Instant,
    /// The chief proposed it: it is told what the user decided.
    pub(super) by_chief: bool,
    /// What the card is about (`a model`, `coder-mia`), for the note the chief gets.
    pub(super) subject: String,
    /// A new minion's chat and work models, set after the minion itself is saved.
    pub(super) models: Vec<(String, LaneKind, LaneModel)>,
}

impl UltraBook {
    fn queue(&self) -> std::sync::MutexGuard<'_, VecDeque<Queued>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Open a proposal: give it an id and put it at the back. Only one card is on screen at a
    /// time (§3.7): `shown` says whether this one is it, or waits for the ones before it. A
    /// proposal that waited past [`PROPOSAL_TTL`] on screen is closed when answered.
    pub(super) fn open(&self, mut note: ProposalNote, pending: Pending) -> Proposed {
        note.id = format!("p{:x}-{:x}", self.seq.fetch_add(1, Ordering::Relaxed), nanos());
        let mut queue = self.queue();
        let shown = queue.is_empty();
        queue.push_back(Queued { note: note.clone(), pending });
        Proposed { note, replaced: Vec::new(), shown }
    }

    /// The card on screen now, for a terminal that connects or asks again.
    pub(super) fn current(&self) -> Option<ProposalNote> {
        self.queue().front().map(|q| q.note.clone())
    }
}

impl From<ProposalNote> for RoomServer {
    fn from(n: ProposalNote) -> Self {
        RoomServer::Proposal { id: n.id, what: n.what, title: n.title, body: n.body, draft: n.draft, warnings: n.warnings, base_revision: n.base_revision }
    }
}

impl Proposer for ModelBook {
    fn propose_minion(&self, draft: &serde_json::Value) -> Result<Proposed, String> {
        let draft: crate::room::wire::MinionDraft = serde_json::from_value(draft.clone()).map_err(|e| format!("the draft isn't a minion: {e}"))?;
        self.propose_minion_for(&draft, true)
    }

    fn propose_model(&self, avatar: &str, lane: &str, choice: &str) -> Result<Proposed, String> {
        self.propose_model_for(avatar, lane, choice, true)
    }

    fn list_models(&self) -> Result<String, String> {
        self.list_models_json()
    }

    fn list_minions(&self, offset: usize) -> Result<String, String> {
        self.list_minions_json(offset)
    }

    fn read_minion_brief(&self, id: &str) -> Result<String, String> {
        self.read_minion_brief_json(id)
    }

    fn propose_remove_minion(&self, id: &str) -> Result<Proposed, String> {
        self.propose_remove_for(id, true)
    }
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
        Ok(Self { choices, registry, overlay: std::path::PathBuf::new(), ultra: Some(UltraBook::default()), fallback: Default::default() })
    }

    /// [`ModelBook::ultra`], plugged into `slot` so the room's chief is offered the five tools
    /// (`list_models`, `list_minions`, `read_minion_brief`, `propose_minion`, `propose_model`, `propose_remove_minion`).
    /// The daemon builds its ultra book this way and no other.
    pub fn ultra_with_proposer(
        config: &AppConfig,
        settings: &Settings,
        registry: Arc<RegistryHandle>,
        slot: &crate::room::ultra::proposer::ProposerSlot,
    ) -> Result<Arc<Self>, String> {
        let book = Arc::new(Self::ultra(config, settings, registry)?);
        slot.set(Arc::clone(&book) as Arc<dyn Proposer>);
        Ok(book)
    }

    pub fn is_ultra(&self) -> bool {
        self.ultra.is_some()
    }

    /// Registered choices and current lane labels as compact JSON for the chief. Read-only; needs
    /// an ultra book. Each choice carries id, name, model_id, provider, available, reason.
    pub fn list_models_json(&self) -> Result<String, String> {
        let _ = self.ultra.as_ref().ok_or("this room has no model list for the chief")?;
        // `available` is always spelled out here: the wire leaves it off a usable row.
        let choices: Vec<_> = self
            .choices()
            .into_iter()
            .map(|c| serde_json::json!({ "id": c.id, "name": c.name, "model_id": c.model_id, "provider": c.provider, "available": c.available, "reason": c.reason }))
            .collect();
        let body = serde_json::json!({ "choices": choices, "lanes": self.lanes() });
        serde_json::to_string(&body).map_err(|e| e.to_string())
    }

    /// Ask what saving `choice` (a model id from [`ModelBook::choices`], or empty for the session
    /// default) for one lane would do. Nothing is written. The `Err` is a one-line refusal.
    pub fn propose_model(&self, avatar: &str, lane: &str, choice: &str) -> Result<RoomServer, String> {
        self.propose_model_for(avatar, lane, choice, false).map(|p| RoomServer::from(p.note))
    }

    /// [`ModelBook::propose_model`], also saying which open proposals this one replaced.
    pub fn propose_model_for(&self, avatar: &str, lane: &str, choice: &str, by_chief: bool) -> Result<Proposed, String> {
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
            let (model, name) = self.lane_choice(avatar, kind, choice)?;
            (Change::SetModel { avatar: avatar.to_string(), lane: kind, choice: model }, name)
        };
        let proposal = user
            .store()
            .check(self.registry.base(), &change, &|lm| route.check(lm))
            .map_err(|e: StoreError| e.to_string())?;
        let preset = &self.registry.base().preset.display;
        let note = ProposalNote {
            id: String::new(),
            what: "model".into(),
            title: format!("Save {shown} for {who} ({lane}) for every project?"),
            body: format!("Every {preset} room picks it up; rooms already running use it from the next turn."),
            draft: serde_json::json!({ "avatar": avatar, "lane": lane, "choice": choice }),
            warnings: proposal.warnings.clone(),
            base_revision: proposal.base_revision.clone(),
        };
        Ok(ultra.open(note, Pending { held: Held::Model(proposal), made: Instant::now(), by_chief, subject: format!("{shown} for {who} ({lane})"), models: Vec::new() }))
    }

    /// The lane model a registered, usable choice stands for, and the name to show for it.
    pub(super) fn lane_choice(&self, avatar: &str, kind: LaneKind, choice: &str) -> Result<(LaneModel, String), String> {
        let user = self.registry.user_source().ok_or("this room has no global store")?;
        let (picked, provider_uuid) = self.pick_choice(choice)?;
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
        Ok((model, picked.name.clone()))
    }

    /// The one registered choice `wanted` stands for: its id, its model id or its display name,
    /// without regard to case. An id that matches exactly wins; otherwise the name or model id must
    /// match one choice only. The `Err` lists what to pick from, so the chief can repair the call.
    fn pick_choice(&self, wanted: &str) -> Result<&(ModelChoice, String), String> {
        let wanted = wanted.trim();
        let same = |a: &str| a.eq_ignore_ascii_case(wanted);
        let by_id: Vec<_> = self.choices.iter().filter(|(c, _)| same(&c.id)).collect();
        let found = if by_id.len() == 1 {
            by_id
        } else {
            self.choices.iter().filter(|(c, _)| same(&c.id) || same(&c.model_id) || same(&c.name)).collect()
        };
        let listed = |rows: &[&(ModelChoice, String)]| rows.iter().map(|(c, _)| format!("{} ({}, {})", c.id, c.name, c.provider)).collect::<Vec<_>>().join("; ");
        match found.as_slice() {
            [one] => Ok(one),
            [] => {
                let all: Vec<_> = self.choices.iter().collect();
                Err(format!("'{wanted}' isn't a registered model. Valid ids: {}.", listed(&all)))
            }
            many => Err(format!("'{wanted}' matches more than one model, so use one id: {}.", listed(many))),
        }
    }

    /// A dry run of the panel's edits: what is wrong with them, if anything. Writes nothing.
    pub fn budget_draft(&self, edits: &[BudgetEdit]) -> RoomServer {
        let Some(user) = self.registry.user_source().filter(|_| self.ultra.is_some()) else {
            return RoomServer::DraftCheck { ok: false, errors: vec![crate::room::ultra::budget::FieldError { field: String::new(), text: "this room has no budget".into() }], alias: None, id: None };
        };
        let errors = user.store().draft_budget(self.registry.base(), edits);
        RoomServer::DraftCheck { ok: errors.is_empty(), errors, alias: None, id: None }
    }

    /// `s` in the `/budget` panel: ask what saving `edits` for every project would change. Nothing
    /// is written; the one frame is a [`RoomServer::Proposal`] that only [`ModelBook::decide`]
    /// with a yes can turn into a write.
    pub fn propose_budget(&self, edits: Vec<BudgetEdit>) -> Result<Proposed, String> {
        let ultra = self.ultra.as_ref().ok_or("this room has no budget")?;
        let user = self.registry.user_source().ok_or("this room has no global store")?;
        let proposal = user.store().check_budget(self.registry.base(), &edits).map_err(|e: StoreError| e.to_string())?;
        if proposal.diff.is_empty() {
            return Err("Nothing to save: no cell changed.".into());
        }
        let note = ProposalNote {
            id: String::new(),
            what: "budget".into(),
            title: "Save budget for every project?".into(),
            body: format!("{}\nSaved to ~/.koma/ultra/budget.toml", proposal.diff.join("\n")),
            draft: serde_json::json!({ "edits": edits }),
            warnings: proposal.warnings.clone(),
            base_revision: proposal.base_revision.clone(),
        };
        Ok(ultra.open(note, Pending { held: Held::Budget(proposal), made: Instant::now(), by_chief: false, subject: "the budget".into(), models: Vec::new() }))
    }

    /// Close every open proposal of the store (a goal's raise opened instead). Returns their ids.
    pub fn close_proposals(&self) -> Vec<String> {
        self.close_proposals_noting().0
    }

    /// [`ModelBook::close_proposals`], and a line for the chief for each card of its own that was
    /// dropped, so it does not keep waiting for an answer that will not come.
    pub fn close_proposals_noting(&self) -> (Vec<String>, Vec<String>) {
        let Some(ultra) = &self.ultra else { return (Vec::new(), Vec::new()) };
        let mut ids = Vec::new();
        let mut told = Vec::new();
        for q in ultra.queue().drain(..) {
            if q.pending.by_chief {
                told.push(format!("your suggestion about {} was dropped: the user opened a budget raise for this goal instead", q.pending.subject));
            }
            ids.push(q.note.id);
        }
        (ids, told)
    }

    /// `budget.toml` as it is now, for the room to take into force.
    pub fn budget_apply(&self) -> Option<BudgetApply> {
        let read = self.registry.user_source()?.store().read_budget().ok()?;
        Some(BudgetApply { file: read.file, revision: read.revision })
    }

    /// The user's answer. The proposal is single-use: whatever the answer, a second `Decide` with
    /// the same id finds nothing. Only a yes on a live proposal with its own `base_revision`
    /// writes, and only if the file still has that revision.
    pub fn decide(&self, id: &str, yes: bool, base_revision: &str) -> Vec<RoomServer> {
        self.decide_noting(id, yes, base_revision).0
    }

    /// [`ModelBook::decide`], with the next card's frame at the end and the lines to tell the chief
    /// joined by newlines. The room's connections use [`ModelBook::decide_outcome`] instead, so the
    /// next card goes through the actor to every terminal.
    pub fn decide_noting(&self, id: &str, yes: bool, base_revision: &str) -> (Vec<RoomServer>, Option<String>) {
        let mut decided = self.decide_outcome(id, yes, base_revision);
        decided.frames.extend(decided.promoted.map(RoomServer::from));
        let told = (!decided.told.is_empty()).then(|| decided.told.join("\n"));
        (decided.frames, told)
    }

    /// The answer's frames for the connection that sent it, one line per card of the chief's that
    /// the answer settled or dropped, and the card that comes on screen next (not yet sent anywhere).
    pub fn decide_outcome(&self, id: &str, yes: bool, base_revision: &str) -> Decided {
        let Some(ultra) = &self.ultra else {
            return Decided { frames: vec![notice("this room has no proposals")], ..Default::default() };
        };
        let (taken, was_shown) = {
            let mut queue = ultra.queue();
            // Only the card on screen can be answered; one still waiting has not been shown yet.
            match queue.front().is_some_and(|q| q.note.id == id) {
                true => (queue.pop_front().map(|q| q.pending), true),
                false => (None, false),
            }
        };
        let (frames, told) = self.decide_taken(id, taken, yes, base_revision);
        let mut decided = Decided { frames, told: told.into_iter().collect(), promoted: None };
        if was_shown {
            self.show_next(ultra, &mut decided);
        }
        decided
    }

    /// The next waiting proposal comes on screen: its check is redone first, so a save just made
    /// does not leave it stale. One that no longer holds is closed, the chief is told if it was
    /// the chief's, and the one after it is tried.
    fn show_next(&self, ultra: &UltraBook, decided: &mut Decided) {
        let mut queue = ultra.queue();
        while let Some(head) = queue.front_mut() {
            match self.refresh_head(head) {
                Ok(()) => {
                    head.pending.made = Instant::now();
                    decided.promoted = Some(head.note.clone());
                    break;
                }
                Err(why) => {
                    let Some(gone) = queue.pop_front() else { break };
                    if gone.pending.by_chief {
                        decided.told.push(format!("your suggestion about {} was dropped: {why}", gone.pending.subject));
                    }
                    decided.frames.push(closed(&gone.note.id, "stale"));
                    decided.frames.push(notice(why));
                }
            }
        }
    }

    /// Check a queued save again against the files as they are now, before it is shown.
    fn refresh_head(&self, head: &mut Queued) -> Result<(), String> {
        let user = self.registry.user_source().ok_or("this room has no global store")?;
        match &head.pending.held {
            Held::Model(old) => {
                let route = user.route();
                let fresh = user.store().check(self.registry.base(), &old.change, &|lm| route.check(lm)).map_err(|e| e.to_string())?;
                head.note.base_revision = fresh.base_revision.clone();
                head.note.warnings = fresh.warnings.clone();
                head.pending.held = Held::Model(fresh);
            }
            Held::Budget(old) => {
                let fresh = user.store().check_budget(self.registry.base(), &old.edits).map_err(|e| e.to_string())?;
                if fresh.diff.is_empty() {
                    return Err("Nothing to save: no cell changed.".into());
                }
                head.note.body = format!("{}\nSaved to ~/.koma/ultra/budget.toml", fresh.diff.join("\n"));
                head.note.base_revision = fresh.base_revision.clone();
                head.note.warnings = fresh.warnings.clone();
                head.pending.held = Held::Budget(fresh);
            }
        }
        Ok(())
    }

    /// The card on screen now, if any.
    pub fn current_proposal(&self) -> Option<RoomServer> {
        self.ultra.as_ref()?.current().map(RoomServer::from)
    }

    fn decide_taken(&self, id: &str, taken: Option<Pending>, yes: bool, base_revision: &str) -> (Vec<RoomServer>, Option<String>) {
        let Some(pending) = taken else {
            return (vec![closed(id, "expired"), notice("That proposal is no longer open. Ask again.")], None);
        };
        let told = |outcome: &str| {
            pending.by_chief.then(|| match outcome {
                "saved" => format!("user saved {}", pending.subject),
                "discarded" => format!("user declined {}", pending.subject),
                other => format!("the user's answer about {} did not save it ({other})", pending.subject),
            })
        };
        let done = |frames: Vec<RoomServer>, outcome: &str| (frames, told(outcome));
        if !yes {
            return done(vec![closed(id, "discarded")], "discarded");
        }
        if pending.made.elapsed() >= PROPOSAL_TTL {
            return done(vec![closed(id, "expired"), notice("That proposal expired. Ask again.")], "expired");
        }
        if pending.held.base_revision() != base_revision {
            return done(vec![closed(id, "stale"), notice(StoreError::Conflict.to_string())], "stale");
        }
        let Some(user) = self.registry.user_source() else { return done(vec![closed(id, "failed")], "failed") };
        let route = user.route();
        let base = self.registry.base();
        let committed = match &pending.held {
            Held::Model(proposal) => user.store().commit(base, proposal, base_revision, &|lm| route.check(lm)),
            Held::Budget(proposal) => user.store().commit_budget(base, proposal, base_revision),
        };
        match committed {
            Ok(_) => {
                let mut frames = vec![closed(id, "saved")];
                // A new minion's models are a second file: set once the minion exists.
                for (avatar, lane, model) in &pending.models {
                    let change = Change::SetModel { avatar: avatar.clone(), lane: *lane, choice: model.clone() };
                    let saved = user
                        .store()
                        .check(base, &change, &|lm| route.check(lm))
                        .and_then(|p| user.store().commit(base, &p, &p.base_revision.clone(), &|lm| route.check(lm)));
                    if let Err(e) = saved {
                        frames.push(notice(format!("{avatar} was saved, but its model wasn't: {e}")));
                    }
                }
                if let Held::Model(Proposal { change: Change::RemoveMinion { id: gone }, .. }) = &pending.held {
                    // A removed minion's stored models would only linger as warnings.
                    if user.stored_models().avatars.contains_key(gone) {
                        let change = Change::ForgetModels { avatar: gone.clone() };
                        let _ = user.store().check(base, &change, &|_| Ok(())).and_then(|p| user.store().commit(base, &p, &p.base_revision.clone(), &|_| Ok(())));
                    }
                }
                // This room picks its own save up now; the others do on their next tick.
                self.registry.reload();
                done(frames, "saved")
            }
            Err(StoreError::Conflict) => {
                self.registry.reload();
                done(vec![closed(id, "conflict"), notice(StoreError::Conflict.to_string())], "conflict")
            }
            Err(e) => done(vec![closed(id, "failed"), notice(e.to_string())], "failed"),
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
            for q in ultra.queue().iter_mut() {
                let p = &mut q.pending;
                p.made = p.made.checked_sub(by).unwrap_or(p.made);
            }
        }
    }
}
