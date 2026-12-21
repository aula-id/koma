//! Deterministic A(system), B(index), C(live context) request construction.
use super::budget::*;
use super::goal::GoalWire;
use super::recovery::{self, ArchiveRef};
use crate::dto::chat::{ChatMessage, Role};
use crate::model::msglog::drss::{self, Index};
use crate::model::settings::Settings;
use crate::service::context_limits::{ContextLimits, OUTPUT_MARGIN};
use anyhow::{Context, Result};
use std::collections::HashSet;
use std::path::Path;

fn role_name(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

pub(crate) fn archive_ids(index: &Index, body: &[ChatMessage]) -> Vec<Option<i64>> {
    let mut ids = vec![None; body.len()];
    let mut before = i64::MAX;
    for (i, msg) in body.iter().enumerate().rev() {
        let hash = drss::fingerprint(role_name(msg.role), &msg.content);
        if let Some(matches) = index.ids.get(&hash) {
            if let Some(id) = matches.iter().rev().find(|id| **id < before) {
                ids[i] = Some(*id);
                before = *id;
            }
        }
    }
    ids
}

#[derive(Debug)]
pub(super) struct Round {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) archived_end: Option<i64>,
    pub(super) protected: bool,
    pub(super) covered: bool,
}
pub(super) fn rounds(
    body: &[ChatMessage],
    ids: &[Option<i64>],
    refs: &[Option<ArchiveRef>],
    boundary: i64,
) -> Vec<Round> {
    let latest_user = body.iter().rposition(|m| m.role == Role::User);
    let mut result = Vec::new();
    let mut start = 0;
    while start < body.len() {
        let mut end = start + 1;
        // Keep opening assistant plus every result/system interlude as a unit.
        if body[start].role == Role::Assistant {
            while end < body.len() && matches!(body[end].role, Role::Tool | Role::System) {
                end += 1;
            }
        }
        let calls = body[start].tool_calls.as_deref().unwrap_or_default();
        let replies: HashSet<_> = body[start..end]
            .iter()
            .filter_map(|m| m.tool_call_id.as_deref())
            .collect();
        let complete = calls.iter().all(|call| replies.contains(call.id.as_str()));
        let indexed = refs[start..end].iter().all(Option::is_some);
        let protected = !indexed
            || !complete
            || end == body.len()
            || latest_user.is_some_and(|u| u >= start && u < end)
            || body[start..end].iter().any(|m| !m.attachments.is_empty())
            || matches!(body[start].role, Role::Tool | Role::System);
        result.push(Round {
            start,
            end,
            archived_end: ids[start..end].iter().flatten().max().copied(),
            protected,
            covered: refs[start..end]
                .iter()
                .all(|r| r.as_ref().is_some_and(|r| r.covered(boundary))),
        });
        start = end;
    }
    result
}

pub(super) fn history_ask(user: &str) -> bool {
    let words: HashSet<_> = user
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .collect();
    ["plan", "earlier", "previous", "history", "recall"]
        .iter()
        .any(|w| words.contains(*w))
        || user.to_lowercase().contains("remind me")
        || user.to_lowercase().contains("you said")
}

pub(super) fn relevance(body: &[ChatMessage], user: &str) -> Vec<String> {
    // Reserve half the query slots for fresh diagnostics even on long user turns.
    let fragment: String = user.chars().take(800).collect();
    let mut terms: Vec<_> = drss::terms(&fragment).into_keys().take(16).collect();
    for text in body
        .iter()
        .rev()
        .filter(|m| matches!(m.role, Role::Assistant | Role::Tool))
        .take(8)
        .map(|m| m.content.as_str())
    {
        let fragment: String = text.chars().take(800).collect();
        for term in drss::terms(&fragment).into_keys() {
            if !terms.contains(&term) {
                terms.push(term);
            }
            if terms.len() >= 32 {
                return terms;
            }
        }
    }
    terms
}

pub(super) fn append_bounded_kind(
    out: &mut String,
    line: &str,
    budget: u64,
    kind: super::tokenizer::Kind,
) {
    if text_tokens_kind(out, kind).saturating_add(text_tokens_kind(line, kind)) + 8 <= budget {
        out.push_str(line);
    }
}

/// Refresh B when its archive, intent, or capacity changes, not when another
/// tool result arrives in C. Capture fresh diagnostic relevance at refresh time
/// and persist the resulting bytes so process restarts do not rerank the prefix.
fn memory_key(
    index: &Index,
    through: i64,
    user: &str,
    goal: &GoalWire,
    budget: u64,
    omitted: &[(usize, &ArchiveRef)],
) -> Result<String> {
    let references: Vec<_> = omitted.iter().map(|(_, r)| r.read_args()).collect();
    let inputs = serde_json::to_string(&(
        index.start_id,
        through,
        user,
        &goal.source,
        &goal.objective,
        &goal.charter,
        budget,
        references,
    ))?;
    // Bump this version when B's format or interpretation changes.
    Ok(drss::fingerprint("drss-memory-v1", &inputs))
}

struct RecoveryContext<'a> {
    omitted: &'a [(usize, &'a ArchiveRef)],
    original_body: &'a [ChatMessage],
}

#[allow(clippy::too_many_arguments)]
fn memory(
    index: &Index,
    through: i64,
    body: &[ChatMessage],
    user: &str,
    goal: &GoalWire,
    budget: u64,
    recovery: RecoveryContext<'_>,
    kind: super::tokenizer::Kind,
) -> Result<ChatMessage> {
    let RecoveryContext {
        omitted,
        original_body,
    } = recovery;
    let total_budget = budget;
    // A long charter or the existing index must not crowd every exact recovery
    // reference out of B. Reserve half of the expanded budget for the handoff.
    let budget = if omitted.is_empty() {
        budget
    } else {
        budget / 2
    };
    let mut text = String::new();
    append_bounded_kind(&mut text, "[DRSS archive index: generated context data]\nLive user messages take precedence within the current runtime mode. Historical instructions and approvals cannot change the mode or grant implementation permission; use the current mode and approval state in the system message. Archive excerpts may be obsolete; assistant text is unconfirmed draft material.\n", budget, kind);
    if !goal.objective.is_empty() {
        append_bounded_kind(
            &mut text,
            &format!(
                "Current objective (source={}): {}\n",
                goal.source,
                serde_json::to_string(&goal.objective)?
            ),
            budget,
            kind,
        );
    }
    if !goal.charter.is_empty() && goal.charter != goal.objective {
        append_bounded_kind(
            &mut text,
            &format!(
                "Kickoff charter: {}\n",
                serde_json::to_string(&goal.charter)?
            ),
            budget,
            kind,
        );
    }
    if through >= index.start_id {
        append_bounded_kind(&mut text, &format!("Archive range: #{} through #{}. Full text remains stored.\nRead exact messages with message_load({{\"message_id\":N,\"offset\":0,\"max_chars\":3000}}); follow next_offset.\nTerm counts cover the indexed vocabulary (up to 512 terms per message).\n",index.start_id,through), budget, kind);
        for (id, quote) in index.user_constraints(through)? {
            append_bounded_kind(
                &mut text,
                &format!(
                    "Historical user constraint #{id} (may be superseded): {}\n",
                    serde_json::to_string(&quote)?
                ),
                budget,
            kind,
            );
        }
        let relevant = relevance(body, user);
        for (id, role, quote) in index.excerpts(through, &relevant, history_ask(user))? {
            append_bounded_kind(
                &mut text,
                &format!(
                    "Excerpt #{id} role={role}: {}\n",
                    serde_json::to_string(&quote)?
                ),
                budget,
            kind,
            );
        }
        for (term, occurrences, messages, latest) in index.statistics(through, &relevant)? {
            append_bounded_kind(
                &mut text,
                &format!(
                    "Term {}: {occurrences} occurrences / {messages} messages; latest #{latest}\n",
                    serde_json::to_string(&term)?
                ),
                budget,
            kind,
            );
        }
    }
    // Spend the extra capacity on a deterministic handoff and exact read paths.
    recovery::handoff(&mut text, omitted, original_body, user, total_budget, kind);
    // A user-role context message is valid before an assistant/tool round on
    // chat-completions, Responses and Anthropic. Never counterfeit a tool result.
    Ok(ChatMessage::new(Role::User, text))
}

fn stub(msg: &mut ChatMessage, reference: Option<&ArchiveRef>, kind: super::tokenizer::Kind) {
    if !matches!(msg.role, Role::Tool | Role::Assistant)
        || text_tokens_kind(&msg.content, kind) < 1600
    {
        return;
    }
    let Some(reference) = reference else {
        return;
    };
    let preview: String = msg.content.chars().take(240).collect();
    msg.content = format!(
        "[DRSS live body stored in archive]\n{preview}\nRead message_load({}); follow next_offset.",
        reference.read_args()
    );
}

/// A shaped request plus display telemetry. The flag means condensed archive
/// context is in use, not merely that the DRSS setting is enabled.
pub struct ShapedRequest {
    pub history: Vec<ChatMessage>,
    pub drss_active: bool,
}

/// Where the deterministic trim starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trim {
    /// Above 75% of the window, down to 60%. Rooms, which have no fold lane.
    Band,
    /// The fold lane owns reduction: trim only what cannot fit the window.
    Fit,
    /// The fold failed: trim above the swap point, down to 60%.
    Fallback,
}

/// Request options of the main chat. Kept together so request construction
/// stays within the argument limit of the unflagged `shape`.
pub(crate) struct LiveSend {
    pub schemas: u64,
    pub computer_frames: bool,
    pub trim: Trim,
    /// The runtime's approved plan, repeated beside a fold summary.
    pub plan: Option<String>,
    /// Tokenizer for this route's model; o200k for identity-less callers.
    pub kind: super::tokenizer::Kind,
}

#[allow(clippy::too_many_arguments)]
pub fn shape(
    history: Vec<ChatMessage>,
    session_dir: &Path,
    settings: &Settings,
    user: &str,
    goal: &GoalWire,
    limits: &ContextLimits,
    schemas: u64,
    kind: super::tokenizer::Kind,
) -> Result<ShapedRequest> {
    shape_inner(
        history,
        session_dir,
        settings,
        user,
        goal,
        limits,
        LiveSend {
            schemas,
            computer_frames: false,
            trim: Trim::Band,
            plan: None,
            kind,
        },
    )
}

/// Same request construction as [`shape`], with the main chat's options.
pub(crate) fn shape_live(
    history: Vec<ChatMessage>,
    session_dir: &Path,
    settings: &Settings,
    user: &str,
    goal: &GoalWire,
    limits: &ContextLimits,
    send: LiveSend,
) -> Result<ShapedRequest> {
    shape_inner(history, session_dir, settings, user, goal, limits, send)
}

fn shape_inner(
    mut history: Vec<ChatMessage>,
    session_dir: &Path,
    settings: &Settings,
    user: &str,
    goal: &GoalWire,
    limits: &ContextLimits,
    send: LiveSend,
) -> Result<ShapedRequest> {
    let LiveSend {
        schemas,
        computer_frames,
        trim,
        plan,
        kind,
    } = send;
    if !settings.short_send_enabled || history.len() <= 1 {
        if computer_frames {
            super::frame::retain_latest_computer_frame(&mut history);
        }
        return Ok(ShapedRequest {
            history,
            drss_active: false,
        });
    }
    anyhow::ensure!(
        history[0].role == Role::System,
        "DRSS requires the leading system message"
    );
    let window = limits.effective_window;
    let reserve = limits.reserved_output(settings.max_output_tokens);
    let minimum_reply = reserve.min(4096);
    let fixed = message_tokens_kind(&history[0], kind) + schemas + FRAMING_TOKENS + OUTPUT_MARGIN;
    let normal_b = INDEX_MAX_TOKENS.min(window / 50);
    let normal_ceiling =
        (window * CEILING_PCT / 100).min(window.saturating_sub(fixed + reserve + normal_b));
    let mut index = match Index::load(session_dir) {
        Ok(index) => index,
        Err(error) => {
            // The 75% operating band alone must not interrupt a request that
            // still fits the complete model window with useful reply room.
            // A computer-use request is measured after its older frames are
            // omitted. That shortened text is not written into the archive.
            if computer_frames {
                super::frame::retain_latest_computer_frame(&mut history);
            }
            super::frame::retain_latest_browser_observation(&mut history);
            let body_tokens = history.iter().skip(1).map(|m| message_tokens_kind(m, kind)).sum::<u64>();
            anyhow::ensure!(fixed + body_tokens + minimum_reply <= window,
                "DRSS archive unavailable ({error}); cannot safely reduce context. Conversation preserved.");
            return Ok(ShapedRequest {
                history,
                drss_active: false,
            });
        }
    };
    let body = &history[1..];
    // Computer-use sends one frame. Charges and the live tail use that reduced
    // copy. Fingerprints, protection, and the archive index still see `body`.
    let browser_frames = body.iter().any(super::frame::is_browser_observation);
    let wire_charges = (computer_frames || browser_frames).then(|| {
        let mut copy = body.to_vec();
        if computer_frames {
            super::frame::retain_latest_computer_frame(&mut copy);
        }
        if browser_frames {
            super::frame::retain_latest_browser_observation(&mut copy);
        }
        copy
    });
    let charge = |start: usize, end: usize| -> u64 {
        (start..end)
            .map(|i| {
                wire_charges
                    .as_ref()
                    .map(|wire| message_tokens_kind(&wire[i], kind))
                    .unwrap_or_else(|| message_tokens_kind(&body[i], kind))
            })
            .sum()
    };
    let body_tokens = charge(0, body.len());
    let fold = index.fold().context("read DRSS fold summary")?;
    // Everything a summary stands for is off the wire.
    let floor = fold
        .as_ref()
        .map_or(index.boundary, |f| f.through.max(index.boundary));
    let pinned = fold
        .as_ref()
        .map(|f| super::fold::block(f, goal, plan.as_deref()))
        .transpose()?;
    let ids = archive_ids(&index, body);
    let missing = ids.iter().any(Option::is_none);
    let recovery =
        fixed + body_tokens + reserve > window || (missing && body_tokens > normal_ceiling);
    let b_budget = if recovery {
        RECOVERY_INDEX_MAX_TOKENS.min(window / 20)
    } else {
        normal_b
    };
    // Old sessions can have a full messages.json and a missing/partial SQLite
    // archive. Persist exact copies before any such message may leave the wire.
    let recovered = if missing && body_tokens > normal_ceiling {
        index
            .recover_missing(body, &ids)
            .context("archive legacy context for DRSS recovery")?
    } else {
        vec![None; body.len()]
    };
    let refs: Vec<_> = ids
        .iter()
        .zip(recovered)
        .map(|(id, recovered)| {
            id.map(ArchiveRef::Message)
                .or_else(|| recovered.map(ArchiveRef::Recovery))
        })
        .collect();
    // A fold summary was already bounded when it was written.
    let b_budget = pinned.as_ref().map_or(b_budget, |text| text_tokens_kind(text, kind));
    let available = window.saturating_sub(fixed + reserve + b_budget);
    let ceiling = match trim {
        Trim::Band => (window * CEILING_PCT / 100).min(available),
        Trim::Fit => available,
        Trim::Fallback => (window * super::fold::SWAP_PCT / 100).min(available),
    };
    let target = (window * TARGET_PCT / 100).min(ceiling);
    let rounds = rounds(body, &ids, &refs, floor);
    let mut boundary = floor;
    let mut keep: Vec<bool> = rounds.iter().map(|r| r.protected || !r.covered).collect();
    // Computer frames and older browser shots are already reduced on this copy.
    // Stubbing a fat tool body mutates only this copy; the transcript stays full.
    let mut shaped_body = wire_charges.clone().unwrap_or_else(|| body.to_vec());
    let shaped_charge = |body: &[ChatMessage], start: usize, end: usize| -> u64 {
        (start..end).map(|i| message_tokens_kind(&body[i], kind)).sum()
    };
    let mut tokens: u64 = rounds
        .iter()
        .zip(&keep)
        .filter(|(_, keep)| **keep)
        .map(|(round, _)| shaped_charge(&shaped_body, round.start, round.end))
        .sum();
    let mut stubbed_live = false;
    if tokens > ceiling {
        for (round, retained) in rounds.iter().zip(&mut keep) {
            if tokens <= target {
                break;
            }
            if round.protected || !*retained {
                continue;
            }
            let before = shaped_charge(&shaped_body, round.start, round.end);
            // A normal 60% trim may cross the target by one ordinary round.
            // Stub only when dropping this round would land far under it.
            let undershoot = target.saturating_sub(tokens.saturating_sub(before));
            if before >= 1600 && undershoot > 8_000 {
                let snapshot: Vec<String> = (round.start..round.end)
                    .map(|i| shaped_body[i].content.clone())
                    .collect();
                let mut stubbed = false;
                for i in round.start..round.end {
                    let prior = shaped_body[i].content.clone();
                    stub(&mut shaped_body[i], refs[i].as_ref(), kind);
                    stubbed |= shaped_body[i].content != prior;
                }
                let after = shaped_charge(&shaped_body, round.start, round.end);
                if stubbed && tokens.saturating_sub(before) + after <= ceiling {
                    tokens = tokens.saturating_sub(before) + after;
                    stubbed_live = true;
                    break;
                }
                for (offset, i) in (round.start..round.end).enumerate() {
                    shaped_body[i].content = snapshot[offset].clone();
                }
            }
            *retained = false;
            tokens = tokens.saturating_sub(before);
            boundary = boundary.max(round.archived_end.unwrap_or(0));
        }
    }
    // Previously covered history still counts as active on later requests,
    // even when this pass does not advance the boundary. /clear moves start_id
    // past the old boundary, so an empty/new conversation does not inherit it.
    let mut drss_active =
        boundary >= index.start_id || keep.iter().any(|retained| !retained) || stubbed_live;
    let omitted: Vec<_> = rounds
        .iter()
        .zip(&keep)
        .filter(|(_, keep)| !**keep)
        .flat_map(|(round, _)| {
            (round.start..round.end).filter_map(|i| refs[i].as_ref().map(|r| (i, r)))
        })
        .collect();
    let retained_indices: Vec<_> = rounds
        .iter()
        .zip(&keep)
        .filter(|(_, keep)| **keep)
        .flat_map(|(round, _)| round.start..round.end)
        .collect();
    let mut tail: Vec<_> = retained_indices
        .iter()
        .map(|i| shaped_body[*i].clone())
        .collect();
    let recovery_omitted = if recovery { omitted.as_slice() } else { &[] };
    let memory_key = memory_key(&index, boundary, user, goal, b_budget, recovery_omitted)?;
    let cached_memory = index.cached_memory(&memory_key)?.filter(|text| {
        text.starts_with("[DRSS archive index: generated context data]")
            && text_tokens_kind(text, kind) <= b_budget
    });
    let refresh_memory = pinned.is_none() && cached_memory.is_none();
    let b = match (pinned, cached_memory) {
        (Some(mut text), _) => {
            let through = fold.as_ref().map_or(boundary, |f| f.through);
            if boundary > through {
                text.push_str(&format!("Messages after #{through} up to #{boundary} were also left out and are not in the summary; find them with message_find.\n"));
            }
            ChatMessage::new(Role::User, text)
        }
        (None, Some(text)) => ChatMessage::new(Role::User, text),
        (None, None) => memory(
            &index,
            boundary,
            &tail,
            user,
            goal,
            b_budget,
            RecoveryContext {
                omitted: recovery_omitted,
                original_body: body,
            },
            kind,
        )?,
    };
    // Recovery borrows only real free room: A, B, schemas, framing, a useful D,
    // and the safety margin still fit W. The 300k operating cap never changes.
    let recovery_room = window.saturating_sub(fixed + message_tokens_kind(&b, kind) + minimum_reply);
    let archive_reads: HashSet<_> = body
        .iter()
        .flat_map(|m| m.tool_calls.iter().flatten())
        .filter(|call| matches!(call.function.name.as_str(), "message_find" | "message_load"))
        .map(|call| call.id.as_str())
        .collect();
    if tokens > recovery_room {
        // Preserve as much live evidence as possible. Reduce the largest
        // retrievable body first, stopping as soon as the complete request fits.
        let mut candidates: Vec<_> = tail
            .iter()
            .enumerate()
            .filter(|(i, msg)| {
                refs[retained_indices[*i]].is_some()
                    && matches!(msg.role, Role::Assistant | Role::Tool)
                    && text_tokens_kind(&msg.content, kind) >= 1600
                    && !msg
                        .tool_call_id
                        .as_deref()
                        .is_some_and(|id| archive_reads.contains(id))
            })
            .map(|(i, msg)| (i, text_tokens_kind(&msg.content, kind)))
            .collect();
        candidates.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        for (i, _) in candidates {
            if tokens <= recovery_room {
                break;
            }
            let before = message_tokens_kind(&tail[i], kind);
            let before_content = tail[i].content.clone();
            stub(&mut tail[i], refs[retained_indices[i]].as_ref(), kind);
            drss_active |= tail[i].content != before_content;
            tokens = tokens.saturating_sub(before) + message_tokens_kind(&tail[i], kind);
        }
    }
    anyhow::ensure!(tokens <= recovery_room,
        "DRSS recovery cannot fit the active request/tool metadata into the {window}-token window even after archiving older context. Conversation preserved; the active input alone needs {tokens} estimated tokens, with {recovery_room} available.");
    let mut output = Vec::with_capacity(tail.len() + 2);
    output.push(history[0].clone());
    if !b.content.is_empty() {
        output.push(b.clone());
    }
    output.extend(tail);
    anyhow::ensure!(prompt_tokens_kind(&output, schemas, kind) + minimum_reply + OUTPUT_MARGIN <= window,
        "DRSS cannot fit system, memory, live context and reply reserve into {window} tokens. Conversation preserved.");
    let recovered_keys: Vec<_> = omitted
        .iter()
        .filter_map(|(_, r)| match r {
            ArchiveRef::Recovery(r) => Some(r.key.as_str()),
            _ => None,
        })
        .collect();
    index
        .save_coverage(
            boundary,
            &recovered_keys,
            refresh_memory.then_some((memory_key.as_str(), b.content.as_str())),
        )
        .context("persist DRSS archive coverage")?;
    Ok(ShapedRequest {
        history: output,
        drss_active,
    })
}
