//! Stream state machine: one stream-json line in, koma actions out.
//!
//! | line | action |
//! |---|---|
//! | `system/init` | record session id / model; safety check on EVERY init |
//! | `message_start` | reset the round; take input + cache usage (context %) |
//! | `text_delta` | `Token` |
//! | `thinking_delta` (non-empty) | `Reasoning`; `signature_delta` ignored |
//! | `tool_use` start + `input_json_delta` | accumulate args (4 MB cap) |
//! | `message_delta` | output tokens + `stop_reason` |
//! | `message_stop`, `tool_use` with koma tools | `Usage`, `ToolCalls`, `Done` |
//! | `message_stop`, `tool_use` foreign only | nothing; the CLI answers it itself |
//! | `message_stop`, refusal / max_tokens / ctx exceeded | `Usage`, `Error` |
//! | `message_stop`, other | `Usage`; `Done` on `result` (or the caller's grace) |
//! | `rate_limit_event` | [`MapOut::Limits`] |
//! | `system/api_retry` | `Retrying`; `authentication_failed` → not signed in |
//! | `result` | context window; error rows; `Done` |
//! | `assistant` / `user` / hooks / status / thinking_tokens | skipped |
//!
//! Lines with `parent_tool_use_id` set are skipped.

use std::collections::BTreeMap;

use crate::dto::chat::{FunctionCall, ToolCall};
use crate::service::StreamEvent;

use super::detect::DetectError;
use super::errors::{self, PlanError};
use super::wire::{self, BlockStart, Delta, Event};

/// The MCP server name koma registers; tool names arrive as `mcp__koma__<wire>`.
pub const TOOL_PREFIX: &str = "mcp__koma__";

/// Cap on one tool call's accumulated JSON arguments.
pub const ARGS_CAP: usize = 4 * 1024 * 1024;

/// One koma tool call announced by the stream (wire name, before un-mapping).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announced {
    pub id: String,
    pub wire_name: String,
    pub args: String,
}

/// What the reader must do for one line.
#[derive(Debug)]
pub enum MapOut {
    /// Forward to the attached round, if any.
    Ev(StreamEvent),
    /// Announce koma tool calls to the MCP bridge (before `Done` is forwarded).
    ToolRound(Vec<Announced>),
    /// A non-tool message stopped; `Done` follows on `result` (or the grace).
    TextStopped,
    /// The round is over (after `Done` or `Error`): detach it.
    Finished,
    /// Kill the child; the message is forwarded as `Error`, then `Finished`.
    Fatal(PlanError),
    /// A `rate_limit_event`.
    Limits(wire::RateLimitInfo),
    /// `result.modelUsage[*].contextWindow`.
    ContextWindow(u64),
    /// `system/init` passed the safety check.
    Init,
    /// A `result` line arrived (the CLI turn is over).
    TurnOver,
}

#[derive(Debug, Default)]
struct ToolAcc {
    id: String,
    name: String,
    args: String,
    oversize: bool,
}

#[derive(Debug, Default)]
struct RoundAcc {
    prompt: u64,
    cached: u64,
    completion: u64,
    stop_reason: Option<String>,
    tools: BTreeMap<u64, ToolAcc>,
}

/// Maps lines to actions. One per child.
pub struct Mapper {
    /// One-shot children may also expose `StructuredOutput` (`--json-schema`).
    oneshot: bool,
    acc: RoundAcc,
    /// The last `system/init` session id.
    pub session_id: Option<String>,
    /// The concrete model id the CLI resolved (display only).
    pub model_id: Option<String>,
    /// The round already finished before this turn's `result` (an error stop
    /// reason, or the caller's grace timer): the late `result` is consumed
    /// silently instead of finishing the NEXT round.
    finished_early: bool,
}

/// Whether `wire` (without prefix) is a tool koma serves.
pub trait Names {
    fn koma_name(&self, wire: &str) -> Option<String>;
}

impl<F: Fn(&str) -> Option<String>> Names for F {
    fn koma_name(&self, wire: &str) -> Option<String> {
        self(wire)
    }
}

impl Mapper {
    pub fn new(oneshot: bool) -> Self {
        Self {
            oneshot,
            acc: RoundAcc::default(),
            session_id: None,
            model_id: None,
            finished_early: false,
        }
    }

    /// The caller ended the round itself (grace timer); swallow the late `result`.
    pub fn mark_finished_early(&mut self) {
        self.finished_early = true;
    }

    fn usage_event(&self) -> StreamEvent {
        StreamEvent::Usage {
            prompt_tokens: self.acc.prompt,
            completion_tokens: self.acc.completion,
            cached_tokens: self.acc.cached,
            cost: 0.0,
        }
    }

    fn take_usage(&mut self, u: &wire::Usage, with_input: bool) {
        if with_input {
            let input = u.input_tokens.unwrap_or(0)
                + u.cache_read_input_tokens.unwrap_or(0)
                + u.cache_creation_input_tokens.unwrap_or(0);
            if input > 0 {
                self.acc.prompt = input;
                self.acc.cached = u.cache_read_input_tokens.unwrap_or(0);
            }
        }
        if let Some(o) = u.output_tokens {
            self.acc.completion = o;
        }
    }

    /// Safety check for every `system/init` (review: re-run on each turn).
    fn check_init(&self, init: &wire::Init) -> Result<(), PlanError> {
        if let Some(src) = init.api_key_source.as_deref() {
            if src != "none" {
                return Err(PlanError::Detect(DetectError::ApiKey));
            }
        }
        let foreign: Vec<&str> = init
            .tools
            .iter()
            .map(String::as_str)
            .filter(|t| !t.starts_with(TOOL_PREFIX))
            .filter(|t| !(self.oneshot && *t == "StructuredOutput"))
            .collect();
        if !foreign.is_empty() {
            let mut names = foreign.iter().take(5).copied().collect::<Vec<_>>().join(", ");
            if foreign.len() > 5 {
                names.push_str(", …");
            }
            return Err(PlanError::Safety {
                detail: format!("the claude CLI offered tools koma did not ask for ({names})."),
            });
        }
        if !self.oneshot {
            match init.mcp_servers.iter().find(|s| s.name == "koma") {
                Some(s) if s.status == "connected" => {}
                Some(s) => {
                    return Err(PlanError::Safety {
                        detail: format!(
                            "the claude CLI could not connect to koma's tool bridge (status: {}).",
                            s.status
                        ),
                    })
                }
                None => {
                    return Err(PlanError::Safety {
                        detail: "the claude CLI did not load koma's tool bridge.".into(),
                    })
                }
            }
        }
        Ok(())
    }

    /// Feed one line (without its newline).
    pub fn feed(&mut self, line: &[u8], names: &dyn Names) -> Vec<MapOut> {
        let mut out = Vec::new();
        let head: wire::Head = match serde_json::from_slice(line) {
            Ok(h) => h,
            Err(_) => return out,
        };
        if head.parent_tool_use_id.is_some() {
            return out;
        }
        match (head.kind.as_str(), head.subtype.as_deref()) {
            ("system", Some("init")) => {
                let Ok(init) = serde_json::from_slice::<wire::Init>(line) else {
                    return out;
                };
                if let Err(e) = self.check_init(&init) {
                    out.push(MapOut::Fatal(e));
                    return out;
                }
                self.session_id = init.session_id.clone().or(self.session_id.take());
                if init.model.is_some() {
                    self.model_id = init.model.clone();
                }
                out.push(MapOut::Init);
            }
            ("system", Some("api_retry")) => {
                let r: wire::ApiRetry = serde_json::from_slice(line).unwrap_or_default();
                let err = r.error.as_ref().and_then(wire::value_text).unwrap_or_default();
                if err == "authentication_failed" {
                    out.push(MapOut::Fatal(PlanError::Detect(DetectError::NotSignedIn)));
                    return out;
                }
                if let Some(e) = errors::classify_error_text(&err) {
                    out.push(MapOut::Fatal(e));
                    return out;
                }
                out.push(MapOut::Ev(StreamEvent::Retrying {
                    attempt: r.attempt.unwrap_or(1).saturating_add(1),
                    max: r.max_retries.unwrap_or(0).saturating_add(1),
                    delay_ms: r.retry_delay_ms.unwrap_or(0),
                }));
            }
            ("stream_event", _) => {
                let Ok(sl) = serde_json::from_slice::<wire::StreamLine>(line) else {
                    return out;
                };
                self.on_event(sl.event, names, &mut out);
            }
            ("rate_limit_event", _) => {
                if let Ok(r) = serde_json::from_slice::<wire::RateLimitLine>(line) {
                    out.push(MapOut::Limits(r.rate_limit_info));
                }
            }
            ("result", _) => {
                let r: wire::ResultLine = serde_json::from_slice(line).unwrap_or_default();
                if let Some(n) = r.context_window() {
                    out.push(MapOut::ContextWindow(n));
                }
                out.push(MapOut::TurnOver);
                if std::mem::take(&mut self.finished_early) {
                    self.acc = RoundAcc::default();
                    return out;
                }
                if let Some(e) = errors::from_result(&r) {
                    out.push(MapOut::Ev(StreamEvent::Error(e.to_string())));
                } else {
                    out.push(MapOut::Ev(StreamEvent::Done));
                }
                out.push(MapOut::Finished);
                self.acc = RoundAcc::default();
            }
            // assistant / user frames, hooks, status, thinking_tokens: skipped.
            _ => {}
        }
        out
    }

    fn on_event(&mut self, ev: Event, names: &dyn Names, out: &mut Vec<MapOut>) {
        match ev {
            Event::MessageStart { message } => {
                self.acc.tools.clear();
                self.acc.stop_reason = None;
                if let Some(u) = message.usage {
                    self.take_usage(&u, true);
                }
            }
            Event::ContentBlockStart {
                index,
                content_block,
            } => {
                if let BlockStart::ToolUse { id, name } = content_block {
                    self.acc.tools.insert(
                        index,
                        ToolAcc {
                            id,
                            name,
                            ..ToolAcc::default()
                        },
                    );
                }
            }
            Event::ContentBlockDelta { index, delta } => match delta {
                Delta::TextDelta { text } => {
                    if !text.is_empty() {
                        out.push(MapOut::Ev(StreamEvent::Token(text)));
                    }
                }
                Delta::ThinkingDelta { thinking } => {
                    if let Some(t) = thinking.filter(|t| !t.is_empty()) {
                        out.push(MapOut::Ev(StreamEvent::Reasoning(t)));
                    }
                }
                Delta::InputJsonDelta { partial_json } => {
                    if let Some(acc) = self.acc.tools.get_mut(&index) {
                        if acc.args.len() + partial_json.len() > ARGS_CAP {
                            acc.oversize = true;
                            acc.args = String::new();
                        } else if !acc.oversize {
                            acc.args.push_str(&partial_json);
                        }
                    }
                }
                Delta::Other => {}
            },
            Event::ContentBlockStop { .. } | Event::Other => {}
            Event::MessageDelta { delta, usage } => {
                if let Some(sr) = delta.stop_reason {
                    self.acc.stop_reason = Some(sr);
                }
                if let Some(u) = usage {
                    self.take_usage(&u, false);
                }
            }
            Event::MessageStop => self.on_stop(names, out),
        }
    }

    fn on_stop(&mut self, names: &dyn Names, out: &mut Vec<MapOut>) {
        let stop = self.acc.stop_reason.clone().unwrap_or_default();
        if stop == "tool_use" {
            let tools = std::mem::take(&mut self.acc.tools);
            let mut announced = Vec::new();
            let mut calls = Vec::new();
            for (_, t) in tools {
                let Some(wire) = t.name.strip_prefix(TOOL_PREFIX) else {
                    continue; // foreign: the CLI answers it itself
                };
                let Some(koma) = names.koma_name(wire) else {
                    continue;
                };
                let args = if t.oversize {
                    // Let koma's dispatcher reject it; never forward 4 MB+ of JSON.
                    "{\"error\":\"arguments exceeded 4 MB and were dropped\"}".to_string()
                } else if t.args.trim().is_empty() {
                    "{}".to_string()
                } else {
                    t.args
                };
                announced.push(Announced {
                    id: t.id.clone(),
                    wire_name: wire.to_string(),
                    args: args.clone(),
                });
                calls.push(ToolCall {
                    id: t.id,
                    kind: "function".into(),
                    function: FunctionCall {
                        name: koma,
                        arguments: args,
                    },
                });
            }
            if calls.is_empty() {
                // Only foreign tools: the CLI answers them and keeps streaming.
                return;
            }
            out.push(MapOut::ToolRound(announced));
            out.push(MapOut::Ev(self.usage_event()));
            out.push(MapOut::Ev(StreamEvent::ToolCalls(calls)));
            out.push(MapOut::Ev(StreamEvent::Done));
            out.push(MapOut::Finished);
            return;
        }
        self.acc.tools.clear();
        out.push(MapOut::Ev(self.usage_event()));
        if let Some(e) = errors::from_stop_reason(&stop) {
            out.push(MapOut::Ev(StreamEvent::Error(e.to_string())));
            out.push(MapOut::Finished);
            self.finished_early = true;
            return;
        }
        out.push(MapOut::TextStopped);
    }
}
