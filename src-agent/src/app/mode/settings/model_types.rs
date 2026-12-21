//! Model-related types: [`ModelField`], [`ModelDraft`], [`ModelModal`],
//! [`RolePickerState`], [`ModelFilterMode`], and the [`filter_models`] omnisearch helper.

use super::provider_types::{new_uuid, ModelRole};

/// Scope filter for the models list display.
///
/// Controls which model entries are shown in the table. Cycled with Left/Right
/// when focus is on the Models Select screen. Does not affect persistence.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModelFilterMode {
    All,
    Local,
    Global,
}

impl ModelFilterMode {
    /// Does a model with the given `session_only` flag pass this filter?
    pub fn matches(self, session_only: bool) -> bool {
        match self {
            Self::All => true,
            Self::Local => session_only,
            Self::Global => !session_only,
        }
    }
}

/// Number of fixed control slots before the data rows in the models list:
/// 0=add global, 1=add local, 2=filter all, 3=filter local, 4=filter global.
///
/// Single source of truth used by BOTH input dispatch and the view renderer.
pub const MODEL_CTRL_SLOTS: usize = 5;

/// Which logical element the `model_sel` index points at in the Models Select
/// screen. Used by both the daemon input handler and the client renderer to
/// guarantee they agree on the slot layout.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModelRowSel {
    AddGlobal,
    AddLocal,
    FilterAll,
    FilterLocal,
    FilterGlobal,
    /// Real index into `SettingsState::models`.
    Data(usize),
}

/// A single navigable field within the add/edit-model modal.
///
/// The concrete field SET is computed at runtime by
/// [`SettingsState::model_modal_fields`] because two fields are conditional:
/// `Route` appears only for an OpenRouter provider with a model selected, and
/// `Role` appears only in EDIT mode. The modal's `field` index addresses into
/// that computed `Vec<ModelField>`, so there are no hardcoded layout indices.
///
/// The save scope (global vs session-local) is now determined by which add
/// button opened the modal (`session_only` on `ModelModal`), not by a separate
/// `SaveSession` button — so there is only one `Save` button in the modal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModelField {
    Name,
    Provider,
    Model,
    Route,
    Context,
    Role,
    Save,
    Cancel,
}

/// State for the role multi-select picker overlay (model EDIT modal).
///
/// A bordered checkbox modal mirroring the `/agents` tool picker, but simpler:
/// the option set is fixed ([`ModelRole::ALL`], 5 entries) so there is NO text
/// filter. Opened from the model modal's Role field (Enter); closed by Enter
/// (confirm → write `selected_roles()` back into `ModelModal::roles`) or Esc
/// (cancel → discard). `checked` is parallel to `ModelRole::ALL`.
#[derive(Clone, Debug)]
pub struct RolePickerState {
    /// Parallel to [`ModelRole::ALL`]; `true` = this role is currently checked.
    pub checked: Vec<bool>,
    /// Highlighted row, in `0..options().len()`.
    pub cursor: usize,
    /// Whether cyber roles are offered. False in a plain coding session.
    pub security_enabled: bool,
}

impl RolePickerState {
    /// The roles this picker is currently offering. Indices into this are what
    /// `cursor` and `checked` address; the caller passes the same list to both.
    #[must_use]
    pub fn options(security_enabled: bool) -> Vec<ModelRole> {
        ModelRole::visible(security_enabled)
    }

    /// Seed the checkbox state from the model's current `roles`: each option is
    /// pre-checked when its [`ModelRole`] appears in `roles`.
    pub fn from_roles(roles: &[ModelRole], security_enabled: bool) -> Self {
        let checked: Vec<bool> = Self::options(security_enabled)
            .iter()
            .map(|r| roles.contains(r))
            .collect();
        Self {
            checked,
            cursor: 0,
            security_enabled,
        }
    }

    /// Move the cursor up (clamps at 0).
    pub fn up(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    /// Move the cursor down (clamps at the last role).
    pub fn down(&mut self) {
        if self.cursor + 1 < self.checked.len() {
            self.cursor += 1;
        }
    }

    /// Flip the checked state of the role under the cursor.
    pub fn toggle(&mut self) {
        if self.checked.is_empty() {
            return;
        }
        let i = self.cursor.min(self.checked.len() - 1);
        self.checked[i] = !self.checked[i];
    }

    /// The checked roles, in [`ModelRole::ALL`] order.
    pub fn selected_roles(&self) -> Vec<ModelRole> {
        Self::options(self.security_enabled)
            .into_iter()
            .zip(self.checked.iter())
            .filter(|(_, &c)| c)
            .map(|(r, _)| r)
            .collect()
    }
}

/// One model entry stored in-memory (stub only, not persisted). Maps a custom
/// display name to a concrete `model_id`, served by the API provider at
/// `provider_idx` in [`SettingsState::providers`].
#[derive(Clone, Debug)]
pub struct ModelDraft {
    /// Persisted identity (matches the `ModelEntry` uuid). Minted on create;
    /// preserved on edit so a saved model keeps its catalogue identity.
    pub uuid: String,
    /// Custom display name shown in the models table.
    pub name: String,
    /// Concrete model identifier, e.g. `"openai/gpt-4o-mini"`.
    pub model_id: String,
    /// Index into the merged providers-then-oauth cycle used by the model modal.
    /// Convenience for UI navigation only — the authoritative binding is
    /// [`Self::provider_uuid`]. A dangling / unknown provider loads as `0` for
    /// display but must NEVER be written back as `providers[0]` on save; save
    /// prefers `provider_uuid` when the index no longer resolves.
    pub provider_idx: usize,
    /// Authoritative provider / OAuth-connection uuid this model is bound to.
    /// Loaded from [`crate::model::app_config::ModelEntry::provider_uuid`] and
    /// re-synced whenever the modal changes `provider_idx`. Carried through the
    /// load→save round-trip so Esc/save cannot silently rebind an OAuth model
    /// onto `providers[0]` (historically koma free) when the positional index
    /// is stale or unresolved.
    pub provider_uuid: String,
    /// Role slots assigned to this model; empty = unassigned. A model may hold
    /// several roles (each role is globally unique across models).
    pub roles: Vec<ModelRole>,
    /// Pinned upstream provider for OpenRouter routing: the chosen endpoint's
    /// provider name. `None` = Auto (let OpenRouter route). Only meaningful for
    /// OpenRouter-served models; ignored for other providers.
    pub route: Option<String>,
    /// Context window in tokens (mirrors
    /// [`crate::model::app_config::ModelEntry::context_window`]); `None` = unset.
    pub context_window: Option<u64>,
    /// `true` = saved for this session only (not persisted globally);
    /// `false` = global scope.
    pub session_only: bool,
    /// For a session-local override CLONED from a global entry, the `uuid` of that
    /// global (mirrors [`crate::model::app_config::ModelEntry::source_uuid`]).
    /// Threaded through the TUI /settings load→save round-trip (map_entry→to_entry)
    /// so saving an unrelated setting never wipes the GUI picker's exact-identity
    /// match. `None` for a directly-authored entry; a modal edit re-authors it to
    /// `None` (the modal has no clone-source concept).
    pub source_uuid: Option<String>,
}

/// State for the "Add / Edit model" modal overlay.
///
/// When the chosen provider is OpenRouter and the Model field is focused, the
/// modal hosts a live omnisearch over the cached model catalogue (`query` +
/// `result_sel`). Selecting/opening an OpenRouter model arms the `endpoints*`
/// fields: a background fetch loads the model's provider endpoints, which the
/// view renders as a read-only providers list (price + uptime per provider).
///
/// The field layout is computed (never hardcoded): `field` indexes into the
/// `Vec<ModelField>` returned by [`SettingsState::model_modal_fields`]. The base
/// run is `Name, Provider, Model`; a `Route` field is inserted (OpenRouter +
/// model selected), then `Context`, `Role`; `Save, Cancel` always close the list. Resolve the focused field with
/// [`SettingsState::mm_current_field`] instead of comparing raw indices.
#[derive(Clone, Debug)]
pub struct ModelModal {
    /// `Some(i)` = editing `models[i]`; `None` = adding a new entry.
    pub editing_idx: Option<usize>,
    /// Persisted identity carried through the modal: minted fresh in
    /// [`Self::new_add`], cloned from the edited draft on edit-open, and written
    /// back onto the saved [`ModelDraft`]. Empty falls back to a freshly minted
    /// uuid on save.
    pub uuid: String,
    /// Draft custom display name.
    pub name: String,
    /// Index into [`SettingsState::providers`] (which provider serves the model).
    pub provider_idx: usize,
    /// Draft concrete model id.
    pub model_id: String,
    /// Active field index (see layout comment above).
    pub field: usize,
    /// Draft role assignments; empty = unassigned. A model may hold several
    /// roles. Only editable in EDIT mode, via the Role checkbox picker overlay
    /// (the committed value — the picker writes its selection back here on OK).
    pub roles: Vec<ModelRole>,
    /// When `Some`, the Role checkbox picker overlay is open over this modal.
    /// All key input routes to the picker; the modal underneath is frozen until
    /// it confirms (Enter → commit into `roles`) or cancels (Esc → discard).
    pub role_picker: Option<RolePickerState>,
    /// Model omnisearch query (used when provider is OpenRouter and the Model
    /// field is focused).
    pub query: String,
    /// Highlighted row in the omnisearch results list.
    pub result_sel: usize,
    /// Pinned upstream provider for OpenRouter routing: the chosen endpoint's
    /// provider name. `None` = Auto (let OpenRouter route). Mirrors
    /// [`ModelDraft::route`]; committed into the draft on save.
    pub route: Option<String>,
    /// Cursor into the Route options list (0 = Auto; 1..=N index `endpoints`).
    pub route_sel: usize,
    /// Draft context window in tokens; the form cannot be saved while `None`.
    pub context_window: Option<u64>,
    /// The window the catalogue reported for the picked model (or the one the edited
    /// entry already stored), offered alongside the presets.
    pub context_reported: Option<u64>,
    // --- endpoints area: per-model provider list (display only) ---
    /// Fetched per-model provider endpoints. `None` until a fetch resolves;
    /// `Some(vec)` once loaded (an empty vec means "no providers found", also
    /// used to resolve a failed fetch). Rendered by `draw_model_modal`.
    pub endpoints: Option<Vec<crate::dto::openrouter::ModelEndpoint>>,
    /// `true` while the endpoints fetch is in flight (the view shows "loading
    /// providers…"); cleared when the fetch resolves.
    pub endpoints_loading: bool,
    /// The model id the in-flight / cached `endpoints` belong to. Used as a
    /// stale-guard in the drain so a rapid re-selection can't show a previous
    /// model's providers.
    pub endpoints_for: Option<String>,
    /// Scope chosen at add time (or inherited from the edited draft): `false` =
    /// global, `true` = session-local. The single Save button reads this to
    /// determine the persistence scope (set by which add button opened the modal).
    pub session_only: bool,
}

impl ModelModal {
    /// Blank ADD-mode modal targeting provider `provider_idx`.
    ///
    /// `session_only` pre-selects the save scope: `false` = global (opened via
    /// `[+add global]`), `true` = session-local (opened via `[+add local]`).
    /// Mints a fresh uuid so a model added in this session has a stable identity
    /// before save.
    pub fn new_add(provider_idx: usize, session_only: bool) -> Self {
        Self {
            editing_idx: None,
            uuid: new_uuid(),
            name: String::new(),
            provider_idx,
            model_id: String::new(),
            field: 0,
            roles: Vec::new(),
            role_picker: None,
            query: String::new(),
            result_sel: 0,
            route: None,
            route_sel: 0,
            context_window: None,
            context_reported: None,
            endpoints: None,
            endpoints_loading: false,
            endpoints_for: None,
            session_only,
        }
    }
}

/// Filter the cached model catalogue by a (case-insensitive) substring match on
/// the model `id` or its human-readable `name`, returning up to 50 catalogue
/// indices. Used to drive the modal's model omnisearch.
pub fn filter_models(cache: &[crate::dto::openrouter::ModelInfo], query: &str) -> Vec<usize> {
    let q = query.to_lowercase();
    cache
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            m.id.to_lowercase().contains(&q)
                || m.name
                    .as_deref()
                    .map(|n| n.to_lowercase().contains(&q))
                    .unwrap_or(false)
        })
        .map(|(i, _)| i)
        .take(50)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cyber_roles_are_hidden_while_security_is_off() {
        let off = ModelRole::visible(false);
        assert!(!off.iter().any(|r| r.is_cyber()), "{off:?}");
        assert_eq!(off.len(), 5);
    }

    #[test]
    fn cyber_roles_appear_when_security_is_on() {
        let on = ModelRole::visible(true);
        assert_eq!(on.len(), 8);
        assert!(on.iter().any(|r| matches!(r, ModelRole::CyberRed)));
    }

    #[test]
    fn the_picker_options_follow_the_mode() {
        assert_eq!(RolePickerState::options(false).len(), 5);
        assert_eq!(RolePickerState::options(true).len(), 8);
    }

    #[test]
    fn checked_is_parallel_to_the_options_offered() {
        let p = RolePickerState::from_roles(&[ModelRole::Main], false);
        assert_eq!(p.checked.len(), RolePickerState::options(false).len());
    }

    #[test]
    fn a_hidden_role_stays_checked_and_comes_back() {
        // Selection is not lost when the mode hides it: toggling security back on
        // must restore the assignment rather than silently dropping it.
        let mut p = RolePickerState::from_roles(&[ModelRole::CyberRed], true);
        let idx = RolePickerState::options(true)
            .iter()
            .position(|r| *r == ModelRole::CyberRed)
            .expect("present");
        assert!(p.checked[idx]);
        // Turn it off and back on without toggling.
        let mut off = RolePickerState::from_roles(&[ModelRole::CyberRed], false);
        assert!(off.selected_roles().is_empty());
        p.cursor = 0;
        assert!(p.checked[idx]);
        off.cursor = 0;
    }

    #[test]
    fn toggle_on_an_empty_option_list_is_safe() {
        let mut p = RolePickerState::from_roles(&[], false);
        p.checked.clear();
        p.toggle();
    }

    #[test]
    fn selected_roles_round_trips() {
        let p = RolePickerState::from_roles(&[ModelRole::Main, ModelRole::CyberBlue], true);
        let got = p.selected_roles();
        assert!(got.contains(&ModelRole::Main));
        assert!(got.contains(&ModelRole::CyberBlue));
    }
}
