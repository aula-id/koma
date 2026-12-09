//! The checklist core: slots a preset declares, stored in `room.sqlite`, and
//! the refusal a code-writing action gets while a hard slot is empty.
//!
//! It is inert for the security room, which declares no slots: no table, no
//! rows, no refusal. A policy that declares a hard slot gets the gates the
//! coordinator, the actor and the router call (`Coordinator::checklist_refusal`).
//! The slot is read at the moment of action and never cached, so a lane built
//! before the slot was set stays correct.

use rusqlite::{Connection, OptionalExtension};

use super::{SlotDecl, R};

/// The checklist table. A NULL `value` is an empty slot.
pub const DDL: &str = "CREATE TABLE IF NOT EXISTS ultra_checklist(
  slot       TEXT PRIMARY KEY,
  value      TEXT,
  set_by     TEXT,
  set_at     INTEGER,
  base_sha   TEXT,
  locked_by  TEXT)";

/// What a code-writing action gets while a hard slot is empty.
pub const REFUSAL: &str = "Refused: no goal is set. Team work (put_plan, coders, worktrees, the merge queue, land) waits until the user confirms a goal. Call propose_goal with the repos and the branch. Meanwhile you can read, edit and run things yourself.";

/// The built-in tools that change files or run commands. A lane that is not
/// the Chief may not call these while a hard slot is empty.
pub const WRITE_TOOLS: &[&str] = &["write", "edit", "delete", "bash"];

/// Create the table and one empty row for each declared slot.
pub fn migrate(conn: &Connection, declared: &[SlotDecl]) -> R<()> {
    let err = |e: rusqlite::Error| format!("room storage error: {e}");
    conn.execute(DDL, []).map_err(err)?;
    for slot in declared {
        conn.execute("INSERT OR IGNORE INTO ultra_checklist(slot) VALUES (?1)", [slot.id]).map_err(err)?;
    }
    Ok(())
}

/// Whether the slot holds no value. A missing row, a missing table or an
/// unreadable database all count as empty: a gate fails closed.
pub fn slot_empty(conn: &Connection, slot: &str) -> bool {
    let value: rusqlite::Result<Option<Option<String>>> = conn
        .query_row("SELECT value FROM ultra_checklist WHERE slot = ?1", [slot], |row| row.get(0))
        .optional();
    !matches!(value, Ok(Some(Some(v))) if !v.is_empty())
}

/// The refusal if any hard slot in `declared` is empty.
pub fn refusal(conn: &Connection, declared: &[SlotDecl]) -> Option<String> {
    declared.iter().filter(|s| s.hard).any(|s| slot_empty(conn, s.id)).then(|| REFUSAL.to_string())
}
