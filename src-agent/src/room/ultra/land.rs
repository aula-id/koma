//! Landing the integrated work on the goal's branch (design §8.7).
//!
//! The target is always the checklist's `target_branch`. `Land` fast-forwards it to the integration
//! branch and nothing else: it never merges, rebases or pushes. `main` and `master` are allowed when
//! the user chose them, and the default branch needs its own confirm. A target the user named as a
//! new branch is created here, the only time it is written. After a successful land the checklist
//! row stays filled and its lock is released, so the next goal may change it.

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::store::{self, phase};
use super::store::RepoCol;
use super::{room_of, R};
use crate::gitx;
use crate::room::git::{journal, merge, GitEnv, GitKind, GitOp, RoomGit};
use crate::room::policy::target;
use crate::room::work::{Audience, Effect};

/// What the land prompt shows: where it lands and what it brings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub target: String,
    /// The target does not exist yet and is created at land.
    pub new_branch: bool,
    pub integration_branch: String,
    pub tasks: usize,
    pub commits: usize,
    pub adds: i64,
    pub dels: i64,
    pub files: usize,
    /// The integration head, which every task integrated was tested on.
    pub tested_on: String,
    /// The target is the repository's default branch: the prompt adds its extra warning and needs a confirm.
    pub default_branch: bool,
    pub landed: bool,
}

/// The repo that lands: the room's first (the only one of a room opened inside a repo). Landing across
/// several repos at once is the all-or-nothing land (M16 S3).
fn primary(conn: &Connection) -> Option<(String, GitEnv)> {
    let room = room_of(conn)?;
    let id = if room.repos.contains_key(crate::room::git::DOT) { crate::room::git::DOT.to_string() } else { room.repos.keys().next()?.clone() };
    let env = room.repos.get(&id)?.clone();
    Some((id, env))
}

/// What the land does with the target: a goal's branch is an existing one or a new one, whichever git says now.
fn land_kind(env: &GitEnv, kind: &str, name: &str) -> String {
    match kind {
        "goal" if gitx::ref_exists(&env.repo, &format!("refs/heads/{name}")) => "branch".to_string(),
        "goal" => "new".to_string(),
        other => other.to_string(),
    }
}

/// A room with more than one repo lands all or nothing; a room with one lands as it always did.
fn multi(conn: &Connection) -> Option<RoomGit> {
    room_of(conn).filter(|room| room.repos.len() > 1)
}

/// The repos with at least one integrated task, in repo order: the ones a land touches.
fn touched(conn: &Connection, room: &RoomGit) -> R<Vec<String>> {
    let tasks = store::all_tasks(conn)?;
    let ids: std::collections::BTreeSet<&str> = tasks.iter().filter(|t| t.phase == phase::INTEGRATED).map(|t| t.repo.as_str()).collect();
    Ok(room.repos.keys().filter(|id| ids.contains(id.as_str())).cloned().collect())
}

/// This repo's last land is what its integration branch holds now.
fn landed_here(conn: &Connection, id: &str) -> bool {
    store::repo_row(conn, id).ok().flatten().is_some_and(|row| super::goal::is_landed(&row))
}

fn landed_of(conn: &Connection) -> Option<String> {
    if let Some(room) = multi(conn) {
        let ids = touched(conn, &room).ok()?;
        let heads: Vec<String> = ids.iter().filter(|id| landed_here(conn, id)).filter_map(|id| store::repo_get(conn, id, RepoCol::Landed)).collect();
        return (!ids.is_empty() && heads.len() == ids.len()).then(|| heads.join(","));
    }
    let (id, _) = primary(conn)?;
    landed_here(conn, &id).then(|| store::repo_get(conn, &id, RepoCol::Landed)).flatten()
}

fn base_commit_of(conn: &Connection) -> String {
    primary(conn).and_then(|(id, _)| store::repo_get(conn, &id, RepoCol::BaseCommit)).unwrap_or_default()
}

fn integrated_count(conn: &Connection) -> R<(usize, bool)> {
    let tasks = store::all_tasks(conn)?;
    let integrated = tasks.iter().filter(|t| t.phase == phase::INTEGRATED).count();
    let settled = tasks.iter().all(|t| matches!(t.phase.as_str(), phase::INTEGRATED | phase::DROPPED));
    Ok((integrated, settled))
}

/// Why landing is not possible now, or `None`.
pub fn refusal(conn: &Connection) -> R<Option<String>> {
    if crate::room::policy::checklist::slot_empty(conn, target::SLOT) {
        return Ok(Some(crate::room::policy::checklist::NO_GOAL_LAND.to_string()));
    }
    if landed_of(conn).is_some() {
        return Ok(Some("This work is already landed.".to_string()));
    }
    let (integrated, settled) = integrated_count(conn)?;
    if integrated == 0 {
        return Ok(Some("Nothing is integrated yet: there is nothing to land.".to_string()));
    }
    if !settled {
        return Ok(Some("Not every task is integrated or dropped yet: land when the swarm is done.".to_string()));
    }
    if !store::queue(conn)?.is_empty() || journal::open_intents(conn) > 0 {
        return Ok(Some("A git operation or the merge queue is still busy: land once they are done.".to_string()));
    }
    Ok(None)
}

/// The refusals that come from the room's own tables and the target's kind. [`start`] and [`check`] both run it.
fn room_refusal(conn: &Connection) -> R<Option<String>> {
    if let Some(why) = room_level(conn)? {
        return Ok(Some(why));
    }
    // What lands must be what passed: a head with no passing run on it is refused, not just warned about.
    // (With several repos every repo's row carries its own tests, see [`preflight`].)
    if multi(conn).is_none() {
        if let Err(why) = tests_cover_head(conn) {
            return Ok(Some(format!("{why} Nothing lands until the tests pass on it.")));
        }
    }
    Ok(None)
}

/// The refusals that do not depend on one repo's git state.
fn room_level(conn: &Connection) -> R<Option<String>> {
    if let Some(why) = refusal(conn)? {
        return Ok(Some(why));
    }
    let Some(t) = target::value(conn) else { return Ok(Some(crate::room::policy::checklist::NO_GOAL_LAND.to_string())) };
    if !matches!(t.kind.as_str(), "branch" | "new" | "goal") {
        return Ok(Some("This goal is not on a git branch, so there is nothing to land.".to_string()));
    }
    Ok(None)
}

/// A passing test run covers the head that would land. The head is read from git, not only from the
/// room's record of it, so a commit put on the integration branch outside koma counts as untested.
fn tests_cover_head(conn: &Connection) -> Result<(), String> {
    if let Some((id, env)) = primary(conn) {
        moved_outside(conn, &id, &env)?;
    }
    super::gate::final_test_refusal(conn).map_err(|why| why.to_string())
}

/// One repo's integration branch is where the room recorded it.
fn moved_outside(conn: &Connection, id: &str, env: &GitEnv) -> Result<(), String> {
    if gitx::is_repo(&env.repo) {
        let actual = gitx::rev_parse(&env.repo, &format!("refs/heads/{}", env.integration_branch())).unwrap_or_default();
        let recorded = super::gate::int_head(conn, id).unwrap_or_default();
        if !actual.is_empty() && !recorded.is_empty() && actual != recorded {
            return Err(format!("The integration branch moved outside koma (now {}).", &actual[..actual.len().min(12)]));
        }
    }
    Ok(())
}

/// THE check before landing. The real land is [`room_refusal`] (in [`start`]) and then the daemon's
/// op, which asks [`merge::land_blocker`]; this is the same two, so what the dry run says is what the
/// real land does. `confirm_default` is the user's separate yes for the repository's default branch.
/// Reads git, so the caller is a user action, not a tick. `Some` is the refusal in the user's words.
pub fn check(conn: &Connection, confirm_default: bool) -> R<Option<String>> {
    if let Some(room) = multi(conn) {
        let (refused, rows) = preflight(conn, &room, confirm_default)?;
        return Ok(refused.or_else(|| first_problem(&rows)));
    }
    if let Some(why) = room_refusal(conn)? {
        return Ok(Some(why));
    }
    let (Some((_, env)), Some(t)) = (primary(conn), target::value(conn)) else { return Ok(None) };
    if !gitx::is_repo(&env.repo) {
        return Ok(None);
    }
    let name = t.name.clone().unwrap_or_default();
    Ok(merge::land_blocker(&env, &land_kind(&env, &t.kind, &name), &name, confirm_default))
}

/// What `/land` would do, without doing it. Answers `land_dry_run`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DryRun {
    /// The real land would go ahead (the default-branch warning, when there is one, is part of the yes).
    pub would_land: bool,
    /// Why it would not, in the user's words. Empty when it would land.
    pub refusal: String,
    pub target: String,
    /// The target's tip now (12 characters), empty for a branch that does not exist yet.
    pub target_tip: String,
    pub integration_branch: String,
    /// The integration head the land would move the target to (12 characters).
    pub integration_head: String,
    /// The target is an ancestor of the integration branch (or does not exist yet): a fast-forward is possible.
    pub ff_possible: bool,
    pub new_branch: bool,
    pub tasks: usize,
    pub commits: usize,
    pub adds: i64,
    pub dels: i64,
    pub files: usize,
    /// A passing test run covers the integration branch's current head.
    pub tests_fresh: bool,
    /// Why the tests are not fresh.
    pub tests_note: String,
    /// The user's primary working tree has no uncommitted change.
    pub tree_clean: bool,
    /// Tasks that are neither integrated nor dropped yet.
    pub unfinished: Vec<String>,
    /// The target is the repository's default branch: the confirm carries its warning.
    pub default_branch: bool,
    pub landed: bool,
    /// The single-use token a yes must echo in `land`. Empty unless `would_land`; the room sets it.
    pub token: String,
    /// One row per touched repo. Filled only when the room has more than one repo.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<RepoLandRow>,
}

/// The dry run: the same [`check`] as the real land, plus the facts the user decides on.
pub fn dry_run(conn: &Connection) -> R<DryRun> {
    if let Some(room) = multi(conn) {
        return dry_run_multi(conn, &room);
    }
    let refused = check(conn, true)?;
    let tasks = store::all_tasks(conn)?;
    let mut out = DryRun {
        would_land: refused.is_none(),
        refusal: refused.unwrap_or_default(),
        tasks: tasks.iter().filter(|t| t.phase == phase::INTEGRATED).count(),
        unfinished: tasks.iter().filter(|t| !matches!(t.phase.as_str(), phase::INTEGRATED | phase::DROPPED)).map(|t| t.id.clone()).collect(),
        landed: landed_of(conn).is_some(),
        tree_clean: true,
        ff_possible: true,
        ..Default::default()
    };
    match tests_cover_head(conn) {
        Ok(()) => out.tests_fresh = true,
        Err(why) => out.tests_note = why,
    }
    let Some((_, env)) = primary(conn) else { return Ok(out) };
    out.integration_branch = env.integration_branch();
    let Some(t) = target::value(conn) else { return Ok(out) };
    out.target = t.name.clone().unwrap_or_default();
    if !gitx::is_repo(&env.repo) {
        return Ok(out);
    }
    let int_ref = format!("refs/heads/{}", env.integration_branch());
    let int_sha = gitx::rev_parse(&env.repo, &int_ref).unwrap_or_default();
    out.integration_head = int_sha.chars().take(12).collect();
    let target_ref = format!("refs/heads/{}", out.target);
    out.new_branch = !gitx::ref_exists(&env.repo, &target_ref);
    out.default_branch = gitx::default_branch(&env.repo).as_deref() == Some(out.target.as_str());
    out.tree_clean = gitx::status_porcelain(&env.repo).map(|s| s.is_empty()).unwrap_or(true);
    if !out.new_branch {
        let tip = gitx::rev_parse(&env.repo, &target_ref).unwrap_or_default();
        out.target_tip = tip.chars().take(12).collect();
        out.ff_possible = tip == int_sha || gitx::is_ancestor(&env.repo, &tip, &int_sha);
    }
    let base = base_commit_of(conn);
    let (adds, dels, files) = gitx::numstat(&env.repo, &base, &int_ref).unwrap_or((0, 0, Vec::new()));
    out.adds = adds;
    out.dels = dels;
    out.files = files.len();
    out.commits = gitx::run_ok(&env.repo, &["rev-list", "--count", &format!("{base}..{int_ref}")]).ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0);
    Ok(out)
}

/// What the land prompt says. Reads git (counts and the default branch): the caller is a user action, not a tick.
pub fn summary(conn: &Connection) -> R<Option<Summary>> {
    if let Some(room) = multi(conn) {
        return summary_multi(conn, &room);
    }
    let Some((_, env)) = primary(conn) else { return Ok(None) };
    let Some(t) = target::value(conn) else { return Ok(None) };
    let name = t.name.clone().unwrap_or_default();
    let (tasks, _) = integrated_count(conn)?;
    let base = base_commit_of(conn);
    let int_ref = format!("refs/heads/{}", env.integration_branch());
    let (adds, dels, files) = gitx::numstat(&env.repo, &base, &int_ref).unwrap_or((0, 0, Vec::new()));
    let commits = gitx::run_ok(&env.repo, &["rev-list", "--count", &format!("{base}..{int_ref}")]).ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0);
    Ok(Some(Summary {
        new_branch: !gitx::ref_exists(&env.repo, &format!("refs/heads/{name}")),
        default_branch: gitx::default_branch(&env.repo).as_deref() == Some(name.as_str()),
        target: name,
        integration_branch: env.integration_branch(),
        tasks,
        commits,
        adds,
        dels,
        files: files.len(),
        tested_on: gitx::rev_parse(&env.repo, &int_ref).unwrap_or_default(),
        landed: landed_of(conn).is_some(),
    }))
}

/// Journal the land and emit it. `confirm_default` is the user's separate yes for the default branch.
pub fn start(conn: &Connection, env: &GitEnv, confirm_default: bool) -> R<Vec<Effect>> {
    if let Some(room) = multi(conn) {
        return start_all(conn, &room, confirm_default);
    }
    let repo = primary(conn).map_or_else(|| crate::room::git::DOT.to_string(), |(id, _)| id);
    if let Some(why) = room_refusal(conn)? {
        return Err(why);
    }
    let Some(t) = target::value(conn) else { return Err(crate::room::policy::checklist::NO_GOAL_LAND.to_string()) };
    let n = journal::with_prefix(conn, "land:")?.len() + 1;
    let op = GitOp {
        op_id: format!("land:{n}"),
        kind: GitKind::Land,
        args: json!({
            "kind": land_kind(env, &t.kind, t.name.as_deref().unwrap_or_default()), "name": t.name, "from_commit": Some(base_commit_of(conn)).filter(|b| !b.is_empty()),
            "base_sha": target::base_sha(conn), "confirm_default": confirm_default,
            "integration": env.integration_branch(),
        }),
    }
    .in_repo(&repo);
    journal::insert_intent(conn, &op)?;
    Ok(vec![Effect::Git(op)])
}

/// The land finished. Success releases the target's lock; a refusal leaves everything as it was.
pub fn land_done(conn: &Connection, repo: &str, result: &Result<Value, String>) -> R<Vec<Effect>> {
    let work_id = crate::room::work::store::active_work(conn)?.map(|w| w.id).or_else(|| store::all_tasks(conn).ok().and_then(|t| t.first().map(|t| t.work_id.clone()))).unwrap_or_default();
    let say = |text: String, nonce: String| Effect::Visible { author: "chief".to_string(), text, nonce, work_id: work_id.clone(), audience: Audience::User };
    match result {
        Ok(v) => {
            let head = v.get("head").and_then(Value::as_str).unwrap_or_default();
            let target_name = v.get("target").and_then(Value::as_str).unwrap_or_default();
            store::repo_set(conn, repo, RepoCol::Landed, head)?;
            super::goal::settle_landed(conn)?;
            let verb = if v.get("created").and_then(Value::as_bool).unwrap_or(false) { "Created and landed on" } else { "Landed on" };
            Ok(vec![say(
                format!("{verb} {target_name} at {}. Nothing was pushed.", head.chars().take(8).collect::<String>()),
                format!("ultra-landed:{head}"),
            )])
        }
        Err(e) => Ok(vec![say(format!("Landing did not happen: {e}"), format!("ultra-land-refused:{}", store::now_ms()))]),
    }
}

// ---- several repos: all or nothing (M16) ----

/// One touched repo as the land overlay shows it. The dry run and the real land read the same rows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoLandRow {
    pub repo: String,
    /// What the user calls the repo.
    pub short: String,
    /// This repo would land (or already has).
    pub ok: bool,
    /// Why not, in the user's words. Empty when `ok`.
    pub problems: Vec<String>,
    pub target_tip: String,
    pub integration_head: String,
    pub new_branch: bool,
    pub default_branch: bool,
    pub tree_clean: bool,
    pub tests_fresh: bool,
    pub ff_possible: bool,
    /// The target is checked out in another worktree.
    pub elsewhere: bool,
    pub tasks: usize,
    pub commits: usize,
    pub adds: i64,
    pub dels: i64,
    pub files: usize,
    pub landed: bool,
}

fn first_problem(rows: &[RepoLandRow]) -> Option<String> {
    rows.iter().find(|r| !r.ok).map(|r| format!("{}: {}", r.short, r.problems.first().cloned().unwrap_or_default()))
}

/// The target branch of the goal.
fn target_name(conn: &Connection) -> String {
    target::value(conn).and_then(|t| t.name).unwrap_or_default()
}

fn short_sha(sha: &str) -> String {
    sha.chars().take(12).collect()
}

/// A passing run covers this repo's head, and the integration branch is where the room left it.
fn tests_cover_repo(conn: &Connection, id: &str, env: &GitEnv) -> Result<(), String> {
    moved_outside(conn, id, env)?;
    super::gate::final_test_refusal_of(conn, id).map_err(|why| why.to_string())
}

/// THE check before an all-or-nothing land: the room's own refusal, then one row per touched repo.
/// Reads git, so the caller is a user action, not a tick. A repo that already landed is `ok`.
pub fn preflight(conn: &Connection, room: &RoomGit, confirm_default: bool) -> R<(Option<String>, Vec<RepoLandRow>)> {
    let refused = room_level(conn)?;
    let name = target_name(conn);
    let tasks = store::all_tasks(conn)?;
    let mut rows = Vec::new();
    for id in touched(conn, room)? {
        let Some(env) = room.env(&id) else { continue };
        let mut row = RepoLandRow {
            repo: id.clone(),
            short: room.short(&id),
            tasks: tasks.iter().filter(|t| t.phase == phase::INTEGRATED && t.repo == id).count(),
            tree_clean: true,
            tests_fresh: true,
            ff_possible: true,
            landed: landed_here(conn, &id),
            ..Default::default()
        };
        if row.landed {
            row.ok = true;
            rows.push(row);
            continue;
        }
        if !gitx::is_repo(&env.repo) {
            row.problems.push(format!("{} is not a git repo any more, so /land cannot include it. Nothing was landed anywhere.", row.short));
            rows.push(row);
            continue;
        }
        let int_ref = format!("refs/heads/{}", env.integration_branch());
        let int_sha = gitx::rev_parse(&env.repo, &int_ref).unwrap_or_default();
        row.integration_head = short_sha(&int_sha);
        let target_ref = format!("refs/heads/{name}");
        row.new_branch = !gitx::ref_exists(&env.repo, &target_ref);
        row.default_branch = gitx::default_branch(&env.repo).as_deref() == Some(name.as_str());
        row.tree_clean = gitx::status_porcelain(&env.repo).map(|s| s.is_empty()).unwrap_or(true);
        if !row.new_branch {
            let tip = gitx::rev_parse(&env.repo, &target_ref).unwrap_or_default();
            row.target_tip = short_sha(&tip);
            row.ff_possible = tip == int_sha || gitx::is_ancestor(&env.repo, &tip, &int_sha);
            let checked_out = matches!(gitx::current_branch(&env.repo), Some(gitx::Head::Branch(b)) if b == name);
            row.elsewhere = !checked_out && gitx::worktree_list(&env.repo).iter().any(|w| w.branch.as_deref() == Some(target_ref.as_str()));
        }
        let base = store::repo_get(conn, &id, RepoCol::BaseCommit).unwrap_or_default();
        let (adds, dels, files) = gitx::numstat(&env.repo, &base, &int_ref).unwrap_or((0, 0, Vec::new()));
        row.adds = adds;
        row.dels = dels;
        row.files = files.len();
        row.commits = gitx::run_ok(&env.repo, &["rev-list", "--count", &format!("{base}..{int_ref}")]).ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0);
        if let Err(why) = tests_cover_repo(conn, &id, env) {
            row.tests_fresh = false;
            row.problems.push(format!("{why} Nothing lands until the tests pass on it."));
        }
        let kind = if row.new_branch { "new" } else { "branch" };
        if let Some(why) = merge::land_blocker(env, kind, &name, confirm_default) {
            row.problems.push(why);
        }
        row.ok = row.problems.is_empty();
        rows.push(row);
    }
    Ok((refused, rows))
}

fn dry_run_multi(conn: &Connection, room: &RoomGit) -> R<DryRun> {
    let (refused, rows) = preflight(conn, room, true)?;
    let refusal = refused.or_else(|| first_problem(&rows));
    let tasks = store::all_tasks(conn)?;
    Ok(DryRun {
        would_land: refusal.is_none(),
        refusal: refusal.unwrap_or_default(),
        target: target_name(conn),
        integration_branch: room.first().map(GitEnv::integration_branch).unwrap_or_default(),
        ff_possible: rows.iter().all(|r| r.ff_possible),
        new_branch: rows.iter().any(|r| r.new_branch),
        tasks: rows.iter().map(|r| r.tasks).sum(),
        commits: rows.iter().map(|r| r.commits).sum(),
        adds: rows.iter().map(|r| r.adds).sum(),
        dels: rows.iter().map(|r| r.dels).sum(),
        files: rows.iter().map(|r| r.files).sum(),
        tests_fresh: rows.iter().all(|r| r.tests_fresh),
        tests_note: rows.iter().find(|r| !r.tests_fresh).map(|r| format!("{}: {}", r.short, r.problems.first().cloned().unwrap_or_default())).unwrap_or_default(),
        tree_clean: rows.iter().all(|r| r.tree_clean),
        unfinished: tasks.iter().filter(|t| !matches!(t.phase.as_str(), phase::INTEGRATED | phase::DROPPED)).map(|t| t.id.clone()).collect(),
        default_branch: rows.iter().any(|r| r.default_branch),
        landed: landed_of(conn).is_some(),
        repos: rows,
        ..Default::default()
    })
}

fn summary_multi(conn: &Connection, room: &RoomGit) -> R<Option<Summary>> {
    if target::value(conn).is_none() {
        return Ok(None);
    }
    let (_, rows) = preflight(conn, room, true)?;
    Ok(Some(Summary {
        target: target_name(conn),
        new_branch: rows.iter().any(|r| r.new_branch),
        integration_branch: room.first().map(GitEnv::integration_branch).unwrap_or_default(),
        tasks: rows.iter().map(|r| r.tasks).sum(),
        commits: rows.iter().map(|r| r.commits).sum(),
        adds: rows.iter().map(|r| r.adds).sum(),
        dels: rows.iter().map(|r| r.dels).sum(),
        files: rows.iter().map(|r| r.files).sum(),
        tested_on: rows.iter().map(|r| r.integration_head.clone()).collect::<Vec<_>>().join(","),
        default_branch: rows.iter().any(|r| r.default_branch),
        landed: landed_of(conn).is_some(),
    }))
}

/// Journal the one room-wide land. Nothing is journaled while any repo is not ready.
fn start_all(conn: &Connection, room: &RoomGit, confirm_default: bool) -> R<Vec<Effect>> {
    let (refused, rows) = preflight(conn, room, confirm_default)?;
    if let Some(why) = refused.or_else(|| first_problem(&rows)) {
        return Err(why);
    }
    let name = target_name(conn);
    let repos: Vec<Value> = rows
        .iter()
        .filter(|r| !r.landed)
        .map(|r| {
            let from = store::repo_get(conn, &r.repo, RepoCol::BaseCommit).unwrap_or_default();
            json!({ "repo": r.repo, "kind": if r.new_branch { "new" } else { "branch" }, "from_commit": from })
        })
        .collect();
    let n = journal::with_prefix(conn, "land:")?.len() + 1;
    let op = GitOp {
        op_id: format!("land:{n}"),
        kind: GitKind::LandAll,
        args: json!({ "repo": "", "branch": name, "base_sha": target::base_sha(conn), "confirm_default": confirm_default, "repos": repos }),
    };
    journal::insert_intent(conn, &op)?;
    Ok(vec![Effect::Git(op)])
}

/// The room-wide land finished. Each repo that moved is recorded as landed; the target's lock is released
/// once every touched repo has landed. A refusal moves nothing and says why.
pub fn land_all_done(conn: &Connection, result: &Result<Value, String>) -> R<Vec<Effect>> {
    let work_id = crate::room::work::store::active_work(conn)?.map(|w| w.id).or_else(|| store::all_tasks(conn).ok().and_then(|t| t.first().map(|t| t.work_id.clone()))).unwrap_or_default();
    let say = |text: String, nonce: String| Effect::Visible { author: "chief".to_string(), text, nonce, work_id: work_id.clone(), audience: Audience::User };
    let Some(room) = room_of(conn) else { return Ok(Vec::new()) };
    let rows = match result {
        Ok(v) => v.get("repos").and_then(Value::as_array).cloned().unwrap_or_default(),
        Err(e) => return Ok(vec![say(format!("Landing did not happen: {e}"), format!("ultra-land-refused:{}", store::now_ms()))]),
    };
    let target_name = target_name(conn);
    let mut effects = Vec::new();
    let (mut landed, mut failed) = (Vec::new(), Vec::new());
    for row in &rows {
        let id = row.get("repo").and_then(Value::as_str).unwrap_or_default();
        let short = room.short(id);
        if row.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            let head = row.get("head").and_then(Value::as_str).unwrap_or_default();
            store::repo_set(conn, id, RepoCol::Landed, head)?;
            let verb = if row.get("created").and_then(Value::as_bool).unwrap_or(false) { "Created and landed on" } else { "Landed on" };
            effects.push(say(format!("{verb} {target_name} in {short} at {}.", head.chars().take(8).collect::<String>()), format!("ultra-landed:{id}:{head}")));
            landed.push(short);
        } else {
            failed.push((short, row.get("error").and_then(Value::as_str).unwrap_or("it did not land").to_string()));
        }
    }
    if failed.is_empty() {
        super::goal::settle_landed(conn)?;
        effects.push(say(format!("Landed in {}. Nothing was pushed.", landed.join(", ")), format!("ultra-landed-all:{}", store::now_ms())));
    } else {
        let why: Vec<String> = failed.iter().map(|(short, e)| format!("{short}: {e}")).collect();
        let done = if landed.is_empty() { String::new() } else { format!("Landed in {}. ", landed.join(", ")) };
        effects.push(say(
            format!("{done}Not landed in {}. /land again lands what is left.", why.join("; ")),
            format!("ultra-land-partial:{}", store::now_ms()),
        ));
    }
    Ok(effects)
}
