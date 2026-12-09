//! The write-ahead journal: `ultra_git_ops`.
//!
//! The coordinator inserts the `intent` row in the same transaction that emits
//! the op's Effect. A refusal never reaches this module, so a refused step
//! leaves no orphan `intent`. The op is later marked `done` or `failed` in the
//! transaction that advances the task, so a crash leaves either an `intent`
//! that [`super::ops::resolve`] can settle, or a finished op and its task.

use rusqlite::{params, Connection, OptionalExtension};

use super::{GitKind, GitOp};

pub type R<T> = Result<T, String>;

fn err(e: rusqlite::Error) -> String {
    format!("room storage error: {e}")
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub const INTENT: &str = "intent";
pub const DONE: &str = "done";
pub const FAILED: &str = "failed";

/// A journal row.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub op: GitOp,
    pub state: String,
    pub result: Option<String>,
}

fn row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Row>> {
    let kind: String = r.get(1)?;
    let args: String = r.get(2)?;
    let Some(kind) = GitKind::parse(&kind) else { return Ok(None) };
    Ok(Some(Row {
        op: GitOp { op_id: r.get(0)?, kind, args: serde_json::from_str(&args).unwrap_or_default() },
        state: r.get(3)?,
        result: r.get(4)?,
    }))
}

/// Journal `op` as an `intent`. `false` when the id is already there (any state):
/// the op is not emitted twice.
pub fn insert_intent(conn: &Connection, op: &GitOp) -> R<bool> {
    let args = serde_json::to_string(&op.args).map_err(|e| e.to_string())?;
    let now = now_ms();
    let n = conn
        .execute(
            "INSERT OR IGNORE INTO ultra_git_ops(op_id, kind, args, state, result, created, updated, repo) VALUES (?1, ?2, ?3, 'intent', NULL, ?4, ?4, ?5)",
            params![op.op_id, op.kind.as_str(), args, now, op.repo()],
        )
        .map_err(err)?;
    Ok(n == 1)
}

pub fn get(conn: &Connection, op_id: &str) -> R<Option<Row>> {
    let found = conn
        .query_row("SELECT op_id, kind, args, state, result FROM ultra_git_ops WHERE op_id = ?1", [op_id], row_from)
        .optional()
        .map_err(err)?;
    Ok(found.flatten())
}

pub fn exists(conn: &Connection, op_id: &str) -> bool {
    get(conn, op_id).ok().flatten().is_some()
}

pub fn state_of(conn: &Connection, op_id: &str) -> Option<String> {
    get(conn, op_id).ok().flatten().map(|r| r.state)
}

/// Every row in `state`, oldest first.
pub fn with_state(conn: &Connection, state: &str) -> R<Vec<Row>> {
    let mut stmt = conn
        .prepare("SELECT op_id, kind, args, state, result FROM ultra_git_ops WHERE state = ?1 ORDER BY created, rowid")
        .map_err(err)?;
    let rows = stmt.query_map([state], row_from).map_err(err)?;
    Ok(rows.filter_map(|r| r.ok().flatten()).collect())
}

/// Rows whose id starts with `prefix`, any state.
pub fn with_prefix(conn: &Connection, prefix: &str) -> R<Vec<Row>> {
    let mut stmt = conn
        .prepare("SELECT op_id, kind, args, state, result FROM ultra_git_ops WHERE substr(op_id, 1, length(?1)) = ?1 ORDER BY created, rowid")
        .map_err(err)?;
    let rows = stmt.query_map([prefix], row_from).map_err(err)?;
    Ok(rows.filter_map(|r| r.ok().flatten()).collect())
}

/// Move a row from `intent` to `done` or `failed`. `false` when it was not an intent
/// (already settled): the caller does nothing more.
pub fn settle(conn: &Connection, op_id: &str, state: &str, result: &str) -> R<bool> {
    let n = conn
        .execute(
            "UPDATE ultra_git_ops SET state = ?2, result = ?3, updated = ?4 WHERE op_id = ?1 AND state = 'intent'",
            params![op_id, state, result, now_ms()],
        )
        .map_err(err)?;
    Ok(n == 1)
}

/// How many ops with this id prefix are in `state`.
pub fn count(conn: &Connection, prefix: &str, state: &str) -> usize {
    with_prefix(conn, prefix).map(|rows| rows.iter().filter(|r| r.state == state).count()).unwrap_or(0)
}

/// How many `intent` rows exist (finish rule (b), and the "no orphan" tests).
pub fn open_intents(conn: &Connection) -> usize {
    conn.query_row("SELECT COUNT(*) FROM ultra_git_ops WHERE state = 'intent'", [], |r| r.get::<_, i64>(0)).unwrap_or(0) as usize
}

/// Rows with this id prefix that belong to `repo`, any state.
pub fn with_prefix_in(conn: &Connection, prefix: &str, repo: &str) -> R<Vec<Row>> {
    Ok(with_prefix(conn, prefix)?.into_iter().filter(|r| r.op.repo() == repo).collect())
}

/// Every row, for tests and the status view.
pub fn all(conn: &Connection) -> Vec<Row> {
    conn.prepare("SELECT op_id, kind, args, state, result FROM ultra_git_ops ORDER BY created, rowid")
        .and_then(|mut s| s.query_map([], row_from).map(|rows| rows.filter_map(|r| r.ok().flatten()).collect()))
        .unwrap_or_default()
}
