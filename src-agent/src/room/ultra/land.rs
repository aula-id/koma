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
use crate::room::git::{journal, GitEnv, GitKind, GitOp};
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
    if let Some(why) = refusal(conn)? {
        return Err(why);
    }
    let Some(t) = target::value(conn) else { return Err(crate::room::policy::checklist::REFUSAL.to_string()) };
    if !matches!(t.kind.as_str(), "branch" | "new") {
        return Err("Ultracode lands on a git branch: this target is not one.".to_string());
    }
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
