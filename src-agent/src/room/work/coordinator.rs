//! The Chief's tools (`group_delegate`, `group_status`, `group_nudge`,
//! `group_finish`) and the specialists' `group_task_complete`.
//!
//! Ported from Orpheus `groupWorkTool`. Each call runs in one transaction. The
//! coordinator decides and records; anything that must happen in the world
//! (start a lane, steer one, post a message) comes back as an [`Effect`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use super::effects::{Audience, Effect};
use super::goals::append_goal;
use super::model::{Assignment, ReviewItem, Work};
#[allow(unused_imports)]
use super::model::ReviewStatus;
#[allow(unused_imports)]
use super::queue::enqueue_claim;
use super::queue::complete_review_queue;
use super::reconcile::{ReconcileOutcome, Reconciler};
use super::store::{self, new_id, WorkStore, R};
use crate::room::policy::{
    self, BatchCtx, DispatchCtx, Draft, FinishCtx, Gate, GoalCtx, ItemCtx, PresetPolicy,
};
use crate::room::registry::RegistryHandle;
use crate::room::shelf::Shelf;
use crate::room::transition::Observation;
use crate::room::types::{
    covers_references, same_references, validate_references, AssignmentKind, AssignmentStatus, Outcome, Reference, WorkStatus,
};

/// A specialist that fails `group_task_complete` this many times is told to stop calling it.
const COMPLETE_FAIL_LIMIT: u32 = 2;
#[allow(unused_imports)]
pub(crate) use crate::room::policy::security::SPECIALISTS;

/// Who is calling a tool.
#[derive(Debug, Clone, PartialEq)]
pub enum Caller {
    Chief,
    /// A specialist's work lane, running one assignment.
    Lane { avatar: String, assignment_id: String },
}

/// A tool result plus what the room must now do.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutcome {
    pub value: Value,
    pub effects: Vec<Effect>,
}

type Out = (Value, Vec<Effect>);

/// One assignment as the Chief asks for it; the policy owns the shape.
type AssignmentInput = Draft;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DelegateInput {
    goal_key: String,
    goal: String,
    dispatch_key: String,
    assignments: Vec<AssignmentInput>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompleteInput {
    assignment_id: Option<String>,
    result: String,
    outcome: Outcome,
    references: Vec<Reference>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FinishInput {
    report: String,
    /// The Chief has read the clerk's open flags (casual).
    #[serde(default)]
    ack_clerk_flags: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NudgeInput {
    avatar: String,
    note: Option<String>,
}

fn parse<T: DeserializeOwned>(args: &Value) -> R<T> {
    serde_json::from_value(args.clone()).map_err(|e| format!("invalid arguments: {e}"))
}

fn len_between(name: &str, s: &str, max: usize) -> R<()> {
    let n = s.chars().count();
    if n == 0 || n > max {
        return Err(format!("{name} must be 1..{max} chars"));
    }
    Ok(())
}

fn validate_delegate(input: &DelegateInput) -> R<()> {
    len_between("goal_key", &input.goal_key, 128)?;
    len_between("goal", &input.goal, 20_000)?;
    len_between("dispatch_key", &input.dispatch_key, 128)?;
    if input.assignments.is_empty() || input.assignments.len() > 32 {
        return Err("assignments must have 1..32 entries".to_string());
    }
    for a in &input.assignments {
        len_between("prompt", &a.prompt, 20_000)?;
        if let Some(refs) = &a.references {
            validate_references(refs)?;
        }
    }
    Ok(())
}

pub struct Coordinator {
    store: WorkStore,
    shelf: Arc<Shelf>,
    registry: Arc<RegistryHandle>,
    complete_fails: Mutex<HashMap<String, u32>>,
    lane_settled: Box<dyn Fn(&str) -> bool + Send + Sync>,
    policy: Arc<dyn PresetPolicy>,
    /// The folder the lanes work in. The room daemon reads its git state (never writes it).
    workspace: Option<std::path::PathBuf>,
    /// Where the swarm's git runs (ultracode). `None` for a policy with no daemon git.
    room_git: Option<crate::room::git::RoomGit>,
    /// Where the lanes keep their conversations, so the next goal's overlay can count them.
    lanes_dir: Mutex<Option<std::path::PathBuf>>,
    /// The admission gauge the room actor publishes; empty until it does (and in tests).
    admission: crate::room::actor::admission::SharedAdmission,
}

impl Coordinator {
    /// A coordinator under the security policy; [`with_policy`](Self::with_policy)
    /// picks another.
    pub fn new(store: WorkStore, shelf: Arc<Shelf>, registry: Arc<RegistryHandle>) -> Self {
        Self {
            store,
            shelf,
            registry,
            complete_fails: Mutex::new(HashMap::new()),
            lane_settled: Box::new(|_| true),
            policy: Arc::new(policy::security::SecurityPolicy),
            workspace: None,
            room_git: None,
            lanes_dir: Mutex::new(None),
            admission: Default::default(),
        }
    }

    /// The gauge the room actor writes and `group_status` reads.
    pub fn admission(&self) -> crate::room::actor::admission::SharedAdmission {
        Arc::clone(&self.admission)
    }

    fn admission_view(&self) -> crate::room::actor::admission::AdmissionView {
        self.admission.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Tell the coordinator where the lanes' conversations live (the actor does, when it starts).
    pub fn set_lanes_dir(&self, dir: Option<std::path::PathBuf>) {
        *self.lanes_dir.lock().unwrap_or_else(|e| e.into_inner()) = dir;
    }

    /// Tell a policy that runs git where it works: the folder, the repos in it, the room id and the worktrees
    /// folder. Recorded in the database so the stepper needs only the connection. Other policies ignore it.
    /// The first root, room id and worktrees folder a room recorded are kept: rewriting them would orphan this
    /// room's worktrees and branches from the wipe, and a later open that cannot read git still finds where the
    /// work is. Repos are merged: new ones appear, one no longer found is marked missing, none is forgotten.
    pub fn with_room_git(mut self, room: Option<crate::room::git::RoomGit>) -> Self {
        if !matches!(self.policy.host(), crate::room::policy::GitMode::Daemon) {
            return self;
        }
        let recorded = self
            .store
            .with_tx(|conn| {
                self.policy.migrate(conn)?;
                if let Some(room) = &room {
                    crate::room::ultra::write_room(conn, room)?;
                }
                Ok(crate::room::ultra::room_of(conn))
            })
            .ok()
            .flatten();
        self.room_git = recorded.or(room);
        self
    }

    /// [`with_room_git`](Self::with_room_git) for a room with the one repo `.`.
    pub fn with_git_env(self, env: Option<crate::room::git::GitEnv>) -> Self {
        self.with_room_git(env.map(crate::room::git::RoomGit::single))
    }

    /// Where the swarm's git runs: `Some` for a room that has a swarm, even with no repo in it.
    pub fn room_git(&self) -> Option<&crate::room::git::RoomGit> {
        self.room_git.as_ref()
    }

    /// The room's first repo: the one repo of a room opened inside a repo.
    pub fn git_env(&self) -> Option<&crate::room::git::GitEnv> {
        self.room_git.as_ref()?.first()
    }

    /// The folder the lanes work in, for the branch check and the candidate list.
    pub fn with_workspace(mut self, workspace: Option<std::path::PathBuf>) -> Self {
        self.workspace = workspace;
        self
    }

    pub fn workspace(&self) -> Option<&std::path::Path> {
        self.workspace.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn shelf_for_tests(&self) -> Arc<Shelf> {
        Arc::clone(&self.shelf)
    }

    #[cfg(test)]
    pub(crate) fn registry_for_tests(&self) -> Arc<crate::room::registry::Registry> {
        self.registry.current()
    }

    /// Tell the coordinator whether an avatar's lane is provably idle. A retry of
    /// uncertain work waits until it is.
    pub fn with_lane_settled(mut self, f: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        self.lane_settled = Box::new(f);
        self
    }

    /// Run the room under `policy`. A policy that declares checklist slots gets
    /// its table and one empty row per slot; one that declares none leaves the
    /// database as it was.
    pub fn with_policy(mut self, policy: Arc<dyn PresetPolicy>) -> Self {
        if !policy.checklist().is_empty() {
            let slots = policy.checklist().to_vec();
            // A failure here would surface again at the first gate read, which refuses.
            let _ = self.store.with_tx(|conn| policy::checklist::migrate(conn, &slots));
        }
        let _ = self.store.with_tx(|conn| policy.migrate(conn));
        self.policy = policy;
        self
    }

    /// The policy this room runs under; the clerk, actor and router read it here.
    pub fn policy(&self) -> Arc<dyn PresetPolicy> {
        Arc::clone(&self.policy)
    }

    /// The refusal a code-writing action gets now, or `None`. The slot is read
    /// here, at the moment of action: with `conn` (inside a transaction) or, when
    /// `None`, in a transaction of its own. A policy that has no kind writing
    /// code or no hard slot never reads anything.
    pub fn checklist_refusal(&self, conn: Option<&Connection>, kinds: &[AssignmentKind]) -> Option<String> {
        if !kinds.iter().any(|k| self.policy.writes_code(*k)) {
            return None;
        }
        self.slot_refusal(conn)
    }

    /// The same check for a chat lane's write tool, which has no assignment kind.
    pub fn chat_write_refusal(&self) -> Option<String> {
        if !self.policy.any_writes_code() {
            return None;
        }
        self.slot_refusal(None)
    }

    fn slot_refusal(&self, conn: Option<&Connection>) -> Option<String> {
        let slots = self.policy.checklist();
        if !slots.iter().any(|s| s.hard) {
            return None;
        }
        match conn {
            Some(conn) => policy::checklist::refusal(conn, slots),
            None => self.store.with_tx(|c| Ok(policy::checklist::refusal(c, slots))).unwrap_or_else(|_| Some(policy::checklist::REFUSAL.to_string())),
        }
    }

    fn cancel_unstarted_code(&self, conn: &Connection, started: &dyn Fn(&str) -> bool) -> R<()> {
        if let Some(work) = store::active_work(conn)? {
            for a in work.assignments.iter().filter(|a| self.policy.writes_code(a.kind) && a.status == AssignmentStatus::Queued && !started(&a.id)) {
                store::cancel_assignment(conn, &a.id, policy::checklist::GOAL_CLEARED)?;
            }
        }
        Ok(())
    }

    /// The target was cleared: cancel the code assignments that have not started.
    pub fn cancel_queued_code(&self, started: &dyn Fn(&str) -> bool) {
        let _ = self.store.with_tx(|conn| self.cancel_unstarted_code(conn, started));
    }

    /// Whether the store still holds this assignment as one that may start. An
    /// unknown id counts as pending: only a known settled or cancelled one is refused.
    pub fn assignment_pending(&self, id: &str) -> bool {
        self.active_work()
            .and_then(|w| w.assignments.into_iter().find(|a| a.id == id))
            .is_none_or(|a| a.status.is_pending())
    }

    /// The checklist as the clients show it. Empty for a policy with no slots.
    pub fn checklist_views(&self) -> Vec<policy::target::SlotView> {
        let slots = self.policy.checklist();
        if slots.is_empty() {
            return Vec::new();
        }
        self.store.with_tx(|c| Ok(policy::target::views(c, slots))).unwrap_or_default()
    }

    /// The user's answer to the target card. Only a user frame reaches this; no
    /// model tool does. Only a policy with a hard target slot (ultracode) takes it.
    pub fn set_target(&self, target: policy::target::Target, confirm_default_branch: bool) -> Result<policy::target::Target, String> {
        if !self.policy.checklist().iter().any(|s| s.id == policy::target::SLOT && s.hard) {
            return Err("This room has no target branch.".to_string());
        }
        if !matches!(target.kind.as_str(), "branch" | "new" | "workspace") {
            return Err(format!("Unknown target kind '{}': use branch, new or workspace.", target.kind));
        }
        // The older frame speaks of one repo. With several repos, or a previous goal to clean up, the user
        // confirms the goal in the terminal.
        if let Some(room) = self.room_now() {
            let one = room.repos.len() == 1 && room.repos.contains_key(crate::room::git::DOT);
            let settled = self.store.with_tx(|c| Ok(crate::room::ultra::goal::state(c) == crate::room::ultra::goal::GoalState::Settled)).unwrap_or(false);
            if !one || settled {
                return Err(format!(
                    "This room has {} repos (or a previous goal to clean up): confirm the goal in the terminal.",
                    room.repos.len()
                ));
            }
        }
        let name = target.name.clone().unwrap_or_default();
        if target.kind != "workspace" && name.trim().is_empty() {
            return Err("A branch target needs a name.".to_string());
        }
        let ws = self.workspace.as_deref();
        let mut base_sha = None;
        // A swarm works in worktrees, so any branch may be the target; its tip is the plan's base.
        {
            if let Some(ws) = ws.filter(|w| crate::gitx::is_repo(w)) {
                match target.kind.as_str() {
                    "branch" => {
                        base_sha = crate::gitx::rev_parse(ws, &name);
                        if base_sha.is_none() {
                            return Err(format!("There is no branch called {name}. Pick an existing branch, or a new one from a commit."));
                        }
                        if !confirm_default_branch && crate::gitx::default_branch(ws).as_deref() == Some(name.as_str()) {
                            return Err(format!("{name} is your default branch. Confirm it to use it as the target."));
                        }
                    }
                    "new" => {
                        let from = target.from.clone().unwrap_or_default();
                        base_sha = crate::gitx::rev_parse(ws, &from);
                        if base_sha.is_none() {
                            return Err(format!("A new branch needs a commit to start from; '{from}' is not one."));
                        }
                        if crate::gitx::list_heads(ws).contains(&name) {
                            return Err(format!("{name} already exists: pick it as an existing branch instead."));
                        }
                    }
                    _ => {}
                }
            }
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        self.store.with_tx(|conn| {
            if policy::target::locked_by(conn).is_some() {
                let holding = policy::target::value(conn).and_then(|v| v.name).unwrap_or_else(|| "the workspace".to_string());
                return Err(crate::room::ultra::goal::goal_locked(&holding));
            }
            policy::target::set(conn, &target, base_sha.as_deref(), now)?;
            // A new goal starts not settled: an old land or drop does not carry over.
            crate::room::ultra::goal::begin(conn)?;
            Ok(())
        })?;
        Ok(target)
    }

    /// Empty the slot at the user's request. Refused while a goal holds code work.
    pub fn clear_target(&self) -> Result<(), String> {
        if self.policy.checklist().is_empty() {
            return Err("This room has no target branch.".to_string());
        }
        self.store.with_tx(|conn| {
            if policy::target::locked_by(conn).is_some() {
                let holding = policy::target::value(conn).and_then(|v| v.name).unwrap_or_else(|| "the workspace".to_string());
                return Err(crate::room::ultra::goal::goal_locked(&holding));
            }
            policy::target::clear(conn)
        })
    }

    /// What the target card shows: the checked-out branch and the local ones.
    pub fn target_ask(&self, reason: &str) -> policy::target::Ask {
        let mut ask = policy::target::Ask { reason: reason.to_string(), repo: true, ..Default::default() };
        match self.workspace.as_deref() {
            None => ask.repo = false,
            Some(ws) => match crate::gitx::current_branch(ws) {
                None => ask.repo = false,
                Some(crate::gitx::Head::Branch(name)) => ask.current = name,
                Some(crate::gitx::Head::Detached(sha)) => ask.detached = Some(sha),
            },
        }
        if let (true, Some(ws)) = (ask.repo, self.workspace.as_deref()) {
            ask.default_branch = crate::gitx::default_branch(ws).unwrap_or_default();
            ask.candidates = crate::gitx::list_heads(ws).into_iter().take(64).collect();
        }
        ask
    }

    /// The room's repos as the database knows them now (the repos a `git init` added show up here).
    pub fn room_now(&self) -> Option<crate::room::git::RoomGit> {
        self.room_git.as_ref()?;
        self.store.with_tx(|c| Ok(crate::room::ultra::room_of(c))).ok().flatten().or_else(|| self.room_git.clone())
    }

    /// What the goal overlay shows for `draft`, from git as it is now. A fresh token is the caller's to add.
    pub fn goal_preview(&self, draft: &crate::room::ultra::goal::GoalDraft) -> crate::room::ultra::goal::GoalPreview {
        let Some(room) = self.room_now() else {
            return crate::room::ultra::goal::GoalPreview { branch: draft.branch.clone(), refusal: crate::room::ultra::NO_REPOS.to_string(), ..Default::default() };
        };
        let lanes_dir = self.lanes_dir.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let foot = crate::room::ultra::goal::Foot { lanes_dir: lanes_dir.as_deref(), shelf: Some(self.shelf.as_ref()) };
        self.store.with_tx(|c| Ok(crate::room::ultra::goal::preview(c, &room, draft, foot))).unwrap_or_default()
    }

    // ---- a new goal over a previous one (M16 §9) ----

    /// The user's yes when the previous goal has a footprint: check the draft against git again and, in one
    /// transaction, keep it as `pending_new_goal` and hold the team. Nothing is deleted yet.
    pub fn new_goal_begin(&self, draft: &crate::room::ultra::goal::GoalDraft, confirm_default_branch: bool) -> Result<(), String> {
        if !self.policy.checklist().iter().any(|s| s.id == policy::target::SLOT && s.hard) {
            return Err("This room has no goals.".to_string());
        }
        let room = self.room_now().ok_or_else(|| crate::room::ultra::NO_REPOS.to_string())?;
        self.store.with_tx(|conn| {
            let goal = crate::room::ultra::goal::checked(conn, &room, draft, confirm_default_branch)?;
            crate::room::ultra::goal::begin_new_goal(conn, &crate::room::ultra::goal::PendingNewGoal::of(draft, &goal))
        })
    }

    /// The new goal waiting for its cleanup, if the room is part-way through one.
    pub fn pending_new_goal(&self) -> Option<crate::room::ultra::goal::PendingNewGoal> {
        self.store.with_tx(|c| Ok(crate::room::ultra::goal::pending_new_goal(c))).ok().flatten()
    }

    /// Journal one cleanup op per repo of the room (idempotent) and return the ones not yet run. A failed
    /// op is journaled again, so a retry runs it once more.
    pub fn new_goal_cleanup_effects(&self, retry_failed: bool) -> Vec<Effect> {
        let Some(room) = self.room_now() else { return Vec::new() };
        self.store
            .with_tx(|conn| {
                let seq = crate::room::ultra::goal::goal_seq(conn);
                let mut fx = Vec::new();
                for (id, env) in &room.repos {
                    let op = crate::room::git::GitOp {
                        op_id: crate::room::ultra::goal::cleanup_op_id(seq, id),
                        kind: crate::room::git::GitKind::CleanupGoal,
                        args: json!({}),
                    }
                    .in_repo(id);
                    // A repo with nothing of this goal in it needs no git step (its journal row, if any, stays).
                    let (worktrees, branches) = crate::room::ultra::goal::repo_footprint(env);
                    if worktrees.is_empty() && branches.is_empty() && crate::room::git::journal::state_of(conn, &op.op_id).is_none() {
                        continue;
                    }
                    if retry_failed && crate::room::git::journal::state_of(conn, &op.op_id).as_deref() == Some(crate::room::git::journal::FAILED) {
                        conn.execute("DELETE FROM ultra_git_ops WHERE op_id = ?1", [&op.op_id]).map_err(|e| e.to_string())?;
                    }
                    if crate::room::git::journal::insert_intent(conn, &op)? {
                        fx.push(Effect::Git(op));
                    }
                }
                Ok(fx)
            })
            .unwrap_or_default()
    }

    pub fn new_goal_progress(&self) -> crate::room::ultra::goal::CleanupProgress {
        self.store.with_tx(crate::room::ultra::goal::cleanup_progress).unwrap_or(crate::room::ultra::goal::CleanupProgress::Waiting)
    }

    /// Every repo is clean: empty the old goal's tables and fill the slot with the new goal, in one
    /// transaction.
    pub fn new_goal_reset(&self) -> Result<policy::target::GoalTarget, String> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        self.store.with_tx(|conn| {
            let pending = crate::room::ultra::goal::pending_new_goal(conn).ok_or_else(|| "There is no new goal waiting.".to_string())?;
            let goal = pending.target();
            crate::room::ultra::goal::reset_tables(conn, &goal, now)?;
            Ok(goal)
        })
    }

    /// Keep the proposal the user has not answered, so `/target` reopens it prefilled.
    pub fn save_goal_draft(&self, draft: &crate::room::ultra::goal::GoalDraft) {
        let _ = self.store.with_tx(|c| crate::room::ultra::goal::save_draft(c, draft));
    }

    pub fn forget_goal_draft(&self) {
        let _ = self.store.with_tx(crate::room::ultra::goal::forget_draft);
    }

    /// The cleanup of the previous goal failed for good: give the new goal up. It stops being pending and
    /// the team is no longer held; the user confirms again to try once more.
    pub fn new_goal_abandon(&self) {
        let _ = self.store.with_tx(|c| {
            crate::room::ultra::store::meta_del(c, crate::room::ultra::goal::META_PENDING_NEW_GOAL)?;
            crate::room::ultra::store::meta_del(c, "hold:goal")
        });
    }

    /// The draft `/target` opens: the proposal not yet answered, else the goal now in the slot, else the one
    /// repo (on its checked-out branch).
    pub fn goal_draft_now(&self) -> crate::room::ultra::goal::GoalDraft {
        if let Some(saved) = self.store.with_tx(|c| Ok(crate::room::ultra::goal::saved_draft(c))).ok().flatten() {
            return saved;
        }
        let room = self.room_now();
        let current = self.store.with_tx(|c| Ok(policy::target::goal_of(c))).ok().flatten();
        if let Some(goal) = current {
            return crate::room::ultra::goal::GoalDraft { branch: goal.branch, scope: goal.scope, ..Default::default() };
        }
        let Some(room) = room else { return Default::default() };
        let mut draft = crate::room::ultra::goal::GoalDraft::default();
        if room.repos.len() == 1 {
            if let Some((id, env)) = room.repos.iter().next() {
                draft.scope = vec![id.clone()];
                if let Some(crate::gitx::Head::Branch(name)) = crate::gitx::current_branch(&env.repo) {
                    draft.branch = name;
                }
            }
        }
        draft
    }

    /// The user's yes to a goal overlay. The draft is checked against git again here, so the slot holds
    /// what the daemon saw now. `Err` is the refusal, in the user's words, with nothing written.
    pub fn set_goal(&self, draft: &crate::room::ultra::goal::GoalDraft, confirm_default_branch: bool) -> Result<policy::target::GoalTarget, String> {
        if !self.policy.checklist().iter().any(|s| s.id == policy::target::SLOT && s.hard) {
            return Err("This room has no goals.".to_string());
        }
        let room = self.room_now().ok_or_else(|| crate::room::ultra::NO_REPOS.to_string())?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        self.store.with_tx(|conn| {
            let goal = crate::room::ultra::goal::checked(conn, &room, draft, confirm_default_branch)?;
            policy::target::set_goal(conn, &goal, now)?;
            crate::room::ultra::goal::begin(conn)?;
            Ok(goal)
        })
    }

    /// The chief empties the slot. Allowed whenever no goal work is in flight; nothing is cleaned.
    pub fn clear_goal_by_chief(&self) -> Result<(), String> {
        if self.policy.checklist().is_empty() {
            return Err("This room has no goals.".to_string());
        }
        self.store.with_tx(|conn| {
            if crate::room::ultra::goal::state(conn) == crate::room::ultra::goal::GoalState::InFlight {
                let branch = policy::target::goal_of(conn).map(|g| g.branch).unwrap_or_default();
                return Err(crate::room::ultra::goal::goal_locked(&branch));
            }
            policy::target::clear(conn)
        })
    }

    /// The refusal text while a goal has work in flight, else `None`.
    pub fn goal_locked(&self) -> Option<String> {
        self.store
            .with_tx(|c| {
                Ok((crate::room::ultra::goal::state(c) == crate::room::ultra::goal::GoalState::InFlight)
                    .then(|| crate::room::ultra::goal::goal_locked(&policy::target::goal_of(c).map(|g| g.branch).unwrap_or_default())))
            })
            .ok()
            .flatten()
    }

    /// Whether the chief's chat lane may run git in bash now: an ultracode room with no goal in flight.
    pub fn chief_git_allowed(&self) -> bool {
        self.room_git.is_some() && self.store.with_tx(|c| Ok(crate::room::ultra::goal::state(c) != crate::room::ultra::goal::GoalState::InFlight)).unwrap_or(false)
    }

    /// The add-on to the chief's prompt for the goal's state. Empty for a policy with none.
    pub fn chief_addon(&self) -> String {
        let registry = self.registry.current();
        self.store.with_tx(|c| Ok(self.policy.chief_addon(c, &registry))).ok().flatten().unwrap_or_default()
    }

    /// Look for repos again below the root (after a `git init`) and record the new ones. Nothing changes
    /// for a room opened inside a repo.
    pub fn rediscover(&self) -> Result<usize, String> {
        let Some(cur) = self.room_now() else { return Err(crate::room::ultra::NO_REPOS.to_string()) };
        if cur.repos.contains_key(crate::room::git::DOT) {
            return Ok(cur.repos.len());
        }
        let mut room = crate::room::git::RoomGit::empty(cur.root.clone(), cur.room8.clone(), cur.worktrees_dir.clone());
        match crate::gitx::run_ok(&cur.root, &["rev-parse", "--show-toplevel"]).map(|t| t.trim().to_string()).ok().filter(|t| !t.is_empty()) {
            // The root itself became a repo: the room is now opened inside one.
            Some(top) => room = room.with_repo(crate::room::git::DOT, std::path::PathBuf::from(top)),
            None => {
                for (id, path) in crate::room::git::discover::discover_repos(&cur.root).repos {
                    room = room.with_repo(&id, path);
                }
            }
        }
        self.store.with_tx(|conn| {
            crate::room::ultra::write_room(conn, &room)?;
            Ok(crate::room::ultra::room_of(conn).map_or(0, |r| r.repos.len()))
        })
    }

    /// A refusal for a work lane's write, edit, delete or bash call, from what its
    /// assignment is: an investigation only reads, and a coder confined to its
    /// `owned_paths` stays inside them. `None` lets the call through.
    pub fn lane_write_refusal(&self, assignment_id: &str, tool: &str, args: &Value) -> Option<String> {
        if !policy::checklist::WRITE_TOOLS.contains(&tool) {
            return None;
        }
        let found = self
            .store
            .with_tx(|conn| {
                let Some(work) = store::active_work(conn)? else { return Ok(None) };
                let Some(a) = work.assignments.into_iter().find(|a| a.id == assignment_id) else { return Ok(None) };
                let owned = policy::paths::of(conn, &a.id);
                Ok(Some((a, owned)))
            })
            .ok()
            .flatten()?;
        let (assignment, owned) = found;
        if self.policy.read_only_kind(assignment.kind) {
            return Some(policy::casual::READ_ONLY_REFUSAL.to_string());
        }
        let registry = self.registry.current();
        if tool != "bash" && !owned.is_empty() && self.policy.confines_writes(&registry) {
            let path = args.get("path").and_then(Value::as_str)?;
            if !policy::paths::covers(&owned, path, self.workspace.as_deref()) {
                return Some(format!("Refused: {} owns {} only", assignment.avatar, owned.join(", ")));
            }
        }
        None
    }

    /// What a chat lane's write is refused with when the policy keeps chat lanes read-only.
    pub fn chat_lane_refusal(&self) -> Option<String> {
        self.policy.chat_lanes_read_only().then(|| policy::ultracode::CHAT_REFUSAL.to_string())
    }

    /// The chief's plan (`put_plan`). It is checked and recorded in one transaction; a refusal
    /// writes nothing, and the journal row for the integration branch exists only on success.
    pub fn put_plan(&self, args: &Value) -> ToolOutcome {
        let registry = self.registry.current();
        let run = |dry: bool| {
            self.store.with_tx(|conn| {
                self.policy.put_plan(&policy::PlanCtx { conn, shelf: &self.shelf, registry: &registry, workspace: self.workspace.as_deref(), args, dry })
            })
        };
        // Check without writing, put the plan record (a stale revision fails the call whole), then
        // record the rows and the journal intent in one transaction.
        let result = run(true).and_then(|(record, _)| {
            self.shelf.call("put_plan", &record).map_err(|e| e.0)?;
            run(false)
        });
        match result {
            Ok((value, effects)) => ToolOutcome { value, effects },
            Err(error) => ToolOutcome { value: json!({ "error": error }), effects: Vec::new() },
        }
    }

    /// The check before a lane's shelf write lands. `Some` is the refusal the lane reads.
    pub fn pre_publish(&self, avatar: &str, assignment_id: &str, tool: &str, args: &Value) -> Option<String> {
        self.store
            .with_tx(|conn| {
                let Some(work) = store::active_work(conn)? else { return Ok(None) };
                Ok(self.policy.pre_publish(conn, &work, avatar, assignment_id, tool, args).err())
            })
            .unwrap_or(None)
    }

    /// A daemon git op finished. Settles the journal and moves its task on.
    pub fn git_done(&self, op_id: &str, result: &Result<Value, String>) -> Vec<Effect> {
        let registry = self.registry.current();
        let effects = self.store.with_tx(|conn| self.policy.git_done(conn, &self.shelf, &registry, op_id, result)).unwrap_or_default();
        if self.room_git.is_some() {
            crate::room::ultra::flush_outbox(&self.store, &self.shelf);
        }
        effects
    }

    /// The user's yes to the land prompt: journal a `Land` and return its Effect. `Err` is the refusal, in
    /// the user's words, with nothing written. `confirm_default_branch` is the separate yes for the
    /// repository's default branch.
    pub fn land(&self, confirm_default_branch: bool) -> Result<Vec<Effect>, String> {
        // The repos as the database knows them now: a `git init` after the room opened added one.
        let env = self.room_now().and_then(|r| r.first().cloned()).ok_or_else(|| crate::room::ultra::NO_REPOS.to_string())?;
        self.store.with_tx(|conn| crate::room::ultra::land::start(conn, &env, confirm_default_branch))
    }

    /// What the land prompt shows, or `None` when this room has nothing to land.
    pub fn land_summary(&self) -> Option<crate::room::ultra::land::Summary> {
        self.room_git.as_ref()?;
        self.store.with_tx(crate::room::ultra::land::summary).ok().flatten()
    }

    /// The key of the goal whose spend the swarm's tasks show: the goal that owns the first task (it may
    /// have finished), else the active one.
    pub fn spend_goal(&self) -> Option<String> {
        self.store
            .with_tx(|conn| {
                if let Some(t) = crate::room::ultra::store::all_tasks(conn)?.first() {
                    if let Some(w) = store::work_by_id(conn, &t.work_id)? {
                        return Ok(Some(w.key));
                    }
                }
                Ok(store::active_work(conn)?.map(|w| w.key))
            })
            .ok()
            .flatten()
    }

    /// The swarm picture for the status frame. `None` in a room with no daemon git.
    pub fn swarm_status(&self) -> Option<Box<crate::room::ultra::swarm::SwarmStatus>> {
        self.room_git.as_ref()?;
        let mut status = self.store.with_tx(crate::room::ultra::swarm::build).ok().flatten()?;
        status.resources = Some((&crate::room::heavy::resources()).into());
        Some(Box::new(status))
    }

    // ---- the user's inputs to the swarm (`/tasks`). User frames only: `call` has no arm for them. ----

    fn user_act(&self, action: &str, f: impl FnOnce(&Connection) -> R<crate::room::ultra::user::Outcome>) -> crate::room::ultra::user::Outcome {
        use crate::room::ultra::user::{Outcome, TaskActionResult};
        if self.room_git.is_none() {
            return Outcome { result: TaskActionResult::refused(action, "", "This room has no swarm."), ..Default::default() };
        }
        self.store.with_tx(f).unwrap_or_else(|e| Outcome { result: TaskActionResult::refused(action, "", e), ..Default::default() })
    }

    /// Hold (`on`) or resume one task.
    pub fn hold_task(&self, id: &str, on: bool) -> crate::room::ultra::user::TaskActionResult {
        let action = if on { "hold" } else { "resume" };
        self.user_act(action, |c| Ok(crate::room::ultra::user::Outcome { result: crate::room::ultra::user::hold_task(c, id, on)?, ..Default::default() })).result
    }

    /// Hold (`on`) or resume the whole goal.
    pub fn hold_goal(&self, on: bool) -> crate::room::ultra::user::TaskActionResult {
        let action = if on { "hold_goal" } else { "resume_goal" };
        self.user_act(action, |c| Ok(crate::room::ultra::user::Outcome { result: crate::room::ultra::user::hold_goal(c, on)?, ..Default::default() })).result
    }

    pub fn drop_task(&self, id: &str, reason: &str) -> crate::room::ultra::user::Outcome {
        self.user_act("drop", |c| crate::room::ultra::user::drop_task(c, id, reason))
    }

    pub fn drop_goal(&self, reason: &str) -> crate::room::ultra::user::Outcome {
        self.user_act("drop_goal", |c| crate::room::ultra::user::drop_goal(c, reason))
    }

    pub fn retry_task(&self, id: &str, note: &str) -> crate::room::ultra::user::Outcome {
        self.user_act("retry", |c| crate::room::ultra::user::retry_task(c, id, note))
    }

    /// What the user holds now.
    pub fn holds(&self) -> crate::room::ultra::user::Holds {
        if self.room_git.is_none() {
            return Default::default();
        }
        self.store.with_tx(crate::room::ultra::user::Holds::load).unwrap_or_default()
    }

    /// A task's frozen diff (`round` counts from 0; default the latest).
    pub fn task_diff(&self, id: &str, round: Option<usize>) -> crate::room::ultra::user::TaskDiffView {
        let fail = |error: String| crate::room::ultra::user::TaskDiffView { task: id.to_string(), error, ..Default::default() };
        if self.room_git.is_none() {
            return fail("This room has no swarm.".to_string());
        }
        self.store.with_tx(|c| crate::room::ultra::user::task_diff(c, &self.shelf, id, round)).unwrap_or_else(fail)
    }

    /// Why a task is where it is.
    pub fn task_why(&self, id: &str) -> crate::room::ultra::user::TaskWhyView {
        let fail = |error: String| crate::room::ultra::user::TaskWhyView { task: id.to_string(), error, ..Default::default() };
        if self.room_git.is_none() {
            return fail("This room has no swarm.".to_string());
        }
        self.store.with_tx(|c| crate::room::ultra::user::task_why(c, &self.shelf, id)).unwrap_or_else(fail)
    }

    /// The tasks of an ultracode room by id, for the `progress/` folder. Empty in any other room. Reads no history.
    pub fn progress_rows(&self) -> Vec<crate::room::ultra::progress::ProgressRow> {
        if self.room_git.is_none() {
            return Vec::new();
        }
        self.store.with_tx(crate::room::ultra::progress::rows).unwrap_or_default()
    }

    /// One task's timeline, built now from the room's records. `None` when the room has no swarm or no such task.
    pub fn progress_text(&self, id: &str) -> Option<String> {
        self.room_git.as_ref()?;
        self.store.with_tx(|c| crate::room::ultra::progress::render(c, &self.shelf, id)).ok().flatten()
    }

    /// The `progress/` entries a `shelf_find` query matches, as the finder shows them. Timelines are built only for a query.
    pub fn progress_hits(&self, query: &str) -> Vec<serde_json::Value> {
        if self.room_git.is_none() {
            return Vec::new();
        }
        let query = query.to_lowercase();
        let terms: Vec<&str> = query.split_whitespace().collect();
        let hits = self.store.with_tx(|c| {
            let rows = crate::room::ultra::progress::rows(c)?;
            Ok(rows.into_iter().filter(|r| crate::room::ultra::progress::matches(c, &self.shelf, r, &terms)).collect::<Vec<_>>())
        });
        hits.unwrap_or_default()
            .into_iter()
            .map(|r| serde_json::json!({ "type": "progress", "key": format!("{}{}", crate::room::ultra::progress::PREFIX, r.id), "title": r.title, "snippet": r.phase }))
            .collect()
    }

    /// What `/land` would do, from the same check the real land runs.
    pub fn land_dry_run(&self) -> Result<crate::room::ultra::land::DryRun, String> {
        if self.room_git.is_none() {
            return Err(crate::room::ultra::NO_REPOS.to_string());
        }
        self.store.with_tx(crate::room::ultra::land::dry_run)
    }

    /// Why the chief may not offer the land now (what is still open), or `None` when the goal is landable:
    /// every task integrated or dropped with at least one integrated, and nothing in flight.
    pub fn land_offer_refusal(&self) -> Option<String> {
        self.land_offer_state().0
    }

    /// The refusal for a land offer and a fingerprint of the tasks' phases: a change of either closes an open offer.
    pub fn land_offer_state(&self) -> (Option<String>, String) {
        if self.room_git.is_none() {
            return (Some(crate::room::ultra::NO_REPOS.to_string()), String::new());
        }
        let out = self.store.with_tx(|conn| {
            use crate::room::ultra::store::{self as st, phase};
            let tasks = st::all_tasks(conn)?;
            let key = tasks.iter().map(|t| format!("{}:{}", t.id, t.phase)).collect::<Vec<_>>().join(",");
            if crate::room::ultra::goal::settled_how(conn) == Some("landed") {
                return Ok((Some("This work is already landed.".to_string()), key));
            }
            let open: Vec<&str> = tasks.iter().filter(|t| !matches!(t.phase.as_str(), phase::INTEGRATED | phase::DROPPED)).map(|t| t.id.as_str()).collect();
            if !open.is_empty() {
                return Ok((Some(format!("The goal is not finished: {} still open ({}). Offer the land once every task is integrated or dropped.", open.len(), open.join(", "))), key));
            }
            Ok((crate::room::ultra::land::refusal(conn)?, key))
        });
        out.unwrap_or_else(|e| (Some(format!("could not read the goal: {e}")), String::new()))
    }

    /// The land prompt, or the refusal in the user's words.
    pub fn land_prompt(&self) -> Result<crate::room::ultra::land::Summary, String> {
        if self.room_git.is_none() {
            return Err(crate::room::ultra::NO_REPOS.to_string());
        }
        self.store.with_tx(|conn| {
            if let Some(why) = crate::room::ultra::land::refusal(conn)? {
                return Err(why);
            }
            crate::room::ultra::land::summary(conn)?.ok_or_else(|| "There is nothing to land.".to_string())
        })
    }

    /// Settle the journal after a crash. Runs before the first reconcile.
    pub fn recover(&self) -> Vec<Effect> {
        let registry = self.registry.current();
        self.store.with_tx(|conn| self.policy.recover(conn, &self.shelf, &registry)).unwrap_or_default()
    }

    /// Where an avatar's tools are rooted now. Read on every tool call.
    pub fn lane_root(&self, avatar: &str) -> crate::room::ultra::LaneRoot {
        if self.room_git.is_none() {
            return crate::room::ultra::LaneRoot::Primary;
        }
        let registry = self.registry.current();
        self.store
            .with_tx(|conn| Ok(self.policy.lane_root(conn, &registry, avatar)))
            .unwrap_or(crate::room::ultra::LaneRoot::Denied)
    }

    /// Mark a journal row failed when its Effect was dropped before it ran (the hard check).
    pub fn fail_git_op(&self, op_id: &str, why: &str) {
        let _ = self.store.with_tx(|conn| {
            use crate::room::git::{journal, GitKind};
            journal::settle(conn, op_id, journal::FAILED, why)?;
            // A lane that was being prepared goes back to the queue; nothing was started for it.
            if let Some(row) = journal::get(conn, op_id)?.filter(|r| r.op.kind == GitKind::PrepareLane) {
                crate::room::ultra::store::release(conn, row.op.arg("task"))?;
            }
            Ok(())
        });
    }

    /// A lane stopped at its spend limit: close its unfinished assignment as failed (a cancelled
    /// one would cancel the whole goal) and, for an ultracode code run, hand the task back to the
    /// queue with its branch and worktree kept. Returns the task id when one went back.
    pub fn requeue_for_budget(&self, assignment_id: &str, why: &str) -> Option<String> {
        let found = self.active_work().and_then(|w| w.assignments.into_iter().find(|a| a.id == assignment_id));
        self.store
            .with_tx(|conn| {
                let Some(a) = found else { return Ok(None) };
                // A lane that already submitted its result has nothing to hand back.
                if !a.status.is_pending() || a.status == crate::room::types::AssignmentStatus::Submitted || a.result.is_some() {
                    return Ok(None);
                }
                store::set_assignment_status(conn, assignment_id, crate::room::types::AssignmentStatus::Failed)?;
                let _ = why;
                match crate::room::ultra::task_of_key(&a.dispatch_key) {
                    Some(("code", task)) => {
                        let task = task.to_string();
                        crate::room::ultra::store::release(conn, &task)?;
                        Ok(Some(task))
                    }
                    _ => Ok(None),
                }
            })
            .ok()
            .flatten()
    }

    /// Cancel a queued assignment whose start was refused by the checklist.
    pub fn cancel_for_checklist(&self, assignment_id: &str, text: &str) {
        let _ = self.store.with_tx(|conn| store::cancel_assignment(conn, assignment_id, text));
    }

    pub fn store(&self) -> &WorkStore {
        &self.store
    }

    /// One reconciler pass: sync assignments from their lanes, start reviews and
    /// report hand-overs, then decide whether to wake the Chief. `lane_idle`
    /// says whether an avatar's lane is free to take new work.
    pub fn reconcile(
        &self,
        reconciler: &mut Reconciler,
        observe: impl Fn(&str) -> Observation,
        lane_idle: impl Fn(&str) -> bool,
        now_ms: u64,
    ) -> R<ReconcileOutcome> {
        let registry = self.registry.current();
        reconciler.tick_with_signals(
            &self.store,
            observe,
            now_ms,
            |conn, work| self.policy.dispatch(&DispatchCtx { conn, shelf: &self.shelf, registry: &registry, work, lane_idle: &lane_idle }),
            |conn, work| self.policy.task_signals(conn, work),
        )
    }

    /// A probe lane just wrote to the shelf. If it was a claim or its evidence,
    /// queue the claim for review now instead of waiting for the lane to end.
    /// Returns why the claim was not queued, so the lane can fix it.
    pub fn on_publish(&self, avatar: &str, assignment_id: &str, tool: &str, args: &Value) -> Option<String> {
        self.store
            .with_tx(|conn| {
                let Some(work) = store::active_work(conn)? else {
                    return Ok(None);
                };
                self.policy.on_publish(conn, &self.shelf, &work, avatar, assignment_id, tool, args)
            })
            .unwrap_or(None)
    }

    /// Run a coordinator tool. Failures come back as `{"error": "..."}` so the
    /// model can read and act on them.
    pub fn call(&self, caller: &Caller, tool: &str, args: &Value) -> ToolOutcome {
        match self.dispatch(caller, tool, args) {
            Ok((value, effects)) => ToolOutcome { value, effects },
            Err(error) => ToolOutcome { value: json!({ "error": error }), effects: Vec::new() },
        }
    }

    fn dispatch(&self, caller: &Caller, tool: &str, args: &Value) -> R<Out> {
        match tool {
            "group_status" => {
                let task = args.get("task").and_then(Value::as_str).map(str::to_string);
                self.store.with_tx(|c| self.status(c, task.as_deref()))
            }
            "task_retry" => {
                require_chief(caller, "Only the coordinator may retry a task")?;
                let retried = self.store.with_tx(|c| self.policy.task_retry(c, args))?;
                // The runs the retry closed are stopped at their turn boundary, like the user's retry does.
                let mut effects: Vec<Effect> = retried.closed.into_iter().map(|c| Effect::StopLane { assignment: c.assignment, avatar: c.avatar }).collect();
                effects.extend(retried.effects);
                Ok((retried.value, effects))
            }
            "group_nudge" => {
                require_chief(caller, "Only the coordinator may nudge")?;
                let input: NudgeInput = parse(args)?;
                self.store.with_tx(|c| self.nudge(c, input))
            }
            "group_delegate" => {
                require_chief(caller, "Only the coordinator may delegate")?;
                let input: DelegateInput = parse(args)?;
                validate_delegate(&input)?;
                self.store.with_tx(|c| self.delegate(c, input))
            }
            "group_task_complete" => {
                let input: CompleteInput = parse(args)?;
                self.store.with_tx(|c| self.task_complete(c, caller, input))
            }
            "group_finish" => {
                require_chief(caller, "Only the coordinator may finish")?;
                let input: FinishInput = parse(args)?;
                len_between("report", &input.report, 20_000)?;
                self.store.with_tx(|c| self.finish(c, input))
            }
            _ => Err(format!("unknown coordinator tool '{tool}'")),
        }
    }

    /// The active engagement with its assignments, for the clerk's audit and the
    /// reconciler's observation set. `None` when nothing is active.
    pub fn active_work(&self) -> Option<super::model::Work> {
        self.store.with_tx(store::active_work).ok().flatten()
    }

    /// Claims waiting for review in the active engagement, as (claim key, claim revision).
    /// The actor starts the proof check for these.
    pub fn queued_claims(&self) -> Vec<(String, u64)> {
        self.store
            .with_tx(|conn| {
                let Some(work) = store::active_work(conn)? else { return Ok(Vec::new()) };
                Ok(store::review_items(conn, &work.id)?
                    .into_iter()
                    .filter(|i| i.status == super::model::ReviewStatus::Queued)
                    .map(|i| (i.claim_key, i.claim_revision))
                    .collect())
            })
            .unwrap_or_default()
    }

    /// The active engagement's key, goal text and open trajectory goals, for the
    /// wake and check-in prompts. `None` when nothing is active.
    pub fn active_brief(&self) -> Option<(String, String, Vec<String>)> {
        let open = self.open_goals().unwrap_or_default();
        self.store
            .with_tx(|conn| Ok(store::active_work(conn)?.map(|w| (w.key, w.prompt))))
            .ok()
            .flatten()
            .map(|(key, prompt)| (key, prompt, open))
    }

    fn open_goals(&self) -> R<Vec<String>> {
        super::goals::open_goals_of(&self.shelf)
    }

    fn status(&self, conn: &Connection, task: Option<&str>) -> R<Out> {
        let active = store::active_work(conn)?;
        let queue: Vec<ReviewItem> = match &active {
            Some(w) => store::review_items(conn, &w.id)?,
            None => Vec::new(),
        };
        let work = match active {
            Some(w) => Some(w),
            None => store::latest_work(conn)?,
        };
        let load = crate::room::heavy::resources();
        let resources = json!({
            "slots": load.slots, "busy": load.busy, "waiting": load.waiting,
            "mem_available_gb": load.mem_available_gb, "events": load.events,
        });
        // A preset with tasks adds them to the answer and keeps the assignment prompts to their first line.
        let tasks = self.policy.task_status(conn, &self.shelf, task)?;
        let mut work = json!(work);
        if tasks.is_some() {
            crate::room::ultra::chief_view::cut_prompts(&mut work);
        }
        let view = self.admission_view();
        add_waiting(&mut work, &view);
        let mut status = json!({ "confirmationQueue": queue, "openGoals": self.open_goals()?, "work": work, "resources": resources });
        if view.published {
            status["limits"] = limits_json(&view);
        }
        if let (Some(extra), Some(map)) = (tasks, status.as_object_mut()) {
            if let Some(extra) = extra.as_object() {
                map.extend(extra.clone());
            }
        }
        add_task_notes(&mut status, &view);
        Ok((status, Vec::new()))
    }

    fn nudge(&self, conn: &Connection, input: NudgeInput) -> R<Out> {
        let active = store::active_work(conn)?.ok_or("No active group goal")?;
        let target = active
            .assignments
            .iter()
            .find(|a| a.avatar == input.avatar && a.status.is_pending())
            .ok_or("No running assignment for that specialist")?;
        if let Some(note) = &input.note {
            if note.chars().count() > 2000 {
                return Err("note must be at most 2000 chars".to_string());
            }
        }
        let note = input.note.clone().unwrap_or_default();
        let text = self
            .registry
            .current()
            .render("nudge", &[("note", note.as_str())])
            .map_err(|e| e.to_string())?;
        Ok((
            json!({
                "ok": true,
                "nudged": target.avatar,
                "note": "Nudge delivered. Nudge other specialists if they are sitting on unpublished work, then end your turn."
            }),
            vec![Effect::Steer { avatar: input.avatar, text }],
        ))
    }

    fn delegate(&self, conn: &Connection, input: DelegateInput) -> R<Out> {
        // Gate 1: code work waits for a hard checklist slot, before anything is written.
        let kinds: Vec<AssignmentKind> = input.assignments.iter().map(|a| a.kind).collect();
        if let Some(refusal) = self.checklist_refusal(Some(conn), &kinds) {
            return Err(refusal);
        }
        let previous = store::work_by_key(conn, &input.goal_key)?;
        let active = store::active_work(conn)?;
        let plan = self.policy.check_goal(&GoalCtx {
            goal_key: &input.goal_key,
            goal: &input.goal,
            batch: &input.assignments,
            previous: previous.as_ref(),
            active: active.as_ref(),
        })?;
        let follow_up_probe = plan.follow_up_probe;
        let mut work: Work = match previous {
            Some(w) => w,
            None => store::insert_work(conn, &input.goal_key, &input.goal)?,
        };

        // The same dispatch key replays; a different payload under it is an error.
        let replay: Vec<&Assignment> = work.assignments.iter().filter(|a| a.dispatch_key == input.dispatch_key).collect();
        if !replay.is_empty() {
            let same = replay.len() == input.assignments.len()
                && replay.iter().all(|a| {
                    input.assignments.iter().any(|b| {
                        b.avatar == a.avatar
                            && b.kind == a.kind
                            && b.prompt == a.prompt
                            && (b.reviews_id.is_none() || b.reviews_id == a.reviews_id)
                            && b.references.as_deref().is_none_or(|r| same_references(r, &a.references))
                    })
                });
            if !same {
                return Err("Dispatch key already used with different assignments".to_string());
            }
            let effects = replay
                .iter()
                .filter(|a| a.status == AssignmentStatus::Queued)
                .map(|a| Effect::StartLane { assignment: (*a).clone(), goal: work.prompt.clone() })
                .collect();
            return Ok((json!({ "assignments": replay, "replayed": true }), effects));
        }

        if let Gate::Defer(value) = self.policy.queue_gate(&BatchCtx { conn, work: &work, batch: &input.assignments })? {
            return Ok((value, Vec::new()));
        }

        let mut avatars: Vec<&str> = input.assignments.iter().map(|a| a.avatar.as_str()).collect();
        avatars.sort_unstable();
        avatars.dedup();
        if avatars.len() != input.assignments.len() {
            return Err("One assignment per specialist per batch".to_string());
        }

        // Only a follow-up probe round on an existing key may add goal text.
        let mut appended = false;
        if follow_up_probe && work.prompt != input.goal {
            let next = append_goal(&work.prompt, &input.goal);
            if next != work.prompt {
                store::set_work_prompt(conn, &work.id, &next)?;
                work.prompt = next;
                appended = true;
            }
        }

        self.policy.check_first_batch(&work, &input.assignments)?;

        let existing = work.assignments.clone();
        let registry = self.registry.current();
        let mut created = Vec::new();
        let mut effects = Vec::new();

        for mut item in input.assignments.clone() {
            if let Some(retry_of) = &item.retry_of {
                let old = existing
                    .iter()
                    .find(|a| &a.id == retry_of && matches!(a.status, AssignmentStatus::Failed | AssignmentStatus::Uncertain))
                    .filter(|a| a.avatar == item.avatar && a.kind == item.kind)
                    .ok_or("Retry must replace the same failed specialist assignment")?;
                if !(self.lane_settled)(&old.avatar) {
                    return Err("Observe uncertain lane work until it is settled before retrying".to_string());
                }
                store::set_assignment_status(conn, &old.id, AssignmentStatus::Superseded)?;
            }

            self.policy.check_item(&mut ItemCtx {
                conn,
                shelf: &self.shelf,
                registry: &registry,
                existing: &existing,
                item: &mut item,
                workspace: self.workspace.as_deref(),
            })?;

            let review_refs = if self.policy.may_reference(item.kind) {
                match &item.references {
                    Some(refs) => refs.clone(),
                    None => existing
                        .iter()
                        .find(|a| Some(&a.id) == item.reviews_id.as_ref())
                        .map(|a| a.references.clone())
                        .unwrap_or_default(),
                }
            } else {
                Vec::new()
            };

            let assignment = Assignment {
                id: new_id(),
                work_id: work.id.clone(),
                dispatch_key: input.dispatch_key.clone(),
                avatar: item.avatar.clone(),
                kind: item.kind,
                prompt: item.prompt.clone(),
                reviews_id: item.reviews_id.clone(),
                status: AssignmentStatus::Queued,
                result: None,
                outcome: None,
                references: review_refs,
            };
            store::insert_assignment(conn, &assignment)?;
            if let Some(paths) = item.owned_paths.as_ref().filter(|p| !p.is_empty()) {
                if self.policy.confines_writes(&registry) {
                    policy::paths::save(conn, &assignment.id, paths)?;
                }
            }
            if self.policy.writes_code(item.kind) && !self.policy.checklist().is_empty() {
                // A goal now holds code work: the target stays put until it ends.
                policy::target::lock(conn, &work.id)?;
            }
            if let Some(retry_of) = &item.retry_of {
                store::reassign_failed_items(conn, retry_of, &assignment.id)?;
            }
            let display = registry.display_of(&item.avatar);
            effects.push(Effect::Visible {
                author: "chief".to_string(),
                text: format!("Assignment for {display}: {}", item.prompt),
                nonce: format!("group-dispatch:{}:{}:{}", work.id, input.dispatch_key, item.avatar),
                work_id: work.id.clone(),
                audience: Audience::Team,
            });
            // Scouting is seen as it happens (ultracode): who looks around, and what they were asked.
            if item.kind == AssignmentKind::Investigation && self.policy.id() == "ultracode" {
                effects.push(Effect::note(
                    &work.id,
                    format!("scout-start:{}", assignment.id),
                    format!("{display} is scouting: {}", crate::room::ultra::swarm::summary_of(&item.prompt)),
                ));
            }
            effects.push(Effect::StartLane { assignment: assignment.clone(), goal: work.prompt.clone() });
            created.push(assignment);
        }

        let note = if appended {
            "Added goal appended on this goal_key. The original goal stays. Assignments queued in parallel. End this turn. You will be woken when the batch settles or needs attention."
        } else {
            "Assignments queued in parallel. End this turn. You will be woken when the batch settles or needs attention."
        };
        let mut value = json!({ "assignments": created, "note": note });
        let view = self.admission_view();
        let coders = created.iter().filter(|a| self.policy.counts_as_code(a.kind)).count();
        if coders > 1 && view.published && view.parallel_code == Some(1) {
            value["note"] = json!(format!(
                "{note} {coders} of these are code assignments and this room runs one coding assignment at a time, so they run one after another; group_status says why each waits."
            ));
        }
        if appended {
            value["added_goal"] = json!(true);
        }
        Ok((value, effects))
    }

    fn fail_complete(&self, assignment_id: &str, message: &str) -> String {
        let mut fails = self.complete_fails.lock().unwrap_or_else(|e| e.into_inner());
        let next = fails.get(assignment_id).copied().unwrap_or(0) + 1;
        fails.insert(assignment_id.to_string(), next);
        if next >= COMPLETE_FAIL_LIMIT {
            format!("{message} This was failure {next}/{COMPLETE_FAIL_LIMIT}. Do not call group_task_complete again. Shelf publishes are still allowed — finish those, then end your turn.")
        } else {
            format!("{message} Fix the named gap once, then call group_task_complete a final time. Do not alternate get and complete.")
        }
    }

    fn task_complete(&self, conn: &Connection, caller: &Caller, input: CompleteInput) -> R<Out> {
        let active = store::active_work(conn)?.ok_or("No active group goal")?;
        let Caller::Lane { avatar, assignment_id } = caller else {
            return Err("Only the assigned specialist run can submit a result".to_string());
        };
        validate_references(&input.references)?;
        len_between("result", &input.result, 20_000)?;
        let Some(own) = active.assignments.iter().find(|a| &a.id == assignment_id && &a.avatar == avatar) else {
            return Err("Only the assigned specialist run can submit a result".to_string());
        };
        let cited = input.assignment_id.as_deref().map(str::trim).unwrap_or("");
        let cited_ok = cited.is_empty() || cited == own.id || (cited.len() >= 8 && own.id.starts_with(cited));
        if !cited_ok || !own.status.is_pending() {
            return Err(format!(
                "This run's assignment_id is {}. Pass that exact string, a prefix of at least 8 characters, or omit assignment_id.",
                own.id
            ));
        }
        if own.status == AssignmentStatus::Submitted {
            return Ok((json!({ "ok": true, "note": "Result already submitted. End your turn." }), Vec::new()));
        }
        let prior = self.complete_fails.lock().unwrap_or_else(|e| e.into_inner()).get(&own.id).copied().unwrap_or(0);
        if prior >= COMPLETE_FAIL_LIMIT {
            return Ok((
                json!({ "error": format!("group_task_complete already failed {prior} times for this assignment. Do not call it again. Shelf publishes (put_claim, put_evidence, put_verdict, put_finding, put_result, put_trajectory, put_report) are still allowed — finish those, then end your turn.") }),
                Vec::new(),
            ));
        }
        let fail = |msg: &str| Err(self.fail_complete(&own.id, msg));

        if let Err(e) = self.policy.on_task_complete(own, input.outcome, &input.references, &self.shelf) {
            return fail(&e);
        }
        if own.kind == AssignmentKind::Verification {
            match complete_review_queue(conn, &self.shelf, own, input.outcome, &input.references) {
                Ok(true) => {
                    self.complete_fails.lock().unwrap_or_else(|e| e.into_inner()).remove(&own.id);
                    return Ok((
                        json!({ "ok": true, "note": "Evidence changed during review. This snapshot was superseded and current evidence is queued. End your turn." }),
                        Vec::new(),
                    ));
                }
                Ok(false) => {}
                Err(e) => return fail(&e),
            }
        }
        if let Err(e) = self.shelf.verify_references(&input.references) {
            return fail(&e.0);
        }
        if own.kind == AssignmentKind::Verification {
            let reviewed = active.assignments.iter().find(|a| Some(&a.id) == own.reviews_id.as_ref());
            if reviewed.is_none() || !covers_references(&own.references, &input.references) {
                return fail("Verification must cover the reviewed result revisions and may include its verdicts and findings.");
            }
        }
        if own.kind == AssignmentKind::Report {
            if !active.assignments.iter().any(|a| Some(&a.id) == own.reviews_id.as_ref()) {
                return fail("Report must follow the verification assignment it reviews.");
            }
            if !covers_references(&own.references, &input.references) {
                return fail("Report must cover the verified shelf revisions.");
            }
        }

        self.complete_fails.lock().unwrap_or_else(|e| e.into_inner()).remove(&own.id);
        store::submit_assignment(conn, &own.id, &input.result, input.outcome, &input.references)?;
        let mut effects = vec![Effect::Visible {
            author: avatar.clone(),
            text: input.result,
            nonce: format!("group-result:{}", own.id),
            work_id: own.work_id.clone(),
            audience: Audience::Team,
        }];
        if own.kind == AssignmentKind::Investigation && self.policy.id() == "ultracode" {
            let who = self.registry.current().display_of(avatar).to_string();
            effects.push(Effect::note(&own.work_id, format!("scout-done:{}", own.id), format!("{who} finished scouting")));
        }
        Ok((json!({ "ok": true, "note": "Result recorded; completion waits for this run to end. End your turn." }), effects))
    }

    fn finish(&self, conn: &Connection, input: FinishInput) -> R<Out> {
        let active = store::active_work(conn)?.ok_or("No active group goal")?;
        let registry = self.registry.current();
        self.policy.assert_finishable(&FinishCtx { conn, shelf: &self.shelf, active: &active, acknowledged: input.ack_clerk_flags, registry: &registry })?;

        store::set_work_status(conn, &active.id, WorkStatus::Completed, Some(&input.report))?;
        Ok((
            json!({ "ok": true, "note": "Verified goal completed. End this turn." }),
            vec![Effect::Visible {
                author: "chief".to_string(),
                text: input.report,
                nonce: format!("group-finish:{}", active.id),
                work_id: active.id.clone(),
                audience: Audience::User,
            }],
        ))
    }
}

fn require_chief(caller: &Caller, message: &str) -> R<()> {
    match caller {
        Caller::Chief => Ok(()),
        Caller::Lane { .. } => Err(message.to_string()),
    }
}

#[cfg(test)]
#[path = "parity_delegate_tests.rs"]
mod parity_delegate_tests;

#[cfg(test)]
#[path = "parity_finish_tests.rs"]
mod parity_finish_tests;

/// The `limits` block of `group_status`: the numbers behind every waiting reason.
fn limits_json(view: &crate::room::actor::admission::AdmissionView) -> Value {
    json!({
        "live_lanes": view.live_lanes,
        "running_work": view.running_work,
        "coding_lanes": view.parallel_code,
        "running_code": view.running_code,
        "note": "At this moment. coding_lanes null means no extra limit on coding; investigation never counts against it.",
    })
}

/// Add `waiting` and `waiting_why` to every assignment of `work` (JSON) that has not started for
/// a reason. Assignments that run, or wait for nothing admission knows, are left alone.
pub(crate) fn add_waiting(work: &mut Value, view: &crate::room::actor::admission::AdmissionView) {
    if view.waiting.is_empty() {
        return;
    }
    let Some(list) = work.get_mut("assignments").and_then(Value::as_array_mut) else { return };
    for item in list {
        let Some(wait) = item.get("id").and_then(Value::as_str).and_then(|id| view.waiting.get(id)).cloned() else { continue };
        item["waiting"] = json!(wait.text());
        item["waiting_why"] = json!(wait.sentence(view));
    }
}

/// Say why a queued, unowned task has not started: the dependencies it waits for, or the coding
/// lanes when they are full. Anything else (no integration head yet, a cleanup still running, no
/// idle coder) is not known here, so the note stays neutral. The stepper's own gate leaves such a
/// task `queued` with no reason of its own. Only tasks of a preset with tasks are touched.
pub(crate) fn add_task_notes(status: &mut Value, view: &crate::room::actor::admission::AdmissionView) {
    let Some(tasks) = status.get_mut("tasks").and_then(Value::as_array_mut) else { return };
    let integrated: Vec<String> =
        tasks.iter().filter(|t| t["phase"] == "integrated").filter_map(|t| t["id"].as_str().map(str::to_string)).collect();
    for t in tasks {
        if t["phase"] != "queued" || !t["owner"].is_null() || t["held"] == true {
            continue;
        }
        let unmet: Vec<&str> = t["depends_on"]
            .as_array()
            .map(|d| d.iter().filter_map(Value::as_str).filter(|d| !integrated.iter().any(|i| i == d)).collect())
            .unwrap_or_default();
        let note = if !unmet.is_empty() {
            format!("waiting for dependencies {}", unmet.join(","))
        } else if let (true, Some(p)) = (view.published, view.parallel_code.filter(|p| view.running_code >= *p)) {
            format!("queued; coding lanes full {}/{p}", view.running_code)
        } else {
            "queued; not yet picked up".to_string()
        };
        t["note"] = json!(note);
    }
}

#[cfg(test)]
mod waiting_note_tests {
    use super::*;
    use crate::room::actor::admission::{AdmissionLimits, AdmissionView, Running};

    fn view(code: usize) -> AdmissionView {
        AdmissionView::new(&AdmissionLimits { live_lanes: 5, parallel_code: Some(3), reserve_review: true }, Running { work: code, code }, Default::default())
    }

    #[test]
    fn a_queued_task_says_what_it_waits_for() {
        let mut status = json!({ "tasks": [
            { "id": "t1", "phase": "integrated", "owner": null, "depends_on": [], "held": false },
            { "id": "t2", "phase": "queued", "owner": null, "depends_on": ["t1"], "held": false },
            { "id": "t3", "phase": "queued", "owner": null, "depends_on": ["t4"], "held": false },
            { "id": "t5", "phase": "queued", "owner": "coder", "depends_on": [], "held": false },
            { "id": "t6", "phase": "queued", "owner": null, "depends_on": [], "held": true }
        ] });
        add_task_notes(&mut status, &view(3));
        let note = |i: usize| status["tasks"][i]["note"].as_str().map(str::to_string);
        assert_eq!(note(1).as_deref(), Some("queued; coding lanes full 3/3"));
        assert_eq!(note(2).as_deref(), Some("waiting for dependencies t4"));
        assert_eq!(note(0), None);
        assert_eq!(note(3), None, "an owned task is not waiting");
        assert_eq!(note(4), None, "a held task says held already");
        let mut free = json!({ "tasks": [{ "id": "t2", "phase": "queued", "owner": null, "depends_on": [] }] });
        add_task_notes(&mut free, &view(1));
        assert_eq!(free["tasks"][0]["note"], "queued; not yet picked up", "no claim about a coder the stepper gates may be the cause of");
        let mut none = json!({ "work": {} });
        add_task_notes(&mut none, &view(1));
    }
}
