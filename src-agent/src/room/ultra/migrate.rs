//! The one-time move of the old `<data>/room/` template into the security preset (design §14.1).
//!
//! The template is read through the old overlay reader (`registry::load::parse`), and every entry
//! is classified:
//!
//! - a lane model on one of the security lineup avatars goes to `models.toml`;
//! - an added `red-*` or `blue-*` avatar on role red or blue goes to `minions.toml` with no brief
//!   (a valid alias is kept); its lane models go to `models.toml`;
//! - everything else is dropped and listed: display or alias edits on locked members, avatars of
//!   other roles, prompt, tools and role files, role-level models, and lane models whose route is
//!   ClaudeAI (Plan) or not configured.
//!
//! Kept entries go through [`PresetStore::check`] and [`PresetStore::commit`], one by one. The
//! result is recorded in `<data>/ultra/migrations.toml`, which makes a rerun a no-op.
//!
//! **Activation.** Before the release flip the shipping `/security` room still owns
//! `<data>/room`, so a dev-gated `/ultra` migrates in [`Mode::Copy`]: the template is read and
//! left where it is. [`Mode::Rename`] (the release) also moves it to
//! `<data>/ultra/room.migrated-<ts>/` and `<data>/room-screen` into the security preset.

use std::path::Path;

use super::preset_store::{compact_timestamp, now_rfc3339, take_lock, write_atomic, Change, PresetStore, StoreError, LOCK_WAIT};
use crate::room::registry::user_layer::{UserLayer, UserMinion};
use crate::room::registry::{load, source, LaneKind, LaneModel, Registry};

/// How the old directory is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Read only. The shipping `/security` room keeps its template.
    Copy,
    /// Read, then move the old directory (never delete it).
    Rename,
}

/// What a migration kept and dropped, as lines for the first room to show once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub kept: Vec<String>,
    pub dropped: Vec<String>,
    /// True when an earlier run had already migrated; the lists are the recorded ones.
    pub already: bool,
}

const PRESET: &str = "security";
const LEDGER: &str = "migrations.toml";

/// Migrate `template` (`<data>/room`) into the security store under `ultra` (`<data>/ultra`).
/// `route_ok` answers rule L4 for a lane model (Plan or not configured: an `Err` with the reason).
pub fn migrate_template(
    template: &Path,
    ultra: &Path,
    mode: Mode,
    route_ok: &dyn Fn(&LaneModel) -> Result<(), String>,
) -> Result<Report, String> {
    if let Some(done) = recorded(ultra)? {
        return Ok(done);
    }
    if !template.is_dir() {
        return Ok(Report::default());
    }
    let mut warnings = Vec::new();
    let tree = source::read_overlay(template, &mut warnings);
    let parsed = load::parse(&tree, &mut warnings);
    let base = load::build_base(PRESET, &source::embedded_tree(PRESET))?;
    let store = PresetStore::at(ultra, PRESET);

    let mut report = Report::default();
    report.dropped.extend(warnings.into_iter().map(|w| format!("unreadable: {w}")));
    report.dropped.extend(parsed.non_avatar_entries().into_iter().map(|e| format!("{e} (not kept)")));

    let mut minions = UserLayer::default();
    let mut lane_models: Vec<(String, LaneKind, LaneModel)> = Vec::new();
    for a in parsed.avatars() {
        let lineup = base.avatars.get(&a.id).is_some_and(|b| b.origin == crate::room::registry::Origin::Preset);
        if lineup {
            if base.avatars.get(&a.id).is_some_and(|b| b.role != a.role) {
                report.dropped.push(format!("{}: a locked member cannot change its role", a.id));
                continue;
            }
            if a.display.is_some() || a.alias.is_some() {
                report.dropped.push(format!("{}: display and alias of a locked member", a.id));
            }
        } else {
            let ext = base.preset.extend.iter().find(|e| a.id.starts_with(&e.prefix) && e.role == a.role);
            let Some(ext) = ext else {
                report.dropped.push(format!("{}: an avatar of role {} (only red-* and blue-* lanes carry over)", a.id, a.role));
                continue;
            };
            minions.minions.push(UserMinion {
                id: a.id.clone(),
                kind: ext.kind.clone(),
                display: a.display.clone(),
                alias: a.alias.clone(),
                created: String::new(),
                ..Default::default()
            });
        }
        for (kind, model) in [(LaneKind::Chat, &a.chat), (LaneKind::Work, &a.work)] {
            if model.model.is_some() || model.provider.is_some() || model.effort.is_some() {
                lane_models.push((a.id.clone(), kind, model.clone()));
            }
        }
    }

    // Minions first, so the models of an added lane find their avatar. A minion the rules refuse
    // is dropped with the rule's own words; the loop ends because each pass removes at least one.
    let stored = store.read_text(super::preset_store::Part::Minions).ok().flatten().and_then(|t| crate::room::registry::user_layer::parse_minions(PRESET, &t).ok());
    let mut refused_ids: Vec<String> = Vec::new();
    for m in minions.minions {
        if stored.as_ref().is_some_and(|s| s.minions.iter().any(|x| x.id == m.id)) {
            report.dropped.push(format!("{}: already in the saved team; the saved one stays", m.id));
            refused_ids.push(m.id.clone());
            continue;
        }
        let id = m.id.clone();
        match save(&store, &base, Change::UpsertMinion(m), route_ok) {
            Ok(()) => report.kept.push(format!("minion {id}")),
            Err(why) => {
                report.dropped.push(format!("{id}: {why}"));
                refused_ids.push(id);
            }
        }
    }
    for (id, kind, model) in lane_models {
        let name = if kind == LaneKind::Chat { "chat" } else { "work" };
        if refused_ids.contains(&id) {
            report.dropped.push(format!("{id} {name} model: its lane was not kept"));
            continue;
        }
        if let Err(why) = route_ok(&model) {
            report.dropped.push(format!("{id} {name} model: {why}"));
            continue;
        }
        let saved = store.read_text(super::preset_store::Part::Models).ok().flatten().and_then(|t| super::layer::parse_models(PRESET, &t).ok());
        if saved.is_some_and(|(l, _)| l.lane(&id, kind).is_some()) {
            report.dropped.push(format!("{id} {name} model: already saved; the saved one stays"));
            continue;
        }
        match save(&store, &base, Change::SetModel { avatar: id.clone(), lane: kind, choice: model }, route_ok) {
            Ok(()) => report.kept.push(format!("model {id} {name}")),
            Err(why) => report.dropped.push(format!("{id} {name} model: {why}")),
        }
    }

    finish(template, ultra, mode, &report)?;
    Ok(report)
}

/// `check`, then `commit` on the revision the check read.
fn save(store: &PresetStore, base: &Registry, change: Change, route_ok: &dyn Fn(&LaneModel) -> Result<(), String>) -> Result<(), String> {
    let proposal = store.check(base, &change, route_ok).map_err(|e| e.to_string())?;
    store.commit(base, &proposal, &proposal.base_revision, route_ok).map(|_| ()).map_err(|e: StoreError| e.to_string())
}

fn recorded(ultra: &Path) -> Result<Option<Report>, String> {
    let Ok(text) = std::fs::read_to_string(ultra.join(LEDGER)) else { return Ok(None) };
    let doc: toml::Table = toml::from_str(&text).map_err(|e| format!("{LEDGER}: {e}"))?;
    let Some(t) = doc.get("template").and_then(toml::Value::as_table) else { return Ok(None) };
    let list = |k: &str| -> Vec<String> {
        t.get(k).and_then(toml::Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()
    };
    Ok(Some(Report { kept: list("kept"), dropped: list("dropped"), already: true }))
}

/// Rename or copy what the mode says, then write the ledger entry under the store lock.
fn finish(template: &Path, ultra: &Path, mode: Mode, report: &Report) -> Result<(), String> {
    let _lock = take_lock(&ultra.join("store.lock"), LOCK_WAIT).map_err(|e| e.to_string())?;
    let data = ultra.parent();
    let screen_from = data.map(|d| d.join("room-screen"));
    let screen_to = ultra.join("presets").join(PRESET).join("screen");
    if let Some(from) = screen_from.filter(|f| f.is_file() && !screen_to.exists()) {
        if let Some(dir) = screen_to.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match mode {
            Mode::Copy => {
                let _ = std::fs::copy(&from, &screen_to);
            }
            Mode::Rename => {
                if std::fs::rename(&from, &screen_to).is_err() && std::fs::copy(&from, &screen_to).is_ok() {
                    let _ = std::fs::remove_file(&from);
                }
            }
        }
    }
    if mode == Mode::Rename {
        let target = ultra.join(format!("room.migrated-{}", compact_timestamp()));
        std::fs::create_dir_all(ultra).map_err(|e| e.to_string())?;
        std::fs::rename(template, &target).map_err(|e| format!("moving {}: {e}", template.display()))?;
    }
    let path = ultra.join(LEDGER);
    let mut doc: toml::Table = std::fs::read_to_string(&path).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default();
    let mut entry = toml::Table::new();
    entry.insert("at".into(), now_rfc3339().into());
    entry.insert("mode".into(), (if mode == Mode::Copy { "copy" } else { "rename" }).to_string().into());
    for (key, list) in [("kept", &report.kept), ("dropped", &report.dropped)] {
        entry.insert(key.into(), toml::Value::Array(list.iter().map(|s| s.clone().into()).collect()));
    }
    doc.insert("template".into(), toml::Value::Table(entry));
    let text = format!("# managed by koma\n{}", toml::to_string(&doc).map_err(|e| e.to_string())?);
    write_atomic(&path, text.as_bytes())
}
