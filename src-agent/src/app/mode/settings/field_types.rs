//! [`SettingField`] enum, its label helper, and the field list for the General page.

/// A single editable/toggleable field within a settings category.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SettingField {
    ApiKey,
    Provider,
    Accent,
    /// Palette picker: arrow-cycles a named colour palette from
    /// [`crate::view::theme::PALETTES`]; replaces the Theme + Accent rows.
    Palette,
    Name,
    Workdir,
    /// Toggle: whether the project-awareness summary is generated/injected.
    AwarenessEnabled,
    /// Toggle: master switch for the safety harness ("Pass B").
    ClassifierEnabled,
    /// Text: extra allowed folders (comma-separated) for the workspace check.
    AllowedFolders,
    /// Toggle: master kill-switch for the short-send token saver.
    ShortSendEnabled,
    /// Toggle: whether bash/git_operator save filtered output logs to disk.
    BashSaving,
    /// Toggle: GUI Coding panel auto-save (debounced) for dirty editor tabs.
    CodingAutosave,
    /// Toggle: internet-access tier — `simple` (DDG in-process) vs `full`
    /// (scrapion Firefox subprocess, higher token usage).
    InternetMode,
    WebSearch,
    /// Toggle: mouse-capture mode — `auto` (touch detection) / `on` / `off`.
    MouseCapture,
    /// Numeric: max agentic turns per sub-agent (when agent def has no `steps`).
    SubagentMaxTurns,
    /// Numeric: requested reply limit (0 = 128k, bounded by model/context limits).
    MaxOutputTokens,
    /// Numeric: global override for how many `/ultra` heavy commands run at
    /// once (unset/empty in the draft falls back to env/auto; see
    /// `AppConfig::heavy_slots`). Appended LAST so existing General indices
    /// (the terminal's field parity) never renumber.
    HeavySlots,
}

impl SettingField {
    /// Human-readable label shown in the detail pane.
    pub fn label(self) -> &'static str {
        match self {
            SettingField::ApiKey => "API key",
            SettingField::Provider => "Provider",
            SettingField::Accent => "Accent",
            SettingField::Palette => "Theme",
            SettingField::Name => "Session name",
            SettingField::Workdir => "Workdir",
            SettingField::AwarenessEnabled => "Awareness",
            SettingField::ClassifierEnabled => "Harness",
            SettingField::AllowedFolders => "Allowed dirs",
            SettingField::ShortSendEnabled => "Short-send",
            SettingField::BashSaving => "Bash shorts",
            SettingField::CodingAutosave => "Coding autosave",
            SettingField::InternetMode => "Internet mode",
            SettingField::WebSearch => "Web search — global",
            SettingField::MouseCapture => "Mouse capture",
            SettingField::SubagentMaxTurns => "Max turns",
            SettingField::MaxOutputTokens => "Max out tokens",
            SettingField::HeavySlots => "Build slots",
        }
    }
}

/// The field list for the General page (session-level settings).
pub const GENERAL_FIELDS: &[SettingField] = &[
    SettingField::Name,
    SettingField::Workdir,
    SettingField::AwarenessEnabled,
    SettingField::ClassifierEnabled,
    SettingField::AllowedFolders,
    SettingField::ShortSendEnabled,
    SettingField::BashSaving,
    SettingField::CodingAutosave,
    SettingField::InternetMode,
    SettingField::WebSearch,
    SettingField::MouseCapture,
    SettingField::SubagentMaxTurns,
    SettingField::MaxOutputTokens,
    SettingField::HeavySlots,
];
