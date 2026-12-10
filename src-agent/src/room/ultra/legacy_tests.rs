//! The §14.2 fixtures: a legacy secure room per scenario, moved by [`migrate`] against fakes.

use std::cell::RefCell;

use super::*;

const PARENT: &str = "0123456789abcdef0123456789abcdef";

fn tmp(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("koma-legacy-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[derive(Default)]
struct Fake {
    rows: RefCell<Vec<(String, String)>>,
    live: RefCell<Option<String>>,
    stopped: RefCell<Vec<String>>,
    stuck_lock: bool,
}

impl LegacyHost for Fake {
    fn registry_name(&self, id: &str) -> Option<String> {
        self.rows.borrow().iter().find(|(i, _)| i == id).map(|(_, n)| n.clone())
    }
    fn rekey(&self, from: &str, to: &str, name: &str) -> Result<(), String> {
        let mut rows = self.rows.borrow_mut();
        rows.retain(|(i, _)| i != from);
        rows.push((to.to_string(), name.to_string()));
        Ok(())
    }
    fn answering_kind(&self, id: &str) -> Option<String> {
        let _ = id;
        self.live.borrow().clone()
    }
    fn stop(&self, id: &str) {
        self.stopped.borrow_mut().push(id.to_string());
        *self.live.borrow_mut() = None;
    }
    fn lock_owner_alive(&self, _dir: &Path) -> bool {
        self.stuck_lock
    }
}

struct Fx {
    root: PathBuf,
    bucket: PathBuf,
    parent_dir: PathBuf,
    old: String,
    new: String,
}

/// A parent chat with a legacy room: L's directory with a shelf database, a session file and (when
/// asked) a per-session overlay.
fn fixture(tag: &str, overlay: bool) -> (Fx, Fake) {
    let root = tmp(tag);
    let bucket = root.join("bucket");
    let parent_dir = bucket.join(PARENT);
    std::fs::create_dir_all(&parent_dir).unwrap();
    let (old, new) = legacy_ids(PARENT);
    let l = bucket.join(&old);
    std::fs::create_dir_all(&l).unwrap();
    let db = crate::room::room_db_path(&l);
    crate::room::shelf::Shelf::open(&db).unwrap().call("put", &serde_json::json!({"key": "notes/a", "content": "kept", "expected_revision": 0})).unwrap();
    std::fs::write(l.join("session.json"), "{}").unwrap();
    std::fs::write(l.join("room-log.jsonl"), "{\"line\":1}\n").unwrap();
    if overlay {
        std::fs::create_dir_all(l.join("room")).unwrap();
        std::fs::write(l.join("room").join("avatars.toml"), "# overlay\n").unwrap();
    }
    let fake = Fake::default();
    fake.rows.borrow_mut().push((old.clone(), "secure room".into()));
    (Fx { root, bucket, parent_dir, old, new }, fake)
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn run(fx: &Fx, fake: &Fake, confirmed: bool) -> Result<Outcome, String> {
    let legacy = detect(fake, &fx.bucket, &fx.parent_dir, PARENT).expect("detected");
    migrate(fake, &fx.bucket, &fx.parent_dir, &legacy, confirmed, "20261209T100000", Some(&fx.root.join("ultra")))
}

#[test]
fn a_legacy_room_is_detected_only_with_a_row_a_database_and_no_marker() {
    let (fx, fake) = fixture("detect", false);
    let found = detect(&fake, &fx.bucket, &fx.parent_dir, PARENT).unwrap();
    assert_eq!((found.old.as_str(), found.new.as_str()), (fx.old.as_str(), fx.new.as_str()));
    assert_ne!(fx.old, fx.new);

    // no registry row: not a room
    let empty = Fake::default();
    assert_eq!(detect(&empty, &fx.bucket, &fx.parent_dir, PARENT), None);
    // a marker already says where the room is
    entry::write_mark(&fx.parent_dir, "casual", "x").unwrap();
    assert_eq!(detect(&fake, &fx.bucket, &fx.parent_dir, PARENT), None);
}

#[test]
fn the_move_renames_rekeys_and_marks_and_keeps_the_shelf_and_history() {
    let (fx, fake) = fixture("move", false);
    let out = run(&fx, &fake, false).unwrap();
    assert_eq!(out, Outcome::Moved { dropped_overlay: None, notice: None });
    assert!(!fx.bucket.join(&fx.old).exists(), "L is gone");
    let n = fx.bucket.join(&fx.new);
    assert!(n.join("session.json").is_file() && n.join("room-log.jsonl").is_file(), "every session file moved");
    let shelf = crate::room::shelf::Shelf::open(&crate::room::room_db_path(&n)).unwrap();
    assert!(shelf.peek("notes/a").unwrap().is_some(), "the shelf came with it");
    assert_eq!(*fake.rows.borrow(), vec![(fx.new.clone(), "ultra · Security".to_string())]);
    let mark = entry::read_mark(&fx.parent_dir).unwrap();
    assert_eq!((mark.preset.as_str(), mark.room.as_str()), ("security", fx.new.as_str()));
    assert_eq!(entry::read_room_meta(&crate::room::room_db_path(&n)), Some(("security".to_string(), PARENT.to_string())));
    let ledger = std::fs::read_to_string(fx.root.join("ultra/migrations.toml")).unwrap();
    assert!(ledger.contains(PARENT) && ledger.contains(&fx.new));
    // done: nothing pending any more
    assert_eq!(detect(&fake, &fx.bucket, &fx.parent_dir, PARENT), None);
}

#[test]
fn an_overlay_is_set_aside_not_deleted() {
    let (fx, fake) = fixture("overlay", true);
    let Outcome::Moved { dropped_overlay: Some(kept), .. } = run(&fx, &fake, false).unwrap() else { panic!("moved with an overlay") };
    assert_eq!(kept, fx.bucket.join(&fx.new).join("room.dropped-20261209T100000"));
    assert_eq!(std::fs::read_to_string(kept.join("avatars.toml")).unwrap(), "# overlay\n");
    assert!(!fx.bucket.join(&fx.new).join("room").exists());
    assert!(OVERLAY_WARNING.starts_with("Room-only settings from the old secure room were not carried over"));
}

#[test]
fn a_live_old_daemon_asks_first_and_stops_only_after_a_yes() {
    let (fx, fake) = fixture("live", false);
    *fake.live.borrow_mut() = Some("secure".into());
    assert_eq!(run(&fx, &fake, false).unwrap(), Outcome::NeedsStop);
    assert!(fx.bucket.join(&fx.old).exists(), "nothing moved without the yes");
    assert!(fake.stopped.borrow().is_empty());
    assert!(entry::read_mark(&fx.parent_dir).is_none());

    assert!(matches!(run(&fx, &fake, true).unwrap(), Outcome::Moved { .. }));
    assert_eq!(*fake.stopped.borrow(), vec![fx.old.clone()]);
    assert!(fx.bucket.join(&fx.new).is_dir());
}

#[test]
fn a_lock_owner_that_never_exits_aborts_with_nothing_changed() {
    let (fx, mut fake) = fixture("stuck", false);
    fake.stuck_lock = true;
    let legacy = detect(&fake, &fx.bucket, &fx.parent_dir, PARENT).unwrap();
    // do not wait the full ten seconds: the check loop is the same, so run with an immediate stub
    let started = std::time::Instant::now();
    let result = migrate(&fake, &fx.bucket, &fx.parent_dir, &legacy, true, "20261209T100000", None);
    assert_eq!(result, Err(CLOSE_OLD_ROOM.to_string()));
    assert!(started.elapsed() >= Duration::from_secs(10));
    assert!(fx.bucket.join(&fx.old).exists() && !fx.bucket.join(&fx.new).exists());
    assert!(entry::read_mark(&fx.parent_dir).is_none());
}

#[test]
fn a_crash_after_the_rename_resumes_at_the_registry_row() {
    let (fx, fake) = fixture("crash-row", false);
    // the rename happened, then the process died: N exists with its database, row L is still there
    std::fs::rename(fx.bucket.join(&fx.old), fx.bucket.join(&fx.new)).unwrap();
    assert!(detect(&fake, &fx.bucket, &fx.parent_dir, PARENT).is_some(), "N with no markers is pending");
    assert!(matches!(run(&fx, &fake, false).unwrap(), Outcome::Moved { .. }));
    assert_eq!(*fake.rows.borrow(), vec![(fx.new.clone(), "ultra · Security".to_string())]);
    assert_eq!(entry::read_mark(&fx.parent_dir).unwrap().room, fx.new);
}

#[test]
fn a_crash_before_the_marker_resumes_and_a_second_run_changes_nothing() {
    let (fx, fake) = fixture("crash-mark", false);
    std::fs::rename(fx.bucket.join(&fx.old), fx.bucket.join(&fx.new)).unwrap();
    fake.rows.borrow_mut().clear();
    fake.rows.borrow_mut().push((fx.new.clone(), "ultra · Security".into())); // the row was re-keyed
    assert!(matches!(run(&fx, &fake, false).unwrap(), Outcome::Moved { .. }));
    assert!(entry::read_mark(&fx.parent_dir).is_some());
    let before = std::fs::read_to_string(entry::mark_path(&fx.parent_dir)).unwrap();
    assert_eq!(detect(&fake, &fx.bucket, &fx.parent_dir, PARENT), None);
    assert_eq!(std::fs::read_to_string(entry::mark_path(&fx.parent_dir)).unwrap(), before);
}

#[test]
fn when_both_directories_exist_the_new_one_wins_with_a_notice() {
    let (fx, fake) = fixture("both", false);
    let n = fx.bucket.join(&fx.new);
    std::fs::create_dir_all(&n).unwrap();
    crate::room::shelf::Shelf::open(&crate::room::room_db_path(&n)).unwrap();
    let Outcome::Moved { notice, .. } = run(&fx, &fake, false).unwrap() else { panic!("moved") };
    assert!(notice.unwrap().contains("new one was kept"));
    assert!(fx.bucket.join(&fx.old).exists(), "the old directory is not deleted");
    assert!(crate::room::shelf::Shelf::open(&crate::room::room_db_path(&n)).unwrap().peek("notes/a").unwrap().is_none(), "N kept its own content");
}
