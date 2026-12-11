//! The room actor: one state machine that owns the room and connects its
//! parts.
//!
//! Everything arrives as an [`ActorMsg`] on one channel, so the actor is a
//! single-threaded loop with no locks of its own: the user and the control
//! channel from the driver, a periodic [`ActorMsg::Tick`], events from the
//! running lanes, and the results of the tools those lanes call. The room's
//! visible output leaves as a [`RoomEvent`].
//!
//! What the actor does:
//! - keeps a chat lane and a work lane for each avatar, so a specialist can
//!   answer the user while its work lane is running;
//! - starts a lane for each [`Effect::StartLane`] the coordinator returns, and
//!   steers or shows the others;
//! - folds each lane's events into the digest and the swim-lane timeline, and
//!   offers a probe's publishes to the review queue;
//! - on every tick runs the reconciler (sync, then wake or check in the Chief)
//!   and the clerk (audit, then a pass when one is due);
//! - drains the Chief's inbox into one chat turn when the Chief is idle, so an
//!   unread user message always leads.
//!
//! A bare user line goes to the Chief. `@avatar` opens that specialist's chat
//! lane. The clerk has no chat lane: it only speaks to the Chief.

pub(crate) mod admission;
mod budget;
mod goal;
mod message;
mod retire;
mod router;
mod user;

#[cfg(test)]
mod router_narrow_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod admission_tests;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::task::{AbortHandle, JoinHandle};

#[allow(unused_imports)]
pub use admission::wait_reason;
pub use admission::{AdmissionGauge, AdmissionLimits, AdmissionQueue, AdmissionView, BudgetLimits, Queued, Running, SpendView, Wait};
#[allow(unused_imports)]
pub use budget::{Banner, BudgetAll, BudgetApply, BudgetConcurrency, BudgetLane, BudgetView};
pub use message::{ActorMsg, EventInfo, LaneInfo, LanePart, PhaseSpend, RoomEvent, SpendInfo, StatusSnapshot};
#[allow(unused_imports)]
pub use router::{BuiltinHost, GitGate, LaneRef, NoBuiltins, RoomToolRouter};

use crate::room::clerk::{AuditConfig, AuditInput, Clerk, Tick as ClerkTick};
use crate::room::lane::{
    run_lane, ControlAction, ControlState, Digest, Inbox, InboxItem, LaneConfig, LaneEvent,
    LaneInput, LaneKind, ModelClient, Timeline, UserImage,
};
use crate::room::registry::{Registry, RegistryHandle};
use crate::room::shelf::Shelf;
use crate::room::transition::{LaneRunState, Observation};
use crate::room::work::{Audience, Coordinator, Effect, Reconciler};

/// Limits and cadences for a room.
#[derive(Debug, Clone)]
pub struct RoomConfig {
    pub chat_max_steps: usize,
    pub work_max_steps: usize,
    pub audit: AuditConfig,
    /// Directories the proof check may read. Empty turns the check off.
    pub oracle_roots: Vec<std::path::PathBuf>,
    /// How many work lanes run at once. `None` reads the preset's `[limits]`.
    pub admission: Option<AdmissionLimits>,
    /// The folder the lanes work in. The room daemon reads its git branch (read-only).
    pub workspace: Option<std::path::PathBuf>,
    /// Where an ultracode room's git runs (repo, room id, worktrees folder). `None` for the other presets.
    pub git: Option<crate::room::git::RoomGit>,
    /// `budget.toml` as read at start, so the first admission already honours it.
    pub budget: Option<BudgetApply>,
    /// The chief's list and propose tools. Empty in a room with no proposals.
    pub proposer: crate::room::ultra::proposer::ProposerSlot,
}

impl Default for RoomConfig {
    fn default() -> Self {
        Self {
            chat_max_steps: 60,
            work_max_steps: 60,
            audit: AuditConfig::default(),
            oracle_roots: Vec::new(),
            admission: None,
            workspace: None,
            git: None,
            budget: None,
            proposer: Default::default(),
        }
    }
}

/// A running lane: how to steer it, how to stop it, and what the reconciler
/// should read about it.
struct LaneHandle {
    kind: LaneKind,
    assignment_id: Option<String>,
    is_chief: bool,
    inject: UnboundedSender<LaneInput>,
    abort: AbortHandle,
    run: LaneRunState,
    /// Stopped but not proven idle, so the reconciler reads it as uncertain.
    unsettled: bool,
    ended: bool,
    started_ms: u64,
    last_event_ms: u64,
    steps: usize,
    last_tool: Option<String>,
    /// Counts against `parallel_code` (its kind writes code).
    code: bool,
    /// What its spend is filed under: the assignment kind, `chat` or `clerk`.
    phase: String,
    /// At its hard spend limit: it ends at its next turn boundary and its task goes back to the queue.
    budget_stop: bool,
    /// Its minion was deleted: it ends at its next turn boundary and its task goes back.
    removed: bool,
    /// The user holds its task (or the goal): it was told to pause at its turn boundary.
    held: bool,
}

/// Chat and work for one avatar are different lanes. The map key keeps them
/// from displacing each other.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Slot {
    avatar: String,
    kind: LaneKind,
}

impl Slot {
    fn new(avatar: impl Into<String>, kind: LaneKind) -> Self {
        Self { avatar: avatar.into(), kind }
    }
}

/// Where a typed line goes.
enum Addressed {
    /// The Chief's inbox, text unchanged.
    Chief(String),
    /// A specialist chat lane.
    Avatar { id: String, body: String },
    /// `@clerk` — the clerk does not take user chat.
    Clerk,
}

fn addressed(registry: &Registry, text: &str) -> Addressed {
    let Some(rest) = text.trim().strip_prefix('@') else {
        return Addressed::Chief(text.to_string());
    };
    let (name, body) = match rest.split_once(char::is_whitespace) {
        Some((name, body)) => (name, body.trim()),
        None => (rest, ""),
    };
    if name.is_empty() || body.is_empty() {
        return Addressed::Chief(text.to_string());
    }
    if name.eq_ignore_ascii_case("clerk") {
        return Addressed::Clerk;
    }
    if name == "chief" {
        return Addressed::Chief(body.to_string());
    }
    if registry.avatar(name).is_some() {
        return Addressed::Avatar { id: name.to_string(), body: body.to_string() };
    }
    Addressed::Chief(text.to_string())
}

/// A started room: send it [`ActorMsg`]s and drain its [`RoomEvent`]s. The
/// caller drives [`ActorMsg::Tick`] on a cadence (the daemon uses a timer;
/// tests tick by hand).
pub struct RoomHandle {
    pub to_actor: UnboundedSender<ActorMsg>,
    pub events: UnboundedReceiver<RoomEvent>,
    pub task: JoinHandle<()>,
}

/// Start a room actor on its own task.
pub fn spawn_room(
    coordinator: Arc<Coordinator>,
    shelf: Arc<Shelf>,
    registry: Arc<RegistryHandle>,
    model: Arc<dyn ModelClient>,
    builtins: Arc<dyn BuiltinHost>,
    config: RoomConfig,
) -> RoomHandle {
    spawn_room_in(coordinator, shelf, registry, model, builtins, config, None)
}

/// Like [`spawn_room`], keeping each lane's conversation under `lanes_dir`
/// (`<avatar>.<chat|work>.jsonl`) so it survives turns and restarts.
pub fn spawn_room_in(
    coordinator: Arc<Coordinator>,
    shelf: Arc<Shelf>,
    registry: Arc<RegistryHandle>,
    model: Arc<dyn ModelClient>,
    builtins: Arc<dyn BuiltinHost>,
    config: RoomConfig,
    lanes_dir: Option<std::path::PathBuf>,
) -> RoomHandle {
    builtins.bind_registry(Arc::clone(&registry));
    coordinator.set_lanes_dir(lanes_dir.clone());
    if coordinator.room_git().is_some() {
        // Each lane's tools are rooted where the engine says: a coder in its worktree, a reviewer in
        // the author's. Asked on every call, so a lane that moves to a new task follows it.
        let roots = Arc::clone(&coordinator);
        builtins.bind_lane_roots(Arc::new(move |avatar, kind| match kind {
            LaneKind::Chat => crate::room::ultra::LaneRoot::Primary,
            LaneKind::Work => roots.lane_root(avatar),
        }));
    }
    if coordinator.room_git().is_some() {
        // The chief's chat lane may run git in bash while no goal is in flight (git init stays refused).
        let gate = Arc::clone(&coordinator);
        builtins.bind_git_gate(Arc::new(move |avatar, kind| avatar == "chief" && kind == LaneKind::Chat && gate.chief_git_allowed()));
    }
    let (to_actor, rx) = unbounded_channel();
    let (out, events) = unbounded_channel();
    let clerk = Clerk::with_policy(coordinator.policy());
    let limits = config.admission.unwrap_or_else(|| AdmissionLimits::from_preset(&registry.current().preset)).clamped();
    let limits = {
        let policy = coordinator.policy();
        admission::bounded_for_policy(limits, policy.serial_code_unless_confined(), policy.confines_writes(&registry.current())).0
    };
    let actor = RoomActor {
        coordinator,
        shelf,
        registry,
        model,
        builtins,
        clerk: Arc::new(Mutex::new(clerk)),
        reconciler: Reconciler::new(),
        inbox: Inbox::new(),
        control: ControlState::default(),
        digest: Digest::new(),
        timeline: Timeline::new(),
        lanes: BTreeMap::new(),
        assignment_lane: BTreeMap::new(),
        admission: AdmissionQueue::new(),
        limits,
        budget: BudgetLimits::default(),
        budget_file: Default::default(),
        budget_revision: String::new(),
        budget_extra: (String::new(), 0.0),
        alerts: Default::default(),
        goal_ask: None,
        chief_busy: false,
        land_offer: None,
        chief_land_offer: None,
        goal_tokens: Default::default(),
        open_goal: None,
        new_goal: None,
        chief_user_turn: false,
        roster_sig: None,
        resuming: false,
        turn_images: Vec::new(),
        chief_images: Vec::new(),
        lanes_dir,
        oracle_inflight: HashSet::new(),
        spend: BTreeMap::new(),
        spend_dirty: HashSet::new(),
        holds: Default::default(),
        task_of_assignment: BTreeMap::new(),
        to_actor: to_actor.clone(),
        out,
        config,
    };
    let mut actor = actor;
    if let Some(applied) = actor.config.budget.clone() {
        actor.apply_budget_file(applied);
    }
    let task = tokio::spawn(actor.run(rx));
    RoomHandle { to_actor, events, task }
}

struct RoomActor {
    /// Where lane transcripts live; `None` keeps them in memory only.
    lanes_dir: Option<std::path::PathBuf>,
    /// Proof checks running in the background, by claim and revision.
    oracle_inflight: HashSet<(String, u64)>,
    /// What each goal has cost so far, and which books changed since they were saved.
    spend: BTreeMap<String, crate::room::ledger::Book>,
    spend_dirty: HashSet<String>,
    /// What the user holds (`/tasks`): a copy of the room database's rows, read again after every change.
    holds: crate::room::ultra::user::Holds,
    /// The swarm task of each assignment (empty: none), so a spend line is filed under it without a database read.
    task_of_assignment: BTreeMap<String, String>,
    coordinator: Arc<Coordinator>,
    shelf: Arc<Shelf>,
    registry: Arc<RegistryHandle>,
    model: Arc<dyn ModelClient>,
    builtins: Arc<dyn BuiltinHost>,
    clerk: Arc<Mutex<Clerk>>,
    reconciler: Reconciler,
    inbox: Inbox,
    control: ControlState,
    digest: Digest,
    timeline: Timeline,
    lanes: BTreeMap<Slot, LaneHandle>,
    /// Lanes that started, by assignment. A queued assignment is not here: it is
    /// inserted only when the lane is admitted.
    assignment_lane: BTreeMap<String, String>,
    /// Dispatched lanes waiting for a slot. In memory; a restart rebuilds it in `resume_work`.
    admission: AdmissionQueue,
    limits: AdmissionLimits,
    budget: BudgetLimits,
    /// `budget.toml` as last read, apart from `budget` (the limits in force, raised for this goal).
    budget_file: crate::room::ultra::budget::BudgetFile,
    budget_revision: String,
    /// The active goal and what `/budget +usd` added to it.
    budget_extra: (String, f64),
    alerts: budget::Alerts,
    goal_ask: Option<budget::GoalAsk>,
    chief_busy: bool,
    /// The land prompt in force: its token, whether it warned about the default branch, and when it was made.
    land_offer: Option<(String, bool, std::time::Instant)>,
    /// The chief's open land offer: its token and summary. Closed when the goal state stops being landable.
    chief_land_offer: Option<LandOffer>,
    /// Single-use tokens of the goal and git-init overlays the user has been shown.
    goal_tokens: crate::room::ultra::goal::TokenBook,
    /// The goal proposal shown and not yet answered; a reconnecting terminal is shown it again.
    open_goal: Option<goal::OpenGoal>,
    /// A new goal is replacing the previous one: every lane stops, the old goal's git and tables are
    /// cleaned, then the new goal fills the slot (`goal.rs`).
    new_goal: Option<goal::NewGoalRun>,
    /// The Chief's current turn began from something the user said, so its steps belong to the user.
    chief_user_turn: bool,
    /// Fingerprint of the team list the chief was last shown; a different one is shown again.
    roster_sig: Option<String>,
    /// Lanes are being started again after the room was entered anew.
    resuming: bool,
    /// Images from the user's latest message, handed to the lanes the Chief starts this turn.
    turn_images: Vec<UserImage>,
    /// Images waiting for the Chief's next turn.
    chief_images: Vec<UserImage>,
    to_actor: UnboundedSender<ActorMsg>,
    out: UnboundedSender<RoomEvent>,
    config: RoomConfig,
}

/// A steer with the images the user shared, when there are any.
fn steer_with(text: String, images: Vec<UserImage>) -> LaneInput {
    if images.is_empty() {
        LaneInput::Steer(text)
    } else {
        LaneInput::SteerImages(text, images)
    }
}

/// A single-use land token.
/// The chief's open land offer.
struct LandOffer {
    token: String,
    summary: String,
    /// The tasks' phases when it opened.
    key: String,
}

fn new_land_token() -> String {
    format!("l{:x}-{:x}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl RoomActor {
    /// A `progress/<task>` key opened in the browser: the timeline, built now from the room's records.
    fn progress_item(&self, key: &str) -> Option<crate::room::browse::Item> {
        let id = crate::room::ultra::progress::id_of(key)?;
        let content = self.coordinator.progress_text(id)?;
        Some(crate::room::browse::Item { key: key.to_string(), revision: 0, updated: 0, content })
    }

    async fn run(mut self, mut rx: UnboundedReceiver<ActorMsg>) {
        // The journal is settled before anything else moves: an op that already happened is marked
        // done, one that did not is run again, then lanes resume.
        self.recover_swarm();
        self.resume_new_goal();
        self.refresh_holds();
        self.resume_work();
        while let Some(msg) = rx.recv().await {
            match msg {
                ActorMsg::User(text) => self.on_user(text, Vec::new()),
                ActorMsg::UserWith { text, images } => self.on_user(text, images),
                ActorMsg::Control(cmd) => self.on_control(cmd),
                ActorMsg::Interrupt => self.interrupt(),
                ActorMsg::Tick => self.on_tick(),
                ActorMsg::Oracle { claim_key, revision, report } => {
                    self.oracle_inflight.remove(&(claim_key.clone(), revision));
                    crate::room::oracle::save(&self.shelf, &claim_key, revision, &report);
                }
                ActorMsg::LaneEvent { avatar, kind, event } => self.on_lane_event(&avatar, kind, event),
                ActorMsg::Effects(effects) => {
                    self.apply_effects(effects);
                    // A tool call (a plan, a delegation, a result) moved the swarm: the terminal sees it now.
                    self.emit_status();
                }
                ActorMsg::Flag(item) => {
                    self.inbox.push(item);
                    self.maybe_start_chief();
                }
                ActorMsg::MessageUser { from, text } => {
                    let _ = self.out.send(if from == "chief" {
                        RoomEvent::Chief(text)
                    } else {
                        RoomEvent::LaneChat { avatar: from, text }
                    });
                }
                ActorMsg::SetAdmission(limits) => {
                    let policy = self.coordinator.policy();
                    let (bounded, lowered) = admission::bounded_for_policy(
                        limits.clamped(),
                        policy.serial_code_unless_confined(),
                        policy.confines_writes(&self.registry.current()),
                    );
                    if lowered {
                        self.emit(RoomEvent::Notice("This room cannot keep coders apart, so only one code lane runs at a time.".to_string()));
                    }
                    self.limits = bounded;
                    self.admit();
                    self.emit_status();
                }
                ActorMsg::SetBudget(budget) => {
                    self.budget = budget;
                    self.admit();
                    self.emit_status();
                }
                ActorMsg::ApplyBudget(applied) => {
                    self.apply_budget_file(applied);
                    self.admit();
                    self.watch_budget();
                    self.emit_status();
                    self.emit_budget();
                }
                ActorMsg::GetBudget => self.emit_budget(),
                ActorMsg::GoalBudget { delta } => self.on_goal_budget(delta),
                ActorMsg::DropGoalAsk => self.on_drop_goal_ask(),
                ActorMsg::DecideGoal { id, yes, base_revision } => self.on_goal_decide(&id, yes, &base_revision),
                ActorMsg::Resync => {
                    self.emit_checklist();
                    self.emit_status();
                    self.resend_goal_overlay();
                    self.resend_land_offer();
                }
                ActorMsg::GetChecklist => {
                    self.emit_checklist();
                    self.resend_goal_overlay();
                }
                // The SDK's ask is always answered, even with no slots (security has none).
                ActorMsg::GetChecklistAlways => self.emit(RoomEvent::Checklist(self.coordinator.checklist_views())),
                ActorMsg::GitDone { op_id, result } => {
                    let effects = self.coordinator.git_done(&op_id, &result);
                    self.apply_effects(effects);
                    self.advance_new_goal();
                    self.emit_status();
                }
                ActorMsg::SetTarget { target, confirm_default_branch } => self.on_set_target(target, confirm_default_branch),
                ActorMsg::ClearTarget => self.on_clear_target(),
                ActorMsg::Land { confirm_default_branch } => match self.coordinator.land(confirm_default_branch) {
                    Ok(effects) => self.apply_effects(effects),
                    Err(text) => self.emit(RoomEvent::Notice(text)),
                },
                ActorMsg::LandPreview => self.on_land_preview(),
                ActorMsg::LandDryRun => self.on_land_dry_run(),
                ActorMsg::ProposeLand { summary } => self.on_propose_land(summary),
                ActorMsg::LandOfferNo { token } => self.on_land_offer_no(&token),
                ActorMsg::HoldTask { task, on } => self.on_hold_task(&task, on),
                ActorMsg::HoldGoal { on } => self.on_hold_goal(on),
                ActorMsg::DropTask { task, reason } => self.on_drop_task(&task, &reason),
                ActorMsg::DropGoal { reason } => self.on_drop_goal(&reason),
                ActorMsg::RetryTask { task, note } => self.on_retry_task(&task, &note),
                ActorMsg::TaskDiff { task, round } => self.emit(RoomEvent::TaskDiff(self.coordinator.task_diff(&task, round))),
                ActorMsg::TaskWhy { task } => self.emit(RoomEvent::TaskWhy(self.coordinator.task_why(&task))),
                ActorMsg::LandConfirm { token } => self.on_land_confirm(&token),
                ActorMsg::AskTarget { reason, by_chief } => self.on_ask_target(reason, by_chief),
                ActorMsg::GoalDraft { branch, scope } => self.on_goal_draft(branch, scope),
                ActorMsg::ProposeGoal { draft } => self.on_propose_goal(draft),
                ActorMsg::SetGoal { token, confirm_default_branch } => self.on_set_goal(token, confirm_default_branch),
                ActorMsg::GoalDecline { token } => self.on_goal_decline(token),
                ActorMsg::ClearGoalByChief { reason } => self.on_clear_goal_by_chief(reason),
                ActorMsg::ProposeGitInit { dir, reason } => self.on_propose_git_init(dir, reason),
                ActorMsg::GitInit { token, yes } => self.on_git_init(token, yes),
                ActorMsg::Proposal { note, replaced } => {
                    self.on_drop_goal_ask();
                    for id in replaced {
                        self.emit(RoomEvent::ProposalClosed { id, outcome: "replaced".into() });
                    }
                    self.emit(RoomEvent::Proposal(note));
                }
                ActorMsg::TellChief(text) => self.tell_chief_of(text),
                ActorMsg::Browse => {
                    let mut browse = self.coordinator.policy().browse(&self.shelf);
                    browse.shelf.extend(crate::room::browse::progress_rows(&self.coordinator.progress_rows()));
                    self.emit(RoomEvent::Browse(browse));
                }
                ActorMsg::Open { key } => match crate::room::browse::item(&self.shelf, &key).or_else(|| self.progress_item(&key)) {
                    Some(item) => self.emit(RoomEvent::Item(item)),
                    None => self.emit(RoomEvent::Notice(format!("{key} is not on the shelf"))),
                },
                ActorMsg::Notes => self.emit(RoomEvent::Notes(self.shelf.notes().unwrap_or_default())),
                ActorMsg::DeleteNote { key } => {
                    match self.shelf.delete_note(&key) {
                        Ok(()) => self.emit(RoomEvent::Notice("Note deleted.".into())),
                        Err(e) => self.emit(RoomEvent::Notice(e.0)),
                    }
                    self.emit(RoomEvent::Notes(self.shelf.notes().unwrap_or_default()));
                }
                ActorMsg::Shutdown => break,
            }
            self.sweep_land_offer();
        }
        for lane in self.lanes.values() {
            lane.abort.abort();
        }
        let _ = self.out.send(RoomEvent::Closed);
    }

    fn emit(&self, event: RoomEvent) {
        let _ = self.out.send(event);
    }

    // ---- landing ----

    /// `/land`: the prompt, with a fresh single-use token (60 s). A refusal is a one-line notice.
    fn on_land_preview(&mut self) {
        match self.coordinator.land_prompt() {
            Ok(summary) => {
                let token = new_land_token();
                self.land_offer = Some((token.clone(), summary.default_branch, std::time::Instant::now()));
                self.emit(RoomEvent::LandSummary { summary, token });
            }
            Err(text) => self.emit(RoomEvent::Notice(text)),
        }
    }

    /// The yes of a land prompt. The token is spent whatever happens; the default-branch confirm is the
    /// one the prompt showed (its warning was on the card the user said yes to).
    fn on_land_confirm(&mut self, token: &str) {
        let offer = self.land_offer.take();
        let confirm_default_branch = match offer {
            Some((t, default, at)) if t == token && at.elapsed() < std::time::Duration::from_secs(60) => default,
            _ => {
                self.emit(RoomEvent::Notice("That land prompt is out of date. Type /land to see it again.".to_string()));
                return;
            }
        };
        match self.coordinator.land(confirm_default_branch) {
            Ok(effects) => self.apply_effects(effects),
            Err(text) => self.emit(RoomEvent::Notice(text)),
        }
    }

    // ---- the checklist and the target branch ----

    fn emit_checklist(&self) {
        let slots = self.coordinator.checklist_views();
        if !slots.is_empty() {
            self.emit(RoomEvent::Checklist(slots));
        }
    }

    /// Tell the Chief something the user decided, as its next input.
    fn tell_chief_of(&mut self, text: String) {
        let slot = Slot::new("chief", LaneKind::Chat);
        if self.chief_busy {
            if let Some(chief) = self.lanes.get(&slot) {
                let _ = chief.inject.send(LaneInput::Steer(text));
            }
            return;
        }
        self.inbox.push(InboxItem::User(text));
        self.maybe_start_chief();
    }

    fn on_set_target(&mut self, target: crate::room::policy::target::Target, confirm_default_branch: bool) {
        match self.coordinator.set_target(target, confirm_default_branch) {
            Ok(set) => {
                self.invalidate_goal_overlay();
                self.emit_checklist();
                let said = match (set.kind.as_str(), set.name) {
                    ("workspace", _) => "user set the workspace as the goal".to_string(),
                    (_, name) => format!("user confirmed the goal on {}", name.unwrap_or_default()),
                };
                self.tell_chief_of(said);
            }
            Err(text) => self.emit(RoomEvent::Notice(text)),
        }
    }

    fn on_clear_target(&mut self) {
        // The target card's Esc / "No" lands here. A target that is already set is not the card's to
        // clear: only an explicit Yes on a choice changes it. An empty slot stays empty and the chief hears the decline.
        if self.coordinator.checklist_views().iter().any(|s| s.slot == crate::room::policy::target::SLOT && s.value.is_some()) {
            return;
        }
        match self.coordinator.clear_target() {
            Ok(()) => {
                let started: BTreeSet<String> = self.assignment_lane.keys().cloned().collect();
                self.coordinator.cancel_queued_code(&|id| started.contains(id));
                self.purge_unpending();
                self.emit_checklist();
                self.tell_chief_of("user declined the goal. Nothing changed; keep working on your own, or ask what they want.".to_string());
            }
            Err(text) => self.emit(RoomEvent::Notice(text)),
        }
    }

    fn on_ask_target(&mut self, reason: String, by_chief: bool) {
        // An ultracode room asks for a goal (scope and branch) in one overlay.
        if self.coordinator.room_git().is_some() {
            self.on_ask_goal();
            return;
        }
        if self.coordinator.checklist_views().is_empty() {
            self.emit(RoomEvent::Notice("This room has no target branch.".to_string()));
            return;
        }
        let ask = self.coordinator.target_ask(&reason);
        if by_chief {
            let line = if let Some(sha) = &ask.detached {
                format!("Before I change any code: you're not on a branch (detached at {sha}). Switch to a branch in the chat first.")
            } else if !ask.repo {
                "Before I change any code: this folder is not a git repository, so the coders would edit files in place. Please confirm.".to_string()
            } else {
                format!("Before I change any code: please confirm where the changes go. You're on {}.", ask.current)
            };
            self.emit(RoomEvent::Chief(line));
        }
        self.emit(RoomEvent::TargetAsk(ask));
    }

    // ---- user and control ----

    /// `!cmd` runs a shell command right away, without the model, like the
    /// coding chat's `!` shortcut. It goes through the same `bash` tool.
    fn run_shell_shortcut(&self, command: String) {
        let builtins = Arc::clone(&self.builtins);
        let out = self.out.clone();
        let call = crate::dto::chat::ToolCall {
            id: "shell-shortcut".into(),
            kind: "function".into(),
            function: crate::dto::chat::FunctionCall {
                name: "bash".into(),
                arguments: serde_json::json!({ "command": command }).to_string(),
            },
        };
        tokio::task::spawn_blocking(move || {
            let result = builtins.run("chief", LaneKind::Chat, &call);
            let _ = out.send(RoomEvent::Visible { author: "shell".into(), text: format!("$ {command}\n{result}"), audience: Audience::User });
        });
    }

    fn on_user(&mut self, text: String, images: Vec<UserImage>) {
        if let Some(command) = text.trim().strip_prefix('!').map(str::trim).filter(|c| !c.is_empty()) {
            self.run_shell_shortcut(command.to_string());
            return;
        }
        self.turn_images = images.clone();
        let registry = self.registry.current();
        match addressed(&registry, &text) {
            Addressed::Clerk => self.emit(RoomEvent::Visible {
                author: "room".into(),
                text: "the clerk only speaks to the chief".into(),
                audience: Audience::User,
            }),
            Addressed::Avatar { id, body } => self.speak_to(&id, body, images),
            Addressed::Chief(text) => self.tell_chief(text, images),
        }
    }

    fn tell_chief(&mut self, text: String, images: Vec<UserImage>) {
        let slot = Slot::new("chief", LaneKind::Chat);
        if self.chief_busy {
            // Preempt the running Chief turn: it sees the message at its next boundary.
            if let Some(chief) = self.lanes.get(&slot) {
                let _ = chief.inject.send(steer_with(format!("The user says: {text}"), images));
            }
            return;
        }
        self.chief_images.extend(images);
        self.inbox.push(InboxItem::User(text));
        self.maybe_start_chief();
    }

    /// Open or steer one specialist's chat lane. Its work lane, if any, keeps running.
    fn speak_to(&mut self, avatar: &str, text: String, images: Vec<UserImage>) {
        let slot = Slot::new(avatar, LaneKind::Chat);
        if self.lanes.get(&slot).is_some_and(|lane| !lane.ended) {
            if let Some(lane) = self.lanes.get(&slot) {
                let _ = lane.inject.send(steer_with(format!("The user says: {text}"), images));
            }
            return;
        }
        let registry = self.registry.current();
        // A chat lane is the same agent with the same tools, spoken to in a friendlier register.
        let skills = self.skills_note_for(&registry, avatar, LaneKind::Chat);
        let prompt = registry.system_prompt(avatar, LaneKind::Chat, &[&skills]);
        let digest = self.digest.render();
        let task = if digest.is_empty() {
            text
        } else {
            format!("{digest}\n\nThe user says:\n{text}")
        };
        let model = registry.lane_model(avatar, LaneKind::Chat);
        let config = LaneConfig {
            avatar: avatar.to_string(),
            kind: LaneKind::Chat,
            system: prompt,
            task,
            task_images: images,
            model,
            max_steps: self.config.chat_max_steps,
            transcript: self.transcript_for(avatar, LaneKind::Chat),
            objective: String::new(),
        };
        self.start_lane(config, LaneRef {
            avatar: avatar.to_string(),
            kind: LaneKind::Chat,
            assignment_id: None,
            is_chief: false,
            is_clerk: false,
        });
    }

    fn on_control(&mut self, cmd: crate::room::lane::ControlCommand) {
        if let crate::room::lane::ControlCommand::Stop { avatar } = &cmd {
            let avatar = avatar.clone();
            // A stopped lane is not paused any more.
            let _ = self.control.apply(cmd, &std::collections::BTreeSet::new());
            self.stop_avatar(&avatar);
            return;
        }
        let running: std::collections::BTreeSet<String> = self
            .lanes
            .iter()
            .filter(|(slot, lane)| slot.kind == LaneKind::Work && !lane.ended && !lane.is_chief)
            .map(|(slot, _)| slot.avatar.clone())
            .collect();
        match self.control.apply(cmd, &running) {
            ControlAction::Pause(avatar) => self.inject_work(&avatar, LaneInput::Pause),
            ControlAction::Resume(avatar) => self.inject_work(&avatar, LaneInput::Resume),
            ControlAction::Stop(avatar) => self.stop_slot(&Slot::new(&avatar, LaneKind::Work)),
            ControlAction::Inject { avatar, text } => self.inject_work(&avatar, LaneInput::Steer(text)),
            ControlAction::Noop(reason) => self.emit(RoomEvent::Visible { author: "room".into(), text: reason, audience: Audience::User }),
        }
    }

    fn inject_work(&self, avatar: &str, input: LaneInput) {
        if let Some(lane) = self.lanes.get(&Slot::new(avatar, LaneKind::Work)) {
            let _ = lane.inject.send(input);
        }
    }

    /// Specialist work lanes that are running, one key each: the assignment, or the avatar.
    fn working_keys(&self) -> std::collections::BTreeSet<String> {
        self.lanes
            .iter()
            .filter(|(slot, lane)| slot.kind == LaneKind::Work && !lane.ended && !lane.is_chief && slot.avatar != "clerk")
            .map(|(slot, lane)| lane.assignment_id.clone().unwrap_or_else(|| slot.avatar.clone()))
            .collect()
    }

    /// `/stop red` stops that avatar's lanes, chat and work; `/stop all` stops every lane,
    /// the clerk's pass included. A stopped clerk stays quiet until new work starts.
    fn stop_avatar(&mut self, who: &str) {
        let dropped = self.drop_queued(who, "stopped by you before it started");
        if who == "all" || who == "clerk" {
            let working = self.working_keys();
            self.clerk.lock().unwrap_or_else(|e| e.into_inner()).stop(working);
        }
        // A lane stopped earlier whose run still reads as running (or a task that died without
        // saying so) is closed too, so no assignment stays stuck on it.
        for (slot, lane) in self.lanes.iter_mut() {
            let theirs = who == "all" || slot.avatar == who;
            let over = matches!(lane.run, LaneRunState::Completed | LaneRunState::Failed | LaneRunState::Cancelled);
            if theirs && slot.kind == LaneKind::Work && (lane.ended || lane.abort.is_finished()) && !over {
                lane.abort.abort();
                lane.run = LaneRunState::Cancelled;
                lane.unsettled = true;
                lane.ended = true;
            }
        }
        let slots: Vec<Slot> = self
            .lanes
            .iter()
            .filter(|(slot, lane)| !lane.ended && (who == "all" || slot.avatar == who))
            .map(|(slot, _)| slot.clone())
            .collect();
        if slots.is_empty() && dropped > 0 {
            self.emit_status();
            return;
        }
        if slots.is_empty() && who == "clerk" {
            self.emit(RoomEvent::Visible { author: "room".into(), text: "the clerk has no pass running; it stays quiet until new work starts".into(), audience: Audience::User });
            return;
        }
        if slots.is_empty() {
            self.emit(RoomEvent::Visible { author: "room".into(), text: format!("{who} has nothing running to stop"), audience: Audience::User });
            return;
        }
        for slot in slots {
            self.stop_slot(&slot);
        }
        self.emit_status();
    }

    /// Take `who`'s waiting requests (or all) out of the queue and settle their
    /// assignments as cancelled: a request that never started has no lane for the
    /// reconciler to read. Cancel, stop and retire all come here.
    fn drop_queued(&mut self, who: &str, reason: &str) -> usize {
        let gone = self.admission.remove_for(who);
        for q in &gone {
            self.coordinator.cancel_for_checklist(&q.assignment.id, reason);
            self.emit(RoomEvent::Visible { author: q.assignment.avatar.clone(), text: format!("{reason} (it was waiting for a lane)"), audience: Audience::User });
        }
        gone.len()
    }

    /// Esc: the Chief's and the specialists' conversations stop; the work keeps running.
    fn interrupt(&mut self) {
        let slots: Vec<Slot> = self
            .lanes
            .iter()
            .filter(|(slot, lane)| slot.kind == LaneKind::Chat && !lane.ended)
            .map(|(slot, _)| slot.clone())
            .collect();
        for slot in slots {
            self.stop_slot(&slot);
        }
        self.emit_status();
    }

    fn stop_slot(&mut self, slot: &Slot) {
        if !self.halt_slot(slot) {
            return;
        }
        let which = if slot.kind == LaneKind::Chat { "chat" } else { "work" };
        self.emit(RoomEvent::Visible { author: slot.avatar.clone(), text: format!("stopped by you ({which})"), audience: Audience::User });
    }

    /// Stop one lane and settle what the actor holds about it. `false` when there was no such lane.
    fn halt_slot(&mut self, slot: &Slot) -> bool {
        let now = now_ms();
        let Some(lane) = self.lanes.get_mut(slot) else { return false };
        lane.abort.abort();
        let _ = lane.inject.send(LaneInput::Stop);
        crate::room::heavy::cancel_lane(&crate::room::heavy::lane_key(&slot.avatar, slot.kind == LaneKind::Chat));
        let is_chief = lane.is_chief;
        match slot.kind {
            LaneKind::Work => {
                // Aborted before it could say so itself: the reconciler reads this run as over,
                // not as still running, and the assignment settles as uncertain.
                lane.run = LaneRunState::Cancelled;
                lane.unsettled = true;
                lane.ended = true;
                self.digest.stopped(&slot.avatar, now);
                self.timeline.stopped(&slot.avatar, now);
            }
            LaneKind::Chat => {
                self.lanes.remove(slot);
                if is_chief {
                    self.chief_busy = false;
                    self.turn_images.clear();
                }
            }
        }
        true
    }

    // ---- lane events ----

    fn on_lane_event(&mut self, avatar: &str, kind: LaneKind, event: LaneEvent) {
        let now = now_ms();
        // Chat turns must not rewrite the work digest. A finished chat would
        // otherwise look like the assignment ended.
        if kind == LaneKind::Work {
            self.digest.observe_at(avatar, &event, now);
            self.timeline.record(avatar, &event, now);
        }
        if let Some(lane) = self.lanes.get_mut(&Slot::new(avatar, kind)) {
            lane.last_event_ms = now;
            match &event {
                LaneEvent::Step(n) => lane.steps = lane.steps.max(n + 1),
                LaneEvent::ToolStarted { name } => lane.last_tool = Some(name.clone()),
                _ => {}
            }
        }
        let is_chief = self.lanes.get(&Slot::new(avatar, kind)).is_some_and(|lane| lane.is_chief);
        match event {
            LaneEvent::Spent(usage) => {
                let goal = self.coordinator.active_brief().map_or_else(|| "room".to_string(), |(key, _, _)| key);
                let shelf = Arc::clone(&self.shelf);
                let phase = self.lanes.get(&Slot::new(avatar, kind)).map_or_else(|| (if kind == LaneKind::Chat { "chat" } else { "work" }).to_string(), |l| l.phase.clone());
                let task = self.swarm_task_of(avatar, kind);
                let book = self.spend.entry(goal.clone()).or_insert_with(|| crate::room::ledger::load(&shelf, &goal));
                book.add_in(avatar, &phase, usage);
                if let Some(task) = task {
                    book.add_task(&task, usage);
                }
                self.spend_dirty.insert(goal);
                self.watch_budget();
            }
            LaneEvent::Reasoning(text) => self.emit_part(avatar, kind, LanePart::Reasoning { text }),
            LaneEvent::TextDelta(text) => self.emit_part(avatar, kind, LanePart::TextDelta { text }),
            LaneEvent::ReasoningDelta(text) => self.emit_part(avatar, kind, LanePart::ReasoningDelta { text }),
            LaneEvent::ToolCall { id, name, args } => self.emit_part(avatar, kind, LanePart::ToolCall { id, name, args }),
            LaneEvent::ToolResult { id, ok, result } => self.emit_part(avatar, kind, LanePart::ToolResult { id, ok, result }),
            LaneEvent::Chat(text) if is_chief => self.emit(RoomEvent::Chief(text)),
            LaneEvent::Chat(text) => self.emit(RoomEvent::LaneChat { avatar: avatar.into(), text }),
            LaneEvent::Finished { report } => {
                self.lane_ended(avatar, kind, LaneRunState::Completed, Some(report));
            }
            LaneEvent::Failed { error } => {
                self.emit(RoomEvent::Visible { author: avatar.into(), text: format!("lane failed: {error}"), audience: Audience::Team });
                self.lane_ended(avatar, kind, LaneRunState::Failed, None);
            }
            _ => {}
        }
    }

    /// Who a lane's step is for. A work lane is the team working. A specialist's chat lane only runs
    /// because the user spoke to it. The Chief's steps are the user's when the turn began from the
    /// user's message, and the team's when it began from a flag, a result or a wake-up.
    fn audience_of(&self, avatar: &str, kind: LaneKind) -> Audience {
        if kind == LaneKind::Work {
            return Audience::Team;
        }
        let is_chief = self.lanes.get(&Slot::new(avatar, kind)).is_some_and(|lane| lane.is_chief);
        if is_chief && !self.chief_user_turn {
            Audience::Team
        } else {
            Audience::User
        }
    }

    /// Forward one structured part of a lane's turn. The clerk's audit passes
    /// are internal and never shown.
    fn emit_part(&self, avatar: &str, kind: LaneKind, part: LanePart) {
        if avatar == "clerk" {
            return;
        }
        let lane = if kind == LaneKind::Chat { "chat" } else { "work" };
        self.emit(RoomEvent::Part { author: avatar.into(), lane: lane.into(), part, audience: self.audience_of(avatar, kind) });
    }

    fn lane_ended(&mut self, avatar: &str, kind: LaneKind, run: LaneRunState, report: Option<String>) {
        let slot = Slot::new(avatar, kind);
        let is_chief = self.lanes.get(&slot).is_some_and(|lane| lane.is_chief);
        if let Some(lane) = self.lanes.get_mut(&slot) {
            lane.ended = true;
            lane.run = run;
        }
        if avatar == "clerk" {
            self.clerk.lock().unwrap_or_else(|e| e.into_inner()).finish_pass();
        }
        if kind == LaneKind::Work {
            // A lane stopped at its spend limit hands its task back before the slot is reused.
            if self.lanes.get(&slot).is_some_and(|lane| lane.budget_stop) {
                self.requeue_stopped(avatar);
            } else if self.lanes.get(&slot).is_some_and(|lane| lane.removed) {
                self.hand_back_removed(avatar);
            }
            // A work lane that ended frees its slot for the next in line.
            self.admit();
            self.emit_status();
        }
        if kind == LaneKind::Chat {
            self.lanes.remove(&slot);
            let _ = report; // the words already streamed as Chat events
            if is_chief {
                self.chief_busy = false;
                self.turn_images.clear();
                self.maybe_start_chief();
            }
        }
    }

    /// A room entered again picks its assignments up where they were: a specialist that was
    /// mid-assignment when the room closed continues its own conversation instead of being
    /// written off as failed.
    fn resume_work(&mut self) {
        let Some(work) = self.coordinator.active_work() else { return };
        let effects: Vec<Effect> = work
            .assignments
            .iter()
            .filter(|a| a.status.is_pending() && a.status != crate::room::types::AssignmentStatus::Submitted)
            .map(|a| Effect::StartLane { assignment: a.clone(), goal: work.prompt.clone() })
            .collect();
        if effects.is_empty() {
            return;
        }
        self.resuming = true;
        self.apply_effects(effects);
        self.resuming = false;
    }

    // ---- the swarm's git ----

    /// Settle the write-ahead journal after a crash. A policy with no daemon git has nothing to do.
    fn recover_swarm(&mut self) {
        if self.coordinator.room_git().is_none() {
            return;
        }
        let effects = self.coordinator.recover();
        if !effects.is_empty() {
            self.apply_effects(effects);
        }
    }

    /// Run one journaled git op on a blocking task, off the transaction and the actor's thread, and
    /// post the result back as `GitDone`.
    fn run_git(&mut self, op: crate::room::git::GitOp) {
        let Some(room) = self.coordinator.room_now() else {
            let effects = self.coordinator.git_done(&op.op_id, &Err("this room has no repository".to_string()));
            self.apply_effects(effects);
            return;
        };
        let back = self.to_actor.clone();
        tokio::task::spawn_blocking(move || {
            let result = crate::room::git::ops::execute_room(&room, &op);
            let _ = back.send(ActorMsg::GitDone { op_id: op.op_id, result });
        });
    }

    // ---- effects from coordinator tool calls ----

    fn apply_effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::StartLane { assignment, goal } => {
                    // Gate 5: defence in depth. The coordinator refuses a code assignment while a
                    // hard slot is empty; this catches one that arrives anyway (a resumed room).
                    if !self.gate_open(&assignment) {
                        continue;
                    }
                    let slot = Slot::new(&assignment.avatar, LaneKind::Work);
                    if self.lanes.get(&slot).is_some_and(|lane| !lane.ended) {
                        continue; // one work lane per avatar; chat may already be open
                    }
                    if self.admission.contains(&assignment.id) || self.admission.contains_avatar(&assignment.avatar) {
                        continue; // already waiting for a slot
                    }
                    let code = self.coordinator.policy().counts_as_code(assignment.kind);
                    self.admission.push(Queued {
                        assignment,
                        goal,
                        code,
                        resuming: self.resuming,
                        images: self.turn_images.clone(),
                        steers: Vec::new(),
                    });
                }
                Effect::Git(op) => {
                    // Gate 5, defence in depth: a git op that arrives with a hard slot empty is dropped,
                    // its journal row marked failed. The stepper and the plan never emit one then.
                    // The next goal's cleanup is exempt: it runs while the slot is being replaced.
                    let cleanup = op.kind == crate::room::git::GitKind::CleanupGoal;
                    if let Some(text) = self.coordinator.checklist_refusal(None, &[crate::room::types::AssignmentKind::Code]).filter(|_| !cleanup) {
                        self.coordinator.fail_git_op(&op.op_id, &text);
                        self.inbox.push(InboxItem::ClerkFlag { avatar: "chief".to_string(), severity: "warn".to_string(), note: format!("A git operation was dropped. {text}") });
                        continue;
                    }
                    self.run_git(op);
                }
                Effect::Flag { avatar, severity, note } => {
                    // A block flag rides with the turn the blocked task wakes the chief for: one block, one turn.
                    let block = severity == crate::room::ultra::stepper::BLOCK_FLAG;
                    let severity = if block { "warn".to_string() } else { severity };
                    self.inbox.push(InboxItem::ClerkFlag { avatar, severity, note });
                    if !block {
                        self.maybe_start_chief();
                    }
                }
                Effect::StopLane { assignment, avatar } => self.stop_closed(&assignment, &avatar),
                Effect::ChiefNote { work_id, nonce, text } => {
                    // It rides with the next turn something else starts: no `maybe_start_chief`.
                    if self.coordinator.store().remember_nonce(&work_id, &nonce).unwrap_or(true) {
                        self.inbox.push(InboxItem::Note { text });
                    }
                }
                Effect::Steer { avatar, text } => {
                    // A waiting lane has nothing to steer yet: the text goes with its first turn.
                    if !self.admission.steer(&avatar, &text) {
                        self.inject_work(&avatar, LaneInput::Steer(text));
                    }
                }
                Effect::Visible { author, text, nonce, work_id, audience } => {
                    // The store's unique key decides, so a line posts once even
                    // across a restart. `Ok(false)` means it was already posted. A
                    // storage error still posts: losing the line is worse than a
                    // repeat after a crash.
                    let fresh = self.coordinator.store().remember_nonce(&work_id, &nonce).unwrap_or(true);
                    if fresh {
                        self.emit(RoomEvent::Visible { author, text, audience });
                    }
                }
            }
        }
        self.admit();
    }

    /// The coordinator's checklist gate for one assignment. A refusal cancels it
    /// and tells the room; `true` means it may start.
    fn gate_open(&mut self, assignment: &crate::room::work::Assignment) -> bool {
        let Some(text) = self.coordinator.checklist_refusal(None, &[assignment.kind]) else { return true };
        self.coordinator.cancel_for_checklist(&assignment.id, &text);
        self.inbox.push(InboxItem::ClerkFlag {
            avatar: assignment.avatar.clone(),
            severity: "warn".to_string(),
            note: format!("{} was dropped before it started. {text}", assignment.kind.as_str()),
        });
        self.emit(RoomEvent::Visible { author: "chief".to_string(), text, audience: Audience::Team });
        self.emit_checklist();
        false
    }

    // ---- admission ----

    /// Drop waiting requests whose assignment the store no longer holds as pending (cancelled
    /// by a target re-check or clear), so a later admit cannot start a cancelled lane.
    fn purge_unpending(&mut self) {
        let coordinator = Arc::clone(&self.coordinator);
        self.admission.retain(|q| coordinator.assignment_pending(&q.assignment.id));
    }

    /// Running specialist work lanes. Chat lanes are user-paced and the clerk is serial and exempt.
    fn running_counts(&self) -> Running {
        let mut running = Running::default();
        for (slot, lane) in &self.lanes {
            if slot.kind == LaneKind::Work && !lane.ended && !lane.is_chief && slot.avatar != "clerk" {
                running.work += 1;
                running.code += usize::from(lane.code);
            }
        }
        running
    }

    fn avatar_work_live(&self, avatar: &str) -> bool {
        self.lanes.get(&Slot::new(avatar, LaneKind::Work)).is_some_and(|lane| !lane.ended)
    }

    /// The goal's priced spend so far, for the spend limits.
    fn spend_view(&mut self) -> SpendView {
        let Some((goal, _, _)) = self.coordinator.active_brief() else { return SpendView::default() };
        let shelf = Arc::clone(&self.shelf);
        let book = self.spend.entry(goal.clone()).or_insert_with(|| crate::room::ledger::load(&shelf, &goal));
        SpendView {
            total_usd: book.total().cost,
            by_avatar: book.by_avatar.iter().map(|(who, e)| (who.clone(), e.cost)).collect(),
        }
    }

    /// Why this request is not admitted yet, or `None` when it may start now.
    fn wait_for(&self, q: &Queued, running: Running, spend: Option<&SpendView>) -> Option<Wait> {
        let held = self.hold_blocks(&q.assignment);
        let over_budget = spend.is_some_and(|s| self.budget.blocks(s, &q.assignment.avatar, q.code));
        admission::wait_reason(&self.limits, running, q.code, held, over_budget, self.avatar_work_live(&q.assignment.avatar))
    }

    /// Start every waiting lane a free slot allows, review and test before code. The gauge is
    /// republished after every pass, so `group_status` never reads older state than the panel.
    fn admit(&mut self) {
        self.admit_waiting();
        self.publish_admission();
    }

    /// Write the admission limits, what runs and why each waiting request waits to the gauge the
    /// coordinator reads. Copies out under a short lock; never held across anything else.
    fn publish_admission(&self) {
        let running = self.running_counts();
        let spend = (!self.budget.is_empty()).then(|| self.spend_peek());
        let mut waiting = BTreeMap::new();
        for index in 0..self.admission.len() {
            let q = self.admission.get(index);
            if let Some(wait) = self.wait_for(q, running, spend.as_ref()) {
                waiting.insert(q.assignment.id.clone(), wait);
            }
        }
        let view = AdmissionView::new(&self.limits, running, waiting);
        *self.coordinator.admission().lock().unwrap_or_else(|e| e.into_inner()) = view;
    }

    fn admit_waiting(&mut self) {
        if self.new_goal.is_some() {
            return;
        }
        loop {
            if self.admission.is_empty() {
                return;
            }
            let running = self.running_counts();
            let spend = if self.budget.is_empty() { None } else { Some(self.spend_view()) };
            let pick = self.admission.order().into_iter().find(|i| self.wait_for(self.admission.get(*i), running, spend.as_ref()).is_none());
            let Some(index) = pick else { return };
            let q = self.admission.take(index);
            // Rule 5: the target slot is read again, because the request may have waited.
            if !self.gate_open(&q.assignment) {
                continue;
            }
            self.begin_lane(q);
        }
    }

    /// Start the lane for an admitted request.
    fn begin_lane(&mut self, q: Queued) {
        // Second guard: a request the store cancelled while it waited never starts a lane.
        if !self.coordinator.assignment_pending(&q.assignment.id) {
            return;
        }
        let Queued { assignment, goal, code, resuming, images, steers } = q;
        let registry = self.registry.current();
        let skills = self.skills_note_for(&registry, &assignment.avatar, LaneKind::Work);
        let prompt = registry.system_prompt(&assignment.avatar, LaneKind::Work, &[&skills]);
        let mut task = format!("Goal: {goal}\n\nYour assignment:\n{}", assignment.prompt);
        for steer in steers {
            task.push_str(&format!("\n\nSteer from the room while you waited: {steer}"));
        }
        if resuming {
            task = format!(
                "The room was closed and has been entered again. Your conversation above is intact. Carry on with this assignment from where you stopped: check the shelf for what is already published, and do not repeat finished work.\n\n{task}"
            );
        }
        let model = registry.lane_model(&assignment.avatar, LaneKind::Work);
        let config = LaneConfig {
            avatar: assignment.avatar.clone(),
            kind: LaneKind::Work,
            system: prompt,
            task,
            task_images: images,
            model,
            max_steps: self.config.work_max_steps,
            transcript: self.transcript_for(&assignment.avatar, LaneKind::Work),
            objective: goal.clone(),
        };
        self.timeline.open(&assignment.avatar, assignment.kind.as_str(), now_ms());
        // Rule 1: the lane exists from here, so the assignment is recorded as started only now.
        self.assignment_lane.insert(assignment.id.clone(), assignment.avatar.clone());
        let (avatar, phase) = (assignment.avatar.clone(), assignment.kind.as_str().to_string());
        self.start_lane(config, LaneRef {
            avatar: assignment.avatar.clone(),
            kind: LaneKind::Work,
            assignment_id: Some(assignment.id),
            is_chief: false,
            is_clerk: false,
        });
        if let Some(lane) = self.lanes.get_mut(&Slot::new(avatar, LaneKind::Work)) {
            lane.code = code;
            lane.phase = phase;
        }
    }

    // ---- the Chief's chat turn ----

    /// What a lane's system prompt says about skills, when its role has the skill tools; else empty.
    fn skills_note_for(&self, registry: &Registry, avatar: &str, kind: LaneKind) -> String {
        let has_tools = registry.role_of(avatar).is_some_and(|r| r.tools.iter().any(|t| t.handler == "skill_find"));
        if has_tools {
            self.builtins.skills_note(avatar, kind)
        } else {
            String::new()
        }
    }

    fn maybe_start_chief(&mut self) {
        if self.new_goal.is_some() || self.chief_busy || !self.inbox.has_pending() {
            return;
        }
        let registry = self.registry.current();
        let items = self.inbox.drain();
        self.chief_user_turn = items.iter().any(|item| matches!(item, InboxItem::User(_)));
        let mut task = self.build_chief_turn(items);
        let transcript = self.transcript_for("chief", LaneKind::Chat);
        // The team list rides in the user turn, not the system prompt: the system prompt is the
        // cache prefix of the whole chief conversation, and the chief itself proposes team edits.
        // It goes in on the first turn, on a change (keyed by a hash of the rendered list, so a
        // saved lane, a changed focus and a reload all count), and again when the transcript is
        // empty (a /clear or a wipe) so the chief never lacks it.
        let roster = registry.roster_block();
        if !roster.is_empty() {
            let sig = crate::room::registry::user_layer::revision_of(roster.as_bytes());
            let changed = self.roster_sig.as_deref().is_some_and(|old| old != sig);
            if changed || self.roster_sig.is_none() || transcript.is_empty() {
                let label = if changed { "Team list, updated" } else { "Team list" };
                task = format!("[{label}]\n{roster}\n{task}");
                self.roster_sig = Some(sig);
            }
        }
        let skills = self.skills_note_for(&registry, "chief", LaneKind::Chat);
        // The add-on follows the goal's state, so it swaps at the first chief turn after the state changes.
        let addon = self.coordinator.chief_addon();
        let prompt = registry.system_prompt("chief", LaneKind::Chat, &[&addon, &skills]);
        let model = registry.lane_model("chief", LaneKind::Chat);
        let config = LaneConfig { avatar: "chief".into(), kind: LaneKind::Chat, system: prompt, task, task_images: std::mem::take(&mut self.chief_images), model, max_steps: self.config.chat_max_steps, transcript, objective: self.coordinator.active_brief().map(|(_, goal, _)| goal).unwrap_or_default() };
        self.chief_busy = true;
        self.start_lane(config, LaneRef { avatar: "chief".into(), kind: LaneKind::Chat, assignment_id: None, is_chief: true, is_clerk: false });
    }

    fn build_chief_turn(&self, items: Vec<InboxItem>) -> String {
        let brief = self.coordinator.active_brief();
        let registry = self.registry.current();
        let render = |template: &str| -> String {
            match &brief {
                Some((key, goal, open)) => registry
                    .render(template, &[("goal_key", key), ("goal", goal), ("open_goals", &open.join("; "))])
                    .unwrap_or_else(|_| format!("Continue goal {key}.")),
                None => "A batch needs your attention. Use group_status.".to_string(),
            }
        };
        let mut parts = Vec::new();
        for item in items {
            parts.push(match item {
                InboxItem::User(text) => text,
                InboxItem::ClerkFlag { avatar, severity, note } => {
                    format!("Clerk flag [{severity}] on {avatar}: {note}")
                }
                InboxItem::LaneResult { avatar, summary } => format!("{avatar} reported: {summary}"),
                InboxItem::Wake { .. } => render("wake"),
                InboxItem::CheckIn { .. } => render("checkin"),
                InboxItem::Note { text } => format!("Note: {text}"),
            });
        }
        parts.join("\n\n")
    }

    // ---- the periodic tick ----

    fn on_tick(&mut self) {
        self.sweep_goal_overlay();
        if self.new_goal.is_some() {
            // The old goal is being cleaned up: nothing else moves until the new one is set.
            self.advance_new_goal();
            self.emit_status();
            return;
        }
        self.start_proof_checks();
        self.keep_books();
        self.retire_removed();
        self.reconcile();
        self.admit();
        self.watch_budget();
        self.run_clerk();
        self.note_heavy_kills();
        self.maybe_start_chief();
        self.emit_status();
    }

    /// Tell the chief, on its next turn, about a command the build watchdog killed. It does not wake the chief.
    fn note_heavy_kills(&mut self) {
        for text in crate::room::heavy::take_kill_notes() {
            self.inbox.push(InboxItem::Note { text });
        }
    }

    /// Start the proof check for every claim that is queued and has none yet. It runs off the actor's
    /// thread; the review of that claim waits for it, and the others do not.
    fn start_proof_checks(&mut self) {
        if !self.coordinator.policy().oracle() || self.config.oracle_roots.is_empty() {
            return;
        }
        for (claim_key, revision) in self.coordinator.queued_claims() {
            if self.oracle_inflight.contains(&(claim_key.clone(), revision)) {
                continue;
            }
            // A finished result stays; a pending one with no task behind it (the room was restarted) is run again.
            if crate::room::oracle::stored(&self.shelf, &claim_key, revision).is_some_and(|s| !s.pending) {
                continue;
            }
            let Ok(Some(row)) = self.shelf.peek(&claim_key) else { continue };
            if row.revision.max(0) as u64 != revision {
                continue;
            }
            let claim: serde_json::Value = serde_json::from_str(row.content.as_deref().unwrap_or("")).unwrap_or_default();
            crate::room::oracle::mark_pending(&self.shelf, &claim_key, revision);
            self.oracle_inflight.insert((claim_key.clone(), revision));
            let roots = self.config.oracle_roots.clone();
            let back = self.to_actor.clone();
            tokio::task::spawn_blocking(move || {
                let report = crate::room::oracle::check(&claim, &roots);
                let _ = back.send(ActorMsg::Oracle { claim_key, revision, report });
            });
        }
    }

    /// Save the goal's spend when it changed, and write the run snapshot once when a goal first shows.
    fn keep_books(&mut self) {
        for goal in std::mem::take(&mut self.spend_dirty) {
            if let Some(book) = self.spend.get(&goal) {
                crate::room::ledger::save(&self.shelf, &goal, book);
            }
        }
        if let Some((goal, _, _)) = self.coordinator.active_brief() {
            let registry = self.registry.current();
            crate::room::ledger::snapshot(
                &self.shelf,
                &goal,
                &registry,
                now_ms(),
                !self.config.oracle_roots.is_empty(),
                self.config.chat_max_steps,
                self.config.work_max_steps,
            );
        }
    }

    fn reconcile(&mut self) {
        let now = now_ms();
        let coordinator = Arc::clone(&self.coordinator);
        let observations: BTreeMap<String, Observation> = self
            .assignment_lane
            .iter()
            .map(|(id, avatar)| {
                let obs = self
                    .lanes
                    .get(&Slot::new(avatar, LaneKind::Work))
                    .map_or(Observation::default(), |lane| Observation {
                        run: Some(lane.run),
                        unsettled: lane.unsettled,
                        queued: false,
                    });
                (id.clone(), obs)
            })
            .collect();
        // Busy is the avatars with a started lane plus the ones waiting for a slot, so a queued
        // avatar is never handed a second assignment.
        let blocked = self.budget_blocked();
        let busy: HashSet<String> = self
            .lanes
            .iter()
            .filter(|(slot, lane)| slot.kind == LaneKind::Work && !lane.ended)
            .map(|(slot, _)| slot.avatar.clone())
            .chain(self.admission.avatars().map(str::to_string))
            .chain(blocked)
            .collect();
        let queued: HashSet<String> = self.admission.ids().map(str::to_string).collect();

        let outcome = coordinator.reconcile(
            &mut self.reconciler,
            |id| {
                observations
                    .get(id)
                    .copied()
                    .unwrap_or(Observation { queued: queued.contains(id), ..Observation::default() })
            },
            |avatar| !busy.contains(avatar),
            now,
        );
        let Ok(outcome) = outcome else { return };

        for work_id in outcome.wakes {
            self.inbox.push(InboxItem::Wake { work_id });
        }
        for work_id in outcome.checkins {
            self.inbox.push(InboxItem::CheckIn { work_id });
        }
        // An assignment the reconciler settled frees its avatar's lane slot.
        for (id, status) in &outcome.status_changes {
            if !status.is_pending() {
                if let Some(avatar) = self.assignment_lane.remove(id) {
                    self.lanes.remove(&Slot::new(avatar, LaneKind::Work));
                }
            }
        }
        self.apply_effects(outcome.effects);
    }

    /// Start an audit pass when one is due. It needs a specialist work lane running, so a room
    /// where nothing is working spends no tokens, and it respects `/stop clerk`.
    fn run_clerk(&mut self) {
        let Some(work) = self.coordinator.active_work() else { return };
        let working = self.working_keys();
        if !self.clerk.lock().unwrap_or_else(|e| e.into_inner()).may_run(&working) {
            return;
        }
        if self.lanes.get(&Slot::new("clerk", LaneKind::Work)).is_some_and(|lane| !lane.ended) {
            return;
        }
        let paused: std::collections::BTreeSet<String> = self.control.paused().cloned().collect();
        let input = AuditInput {
            shelf: &self.shelf,
            digest: &self.digest,
            assignments: &work.assignments,
            paused: &paused,
            now_ms: now_ms(),
            config: self.config.audit,
        };
        let registry = self.registry.current();
        let pass = {
            let mut clerk = self.clerk.lock().unwrap_or_else(|e| e.into_inner());
            clerk.tick(&input)
        };
        let Ok(ClerkTick::Run(pass)) = pass else { return };
        let brief = Clerk::brief(&registry, &pass, &self.digest.render()).unwrap_or_default();
        let model = registry.lane_model("clerk", LaneKind::Work);
        let config = LaneConfig {
            avatar: "clerk".into(),
            kind: LaneKind::Work,
            system: registry.system_prompt("clerk", LaneKind::Work, &[]),
            task: brief,
            task_images: Vec::new(),
            model,
            max_steps: self.config.work_max_steps,
            // Each audit pass is independent; the clerk keeps no history.
            transcript: crate::room::lane::Transcript::memory(),
            objective: String::new(),
        };
        self.timeline.open("clerk", "clerk", now_ms());
        self.start_lane(config, LaneRef { avatar: "clerk".into(), kind: LaneKind::Work, assignment_id: None, is_chief: false, is_clerk: true });
    }

    fn emit_status(&self) {
        self.publish_admission();
        let items = self.shelf.list_items(&[], true, 40).unwrap_or_default();
        let counts = self.coordinator.policy().gate_counts(&self.shelf.list_items(&[], true, 400).unwrap_or_default());
        let shelf = items.iter().map(|item| item.key.as_str()).collect::<Vec<_>>().join("\n");
        let trajectory = crate::room::trajectory::project(&self.shelf, None)
            .ok()
            .map(|views| {
                views.iter().map(crate::room::trajectory::render::outline).collect::<Vec<_>>().join("\n")
            })
            .unwrap_or_default();
        self.emit(RoomEvent::Status(StatusSnapshot {
            digest: self.digest.render(),
            timeline: self.timeline.render(120),
            counts,
            paused: self.control.paused().cloned().collect(),
            shelf,
            trajectory,
            lanes: self.lane_rows(),
            events: self
                .timeline
                .events(60)
                .into_iter()
                .map(|(at_ms, avatar, marker, label)| EventInfo { at_ms, avatar, marker: marker.to_string(), label })
                .collect(),
            now_ms: now_ms(),
            spend: {
                let mut spend = self.spend_info();
                (spend.soft, spend.hard, spend.banner) = self.spend_limits();
                spend
            },
            swarm: self.swarm_with_spend(),
            limits: Some(AdmissionGauge::of(&self.limits, self.running_counts())),
        }));
    }

    /// The active goal's spend, in total and per phase, with or without a limit.
    fn spend_info(&self) -> SpendInfo {
        let Some((goal, _, _)) = self.coordinator.active_brief() else { return SpendInfo::default() };
        let loaded;
        let book = match self.spend.get(&goal) {
            Some(book) => book,
            None => {
                loaded = crate::room::ledger::load(&self.shelf, &goal);
                &loaded
            }
        };
        let of = |e: &crate::room::ledger::Entry| PhaseSpend { usd: e.cost, tokens: e.tokens(), unpriced_calls: e.unpriced_calls };
        SpendInfo { total: of(&book.total()), by_phase: book.by_phase.iter().map(|(k, e)| (k.clone(), of(e))).collect(), ..Default::default() }
    }

    /// One row per running lane, and one idle row for an avatar with none, so
    /// the table is the whole roster.
    fn lane_rows(&self) -> Vec<LaneInfo> {
        let registry = self.registry.current();
        let paused: std::collections::BTreeSet<String> = self.control.paused().cloned().collect();
        let work = self.coordinator.active_work();
        let task_of = |avatar: &str| -> String {
            let id = self.assignment_lane.iter().find(|(_, a)| a.as_str() == avatar).map(|(id, _)| id.clone());
            work.as_ref()
                .and_then(|w| w.assignments.iter().find(|a| Some(&a.id) == id.as_ref()))
                .map(|a| format!("{}: {}", a.kind.as_str(), a.prompt.lines().next().unwrap_or("").chars().take(80).collect::<String>()))
                .unwrap_or_default()
        };
        let mut rows = Vec::new();
        let book = self.coordinator.active_brief().map(|(goal, _, _)| match self.spend.get(&goal) {
            Some(book) => book.clone(),
            None => crate::room::ledger::load(&self.shelf, &goal),
        });
        let running = self.running_counts();
        let spend = (!self.budget.is_empty()).then(|| self.spend_peek());
        for avatar in registry.all_avatars() {
            let own = book.as_ref().and_then(|b| b.by_avatar.get(&avatar.id)).copied().unwrap_or_default();
            let limit = if self.budget.lane_hard.get(&avatar.id).is_some_and(|h| own.cost >= *h) && avatar.id != "chief" {
                "hard"
            } else if self.budget.lane_soft.get(&avatar.id).is_some_and(|s| own.cost >= *s) {
                "soft"
            } else {
                ""
            };
            let display = registry.display_of(&avatar.id).to_string();
            let alias = registry.alias_of(&avatar.id);
            let mut any = false;
            for kind in [LaneKind::Chat, LaneKind::Work] {
                let Some(lane) = self.lanes.get(&Slot::new(&avatar.id, kind)) else { continue };
                any = true;
                let digest = (kind == LaneKind::Work).then(|| self.digest.status(&avatar.id)).flatten();
                let held = kind == LaneKind::Work && lane.held && !lane.ended;
                let phase = if held {
                    "held".to_string()
                } else if paused.contains(&avatar.id) && kind == LaneKind::Work {
                    "paused".to_string()
                } else if lane.ended {
                    digest.map_or("done", |s| s.phase.label()).to_string()
                } else {
                    digest.map_or("running", |s| s.phase.label()).to_string()
                };
                rows.push(LaneInfo {
                    avatar: avatar.id.clone(),
                    display: display.clone(),
                    alias: alias.clone(),
                    role: avatar.role.clone(),
                    lane: if kind == LaneKind::Chat { "chat" } else { "work" }.into(),
                    phase,
                    task: if kind == LaneKind::Work { task_of(&avatar.id) } else if lane.is_chief { "answering you".into() } else { "talking with you".into() },
                    started_ms: lane.started_ms,
                    last_event_ms: lane.last_event_ms,
                    steps: lane.steps,
                    last_tool: lane.last_tool.clone().unwrap_or_default(),
                    error: digest.and_then(|s| s.error.clone()).unwrap_or_default(),
                    spend_usd: own.cost,
                    spend_tokens: own.tokens(),
                    spend_unknown: own.unknown(),
                    spend_limit: limit.to_string(),
                    held,
                    ..Default::default()
                });
            }
            let waiting_lane = self.lanes.get(&Slot::new(&avatar.id, LaneKind::Work)).is_none_or(|l| l.ended);
            if let (true, Some(q)) = (waiting_lane, self.admission.for_avatar(&avatar.id)) {
                any = true;
                rows.push(LaneInfo {
                    avatar: avatar.id.clone(),
                    display: display.clone(),
                    alias: alias.clone(),
                    role: avatar.role.clone(),
                    lane: "work".into(),
                    phase: "waiting".into(),
                    task: format!("{}: {}", q.assignment.kind.as_str(), q.assignment.prompt.lines().next().unwrap_or("").chars().take(80).collect::<String>()),
                    waiting: self.wait_for(q, running, spend.as_ref()).map(|w| w.text()).unwrap_or_default(),
                    held: self.hold_blocks(&q.assignment),
                    spend_usd: own.cost,
                    spend_tokens: own.tokens(),
                    spend_unknown: own.unknown(),
                    spend_limit: limit.to_string(),
                    ..Default::default()
                });
            }
            if !any {
                rows.push(LaneInfo {
                    avatar: avatar.id.clone(),
                    display,
                    alias,
                    role: avatar.role.clone(),
                    phase: "idle".into(),
                    spend_usd: own.cost,
                    spend_tokens: own.tokens(),
                    spend_unknown: own.unknown(),
                    spend_limit: limit.to_string(),
                    ..Default::default()
                });
            }
        }
        rows
    }

    // ---- spawning a lane ----

    fn transcript_for(&self, avatar: &str, kind: LaneKind) -> crate::room::lane::Transcript {
        use crate::room::lane::{lane_dir, Transcript};
        match &self.lanes_dir {
            Some(root) => Transcript::open_dir(lane_dir(root, avatar, kind)),
            None => Transcript::memory(),
        }
    }

    fn start_lane(&mut self, config: LaneConfig, lane: LaneRef) {
        let avatar = lane.avatar.clone();
        let (kind, is_chief, assignment_id) = (lane.kind, lane.is_chief, lane.assignment_id.clone());
        let slot = Slot::new(&avatar, kind);
        let is_clerk = lane.is_clerk;
        let registry = self.registry.current();
        let router = Arc::new(RoomToolRouter::new(
            lane,
            Arc::clone(&self.coordinator),
            Arc::clone(&self.shelf),
            Arc::clone(&self.clerk),
            registry,
            Arc::clone(&self.builtins),
            self.to_actor.clone(),
        ).with_proposer(self.config.proposer.clone()));
        let (inject_tx, inject_rx) = unbounded_channel();
        let (ev_tx, mut ev_rx) = unbounded_channel();
        let task = tokio::spawn(run_lane(config, Arc::clone(&self.model), router, inject_rx, ev_tx));

        // Forward the lane's events into the actor's one channel, tagged by avatar.
        let to_actor = self.to_actor.clone();
        let forward_avatar = avatar.clone();
        let forward_kind = kind;
        tokio::spawn(async move {
            while let Some(event) = ev_rx.recv().await {
                if to_actor
                    .send(ActorMsg::LaneEvent {
                        avatar: forward_avatar.clone(),
                        kind: forward_kind,
                        event,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let _ = is_clerk;
        self.lanes.insert(
            slot,
            LaneHandle {
                kind,
                assignment_id,
                is_chief,
                inject: inject_tx,
                abort: task.abort_handle(),
                run: LaneRunState::Running,
                unsettled: false,
                ended: false,
                started_ms: now_ms(),
                last_event_ms: now_ms(),
                steps: 0,
                last_tool: None,
                code: false,
                phase: if is_clerk { "clerk" } else if kind == LaneKind::Chat { "chat" } else { "work" }.to_string(),
                budget_stop: false,
                removed: false,
                held: false,
            },
        );
    }
}
