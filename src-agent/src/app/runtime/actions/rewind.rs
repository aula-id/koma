//! Action handlers for the message-rewind picker (double-Esc "edit a previous
//! message"): open the picker, cancel it, and select an entry.

use anyhow::Result;

use crate::app::mode::{Mode, RewindState};
use crate::app::runtime::shortsend::archive_ids;
use crate::app::runtime::stream::abort_current;
use crate::app::state::AppState;
use crate::dto::chat::Role;
use crate::model::msglog;
use crate::model::msglog::drss::Index;

/// Handle `Action::OpenRewind`: build the picker from the active conversation's
/// user messages and swap into `Mode::MessageRewind`.
///
/// A no-op (status note only) when there is no active session or the
/// conversation has no prior user message — there is nothing to rewind to.
pub(super) fn handle_open_rewind(state: &mut AppState) -> Result<()> {
    let rewind = state
        .rest
        .fg()
        .session
        .as_ref()
        .and_then(|s| RewindState::from_messages(s.conversation.messages()));
    match rewind {
        Some(rw) => {
            *state.mode_mut() = Mode::MessageRewind(Box::new(rw));
        }
        None => {
            state.rest.fg_mut().status = "nothing to edit".into();
        }
    }
    Ok(())
}

/// Handle `Action::RewindCancel`: discard the picker and return to Chat. The
/// conversation is untouched, so just swap the mode back.
pub(super) fn handle_rewind_cancel(state: &mut AppState) -> Result<()> {
    *state.mode_mut() = Mode::Chat;
    Ok(())
}

/// Handle `Action::RewindToMessage(idx)`: rewind the conversation to JUST BEFORE
/// the selected user message and load its text into the composer for editing.
///
/// `idx` is the vec position of the chosen user message in
/// `Conversation::messages()` (resolved by the picker). The flow:
///
/// 1. Defensively abort any in-flight stream — a rewind while `waiting` would
///    otherwise leave a live task appending onto a history we just cut.
/// 2. Snapshot the selected message's text (before the cut) and resolve the
///    sqlite cut id (see the archive note below) while the message is still live.
/// 3. `truncate_to_before_index(idx)` drops that message and everything after it
///    from the live `Conversation` (and, via `save()`, from `messages.json`).
/// 4. Cap the append-only sqlite archive at the same boundary so the short-send
///    reshaper can never resurrect a rewound message — see the wrinkle note.
/// 5. Load the snapshot into the composer (caret to end), clearing history-recall
///    and palette state, then return to `Mode::Chat`. The message is NOT re-sent:
///    the user edits it and presses Enter to resend from this point.
///
/// THE RESURRECTION WRINKLE. `Session::load` reads only `messages.json` (it never
/// rebuilds from the append-only sqlite log), so a reload after the cut is already
/// safe. The one remaining vector is short-send `shape`, which rehydrates archived
/// blobs whose `msg_id <= summary.covers_up_to` into the wire payload. If a rewound
/// message's blob is still in the archive AND its id is `<= covers_up_to`, it could
/// resurface on the wire even though it's gone from the live conversation. To close
/// that, step 4 calls `msglog::truncate_after(cut_id)`, which deletes the archived
/// `messages`/`blobs` rows `>= cut_id` and rewinds the summary watermark — the ONE
/// place the otherwise append-only archive is pruned. `cut_id` is the sqlite id of
/// the selected user turn, resolved by CONTENT: the live body (messages excluding
/// the leading system row) is fingerprinted against the DRSS archive index via
/// `archive_ids`, the same 1:1 alignment `shape`/`survey` use, so the body
/// position of the selected turn maps to its archive row. An ordinal mapping
/// would be wrong after `/clear` (the live chat restarts at ordinal 0 while the
/// archive still holds pre-clear rows) or `/compact` (the live chat is rewritten),
/// and would delete history that should survive. Accepted limitation: identical
/// repeated user turns can resolve to the wrong occurrence. A missing id
/// (index load fails, or no content match — archive out of sync / disabled)
/// just skips the cap — the reload + watermark rails already prevent
/// resurrection on their own.
pub(super) fn handle_rewind_to_message(idx: usize, state: &mut AppState) -> Result<()> {
    // 1. Fully cancel any in-flight turn so nothing can resume onto the cut history.
    //    `abort_current` now tears down the WHOLE round (stream + approval +
    //    deferred-tool + sub-agent + classifier lanes), not just the stream task —
    //    otherwise a risky call parked on the classifier (or a deferred tool / a
    //    delegated sub-agent) could land its result AFTER the rewind and
    //    execute/append against the truncated conversation.
    if state.rest.fg().waiting {
        abort_current(&mut state.rest);
        state.rest.fg_mut().waiting = false;
    }
    // 2-5. The post-selection core (snapshot → resolve cut id → truncate live +
    //       sqlite → load composer) is shared with the early-Esc auto-rewind.
    rewind_to_vec_index(state, idx)
}

/// The reusable post-selection core of the rewind flow: cut the conversation to
/// JUST BEFORE the message at vec index `idx` and load its text into the composer
/// for editing. Shared by [`handle_rewind_to_message`] (the picker's Enter) and by
/// [`super::chat::handle_interrupt_rewind`] (early-Esc auto-rewind).
///
/// Does NOT abort any in-flight stream — the caller owns that (the picker aborts
/// beforehand; the early-Esc path already interrupted). Steps:
///
/// 1. Snapshot the selected message's text and resolve the sqlite cut id while the
///    message is still live. A missing session, or an `idx` that isn't a user turn,
///    is a clean no-op: just return to `Mode::Chat`.
/// 2. `truncate_to_before_index(idx)` drops that message and everything after it
///    from the live `Conversation` (and, via `save()`, from `messages.json`).
/// 3. Cap the append-only sqlite archive at the same boundary so the short-send
///    reshaper can never resurrect a rewound message (see the wrinkle note on
///    [`handle_rewind_to_message`]).
/// 4. Load the snapshot into the composer (caret to end), clearing history-recall
///    and palette state, then return to `Mode::Chat`. The message is NOT re-sent.
pub(super) fn rewind_to_vec_index(state: &mut AppState, idx: usize) -> Result<()> {
    let Some(sess) = state.rest.fg_mut().session.as_mut() else {
        // No active session to rewind — just leave the picker. (`sess` is None here, so
        // the `fg_mut()` borrow has ended — writing mode through `rest` is unconflicted.)
        *state.mode_mut() = Mode::Chat;
        return Ok(());
    };

    // 1. Snapshot the selected message's text and resolve its sqlite cut id while
    //    the message is still present in the live conversation. Resolve the text into an
    //    owned `Option` and DROP the `sess`/`messages` borrow before branching, so the
    //    "not a user turn" exit can write `mode` (which now goes through `state.rest`)
    //    without a live `state.rest` borrow from `sess`.
    let messages = sess.conversation.messages();
    // Only user turns are ever offered by the picker; guard anyway.
    // Snapshot both text AND attachments so they survive the truncation.
    let text_and_attachments = match messages.get(idx) {
        Some(m) if m.role == Role::User => {
            // Strip synthetic nudge/shell markers so the user edits the real body, not the marker.
            let content = m
                .content
                .strip_prefix(crate::dto::chat::BASH_NUDGE_MARK)
                .or_else(|| m.content.strip_prefix(crate::dto::chat::SHELL_MARK))
                .or_else(|| m.content.strip_prefix(crate::dto::chat::EXT_PROMPT_MARK))
                .map(str::to_string)
                .unwrap_or_else(|| m.content.clone());
            Some((content, m.attachments.clone()))
        }
        _ => None,
    };
    let Some((text, saved_attachments)) = text_and_attachments else {
        *state.mode_mut() = Mode::Chat;
        return Ok(());
    };
    // Resolve the archive cut by content: fingerprint the live body (messages
    // excluding the leading System row, exactly as `window.rs`/`fold.rs` call
    // `archive_ids`) against the DRSS index, so body positions align 1:1 with
    // archive ids. The selected turn's body position accounts for the
    // system-row offset; no offset when there is no system row.
    let has_system = messages.first().is_some_and(|m| m.role == Role::System);
    let body: &[crate::dto::chat::ChatMessage] = if has_system {
        &messages[1..]
    } else {
        messages
    };
    let body_pos = if has_system { idx.saturating_sub(1) } else { idx };
    let session_dir = sess.path.clone();
    let cut_id = Index::load(&session_dir)
        .ok()
        .and_then(|index| archive_ids(&index, body).get(body_pos).copied())
        .flatten();

    // 2. Cut the live conversation + messages.json at the boundary.
    sess.conversation.truncate_to_before_index(idx);
    let _ = sess.save();

    // 3. Cap the append-only sqlite archive at the same boundary (the wrinkle).
    if let Some(cut_id) = cut_id {
        let _ = msglog::truncate_after(&session_dir, cut_id);
    }

    // 4. Load the message into the composer for editing; do NOT auto-send. Mirror
    //    the history-recall load: replace input, caret to end, and leave recall /
    //    palette state clean so the editor starts fresh. The composer fields live
    //    on the foreground session now; `palette_sel` stays rest-global.
    //    Paste fences in the stored body collapse back to `[Pasted Text #N]` chips
    //    so the composer shows markers (not the full fenced dump / quote chrome).
    {
        let fg = state.rest.fg_mut();
        fg.input = crate::app::state::collapse_paste_fences_to_markers(&text);
        // Restore the rewound message's attachments into the composer so the
        // user can resend with the same images/pastes. If the user edits out a
        // marker, reconcile_attachments() will drop the orphaned attachment on
        // the next backspace/delete.
        fg.pending_attachments = saved_attachments;
        fg.hist_idx = None;
        fg.input_stash.clear();
    }
    state.rest.cursor_end();
    state.rest.palette_sel = 0;
    state.rest.fg_mut().status = "rewound - edit and press Enter to resend".into();
    *state.mode_mut() = Mode::Chat;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::conversation::Conversation;
    use crate::model::session::Session;
    use crate::model::settings::Settings;
    use std::path::{Path, PathBuf};

    fn temp_session_dir() -> PathBuf {
        let path = std::env::temp_dir().join(format!("koma-rewind-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// Build a chat state whose live conversation and sqlite archive both hold
    /// `users` (in order), returning the archive user ids in append order.
    fn state_with(path: &Path, users: &[&str]) -> (AppState, Vec<i64>) {
        let mut conversation = Conversation::new("system");
        let mut ids = Vec::new();
        for user in users {
            conversation.push_user(*user);
            ids.push(msglog::append(path, Role::User, user, None, None).unwrap());
        }
        let mut state = AppState::new(Mode::Chat);
        state.rest.fg_mut().session = Some(Session::new(
            "rewind-test".into(),
            path.to_path_buf(),
            "rewind-test".into(),
            Settings::default(),
            conversation,
        ));
        (state, ids)
    }

    fn append_user_live_and_archive(state: &mut AppState, path: &Path, text: &str) -> i64 {
        state
            .rest
            .fg_mut()
            .session
            .as_mut()
            .unwrap()
            .conversation
            .push_user(text);
        msglog::append(path, Role::User, text, None, None).unwrap()
    }

    fn last_user_index(state: &AppState) -> usize {
        state
            .rest
            .fg()
            .session
            .as_ref()
            .unwrap()
            .conversation
            .messages()
            .iter()
            .rposition(|m| m.role == Role::User)
            .unwrap()
    }

    #[test]
    fn plain_rewind_keeps_rows_before_the_cut() {
        let path = temp_session_dir();
        let (mut state, ids) = state_with(
            &path,
            &[
                "user one",
                "user two",
                "user three",
                "user four",
                "user five",
            ],
        );
        // Vec index 3 is "user three" (system at 0).
        rewind_to_vec_index(&mut state, 3).unwrap();
        assert_eq!(msglog::user_message_ids(&path), ids[..2].to_vec());
        let _ = std::fs::remove_dir_all(&path);
    }

    #[test]
    fn rewind_after_clear_keeps_pre_clear_archive_rows() {
        let path = temp_session_dir();
        let (mut state, ids) = state_with(
            &path,
            &[
                "pre-clear one",
                "pre-clear two",
                "pre-clear three",
                "pre-clear four",
                "pre-clear five",
            ],
        );
        crate::app::runtime::commands::clear::handle_clear(&mut state).unwrap();
        let new_id = append_user_live_and_archive(&mut state, &path, "post-clear prompt");
        let idx = last_user_index(&state);
        rewind_to_vec_index(&mut state, idx).unwrap();
        // The rewound post-clear turn is gone; all 5 pre-clear rows survive.
        let remaining = msglog::user_message_ids(&path);
        assert_eq!(remaining, ids);
        assert!(!remaining.contains(&new_id));
        let _ = std::fs::remove_dir_all(&path);
    }

    #[test]
    fn rewind_after_compact_keeps_archived_rows() {
        let path = temp_session_dir();
        let (mut state, ids) = state_with(
            &path,
            &[
                "compact one",
                "compact two",
                "compact three",
                "compact four",
                "compact five",
            ],
        );
        {
            let sess = state.rest.fg_mut().session.as_mut().unwrap();
            let (_to_summarize, kept_tail) = sess.conversation.split_for_compaction(1);
            sess.conversation
                .apply_compaction("summary of earlier work".into(), kept_tail);
        }
        crate::model::msglog::drss::drop_fold(&path).unwrap();
        let new_id = append_user_live_and_archive(&mut state, &path, "post-compact prompt");
        let idx = last_user_index(&state);
        rewind_to_vec_index(&mut state, idx).unwrap();
        // Compaction rewrote the live chat but not the archive: rewinding the
        // new turn must leave all 5 archived user rows intact.
        let remaining = msglog::user_message_ids(&path);
        assert_eq!(remaining, ids);
        assert!(!remaining.contains(&new_id));
        let _ = std::fs::remove_dir_all(&path);
    }
}
