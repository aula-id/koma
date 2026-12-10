use std::cell::RefCell;
use std::path::PathBuf;

use super::*;
use crate::room::git::{ops, GitEnv, GitKind, GitOp};
use crate::room::ultra::tests::{git, repo};

fn tmp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("koma-lifecycle-{tag}-{}-{}", std::process::id(), nanos()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn open_db(room_dir: &Path) -> rusqlite::Connection {
    std::fs::create_dir_all(room_dir).unwrap();
    let conn = rusqlite::Connection::open(crate::room::room_db_path(room_dir)).unwrap();
    crate::room::shelf::Shelf::open(&crate::room::room_db_path(room_dir)).unwrap();
    ustore::migrate(&conn).unwrap();
    conn
}

#[test]
fn a_token_is_single_use_and_expires() {
    let book = TokenBook::default();
    let t = book.mint();
    assert!(book.redeem(&t));
    assert!(!book.redeem(&t), "a token cannot be replayed");
    assert!(!book.redeem("nope"));
    let late = book.mint();
    book.age(&late, TOKEN_TTL + Duration::from_secs(1));
    assert!(!book.redeem(&late), "an old token is refused");
}

#[test]
fn an_empty_room_summarizes_as_empty_and_a_missing_database_too() {
    let dir = tmp("empty");
    assert!(summarize(&dir.join("none.sqlite")).is_empty());
    let room = dir.join("room");
    open_db(&room);
    assert!(summarize(&crate::room::room_db_path(&room)).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_summary_counts_the_shelf_and_the_unmerged_tasks() {
    let dir = tmp("summary");
    let room = dir.join("room");
    let conn = open_db(&room);
    for i in 0..3 {
        conn.execute("INSERT INTO shelf_items(key, revision, updated, content) VALUES (?1, 1, 0, 'x')", [format!("notes/{i}")]).ok();
    }
    conn.execute(
        "INSERT INTO ultra_tasks(id, work_id, seq, title, owner, branch, phase, adds, dels, files) VALUES ('t1','w',1,'x','coder-alice','ultra/ab/t1','coding',120,4,5)",
        [],
    )
    .unwrap();
    conn.execute("INSERT INTO ultra_tasks(id, work_id, seq, title, phase, adds, dels, files) VALUES ('t2','w',2,'y','integrated',9,9,9)", []).unwrap();
    drop(conn);
    let s = summarize(&crate::room::room_db_path(&room));
    assert_eq!((s.tasks_unmerged, s.files_changed), (1, 5));
    assert_eq!(s.worktrees, vec![LostWorktree { lane: "coder-alice".into(), branch: "ultra/ab/t1".into(), adds: 120, dels: 4, files: 5 }]);
    assert!(!s.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

struct Fixture {
    root: PathBuf,
    parent_dir: PathBuf,
    room_dir: PathBuf,
    run: PathBuf,
    room: String,
    repo: PathBuf,
    env: GitEnv,
}

fn fixture(tag: &str, preset: &str) -> Fixture {
    let root = tmp(tag);
    let parent = "0123456789abcdef0123456789abcdef";
    let parent_dir = root.join("bucket").join(parent);
    std::fs::create_dir_all(&parent_dir).unwrap();
    let room = crate::room::ultra_room_id(parent, preset);
    let room_dir = root.join("bucket").join(&room);
    let conn = open_db(&room_dir);
    let repo_dir = repo(&format!("{tag}-repo"));
    let env = GitEnv { repo: repo_dir.clone(), room8: room[..8].to_string(), worktrees_dir: root.join("wt"), slug: String::new() };
    crate::room::ultra::write_env(&conn, &env).unwrap();
    drop(conn);
    let run = root.join("run");
    std::fs::create_dir_all(&run).unwrap();
    std::fs::write(run.join(format!("{room}.sock")), "").unwrap();
    std::fs::write(run.join(format!("{room}.pid")), "1").unwrap();
    entry::write_mark(&parent_dir, preset, &room).unwrap();
    Fixture { root, parent_dir, room_dir, run, room, repo: repo_dir, env }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
        let _ = std::fs::remove_dir_all(&self.repo);
    }
}

fn make_lane(f: &Fixture) {
    let integration = f.env.integration_branch();
    let op = |kind: GitKind, args: serde_json::Value, id: &str| GitOp { op_id: id.into(), kind, args };
    ops::execute(&f.env, &op(GitKind::CreateBranch, serde_json::json!({"name": integration, "at": "main"}), "o1")).unwrap();
    ops::execute(
        &f.env,
        &op(GitKind::PrepareLane, serde_json::json!({"task": "t1", "worktree": f.env.lane_worktree_name("alice")}), "o2"),
    )
    .unwrap();
    let wt = f.env.worktree_path(&f.env.lane_worktree_name("alice")).unwrap();
    std::fs::write(wt.join("new.txt"), "uncommitted work\n").unwrap();
}

#[test]
fn retire_deletes_the_room_the_git_work_and_the_marker_and_leaves_no_refs() {
    let f = fixture("retire", "ultracode");
    make_lane(&f);
    let wt = f.env.worktree_path(&f.env.lane_worktree_name("alice")).unwrap();
    assert!(wt.is_dir());
    let target = f.env.target_dir();
    std::fs::create_dir_all(target.join("debug")).unwrap();
    git(&f.repo, &["branch", "ultra-keep"]); // the user's own branch survives
    let stopped = RefCell::new(Vec::new());
    let rows = RefCell::new(Vec::new());
    let host = RetireHost { stop_daemon: &|id| stopped.borrow_mut().push(id.to_string()), delete_registry_row: &|id| rows.borrow_mut().push(id.to_string()) };
    let ctx = RetireCtx { parent_dir: &f.parent_dir, room_id: &f.room, room_dir: &f.room_dir, preset: "ultracode", run_dir: Some(&f.run), exit_wait: Duration::from_secs(1) };
    retire(&ctx, &host, Some("casual")).unwrap();

    assert!(!f.room_dir.exists(), "the room directory is gone");
    assert!(!wt.exists(), "the worktree is gone");
    assert!(!target.exists(), "the shared build folder is gone");
    let branches = git(&f.repo, &["for-each-ref", "--format=%(refname)", "refs/heads"]);
    assert!(!branches.contains("ultra/"), "no ultra branch remains: {branches}");
    assert!(branches.contains("refs/heads/ultra-keep") && branches.contains("refs/heads/main"));
    let all_refs = git(&f.repo, &["for-each-ref", "--format=%(refname)"]);
    assert!(!all_refs.contains(&f.env.room8), "no recovery ref of any kind: {all_refs}");
    assert!(!git(&f.repo, &["worktree", "list"]).contains(&f.env.worktree_prefix()), "the worktree is deregistered");
    assert_eq!(stopped.borrow().as_slice(), std::slice::from_ref(&f.room));
    assert_eq!(rows.borrow().as_slice(), std::slice::from_ref(&f.room));
    assert!(!f.run.join(format!("{}.sock", f.room)).exists() && !f.run.join(format!("{}.pid", f.room)).exists());
    // the marker points at the new preset and `wiping` is cleared last
    let mark = entry::read_mark(&f.parent_dir).unwrap();
    assert_eq!(mark.preset, "casual");
    assert_eq!(mark.room, crate::room::ultra_room_id("0123456789abcdef0123456789abcdef", "casual"));
    assert_eq!((mark.wiping, mark.next), (None, None));
}

#[test]
fn a_retire_without_a_switch_removes_the_marker() {
    let f = fixture("noswitch", "casual");
    let host = RetireHost { stop_daemon: &|_| {}, delete_registry_row: &|_| {} };
    let ctx = RetireCtx { parent_dir: &f.parent_dir, room_id: &f.room, room_dir: &f.room_dir, preset: "casual", run_dir: None, exit_wait: Duration::from_secs(1) };
    retire(&ctx, &host, None).unwrap();
    assert!(!f.room_dir.exists());
    assert_eq!(entry::read_mark(&f.parent_dir), None);
}

#[test]
fn a_failed_retire_keeps_the_wiping_marker_so_the_next_call_resumes() {
    let f = fixture("resume", "casual");
    // a live lock owner (this process) that never exits
    std::fs::write(f.room_dir.join("session.lock"), std::process::id().to_string()).unwrap();
    let host = RetireHost { stop_daemon: &|_| {}, delete_registry_row: &|_| {} };
    let ctx = RetireCtx { parent_dir: &f.parent_dir, room_id: &f.room, room_dir: &f.room_dir, preset: "casual", run_dir: None, exit_wait: Duration::from_millis(250) };
    assert!(retire(&ctx, &host, Some("security")).is_err());
    assert!(f.room_dir.exists(), "nothing was deleted");
    let mark = entry::read_mark(&f.parent_dir).unwrap();
    assert_eq!((mark.wiping.as_deref(), mark.next.as_deref()), (Some(f.room.as_str()), Some("security")));
    // the owner exits; the next call finishes the job
    std::fs::remove_file(f.room_dir.join("session.lock")).unwrap();
    retire(&ctx, &host, Some("security")).unwrap();
    assert!(!f.room_dir.exists());
    assert_eq!(entry::read_mark(&f.parent_dir).unwrap().preset, "security");
}

#[test]
fn an_unknown_next_preset_is_refused_before_anything_is_touched() {
    let f = fixture("badnext", "casual");
    let host = RetireHost { stop_daemon: &|_| panic!("must not stop"), delete_registry_row: &|_| {} };
    let ctx = RetireCtx { parent_dir: &f.parent_dir, room_id: &f.room, room_dir: &f.room_dir, preset: "casual", run_dir: None, exit_wait: Duration::from_secs(1) };
    assert!(retire(&ctx, &host, Some("nope")).is_err());
    assert!(f.room_dir.exists());
    assert_eq!(entry::read_mark(&f.parent_dir).unwrap().wiping, None);
}

#[test]
fn the_shared_build_folder_is_per_room_and_per_repo_and_found_from_a_worktree() {
    let env = crate::room::git::GitEnv::new("/r".into(), "abcd1234".into(), "/wt".into());
    assert_eq!(env.target_dir(), std::path::PathBuf::from("/wt/.target-abcd1234-main"));
    let other = env.clone().for_repo("rpx/player");
    let slug = other.slug.clone();
    assert_eq!(other.target_dir(), std::path::PathBuf::from(format!("/wt/.target-abcd1234-{slug}")));
    for e in [&env, &other] {
        for name in [e.lane_worktree_name("Alice"), e.test_worktree_name(), e.int_worktree_name()] {
            assert_eq!(crate::room::git::target_dir_of_worktree(&e.worktree_path(&name).unwrap()), Some(e.target_dir()), "{name}");
        }
    }
    assert_eq!(crate::room::git::target_dir_of_worktree(std::path::Path::new("/home/me/project")), None);
}
