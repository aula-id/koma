//! The global user layer (`minions.toml`, `models.toml`) checked against a preset.
//!
//! One module, two strictness levels over the same rules (design §5, L1-L14):
//! [`apply_user_layer`] runs at load time and skips a bad entry with a warning, so a
//! hand-edited file never bricks the room; [`check_user_draft`] runs before a write and
//! reports every violation. Not wired into loading yet: the store that reads and writes the
//! files comes later.
//!
//! L7 (a lane-count cap) and a brief size rule are intentionally absent: a user may add any
//! number of lanes and write a brief of any length.
//!
//! A preset member can change only its models (L1), so this layer can add avatars but never
//! alter or remove one. An added lane inherits the role of its `[[extend]]` kind, and its
//! `tools` and `shelf` can only narrow that role.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use super::load::valid_ident;
use super::model::{Avatar, LaneKind, LaneModel, Origin, Registry, SINGLE_ROLES};

/// The longest minion id, prefix included.
pub const MAX_ID_LEN: usize = 48;
/// The longest display name, in characters.
pub const MAX_DISPLAY_CHARS: usize = 32;
/// The longest focus line, in characters.
pub const MAX_FOCUS_CHARS: usize = 120;
/// Size limit of `models.toml` and `budget.toml` (L11). `minions.toml` has none.
pub const MAX_SMALL_FILE_BYTES: usize = 64 * 1024;
/// The coordination tool a lane always keeps: the work protocol needs it.
pub const ALWAYS_TOOL: &str = "group_task_complete";

/// One rule broken by one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// The minion id, or `?` when the entry has none.
    pub id: String,
    /// The rule of the design table, such as `L5`.
    pub rule: &'static str,
    /// The text to show the user.
    pub message: String,
}

fn bad(id: &str, rule: &'static str, message: String) -> Violation {
    Violation { id: id.to_string(), rule, message }
}

/// One `[[minion]]` as the user wrote it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserMinion {
    pub id: String,
    pub kind: String,
    pub display: Option<String>,
    pub alias: Option<String>,
    pub brief: Option<String>,
    /// One line saying what the lane is for; absent in stores written before it existed.
    #[serde(default)]
    pub focus: Option<String>,
    pub tools: Option<Vec<String>>,
    pub shelf: Option<Vec<String>>,
    /// RFC 3339 text; only its order matters.
    #[serde(default)]
    pub created: String,
}

/// A parsed `minions.toml`: the entries that read as minions, and the ones that did not.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserLayer {
    pub minions: Vec<UserMinion>,
    /// Entries that could not even be read (unknown or forbidden keys, wrong types).
    pub unreadable: Vec<Violation>,
}

/// Keys a minion may never carry: the role, the prompt and the allowlists come from the preset.
const FORBIDDEN_KEYS: &[&str] = &["role", "prompt", "shelf_allow", "skills_allow"];

/// Parse `minions.toml`. A wrong `schema` or `preset` rejects the whole file; a single bad
/// entry is recorded in [`UserLayer::unreadable`] so the rest still load.
pub fn parse_minions(preset_id: &str, text: &str) -> Result<UserLayer, String> {
    let doc: toml::Table = toml::from_str(text).map_err(|e| format!("minions.toml: {e}"))?;
    if doc.get("schema").and_then(toml::Value::as_integer) != Some(1) {
        return Err("minions.toml: unsupported schema".into());
    }
    if let Some(p) = doc.get("preset").and_then(toml::Value::as_str) {
        if p != preset_id {
            return Err(format!("minions.toml: written for preset '{p}', not '{preset_id}'"));
        }
    }
    if let Some(k) = doc.keys().find(|k| !["schema", "preset", "minion"].contains(&k.as_str())) {
        return Err(format!("minions.toml: unknown key '{k}'"));
    }
    let mut layer = UserLayer::default();
    let entries = match doc.get("minion") {
        None => &[][..],
        Some(toml::Value::Array(a)) => a.as_slice(),
        Some(_) => return Err("minions.toml: 'minion' must be an array of tables".into()),
    };
    for entry in entries {
        let id = entry.get("id").and_then(toml::Value::as_str).unwrap_or("?").to_string();
        if let Some(key) = FORBIDDEN_KEYS.iter().find(|k| entry.get(**k).is_some()) {
            layer.unreadable.push(bad(&id, "L1", format!("'{key}' can't be set on a minion; it comes from the preset.")));
            continue;
        }
        match entry.clone().try_into::<UserMinion>() {
            Ok(m) => layer.minions.push(m),
            Err(e) => layer.unreadable.push(bad(&id, "L5", e.message().to_string())),
        }
    }
    Ok(layer)
}

/// An entry that passed every rule, with what the rules derive for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Accepted {
    pub id: String,
    pub role: String,
    pub kind: String,
    pub display: Option<String>,
    pub alias: String,
    pub brief: Option<String>,
    pub focus: Option<String>,
    pub tool_allow: Option<BTreeSet<String>>,
    pub shelf_allow: Option<BTreeSet<String>>,
    pub created: String,
}

/// The result of a strict check: every entry, normalised, in display order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Normalized {
    pub entries: Vec<Accepted>,
}

/// Strict check for a write: all entries must pass, or every violation is returned.
pub fn check_user_draft(base: &Registry, layer: &UserLayer) -> Result<Normalized, Vec<Violation>> {
    let (entries, mut violations) = resolve(base, layer);
    let mut all = layer.unreadable.clone();
    all.append(&mut violations);
    if all.is_empty() {
        Ok(Normalized { entries })
    } else {
        Err(all)
    }
}

/// Lenient load: the base registry plus every entry that passes; the rest become warnings.
pub fn apply_user_layer(base: &Registry, layer: &UserLayer) -> (Registry, Vec<String>) {
    let (entries, violations) = resolve(base, layer);
    let warnings = layer
        .unreadable
        .iter()
        .chain(&violations)
        .map(|v| format!("minion '{}' skipped: {}", v.id, v.message))
        .collect();
    (Normalized { entries }.into_registry(base), warnings)
}

impl Normalized {
    /// `base` with these entries added as user avatars after the lineup.
    pub fn into_registry(self, base: &Registry) -> Registry {
        let mut reg = base.clone();
        for e in self.entries {
            reg.order.push(e.id.clone());
            reg.avatars.insert(
                e.id.clone(),
                Avatar {
                    id: e.id,
                    role: e.role,
                    display: e.display,
                    alias: Some(e.alias),
                    chat: LaneModel::default(),
                    work: LaneModel::default(),
                    origin: Origin::User,
                    kind: Some(e.kind),
                    brief: e.brief,
                    focus: e.focus,
                    tool_allow: e.tool_allow,
                    shelf_allow: e.shelf_allow,
                },
            );
        }
        reg
    }
}

/// L13 and L2: a minion can be removed only if it is one of the user's own.
pub fn check_remove(base: &Registry, layer: &UserLayer, id: &str) -> Result<(), Violation> {
    if base.avatars.get(id).is_some_and(|a| a.origin == Origin::Preset) {
        return Err(bad(id, "L13", "Preset members can't be deleted.".into()));
    }
    if layer.minions.iter().any(|m| m.id == id) {
        Ok(())
    } else {
        Err(bad(id, "L13", format!("No minion called {id}.")))
    }
}

/// The files L11 bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreFile {
    Models,
    Budget,
    Minions,
}

/// L11: `models.toml` and `budget.toml` are at most 64 KiB; `minions.toml` has no limit.
pub fn check_size(file: StoreFile, len: usize) -> Result<(), String> {
    match file {
        StoreFile::Minions => Ok(()),
        _ if len <= MAX_SMALL_FILE_BYTES => Ok(()),
        _ => Err("This file is larger than 64 KiB.".into()),
    }
}

/// L12: the revision a write is based on (sha256 of the bytes, hex).
pub fn revision_of(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// L12: a write carrying a stale `base_revision` conflicts.
pub fn check_revision(base_revision: &str, current: &str) -> Result<(), String> {
    if base_revision == current {
        Ok(())
    } else {
        Err("The team changed in another window; reload and review it again.".into())
    }
}

/// L1, L3 and L4: may this avatar's lane take this model choice? `route_ok` answers L4 (a
/// configured choice, never ClaudeAI Plan); it is given by the caller, who knows the session.
/// Only `provider`, `model` and `effort` exist on a [`LaneModel`], so nothing else can change.
pub fn check_model_choice(
    reg: &Registry,
    avatar: &str,
    lane: LaneKind,
    choice: &LaneModel,
    route_ok: &dyn Fn(&LaneModel) -> Result<(), String>,
) -> Result<(), Violation> {
    if reg.avatar(avatar).is_none() {
        return Err(bad(avatar, "L2", format!("No member called {avatar}.")));
    }
    if !Registry::lane_exists(avatar, lane) {
        let (who, what) = if avatar == "chief" { ("The chief", "work") } else { ("The clerk", "chat") };
        return Err(bad(avatar, "L3", format!("{who} has no {what} lane.")));
    }
    route_ok(choice).map_err(|m| bad(avatar, "L4", m))
}

/// Alias candidates for a user lane, after the user's own (design §7.4).
pub fn derive_alias(suffix: &str, taken: &dyn Fn(&str) -> bool) -> String {
    let alnum: Vec<char> = suffix.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect();
    let first = alnum.first().copied().unwrap_or('X');
    let two: String = alnum.iter().take(2).collect();
    let two = if two.is_empty() { first.to_string() } else { two };
    if !taken(&two) {
        return two;
    }
    for d in '2'..='9' {
        let c = format!("{first}{d}");
        if !taken(&c) {
            return c;
        }
    }
    for n in 10..=99 {
        let c = format!("{first}{n}");
        if !taken(&c) {
            return c;
        }
    }
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    for a in ALPHABET {
        for b in ALPHABET {
            for c in ALPHABET {
                let s = String::from_utf8_lossy(&[*a, *b, *c]).into_owned();
                if !taken(&s) {
                    return s;
                }
            }
        }
    }
    // 46656 three-character aliases exist; reaching here needs every one taken.
    "000".to_string()
}

fn valid_alias(s: &str) -> bool {
    (1..=3).contains(&s.chars().count()) && s.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Run every rule over every entry. Returns the accepted entries (aliases derived, sorted by
/// `created` then id) and the violations of the rest.
fn resolve(base: &Registry, layer: &UserLayer) -> (Vec<Accepted>, Vec<Violation>) {
    let mut violations = Vec::new();
    let mut order: Vec<&UserMinion> = layer.minions.iter().collect();
    order.sort_by(|a, b| (&a.created, &a.id).cmp(&(&b.created, &b.id)));

    let mut passed: Vec<(&UserMinion, Accepted)> = Vec::new();
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for m in order {
        match check_entry(base, m, &mut ids) {
            Ok(a) => passed.push((m, a)),
            Err(v) => violations.push(v),
        }
    }

    // Aliases: preset members first, then every explicit valid alias in order (first wins), so a
    // derived alias never takes one a later lane asked for by name.
    let mut owner: BTreeMap<String, String> =
        base.avatars.keys().map(|id| (base.alias_of(id).to_uppercase(), id.clone())).collect();
    let mut explicit: BTreeMap<String, String> = BTreeMap::new();
    for (m, a) in &passed {
        let Some(raw) = m.alias.as_deref().map(str::trim).filter(|s| !s.is_empty()) else { continue };
        let alias = raw.to_ascii_uppercase();
        if !valid_alias(raw) {
            violations.push(bad(&a.id, "L10", "An alias is 1 to 3 letters or digits.".into()));
        } else if let Some(other) = owner.get(&alias) {
            violations.push(bad(&a.id, "L10", format!("Alias {alias} is taken by {other}.")));
        } else {
            owner.insert(alias.clone(), a.id.clone());
            explicit.insert(a.id.clone(), alias);
        }
    }
    let mut accepted = Vec::new();
    for (_, mut a) in passed {
        // A refused alias is reported (strict mode); the lane itself keeps a derived one.
        a.alias = match explicit.get(a.id.as_str()) {
            Some(alias) => alias.clone(),
            None => {
                let suffix = a.id.strip_prefix(prefix_of(base, &a.kind)).unwrap_or(&a.id);
                let alias = derive_alias(suffix, &|c| owner.contains_key(c));
                owner.insert(alias.clone(), a.id.clone());
                alias
            }
        };
        accepted.push(a);
    }
    (accepted, violations)
}

fn prefix_of<'a>(base: &'a Registry, kind: &str) -> &'a str {
    base.preset.extend.iter().find(|e| e.kind == kind).map(|e| e.prefix.as_str()).unwrap_or("")
}

/// Unicode format (Cf) and line/paragraph separator characters: bidi overrides and isolates,
/// zero-width marks, the BOM, invisible operators and tag characters. They render as nothing or
/// reorder text, so neither a display name nor a brief may carry them. The zero-width joiner
/// (U+200D) is the one exception: emoji sequences need it and it cannot reorder or spoof text on
/// its own. The list is the full Cf category (no general-category crate is in the tree); the
/// terminal's `room-minion.ts` applies the same rule with `\p{Cf}`.
pub(crate) fn is_format_char(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}' | '\u{070F}'
        | '\u{0890}'..='\u{0891}' | '\u{08E2}' | '\u{180E}'
        | '\u{200B}'..='\u{200C}' | '\u{200E}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}'
        | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}'
        | '\u{1D173}'..='\u{1D17A}' | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

/// The rules that look at one entry alone (L2, L5, L6, L8, L9, L10 display).
fn check_entry<'a>(base: &Registry, m: &'a UserMinion, ids: &mut BTreeSet<&'a str>) -> Result<Accepted, Violation> {
    let id = m.id.as_str();
    let taken = || bad(id, "L2", format!("Name taken: {id} is a preset member."));
    if base.avatars.contains_key(id)
        || base.preset.lineup.iter().any(|l| l == id)
        || SINGLE_ROLES.contains(&id)
        || base.roles.contains_key(id)
    {
        return Err(taken());
    }
    if !ids.insert(id) {
        return Err(bad(id, "L2", format!("Name taken: {id} is listed twice.")));
    }
    let Some(ext) = base.preset.extend.iter().find(|e| e.kind == m.kind) else {
        return Err(bad(id, "L6", format!("{} has no {} lanes.", base.preset.display, m.kind)));
    };
    let name_copy = || bad(id, "L5", format!("Name must be {}<name>.", ext.prefix));
    let suffix = id.strip_prefix(ext.prefix.as_str()).ok_or_else(name_copy)?;
    if !suffix.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        || !valid_ident(suffix, false)
        || id.len() > MAX_ID_LEN
    {
        return Err(name_copy());
    }
    let role = base.roles.get(&ext.role).ok_or_else(|| bad(id, "L6", format!("{} has no {} lanes.", base.preset.display, m.kind)))?;

    let tool_allow = narrow(id, &ext.kind, "tool", m.tools.as_deref(), role.tools.iter().map(|t| t.name.as_str()))?
        .map(|mut set| {
            if role.tools.iter().any(|t| t.name == ALWAYS_TOOL) {
                set.insert(ALWAYS_TOOL.to_string());
            }
            set
        });
    let shelf_allow = narrow(id, &ext.kind, "shelf tool", m.shelf.as_deref(), role.shelf_allow.iter().map(String::as_str))?;

    if let Some(b) = &m.brief {
        if b.contains("{{") {
            return Err(bad(id, "L9", "Briefs can't contain {{.".into()));
        }
        if b.chars().any(|c| (c.is_control() && c != '\n' && c != '\t') || is_format_char(c)) {
            return Err(bad(id, "L9", "Briefs can't contain control bytes.".into()));
        }
    }
    let display = m.display.as_deref().map(str::trim).filter(|d| !d.is_empty());
    if let Some(d) = display {
        if d.chars().count() > MAX_DISPLAY_CHARS || d.chars().any(|c| c.is_control() || is_format_char(c)) {
            return Err(bad(id, "L10", format!("A display name is at most {MAX_DISPLAY_CHARS} printable characters.")));
        }
    }
    let focus = m.focus.as_deref().map(str::trim).filter(|f| !f.is_empty());
    if let Some(f) = focus {
        if f.chars().count() > MAX_FOCUS_CHARS
            || f.contains("{{")
            || f.chars().any(|c| c.is_control() || is_format_char(c))
        {
            return Err(bad(id, "L15", format!("A focus is one line of at most {MAX_FOCUS_CHARS} characters.")));
        }
    }
    Ok(Accepted {
        id: id.to_string(),
        role: ext.role.clone(),
        kind: ext.kind.clone(),
        display: display.map(str::to_string),
        alias: String::new(),
        brief: m.brief.clone().filter(|b| !b.trim().is_empty()),
        focus: focus.map(str::to_string),
        tool_allow,
        shelf_allow,
        created: m.created.clone(),
    })
}

/// L8: `wanted` must be a duplicate-free subset of `allowed`.
fn narrow<'a>(
    id: &str,
    kind: &str,
    what: &str,
    wanted: Option<&[String]>,
    allowed: impl Iterator<Item = &'a str>,
) -> Result<Option<BTreeSet<String>>, Violation> {
    let Some(wanted) = wanted else { return Ok(None) };
    let allowed: BTreeSet<&str> = allowed.collect();
    let mut out = BTreeSet::new();
    for name in wanted {
        if !allowed.contains(name.as_str()) {
            return Err(bad(id, "L8", format!("{name} isn't a {kind} {what}.")));
        }
        if !out.insert(name.clone()) {
            return Err(bad(id, "L8", format!("{name} is listed twice.")));
        }
    }
    Ok(Some(out))
}

#[cfg(test)]
#[path = "user_layer_tests.rs"]
mod tests;
