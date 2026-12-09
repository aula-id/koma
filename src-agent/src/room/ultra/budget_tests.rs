//! `budget.toml` through the store: parse and canonical text, the rules of §4.8, the No-default
//! save (a check writes nothing; only a commit of a checked proposal does), the revision check,
//! and the limits and concurrency the room is given.

use super::budget::*;
use super::fixtures::*;
use super::preset_store::{Change, Part, StoreError};
use crate::room::registry::user_layer::UserMinion;
use crate::room::registry::Registry;

fn hard(avatar: &str, v: f64) -> BudgetEdit {
    BudgetEdit::Lane { avatar: avatar.into(), field: Field::Hard, value: Some(v) }
}

fn soft(avatar: &str, v: f64) -> BudgetEdit {
    BudgetEdit::Lane { avatar: avatar.into(), field: Field::Soft, value: Some(v) }
}

fn all(field: Field, v: Option<f64>) -> BudgetEdit {
    BudgetEdit::All { field, value: v }
}

fn save(store: &super::preset_store::PresetStore, base: &Registry, edits: &[BudgetEdit]) -> Result<String, StoreError> {
    let p = store.check_budget(base, edits)?;
    store.commit_budget(base, &p, &p.base_revision)
}

fn refused(r: Result<impl std::fmt::Debug, StoreError>) -> Vec<String> {
    match r {
        Err(StoreError::Refused(why)) => why,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn an_absent_file_is_no_limit_and_preset_defaults() {
    let tmp = Tmp::new("budget-absent");
    let store = store(&tmp, "ultracode");
    let read = store.read_budget().expect("read");
    assert_eq!(read.file, BudgetFile::default());
    assert!(store.budget_stamp().is_none());
    let meta = base("ultracode").preset;
    assert!(read.file.limits_for("ultracode", 0.0).is_empty());
    let limits = read.file.admission_for(&meta);
    assert_eq!((limits.live_lanes, limits.parallel_code), (5, Some(3)));
}

#[test]
fn the_text_is_canonical_and_parses_back() {
    let file = apply(
        &BudgetFile::default(),
        "ultracode",
        &[all(Field::Hard, Some(40.0)), all(Field::Soft, Some(10.0)), hard("coder-alice", 2.0), soft("code-reviewer", 1.0), BudgetEdit::Live { value: Some(6) }, BudgetEdit::Parallel { value: Some(2) }],
    );
    let text = text(&file);
    assert!(text.starts_with("schema = 1\n# managed by koma; edit with /budget in /ultra."), "{text}");
    assert!(text.contains("[all]") && text.contains("hard_usd = 40.0") && text.contains("[lane.ultracode.coder-alice]") && text.contains("[preset.ultracode]"), "{text}");
    assert!(text.contains("live_lanes = 6") && text.contains("parallel_code = 2"), "{text}");
    assert_eq!(parse(&text).expect("parses"), file);
    assert_eq!(super::budget::text(&parse(&text).unwrap()), text, "same file, same bytes");
}

#[test]
fn a_file_with_a_broken_rule_is_not_used() {
    let bad = |body: &str| parse(&format!("schema = 1\n{body}")).expect_err(body);
    assert!(parse("schema = 2\n").unwrap_err().contains("unsupported schema"));
    assert!(bad("[all]\nsoft_usd = 0\n").contains("more than $0"));
    assert!(bad("[all]\nhard_usd = -1.0\n").contains("more than $0"));
    assert!(bad("[all]\nsoft_usd = 5.0\nhard_usd = 1.0\n").contains("can't be above"));
    assert!(bad("[all]\nunknown_usd = 1.0\n").contains("unknown field"));
    assert!(bad("[lane.ultracode.chief]\nhard_usd = 1.0\n").contains(CHIEF_HARD));
    assert!(bad("[preset.ultracode]\nlive_lanes = 17\n").contains("16"));
    assert!(bad("[preset.ultracode]\nlive_lanes = 0\n").contains("At least 1"));
    assert!(bad("[preset.ultracode]\nlive_lanes = 4\nparallel_code = 5\n").contains("can't be more than live lanes"));
    assert!(bad("[bogus]\nx = 1\n").contains("unknown field"));
    // A chief soft limit is fine.
    assert!(parse("schema = 1\n[lane.ultracode.chief]\nsoft_usd = 1.0\n").is_ok());
}

#[test]
fn a_check_writes_nothing_and_no_or_expiry_leave_the_file_byte_identical() {
    let tmp = Tmp::new("budget-no");
    let store = store(&tmp, "ultracode");
    let base = base("ultracode");
    let p = store.check_budget(&base, &[all(Field::Hard, Some(40.0)), hard("coder-alice", 2.0)]).expect("check");
    assert!(!store.path(Part::Budget).exists(), "a dry run leaves no file");
    assert_eq!(p.diff, ["All of /ultra: hard limit $40.00 per goal (was: no limit)", "Alice (Ultracode): hard limit $2.00 per goal (was: none)"]);
    // No / Esc / expiry never reach commit: the file stays absent.
    assert!(!store.path(Part::Budget).exists());

    // With a file in place, an unanswered proposal leaves its bytes identical.
    save(&store, &base, &[all(Field::Soft, Some(10.0))]).expect("first save");
    let before = std::fs::read(store.path(Part::Budget)).unwrap();
    let _ = store.check_budget(&base, &[all(Field::Hard, Some(99.0))]).expect("check");
    assert_eq!(std::fs::read(store.path(Part::Budget)).unwrap(), before);
}

#[test]
fn a_yes_writes_the_file_under_the_ultra_root_for_every_project() {
    let tmp = Tmp::new("budget-yes");
    let store = store(&tmp, "ultracode");
    let base = base("ultracode");
    let rev = save(&store, &base, &[all(Field::Hard, Some(40.0)), BudgetEdit::Live { value: Some(6) }]).expect("save");
    let path = tmp.ultra().join("budget.toml");
    assert_eq!(store.path(Part::Budget), path);
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(revision_of_bytes(&bytes), rev);
    assert!(store.budget_stamp().is_some());
    let read = store.read_budget().unwrap();
    assert_eq!(read.revision, rev);
    assert_eq!(read.file.all.hard, Some(40.0));
    assert_eq!(read.file.presets["ultracode"].live_lanes, Some(6));
    // The per-preset files are untouched.
    assert!(!store.path(Part::Models).exists() && !store.path(Part::Minions).exists());
    // Another preset's room reads the same all-of limit and keeps its own lanes and defaults.
    let other = tmp_store(&tmp, "casual");
    assert_eq!(other.read_budget().unwrap().file.all.hard, Some(40.0));
    assert_eq!(other.read_budget().unwrap().file.admission_for(&base_of("casual").preset).live_lanes, 3);
}

fn revision_of_bytes(b: &[u8]) -> String {
    crate::room::registry::user_layer::revision_of(b)
}

fn tmp_store(tmp: &Tmp, preset: &str) -> super::preset_store::PresetStore {
    store(tmp, preset)
}

fn base_of(preset: &str) -> Registry {
    base(preset)
}

#[test]
fn a_decision_on_a_stale_revision_conflicts_and_writes_nothing() {
    let tmp = Tmp::new("budget-cas");
    let store = store(&tmp, "ultracode");
    let base = base("ultracode");
    let mine = store.check_budget(&base, &[all(Field::Hard, Some(40.0))]).expect("check");
    save(&store, &base, &[all(Field::Hard, Some(5.0))]).expect("another window saves first");
    let before = std::fs::read(store.path(Part::Budget)).unwrap();
    assert_eq!(store.commit_budget(&base, &mine, &mine.base_revision), Err(StoreError::Conflict));
    assert_eq!(std::fs::read(store.path(Part::Budget)).unwrap(), before, "byte-identical");
}

#[test]
fn the_rules_refuse_what_the_panel_must_not_save() {
    let tmp = Tmp::new("budget-rules");
    let store = store(&tmp, "ultracode");
    let base = base("ultracode");
    // The chief takes a soft limit only.
    assert_eq!(refused(store.check_budget(&base, &[hard("chief", 1.0)])), [CHIEF_HARD]);
    assert!(store.check_budget(&base, &[soft("chief", 1.0)]).is_ok());
    // 17 live lanes: the ceiling is fixed.
    assert_eq!(refused(store.check_budget(&base, &[BudgetEdit::Live { value: Some(17) }])), [CEILING_TEXT]);
    assert!(store.check_budget(&base, &[BudgetEdit::Live { value: Some(16) }]).is_ok());
    assert!(refused(store.check_budget(&base, &[BudgetEdit::Live { value: Some(0) }]))[0].contains("At least 1"));
    // soft above hard, and a zero limit.
    assert!(refused(store.check_budget(&base, &[all(Field::Soft, Some(5.0)), all(Field::Hard, Some(1.0))]))[0].contains("can't be above"));
    assert!(refused(store.check_budget(&base, &[all(Field::Hard, Some(0.0))]))[0].contains("more than $0"));
    // A lane the preset does not have.
    assert_eq!(refused(store.check_budget(&base, &[hard("nobody", 1.0)])), ["nobody isn't a lane of this preset."]);
    // Coding lanes cannot exceed live lanes, set or default (5 live by default).
    assert!(refused(store.check_budget(&base, &[BudgetEdit::Parallel { value: Some(6) }]))[0].contains("can't be more than live lanes"));
    assert!(store.check_budget(&base, &[BudgetEdit::Parallel { value: Some(5) }]).is_ok());
    // Security has no coding lanes to limit.
    let sec = self::store(&tmp, "security");
    assert!(refused(sec.check_budget(&self::base("security"), &[BudgetEdit::Parallel { value: Some(1) }]))[0].contains("no coding lanes"));
    // Nothing was written by any of the above.
    assert!(!store.path(Part::Budget).exists());
}

#[test]
fn a_lane_the_user_added_can_take_a_limit() {
    let tmp = Tmp::new("budget-user-lane");
    let store = store(&tmp, "security");
    let base = base("security");
    let dana = UserMinion { id: "red-dana".into(), kind: "red".into(), display: Some("Dana".into()), ..Default::default() };
    let p = store.check(&base, &Change::UpsertMinion(dana), &any_route).expect("check minion");
    store.commit(&base, &p, &p.base_revision, &any_route).expect("add minion");
    let p = store.check_budget(&base, &[hard("red-dana", 3.0)]).expect("a user lane takes a limit");
    assert_eq!(p.diff, ["Dana (Security): hard limit $3.00 per goal (was: none)"]);
}

#[test]
fn the_diff_lists_every_changed_cell_with_what_it_was() {
    let tmp = Tmp::new("budget-diff");
    let store = store(&tmp, "ultracode");
    let base = base("ultracode");
    save(&store, &base, &[all(Field::Hard, Some(40.0)), BudgetEdit::Live { value: Some(7) }]).unwrap();
    let p = store
        .check_budget(&base, &[all(Field::Hard, None), hard("coder-alice", 2.0), BudgetEdit::Live { value: Some(6) }, BudgetEdit::Parallel { value: Some(2) }])
        .unwrap();
    assert_eq!(
        p.diff,
        [
            "All of /ultra: hard limit cleared (was: $40.00)",
            "Alice (Ultracode): hard limit $2.00 per goal (was: none)",
            "Ultracode live lanes: 6 (was: 7)",
            "Ultracode coding lanes: 2 (was: default 3)",
        ]
    );
    // An edit that changes nothing has an empty diff.
    assert!(store.check_budget(&base, &[BudgetEdit::Live { value: Some(7) }]).unwrap().diff.is_empty());
}

#[test]
fn the_limits_in_force_are_the_files_raised_for_this_goal_and_the_chief_has_no_hard_one() {
    let file = apply(&BudgetFile::default(), "ultracode", &[all(Field::Soft, Some(10.0)), all(Field::Hard, Some(40.0)), hard("coder-alice", 2.0), soft("code-reviewer", 1.0), soft("chief", 3.0)]);
    let limits = file.limits_for("ultracode", 5.0);
    assert_eq!((limits.all_soft, limits.all_hard), (Some(15.0), Some(45.0)));
    assert_eq!(limits.lane_hard.get("coder-alice"), Some(&2.0));
    assert_eq!(limits.lane_soft.get("code-reviewer"), Some(&1.0));
    assert_eq!(limits.lane_soft.get("chief"), Some(&3.0));
    // Another preset's lane tables do not apply here.
    assert!(file.limits_for("casual", 0.0).lane_hard.is_empty());
    // A hand-made file with a chief hard limit never reaches the room through limits_for.
    let mut sneaky = BudgetFile::default();
    sneaky.lanes.entry("ultracode".into()).or_default().insert("chief".into(), Cap { soft: None, hard: Some(1.0) });
    assert!(sneaky.limits_for("ultracode", 0.0).lane_hard.is_empty());
}

#[test]
fn concurrency_overrides_the_preset_default_within_the_ceiling() {
    let meta = base("ultracode").preset;
    let file = apply(&BudgetFile::default(), "ultracode", &[BudgetEdit::Live { value: Some(6) }]);
    let l = file.admission_for(&meta);
    assert_eq!((l.live_lanes, l.parallel_code), (6, Some(3)));
    let l = apply(&file, "ultracode", &[BudgetEdit::Live { value: Some(2) }]).admission_for(&meta);
    assert_eq!((l.live_lanes, l.parallel_code), (2, Some(2)), "coding lanes never exceed live lanes");
    let sec = base("security").preset;
    assert_eq!(BudgetFile::default().admission_for(&sec).live_lanes, 16);
    // A hand-made 40 can never exceed the fixed ceiling in force.
    let mut wild = BudgetFile::default();
    wild.presets.insert("security".into(), Concurrency { live_lanes: Some(40), parallel_code: None });
    assert_eq!(wild.admission_for(&sec).live_lanes, 16);
}

#[test]
fn a_goals_raise_is_kept_in_the_room_database_and_never_in_the_file() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    assert_eq!(goal::extra(&conn, "g1"), 0.0);
    assert_eq!(goal::raise(&conn, "g1", 5.0).unwrap(), 5.0);
    assert_eq!(goal::raise(&conn, "g1", 2.5).unwrap(), 7.5);
    assert_eq!(goal::extra(&conn, "g1"), 7.5);
    assert_eq!(goal::extra(&conn, "g2"), 0.0, "another goal is not raised");
}

#[test]
fn a_file_over_64_kib_is_refused() {
    let tmp = Tmp::new("budget-size");
    let store = store(&tmp, "ultracode");
    // Many lane tables: still valid, but too big.
    let mut file = BudgetFile::default();
    for i in 0..4000 {
        file.lanes.entry("ultracode".into()).or_default().insert(format!("lane-with-a-long-name-{i:05}"), Cap { soft: None, hard: Some(1.0) });
    }
    std::fs::create_dir_all(tmp.ultra()).unwrap();
    std::fs::write(store.path(Part::Budget), super::budget::text(&file)).unwrap();
    assert!(store.read_budget().is_err(), "a reader keeps its last good limits");
}

#[test]
fn a_file_that_cannot_be_read_is_replaced_and_its_bytes_are_kept() {
    let tmp = Tmp::new("budget-bak");
    let store = store(&tmp, "ultracode");
    let base = base("ultracode");
    std::fs::create_dir_all(tmp.ultra()).unwrap();
    std::fs::write(store.path(Part::Budget), "schema = 1\n[all]\nsoft_usd = \"lots\"\n").unwrap();
    let p = store.check_budget(&base, &[all(Field::Hard, Some(3.0))]).expect("check");
    assert!(p.warnings.iter().any(|w| w.contains("budget.toml.bak")), "{:?}", p.warnings);
    store.commit_budget(&base, &p, &p.base_revision).expect("commit");
    assert_eq!(std::fs::read_to_string(tmp.ultra().join("budget.toml.bak")).unwrap(), "schema = 1\n[all]\nsoft_usd = \"lots\"\n");
    assert_eq!(store.read_budget().unwrap().file.all.hard, Some(3.0));
}
