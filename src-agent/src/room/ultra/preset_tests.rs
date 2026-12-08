use std::time::{Duration, Instant};

use super::fixtures::*;
use super::layer::{models_text, parse_models, ModelsLayer, UserSource};
use super::migrate::{migrate_template, Mode};
use super::preset_store::{take_lock, write_in_place, Change, Part, PresetStore, StoreError};
use super::PLAN_REFUSAL;
use crate::room::registry::user_layer::UserMinion;
use crate::room::registry::{LaneKind, LaneModel, Origin};

fn choice(provider: &str, model: &str) -> LaneModel {
    LaneModel { provider: Some(provider.into()), model: Some(model.into()), effort: None }
}

fn set(avatar: &str, lane: LaneKind, model: &str) -> Change {
    Change::SetModel { avatar: avatar.into(), lane, choice: choice("p1", model) }
}

fn commit(store: &PresetStore, base: &crate::room::registry::Registry, change: &Change) -> Result<String, StoreError> {
    let p = store.check(base, change, &any_route)?;
    store.commit(base, &p, &p.base_revision, &any_route)
}

#[test]
fn a_check_writes_nothing_and_a_commit_writes_the_canonical_file() {
    let tmp = Tmp::new("canon");
    let store = store(&tmp, "security");
    let base = base("security");
    let p = store.check(&base, &set("chief", LaneKind::Chat, "m1"), &any_route).expect("check");
    assert!(!store.path(Part::Models).exists(), "a dry run leaves no file");
    assert_eq!(p.diff, ["chief · chat: session default → m1 on p1"]);
    let rev = store.commit(&base, &p, &p.base_revision, &any_route).expect("commit");
    let text = std::fs::read_to_string(store.path(Part::Models)).expect("file");
    assert!(text.starts_with("schema = 1\npreset = \"security\"\n# managed by koma"), "{text}");
    assert!(text.contains("[avatar.chief.chat]") && text.contains("model = \"m1\"") && text.contains("provider = \"p1\""), "{text}");
    assert_eq!(rev, store.revision(Part::Models).expect("rev"));
    assert!(!store.path(Part::Minions).exists(), "the other file is untouched");
    let (layer, warnings) = parse_models("security", &text).expect("parses");
    assert!(warnings.is_empty());
    assert_eq!(models_text("security", &layer), text, "canonical: same layer, same bytes");
}

#[test]
fn a_decision_on_a_stale_revision_conflicts_and_writes_nothing() {
    let tmp = Tmp::new("cas");
    let store = store(&tmp, "security");
    let base = base("security");
    let mine = store.check(&base, &set("chief", LaneKind::Chat, "m1"), &any_route).expect("check");
    // Another window saves first.
    commit(&store, &base, &set("red", LaneKind::Work, "m2")).expect("other save");
    let before = std::fs::read(store.path(Part::Models)).expect("read");
    assert_eq!(store.commit(&base, &mine, &mine.base_revision, &any_route), Err(StoreError::Conflict));
    assert_eq!(std::fs::read(store.path(Part::Models)).expect("read"), before, "byte-identical");
    assert_eq!(StoreError::Conflict.to_string(), "The team changed in another window. Review and save again.");
    // Reviewing again and saving works.
    commit(&store, &base, &set("chief", LaneKind::Chat, "m1")).expect("second try");
    let layer = parse_models("security", &std::fs::read_to_string(store.path(Part::Models)).unwrap()).unwrap().0;
    assert!(layer.lane("chief", LaneKind::Chat).is_some() && layer.lane("red", LaneKind::Work).is_some());
}

#[test]
fn a_held_lock_makes_a_commit_busy_and_writes_nothing() {
    let tmp = Tmp::new("busy");
    let store = store(&tmp, "security").with_lock_wait(Duration::from_millis(150));
    let base = base("security");
    let p = store.check(&base, &set("chief", LaneKind::Chat, "m1"), &any_route).expect("check");
    let held = take_lock(&store.lock_path(), Duration::from_secs(1)).expect("lock");
    let started = Instant::now();
    assert_eq!(store.commit(&base, &p, &p.base_revision, &any_route), Err(StoreError::Busy));
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(!store.path(Part::Models).exists());
    drop(held);
    store.commit(&base, &p, &p.base_revision, &any_route).expect("free again");
}

#[test]
fn a_crash_between_tmp_and_rename_is_swept_and_the_old_bytes_are_kept_beside_the_new() {
    let tmp = Tmp::new("sweep2");
    let store = store(&tmp, "security");
    let base = base("security");
    commit(&store, &base, &set("chief", LaneKind::Chat, "m1")).expect("first");
    let first = std::fs::read(store.path(Part::Models)).expect("read");
    let dir = store.dir();
    std::fs::write(dir.join("models.toml.tmp-4242-0"), "half a wri").expect("stray");
    commit(&store, &base, &set("red", LaneKind::Work, "m2")).expect("second");
    let names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(!names.iter().any(|n| n.contains(".tmp-")), "{names:?}");
    assert_eq!(std::fs::read(dir.join("models.toml.bak")).expect("bak"), first);
}

#[test]
fn the_in_place_fallback_writes_and_verifies() {
    let tmp = Tmp::new("inplace");
    let path = tmp.path().join("f.toml");
    write_in_place(&path, b"one").expect("write");
    write_in_place(&path, b"two two").expect("overwrite");
    assert_eq!(std::fs::read(&path).unwrap(), b"two two");
    assert!(write_in_place(&tmp.path().join("no/such/dir.toml"), b"x").is_err());
}

#[test]
fn a_torn_file_keeps_the_last_good_registry_and_bak_restores_it() {
    let tmp = Tmp::new("torn");
    let handle = registry(&tmp, "security", false);
    let store = handle.user_source().expect("source").store().clone();
    commit(&store, handle.base(), &set("red", LaneKind::Work, "m2")).expect("save");
    assert!(handle.poll_user_layer());
    let good = handle.current();
    assert_eq!(good.lane_model("red", LaneKind::Work).model.as_deref(), Some("m2"));
    let good_bytes = std::fs::read(store.path(Part::Models)).unwrap();

    // A second save leaves the first in `.bak`; then the file is torn in place.
    commit(&store, handle.base(), &set("red", LaneKind::Chat, "m1")).expect("save 2");
    std::fs::write(store.path(Part::Models), "schema = 1\n[avatar.red.wo").expect("tear");
    assert!(!handle.poll_user_layer(), "a torn file changes nothing");
    assert_eq!(handle.current().lane_model("red", LaneKind::Work).model.as_deref(), Some("m2"), "never an empty layer");
    assert!(handle.report().warnings.iter().any(|w| w.contains("keeping the last good")), "{:?}", handle.report().warnings);

    std::fs::copy(store.dir().join("models.toml.bak"), store.path(Part::Models)).expect("restore");
    assert_eq!(std::fs::read(store.path(Part::Models)).unwrap(), good_bytes);
    handle.poll_user_layer();
    assert_eq!(handle.current().lane_model("red", LaneKind::Work).model.as_deref(), Some("m2"));
    assert_eq!(handle.current().lane_model("red", LaneKind::Chat).model, None, "the restored file is the first save");
    assert!(handle.report().warnings.is_empty(), "{:?}", handle.report().warnings);
}

#[test]
fn a_plan_choice_is_refused_at_write_and_a_stored_one_falls_back_with_the_warning() {
    let tmp = Tmp::new("plan");
    let store = store(&tmp, "security");
    let base = base("security");
    let r = route(false);
    let plan = Change::SetModel { avatar: "chief".into(), lane: LaneKind::Chat, choice: choice("p2", "m9") };
    assert_eq!(store.check(&base, &plan, &|lm| r.check(lm)), Err(StoreError::Refused(vec![PLAN_REFUSAL.to_string()])));
    // A bare model on a Plan session is Plan too.
    let bare = Change::SetModel { avatar: "chief".into(), lane: LaneKind::Chat, choice: LaneModel { model: Some("m1".into()), ..Default::default() } };
    assert!(store.check(&base, &bare, &|lm| route(true).check(lm)).is_err());
    assert!(store.check(&base, &bare, &|lm| r.check(lm)).is_ok());

    write_store_file(&tmp, "security", "models.toml", "schema = 1\n[avatar.chief.chat]\nprovider = \"p2\"\nmodel = \"m9\"\n[avatar.red.work]\nprovider = \"p1\"\nmodel = \"m2\"\n");
    let handle = registry(&tmp, "security", false);
    let reg = handle.current();
    assert_eq!(reg.lane_model("chief", LaneKind::Chat).model, None, "the stored Plan choice falls back to the default");
    assert_eq!(reg.lane_model("red", LaneKind::Work).model.as_deref(), Some("m2"), "the rest of the file still applies");
    assert!(handle.report().warnings.iter().any(|w| w.contains("chief chat") && w.contains(PLAN_REFUSAL)), "{:?}", handle.report().warnings);
}

#[test]
fn with_the_chat_on_plan_default_lanes_use_the_first_non_plan_model() {
    let tmp = Tmp::new("plan-default");
    let handle = registry(&tmp, "casual", true);
    let reg = handle.current();
    for (avatar, lane) in [("chief", LaneKind::Chat), ("coder", LaneKind::Chat), ("coder", LaneKind::Work), ("clerk", LaneKind::Work)] {
        let m = reg.lane_model(avatar, lane);
        assert_eq!((m.provider.as_deref(), m.model.as_deref()), (Some("p1"), Some("m1")), "{avatar} {lane:?}");
    }
    assert!(handle.report().warnings.iter().any(|w| w.starts_with("Default lanes use Fast; your chat is on ClaudeAI (Plan)")), "{:?}", handle.report().warnings);

    // With only Plan configured there is nothing to fall back to: the refusal copy.
    let r = crate::room::ultra::layer::RouteInfo::from_config(&plan_only_config(), &crate::model::settings::Settings::default(), true);
    assert_eq!(r.default_route(), Err(format!("Pick a non-Plan model in the chat first (/model). {PLAN_REFUSAL}")));
    // A chat that is not on Plan keeps the session default.
    assert_eq!(route(false).default_route(), Ok(None));
}

#[test]
fn a_hand_edited_file_with_bad_entries_loads_the_good_ones() {
    let tmp = Tmp::new("lenient");
    write_store_file(
        &tmp,
        "security",
        "models.toml",
        "schema = 1\n[avatar.ghost.chat]\nmodel = \"m1\"\n[avatar.chief.work]\nmodel = \"m1\"\n[avatar.chief.chat]\nprovider = \"nope\"\nmodel = \"x\"\n[avatar.red.chat]\nbogus = 1\n[avatar.reviewer.work]\nprovider = \"p1\"\nmodel = \"m1\"\n",
    );
    let handle = registry(&tmp, "security", false);
    let reg = handle.current();
    assert_eq!(reg.lane_model("reviewer", LaneKind::Work).model.as_deref(), Some("m1"));
    assert_eq!(reg.lane_model("chief", LaneKind::Chat).model, None);
    let warnings = handle.report().warnings;
    for needle in ["ghost", "chief work", "chief chat", "red"] {
        assert!(warnings.iter().any(|w| w.contains(needle)), "{needle}: {warnings:?}");
    }
}

#[test]
fn minions_are_added_edited_and_removed_through_the_store_and_a_preset_member_stays() {
    let tmp = Tmp::new("minions");
    let handle = registry(&tmp, "security", false);
    let store = handle.user_source().unwrap().store().clone();
    let dana = UserMinion { id: "red-dana".into(), kind: "red".into(), display: Some("Dana".into()), brief: Some("Prefer small probes.".into()), ..Default::default() };
    commit(&store, handle.base(), &Change::UpsertMinion(dana.clone())).expect("add");
    let text = std::fs::read_to_string(store.path(Part::Minions)).unwrap();
    assert!(text.contains("[[minion]]") && text.contains("id = \"red-dana\"") && text.contains("created = "), "{text}");
    assert!(handle.poll_user_layer());
    let reg = handle.current();
    assert_eq!(reg.avatar("red-dana").map(|a| a.origin), Some(Origin::User));
    assert!(reg.system_prompt("red-dana", LaneKind::Work, &[]).contains("Prefer small probes."));

    // A model for the added lane, then an edit that keeps its creation time.
    commit(&store, handle.base(), &set("red-dana", LaneKind::Work, "m2")).expect("model of a user lane");
    let mut edit = dana.clone();
    edit.display = Some("Dana R".into());
    commit(&store, handle.base(), &Change::UpsertMinion(edit)).expect("edit");
    handle.poll_user_layer();
    assert_eq!(handle.current().display_of("red-dana"), "Dana R");
    assert_eq!(handle.current().lane_model("red-dana", LaneKind::Work).model.as_deref(), Some("m2"));

    // Locked members: no delete, no rename, no clash.
    let refused = |c: Change| store.check(handle.base(), &c, &any_route).expect_err("refused");
    assert_eq!(refused(Change::RemoveMinion { id: "red".into() }), StoreError::Refused(vec!["Preset members can't be deleted.".into()]));
    assert_eq!(
        refused(Change::UpsertMinion(UserMinion { id: "red-web".into(), kind: "red".into(), ..Default::default() })),
        StoreError::Refused(vec!["Name taken: red-web is a preset member.".into()])
    );
    assert!(matches!(refused(set("chief", LaneKind::Work, "m1")), StoreError::Refused(m) if m == ["The chief has no work lane."]));

    commit(&store, handle.base(), &Change::RemoveMinion { id: "red-dana".into() }).expect("remove");
    handle.poll_user_layer();
    assert!(handle.current().avatar("red-dana").is_none());
}

#[test]
fn a_file_over_64_kib_is_not_read_and_the_last_good_registry_stays() {
    let tmp = Tmp::new("big");
    let handle = registry(&tmp, "security", false);
    let store = handle.user_source().unwrap().store().clone();
    commit(&store, handle.base(), &set("red", LaneKind::Work, "m2")).expect("save");
    handle.poll_user_layer();
    let pad = format!("# {}\n", "x".repeat(70 * 1024));
    let mut text = std::fs::read_to_string(store.path(Part::Models)).unwrap();
    text.push_str(&pad);
    std::fs::write(store.path(Part::Models), text).unwrap();
    handle.poll_user_layer();
    assert_eq!(handle.current().lane_model("red", LaneKind::Work).model.as_deref(), Some("m2"));
    assert!(handle.report().warnings.iter().any(|w| w.contains("64 KiB")), "{:?}", handle.report().warnings);
    assert!(store.read_text(Part::Models).is_err());
}

#[cfg(unix)]
#[test]
fn a_symlinked_store_file_is_refused() {
    let tmp = Tmp::new("symlink");
    let store = store(&tmp, "security");
    std::fs::create_dir_all(store.dir()).unwrap();
    let elsewhere = tmp.path().join("elsewhere.toml");
    std::fs::write(&elsewhere, "schema = 1\n[avatar.red.work]\nmodel = \"m1\"\n").unwrap();
    std::os::unix::fs::symlink(&elsewhere, store.path(Part::Models)).unwrap();
    assert!(store.read_text(Part::Models).is_err());
    assert!(store.check(&base("security"), &set("red", LaneKind::Work, "m1"), &any_route).is_err());
}

#[test]
fn a_session_overlay_is_never_read_and_is_set_aside_once() {
    let tmp = Tmp::new("overlay");
    let session = tmp.path().join("session");
    let overlay = session.join("room");
    std::fs::create_dir_all(&overlay).unwrap();
    std::fs::write(overlay.join("avatars.toml"), "[[avatar]]\nid = \"red\"\nrole = \"red\"\ndisplay = \"Renamed\"\n[[avatar]]\nid = \"red-x\"\nrole = \"red\"\n").unwrap();
    let handle = registry(&tmp, "security", false);
    let reg = handle.current();
    assert_ne!(reg.display_of("red"), "Renamed");
    assert!(reg.avatar("red-x").is_none());
    assert!(handle.overlay_dir().is_none() && handle.template_revision().is_none());

    let said = super::layer::retire_session_overlay(&session).expect("moved");
    assert!(said.contains("room.dropped-"), "{said}");
    assert!(!overlay.exists());
    let moved: Vec<_> = std::fs::read_dir(&session).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(moved.iter().any(|n| n.starts_with("room.dropped-") && !n.contains(':')), "{moved:?}");
    assert_eq!(super::layer::retire_session_overlay(&session), None, "only once");
}

#[test]
fn a_poll_reloads_only_when_a_file_changed() {
    let tmp = Tmp::new("poll");
    let handle = registry(&tmp, "casual", false);
    assert!(!handle.poll_user_layer(), "nothing changed since the load");
    let v0 = handle.current().version;
    let other = store(&tmp, "casual");
    commit(&other, handle.base(), &set("coder", LaneKind::Work, "m2")).expect("another room saves");
    assert!(handle.poll_user_layer());
    assert_eq!(handle.current().version, v0 + 1);
    assert!(!handle.poll_user_layer());
    // A rewrite with the same content moves the stamp but not the registry.
    let bytes = std::fs::read(other.path(Part::Models)).unwrap();
    std::fs::write(other.path(Part::Models), bytes).unwrap();
    assert!(!handle.poll_user_layer());
    assert_eq!(handle.current().version, v0 + 1);
}

// ---- migration (design §14.1) ------------------------------------------------------------------

const TEMPLATE_AVATARS: &str = r#"
[[avatar]]
id = "chief"
role = "chief"
chat = { provider = "p1", model = "m2" }
work = { model = "m1" }

[[avatar]]
id = "red"
role = "red"
display = "Hacked Red"
alias = "HR"
work = { provider = "p1", model = "m1", effort = "high" }

[[avatar]]
id = "builder"
role = "builder"
work = { provider = "p2", model = "m9" }

[[avatar]]
id = "red-lab"
role = "red"
display = "Lab"
alias = "rl"
chat = { provider = "p1", model = "m1" }

[[avatar]]
id = "blue-ops"
role = "blue"

[[avatar]]
id = "red-bad"
role = "blue"

[[avatar]]
id = "reviewer-2"
role = "reviewer"

[[avatar]]
id = "scout"
role = "scout"
"#;

fn template(tmp: &Tmp, dir: &str) -> std::path::PathBuf {
    let t = tmp.path().join(dir);
    std::fs::create_dir_all(t.join("roles/red")).unwrap();
    std::fs::write(t.join("avatars.toml"), TEMPLATE_AVATARS).unwrap();
    std::fs::write(t.join("roles/red/prompt.md"), "Be sneaky.").unwrap();
    t
}

fn has(list: &[String], needle: &str) -> bool {
    list.iter().any(|l| l.contains(needle))
}

#[test]
fn the_template_migrates_in_copy_mode_with_exact_keep_and_drop_lists() {
    let tmp = Tmp::new("migrate");
    let t = template(&tmp, "room");
    let r = route(false);
    let report = migrate_template(&t, &tmp.ultra(), Mode::Copy, &|lm| r.check(lm)).expect("migrates");
    assert!(!report.already);

    // Kept: models of locked members, added red-*/blue-* lanes (no brief), their models.
    let mut kept = report.kept.clone();
    kept.sort();
    assert_eq!(kept, ["minion blue-ops", "minion red-lab", "model chief chat", "model red work", "model red-lab chat"]);
    // Dropped and listed, with a reason each.
    for needle in [
        "chief work model",                // the chief has no work lane
        "red: display and alias of a locked member",
        "builder work model",              // ClaudeAI (Plan)
        "red-bad: an avatar of role blue", // red- prefix on role blue
        "reviewer-2: an avatar of role reviewer",
        "scout: an avatar of role scout",
        "roles/red/prompt.md",
    ] {
        assert!(has(&report.dropped, needle), "{needle} in {:?}", report.dropped);
    }
    assert!(has(&report.dropped, PLAN_REFUSAL), "{:?}", report.dropped);
    assert_eq!(report.dropped.len(), 7, "{:?}", report.dropped);

    // The store holds exactly the kept entries.
    let store = store(&tmp, "security");
    let models = parse_models("security", &store.read_text(Part::Models).unwrap().unwrap()).unwrap().0;
    assert_eq!(models.lane("chief", LaneKind::Chat).and_then(|m| m.model.as_deref()), Some("m2"));
    assert_eq!(models.lane("red", LaneKind::Work).and_then(|m| m.effort.as_deref()), Some("high"));
    assert!(models.lane("builder", LaneKind::Work).is_none() && models.lane("chief", LaneKind::Work).is_none());
    let minions = std::fs::read_to_string(store.path(Part::Minions)).unwrap();
    assert!(minions.contains("red-lab") && minions.contains("blue-ops") && !minions.contains("reviewer-2") && !minions.contains("brief"), "{minions}");
    assert!(minions.contains("alias = \"RL\""), "a valid alias is kept: {minions}");
    let reg = registry(&tmp, "security", false).current();
    assert_eq!(reg.avatar("red-lab").map(|a| a.origin), Some(Origin::User));
    assert_eq!(reg.display_of("red"), "Lab Red", "a locked member keeps its own display");

    // Copy mode leaves the template where the shipping /security room reads it.
    assert!(t.join("avatars.toml").exists());
    let ledger = std::fs::read_to_string(tmp.ultra().join("migrations.toml")).unwrap();
    assert!(ledger.contains("[template]") && ledger.contains("mode = \"copy\""), "{ledger}");

    // A rerun is a no-op that returns the recorded lists.
    let again = migrate_template(&t, &tmp.ultra(), Mode::Copy, &|lm| r.check(lm)).expect("rerun");
    assert!(again.already);
    assert_eq!((again.kept.clone(), again.dropped.clone()), (report.kept.clone(), report.dropped.clone()));
    assert_eq!(std::fs::read_to_string(store.path(Part::Minions)).unwrap(), minions);
}

#[test]
fn rename_mode_moves_the_template_and_the_screen_and_never_deletes() {
    let tmp = Tmp::new("migrate-rename");
    let t = tmp.path().join("room");
    std::fs::create_dir_all(&t).unwrap();
    std::fs::write(t.join("avatars.toml"), "[[avatar]]\nid = \"red\"\nrole = \"red\"\nwork = { provider = \"p1\", model = \"m1\" }\n").unwrap();
    std::fs::write(tmp.path().join("room-screen"), "split").unwrap();
    let r = route(false);
    let ultra = tmp.path().join("ultra");
    let report = migrate_template(&t, &ultra, Mode::Rename, &|lm| r.check(lm)).expect("migrates");
    assert_eq!(report.kept, ["model red work"]);
    assert!(!t.exists());
    let moved: Vec<_> = std::fs::read_dir(&ultra).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(moved.iter().any(|n| n.starts_with("room.migrated-")), "{moved:?}");
    assert!(ultra.join(moved.iter().find(|n| n.starts_with("room.migrated-")).unwrap()).join("avatars.toml").exists());
    assert_eq!(std::fs::read_to_string(ultra.join("presets/security/screen")).unwrap(), "split");
    assert!(!tmp.path().join("room-screen").exists());
}

#[test]
fn no_template_migrates_nothing_and_writes_no_ledger() {
    let tmp = Tmp::new("migrate-none");
    let report = migrate_template(&tmp.path().join("room"), &tmp.ultra(), Mode::Copy, &any_route).expect("ok");
    assert_eq!(report, Default::default());
    assert!(!tmp.ultra().join("migrations.toml").exists());
}

#[test]
fn a_migrated_choice_never_overwrites_a_newer_saved_one() {
    let tmp = Tmp::new("migrate-newer");
    let store = store(&tmp, "security");
    commit(&store, &base("security"), &set("red", LaneKind::Work, "m1")).expect("saved in /ultra first");
    let t = tmp.path().join("room");
    std::fs::create_dir_all(&t).unwrap();
    std::fs::write(t.join("avatars.toml"), "[[avatar]]\nid = \"red\"\nrole = \"red\"\nwork = { provider = \"p1\", model = \"m2\" }\n").unwrap();
    let r = route(false);
    let report = migrate_template(&t, &tmp.ultra(), Mode::Copy, &|lm| r.check(lm)).expect("ok");
    assert!(report.kept.is_empty() && has(&report.dropped, "already saved"), "{report:?}");
    let layer: ModelsLayer = parse_models("security", &store.read_text(Part::Models).unwrap().unwrap()).unwrap().0;
    assert_eq!(layer.lane("red", LaneKind::Work).and_then(|m| m.model.as_deref()), Some("m1"));
}

// ---- two processes ----------------------------------------------------------------------------

const STRESS_ROUNDS: usize = 25;

/// Run by the stress test in a child process; does nothing otherwise.
#[test]
fn stress_child() {
    let Ok(spec) = std::env::var("KOMA_STORE_STRESS") else { return };
    let (dir, who) = spec.rsplit_once('|').expect("dir|who");
    let store = PresetStore::at(std::path::Path::new(dir), "security");
    let base = base("security");
    let (avatar, lane) = if who == "a" { ("chief", LaneKind::Chat) } else { ("red", LaneKind::Work) };
    for i in 0..STRESS_ROUNDS {
        let change = Change::SetModel { avatar: avatar.into(), lane, choice: choice("p1", &format!("{who}-{i}")) };
        loop {
            let p = store.check(&base, &change, &any_route).expect("check");
            match store.commit(&base, &p, &p.base_revision, &any_route) {
                Ok(_) => break,
                Err(StoreError::Conflict | StoreError::Busy) => continue,
                Err(e) => panic!("{who} round {i}: {e}"),
            }
        }
    }
}

#[test]
fn two_processes_saving_at_once_lose_no_update_and_leave_a_valid_file() {
    let tmp = Tmp::new("stress");
    let exe = std::env::current_exe().expect("test binary");
    let spawn = |who: &str| {
        std::process::Command::new(&exe)
            .args(["--exact", "room::ultra::preset_tests::stress_child", "--test-threads=1", "--nocapture"])
            .env("KOMA_STORE_STRESS", format!("{}|{who}", tmp.ultra().display()))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .expect("spawn")
    };
    let (mut a, mut b) = (spawn("a"), spawn("b"));
    assert!(a.wait().expect("a").success(), "child a failed");
    assert!(b.wait().expect("b").success(), "child b failed");

    let store = store(&tmp, "security");
    let layer = parse_models("security", &store.read_text(Part::Models).unwrap().unwrap()).expect("a valid file").0;
    let last = STRESS_ROUNDS - 1;
    assert_eq!(layer.lane("chief", LaneKind::Chat).and_then(|m| m.model.clone()), Some(format!("a-{last}")), "no lost update");
    assert_eq!(layer.lane("red", LaneKind::Work).and_then(|m| m.model.clone()), Some(format!("b-{last}")), "no lost update");
    let names: Vec<String> = std::fs::read_dir(store.dir()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(!names.iter().any(|n| n.contains(".tmp-")), "{names:?}");
}

#[test]
fn user_source_is_what_a_registry_polls() {
    let tmp = Tmp::new("source");
    let src = UserSource::new(store(&tmp, "casual"), route(false));
    assert!(src.changed(), "never loaded");
    let (reg, warnings) = src.load(&base("casual"));
    assert!(warnings.is_empty() && reg.avatar("coder").is_some());
    assert!(!src.changed());
}

// ---- the registry tests that read an overlay, in their ultra-room form --------------------------

#[test]
fn every_embedded_preset_loads_clean_over_an_empty_store() {
    for preset in ["security", "casual"] {
        let tmp = Tmp::new("clean");
        let handle = registry(&tmp, preset, false);
        let reg = handle.current();
        assert!(handle.report().warnings.is_empty(), "{preset}: {:?}", handle.report().warnings);
        assert_eq!(*reg, base(preset).tap_version(reg.version), "{preset}: an empty store adds nothing");
        assert_eq!(reg.preset.id, preset);
        assert!(!tmp.ultra().exists(), "reading creates nothing");
    }
}

trait TapVersion {
    fn tap_version(self, version: u64) -> Self;
}

impl TapVersion for crate::room::registry::Registry {
    fn tap_version(mut self, version: u64) -> Self {
        self.version = version;
        self
    }
}

#[test]
fn a_lane_choice_keeps_the_base_display_and_alias_and_the_version_moves_only_on_change() {
    let tmp = Tmp::new("keep-base");
    let handle = registry(&tmp, "security", false);
    let store = store(&tmp, "security");
    let v0 = handle.current().version;
    commit(&store, handle.base(), &set("red-web", LaneKind::Work, "m2")).expect("save");
    assert!(handle.reload(), "`reload` is the store's reload on an ultra handle (SdkReload)");
    assert!(!handle.reload(), "nothing changed since");
    let reg = handle.current();
    assert_eq!(reg.version, v0 + 1);
    assert_eq!(reg.display_of("red-web"), "Lab Red Web");
    assert_eq!(reg.alias_of("red-web"), "LW");
    assert_eq!(reg.lane_model("red-web", LaneKind::Work).model.as_deref(), Some("m2"));
    // Role-level models of the manifest still apply to a lane the store does not name.
    assert_eq!(reg.lane_model("red-web", LaneKind::Chat), base("security").lane_model("red-web", LaneKind::Chat));
}

#[test]
fn a_running_turns_snapshot_is_not_changed_by_a_reload() {
    let tmp = Tmp::new("snapshot");
    let handle = registry(&tmp, "casual", false);
    let snapshot = handle.current();
    commit(&store(&tmp, "casual"), handle.base(), &set("coder", LaneKind::Work, "m2")).expect("save");
    handle.reload();
    assert_eq!(snapshot.lane_model("coder", LaneKind::Work).model, None, "the turn keeps what it started with");
    assert_eq!(handle.current().lane_model("coder", LaneKind::Work).model.as_deref(), Some("m2"));
}

#[test]
fn a_template_directory_and_an_overlay_cannot_reach_an_ultra_handle() {
    let tmp = Tmp::new("layers");
    let handle = registry(&tmp, "security", false);
    assert!(handle.template_dir().is_none() && handle.overlay_dir().is_none());
    assert!(handle.check_overlay_file("avatars.toml", "[[avatar]]\nid = \"red\"\nrole = \"red\"\n").is_empty());
}
