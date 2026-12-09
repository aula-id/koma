//! `<data>/ultra/budget.toml`: spend limits per goal and live concurrency, for every preset
//! (design §3.11, §4.8, §7.8).
//!
//! Nothing here has a default: an absent file, table or key is "no limit" (spend) or the preset's
//! own default (concurrency). The file is written only through [`PresetStore`], under the same
//! `store.lock` and the same revision check as the two per-preset files, and only after the user's
//! yes on a proposal whose default is No.
//!
//! Reading is lenient (a file that cannot be used leaves the last good limits in force); writing is
//! strict ([`check`] runs on every edit set and again at commit).

use std::collections::BTreeMap;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::preset_store::{sweep_tmp, take_lock, write_atomic, Part, PresetStore, StoreError};
use crate::room::actor::{AdmissionLimits, BudgetLimits};
use crate::room::registry::preset::{PresetMeta, LIVE_LANES_CEILING};
use crate::room::registry::user_layer::{check_revision, check_size, parse_minions, revision_of, StoreFile};
use crate::room::registry::Registry;

/// The chief's text when a hard limit is asked for it (§3.11).
pub const CHIEF_HARD: &str = "The chief can't have a hard limit; it is how you recover. Use soft.";
/// The ceiling's text when more than 16 live lanes are asked for (§7.8).
pub const CEILING_TEXT: &str = "16 is the most lanes that can run at once; /budget cannot raise it. More lanes than this wait their turn.";

/// A soft and a hard limit in USD per goal. `None` is no limit.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Cap {
    pub soft: Option<f64>,
    pub hard: Option<f64>,
}

impl Cap {
    fn is_empty(&self) -> bool {
        self.soft.is_none() && self.hard.is_none()
    }

    fn get(&self, field: Field) -> Option<f64> {
        match field {
            Field::Soft => self.soft,
            Field::Hard => self.hard,
        }
    }

    fn set(&mut self, field: Field, value: Option<f64>) {
        match field {
            Field::Soft => self.soft = value,
            Field::Hard => self.hard = value,
        }
    }
}

/// Live concurrency of one preset (memory and CPU, not spend). `None` is the preset default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Concurrency {
    pub live_lanes: Option<u32>,
    pub parallel_code: Option<u32>,
}

/// A parsed `budget.toml`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BudgetFile {
    /// Every goal in every preset.
    pub all: Cap,
    /// preset id → avatar id → limits of that lane per goal.
    pub lanes: BTreeMap<String, BTreeMap<String, Cap>>,
    pub presets: BTreeMap<String, Concurrency>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawCap {
    soft_usd: Option<f64>,
    hard_usd: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawConc {
    live_lanes: Option<u32>,
    parallel_code: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    schema: u32,
    #[serde(default)]
    all: RawCap,
    #[serde(default)]
    lane: BTreeMap<String, BTreeMap<String, RawCap>>,
    #[serde(default)]
    preset: BTreeMap<String, RawConc>,
}

/// One wrong field of a draft, for the panel: which cell and what to tell the user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldError {
    pub field: String,
    pub text: String,
}

fn bad(field: impl Into<String>, text: impl Into<String>) -> FieldError {
    FieldError { field: field.into(), text: text.into() }
}

/// Parse the file and check its values. A wrong schema, an unknown key, a zero or negative limit,
/// `soft > hard`, a hard limit on the chief or a live-lane count outside 1 to 16 rejects the file.
pub fn parse(text: &str) -> Result<BudgetFile, String> {
    let raw: Raw = toml::from_str(text).map_err(|e| format!("budget.toml: {e}"))?;
    if raw.schema != 1 {
        return Err("budget.toml: unsupported schema".into());
    }
    let cap = |c: &RawCap| Cap { soft: c.soft_usd, hard: c.hard_usd };
    let file = BudgetFile {
        all: cap(&raw.all),
        lanes: raw.lane.iter().map(|(p, lanes)| (p.clone(), lanes.iter().map(|(a, c)| (a.clone(), cap(c))).filter(|(_, c)| !c.is_empty()).collect())).collect(),
        presets: raw.preset.iter().map(|(p, c)| (p.clone(), Concurrency { live_lanes: c.live_lanes, parallel_code: c.parallel_code })).collect(),
    };
    let errors = validate(&file);
    if let Some(first) = errors.first() {
        return Err(format!("budget.toml: {}", first.text));
    }
    Ok(file)
}

/// The canonical text: the same file always gives the same bytes.
pub fn text(file: &BudgetFile) -> String {
    let cap = |c: &Cap| {
        let mut t = toml::Table::new();
        if let Some(v) = c.soft {
            t.insert("soft_usd".into(), v.into());
        }
        if let Some(v) = c.hard {
            t.insert("hard_usd".into(), v.into());
        }
        t
    };
    let mut body = toml::Table::new();
    if !file.all.is_empty() {
        body.insert("all".into(), toml::Value::Table(cap(&file.all)));
    }
    let mut by_preset = toml::Table::new();
    for (preset, lanes) in &file.lanes {
        let mut t = toml::Table::new();
        for (avatar, c) in lanes.iter().filter(|(_, c)| !c.is_empty()) {
            t.insert(avatar.clone(), toml::Value::Table(cap(c)));
        }
        if !t.is_empty() {
            by_preset.insert(preset.clone(), toml::Value::Table(t));
        }
    }
    if !by_preset.is_empty() {
        body.insert("lane".into(), toml::Value::Table(by_preset));
    }
    let mut conc = toml::Table::new();
    for (preset, c) in &file.presets {
        let mut t = toml::Table::new();
        if let Some(v) = c.live_lanes {
            t.insert("live_lanes".into(), i64::from(v).into());
        }
        if let Some(v) = c.parallel_code {
            t.insert("parallel_code".into(), i64::from(v).into());
        }
        if !t.is_empty() {
            conc.insert(preset.clone(), toml::Value::Table(t));
        }
    }
    if !conc.is_empty() {
        body.insert("preset".into(), toml::Value::Table(conc));
    }
    format!(
        "schema = 1\n# managed by koma; edit with /budget in /ultra. Absent key = no limit / preset default.\n\n{}",
        toml::to_string(&body).unwrap_or_default()
    )
}

fn check_cap(name: &str, c: &Cap, out: &mut Vec<FieldError>) {
    for (field, value) in [("soft", c.soft), ("hard", c.hard)] {
        if let Some(v) = value {
            if !v.is_finite() || v <= 0.0 {
                out.push(bad(format!("{name}.{field}"), "A limit is more than $0. To have none, clear it."));
            }
        }
    }
    if let (Some(s), Some(h)) = (c.soft, c.hard) {
        if s > h {
            out.push(bad(format!("{name}.soft"), format!("The soft limit ({}) can't be above the hard limit ({}).", usd(s), usd(h))));
        }
    }
}

/// The rules that need no registry.
pub fn validate(file: &BudgetFile) -> Vec<FieldError> {
    let mut out = Vec::new();
    check_cap("all", &file.all, &mut out);
    for (preset, lanes) in &file.lanes {
        for (avatar, c) in lanes {
            check_cap(&format!("lane.{preset}.{avatar}"), c, &mut out);
            if avatar == "chief" && c.hard.is_some() {
                out.push(bad(format!("lane.{preset}.{avatar}.hard"), CHIEF_HARD));
            }
        }
    }
    for (preset, c) in &file.presets {
        if let Some(live) = c.live_lanes {
            if live > LIVE_LANES_CEILING {
                out.push(bad(format!("preset.{preset}.live_lanes"), CEILING_TEXT));
            } else if live == 0 {
                out.push(bad(format!("preset.{preset}.live_lanes"), "At least 1 lane must be allowed to run."));
            }
        }
        if c.parallel_code == Some(0) {
            out.push(bad(format!("preset.{preset}.parallel_code"), "At least 1 coding lane must be allowed to run."));
        }
        if let (Some(live), Some(p)) = (c.live_lanes, c.parallel_code) {
            if p > live {
                out.push(bad(format!("preset.{preset}.parallel_code"), format!("Coding lanes ({p}) can't be more than live lanes ({live}).")));
            }
        }
    }
    out
}

/// `$40.00`.
pub fn usd(v: f64) -> String {
    format!("${v:.2}")
}

// ---- edits ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Soft,
    Hard,
}

impl Field {
    fn word(self) -> &'static str {
        match self {
            Field::Soft => "soft",
            Field::Hard => "hard",
        }
    }
}

/// One cell of the panel. A `value` of `None` clears the cell (no limit, or the preset default).
/// `Lane`, `Live` and `Parallel` are for the preset of the room that sends them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BudgetEdit {
    All { field: Field, value: Option<f64> },
    Lane { avatar: String, field: Field, value: Option<f64> },
    Live { value: Option<u32> },
    Parallel { value: Option<u32> },
}

/// Apply `edits` for `preset`. Empty tables are dropped so the canonical text stays small.
pub fn apply(file: &BudgetFile, preset: &str, edits: &[BudgetEdit]) -> BudgetFile {
    let mut next = file.clone();
    for edit in edits {
        match edit {
            BudgetEdit::All { field, value } => next.all.set(*field, *value),
            BudgetEdit::Lane { avatar, field, value } => next.lanes.entry(preset.to_string()).or_default().entry(avatar.clone()).or_default().set(*field, *value),
            BudgetEdit::Live { value } => next.presets.entry(preset.to_string()).or_default().live_lanes = *value,
            BudgetEdit::Parallel { value } => next.presets.entry(preset.to_string()).or_default().parallel_code = *value,
        }
    }
    for lanes in next.lanes.values_mut() {
        lanes.retain(|_, c| !c.is_empty());
    }
    next.lanes.retain(|_, lanes| !lanes.is_empty());
    next.presets.retain(|_, c| *c != Concurrency::default());
    next
}

/// `check_budget` (§4.8, §6.2 step 3): every rule, for the edits of `preset`. `registry` is the
/// preset's registry with the stored minions, so a lane the user added can take a limit.
pub fn check(file: &BudgetFile, preset: &str, registry: &Registry, edits: &[BudgetEdit]) -> Vec<FieldError> {
    let mut out = Vec::new();
    for edit in edits {
        match edit {
            BudgetEdit::Lane { avatar, field, value } => {
                if registry.avatar(avatar).is_none() {
                    out.push(bad(format!("lane.{avatar}"), format!("{avatar} isn't a lane of this preset.")));
                } else if avatar == "chief" && *field == Field::Hard && value.is_some() {
                    out.push(bad(format!("lane.{avatar}.hard"), CHIEF_HARD));
                }
            }
            BudgetEdit::Live { value: Some(v) } if *v > LIVE_LANES_CEILING => out.push(bad("live_lanes", CEILING_TEXT)),
            BudgetEdit::Live { value: Some(0) } => out.push(bad("live_lanes", "At least 1 lane must be allowed to run.")),
            BudgetEdit::Parallel { value: Some(_) } if registry.preset.limits.max_parallel_code.is_none() => {
                out.push(bad("parallel_code", format!("{} has no coding lanes to limit.", registry.preset.display)));
            }
            _ => {}
        }
    }
    let next = apply(file, preset, edits);
    let mut rules = validate(&next);
    // Concurrency is checked against what is in force: a preset default stands in for a cleared value.
    if let Some(c) = next.presets.get(preset) {
        if c.live_lanes.is_none() {
            if let Some(p) = c.parallel_code {
                let live = registry.preset.limits.max_live_lanes;
                if p > live {
                    rules.push(bad("parallel_code", format!("Coding lanes ({p}) can't be more than live lanes ({live}).")));
                }
            }
        }
    }
    for rule in rules {
        if !out.iter().any(|o| o.text == rule.text) {
            out.push(rule);
        }
    }
    out
}

/// One human line per changed cell, as the save prompt lists them (§3.11).
pub fn diff(old: &BudgetFile, new: &BudgetFile, preset: &str, registry: &Registry) -> Vec<String> {
    let shown = |v: Option<f64>, none: &str| v.map_or(none.to_string(), usd);
    let mut lines = Vec::new();
    for field in [Field::Hard, Field::Soft] {
        let (a, b) = (old.all.get(field), new.all.get(field));
        if a != b {
            lines.push(match b {
                Some(v) => format!("All of /ultra: {} limit {} per goal (was: {})", field.word(), usd(v), shown(a, "no limit")),
                None => format!("All of /ultra: {} limit cleared (was: {})", field.word(), shown(a, "no limit")),
            });
        }
    }
    let empty = BTreeMap::new();
    let (old_lanes, new_lanes) = (old.lanes.get(preset).unwrap_or(&empty), new.lanes.get(preset).unwrap_or(&empty));
    let mut ids: Vec<&String> = old_lanes.keys().chain(new_lanes.keys()).collect();
    ids.sort();
    ids.dedup();
    for id in ids {
        let (a, b) = (old_lanes.get(id).copied().unwrap_or_default(), new_lanes.get(id).copied().unwrap_or_default());
        for field in [Field::Hard, Field::Soft] {
            if a.get(field) != b.get(field) {
                let who = format!("{} ({})", registry.display_of(id), registry.preset.display);
                lines.push(match b.get(field) {
                    Some(v) => format!("{who}: {} limit {} per goal (was: {})", field.word(), usd(v), shown(a.get(field), "none")),
                    None => format!("{who}: {} limit cleared (was: {})", field.word(), shown(a.get(field), "none")),
                });
            }
        }
    }
    let (a, b) = (old.presets.get(preset).copied().unwrap_or_default(), new.presets.get(preset).copied().unwrap_or_default());
    let meta = &registry.preset;
    let name = &meta.display;
    let was = |v: Option<u32>, default: Option<u32>| v.map_or_else(|| format!("default {}", default.map_or("none".to_string(), |d| d.to_string())), |v| v.to_string());
    if a.live_lanes != b.live_lanes {
        let now = b.live_lanes.map_or_else(|| format!("default {}", meta.limits.max_live_lanes), |v| v.to_string());
        lines.push(format!("{name} live lanes: {now} (was: {})", was(a.live_lanes, Some(meta.limits.max_live_lanes))));
    }
    if a.parallel_code != b.parallel_code {
        let now = b.parallel_code.map_or_else(|| format!("default {}", meta.limits.max_parallel_code.map_or("none".to_string(), |d| d.to_string())), |v| v.to_string());
        lines.push(format!("{name} coding lanes: {now} (was: {})", was(a.parallel_code, meta.limits.max_parallel_code)));
    }
    lines
}

// ---- what the room runs on ----

impl BudgetFile {
    /// The spend limits of one goal in `preset`: the all-of limits raised by this goal's
    /// `/budget +usd`, and the preset's lane limits. The chief never has a hard limit.
    pub fn limits_for(&self, preset: &str, goal_extra: f64) -> BudgetLimits {
        let mut out = BudgetLimits {
            all_soft: self.all.soft.map(|v| v + goal_extra),
            all_hard: self.all.hard.map(|v| v + goal_extra),
            ..Default::default()
        };
        for (avatar, c) in self.lanes.get(preset).into_iter().flatten() {
            if let Some(v) = c.soft {
                out.lane_soft.insert(avatar.clone(), v);
            }
            if let Some(v) = c.hard.filter(|_| avatar != "chief") {
                out.lane_hard.insert(avatar.clone(), v);
            }
        }
        out
    }

    /// The live-lane limits of `meta`: its manifest defaults, then what `/budget` set.
    pub fn admission_for(&self, meta: &PresetMeta) -> AdmissionLimits {
        let mut limits = AdmissionLimits::from_preset(meta);
        if let Some(c) = self.presets.get(&meta.id) {
            if let Some(live) = c.live_lanes {
                limits.live_lanes = live as usize;
            }
            if let Some(p) = c.parallel_code {
                limits.parallel_code = Some(p as usize);
            }
        }
        limits.clamped()
    }
}

/// `/budget +usd` is for one goal and lives in the room's own database.
pub mod goal {
    use super::*;

    const DDL: &str = "CREATE TABLE IF NOT EXISTS ultra_goal_budget(goal TEXT PRIMARY KEY, extra_usd REAL)";

    /// What this goal has been raised by (0 when never).
    pub fn extra(conn: &Connection, goal: &str) -> f64 {
        if conn.execute_batch(DDL).is_err() {
            return 0.0;
        }
        conn.query_row("SELECT extra_usd FROM ultra_goal_budget WHERE goal = ?1", [goal], |r| r.get::<_, f64>(0)).optional().ok().flatten().unwrap_or(0.0)
    }

    /// Raise this goal's limits by `delta` and return the new total raise.
    pub fn raise(conn: &Connection, goal: &str, delta: f64) -> Result<f64, String> {
        conn.execute_batch(DDL).map_err(|e| format!("room storage error: {e}"))?;
        let next = extra(conn, goal) + delta;
        conn.execute("INSERT OR REPLACE INTO ultra_goal_budget(goal, extra_usd) VALUES (?1, ?2)", params![goal, next])
            .map_err(|e| format!("room storage error: {e}"))?;
        Ok(next)
    }
}

// ---- the store ----

/// A dry-run result: what would change, and the revision of `budget.toml` it is based on.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetProposal {
    pub edits: Vec<BudgetEdit>,
    pub base_revision: String,
    pub diff: Vec<String>,
    pub warnings: Vec<String>,
}

/// What a read found: the file, its revision and the warnings of a lenient read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BudgetRead {
    pub file: BudgetFile,
    pub revision: String,
    pub warnings: Vec<String>,
}

impl PresetStore {
    /// `budget.toml` as it is now. An absent file is the empty one. A file that cannot be used is
    /// an `Err`, and a reader keeps its last good limits.
    pub fn read_budget(&self) -> Result<BudgetRead, StoreError> {
        let bytes = self.read_bytes(Part::Budget).map_err(StoreError::Io)?;
        let revision = revision_of(bytes.as_deref().unwrap_or(&[]));
        let Some(bytes) = bytes else { return Ok(BudgetRead { file: BudgetFile::default(), revision, warnings: Vec::new() }) };
        let text = String::from_utf8(bytes).map_err(|_| StoreError::Io("budget.toml is not UTF-8".into()))?;
        let file = parse(&text).map_err(StoreError::Io)?;
        Ok(BudgetRead { file, revision, warnings: Vec::new() })
    }

    fn budget_registry(&self, base: &Registry) -> Registry {
        let layer = match self.read_text(Part::Minions) {
            Ok(Some(text)) => parse_minions(self.preset(), &text).unwrap_or_default(),
            _ => Default::default(),
        };
        crate::room::registry::user_layer::apply_user_layer(base, &layer).0
    }

    /// What is wrong with `edits`, cell by cell, for the panel. Writes nothing.
    pub fn draft_budget(&self, base: &Registry, edits: &[BudgetEdit]) -> Vec<FieldError> {
        let file = self.read_budget().map(|r| r.file).unwrap_or_default();
        check(&file, self.preset(), &self.budget_registry(base), edits)
    }

    /// A pure dry run of `edits` for this preset. Writes nothing.
    pub fn check_budget(&self, base: &Registry, edits: &[BudgetEdit]) -> Result<BudgetProposal, StoreError> {
        let mut warnings = Vec::new();
        let current = match self.read_budget() {
            Ok(r) => r,
            Err(StoreError::Io(why)) if self.path(Part::Budget).exists() => {
                warnings.push(format!("{why}. It is replaced; the old bytes are kept as budget.toml.bak."));
                BudgetRead { revision: self.revision(Part::Budget)?, ..Default::default() }
            }
            Err(e) => return Err(e),
        };
        let registry = self.budget_registry(base);
        let errors = check(&current.file, self.preset(), &registry, edits);
        if !errors.is_empty() {
            return Err(StoreError::Refused(errors.into_iter().map(|e| e.text).collect()));
        }
        let next = apply(&current.file, self.preset(), edits);
        Ok(BudgetProposal {
            edits: edits.to_vec(),
            base_revision: current.revision,
            diff: diff(&current.file, &next, self.preset(), &registry),
            warnings,
        })
    }

    /// Commit a checked proposal. `base_revision` is the revision the user decided on; it must
    /// still be the file's. Returns the new revision.
    pub fn commit_budget(&self, base: &Registry, proposal: &BudgetProposal, base_revision: &str) -> Result<String, StoreError> {
        let _lock = take_lock(&self.lock_path(), self.lock_wait())?;
        let current_bytes = self.read_bytes(Part::Budget).map_err(StoreError::Io)?;
        check_revision(base_revision, &revision_of(current_bytes.as_deref().unwrap_or(&[]))).map_err(|_| StoreError::Conflict)?;
        // A file that cannot be read is replaced, its bytes kept in `.bak` (the same leniency as `models.toml`).
        let file = current_bytes.as_deref().and_then(|b| std::str::from_utf8(b).ok()).and_then(|t| parse(t).ok()).unwrap_or_default();
        let registry = self.budget_registry(base);
        let errors = check(&file, self.preset(), &registry, &proposal.edits);
        if !errors.is_empty() {
            return Err(StoreError::Refused(errors.into_iter().map(|e| e.text).collect()));
        }
        let planned = text(&apply(&file, self.preset(), &proposal.edits));
        check_size(StoreFile::Budget, planned.len()).map_err(|e| StoreError::Refused(vec![e]))?;
        let path = self.path(Part::Budget);
        let dir = self.ultra_root().to_path_buf();
        std::fs::create_dir_all(&dir).map_err(|e| StoreError::Io(format!("creating {}: {e}", dir.display())))?;
        sweep_tmp(&dir);
        if let Some(old) = &current_bytes {
            let _ = std::fs::write(dir.join("budget.toml.bak"), old);
        }
        write_atomic(&path, planned.as_bytes()).map_err(StoreError::Io)?;
        Ok(revision_of(planned.as_bytes()))
    }
}
