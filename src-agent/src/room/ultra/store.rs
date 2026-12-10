//! The swarm's tables in `room.sqlite`, created idempotently by [`migrate`].
//!
//! `ultra_tasks` is the plan, one row per task and its phase. `ultra_git_ops`
//! is the write-ahead journal ([`crate::room::git::journal`]). `ultra_votes`
//! keeps each review round's verdicts. `ultra_merge_queue` is created now and
//! used by the merge queue (M12). `ultra_meta` holds the room's frozen base and
//! its repo, so the stepper never needs anything but the connection.

use rusqlite::{params, Connection, OptionalExtension, Row};

pub type R<T> = Result<T, String>;

fn err(e: rusqlite::Error) -> String {
    format!("room storage error: {e}")
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub const DDL: &str = "
CREATE TABLE IF NOT EXISTS ultra_tasks(
  id TEXT PRIMARY KEY, work_id TEXT, seq INTEGER, title TEXT, spec TEXT,
  owned_paths TEXT, depends_on TEXT,
  owner TEXT, branch TEXT, base_commit TEXT, head_commit TEXT,
  phase TEXT,
  review_round INTEGER DEFAULT 0, conflict_round INTEGER DEFAULT 0,
  adds INTEGER DEFAULT 0, dels INTEGER DEFAULT 0, files INTEGER DEFAULT 0,
  drop_reason TEXT, updated INTEGER);
CREATE TABLE IF NOT EXISTS ultra_votes(
  task_id TEXT, round INTEGER, voter TEXT, verdict TEXT, record_key TEXT,
  PRIMARY KEY(task_id, round, voter));
CREATE TABLE IF NOT EXISTS ultra_merge_queue(
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  task_id TEXT UNIQUE, candidate TEXT, tested_on TEXT, state TEXT, attempts INTEGER DEFAULT 0, updated INTEGER);
CREATE TABLE IF NOT EXISTS ultra_git_ops(
  op_id TEXT PRIMARY KEY, kind TEXT, args TEXT, state TEXT, result TEXT, created INTEGER, updated INTEGER);
CREATE TABLE IF NOT EXISTS ultra_meta(key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE IF NOT EXISTS ultra_repos(
  repo TEXT PRIMARY KEY,
  path TEXT NOT NULL,
  base_branch TEXT, base_commit TEXT,
  integration_branch TEXT,
  int_head TEXT,
  test_command TEXT,
  landed TEXT,
  missing INTEGER DEFAULT 0);";

/// Add `col` to `table` unless it is there: SQLite has no `ADD COLUMN IF NOT EXISTS`.
fn add_column_if_missing(conn: &Connection, table: &str, col: &str, decl: &str) -> R<()> {
    let have = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(1)).map(|rows| rows.filter_map(Result::ok).collect::<Vec<_>>()))
        .map_err(err)?;
    if !have.iter().any(|c| c == col) {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} {decl}")).map_err(err)?;
    }
    Ok(())
}

/// The keys a single-repo room kept in `ultra_meta` before the per-repo table: `(meta key, column)`.
const LEGACY_REPO_KEYS: [(&str, &str); 6] = [
    ("base_branch", "base_branch"),
    ("base_commit", "base_commit"),
    ("integration_branch", "integration_branch"),
    ("int_head", "int_head"),
    ("test_command", "test_command"),
    ("landed", "landed"),
];

/// Create the tables and bring an older room up to date. Idempotent; one savepoint, so a half-applied
/// migration is never left behind (a savepoint nests inside the caller's transaction).
pub fn migrate(conn: &Connection) -> R<()> {
    conn.execute_batch("SAVEPOINT ultra_migrate").map_err(err)?;
    match migrate_inner(conn) {
        Ok(()) => conn.execute_batch("RELEASE ultra_migrate").map_err(err),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK TO ultra_migrate; RELEASE ultra_migrate");
            Err(e)
        }
    }
}

fn migrate_inner(conn: &Connection) -> R<()> {
    conn.execute_batch(DDL).map_err(err)?;
    for table in ["ultra_tasks", "ultra_merge_queue", "ultra_git_ops"] {
        add_column_if_missing(conn, table, "repo", "TEXT NOT NULL DEFAULT '.'")?;
    }
    // A single-repo room recorded its repo and its base, integration head, test command and landed sha in
    // `ultra_meta`. It becomes a scope of one: the repo `.`.
    let none_yet = conn.query_row("SELECT COUNT(*) FROM ultra_repos", [], |r| r.get::<_, i64>(0)).map_err(err)? == 0;
    if let (true, Some(path)) = (none_yet, meta_get(conn, "repo")) {
        conn.execute("INSERT INTO ultra_repos(repo, path, missing) VALUES ('.', ?1, 0)", [&path]).map_err(err)?;
        for (key, col) in LEGACY_REPO_KEYS {
            if let Some(value) = meta_get(conn, key) {
                conn.execute(&format!("UPDATE ultra_repos SET {col} = ?1 WHERE repo = '.'"), [value]).map_err(err)?;
            }
            meta_del(conn, key)?;
        }
        if meta_get(conn, "root").is_none() {
            meta_set(conn, "root", &path)?;
        }
        if meta_get(conn, "goal_seq").is_none() {
            meta_set(conn, "goal_seq", "1")?;
        }
    }
    Ok(())
}

/// Task phases.
pub mod phase {
    pub const QUEUED: &str = "queued";
    pub const CODING: &str = "coding";
    pub const REVIEW: &str = "review";
    pub const REWORK: &str = "rework";
    pub const REVIEW_PASSED: &str = "review_passed";
    pub const TESTING: &str = "testing";
    pub const MERGE_READY: &str = "merge_ready";
    pub const MERGING: &str = "merging";
    pub const CONFLICT: &str = "conflict";
    pub const INTEGRATED: &str = "integrated";
    pub const DROPPED: &str = "dropped";
    pub const BLOCKED: &str = "blocked";

    /// Phases in which the author's worktree is still needed: the reviewer reads it, the author
    /// reworks in it, the conflict is resolved in it. Until `merge_ready` the coder is not free.
    pub fn holds_worktree(phase: &str) -> bool {
        !matches!(phase, QUEUED | MERGE_READY | INTEGRATED | DROPPED)
    }
}

/// One task of the plan.
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub id: String,
    pub work_id: String,
    pub seq: i64,
    pub title: String,
    pub spec: String,
    pub owned_paths: Vec<String>,
    pub depends_on: Vec<String>,
    /// The repo the task lives in (`.` in a room opened inside a repo).
    pub repo: String,
    pub owner: Option<String>,
    pub branch: Option<String>,
    pub base_commit: Option<String>,
    pub head_commit: Option<String>,
    pub phase: String,
    pub review_round: u32,
    pub conflict_round: u32,
    pub adds: i64,
    pub dels: i64,
    pub files: i64,
    pub drop_reason: Option<String>,
    /// When the phase last changed (ms), the FIFO order of the test lease.
    pub updated: i64,
}

impl Task {
    /// The author still holds its worktree for this task.
    pub fn holds(&self) -> bool {
        self.owner.is_some() && phase::holds_worktree(&self.phase)
    }

    /// The owned paths as the task's repo sees them. `put_plan` stores them relative to the repo already, so
    /// this is the list as it is: stripping the repo name again would cut a real folder of that name
    /// (repo `app`, path `app/x`).
    pub fn local_paths(&self) -> Vec<String> {
        self.owned_paths.clone()
    }

    /// The short head the review and diff keys carry.
    pub fn head12(&self) -> String {
        self.head_commit.as_deref().unwrap_or("").chars().take(12).collect()
    }
}

const COLS: &str = "id, work_id, seq, title, spec, owned_paths, depends_on, owner, branch, base_commit, head_commit, phase, review_round, conflict_round, adds, dels, files, drop_reason, updated, repo";

fn list(text: Option<String>) -> Vec<String> {
    text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn task_from(r: &Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: r.get(0)?,
        work_id: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        seq: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
        title: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
        spec: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
        owned_paths: list(r.get(5)?),
        depends_on: list(r.get(6)?),
        owner: r.get(7)?,
        branch: r.get(8)?,
        base_commit: r.get(9)?,
        head_commit: r.get(10)?,
        phase: r.get::<_, Option<String>>(11)?.unwrap_or_default(),
        review_round: r.get::<_, Option<i64>>(12)?.unwrap_or(0).max(0) as u32,
        conflict_round: r.get::<_, Option<i64>>(13)?.unwrap_or(0).max(0) as u32,
        adds: r.get::<_, Option<i64>>(14)?.unwrap_or(0),
        dels: r.get::<_, Option<i64>>(15)?.unwrap_or(0),
        files: r.get::<_, Option<i64>>(16)?.unwrap_or(0),
        drop_reason: r.get(17)?,
        updated: r.get::<_, Option<i64>>(18)?.unwrap_or(0),
        repo: r.get::<_, Option<String>>(19)?.unwrap_or_else(|| ".".to_string()),
    })
}

/// Every task, in plan order.
pub fn all_tasks(conn: &Connection) -> R<Vec<Task>> {
    let mut stmt = conn.prepare(&format!("SELECT {COLS} FROM ultra_tasks ORDER BY seq")).map_err(err)?;
    let rows = stmt.query_map([], task_from).map_err(err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(err)
}

pub fn tasks_of(conn: &Connection, work_id: &str) -> R<Vec<Task>> {
    Ok(all_tasks(conn)?.into_iter().filter(|t| t.work_id == work_id).collect())
}

pub fn task(conn: &Connection, id: &str) -> R<Option<Task>> {
    conn.query_row(&format!("SELECT {COLS} FROM ultra_tasks WHERE id = ?1"), [id], task_from).optional().map_err(err)
}

pub struct NewTask<'a> {
    pub id: &'a str,
    pub work_id: &'a str,
    pub seq: i64,
    pub title: &'a str,
    pub spec: &'a str,
    pub owned_paths: &'a [String],
    pub depends_on: &'a [String],
    pub repo: &'a str,
}

pub fn insert_task(conn: &Connection, t: &NewTask<'_>) -> R<()> {
    let owned = serde_json::to_string(t.owned_paths).map_err(|e| e.to_string())?;
    let deps = serde_json::to_string(t.depends_on).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO ultra_tasks(id, work_id, seq, title, spec, owned_paths, depends_on, phase, updated, repo) VALUES (?1,?2,?3,?4,?5,?6,?7,'queued',?8,?9)",
        params![t.id, t.work_id, t.seq, t.title, t.spec, owned, deps, now_ms(), t.repo],
    )
    .map_err(|e| format!("task '{}' could not be stored (is the id already used?): {e}", t.id))?;
    Ok(())
}

pub fn delete_task(conn: &Connection, id: &str) -> R<()> {
    conn.execute("DELETE FROM ultra_tasks WHERE id = ?1", [id]).map_err(err)?;
    Ok(())
}

pub fn set_phase(conn: &Connection, id: &str, phase: &str) -> R<()> {
    conn.execute("UPDATE ultra_tasks SET phase = ?2, updated = ?3 WHERE id = ?1", params![id, phase, now_ms()]).map_err(err)?;
    Ok(())
}

pub fn block(conn: &Connection, id: &str, reason: &str) -> R<()> {
    block_for(conn, id, reason, BlockCause::Other)
}

/// Why a task blocked, kept in meta as `block_cause:<task>` so a retest can tell a gate problem (the
/// tests, the test setup) from a task whose code was never approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockCause {
    Tests,
    Setup,
    Review,
    Coder,
    Other,
}

impl BlockCause {
    pub fn as_str(self) -> &'static str {
        match self {
            BlockCause::Tests => "tests",
            BlockCause::Setup => "setup",
            BlockCause::Review => "review",
            BlockCause::Coder => "coder",
            BlockCause::Other => "other",
        }
    }
}

pub const BLOCK_CAUSE: &str = "block_cause:";

pub fn block_for(conn: &Connection, id: &str, reason: &str, cause: BlockCause) -> R<()> {
    conn.execute("UPDATE ultra_tasks SET phase = 'blocked', drop_reason = ?2, updated = ?3 WHERE id = ?1", params![id, reason, now_ms()]).map_err(err)?;
    meta_set(conn, &format!("{BLOCK_CAUSE}{id}"), cause.as_str())
}

/// The recorded cause of a task's block; `other` when none was recorded.
pub fn block_cause(conn: &Connection, id: &str) -> String {
    meta_get(conn, &format!("{BLOCK_CAUSE}{id}")).unwrap_or_else(|| "other".to_string())
}

pub fn drop_task(conn: &Connection, id: &str, reason: &str) -> R<()> {
    conn.execute("UPDATE ultra_tasks SET phase = 'dropped', owner = NULL, drop_reason = ?2, updated = ?3 WHERE id = ?1", params![id, reason, now_ms()]).map_err(err)?;
    Ok(())
}

/// A coder takes the task: it holds the worktree from now, before the worktree exists.
pub fn assign(conn: &Connection, id: &str, owner: &str, branch: &str) -> R<()> {
    conn.execute("UPDATE ultra_tasks SET owner = ?2, branch = ?3, updated = ?4 WHERE id = ?1", params![id, owner, branch, now_ms()]).map_err(err)?;
    Ok(())
}

/// The task goes back to the queue: no owner, branch and worktree kept.
pub fn release(conn: &Connection, id: &str) -> R<()> {
    conn.execute("UPDATE ultra_tasks SET owner = NULL, phase = 'queued', updated = ?2 WHERE id = ?1", params![id, now_ms()]).map_err(err)?;
    Ok(())
}

pub fn set_prepared(conn: &Connection, id: &str, base: &str) -> R<()> {
    conn.execute("UPDATE ultra_tasks SET phase = 'coding', base_commit = ?2, updated = ?3 WHERE id = ?1", params![id, base, now_ms()]).map_err(err)?;
    Ok(())
}

pub fn set_committed(conn: &Connection, id: &str, head: &str, adds: i64, dels: i64, files: i64) -> R<()> {
    conn.execute(
        "UPDATE ultra_tasks SET phase = 'review', head_commit = ?2, adds = ?3, dels = ?4, files = ?5, updated = ?6 WHERE id = ?1",
        params![id, head, adds, dels, files, now_ms()],
    )
    .map_err(err)?;
    Ok(())
}

pub fn set_review_round(conn: &Connection, id: &str, round: u32) -> R<()> {
    conn.execute("UPDATE ultra_tasks SET review_round = ?2, updated = ?3 WHERE id = ?1", params![id, round as i64, now_ms()]).map_err(err)?;
    Ok(())
}

pub fn set_conflict_round(conn: &Connection, id: &str, round: u32) -> R<()> {
    conn.execute("UPDATE ultra_tasks SET conflict_round = ?2, updated = ?3 WHERE id = ?1", params![id, round as i64, now_ms()]).map_err(err)?;
    Ok(())
}

/// A task goes back to the queue as new: no owner, branch, head or counts, both round counters at zero.
pub fn reset_for_retry(conn: &Connection, id: &str, spec: &str) -> R<()> {
    conn.execute(
        "UPDATE ultra_tasks SET phase = 'queued', owner = NULL, branch = NULL, base_commit = NULL, head_commit = NULL, \
         review_round = 0, conflict_round = 0, adds = 0, dels = 0, files = 0, drop_reason = NULL, spec = ?2, updated = ?3 WHERE id = ?1",
        params![id, spec, now_ms()],
    )
    .map_err(err)?;
    Ok(())
}

/// A new head for a task that stays in its phase (the tester's tests were committed on top).
pub fn set_head(conn: &Connection, id: &str, head: &str, adds: i64, dels: i64, files: i64) -> R<()> {
    conn.execute(
        "UPDATE ultra_tasks SET head_commit = ?2, adds = ?3, dels = ?4, files = ?5 WHERE id = ?1",
        params![id, head, adds, dels, files],
    )
    .map_err(err)?;
    Ok(())
}

// ---- meta ----

pub fn meta_get(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM ultra_meta WHERE key = ?1", [key], |r| r.get::<_, String>(0)).optional().ok().flatten()
}

pub fn meta_del(conn: &Connection, key: &str) -> R<()> {
    conn.execute("DELETE FROM ultra_meta WHERE key = ?1", [key]).map_err(err)?;
    Ok(())
}

/// Every meta row whose key starts with `prefix`, as `(key, value)`.
pub fn meta_with_prefix(conn: &Connection, prefix: &str) -> R<Vec<(String, String)>> {
    let mut stmt = conn.prepare("SELECT key, value FROM ultra_meta WHERE substr(key, 1, length(?1)) = ?1 ORDER BY key").map_err(err)?;
    let rows = stmt.query_map([prefix], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(err)
}

pub fn meta_set(conn: &Connection, key: &str, value: &str) -> R<()> {
    conn.execute("INSERT OR REPLACE INTO ultra_meta(key, value) VALUES (?1, ?2)", params![key, value]).map_err(err)?;
    Ok(())
}

// ---- votes ----

/// One reviewer's verdict for one round. A second vote by the same voter replaces the first.
pub fn put_vote(conn: &Connection, task: &str, round: u32, voter: &str, verdict: &str, record_key: &str) -> R<()> {
    conn.execute(
        "INSERT OR REPLACE INTO ultra_votes(task_id, round, voter, verdict, record_key) VALUES (?1,?2,?3,?4,?5)",
        params![task, round as i64, voter, verdict, record_key],
    )
    .map_err(err)?;
    Ok(())
}

/// Every vote of a task, oldest round first: `(round, voter, verdict, record_key)`.
pub fn votes_all(conn: &Connection, task: &str) -> R<Vec<(u32, String, String, String)>> {
    let mut stmt = conn
        .prepare("SELECT round, voter, verdict, COALESCE(record_key, '') FROM ultra_votes WHERE task_id = ?1 ORDER BY round, voter")
        .map_err(err)?;
    let rows = stmt.query_map([task], |r| Ok((r.get::<_, i64>(0)?.max(0) as u32, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(err)
}

/// Forget every vote of a task (a retry judges it afresh).
pub fn clear_all_votes(conn: &Connection, task: &str) -> R<()> {
    conn.execute("DELETE FROM ultra_votes WHERE task_id = ?1", [task]).map_err(err)?;
    Ok(())
}

/// Forget a round's votes: after a conflict resolution the new head is judged afresh.
/// Forget the testers' pass and fail verdicts of a task, whatever the round (the chief sent it back to the gate).
pub fn clear_test_votes(conn: &Connection, task: &str) -> R<()> {
    conn.execute("DELETE FROM ultra_votes WHERE task_id = ?1 AND verdict IN ('pass', 'fail')", params![task]).map_err(err)?;
    Ok(())
}

/// A task leaves the blocked state for `phase`, its block reason cleared.
pub fn unblock(conn: &Connection, id: &str, phase: &str) -> R<()> {
    meta_del(conn, &format!("{BLOCK_CAUSE}{id}"))?;
    conn.execute("UPDATE ultra_tasks SET phase = ?2, drop_reason = NULL, updated = ?3 WHERE id = ?1", params![id, phase, now_ms()]).map_err(err)?;
    Ok(())
}

pub fn clear_votes(conn: &Connection, task: &str, round: u32) -> R<()> {
    conn.execute("DELETE FROM ultra_votes WHERE task_id = ?1 AND round = ?2", params![task, round as i64]).map_err(err)?;
    Ok(())
}

/// Forget one voter's vote of a round.
pub fn clear_vote(conn: &Connection, task: &str, round: u32, voter: &str) -> R<()> {
    conn.execute("DELETE FROM ultra_votes WHERE task_id = ?1 AND round = ?2 AND voter = ?3", params![task, round as i64, voter]).map_err(err)?;
    Ok(())
}

/// `(voter, verdict, record_key)` of a round.
pub fn votes(conn: &Connection, task: &str, round: u32) -> R<Vec<(String, String, String)>> {
    let mut stmt = conn
        .prepare("SELECT voter, verdict, COALESCE(record_key, '') FROM ultra_votes WHERE task_id = ?1 AND round = ?2 ORDER BY voter")
        .map_err(err)?;
    let rows = stmt.query_map(params![task, round as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(err)
}

// ---- the merge queue ----

/// One entry of the serial merge queue: a task whose candidate passed the gate.
#[derive(Debug, Clone, PartialEq)]
pub struct QueueRow {
    pub seq: i64,
    pub task_id: String,
    pub candidate: String,
    /// The integration head the candidate was tested on.
    pub tested_on: String,
    pub repo: String,
}

/// Join the queue at the back. A task already queued is replaced and goes to the back.
pub fn queue_push(conn: &Connection, task: &str, candidate: &str, tested_on: &str) -> R<()> {
    // The row lives in the repo of its task.
    let repo = self::task(conn, task)?.map_or_else(|| ".".to_string(), |t| t.repo);
    conn.execute("DELETE FROM ultra_merge_queue WHERE task_id = ?1", [task]).map_err(err)?;
    conn.execute(
        "INSERT INTO ultra_merge_queue(task_id, candidate, tested_on, state, attempts, updated, repo) VALUES (?1, ?2, ?3, 'ready', 0, ?4, ?5)",
        params![task, candidate, tested_on, now_ms(), repo],
    )
    .map_err(err)?;
    Ok(())
}

pub fn queue_remove(conn: &Connection, task: &str) -> R<()> {
    conn.execute("DELETE FROM ultra_merge_queue WHERE task_id = ?1", [task]).map_err(err)?;
    Ok(())
}

/// The queue of every repo, first in line first.
pub fn queue(conn: &Connection) -> R<Vec<QueueRow>> {
    let mut stmt = conn
        .prepare("SELECT seq, task_id, COALESCE(candidate, ''), COALESCE(tested_on, ''), repo FROM ultra_merge_queue ORDER BY seq")
        .map_err(err)?;
    let rows = stmt
        .query_map([], |r| Ok(QueueRow { seq: r.get(0)?, task_id: r.get(1)?, candidate: r.get(2)?, tested_on: r.get(3)?, repo: r.get(4)? }))
        .map_err(err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(err)
}

/// One repo's queue, first in line first.
pub fn queue_of(conn: &Connection, repo: &str) -> R<Vec<QueueRow>> {
    Ok(queue(conn)?.into_iter().filter(|q| q.repo == repo).collect())
}

pub fn queue_row(conn: &Connection, task: &str) -> R<Option<QueueRow>> {
    Ok(queue(conn)?.into_iter().find(|q| q.task_id == task))
}

// ---- the repos of the room ----

/// One row of `ultra_repos`: a repo of the room and what the engine keeps about it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RepoRow {
    pub repo: String,
    pub path: String,
    pub base_branch: Option<String>,
    pub base_commit: Option<String>,
    pub integration_branch: Option<String>,
    /// The integration branch's head, kept in step with every fast-forward, so the stepper never reads git.
    pub int_head: Option<String>,
    pub test_command: Option<String>,
    /// Set once the work was landed on the target: its sha.
    pub landed: Option<String>,
    pub missing: bool,
}

/// The per-repo values `repo_set` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoCol {
    BaseBranch,
    BaseCommit,
    Integration,
    IntHead,
    TestCommand,
    Landed,
}

impl RepoCol {
    fn column(self) -> &'static str {
        match self {
            RepoCol::BaseBranch => "base_branch",
            RepoCol::BaseCommit => "base_commit",
            RepoCol::Integration => "integration_branch",
            RepoCol::IntHead => "int_head",
            RepoCol::TestCommand => "test_command",
            RepoCol::Landed => "landed",
        }
    }
}

const REPO_COLS: &str = "repo, path, base_branch, base_commit, integration_branch, int_head, test_command, landed, missing";

fn repo_from(r: &Row<'_>) -> rusqlite::Result<RepoRow> {
    Ok(RepoRow {
        repo: r.get(0)?,
        path: r.get(1)?,
        base_branch: r.get(2)?,
        base_commit: r.get(3)?,
        integration_branch: r.get(4)?,
        int_head: r.get(5)?,
        test_command: r.get(6)?,
        landed: r.get(7)?,
        missing: r.get::<_, Option<i64>>(8)?.unwrap_or(0) != 0,
    })
}

pub fn repo_row(conn: &Connection, id: &str) -> R<Option<RepoRow>> {
    conn.query_row(&format!("SELECT {REPO_COLS} FROM ultra_repos WHERE repo = ?1"), [id], repo_from).optional().map_err(err)
}

/// Every repo of the room, in id order.
pub fn repo_rows(conn: &Connection) -> R<Vec<RepoRow>> {
    let mut stmt = conn.prepare(&format!("SELECT {REPO_COLS} FROM ultra_repos ORDER BY repo")).map_err(err)?;
    let rows = stmt.query_map([], repo_from).map_err(err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(err)
}

/// Record repo `id` at `path`. A repo already recorded keeps its path (the wipe needs the first one) and
/// has its `missing` flag set to `missing`.
pub fn upsert_repo(conn: &Connection, id: &str, path: &str, missing: bool) -> R<()> {
    conn.execute(
        "INSERT INTO ultra_repos(repo, path, missing) VALUES (?1, ?2, ?3) ON CONFLICT(repo) DO UPDATE SET missing = excluded.missing",
        params![id, path, missing as i64],
    )
    .map_err(err)?;
    Ok(())
}

/// Set one per-repo value. An empty value clears it.
pub fn repo_set(conn: &Connection, id: &str, col: RepoCol, value: &str) -> R<()> {
    let value = Some(value).filter(|v| !v.is_empty());
    conn.execute(&format!("UPDATE ultra_repos SET {} = ?2 WHERE repo = ?1", col.column()), params![id, value]).map_err(err)?;
    Ok(())
}

/// One per-repo value, `None` when unset or empty.
pub fn repo_get(conn: &Connection, id: &str, col: RepoCol) -> Option<String> {
    let sql = format!("SELECT {} FROM ultra_repos WHERE repo = ?1", col.column());
    conn.query_row(&sql, [id], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten().filter(|v| !v.is_empty())
}
