//! Daemon-owned git for the ultracode swarm.
//!
//! The models never get git. The room daemon runs these operations itself,
//! one at a time per room, under the per-repo cross-process lock
//! ([`lock`]), after writing each one to a write-ahead journal
//! (`ultra_git_ops`, see [`journal`]). [`ops::execute`] performs an op;
//! [`ops::resolve`] answers, after a crash, whether an `intent` op already took
//! effect. Branches live under `ultra/<room8>/...`; nothing here touches the
//! user's checked-out branch.

pub mod journal;
pub mod lock;
pub mod merge;
pub mod ops;
pub mod testrun;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Where an ultracode room works: the primary repo, its id, and the folder the
/// lane worktrees live in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitEnv {
    /// The user's workspace: the repo the worktrees hang off. Read for its refs; never checked out into.
    pub repo: PathBuf,
    /// The first 8 characters of the room id.
    pub room8: String,
    /// `worktrees_dir(pwd_hash)`: every lane worktree is a child of it.
    pub worktrees_dir: PathBuf,
}

impl GitEnv {
    pub fn integration_branch(&self) -> String {
        format!("ultra/{}/integration", self.room8)
    }

    pub fn task_branch(&self, task: &str) -> String {
        format!("ultra/{}/{task}", self.room8)
    }

    pub fn branch_prefix(&self) -> String {
        format!("ultra/{}/", self.room8)
    }

    /// The worktree name of one coder lane: `ultra-<room8>-<alias-lower>`.
    pub fn lane_worktree_name(&self, alias: &str) -> String {
        format!("ultra-{}-{}", self.room8, alias.to_ascii_lowercase())
    }

    /// The path of the worktree called `name`, which must be one safe path component.
    pub fn worktree_path(&self, name: &str) -> Result<PathBuf, String> {
        if !safe_component(name) {
            return Err(format!("unsafe worktree name '{name}'"));
        }
        Ok(self.worktrees_dir.join(name))
    }

    /// The detached worktree the candidate is built and tested in.
    pub fn test_worktree_name(&self) -> String {
        format!("{}test", self.worktree_prefix())
    }

    /// The detached worktree read-only lanes see the integration head in.
    pub fn int_worktree_name(&self) -> String {
        format!("{}int", self.worktree_prefix())
    }

    /// The prefix every worktree of this room shares.
    pub fn worktree_prefix(&self) -> String {
        format!("ultra-{}-", self.room8)
    }
}

/// One path component made of `[a-z0-9._-]`, not starting with a dot.
pub fn safe_component(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'))
}

/// The operations the daemon performs. `RunTests` is journaled in the same table but is not a git
/// op: it runs on the room's test runner, outside the git queue and the repo lock ([`testrun`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitKind {
    CreateBranch,
    PrepareLane,
    CommitLane,
    SyncIntWorktree,
    RemoveWorktree,
    DeleteBranch,
    /// Merge a reviewed task branch onto the integration head in the test worktree.
    BuildCandidate,
    /// Run the test command on the candidate. Not a git op: no repo lock around the run.
    RunTests,
    /// Move the integration ref to a tested candidate (compare-and-swap).
    FastForward,
    /// After a task integrates: free its lane's worktree and delete the task branch.
    ReleaseLane,
    /// Begin merging the integration head into the author's branch, leaving the markers there.
    StartConflict,
    /// Check the markers are gone and commit the author's resolution.
    CommitConflict,
    /// Fast-forward the user's target branch to the integration branch.
    Land,
}

impl GitKind {
    pub fn as_str(self) -> &'static str {
        match self {
            GitKind::CreateBranch => "create_branch",
            GitKind::PrepareLane => "prepare_lane",
            GitKind::CommitLane => "commit_lane",
            GitKind::SyncIntWorktree => "sync_int_worktree",
            GitKind::RemoveWorktree => "remove_worktree",
            GitKind::DeleteBranch => "delete_branch",
            GitKind::BuildCandidate => "build_candidate",
            GitKind::RunTests => "run_tests",
            GitKind::FastForward => "fast_forward",
            GitKind::ReleaseLane => "release_lane",
            GitKind::StartConflict => "start_conflict",
            GitKind::CommitConflict => "commit_conflict",
            GitKind::Land => "land",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "create_branch" => GitKind::CreateBranch,
            "prepare_lane" => GitKind::PrepareLane,
            "commit_lane" => GitKind::CommitLane,
            "sync_int_worktree" => GitKind::SyncIntWorktree,
            "remove_worktree" => GitKind::RemoveWorktree,
            "delete_branch" => GitKind::DeleteBranch,
            "build_candidate" => GitKind::BuildCandidate,
            "run_tests" => GitKind::RunTests,
            "fast_forward" => GitKind::FastForward,
            "release_lane" => GitKind::ReleaseLane,
            "start_conflict" => GitKind::StartConflict,
            "commit_conflict" => GitKind::CommitConflict,
            "land" => GitKind::Land,
            _ => return None,
        })
    }
}

/// One git operation with its journal id. The id is deterministic from what
/// the op is for, so a replayed tick can never journal it twice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GitOp {
    pub op_id: String,
    pub kind: GitKind,
    pub args: Value,
}

impl GitOp {
    pub fn arg(&self, key: &str) -> &str {
        self.args.get(key).and_then(Value::as_str).unwrap_or("")
    }
}
