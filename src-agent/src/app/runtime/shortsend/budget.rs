use super::tokenizer::{Counter, Kind};
use crate::dto::chat::ChatMessage;
use crate::dto::openrouter::ToolDef;

pub const TARGET_PCT: u64 = 60;
pub const CEILING_PCT: u64 = 75;
pub const INDEX_MAX_TOKENS: u64 = 2_000;
pub const RECOVERY_INDEX_MAX_TOKENS: u64 = 12_000;
pub const FRAMING_TOKENS: u64 = 1_024;

/// Uniform headroom over the exact count: proxy-tokenizer error (o200k
/// standing in for Claude/Gemini/Grok/etc.), chunk-boundary effects, and
/// provider-window overflow. Applied once here, to exact and degraded
/// counts alike.
fn uplift(n: u64) -> u64 {
    (n * 21).div_ceil(20)
}

/// Exact BPE count for `kind`'s tokenizer (byte-rule only via the counter's
/// internal degradation), plus the uniform ×1.05 uplift.
pub fn text_tokens_kind(s: &str, kind: Kind) -> u64 {
    uplift(Counter::new(Some(kind)).count(s))
}

/// Kind-agnostic internal paths: o200k proxy, never the byte rule alone.
#[allow(dead_code)]
pub fn text_tokens(s: &str) -> u64 {
    text_tokens_kind(s, Kind::O200k)
}

pub fn message_tokens_kind(m: &ChatMessage, kind: Kind) -> u64 {
    let mut n = text_tokens_kind(&m.content, kind) + 8;
    if let Some(calls) = &m.tool_calls {
        n += text_tokens_kind(&serde_json::to_string(calls).unwrap_or_default(), kind);
    }
    if let Some(details) = &m.reasoning_details {
        n += text_tokens_kind(&serde_json::to_string(details).unwrap_or_default(), kind);
    }
    // Image tokenization is provider-specific. Retain attachments and charge a
    // conservative allowance; the estimate is not an exact tokenizer count.
    n + m.attachments.len() as u64 * 4096
}

#[allow(dead_code)]
pub fn message_tokens(m: &ChatMessage) -> u64 {
    message_tokens_kind(m, Kind::O200k)
}

pub fn prompt_tokens_kind(history: &[ChatMessage], schemas: u64, kind: Kind) -> u64 {
    history
        .iter()
        .map(|m| message_tokens_kind(m, kind))
        .sum::<u64>()
        + schemas
        + FRAMING_TOKENS
}

#[allow(dead_code)]
pub fn prompt_tokens(history: &[ChatMessage], schemas: u64) -> u64 {
    prompt_tokens_kind(history, schemas, Kind::O200k)
}

pub fn schema_tokens_kind(advertise: &[String], extra: &[ToolDef], kind: Kind) -> u64 {
    let builtins: u64 = crate::tool::all_tools()
        .iter()
        .filter(|t| advertise.iter().any(|n| n == t.name()))
        .map(|t| {
            text_tokens_kind(t.name(), kind)
                + text_tokens_kind(t.description(), kind)
                + text_tokens_kind(&t.parameters().to_string(), kind)
                + 16
        })
        .sum();
    builtins + text_tokens_kind(&serde_json::to_string(extra).unwrap_or_default(), kind)
}

#[allow(dead_code)]
pub fn schema_tokens(advertise: &[String], extra: &[ToolDef]) -> u64 {
    schema_tokens_kind(advertise, extra, Kind::O200k)
}

#[cfg(test)]
mod tests {
    use super::super::tokenizer::Counter;
    use super::*;
    use crate::dto::chat::Role;

    fn ceil5(n: u64) -> u64 {
        (n * 21).div_ceil(20)
    }

    #[test]
    fn text_tokens_kind_matches_direct_o200k_count_with_uplift() {
        for text in [
            "",
            "Hello world",
            "The quick brown fox jumps over the lazy dog.",
            "fn main() { println!(\"hi\"); }",
            "日本語のテキストです。これはテストです。",
            &"lorem ipsum dolor sit amet ".repeat(500),
        ] {
            let direct = Counter::new(Some(Kind::O200k)).count(text);
            assert_eq!(text_tokens_kind(text, Kind::O200k), ceil5(direct), "{text:?}");
        }
    }

    #[test]
    fn qwen_and_deepseek_kinds_track_their_direct_counts() {
        let text = "The quick brown fox jumps over the lazy dog. 日本語のテキストです。";
        for kind in [Kind::Qwen, Kind::Deepseek] {
            let direct = Counter::new(Some(kind)).count(text);
            assert_eq!(text_tokens_kind(text, kind), ceil5(direct), "{kind:?}");
        }
    }

    #[test]
    fn bare_text_tokens_is_the_o200k_path() {
        let text = "Some reasonably long piece of text to count. ".repeat(20);
        assert_eq!(text_tokens(&text), text_tokens_kind(&text, Kind::O200k));
    }

    #[test]
    fn message_tokens_pins_attachment_and_overhead_terms() {
        let plain = ChatMessage::new(Role::User, "hello world");
        let with_attachment = ChatMessage::new(Role::User, "hello world").with_attachments(vec![
            crate::dto::chat::Attachment {
                kind: crate::dto::chat::AttachmentKind::Image,
                marker_n: 1,
                rel_path: "images/01-a.png".into(),
                mime: "image/png".into(),
                label: None,
            },
        ]);
        assert_eq!(plain.attachments.len(), 0);
        assert_eq!(
            message_tokens_kind(&with_attachment, Kind::O200k)
                - message_tokens_kind(&plain, Kind::O200k),
            4096
        );
        // Overhead: content count (uplifted) + 8.
        assert_eq!(
            message_tokens_kind(&plain, Kind::O200k),
            text_tokens_kind("hello world", Kind::O200k) + 8
        );
    }
}
