//! History windowing for `history_window` clients (`ClientSync::history_window`).
//!
//! Pure range selectors over a session's committed messages:
//!
//! - [`tail_start`] picks the tail window a full snapshot carries.
//! - [`page_range`] picks the range a [`crate::ipc::proto::ClientRequest::GetHistory`]
//!   returns.
//! - [`window_snapshot`] builds the windowed wire copy of a full baseline snapshot
//!   without cloning the history it cuts.
//!
//! Sizes follow the terminal's own budget (`src-term/src/history.ts` `messageSize`):
//! content + reasoning + tool-call names and arguments + 256 per attachment.

use std::collections::HashMap;
use std::ops::Range;

use crate::dto::chat::{ChatMessage, Role};
use crate::ipc::proto::{HistoryWindow, StateSnapshot};

/// A `GetHistory` page carries at most this many messages...
pub const PAGE_MAX_MESSAGES: usize = 2000;
/// ...and at most this many bytes (always at least one message).
pub const PAGE_MAX_BYTES: usize = 4 * 1024 * 1024;

/// The budget size of one message.
pub fn message_size(m: &ChatMessage) -> usize {
    m.content.len()
        + m.reasoning.as_ref().map_or(0, String::len)
        + m.attachments.len() * 256
        + m.tool_calls
            .iter()
            .flatten()
            .map(|c| c.function.name.len() + c.function.arguments.len())
            .sum::<usize>()
}

fn is_tool(m: &ChatMessage) -> bool {
    m.role == Role::Tool
}

/// Walk back from `end` (exclusive) while the kept range stays within `max_messages`
/// and `max_bytes`, keeping at least one message when `end > 0`. Returns the start.
fn walk_back(msgs: &[ChatMessage], end: usize, max_messages: usize, max_bytes: usize) -> usize {
    let mut start = end;
    let mut bytes = 0usize;
    while start > 0 {
        let size = message_size(&msgs[start - 1]);
        let kept = end - start;
        if kept >= max_messages || (kept > 0 && bytes.saturating_add(size) > max_bytes) {
            break;
        }
        bytes = bytes.saturating_add(size);
        start -= 1;
    }
    start
}

/// The nearest index at or before `start` whose message is not a tool result, or
/// `start` itself when every earlier message is one.
fn back_to_non_tool(msgs: &[ChatMessage], start: usize) -> usize {
    let mut s = start;
    while s < msgs.len() && s > 0 && is_tool(&msgs[s]) {
        s -= 1;
    }
    if s < msgs.len() && is_tool(&msgs[s]) {
        start
    } else {
        s
    }
}

/// Absolute start of the tail window of `msgs`: the longest suffix with at most
/// `window.tail_messages` messages and `window.tail_bytes` bytes (at least one message
/// when any exist), moved FORWARD past leading tool results so the window never opens
/// on an orphaned result. When the suffix is only tool results, it extends BACKWARD
/// to the call that produced them instead.
pub fn tail_start(msgs: &[ChatMessage], window: HistoryWindow) -> usize {
    let w = window.clamped();
    let len = msgs.len();
    let start = walk_back(msgs, len, w.tail_messages, w.tail_bytes);
    let mut fwd = start;
    while fwd < len && is_tool(&msgs[fwd]) {
        fwd += 1;
    }
    if fwd < len {
        fwd
    } else {
        back_to_non_tool(msgs, start)
    }
}

/// The range a `GetHistory` page returns. `before: Some(i)` is the longest range ending
/// at `i` (exclusive), `after: Some(i)` the longest range starting at `i`; when neither
/// is set it is the newest page, and `before` wins when both are. Limits are clamped to
/// 1..=[`PAGE_MAX_MESSAGES`] messages and at most [`PAGE_MAX_BYTES`] bytes. A page holds
/// at least one message whenever one exists in the asked direction, and never starts on
/// a tool result when an earlier non-tool message exists (it extends backward past the
/// limits instead).
pub fn page_range(
    msgs: &[ChatMessage],
    before: Option<usize>,
    after: Option<usize>,
    max_messages: usize,
    max_bytes: usize,
) -> Range<usize> {
    let len = msgs.len();
    let max_messages = max_messages.clamp(1, PAGE_MAX_MESSAGES);
    let max_bytes = max_bytes.min(PAGE_MAX_BYTES);
    let (start, end) = match (before, after) {
        (None, Some(i)) => {
            let start = i.min(len);
            let mut end = start;
            let mut bytes = 0usize;
            while end < len {
                let size = message_size(&msgs[end]);
                let kept = end - start;
                if kept >= max_messages || (kept > 0 && bytes.saturating_add(size) > max_bytes) {
                    break;
                }
                bytes = bytes.saturating_add(size);
                end += 1;
            }
            (start, end)
        }
        (before, _) => {
            let end = before.unwrap_or(len).min(len);
            (walk_back(msgs, end, max_messages, max_bytes), end)
        }
    };
    if start < end {
        back_to_non_tool(msgs, start)..end
    } else {
        start..end
    }
}

/// The wire copy of full baseline `snap` for a `history_window` client: every session's
/// `messages` cut to its [`tail_start`] window (with `committed_reasoning` cut to the
/// same range), `messages_base` / `messages_total` set, and `history_epoch` from
/// `epoch_of(session_id)`. Only the kept tails are cloned: the full histories are moved
/// out of `snap` for the clone and moved back, so `snap` is unchanged on return.
pub fn window_snapshot(
    snap: &mut StateSnapshot,
    window: HistoryWindow,
    epoch_of: impl Fn(&str) -> u64,
) -> StateSnapshot {
    let held: Vec<_> = snap
        .sessions
        .iter_mut()
        .map(|s| {
            (
                std::mem::take(&mut s.messages),
                std::mem::take(&mut s.committed_reasoning),
            )
        })
        .collect();
    let mut wire = snap.clone();
    for ((full, sess), (messages, reasoning)) in
        snap.sessions.iter_mut().zip(&mut wire.sessions).zip(held)
    {
        let base = tail_start(&messages, window);
        sess.messages = messages[base..].to_vec();
        sess.committed_reasoning = reasoning.get(base..).map(<[_]>::to_vec).unwrap_or_default();
        sess.messages_base = base;
        sess.messages_total = messages.len();
        sess.history_epoch = epoch_of(&sess.id);
        full.messages = messages;
        full.committed_reasoning = reasoning;
    }
    wire
}

/// Per-connection history epochs (`HubClient::{epoch_seed, history_epochs}`): a session's
/// epoch starts at `seed` and goes up by one per rewrite.
pub fn epoch_of(seed: u64, epochs: &HashMap<String, u64>, session_id: &str) -> u64 {
    epochs.get(session_id).copied().unwrap_or(seed)
}

/// Bump `session_id`'s epoch (see [`epoch_of`]).
pub fn bump_epoch(seed: u64, epochs: &mut HashMap<String, u64>, session_id: &str) {
    let e = epochs.entry(session_id.to_string()).or_insert(seed);
    *e = e.wrapping_add(1).max(1);
}

/// A fresh epoch seed: the current unix time in microseconds (below 2^53, so a
/// JavaScript client reads it exactly), strictly increasing within this process by a
/// wide stride so two connections never share a seed or overlap after a few bumps.
pub fn new_epoch_seed() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    const STRIDE: u64 = 1 << 20;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
        .max(1);
    let mut prev = LAST.load(Ordering::Relaxed);
    loop {
        let seed = now.max(prev.saturating_add(STRIDE));
        match LAST.compare_exchange_weak(prev, seed, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return seed,
            Err(p) => prev = p,
        }
    }
}
