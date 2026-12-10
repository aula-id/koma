//! Running one [`GitOp`], and settling one after a crash.
//!
//! [`execute`] takes the per-repo lock around each mutating step, so a hold is
//! one git command or one short sequence, never a test run. Every branch is
//! under `ultra/<room8>/`, every worktree is `ultra-<room8>-*` inside the
//! worktrees folder; anything else is refused before git is called.
//!
//! [`resolve`] reads the repository and says whether an `intent` op already
//! happened (the journal row was written, the process died before it was
//! settled). Re-running an op is also safe, because each one checks first.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::{lock, merge, testrun, GitEnv, GitKind, GitOp, RoomGit};
use crate::gitx;
use crate::room::policy::paths;

/// The trailer every koma commit carries, so a replay can tell its own commit.
pub const TRAILER: &str = "Koma-Op: ";
/// The most diff text one result carries.
pub const DIFF_CAP: usize = 1024 * 1024;
/// The largest diff note kept whole on the shelf.
pub const NOTE_CAP: usize = 128 * 1024;

type R<T> = Result<T, String>;

/// Run `f` holding the repo lock: one git op's worth of work, never a test run.
pub fn with_repo_lock<T>(env: &GitEnv, f: impl FnOnce() -> R<T>) -> R<T> {
    locked(env, f)
}

pub(super) fn locked<T>(env: &GitEnv, f: impl FnOnce() -> R<T>) -> R<T> {
    let repo = lock::for_dir(&env.repo).ok_or_else(|| "this folder is not a git repository".to_string())?;
    let _held = repo.acquire(lock::ROOM_WAIT).map_err(|e| e.to_string())?;
    f()
}

pub(super) fn own_branch(env: &GitEnv, name: &str) -> R<()> {
    if !name.starts_with(&env.branch_prefix()) || name.contains("..") || name.ends_with('/') || name.ends_with(".lock") {
        return Err(format!("refusing a branch outside {}: '{name}'", env.branch_prefix()));
    }
    Ok(())
}

pub(super) fn own_worktree(env: &GitEnv, name: &str) -> R<PathBuf> {
    if !name.starts_with(&env.worktree_prefix()) {
        return Err(format!("refusing a worktree outside {}*: '{name}'", env.worktree_prefix()));
    }
    env.worktree_path(name)
}

/// Perform `op`. Idempotent: running it again after it took effect gives the same result.
pub fn execute(env: &GitEnv, op: &GitOp) -> R<Value> {
    match op.kind {
        GitKind::CreateBranch => locked(env, || create_branch(env, op)),
        GitKind::PrepareLane => locked(env, || prepare_lane(env, op)),
        GitKind::CommitLane => commit_lane(env, op),
        GitKind::SyncIntWorktree => locked(env, || sync_int(env, op)),
        GitKind::RemoveWorktree => locked(env, || {
            let path = own_worktree(env, op.arg("name"))?;
            if gitx::is_worktree(&env.repo, &path) {
                gitx::worktree_remove(&env.repo, &path)?;
            }
            let _ = gitx::worktree_prune(&env.repo);
            Ok(json!({ "removed": op.arg("name") }))
        }),
        GitKind::DeleteBranch => locked(env, || {
            let name = op.arg("name");
            own_branch(env, name)?;
            if gitx::ref_exists(&env.repo, &format!("refs/heads/{name}")) {
                gitx::delete_branch(&env.repo, name)?;
            }
            Ok(json!({ "deleted": name }))
        }),
        GitKind::BuildCandidate => locked(env, || merge::build_candidate(env, op)),
        // Not a git op: no repo lock around the run (see `testrun`).
        GitKind::RunTests => testrun::run_tests(env, op),
        GitKind::FastForward => locked(env, || merge::fast_forward(env, op)),
        GitKind::ReleaseLane => locked(env, || merge::release_lane(env, op)),
        GitKind::StartConflict => locked(env, || merge::start_conflict(env, op)),
        GitKind::CommitConflict => locked(env, || merge::commit_conflict(env, op)),
        GitKind::Land => locked(env, || merge::land(env, op)),
        // Room-wide: it needs every repo, so `execute_room` runs it. Alone, one repo cannot land the rest.
        GitKind::LandAll => Err("a room-wide land needs the whole room".to_string()),
        // The test runs in the room's worktrees die first; then this repo is emptied under its lock.
        GitKind::CleanupGoal => {
            testrun::kill_running(&env.worktrees_dir);
            crate::room::lifecycle::destroy_repo(env).map(|removed| json!({ "removed": removed }))
        }
    }
}

fn create_branch(env: &GitEnv, op: &GitOp) -> R<Value> {
    let name = op.arg("name");
    own_branch(env, name)?;
    let at = op.arg("at");
    let sha = gitx::rev_parse(&env.repo, at).ok_or_else(|| format!("'{at}' is not a commit"))?;
    if gitx::ref_exists(&env.repo, &format!("refs/heads/{name}")) {
        return Ok(json!({ "branch": name, "head": gitx::rev_parse(&env.repo, name), "existing": true }));
    }
    gitx::create_branch(&env.repo, name, &sha)?;
    Ok(json!({ "branch": name, "head": sha }))
}

pub(super) fn prepare_lane(env: &GitEnv, op: &GitOp) -> R<Value> {
    let task = op.arg("task");
    let branch = env.task_branch(task);
    own_branch(env, &branch)?;
    let path = own_worktree(env, op.arg("worktree"))?;
    let integration = env.integration_branch();
    let base = gitx::rev_parse(&env.repo, &format!("refs/heads/{integration}"))
        .ok_or_else(|| format!("the integration branch {integration} does not exist"))?;
    let branch_ref = format!("refs/heads/{branch}");
    std::fs::create_dir_all(&env.worktrees_dir).map_err(|e| format!("cannot create the worktrees folder: {e}"))?;
    if !gitx::is_worktree(&env.repo, &path) {
        let _ = gitx::worktree_prune(&env.repo);
        if path.exists() {
            return Err(format!("{} exists but is not a worktree of this repository", path.display()));
        }
        if gitx::ref_exists(&env.repo, &branch_ref) {
            gitx::worktree_add_existing(&env.repo, &path, &branch)?;
        } else {
            gitx::worktree_add_new(&env.repo, &path, &branch, &base)?;
        }
    } else if worktree_branch(env, &path).as_deref() != Some(branch_ref.as_str()) {
        // Reused for a new task: switch its branch. A dirty tree here would be lost work, but the lane
        // is idle (its last task was merged or dropped), so the leftovers are discarded.
        gitx::reset_clean(&path)?;
        if gitx::ref_exists(&env.repo, &branch_ref) {
            gitx::run_ok(&path, &["checkout", "-q", &branch])?;
        } else {
            gitx::run_ok(&path, &["checkout", "-q", "-b", &branch, &base])?;
        }
    }
    Ok(prepare_result(env, &path, &branch))
}

fn prepare_result(env: &GitEnv, path: &Path, branch: &str) -> Value {
    let head = gitx::rev_parse(path, "HEAD").unwrap_or_default();
    json!({
        "worktree": path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
        "path": path.to_string_lossy(),
        "branch": branch,
        "base": gitx::rev_parse(&env.repo, &format!("refs/heads/{branch}")).unwrap_or(head.clone()),
        "head": head,
    })
}

fn worktree_branch(env: &GitEnv, path: &Path) -> Option<String> {
    let want = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    gitx::worktree_list(&env.repo)
        .into_iter()
        .find(|w| w.path.canonicalize().unwrap_or_else(|_| w.path.clone()) == want)
        .and_then(|w| w.branch)
}

fn commit_lane(env: &GitEnv, op: &GitOp) -> R<Value> {
    let task = op.arg("task");
    let path = own_worktree(env, op.arg("worktree"))?;
    let by = op.arg("by");
    let mut message = format!("ultra({task}): {}\n\n{TRAILER}{}", op.arg("title").lines().next().unwrap_or(""), op.op_id);
    if !by.is_empty() {
        message.push_str(&format!("\nKoma-By: {by}"));
    }
    let mut restored = Vec::new();
    // The lock covers `add` and `commit` only. User hooks run inside it and are bounded by the 60 s op timeout.
    let outcome = locked(env, || {
        if committed_by(&path, &op.op_id) {
            return Ok(true);
        }
        // The tester's additions are copied from the test worktree into the author's, which the author
        // still holds, and committed there. The detached test worktree is never committed in: moving a
        // checked-out task branch with update-ref would leave the author's index and HEAD out of step.
        let from = op.arg("from_worktree");
        if !from.is_empty() {
            let copied = copy_changes(env, from, &path)?;
            if copied == 0 {
                return Ok(false);
            }
        }
        restored = restore_stray_lockfiles(&path, &owned_of(op))?;
        match gitx::commit_all(&path, &message)? {
            Some(_) => Ok(true),
            None if !from.is_empty() => Ok(false),
            None => Err("nothing changed: the worktree has no edits to commit".to_string()),
        }
    })?;
    if !outcome {
        let head = gitx::rev_parse(&path, "HEAD").unwrap_or_default();
        return Ok(json!({ "head": head, "base": op.arg("base"), "unchanged": true, "adds": 0, "dels": 0, "files": 0, "changed": [], "outside": [], "diff": "" }));
    }
    let mut result = commit_result(&path, op.arg("base"), &owned_of(op));
    if !restored.is_empty() {
        result["restored"] = json!(restored);
    }
    Ok(result)
}

/// Lockfiles a package manager rewrites as a side effect of a build or an install.
pub const LOCKFILES: [&str; 6] = ["package-lock.json", "bun.lockb", "bun.lock", "yarn.lock", "pnpm-lock.yaml", "Cargo.lock"];

/// Put every changed lockfile that lies outside `owned` back to `HEAD` (a new one is deleted), so a
/// side effect of a build never reaches the review or the diff check. Returns the files restored. A
/// task that owns no paths owns the whole repo and keeps its lockfiles.
pub fn restore_stray_lockfiles(path: &Path, owned: &[String]) -> R<Vec<String>> {
    let mut restored = Vec::new();
    if owned.is_empty() {
        return Ok(restored);
    }
    let changed = gitx::status_files(path)?;
    // A manifest the task owns and changed (a new dependency) explains its lockfile change.
    let manifests: Vec<&str> = changed.iter().map(|(_, rel)| rel.as_str()).filter(|rel| owned.iter().any(|o| paths::contains(o, rel))).collect();
    for (code, rel) in &changed {
        let (code, rel) = (code.clone(), rel.clone());
        let name = rel.rsplit(['/', '\\']).next().unwrap_or("");
        if !LOCKFILES.contains(&name) || owned.iter().any(|o| paths::contains(o, &rel)) || manifest_changed(&manifests, &rel) {
            continue;
        }
        let in_head = gitx::run_ok(path, &["cat-file", "-e", &format!("HEAD:{rel}")]).is_ok();
        if in_head {
            gitx::run_ok(path, &["checkout", "-q", "HEAD", "--", &rel])?;
        } else if code == "??" {
            std::fs::remove_file(path.join(&rel)).map_err(|e| format!("cannot restore {rel}: {e}"))?;
        } else {
            gitx::run_ok(path, &["rm", "-q", "-f", "--", &rel])?;
        }
        restored.push(rel);
    }
    Ok(restored)
}

/// Whether a manifest among `manifests` (changed files the task owns) explains lockfile `rel`: a
/// `package.json` in the same folder for the JavaScript lockfiles, any `Cargo.toml` for `Cargo.lock`.
fn manifest_changed(manifests: &[&str], rel: &str) -> bool {
    let (dir, name) = rel.rsplit_once(['/', '\\']).unwrap_or(("", rel));
    manifests.iter().any(|m| {
        let (mdir, mname) = m.rsplit_once(['/', '\\']).unwrap_or(("", m));
        if name == "Cargo.lock" {
            mname == "Cargo.toml"
        } else {
            mname == "package.json" && mdir == dir
        }
    })
}

/// Copy the files changed or added in worktree `from` into `to`. Build-cache folders and deletions are
/// left out. Returns how many files were copied.
fn copy_changes(env: &GitEnv, from: &str, to: &Path) -> R<usize> {
    let src = own_worktree(env, from)?;
    let mut copied = 0;
    for (code, rel) in gitx::status_files(&src)? {
        let rel_path = Path::new(&rel);
        let first = rel_path.components().next().map(|c| c.as_os_str().to_string_lossy().to_string()).unwrap_or_default();
        if code.contains('D') || gitx::CACHE_DIRS.contains(&first.as_str()) || rel_path.is_absolute() || rel.split(['/', '\\']).any(|c| c == "..") {
            continue;
        }
        let from_file = src.join(rel_path);
        if !from_file.is_file() {
            continue;
        }
        let to_file = to.join(rel_path);
        if let Some(parent) = to_file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("cannot copy {rel}: {e}"))?;
        }
        std::fs::copy(&from_file, &to_file).map_err(|e| format!("cannot copy {rel}: {e}"))?;
        copied += 1;
    }
    Ok(copied)
}

fn committed_by(path: &Path, op_id: &str) -> bool {
    gitx::commit_message(path, "HEAD").is_some_and(|m| m.contains(&format!("{TRAILER}{op_id}")))
}

fn owned_of(op: &GitOp) -> Vec<String> {
    op.args.get("owned_paths").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
}

/// What a commit looks like to the engine: its head, the line counts, and the edits outside the
/// task's owned paths. The daemon computes this; a model does not decide it.
pub fn commit_result(path: &Path, base: &str, owned: &[String]) -> Value {
    let head = gitx::rev_parse(path, "HEAD").unwrap_or_default();
    let (adds, dels, files) = gitx::numstat(path, base, &head).unwrap_or((0, 0, Vec::new()));
    let outside: Vec<&String> = if owned.is_empty() { Vec::new() } else { files.iter().filter(|f| !owned.iter().any(|o| paths::contains(o, f))).collect() };
    let mut diff = gitx::diff(path, base, &head).unwrap_or_default();
    if diff.len() > DIFF_CAP {
        let mut cut = DIFF_CAP;
        while !diff.is_char_boundary(cut) {
            cut -= 1;
        }
        diff.truncate(cut);
    }
    json!({ "head": head, "base": base, "adds": adds, "dels": dels, "files": files.len(), "changed": files, "outside": outside, "diff": diff })
}

fn sync_int(env: &GitEnv, op: &GitOp) -> R<Value> {
    let path = own_worktree(env, op.arg("name"))?;
    let to = gitx::rev_parse(&env.repo, op.arg("to")).ok_or_else(|| format!("'{}' is not a commit", op.arg("to")))?;
    if !gitx::is_worktree(&env.repo, &path) {
        let _ = gitx::worktree_prune(&env.repo);
        std::fs::create_dir_all(&env.worktrees_dir).map_err(|e| e.to_string())?;
        gitx::worktree_add_detached(&env.repo, &path, &to)?;
    } else {
        gitx::run_ok(&path, &["checkout", "-q", "--detach", &to])?;
    }
    Ok(json!({ "worktree": op.arg("name"), "head": to }))
}

/// Put a lane's worktree back from its branch (after a crash or a manual removal).
pub fn ensure_worktree(env: &GitEnv, name: &str, branch: &str) -> R<()> {
    own_branch(env, branch)?;
    let path = own_worktree(env, name)?;
    locked(env, || {
        if gitx::is_worktree(&env.repo, &path) {
            return Ok(());
        }
        let _ = gitx::worktree_prune(&env.repo);
        std::fs::create_dir_all(&env.worktrees_dir).map_err(|e| e.to_string())?;
        gitx::worktree_add_existing(&env.repo, &path, branch)
    })
}

/// Perform `op` in the repo it names. An unknown or missing repo fails the op.
pub fn execute_room(room: &RoomGit, op: &GitOp) -> R<Value> {
    if op.kind == GitKind::LandAll {
        return land_all(room, op);
    }
    let env = room.env(op.repo()).ok_or_else(|| format!("repo {} is not available", op.repo()))?;
    execute(env, op)
}

/// [`resolve`] in the repo `op` names; `None` when that repo is unknown (the op runs again and fails).
pub fn resolve_room(room: &RoomGit, op: &GitOp) -> Option<Value> {
    if op.kind == GitKind::LandAll {
        return resolve_land_all(room, op);
    }
    resolve(room.env(op.repo())?, op)
}

/// After a crash: did this `intent` op already take effect? `Some(result)` settles it as done;
/// `None` means it did not and must run again.
pub fn resolve(env: &GitEnv, op: &GitOp) -> Option<Value> {
    match op.kind {
        GitKind::CreateBranch => {
            let name = op.arg("name");
            gitx::ref_exists(&env.repo, &format!("refs/heads/{name}")).then(|| json!({ "branch": name, "existing": true }))
        }
        GitKind::PrepareLane => {
            let branch = env.task_branch(op.arg("task"));
            let path = own_worktree(env, op.arg("worktree")).ok()?;
            let branch_ref = format!("refs/heads/{branch}");
            (gitx::is_worktree(&env.repo, &path) && worktree_branch(env, &path).as_deref() == Some(branch_ref.as_str()))
                .then(|| prepare_result(env, &path, &branch))
        }
        GitKind::CommitLane => {
            let path = own_worktree(env, op.arg("worktree")).ok()?;
            (path.is_dir() && committed_by(&path, &op.op_id)).then(|| commit_result(&path, op.arg("base"), &owned_of(op)))
        }
        GitKind::SyncIntWorktree => {
            let path = own_worktree(env, op.arg("name")).ok()?;
            let to = gitx::rev_parse(&env.repo, op.arg("to"))?;
            (path.is_dir() && gitx::rev_parse(&path, "HEAD").as_deref() == Some(to.as_str())).then(|| json!({ "head": to }))
        }
        GitKind::RemoveWorktree => {
            let path = own_worktree(env, op.arg("name")).ok()?;
            (!gitx::is_worktree(&env.repo, &path) && !path.exists()).then(|| json!({ "removed": op.arg("name") }))
        }
        GitKind::DeleteBranch => {
            let name = op.arg("name");
            (!gitx::ref_exists(&env.repo, &format!("refs/heads/{name}"))).then(|| json!({ "deleted": name }))
        }
        GitKind::BuildCandidate => merge::resolve_candidate(env, op),
        // A test run is always run again.
        GitKind::RunTests => None,
        GitKind::FastForward => merge::resolve_fast_forward(env, op),
        GitKind::ReleaseLane => merge::resolve_release(env, op),
        GitKind::StartConflict => merge::resolve_start_conflict(env, op),
        GitKind::CommitConflict => merge::resolve_commit_conflict(env, op),
        GitKind::Land => merge::resolve_land(env, op),
        GitKind::LandAll => None,
        GitKind::CleanupGoal => {
            if !gitx::is_repo(&env.repo) {
                return Some(json!({ "removed": 0 }));
            }
            let prefix = env.worktree_prefix();
            let worktree = gitx::worktree_list(&env.repo).iter().any(|w| w.path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix)));
            let branch = !gitx::refs_under(&env.repo, &format!("refs/heads/{}", env.branch_prefix())).is_empty();
            (!worktree && !branch && !env.target_dir().exists()).then(|| json!({ "removed": 0 }))
        }
    }
}

/// The diff note the reviewer reads. Whole up to [`NOTE_CAP`]; above it, the file list plus the
/// hunks of the files inside `owned`.
pub fn diff_note(diff: &str, owned: &[String]) -> String {
    if diff.len() <= NOTE_CAP {
        return diff.to_string();
    }
    let sections: Vec<&str> = diff.split("\ndiff --git ").collect();
    let name_of = |s: &str| -> String {
        let head = s.strip_prefix("diff --git ").unwrap_or(s).lines().next().unwrap_or("");
        head.rsplit(" b/").next().unwrap_or("").to_string()
    };
    let names: Vec<String> = sections.iter().map(|s| name_of(s)).collect();
    let mut out = format!("diff too large ({} bytes). Files changed:\n{}\n\nHunks inside the owned paths:\n", diff.len(), names.join("\n"));
    for (section, name) in sections.iter().zip(&names) {
        if !owned.is_empty() && !owned.iter().any(|o| paths::contains(o, name)) {
            continue;
        }
        let piece = if section.starts_with("diff --git ") { section.to_string() } else { format!("diff --git {section}") };
        if out.len() + piece.len() > NOTE_CAP {
            out.push_str("\n... (more hunks not shown)\n");
            break;
        }
        out.push_str(&piece);
        out.push('\n');
    }
    out
}

/// One repo of a room-wide land: what `args.repos` lists.
struct LandItem<'a> {
    repo: &'a str,
    kind: &'a str,
    from_commit: &'a str,
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn land_items(op: &GitOp) -> Vec<LandItem<'_>> {
    let mut items: Vec<LandItem<'_>> = op
        .args
        .get("repos")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| LandItem { repo: text(v, "repo"), kind: text(v, "kind"), from_commit: text(v, "from_commit") }).collect())
        .unwrap_or_default();
    // The fixed order every taker of the locks uses, so two lands cannot wait on each other.
    items.sort_by(|a, b| a.repo.cmp(b.repo));
    items
}

/// The op `merge::land` runs for one repo of a room-wide land.
fn land_one_op(op: &GitOp, item: &LandItem<'_>) -> GitOp {
    GitOp {
        op_id: op.op_id.clone(),
        kind: GitKind::Land,
        args: json!({
            "kind": item.kind, "name": op.arg("branch"), "from_commit": item.from_commit,
            "confirm_default": op.args.get("confirm_default").and_then(Value::as_bool).unwrap_or(false),
        }),
    }
}

/// `LandAll`: every listed repo's target moves, or none does. Takes every repo's lock in repo order,
/// asks every repo's blocker under the locks (any refusal moves nothing), then fast-forwards each in
/// turn. A repo already at its integration head is skipped, so running the op again after a crash
/// lands exactly the rest. A failure after the checks (I/O, a hook) is reported on that repo's row and
/// does not undo the repos that already moved.
fn land_all(room: &RoomGit, op: &GitOp) -> R<Value> {
    let items = land_items(op);
    let branch = op.arg("branch");
    let confirm = op.args.get("confirm_default").and_then(Value::as_bool).unwrap_or(false);
    let mut envs = Vec::new();
    for item in &items {
        envs.push(room.env(item.repo).ok_or_else(|| format!("repo {} is not available", item.repo))?);
    }
    let locks: Vec<lock::RepoLock> = envs.iter().map(|env| lock::for_dir(&env.repo).ok_or_else(|| "this folder is not a git repository".to_string())).collect::<R<_>>()?;
    let mut held = Vec::new();
    for lk in &locks {
        held.push(lk.acquire(lock::ROOM_WAIT).map_err(|e| e.to_string())?);
    }
    for (item, env) in items.iter().zip(&envs) {
        if let Some(why) = merge::land_blocker(env, item.kind, branch, confirm) {
            return Err(format!("{}: {why}", room.short(item.repo)));
        }
    }
    let mut rows = Vec::new();
    for (item, env) in items.iter().zip(&envs) {
        match merge::land(env, &land_one_op(op, item)) {
            Ok(v) => rows.push(json!({
                "repo": item.repo, "ok": true, "target": branch,
                "head": v.get("head").cloned().unwrap_or(Value::Null),
                "created": v.get("created").and_then(Value::as_bool).unwrap_or(false),
            })),
            Err(e) => rows.push(json!({ "repo": item.repo, "ok": false, "target": branch, "error": e })),
        }
    }
    drop(held);
    Ok(json!({ "repos": rows }))
}

/// After a crash: the room-wide land took effect when every listed repo's target is at its integration head.
fn resolve_land_all(room: &RoomGit, op: &GitOp) -> Option<Value> {
    let branch = op.arg("branch");
    let mut rows = Vec::new();
    for item in land_items(op) {
        let env = room.env(item.repo)?;
        let v = merge::resolve_land(env, &land_one_op(op, &item))?;
        rows.push(json!({ "repo": item.repo, "ok": true, "target": branch, "head": v.get("head").cloned().unwrap_or(Value::Null), "created": false }));
    }
    Some(json!({ "repos": rows }))
}
