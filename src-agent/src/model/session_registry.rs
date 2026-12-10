//! SQLite registry of sessions, keyed by working-directory hash.
//!
//! Lives at `~/.koma/session.sqlite` (see
//! [`crate::model::store::registry_path`]). It is the index that maps each
//! session UUID to the working directory it was opened from (`pwd_hash`), its
//! display name, and its timestamps — so `/resume` can list the sessions for the
//! CURRENT directory without scanning the filesystem, and `/rename` can change a
//! name without moving any directory on disk.
//!
//! Mirrors the rusqlite patterns in [`crate::model::msglog`]: open + ensure
//! schema on every entry point, `execute` with bound params for writes,
//! `prepare` + `query_map` for reads. Timestamps are unix seconds.
//!
//! Wired into the live flows by `store::{create_session, list_sessions,
//! rename_session}` and `Session::{load, save}`: `register` on create, `touch`
//! on save, `set_name` on rename, `list_by_pwd` for the picker, `get` to source
//! a session's display name on load.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::model::store::registry_path;

/// One registry row as listed for a working directory.
///
/// Mirrors the selected columns one-to-one; `list_sessions` consumes `uuid`,
/// `name`, `pwd_hash`, `workdir`, and `updated_at`.
#[derive(Debug, Clone)]
pub struct RegRow {
    pub uuid: String,
    pub pwd_hash: String,
    pub name: String,
    pub workdir: String,
    pub updated_at: i64,
}

/// A single registry row fetched by UUID, including which bucket it belongs to
/// (`pwd_hash`) — needed to locate the session's on-disk directory.
///
/// `Session::load` consumes `name` (the rename source of truth); the remaining
/// columns are carried as a faithful row representation for future callers,
/// hence the field-level `allow`.
#[derive(Debug, Clone)]
pub struct RegRowFull {
    #[allow(dead_code)] // faithful row; name is the only field read today
    pub uuid: String,
    #[allow(dead_code)] // faithful row; name is the only field read today
    pub pwd_hash: String,
    pub name: String,
    #[allow(dead_code)] // faithful row; name is the only field read today
    pub workdir: String,
    #[allow(dead_code)] // faithful row; name is the only field read today
    pub updated_at: i64,
}

/// One registry row with every column, `created_at` included, as listed across
/// all working directories by [`list_all_full`].
#[allow(dead_code)] // listed for session overviews outside the TUI picker
#[derive(Debug, Clone)]
pub struct RegRowFullCreated {
    pub uuid: String,
    pub pwd_hash: String,
    pub name: String,
    pub workdir: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Open the registry DB and ensure its schema. Centralises the path join so
/// every entry point hits the same file + schema.
fn open() -> Result<Connection> {
    let conn = Connection::open(registry_path()?)?;
    ensure_schema(&conn)?;
    Ok(conn)
}

/// Open the registry read-only, or `None` when it does not exist yet: a koma
/// home with no data dir, no registry file, or a file without the `sessions`
/// table has no sessions. Creates no directory, file or schema.
fn open_existing() -> Result<Option<Connection>> {
    open_existing_at(&registry_path()?)
}

/// [`open_existing`] against an explicit registry path.
fn open_existing_at(path: &Path) -> Result<Option<Connection>> {
    if !path.is_file() {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let has_table = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sessions'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    Ok(has_table.then_some(conn))
}

/// Unix-seconds timestamp, or 0 if the clock is before the epoch (won't happen
/// in practice; keeps the call infallible).
fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64
}

/// Create the `sessions` table and its `pwd_hash` index if absent. All
/// statements are `IF NOT EXISTS`, so re-running against an existing DB is a
/// no-op.
fn ensure_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sessions (
            uuid       TEXT PRIMARY KEY,
            pwd_hash   TEXT NOT NULL,
            name       TEXT NOT NULL,
            workdir    TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_sessions_pwd ON sessions(pwd_hash);",
    )?;
    Ok(())
}

/// Insert a new session row. `created_at` and `updated_at` are both set to now.
pub fn register(uuid: &str, pwd_hash: &str, name: &str, workdir: &str) -> Result<()> {
    let conn = open()?;
    let now = now_secs();
    conn.execute(
        "INSERT INTO sessions (uuid, pwd_hash, name, workdir, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
        rusqlite::params![uuid, pwd_hash, name, workdir, now],
    )?;
    Ok(())
}

/// Rename a session: update its `name` and bump `updated_at`.
pub fn set_name(uuid: &str, name: &str) -> Result<()> {
    let conn = open()?;
    conn.execute(
        "UPDATE sessions SET name = ?2, updated_at = ?3 WHERE uuid = ?1",
        rusqlite::params![uuid, name, now_secs()],
    )?;
    Ok(())
}

/// Re-key a session row from `from` to `to` and set its name. `created_at` is kept, and an existing
/// row `to` is left alone (the caller found both; the new one wins). Moving a legacy secure room into
/// `/ultra` is the only caller.
pub fn rekey(from: &str, to: &str, name: &str) -> Result<()> {
    let conn = open()?;
    let has_new: bool = conn.query_row("SELECT 1 FROM sessions WHERE uuid = ?1", rusqlite::params![to], |_| Ok(true)).optional()?.unwrap_or(false);
    if has_new {
        conn.execute("DELETE FROM sessions WHERE uuid = ?1", rusqlite::params![from])?;
    } else {
        conn.execute(
            "UPDATE sessions SET uuid = ?2, name = ?3, updated_at = ?4 WHERE uuid = ?1",
            rusqlite::params![from, to, name, now_secs()],
        )?;
    }
    Ok(())
}

/// Bump a session's `updated_at` to now (marks it most-recently used so it sorts
/// to the top of its bucket's listing).
pub fn touch(uuid: &str) -> Result<()> {
    let conn = open()?;
    conn.execute(
        "UPDATE sessions SET updated_at = ?2 WHERE uuid = ?1",
        rusqlite::params![uuid, now_secs()],
    )?;
    Ok(())
}

/// All sessions for a working directory, most-recently updated first.
pub fn list_by_pwd(pwd_hash: &str) -> Result<Vec<RegRow>> {
    let conn = open()?;
    let mut stmt = conn.prepare(
        "SELECT uuid, pwd_hash, name, workdir, updated_at FROM sessions
         WHERE pwd_hash = ?1 ORDER BY updated_at DESC",
    )?;
    let rows = stmt.query_map(rusqlite::params![pwd_hash], |r| {
        Ok(RegRow {
            uuid: r.get(0)?,
            pwd_hash: r.get(1)?,
            name: r.get(2)?,
            workdir: r.get(3)?,
            updated_at: r.get(4)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// All sessions across ALL working directories, most-recently updated first.
pub fn list_all() -> Result<Vec<RegRow>> {
    list_all_in(&open()?)
}

/// [`list_all`] against an already-open registry connection.
fn list_all_in(conn: &Connection) -> Result<Vec<RegRow>> {
    let mut stmt = conn.prepare(
        "SELECT uuid, pwd_hash, name, workdir, updated_at FROM sessions ORDER BY updated_at DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(RegRow {
            uuid: r.get(0)?,
            pwd_hash: r.get(1)?,
            name: r.get(2)?,
            workdir: r.get(3)?,
            updated_at: r.get(4)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Every session across ALL working directories with all of its columns,
/// most-recently updated first (ties broken by UUID). Read-only: it writes no
/// row, touches no timestamp, and a registry that does not exist yet lists
/// nothing without being created.
#[allow(dead_code)] // listed for session overviews outside the TUI picker
pub fn list_all_full() -> Result<Vec<RegRowFullCreated>> {
    list_all_full_at(&registry_path()?)
}

/// [`list_all_full`] against an explicit registry path.
#[allow(dead_code)] // reached through `list_all_full`
pub(crate) fn list_all_full_at(path: &Path) -> Result<Vec<RegRowFullCreated>> {
    match open_existing_at(path)? {
        Some(conn) => list_all_full_in(&conn),
        None => Ok(Vec::new()),
    }
}

/// Every session as [`list_all`] lists it, read-only: a registry that does
/// not exist yet lists nothing and is not created.
pub fn list_all_existing() -> Result<Vec<RegRow>> {
    match open_existing()? {
        Some(conn) => list_all_in(&conn),
        None => Ok(Vec::new()),
    }
}

/// [`list_all_full`] against an already-open registry connection.
#[allow(dead_code)] // reached through `list_all_full`
fn list_all_full_in(conn: &Connection) -> Result<Vec<RegRowFullCreated>> {
    let mut stmt = conn.prepare(
        "SELECT uuid, pwd_hash, name, workdir, created_at, updated_at FROM sessions
         ORDER BY updated_at DESC, uuid ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(RegRowFullCreated {
            uuid: r.get(0)?,
            pwd_hash: r.get(1)?,
            name: r.get(2)?,
            workdir: r.get(3)?,
            created_at: r.get(4)?,
            updated_at: r.get(5)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Fetch a single session by UUID, or `None` if no such row exists.
pub fn get(uuid: &str) -> Result<Option<RegRowFull>> {
    get_in(&open()?, uuid)
}

/// [`get`] without creating the registry, its directory or its schema.
pub fn get_existing(uuid: &str) -> Result<Option<RegRowFull>> {
    get_existing_at(&registry_path()?, uuid)
}

/// [`get_existing`] against an explicit registry path.
fn get_existing_at(path: &Path, uuid: &str) -> Result<Option<RegRowFull>> {
    match open_existing_at(path)? {
        Some(conn) => get_in(&conn, uuid),
        None => Ok(None),
    }
}

fn get_in(conn: &Connection, uuid: &str) -> Result<Option<RegRowFull>> {
    let row = conn
        .query_row(
            "SELECT uuid, pwd_hash, name, workdir, updated_at FROM sessions
             WHERE uuid = ?1",
            rusqlite::params![uuid],
            |r| {
                Ok(RegRowFull {
                    uuid: r.get(0)?,
                    pwd_hash: r.get(1)?,
                    name: r.get(2)?,
                    workdir: r.get(3)?,
                    updated_at: r.get(4)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

/// Delete a session's registry row by UUID. A missing row is a no-op (DELETE
/// matches zero rows). Used by [`crate::model::store::delete_session`].
pub fn delete_by_uuid(uuid: &str) -> Result<()> {
    let conn = open()?;
    conn.execute(
        "DELETE FROM sessions WHERE uuid = ?1",
        rusqlite::params![uuid],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert(conn: &Connection, uuid: &str, created_at: i64, updated_at: i64) {
        conn.execute(
            "INSERT INTO sessions (uuid, pwd_hash, name, workdir, created_at, updated_at)
             VALUES (?1, 'hash', ?2, '/work', ?3, ?4)",
            rusqlite::params![uuid, format!("name-{uuid}"), created_at, updated_at],
        )
        .unwrap();
    }

    #[test]
    fn list_all_full_selects_created_at_and_orders_by_update() {
        let conn = Connection::open_in_memory().unwrap();
        ensure_schema(&conn).unwrap();
        insert(&conn, "b", 100, 300);
        insert(&conn, "a", 150, 300);
        insert(&conn, "c", 50, 400);

        let rows = list_all_full_in(&conn).unwrap();
        let got: Vec<(&str, i64, i64)> = rows
            .iter()
            .map(|r| (r.uuid.as_str(), r.created_at, r.updated_at))
            .collect();
        assert_eq!(got, vec![("c", 50, 400), ("a", 150, 300), ("b", 100, 300)]);
        assert_eq!(rows[1].name, "name-a");
        assert_eq!(rows[1].pwd_hash, "hash");
        assert_eq!(rows[1].workdir, "/work");
    }

    #[test]
    fn list_all_full_writes_nothing() {
        let conn = Connection::open_in_memory().unwrap();
        ensure_schema(&conn).unwrap();
        insert(&conn, "a", 10, 20);
        let before = conn.total_changes();
        list_all_full_in(&conn).unwrap();
        assert_eq!(conn.total_changes(), before);
        let rows = list_all_full_in(&conn).unwrap();
        assert_eq!((rows[0].created_at, rows[0].updated_at), (10, 20));
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("koma-registry-{tag}-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn get_existing_missing_dir_returns_none_and_creates_nothing() {
        let dir = scratch("get-nodir");
        let path = dir.join("session.sqlite");
        assert!(get_existing_at(&path, "a").unwrap().is_none());
        assert!(!dir.exists());
    }

    #[test]
    fn get_existing_returns_row_without_writing() {
        let dir = scratch("get-row");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            ensure_schema(&conn).unwrap();
            insert(&conn, "a", 1, 2);
        }
        let row = get_existing_at(&path, "a").unwrap().unwrap();
        assert_eq!(row.uuid, "a");
        assert!(get_existing_at(&path, "zzz").unwrap().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_data_dir_lists_nothing_and_creates_nothing() {
        let dir = scratch("nodir");
        let path = dir.join("session.sqlite");
        assert!(open_existing_at(&path).unwrap().is_none());
        assert!(list_all_full_at(&path).unwrap().is_empty());
        assert!(!dir.exists());
    }

    #[test]
    fn missing_registry_file_lists_nothing_and_creates_nothing() {
        let dir = scratch("nofile");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.sqlite");
        assert!(open_existing_at(&path).unwrap().is_none());
        assert!(list_all_full_at(&path).unwrap().is_empty());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn registry_without_schema_lists_nothing_and_adds_no_table() {
        let dir = scratch("noschema");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.sqlite");
        std::fs::write(&path, b"").unwrap();
        assert!(list_all_full_at(&path).unwrap().is_empty());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn existing_registry_lists_its_rows_read_only() {
        let dir = scratch("rows");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            ensure_schema(&conn).unwrap();
            insert(&conn, "a", 10, 20);
        }
        let rows = list_all_full_at(&path).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].uuid, "a");
        let conn = open_existing_at(&path).unwrap().unwrap();
        assert!(conn.execute("DELETE FROM sessions", []).is_err());
        drop(conn);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
