//! Frames for the room daemon socket.
//!
//! The length prefix is the coding daemon's. The JSON is not: room messages are
//! not variants of [`crate::ipc::proto::ClientRequest`]. A hub that asks for
//! [`ClientRequest::Status`] still gets a [`DaemonEvent::Status`] back, so a
//! room session shows up in the session list.

use serde::{Deserialize, Serialize};

use crate::room::actor::{EventInfo, LaneInfo, LanePart, RoomEvent, StatusSnapshot};
use crate::room::lane::ControlCommand;

/// What an attach client sends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomClient {
    /// The client's first frame. The daemon answers with [`RoomServer::Hello`],
    /// replays recent history, then sends a fresh status.
    Hello,
    User { text: String },
    /// Text the user pasted into the composer. The daemon decides what it becomes.
    Paste { text: String },
    /// Ctrl+V: take an image from the clipboard.
    PasteImage,
    /// Esc: stop what the Chief and the specialists are saying. Their work keeps running.
    Interrupt,
    /// Open a browse screen: the shelf, the goals and the reports.
    Browse,
    /// Open one shelf item in full.
    Open { key: String },
    /// Open the team notes panel (casual and ultracode). Answered by [`RoomServer::Notes`].
    Notes,
    /// Delete one team note. The panel asked for a yes first. Answered by [`RoomServer::Notes`].
    DeleteNote { key: String },
    Control { command: RoomControl },
    /// Ask for the registered models and what each lane runs.
    Models,
    /// Point one lane (`chat` or `work`) at a registered model by its id. An
    /// empty id returns the lane to the session default.
    SetModel { avatar: String, lane: String, model: String },
    Quit,
    /// A whole message with its attachments, answered by [`RoomAck::SdkAck`]
    /// with the same `id`. The attachments are composed for this message alone;
    /// nothing staged by [`RoomClient::Paste`] is used or emptied.
    SdkUser {
        id: String,
        text: String,
        #[serde(default)]
        attachments: Vec<SdkAttachment>,
    },
    /// Re-read the room's registry files, answered by [`RoomAck::SdkAck`]
    /// with the registry version and its load warnings.
    SdkReload { id: String },
    /// The user's answer to the target card. A user frame only; refused with
    /// `TargetLocked` while a goal holds code work, and for the default branch
    /// unless `confirm_default_branch` is true.
    SetTarget {
        target: crate::room::policy::target::Target,
        #[serde(default)]
        confirm_default_branch: bool,
    },
    /// Empty the target (or decline to set one).
    ClearTarget,
    /// `/model` in an ultra room: ask what saving this choice for every project would change.
    /// Answered by [`RoomServer::Proposal`]; nothing is written until [`RoomClient::Decide`].
    /// An empty `choice` returns the lane to the session default.
    ProposeModel { avatar: String, lane: String, choice: String },
    /// The user's answer to a [`RoomServer::Proposal`], echoing its `id` and `base_revision`.
    /// A host sends `yes: true` only after an explicit confirmation whose default is No.
    Decide { id: String, yes: bool, base_revision: String },
    /// The terminal can ask the user about a lane that would fall back to the free model. Sent right
    /// after the hello; a client that never sends it (the SDK) gets an error for such a lane instead
    /// of a wait. Lasts as long as the connection.
    FallbackReady,
    /// The answer to a [`RoomServer::Fallback`]. `keep: true` lets the lanes it names in `lanes` (the
    /// ones the prompt showed) run on the free model for this room session only; a lane that is not
    /// named stays held and is asked about again. `keep: false` asks again later and changes nothing.
    /// Picking another model needs no frame of its own: it is the `/model` flow.
    FallbackAck {
        keep: bool,
        #[serde(default)]
        lanes: Vec<FallbackLaneRef>,
    },
    GetChecklist,
    /// `room.checklist` of the SDK: like `GetChecklist`, but a room with no checklist (security) answers
    /// with an empty one instead of staying silent, so the adapter never waits for nothing.
    SdkChecklist,
    /// `/target`: open the goal overlay, filled from the current goal (or from every repo when there is one).
    AskTarget,
    /// The goal overlay's edits: a fresh preview of this branch and scope. Answered by [`RoomServer::GoalProposal`].
    GoalDraft { branch: String, scope: Vec<String> },
    /// The user's yes to the goal overlay that carried `token`. A user frame only: nothing the chief says sets the goal.
    SetGoal {
        token: String,
        #[serde(default)]
        confirm_default_branch: bool,
    },
    /// No, Esc or Enter on the goal overlay.
    GoalDecline { token: String },
    /// The answer to a git-init overlay.
    GitInit { token: String, yes: bool },
    /// `/land`: ask for the land prompt. Answered by [`RoomServer::LandSummary`], or a notice saying why not.
    LandPreview,
    /// No, Back or Esc on the land offer the chief opened: the chief gets a short note, not a wake.
    LandOfferNo { token: String },
    /// `/tasks` land: what `/land` would do, without doing it. Answered by [`RoomServer::LandDryRun`], whose
    /// `token` goes back in [`RoomClient::Land`] for the yes.
    LandDryRun,
    /// `/tasks`: hold one task. Nothing new starts for it; a running turn stops at its boundary. User frames only.
    HoldTask { task: String },
    /// Resume a held task. Never clears a budget pause.
    ResumeTask { task: String },
    /// Hold everything: no new lane starts, running turns stop at their boundary, the chief chat stays live.
    HoldGoal,
    ResumeGoal,
    /// Drop one task for the user's reason. Answered by [`RoomServer::TaskAction`] (with the dependents now blocked).
    DropTask {
        task: String,
        #[serde(default)]
        reason: String,
    },
    /// Drop every task that is not integrated. Integrated work stays, so `/land` still works.
    DropGoal {
        #[serde(default)]
        reason: String,
    },
    /// Send a blocked or conflicting task back to the queue with a note for the next coder.
    RetryTask {
        task: String,
        #[serde(default)]
        note: String,
    },
    /// A task's frozen diff, on demand. `round` counts from 0; absent is the latest. Answered by [`RoomServer::TaskDiff`].
    TaskDiff {
        task: String,
        #[serde(default)]
        round: Option<usize>,
    },
    /// Why a task is where it is, on demand. Answered by [`RoomServer::TaskWhy`].
    TaskWhy { task: String },
    /// The user's yes to the land prompt (No is the default), echoing the token of the summary.
    /// The default-branch warning is part of that prompt; nothing is pushed.
    Land { token: String },
    /// `/clear`: ask what a wipe would delete (`next` None: no preset follows). Answered by
    /// [`RoomServer::WipeSummary`]; nothing is touched.
    WipePreview {
        /// The preset to switch to, when one follows; `/clear` sends none and the picker opens instead.
        #[serde(default)]
        next: Option<String>,
    },
    /// The user's yes to the wipe confirm (No is the default), echoing the token of the summary.
    /// Answered by [`RoomServer::WipeDone`], after which the room daemon exits.
    Wipe { token: String },
    /// `/budget`: ask for the panel's data. Answered by [`RoomServer::Budget`].
    GetBudget,
    /// A cell edit of the `/budget` panel: a dry run, answered by [`RoomServer::DraftCheck`]. Writes nothing.
    BudgetDraft { edits: Vec<crate::room::ultra::budget::BudgetEdit> },
    /// `s` in the `/budget` panel: ask what saving these edits for every project would change.
    /// Answered by [`RoomServer::Proposal`]; nothing is written until [`RoomClient::Decide`].
    ProposeBudget { edits: Vec<crate::room::ultra::budget::BudgetEdit> },
    /// `/budget +5`: ask to raise this goal's all-of limits. Answered by a [`RoomServer::Proposal`]
    /// (`what: "goal_budget"`) that only [`RoomClient::Decide`] applies. Never a global write.
    GoalBudget { delta: f64 },
    /// `/minion` in an ultra room: one page of the team (rows carry no briefs), from `offset`.
    ListMinions {
        #[serde(default)]
        offset: usize,
    },
    /// One minion's brief, for the edit card. The client drops it when the card closes.
    GetMinion { id: String },
    /// A dry run of a minion being typed. Answered by [`RoomServer::DraftCheck`]; writes nothing.
    MinionDraft { draft: MinionDraft },
    /// Add or edit a minion: ask what saving it for every project would do. Answered by
    /// [`RoomServer::Proposal`]; nothing is written until [`RoomClient::Decide`].
    ProposeMinion { draft: MinionDraft },
    /// Delete one of the user's own minions: answered by a [`RoomServer::Proposal`] too.
    RemoveMinion { id: String },
}

/// A minion as the add and edit steps build it. The role is never sent: it comes from the kind.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MinionDraft {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    /// One line (at most 120 characters) saying what the lane is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shelf: Option<Vec<String>>,
    /// A model id from the choices; empty or absent keeps the session default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_model: Option<String>,
}

/// One row of the `/minion` panel. No brief: only its size.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MinionRow {
    pub id: String,
    pub display: String,
    pub alias: String,
    /// The `[[extend]]` kind of a user lane; the role of a preset member.
    pub kind: String,
    /// `preset` or `user`.
    pub origin: String,
    pub brief_bytes: usize,
    /// The effective focus: the lane's own, else its brief's first line, else the role's. Empty when none.
    #[serde(default)]
    pub focus: String,
    /// The model label of each lane, or `-` when the member has no such lane.
    pub chat: String,
    pub work: String,
}

/// A kind of lane the preset lets the user add.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MinionKind {
    pub kind: String,
    pub prefix: String,
    /// How many of the user's lanes are of this kind. A count for display, not a limit.
    pub used: usize,
    /// The kind's tools: a lane can only turn these off.
    pub tools: Vec<String>,
    pub shelf: Vec<String>,
}

/// One thing wrong with a draft: a `/budget` cell, or the step of a minion (`name`, `kind`,
/// `brief`, `tools`, `shelf`, `display`, `alias`, `models`) it belongs to.
pub type DraftError = crate::room::ultra::budget::FieldError;

/// One attachment of an [`RoomClient::SdkUser`] message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SdkAttachment {
    /// An image file, by absolute path. The daemon copies it into the room.
    ImageFile { path: String },
    /// Pasted text: long or multi-line text is kept on disk as a chip, short
    /// text goes into the message inline.
    PastedText { text: String },
}

/// The frames this daemon understands beyond the terminal's, as listed in
/// [`RoomServer::Hello`].
pub const SDK_FEATURES: &[&str] = &["sdk_user", "sdk_reload"];

/// What an ultra room adds to [`SDK_FEATURES`] in its hello: capability flags, not methods.
pub const ULTRA_FEATURES: &[&str] = &["presets", "proposals", "budget", "minions", "swarm", "tasks", "fallback"];

/// Lanes a status frame carries: every busy, waiting or task-holding lane, then idle ones up to this many rows in all.
pub const LANE_WINDOW: usize = 48;

/// A model registered in the coding agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelChoice {
    pub id: String,
    pub name: String,
    pub model_id: String,
    pub provider: String,
    /// False for a row the room cannot use (ClaudeAI (Plan) in an ultra room). Older daemons omit it.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub available: bool,
    /// Why a row is not available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn is_true(value: &bool) -> bool {
    *value
}

/// A lane named by its avatar and `chat` or `work`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FallbackLaneRef {
    pub avatar: String,
    pub lane: String,
}

/// One lane whose configured model cannot be used and that would run on the free model if the user agreed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FallbackLane {
    pub avatar: String,
    pub display: String,
    /// `chat` or `work`.
    pub lane: String,
    /// The model the lane was set to.
    pub was: String,
    /// `provider_removed`, `model_removed`, `no_key`, `not_signed_in` or `key_rejected`.
    pub reason: String,
    /// The model it would run on.
    pub now: String,
}

/// The model one lane runs, as a label.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaneRow {
    pub avatar: String,
    pub display: String,
    pub lane: String,
    pub model: String,
}

/// What the daemon sends to an attach client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomServer {
    Hello {
        kind: String,
        /// How many history frames follow before live ones: the latest status
        /// and the recent Chief, lane and visible lines.
        #[serde(default)]
        replayed: usize,
        /// The optional frames this daemon understands ([`SDK_FEATURES`]).
        /// Older daemons send none.
        #[serde(default)]
        features: Vec<String>,
        /// The daemon's build fingerprint. Empty from older daemons.
        #[serde(default)]
        version: String,
        /// The revision of the template layer the room read at start, or
        /// `None` when it was started without one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        template_revision: Option<String>,
        /// The preset id (`security`, `casual`). Empty from older daemons.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        preset: String,
        /// The layout the terminal draws (`security`, `chat`, `swarm`). Empty
        /// from older daemons, which the terminal reads as `security`.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        layout: String,
        /// The slash commands the preset offers, from `preset.toml`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        commands: Vec<String>,
        /// The locked lineup plus a window of user lanes.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        lineup: Vec<crate::room::hello::HelloMember>,
        #[serde(default, skip_serializing_if = "is_zero")]
        lineup_total: usize,
    },
    /// What a paste turned into: text for the draft at the caret.
    Pasted { insert: String },
    /// The shelf, goals and reports, answering [`RoomClient::Browse`].
    Browse { shelf: Vec<crate::room::browse::ShelfRow>, goals: Vec<crate::room::browse::Goal>, reports: Vec<crate::room::browse::Report> },
    /// The lanes waiting for the user to choose between the free model and another one. Empty means
    /// nothing is pending. Never carries credentials.
    Fallback { lanes: Vec<FallbackLane> },
    /// Every team note, answering [`RoomClient::Notes`] and [`RoomClient::DeleteNote`].
    Notes { notes: Vec<crate::room::shelf::Note> },
    /// One shelf item, answering [`RoomClient::Open`].
    Item { key: String, revision: i64, updated: i64, content: String },
    Chief { text: String },
    LaneChat { avatar: String, text: String },
    Visible {
        author: String,
        text: String,
        /// Older saved lines have none; the screen then works it out from the author.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audience: Option<crate::room::work::Audience>,
    },
    /// Thinking, a tool call or a tool result from one lane. `lane` is `chat` or `work`.
    Part {
        author: String,
        lane: String,
        part: LanePart,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audience: Option<crate::room::work::Audience>,
    },
    Status {
        digest: String,
        timeline: String,
        open: usize,
        verified: usize,
        returned: usize,
        reports: usize,
        paused: Vec<String>,
        #[serde(default)]
        shelf: String,
        #[serde(default)]
        trajectory: String,
        #[serde(default)]
        lanes: Vec<LaneInfo>,
        #[serde(default)]
        events: Vec<EventInfo>,
        #[serde(default)]
        now_ms: u64,
        /// What the goal has cost and the all-of limits in force. Absent while there is nothing to show.
        #[serde(default, skip_serializing_if = "crate::room::actor::SpendInfo::is_idle")]
        spend: crate::room::actor::SpendInfo,
        /// The swarm (ultracode only).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        swarm: Option<Box<crate::room::ultra::swarm::SwarmStatus>>,
        /// The admission limits and what runs against them (`coding 1/1 · live 2/3`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limits: Option<crate::room::actor::admission::AdmissionGauge>,
        /// Idle lanes left out of `lanes` (it holds at most [`LANE_WINDOW`] rows).
        #[serde(default, skip_serializing_if = "is_zero")]
        idle_more: usize,
    },
    /// The answer to [`RoomClient::Models`], and to every `SetModel`.
    Models { choices: Vec<ModelChoice>, lanes: Vec<LaneRow> },
    /// A one-line result for the client that asked, such as a refused model.
    Notice { text: String },
    /// The checklist, sent on attach and on every change.
    Checklist { slots: Vec<crate::room::policy::target::SlotView> },
    /// A save waiting for the user's yes or no, answering [`RoomClient::ProposeModel`]. `draft`
    /// is what was proposed; `base_revision` goes back unchanged in [`RoomClient::Decide`].
    Proposal {
        id: String,
        what: String,
        title: String,
        body: String,
        #[serde(default)]
        draft: serde_json::Value,
        #[serde(default)]
        warnings: Vec<String>,
        base_revision: String,
    },
    /// A proposal is over: `saved`, `discarded`, `conflict`, `expired`, `stale`, `replaced` or `failed`.
    ProposalClosed { id: String, outcome: String },
    /// The `/budget` panel's data: limits, spend, concurrency (windowed like `Hello.lineup`).
    Budget(crate::room::actor::BudgetView),
    /// The answer to [`RoomClient::BudgetDraft`] or [`RoomClient::MinionDraft`]: whether the draft
    /// would be accepted, and what is wrong.
    ///
    /// A minion draft's answer also names the draft it answers (`id`, so a slow reply for an
    /// older keystroke can be dropped) and the alias the name would get. Budget drafts carry neither.
    DraftCheck {
        ok: bool,
        errors: Vec<DraftError>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// One page of the team, answering [`RoomClient::ListMinions`]. Rows carry no briefs.
    Minions {
        rows: Vec<MinionRow>,
        kinds: Vec<MinionKind>,
        total: usize,
        offset: usize,
        /// The revision of `minions.toml` these rows were read from.
        revision: String,
    },
    /// One minion's brief, answering [`RoomClient::GetMinion`]. `tools` and `shelf` are its
    /// narrowing (absent: every tool of its kind), so the edit card can start from what is saved.
    Minion {
        id: String,
        brief: String,
        /// The stored focus (not the brief-derived fallback), so the edit card edits what is saved.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focus: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tools: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shelf: Option<Vec<String>>,
    },
    /// The land prompt, and the single-use token (60 s) its yes must echo in [`RoomClient::Land`].
    LandSummary {
        target: String,
        target_is_default: bool,
        new_branch: bool,
        integration_branch: String,
        tasks: usize,
        commits: usize,
        adds: i64,
        dels: i64,
        files: usize,
        tested_on: String,
        token: String,
    },
    /// What `/land` would do, answering [`RoomClient::LandDryRun`].
    LandDryRun(crate::room::ultra::land::DryRun),
    /// The chief offers to land a finished goal: the terminal opens the land overlay with `summary` above the
    /// per-repo rows, asks for the dry run as `/land` does, and answers No with [`RoomClient::LandOfferNo`].
    LandOffer { summary: String, token: String },
    /// The offer no longer holds (the goal changed, or it landed): the terminal closes it.
    LandOfferClosed { token: String },
    /// What a hold, resume, drop or retry did, or why it was refused.
    TaskAction(crate::room::ultra::user::TaskActionResult),
    /// A task's frozen diff and its header facts.
    TaskDiff(crate::room::ultra::user::TaskDiffView),
    /// A task's timeline: reviews, test runs, conflicts, why it is blocked or dropped.
    TaskWhy(crate::room::ultra::user::TaskWhyView),
    /// Opens or refreshes the goal overlay: the branch, the repos and what git says about each.
    GoalProposal(crate::room::ultra::goal::GoalPreview),
    /// The goal overlay is over: `set`, `declined`, `expired` or `refused`.
    GoalClosed { token: String, outcome: String },
    /// Opens the git-init overlay. Only the user's yes runs `git init`.
    GitInitProposal { token: String, dir: String, path: String, reason: String },
    /// Opens the target-branch card.
    TargetAsk {
        reason: String,
        current: String,
        default_branch: String,
        candidates: Vec<String>,
        #[serde(default = "yes")]
        repo: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detached: Option<String>,
    },
    /// What a wipe would delete, and the 60 s single-use token that confirms it.
    WipeSummary {
        token: String,
        lanes_running: usize,
        tasks_unmerged: usize,
        files_changed: i64,
        integration_ahead: i64,
        shelf_items: usize,
        lanes: usize,
        #[serde(default)]
        worktrees: Vec<crate::room::lifecycle::LostWorktree>,
        /// Nothing in the room: the confirm says nothing is lost.
        empty: bool,
    },
    /// The room has stopped its lanes and its git work and is exiting. The client now sends
    /// `RetireUltra` to the coding daemon, which deletes the room.
    WipeDone { token: String },
    Closed,
}

/// The answer to [`RoomClient::SdkUser`] and [`RoomClient::SdkReload`], sent
/// only to the client that asked: `{"sdk_ack":{...}}`. It is a type of its own,
/// not a [`RoomServer`] variant, so it can never be kept as history, replayed or
/// written to the room log, and a client that never sends those frames never
/// receives one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomAck {
    SdkAck {
        id: String,
        ok: bool,
        /// A short machine-readable reason when `ok` is false.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// What each attachment became in the message, in order: a marker
        /// such as `[Image #3]`, or a short paste's own text.
        #[serde(default)]
        inserts: Vec<String>,
        /// The registry version after a reload.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<u64>,
        /// The registry's load warnings after a reload.
        #[serde(default)]
        warnings: Vec<String>,
    },
}

impl RoomAck {
    /// A delivered [`RoomClient::SdkUser`]: what each attachment became.
    pub fn sent(id: String, inserts: Vec<String>) -> Self {
        RoomAck::SdkAck { id, ok: true, code: None, error: None, inserts, version: None, warnings: Vec::new() }
    }

    /// A refused request: nothing was delivered or changed.
    pub fn refused(id: String, code: String, error: String) -> Self {
        RoomAck::SdkAck {
            id,
            ok: false,
            code: Some(code),
            error: Some(error),
            inserts: Vec::new(),
            version: None,
            warnings: Vec::new(),
        }
    }

    /// A finished [`RoomClient::SdkReload`].
    pub fn reloaded(id: String, version: u64, warnings: Vec<String>) -> Self {
        RoomAck::SdkAck { id, ok: true, code: None, error: None, inserts: Vec::new(), version: Some(version), warnings }
    }
}

fn yes() -> bool {
    true
}

/// A control line, in the same shape the actor already applies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomControl {
    Pause { avatar: String },
    Resume { avatar: String },
    Stop { avatar: String },
    Redirect { avatar: String, note: String },
}

impl From<RoomControl> for ControlCommand {
    fn from(command: RoomControl) -> Self {
        match command {
            RoomControl::Pause { avatar } => ControlCommand::Pause { avatar },
            RoomControl::Resume { avatar } => ControlCommand::Resume { avatar },
            RoomControl::Stop { avatar } => ControlCommand::Stop { avatar },
            RoomControl::Redirect { avatar, note } => ControlCommand::Redirect { avatar, note },
        }
    }
}

/// The lanes a status frame carries: all that are busy, waiting, failed or hold a task, then idle
/// ones in roster order until [`LANE_WINDOW`] rows. The rest are only counted (design §11.5).
pub fn window_lanes(lanes: Vec<LaneInfo>, swarm: Option<&crate::room::ultra::swarm::SwarmStatus>) -> (Vec<LaneInfo>, usize) {
    if lanes.len() <= LANE_WINDOW {
        return (lanes, 0);
    }
    let holders: std::collections::BTreeSet<&str> = swarm
        .into_iter()
        .flat_map(|s| s.tasks.iter())
        .filter(|t| !matches!(t.phase.as_str(), "integrated" | "dropped") && !t.owner.is_empty())
        .map(|t| t.owner.as_str())
        .collect();
    let busy = |l: &LaneInfo| !(l.phase == "idle" && l.waiting.is_empty() && l.task.is_empty() && !holders.contains(l.avatar.as_str()));
    let mut room = LANE_WINDOW.saturating_sub(lanes.iter().filter(|l| busy(l)).count());
    let mut more = 0;
    let kept = lanes
        .into_iter()
        .filter(|l| {
            if busy(l) {
                true
            } else if room > 0 {
                room -= 1;
                true
            } else {
                more += 1;
                false
            }
        })
        .collect();
    (kept, more)
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl RoomServer {
    /// The handshake: how many history frames follow, the optional frames
    /// this daemon understands, its build and its template revision.
    pub fn hello(replayed: usize, version: String, template_revision: Option<String>) -> Self {
        RoomServer::Hello {
            kind: "secure".into(),
            replayed,
            features: SDK_FEATURES.iter().map(|f| f.to_string()).collect(),
            version,
            template_revision,
            preset: String::new(),
            layout: String::new(),
            commands: Vec::new(),
            lineup: Vec::new(),
            lineup_total: 0,
        }
    }

    /// The hello with the preset's layout, commands and roster filled in.
    pub fn with_preset(self, info: crate::room::hello::HelloPreset) -> Self {
        match self {
            RoomServer::Hello { kind, replayed, features, version, template_revision, .. } => RoomServer::Hello {
                kind,
                replayed,
                features,
                version,
                template_revision,
                preset: info.preset,
                layout: info.layout,
                commands: info.commands,
                lineup: info.lineup,
                lineup_total: info.lineup_total,
            },
            other => other,
        }
    }

    /// The handshake of an ultra room: `kind: "ultra"`, the SDK frames and the ultra capability
    /// flags. It has no template layer.
    pub fn hello_ultra(replayed: usize, version: String) -> Self {
        RoomServer::Hello {
            kind: "ultra".into(),
            replayed,
            features: SDK_FEATURES.iter().chain(ULTRA_FEATURES).map(|f| f.to_string()).collect(),
            version,
            template_revision: None,
            preset: String::new(),
            layout: String::new(),
            commands: Vec::new(),
            lineup: Vec::new(),
            lineup_total: 0,
        }
    }

    /// True for the lines a late client should still see: what the Chief and the
    /// lanes said. Status is replaced by the next snapshot and Closed ends the
    /// connection, so neither is kept as history.
    pub fn is_history(&self) -> bool {
        matches!(self, RoomServer::Chief { .. } | RoomServer::LaneChat { .. } | RoomServer::Visible { .. })
            || matches!(self, RoomServer::Part { part, .. } if !part.is_delta())
    }

    pub fn from_event(event: RoomEvent) -> Self {
        match event {
            RoomEvent::Chief(text) => RoomServer::Chief { text },
            RoomEvent::LaneChat { avatar, text } => RoomServer::LaneChat { avatar, text },
            RoomEvent::Visible { author, text, audience } => RoomServer::Visible { author, text, audience: Some(audience) },
            RoomEvent::Part { author, lane, part, audience } => RoomServer::Part { author, lane, part, audience: Some(audience) },
            RoomEvent::Status(status) => Self::from_status(status),
            RoomEvent::Browse(b) => RoomServer::Browse { shelf: b.shelf, goals: b.goals, reports: b.reports },
            RoomEvent::Notes(notes) => RoomServer::Notes { notes },
            RoomEvent::Item(i) => RoomServer::Item { key: i.key, revision: i.revision, updated: i.updated, content: i.content },
            RoomEvent::Notice(text) => RoomServer::Notice { text },
            RoomEvent::Checklist(slots) => RoomServer::Checklist { slots },
            RoomEvent::GoalProposal(p) => RoomServer::GoalProposal(*p),
            RoomEvent::GoalProposalClosed { token, outcome } => RoomServer::GoalClosed { token, outcome },
            RoomEvent::GitInitProposal { token, dir, path, reason } => RoomServer::GitInitProposal { token, dir, path, reason },
            RoomEvent::TargetAsk(a) => RoomServer::TargetAsk {
                reason: a.reason,
                current: a.current,
                default_branch: a.default_branch,
                candidates: a.candidates,
                repo: a.repo,
                detached: a.detached,
            },
            RoomEvent::LandSummary { summary: s, token } => RoomServer::LandSummary {
                target: s.target,
                target_is_default: s.default_branch,
                new_branch: s.new_branch,
                integration_branch: s.integration_branch,
                tasks: s.tasks,
                commits: s.commits,
                adds: s.adds,
                dels: s.dels,
                files: s.files,
                tested_on: s.tested_on,
                token,
            },
            RoomEvent::LandDryRun(d) => RoomServer::LandDryRun(d),
            RoomEvent::LandOffer { summary, token } => RoomServer::LandOffer { summary, token },
            RoomEvent::LandOfferClosed { token } => RoomServer::LandOfferClosed { token },
            RoomEvent::TaskAction(a) => RoomServer::TaskAction(a),
            RoomEvent::TaskDiff(d) => RoomServer::TaskDiff(d),
            RoomEvent::TaskWhy(w) => RoomServer::TaskWhy(w),
            RoomEvent::Budget(view) => RoomServer::Budget(view),
            RoomEvent::GoalAsk { id, title, body, base_revision } => RoomServer::Proposal {
                id,
                what: "goal_budget".into(),
                title,
                body,
                draft: serde_json::Value::Null,
                warnings: Vec::new(),
                base_revision,
            },
            RoomEvent::GoalClosed { id, outcome } => RoomServer::ProposalClosed { id, outcome },
            RoomEvent::Proposal(n) => RoomServer::Proposal {
                id: n.id,
                what: n.what,
                title: n.title,
                body: n.body,
                draft: n.draft,
                warnings: n.warnings,
                base_revision: n.base_revision,
            },
            RoomEvent::ProposalClosed { id, outcome } => RoomServer::ProposalClosed { id, outcome },
            RoomEvent::Closed => RoomServer::Closed,
        }
    }

    fn from_status(status: StatusSnapshot) -> Self {
        let (lanes, idle_more) = window_lanes(status.lanes, status.swarm.as_deref());
        RoomServer::Status {
            digest: status.digest,
            timeline: status.timeline,
            open: status.counts.open,
            verified: status.counts.verified,
            returned: status.counts.returned,
            reports: status.counts.reports,
            paused: status.paused,
            shelf: status.shelf,
            trajectory: status.trajectory,
            lanes,
            events: status.events,
            now_ms: status.now_ms,
            spend: status.spend,
            swarm: status.swarm,
            limits: status.limits,
            idle_more,
        }
    }
}
