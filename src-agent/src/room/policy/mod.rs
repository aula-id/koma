//! Preset policy: the rules that differ between rooms, behind one trait.
//!
//! The room engine (coordinator skeleton, actor, shelf, clerk rhythm) is
//! generic. What a preset decides lives in a [`PresetPolicy`]: which kinds of
//! assignment exist, who may take them, what a delegate call must satisfy, when
//! the Chief may finish, what the clerk audits. The manifest (`preset.toml`)
//! picks a policy by its `workflow` id; the id maps to compiled code in
//! [`POLICIES`], so data selects among code and never defines it.
//!
//! The hooks mirror the seams of the old hard-wired coordinator in the order
//! the code ran them, so the order of refusals does not change.

pub mod casual;
pub mod checklist;
pub mod paths;
pub mod security;
pub mod target;
pub mod ultracode;

#[cfg(test)]
pub(crate) mod tests;

use std::sync::Arc;

use rusqlite::Connection;
use serde::Deserialize;
use serde_json::Value;

use crate::room::browse::Browse;
use crate::room::clerk::{AuditInput, Finding};
use crate::room::registry::Registry;
use crate::room::shelf::{Shelf, ShelfEntry};
use crate::room::trajectory::gate;
use crate::room::types::{AssignmentKind, Outcome, Reference};
use crate::room::work::{Assignment, Effect, Work};

pub type R<T> = Result<T, String>;

/// One assignment as the Chief asks for it in `group_delegate`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub avatar: String,
    pub kind: AssignmentKind,
    pub prompt: String,
    pub reviews_id: Option<String>,
    pub retry_of: Option<String>,
    pub references: Option<Vec<Reference>>,
    /// The files and folders a code assignment may change (casual with coders
    /// side by side). Relative to the workspace.
    #[serde(default)]
    pub owned_paths: Option<Vec<String>>,
}

/// A checklist slot a policy declares. A hard slot blocks code-writing work
/// while it is empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotDecl {
    pub id: &'static str,
    pub hard: bool,
}

/// What the host offers the lanes for git.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GitMode {
    /// No git tools (the security room).
    #[default]
    None,
    /// The room daemon runs git itself (ultracode). The models still get none.
    Daemon,
}

/// What a `delegate` call does after the queue checks: carry on, or answer now
/// with a non-error "pending" payload and no effects.
#[derive(Debug, Clone, PartialEq)]
pub enum Gate {
    Proceed,
    Defer(Value),
}

pub struct GoalCtx<'a> {
    pub goal_key: &'a str,
    pub goal: &'a str,
    pub batch: &'a [Draft],
    /// The work already registered under this goal key.
    pub previous: Option<&'a Work>,
    /// The engagement that is active now.
    pub active: Option<&'a Work>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalPlan {
    /// A follow-up probe round on an existing key: it alone may add goal text.
    pub follow_up_probe: bool,
}

pub struct BatchCtx<'a> {
    pub conn: &'a Connection,
    pub work: &'a Work,
    pub batch: &'a [Draft],
}

pub struct ItemCtx<'a> {
    pub conn: &'a Connection,
    pub shelf: &'a Shelf,
    pub registry: &'a Registry,
    /// The work's assignments before this call.
    pub existing: &'a [Assignment],
    pub item: &'a mut Draft,
    /// The folder the lanes work in, when the room knows it.
    pub workspace: Option<&'a std::path::Path>,
}

pub struct FinishCtx<'a> {
    pub conn: &'a Connection,
    pub shelf: &'a Shelf,
    pub active: &'a Work,
    /// The Chief passed `ack_clerk_flags` to `group_finish`.
    pub acknowledged: bool,
    pub registry: &'a Registry,
}

pub struct DispatchCtx<'a> {
    pub conn: &'a Connection,
    pub shelf: &'a Shelf,
    pub registry: &'a Registry,
    pub work: &'a Work,
    pub lane_idle: &'a dyn Fn(&str) -> bool,
}

/// A `put_plan` call: the arguments, and what the plan is checked against.
pub struct PlanCtx<'a> {
    pub conn: &'a Connection,
    pub shelf: &'a Shelf,
    pub registry: &'a Registry,
    pub workspace: Option<&'a std::path::Path>,
    pub args: &'a Value,
    /// A check that writes nothing and returns the shelf record to put. The coordinator puts it
    /// outside the transaction, then calls again with `dry: false` to record the rest.
    pub dry: bool,
}

pub trait PresetPolicy: Send + Sync {
    fn id(&self) -> &'static str;

    // ---- kinds and routing ----
    fn kinds(&self) -> &[AssignmentKind];
    /// The roles that may take `kind`, from the manifest's `[routing]`.
    fn roles_for(&self, kind: AssignmentKind, registry: &Registry) -> Vec<String>;
    /// The refusal text when the role may not take `kind`, from `[messages]`.
    fn refusal(&self, kind: AssignmentKind, registry: &Registry) -> String;
    fn is_production(&self, kind: AssignmentKind) -> bool;
    fn may_reference(&self, kind: AssignmentKind) -> bool;
    /// Whether this kind changes code (and so waits for a hard checklist slot).
    fn writes_code(&self, kind: AssignmentKind) -> bool;
    fn specialists(&self) -> &[&'static str];

    /// Whether any kind writes code; a chat lane has no kind to look at.
    fn any_writes_code(&self) -> bool {
        self.kinds().iter().any(|k| self.writes_code(*k))
    }

    // ---- `group_delegate` seams, in the order they run ----
    fn check_goal(&self, c: &GoalCtx<'_>) -> R<GoalPlan>;
    fn queue_gate(&self, c: &BatchCtx<'_>) -> R<Gate>;
    fn check_first_batch(&self, work: &Work, batch: &[Draft]) -> R<()>;
    fn check_item(&self, c: &mut ItemCtx<'_>) -> R<()>;

    // ---- other coordinator seams ----
    /// Extra rules on a specialist's `group_task_complete`. `Err` is the gap to
    /// report (the coordinator counts it as a failed attempt).
    fn on_task_complete(&self, own: &Assignment, outcome: Outcome, refs: &[Reference], shelf: &Shelf) -> R<()>;
    /// A lane wrote to the shelf. The reason a claim was not queued, if any.
    #[allow(clippy::too_many_arguments)]
    fn on_publish(
        &self,
        conn: &Connection,
        shelf: &Shelf,
        work: &Work,
        avatar: &str,
        assignment_id: &str,
        tool: &str,
        args: &Value,
    ) -> R<Option<String>>;
    fn assert_finishable(&self, c: &FinishCtx<'_>) -> R<()>;
    /// Effects the reconciler applies after its pass (reviews, hand-overs).
    fn dispatch(&self, c: &DispatchCtx<'_>) -> R<Vec<Effect>>;

    // ---- clerk ----
    fn audit(&self, input: &AuditInput<'_>) -> R<Vec<Finding>>;
    /// The roles the clerk may flag.
    fn clerk_flag_roles(&self) -> &[&'static str];

    // ---- world ----
    /// Whether claims get a program proof check (the oracle).
    fn oracle(&self) -> bool;
    fn host(&self) -> GitMode;
    fn browse(&self, shelf: &Shelf) -> Browse;
    fn gate_counts(&self, items: &[ShelfEntry]) -> gate::Counts;

    // ---- checklist ----
    /// The slots this policy declares. Empty for a policy with no checklist,
    /// which then never creates the checklist table.
    fn checklist(&self) -> &[SlotDecl];

    // ---- the swarm seams (defaults: a policy with no git or plan opts in) ----
    /// Create the policy's own tables. Called once when the coordinator takes the policy.
    fn migrate(&self, _conn: &Connection) -> R<()> {
        Ok(())
    }
    /// The chief's plan, checked and recorded. Refused by every policy that takes none.
    fn put_plan(&self, _c: &PlanCtx<'_>) -> R<(Value, Vec<Effect>)> {
        Err("This room takes no plan.".to_string())
    }
    /// Checked before a lane's shelf write lands. `Err` is the refusal the lane reads.
    fn pre_publish(&self, _conn: &Connection, _work: &Work, _avatar: &str, _assignment_id: &str, _tool: &str, _args: &Value) -> R<()> {
        Ok(())
    }
    /// A daemon git op finished: settle its journal row and advance its task.
    fn git_done(&self, _conn: &Connection, _shelf: &Shelf, _registry: &Registry, _op_id: &str, _result: &Result<Value, String>) -> R<Vec<Effect>> {
        Ok(Vec::new())
    }
    /// Settle the write-ahead journal after a crash, before the first reconcile.
    fn recover(&self, _conn: &Connection, _shelf: &Shelf, _registry: &Registry) -> R<Vec<Effect>> {
        Ok(Vec::new())
    }
    /// Where a lane's tools are rooted now (a coder's own worktree). Asked on every tool call.
    fn lane_root(&self, _conn: &Connection, _registry: &Registry, _avatar: &str) -> crate::room::ultra::LaneRoot {
        crate::room::ultra::LaneRoot::Primary
    }
    /// Whether a running lane of `kind` counts against `parallel_code`.
    fn counts_as_code(&self, kind: AssignmentKind) -> bool {
        self.writes_code(kind)
    }
    /// What to add to the chief's prompt for the state the room is in now. Rendered at every chief run.
    fn chief_addon(&self, _conn: &Connection, _registry: &Registry) -> Option<String> {
        None
    }
    /// What this preset's tasks add to the wake decision (a blocked task, a task still testing).
    /// Empty for a preset without tasks: its batches then classify by their assignments alone.
    fn task_signals(&self, _conn: &Connection, _work: &Work) -> R<crate::room::transition::TaskSignals> {
        Ok(Default::default())
    }
    /// The chief's task-aware part of `group_status`: every task, or with `task` that one's history.
    /// `None` for a preset without tasks, whose status stays as it is.
    fn task_status(&self, _conn: &Connection, _shelf: &Shelf, _task: Option<&str>) -> R<Option<Value>> {
        Ok(None)
    }
    /// The chief's `task_retry`. Refused by every policy that has no tasks to retry.
    fn task_retry(&self, _conn: &Connection, _args: &Value) -> R<crate::room::ultra::chief_retry::ChiefRetry> {
        Err("This room has no tasks to retry.".to_string())
    }
    /// Whether a chat lane may never write (ultracode: nothing touches the user's branch).
    fn chat_lanes_read_only(&self) -> bool {
        false
    }

    // ---- per-call lane rules (defaults: none, so a policy opts in) ----
    /// Whether a work lane running `kind` may not change files or run commands,
    /// whatever the checklist says. Asked on every tool call.
    fn read_only_kind(&self, _kind: AssignmentKind) -> bool {
        false
    }
    /// Whether this policy only keeps code lanes apart through `owned_paths`
    /// (casual): then more than one running code lane without that confinement
    /// would be unsafe, whatever the admission limit says.
    fn serial_code_unless_confined(&self) -> bool {
        false
    }
    /// Whether code lanes are confined to their `owned_paths` under this registry.
    fn confines_writes(&self, _registry: &Registry) -> bool {
        false
    }
}

type PolicyFactory = fn() -> Arc<dyn PresetPolicy>;

/// Every compiled policy, by `workflow` id.
const POLICIES: &[(&str, PolicyFactory)] = &[
    ("security", || Arc::new(security::SecurityPolicy)),
    ("casual", || Arc::new(casual::CasualPolicy)),
    ("ultracode", || Arc::new(ultracode::UltracodePolicy)),
];

/// The workflow ids a manifest may name. The manifest check and [`resolve`]
/// read the same table, so they cannot disagree.
pub const WORKFLOW_IDS: &[&str] = &["security", "casual", "ultracode"];

/// The policy for a manifest's `workflow`. An unknown id is a hard error.
pub fn resolve(workflow: &str) -> R<Arc<dyn PresetPolicy>> {
    POLICIES
        .iter()
        .find(|(id, _)| *id == workflow)
        .map(|(_, make)| make())
        .ok_or_else(|| format!("unknown workflow '{workflow}'"))
}
