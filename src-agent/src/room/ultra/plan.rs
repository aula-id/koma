//! `put_plan`: the chief's plan, validated and recorded.
//!
//! A plan is a list of tasks, each with a spec, the paths it owns and the tasks
//! it waits for. Recording it also freezes the base (the target branch's tip),
//! creates the integration branch through the journal, and opens the goal.
//! Everything is checked before anything is written, and the target-branch gate
//! is the first check, so a refused plan leaves no row and no journal entry.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use serde_json::{json, Value};

use super::store::{self, phase, NewTask, Task};
use super::{Cfg, Disjoint, R};
use crate::room::git::{journal, GitEnv, GitKind, GitOp};
use crate::room::policy::{checklist, paths, target, PlanCtx};
use crate::room::work::{store as work_store, Audience, Effect};

/// The shortest reason a drop needs.
pub const MIN_DROP_REASON: usize = 20;
const MAX_ID: usize = 48;

/// One task as the chief wrote it, normalized.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedTask {
    pub id: String,
    pub title: String,
    pub spec: String,
    pub owned_paths: Vec<String>,
    pub depends_on: Vec<String>,
}

/// A task id is a git ref component and a lane's branch name: lowercase, digits, `.`, `_`, `-`.
pub fn valid_task_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && id != "integration"
        && !id.contains("..")
        && !id.ends_with('.')
        && !id.ends_with(".lock")
        && id.bytes().next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(|s| s.trim().to_string()).collect()).unwrap_or_default()
}

/// Read the `tasks` array. Paths are normalized against `workspace`.
pub fn parse_tasks(args: &Value, cfg: &Cfg, workspace: Option<&std::path::Path>) -> R<Vec<PlannedTask>> {
    let Some(items) = args.get("tasks").and_then(Value::as_array) else { return Err("tasks must be an array".to_string()) };
    let mut out: Vec<PlannedTask> = Vec::new();
    for item in items {
        let id = item.get("id").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if !valid_task_id(&id) {
            return Err(format!("task id '{id}' is not usable: use lowercase letters, digits, '.', '_' and '-' (at most {MAX_ID}), and not 'integration'"));
        }
        if out.iter().any(|t| t.id == id) {
            return Err(format!("task id '{id}' appears twice"));
        }
        let title = item.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let spec = item.get("spec").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if title.is_empty() || title.chars().count() > 200 {
            return Err(format!("task '{id}' needs a title of 1..200 characters"));
        }
        if spec.is_empty() {
            return Err(format!("task '{id}' needs a spec"));
        }
        let mut owned = Vec::new();
        for raw in strings(item.get("owned_paths")) {
            let norm = paths::normalize(&raw, workspace).map_err(|e| format!("task '{id}': {e}"))?;
            if !owned.contains(&norm) {
                owned.push(norm);
            }
        }
        if cfg.require_owned_paths && owned.is_empty() {
            return Err(format!("task '{id}' needs owned_paths: the files or folders only this task may change"));
        }
        let depends_on = strings(item.get("depends_on"));
        out.push(PlannedTask { id, title, spec, owned_paths: owned, depends_on });
    }
    if out.is_empty() {
        return Err("a plan needs at least one task".to_string());
    }
    Ok(out)
}

/// The `depends_on` graph, over `ids`, must name known tasks and have no cycle.
pub fn check_graph(deps: &BTreeMap<String, Vec<String>>) -> R<()> {
    for (id, list) in deps {
        for d in list {
            if d == id {
                return Err(format!("task '{id}' depends on itself"));
            }
            if !deps.contains_key(d) {
                return Err(format!("task '{id}' depends on '{d}', which is not in the plan"));
            }
        }
    }
    // Kahn: whatever cannot be peeled is in a cycle.
    let mut left: BTreeMap<&str, BTreeSet<&str>> = deps.iter().map(|(k, v)| (k.as_str(), v.iter().map(String::as_str).collect())).collect();
    loop {
        let ready: Vec<&str> = left.iter().filter(|(_, d)| d.is_empty()).map(|(k, _)| *k).collect();
        if ready.is_empty() {
            break;
        }
        for r in &ready {
            left.remove(r);
        }
        for d in left.values_mut() {
            for r in &ready {
                d.remove(r);
            }
        }
    }
    if let Some(stuck) = left.keys().next() {
        return Err(format!("depends_on has a cycle through '{stuck}'"));
    }
    Ok(())
}

/// Whether `a` and `b` may run at the same time: neither waits, directly or not, for the other.
fn concurrent(deps: &BTreeMap<String, Vec<String>>, a: &str, b: &str) -> bool {
    fn reaches(deps: &BTreeMap<String, Vec<String>>, from: &str, to: &str) -> bool {
        let mut stack = vec![from];
        let mut seen = BTreeSet::new();
        while let Some(n) = stack.pop() {
            if n == to {
                return true;
            }
            if seen.insert(n) {
                stack.extend(deps.get(n).into_iter().flatten().map(String::as_str));
            }
        }
        false
    }
    !reaches(deps, a, b) && !reaches(deps, b, a)
}

/// Pairs of tasks that may run together and own overlapping paths.
pub fn overlaps(tasks: &[PlannedTask]) -> Vec<(String, String, String, String)> {
    let deps: BTreeMap<String, Vec<String>> = tasks.iter().map(|t| (t.id.clone(), t.depends_on.clone())).collect();
    let mut out = Vec::new();
    for (i, a) in tasks.iter().enumerate() {
        for b in &tasks[i + 1..] {
            if !concurrent(&deps, &a.id, &b.id) {
                continue;
            }
            if let Some((x, y)) = a.owned_paths.iter().flat_map(|x| b.owned_paths.iter().map(move |y| (x, y))).find(|(x, y)| paths::overlaps(x, y)) {
                out.push((a.id.clone(), b.id.clone(), x.clone(), y.clone()));
            }
        }
    }
    out
}

fn same_plan(old: &Task, new: &PlannedTask) -> bool {
    // The user's retry notes are appended to the spec the chief wrote: they are not a change of plan.
    old.title == new.title && (old.spec == new.spec || super::user::base_spec(&old.spec) == new.spec) && old.owned_paths == new.owned_paths && old.depends_on == new.depends_on
}

/// Record a plan. See the module docs for the order of checks.
pub fn put_plan(c: &PlanCtx<'_>) -> R<(Value, Vec<Effect>)> {
    let conn = c.conn;
    // Gate 2: no target, no plan, and nothing below this line runs.
    if let Some(refusal) = checklist::refusal(conn, &[crate::room::policy::SlotDecl { id: target::SLOT, hard: true }]) {
        return Err(refusal);
    }
    let env = super::env_of(conn).ok_or_else(|| "This room has no repository to work in.".to_string())?;
    let cfg = super::cfg(c.registry);
    let key = c.args.get("key").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let goal_key = key.strip_prefix("plan/").filter(|g| !g.is_empty()).ok_or("put_plan keys start with plan/<goal>")?.to_string();
    let incoming = parse_tasks(c.args, &cfg, c.workspace)?;
    if !crate::gitx::is_repo(&env.repo) {
        return Err("Ultracode needs a git repository: this folder is not one.".to_string());
    }

    let existing = store::all_tasks(conn)?;
    let started = existing.iter().any(|t| t.phase != phase::QUEUED || t.owner.is_some());
    let drops = parse_drops(c.args)?;

    // The plan as it will stand: existing tasks that stay, plus the incoming ones.
    let replace = !existing.is_empty() && !started;
    let mut stands: Vec<PlannedTask> = Vec::new();
    if !replace {
        for t in existing.iter().filter(|t| t.phase != phase::DROPPED) {
            stands.push(PlannedTask { id: t.id.clone(), title: t.title.clone(), spec: t.spec.clone(), owned_paths: t.owned_paths.clone(), depends_on: t.depends_on.clone() });
        }
    }
    for t in &incoming {
        match existing.iter().find(|e| e.id == t.id) {
            Some(old) if !replace && !same_plan(old, t) => {
                return Err(format!("task '{}' was already planned and has started: its title, spec, paths and dependencies cannot change. Add a new task, or drop it with a reason.", t.id));
            }
            Some(_) if !replace => {}
            _ => stands.push(t.clone()),
        }
    }
    // Drops come out of the standing plan; a task still waited on cannot go.
    for (id, reason) in &drops {
        let Some(old) = existing.iter().find(|e| &e.id == id) else { return Err(format!("cannot drop '{id}': no such task")) };
        if matches!(old.phase.as_str(), phase::INTEGRATED | phase::DROPPED) {
            return Err(format!("cannot drop '{id}': it is {}", old.phase));
        }
        if reason.chars().count() < MIN_DROP_REASON {
            return Err(format!("dropping '{id}' needs a reason of at least {MIN_DROP_REASON} characters"));
        }
    }
    let dropped: BTreeSet<&str> = drops.iter().map(|(id, _)| id.as_str()).collect();
    stands.retain(|t| !dropped.contains(t.id.as_str()));
    let graph: BTreeMap<String, Vec<String>> = stands.iter().map(|t| (t.id.clone(), t.depends_on.clone())).collect();
    check_graph(&graph)?;
    if stands.is_empty() {
        return Err("a plan needs at least one task that is not dropped".to_string());
    }
    let mut warnings: Vec<String> = Vec::new();
    for (a, b, x, y) in overlaps(&stands) {
        let text = format!("tasks '{a}' and '{b}' can run at the same time but own overlapping paths ('{x}' and '{y}')");
        match cfg.disjoint {
            Disjoint::Refuse => return Err(format!("{text}. Give them disjoint paths or make one depend on the other.")),
            Disjoint::Warn => warnings.push(text),
            Disjoint::Off => {}
        }
    }

    // The base is the target's tip, frozen the first time a plan is recorded.
    let base_branch = store::meta_get(conn, super::META_BASE_BRANCH);
    let (base_branch, base_commit) = match (base_branch, store::meta_get(conn, super::META_BASE_COMMIT)) {
        (Some(b), Some(s)) => (b, s),
        _ => freeze_base(conn, &env, c.dry)?,
    };
    if !crate::gitx::status_porcelain(&env.repo).unwrap_or_default().is_empty() {
        warnings.push("the working tree has uncommitted changes; they are not carried into the lane worktrees".to_string());
    }

    // The goal this plan opens. The chief names it with the key: plan/<goal>.
    let goal_text = c.args.get("goal").and_then(Value::as_str).map(str::trim).filter(|g| !g.is_empty()).unwrap_or(&goal_key).to_string();
    let known_work = match work_store::work_by_key(conn, &goal_key)? {
        Some(w) if w.status == crate::room::types::WorkStatus::Active => Some(w),
        Some(_) => return Err(format!("Goal '{goal_key}' is closed. Pick a new plan key for follow-up work.")),
        None => {
            if let Some(active) = work_store::active_work(conn)? {
                return Err(format!("Continue active goal '{}' (put_plan under plan/{}), or finish it before starting another.", active.key, active.key));
            }
            None
        }
    };

    // The record on the shelf goes in before the rows, so a stale `expected_revision` fails the call whole.
    // The shelf is another connection on the same file: its write cannot happen inside this
    // transaction, so the coordinator checks (`dry`), writes the record, then applies.
    let mut put = serde_json::Map::new();
    put.insert("key".into(), json!(key));
    put.insert("goal".into(), json!(goal_text));
    put.insert("tasks".into(), json!(stands.iter().map(|t| json!({ "id": t.id, "title": t.title, "spec": t.spec, "owned_paths": t.owned_paths, "depends_on": t.depends_on })).collect::<Vec<_>>()));
    if let Some(tc) = c.args.get("test_command").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
        put.insert("test_command".into(), json!(tc));
    }
    put.insert("expected_revision".into(), c.args.get("expected_revision").cloned().unwrap_or(json!(0)));
    if c.dry {
        return Ok((Value::Object(put), Vec::new()));
    }
    if let Some(tc) = put.get("test_command").and_then(Value::as_str) {
        store::meta_set(conn, super::META_TEST_COMMAND, tc)?;
    }
    let work = match known_work {
        Some(w) => w,
        None => work_store::insert_work(conn, &goal_key, &goal_text)?,
    };

    if replace {
        for old in &existing {
            store::delete_task(conn, &old.id)?;
        }
    }
    let mut seq = store::all_tasks(conn)?.iter().map(|t| t.seq).max().unwrap_or(0);
    for t in &stands {
        if existing.iter().any(|e| e.id == t.id) && !replace {
            continue;
        }
        seq += 1;
        store::insert_task(conn, &NewTask { id: &t.id, work_id: &work.id, seq, title: &t.title, spec: &t.spec, owned_paths: &t.owned_paths, depends_on: &t.depends_on })?;
    }
    for (id, reason) in &drops {
        store::drop_task(conn, id, reason)?;
    }
    target::lock(conn, &work.id)?;

    let mut effects = Vec::new();
    // The integration branch, through the journal, in the same transaction as this effect.
    let have_integration = journal::with_prefix(conn, "integration:")?.iter().any(|r| r.state != journal::FAILED);
    if !have_integration {
        let n = journal::with_prefix(conn, "integration:")?.len() + 1;
        let op = GitOp {
            op_id: format!("integration:{}:{n}", env.room8),
            kind: GitKind::CreateBranch,
            args: json!({ "name": env.integration_branch(), "at": base_commit }),
        };
        journal::insert_intent(conn, &op)?;
        store::meta_set(conn, super::META_INTEGRATION, &env.integration_branch())?;
        effects.push(Effect::Git(op));
    }
    effects.push(Effect::Visible {
        author: "chief".to_string(),
        text: format!("Plan recorded for {goal_key}: {} task(s) on {base_branch}.", stands.len()),
        nonce: format!("ultra-plan:{}:{}", work.id, store::now_ms()),
        work_id: work.id.clone(),
        audience: Audience::Team,
    });
    let value = json!({
        "ok": true,
        "tasks": stands.len(),
        "base": { "branch": base_branch, "commit": base_commit },
        "integration_branch": env.integration_branch(),
        "warnings": warnings,
        "note": "Plan recorded. End your turn: coders start as they are free, and you are woken when tasks need you.",
    });
    Ok((value, effects))
}

fn parse_drops(args: &Value) -> R<Vec<(String, String)>> {
    let Some(list) = args.get("drop") else { return Ok(Vec::new()) };
    let Some(items) = list.as_array() else { return Err("drop must be an array of {id, reason}".to_string()) };
    items
        .iter()
        .map(|i| {
            let id = i.get("id").and_then(Value::as_str).unwrap_or("").trim().to_string();
            let reason = i.get("reason").and_then(Value::as_str).unwrap_or("").trim().to_string();
            if id.is_empty() {
                return Err("every drop names a task id".to_string());
            }
            Ok((id, reason))
        })
        .collect()
}

/// Freeze the base from the target: its branch (or the commit a new branch starts from) and tip.
fn freeze_base(conn: &Connection, env: &GitEnv, dry: bool) -> R<(String, String)> {
    let Some(value) = target::value(conn) else { return Err(checklist::REFUSAL.to_string()) };
    let (branch, rev) = match value.kind.as_str() {
        "branch" => {
            let name = value.name.clone().unwrap_or_default();
            (name.clone(), name)
        }
        "new" => (value.name.clone().unwrap_or_default(), value.from.clone().unwrap_or_default()),
        other => return Err(format!("Ultracode needs a git branch as its target (this one is '{other}').")),
    };
    let sha = crate::gitx::rev_parse(&env.repo, &rev).ok_or_else(|| format!("cannot resolve the base '{rev}' in this repository"))?;
    if !dry {
        store::meta_set(conn, super::META_BASE_BRANCH, &branch)?;
        store::meta_set(conn, super::META_BASE_COMMIT, &sha)?;
    }
    Ok((branch, sha))
}
