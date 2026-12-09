//! Landing the integrated work on the user's target branch (design §8.7).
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
use super::{env_of, R, META_BASE_COMMIT, META_LANDED};
use crate::gitx;
use crate::room::git::{journal, merge, GitEnv, GitKind, GitOp};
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

fn integrated_count(conn: &Connection) -> R<(usize, bool)> {
    let tasks = store::all_tasks(conn)?;
    let integrated = tasks.iter().filter(|t| t.phase == phase::INTEGRATED).count();
    let settled = tasks.iter().all(|t| matches!(t.phase.as_str(), phase::INTEGRATED | phase::DROPPED));
    Ok((integrated, settled))
}

/// Why landing is not possible now, or `None`.
pub fn refusal(conn: &Connection) -> R<Option<String>> {
    if store::meta_get(conn, META_LANDED).is_some() {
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
    if crate::room::policy::checklist::slot_empty(conn, target::SLOT) {
        return Ok(Some(crate::room::policy::checklist::REFUSAL.to_string()));
    }
    Ok(None)
}

/// The refusals that come from the room's own tables and the target's kind. [`start`] and [`check`] both run it.
fn room_refusal(conn: &Connection) -> R<Option<String>> {
    if let Some(why) = refusal(conn)? {
        return Ok(Some(why));
    }
    let Some(t) = target::value(conn) else { return Ok(Some(crate::room::policy::checklist::REFUSAL.to_string())) };
    if !matches!(t.kind.as_str(), "branch" | "new") {
        return Ok(Some("Ultracode lands on a git branch: this target is not one.".to_string()));
    }
    // What lands must be what passed: a head with no passing run on it is refused, not just warned about.
    if let Err(why) = tests_cover_head(conn) {
        return Ok(Some(format!("{why} Nothing lands until the tests pass on it.")));
    }
    Ok(None)
}

/// A passing test run covers the head that would land. The head is read from git, not only from the
/// room's record of it, so a commit put on the integration branch outside koma counts as untested.
fn tests_cover_head(conn: &Connection) -> Result<(), String> {
    if let Some(env) = env_of(conn).filter(|env| gitx::is_repo(&env.repo)) {
        let actual = gitx::rev_parse(&env.repo, &format!("refs/heads/{}", env.integration_branch())).unwrap_or_default();
        let recorded = super::gate::int_head(conn).unwrap_or_default();
        if !actual.is_empty() && !recorded.is_empty() && actual != recorded {
            return Err(format!("The integration branch moved outside koma (now {}).", &actual[..actual.len().min(12)]));
        }
    }
    super::gate::final_test_refusal(conn).map_err(|why| why.to_string())
}

/// THE check before landing. The real land is [`room_refusal`] (in [`start`]) and then the daemon's
/// op, which asks [`merge::land_blocker`]; this is the same two, so what the dry run says is what the
/// real land does. `confirm_default` is the user's separate yes for the repository's default branch.
/// Reads git, so the caller is a user action, not a tick. `Some` is the refusal in the user's words.
pub fn check(conn: &Connection, confirm_default: bool) -> R<Option<String>> {
    if let Some(why) = room_refusal(conn)? {
        return Ok(Some(why));
    }
    let (Some(env), Some(t)) = (env_of(conn), target::value(conn)) else { return Ok(None) };
    if !gitx::is_repo(&env.repo) {
        return Ok(None);
    }
    Ok(merge::land_blocker(&env, &t.kind, &t.name.unwrap_or_default(), confirm_default))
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
}

/// The dry run: the same [`check`] as the real land, plus the facts the user decides on.
pub fn dry_run(conn: &Connection) -> R<DryRun> {
    let refused = check(conn, true)?;
    let tasks = store::all_tasks(conn)?;
    let mut out = DryRun {
        would_land: refused.is_none(),
        refusal: refused.unwrap_or_default(),
        tasks: tasks.iter().filter(|t| t.phase == phase::INTEGRATED).count(),
        unfinished: tasks.iter().filter(|t| !matches!(t.phase.as_str(), phase::INTEGRATED | phase::DROPPED)).map(|t| t.id.clone()).collect(),
        landed: store::meta_get(conn, META_LANDED).is_some(),
        tree_clean: true,
        ff_possible: true,
        ..Default::default()
    };
    match tests_cover_head(conn) {
        Ok(()) => out.tests_fresh = true,
        Err(why) => out.tests_note = why,
    }
    let Some(env) = env_of(conn) else { return Ok(out) };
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
    let base = store::meta_get(conn, META_BASE_COMMIT).unwrap_or_default();
    let (adds, dels, files) = gitx::numstat(&env.repo, &base, &int_ref).unwrap_or((0, 0, Vec::new()));
    out.adds = adds;
    out.dels = dels;
    out.files = files.len();
    out.commits = gitx::run_ok(&env.repo, &["rev-list", "--count", &format!("{base}..{int_ref}")]).ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0);
    Ok(out)
}

/// What the land prompt says. Reads git (counts and the default branch): the caller is a user action, not a tick.
pub fn summary(conn: &Connection) -> R<Option<Summary>> {
    let Some(env) = env_of(conn) else { return Ok(None) };
    let Some(t) = target::value(conn) else { return Ok(None) };
    let name = t.name.clone().unwrap_or_default();
    let (tasks, _) = integrated_count(conn)?;
    let base = store::meta_get(conn, META_BASE_COMMIT).unwrap_or_default();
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
        landed: store::meta_get(conn, META_LANDED).is_some(),
    }))
}

/// Journal the land and emit it. `confirm_default` is the user's separate yes for the default branch.
pub fn start(conn: &Connection, env: &GitEnv, confirm_default: bool) -> R<Vec<Effect>> {
    if let Some(why) = room_refusal(conn)? {
        return Err(why);
    }
    let Some(t) = target::value(conn) else { return Err(crate::room::policy::checklist::REFUSAL.to_string()) };
    let n = journal::with_prefix(conn, "land:")?.len() + 1;
    let op = GitOp {
        op_id: format!("land:{n}"),
        kind: GitKind::Land,
        args: json!({
            "kind": t.kind, "name": t.name, "from_commit": store::meta_get(conn, META_BASE_COMMIT),
            "base_sha": target::base_sha(conn), "confirm_default": confirm_default,
            "integration": env.integration_branch(),
        }),
    };
    journal::insert_intent(conn, &op)?;
    Ok(vec![Effect::Git(op)])
}

/// The land finished. Success releases the target's lock; a refusal leaves everything as it was.
pub fn land_done(conn: &Connection, result: &Result<Value, String>) -> R<Vec<Effect>> {
    let work_id = crate::room::work::store::active_work(conn)?.map(|w| w.id).or_else(|| store::all_tasks(conn).ok().and_then(|t| t.first().map(|t| t.work_id.clone()))).unwrap_or_default();
    let say = |text: String, nonce: String| Effect::Visible { author: "chief".to_string(), text, nonce, work_id: work_id.clone(), audience: Audience::User };
    match result {
        Ok(v) => {
            let head = v.get("head").and_then(Value::as_str).unwrap_or_default();
            let target_name = v.get("target").and_then(Value::as_str).unwrap_or_default();
            store::meta_set(conn, META_LANDED, head)?;
            target::unlock(conn)?;
            let verb = if v.get("created").and_then(Value::as_bool).unwrap_or(false) { "Created and landed on" } else { "Landed on" };
            Ok(vec![say(
                format!("{verb} {target_name} at {}. Nothing was pushed.", head.chars().take(8).collect::<String>()),
                format!("ultra-landed:{head}"),
            )])
        }
        Err(e) => Ok(vec![say(format!("Landing did not happen: {e}"), format!("ultra-land-refused:{}", store::now_ms()))]),
    }
}
