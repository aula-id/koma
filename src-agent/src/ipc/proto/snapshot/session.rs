// ─── per-session state projections (pure data) ───────────────────────────────

use serde::{Deserialize, Serialize};

use crate::dto::chat::ChatMessage;

use super::global::GlobalSnapshot;

/// A complete, frozen projection of the daemon's renderable state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct StateSnapshot {
    pub foreground_id: Option<String>,
    pub sessions: Vec<SessionSnapshot>,
    pub global: GlobalSnapshot,
}

/// A per-session projection of everything the client needs to render ONE session tab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct SessionSnapshot {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<crate::ipc::proto::turn::TurnRecord>,
    pub name: String,
    pub cwd: String,
    pub messages: Vec<ChatMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub committed_reasoning: Vec<Option<String>>,
    /// Absolute index of `messages[0]` in the session's full history. Non-zero only in
    /// a windowed snapshot sent to a `history_window` client (`ClientSync`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub messages_base: usize,
    /// Length of the session's full history. Set (non-zero when there is history)
    /// only for a `history_window` client; 0 and absent from the wire otherwise.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub messages_total: usize,
    /// The `history_window` client's history epoch for this session: unchanged while
    /// the ranges it loaded stay valid, changed whenever the daemon rewrote history
    /// (rewind, compaction, in-place edit) or resynced. Never 0 for such a client;
    /// 0 and absent from the wire for everyone else.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub history_epoch: u64,
    pub streaming: Option<String>,
    pub stream_reasoning: String,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub cost: f64,
    pub tokens_cached: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<crate::service::context_limits::ContextUsage>,
    /// Plan limit windows for a ClaudeAI (Plan) session (`5h N% · week M%`). One
    /// small object, no history; `None` (absent from the wire) on every other
    /// provider and on older daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_limits: Option<crate::service::claude_sub::PlanLimits>,
    /// The ultra room this chat remembers (`<chat>/ultra.toml`). Absent from the wire when
    /// there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ultra: Option<crate::room::ultra::entry::UltraMark>,
    /// The chat's Main route is ClaudeAI (Plan), which `/ultra` cannot use.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub main_is_plan: bool,
    pub waiting: bool,
    pub awaiting_approval: bool,
    pub approval_reason: Option<String>,
    pub pending_tool_calls: Vec<crate::dto::chat::ToolCall>,
    pub tool_idx: usize,
    pub working: bool,
    pub finished_unseen: bool,
    pub subagents: Vec<SubAgentSnapshot>,
    pub pending_subagents: Vec<PendingSubagentSnapshot>,
    pub resolved_model_id: String,
    /// The session's `/effort` value. Empty means the model default, so the
    /// composer omits it. Skipped on the wire when unset.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    /// Session-scoped skill names loaded into the current chat context.
    /// Body-free and version-tolerant; sorted by the BTree map/set source.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loaded_skill_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_routes: Vec<crate::app::resolve::RoleResolution>,
    /// The full session status line (`SessionRuntime::status`, e.g.
    /// `"folding..."` while the DRSS fold wait runs). Empty when unset; the GUI
    /// maps it to its own derived flags (`folding`) rather than showing the raw
    /// string. `#[serde(default, skip_serializing_if)]` keeps the unset case +
    /// version-skewed peers wire-free.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    /// Queued mid-turn follow-up / steer messages (full text). Drives the pending
    /// panel between transcript + composer and lets clients edit/remove per item.
    /// Empty = no panel. Cap is enforced daemon-side (5).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_steer: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_steer_attachments: Vec<Vec<crate::dto::chat::Attachment>>,
    /// The session's background-bash jobs (list + RAW status only — no output/elapsed).
    /// Carried so the native-React GUI's Explore sidepanel `bash[]` shows jobs — INCLUDING
    /// finished / failed ones — which it never did before (the shadow's `bash_jobs` had no
    /// wire source and stayed empty). The client shadow rebuilds an INERT
    /// [`crate::app::bgbash::BashJob`] from each. `#[serde(default, skip_serializing_if)]`
    /// keeps the no-jobs case + version-skewed peers wire-free. The TUI client ignores it
    /// (its `/bash` panel sources the separate `BashSnapshot`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bash_jobs: Vec<BashJobSnapshot>,
    /// The session's CUMULATIVE file-change log (#24): every workspace file the
    /// `write`/`edit`/`delete` tools touched this session, with its latest status
    /// (added/modified/deleted, dedup by path). Persisted per-session (survives
    /// `/compact` + close/reopen) and projected here so the native-React GUI's
    /// Explore "File changed" panel renders it. `#[serde(default, skip_serializing_if)]`
    /// keeps the no-changes case + version-skewed peers wire-free. The TUI ignores it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_changes: Vec<FileChangeSnapshot>,
    /// The session's user-facing Plan-mode todo checklist. Serialized only for
    /// foreground mode=plan; cleared on session switch or mode change.
    /// `#[serde(default, skip_serializing_if)]` keeps the no-plan case +
    /// version-skewed peers wire-free.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plan_todos: Vec<PlanTodoSnapshot>,
    // ─── SDLC projection (mode=sdlc only) ───────────────────────────────
    /// SDLC phase when mode is sdlc: assess|execute|verify|integrate|done.
    /// `None` when mode is not sdlc (cleared on mode switch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_phase: Option<String>,
    /// Approved mission goal when in SDLC with a mission on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_goal: Option<String>,
    /// Mission branch (intent or bound) for header/clients when in SDLC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_branch: Option<String>,
    /// Count of open graph nodes (not done/cancelled). SDLC rail display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_open: Option<usize>,
    /// Count of sealed (done) graph nodes. SDLC rail display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_sealed: Option<usize>,
}

/// A serde-safe projection of ONE Plan-mode todo entry for the GUI Explore "PLAN"
/// section: the step text, its status, and whether it's one of the two locked
/// workflow rails (internal bookkeeping, not model-authored content — the GUI
/// dims these and excludes them from the done/total count).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct PlanTodoSnapshot {
    pub content: String,
    pub status: crate::app::mode::todo::TodoStatus,
    /// `#[serde(default)]` so an older daemon's wire payload (pre-locked-field)
    /// decodes cleanly as `false`.
    #[serde(default)]
    pub locked: bool,
    /// SDLC graph node id when present; Plan markdown rows omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
}

/// A serde-safe projection of ONE cumulative file-change entry for the GUI Explore
/// "File changed" panel: the (workspace-relative when possible) path + its latest
/// status string (`"added"` / `"modified"` / `"deleted"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct FileChangeSnapshot {
    pub path: String,
    pub status: String,
}

/// A serde-safe projection of ONE background bash job for the native-React GUI's
/// per-session sidepanel.
///
/// Unlike [`BashJobView`] (the pre-rendered `/bash` full-screen panel row, which carries
/// elapsed time + an output tail), this carries only identity + the RAW
/// [`crate::app::bgbash::BashJobStatus`] so the client shadow can rebuild an inert
/// [`crate::app::bgbash::BashJob`] whose `snapshot_status()` matches the daemon exactly
/// (running / done / killed / error, incl. failed-at-spawn jobs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct BashJobSnapshot {
    pub id: usize,
    pub command: String,
    pub status: crate::app::bgbash::BashJobStatus,
    /// Whether this job still parks the main turn (`tool_call_id` set).
    /// `#[serde(default)]` keeps older peers wire-safe.
    #[serde(default)]
    pub blocking: bool,
    /// Captured OUTPUT TAIL — populated ONLY for the job a client is currently
    /// streaming into an Explore stream tab (`ClientRequest::SetStreamView`), during
    /// THAT client's per-client snapshot build (see the hub's `stream_deltas`), so the
    /// live `Arc<Mutex<String>>` output can cross the wire for the viewed job alone.
    /// `None` for every non-viewed job (the common case), keeping the wire lean + the
    /// per-session diff quiet for un-viewed jobs. A change to a VIEWED job's tail forces
    /// a full resync for that client only (it rides `SessionSnapshot.bash_jobs`'s
    /// structural diff). `#[serde(default, skip_serializing_if)]` keeps the None case +
    /// version-skewed peers wire-free; the client shadow rebuilds the inert job's output
    /// buffer from it (`client_shadow::shadow_bash_job`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tail: Option<String>,
}

/// A plain-data projection of one SubAgent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct SubAgentSnapshot {
    pub id: usize,
    pub name: String,
    pub label: String,
    pub status: String,
    /// Whether this sub-agent is backgrounded (detached). Projected so the
    /// client's `!detached` render/cadence checks work — without it the client
    /// defaults every agent to attached and keeps animating a backgrounded one.
    #[serde(default)]
    pub detached: bool,
    /// Whether this sub-agent still parks the main turn (`tool_call_id` set).
    /// Projected so the GUI chat-card / Explore background button can hide once
    /// the agent is already backgrounded. `#[serde(default)]` keeps older peers
    /// wire-safe (treated as not-blocking).
    #[serde(default)]
    pub blocking: bool,
    pub steps: usize,
    pub transcript: Vec<String>,
    pub messages: Vec<ChatMessage>,
    /// Live in-progress assistant report text for the current (not-yet-committed)
    /// turn, mirrored from `SubAgent::live_text`. Lets the full-screen viewer render
    /// the streaming report on a thin client as it arrives, instead of only after the
    /// turn commits into `messages`. `#[serde(default)]` keeps version-skewed peers
    /// safe (empty when absent).
    #[serde(default)]
    pub live_text: String,
    /// Newest non-empty line of the agent's report (live text, else its last assistant
    /// message), capped at ~200 chars. Survives lean shaping for non-viewed agents so the
    /// terminal panel's "Latest" row stays correct and survives the turn commit. Changes
    /// once per line, not per token. Empty/absent for version-skewed peers.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub latest: String,
    /// Out-of-band, index-aligned reasoning for `messages` (mirrors
    /// `SessionSnapshot::committed_reasoning`). `ChatMessage::reasoning` is
    /// `#[serde(skip)]`, so the viewer's thinking blocks must ride this side
    /// channel to survive IPC. Empty vec = no reasoning on any message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub committed_reasoning: Vec<Option<String>>,
    /// How many of the agent's oldest messages were cut before sending, so
    /// `messages[0]` is message number `messages_base`. Always 0 (and absent from
    /// the wire) except for the viewed agent of a `session_patch` client.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub messages_base: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

/// One sub-agent's committed body inside a [`SessionPatch`]: the (cut) message
/// list and its index-aligned reasoning. `messages[0]` is message `messages_base`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubagentBody {
    pub id: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub messages_base: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<ChatMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub committed_reasoning: Vec<Option<String>>,
}

/// The small per-session fields of a [`SessionSnapshot`], replaced wholesale by
/// the client (`StateDelta::SessionPatch`). Never carries the session's history.
///
/// `subagents`, when present, lists every agent with `messages`,
/// `committed_reasoning` and `transcript` empty; absent means the rows did not
/// change. `subagent_bodies` carries a body only for an agent whose body changed;
/// the client keeps every other agent's existing body.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionPatch {
    pub session_id: String,
    pub name: String,
    pub cwd: String,
    #[serde(default)]
    pub waiting: bool,
    #[serde(default)]
    pub awaiting_approval: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_tool_calls: Vec<crate::dto::chat::ToolCall>,
    #[serde(default)]
    pub tool_idx: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagents: Option<Vec<SubAgentSnapshot>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subagent_bodies: Vec<SubagentBody>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_subagents: Vec<PendingSubagentSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bash_jobs: Vec<BashJobSnapshot>,
    #[serde(default)]
    pub resolved_model_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loaded_skill_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_routes: Vec<crate::app::resolve::RoleResolution>,
    /// Replaced wholesale like every patch field: absent means `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_limits: Option<crate::service::claude_sub::PlanLimits>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_steer: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_steer_attachments: Vec<Vec<crate::dto::chat::Attachment>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plan_todos: Vec<PlanTodoSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_changes: Vec<FileChangeSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_goal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_open: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdlc_sealed: Option<usize>,
}

/// A plain-data projection of one queued PendingSubagent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct PendingSubagentSnapshot {
    pub id: usize,
    pub agent_name: String,
    pub prompt: String,
}
