//! Child environment for claude processes koma spawns.
//!
//! Base ([`super::detect::apply_base_env`]): inherit the daemon's environment,
//! remove every `ANTHROPIC_*` variable plus [`super::detect::STRIP_ENV`] (API keys,
//! OAuth tokens, `CLAUDE_CODE_ENTRYPOINT`, cloud-provider switches), identify as
//! `CLAUDE_AGENT_SDK_CLIENT_APP=koma/<version>`, and stop self-updates. The user's
//! `CLAUDE_CONFIG_DIR` is kept: their login may live there. Telemetry switches are
//! left as the user set them.
//!
//! Session and one-shot children add [`CHILD_ENV`]: no claude.ai MCP servers, no
//! auto memory, no CLAUDE.md files, no child auto-compact (koma owns compaction),
//! and MCP limits wide enough that koma's own timeouts and truncation govern.

use super::detect::apply_base_env;

/// Extra variables for every transport child.
pub const CHILD_ENV: &[(&str, &str)] = &[
    ("ENABLE_CLAUDEAI_MCP_SERVERS", "0"),
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
    // koma owns compaction (review #6); the child never compacts on its own.
    ("DISABLE_AUTO_COMPACT", "1"),
    // A parked `tools/call` may wait on a human approval for a long time.
    ("MCP_TOOL_TIMEOUT", "604800000"),
    ("MAX_MCP_OUTPUT_TOKENS", "10000000"),
];

/// Apply the base env plus [`CHILD_ENV`].
pub fn apply_child_env(cmd: &mut tokio::process::Command) {
    apply_base_env(cmd);
    for (k, v) in CHILD_ENV {
        cmd.env(k, v);
    }
}

/// Every variable name the transport removes from a child's environment, given
/// the parent's variable names (pure, for tests and doctor).
#[allow(dead_code)] // Contract for U4/U5/U8.
pub fn removed_vars<'a>(parent: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = parent
        .into_iter()
        .filter(|k| k.starts_with("ANTHROPIC_"))
        .map(str::to_string)
        .collect();
    out.extend(super::detect::STRIP_ENV.iter().map(|s| s.to_string()));
    out.sort();
    out.dedup();
    out
}
