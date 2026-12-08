//! The global `/ultra` store: the per-preset `models.toml` and `minions.toml` that every ultra
//! room of every project reads (design §4.4-§4.6, §6).
//!
//! - [`preset_store`]: [`preset_store::PresetStore`], the cross-process lock, the revision check and the atomic
//!   write.
//! - [`layer`]: reading the two files into a registry (lenient, last good kept), the Plan rule
//!   and the live [`layer::UserSource`] a room polls.
//! - [`migrate`]: the one-time move of the `<data>/room` template into the security preset.
//!
//! The still-shipping secure room uses none of this: it keeps its session overlay.

pub mod layer;
pub mod migrate;
pub mod preset_store;

#[cfg(test)]
pub(crate) mod fixtures;
#[cfg(test)]
mod preset_tests;

/// The one canonical refusal for a ClaudeAI (Plan) choice (design §3.6, §3.9).
pub const PLAN_REFUSAL: &str =
    "ClaudeAI (Plan) isn't available in /ultra: it allows 2 sessions per machine, shared with your coding chat, too few for a team.";

/// What the picker says when the chat is on Plan and no other model is configured (§3.9).
pub fn no_default_refusal() -> String {
    format!("Pick a non-Plan model in the chat first (/model). {PLAN_REFUSAL}")
}
