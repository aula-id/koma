//! A room recorded before the per-repo table becomes a scope of one and resumes where it was.

use rusqlite::Connection;

use super::store::{self, RepoCol};

/// The schema and meta an M15 room had: no `repo` column anywhere, the repo's facts in `ultra_meta`.
fn old_room() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE ultra_tasks(
           id TEXT PRIMARY KEY, work_id TEXT, seq INTEGER, title TEXT, spec TEXT,
           owned_paths TEXT, depends_on TEXT,
           owner TEXT, branch TEXT, base_commit TEXT, head_commit TEXT,
           phase TEXT,
           review_round INTEGER DEFAULT 0, conflict_round INTEGER DEFAULT 0,
           adds INTEGER DEFAULT 0, dels INTEGER DEFAULT 0, files INTEGER DEFAULT 0,
           drop_reason TEXT, updated INTEGER);
         CREATE TABLE ultra_votes(task_id TEXT, round INTEGER, voter TEXT, verdict TEXT, record_key TEXT, PRIMARY KEY(task_id, round, voter));
         CREATE TABLE ultra_merge_queue(seq INTEGER PRIMARY KEY AUTOINCREMENT, task_id TEXT UNIQUE, candidate TEXT, tested_on TEXT, state TEXT, attempts INTEGER DEFAULT 0, updated INTEGER);
         CREATE TABLE ultra_git_ops(op_id TEXT PRIMARY KEY, kind TEXT, args TEXT, state TEXT, result TEXT, created INTEGER, updated INTEGER);
         CREATE TABLE ultra_meta(key TEXT PRIMARY KEY, value TEXT);
         INSERT INTO ultra_meta VALUES ('repo','/work/repo'),('room8','abcd1234'),('worktrees_dir','/work/wt'),
           ('base_branch','feat/x'),('base_commit','b45e'),('integration_branch','ultra/abcd1234/integration'),
           ('int_head','1111'),('test_command','cargo test'),('landed','9999');
         INSERT INTO ultra_tasks(id, work_id, seq, title, spec, owned_paths, depends_on, owner, branch, phase, updated)
           VALUES ('t1','w',1,'one','s','[\"src\"]','[]','alice','ultra/abcd1234/t1','review',5);
         INSERT INTO ultra_merge_queue(task_id, candidate, tested_on, state, updated) VALUES ('t1','cand','1111','ready',5);
         INSERT INTO ultra_git_ops VALUES ('integration:abcd1234:1','create_branch','{\"name\":\"ultra/abcd1234/integration\",\"at\":\"b45e\"}','done','{}',1,1),
           ('commit:t1:1','commit_lane','{\"task\":\"t1\"}','intent',NULL,2,2);",
    )
    .unwrap();
    conn
}

#[test]
fn a_legacy_room_migrates_to_a_scope_of_one_and_resumes_mid_task() {
    let conn = old_room();
    store::migrate(&conn).unwrap();
    let repos = store::repo_rows(&conn).unwrap();
    assert_eq!(repos.len(), 1);
    let row = &repos[0];
    assert_eq!((row.repo.as_str(), row.path.as_str()), (".", "/work/repo"));
    assert_eq!(row.base_branch.as_deref(), Some("feat/x"));
    assert_eq!(row.base_commit.as_deref(), Some("b45e"));
    assert_eq!(row.integration_branch.as_deref(), Some("ultra/abcd1234/integration"));
    assert_eq!(row.int_head.as_deref(), Some("1111"));
    assert_eq!(row.test_command.as_deref(), Some("cargo test"));
    assert_eq!(row.landed.as_deref(), Some("9999"));
    assert!(!row.missing);
    // The legacy keys are gone; the room's own identity stays, and the root and the goal counter are new.
    for key in ["base_branch", "base_commit", "integration_branch", "int_head", "test_command", "landed"] {
        assert_eq!(store::meta_get(&conn, key), None, "{key}");
    }
    assert_eq!(store::meta_get(&conn, "room8").as_deref(), Some("abcd1234"));
    assert_eq!(store::meta_get(&conn, "root").as_deref(), Some("/work/repo"));
    assert_eq!(store::meta_get(&conn, "goal_seq").as_deref(), Some("1"));
    // Tasks, the queue and the journal read `.`.
    assert_eq!(store::task(&conn, "t1").unwrap().unwrap().repo, ".");
    assert_eq!(store::queue(&conn).unwrap()[0].repo, ".");
    assert_eq!(store::queue_of(&conn, ".").unwrap().len(), 1);
    let ops = crate::room::git::journal::all(&conn);
    assert_eq!(ops.len(), 2);
    assert!(ops.iter().all(|r| r.op.repo() == "."));
    let repo_col: String = conn.query_row("SELECT repo FROM ultra_git_ops WHERE op_id = 'commit:t1:1'", [], |r| r.get(0)).unwrap();
    assert_eq!(repo_col, ".");
    // The room reads back as one repo, with the names it always had.
    let room = super::room_of(&conn).unwrap();
    assert_eq!(room.repos.keys().collect::<Vec<_>>(), ["."]);
    let env = room.env(".").unwrap();
    assert_eq!(env.slug, "");
    assert_eq!(env.lane_worktree_name("Ab"), "ultra-abcd1234-ab");
    assert_eq!(env.test_worktree_name(), "ultra-abcd1234-test");
    assert_eq!(env.int_worktree_name(), "ultra-abcd1234-int");
    assert_eq!(crate::room::ultra::gate::int_head(&conn, "."), Some("1111".to_string()));
}

#[test]
fn a_legacy_room_is_readable_before_it_is_migrated() {
    // The wipe opens a room read-only, possibly before the new code ever migrated it.
    let conn = old_room();
    let room = super::room_of(&conn).expect("room");
    assert_eq!(room.env(".").unwrap().repo, std::path::PathBuf::from("/work/repo"));
}

#[test]
fn migrate_is_idempotent() {
    let conn = old_room();
    store::migrate(&conn).unwrap();
    store::repo_set(&conn, ".", RepoCol::IntHead, "2222").unwrap();
    store::migrate(&conn).unwrap();
    store::migrate(&conn).unwrap();
    let repos = store::repo_rows(&conn).unwrap();
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0].int_head.as_deref(), Some("2222"), "a second migrate does not copy the old keys again");
    // A fresh room migrates too, with no legacy keys to copy.
    let fresh = Connection::open_in_memory().unwrap();
    store::migrate(&fresh).unwrap();
    store::migrate(&fresh).unwrap();
    assert!(store::repo_rows(&fresh).unwrap().is_empty());
}

#[test]
fn migrate_inside_a_transaction_and_a_failed_one_leaves_nothing_half_done() {
    let conn = old_room();
    conn.execute_batch("BEGIN").unwrap();
    store::migrate(&conn).unwrap();
    conn.execute_batch("ROLLBACK").unwrap();
    // Rolled back by the caller: the old room is as it was and migrates again.
    assert!(store::meta_get(&conn, "int_head").is_some());
    store::migrate(&conn).unwrap();
    assert_eq!(store::repo_rows(&conn).unwrap().len(), 1);
}
