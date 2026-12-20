//! Action handlers for settings editor: SaveSettings, SaveEffort, EffortCancel,
//! FetchModelEndpoints.

use std::sync::Arc;

use anyhow::Result;

use crate::app::mode::Mode;
use crate::app::state::AppState;
use crate::model::app_config::{ModelEntry, ProviderConn};
use crate::model::store;
use crate::service::openrouter::OpenRouterClient;

/// Handle `Action::SaveSettings`: pull all setting drafts from the modal, apply
/// them to the session and global config, persist, and return to Chat.
pub(super) fn handle_save_settings(state: &mut AppState) -> Result<()> {
    // Confirmed terminal edits have already been persisted. Leaving a clean
    // dashboard must not rewrite an older copy of the provider catalogue.
    if matches!(state.mode(), Mode::Settings(s) if s.dirty()) {
        commit_settings(state)?;
    }
    *state.mode_mut() = Mode::Chat;
    Ok(())
}

/// Parse a numeric settings draft. On parse failure keep `previous` (or
/// `fallback` when `previous` is itself out of range) and return a status note.
fn resolve_numeric(
    label: &str,
    draft: &str,
    previous: u32,
    min: u32,
    max: u32,
    fallback: u32,
) -> (u32, Option<String>) {
    match draft.trim().parse::<u32>() {
        Ok(v) => (v.clamp(min, max), None),
        Err(_) => {
            let kept = if previous >= min && previous <= max {
                previous
            } else {
                fallback
            };
            (kept, Some(format!("{label} must be a number; kept {kept}")))
        }
    }
}

/// Resolve both numeric drafts against the saved values, store the result in
/// `settings`, and return the canonical draft text for each plus a status note.
fn apply_numeric_drafts(
    settings: &mut crate::model::settings::Settings,
    turns_draft: &str,
    out_draft: &str,
) -> (String, String, Option<String>) {
    let (turns, turns_note) = resolve_numeric(
        "Max turns",
        turns_draft,
        settings.subagent_max_turns,
        1,
        u32::MAX,
        500,
    );
    settings.subagent_max_turns = turns;
    let (out, out_note) = resolve_numeric(
        "Max out tokens",
        out_draft,
        settings.max_output_tokens,
        0,
        1_000_000,
        0,
    );
    settings.max_output_tokens = out;
    (turns.to_string(), out.to_string(), turns_note.or(out_note))
}

/// Resolve the global heavy-slots draft against the saved override, keeping
/// the previous value on an empty, `0`, or unparseable draft (the numeric
/// keep-previous precedent: never invent a clear gesture here).
/// Returns the override to store (`None` = unset: env/auto applies) plus a
/// status note on the keep-previous path. `0` is refused like an invalid
/// entry — `resolve_numeric` clamps into `[min, max]`, but `0` must not be
/// silently clamped to `1`, so it is checked before delegating.
fn resolve_heavy_slots(draft: &str, previous: Option<u32>) -> (Option<u32>, Option<String>) {
    let previous = previous.filter(|n| *n > 0);
    let text = draft.trim();
    if text.eq_ignore_ascii_case("auto") {
        return (None, None);
    }
    if text.is_empty() || text.parse::<u32>().map(|v| v == 0).unwrap_or(false) {
        let note = previous.map(|n| format!("Build slots must be a positive number; kept {n}"));
        return (previous, note);
    }
    match resolve_numeric("Build slots", text, 0, 1, u32::MAX, 0) {
        (v, note) if v > 0 => (Some(v), note),
        // Unparseable and no in-range previous: stays unset.
        (_, note) => (previous, note),
    }
}

/// Persist confirmed settings using the existing save operation, keeping the
/// dashboard and its navigation open.
pub(crate) fn commit_settings(state: &mut AppState) -> Result<()> {
    // 1. Pull drafts out of the mode first so the borrow of `state.mode`
    //    is released before we mutate `state.rest` / `state.mode` below.
    let drafts = match state.mode() {
        Mode::Settings(s) => Some((
            s.api_key.clone(),
            s.model.clone(),
            s.provider.clone(),
            s.name.clone(),
            s.theme.clone(),
            s.accent.clone(),
            s.palette.clone(),
            s.workdir.clone(),
            s.awareness_enabled,
            s.classifier_enabled,
            s.allowed_folders.clone(),
            s.short_send_enabled,
            s.bash_saving,
            s.coding_autosave,
            s.internet_mode,
            s.mouse_capture,
            s.subagent_max_turns.clone(),
            s.max_output_tokens.clone(),
            s.heavy_slots.clone(),
            s.providers.clone(),
            s.oauth_drafts.clone(),
            s.models.clone(),
        )),
        _ => None,
    };
    if let Some((
        api_key,
        model,
        provider,
        name,
        theme,
        accent,
        palette,
        workdir,
        awareness_enabled,
        classifier_enabled,
        allowed_folders,
        short_send_enabled,
        bash_saving,
        coding_autosave,
        internet_mode,
        mouse_capture,
        subagent_max_turns,
        max_output_tokens,
        heavy_slots,
        provider_drafts,
        oauth_drafts,
        model_drafts,
    )) = drafts
    {
        // No client rebuild is keyed off creds/model/provider changes
        // anymore: the client is KEYLESS and every request resolves its
        // connection/model/effort per-call via `resolve_role`, so the
        // existing Arc keeps serving (and keeps its cache-stable plan_word).
        // a) Apply the text drafts to the session settings. The
        //    awareness settings ride along here too; they don't affect
        //    the chat client (the awareness call uses `complete_with`
        //    per invocation), so no client rebuild is keyed off them.
        // Normalise both path-list drafts: trim each entry, drop empties.
        // (They're already `Vec<String>` from the managed list editor — no
        // comma-splitting anymore.)
        let allowed_folders_vec: Vec<String> = allowed_folders
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        // Workdir must keep at least one entry; if the draft normalises to
        // nothing, fall back to the launch cwd so `Session::workdir` still
        // resolves and the reindex below has a real directory.
        let mut workdir_vec: Vec<String> = workdir
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if workdir_vec.is_empty() {
            workdir_vec = std::env::current_dir()
                .map(|p| vec![p.display().to_string()])
                .unwrap_or_default();
        }
        // Map provider drafts -> persisted ProviderConn (preserve uuid;
        // mint one only if a draft somehow arrived without it).
        let mut provider_conns: Vec<ProviderConn> = provider_drafts
            .iter()
            .map(|d| ProviderConn {
                uuid: if d.uuid.is_empty() {
                    uuid::Uuid::new_v4().to_string()
                } else {
                    d.uuid.clone()
                },
                name: d.name.clone(),
                api_type: d.api_type,
                endpoint: d.endpoint.clone(),
                api_key: d.api_key.clone(),
                // W12b: round-trip the extension-ownership tag so a settings save never
                // silently converts an ext-managed key-backed provider into a native one.
                ext_id: d.ext_id.clone(),
            })
            .collect();
        // W12b HOST GUARD (the A3 whole-Vec-replace deletion path): an EXTENSION-managed
        // provider is IMMUTABLE via settings (only the extension may change it, via
        // `providers.register`; only uninstall removes it). RESTORE each ext provider verbatim
        // from the existing config — replacing a round-tripped draft (in case a stale/older
        // client dropped its `ext_id` or edited it) or re-appending one the draft omitted (a
        // delete slipping through). Natives (no ext providers) → no-op, so a zero-extension
        // config is byte-identical.
        for ep in state
            .rest
            .config
            .providers
            .iter()
            .filter(|p| p.ext_id.is_some())
        {
            match provider_conns.iter_mut().find(|p| p.uuid == ep.uuid) {
                Some(slot) => *slot = ep.clone(),
                None => provider_conns.push(ep.clone()),
            }
        }
        // Map model drafts -> persisted ModelEntry.
        //
        // Provider binding priority (CRITICAL — OAuth drift fix):
        // 1. Resolve `provider_idx` against the FRESHLY built providers-then-oauth
        //    cycle (so a model whose provider was navigated/added in this edit
        //    session still resolves).
        // 2. If the index resolves AND agrees with the draft's carried
        //    `provider_uuid` (or the draft carries none), take the index result.
        //    Modal edits always re-sync `provider_uuid` from the navigated index
        //    (see save_model_modal), so an intentional provider change still wins.
        // 3. If the index resolves to a *different* uuid than the draft carries —
        //    the classic load-fallback case: dangling/oauth miss → idx 0 (koma
        //    free) while `provider_uuid` still holds the real OAuth conn — KEEP
        //    the carried uuid. Never silently rebind OAuth models onto
        //    providers[0] on Esc/save.
        // 4. If the index does not resolve at all, keep the carried uuid.
        let to_entry =
            |d: &crate::app::mode::settings::ModelDraft,
             oauth_drafts: &[crate::app::mode::settings::OAuthDraft]| {
                let from_idx = if d.provider_idx < provider_conns.len() {
                    provider_conns.get(d.provider_idx).map(|p| p.uuid.clone())
                } else {
                    oauth_drafts
                        .get(d.provider_idx.saturating_sub(provider_conns.len()))
                        .map(|o| o.uuid.clone())
                };
                let provider_uuid = match from_idx {
                    Some(uuid) if d.provider_uuid.is_empty() || d.provider_uuid == uuid => uuid,
                    Some(_) | None => {
                        // Index miss, OR index disagrees with the carried binding.
                        // Prefer the authoritative uuid loaded from disk / committed
                        // by the modal — never providers[0] by accident.
                        d.provider_uuid.clone()
                    }
                };
                ModelEntry {
                    uuid: if d.uuid.is_empty() {
                        uuid::Uuid::new_v4().to_string()
                    } else {
                        d.uuid.clone()
                    },
                    name: d.name.clone(),
                    model_id: d.model_id.clone(),
                    provider_uuid,
                    route: d.route.clone(),
                    // Persist the multi-role list; leave the legacy single-role
                    // field None so it stops being serialized (migration on save).
                    roles: d.roles.clone(),
                    role: None,
                    // Preserve the clone-source identity through the save so a /settings save
                    // that never opened this override keeps the GUI picker's exact match
                    // (a modal edit re-authors the draft to None — see save_model_modal).
                    source_uuid: d.source_uuid.clone(),
                    context_window: d.context_window,
                }
            };
        // Global catalogue: session_only == false. Session override layer:
        // session_only == true (persisted to settings.json, never config).
        let mut model_entries: Vec<ModelEntry> = model_drafts
            .iter()
            .filter(|d| !d.session_only)
            .map(|d| to_entry(d, &oauth_drafts))
            .collect();
        let mut session_model_entries: Vec<ModelEntry> = model_drafts
            .iter()
            .filter(|d| d.session_only)
            .map(|d| to_entry(d, &oauth_drafts))
            .collect();

        // Cascade: providers/models dropped from drafts vs the previous catalogue
        // must also drop orphaned models and rebind agents → inherit.
        use std::collections::HashSet;
        let prev_provider_uuids: HashSet<String> = state
            .rest
            .config
            .providers
            .iter()
            .map(|p| p.uuid.clone())
            .collect();
        let new_provider_uuids: HashSet<String> =
            provider_conns.iter().map(|p| p.uuid.clone()).collect();
        let removed_providers: HashSet<String> = prev_provider_uuids
            .difference(&new_provider_uuids)
            .cloned()
            .collect();
        let prev_model_uuids: HashSet<String> = state
            .rest
            .config
            .models
            .iter()
            .map(|m| m.uuid.clone())
            .collect();
        let new_model_uuids: HashSet<String> =
            model_entries.iter().map(|m| m.uuid.clone()).collect();
        let mut dead_models: HashSet<String> = prev_model_uuids
            .difference(&new_model_uuids)
            .cloned()
            .collect();
        // Drop draft models still referencing a removed provider.
        for m in model_entries
            .iter()
            .filter(|m| removed_providers.contains(&m.provider_uuid))
        {
            dead_models.insert(m.uuid.clone());
        }
        model_entries.retain(|m| !removed_providers.contains(&m.provider_uuid));
        // Prev session-layer uuids (for agent rebind of deleted session models).
        let prev_session_model_uuids: HashSet<String> = state
            .rest
            .fg()
            .session
            .as_ref()
            .map(|s| {
                s.settings
                    .session_models
                    .iter()
                    .map(|m| m.uuid.clone())
                    .collect()
            })
            .unwrap_or_default();
        session_model_entries.retain(|m| !removed_providers.contains(&m.provider_uuid));
        let new_session_uuids: HashSet<String> = session_model_entries
            .iter()
            .map(|m| m.uuid.clone())
            .collect();
        dead_models.extend(
            prev_session_model_uuids
                .difference(&new_session_uuids)
                .cloned(),
        );
        // Models in the PREVIOUS global list that pointed at removed providers.
        for m in &state.rest.config.models {
            if removed_providers.contains(&m.provider_uuid) {
                dead_models.insert(m.uuid.clone());
            }
        }
        let main_reset = state.rest.config.models.iter().any(|m| {
            dead_models.contains(&m.uuid)
                && m.effective_roles()
                    .contains(&crate::model::app_config::ModelRole::Main)
        });

        // Capture old internet mode before overwriting, so we can toast only
        // on actual change (avoids a spurious toast on every settings save).
        let mut numeric_note: Option<String> = None;
        let mut numeric_draft_values: Option<(String, String)> = None;
        let old_internet = state
            .rest
            .fg()
            .session
            .as_ref()
            .map(|s| s.settings.internet_mode);
        // BUG FIX: this save can reassign the Main role two ways at once — the
        // session-local `session_models` write below, AND the global
        // `config.models` write further down (b) — either of which can change
        // what THIS session's Main resolves to. Snapshot before, compare after
        // both writes land, and reset a now-stale `effort` iff the resolved
        // Main model actually swapped (never on a re-save of the same model,
        // and never for the many OTHER fields this same save also touches).
        let before_main = state.rest.main_identity_now();
        // Snapshot old workdirs BEFORE the session write so we can detect an
        // actual change and trigger linker registration only when needed.
        #[cfg(feature = "linker")]
        let old_workdirs: Vec<std::path::PathBuf> = state
            .rest
            .fg()
            .session
            .as_ref()
            .map(|s| s.workdirs())
            .unwrap_or_default();
        if let Some(sess) = state.rest.fg_mut().session.as_mut() {
            sess.settings.api_key = api_key;
            sess.settings.model = model;
            sess.settings.provider = provider;
            sess.settings.workdir = workdir_vec;
            sess.settings.awareness_enabled = awareness_enabled;
            // Harness settings ride along here too; like awareness they
            // don't affect the chat client (the classifier uses
            // `complete_with` per invocation), so no client rebuild is
            // keyed off them.
            sess.settings.classifier_enabled = classifier_enabled;
            sess.settings.allowed_folders = allowed_folders_vec;
            // Short-send kill switch: no client rebuild needed; the
            // shape() call reads this flag per-send.
            sess.settings.short_send_enabled = short_send_enabled;
            // Obsolete count/cache fields are compatibility data, not drafts.
            // Leave their stored values untouched when saving current settings.
            // Bash-saving toggle: no client rebuild needed; the tool
            // context reads this flag per-spawn.
            sess.settings.bash_saving = bash_saving;
            // Coding autosave: GUI-only preference; no client rebuild needed.
            sess.settings.coding_autosave = coding_autosave;
            // Internet-mode toggle: no client rebuild needed; the tool
            // dispatch layer reads this flag per-request.
            sess.settings.internet_mode = internet_mode;
            // Mouse-capture toggle: apply immediately so touch/desktop
            // mode switches live. No client rebuild needed.
            sess.settings.mouse_capture = mouse_capture;
            // Numeric drafts: invalid or empty input keeps the previously
            // saved value (never silently stores 1 or 0) and reports it.
            let (turns_text, out_text, note) = apply_numeric_drafts(
                &mut sess.settings,
                &subagent_max_turns,
                &max_output_tokens,
            );
            numeric_draft_values = Some((turns_text, out_text));
            numeric_note = note;
            // But DO refresh the system-prompt roster so any mode-gated agents
            // stay in sync on a mid-session mode change (rebuild reads in-memory
            // settings; nothing else here rebuilds).
            sess.rebuild_system();
            // Session-only models live in the per-session override layer,
            // never in the global config. Persisted via sess.save() below.
            // Already cascade-filtered against removed providers above.
            sess.settings.session_models = session_model_entries;
        }
        // b) Apply global theme/accent + the provider/model catalogue and
        //    persist config.json in one write. Best-effort: a write failure
        //    surfaces to the status line but does not abort the rest of the
        //    save.
        if let Some(config) =
            crate::model::web_search::read_global_config().map_err(anyhow::Error::msg)?
        {
            state.rest.config.web_search = config.web_search;
        }
        state.rest.config.theme = theme;
        state.rest.config.accent = accent;
        state.rest.config.palette = palette;
        // Global heavy-slots override: empty/invalid/0 keeps the previous
        // value (and notes it); `auto` clears to env/auto. Any positive
        // value is accepted, uncapped. Applied live to this daemon below,
        // after the broadcast save so peers resize on their reload too.
        let (heavy, heavy_note) = resolve_heavy_slots(&heavy_slots, state.rest.config.heavy_slots);
        state.rest.config.heavy_slots = heavy;
        let heavy_draft_value: Option<String> =
            Some(heavy.map(|n| n.to_string()).unwrap_or_default());
        if heavy_note.is_some() {
            numeric_note = numeric_note.or(heavy_note);
        }
        state.rest.config.providers = provider_conns;
        state.rest.config.models = model_entries;
        super::config_reload::save_config_and_broadcast(&state.rest.config)?;
        if !dead_models.is_empty() || !removed_providers.is_empty() {
            let cfg = state.rest.config.clone();
            let report = crate::app::cascade::rebind_consumers_after_model_removal(
                Some(state),
                &cfg,
                &dead_models,
                &removed_providers,
                main_reset,
            );
            if report.agents_cleared > 0 || report.main_reset {
                state
                    .rest
                    .fg_mut()
                    .set_toast_info_app(crate::app::cascade::cascade_status_line(
                        "provider/model",
                        &report,
                    ));
            }
        }
        // c) Persist the session's settings.json.
        if let Some(sess) = state.rest.fg_mut().session.as_mut() {
            sess.save()?;
        }
        // c1) BUG FIX: both Main-affecting writes (a + b above) have landed and
        // persisted — now check whether the resolved Main model actually
        // swapped, and if so reset the stale `effort` (this call is its own
        // save, on top of (c)'s, but ONLY fires on an actual swap).
        state.rest.reset_effort_if_main_changed(before_main);
        // c1b) BUG FIX: the workdir write above may have just dropped the dir
        // `active_cwd` (a live `/cd`) points at — leaving effective_cwd outside
        // every allowed root, which would WC-deny every subsequent tool spawn
        // until a manual `/cd`. Clamp it back to the primary workdir (`None`)
        // when that happens, regardless of harness mode.
        let launch_dir = state.rest.launch_dir.clone();
        state.rest.fg_mut().clamp_active_cwd(&launch_dir);
        // c2) Reindex the dir cache against the (possibly changed) workdirs.
        //     Spawns a background thread; non-blocking.
        let roots = state.rest.fg().session.as_ref().map(|s| s.workdirs());
        let dir_cache = state.rest.fg().dir_cache.clone();
        if let Some(r) = roots {
            crate::tool::dircache::reindex(r, dir_cache);
        }
        // c3) Linker: register changed workdirs on a background thread so
        //     blocking IPC never stalls the event loop. Only fires when the
        //     persisted workdirs actually differ from the snapshot taken
        //     before the session write AND the session save succeeded.
        //     Revision is allocated synchronously here (after the authoritative
        //     save) so the background worker carries a deterministic revision
        //     that the daemon uses to reject stale out-of-order registrations.
        #[cfg(feature = "linker")]
        {
            let new_workdirs = state
                .rest
                .fg()
                .session
                .as_ref()
                .map(|s| s.workdirs())
                .unwrap_or_default();
            if new_workdirs != old_workdirs {
                let session_id = state.rest.fg().id.clone();
                let revision = crate::linker::client::next_registration_revision(&session_id);
                std::thread::Builder::new()
                    .name("linker-register".to_string())
                    .spawn(move || {
                        let _ = crate::linker::client::ensure_and_register_with_revision(
                            &new_workdirs,
                            &session_id,
                            revision,
                        );
                    })
                    .ok();
            }
        }
        // d) Rename LAST, and only when the name actually changed and is
        //    non-empty. Doing it last means a rename failure can't lose the
        //    other drafts (they're already saved above).
        let needs_rename = state
            .rest
            .fg()
            .session
            .as_ref()
            .map(|s| !name.trim().is_empty() && name.trim() != s.name)
            .unwrap_or(false);
        if needs_rename {
            if let Some(sess) = state.rest.fg_mut().session.as_mut() {
                if let Err(e) = store::rename_session(sess, name.trim()) {
                    state.rest.fg_mut().status = format!("rename failed: {e}");
                }
            }
        }
        // e) No client rebuild: creds/model/provider are read per-call via
        //    `resolve_role`, so the existing keyless Arc serves the new
        //    settings on the next request. (This also keeps the cache-stable
        //    plan_word intact across a settings save.)
        // f) Brief status line flash when switching internet mode (shared
        //    helper so the Full-needs-install line matches the `/internet`
        //    and Ctrl+E paths exactly).  Only fires when the mode actually
        //    changed; it resets to "ready" on the next action.
        crate::app::runtime::commands::internet::flash_internet_feedback(
            state,
            old_internet,
            internet_mode,
        );
        // g) Apply mouse-capture mode change immediately (touch/desktop
        //    live-switch without restart).
        crate::app::runtime::actions::apply_mouse_capture(mouse_capture);
        if let Some(note) = numeric_note {
            state.rest.fg_mut().status = note;
        }
        // Write the values actually saved back into the drafts so an invalid
        // entry does not linger (the dashboard would project a wrong value and
        // every later save would repeat the note).
        if let (Some((turns, out)), Mode::Settings(s)) = (numeric_draft_values, state.mode_mut()) {
            s.subagent_max_turns = turns;
            s.max_output_tokens = out;
            if let Some(heavy) = heavy_draft_value {
                s.heavy_slots = heavy;
            }
        }
    }
    if let Mode::Settings(s) = state.mode_mut() {
        s.clean_fingerprint = s.fingerprint();
    }
    Ok(())
}

/// Handle `Action::SaveEffort`: persist the chosen effort level and return to
/// Chat. No client rebuild: effort is resolved per-call.
pub(super) fn handle_save_effort(choice: String, state: &mut AppState) -> Result<()> {
    // Store the chosen effort ("default" → empty = model default) and
    // persist. No client rebuild: effort is now resolved per-call (it flows
    // only into the streaming path via the Main route's `effort`), so the
    // existing keyless client applies the new directive on the next request
    // WITHOUT busting its cache-stable plan_word.
    let effort = if choice == "default" {
        String::new()
    } else {
        choice
    };
    if let Some(sess) = state.rest.fg_mut().session.as_mut() {
        sess.settings.effort = effort.clone();
        if let Err(e) = sess.save() {
            state.rest.fg_mut().status = format!("error: {e}");
        }
    }
    let label = if effort.is_empty() {
        "default"
    } else {
        &effort
    };
    state.rest.fg_mut().status = format!("effort: {label}");
    *state.mode_mut() = Mode::Chat;
    Ok(())
}

/// Handle `Action::FetchModelEndpoints`: spawn a background task to fetch the
/// per-model provider endpoints from the OpenRouter catalogue API.
pub(super) fn handle_fetch_model_endpoints(
    model_id: String,
    state: &mut AppState,
    client: &mut Option<Arc<OpenRouterClient>>,
    handle: &tokio::runtime::Handle,
) -> Result<()> {
    // Spawn the per-model provider-endpoints fetch on a background task
    // (mirrors the advisory prompt-classifier spawn in `Action::Submit`):
    // open a fresh channel, stash its receiver (replacing any in-flight
    // older fetch — dropping that receiver is the desired stale-cancel),
    // and send one EndpointsLoaded / EndpointsError when the request
    // resolves. The drain in `run_loop` folds it into the modal.
    //
    // Endpoints-API gate: `list_model_endpoints` is an OpenRouter-only GET,
    // and only an OpenAI-compatible provider has it (an Anthropic-typed
    // provider has no equivalent catalogue endpoint). When the modal's
    // SELECTED provider isn't an OpenRouter OpenAI-compatible one, don't
    // fire a doomed request: resolve the modal to an EMPTY endpoints list
    // (the view renders "no providers found" / Auto-only routing) and clear
    // loading. This keeps non-OpenRouter + Anthropic providers from
    // spinning on a request that would 404/400.
    if !matches!(state.mode(), Mode::Settings(s) if s.mm_provider_has_endpoints_api()) {
        if let Mode::Settings(s) = state.mode_mut() {
            if let Some(m) = s.model_modal.as_mut() {
                m.endpoints = Some(Vec::new());
                m.endpoints_loading = false;
            }
        }
        return Ok(());
    }
    // No client, or no connection for the modal's OWN provider → nothing
    // to fetch against; clear the loading flag so the UI doesn't spin.
    // The endpoints GET must go against the EDITED MODEL's provider
    // connection (OpenRouter), NOT the Main role's connection (which may
    // be on a completely different provider). Pull (endpoint, api_key)
    // from `mm_provider_conn` and MOVE the owned Strings into the task
    // (no borrow of `state` crosses the spawn boundary).
    let (provider_conn, oauth_uuid) = if let Mode::Settings(s) = state.mode() {
        (s.mm_provider_conn(), s.mm_provider_oauth_uuid())
    } else {
        (None, String::new())
    };
    let (Some(c), Some((endpoint, api_key))) = (client.as_ref(), provider_conn) else {
        if let Mode::Settings(s) = state.mode_mut() {
            if let Some(m) = s.model_modal.as_mut() {
                m.endpoints_loading = false;
            }
        }
        return Ok(());
    };
    if endpoint.trim().is_empty() {
        if let Mode::Settings(s) = state.mode_mut() {
            if let Some(m) = s.model_modal.as_mut() {
                m.endpoints_loading = false;
            }
        }
        return Ok(());
    }
    let c = Arc::clone(c);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    state.rest.endpoints_rx = Some(rx);
    handle.spawn(async move {
        // A dropped receiver (modal closed / a newer fetch superseded
        // this one) makes the send a no-op — same contract as the
        // streaming + harness channels.
        let conn = crate::service::openrouter::Conn {
            endpoint: &endpoint,
            api_key: &api_key,
            // Endpoints fetch is OpenAI-compatible. `oauth_uuid` is threaded through
            // so an OAuth-backed catalogue refreshes its bearer via `fresh_key`;
            // empty for a static-key provider. `account_id` stays empty — a
            // catalogue GET needs no org header.
            api_type: crate::model::app_config::ApiType::OpenAiCompatible,
            account_id: "",
            oauth_uuid: &oauth_uuid,
            // Catalogue GET, never koma-free — no X-Koma header needed.
            install_id: "",
        };
        let _ = match c.list_model_endpoints(conn, &model_id).await {
            Ok(eps) => tx.send(crate::service::StreamEvent::EndpointsLoaded {
                model_id,
                endpoints: eps,
            }),
            Err(e) => tx.send(crate::service::StreamEvent::EndpointsError {
                model_id,
                error: e.to_string(),
            }),
        };
    });
    Ok(())
}

/// One binding transition for keyboard and direct provider chooser activation.
pub(crate) fn choose_model_provider(
    s: &mut crate::app::mode::SettingsState,
    rest: &mut crate::app::state::AppStateRest,
    index: usize,
) {
    s.mm_choose_provider(index);
    if let Some((ep, key)) = s.mm_provider_conn() {
        rest.request_catalogue(&ep, &key, &s.mm_provider_oauth_uuid());
    }
}

#[cfg(test)]
mod numeric_tests {
    use super::resolve_numeric;

    #[test]
    fn valid_draft_is_used_and_clamped() {
        assert_eq!(resolve_numeric("Max turns", "42", 7, 1, u32::MAX, 500), (42, None));
        assert_eq!(resolve_numeric("Max turns", "0", 7, 1, u32::MAX, 500).0, 1);
        assert_eq!(resolve_numeric("Max out tokens", "9999999", 0, 0, 1_000_000, 0).0, 1_000_000);
    }

    #[test]
    fn invalid_draft_keeps_previous_with_note() {
        let (v, note) = resolve_numeric("Max turns", "", 77, 1, u32::MAX, 500);
        assert_eq!(v, 77);
        assert_eq!(note.as_deref(), Some("Max turns must be a number; kept 77"));
        let (v, note) = resolve_numeric("Max out tokens", "abc", 4096, 0, 1_000_000, 0);
        assert_eq!(v, 4096);
        assert_eq!(note.as_deref(), Some("Max out tokens must be a number; kept 4096"));
    }

    #[test]
    fn invalid_turns_without_previous_falls_back_to_500() {
        assert_eq!(resolve_numeric("Max turns", "x", 0, 1, u32::MAX, 500).0, 500);
    }

    #[test]
    fn invalid_draft_is_replaced_by_kept_value_and_second_save_is_quiet() {
        use super::apply_numeric_drafts;
        let mut settings = crate::model::settings::Settings {
            subagent_max_turns: 77,
            max_output_tokens: 4096,
            ..Default::default()
        };
        let (turns, out, note) = apply_numeric_drafts(&mut settings, "", "abc");
        assert_eq!((turns.as_str(), out.as_str()), ("77", "4096"));
        assert!(note.is_some());
        // Drafts now read the kept values, which is what the projection parses.
        assert_eq!(turns.parse::<u32>().unwrap_or(500), 77);
        assert_eq!(out.parse::<u32>().unwrap_or(0), 4096);
        // A later save of an unrelated field re-submits the written-back drafts.
        let (_, _, note) = apply_numeric_drafts(&mut settings, &turns, &out);
        assert_eq!(note, None);
        assert_eq!(settings.subagent_max_turns, 77);
    }

    #[test]
    fn heavy_slots_draft_keeps_previous_on_empty_zero_and_invalid() {
        use super::resolve_heavy_slots;
        // Empty, 0 and garbage keep the previous override and note it.
        for draft in ["", "   ", "0", "00", "abc", "1.5", "-3"] {
            let (value, note) = resolve_heavy_slots(draft, Some(4));
            assert_eq!(value, Some(4), "{draft:?}");
            assert!(note.is_some(), "{draft:?}");
        }
        // With nothing saved, an invalid draft stays unset.
        assert_eq!(resolve_heavy_slots("", None).0, None);
        assert_eq!(resolve_heavy_slots("0", None).0, None);
        assert_eq!(resolve_heavy_slots("abc", None).0, None);
        // A stored 0 reads as unset previous.
        assert_eq!(resolve_heavy_slots("", Some(0)).0, None);
    }

    #[test]
    fn heavy_slots_draft_accepts_any_positive_value_uncapped() {
        use super::resolve_heavy_slots;
        assert_eq!(resolve_heavy_slots("1", None), (Some(1), None));
        assert_eq!(resolve_heavy_slots(" 100000 ", Some(4)), (Some(100_000), None));
        assert_eq!(resolve_heavy_slots("4294967295", None), (Some(u32::MAX), None));
        // `auto` is the one explicit clear gesture: back to env/auto.
        assert_eq!(resolve_heavy_slots("auto", Some(4)), (None, None));
        assert_eq!(resolve_heavy_slots("AUTO", Some(4)), (None, None));
    }
}
