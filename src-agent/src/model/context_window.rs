//! The per-model "context window" setting ([`ModelEntry::context_window`]): the preset
//! choices the model forms offer, the label for a value, and the catalogue lookups that
//! prefill it. The web GUI mirrors the presets and labels in `lib/contextWindow.ts`.
//!
//! [`ModelEntry::context_window`]: crate::model::app_config::ModelEntry::context_window

use std::collections::BTreeMap;

use crate::dto::openrouter::ModelInfo;
use crate::service::openrouter::context_length_for;

/// Preset context windows, in tokens (decimal).
pub const PRESETS: [u64; 4] = [128_000, 256_000, 512_000, 1_000_000];

/// What a form says when Save is blocked on an unset window.
pub const REQUIRED: &str = "choose a context window";

/// Compact label for a window: `128k`, `200k`, `1M`.
pub fn label(tokens: u64) -> String {
    if tokens >= 1_000_000 && tokens.is_multiple_of(1_000_000) {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1_000 {
        format!("{}k", tokens / 1_000)
    } else {
        tokens.to_string()
    }
}

/// The choices a form offers, ascending: the presets plus any other value in `extra`
/// (the catalogue-reported window, the currently stored one).
pub fn choices(extra: &[Option<u64>]) -> Vec<u64> {
    let mut all = PRESETS.to_vec();
    all.extend(extra.iter().flatten().copied().filter(|n| *n > 0));
    all.sort_unstable();
    all.dedup();
    all
}

/// The choice after (`forward`) or before `current`, wrapping. An unset value starts
/// at the first (or last) choice.
pub fn step(choices: &[u64], current: Option<u64>, forward: bool) -> Option<u64> {
    let len = choices.len();
    if len == 0 {
        return current;
    }
    let next = match current.and_then(|c| choices.iter().position(|n| *n == c)) {
        Some(at) if forward => (at + 1) % len,
        Some(at) => (at + len - 1) % len,
        None if forward => 0,
        None => len - 1,
    };
    Some(choices[next])
}

/// Model id to reported window, for the ids `models` reports one for.
pub fn reported_windows(models: &[ModelInfo]) -> BTreeMap<String, u64> {
    models
        .iter()
        .filter_map(|m| {
            let window = context_length_for(std::slice::from_ref(m), &m.id)?;
            Some((m.id.clone(), window))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_presets_and_other_values() {
        let labels: Vec<String> = PRESETS.iter().map(|n| label(*n)).collect();
        assert_eq!(labels, ["128k", "256k", "512k", "1M"]);
        assert_eq!(label(200_000), "200k");
        assert_eq!(label(2_000_000), "2M");
        // Close to a preset, but never labelled as one.
        assert_eq!(label(1_048_576), "1048k");
        assert_eq!(label(131_072), "131k");
        assert_eq!(label(900), "900");
    }

    #[test]
    fn choices_add_other_values_once_in_order() {
        assert_eq!(choices(&[None, Some(0)]), PRESETS);
        assert_eq!(
            choices(&[Some(200_000), Some(128_000), Some(200_000)]),
            [128_000, 200_000, 256_000, 512_000, 1_000_000]
        );
    }

    #[test]
    fn step_wraps_and_starts_from_an_end_when_unset() {
        let all = choices(&[]);
        assert_eq!(step(&all, None, true), Some(128_000));
        assert_eq!(step(&all, None, false), Some(1_000_000));
        assert_eq!(step(&all, Some(128_000), true), Some(256_000));
        assert_eq!(step(&all, Some(1_000_000), true), Some(128_000));
        assert_eq!(step(&all, Some(128_000), false), Some(1_000_000));
        assert_eq!(step(&[], Some(5), true), Some(5));
    }

    #[test]
    fn reported_windows_skips_models_without_one() {
        let models: Vec<ModelInfo> = serde_json::from_value(serde_json::json!([
            {"id": "a", "context_length": 200000, "top_provider": {"context_length": 180000}},
            {"id": "b"},
        ]))
        .unwrap();
        assert_eq!(
            reported_windows(&models),
            BTreeMap::from([("a".to_string(), 180_000)])
        );
    }
}
