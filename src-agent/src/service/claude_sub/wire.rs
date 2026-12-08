//! Minimal serde types for the claude CLI's stream-json lines, and the stdin
//! frame builder.
//!
//! Only the keys koma acts on are declared; serde skips every other key with
//! `IgnoredAny` (no allocation). In particular the `result` line type declares no
//! `credential_expires_at`, `total_cost_usd` or account field, so those are never
//! held in memory past the scan, and `assistant` / `user` frames are never parsed
//! beyond their [`Head`].

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{json, Value};

/// The first pass over every line: its type, subtype and sub-agent marker.
#[derive(Debug, Default, Deserialize)]
pub struct Head {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub subtype: Option<String>,
    /// Set on lines produced inside a CLI sub-agent. koma never asks for one
    /// (`--tools ""` removes the Task tool), but such lines are skipped anyway.
    #[serde(default)]
    pub parent_tool_use_id: Option<String>,
}

/// `{"type":"system","subtype":"init",…}`. Re-emitted at the start of every turn
/// of a persistent child.
#[derive(Debug, Default, Deserialize)]
pub struct Init {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub mcp_servers: Vec<McpServerStatus>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(rename = "apiKeySource", default)]
    pub api_key_source: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct McpServerStatus {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: String,
}

/// `{"type":"system","subtype":"api_retry",…}` (SDK `SDKAPIRetryMessage`).
#[derive(Debug, Default, Deserialize)]
pub struct ApiRetry {
    #[serde(default)]
    pub attempt: Option<u32>,
    #[serde(default)]
    pub max_retries: Option<u32>,
    #[serde(default)]
    pub retry_delay_ms: Option<u64>,
    /// Error category, e.g. `"authentication_failed"`, `"rate_limit"`.
    #[serde(default)]
    pub error: Option<Value>,
}

/// `{"type":"stream_event","event":{…}}`.
#[derive(Debug, Deserialize)]
pub struct StreamLine {
    pub event: Event,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    MessageStart {
        message: MessageStart,
    },
    ContentBlockStart {
        index: u64,
        content_block: BlockStart,
    },
    ContentBlockDelta {
        index: u64,
        delta: Delta,
    },
    ContentBlockStop {
        #[allow(dead_code)]
        index: u64,
    },
    MessageDelta {
        #[serde(default)]
        delta: MessageDeltaBody,
        #[serde(default)]
        usage: Option<Usage>,
    },
    MessageStop,
    #[serde(other)]
    Other,
}

#[derive(Debug, Default, Deserialize)]
pub struct MessageStart {
    #[serde(default)]
    pub usage: Option<Usage>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlockStart {
    ToolUse {
        id: String,
        name: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::enum_variant_names)] // Mirrors the wire's `*_delta` type names.
pub enum Delta {
    TextDelta {
        #[serde(default)]
        text: String,
    },
    /// Empty `thinking` under the default "updates" display; prose under
    /// `--thinking-display summarized`.
    ThinkingDelta {
        #[serde(default)]
        thinking: Option<String>,
    },
    InputJsonDelta {
        #[serde(default)]
        partial_json: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Default, Deserialize)]
pub struct MessageDeltaBody {
    #[serde(default)]
    pub stop_reason: Option<String>,
}

#[derive(Debug, Default, Clone, Copy, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
}

/// `{"type":"rate_limit_event","rate_limit_info":{…}}`.
#[derive(Debug, Deserialize)]
pub struct RateLimitLine {
    pub rate_limit_info: RateLimitInfo,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitInfo {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub resets_at: Option<i64>,
    #[serde(default)]
    pub rate_limit_type: Option<String>,
    #[serde(default)]
    pub utilization: Option<f64>,
    #[serde(default)]
    pub is_using_overage: Option<bool>,
    #[serde(default)]
    pub overage_in_use: Option<bool>,
    #[serde(default)]
    pub unified_windows: Option<BTreeMap<String, WindowInfo>>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    #[serde(default)]
    pub utilization: Option<f64>,
    #[serde(default)]
    pub resets_at: Option<i64>,
    #[serde(default)]
    pub status: Option<String>,
}

/// `{"type":"result",…}`. Deliberately declares no credential, cost or account
/// field: they are skipped by serde and never parsed or logged.
#[derive(Debug, Default, Deserialize)]
pub struct ResultLine {
    #[serde(default)]
    pub subtype: Option<String>,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub api_error_status: Option<Value>,
    /// The final text, or the error text on an error result.
    #[serde(default)]
    pub result: Option<Value>,
    /// Error strings on `error_*` subtypes.
    #[serde(default)]
    pub errors: Option<Vec<Value>>,
    #[serde(rename = "modelUsage", default)]
    pub model_usage: Option<BTreeMap<String, ModelUsage>>,
    /// `--json-schema` output (one-shot path).
    #[serde(default)]
    #[allow(dead_code)] // Read by the one-shot path (U5).
    pub structured_output: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    #[serde(default)]
    pub context_window: Option<u64>,
}

impl ResultLine {
    /// The largest context window any model of the turn reported.
    pub fn context_window(&self) -> Option<u64> {
        self.model_usage
            .as_ref()?
            .values()
            .filter_map(|m| m.context_window)
            .max()
    }

    /// The text the error channel of this result carries (result text plus any
    /// `errors` strings), for classification only.
    pub fn error_text(&self) -> String {
        let mut out = String::new();
        if let Some(Value::String(s)) = &self.result {
            out.push_str(s);
        }
        for e in self.errors.iter().flatten() {
            if let Value::String(s) = e {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(s);
            }
        }
        out
    }
}

/// Render a JSON value that may be a number or a string as text.
pub fn value_text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

// ─── stdin frames ────────────────────────────────────────────────────────────

/// One content block of a stdin user frame.
#[derive(Debug, Clone, PartialEq)]
pub enum UserBlock {
    Text(String),
    /// A base64 image: (media type, base64 data).
    Image { mime: String, data: String },
}

impl UserBlock {
    fn to_json(&self) -> Value {
        match self {
            UserBlock::Text(t) => json!({"type": "text", "text": t}),
            UserBlock::Image { mime, data } => json!({
                "type": "image",
                "source": {"type": "base64", "media_type": mime, "data": data},
            }),
        }
    }
}

/// Serialise one stream-json user frame (newline-terminated).
pub fn user_frame(blocks: &[UserBlock]) -> Vec<u8> {
    let content: Vec<Value> = blocks.iter().map(UserBlock::to_json).collect();
    let frame = json!({
        "type": "user",
        "message": {"role": "user", "content": content},
        "parent_tool_use_id": null,
        "session_id": "",
    });
    let mut out = serde_json::to_vec(&frame).unwrap_or_default();
    out.push(b'\n');
    out
}

/// Split a `data:<mime>;base64,<data>` URL into (mime, data).
pub fn split_data_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let mime = meta.strip_suffix(";base64")?;
    Some((mime.to_string(), data.to_string()))
}
