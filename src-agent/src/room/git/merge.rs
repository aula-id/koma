//! The merge side of the daemon's git: building the candidate, the fast-forward of the
//! integration branch, the conflict hand-off to the author, freeing a lane after its task landed,
//! and landing on the user's target.
//!
//! Every function here runs under the repo lock (the caller, [`super::ops::execute`], takes it) and
//! is idempotent: each checks what already happened before it acts, and each has a `resolve_*`
//! twin that answers, after a crash, whether the op took effect.
//!
//! Only two kinds of commit are made here, both as koma. The candidate is a `--no-ff` merge of the
//! task branch onto the integration head, built in the detached test worktree. The integration ref
//! only ever moves by a compare-and-swap `update-ref` to a candidate that was tested as merged.
//! The user's own branch is written only by [`land`], fast-forward only, and nothing is pushed.

use std::path::Path;

use serde_json::{json, Value};

use super::ops::{commit_result, own_branch, own_worktree, TRAILER};
use super::{GitEnv, GitOp};
use crate::gitx;

type R<T> = Result<T, String>;

fn head_ref(branch: &str) -> String {
    format!("refs/heads/{branch}")
}

fn committed_by(path: &Path, op_id: &str) -> bool {
    gitx::commit_message(path, "HEAD").is_some_and(|m| m.contains(&format!("{TRAILER}{op_id}")))
}

// ---- candidate ----

/// `BuildCandidate {task, branch, onto, name}`: in the test worktree, check out `onto` detached and
/// merge the task branch with `--no-ff --no-commit`, then commit. A conflict aborts the merge and
/// leaves the worktree clean; it is a result (`conflict: true`), not an error.
pub fn build_candidate(env: &GitEnv, op: &GitOp) -> R<Value> {
    let branch = op.arg("branch");
    own_branch(env, branch)?;
    let path = own_worktree(env, op.arg("name"))?;
    let onto = gitx::rev_parse(&env.repo, op.arg("onto")).ok_or_else(|| format!("'{}' is not a commit", op.arg("onto")))?;
    let task_head = gitx::rev_parse(&env.repo, &head_ref(branch)).ok_or_else(|| format!("the task branch {branch} does not exist"))?;
    if !gitx::is_worktree(&env.repo, &path) {
        let _ = gitx::worktree_prune(&env.repo);
        std::fs::create_dir_all(&env.worktrees_dir).map_err(|e| format!("cannot create the worktrees folder: {e}"))?;
        gitx::worktree_add_detached(&env.repo, &path, &onto)?;
    }
    // A half-done merge from before a crash goes first, then every leftover of the last lease.
    if gitx::has_merge_head(&path) {
        let _ = gitx::run_ok(&path, &["merge", "--abort"]);
    }
    gitx::reset_clean_keep_caches(&path)?;
    gitx::checkout_detach(&path, &onto)?;
    let merged = gitx::exec_as_koma(&path, &["merge", "--no-ff", "--no-commit", "-q", &task_head])?;
    if !merged.ok() {
        let files = gitx::unmerged_files(&path);
        if files.is_empty() {
            let said = if merged.stderr.trim().is_empty() { merged.stdout.trim() } else { merged.stderr.trim() };
            let _ = gitx::run_ok(&path, &["merge", "--abort"]);
            return Err(format!("git merge failed: {said}"));
        }
        let _ = gitx::run_ok(&path, &["merge", "--abort"]);
        gitx::reset_clean_keep_caches(&path)?;
        return Ok(json!({ "conflict": true, "files": files, "onto": onto, "task_head": task_head }));
    }
    if gitx::has_merge_head(&path) {
        let message = format!("ultra({}): merge into the integration branch\n\n{TRAILER}{}", op.arg("task"), op.op_id);
        // An internal commit: the user's commit hooks ran on the author's commits.
        gitx::run_as_koma(&path, &["commit", "-q", "--no-verify", "-m", &message])?;
    }
    let candidate = gitx::rev_parse(&path, "HEAD").ok_or("the candidate has no commit")?;
    Ok(json!({ "conflict": false, "candidate": candidate, "onto": onto, "task_head": task_head }))
}

pub fn resolve_candidate(env: &GitEnv, op: &GitOp) -> Option<Value> {
    let path = own_worktree(env, op.arg("name")).ok()?;
    if !path.is_dir() || gitx::has_merge_head(&path) || !committed_by(&path, &op.op_id) {
        return None;
    }
    let candidate = gitx::rev_parse(&path, "HEAD")?;
    let onto = gitx::rev_parse(&path, "HEAD^1")?;
    let task_head = gitx::rev_parse(&path, "HEAD^2")?;
    Some(json!({ "conflict": false, "candidate": candidate, "onto": onto, "task_head": task_head }))
}

// ---- fast-forward ----

/// `FastForward {candidate, old}`: move the integration ref from `old` to `candidate`, only if it
/// still holds `old` and `candidate` descends from it.
pub fn fast_forward(env: &GitEnv, op: &GitOp) -> R<Value> {
    let int = head_ref(&env.integration_branch());
    let candidate = gitx::rev_parse(&env.repo, op.arg("candidate")).ok_or_else(|| format!("the candidate '{}' is gone", op.arg("candidate")))?;
    let now = gitx::rev_parse(&env.repo, &int).ok_or("the integration branch does not exist")?;
    if now == candidate {
        return Ok(json!({ "head": candidate, "old": op.arg("old") }));
    }
    let old = gitx::rev_parse(&env.repo, op.arg("old")).ok_or("the old integration head is unknown")?;
    if now != old {
        return Err(format!("the integration branch moved ({now}) since the candidate was tested on {old}"));
    }
    if !gitx::is_ancestor(&env.repo, &old, &candidate) {
        return Err("the candidate does not descend from the integration head".to_string());
    }
    gitx::update_ref_cas(&env.repo, &int, &candidate, &old)?;
    Ok(json!({ "head": candidate, "old": old }))
}

pub fn resolve_fast_forward(env: &GitEnv, op: &GitOp) -> Option<Value> {
    let now = gitx::rev_parse(&env.repo, &head_ref(&env.integration_branch()))?;
    (now == gitx::rev_parse(&env.repo, op.arg("candidate"))?).then(|| json!({ "head": now, "old": op.arg("old") }))
}

// ---- lane release ----

/// `ReleaseLane {task, worktree, branch, to}`: the task landed. Reset the author's worktree and detach
/// it at the new integration head, then delete the task branch (it cannot be deleted while checked out).
/// A lane already switched to another task's branch is left alone; only the branch goes.
pub fn release_lane(env: &GitEnv, op: &GitOp) -> R<Value> {
    let branch = op.arg("branch");
    own_branch(env, branch)?;
    let path = own_worktree(env, op.arg("worktree"))?;
    let branch_ref = head_ref(branch);
    if gitx::is_worktree(&env.repo, &path) {
        let on_it = gitx::worktree_list(&env.repo)
            .into_iter()
            .find(|w| w.path.canonicalize().unwrap_or_else(|_| w.path.clone()) == path.canonicalize().unwrap_or_else(|_| path.clone()))
            .and_then(|w| w.branch)
            .as_deref()
            == Some(branch_ref.as_str());
        if on_it {
            gitx::reset_clean(&path)?;
            let to = gitx::rev_parse(&env.repo, op.arg("to")).ok_or_else(|| format!("'{}' is not a commit", op.arg("to")))?;
            gitx::checkout_detach(&path, &to)?;
        }
    }
    if gitx::ref_exists(&env.repo, &branch_ref) {
        gitx::delete_branch(&env.repo, branch)?;
    }
    Ok(json!({ "released": op.arg("worktree"), "deleted": branch }))
}

pub fn resolve_release(env: &GitEnv, op: &GitOp) -> Option<Value> {
    let branch = op.arg("branch");
    (!gitx::ref_exists(&env.repo, &head_ref(branch))).then(|| json!({ "released": op.arg("worktree"), "deleted": branch }))
}

// ---- conflicts ----

/// `StartConflict {task, worktree, integration}`: in the author's worktree, merge the integration head
/// with `--no-commit` and leave the markers. The result lists the conflicted files.
pub fn start_conflict(env: &GitEnv, op: &GitOp) -> R<Value> {
    let path = own_worktree(env, op.arg("worktree"))?;
    // The author's lane may have moved on to another task since this one was released: put it back on
    // this task's branch (the stepper only asks while the lane holds nothing else).
    let has_branch = !op.arg("task").is_empty() && gitx::ref_exists(&env.repo, &head_ref(&env.task_branch(op.arg("task"))));
    if has_branch && !gitx::has_merge_head(&path) {
        super::ops::prepare_lane(env, op)?;
    }
    if !gitx::is_worktree(&env.repo, &path) {
        return Err(format!("the author's worktree {} is gone", op.arg("worktree")));
    }
    if gitx::has_merge_head(&path) {
        return Ok(json!({ "files": gitx::unmerged_files(&path), "head": gitx::rev_parse(&path, "HEAD"), "resumed": true }));
    }
    let integration = gitx::rev_parse(&env.repo, op.arg("integration")).ok_or_else(|| format!("'{}' is not a commit", op.arg("integration")))?;
    let head = gitx::rev_parse(&path, "HEAD").unwrap_or_default();
    let merged = gitx::exec_as_koma(&path, &["merge", "--no-ff", "--no-commit", "-q", &integration])?;
    let files = gitx::unmerged_files(&path);
    if !merged.ok() && files.is_empty() {
        let said = if merged.stderr.trim().is_empty() { merged.stdout.trim() } else { merged.stderr.trim() };
        let _ = gitx::run_ok(&path, &["merge", "--abort"]);
        return Err(format!("git merge failed: {said}"));
    }
    Ok(json!({ "files": files, "head": head, "nothing": !gitx::has_merge_head(&path) }))
}

pub fn resolve_start_conflict(env: &GitEnv, op: &GitOp) -> Option<Value> {
    let path = own_worktree(env, op.arg("worktree")).ok()?;
    (path.is_dir() && gitx::has_merge_head(&path)).then(|| json!({ "files": gitx::unmerged_files(&path), "resumed": true }))
}

/// True when `text` has a conflict marker at the start of a line.
pub fn has_markers(text: &str) -> bool {
    text.lines().any(|l| l.starts_with("<<<<<<<") || l.starts_with(">>>>>>>"))
}

/// `CommitConflict {task, worktree, files, integration, prev_head}`: refuse while a marker is left in
/// any of the conflicted files; otherwise stage everything and commit the merge. The result's diff is
/// the resolution (`prev_head..new head`), and its counts and ownership check are against the
/// integration head, so they describe the task's own change.
pub fn commit_conflict(env: &GitEnv, op: &GitOp) -> R<Value> {
    let path = own_worktree(env, op.arg("worktree"))?;
    let prev = op.arg("prev_head");
    let owned: Vec<String> = op.args.get("owned_paths").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    if !committed_by(&path, &op.op_id) {
        let files: Vec<String> = op.args.get("files").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
        let mut left = Vec::new();
        for f in &files {
            let rel = Path::new(f);
            if rel.is_absolute() || f.split(['/', '\\']).any(|c| c == "..") {
                continue;
            }
            if std::fs::read_to_string(path.join(rel)).is_ok_and(|t| has_markers(&t)) {
                left.push(f.clone());
            }
        }
        if !left.is_empty() {
            return Err(format!("conflict markers (<<<<<<< or >>>>>>>) remain in {}: remove every marker and keep both sides' intent", left.join(", ")));
        }
        if gitx::has_merge_head(&path) {
            gitx::run_ok(&path, &["add", "-A"])?;
            let message = format!("ultra({}): merge the integration branch into the task\n\n{TRAILER}{}", op.arg("task"), op.op_id);
            gitx::run_as_koma(&path, &["commit", "-q", "-m", &message])?;
        } else {
            // The merge was a no-op (nothing to merge): there is nothing to commit.
            let head = gitx::rev_parse(&path, "HEAD").unwrap_or_default();
            return Ok(json!({ "head": head, "base": prev, "unchanged": head == prev, "adds": 0, "dels": 0, "files": 0, "changed": [], "outside": [], "diff": "" }));
        }
    }
    let mut out = commit_result(&path, prev, &[]);
    let head = gitx::rev_parse(&path, "HEAD").unwrap_or_default();
    let integration = op.arg("integration");
    if let Ok((adds, dels, files)) = gitx::numstat(&path, integration, &head) {
        let outside: Vec<&String> = if owned.is_empty() { Vec::new() } else { files.iter().filter(|f| !owned.iter().any(|o| crate::room::policy::paths::contains(o, f))).collect() };
        out["adds"] = json!(adds);
        out["dels"] = json!(dels);
        out["files"] = json!(files.len());
        out["outside"] = json!(outside);
    }
    out["unchanged"] = json!(head == prev);
    Ok(out)
}

pub fn resolve_commit_conflict(env: &GitEnv, op: &GitOp) -> Option<Value> {
    let path = own_worktree(env, op.arg("worktree")).ok()?;
    if !path.is_dir() || !committed_by(&path, &op.op_id) {
        return None;
    }
    let mut out = commit_result(&path, op.arg("prev_head"), &[]);
    out["unchanged"] = json!(false);
    Some(out)
}

// ---- land ----

/// The words the user reads when the primary tree is not clean.
pub fn dirty_message(changes: usize) -> String {
    format!("Your working tree must be clean before landing ({changes} change(s)): commit or stash them. Nothing was changed.")
}

/// The words the user reads when the repository's default branch has not been confirmed.
pub fn default_branch_message(name: &str) -> String {
    format!("{name} is your default branch: confirm to fast-forward it. Nothing is pushed.")
}

/// The words the user reads when the target is checked out in another worktree.
pub fn elsewhere_message(name: &str) -> String {
    format!("{name} is checked out in another worktree: switch it away first. Nothing was changed.")
}

/// The words the user reads when the target moved on.
pub fn moved_message(target: &str, env: &GitEnv) -> String {
    format!("{target} moved since the plan, so nothing was landed in any repo. Merge {} into it yourself, or tell the chief to use a new branch. Nothing was pushed.", env.integration_branch())
}

/// `Land {kind, name, from_commit, confirm_default}`: fast-forward the target to the integration
/// branch. Requires a clean primary tree. A new branch is created here (the only time it is written);
/// the checked-out target moves with `merge --ff-only`, any other with a compare-and-swap
/// `update-ref`. A target that is not a plain ancestor of the integration branch is refused. The repo's
/// default branch needs `confirm_default`. Nothing is pushed.
/// The git-state refusals of a land, in the order the real land meets them, or `None` when the target
/// can be moved now. The real land ([`land`]) and the user's dry run both ask this one function, so
/// they cannot disagree. A target that is already at the integration head is not a refusal.
pub fn land_blocker(env: &GitEnv, kind: &str, name: &str, confirm_default: bool) -> Option<String> {
    let int_sha = match gitx::rev_parse(&env.repo, &head_ref(&env.integration_branch())) {
        Some(sha) => sha,
        None => return Some("the integration branch does not exist".to_string()),
    };
    let target_ref = head_ref(name);
    let exists = gitx::ref_exists(&env.repo, &target_ref);
    if exists && gitx::rev_parse(&env.repo, &target_ref).as_deref() == Some(int_sha.as_str()) {
        return None;
    }
    if gitx::default_branch(&env.repo).as_deref() == Some(name) && !confirm_default {
        return Some(default_branch_message(name));
    }
    let dirty = gitx::status_porcelain(&env.repo).unwrap_or_default();
    if !dirty.is_empty() {
        return Some(dirty_message(dirty.len()));
    }
    if !exists {
        return (kind == "branch").then(|| format!("The branch {name} is gone, so nothing was landed. Tell the chief which branch to use instead."));
    }
    let tip = gitx::rev_parse(&env.repo, &target_ref).unwrap_or_default();
    if !gitx::is_ancestor(&env.repo, &tip, &int_sha) {
        return Some(moved_message(name, env));
    }
    let checked_out = matches!(gitx::current_branch(&env.repo), Some(gitx::Head::Branch(b)) if b == name);
    // Checked out in another worktree: update-ref would leave that worktree's index out of step. Refuse.
    if !checked_out && gitx::worktree_list(&env.repo).iter().any(|w| w.branch.as_deref() == Some(target_ref.as_str())) {
        return Some(elsewhere_message(name));
    }
    None
}

pub fn land(env: &GitEnv, op: &GitOp) -> R<Value> {
    let kind = op.arg("kind");
    let name = op.arg("name");
    if name.is_empty() || name.starts_with('-') || name.contains("..") || name.ends_with(".lock") || name.starts_with(&env.branch_prefix()) {
        return Err(format!("'{name}' is not a branch koma may land on"));
    }
    if !matches!(kind, "branch" | "new") {
        return Err(format!("This goal is not on a branch (it is a '{kind}'), so it cannot be landed."));
    }
    let integration = head_ref(&env.integration_branch());
    let int_sha = gitx::rev_parse(&env.repo, &integration).ok_or("the integration branch does not exist")?;
    let target_ref = head_ref(name);
    let exists = gitx::ref_exists(&env.repo, &target_ref);
    if exists && gitx::rev_parse(&env.repo, &target_ref).as_deref() == Some(int_sha.as_str()) {
        return Ok(json!({ "target": name, "head": int_sha, "already": true }));
    }
    if let Some(why) = land_blocker(env, kind, name, op.args.get("confirm_default").and_then(Value::as_bool).unwrap_or(false)) {
        return Err(why);
    }
    let mut created = false;
    if !exists {
        let from = gitx::rev_parse(&env.repo, op.arg("from_commit")).ok_or_else(|| format!("the commit {name} should start from ('{}') is gone", op.arg("from_commit")))?;
        gitx::create_branch(&env.repo, name, &from)?;
        created = true;
    }
    let tip = gitx::rev_parse(&env.repo, &target_ref).ok_or("The branch has no commits yet, so there is nothing to land onto.")?;
    if !gitx::is_ancestor(&env.repo, &tip, &int_sha) {
        return Err(moved_message(name, env));
    }
    let checked_out = matches!(gitx::current_branch(&env.repo), Some(gitx::Head::Branch(b)) if b == name);
    let how = if checked_out {
        gitx::run_ok(&env.repo, &["merge", "--ff-only", "-q", &int_sha]).map_err(|e| format!("{e}. {}", moved_message(name, env)))?;
        "merge --ff-only"
    } else {
        gitx::update_ref_cas(&env.repo, &target_ref, &int_sha, &tip).map_err(|e| format!("{e}. {}", moved_message(name, env)))?;
        "update-ref"
    };
    Ok(json!({ "target": name, "head": int_sha, "old": tip, "created": created, "how": how }))
}

pub fn resolve_land(env: &GitEnv, op: &GitOp) -> Option<Value> {
    let int_sha = gitx::rev_parse(&env.repo, &head_ref(&env.integration_branch()))?;
    let now = gitx::rev_parse(&env.repo, &head_ref(op.arg("name")))?;
    (now == int_sha).then(|| json!({ "target": op.arg("name"), "head": int_sha, "already": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_are_found_at_the_start_of_a_line_only() {
        assert!(has_markers("a\n<<<<<<< HEAD\nb\n"));
        assert!(has_markers("a\n>>>>>>> branch\n"));
        assert!(!has_markers("a\n  <<<<<<< indented\nb = \"<<<<<<<\"\n"));
        assert!(!has_markers("======= alone is not enough\n"));
    }
}
