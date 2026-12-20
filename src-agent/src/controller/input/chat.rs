//! Key handler for the normal Chat mode.

use super::{is_ctrl, Action};
use crate::app::state::AppStateRest;
use crate::controller::command;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Maximum queued follow-ups while a turn runs (mirrors the daemon limit).
const PENDING_STEER_LIMIT: usize = 5;

/// If the input's current (last, whitespace-delimited) token is a file
/// reference (`@...`), return the partial path after the `@`. The file palette
/// is shown while this is `Some`.
pub fn file_ref_partial(input: &str) -> Option<&str> {
    let start = input.rfind([' ', '\n']).map(|i| i + 1).unwrap_or(0);
    let token = &input[start..];
    token.strip_prefix('@')
}

/// Replace the current `@token` in `rest.input` with the selected entry.
/// Completing a FILE appends a trailing space (closes the palette).
/// Completing a FOLDER (trailing `/`) does NOT append a space so the palette
/// stays open and the user can browse into the subfolder.
///
/// When the selected file has a recognised image extension AND the session has
/// an images directory, the pick is routed through the ingest core instead:
/// the `@token` is erased, an `[Image #N]` marker is inserted at the caret,
/// and a trailing space closes the palette — exactly like path-paste.  Non-
/// image picks and folder picks behave exactly as before.
fn complete_file_ref(rest: &mut AppStateRest, matches: &[String]) {
    let sel = rest.palette_sel.min(matches.len().saturating_sub(1));
    let entry = &matches[sel];

    // Folders: never attach; keep the palette open at the new depth.
    if entry.ends_with('/') {
        let fg = rest.fg_mut();
        let start = fg.input.rfind([' ', '\n']).map(|i| i + 1).unwrap_or(0);
        fg.input.truncate(start);
        fg.input.push('@');
        fg.input.push_str(entry);
        rest.palette_sel = 0;
        rest.cursor_end();
        return;
    }

    // Strip a leading workspace prefix `[N]` to get the bare relative path.
    // Single-workspace entries have no prefix (bare relative path).
    let (ws_idx, bare) = if let Some(rest_after_bracket) = entry.strip_prefix('[') {
        if let Some(end) = rest_after_bracket.find(']') {
            let idx = rest_after_bracket[..end].parse::<usize>().unwrap_or(0);
            (idx, &rest_after_bracket[end + 1..])
        } else {
            (0usize, entry.as_str())
        }
    } else {
        (0usize, entry.as_str())
    };

    // Image file: ingest through the same core as path-paste.
    if crate::model::attachment::has_image_extension(bare) {
        // Resolve the absolute path for this workspace entry.
        let abs_path: Option<std::path::PathBuf> = rest.fg().session.as_ref().map(|s| {
            let dirs = s.workdirs();
            let root = dirs
                .get(ws_idx)
                .or_else(|| dirs.first())
                .cloned()
                .unwrap_or_else(|| std::path::PathBuf::from("."));
            root.join(bare)
        });

        if let Some(abs) = abs_path {
            // Erase the `@token` from input and park the caret at that position
            // BEFORE calling insert_marker (which inserts at the current cursor).
            {
                let fg = rest.fg_mut();
                let start = fg.input.rfind([' ', '\n']).map(|i| i + 1).unwrap_or(0);
                fg.input.truncate(start);
                fg.cursor = fg.input.chars().count(); // char index after truncation
                fg.hist_idx = None;
            }
            rest.palette_sel = 0;

            if rest.try_attach_image_path(&abs.to_string_lossy()) {
                // Marker was inserted; add a trailing space to close the palette.
                rest.push_char(' ');
                rest.cursor_end();
                return;
            }
            // Ingest failed (file missing / not an image / write error): fall
            // through to the normal `@entry ` insertion below.
        }
    }

    // Default path: insert `@entry ` (file) into the input.
    {
        let fg = rest.fg_mut();
        let start = fg.input.rfind([' ', '\n']).map(|i| i + 1).unwrap_or(0);
        fg.input.truncate(start);
        fg.input.push('@');
        fg.input.push_str(entry);
        fg.input.push(' '); // a FILE completion always closes the palette
    }
    rest.palette_sel = 0;
    // The input was rewritten wholesale; park the caret at the end.
    rest.cursor_end();
}

/// This session's sent user messages, oldest-first (for bash-style recall).
///
/// Content is fence-collapsed to `[Pasted Text #N]` markers (same as double-Esc
/// rewind) and each entry carries its attachment records so chips re-stage.
fn user_messages(rest: &AppStateRest) -> Vec<crate::app::state::HistoryRecallEntry> {
    use crate::app::state::{collapse_paste_fences_to_markers, HistoryRecallEntry};
    use crate::dto::chat::{Role, BASH_NUDGE_MARK, EXT_PROMPT_MARK, SHELL_MARK};

    rest.fg()
        .session
        .as_ref()
        .map(|s| {
            s.conversation
                .messages()
                .iter()
                .filter(|m| m.role == Role::User)
                .filter(|m| {
                    // Skip synthetic shell/nudge/ext injections — not user-typed recall targets.
                    !m.content.starts_with(BASH_NUDGE_MARK)
                        && !m.content.starts_with(SHELL_MARK)
                        && !m.content.starts_with(EXT_PROMPT_MARK)
                })
                .map(|m| {
                    let content = collapse_paste_fences_to_markers(&m.content);
                    HistoryRecallEntry {
                        content,
                        attachments: m.attachments.clone(),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Handle a key press while the app is in Chat mode.
///
/// Esc interrupts an in-flight request (and auto-rewinds the prompt if the model
/// is still thinking); when idle a double-Esc clears the composer or opens the
/// rewind overlay. Ctrl+R re-sends the last message (idle only). Ctrl+C is
/// intercepted globally in [`super::handle_key`] before this handler ever sees it.
pub fn handle_chat(rest: &mut AppStateRest, key: KeyEvent) -> Action {
    // Any key other than Esc disarms a pending double-Esc: without this, a lone
    // Esc press arms a timer that a much-later Esc (beyond human double-tap pace,
    // but still within the window) could consume, unexpectedly clearing the
    // composer or popping the rewind overlay. Typing, arrows, Enter, etc. all
    // cancel the arm so only a genuine back-to-back double-tap fires it.
    if key.code != KeyCode::Esc {
        rest.last_esc = None;
    }

    // The full-screen sub-agent VIEWER is the most modal surface: while it's open
    // every key routes to it. Up/Down/PgUp scroll; Esc closes it back to the still-
    // open `$` panel; everything else is swallowed so nothing leaks underneath.
    if rest.agent_viewer.is_some() {
        match key.code {
            KeyCode::Up => rest.agent_viewer_scroll_up(1),
            KeyCode::Down => rest.agent_viewer_scroll_down(1),
            KeyCode::PageUp => rest.agent_viewer_scroll_up(10),
            KeyCode::PageDown => rest.agent_viewer_scroll_down(10),
            KeyCode::Esc => rest.agent_viewer = None, // back to the `$` panel
            _ => {}
        }
        return Action::None;
    }

    // The sub-agents panel is modal: Up/Down move the selection, Enter opens the
    // full-screen viewer for a spawned row, Ctrl+X kills the selected one (abrupt
    // abort). Esc closes the panel and swallows the key. Any OTHER key (printable
    // chars like `/` or `@`, Backspace, etc.) closes the panel and FALLS THROUGH
    // to the normal chat key handling below so the key reaches the composer — `/`
    // opens the command palette, `@` opens file mentions.
    if rest.subagents_open {
        let count = rest.fg().subagents.len();
        if is_ctrl(&key, 'x') {
            let sel = rest.subagent_sel;
            let running = rest.fg().subagents.get(sel).map(|sa| {
                matches!(sa.status, crate::app::subagent::SubAgentStatus::Running)
            });
            match running {
                Some(true) => {
                    if let Some(sa) = rest.fg_mut().subagents.get_mut(sel) {
                        sa.abort.abort();
                        sa.status = crate::app::subagent::SubAgentStatus::Killed;
                    }
                }
                Some(false) => {
                    rest.fg_mut().status = "sub-agent already finished".into();
                }
                None => {}
            }
            return Action::None;
        }
        if is_ctrl(&key, 'b') {
            let sel = rest.subagent_sel;
            // Only background a RUNNING, non-detached sub-agent (blocking path).
            // Queued / done / killed / already-detached agents are not eligible.
            let eligible = rest.fg().subagents.get(sel).is_some_and(|sa| {
                matches!(sa.status, crate::app::subagent::SubAgentStatus::Running)
                    && !sa.detached
                    && sa.tool_call_id.is_some()
            });
            if eligible {
                let id = rest.fg().subagents[sel].id;
                return Action::BackgroundSubagent(id);
            }
            return Action::None;
        }
        match key.code {
            KeyCode::Up => {
                rest.subagent_sel = rest.subagent_sel.saturating_sub(1);
                return Action::None;
            }
            KeyCode::Down => {
                if count > 0 {
                    rest.subagent_sel = (rest.subagent_sel + 1).min(count - 1);
                }
                return Action::None;
            }
            // Enter opens the full-screen viewer for the selected SPAWNED sub-agent
            // (any of running/done/killed/error — it has structured `messages`).
            // The `$` panel only ever selects spawned rows (`subagent_sel` indexes
            // `subagents`); queued/PENDING delegations aren't selectable here, so a
            // valid selection is always a spawned agent. An empty list (nothing
            // spawned yet, only pending) just shows a status note.
            KeyCode::Enter => {
                if rest.subagent_sel < count {
                    rest.agent_viewer = Some(rest.subagent_sel);
                    rest.agent_viewer_scroll = 0;
                    rest.agent_viewer_follow = true; // open pinned to the bottom
                } else {
                    rest.fg_mut().status = "sub-agent queued — not started yet".into();
                }
                return Action::None;
            }
            // Esc: close the panel, swallow the key.
            KeyCode::Esc => {
                rest.subagents_open = false;
                return Action::None;
            }
            // Any other key (printable `/`, `@`, Backspace, etc.): close the panel
            // and fall through so the key reaches the normal chat composer below.
            _ => {
                rest.subagents_open = false;
                // fall through — do NOT return
            }
        }
    }

    // Tool-approval modal: while a call is paused, only its decision keys matter;
    // every other key is swallowed so the prompt stays up and input can't leak
    // underneath. A paused `plan_ready` call uses a THREE-way y/a/n gate (approve /
    // approve & compact / keep discussing); every other risky call keeps the
    // original y/n mapping. The paused call is resolved the same way the overlay
    // renderer resolves it: `pending_tool_calls[tool_idx]`.
    if rest.fg().awaiting_approval {
        let is_plan_ready = rest
            .fg()
            .pending_tool_calls
            .get(rest.fg().tool_idx)
            .map(|c| c.function.name == "plan_ready" || c.function.name == "mission_ready")
            .unwrap_or(false);
        if is_plan_ready {
            return match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => Action::ApprovePlan,
                KeyCode::Char('a') | KeyCode::Char('A') => Action::ApprovePlanCompact,
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Action::DenyPlan,
                _ => Action::None,
            };
        }
        return match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => Action::ApproveTool,
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Action::DenyTool,
            _ => Action::None,
        };
    }

    // Ctrl+X (with pending steers) → cancel all queued mid-turn follow-ups.
    // Only fires when the queue is non-empty so Ctrl+X stays free for other uses
    // (e.g. sub-agent kill above) when there is nothing to cancel.
    if is_ctrl(&key, 'x') && !rest.fg().pending_steer.is_empty() {
        return Action::CancelSteers;
    }

    // Follow-ups list focus: when the queue is non-empty and focus is on the
    // list, Up/Down/Enter/Esc/Delete own the keys. Esc unfocuses (does not
    // interrupt the turn). Ctrl+X above still clears all.
    let steer_n = rest.fg().pending_steer.len();
    if steer_n > 0 && rest.pending_steer_focus {
        // Clamp selection against live queue length every key.
        if rest.pending_steer_sel >= steer_n {
            rest.pending_steer_sel = steer_n - 1;
        }
        match key.code {
            KeyCode::Up => {
                rest.pending_steer_sel = rest.pending_steer_sel.saturating_sub(1);
                return Action::None;
            }
            KeyCode::Down => {
                rest.pending_steer_sel = (rest.pending_steer_sel + 1).min(steer_n - 1);
                return Action::None;
            }
            KeyCode::Enter => {
                let idx = rest.pending_steer_sel;
                return Action::EditSteer(idx);
            }
            KeyCode::Delete | KeyCode::Backspace => {
                let idx = rest.pending_steer_sel;
                return Action::RemoveSteer(idx);
            }
            KeyCode::Esc => {
                // Unfocus the list only — leave the turn running and the queue intact.
                rest.pending_steer_focus = false;
                return Action::None;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                // Typing returns focus to the composer and inserts the char.
                rest.pending_steer_focus = false;
                rest.push_char(c);
                return Action::None;
            }
            _ => {
                // Other keys (Ctrl+V, etc.) fall through to the normal chat path
                // after dropping list focus so they don't get swallowed forever.
                rest.pending_steer_focus = false;
            }
        }
    }
    // Ctrl+P: open staged attachments list (pastes + images).
    if is_ctrl(&key, 'p') {
        return Action::OpenAttachments;
    }
    // Alt+E: edit nearest composer chip (paste editor or attachments list on image).
    if super::is_alt(&key, 'e') {
        return Action::EditNearestAttachment;
    }
    // Ctrl+R: resend (only when idle).
    if is_ctrl(&key, 'r') {
        return if rest.fg().waiting {
            Action::None
        } else {
            Action::Resend
        };
    }
    // Ctrl+J: insert a newline (reliable multiline trigger; unlike Shift+Enter
    // this works on every terminal since Ctrl+J is literally the LF control code).
    if is_ctrl(&key, 'j') {
        rest.push_char('\n');
        return Action::None;
    }
    // Ctrl+V: paste image from the OS clipboard (Wayland / X11). Shells out to
    // `wl-paste --type image/png` or `xclip` on a background thread (non-blocking);
    // the result lands in `rest.clipboard_rx` and is drained by the event loop on
    // the next tick. NOT gated on `waiting`: staging an image is composer input and,
    // like bracketed text-paste, must work mid-turn / mid-subagent — the cooking turn
    // already took its attachments at submit, so a freshly pasted image just stages
    // for the NEXT message. Only SUBMITTING a turn is gated by cooking, never staging.
    if is_ctrl(&key, 'v') {
        super::request_clipboard_image(rest);
        rest.fg_mut()
            .set_toast_info("reading image from clipboard…".to_string());
        return Action::None;
    }
    // Ctrl+E: toggle internet mode (Simple <-> Full), persist, and set status.
    // Session is directly on AppStateRest so this can be done inline, matching
    // the BackTab agent_mode toggle pattern.
    if is_ctrl(&key, 'e') {
        if let Some(sess) = rest.fg_mut().session.as_mut() {
            let new_mode = sess.settings.internet_mode.toggled();
            sess.settings.internet_mode = new_mode;
            // Refresh the system-prompt roster so any mode-gated agents stay in
            // sync on this mid-session flip (rebuild reads in-memory settings).
            sess.rebuild_system();
            match sess.save() {
                Ok(()) => {
                    let (status, toast) =
                        crate::app::runtime::commands::internet::internet_feedback(new_mode);
                    rest.fg_mut().status = status;
                    if let Some(t) = toast {
                        rest.fg_mut().set_toast_info(t);
                    }
                }
                Err(e) => {
                    rest.fg_mut()
                        .set_toast(format!("error saving settings: {e}"));
                }
            }
        } else {
            rest.fg_mut().set_toast("no active session".to_string());
        }
        return Action::None;
    }

    // Ctrl+B (main composer, NOT the `$` panel): background ALL running blocking
    // sub-agents AND still-blocking foreground bash jobs of the foreground
    // session at once, unblocking the parked turn. The `$` panel's Ctrl+B
    // handler above returns early when the panel is open, so this arm is only
    // reached when the panel is CLOSED (normal composer mode). Only fires when
    // at least one eligible SA or bash job exists; otherwise falls through.
    if is_ctrl(&key, 'b')
        && (rest.fg().subagents.iter().any(|sa| {
            matches!(sa.status, crate::app::subagent::SubAgentStatus::Running)
                && !sa.detached
                && sa.tool_call_id.is_some()
        }) || rest.fg().bash_jobs.iter().any(|j| j.is_blocking()))
    {
        return Action::BackgroundAllSubagents;
    }

    // Max visible entries in the `@` file-reference palette (shared across all
    // key handlers in this function and kept in sync with the view constant).
    // Result cap for @-file palette navigation — must match the projection's
    // FILE_PAL_MAX so palette_sel can walk the whole scrollable match set.
    const FILE_PAL_MAX: usize = 200;

    match key.code {
        KeyCode::Esc => {
            // Turn in flight: Esc interrupts. If the model is still THINKING (no content
            // token, no tool call yet), interrupt AND rewind the last prompt back into the
            // composer so the user can edit + resend in one key.
            //
            // Read the flags into locals via `rest.fg()` BEFORE mutating `rest.last_esc`
            // (which is rest-global, not per-session) so the immutable session borrow is
            // released before the mutable write — keeps the borrow checker happy.
            let waiting = rest.fg().waiting;
            let compacting = rest.fg().compact_anim_start.is_some();
            let folding = rest.fg().status == "folding...";
            if waiting || compacting {
                let early_thinking = {
                    let fg = rest.fg();
                    fg.pending_tool_calls.is_empty()
                        && fg.agent_steps == 0
                        && fg.tool_results.is_empty()
                        && fg.streaming.as_ref().is_none_or(|s| s.is_empty())
                };
                rest.last_esc = None;
                // During the DRSS fold wait (status "folding..." from
                // StreamEvent::Folding) Esc only cancels the wait — it must
                // not also rewind the prompt the fold is preparing to send.
                if early_thinking && !folding {
                    Action::InterruptRewind // handler falls back to plain interrupt if no user msg
                } else {
                    Action::Interrupt
                }
            } else {
                // Idle: double-Esc within DOUBLE_ESC_MS. With text in the composer →
                // clear it; with an empty composer → open the history overlay. A lone
                // Esc arms the timer.
                const DOUBLE_ESC_MS: u128 = 800;
                let now = std::time::Instant::now();
                match rest.last_esc.take() {
                    Some(prev) if now.duration_since(prev).as_millis() <= DOUBLE_ESC_MS => {
                        if rest.fg().input.is_empty() {
                            Action::OpenRewind
                        } else {
                            Action::ClearComposer
                        }
                    }
                    _ => {
                        rest.last_esc = Some(now);
                        Action::None
                    }
                }
            }
        }
        KeyCode::Enter => {
            // Shift+Enter inserts a newline instead of submitting — but only when
            // the terminal actually reports the SHIFT modifier on Enter (many do
            // not). Ctrl+J above is the always-works fallback. Plain Enter falls
            // through to the palette/slash/submit logic unchanged.
            if key.modifiers.contains(KeyModifiers::SHIFT) {
                rest.push_char('\n');
                return Action::None;
            }
            let cmd_matches = command::palette_matches(&rest.fg().input);
            if !cmd_matches.is_empty() {
                // Command palette open: run the highlighted command, not the raw text.
                let sel = rest.palette_sel.min(cmd_matches.len() - 1);
                let name = cmd_matches[sel].0;
                rest.take_input();
                // Slash command (not submit): discard staged attachments so
                // they can't leak into the next message.
                rest.fg_mut().pending_attachments.clear();
                Action::Slash(command::parse(name))
            } else {
                // File palette: complete instead of submitting when a file match is selected.
                let fmatches: Vec<String> = file_ref_partial(&rest.fg().input)
                    .map(|p| {
                        rest.fg()
                            .dir_cache
                            .read()
                            .map(|c| c.search(p, FILE_PAL_MAX))
                            .unwrap_or_default()
                    })
                    .unwrap_or_default();
                if !fmatches.is_empty() {
                    complete_file_ref(rest, &fmatches);
                    Action::None
                } else if rest.fg().input.trim().starts_with('/') {
                    let line = rest.take_input();
                    // Slash command (not submit): discard staged attachments.
                    rest.fg_mut().pending_attachments.clear();
                    Action::Slash(command::parse(&line))
                } else if rest.fg().input.trim_start().starts_with('!') {
                    // `!` user-shell shortcut: run the rest of the line directly in
                    // the session cwd (no model round-trip). Strip the leading `!` +
                    // trim. An empty command (a lone `!`) is a no-op. Discard staged
                    // attachments — they belong to a message, not a shell run.
                    //
                    // Busy guard (mirrors the Submit arm below): if a turn is
                    // streaming OR a previous `!` is still draining off-thread, do
                    // NOT route the shell — running it now would push a shell entry
                    // mid-turn, interleaving it between the pending question and the
                    // not-yet-committed reply ([user, shell, assistant] on the next
                    // send). Leave the input intact (no `take_input`) so the typed
                    // command is preserved, and consume the keystroke as a no-op.
                    if rest.fg().waiting || rest.fg().awaiting_shell {
                        if rest.fg().waiting {
                            rest.fg_mut()
                                .set_toast("Shell commands run when the turn ends".to_string());
                        }
                        Action::None
                    } else {
                        let line = rest.take_input();
                        rest.fg_mut().pending_attachments.clear();
                        let cmd = line.trim_start().strip_prefix('!').unwrap_or("").trim();
                        if cmd.is_empty() {
                            Action::None
                        } else {
                            Action::Shell(cmd.to_string())
                        }
                    }
                } else if !rest.fg().input.trim().is_empty() && !rest.fg().awaiting_shell {
                    if rest.fg().waiting && rest.fg().pending_steer.len() >= PENDING_STEER_LIMIT {
                        rest.fg_mut().set_toast(format!(
                            "Queue full: {PENDING_STEER_LIMIT} follow-ups waiting"
                        ));
                        Action::None
                    } else if rest.fg().session.is_none() {
                        Action::None
                    } else {
                        Action::Submit(rest.take_input())
                    }
                } else {
                    Action::None
                }
            }
        }
        KeyCode::Backspace => {
            rest.backspace();
            Action::None
        }
        KeyCode::Delete => {
            rest.delete_forward();
            Action::None
        }
        // Caret movement within the input line (mid-text editing). Left/Right
        // step one char; Ctrl+Left/Right jump to word boundaries; Home jumps to
        // the start. End is handled below (it also doubles as "scroll to bottom"
        // when the input is empty).
        KeyCode::Left => {
            if key.modifiers.contains(KeyModifiers::CONTROL) {
                rest.cursor_word_left();
            } else {
                rest.cursor_left();
            }
            Action::None
        }
        KeyCode::Right => {
            if key.modifiers.contains(KeyModifiers::CONTROL) {
                rest.cursor_word_right();
            } else {
                rest.cursor_right();
            }
            Action::None
        }
        KeyCode::Home => {
            rest.cursor_home();
            Action::None
        }
        KeyCode::Up => {
            // Command palette takes precedence; then file palette; then
            // within-input line movement; then the follow-ups list; finally
            // history recall (only when already on line 0 / empty queue).
            if !command::palette_matches(&rest.fg().input).is_empty() {
                rest.palette_sel = rest.palette_sel.saturating_sub(1);
            } else {
                let fmatches: Vec<String> = file_ref_partial(&rest.fg().input)
                    .map(|p| {
                        rest.fg()
                            .dir_cache
                            .read()
                            .map(|c| c.search(p, FILE_PAL_MAX))
                            .unwrap_or_default()
                    })
                    .unwrap_or_default();
                if !fmatches.is_empty() {
                    rest.palette_sel = rest.palette_sel.saturating_sub(1);
                } else if rest.cursor_up() {
                    // Moved within a multi-line draft — stay in the composer.
                } else if !rest.fg().pending_steer.is_empty() {
                    // Top of composer + non-empty queue → enter follow-ups list.
                    let n = rest.fg().pending_steer.len();
                    if !rest.pending_steer_focus {
                        rest.pending_steer_focus = true;
                        rest.pending_steer_sel = n - 1;
                    } else {
                        rest.pending_steer_sel = rest.pending_steer_sel.saturating_sub(1);
                    }
                } else {
                    let users = user_messages(rest);
                    rest.history_prev(&users);
                }
            }
            Action::None
        }
        KeyCode::Down => {
            let n = command::palette_matches(&rest.fg().input).len();
            if n > 0 {
                rest.palette_sel = (rest.palette_sel + 1).min(n - 1);
            } else {
                let fmatches: Vec<String> = file_ref_partial(&rest.fg().input)
                    .map(|p| {
                        rest.fg()
                            .dir_cache
                            .read()
                            .map(|c| c.search(p, FILE_PAL_MAX))
                            .unwrap_or_default()
                    })
                    .unwrap_or_default();
                if !fmatches.is_empty() {
                    rest.palette_sel = (rest.palette_sel + 1).min(fmatches.len() - 1);
                } else if rest.pending_steer_focus && !rest.fg().pending_steer.is_empty() {
                    let sn = rest.fg().pending_steer.len();
                    if rest.pending_steer_sel + 1 < sn {
                        rest.pending_steer_sel += 1;
                    } else {
                        // Past the last item → return focus to the composer.
                        rest.pending_steer_focus = false;
                    }
                } else if !rest.cursor_down() {
                    let users = user_messages(rest);
                    rest.history_next(&users);
                }
            }
            Action::None
        }
        KeyCode::Tab => {
            let cmd_matches = command::palette_matches(&rest.fg().input);
            if !cmd_matches.is_empty() {
                let sel = rest.palette_sel.min(cmd_matches.len() - 1);
                rest.fg_mut().input = format!("{} ", cmd_matches[sel].0);
                rest.palette_sel = 0;
                rest.cursor_end(); // input replaced wholesale → caret to the end
            } else {
                let fmatches: Vec<String> = file_ref_partial(&rest.fg().input)
                    .map(|p| {
                        rest.fg()
                            .dir_cache
                            .read()
                            .map(|c| c.search(p, FILE_PAL_MAX))
                            .unwrap_or_default()
                    })
                    .unwrap_or_default();
                if !fmatches.is_empty() {
                    complete_file_ref(rest, &fmatches);
                }
            }
            Action::None
        }
        KeyCode::PageUp => {
            for _ in 0..10 {
                rest.scroll_up();
            }
            Action::None
        }
        KeyCode::PageDown => {
            for _ in 0..10 {
                rest.scroll_down();
            }
            Action::None
        }
        // End: with input present, move the caret to the end of the line (text
        // editing). With an EMPTY input it keeps its old meaning — jump the
        // transcript to the bottom and resume following.
        KeyCode::End => {
            if rest.fg().input.is_empty() {
                rest.reset_scroll();
            } else {
                rest.cursor_end();
            }
            Action::None
        }
        // Shift+Tab cycles the tool-approval mode. Crossterm reports Shift+Tab as
        // BackTab, so it never collides with plain Tab. During SDLC the cycle is
        // phase-gated: assess/done iterate normally (Sdlc→Auto); execute/
        // integrate stay locked so a mid-mission hop cannot escape the worktree.
        KeyCode::BackTab => {
            // `set_agent_mode` is the single choke-point (shared with `/mode`) that
            // maintains `plan_return_mode`/`sdlc_return_mode` and rebuilds + saves
            // the system prompt when the cycle crosses Plan/SDLC boundaries.
            let next = next_mode_for_backtab(
                rest.agent_mode(),
                rest.fg().sdlc_phase.as_deref(),
                rest.yolo_armed,
            );
            rest.set_agent_mode(next);
            // Per-session status (C6): label into a local (disjoint `agent_mode` read)
            // before the `fg_mut()` borrow.
            let label = rest.agent_mode().label();
            rest.fg_mut().status = format!("mode: {label}");
            Action::None
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            rest.push_char(c);
            Action::None
        }
        _ => Action::None,
    }
}

/// Next agent mode for Shift+Tab / BackTab, phase-aware for active SDLC.
///
/// - Outside SDLC: normal `AgentMode::cycle`.
/// - SDLC + `assess`/`done`: normal cycle (Sdlc → Auto) so the key iterates.
/// - SDLC + any other/missing phase: stay on SDLC (locked mid-mission).
fn next_mode_for_backtab(
    mode: crate::app::state::AgentMode,
    sdlc_phase: Option<&str>,
    yolo_armed: bool,
) -> crate::app::state::AgentMode {
    use crate::app::state::AgentMode;
    if mode == AgentMode::Sdlc {
        match sdlc_phase {
            Some("assess") | Some("done") => mode.cycle(yolo_armed),
            _ => AgentMode::Sdlc,
        }
    } else {
        mode.cycle(yolo_armed)
    }
}

#[cfg(test)]
#[path = "chat_backtab_mode_tests.rs"]
mod backtab_mode_tests;

#[cfg(test)]
mod ux_guard_tests {
    use super::*;
    use crate::app::subagent::{SubAgent, SubAgentStatus};

    fn enter() -> KeyEvent {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    }

    fn inert(status: SubAgentStatus) -> SubAgent {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let abort = rt.spawn(std::future::ready(())).abort_handle();
        let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (inject_tx, _i) = tokio::sync::mpsc::unbounded_channel();
        let (approval_tx, _a) = tokio::sync::mpsc::unbounded_channel();
        SubAgent {
            id: 1,
            agent_name: "a".into(),
            label: "a".into(),
            model_id: String::new(),
            status,
            abort,
            rx,
            inject_tx,
            approval_tx,
            pending_approval: None,
            transcript: Vec::new(),
            messages: Vec::new(),
            live_text: String::new(),
            tool_call_id: None,
            detached: false,
            nudged: false,
            ext_owned: false,
            usage_tokens_in: 0,
            usage_tokens_out: 0,
            usage_cost: 0.0,
            sdlc_active_node_id: None,
        }
    }

    #[test]
    fn ctrl_x_on_a_finished_agent_changes_nothing() {
        let mut rest = AppStateRest::default();
        rest.fg_mut().subagents.push(inert(SubAgentStatus::Killed));
        rest.subagents_open = true;
        rest.subagent_sel = 0;
        let key = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL);
        let _ = handle_chat(&mut rest, key);
        assert!(matches!(
            rest.fg().subagents[0].status,
            SubAgentStatus::Killed
        ));
        assert_eq!(rest.fg().status, "sub-agent already finished");
    }

    #[test]
    fn ctrl_x_kills_a_running_agent() {
        let mut rest = AppStateRest::default();
        rest.fg_mut().subagents.push(inert(SubAgentStatus::Running));
        rest.subagents_open = true;
        rest.subagent_sel = 0;
        let key = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL);
        let _ = handle_chat(&mut rest, key);
        assert!(matches!(
            rest.fg().subagents[0].status,
            SubAgentStatus::Killed
        ));
    }

    #[test]
    fn shell_command_during_a_turn_toasts_and_keeps_the_draft() {
        let mut rest = AppStateRest::default();
        rest.fg_mut().waiting = true;
        rest.fg_mut().input = "!ls".into();
        let a = handle_chat(&mut rest, enter());
        assert!(matches!(a, Action::None));
        assert_eq!(rest.fg().input, "!ls");
        let msg = rest.fg().toast.as_ref().map(|t| t.0.clone());
        assert_eq!(msg.as_deref(), Some("Shell commands run when the turn ends"));
    }

    fn esc() -> KeyEvent {
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)
    }

    #[test]
    fn esc_during_fold_wait_only_cancels() {
        let mut rest = AppStateRest::default();
        rest.fg_mut().waiting = true;
        rest.fg_mut().status = "folding...".into();
        let a = handle_chat(&mut rest, esc());
        assert!(matches!(a, Action::Interrupt), "folding Esc must plain-interrupt");
    }

    #[test]
    fn esc_while_thinking_still_rewinds() {
        let mut rest = AppStateRest::default();
        rest.fg_mut().waiting = true;
        rest.fg_mut().status = "thinking".into();
        let a = handle_chat(&mut rest, esc());
        assert!(matches!(a, Action::InterruptRewind), "thinking Esc must rewind");
    }

    #[test]
    fn full_queue_toast_names_the_limit() {
        let mut rest = AppStateRest::default();
        rest.fg_mut().waiting = true;
        rest.fg_mut().input = "more".into();
        for i in 0..PENDING_STEER_LIMIT {
            rest.fg_mut().pending_steer.push(format!("q{i}").into());
        }
        let a = handle_chat(&mut rest, enter());
        assert!(matches!(a, Action::None));
        let msg = rest.fg().toast.as_ref().map(|t| t.0.clone());
        assert_eq!(msg.as_deref(), Some("Queue full: 5 follow-ups waiting"));
    }
}
