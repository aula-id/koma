//! Daemon-owned git for the ultracode swarm.
//!
//! The models never get git. The room daemon runs these operations itself,
//! one at a time per room, under the per-repo cross-process lock
//! ([`lock`]), after writing each one to a write-ahead journal
//! (`ultra_git_ops`, see [`journal`]). [`ops::execute`] performs an op;
//! [`ops::resolve`] answers, after a crash, whether an `intent` op already took
//! effect. Branches live under `ultra/<room8>/...`; nothing here touches the
//! user's checked-out branch.

pub mod discover;
pub mod journal;
pub mod lock;
pub mod merge;
pub mod ops;
pub mod testrun;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A repo of the room, named by where it sits below the workspace root: its top level relative to the
/// root, `/`-separated (`kantara-player`, `rpx/kantara-player`). `"."` is a room opened inside a repo,
/// whose scope has the one repo.
pub type RepoId = String;

/// The id of the one repo of a room opened inside a repo.
pub const DOT: &str = ".";

/// One repo of the room: the view every git op runs against.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitEnv {
    /// The repo's top level. Read for its refs; never checked out into.
    pub repo: PathBuf,
    /// The first 8 characters of the room id.
    pub room8: String,
    /// `worktrees_dir(pwd_hash)`: every lane worktree, of every repo, is a child of it.
    pub worktrees_dir: PathBuf,
    /// `""` for the repo `"."` (its worktree names stay as they were), else [`repo_slug`] of its id.
    pub slug: String,
}

impl GitEnv {
    pub fn new(repo: PathBuf, room8: String, worktrees_dir: PathBuf) -> Self {
        Self { repo, room8, worktrees_dir, slug: String::new() }
    }

    /// The same repo view for repo `id`: its slug is set from the id.
    pub fn for_repo(mut self, id: &str) -> Self {
        self.slug = if id == DOT { String::new() } else { repo_slug(id) };
        self
    }

    fn suffix(&self) -> String {
        if self.slug.is_empty() {
            String::new()
        } else {
            format!(".{}", self.slug)
        }
    }

    pub fn integration_branch(&self) -> String {
        format!("ultra/{}/integration", self.room8)
    }

    pub fn task_branch(&self, task: &str) -> String {
        format!("ultra/{}/{task}", self.room8)
    }

    pub fn branch_prefix(&self) -> String {
        format!("ultra/{}/", self.room8)
    }

    /// The worktree name of one coder lane: `ultra-<room8>-<alias-lower>`, plus `.<slug>` for a repo other than `.`.
    pub fn lane_worktree_name(&self, alias: &str) -> String {
        format!("ultra-{}-{}{}", self.room8, alias.to_ascii_lowercase(), self.suffix())
    }

    /// The path of the worktree called `name`, which must be one safe path component.
    pub fn worktree_path(&self, name: &str) -> Result<PathBuf, String> {
        if !safe_component(name) {
            return Err(format!("unsafe worktree name '{name}'"));
        }
        Ok(self.worktrees_dir.join(name))
    }

    /// The build output folder every worktree of this room shares for this repo, next to the worktrees:
    /// `.target-<room8>-<slug>` (`main` for the repo `"."`).
    pub fn target_dir(&self) -> PathBuf {
        let slug = if self.slug.is_empty() { "main" } else { self.slug.as_str() };
        self.worktrees_dir.join(format!(".target-{}-{slug}", self.room8))
    }

    /// The detached worktree the candidate is built and tested in.
    pub fn test_worktree_name(&self) -> String {
        format!("{}test{}", self.worktree_prefix(), self.suffix())
    }

    /// The detached worktree read-only lanes see the integration head in.
    pub fn int_worktree_name(&self) -> String {
        format!("{}int{}", self.worktree_prefix(), self.suffix())
    }

    /// The prefix every worktree of this room shares.
    pub fn worktree_prefix(&self) -> String {
        format!("ultra-{}-", self.room8)
    }
}

/// The shared build output folder for a room worktree, read from the worktree's own name
/// (`ultra-<room8>-<lane>[.<slug>]`, see [`GitEnv::lane_worktree_name`]). `None` for any other folder.
pub fn target_dir_of_worktree(worktree: &Path) -> Option<PathBuf> {
    let name = worktree.file_name()?.to_str()?;
    let rest = name.strip_prefix("ultra-")?;
    let room8 = rest.get(..8).filter(|r| r.bytes().all(|b| b.is_ascii_alphanumeric()))?;
    let lane = rest.get(8..)?.strip_prefix('-')?;
    let slug = lane.rsplit_once('.').map_or("main", |(_, slug)| slug);
    Some(worktree.parent()?.join(format!(".target-{room8}-{slug}")))
}

/// A short, stable, path-safe name for a repo id: its last 20 characters made of `[a-z0-9-]`, then `-`
/// and 4 hex of a hand-written FNV-1a 32 of the whole id (`DefaultHasher` is not stable across Rust
/// versions). At most 25 characters, and always a [`safe_component`].
pub fn repo_slug(id: &str) -> String {
    let mut name = String::new();
    for ch in id.to_ascii_lowercase().chars() {
        let ch = if ch.is_ascii_lowercase() || ch.is_ascii_digit() { ch } else { '-' };
        if ch == '-' && name.ends_with('-') {
            continue;
        }
        name.push(ch);
    }
    let name = name.trim_matches('-');
    let skip = name.chars().count().saturating_sub(20);
    let tail: String = name.chars().skip(skip).collect();
    let tail = tail.trim_matches('-');
    let mut hash: u32 = 0x811c_9dc5;
    for b in id.bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let hex = format!("{:04x}", hash & 0xffff);
    if tail.is_empty() {
        hex
    } else {
        format!("{tail}-{hex}")
    }
}

/// Where an ultracode room works. Exists even when `repos` is empty (a folder with no git repo in it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomGit {
    /// The workspace folder the room was opened in.
    pub root: PathBuf,
    pub room8: String,
    pub worktrees_dir: PathBuf,
    pub repos: BTreeMap<RepoId, GitEnv>,
}

impl RoomGit {
    /// A room with the one repo `"."` (a room opened inside a repo; tests).
    pub fn single(env: GitEnv) -> Self {
        let mut env = env;
        env.slug = String::new();
        Self { root: env.repo.clone(), room8: env.room8.clone(), worktrees_dir: env.worktrees_dir.clone(), repos: BTreeMap::from([(DOT.to_string(), env)]) }
    }

    /// A room with no repo yet.
    pub fn empty(root: PathBuf, room8: String, worktrees_dir: PathBuf) -> Self {
        Self { root, room8, worktrees_dir, repos: BTreeMap::new() }
    }

    /// Add repo `id` at `path`, with its slug and the room's names.
    pub fn with_repo(mut self, id: &str, path: PathBuf) -> Self {
        let env = GitEnv::new(path, self.room8.clone(), self.worktrees_dir.clone()).for_repo(id);
        self.repos.insert(id.to_string(), env);
        self
    }

    pub fn env(&self, id: &str) -> Option<&GitEnv> {
        self.repos.get(id)
    }

    /// The repo ids, in id order.
    pub fn ids(&self) -> impl Iterator<Item = &RepoId> {
        self.repos.keys()
    }

    /// The first repo's view: the one repo of a room opened inside a repo.
    pub fn first(&self) -> Option<&GitEnv> {
        self.repos.get(DOT).or_else(|| self.repos.values().next())
    }

    /// What the user calls repo `id`: its last path component, the whole id when two repos share it,
    /// and the root folder's name for `"."`.
    pub fn short(&self, id: &str) -> String {
        let last = |s: &str| s.rsplit('/').next().unwrap_or(s).to_string();
        if id == DOT {
            return self.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| id.to_string());
        }
        let name = last(id);
        if self.repos.keys().filter(|other| other.as_str() != DOT && last(other) == name).count() > 1 {
            id.to_string()
        } else {
            name
        }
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
    /// Fast-forward the target of every touched repo, all or none (M16). Room-wide: `args.repo` is `""`.
    LandAll,
    /// Remove the room's worktrees and `ultra/<room8>/*` branches from one repo (the next goal's cleanup, M16).
    CleanupGoal,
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
            GitKind::LandAll => "land_all",
            GitKind::CleanupGoal => "cleanup_goal",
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
            "land_all" => GitKind::LandAll,
            "cleanup_goal" => GitKind::CleanupGoal,
            _ => return None,
        })
    }
}

/// One git operation with its journal id. The id is deterministic from what
/// the op is for, so a replayed tick can never journal it twice.
///
/// The repo it runs in travels in `args.repo` and is absent for the repo `"."`, so a single-repo room's
/// journal rows are byte-for-byte what they always were. Read it with [`GitOp::repo`].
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

    /// The repo this op runs in (`"."` when none is named). A room-wide op names `""`.
    pub fn repo(&self) -> &str {
        self.args.get("repo").and_then(Value::as_str).unwrap_or(DOT)
    }

    /// This op, run in repo `id`.
    pub fn in_repo(mut self, id: &str) -> Self {
        if id != DOT {
            if let Some(map) = self.args.as_object_mut() {
                map.insert("repo".to_string(), Value::String(id.to_string()));
            }
        }
        self
    }
}
