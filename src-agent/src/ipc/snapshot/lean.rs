//! Per-client sub-agent shaping for `session_patch` clients (`ClientSync::session_patch`).
//!
//! Two passes, both no-ops for every other client (they are never called for them):
//!
//! - [`lean_for_client`] shapes the snapshot a client DIFFS against (its baseline): no
//!   transcripts, and only the VIEWED agent keeps its body. Every other agent keeps a
//!   short `live_text` head, so once its report outgrows the head its token churn stops
//!   changing the projection and produces no frame at all.
//! - [`trim_for_wire`] / [`body_for_wire`] / [`row_for_wire`] cut what is SENT (never the
//!   baseline): the viewed agent's newest messages up to a count + byte budget, and the
//!   tail of its live text.

use crate::ipc::proto::{StateSnapshot, SubAgentSnapshot, SubagentBody};

/// The viewed agent's wire body keeps at most this many newest messages.
pub const VIEWED_AGENT_MESSAGES: usize = 40;
/// ...and at most this many bytes of message content (always at least one message).
pub const VIEWED_AGENT_BYTES: usize = 256 * 1024;
/// The viewed agent's `live_text` on the wire is its last this-many bytes.
pub const VIEWED_AGENT_LIVE_BYTES: usize = 64 * 1024;
/// A non-viewed agent's `live_text` is cut to its first this-many chars (the terminal
/// panel shows the first 200).
pub const LEAN_LIVE_HEAD_CHARS: usize = 256;

/// Index (into `session.subagents`) of the agent this snapshot's client views in session
/// `session_id`: only the foreground session has one, at `global.agent_viewer`.
pub fn viewed_agent(snap: &StateSnapshot, session_id: &str) -> Option<usize> {
    if snap.foreground_id.as_deref() == Some(session_id) {
        snap.global.agent_viewer
    } else {
        None
    }
}

/// Shape a `session_patch` client's baseline: every transcript emptied, and every
/// non-viewed agent loses `messages` / `committed_reasoning` and keeps only the first
/// [`LEAN_LIVE_HEAD_CHARS`] chars of `live_text`. The viewed agent stays whole so
/// appends to it can be detected.
pub fn lean_for_client(snap: &mut StateSnapshot) {
    let fg = snap.foreground_id.clone();
    let viewer = snap.global.agent_viewer;
    let panel_open = snap.global.subagents_open;
    for session in &mut snap.sessions {
        let viewed = if fg.as_deref() == Some(session.id.as_str()) {
            viewer
        } else {
            None
        };
        for (i, agent) in session.subagents.iter_mut().enumerate() {
            agent.transcript = Vec::new();
            if viewed != Some(i) {
                agent.messages = Vec::new();
                agent.committed_reasoning = Vec::new();
                cut_head_chars(&mut agent.live_text, LEAN_LIVE_HEAD_CHARS);
                // The terminal never reads `steps`; zeroing it while the panel is closed
                // keeps a hidden agent's step count from emitting a patch per step.
                if !panel_open {
                    agent.steps = 0;
                }
            }
        }
    }
}

/// Cut what a `session_patch` client is SENT in a full snapshot: each agent's messages to
/// the newest [`VIEWED_AGENT_MESSAGES`] / [`VIEWED_AGENT_BYTES`] (recording the cut in
/// `messages_base`) and its `live_text` to the last [`VIEWED_AGENT_LIVE_BYTES`]. After
/// [`lean_for_client`] only the viewed agent has anything to cut.
pub fn trim_for_wire(snap: &mut StateSnapshot) {
    for session in &mut snap.sessions {
        for agent in &mut session.subagents {
            let base = wire_base(agent);
            if base > 0 {
                agent.messages.drain(..base);
                let r = base.min(agent.committed_reasoning.len());
                agent.committed_reasoning.drain(..r);
                agent.messages_base += base;
            }
            cut_tail_bytes(&mut agent.live_text, VIEWED_AGENT_LIVE_BYTES);
        }
    }
}

/// The wire body of `agent`, cut like [`trim_for_wire`].
pub fn body_for_wire(agent: &SubAgentSnapshot) -> SubagentBody {
    let base = wire_base(agent);
    SubagentBody {
        id: agent.id,
        messages_base: agent.messages_base + base,
        messages: agent.messages[base..].to_vec(),
        committed_reasoning: agent
            .committed_reasoning
            .get(base..)
            .map(<[_]>::to_vec)
            .unwrap_or_default(),
    }
}

/// The wire row of `agent`: no body, no transcript, `live_text` tail-cut.
pub fn row_for_wire(agent: &SubAgentSnapshot) -> SubAgentSnapshot {
    let mut live_text = agent.live_text.clone();
    cut_tail_bytes(&mut live_text, VIEWED_AGENT_LIVE_BYTES);
    SubAgentSnapshot {
        id: agent.id,
        name: agent.name.clone(),
        label: agent.label.clone(),
        status: agent.status.clone(),
        detached: agent.detached,
        blocking: agent.blocking,
        steps: agent.steps,
        transcript: Vec::new(),
        messages: Vec::new(),
        live_text,
        latest: agent.latest.clone(),
        committed_reasoning: Vec::new(),
        messages_base: 0,
    }
}

/// How many of `agent`'s oldest messages to cut: the kept suffix is the longest one with
/// at most [`VIEWED_AGENT_MESSAGES`] messages and [`VIEWED_AGENT_BYTES`] bytes, and never
/// empty when there are messages.
fn wire_base(agent: &SubAgentSnapshot) -> usize {
    let msgs = &agent.messages;
    let mut start = msgs.len();
    let mut bytes = 0usize;
    while start > 0 {
        let i = start - 1;
        let m = &msgs[i];
        let size = m.content.len()
            + m.tool_calls
                .iter()
                .flatten()
                .map(|c| c.function.arguments.len() + c.function.name.len())
                .sum::<usize>()
            + agent
                .committed_reasoning
                .get(i)
                .and_then(|r| r.as_ref())
                .map_or(0, String::len);
        let kept = msgs.len() - start;
        if kept >= VIEWED_AGENT_MESSAGES || (kept > 0 && bytes + size > VIEWED_AGENT_BYTES) {
            break;
        }
        bytes += size;
        start = i;
    }
    start
}

/// Keep the first `chars` chars of `s`.
fn cut_head_chars(s: &mut String, chars: usize) {
    if let Some((idx, _)) = s.char_indices().nth(chars) {
        s.truncate(idx);
    }
}

/// Keep the last `bytes` bytes of `s` (rounded inward to a char boundary).
fn cut_tail_bytes(s: &mut String, bytes: usize) {
    if s.len() > bytes {
        let mut start = s.len() - bytes;
        while !s.is_char_boundary(start) {
            start += 1;
        }
        s.drain(..start);
    }
}
