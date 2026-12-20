//! Dual-rail short-send: deterministic archive index plus a bounded live tail.
//! Only the outgoing request is shaped. Original messages and the visible
//! conversation are preserved; SQLite stores derived search/boundary metadata.
//! In the main chat a background model call (`fold`) summarizes older history;
//! the deterministic trim is the fallback when that call fails.

pub(crate) mod budget;
mod fold;
mod frame;
mod goal;
mod recovery;
pub(crate) mod tokenizer;
mod window;

pub use fold::FoldLane;
pub(crate) use fold::{prepare, Outgoing, Readiness, Writer};
pub use frame::retain_latest_computer_frame;
pub use goal::GoalWire;
pub use goal::{load_mission_snap, refresh_goal_state, wipe_chat_doctrine};
pub use window::shape;
pub(crate) use window::{archive_ids, shape_live, LiveSend, Trim};

/// Shared conservative fallback for callers without the exact tool schema set.
#[allow(dead_code)]
pub(crate) fn estimate_prompt_tokens_for_max_clamp(
    history: &[crate::dto::chat::ChatMessage],
) -> u64 {
    estimate_prompt_tokens_for_max_clamp_kind(history, tokenizer::Kind::O200k)
}

/// Same fallback, counted with `kind`'s tokenizer for a known route.
pub(crate) fn estimate_prompt_tokens_for_max_clamp_kind(
    history: &[crate::dto::chat::ChatMessage],
    kind: tokenizer::Kind,
) -> u64 {
    budget::prompt_tokens_kind(history, 12_000, kind)
}

#[cfg(test)]
mod tests;
