//! How a coding chat reaches an ultra room (design §7.9, §12.1): the dev gate, the preset ids, the
//! remembered preset in `<parent>/ultra.toml`, and the picker's rows.
//!
//! Until the release flip the whole entry is hidden behind `KOMA_ULTRA_DEV=1` in the coding
//! daemon's environment, read once at start. The room daemon trusts its spawner and needs no gate.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use super::preset_store::{now_rfc3339, take_lock, write_atomic, PresetStore, StoreError, LOCK_WAIT};
use crate::room::registry::{load, source};

/// The three presets, in picker order (`order` in each manifest).
pub const PRESET_IDS: [&str; 3] = ["casual", "ultracode", "security"];
/// The preset the picker opens on and the SDK falls back to.
pub const DEFAULT_PRESET: &str = "casual";

pub fn is_preset(id: &str) -> bool {
    PRESET_IDS.contains(&id)
}

/// The gate's decision from the variable's value.
pub fn gate_from(value: Option<&str>) -> bool {
    value.map(str::trim) == Some("1")
}

/// `KOMA_ULTRA_DEV=1` in this process's environment, read once. The release flip PR deletes this.
pub fn dev_gate() -> bool {
    static GATE: OnceLock<bool> = OnceLock::new();
    *GATE.get_or_init(|| gate_from(std::env::var("KOMA_ULTRA_DEV").ok().as_deref()))
}

// ---- the remembered preset ------------------------------------------------------------------

/// `<parent session dir>/ultra.toml`.
pub fn mark_path(parent_dir: &Path) -> PathBuf {
    parent_dir.join("ultra.toml")
}

fn lock_path(parent_dir: &Path) -> PathBuf {
    parent_dir.join("ultra.lock")
}

/// What `ultra.toml` says: the room this chat remembers, and during a wipe the marker that makes
/// the next `/ultra` finish it first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UltraMark {
    pub preset: String,
    pub room: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub since: String,
    /// Present only while a wipe is in progress: the room being wiped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wiping: Option<String>,
    /// The preset a wipe is switching to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// Read the mark. A missing or unreadable file is `None`.
pub fn read_mark(parent_dir: &Path) -> Option<UltraMark> {
    let text = std::fs::read_to_string(mark_path(parent_dir)).ok()?;
    let mark: UltraMark = toml::from_str(&text).ok()?;
    (is_preset(&mark.preset)).then_some(mark)
}

fn store_mark(parent_dir: &Path, mark: &UltraMark) -> Result<(), String> {
    let text = format!("# managed by koma; the preset this chat's /ultra room uses\n{}", toml::to_string(mark).map_err(|e| e.to_string())?);
    write_atomic(&mark_path(parent_dir), text.as_bytes())
}

fn locked<T>(parent_dir: &Path, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let _lock = take_lock(&lock_path(parent_dir), LOCK_WAIT).map_err(|e| match e {
        StoreError::Busy => "Another window is opening this room. Try again in a moment.".to_string(),
        other => other.to_string(),
    })?;
    f()
}

/// Remember `preset` and its room. The only writer on the open path is the room daemon, after a
/// successful open. A pending wipe marker is kept: it is cleared only by [`clear_wiping`].
pub fn write_mark(parent_dir: &Path, preset: &str, room: &str) -> Result<(), String> {
    if !is_preset(preset) {
        return Err(format!("unknown preset '{preset}'"));
    }
    locked(parent_dir, || {
        let old = read_mark(parent_dir);
        let (wiping, next) = old.as_ref().map(|m| (m.wiping.clone(), m.next.clone())).unwrap_or_default();
        let since = match &old {
            Some(m) if m.preset == preset && m.room == room && !m.since.is_empty() => m.since.clone(),
            _ => now_rfc3339(),
        };
        store_mark(parent_dir, &UltraMark { preset: preset.into(), room: room.into(), since, wiping, next })
    })
}

/// Step 1 of a wipe: note that `room` is being wiped and what comes next.
pub fn set_wiping(parent_dir: &Path, preset: &str, room: &str, next: Option<&str>) -> Result<(), String> {
    locked(parent_dir, || {
        let since = read_mark(parent_dir).map(|m| m.since).filter(|s| !s.is_empty()).unwrap_or_else(now_rfc3339);
        store_mark(
            parent_dir,
            &UltraMark { preset: preset.into(), room: room.into(), since, wiping: Some(room.into()), next: next.map(str::to_string) },
        )
    })
}

/// Step 5 of a wipe, last: point the mark at the new preset (or delete it on a retire without a
/// switch) and drop `wiping`/`next`.
pub fn clear_wiping(parent_dir: &Path, new: Option<(&str, &str)>) -> Result<(), String> {
    locked(parent_dir, || match new {
        Some((preset, room)) => store_mark(
            parent_dir,
            &UltraMark { preset: preset.into(), room: room.into(), since: now_rfc3339(), wiping: None, next: None },
        ),
        None => match std::fs::remove_file(mark_path(parent_dir)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("removing {}: {e}", mark_path(parent_dir).display())),
        },
    })
}

// ---- ultra_meta on the room -----------------------------------------------------------------

/// Record which preset a room is and which chat opened it (`ultra_meta`: preset, parent, schema).
pub fn write_room_meta(db: &Path, preset: &str, parent: &str) -> Result<(), String> {
    let conn = rusqlite::Connection::open(db).map_err(|e| e.to_string())?;
    conn.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;
    super::store::migrate(&conn)?;
    super::store::meta_set(&conn, META_PRESET, preset)?;
    super::store::meta_set(&conn, META_PARENT, parent)?;
    super::store::meta_set(&conn, META_SCHEMA, "1")
}

pub const META_PRESET: &str = "preset";
pub const META_PARENT: &str = "parent";
pub const META_SCHEMA: &str = "schema";

/// The preset and parent a room's database records, when it records them.
pub fn read_room_meta(db: &Path) -> Option<(String, String)> {
    let conn = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    Some((super::store::meta_get(&conn, META_PRESET)?, super::store::meta_get(&conn, META_PARENT)?))
}

// ---- the picker's rows ----------------------------------------------------------------------

/// One row of the picker (`GlobalSnapshot.ultra_presets`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetCard {
    pub id: String,
    pub display: String,
    pub summary: String,
    pub lineup_short: String,
    /// Lanes the user added to this preset (`minions.toml`).
    pub user_added: usize,
    pub requires_git: bool,
    pub default: bool,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
}

/// What the cards depend on beyond the manifests.
#[derive(Debug, Clone, Default)]
pub struct CardCtx {
    /// The chat's workspace is inside a git repository.
    pub in_git_repo: bool,
    /// The chat's Main route is ClaudeAI (Plan).
    pub main_is_plan: bool,
    /// Some non-Plan model is configured.
    pub has_non_plan_model: bool,
}

/// `chief · clerk · 3 coders` from the manifest lineup, grouped by role.
fn lineup_short(registry: &crate::room::registry::Registry) -> String {
    let mut groups: Vec<(String, usize)> = Vec::new();
    for id in &registry.preset.lineup {
        let role = registry.avatar(id).map(|a| a.role.clone()).unwrap_or_else(|| id.clone());
        match groups.iter_mut().find(|(r, _)| *r == role) {
            Some((_, n)) => *n += 1,
            None => groups.push((role, 1)),
        }
    }
    let parts: Vec<String> = groups
        .iter()
        .take(6)
        .map(|(role, n)| if *n > 1 { format!("{n}× {role}") } else { role.clone() })
        .collect();
    let more = if groups.len() > 6 { " …" } else { "" };
    format!("{}{more}", parts.join(" · "))
}

/// The three cards, from the compiled preset ids joined with the embedded manifests and the store.
/// A preset whose manifest is not embedded or has `ready = false` is unavailable (dev gate only).
pub fn preset_cards(ultra_dir: &Path, ctx: &CardCtx) -> Vec<PresetCard> {
    let mut cards: Vec<PresetCard> = Vec::new();
    for id in PRESET_IDS {
        let tree = source::embedded_tree(id);
        let base = if tree.is_empty() { None } else { load::build_base(id, &tree).ok() };
        let Some(reg) = base else {
            cards.push(PresetCard {
                id: id.into(),
                display: id.into(),
                summary: String::new(),
                lineup_short: String::new(),
                user_added: 0,
                requires_git: false,
                default: id == DEFAULT_PRESET,
                available: false,
                blocked_reason: None,
            });
            continue;
        };
        let meta = &reg.preset;
        let user_added = PresetStore::at(ultra_dir, id)
            .read()
            .ok()
            .and_then(|s| s.minions)
            .and_then(|text| crate::room::registry::user_layer::parse_minions(id, &text).ok())
            .map_or(0, |layer| layer.minions.len());
        let mut available = meta.ready;
        let mut blocked_reason = None;
        if meta.host.requires_git_repo && !ctx.in_git_repo {
            available = false;
            blocked_reason = Some(format!("{} can only open inside a git repository.", meta.display));
        } else if ctx.main_is_plan && !ctx.has_non_plan_model {
            available = false;
            blocked_reason = Some(super::no_default_refusal());
        }
        cards.push(PresetCard {
            id: meta.id.clone(),
            display: meta.display.clone(),
            summary: meta.summary.clone(),
            lineup_short: lineup_short(&reg),
            user_added,
            requires_git: meta.host.requires_git_repo,
            default: meta.id == DEFAULT_PRESET,
            available,
            blocked_reason,
        });
    }
    cards
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("koma-entry-{tag}-{}-{}", std::process::id(), now_rfc3339().replace([':', '-'], "")));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_gate_is_exactly_one() {
        assert!(gate_from(Some("1")));
        assert!(gate_from(Some(" 1 ")));
        for no in [None, Some(""), Some("0"), Some("true"), Some("yes")] {
            assert!(!gate_from(no), "{no:?}");
        }
    }

    #[test]
    fn a_mark_round_trips_and_a_wipe_marker_survives_a_reopen_until_cleared() {
        let dir = tmp("mark");
        assert_eq!(read_mark(&dir), None);
        write_mark(&dir, "casual", "r1").unwrap();
        let m = read_mark(&dir).unwrap();
        assert_eq!((m.preset.as_str(), m.room.as_str(), m.wiping.clone()), ("casual", "r1", None));
        set_wiping(&dir, "casual", "r1", Some("ultracode")).unwrap();
        // the open path (write_mark) does not clear a pending wipe
        write_mark(&dir, "casual", "r1").unwrap();
        let m = read_mark(&dir).unwrap();
        assert_eq!((m.wiping.as_deref(), m.next.as_deref()), (Some("r1"), Some("ultracode")));
        clear_wiping(&dir, Some(("ultracode", "r2"))).unwrap();
        let m = read_mark(&dir).unwrap();
        assert_eq!((m.preset.as_str(), m.room.as_str(), m.wiping, m.next), ("ultracode", "r2", None, None));
        clear_wiping(&dir, None).unwrap();
        assert_eq!(read_mark(&dir), None);
        clear_wiping(&dir, None).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mark_with_an_unknown_preset_is_not_a_mark() {
        let dir = tmp("badmark");
        std::fs::write(mark_path(&dir), "preset = \"nope\"\nroom = \"r\"\n").unwrap();
        assert_eq!(read_mark(&dir), None);
        assert!(write_mark(&dir, "nope", "r").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_cards_list_all_three_presets_and_gate_ultracode_on_ready_and_git() {
        let dir = tmp("cards");
        let cards = preset_cards(&dir, &CardCtx { in_git_repo: true, ..Default::default() });
        let ids: Vec<&str> = cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["casual", "ultracode", "security"]);
        assert_eq!(cards.iter().filter(|c| c.default).map(|c| c.id.as_str()).collect::<Vec<_>>(), ["casual"]);
        let get = |id: &str| cards.iter().find(|c| c.id == id).unwrap();
        assert!(get("casual").available && get("security").available);
        // ultracode is ready (M12) and a git repository is there
        assert!(get("ultracode").available);
        assert!(get("casual").lineup_short.starts_with("chief"));
        assert!(!get("casual").summary.is_empty());
        let outside = preset_cards(&dir, &CardCtx::default());
        // M16: ultracode opens outside a repo too (a folder of repos, or an empty one the chief can init).
        let uc = outside.iter().find(|c| c.id == "ultracode").unwrap();
        assert!(uc.available && uc.blocked_reason.is_none() && !uc.requires_git);
        let plan = preset_cards(&dir, &CardCtx { in_git_repo: true, main_is_plan: true, has_non_plan_model: false });
        assert!(plan.iter().all(|c| !c.available));
        assert!(plan[0].blocked_reason.as_deref().unwrap().contains("ClaudeAI (Plan)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_user_added_count_comes_from_the_store() {
        let dir = tmp("added");
        let store = PresetStore::at(&dir, "ultracode");
        std::fs::create_dir_all(store.dir()).unwrap();
        std::fs::write(
            store.path(super::super::preset_store::Part::Minions),
            "schema = 1\npreset = \"ultracode\"\n\n[[minion]]\nid = \"coder-dana\"\nkind = \"coder\"\n",
        )
        .unwrap();
        let cards = preset_cards(&dir, &CardCtx { in_git_repo: true, ..Default::default() });
        assert_eq!(cards.iter().find(|c| c.id == "ultracode").unwrap().user_added, 1);
        assert_eq!(cards.iter().find(|c| c.id == "casual").unwrap().user_added, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_room_records_its_preset_and_parent() {
        let dir = tmp("meta");
        let db = dir.join("room.sqlite");
        write_room_meta(&db, "security", "parent-1").unwrap();
        assert_eq!(read_room_meta(&db), Some(("security".to_string(), "parent-1".to_string())));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
