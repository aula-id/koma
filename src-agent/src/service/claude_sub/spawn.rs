//! The ONLY place claude argv is built, and the process-group spawn/kill.
//!
//! Never `--bare` (it would skip the user's login), never `--safe-mode` (it drops
//! `--mcp-config` servers), never `bypassPermissions` or
//! `--dangerously-skip-permissions`: with `--tools ""` there is no built-in tool,
//! and the server-level allow rule `mcp__koma` plus `--permission-prompts none`
//! lets only koma's own tools run. The system prompt always goes through a file
//! (`--system-prompt-file`), never argv (review #3).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// How the session child starts its conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionStart {
    /// `--session-id <uuid>`: a new persisted conversation.
    New(String),
    /// `--resume <uuid>`: continue a persisted conversation.
    Resume(String),
    /// `--no-session-persistence`: nothing on disk (sub-agents).
    Ephemeral,
}

/// System-prompt placement. `Replace` is the default (U0 cleared it); `Append`
/// keeps the CLI's preset and adds koma's head after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PromptMode {
    #[default]
    Replace,
    Append,
}

/// Inputs of the session child argv.
#[derive(Debug, Clone)]
pub struct SessionArgs {
    pub model: String,
    pub effort: String,
    pub mcp_config: PathBuf,
    pub system_prompt_file: PathBuf,
    pub prompt_mode: PromptMode,
    pub start: SessionStart,
    /// `--thinking-display summarized` (hidden flag, accepted by 2.1.339).
    pub thinking_display: bool,
}

fn effort_ok(effort: &str) -> bool {
    super::EFFORTS.contains(&effort)
}

/// argv (without the program) of a long-lived stream-json session child.
pub fn session_argv(a: &SessionArgs) -> Vec<OsString> {
    let mut v: Vec<OsString> = Vec::with_capacity(40);
    let mut push = |s: &str| v.push(OsString::from(s));
    for s in [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--model",
    ] {
        push(s);
    }
    push(&a.model);
    if effort_ok(&a.effort) {
        push("--effort");
        push(&a.effort);
    }
    if a.thinking_display {
        push("--thinking-display");
        push("summarized");
    }
    for s in [
        "--tools",
        "",
        "--allowedTools",
        "mcp__koma",
        "--permission-prompts",
        "none",
        "--strict-mcp-config",
        "--mcp-config",
    ] {
        push(s);
    }
    v.push(a.mcp_config.clone().into_os_string());
    for s in ["--setting-sources", "", "--disable-slash-commands"] {
        v.push(OsString::from(s));
    }
    match a.prompt_mode {
        PromptMode::Replace => {
            v.push("--system-prompt-file".into());
            v.push(a.system_prompt_file.clone().into_os_string());
            v.push("--system-prompt-snapshot".into());
            v.push("off".into());
        }
        PromptMode::Append => {
            v.push("--append-system-prompt-file".into());
            v.push(a.system_prompt_file.clone().into_os_string());
            v.push("--system-prompt-snapshot".into());
            v.push("off".into());
        }
    }
    match &a.start {
        SessionStart::New(id) => {
            v.push("--session-id".into());
            v.push(id.into());
        }
        SessionStart::Resume(id) => {
            v.push("--resume".into());
            v.push(id.into());
        }
        SessionStart::Ephemeral => v.push("--no-session-persistence".into()),
    }
    v
}

/// Inputs of a one-shot (classifier) child. The prompt goes on stdin.
#[derive(Debug, Clone)]
#[allow(dead_code)] // Contract for U4/U5/U8.
pub struct OneshotArgs {
    pub model: String,
    pub effort: String,
    pub system_prompt_file: PathBuf,
    /// `--json-schema` text (a compact JSON object), if structured output is wanted.
    pub json_schema: Option<String>,
}

/// argv (without the program) of a one-shot child: stream-json out (one line
/// parser for both paths; `--output-format json` prints an ARRAY in 2.1.339),
/// no tools, no MCP servers, nothing persisted.
#[allow(dead_code)] // Contract for U4/U5/U8.
pub fn oneshot_argv(a: &OneshotArgs) -> Vec<OsString> {
    let mut v: Vec<OsString> = Vec::with_capacity(32);
    for s in [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
    ] {
        v.push(s.into());
    }
    v.push(a.model.clone().into());
    if effort_ok(&a.effort) {
        v.push("--effort".into());
        v.push(a.effort.clone().into());
    }
    for s in [
        "--tools",
        "",
        "--strict-mcp-config",
        "--mcp-config",
        r#"{"mcpServers":{}}"#,
        "--setting-sources",
        "",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--system-prompt-file",
    ] {
        v.push(s.into());
    }
    v.push(a.system_prompt_file.clone().into_os_string());
    v.push("--system-prompt-snapshot".into());
    v.push("off".into());
    if let Some(schema) = &a.json_schema {
        v.push("--json-schema".into());
        v.push(schema.into());
    }
    v
}

/// Flags koma must never pass (asserted by tests and [`assert_safe`]).
pub const FORBIDDEN: &[&str] = &[
    "--bare",
    "--safe-mode",
    "--dangerously-skip-permissions",
    "bypassPermissions",
];

/// Refuse an argv carrying a forbidden flag (defence in depth).
pub fn assert_safe(argv: &[OsString]) -> Result<(), String> {
    for a in argv {
        let s = a.to_string_lossy();
        if FORBIDDEN.iter().any(|f| s == *f) {
            return Err(format!("refusing to run the claude CLI with {s}"));
        }
    }
    Ok(())
}

/// Spawn `bin argv…` in its own process group with piped stdio and the child env.
/// Must be called on the runtime that will own the child (the registry actor's).
pub fn spawn(bin: &Path, argv: &[OsString], cwd: &Path) -> std::io::Result<tokio::process::Child> {
    assert_safe(argv).map_err(std::io::Error::other)?;
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(argv)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    cmd.process_group(0);
    super::env::apply_child_env(&mut cmd);
    #[cfg(test)]
    {
        // Tests fork from many threads; a child forked while another thread still holds a write fd
        // on a script can make the exec fail with ETXTBSY. Retry briefly (never in production).
        let mut tries = 0;
        loop {
            match cmd.spawn() {
                Err(e) if is_text_busy(&e) && tries < 5 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                r => return r,
            }
        }
    }
    #[cfg(not(test))]
    cmd.spawn()
}

/// `ETXTBSY` ("text file busy"): the binary is still open for writing somewhere.
#[cfg(test)]
fn is_text_busy(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::ExecutableFileBusy || e.raw_os_error() == Some(26)
}

/// SIGKILL the whole process group `pgid` (the claude child, its MCP shim and
/// anything else it started). Safe to call more than once.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn kill_group(pgid: u32) {
    let pgid = pgid as libc::pid_t;
    if pgid <= 1 {
        return;
    }
    // SAFETY: plain syscall on a pid we own; ESRCH (already gone) is ignored.
    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn kill_group(_pgid: u32) {}
