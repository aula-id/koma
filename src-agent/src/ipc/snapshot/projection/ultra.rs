//! The `/ultra` fields of the snapshots (design §12.1). They are filled only when the coding
//! daemon runs with `KOMA_ULTRA_DEV=1`; without it every function here returns the empty value, so
//! the wire is byte-for-byte what it was. Snapshots are built often, so what touches the disk or
//! spawns git is cached for a moment.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::app::state::{AppState, SessionRuntime};
use crate::model::app_config::AppConfig;
use crate::room::ultra::entry::{self, CardCtx, PresetCard, UltraMark};

const MARK_TTL: Duration = Duration::from_millis(500);
const CARDS_TTL: Duration = Duration::from_secs(2);

type MarkCache = std::collections::HashMap<PathBuf, (Instant, Option<UltraMark>)>;
type CardCache = Option<(PathBuf, bool, bool, Instant, Vec<PresetCard>)>;

fn marks() -> &'static Mutex<MarkCache> {
    static MARKS: std::sync::OnceLock<Mutex<MarkCache>> = std::sync::OnceLock::new();
    MARKS.get_or_init(Default::default)
}

fn cards_cache() -> &'static Mutex<CardCache> {
    static CARDS: Mutex<CardCache> = Mutex::new(None);
    &CARDS
}

/// `(ultra, main_is_plan)` of one session's snapshot.
pub fn session_fields(rt: &SessionRuntime, config: &AppConfig) -> (Option<UltraMark>, bool) {
    if !entry::dev_gate() {
        return (None, false);
    }
    let Some(session) = rt.session.as_ref() else { return (None, false) };
    let mark = {
        let mut cache = marks().lock().unwrap_or_else(|e| e.into_inner());
        match cache.get(&session.path) {
            Some((at, mark)) if at.elapsed() < MARK_TTL => mark.clone(),
            _ => {
                let mark = entry::read_mark(&session.path);
                if cache.len() > 256 {
                    cache.clear();
                }
                cache.insert(session.path.clone(), (Instant::now(), mark.clone()));
                mark
            }
        }
    };
    (mark, crate::service::claude_sub::main_is_plan(config, &session.settings))
}

/// The picker's rows for the foreground chat; empty without the gate.
pub fn preset_cards(state: &AppState) -> Vec<PresetCard> {
    if !entry::dev_gate() {
        return Vec::new();
    }
    let rt = state.rest.fg();
    let Some(session) = rt.session.as_ref() else { return Vec::new() };
    let cwd = rt.effective_cwd();
    let main_is_plan = crate::service::claude_sub::main_is_plan(&state.rest.config, &session.settings);
    let mut cache = cards_cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some((dir, plan, _, at, cards)) = cache.as_ref() {
        if *dir == cwd && *plan == main_is_plan && at.elapsed() < CARDS_TTL {
            return cards.clone();
        }
    }
    let route = crate::room::ultra::layer::RouteInfo::from_config(&state.rest.config, &session.settings, main_is_plan);
    let in_git_repo = crate::gitx::is_repo(&cwd);
    let ctx = CardCtx { in_git_repo, main_is_plan, has_non_plan_model: route.fallback().is_some() };
    let ultra_dir = crate::room::ultra::preset_store::ultra_dir().unwrap_or_default();
    let cards = entry::preset_cards(&ultra_dir, &ctx);
    *cache = Some((cwd, main_is_plan, in_git_repo, Instant::now(), cards.clone()));
    cards
}
