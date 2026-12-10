//! Detect flow for "ClaudeAI (Plan)": find the user's `claude` binary, check its
//! version, and ask whether it is signed in to a claude.ai plan.
//!
//! Privacy rules (hard):
//! - koma never reads `~/.claude/.credentials.json`, the Keychain or any token.
//! - `claude auth status --json` is parsed into [`AuthStatus`] ONLY (four fields).
//!   The raw stdout carries the account email and org id; it is never logged,
//!   stored, or put in an error string.
//! - stderr text that reaches an error message is capped and email-redacted.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::AsyncReadExt;

use super::MIN_VERSION;

/// Env var that overrides binary lookup (tests point it at a fake `claude`).
pub const BIN_ENV: &str = "KOMA_CLAUDE_BIN";

/// Per-command timeout for `--version` and `auth status`.
const CMD_TIMEOUT: Duration = Duration::from_secs(20);

/// stdout cap for the detect commands (their real output is a few hundred bytes).
const STDOUT_CAP: u64 = 64 * 1024;

/// stderr cap for the detect commands.
const STDERR_CAP: u64 = 8 * 1024;

/// Environment variables removed from every claude child koma spawns, so the
/// child can only use the user's own claude.ai login (never an API key or a
/// cloud-provider route koma's own environment happens to carry). Every
/// `ANTHROPIC_*` variable is removed as well (see [`apply_base_env`]).
pub const STRIP_ENV: &[&str] = &[
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDECODE",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "AWS_BEARER_TOKEN_BEDROCK",
];

/// The `CLAUDE_AGENT_SDK_CLIENT_APP` value koma identifies itself with.
pub fn client_app() -> String {
    format!("koma/{}", env!("CARGO_PKG_VERSION"))
}

/// Apply koma's base child environment: inherit, strip [`STRIP_ENV`] and every
/// `ANTHROPIC_*` variable, identify as koma, and keep the CLI from updating
/// itself under a live session. `CLAUDE_CONFIG_DIR` is kept: the user's login may
/// live there. The session transport layers its own variables on top.
pub fn apply_base_env(cmd: &mut tokio::process::Command) {
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("ANTHROPIC_") {
            cmd.env_remove(&key);
        }
    }
    for key in STRIP_ENV {
        cmd.env_remove(key);
    }
    cmd.env("CLAUDE_AGENT_SDK_CLIENT_APP", client_app());
    cmd.env("DISABLE_AUTOUPDATER", "1");
}

/// The four `auth status --json` fields koma reads. Every other key (email,
/// orgId, orgName, …) is ignored by serde and never held in memory past parse.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthStatus {
    #[serde(default)]
    pub logged_in: bool,
    #[serde(default)]
    pub auth_method: Option<String>,
    #[serde(default)]
    pub api_provider: Option<String>,
    #[serde(default)]
    pub subscription_type: Option<String>,
}

/// A usable claude CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub bin: PathBuf,
    pub version: (u32, u32, u32),
    /// The version is newer than the one the transport was probed against. It
    /// proceeds; doctor shows a note.
    pub newer_untested: bool,
    /// e.g. `"max"` / `"pro"`. Display only; not stored.
    pub subscription_type: Option<String>,
}

/// Why detect failed. `Display` is the user-facing message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetectError {
    NotFound,
    TooOld { found: String },
    NotSignedIn,
    ApiKey,
    OtherProvider { provider: String },
    Unsupported,
    Failed(String),
}

impl std::fmt::Display for DetectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DetectError::NotFound => write!(
                f,
                "ClaudeAI (Plan) needs the claude CLI. Install it, then run \"claude auth login\"."
            ),
            DetectError::TooOld { found } => write!(
                f,
                "ClaudeAI (Plan) needs claude CLI {}.{}.{} or newer (found {found}). Update the claude CLI, then retry.",
                MIN_VERSION.0, MIN_VERSION.1, MIN_VERSION.2
            ),
            DetectError::NotSignedIn => write!(
                f,
                "Not signed in. Run \"claude auth login\" in a terminal, then retry."
            ),
            DetectError::ApiKey => write!(
                f,
                "The claude CLI is using an API key, not your plan. Run \"claude auth login\"."
            ),
            DetectError::OtherProvider { provider } => write!(
                f,
                "The claude CLI is set up for {provider}, not your claude.ai plan. Run \"claude auth login\"."
            ),
            DetectError::Unsupported => write!(f, "{}", super::UNSUPPORTED_OS),
            DetectError::Failed(why) => write!(f, "Could not run the claude CLI: {why}"),
        }
    }
}

impl std::error::Error for DetectError {}

// ─── Binary lookup ───────────────────────────────────────────────────────────

/// Locate the claude binary: [`BIN_ENV`], then `PATH`, then `~/.local/bin/claude`.
pub fn locate_binary() -> Option<PathBuf> {
    locate_with(
        std::env::var_os(BIN_ENV),
        std::env::var_os("PATH"),
        dirs::home_dir(),
    )
}

/// [`locate_binary`] with its inputs injected (testable without touching the
/// process environment). A set-but-missing override is a miss, not a fallthrough:
/// a test or user that names a binary means that binary.
pub fn locate_with(
    override_bin: Option<OsString>,
    path: Option<OsString>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(bin) = override_bin.filter(|b| !b.is_empty()) {
        let bin = PathBuf::from(bin);
        return is_executable(&bin).then_some(bin);
    }
    if let Some(path) = path {
        for dir in std::env::split_paths(&path) {
            for name in bin_names() {
                let cand = dir.join(name);
                if is_executable(&cand) {
                    return Some(cand);
                }
            }
        }
    }
    let home = home?;
    bin_names()
        .iter()
        .map(|name| home.join(".local").join("bin").join(name))
        .find(|cand| is_executable(cand))
}

fn bin_names() -> &'static [&'static str] {
    &["claude"]
}

fn is_executable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        true
    }
}

// ─── Parsing ─────────────────────────────────────────────────────────────────

/// Parse `claude --version` output (`"2.1.339 (Claude Code)"`) into a triple.
pub fn parse_version(out: &str) -> Option<(u32, u32, u32)> {
    let token = out.split_whitespace().next()?;
    let token = token.trim_start_matches('v');
    let mut parts = token.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch_raw = parts.next()?;
    let patch_digits: String = patch_raw.chars().take_while(|c| c.is_ascii_digit()).collect();
    let patch = patch_digits.parse().ok()?;
    Some((major, minor, patch))
}

/// Parse `auth status --json` stdout into the four fields koma reads.
pub fn parse_auth_status(out: &str) -> Option<AuthStatus> {
    serde_json::from_str(out.trim()).ok()
}

/// Check a parsed status against the plan requirements.
pub fn check_auth(status: &AuthStatus) -> Result<(), DetectError> {
    if !status.logged_in {
        return Err(DetectError::NotSignedIn);
    }
    let provider = status.api_provider.as_deref().unwrap_or("firstParty");
    if provider != "firstParty" {
        return Err(DetectError::OtherProvider {
            provider: provider.to_string(),
        });
    }
    match status.auth_method.as_deref() {
        Some("claude.ai") => Ok(()),
        Some("none") | None => Err(DetectError::NotSignedIn),
        Some(_) => Err(DetectError::ApiKey),
    }
}

/// Replace email-like tokens with `<email>`. Applied to every stderr text that
/// can reach the UI, logs or doctor.
pub fn redact_emails(text: &str) -> String {
    static RE: OnceLock<Option<regex::Regex>> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}").ok()
    });
    match re {
        Some(re) => re.replace_all(text, "<email>").into_owned(),
        // Unreachable for this static pattern; fail closed by masking every `@` word.
        None => text
            .split(' ')
            .map(|w| if w.contains('@') { "<email>" } else { w })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

// ─── Running ─────────────────────────────────────────────────────────────────

/// Run the full detect flow against the located binary.
pub async fn detect() -> Result<Detected, DetectError> {
    if !crate::service::claude_sub::SUPPORTED {
        return Err(DetectError::Unsupported);
    }
    let bin = locate_binary().ok_or(DetectError::NotFound)?;
    detect_with(&bin).await
}

/// Run the detect flow against `bin`.
pub async fn detect_with(bin: &Path) -> Result<Detected, DetectError> {
    let (ok, out, err) = run(bin, &["--version"]).await?;
    let version = parse_version(&out).ok_or_else(|| {
        DetectError::Failed(if ok {
            "unrecognised version output".into()
        } else {
            stderr_reason(&err)
        })
    })?;
    if version < MIN_VERSION {
        return Err(DetectError::TooOld {
            found: format!("{}.{}.{}", version.0, version.1, version.2),
        });
    }
    // `auth status` exits non-zero when signed out but still prints the JSON.
    let (_ok, out, err) = run(bin, &["auth", "status", "--json"]).await?;
    let status = match parse_auth_status(&out) {
        Some(s) => s,
        None => return Err(DetectError::Failed(stderr_reason(&err))),
    };
    drop(out);
    check_auth(&status)?;
    Ok(Detected {
        bin: bin.to_path_buf(),
        version,
        newer_untested: version > MIN_VERSION,
        subscription_type: status.subscription_type,
    })
}

fn stderr_reason(err: &str) -> String {
    let line = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if line.is_empty() {
        return "no output".into();
    }
    let line: String = line.chars().take(200).collect();
    redact_emails(&line)
}

/// Spawn `bin args…` with the base env, capped output and a timeout. Returns
/// (exit success, stdout, stderr). stdout is returned to the caller only for
/// parsing; it is never logged.
async fn run(bin: &Path, args: &[&str]) -> Result<(bool, String, String), DetectError> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    apply_base_env(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => DetectError::NotFound,
        _ => DetectError::Failed(e.kind().to_string()),
    })?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let work = async {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let read_out = async {
            if let Some(s) = stdout.as_mut() {
                let _ = s.take(STDOUT_CAP).read_to_end(&mut out).await;
            }
        };
        let read_err = async {
            if let Some(s) = stderr.as_mut() {
                let _ = s.take(STDERR_CAP).read_to_end(&mut err).await;
            }
        };
        tokio::join!(read_out, read_err);
        let status = child.wait().await;
        (status, out, err)
    };
    match tokio::time::timeout(CMD_TIMEOUT, work).await {
        Ok((status, out, err)) => {
            let ok = status.map(|s| s.success()).unwrap_or(false);
            Ok((
                ok,
                String::from_utf8_lossy(&out).into_owned(),
                String::from_utf8_lossy(&err).into_owned(),
            ))
        }
        Err(_) => Err(DetectError::Failed("timed out".into())),
    }
}
