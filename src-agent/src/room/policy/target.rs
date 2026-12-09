//! The `target_branch` checklist slot: its value, who may write it, and its lock.
//!
//! Only the handlers for a user frame (`SetTarget`, `ClearTarget`) write a hard
//! slot; no model tool does. The slot is read at the moment of action, never
//! cached. Stored in `ultra_checklist` (see `checklist.rs`).

use std::collections::BTreeMap;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::R;

pub const SLOT: &str = "target_branch";

/// What the user chose. `workspace` is the value outside a git repo.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// `branch`, `new` or `workspace` (older rooms), or `goal` (what the goal overlay writes).
    pub kind: String,
    /// The one branch name used in every repo of the scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// For `new`: the commit the branch starts from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The repos the goal covers. Empty in an older room: it is the one repo `.`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope: Vec<String>,
    /// What each repo of the scope looked like when the user said yes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repos: BTreeMap<String, RepoBase>,
}

/// One repo of a goal, as the daemon checked it when the user said yes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoBase {
    /// The branch already existed in this repo.
    pub exists: bool,
    /// Existing: the branch itself. New: the branch the repo had checked out.
    pub from: String,
    /// The tip of `from` at that moment.
    pub base_sha: String,
    pub default_branch: bool,
}

/// The goal the slot holds, in one shape for every reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalTarget {
    pub branch: String,
    pub scope: Vec<String>,
    pub repos: BTreeMap<String, RepoBase>,
}

/// The goal in the slot. A value an older room wrote (`branch` or `new`) reads as a scope of the one
/// repo `.`; `workspace` and an empty slot are no goal.
pub fn goal_of(conn: &Connection) -> Option<GoalTarget> {
    let t = value(conn)?;
    let branch = t.name.clone().filter(|n| !n.is_empty())?;
    if !t.scope.is_empty() {
        return Some(GoalTarget { branch, scope: t.scope, repos: t.repos });
    }
    let base = |exists: bool, from: String| RepoBase { exists, from, base_sha: base_sha(conn).unwrap_or_default(), default_branch: false };
    let repo = match t.kind.as_str() {
        "branch" => base(true, branch.clone()),
        "new" => base(false, t.from.clone().unwrap_or_default()),
        _ => return None,
    };
    Some(GoalTarget { branch, scope: vec![".".to_string()], repos: BTreeMap::from([(".".to_string(), repo)]) })
}

/// Fill the slot with a goal the daemon checked. The caller has checked the user's frame and the lock.
pub fn set_goal(conn: &Connection, goal: &GoalTarget, now_ms: i64) -> R<()> {
    let target = Target { kind: "goal".into(), name: Some(goal.branch.clone()), from: None, scope: goal.scope.clone(), repos: goal.repos.clone() };
    let first = goal.scope.first().and_then(|id| goal.repos.get(id)).map(|b| b.base_sha.clone()).filter(|s| !s.is_empty());
    set(conn, &target, first.as_deref(), now_ms)
}

/// One slot as the checklist shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotView {
    pub slot: String,
    pub hard: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Target>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_by: Option<String>,
}

fn err(e: rusqlite::Error) -> String {
    format!("room storage error: {e}")
}

/// The slot's value, if it holds one that parses.
pub fn value(conn: &Connection) -> Option<Target> {
    let text: Option<Option<String>> = conn
        .query_row("SELECT value FROM ultra_checklist WHERE slot = ?1", [SLOT], |r| r.get(0))
        .optional()
        .ok()?;
    serde_json::from_str(&text??).ok()
}

/// The goal that holds code work under this target, if any.
pub fn locked_by(conn: &Connection) -> Option<String> {
    conn.query_row("SELECT locked_by FROM ultra_checklist WHERE slot = ?1", [SLOT], |r| r.get::<_, Option<String>>(0))
        .optional()
        .ok()
        .flatten()
        .flatten()
        .filter(|s| !s.is_empty())
}

/// Fill the slot. The caller has checked the user's frame and the lock.
pub fn set(conn: &Connection, target: &Target, base_sha: Option<&str>, now_ms: i64) -> R<()> {
    let text = serde_json::to_string(target).map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE ultra_checklist SET value = ?2, set_by = 'user', set_at = ?3, base_sha = ?4 WHERE slot = ?1",
        params![SLOT, text, now_ms, base_sha],
    )
    .map_err(err)?;
    Ok(())
}

/// Empty the slot and drop its lock.
pub fn clear(conn: &Connection) -> R<()> {
    conn.execute(
        "UPDATE ultra_checklist SET value = NULL, set_by = NULL, set_at = NULL, base_sha = NULL, locked_by = NULL WHERE slot = ?1",
        [SLOT],
    )
    .map_err(err)?;
    Ok(())
}

/// A goal now holds code work under the target.
pub fn lock(conn: &Connection, work_id: &str) -> R<()> {
    conn.execute("UPDATE ultra_checklist SET locked_by = ?2 WHERE slot = ?1", params![SLOT, work_id]).map_err(err)?;
    Ok(())
}

/// The goal's code work landed: release the lock so the next goal may change the target. The value stays.
pub fn unlock(conn: &Connection) -> R<()> {
    conn.execute("UPDATE ultra_checklist SET locked_by = NULL WHERE slot = ?1", [SLOT]).map_err(err)?;
    Ok(())
}

/// The commit the user confirmed the target at (`base_sha`), if any.
pub fn base_sha(conn: &Connection) -> Option<String> {
    conn.query_row("SELECT base_sha FROM ultra_checklist WHERE slot = ?1", [SLOT], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten().filter(|s| !s.is_empty())
}

/// Every declared slot, for the `Checklist` frame.
pub fn views(conn: &Connection, declared: &[super::SlotDecl]) -> Vec<SlotView> {
    declared
        .iter()
        .map(|d| {
            let row: Option<(Option<String>, Option<String>, Option<String>)> = conn
                .query_row("SELECT value, set_by, locked_by FROM ultra_checklist WHERE slot = ?1", [d.id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .optional()
                .ok()
                .flatten();
            let (value, set_by, locked_by) = row.unwrap_or((None, None, None));
            SlotView {
                slot: d.id.to_string(),
                hard: d.hard,
                value: value.and_then(|v| serde_json::from_str(&v).ok()),
                set_by,
                locked_by: locked_by.filter(|s| !s.is_empty()),
            }
        })
        .collect()
}

/// What the target card needs: where the user is and what they may pick.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub reason: String,
    /// The checked-out branch; empty when none (detached, or no repo).
    pub current: String,
    pub default_branch: String,
    /// Local branches, at most 64.
    pub candidates: Vec<String>,
    /// False outside a git repository: the card offers "edit in place".
    pub repo: bool,
    /// The short sha when HEAD is detached: the card has no Yes.
    pub detached: Option<String>,
}

