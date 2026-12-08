//! Error classification and user-facing messages for the Plan transport.
//!
//! Every error is a non-retryable [`crate::service::StreamEvent::Error`]; nothing
//! ever re-routes to Credit or koma/apple.
//!
//! The extra-usage pattern ([`is_extra_usage`]) runs ONLY on error channels: error
//! results, `api_retry` errors and the stderr ring. It is never run on model text,
//! which could quote the phrase.

use std::collections::VecDeque;
use std::sync::OnceLock;

use super::detect::{redact_emails, DetectError};

/// stderr bytes kept per child (the newest win).
pub const STDERR_RING: usize = 64 * 1024;

/// Bounded ring of a child's newest stderr bytes. Redacted on the way out.
#[derive(Debug, Default)]
pub struct StderrRing {
    buf: VecDeque<u8>,
}

impl StderrRing {
    pub fn push(&mut self, bytes: &[u8]) {
        if bytes.len() >= STDERR_RING {
            self.buf.clear();
            self.buf.extend(&bytes[bytes.len() - STDERR_RING..]);
            return;
        }
        let over = (self.buf.len() + bytes.len()).saturating_sub(STDERR_RING);
        self.buf.drain(..over);
        self.buf.extend(bytes);
    }

    /// The ring as UI-safe text ([`ui_safe`]).
    pub fn text(&self) -> String {
        let (a, b) = self.buf.as_slices();
        let mut v = Vec::with_capacity(a.len() + b.len());
        v.extend_from_slice(a);
        v.extend_from_slice(b);
        ui_safe(&String::from_utf8_lossy(&v))
    }

    /// The last non-empty line, capped and redacted (for one-line messages).
    pub fn last_line(&self) -> String {
        let text = self.text();
        let line = text
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        line.chars().take(240).collect()
    }
}

/// Scrub CLI-originated text (stderr, error results) before it reaches koma's UI:
/// redact anything email-shaped and never name the CLI's product.
pub fn ui_safe(text: &str) -> String {
    redact_emails(text).replace("Claude Code", "the claude CLI")
}

/// The classified failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// Detect failed (binary missing, too old, signed out, API key, …).
    Detect(DetectError),
    /// The CLI said this request draws from extra usage / usage credits.
    ExtraUsage,
    /// A `rate_limit_event` reported overage in use; hard stop (default).
    Overage { resets_at: Option<i64> },
    /// `status: "rejected"`: the plan limit is reached.
    LimitReached { resets_at: Option<i64> },
    Refusal,
    MaxTokens,
    ContextExceeded,
    /// An error result or API error the rows above do not cover.
    Api { detail: String },
    /// The child exited or closed stdout mid-round.
    Crashed { detail: String },
    /// The `system/init` safety check failed.
    Safety { detail: String },
    /// The machine-wide cap of live session children is reached.
    Busy { max: usize },
}

/// Seconds until `resets_at` as "in 3h 12m" (or "soon").
pub fn resets_in(resets_at: i64, now: i64) -> String {
    let secs = resets_at - now;
    if secs <= 60 {
        return "soon".into();
    }
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    if h >= 48 {
        format!("in {}d {}h", h / 24, h % 24)
    } else if h > 0 {
        format!("in {h}h {m}m")
    } else {
        format!("in {m}m")
    }
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let now = now_unix();
        match self {
            PlanError::Detect(e) => write!(f, "{e}"),
            PlanError::ExtraUsage => write!(
                f,
                "ClaudeAI (Plan) stopped: the claude CLI says requests from koma now draw from \
                 extra usage, not your plan. The request that triggered this may already have \
                 been billed as extra usage. Nothing more was sent. If this repeats, start \
                 koma with the environment variable KOMA_PLAN_PROMPT_MODE=append (the CLI's \
                 own system prompt plus koma's)."
            ),
            PlanError::Overage { resets_at } => {
                write!(
                    f,
                    "ClaudeAI (Plan) stopped: the claude CLI reported that extra usage (overage) \
                     is in use. The request that tripped this was already billed. koma will not \
                     send more Plan requests"
                )?;
                match resets_at {
                    Some(t) if *t > now => write!(f, " until the limit resets {}.", resets_in(*t, now))?,
                    _ => write!(f, " until the limit resets.")?,
                }
                write!(f, " {}", super::limits::OVERAGE_HELP)
            }
            PlanError::LimitReached { resets_at } => match resets_at {
                Some(t) if *t > now => write!(f, "Plan limit reached; resets {}.", resets_in(*t, now)),
                _ => write!(f, "Plan limit reached."),
            },
            PlanError::Refusal => write!(f, "The model declined this request (refusal)."),
            PlanError::MaxTokens => write!(
                f,
                "The reply hit the model's output limit and was cut off. Ask it to continue."
            ),
            PlanError::ContextExceeded => write!(
                f,
                "The conversation no longer fits the model's context window. Run /compact, then retry."
            ),
            PlanError::Api { detail } => write!(f, "The claude CLI reported an error: {detail}"),
            PlanError::Crashed { detail } => {
                if detail.is_empty() {
                    write!(f, "The claude CLI stopped unexpectedly.")
                } else {
                    write!(f, "The claude CLI stopped unexpectedly: {detail}")
                }
            }
            PlanError::Safety { detail } => write!(f, "ClaudeAI (Plan) stopped for safety: {detail}"),
            PlanError::Busy { max } => write!(
                f,
                "ClaudeAI (Plan) is already running {max} sessions on this machine (the limit). \
                 Close one, or wait for an idle one to stop (10 minutes), then retry."
            ),
        }
    }
}

fn extra_usage_re() -> Option<&'static regex::Regex> {
    static RE: OnceLock<Option<regex::Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)third-party apps now draw from your extra usage|out of extra usage|draws? from your usage credits",
        )
        .ok()
    })
    .as_ref()
}

/// The extra-usage / usage-credits phrase. ERROR CHANNELS ONLY.
pub fn is_extra_usage(text: &str) -> bool {
    match extra_usage_re() {
        Some(re) => re.is_match(text),
        None => {
            let t = text.to_ascii_lowercase();
            t.contains("extra usage") || t.contains("usage credits")
        }
    }
}

/// Signed-out phrases the CLI prints on stderr or in error results.
pub fn is_signed_out(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("not logged in")
        || t.contains("authentication_failed")
        || t.contains("please run /login")
        || t.contains("run `claude auth login`")
        || t.contains("oauth token has expired")
        || t.contains("invalid api key")
}

/// Classify text from an ERROR channel. `None` = nothing specific matched.
pub fn classify_error_text(text: &str) -> Option<PlanError> {
    if is_extra_usage(text) {
        return Some(PlanError::ExtraUsage);
    }
    if is_signed_out(text) {
        return Some(PlanError::Detect(DetectError::NotSignedIn));
    }
    None
}

/// Map a message `stop_reason` to an error, for the explicit rows.
pub fn from_stop_reason(stop_reason: &str) -> Option<PlanError> {
    match stop_reason {
        "refusal" => Some(PlanError::Refusal),
        "max_tokens" => Some(PlanError::MaxTokens),
        "model_context_window_exceeded" => Some(PlanError::ContextExceeded),
        _ => None,
    }
}

/// Map a `result` line to an error. `None` = success. A `stop_reason` of
/// `tool_use` on a successful result (the `--json-schema` path) is not a failure.
pub fn from_result(r: &super::wire::ResultLine) -> Option<PlanError> {
    let subtype = r.subtype.as_deref().unwrap_or("success");
    if !r.is_error && subtype == "success" {
        return r.stop_reason.as_deref().and_then(from_stop_reason);
    }
    let text = r.error_text();
    if let Some(e) = classify_error_text(&text) {
        return Some(e);
    }
    let status = r.api_error_status.as_ref().and_then(super::wire::value_text);
    match status.as_deref() {
        Some("401") | Some("403") => return Some(PlanError::Detect(DetectError::NotSignedIn)),
        Some("429") => return Some(PlanError::LimitReached { resets_at: None }),
        _ => {}
    }
    if let Some(e) = r.stop_reason.as_deref().and_then(from_stop_reason) {
        return Some(e);
    }
    let mut detail = subtype.replace('_', " ");
    if let Some(s) = status {
        detail.push_str(&format!(" (status {s})"));
    }
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if !line.is_empty() {
        let line: String = line.chars().take(240).collect();
        detail.push_str(": ");
        detail.push_str(&ui_safe(&line));
    }
    Some(PlanError::Api { detail })
}

/// Classify a child that exited (or closed stdout) mid-round from its stderr.
pub fn from_exit(stderr: &StderrRing) -> PlanError {
    let text = stderr.text();
    if let Some(e) = classify_error_text(&text) {
        return e;
    }
    PlanError::Crashed {
        detail: stderr.last_line(),
    }
}
