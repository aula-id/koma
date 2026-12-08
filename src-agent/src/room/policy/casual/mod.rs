//! The casual room's policy: a small dev team beside the user's chat.
//!
//! Two kinds exist, `code` and `investigation`, both taken by coders (the
//! `coder` role, so user `coder-*` lanes work too). `code` changes files in the
//! user's own folder and waits for the target branch (the checklist's hard
//! slot); `investigation` only reads and runs with no target. There is no
//! confirmation queue, no probe and no review: a goal finishes when it has at
//! least one assignment and every live one has passed. With coders side by side
//! (`max_parallel_code > 1`) each code assignment owns disjoint paths and a
//! coder's write outside them is refused.

use rusqlite::Connection;
use serde_json::Value;

use super::{
    paths, BatchCtx, Draft, DispatchCtx, FinishCtx, Gate, GitMode, GoalCtx, GoalPlan, ItemCtx, PresetPolicy, SlotDecl, R,
};
use crate::room::browse::Browse;
use crate::room::clerk::audit::{generic_checks, AuditInput, Finding, FindingKind};
use crate::room::registry::Registry;
use crate::room::shelf::{Shelf, ShelfEntry};
use crate::room::trajectory::gate;
use crate::room::types::{AssignmentKind, AssignmentStatus, Outcome, Reference, WorkStatus};
use crate::room::work::model::{Assignment, Work};
use crate::room::work::Effect;

const KINDS: [AssignmentKind; 2] = [AssignmentKind::Code, AssignmentKind::Investigation];
const SLOTS: [SlotDecl; 1] = [SlotDecl { id: super::target::SLOT, hard: true }];
/// The roles that take assignments at all.
const SPECIALISTS: [&str; 1] = ["coder"];

/// What a read-only lane gets when it tries to change a file or run a command.
pub const READ_ONLY_REFUSAL: &str = "Refused: an investigation only reads. Use read, grep, glob and dir_list, and report what you found; the Chief hands out a code assignment for changes.";

pub struct CasualPolicy;

/// How many code assignments the registry lets run at once.
pub fn parallel_code(registry: &Registry) -> u32 {
    registry.preset.limits.max_parallel_code.unwrap_or(1)
}

impl PresetPolicy for CasualPolicy {
    fn id(&self) -> &'static str {
        "casual"
    }

    fn kinds(&self) -> &[AssignmentKind] {
        &KINDS
    }

    fn roles_for(&self, kind: AssignmentKind, registry: &Registry) -> Vec<String> {
        registry.preset.routing.get(kind.as_str()).cloned().unwrap_or_default()
    }

    fn refusal(&self, kind: AssignmentKind, registry: &Registry) -> String {
        registry
            .preset
            .messages
            .get(kind.as_str())
            .cloned()
            .unwrap_or_else(|| format!("No role may take {}", kind.as_str()))
    }

    fn is_production(&self, _kind: AssignmentKind) -> bool {
        false
    }

    fn may_reference(&self, _kind: AssignmentKind) -> bool {
        false
    }

    fn writes_code(&self, kind: AssignmentKind) -> bool {
        kind == AssignmentKind::Code
    }

    fn specialists(&self) -> &[&'static str] {
        &SPECIALISTS
    }

    fn check_goal(&self, c: &GoalCtx<'_>) -> R<GoalPlan> {
        // Any later round on a goal key may add goal text: casual has no verification round, so a
        // follow-up is always more code or more investigation.
        let follow_up = c.previous.is_some();
        if let Some(prev) = c.previous {
            if prev.status != WorkStatus::Active {
                return Err(format!("Goal '{}' is closed. Pick a new goal_key for follow-up work.", c.goal_key));
            }
        }
        if let Some(act) = c.active {
            if act.key != c.goal_key {
                return Err(format!(
                    "Continue active goal_key '{}', or finish it before starting another goal.",
                    act.key
                ));
            }
        }
        Ok(GoalPlan { follow_up_probe: follow_up })
    }

    fn queue_gate(&self, c: &BatchCtx<'_>) -> R<Gate> {
        // There is no confirmation queue. Additive work is welcome while a batch runs, but a coder
        // that is still busy cannot take a second assignment: the Chief is woken when it settles.
        let busy = c
            .batch
            .iter()
            .find(|a| c.work.assignments.iter().any(|p| p.status.is_pending() && p.avatar == a.avatar));
        if let Some(a) = busy {
            return Ok(Gate::Defer(serde_json::json!({
                "pending": true,
                "note": format!("{} is still working on an assignment. End your turn: you are woken when it settles. To add parallel work now, give it to an idle coder.", a.avatar)
            })));
        }
        Ok(Gate::Proceed)
    }

    fn check_first_batch(&self, _work: &Work, _batch: &[Draft]) -> R<()> {
        // A casual team also answers questions, so the first batch may be code or investigation.
        Ok(())
    }

    fn check_item(&self, c: &mut ItemCtx<'_>) -> R<()> {
        let (conn, registry) = (c.conn, c.registry);
        let item = &mut *c.item;
        let role = registry.avatar(&item.avatar).map(|a| a.role.as_str());
        if role == Some("clerk") {
            return Err("The Clerk keeps its own loop".to_string());
        }
        if !role.is_some_and(|r| self.specialists().contains(&r)) || role.and_then(|r| registry.role(r)).is_none() {
            return Err("Specialist membership required".to_string());
        }
        let allowed = self.roles_for(item.kind, registry);
        if !role.is_some_and(|r| allowed.iter().any(|x| x == r)) {
            return Err(self.refusal(item.kind, registry));
        }
        if item.reviews_id.is_some() || item.references.is_some() {
            return Err("Casual assignments carry no references".to_string());
        }
        if item.kind != AssignmentKind::Code {
            if item.owned_paths.is_some() {
                return Err("owned_paths belongs to code assignments".to_string());
            }
            return Ok(());
        }
        // Side by side: every code assignment names its own paths, and none may overlap.
        if self.confines_writes(registry) {
            let workspace = c.workspace;
            let declared = item.owned_paths.clone().unwrap_or_default();
            if declared.is_empty() {
                return Err("Coders are working side by side: give this code assignment owned_paths (files or folders only this coder may change).".to_string());
            }
            let mut mine: Vec<String> = Vec::new();
            for spec in &declared {
                let norm = paths::normalize(spec, workspace)?;
                if !mine.contains(&norm) {
                    mine.push(norm);
                }
            }
            for (who, theirs) in pending_code_paths(conn) {
                if let Some((a, b)) = mine.iter().flat_map(|m| theirs.iter().map(move |t| (m, t))).find(|(m, t)| paths::overlaps(m, t)) {
                    return Err(format!("owned_paths '{a}' overlaps '{b}', which {who} owns. Give each coder disjoint paths."));
                }
            }
            item.owned_paths = Some(mine);
        }
        Ok(())
    }

    fn on_task_complete(&self, _own: &Assignment, _outcome: Outcome, _refs: &[Reference], _shelf: &Shelf) -> R<()> {
        Ok(())
    }

    fn on_publish(
        &self,
        _conn: &Connection,
        _shelf: &Shelf,
        _work: &Work,
        _avatar: &str,
        _assignment_id: &str,
        _tool: &str,
        _args: &Value,
    ) -> R<Option<String>> {
        Ok(None)
    }

    fn assert_finishable(&self, c: &FinishCtx<'_>) -> R<()> {
        let live: Vec<&Assignment> = c.active.assignments.iter().filter(|a| a.status != AssignmentStatus::Superseded).collect();
        // No probe is required: a code-only or a question-only goal can finish.
        if live.is_empty() || live.iter().any(|a| a.status != AssignmentStatus::Completed || a.outcome != Some(Outcome::Passed)) {
            return Err("Required work remains unresolved".to_string());
        }
        let open = open_flags(c.conn, c.shelf)?;
        if !open.is_empty() {
            if !c.acknowledged {
                return Err(format!(
                    "The clerk has {} open flag(s): {}. Read them, then call group_finish again with ack_clerk_flags=true to acknowledge them.",
                    open.len(),
                    open.iter().map(|(_, note)| note.as_str()).collect::<Vec<_>>().join(" | ")
                ));
            }
            acknowledge(c.conn, &open)?;
        }
        Ok(())
    }

    fn dispatch(&self, _c: &DispatchCtx<'_>) -> R<Vec<Effect>> {
        Ok(Vec::new())
    }

    fn audit(&self, input: &AuditInput<'_>) -> R<Vec<Finding>> {
        let mut findings = Vec::new();
        generic_checks(input, &mut findings);
        // Coders change files in the workspace, not the shelf, so "nothing published" says nothing.
        findings.retain(|f| f.kind != FindingKind::Unpublished);
        findings.sort_by(|a, b| b.severity.cmp(&a.severity).then_with(|| a.key.cmp(&b.key)));
        Ok(findings)
    }

    fn clerk_flag_roles(&self) -> &[&'static str] {
        &["coder"]
    }

    fn oracle(&self) -> bool {
        false
    }

    fn host(&self) -> GitMode {
        GitMode::None
    }

    fn browse(&self, shelf: &Shelf) -> Browse {
        crate::room::browse::build(shelf)
    }

    fn gate_counts(&self, _items: &[ShelfEntry]) -> gate::Counts {
        gate::Counts::default()
    }

    fn checklist(&self) -> &[SlotDecl] {
        &SLOTS
    }

    fn read_only_kind(&self, kind: AssignmentKind) -> bool {
        kind == AssignmentKind::Investigation
    }

    fn branch_bound(&self) -> bool {
        true
    }

    fn serial_code_unless_confined(&self) -> bool {
        true
    }

    fn confines_writes(&self, registry: &Registry) -> bool {
        parallel_code(registry) > 1
    }
}

/// Pending code assignments of the active work and the paths each owns.
fn pending_code_paths(conn: &Connection) -> Vec<(String, Vec<String>)> {
    let Ok(Some(work)) = crate::room::work::store::active_work(conn) else { return Vec::new() };
    work.assignments
        .iter()
        .filter(|a| a.kind == AssignmentKind::Code && a.status.is_pending())
        .map(|a| (a.avatar.clone(), paths::of(conn, &a.id)))
        .filter(|(_, p)| !p.is_empty())
        .collect()
}

const ACK_DDL: &str = "CREATE TABLE IF NOT EXISTS ultra_flag_acks(flag_key TEXT PRIMARY KEY)";

/// Clerk flags of warn or stop severity the Chief has not acknowledged: (key, note).
pub(crate) fn open_flags(conn: &Connection, shelf: &Shelf) -> R<Vec<(String, String)>> {
    let entries = shelf.scan("notes/clerk/flag-").map_err(|e| e.0)?;
    let acked: Vec<String> = conn
        .prepare("SELECT flag_key FROM ultra_flag_acks")
        .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|rows| rows.filter_map(Result::ok).collect()))
        .unwrap_or_default();
    Ok(entries
        .into_iter()
        .filter(|e| !acked.contains(&e.key))
        .filter_map(|e| {
            let body: Value = serde_json::from_str(e.content.as_deref()?).ok()?;
            let severity = body.get("severity").and_then(Value::as_str)?;
            if !matches!(severity, "warn" | "stop") {
                return None;
            }
            let who = body.get("avatar").and_then(Value::as_str).unwrap_or("a lane");
            let note = body.get("note").and_then(Value::as_str).unwrap_or("");
            Some((e.key, format!("{who}: {note}")))
        })
        .collect())
}

/// Record the acknowledgement. It runs inside the finish transaction, so a
/// finish that fails afterwards leaves nothing behind.
pub(crate) fn acknowledge(conn: &Connection, open: &[(String, String)]) -> R<()> {
    let err = |e: rusqlite::Error| format!("room storage error: {e}");
    conn.execute(ACK_DDL, []).map_err(err)?;
    for (key, _) in open {
        conn.execute("INSERT OR IGNORE INTO ultra_flag_acks(flag_key) VALUES (?1)", [key]).map_err(err)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
