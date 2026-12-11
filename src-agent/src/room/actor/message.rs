//! What flows into and out of the [`RoomActor`](super::RoomActor).
//!
//! The actor is a single-threaded state machine behind one command channel.
//! Everything — the user, the control channel, the tick, the lanes, and the
//! tools the lanes call — arrives as an [`ActorMsg`]. The actor's visible
//! output (the room's chat and status) leaves as a [`RoomEvent`].

use crate::room::lane::{ControlCommand, InboxItem, LaneEvent};
use crate::room::work::{Audience, Effect};

/// One thing for the actor to handle.
#[derive(Debug, Clone, PartialEq)]
pub enum ActorMsg {
    /// A message the user typed. `@avatar` addresses that member; anything else
    /// goes to the Chief. The clerk is not addressable.
    User(String),
    /// A message with images the user shared (pasted or named in the composer).
    UserWith { text: String, images: Vec<crate::room::lane::UserImage> },
    /// Esc: stop whatever the Chief and the specialists' chat lanes are doing. Work lanes keep going.
    Interrupt,
    /// A control command (pause / resume / stop / redirect a lane).
    Control(ControlCommand),
    /// The periodic tick that drives the reconciler and the clerk.
    Tick,
    /// An event from a running lane, tagged with the avatar and which of its
    /// two lanes produced it. Chat and work for the same avatar run together.
    LaneEvent {
        avatar: String,
        kind: crate::room::lane::LaneKind,
        event: LaneEvent,
    },
    /// Coordinator effects from a chief tool call, for the actor to apply.
    Effects(Vec<Effect>),
    /// A clerk flag headed for the Chief's inbox.
    Flag(InboxItem),
    /// A lane called `message_user`.
    MessageUser { from: String, text: String },
    /// A client attached and wants the current picture now, not at the next
    /// tick. Emits one status and does nothing else.
    Resync,
    /// A client opened a browse screen: send the shelf, goals and reports.
    Browse,
    /// A client opened one shelf item.
    Open { key: String },
    /// A client opened the team notes panel.
    Notes,
    /// A client deleted one team note.
    DeleteNote { key: String },
    /// Change how many work lanes may run at once. Running lanes are not
    /// stopped; only new starts are held.
    SetAdmission(crate::room::actor::AdmissionLimits),
    /// Change the spend limits (empty means none).
    SetBudget(crate::room::actor::BudgetLimits),
    /// `budget.toml` changed on disk (or was read at start): take it into force.
    ApplyBudget(crate::room::actor::BudgetApply),
    /// A client opened `/budget`: send the panel's data.
    GetBudget,
    /// `/budget +usd`: ask to raise this goal's all-of limits. Applied only by [`ActorMsg::DecideGoal`].
    GoalBudget { delta: f64 },
    /// A proposal of the store opened: only one is open at a time, so a goal's raise closes.
    DropGoalAsk,
    /// The user's answer to a [`RoomEvent::GoalAsk`].
    DecideGoal { id: String, yes: bool, base_revision: String },
    /// A proof check finished in the background.
    Oracle { claim_key: String, revision: u64, report: crate::room::oracle::Report },
    /// The user's answer to the target card (a user frame, never a model tool).
    SetTarget { target: crate::room::policy::target::Target, confirm_default_branch: bool },
    /// The user emptied the target, or declined to set one.
    ClearTarget,
    /// The user's yes to the land prompt (ultracode). `confirm_default_branch` is the separate yes for the default branch.
    Land { confirm_default_branch: bool },
    /// `/land`: build the land prompt (summary and a single-use token). Answered by [`RoomEvent::LandSummary`] or a notice.
    LandPreview,
    /// `/tasks`: what `/land` would do, from the same check the real land runs. Answered by [`RoomEvent::LandDryRun`].
    LandDryRun,
    /// The chief's `propose_land` passed its checks.
    ProposeLand { summary: String },
    /// The user said no to the chief's land offer.
    LandOfferNo { token: String },
    /// The user holds (`on`) or resumes (`!on`) one task. User frames only: no model tool maps to these.
    HoldTask { task: String, on: bool },
    /// The user holds or resumes everything.
    HoldGoal { on: bool },
    /// The user drops one task, with their reason.
    DropTask { task: String, reason: String },
    /// The user drops every task that is not integrated.
    DropGoal { reason: String },
    /// The user sends a blocked or conflicting task back to the queue, with a note for the next coder.
    RetryTask { task: String, note: String },
    /// A task's frozen diff, on demand.
    TaskDiff { task: String, round: Option<usize> },
    /// Why a task is where it is, on demand.
    TaskWhy { task: String },
    /// The user's yes to the prompt that carried `token`. The prompt's default-branch warning is part of that yes.
    LandConfirm { token: String },
    /// Open the target card: the user typed `/target`, or the Chief called
    /// `ask_target_branch` (`by_chief`, with its reason).
    AskTarget { reason: String, by_chief: bool },
    /// The goal overlay's edits (`/target` or a change of scope or branch): answer with a fresh preview.
    GoalDraft { branch: String, scope: Vec<String> },
    /// The chief's `propose_goal` passed its checks: open the overlay, prefilled.
    ProposeGoal { draft: crate::room::ultra::goal::GoalDraft },
    /// The user's yes to the goal overlay that carried `token`.
    SetGoal { token: String, confirm_default_branch: bool },
    /// The user said no to it.
    GoalDecline { token: String },
    /// The chief's `clear_goal`: empty the slot when no work is in flight.
    ClearGoalByChief { reason: String },
    /// The chief's `propose_git_init` passed its checks.
    ProposeGitInit { dir: String, reason: String },
    /// The user's answer to a git-init overlay.
    GitInit { token: String, yes: bool },
    /// Send the checklist now.
    GetChecklist,
    /// Always answered with a `Checklist` event, empty when the preset has no checklist.
    GetChecklistAlways,
    /// A proposal of the chief's passed its checks and is first in line: show the user the card.
    /// `replaced` are the proposals it closed.
    Proposal { note: crate::room::ultra::proposer::ProposalNote, replaced: Vec<String> },
    /// Tell the chief what the user decided about a proposal it made.
    TellChief(String),
    /// A daemon git op finished off the actor's thread: settle its journal row and move its task on.
    GitDone { op_id: String, result: Result<serde_json::Value, String> },
    /// Stop the room.
    Shutdown,
}

/// What the room shows the user, drained by the UI or a headless driver.
#[derive(Debug, Clone, PartialEq)]
pub enum RoomEvent {
    /// The Chief spoke to the user.
    Chief(String),
    /// A lane's visible narration (chat lanes only).
    LaneChat { avatar: String, text: String },
    /// A dispatch, result or finish line that every view should show.
    Visible { author: String, text: String, audience: Audience },
    /// A piece of a lane's turn: thinking, a tool call, a tool result. The text
    /// itself still arrives as `Chief` or `LaneChat`.
    Part { author: String, lane: String, part: LanePart, audience: Audience },
    /// A fresh status snapshot (digest, swim lanes, gate counts).
    Status(StatusSnapshot),
    /// The shelf, goals and reports, for the browse screens.
    Browse(crate::room::browse::Browse),
    /// One shelf item in full.
    Item(crate::room::browse::Item),
    /// Every team note.
    Notes(Vec<crate::room::shelf::Note>),
    /// A one-line answer for the client that asked.
    Notice(String),
    /// The checklist slots, sent on attach and on every change. Rooms with no
    /// checklist never send it.
    Checklist(Vec<crate::room::policy::target::SlotView>),
    /// Open the target-branch card.
    TargetAsk(crate::room::policy::target::Ask),
    /// Open or refresh the goal overlay.
    GoalProposal(Box<crate::room::ultra::goal::GoalPreview>),
    /// The goal overlay is over: `set`, `declined`, `expired` or `refused`.
    GoalProposalClosed { token: String, outcome: String },
    /// Open the git-init overlay.
    GitInitProposal { token: String, dir: String, path: String, reason: String },
    /// The land prompt: what lands where, and the token its yes must echo.
    LandSummary { summary: crate::room::ultra::land::Summary, token: String },
    /// What `/land` would do. `token` is set when it would land.
    LandDryRun(crate::room::ultra::land::DryRun),
    /// The chief's land offer (open or resent).
    LandOffer { summary: String, token: String },
    /// The land offer is over (answered, replaced by nothing, or no longer true).
    LandOfferClosed { token: String },
    /// What a hold, drop or retry did, or why it was refused.
    TaskAction(crate::room::ultra::user::TaskActionResult),
    TaskDiff(crate::room::ultra::user::TaskDiffView),
    TaskWhy(crate::room::ultra::user::TaskWhyView),
    /// The `/budget` panel's data (sent on request and after a change).
    Budget(crate::room::actor::BudgetView),
    /// `/budget +usd` waiting for its yes or no (No is the default).
    GoalAsk { id: String, title: String, body: String, base_revision: String },
    /// The raise is over: `saved`, `discarded`, `expired`, `stale` or `failed`.
    GoalClosed { id: String, outcome: String },
    /// A save waiting for the user's yes or no, proposed by the chief.
    Proposal(crate::room::ultra::proposer::ProposalNote),
    /// A proposal is over (`replaced` when a newer one took its place).
    ProposalClosed { id: String, outcome: String },
    /// The room is closing.
    Closed,
}

/// One structured piece of a lane's turn, in the order the lane produced it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LanePart {
    Reasoning { text: String },
    /// Text arriving live; the whole reply follows as `Chief` or `LaneChat`.
    TextDelta { text: String },
    /// Thinking arriving live; the whole of it follows as `Reasoning`.
    ReasoningDelta { text: String },
    ToolCall { id: String, name: String, args: String },
    ToolResult { id: String, ok: bool, result: String },
}

/// One lane in the status table: who, what they are doing, and how it is going.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LaneInfo {
    pub avatar: String,
    pub display: String,
    /// A short tag, such as `LR` for Lab Red.
    #[serde(default)]
    pub alias: String,
    pub role: String,
    /// `chat` or `work`; empty for an avatar with no lane running.
    pub lane: String,
    /// `running`, `idle`, `paused`, `submitted`, `done` or `failed`.
    pub phase: String,
    pub task: String,
    pub started_ms: u64,
    pub last_event_ms: u64,
    pub steps: usize,
    pub last_tool: String,
    pub error: String,
    /// Why a queued lane has not started: `live lanes 5/5`, `coding lanes 3/3`
    /// or `budget`. Empty when the lane runs or has nothing queued.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub waiting: String,
    /// What this avatar's lanes cost so far in the active goal.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub spend_usd: f64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub spend_tokens: u64,
    /// Some calls had no price, so `spend_usd` undercounts ("spend unknown").
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spend_unknown: bool,
    /// `soft` or `hard` when this lane's own spend limit is reached; empty otherwise.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub spend_limit: String,
    /// The user holds this lane's task (or the goal): it stops at its turn boundary and starts nothing new.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// Spend of one phase (the kind of work), or of the whole goal.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PhaseSpend {
    pub usd: f64,
    pub tokens: u64,
    /// Calls with tokens but no price.
    pub unpriced_calls: u64,
}

/// What the active goal has cost, with or without a limit.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SpendInfo {
    pub total: PhaseSpend,
    pub by_phase: std::collections::BTreeMap<String, PhaseSpend>,
    /// The all-of-/ultra limits in force for this goal (the file's, plus this goal's raise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soft: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hard: Option<f64>,
    /// The line the status bar shows while a limit is reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<crate::room::actor::Banner>,
}

impl SpendInfo {
    /// Nothing to show: no spend yet and no limit.
    pub fn is_idle(&self) -> bool {
        self.total == PhaseSpend::default() && self.by_phase.is_empty() && self.soft.is_none() && self.hard.is_none() && self.banner.is_none()
    }
}

/// One thing that happened, for the timeline.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EventInfo {
    pub at_ms: u64,
    pub avatar: String,
    pub marker: String,
    pub label: String,
}

impl LanePart {
    /// A live piece that a late client does not need replayed.
    pub fn is_delta(&self) -> bool {
        matches!(self, LanePart::TextDelta { .. } | LanePart::ReasoningDelta { .. })
    }
}

/// A point-in-time picture of the room for the status panes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatusSnapshot {
    /// The work-digest text (per-lane current state).
    pub digest: String,
    /// The swim-lane text (per-lane activity history).
    pub timeline: String,
    /// Open / verified / returned / reports.
    pub counts: crate::room::trajectory::gate::Counts,
    /// Avatars whose lane is currently paused.
    pub paused: Vec<String>,
    /// Shelf keys, one per line.
    pub shelf: String,
    /// Trajectory outline.
    pub trajectory: String,
    /// Every avatar's lanes as rows, for the status table.
    pub lanes: Vec<LaneInfo>,
    /// Recent milestones, newest first.
    pub events: Vec<EventInfo>,
    /// The room's clock when this was taken, so a client can show elapsed times.
    pub now_ms: u64,
    /// The active goal's spend, in total and per phase.
    pub spend: SpendInfo,
    /// The swarm (ultracode): phase, a window of tasks, the merge queue. `None` in the other presets.
    pub swarm: Option<Box<crate::room::ultra::swarm::SwarmStatus>>,
    /// The admission limits and what runs against them.
    pub limits: Option<crate::room::actor::admission::AdmissionGauge>,
}
