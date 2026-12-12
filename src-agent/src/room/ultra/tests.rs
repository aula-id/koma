//! The swarm engine against real temporary repositories: plan, fan-out, worktrees,
//! commits with the `Koma-Op` trailer, review independence, the ownership
//! auto-reject, the hard check (no orphan `intent`), and crash recovery after every
//! journal transition. Git runs through `gitx`, never a shell, so these pass on every platform.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use serde_json::{json, Value};

use super::store::{self, phase, Task};
use super::*;
use crate::room::git::{journal, ops, GitEnv, GitKind, GitOp};
use crate::room::policy::checklist::REFUSAL;
use crate::room::policy::target::Target;
use crate::room::registry::{load, source, Registry, RegistryHandle};
use crate::room::shelf::Shelf;
use crate::room::transition::Observation;
use crate::room::types::{AssignmentKind as K, AssignmentStatus as S};
use crate::room::work::{store as wstore, Caller, Coordinator, Effect, Reconciler, WorkStore};

// ---- fixtures ----

pub(crate) fn temp(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("koma-ultra-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    plain(dir.canonicalize().unwrap_or(dir))
}

/// The path without the `\\?\` verbatim prefix Windows canonicalization adds, which git cannot
/// create worktrees under.
fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub(crate) fn repo(tag: &str) -> PathBuf {
    let dir = temp(tag);
    init_repo_at(&dir);
    dir
}

/// A repo with one commit on `main` in the existing folder `dir`.
pub(crate) fn init_repo_at(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    // Windows runners default to autocrlf=true, which rewrites restored files with CRLF.
    git(dir, &["config", "core.autocrlf", "false"]);
    std::fs::create_dir_all(dir.join("src")).expect("mkdir");
    std::fs::write(dir.join("src/a.txt"), "a\n").expect("write");
    std::fs::write(dir.join("README.md"), "readme\n").expect("write");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "one"]);
}

pub(crate) fn ultracode_with(edit: impl Fn(&mut BTreeMap<String, String>)) -> Registry {
    let mut tree = source::embedded_tree("ultracode");
    edit(&mut tree);
    load::build_base("ultracode", &tree).expect("ultracode registry")
}

fn branch(name: &str) -> Target {
    Target { kind: "branch".into(), name: Some(name.into()), from: None, ..Default::default() }
}

pub(crate) struct Rig {
    pub co: Arc<Coordinator>,
    pub env: GitEnv,
    /// Every repo of the room (the one repo `.` for a rig opened inside a repo).
    pub room: crate::room::git::RoomGit,
    pub repo: PathBuf,
    pub root: PathBuf,
    registry: Registry,
    rec: Reconciler,
    /// Lanes the engine asked to start.
    pub started: Vec<crate::room::work::Assignment>,
    pub flags: Vec<String>,
    /// The severity of each flag, beside `flags`: a block flag starts no chief turn of its own.
    pub flag_severities: Vec<String>,
    /// The room notes the engine posted (`Effect::Visible`), in order.
    pub notes: Vec<String>,
    pub ran: Vec<GitOp>,
    /// The lines the engine left for the chief's next turn (`Effect::ChiefNote`), in order.
    pub chief_notes: Vec<String>,
}

pub(crate) fn rig_with(tag: &str, registry: Registry) -> Rig {
    let repo = repo(tag);
    let root = temp(&format!("{tag}-room"));
    let env = GitEnv { repo: repo.clone(), room8: "r00m1234".into(), worktrees_dir: root.join("worktrees"), slug: String::new() };
    Rig::open(registry, repo, root, crate::room::git::RoomGit::single(env))
}

/// A room opened in a folder that is not a repo, with one repo at each of `ids` (paths below the folder).
pub(crate) fn rig_multi(tag: &str, ids: &[&str]) -> Rig {
    let folder = temp(tag);
    let root = temp(&format!("{tag}-room"));
    let mut room = crate::room::git::RoomGit::empty(folder.clone(), "r00m1234".into(), root.join("worktrees"));
    for id in ids {
        let dir = folder.join(id);
        std::fs::create_dir_all(&dir).expect("mkdir");
        init_repo_at(&dir);
        room = room.with_repo(id, dir);
    }
    Rig::open(ultracode_with(|_| {}), folder, root, room)
}

pub(crate) fn rig(tag: &str) -> Rig {
    rig_with(tag, ultracode_with(|_| {}))
}

impl Rig {
    fn open(registry: Registry, repo: PathBuf, root: PathBuf, room: crate::room::git::RoomGit) -> Rig {
        let env = room.first().cloned().unwrap_or_default();
        let db = root.join("room.sqlite");
        let handle = Arc::new(RegistryHandle::from_registry(registry.clone()));
        let policy = crate::room::policy::resolve(&registry.preset.workflow).expect("policy");
        let co = Arc::new(
            Coordinator::new(WorkStore::open(&db).expect("store"), Arc::new(Shelf::open(&db).expect("shelf")), handle)
                .with_policy(policy)
                .with_workspace(Some(repo.clone()))
                .with_room_git(Some(room.clone())),
        );
        Rig { co, env, room, repo, root, registry, rec: Reconciler::new(), started: Vec::new(), flags: Vec::new(), flag_severities: Vec::new(), notes: Vec::new(), ran: Vec::new(), chief_notes: Vec::new() }
    }

    /// A restart: the same files, a new process.
    pub(crate) fn reopen(&self) -> Rig {
        Rig::open(self.registry.clone(), self.repo.clone(), self.root.clone(), self.room.clone())
    }

    pub(crate) fn set_target(&self) {
        // A room opened inside a repo takes the older frame; a room with several repos confirms a goal over all of them.
        if self.room.repos.len() == 1 && self.room.repos.contains_key(crate::room::git::DOT) {
            self.co.set_target(branch("main"), true).expect("target");
        } else {
            let draft = crate::room::ultra::goal::GoalDraft { branch: "main".into(), scope: self.room.repos.keys().cloned().collect(), ..Default::default() };
            self.co.set_goal(&draft, true).expect("goal");
        }
    }

    pub(crate) fn plan(&mut self, tasks: Value) -> Value {
        self.plan_args(json!({ "key": "plan/g1", "goal": "ship it", "tasks": tasks, "expected_revision": 0 }))
    }

    pub(crate) fn plan_args(&mut self, args: Value) -> Value {
        let out = self.co.put_plan(&args);
        self.apply(out.effects);
        out.value
    }

    pub(crate) fn tasks(&self) -> Vec<Task> {
        self.co.store().with_tx(store::all_tasks).expect("tasks")
    }

    pub(crate) fn task(&self, id: &str) -> Task {
        self.tasks().into_iter().find(|t| t.id == id).unwrap_or_else(|| panic!("no task {id}"))
    }

    pub(crate) fn rows(&self) -> Vec<journal::Row> {
        self.co.store().with_tx(|c| Ok(journal::all(c))).expect("journal")
    }

    /// Run the effects the way the actor does: git ops now (and their results back), lanes recorded.
    pub(crate) fn apply(&mut self, effects: Vec<Effect>) {
        for e in effects {
            match e {
                Effect::Git(op) => {
                    let result = ops::execute_room(&self.room, &op);
                    self.ran.push(op.clone());
                    let next = self.co.git_done(&op.op_id, &result);
                    self.apply(next);
                }
                Effect::StartLane { assignment, .. } => self.started.push(assignment),
                Effect::Flag { note, severity, .. } => {
                    self.flags.push(note);
                    self.flag_severities.push(severity);
                }
                Effect::ChiefNote { text, .. } => self.chief_notes.push(text),
                Effect::Visible { text, author, .. } if author == "room" => self.notes.push(text),
                _ => {}
            }
        }
    }

    fn pending_avatars(&self) -> Vec<String> {
        self.co.active_work().map(|w| w.assignments.iter().filter(|a| a.status.is_pending()).map(|a| a.avatar.clone()).collect()).unwrap_or_default()
    }

    /// One reconcile pass with `idle` deciding which avatars are free (default: no pending assignment).
    pub(crate) fn tick_with(&mut self, idle: &dyn Fn(&str) -> bool) {
        let observe = |_: &str| Observation { queued: true, ..Observation::default() };
        let out = self.co.reconcile(&mut self.rec, observe, idle, 1).expect("reconcile");
        self.apply(out.effects);
    }

    pub(crate) fn tick(&mut self) {
        let busy = self.pending_avatars();
        self.tick_with(&move |a| !busy.iter().any(|b| b == a));
    }

    /// Tick until the engine stops doing anything new.
    pub(crate) fn settle(&mut self) {
        for _ in 0..6 {
            let before = (self.ran.len(), self.started.len());
            self.tick();
            if before == (self.ran.len(), self.started.len()) {
                break;
            }
        }
    }

    pub(crate) fn worktree_of(&self, avatar: &str) -> PathBuf {
        self.worktree_in(avatar, crate::room::git::DOT)
    }

    /// `avatar`'s lane worktree in repo `repo`.
    pub(crate) fn worktree_in(&self, avatar: &str, repo: &str) -> PathBuf {
        let env = self.room.env(repo).or_else(|| self.room.first()).expect("repo");
        env.worktree_path(&env.lane_worktree_name(&self.registry.alias_of(avatar))).expect("path")
    }

    pub(crate) fn complete(&self, a: &crate::room::work::Assignment, refs: Value) -> Value {
        let out = self.co.call(
            &Caller::Lane { avatar: a.avatar.clone(), assignment_id: a.id.clone() },
            "group_task_complete",
            &json!({ "result": "done", "outcome": "passed", "references": refs }),
        );
        if out.value.get("error").is_none() {
            self.co.store().with_tx(|c| wstore::set_assignment_status(c, &a.id, S::Completed)).expect("status");
        }
        out.value
    }

    /// The coder of `task` writes `edits` in its worktree and finishes its run.
    pub(crate) fn code(&mut self, task: &str, edits: &[(&str, &str)]) {
        let t = self.task(task);
        let owner = t.owner.clone().expect("owner");
        let work = self.co.active_work().expect("work");
        let (_, a) = latest_code(&work, task).expect("code run");
        assert!(a.status.is_pending(), "the run already ended");
        let wt = self.worktree_in(&owner, &t.repo);
        for (path, text) in edits {
            let file = wt.join(path);
            std::fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
            std::fs::write(file, text).expect("write");
        }
        let a = a.clone();
        let out = self.complete(&a, json!([]));
        assert!(out.get("error").is_none(), "{out}");
    }

    /// The pending review of `task`'s current round by `reviewer`, published and completed.
    pub(crate) fn review(&mut self, task: &str, verdict: &str, must_fix: &[&str]) -> Value {
        let t = self.task(task);
        let work = self.co.active_work().expect("work");
        let a = reviews_of(&work, task, t.review_round).into_iter().find(|a| a.status.is_pending()).expect("a pending review").clone();
        let key = review_record_key(task, &t.head12());
        let args = json!({ "key": key, "verdict": verdict, "must_fix": must_fix, "notes": "looked", "expected_revision": 0 });
        if let Some(refusal) = self.co.pre_publish(&a.avatar, &a.id, "put_review", &args) {
            return json!({ "error": refusal });
        }
        let put = self.co.shelf_for_tests().call("put_review", &args).expect("put_review");
        self.co.on_publish(&a.avatar, &a.id, "put_review", &args);
        let out = self.complete(&a, json!([{ "key": key, "revision": put["revision"] }]));
        assert!(out.get("error").is_none(), "{out}");
        put
    }
}

fn two_tasks() -> Value {
    json!([
        { "id": "t1", "title": "first", "spec": "do the first thing", "owned_paths": ["src/one"] },
        { "id": "t2", "title": "second", "spec": "do the second", "owned_paths": ["src/two"], "depends_on": ["t1"] },
    ])
}

fn one_task() -> Value {
    json!([{ "id": "t1", "title": "first", "spec": "do the first thing", "owned_paths": ["src/one"] }])
}

fn is_err(v: &Value) -> bool {
    v.get("error").is_some()
}

// ---- the plan ----

#[test]
fn a_plan_without_a_target_is_refused_and_leaves_nothing_behind() {
    let mut r = rig("notarget");
    let out = r.plan(one_task());
    assert_eq!(out, json!({ "error": REFUSAL }));
    assert!(r.rows().is_empty(), "no orphan intent");
    assert!(r.tasks().is_empty());
    assert!(r.co.active_work().is_none());
    assert!(r.co.shelf_for_tests().peek("plan/g1").expect("peek").is_none());
    assert!(r.started.is_empty() && r.ran.is_empty());
}

#[test]
fn a_plan_is_checked_before_anything_is_written() {
    let mut r = rig("badplans");
    r.set_target();
    let cases: Vec<(Value, &str)> = vec![
        (json!([]), "at least one task"),
        (json!([{ "id": "Bad Id", "title": "t", "spec": "s", "owned_paths": ["a"] }]), "not usable"),
        (json!([{ "id": "integration", "title": "t", "spec": "s", "owned_paths": ["a"] }]), "not usable"),
        (json!([{ "id": "a", "title": "t", "spec": "s" }]), "needs owned_paths"),
        (json!([{ "id": "a", "title": "t", "spec": "s", "owned_paths": ["../x"] }]), "climbs out"),
        (json!([{ "id": "a", "title": "t", "spec": "", "owned_paths": ["a"] }]), "needs a spec"),
        (json!([{ "id": "a", "title": "t", "spec": "s", "owned_paths": ["a"], "depends_on": ["zzz"] }]), "not in the plan"),
        (json!([{ "id": "a", "title": "t", "spec": "s", "owned_paths": ["a"], "depends_on": ["a"] }]), "depends on itself"),
        (
            json!([
                { "id": "a", "title": "t", "spec": "s", "owned_paths": ["a"], "depends_on": ["b"] },
                { "id": "b", "title": "t", "spec": "s", "owned_paths": ["b"], "depends_on": ["a"] },
            ]),
            "cycle",
        ),
        (
            json!([
                { "id": "a", "title": "t", "spec": "s", "owned_paths": ["a"] },
                { "id": "a", "title": "t", "spec": "s", "owned_paths": ["b"] },
            ]),
            "twice",
        ),
    ];
    for (tasks, want) in cases {
        let out = r.plan(tasks.clone());
        assert!(out["error"].as_str().unwrap_or("").contains(want), "{tasks} -> {out}");
        assert!(r.rows().is_empty() && r.tasks().is_empty() && r.co.active_work().is_none(), "{want} left rows");
    }
}

#[test]
fn tasks_that_may_run_together_and_overlap_warn_or_are_refused_by_the_manifest() {
    let overlapping = json!([
        { "id": "a", "title": "t", "spec": "s", "owned_paths": ["src"] },
        { "id": "b", "title": "t", "spec": "s", "owned_paths": ["src/x.rs"] },
    ]);
    let ordered = json!([
        { "id": "a", "title": "t", "spec": "s", "owned_paths": ["src"] },
        { "id": "b", "title": "t", "spec": "s", "owned_paths": ["src/x.rs"], "depends_on": ["a"] },
    ]);
    let mut warn = rig("warn");
    warn.set_target();
    let out = warn.plan(overlapping.clone());
    assert!(!is_err(&out), "{out}");
    assert!(out["warnings"].to_string().contains("overlapping paths"), "{out}");
    // A dependency makes them sequential, so there is nothing to warn about.
    let mut seq = rig("seq");
    seq.set_target();
    let out = seq.plan(ordered);
    assert!(!out["warnings"].to_string().contains("overlapping"), "{out}");
    // `disjoint = "refuse"` is the manifest's call.
    let strict = ultracode_with(|t| {
        let p = t["preset.toml"].replace("disjoint = \"warn\"", "disjoint = \"refuse\"");
        t.insert("preset.toml".into(), p);
    });
    let mut refuse = rig_with("refuse", strict);
    refuse.set_target();
    let out = refuse.plan(overlapping);
    assert!(out["error"].as_str().unwrap_or("").contains("Give them disjoint paths"), "{out}");
    assert!(refuse.rows().is_empty());
}

#[test]
fn a_plan_freezes_the_base_and_creates_the_integration_branch_through_the_journal() {
    let mut r = rig("base");
    r.set_target();
    let tip = crate::gitx::rev_parse(&r.repo, "main").expect("tip");
    let out = r.plan(two_tasks());
    assert!(!is_err(&out), "{out}");
    assert_eq!(out["base"], json!({ "branch": "main", "commit": tip }));
    // The user moves on after the plan: the base does not.
    std::fs::write(r.repo.join("later.txt"), "x").expect("write");
    git(&r.repo, &["add", "."]);
    git(&r.repo, &["commit", "-q", "-m", "later"]);
    let int = format!("refs/heads/{}", r.env.integration_branch());
    assert_eq!(crate::gitx::rev_parse(&r.repo, &int).as_deref(), Some(tip.as_str()));
    let rows = r.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].op.kind, rows[0].state.as_str()), (GitKind::CreateBranch, "done"));
    // The goal holds code work now: the target is locked.
    assert!(r.co.set_target(branch("main"), true).unwrap_err().starts_with("GOAL_LOCKED"));
    // The shelf holds the plan record.
    assert!(r.co.shelf_for_tests().peek("plan/g1").expect("peek").is_some());
}

#[test]
fn replanning_is_free_until_work_starts_and_then_only_adds_or_drops() {
    let mut r = rig("replan");
    r.set_target();
    r.plan(two_tasks());
    // Nothing started: a new plan replaces the old one (and the shelf revision moves).
    let again = json!([{ "id": "only", "title": "x", "spec": "y", "owned_paths": ["src/o"] }]);
    let out = r.plan_args(json!({ "key": "plan/g1", "tasks": again, "expected_revision": 1 }));
    assert!(!is_err(&out), "{out}");
    assert_eq!(r.tasks().iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["only"]);
    assert_eq!(r.rows().len(), 1, "the integration branch is created once");
    // Work starts.
    r.settle();
    assert_eq!(r.task("only").phase, phase::CODING);
    // A started task cannot change; a new one can be added.
    let changed = json!([{ "id": "only", "title": "CHANGED", "spec": "y", "owned_paths": ["src/o"] }]);
    let out = r.plan_args(json!({ "key": "plan/g1", "tasks": changed, "expected_revision": 2 }));
    assert!(out["error"].as_str().unwrap_or("").contains("already planned and has started"), "{out}");
    let add = json!([
        { "id": "only", "title": "x", "spec": "y", "owned_paths": ["src/o"] },
        { "id": "extra", "title": "e", "spec": "e", "owned_paths": ["src/e"] },
    ]);
    let out = r.plan_args(json!({ "key": "plan/g1", "tasks": add, "expected_revision": 2 }));
    assert!(!is_err(&out), "{out}");
    assert_eq!(r.tasks().len(), 2);
    // A drop needs a reason of at least 20 characters.
    let short = r.plan_args(json!({ "key": "plan/g1", "tasks": add, "drop": [{ "id": "extra", "reason": "nope" }], "expected_revision": 3 }));
    assert!(short["error"].as_str().unwrap_or("").contains("at least 20"), "{short}");
    let ok = r.plan_args(json!({ "key": "plan/g1", "tasks": add, "drop": [{ "id": "extra", "reason": "the user no longer wants this" }], "expected_revision": 3 }));
    assert!(!is_err(&ok), "{ok}");
    assert_eq!(r.task("extra").phase, phase::DROPPED);
    assert_eq!(r.task("extra").drop_reason.as_deref(), Some("the user no longer wants this"));
}

// ---- fan-out and worktrees ----

#[test]
fn fan_out_cuts_a_branch_and_a_worktree_for_a_free_coder_and_leaves_the_users_branch_alone() {
    let mut r = rig("fan");
    r.set_target();
    r.plan(two_tasks());
    r.settle();
    let t1 = r.task("t1");
    // The first lineup coder, in plan order, takes the first ready task. t2 waits for t1.
    assert_eq!((t1.owner.as_deref(), t1.phase.as_str()), (Some("coder-alice"), phase::CODING));
    assert_eq!(t1.branch.as_deref(), Some("ultra/r00m1234/t1"));
    assert_eq!(r.task("t2").phase, phase::QUEUED);
    let wt = r.env.worktree_path("ultra-r00m1234-al").expect("path");
    assert!(wt.is_dir() && wt.starts_with(&r.env.worktrees_dir));
    assert_eq!(git(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]), "ultra/r00m1234/t1");
    // A Code assignment started for the coder, naming the task.
    let a = r.started.iter().find(|a| a.kind == K::Code).expect("code lane");
    assert_eq!((a.avatar.as_str(), a.dispatch_key.as_str()), ("coder-alice", "ultra:code:t1:1"));
    assert!(a.prompt.contains("src/one") && a.prompt.contains("no git"));
    // The user's own branch and tree were never touched.
    assert_eq!(git(&r.repo, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert_eq!(git(&r.repo, &["status", "--porcelain"]), "");
    assert_eq!(t1.base_commit, crate::gitx::rev_parse(&r.repo, "main"));
}

#[test]
fn only_max_parallel_code_tasks_run_at_once_each_on_its_own_coder() {
    let mut r = rig("parallel");
    r.set_target();
    let tasks: Vec<Value> = (1..=4)
        .map(|i| json!({ "id": format!("t{i}"), "title": "t", "spec": "s", "owned_paths": [format!("src/p{i}")] }))
        .collect();
    r.plan(json!(tasks));
    r.settle();
    let owners: Vec<(String, String)> = r.tasks().iter().filter_map(|t| t.owner.clone().map(|o| (t.id.clone(), o))).collect();
    assert_eq!(
        owners,
        vec![("t1".into(), "coder-alice".into()), ("t2".into(), "coder-bob".into()), ("t3".into(), "coder-charlie".into())]
    );
    assert_eq!(r.task("t4").phase, phase::QUEUED, "max_parallel_code is 3");
}

#[test]
fn a_coder_whose_task_is_in_review_rework_or_testing_holds_its_worktree_and_is_not_fanned_out() {
    let r = rig("holds");
    r.set_target();
    let tasks: Vec<Value> = (1..=2)
        .map(|i| json!({ "id": format!("t{i}"), "title": "t", "spec": "s", "owned_paths": [format!("src/p{i}")] }))
        .collect();
    // One coder only: remove bob and charlie from the lineup.
    let reg = ultracode_with(|t| {
        let p = t["preset.toml"].replace("\"coder-alice\", \"coder-bob\", \"coder-charlie\", ", "\"coder-alice\", ");
        t.insert("preset.toml".into(), p);
        let a = t["avatars.toml"].clone();
        let keep: Vec<&str> = a.split("[[avatar]]").filter(|b| !b.contains("coder-bob") && !b.contains("coder-charlie")).collect();
        t.insert("avatars.toml".into(), keep.join("[[avatar]]"));
    });
    let mut r2 = rig_with("holds2", reg);
    r2.set_target();
    r2.plan(json!(tasks));
    r2.settle();
    assert_eq!(r2.task("t1").owner.as_deref(), Some("coder-alice"));
    assert_eq!(r2.task("t2").phase, phase::QUEUED);
    r2.code("t1", &[("src/p1/x.txt", "x")]);
    // Even with the lane finished and idle, alice holds t1 through review, rework and testing.
    for held in [phase::REVIEW, phase::REWORK, phase::REVIEW_PASSED, phase::TESTING, phase::CONFLICT, phase::MERGING] {
        r2.co.store().with_tx(|c| store::set_phase(c, "t1", held)).expect("phase");
        r2.tick_with(&|_| true);
        assert_eq!(r2.task("t2").owner, None, "fanned out during {held}");
    }
    // At merge_ready the coder is released.
    r2.co.store().with_tx(|c| store::set_phase(c, "t1", phase::MERGE_READY)).expect("phase");
    r2.co.store().with_tx(|c| store::set_phase(c, "t1", phase::INTEGRATED)).expect("phase");
    r2.tick_with(&|_| true);
    assert_eq!(r2.task("t2").owner.as_deref(), Some("coder-alice"));
    drop(r);
}

#[test]
fn a_waiting_dependency_keeps_its_dependent_queued_until_it_is_integrated() {
    let mut r = rig("deps");
    r.set_target();
    r.plan(two_tasks());
    r.settle();
    assert_eq!(r.task("t2").owner, None);
    r.co.store().with_tx(|c| store::set_phase(c, "t1", phase::INTEGRATED)).expect("phase");
    r.settle();
    assert!(r.task("t2").owner.is_some(), "{:?}", r.tasks());
}

#[test]
fn the_stepper_is_deterministic_the_same_database_gives_the_same_effects() {
    let mut r = rig("determ");
    r.set_target();
    r.plan(two_tasks());
    let observe = |_: &str| Observation { queued: true, ..Observation::default() };
    // Two reconcilers over the same database (state is in the database, not in the reconciler).
    let a = r.co.reconcile(&mut Reconciler::new(), observe, |_| true, 1).expect("a");
    // Undo the first pass's writes by reopening on a copy: simpler, run it against an identical rig.
    let mut r2 = rig("determ2");
    r2.set_target();
    r2.plan(two_tasks());
    let b = r2.co.reconcile(&mut Reconciler::new(), observe, |_| true, 1).expect("b");
    let shape = |fx: &[Effect]| -> Vec<String> {
        fx.iter()
            .map(|e| match e {
                Effect::Git(op) => format!("git {} {}", op.kind.as_str(), op.op_id),
                Effect::StartLane { assignment, .. } => format!("lane {} {}", assignment.avatar, assignment.dispatch_key),
                other => format!("{:?}", std::mem::discriminant(other)),
            })
            .collect()
    };
    assert_eq!(shape(&a.effects), shape(&b.effects));
    assert_eq!(shape(&a.effects), vec!["git prepare_lane prepare:t1:1".to_string()]);
}

// ---- commits ----

#[test]
fn a_finished_run_is_committed_by_the_daemon_with_the_koma_op_trailer() {
    let mut r = rig("commit");
    r.set_target();
    r.plan(one_task());
    r.settle();
    r.code("t1", &[("src/one/new.txt", "hello\nworld\n"), ("src/one/other.txt", "x\n")]);
    r.settle();
    let t = r.task("t1");
    assert_eq!(t.phase, phase::REVIEW);
    let head = t.head_commit.clone().expect("head");
    let wt = r.env.worktree_path("ultra-r00m1234-al").expect("path");
    assert_eq!(git(&wt, &["rev-parse", "HEAD"]), head);
    let message = git(&wt, &["log", "-1", "--format=%B"]);
    assert!(message.starts_with("ultra(t1): first"), "{message}");
    assert!(message.contains("Koma-Op: commit:t1:1"), "{message}");
    assert_eq!(git(&wt, &["log", "-1", "--format=%an <%ae>"]), "koma <koma@localhost>");
    assert_eq!((t.adds, t.dels, t.files), (3, 0, 2));
    // The integration branch and the user's branch did not move.
    assert_eq!(crate::gitx::rev_parse(&r.repo, "main"), t.base_commit);
    // The reviewer's frozen diff is on the shelf, under the head.
    let note = r.co.shelf_for_tests().peek(&diff_key("t1", &t.head12())).expect("peek").expect("diff note");
    assert!(note.content.unwrap_or_default().contains("+hello"));
    // The op is journaled done, and a review round 0 started for a reviewer.
    assert!(r.rows().iter().any(|row| row.op.op_id == "commit:t1:1" && row.state == "done"));
    let rev = r.started.iter().find(|a| a.kind == K::Review).expect("review lane");
    assert_eq!(rev.avatar, "code-reviewer");
    assert!(rev.prompt.contains("reviews/t1@") && rev.prompt.contains("notes/ultra/diff/t1@"));
}

#[test]
fn an_empty_diff_is_refused_back_to_the_coder() {
    let mut r = rig("empty");
    r.set_target();
    r.plan(one_task());
    r.settle();
    r.code("t1", &[]);
    r.settle();
    let t = r.task("t1");
    assert_eq!(t.phase, phase::CODING, "no commit, no review");
    assert!(r.rows().iter().any(|row| row.op.op_id == "commit:t1:1" && row.state == "failed" && row.result.as_deref().unwrap_or("").contains("nothing changed")));
    // The coder gets a new run that says why.
    let again = r.started.iter().rfind(|a| a.kind == K::Code).expect("code run");
    assert_eq!(again.dispatch_key, "ultra:code:t1:2");
    assert!(again.prompt.contains("nothing changed"), "{}", again.prompt);
    assert!(r.started.iter().all(|a| a.kind != K::Review));
}

#[test]
fn a_commit_hook_that_fails_goes_back_to_the_coder_as_a_failure_to_fix() {
    let mut r = rig("hook");
    r.set_target();
    r.plan(one_task());
    r.settle();
    // A pre-commit hook in the shared hooks dir. `git` runs hooks with sh on every platform (Git for Windows ships one).
    let hooks = r.repo.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).expect("hooks");
    std::fs::write(hooks.join("pre-commit"), "#!/bin/sh\necho 'lint says no' >&2\nexit 1\n").expect("hook");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(hooks.join("pre-commit"), std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    r.code("t1", &[("src/one/x.txt", "x")]);
    r.settle();
    assert_eq!(r.task("t1").phase, phase::CODING);
    let again = r.started.iter().rfind(|a| a.kind == K::Code).expect("code run");
    assert!(again.prompt.contains("lint says no"), "{}", again.prompt);
    // Three refusals block the task and wake the Chief.
}

#[test]
fn edits_outside_the_owned_paths_are_an_automatic_reject_the_daemon_decides() {
    let mut r = rig("outside");
    r.set_target();
    r.plan(one_task());
    r.settle();
    r.code("t1", &[("src/one/ok.txt", "ok"), ("README.md", "changed\n")]);
    r.settle();
    // No reviewer was asked: the daemon already rejected, and the coder got a rework run.
    assert!(r.started.iter().all(|a| a.kind != K::Review));
    let t = r.task("t1");
    assert_eq!((t.phase.as_str(), t.review_round), (phase::REWORK, 1));
    let rework = r.started.iter().rfind(|a| a.kind == K::Code).expect("rework run");
    assert_eq!(rework.dispatch_key, "ultra:code:t1:2");
    assert!(rework.prompt.contains("edits outside owned_paths") && rework.prompt.contains("README.md"), "{}", rework.prompt);
    assert!(!rework.prompt.contains("src/one/ok.txt,"), "the in-path file is not a finding");
    let votes = r.co.store().with_tx(|c| store::votes(c, "t1", 0)).expect("votes");
    assert_eq!(votes.len(), 1);
    assert_eq!((votes[0].0.as_str(), votes[0].1.as_str()), ("daemon", "reject"));
}

#[test]
fn a_lockfile_outside_the_owned_paths_is_put_back_before_the_commit_and_never_reaches_review() {
    let mut r = rig("lockfile");
    // A tracked lockfile and a tracked Cargo.lock, as a package manager would rewrite them.
    std::fs::create_dir_all(r.repo.join("src-webgui")).expect("mkdir");
    std::fs::write(r.repo.join("src-webgui/package-lock.json"), "{\"v\":1}\n").expect("write");
    git(&r.repo, &["add", "."]);
    git(&r.repo, &["commit", "-q", "-m", "lock"]);
    r.set_target();
    r.plan(one_task());
    r.settle();
    r.code("t1", &[("src/one/ok.txt", "ok"), ("src-webgui/package-lock.json", "{\"v\":2}\n"), ("Cargo.lock", "new\n")]);
    r.settle();
    // The daemon did not reject it as an edit outside the owned paths: it went to review.
    let t = r.task("t1");
    assert_eq!((t.phase.as_str(), t.review_round), (phase::REVIEW, 0), "{t:?}");
    let wt = r.worktree_in(&t.owner.clone().expect("owner"), &t.repo);
    assert_eq!(std::fs::read_to_string(wt.join("src-webgui/package-lock.json")).unwrap(), "{\"v\":1}\n");
    assert!(!wt.join("Cargo.lock").exists());
    let changed = git(&wt, &["diff", "--name-only", &format!("{}..HEAD", t.base_commit.clone().expect("base"))]);
    assert_eq!(changed, "src/one/ok.txt");
    assert!(r.notes.iter().any(|n| n.contains("lockfile changes outside the task put back") && n.contains("src-webgui/package-lock.json") && n.contains("Cargo.lock")), "{:?}", r.notes);
}

#[test]
fn a_lockfile_inside_the_owned_paths_is_kept_and_a_task_with_no_paths_keeps_all() {
    let dir = repo("lockowned");
    std::fs::write(dir.join("package-lock.json"), "1\n").expect("write");
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "lock"]);
    std::fs::write(dir.join("package-lock.json"), "2\n").expect("write");
    let owned = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(crate::room::git::ops::restore_stray_lockfiles(&dir, &owned(&["package-lock.json"])).unwrap().is_empty());
    assert!(crate::room::git::ops::restore_stray_lockfiles(&dir, &[]).unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(dir.join("package-lock.json")).unwrap(), "2\n");
    let back = crate::room::git::ops::restore_stray_lockfiles(&dir, &owned(&["src"])).unwrap();
    assert_eq!(back, vec!["package-lock.json".to_string()]);
    assert_eq!(std::fs::read_to_string(dir.join("package-lock.json")).unwrap(), "1\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_lockfile_is_kept_when_a_manifest_the_task_owns_changed_beside_it() {
    let dir = repo("lockmanifest");
    for f in ["web/package-lock.json", "web/package.json", "other/package-lock.json", "other/package.json", "Cargo.lock", "crates/a/Cargo.toml"] {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).expect("mkdir");
        std::fs::write(dir.join(f), "1\n").expect("write");
    }
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "lock"]);
    let owned = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    for f in ["web/package-lock.json", "web/package.json", "other/package-lock.json", "Cargo.lock", "crates/a/Cargo.toml"] {
        std::fs::write(dir.join(f), "2\n").expect("write");
    }
    // The task owns web/ and crates/a: web's lockfile and Cargo.lock stay; other/'s (no manifest change) goes.
    let back = crate::room::git::ops::restore_stray_lockfiles(&dir, &owned(&["web", "crates/a"])).unwrap();
    assert_eq!(back, vec!["other/package-lock.json".to_string()]);
    assert_eq!(std::fs::read_to_string(dir.join("web/package-lock.json")).unwrap(), "2\n");
    assert_eq!(std::fs::read_to_string(dir.join("Cargo.lock")).unwrap(), "2\n");
    // A manifest the task does not own explains nothing.
    let back = crate::room::git::ops::restore_stray_lockfiles(&dir, &owned(&["src"])).unwrap();
    assert!(back.contains(&"web/package-lock.json".to_string()) && back.contains(&"Cargo.lock".to_string()), "{back:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- review ----

#[test]
fn a_reviewer_rejection_sends_the_task_back_with_its_must_fix_and_an_approval_ends_in_review_passed() {
    let mut r = rig("review");
    r.set_target();
    r.plan(one_task());
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x")]);
    r.settle();
    assert_eq!(r.task("t1").phase, phase::REVIEW);
    r.review("t1", "reject", &["handle the empty case in x.txt", "add a test"]);
    r.settle();
    let t = r.task("t1");
    assert_eq!((t.phase.as_str(), t.review_round), (phase::REWORK, 1));
    let rework = r.started.iter().rfind(|a| a.kind == K::Code).expect("rework");
    assert!(rework.prompt.contains("- handle the empty case in x.txt") && rework.prompt.contains("- add a test"), "{}", rework.prompt);
    assert_eq!(rework.avatar, "coder-alice", "the author does the rework");
    // Round 1: the author fixes it, the reviewer approves.
    r.code("t1", &[("src/one/x.txt", "x fixed")]);
    r.settle();
    assert_eq!(r.task("t1").phase, phase::REVIEW);
    assert_eq!(git(&r.env.worktree_path("ultra-r00m1234-al").expect("p"), &["rev-list", "--count", "HEAD"]), "3", "base + two commits");
    r.review("t1", "approve", &[]);
    r.settle();
    // Review passed, and the one free test lease went straight to it: the candidate is built.
    assert_eq!(r.task("t1").phase, phase::TESTING);
}

#[test]
fn review_rounds_past_the_limit_block_the_task_and_flag_the_chief() {
    let mut r = rig("rounds");
    r.set_target();
    r.plan(one_task());
    r.settle();
    for round in 0..3 {
        r.code("t1", &[("src/one/x.txt", &format!("v{round}"))]);
        r.settle();
        assert_eq!(r.task("t1").phase, phase::REVIEW, "round {round}");
        r.review("t1", "reject", &["still wrong"]);
        r.settle();
    }
    let t = r.task("t1");
    assert_eq!(t.phase, phase::BLOCKED, "max_review_rounds is 2");
    assert!(t.drop_reason.as_deref().unwrap_or("").contains("rejected"));
    assert!(r.flags.iter().any(|f| f.contains("still wrong")), "{:?}", r.flags);
}

#[test]
fn the_author_never_reviews_its_own_task() {
    // Route review to coders as well as the reviewer, as a user might.
    let reg = ultracode_with(|t| {
        let p = t["preset.toml"].replace("review = [\"code-reviewer\"]", "review = [\"coder\"]");
        t.insert("preset.toml".into(), p);
    });
    let mut r = rig_with("indep", reg);
    r.set_target();
    r.plan(one_task());
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x")]);
    // Only the author is idle: nobody may review, so no review lane starts.
    r.tick_with(&|a| a == "coder-alice");
    r.tick_with(&|a| a == "coder-alice");
    assert!(r.started.iter().all(|a| a.kind != K::Review), "the author was handed its own review");
    // Another coder is idle: it, and only it, is chosen.
    r.tick_with(&|a| a == "coder-alice" || a == "coder-bob");
    let rev = r.started.iter().find(|a| a.kind == K::Review).expect("review");
    assert_eq!(rev.avatar, "coder-bob");
    // And a forged verdict by the author is refused at the shelf gate.
    let work = r.co.active_work().expect("work");
    let forged = crate::room::work::Assignment { avatar: "coder-alice".into(), ..rev.clone() };
    r.co.store()
        .with_tx(|c| {
            let mut f = forged.clone();
            f.id = "forged".into();
            f.dispatch_key = "ultra:review:t1:0:9".into();
            wstore::insert_assignment(c, &f)
        })
        .expect("insert");
    let t = r.task("t1");
    let args = json!({ "key": review_record_key("t1", &t.head12()), "verdict": "approve", "expected_revision": 0 });
    let refusal = r.co.pre_publish("coder-alice", "forged", "put_review", &args).expect("refused");
    assert!(refusal.contains("You wrote this task"), "{refusal}");
    let _ = work;
}

#[test]
fn a_review_verdict_must_use_the_task_key_and_a_review_assignment() {
    let mut r = rig("reviewkey");
    r.set_target();
    r.plan(one_task());
    r.settle();
    r.code("t1", &[("src/one/x.txt", "x")]);
    r.settle();
    let work = r.co.active_work().expect("work");
    let rev = reviews_of(&work, "t1", 0)[0].clone();
    let t = r.task("t1");
    let wrong = json!({ "key": "reviews/other@abc", "verdict": "approve", "expected_revision": 0 });
    assert!(r.co.pre_publish(&rev.avatar, &rev.id, "put_review", &wrong).expect("refused").contains("under the key"));
    let right = json!({ "key": review_record_key("t1", &t.head12()), "verdict": "approve", "expected_revision": 0 });
    assert!(r.co.pre_publish(&rev.avatar, &rev.id, "put_review", &right).is_none());
    // A coder lane has no business writing one.
    let code = r.started.iter().find(|a| a.kind == K::Code).expect("code");
    assert!(r.co.pre_publish(&code.avatar, &code.id, "put_review", &right).expect("refused").contains("review assignment"));
    // Completing without citing the verdict is refused.
    let out = r.co.call(
        &Caller::Lane { avatar: rev.avatar.clone(), assignment_id: rev.id.clone() },
        "group_task_complete",
        &json!({ "result": "ok", "outcome": "passed", "references": [] }),
    );
    assert!(out.value["error"].as_str().unwrap_or("").contains("Publish your verdict"), "{}", out.value);
    // A reject needs must_fix.
    let bare = r.co.shelf_for_tests().call("put_review", &json!({ "key": right["key"], "verdict": "reject", "expected_revision": 0 }));
    assert!(bare.is_err());
}

// ---- lane roots ----

#[test]
fn each_lane_is_rooted_where_the_engine_says() {
    let mut r = rig("roots");
    r.set_target();
    r.plan(one_task());
    r.settle();
    let wt = r.env.worktree_path("ultra-r00m1234-al").expect("path");
    assert_eq!(r.co.lane_root("coder-alice"), LaneRoot::Worktree(wt.clone()));
    // Idle avatars and the chief see the primary workspace.
    assert_eq!(r.co.lane_root("coder-bob"), LaneRoot::Primary);
    assert_eq!(r.co.lane_root("chief"), LaneRoot::Primary);
    r.code("t1", &[("src/one/x.txt", "x")]);
    r.settle();
    // The reviewer reads the author's worktree.
    assert_eq!(r.co.lane_root("code-reviewer"), LaneRoot::Worktree(wt.clone()));
    // A coder whose worktree went missing gets no workspace at all (fail closed), never the user's folder.
    r.code_fail_closed();
}

impl Rig {
    fn code_fail_closed(&mut self) {
        let wt = self.env.worktree_path("ultra-r00m1234-al").expect("path");
        self.co.store().with_tx(|c| store::set_phase(c, "t1", phase::REWORK)).expect("phase");
        // A fresh code run for alice, whose worktree we remove.
        let work = self.co.active_work().expect("work");
        self.co.store().with_tx(|c| stepper::new_assignment(c, &work, "coder-alice", K::Code, &code_key("t1", 9), "again".into()).map(|_| ())).expect("assignment");
        crate::gitx::worktree_remove(&self.repo, &wt).expect("remove");
        assert_eq!(self.co.lane_root("coder-alice"), LaneRoot::Denied);
    }
}

// ---- the hard check ----

#[test]
fn with_the_slot_empty_every_gate_refuses_and_no_orphan_intent_is_written() {
    let mut r = rig("hard");
    // delegate: a code batch (and a review) is refused, an investigation runs.
    let delegate = |r: &Rig, kind: &str, key: &str| {
        r.co.call(
            &Caller::Chief,
            "group_delegate",
            &json!({ "goal_key": "g", "goal": "g", "dispatch_key": key, "assignments": [{ "avatar": "coder-alice", "kind": kind, "prompt": "p" }] }),
        )
        .value
    };
    assert_eq!(delegate(&r, "code", "d1"), json!({ "error": REFUSAL }));
    assert_eq!(delegate(&r, "review", "d2"), json!({ "error": REFUSAL }));
    // put_plan.
    assert_eq!(r.plan(one_task()), json!({ "error": REFUSAL }));
    assert!(r.rows().is_empty());
    // Chat lanes write nothing, with the slot empty and with it set.
    assert_eq!(r.co.chat_write_refusal().as_deref(), Some(REFUSAL));
    r.set_target();
    assert!(r.co.chat_write_refusal().is_none());
    assert!(r.co.chat_lane_refusal().is_some(), "a conversation never edits the user's branch");
    // With a target the code batch is not refused by the checklist; ultracode sends it to put_plan instead.
    let routed = delegate(&r, "code", "d3");
    assert!(routed["error"].as_str().unwrap_or("").contains("put_plan"), "{routed}");
    // Investigations never needed one.
    r.co.clear_target().expect("clear");
    let inv = delegate(&r, "investigation", "d4");
    assert!(!is_err(&inv), "{inv}");
    // Now a real plan, then the user clears the target (a wipe, say): the stepper emits nothing and writes no row.
    r.set_target();
    r.co.store().with_tx(crate::room::policy::target::clear).expect("clear");
    let before = r.rows().len();
    r.tick();
    let after = r.rows();
    assert_eq!(after.len(), before);
    assert_eq!(r.co.store().with_tx(|c| Ok(journal::open_intents(c))).expect("n"), 0);
}

#[test]
fn a_cleared_slot_stops_the_stepper_mid_plan_and_a_dropped_git_op_marks_its_row_failed() {
    let mut r = rig("midplan");
    r.set_target();
    let out = r.co.put_plan(&json!({ "key": "plan/g1", "goal": "g", "tasks": two_tasks(), "expected_revision": 0 }));
    // The integration branch op is journaled with the plan; the actor's gate 5 would drop it now.
    let Some(Effect::Git(op)) = out.effects.iter().find(|e| matches!(e, Effect::Git(_))) else { panic!("no git effect") };
    r.co.store().with_tx(crate::room::policy::target::clear).expect("clear");
    r.co.fail_git_op(&op.op_id, REFUSAL);
    let rows = r.rows();
    assert_eq!(rows[0].state, "failed");
    assert_eq!(rows[0].result.as_deref(), Some(REFUSAL));
    // With the slot empty the stepper produces nothing and journals nothing.
    r.tick();
    assert_eq!(r.rows().len(), 1);
    assert!(r.ran.is_empty());
}

// ---- crash injection ----

/// A restart after the plan's first transition: the intent row is there, the op never ran.
#[test]
fn crash_after_the_integration_intent_the_op_runs_again_on_recovery() {
    let r = rig("crash-int");
    r.set_target();
    let out = r.co.put_plan(&json!({ "key": "plan/g1", "goal": "g", "tasks": one_task(), "expected_revision": 0 }));
    assert!(out.effects.iter().any(|e| matches!(e, Effect::Git(_))));
    // The process dies here: the effect is lost.
    let mut r2 = r.reopen();
    assert_eq!(r2.rows()[0].state, "intent");
    let fx = r2.co.recover();
    assert!(matches!(fx.as_slice(), [Effect::Git(op)] if op.kind == GitKind::CreateBranch));
    r2.apply(fx);
    assert_eq!(r2.rows()[0].state, "done");
    let int = format!("refs/heads/{}", r2.env.integration_branch());
    assert!(crate::gitx::ref_exists(&r2.repo, &int));
    // Recovery is idempotent.
    assert!(r2.co.recover().is_empty());
}

#[test]
fn crash_after_the_branch_exists_but_before_the_row_is_settled_it_is_settled_without_a_second_branch() {
    let r = rig("crash-int2");
    r.set_target();
    let out = r.co.put_plan(&json!({ "key": "plan/g1", "goal": "g", "tasks": one_task(), "expected_revision": 0 }));
    let Some(Effect::Git(op)) = out.effects.iter().find(|e| matches!(e, Effect::Git(_))).cloned() else { panic!("no op") };
    ops::execute(&r.env, &op).expect("ran");
    let r2 = r.reopen();
    assert_eq!(r2.rows()[0].state, "intent", "died before settling");
    let fx = r2.co.recover();
    assert!(fx.iter().all(|e| !matches!(e, Effect::Git(_))), "already happened: nothing to run again");
    assert_eq!(r2.rows()[0].state, "done");
}

#[test]
fn crash_during_prepare_lane_before_and_after_the_worktree() {
    for ran_before_crash in [false, true] {
        let mut r = rig(&format!("crash-prep{ran_before_crash}"));
        r.set_target();
        r.plan(one_task());
        // The next tick journals PrepareLane; the process dies with its effect in hand.
        let observe = |_: &str| Observation { queued: true, ..Observation::default() };
        let out = r.co.reconcile(&mut Reconciler::new(), observe, |_| true, 1).expect("tick");
        let Some(Effect::Git(op)) = out.effects.iter().find(|e| matches!(e, Effect::Git(_))).cloned() else { panic!("no prepare") };
        assert_eq!(op.kind, GitKind::PrepareLane);
        if ran_before_crash {
            ops::execute(&r.env, &op).expect("worktree made");
        }
        let mut r2 = r.reopen();
        let fx = r2.co.recover();
        if ran_before_crash {
            // Settled from the repository, and the lane starts: no second `worktree add`.
            assert!(fx.iter().any(|e| matches!(e, Effect::StartLane { assignment, .. } if assignment.dispatch_key == "ultra:code:t1:1")));
            assert!(fx.iter().all(|e| !matches!(e, Effect::Git(_))));
        } else {
            assert!(matches!(fx.as_slice(), [Effect::Git(o)] if o.op_id == op.op_id));
        }
        r2.apply(fx);
        assert_eq!(r2.task("t1").phase, phase::CODING);
        assert_eq!(r2.rows().iter().filter(|row| row.op.kind == GitKind::PrepareLane && row.state == "done").count(), 1);
        let assignments = r2.co.active_work().expect("work").assignments;
        assert_eq!(assignments.iter().filter(|a| a.dispatch_key == "ultra:code:t1:1").count(), 1, "exactly one lane for the task");
    }
}

#[test]
fn crash_during_commit_lane_before_and_after_the_commit_never_commits_twice() {
    for committed_before_crash in [false, true] {
        let mut r = rig(&format!("crash-commit{committed_before_crash}"));
        r.set_target();
        r.plan(one_task());
        r.settle();
        r.code("t1", &[("src/one/x.txt", "x")]);
        let observe = |_: &str| Observation { queued: true, ..Observation::default() };
        let out = r.co.reconcile(&mut Reconciler::new(), observe, |_| true, 1).expect("tick");
        let Some(Effect::Git(op)) = out.effects.iter().find(|e| matches!(e, Effect::Git(o) if o.kind == GitKind::CommitLane)).cloned() else { panic!("no commit op") };
        if committed_before_crash {
            ops::execute(&r.env, &op).expect("committed");
        }
        let mut r2 = r.reopen();
        let fx = r2.co.recover();
        if committed_before_crash {
            assert!(fx.iter().all(|e| !matches!(e, Effect::Git(_))), "{fx:?}");
        } else {
            assert!(fx.iter().any(|e| matches!(e, Effect::Git(o) if o.op_id == op.op_id)));
        }
        r2.apply(fx);
        r2.settle();
        let t = r2.task("t1");
        assert_eq!(t.phase, phase::REVIEW, "committed_before_crash={committed_before_crash}");
        let wt = r2.env.worktree_path("ultra-r00m1234-al").expect("p");
        assert_eq!(git(&wt, &["rev-list", "--count", "HEAD"]), "2", "base plus exactly one commit");
        assert_eq!(git(&wt, &["log", "--format=%B", "-1"]).matches("Koma-Op:").count(), 1);
        assert_eq!(r2.rows().iter().filter(|row| row.op.kind == GitKind::CommitLane && row.state == "intent").count(), 0, "no orphan intent");
    }
}

#[test]
fn recovery_recreates_a_missing_lane_worktree_and_reports_an_unknown_one_without_deleting_it() {
    let mut r = rig("crash-wt");
    r.set_target();
    r.plan(one_task());
    r.settle();
    let wt = r.env.worktree_path("ultra-r00m1234-al").expect("path");
    // The worktree folder is deleted behind git's back.
    std::fs::remove_dir_all(&wt).expect("rm");
    // A stranger in the room's namespace.
    let stray = r.env.worktree_path("ultra-r00m1234-zz").expect("path");
    crate::gitx::worktree_add_detached(&r.repo, &stray, "HEAD").expect("stray");
    let r2 = r.reopen();
    let fx = r2.co.recover();
    assert!(wt.is_dir(), "put back from its branch");
    assert_eq!(git(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]), "ultra/r00m1234/t1");
    assert!(stray.is_dir(), "an unknown worktree is never deleted");
    assert!(fx.iter().any(|e| matches!(e, Effect::Visible { text, .. } if text.contains("ultra-r00m1234-zz"))), "{fx:?}");
}

#[test]
fn a_task_whose_prepare_fails_twice_blocks_and_flags_the_chief() {
    let mut r = rig("prepfail");
    r.set_target();
    r.plan(one_task());
    // A file where the worktrees folder must be makes every prepare fail.
    std::fs::write(&r.env.worktrees_dir, "in the way").expect("block");
    r.settle();
    r.settle();
    let t = r.task("t1");
    assert_eq!(t.phase, phase::BLOCKED, "{:?}", r.rows());
    assert_eq!(t.owner.as_deref(), Some("coder-alice"));
    assert!(r.flags.iter().any(|f| f.contains("could not be prepared")), "{:?}", r.flags);
    assert_eq!(r.rows().iter().filter(|row| row.op.kind == GitKind::PrepareLane && row.state == "failed").count(), 2);
}

// ---- journal and ops units ----

#[test]
fn the_journal_never_takes_the_same_op_twice_and_settles_once() {
    let r = rig("journal");
    let op = GitOp { op_id: "x:1".into(), kind: GitKind::DeleteBranch, args: json!({ "name": "ultra/r00m1234/zz" }) };
    r.co.store()
        .with_tx(|c| {
            assert!(journal::insert_intent(c, &op)?);
            assert!(!journal::insert_intent(c, &op)?, "a replayed tick journals nothing new");
            assert!(journal::settle(c, "x:1", journal::DONE, "{}")?);
            assert!(!journal::settle(c, "x:1", journal::FAILED, "late")?, "a settled row stays settled");
            assert_eq!(journal::state_of(c, "x:1").as_deref(), Some("done"));
            Ok(())
        })
        .expect("tx");
}

#[test]
fn ops_refuse_anything_outside_the_rooms_namespace() {
    let r = rig("namespace");
    let bad_branch = GitOp { op_id: "a".into(), kind: GitKind::DeleteBranch, args: json!({ "name": "main" }) };
    assert!(ops::execute(&r.env, &bad_branch).unwrap_err().contains("outside"));
    let other_room = GitOp { op_id: "b".into(), kind: GitKind::CreateBranch, args: json!({ "name": "ultra/other999/x", "at": "HEAD" }) };
    assert!(ops::execute(&r.env, &other_room).unwrap_err().contains("outside"));
    let bad_wt = GitOp { op_id: "c".into(), kind: GitKind::RemoveWorktree, args: json!({ "name": "../escape" }) };
    assert!(ops::execute(&r.env, &bad_wt).is_err());
    let not_ours = GitOp { op_id: "d".into(), kind: GitKind::RemoveWorktree, args: json!({ "name": "somebody-elses" }) };
    assert!(ops::execute(&r.env, &not_ours).unwrap_err().contains("outside"));
    assert_eq!(git(&r.repo, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert!(crate::gitx::ref_exists(&r.repo, "refs/heads/main"));
}

#[test]
fn a_big_diff_is_cut_to_the_file_list_and_the_owned_hunks() {
    let section = |name: &str, body: &str| format!("diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n@@ -0,0 +1 @@\n+{body}\n");
    let big = "x".repeat(ops::NOTE_CAP);
    let diff = format!("{}{}", section("src/one/a.rs", "mine"), section("docs/huge.md", &big));
    let note = ops::diff_note(&diff, &["src/one".to_string()]);
    assert!(note.len() <= ops::NOTE_CAP + 400, "{}", note.len());
    assert!(note.contains("diff too large") && note.contains("docs/huge.md") && note.contains("+mine"));
    assert!(!note.contains(&big));
    let small = section("a", "b");
    assert_eq!(ops::diff_note(&small, &[]), small);
}

#[test]
fn task_ids_are_safe_branch_components() {
    for ok in ["t1", "login-form", "a.b_c", "0day"] {
        assert!(plan::valid_task_id(ok), "{ok}");
    }
    for bad in ["", "Integration", "integration", "-x", ".x", "a..b", "a.lock", "a/b", "a b", "x.", &"a".repeat(49)] {
        assert!(!plan::valid_task_id(bad), "{bad}");
    }
}

#[test]
fn dispatch_keys_name_their_task() {
    assert_eq!(task_of_key(&code_key("t-1", 2)), Some(("code", "t-1")));
    assert_eq!(task_of_key(&review_key("t-1", 1, 3)), Some(("review", "t-1")));
    assert_eq!(task_of_key("d1"), None);
}

// ---- the actor runs the ops and posts the results back ----

mod actor {
    use std::time::Duration;

    use futures_util::future::BoxFuture;

    use super::*;
    use crate::room::actor::{spawn_room, ActorMsg, NoBuiltins, RoomConfig};
    use crate::room::lane::{ModelClient, ModelReply, ModelRequest};

    struct Quiet;
    impl ModelClient for Quiet {
        fn stream<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, ModelReply> {
            Box::pin(async { ModelReply { text: "ok".into(), ..Default::default() } })
        }
    }

    async fn until(r: &Rig, what: &str, done: impl Fn(&Rig) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        while tokio::time::Instant::now() < deadline {
            if done(r) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for {what}: {:?}", r.rows());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_actor_runs_the_journaled_ops_and_feeds_their_results_back() {
        let r = rig("actor");
        r.set_target();
        let out = r.co.put_plan(&json!({ "key": "plan/g1", "goal": "g", "tasks": one_task(), "expected_revision": 0 }));
        let room = spawn_room(
            Arc::clone(&r.co),
            r.co.shelf_for_tests(),
            Arc::new(RegistryHandle::from_registry(r.registry.clone())),
            Arc::new(Quiet),
            Arc::new(NoBuiltins),
            RoomConfig { git: Some(crate::room::git::RoomGit::single(r.env.clone())), workspace: Some(r.repo.clone()), ..RoomConfig::default() },
        );
        room.to_actor.send(ActorMsg::Effects(out.effects)).expect("send");
        until(&r, "the integration branch", |r| r.rows().iter().any(|row| row.op.kind == GitKind::CreateBranch && row.state == "done")).await;
        // A tick runs the stepper: the lane is prepared by the actor's blocking task and posted back.
        room.to_actor.send(ActorMsg::Tick).expect("tick");
        until(&r, "the lane", |r| r.task("t1").phase == phase::CODING).await;
        assert!(r.env.worktree_path("ultra-r00m1234-al").expect("p").is_dir());
        let work = r.co.active_work().expect("work");
        assert!(latest_code(&work, "t1").is_some());
        let _ = room.to_actor.send(ActorMsg::Shutdown);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_actor_drops_a_git_effect_that_arrives_with_the_slot_empty() {
        let r = rig("actor-gate");
        r.set_target();
        let out = r.co.put_plan(&json!({ "key": "plan/g1", "goal": "g", "tasks": one_task(), "expected_revision": 0 }));
        r.co.store().with_tx(crate::room::policy::target::clear).expect("clear");
        let room = spawn_room(
            Arc::clone(&r.co),
            r.co.shelf_for_tests(),
            Arc::new(RegistryHandle::from_registry(r.registry.clone())),
            Arc::new(Quiet),
            Arc::new(NoBuiltins),
            RoomConfig { git: Some(crate::room::git::RoomGit::single(r.env.clone())), workspace: Some(r.repo.clone()), ..RoomConfig::default() },
        );
        room.to_actor.send(ActorMsg::Effects(out.effects)).expect("send");
        until(&r, "the dropped op", |r| r.rows().iter().any(|row| row.state == "failed")).await;
        let int = format!("refs/heads/{}", r.env.integration_branch());
        assert!(!crate::gitx::ref_exists(&r.repo, &int), "the branch was never made");
        let _ = room.to_actor.send(ActorMsg::Shutdown);
    }
}

// ---- the manifest and the lock ----

#[test]
fn the_ultracode_manifest_loads_ready_with_unique_aliases_and_the_role_set() {
    let reg = ultracode_with(|_| {});
    assert!(reg.preset.ready, "ultracode is ready: the test gate, merge queue and land are in");
    assert_eq!(reg.preset.workflow, "ultracode");
    let mut aliases: Vec<String> = reg.avatars.keys().map(|a| reg.alias_of(a)).collect();
    let n = aliases.len();
    aliases.sort();
    aliases.dedup();
    assert_eq!(aliases.len(), n, "aliases must be unique: {aliases:?}");
    assert_eq!(n, 7);
    for avatar in ["chief", "clerk", "coder-alice", "coder-bob", "coder-charlie", "code-tester", "code-reviewer"] {
        assert!(reg.avatars.contains_key(avatar), "{avatar}");
    }
    // A duplicated alias is a load error, not a silent collision.
    let mut tree = source::embedded_tree("ultracode");
    let a = tree["avatars.toml"].replace("alias = \"BO\"", "alias = \"AL\"");
    tree.insert("avatars.toml".into(), a);
    assert!(load::build_base("ultracode", &tree).is_err());
}

#[test]
fn the_repo_lock_blocks_a_second_holder_and_a_mutating_coding_git_call_waits_for_it() {
    use crate::room::git::lock;
    let dir = repo("lock");
    let repo_lock = lock::for_dir(&dir).expect("lock");
    let held = repo_lock.acquire(std::time::Duration::from_millis(50)).expect("first");
    assert!(repo_lock.acquire(std::time::Duration::from_millis(200)).is_err(), "a second holder waits, then gives up");
    // The coding daemon's transaction: a read is not blocked, a mutating call gives up after the wait.
    lock::set_coding_wait_for_test(1200);
    let started = std::time::Instant::now();
    let write = crate::app::runtime::client::git::with_git_transaction_for(Some(&dir), |run| run(&dir, &["branch", "x-blocked"], None));
    assert!(write.is_none(), "a mutating call does not run while an ultra op holds the repo");
    assert!(started.elapsed() >= std::time::Duration::from_secs(1));
    let read = crate::app::runtime::client::git::with_git_transaction(|run| run(&dir, &["status", "--porcelain"], None));
    assert!(read.is_some(), "reads take no file lock");
    // A transaction that did not take the lock never runs a mutating command under GIT_LOCK.
    let unguarded = crate::app::runtime::client::git::with_git_transaction(|run| run(&dir, &["branch", "x-unguarded"], None));
    assert!(unguarded.is_none());
    lock::set_coding_wait_for_test(0);
    drop(held);
    let write = crate::app::runtime::client::git::with_git_transaction_for(Some(&dir), |run| run(&dir, &["branch", "x-free"], None));
    assert!(write.is_some_and(|o| o.status.success()));
    assert!(lock::is_mutating(&["commit", "-m", "x"]) && !lock::is_mutating(&["status"]) && !lock::is_mutating(&["log"]));
}

#[test]
fn a_user_git_action_waits_out_a_long_ultra_commit_without_stalling_reads_and_then_runs() {
    use crate::room::git::lock;
    let dir = repo("lock-long");
    let repo_lock = lock::for_dir(&dir).expect("lock");
    assert!(lock::CODING_WAIT > lock::ROOM_MAX_HOLD, "the coding wait outlasts the room's longest hold");
    lock::set_coding_wait_for_test(0);
    // A fake lane commit holding the repo for 2.5 s: the room daemon, which never takes GIT_LOCK.
    let held = repo_lock.acquire(std::time::Duration::from_millis(50)).expect("holder");
    let holder = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(2500));
        drop(held);
    });
    let started = std::time::Instant::now();
    // The user's mutating action (its own thread: the daemon's worker) waits for the file lock first.
    let (action_dir, action_started) = (dir.clone(), started);
    let action = std::thread::spawn(move || {
        let out = crate::app::runtime::client::git::git_cmd_env(&action_dir, &["branch", "x-after-long-hold"], None);
        (out.is_some_and(|o| o.status.success()), action_started.elapsed())
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    // Meanwhile the git panel's reads (GIT_LOCK only) return promptly, not after the room's commit.
    for _ in 0..5 {
        let read_started = std::time::Instant::now();
        let read = crate::app::runtime::client::git::git_cmd_env(&dir, &["status", "--porcelain"], None);
        assert!(read.is_some_and(|o| o.status.success()));
        assert!(read_started.elapsed() < std::time::Duration::from_millis(1000), "a read waited {:?} behind the waiting action", read_started.elapsed());
    }
    assert!(started.elapsed() < std::time::Duration::from_millis(2300), "the reads did not wait for the room");
    let (ran, took) = action.join().unwrap();
    holder.join().unwrap();
    assert!(ran, "the action ran once the lane released the repo");
    assert!(took >= std::time::Duration::from_millis(2300), "and only then: {took:?}");
}

#[test]
fn a_removed_coders_running_task_goes_back_with_no_owner_and_its_branch_kept() {
    let mut r = rig("removed-coder");
    r.set_target();
    r.plan(json!([{ "id": "t1", "title": "t", "spec": "s", "owned_paths": ["src/p1"] }]));
    r.settle();
    let before = r.task("t1");
    assert_eq!(before.owner.as_deref(), Some("coder-alice"));
    assert!(before.branch.is_some());
    let work = r.co.active_work().expect("work");
    let (_, run) = latest_code(&work, "t1").expect("code run");
    assert!(run.status.is_pending());
    // What the actor calls when the minion's lane ends after its removal.
    assert_eq!(r.co.requeue_for_budget(&run.id.clone(), "coder-alice was removed"), Some("t1".to_string()));
    let after = r.task("t1");
    assert_eq!((after.owner, after.phase.as_str()), (None, phase::QUEUED));
    assert_eq!(after.branch, before.branch, "the branch is kept");
    let work = r.co.active_work().expect("work");
    assert_eq!(latest_code(&work, "t1").map(|(_, a)| a.status), Some(S::Failed));
}

#[path = "gate_tests.rs"]
mod gate_tests;

#[path = "user_tests.rs"]
mod user_tests;

#[path = "multi_repo_tests.rs"]
mod multi_repo_tests;

#[path = "land_multi_tests.rs"]
mod land_multi_tests;

#[path = "goal_gate_tests.rs"]
mod goal_gate_tests;

#[path = "goal_tests.rs"]
mod goal_tests;

#[path = "plan_scope_tests.rs"]
mod plan_scope_tests;

#[path = "multi_repo_e2e_tests.rs"]
mod multi_repo_e2e_tests;

#[path = "fix3_tests.rs"]
mod fix3_tests;

#[path = "fix4_tests.rs"]
mod fix4_tests;

#[path = "fix5_tests.rs"]
mod fix5_tests;

#[path = "prefer_tests.rs"]
mod prefer_tests;
