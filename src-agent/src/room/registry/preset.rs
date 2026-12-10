//! The `/ultra` preset manifest (`preset.toml`): a typed parser and the
//! validation that does not need the rest of the registry. The cross checks
//! against roles and avatars live in [`validate`], called from `build_base`.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

/// Layout ids the terminal knows how to draw.
pub const LAYOUTS: &[&str] = &["chat", "swarm", "security"];
/// Compiled `PresetPolicy` ids.
pub const WORKFLOWS: &[&str] = crate::room::policy::WORKFLOW_IDS;
/// Slash commands a preset may offer.
pub const COMMANDS: &[&str] = &[
    "model", "minion", "clear", "status", "budget", "target", "checklist", "lane",
    "tasks", "land", "leave", "shelf", "trajectory", "report", "screen",
];
/// Compiled checklist slot ids.
pub const CHECKLIST_SLOTS: &[&str] = &["target_branch", "test_command"];
/// Assignment kinds a `[routing]` table may name.
pub const ROUTING_KINDS: &[&str] = &[
    "probe", "investigation", "verification", "report", "execution", "code", "review", "test",
];
/// Compiled phase ids and integrate strategies.
pub const PHASES: &[&str] = &["plan", "fan_out", "review", "test", "integrate"];
pub const STRATEGIES: &[&str] = &["ff_then_merge"];
/// The fixed live-lane ceiling.
pub const LIVE_LANES_CEILING: u32 = 16;

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extend {
    pub kind: String,
    pub prefix: String,
    pub role: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChecklistSlot {
    pub slot: String,
    #[serde(default)]
    pub hard: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    #[serde(default)]
    pub git: String,
    #[serde(default)]
    pub worktrees: bool,
    #[serde(default)]
    pub requires_git_repo: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub max_live_lanes: u32,
    pub max_parallel_code: Option<u32>,
    pub max_review_rounds: Option<u32>,
    pub max_conflict_rounds: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetMeta {
    pub schema: u32,
    pub id: String,
    pub display: String,
    pub summary: String,
    pub layout: String,
    pub workflow: String,
    pub order: u32,
    #[serde(default = "yes")]
    pub ready: bool,
    pub singles: Vec<String>,
    pub lineup: Vec<String>,
    pub commands: Vec<String>,
    #[serde(default)]
    pub extend: Vec<Extend>,
    #[serde(default)]
    pub checklist: Vec<ChecklistSlot>,
    #[serde(default)]
    pub host: Host,
    #[serde(default)]
    pub routing: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub messages: BTreeMap<String, String>,
    pub limits: Limits,
    /// Phase tables (ultracode). Checked for compiled ids only; the swarm
    /// engine reads them later.
    #[serde(default)]
    pub phases: Option<toml::Value>,
}

/// Parse and check everything that needs no other file. `dir` is the preset
/// directory name, which must equal the manifest `id`.
pub fn parse(dir: &str, text: &str) -> Result<PresetMeta, String> {
    let raw: toml::Value = toml::from_str(text).map_err(|e| format!("preset.toml: {e}"))?;
    reject_removed_keys(&raw)?;
    let meta: PresetMeta = raw.try_into().map_err(|e| format!("preset.toml: {e}"))?;
    check_standalone(dir, &meta)?;
    Ok(meta)
}

/// `cap`, `max_brief` and `max_tasks` were removed on purpose (no lane-count,
/// brief-size or plan-size caps); they must not creep back.
fn reject_removed_keys(raw: &toml::Value) -> Result<(), String> {
    if let Some(list) = raw.get("extend").and_then(|v| v.as_array()) {
        for item in list {
            for key in ["cap", "max_brief"] {
                if item.get(key).is_some() {
                    return Err(format!(
                        "preset.toml: [[extend]] key '{key}' was removed; user lanes have no cap"
                    ));
                }
            }
        }
    }
    if raw
        .get("phases")
        .and_then(|p| p.get("plan"))
        .and_then(|p| p.get("max_tasks"))
        .is_some()
    {
        return Err("preset.toml: [phases.plan] key 'max_tasks' was removed; plans have no size cap".into());
    }
    Ok(())
}

fn check_standalone(dir: &str, m: &PresetMeta) -> Result<(), String> {
    let err = |s: String| Err(format!("preset.toml: {s}"));
    if m.schema != 1 {
        return err(format!("unsupported schema {}", m.schema));
    }
    if m.id != dir {
        return err(format!("id '{}' must equal the directory name '{dir}'", m.id));
    }
    if !LAYOUTS.contains(&m.layout.as_str()) {
        return err(format!("unknown layout '{}'", m.layout));
    }
    if !WORKFLOWS.contains(&m.workflow.as_str()) {
        return err(format!("unknown workflow '{}'", m.workflow));
    }
    if let Some(c) = m.commands.iter().find(|c| !COMMANDS.contains(&c.as_str())) {
        return err(format!("unknown command '{c}'"));
    }
    let mut seen = BTreeSet::new();
    if let Some(d) = m.lineup.iter().find(|id| !seen.insert(id.as_str())) {
        return err(format!("lineup lists '{d}' twice"));
    }
    for slot in &m.checklist {
        if !CHECKLIST_SLOTS.contains(&slot.slot.as_str()) {
            return err(format!("unknown checklist slot '{}'", slot.slot));
        }
    }
    if m.routing.contains_key("code")
        && m.host.git == "daemon"
        && !m.checklist.iter().any(|s| s.slot == "target_branch" && s.hard)
    {
        return err("a preset whose daemon runs git must declare the goal slot 'target_branch' as hard".into());
    }
    if let Some(k) = m.routing.keys().find(|k| !ROUTING_KINDS.contains(&k.as_str())) {
        return err(format!("unknown routing kind '{k}'"));
    }
    if let Some(k) = m.messages.keys().find(|k| !ROUTING_KINDS.contains(&k.as_str())) {
        return err(format!("message for unknown kind '{k}'"));
    }
    if !matches!(m.host.git.as_str(), "" | "none" | "daemon") {
        return err(format!("unknown host.git '{}'", m.host.git));
    }
    let live = m.limits.max_live_lanes;
    if !(1..=LIVE_LANES_CEILING).contains(&live) {
        return err(format!("max_live_lanes {live} must be within 1..={LIVE_LANES_CEILING}"));
    }
    if let Some(p) = m.limits.max_parallel_code {
        if p > live {
            return err(format!("max_parallel_code {p} exceeds max_live_lanes {live}"));
        }
    }
    if let Some(phases) = &m.phases {
        check_phases(phases)?;
    }
    Ok(())
}

fn check_phases(phases: &toml::Value) -> Result<(), String> {
    if let Some(order) = phases.get("order").and_then(|o| o.as_array()) {
        for p in order {
            let id = p.as_str().unwrap_or_default();
            if !PHASES.contains(&id) {
                return Err(format!("preset.toml: unknown phase '{id}'"));
            }
        }
    }
    if let Some(table) = phases.as_table() {
        if let Some(k) = table.keys().find(|k| *k != "order" && !PHASES.contains(&k.as_str())) {
            return Err(format!("preset.toml: unknown phase '{k}'"));
        }
    }
    if let Some(s) = phases
        .get("integrate")
        .and_then(|i| i.get("strategy"))
        .and_then(|s| s.as_str())
    {
        if !STRATEGIES.contains(&s) {
            return Err(format!("preset.toml: unknown integrate strategy '{s}'"));
        }
    }
    Ok(())
}

/// Cross checks against the loaded roles and avatars.
/// `avatars` is `(avatar id, role id, alias)` in file order.
pub fn validate(
    m: &PresetMeta,
    roles: &BTreeSet<String>,
    avatars: &[(String, String, Option<String>)],
) -> Result<(), String> {
    let err = |s: String| Err(format!("preset.toml: {s}"));
    let ids: BTreeSet<&str> = avatars.iter().map(|a| a.0.as_str()).collect();
    let lineup: BTreeSet<&str> = m.lineup.iter().map(String::as_str).collect();
    if ids != lineup {
        let missing: Vec<_> = ids.difference(&lineup).collect();
        let extra: Vec<_> = lineup.difference(&ids).collect();
        return err(format!(
            "lineup must equal the avatars.toml ids (not in lineup: {missing:?}; not in avatars: {extra:?})"
        ));
    }
    for s in &m.singles {
        if !lineup.contains(s.as_str()) {
            return err(format!("single '{s}' is not in the lineup"));
        }
        match avatars.iter().find(|a| &a.0 == s) {
            Some(a) if &a.1 == s => {}
            _ => return err(format!("single '{s}' must be an avatar playing the role '{s}'")),
        }
        if !roles.contains(s) {
            return err(format!("single '{s}' has no role"));
        }
    }
    for e in &m.extend {
        if !roles.contains(&e.role) {
            return err(format!("extend role '{}' does not exist", e.role));
        }
        if m.singles.contains(&e.role) {
            return err(format!("extend role '{}' is a single", e.role));
        }
        if e.prefix.is_empty() {
            return err(format!("extend '{}' has an empty prefix", e.kind));
        }
        // Lineup ids under a prefix are reserved: a user lane can never take them.
        // (They are simply not user-creatable; nothing to check beyond the prefix.)
    }
    for (kind, list) in &m.routing {
        if let Some(r) = list.iter().find(|r| !roles.contains(*r)) {
            return err(format!("routing '{kind}' names unknown role '{r}'"));
        }
    }
    let mut aliases = BTreeSet::new();
    for (id, _, alias) in avatars {
        let alias = alias
            .clone()
            .unwrap_or_else(|| id.chars().filter(|c| c.is_alphanumeric()).take(2).collect::<String>().to_uppercase());
        if !aliases.insert(alias.clone()) {
            return err(format!("alias '{alias}' is not unique (avatar '{id}')"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> String {
        include_str!("../../../../src-misc/ultra/presets/security/preset.toml").to_string()
    }

    fn roles() -> BTreeSet<String> {
        ["chief", "clerk", "red", "blue", "re", "reviewer", "reporter", "researcher", "builder"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    fn avatars() -> Vec<(String, String, Option<String>)> {
        let m = parse("security", &good()).unwrap();
        m.lineup
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let role = if id.starts_with("red-") { "red" } else { id.as_str() };
                (id.clone(), role.to_string(), Some(format!("A{i}")))
            })
            .collect()
    }

    fn bad(from: &str, to: &str) -> String {
        let text = good();
        assert!(text.contains(from), "fixture lacks {from}");
        text.replacen(from, to, 1)
    }

    fn parse_err(text: &str) -> String {
        parse("security", text).unwrap_err()
    }

    #[test]
    fn the_shipping_manifest_parses_and_validates() {
        let m = parse("security", &good()).unwrap();
        assert_eq!(m.id, "security");
        assert!(m.ready);
        assert_eq!(m.limits.max_live_lanes, 16);
        validate(&m, &roles(), &avatars()).unwrap();
    }

    #[test]
    fn id_must_equal_the_directory() {
        assert!(parse("casual", &good()).unwrap_err().contains("must equal the directory"));
    }

    #[test]
    fn unknown_compiled_ids_are_refused() {
        assert!(parse_err(&bad("layout = \"security\"", "layout = \"grid\"")).contains("unknown layout"));
        assert!(parse_err(&bad("workflow = \"security\"", "workflow = \"x\"")).contains("unknown workflow"));
        assert!(parse_err(&bad("\"leave\"]", "\"leave\", \"nope\"]")).contains("unknown command"));
        assert!(parse_err(&bad("probe = [\"red\", \"re\"]", "bogus = [\"red\"]")).contains("unknown routing kind"));
    }

    #[test]
    fn checklist_slots_and_the_code_route() {
        let slot = format!("{}\n[[checklist]]\nslot = \"nope\"\n", good());
        // Appending tables after [limits] keeps the file valid TOML.
        assert!(parse_err(&slot).contains("unknown checklist slot"));
        let route = bad("probe = [\"red\", \"re\"]", "code = [\"red\"]");
        // A code route with no daemon git (casual, security) needs no target slot at all.
        parse("security", &route).unwrap();
        let route = route.replacen("git = \"none\"", "git = \"daemon\"", 1);
        assert!(parse_err(&route).contains("target_branch"));
        let soft = format!("{route}\n[[checklist]]\nslot = \"target_branch\"\nhard = false\n");
        assert!(parse_err(&soft).contains("target_branch"));
        let hard = format!("{route}\n[[checklist]]\nslot = \"target_branch\"\nhard = true\n");
        parse("security", &hard).unwrap();
    }

    #[test]
    fn limits_are_bounded() {
        assert!(parse_err(&bad("max_live_lanes = 16", "max_live_lanes = 17")).contains("max_live_lanes"));
        assert!(parse_err(&bad("max_live_lanes = 16", "max_live_lanes = 0")).contains("max_live_lanes"));
        let over = bad("max_live_lanes = 16", "max_live_lanes = 4\nmax_parallel_code = 5");
        assert!(parse_err(&over).contains("max_parallel_code"));
        parse("security", &bad("max_live_lanes = 16", "max_live_lanes = 4\nmax_parallel_code = 4")).unwrap();
    }

    #[test]
    fn removed_keys_are_a_hard_error() {
        let cap = bad("role = \"red\"\n", "role = \"red\"\ncap = 4\n");
        assert!(parse_err(&cap).contains("'cap' was removed"));
        let brief = bad("role = \"red\"\n", "role = \"red\"\nmax_brief = 4\n");
        assert!(parse_err(&brief).contains("'max_brief' was removed"));
        let tasks = format!("{}\n[phases.plan]\nmax_tasks = 9\n", good());
        assert!(parse_err(&tasks).contains("'max_tasks' was removed"));
    }

    #[test]
    fn phases_use_compiled_ids() {
        let ok = format!("{}\n[phases]\norder = [\"plan\", \"review\"]\n[phases.integrate]\nstrategy = \"ff_then_merge\"\n", good());
        parse("security", &ok).unwrap();
        let bad_phase = format!("{}\n[phases]\norder = [\"plan\", \"launch\"]\n", good());
        assert!(parse_err(&bad_phase).contains("unknown phase"));
        let bad_strategy = format!("{}\n[phases]\norder = [\"plan\"]\n[phases.integrate]\nstrategy = \"yolo\"\n", good());
        assert!(parse_err(&bad_strategy).contains("integrate strategy"));
    }

    #[test]
    fn ready_defaults_true_and_can_be_false() {
        assert!(parse("security", &good()).unwrap().ready);
        assert!(!parse("security", &bad("order = 3", "order = 3\nready = false")).unwrap().ready);
    }

    #[test]
    fn unknown_keys_and_schema_are_refused() {
        assert!(parse_err(&bad("order = 3", "order = 3\nflavour = 1")).contains("flavour"));
        assert!(parse_err(&bad("schema = 1", "schema = 2")).contains("schema"));
    }

    #[test]
    fn lineup_must_match_the_avatars() {
        let m = parse("security", &good()).unwrap();
        let mut av = avatars();
        av.pop();
        assert!(validate(&m, &roles(), &av).unwrap_err().contains("lineup must equal"));
        let mut dup = m.clone();
        dup.lineup.push("chief".into());
        assert!(check_standalone("security", &dup).unwrap_err().contains("twice"));
    }

    #[test]
    fn singles_and_extends_are_checked() {
        let m = parse("security", &good()).unwrap();
        let mut a = m.clone();
        a.singles.push("red-web".into());
        assert!(validate(&a, &roles(), &avatars()).unwrap_err().contains("single 'red-web'"));
        let mut b = m.clone();
        b.singles = vec!["red".into()];
        b.extend[0].role = "ghost".into();
        assert!(validate(&b, &roles(), &avatars()).is_err());
        let mut c = m.clone();
        c.extend[0].role = "chief".into();
        assert!(validate(&c, &roles(), &avatars()).unwrap_err().contains("is a single"));
        let mut d = m.clone();
        d.extend[0].role = "ghost".into();
        assert!(validate(&d, &roles(), &avatars()).unwrap_err().contains("does not exist"));
    }

    #[test]
    fn routing_roles_must_exist() {
        let mut m = parse("security", &good()).unwrap();
        m.routing.get_mut("probe").unwrap().push("ghost".into());
        assert!(validate(&m, &roles(), &avatars()).unwrap_err().contains("unknown role 'ghost'"));
    }

    #[test]
    fn aliases_must_be_unique() {
        let m = parse("security", &good()).unwrap();
        let mut av = avatars();
        av[1].2 = av[0].2.clone();
        assert!(validate(&m, &roles(), &av).unwrap_err().contains("not unique"));
    }

    #[test]
    fn embedded_security_order_is_the_old_avatars_toml_order() {
        use crate::room::registry::{load, source};
        let tree = source::embedded_tree("security");
        assert!(tree.contains_key("preset.toml") && tree.contains_key("avatars.toml"));
        assert!(tree.keys().all(|p| !p.starts_with("security/")));
        let reg = load::build_base("security", &tree).unwrap();
        // The order of [[avatar]] entries in avatars.toml, which the BTreeMap loses.
        let file_order: Vec<String> = tree["avatars.toml"]
            .lines()
            .filter_map(|l| l.strip_prefix("id = \""))
            .map(|l| l.trim_end_matches('"').to_string())
            .collect();
        assert_eq!(file_order.len(), 11);
        assert_eq!(reg.order, file_order);
        assert_eq!(reg.preset.lineup, file_order);
        // Consumers still iterate by id until M3 switches them to `order`.
        let by_id: Vec<&str> = reg.all_avatars().map(|a| a.id.as_str()).collect();
        let mut sorted = by_id.clone();
        sorted.sort();
        assert_eq!(by_id, sorted);
    }

    #[test]
    fn embedded_security_aliases_are_the_shipping_ones() {
        use crate::room::registry::{load, source};
        let reg = load::build_base("security", &source::embedded_tree("security")).unwrap();
        let got: Vec<(String, String)> =
            reg.order.iter().map(|id| (id.clone(), reg.alias_of(id))).collect();
        let want = [
            ("chief", "CF"), ("red", "LR"), ("reviewer", "RV"), ("reporter", "RR"),
            ("clerk", "CK"), ("red-web", "LW"), ("red-api", "LA"), ("researcher", "RS"),
            ("re", "RE"), ("builder", "BD"), ("blue", "LB"),
        ];
        let want: Vec<(String, String)> =
            want.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn routing_and_messages_equal_the_compiled_tables() {
        use crate::room::registry::{load, source};
        use crate::room::types::AssignmentKind as K;
        let reg = load::build_base("security", &source::embedded_tree("security")).unwrap();
        for kind in [K::Probe, K::Investigation, K::Verification, K::Report, K::Execution] {
            let name = kind.as_str();
            let want: Vec<String> = kind.roles().iter().map(|r| r.to_string()).collect();
            assert_eq!(reg.preset.routing[name], want, "{name}");
        }
    }

    #[test]
    fn other_presets_do_not_leak_into_the_tree() {
        use crate::room::registry::source;
        assert!(source::embedded_tree("nope").is_empty());
    }
}
