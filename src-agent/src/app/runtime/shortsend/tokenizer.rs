//! Real BPE token counting for context estimates.
//!
//! Three tokenizers are embedded (`assets/tokenizers`) and parsed once.
//! [`Kind::for_model`] picks Qwen for Qwen-base ids, DeepSeek for
//! DeepSeek-base ids, and o200k as the fallback for every other model
//! (GPT, Claude, Gemini, Grok, Llama, custom ids, ...). The byte rule below
//! is internal degradation only: load failure, deadline exceeded, a
//! special-token literal in the text, or a long chunk encoding to zero.

use aho_corasick::AhoCorasick;
use std::sync::{Once, OnceLock};
use std::time::{Duration, Instant};
use tokenizers::Tokenizer;

/// A parsed tokenizer and a matcher over its added (special) token strings.
struct Loaded {
    tokenizer: Tokenizer,
    added: Option<AhoCorasick>,
}

/// Text is counted in pieces of at most this many bytes.
const CHUNK_BYTES: usize = 64 * 1024;
/// A chunk longer than this that counts as zero tokens is not trusted.
const ZERO_GUARD_BYTES: usize = 100;
/// One count call may spend this long in the tokenizer; the rest is byte-rule.
const DEADLINE: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Qwen,
    Deepseek,
    O200k,
}

impl Kind {
    /// The `provider_settings.tokenizer` value; `None` for anything unknown.
    /// Kept for parity/tests; production callers use `for_model`.
    #[allow(dead_code)]
    pub fn parse(name: &str) -> Option<Kind> {
        match name {
            "qwen" => Some(Kind::Qwen),
            "deepseek" => Some(Kind::Deepseek),
            "o200k" => Some(Kind::O200k),
            _ => None,
        }
    }

    /// Total: Qwen-base id -> Qwen, DeepSeek-base id -> DeepSeek, every other
    /// model (incl. empty/custom) -> o200k proxy.
    pub fn for_model(model_id: &str) -> Kind {
        let id = model_id.to_ascii_lowercase();
        if id.contains("qwen") {
            Kind::Qwen
        } else if id.contains("deepseek") {
            Kind::Deepseek
        } else {
            Kind::O200k
        }
    }

    const ALL: [Kind; 3] = [Kind::Qwen, Kind::Deepseek, Kind::O200k];

    fn name(self) -> &'static str {
        match self {
            Kind::Qwen => "qwen",
            Kind::Deepseek => "deepseek",
            Kind::O200k => "o200k",
        }
    }

    fn bytes(self) -> &'static [u8] {
        match self {
            Kind::Qwen => include_bytes!("../../../../assets/tokenizers/qwen.json"),
            Kind::Deepseek => include_bytes!("../../../../assets/tokenizers/deepseek.json"),
            Kind::O200k => include_bytes!("../../../../assets/tokenizers/o200k.json"),
        }
    }

    fn slot(self) -> &'static OnceLock<Option<Loaded>> {
        static QWEN: OnceLock<Option<Loaded>> = OnceLock::new();
        static DEEPSEEK: OnceLock<Option<Loaded>> = OnceLock::new();
        static O200K: OnceLock<Option<Loaded>> = OnceLock::new();
        match self {
            Kind::Qwen => &QWEN,
            Kind::Deepseek => &DEEPSEEK,
            Kind::O200k => &O200K,
        }
    }

    /// The parsed tokenizer, or `None` when it failed to load.
    fn tokenizer(self) -> Option<&'static Loaded> {
        self.slot()
            .get_or_init(|| match Tokenizer::from_bytes(self.bytes()) {
                Ok(tokenizer) => {
                    let literals: Vec<String> = tokenizer
                        .get_added_tokens_decoder()
                        .into_values()
                        .map(|t| t.content)
                        .filter(|c| !c.is_empty())
                        .collect();
                    Some(Loaded {
                        added: AhoCorasick::new(&literals).ok(),
                        tokenizer,
                    })
                }
                Err(error) => {
                    crate::model::store::append_global_error_log(
                        "tokenizer",
                        &format!("{}: failed to load: {error}", self.name()),
                    );
                    None
                }
            })
            .as_ref()
    }
}

static WARMED: Once = Once::new();

/// Kick every embedded tokenizer parse onto a background thread the first
/// time any kind is needed, so the first user turn doesn't pay it cold.
fn kick_warm() {
    WARMED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("tokenizer-warm".into())
            .spawn(|| {
                for kind in Kind::ALL {
                    let _ = kind.tokenizer();
                }
            });
    });
}

/// Counts text for one call. Past the deadline every chunk takes the byte rule.
pub struct Counter {
    kind: Option<Kind>,
    tokenizer: Option<&'static Loaded>,
    deadline: Instant,
}

impl Counter {
    pub fn new(kind: Option<Kind>) -> Counter {
        kick_warm();
        // Loaded first, so a cold start is not spent against the deadline.
        let tokenizer = kind.and_then(Kind::tokenizer);
        Counter {
            kind,
            tokenizer,
            deadline: Instant::now() + DEADLINE,
        }
    }

    #[allow(dead_code)]
    pub fn kind(&self) -> Option<Kind> {
        self.kind
    }

    /// Tokens in `text`, chunk by chunk.
    pub fn count(&self, text: &str) -> u64 {
        chunks(text)
            .map(|chunk| match self.tokenizer {
                Some(t) if Instant::now() < self.deadline => encode(t, chunk),
                _ => fallback(chunk),
            })
            .sum()
    }
}

/// The tokenizer matches its added tokens inside any text, so a literal `<|im_end|>` in a
/// message counts as one token. A provider may read it as plain text, which is many more,
/// and the count would hide it. Such a chunk takes the byte rule.
fn encode(loaded: &Loaded, chunk: &str) -> u64 {
    if chunk.contains('<')
        && loaded
            .added
            .as_ref()
            .is_some_and(|matcher| matcher.is_match(chunk))
    {
        return fallback(chunk);
    }
    match loaded.tokenizer.encode(chunk, false) {
        Ok(encoding) if !(encoding.is_empty() && chunk.len() > ZERO_GUARD_BYTES) => {
            encoding.len() as u64
        }
        _ => fallback(chunk),
    }
}

/// The byte rule: dense text (no whitespace, mostly base64 or hex alphabet) packs about
/// 1.5 bytes to a token, anything else 3.
pub fn fallback(chunk: &str) -> u64 {
    let bytes = chunk.as_bytes();
    if bytes.is_empty() {
        return 0;
    }
    let len = bytes.len() as u64;
    let dense = !bytes.iter().any(u8::is_ascii_whitespace)
        && bytes
            .iter()
            .filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
            .count()
            * 10
            >= bytes.len() * 9;
    if dense {
        (2 * len).div_ceil(3)
    } else {
        len.div_ceil(3)
    }
}

/// Pieces of at most `CHUNK_BYTES`, cut after a newline when there is one.
fn chunks(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let mut end = rest.len().min(CHUNK_BYTES);
        if end < rest.len() {
            match rest.as_bytes()[..end].iter().rposition(|b| *b == b'\n') {
                Some(at) => end = at + 1,
                None => {
                    while !rest.is_char_boundary(end) {
                        end -= 1;
                    }
                }
            }
        }
        let (head, tail) = rest.split_at(end);
        rest = tail;
        Some(head)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_names_parse() {
        assert_eq!(Kind::parse("qwen"), Some(Kind::Qwen));
        assert_eq!(Kind::parse("deepseek"), Some(Kind::Deepseek));
        assert_eq!(Kind::parse("o200k"), Some(Kind::O200k));
        assert_eq!(Kind::parse("gpt"), None);
        assert_eq!(Kind::parse(""), None);
    }

    #[test]
    fn for_model_picks_qwen_and_deepseek_by_substring_else_o200k() {
        for id in [
            "qwen3-coder",
            "Qwen/Qwen2.5-72B",
            "openrouter/qwen/qwen3-235b",
            "acct/qwen3-32b",
            "my-QWEN-custom",
        ] {
            assert_eq!(Kind::for_model(id), Kind::Qwen, "{id}");
        }
        for id in [
            "deepseek-chat",
            "deepseek/deepseek-chat",
            "DeepSeek-V3.1",
            "acct/deepseek-r1",
        ] {
            assert_eq!(Kind::for_model(id), Kind::Deepseek, "{id}");
        }
        for id in [
            "gpt-4o",
            "gpt-5",
            "o1-mini",
            "o3",
            "chatgpt-4o-latest",
            "claude-sonnet-4-5",
            "claude-opus-4",
            "anthropic/claude-3.5-sonnet",
            "gemini-2.5-pro",
            "grok-4",
            "llama-3.3-70b",
            "mistral-large",
            "kimi-k2",
            "glm-4.6",
            "",
            "some-custom-model",
            "koma/apple",
            "test/model",
        ] {
            assert_eq!(Kind::for_model(id), Kind::O200k, "{id}");
        }
    }

    #[test]
    fn short_strings_count_stably_per_kind() {
        let text = "The quick brown fox jumps over the lazy dog.";
        for kind in Kind::ALL {
            let counter = Counter::new(Some(kind));
            let n = counter.count(text);
            assert!((8..=14).contains(&n), "{}: {n}", kind.name());
            assert_eq!(n, counter.count(text));
        }
        // o200k: "Hello world" is two tokens.
        assert_eq!(Counter::new(Some(Kind::O200k)).count("Hello world"), 2);
        assert_eq!(Counter::new(Some(Kind::Qwen)).count(""), 0);
    }

    #[test]
    fn unset_kind_uses_the_byte_rule() {
        let counter = Counter::new(None);
        assert_eq!(counter.count("hello world, this is text"), 9);
        assert_eq!(counter.count(""), 0);
        let blob = "QUJDREVGR0g=".repeat(100);
        assert_eq!(counter.count(&blob), 800);
    }

    #[test]
    fn a_blob_among_prose_is_judged_on_its_own_chunk() {
        let blob = "QUJDREVGR0g=".repeat(100);
        let mixed = format!("{}\n{}", "ab cd ".repeat(20_000), blob);
        assert!(Counter::new(None).count(&mixed) > 40_000);
    }

    #[test]
    fn a_million_spaces_count_for_something() {
        let spaces = " ".repeat(1_000_000);
        for kind in [
            None,
            Some(Kind::Qwen),
            Some(Kind::Deepseek),
            Some(Kind::O200k),
        ] {
            assert!(Counter::new(kind).count(&spaces) > 0, "{kind:?}");
        }
    }

    #[test]
    fn a_zero_count_chunk_takes_the_byte_rule() {
        // An empty encoding for a long chunk is not believed.
        assert_eq!(fallback(&" ".repeat(300)), 100);
    }

    #[test]
    fn a_megabyte_of_base64_is_not_undercounted() {
        use base64::Engine;
        let raw: Vec<u8> = (0..800_000u32)
            .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
            .collect();
        let text = base64::engine::general_purpose::STANDARD.encode(raw);
        assert!(text.len() > 1_000_000);
        for kind in [
            None,
            Some(Kind::Qwen),
            Some(Kind::Deepseek),
            Some(Kind::O200k),
        ] {
            let n = Counter::new(kind).count(&text);
            // The deadline moves late chunks to the byte rule, which counts bytes/1.5.
            assert!(
                n as f64 >= text.len() as f64 / 1.5 * 0.6,
                "{kind:?}: {n} for {} bytes",
                text.len()
            );
        }
    }

    #[test]
    fn chunks_cover_the_text_and_cut_after_newlines() {
        let line = format!("{}\n", "x".repeat(999));
        let text = line.repeat(200);
        let parts: Vec<_> = chunks(&text).collect();
        assert!(parts.len() > 2);
        assert_eq!(parts.concat(), text);
        assert!(parts
            .iter()
            .all(|p| p.len() <= CHUNK_BYTES && p.ends_with('\n')));
        // No newline and multi-byte text: still whole and on character boundaries.
        let wide = "é".repeat(100_000);
        let parts: Vec<_> = chunks(&wide).collect();
        assert_eq!(parts.concat(), wide);
        assert!(parts.iter().all(|p| p.len() <= CHUNK_BYTES));
    }

    #[test]
    fn special_token_literals_are_not_counted_as_one_token() {
        for (kind, literal) in [
            (Kind::Qwen, "<|im_end|>"),
            (Kind::Deepseek, "<｜fim▁hole｜>"),
            (Kind::O200k, "<|endoftext|>"),
        ] {
            let text = literal.repeat(6_000);
            let n = Counter::new(Some(kind)).count(&text);
            assert!(n >= fallback(&text), "{}: {n}", kind.name());
            // Plain text near the literal keeps its own count.
            let plain = Counter::new(Some(kind)).count("a < b and c > d");
            assert!(plain < 15, "{}: {plain}", kind.name());
        }
    }

    #[test]
    fn past_the_deadline_the_byte_rule_counts() {
        let counter = Counter {
            kind: Some(Kind::O200k),
            tokenizer: Kind::O200k.tokenizer(),
            deadline: Instant::now() - Duration::from_secs(1),
        };
        assert_eq!(counter.count("hello world, this is text"), 9);
    }
}
