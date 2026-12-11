//! `put_plan`: the chief's plan, validated and recorded.
//!
//! A plan is a list of tasks, each with a spec, the paths it owns and the tasks
//! it waits for. Recording it also freezes the base (the goal's branch tip),
//! creates the integration branch through the journal, and opens the goal.
//! Everything is checked before anything is written, and the goal gate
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
    /// The repo the task lives in. Empty from `parse_tasks` until `put_plan` resolves it.
    pub repo: String,
    /// A coder lane id the chief would like to take this task (`put_plan`'s optional `prefer`).
    pub prefer: Option<String>,
}

/// The repo a path (relative to the workspace root) falls in: the longest repo id that is the path
/// itself or a folder above it. `.` holds everything when it is the only repo.
pub fn repo_of<'a>(path: &str, ids: impl IntoIterator<Item = &'a String>) -> Option<&'a String> {
    ids.into_iter()
        .filter(|id| id.as_str() == crate::room::git::DOT || path == id.as_str() || path.starts_with(&format!("{id}/")))
        .max_by_key(|id| if id.as_str() == crate::room::git::DOT { 0 } else { id.len() })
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
        let repo = item.get("repo").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let prefer = item.get("prefer").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()).map(str::to_string);
        out.push(PlannedTask { id, title, spec, owned_paths: owned, depends_on, repo, prefer });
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
            if a.repo != b.repo || !concurrent(&deps, &a.id, &b.id) {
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
    old.title == new.title && old.repo == new.repo && (old.spec == new.spec || super::user::base_spec(&old.spec) == new.spec) && old.owned_paths == new.owned_paths && old.depends_on == new.depends_on
}

/// Record a plan. See the module docs for the order of checks.
pub fn put_plan(c: &PlanCtx<'_>) -> R<(Value, Vec<Effect>)> {
    let conn = c.conn;
    // Gate 2: no goal, no plan, and nothing below this line runs.
    if let Some(refusal) = checklist::refusal(conn, &[crate::room::policy::SlotDecl { id: target::SLOT, hard: true }]) {
        return Err(refusal);
    }
    // A goal that is over takes no more plan: new team work needs a new goal.
    if let Some(how) = super::goal::settled_how(conn) {
        return Err(super::goal::goal_settled(&target::goal_of(conn).map(|g| g.branch).unwrap_or_default(), how));
    }
    let room = super::room_of(conn).filter(|r| !r.repos.is_empty()).ok_or_else(|| crate::room::ultra::NO_REPOS.to_string())?;
    let scope = target::goal_of(conn).map(|g| g.scope).unwrap_or_else(|| vec![crate::room::git::DOT.to_string()]);
    let cfg = super::cfg(c.registry);
    let key = c.args.get("key").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let goal_key = key.strip_prefix("plan/").filter(|g| !g.is_empty()).ok_or("put_plan keys start with plan/<goal>")?.to_string();
    let mut incoming = parse_tasks(c.args, &cfg, c.workspace)?;
    // A preferred coder must be a coder lane of this room; the error names the valid ones.
    let coders = super::stepper::coder_ids(c.registry);
    for t in &incoming {
        if let Some(p) = t.prefer.as_deref().filter(|p| !coders.iter().any(|id| id == p)) {
            return Err(format!("task '{}': prefer '{p}' is not a coder lane in this room. Valid coder ids: {}.", t.id, if coders.is_empty() { "none".to_string() } else { coders.join(", ") }));
        }
    }
    for t in &mut incoming {
        resolve_task(&room, &scope, t)?;
    }
    if let Some(gone) = incoming.iter().find_map(|t| room.env(&t.repo).filter(|env| !crate::gitx::is_repo(&env.repo)).map(|_| &t.repo)) {
        return Err(if room.repos.len() == 1 {
            "This folder is not a git repo any more, so the plan cannot go ahead. Ask the user to restore it, or propose a new goal.".to_string()
        } else {
            format!("{} is not a git repo any more. Leave it out of the plan, or ask the user to restore it.", room.short(gone))
        });
    }

    let existing = store::all_tasks(conn)?;
    let started = existing.iter().any(|t| t.phase != phase::QUEUED || t.owner.is_some());
    let drops = parse_drops(c.args)?;

    // The plan as it will stand: existing tasks that stay, plus the incoming ones.
    let replace = !existing.is_empty() && !started;
    let mut stands: Vec<PlannedTask> = Vec::new();
    if !replace {
        for t in existing.iter().filter(|t| t.phase != phase::DROPPED) {
            stands.push(PlannedTask { id: t.id.clone(), title: t.title.clone(), spec: t.spec.clone(), owned_paths: t.owned_paths.clone(), depends_on: t.depends_on.clone(), repo: t.repo.clone(), prefer: store::meta_get(conn, &format!("{}{}", super::user::PREFER, t.id)) });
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

    // The base of each repo is the target's tip there, frozen the first time a plan with a task in it is recorded.
    let repos: Vec<String> = stands.iter().map(|t| t.repo.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let mut bases: BTreeMap<String, (String, String)> = BTreeMap::new();
    for repo in &repos {
        let env = room.env(repo).ok_or_else(|| format!("repo {repo} is not available"))?;
        let base = match (store::repo_get(conn, repo, store::RepoCol::BaseBranch), store::repo_get(conn, repo, store::RepoCol::BaseCommit)) {
            (Some(b), Some(s)) => (b, s),
            _ => freeze_base(conn, repo, env, c.dry)?,
        };
        bases.insert(repo.clone(), base);
        if !crate::gitx::status_porcelain(&env.repo).unwrap_or_default().is_empty() {
            warnings.push(if room.repos.len() == 1 {
                "the working tree has uncommitted changes; they are not carried into the lane worktrees".to_string()
            } else {
                format!("the working tree of {} has uncommitted changes; they are not carried into the lane worktrees", room.short(repo))
            });
        }
    }
    let (base_branch, base_commit) = repos.first().and_then(|r| bases.get(r)).cloned().unwrap_or_default();
    let first_env = repos.first().and_then(|r| room.env(r)).ok_or("a plan needs at least one task that is not dropped")?;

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
    put.insert(
        "tasks".into(),
        json!(stands
            .iter()
            .map(|t| {
                let mut item = json!({ "id": t.id, "title": t.title, "spec": t.spec, "owned_paths": t.owned_paths, "depends_on": t.depends_on });
                if t.repo != crate::room::git::DOT {
                    item["repo"] = json!(t.repo);
                }
                if let Some(p) = &t.prefer {
                    item["prefer"] = json!(p);
                }
                item
            })
            .collect::<Vec<_>>()),
    );
    let test_command = c.args.get("test_command").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty());
    if test_command.is_some() && scope.len() > 1 {
        return Err("with several repos, give test_commands per repo".to_string());
    }
    if let Some(tc) = test_command {
        put.insert("test_command".into(), json!(tc));
    }
    let test_commands = test_commands_of(c.args, &room, &scope)?;
    if !test_commands.is_empty() {
        put.insert("test_commands".into(), json!(test_commands));
    }
    put.insert("expected_revision".into(), c.args.get("expected_revision").cloned().unwrap_or(json!(0)));
    if c.dry {
        return Ok((Value::Object(put), Vec::new()));
    }
    // The plain `test_command` is for the repos of this plan; `test_commands` names a command per repo.
    for repo in &repos {
        if let Some(tc) = test_commands.get(repo).map(String::as_str).or(test_command) {
            store::repo_set(conn, repo, store::RepoCol::TestCommand, tc)?;
        }
    }
    let work = match known_work {
        Some(w) => w,
        None => work_store::insert_work(conn, &goal_key, &goal_text)?,
    };

    if replace {
        for old in &existing {
            store::delete_task(conn, &old.id)?;
            store::meta_del(conn, &format!("{}{}", super::user::PREFER, old.id))?;
            store::meta_del(conn, &format!("{}{}", super::user::PREFER_WAIT, old.id))?;
        }
    }
    let mut seq = store::all_tasks(conn)?.iter().map(|t| t.seq).max().unwrap_or(0);
    for t in &stands {
        if let Some(old) = existing.iter().find(|e| e.id == t.id).filter(|_| !replace) {
            // A task that is still waiting for a coder may change whom it prefers; a started one keeps what it had.
            if old.phase == phase::QUEUED && old.owner.is_none() {
                // The call names the task: what it says (or leaves out) is the new preference.
                let named = incoming.iter().find(|i| i.id == t.id);
                if let Some(n) = named {
                    let key = format!("{}{}", super::user::PREFER, t.id);
                    if store::meta_get(conn, &key) != n.prefer {
                        match &n.prefer {
                            Some(p) => store::meta_set(conn, &key, p)?,
                            None => store::meta_del(conn, &key)?,
                        }
                        store::meta_del(conn, &format!("{}{}", super::user::PREFER_WAIT, t.id))?;
                    }
                }
            }
            continue;
        }
        seq += 1;
        store::insert_task(conn, &NewTask { id: &t.id, work_id: &work.id, seq, title: &t.title, spec: &t.spec, owned_paths: &t.owned_paths, depends_on: &t.depends_on, repo: &t.repo })?;
        if let Some(p) = &t.prefer {
            store::meta_set(conn, &format!("{}{}", super::user::PREFER, t.id), p)?;
        }
    }
    for (id, reason) in &drops {
        store::drop_task(conn, id, reason)?;
        store::meta_del(conn, &format!("{}{}", super::user::PREFER, id))?;
        store::meta_del(conn, &format!("{}{}", super::user::PREFER_WAIT, id))?;
    }
    target::lock(conn, &work.id)?;

    let mut effects = Vec::new();
    // The integration branch of each repo in the plan, through the journal, in the same transaction as this effect.
    for repo in &repos {
        let env = room.env(repo).ok_or_else(|| format!("repo {repo} is not available"))?;
        // A single-repo room keeps naming its op after the room id; other repos after their id.
        let key = if repo == crate::room::git::DOT { env.room8.clone() } else { repo.clone() };
        let prefix = format!("integration:{key}:");
        let rows = journal::with_prefix(conn, &prefix)?;
        let have_integration = rows.iter().any(|r| r.state != journal::FAILED) || store::repo_get(conn, repo, store::RepoCol::IntHead).is_some();
        if !have_integration {
            let (_, base) = &bases[repo];
            let op = GitOp {
                op_id: format!("{prefix}{}", rows.len() + 1),
                kind: GitKind::CreateBranch,
                args: json!({ "name": env.integration_branch(), "at": base }),
            }
            .in_repo(repo);
            journal::insert_intent(conn, &op)?;
            store::repo_set(conn, repo, store::RepoCol::Integration, &env.integration_branch())?;
            effects.push(Effect::Git(op));
        }
    }
    let single = repos.len() == 1 && repos[0] == crate::room::git::DOT;
    let shorts = repos.iter().map(|r| room.short(r)).collect::<Vec<_>>().join(", ");
    let text = if single {
        format!("Plan recorded for {goal_key}: {} task(s) on {base_branch}.", stands.len())
    } else {
        let goal_branch = target::goal_of(conn).map(|g| g.branch).unwrap_or(base_branch.clone());
        format!("Plan recorded for {goal_key}: {} task(s) on {goal_branch} in {shorts}.", stands.len())
    };
    effects.push(Effect::Visible {
        author: "chief".to_string(),
        text,
        nonce: format!("ultra-plan:{}:{}", work.id, store::now_ms()),
        work_id: work.id.clone(),
        audience: Audience::Team,
    });
    let mut value = json!({
        "ok": true,
        "tasks": stands.len(),
        "base": { "branch": base_branch, "commit": base_commit },
        "integration_branch": first_env.integration_branch(),
        "warnings": warnings,
        "note": plan_note(&store::all_tasks(conn)?),
    });
    if !single {
        value["bases"] = json!(bases.iter().map(|(r, (b, s))| (r.clone(), json!({ "branch": b, "commit": s }))).collect::<serde_json::Map<_, _>>());
        value["integration_branches"] = json!(repos.iter().filter_map(|r| room.env(r).map(|e| (r.clone(), json!(e.integration_branch())))).collect::<serde_json::Map<_, _>>());
    }
    Ok((value, effects))
}

/// What the plan reply tells the chief to do next: end the turn, unless tasks are stuck and need it.
pub(super) fn plan_note(tasks: &[store::Task]) -> String {
    let blocked = tasks.iter().filter(|t| t.phase == store::phase::BLOCKED).count();
    if blocked == 0 {
        return "Plan recorded. End your turn: coders start as they are free, and you are woken when tasks need you.".to_string();
    }
    format!("Plan recorded. {blocked} task(s) are still blocked: retry or drop them (task_retry, or a drop in this plan).")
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

/// Freeze repo `repo`'s base from the goal: its branch (or the branch a new one starts from) and that tip now.
fn freeze_base(conn: &Connection, repo: &str, env: &GitEnv, dry: bool) -> R<(String, String)> {
    let Some(goal) = target::goal_of(conn) else {
        return Err(match target::value(conn) {
            Some(_) => "There is no goal on a branch yet. Call propose_goal with the repos and one branch name, and wait for the user's yes.".to_string(),
            None => checklist::REFUSAL.to_string(),
        });
    };
    let base = goal.repos.get(repo);
    let rev = match base {
        Some(b) if b.exists => goal.branch.clone(),
        Some(b) if !b.from.is_empty() => b.from.clone(),
        _ => "HEAD".to_string(),
    };
    let recorded = base.map(|b| b.base_sha.clone()).filter(|s| !s.is_empty()).and_then(|s| crate::gitx::rev_parse(&env.repo, &s));
    // A new branch starts where the user saw it start (the sha the goal checked), not wherever the
    // starting branch has moved since.
    let sha = match base {
        Some(b) if !b.exists => recorded.or_else(|| crate::gitx::rev_parse(&env.repo, &rev)),
        _ => crate::gitx::rev_parse(&env.repo, &rev).or(recorded),
    }
    .ok_or_else(|| format!("cannot resolve the base '{rev}' in this repository"))?;
    let branch = goal.branch;
    if !dry {
        store::repo_set(conn, repo, store::RepoCol::BaseBranch, &branch)?;
        store::repo_set(conn, repo, store::RepoCol::BaseCommit, &sha)?;
    }
    Ok((branch, sha))
}

/// Settle which repo a planned task lives in and store its paths relative to that repo. `owned_paths`
/// arrive relative to the workspace folder and start with the repo folder; a room opened inside a repo
/// has the one repo `.` and keeps them as they are.
fn resolve_task(room: &crate::room::git::RoomGit, scope: &[String], t: &mut PlannedTask) -> R<()> {
    let dot = crate::room::git::DOT;
    let ids: Vec<&String> = room.repos.keys().collect();
    let only_dot = ids.len() == 1 && ids[0] == dot;
    let named = if t.repo.is_empty() {
        None
    } else {
        let names = [t.repo.clone()];
        let resolved = super::goal::resolve_repos(room, &names).map_err(|e| format!("task '{}': {e}", t.id))?;
        Some(resolved.into_iter().next().ok_or_else(|| format!("task '{}' names the repo '{}', which is not in this room", t.id, t.repo))?)
    };
    let first_scope_short = || scope.first().map(|id| room.short(id)).unwrap_or_default();
    let mut found: Option<(String, String)> = None; // (repo, the path that put it there)
    let mut stripped: Vec<String> = Vec::new();
    if only_dot {
        found = Some((dot.to_string(), String::new()));
        stripped = t.owned_paths.clone();
    } else {
        for path in &t.owned_paths {
            let Some(repo) = repo_of(path, room.repos.keys()) else {
                return Err(format!(
                    "task '{}': '{path}' is not inside any repo. Owned paths are relative to the workspace folder and start with the repo folder, e.g. {}/src/....",
                    t.id,
                    first_scope_short()
                ));
            };
            if let Some((other, _)) = found.as_ref().filter(|(other, _)| other != repo) {
                return Err(format!(
                    "task '{}' owns paths in {} and {}: a task lives in exactly one repo. Split it into one task per repo and order them with depends_on.",
                    t.id,
                    room.short(other),
                    room.short(repo)
                ));
            }
            if repo != dot && path == repo {
                return Err(format!("task '{}': '{path}' is a whole repo. Name the files or folders inside {} instead.", t.id, room.short(repo)));
            }
            found = Some((repo.clone(), path.clone()));
            stripped.push(if repo == dot { path.clone() } else { path[repo.len() + 1..].to_string() });
        }
    }
    let repo = match (found, named) {
        (Some((repo, path)), Some(named)) if repo != named => {
            return Err(format!("task '{}' says repo '{}' but owns '{path}', which is in {}.", t.id, room.short(&named), room.short(&repo)));
        }
        (Some((repo, _)), _) => repo,
        (None, Some(named)) => named,
        (None, None) if only_dot => dot.to_string(),
        (None, None) => return Err(format!("task '{}' needs owned_paths or a repo, so the room knows which repo it lives in.", t.id)),
    };
    if !scope.contains(&repo) {
        let path = t.owned_paths.first().cloned().unwrap_or_default();
        let shorts = scope.iter().map(|id| room.short(id)).collect::<Vec<_>>().join(", ");
        return Err(format!(
            "task '{}': '{path}' is in {}, which is not in this goal's scope ({shorts}). Plan it in a repo in scope, or propose a new goal that includes {}.",
            t.id,
            room.short(&repo),
            room.short(&repo)
        ));
    }
    t.owned_paths = stripped;
    t.repo = repo;
    Ok(())
}

/// `test_commands`: one command per repo, named by id or short name, each in the goal's scope.
fn test_commands_of(args: &Value, room: &crate::room::git::RoomGit, scope: &[String]) -> R<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    let Some(map) = args.get("test_commands").and_then(Value::as_object) else { return Ok(out) };
    for (name, value) in map {
        let Some(cmd) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) else { continue };
        let id = super::goal::resolve_repos(room, std::slice::from_ref(name))?.into_iter().next().ok_or_else(|| format!("unknown repo '{name}'"))?;
        if !scope.contains(&id) {
            return Err(format!("test_commands names {}, which is not in this goal's scope.", room.short(&id)));
        }
        out.insert(id, cmd.to_string());
    }
    Ok(out)
}
