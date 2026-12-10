//! `koma doctor` — a flutter-doctor-style readiness report.
//!
//! Runs a fixed set of read-only checks against the local koma install (config,
//! daemons, models, GUI deps, extensions, optional subsystems, MCP servers, and
//! the latest-release check) and prints one line per category with a
//! `[✓]`/`[!]`/`[✗]` marker, then a one-line summary.
//!
//! STRICTLY READ-ONLY: this module must never spawn, restart, install, or kill
//! anything, and must never write under `~/.koma`. The only processes it starts
//! are short, bounded, read-only probes (`python3 --version`, `ps`, and — only
//! when a "ClaudeAI (Plan)" provider is configured — `claude --version` and
//! `claude auth status --json`, whose raw output is never printed). Every socket/network
//! operation is bounded so a wedged daemon or a dead network can never hang the
//! command. Lives inside `manage` (rather than a sibling module) so it can reuse
//! the sync blocking wire helpers (`connect_managed`/`send_request`/`recv_frame`)
//! and the socket-discovery helpers (`list_session_sockets`) that are
//! `pub(super)` to this tree.

use std::io::IsTerminal;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::ipc::proto::{ClientRequest, DaemonEvent};
use crate::model::app_config::{ApiType, AppConfig, ModelRole};
use crate::model::store;

/// How long the `koma doctor` update check waits for `koma.run` before giving
/// up and reporting "skipped — offline?" instead. Bounded so a dead network
/// never hangs the command.
const UPDATE_CHECK_TIMEOUT: Duration = Duration::from_secs(12);

/// Severity of one category's outcome — drives both the marker glyph/colour and
/// the overall exit code (only [`Status::Fail`] flips it to `1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Ok,
    Warn,
    Fail,
}

/// One category's outcome: the headline shown next to the marker, plus
/// sub-detail lines shown when the category is not [`Status::Ok`], or always
/// under `-v`/`--verbose`.
struct CheckResult {
    status: Status,
    headline: String,
    details: Vec<String>,
}

impl CheckResult {
    fn ok(headline: impl Into<String>) -> Self {
        Self {
            status: Status::Ok,
            headline: headline.into(),
            details: Vec::new(),
        }
    }

    fn warn(headline: impl Into<String>, details: Vec<String>) -> Self {
        Self {
            status: Status::Warn,
            headline: headline.into(),
            details,
        }
    }

    fn fail(headline: impl Into<String>, details: Vec<String>) -> Self {
        Self {
            status: Status::Fail,
            headline: headline.into(),
            details,
        }
    }
}

/// Entry point: run every check in order, print the flutter-doctor-style
/// report, and return the process exit code (`0` unless at least one category
/// is [`Status::Fail`], then `1`).
pub fn run_doctor(verbose: bool) -> i32 {
    let use_color = should_use_color();

    let config_ok = check_config_parses();

    let results = vec![
        check_koma(config_ok),
        check_daemons(),
        check_models(),
        check_gui(),
        check_extensions(),
        check_internet_fullmode(),
        check_language_servers(),
        check_mcp_servers(config_ok),
        check_claude_plan(),
        check_update(),
    ];

    let mut warn_or_fail_categories = 0usize;
    let mut any_fail = false;

    for r in &results {
        print_result(r, verbose, use_color);
        if r.status != Status::Ok {
            warn_or_fail_categories += 1;
        }
        if r.status == Status::Fail {
            any_fail = true;
        }
    }

    println!();
    if warn_or_fail_categories == 0 {
        println!("{}", paint("• No issues found.", Status::Ok, use_color));
    } else {
        println!(
            "{}",
            paint(
                &format!(
                    "! Doctor found issues in {warn_or_fail_categories} categor{}.",
                    if warn_or_fail_categories == 1 {
                        "y"
                    } else {
                        "ies"
                    }
                ),
                Status::Warn,
                use_color
            )
        );
    }

    if any_fail {
        1
    } else {
        0
    }
}

/// Whether ANSI colour should be emitted: stdout must be a real terminal AND
/// `NO_COLOR` must be unset (https://no-color.org convention).
fn should_use_color() -> bool {
    std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

/// Wrap `text` in the ANSI colour matching `status`, or return it unchanged
/// when `use_color` is `false`. Raw escapes — there is no colour crate in this
/// repo and none is added here.
fn paint(text: &str, status: Status, use_color: bool) -> String {
    if !use_color {
        return text.to_string();
    }
    let code = match status {
        Status::Ok => "32",   // green
        Status::Warn => "33", // yellow
        Status::Fail => "31", // red
    };
    format!("\x1b[{code}m{text}\x1b[0m")
}

/// Print one category's marker + headline, then its detail lines when the
/// category is not [`Status::Ok`], or unconditionally under `-v`.
fn print_result(r: &CheckResult, verbose: bool, use_color: bool) {
    let marker = match r.status {
        Status::Ok => "✓",
        Status::Warn => "!",
        Status::Fail => "✗",
    };
    println!("[{}] {}", paint(marker, r.status, use_color), r.headline);
    if (r.status != Status::Ok || verbose) && !r.details.is_empty() {
        for d in &r.details {
            println!("  • {d}");
        }
    }
}

// ─── 1. koma ──────────────────────────────────────────────────────────────

/// Doctor's OWN config-parse check: `AppConfig::load()` silently defaults on a
/// parse failure, so this is the only way a user learns their `config.json` is
/// corrupt. Returns `true` when the file is absent (fine, fresh install) OR
/// parses cleanly; `false` only on an actual parse failure — shared with
/// [`check_mcp_servers`] so a corrupt config is reflected there too.
fn check_config_parses() -> bool {
    let Ok(dir) = store::base_dir() else {
        return true;
    };
    let path = dir.join("config.json");
    let Ok(bytes) = std::fs::read(&path) else {
        return true;
    }; // missing = fine
    serde_json::from_slice::<AppConfig>(&bytes).is_ok()
}

fn check_koma(config_ok: bool) -> CheckResult {
    let version = store::current_version();
    let mut details = Vec::new();
    let mut status = Status::Ok;

    // ~/.koma existence + writability.
    let dir_state = match store::base_dir() {
        Err(e) => {
            status = Status::Fail;
            details.push(format!("cannot resolve home directory: {e}"));
            "~/.koma unresolvable".to_string()
        }
        Ok(dir) => {
            if !dir.exists() {
                details.push("~/.koma does not exist yet (fresh install)".to_string());
                "~/.koma not yet created".to_string()
            } else {
                let probe = dir.join(format!(".doctor-write-test-{}", std::process::id()));
                match std::fs::write(&probe, b"") {
                    Ok(()) => {
                        let _ = std::fs::remove_file(&probe);
                        "~/.koma healthy".to_string()
                    }
                    Err(e) => {
                        status = Status::Fail;
                        details.push(format!("~/.koma is not writable: {e}"));
                        "~/.koma not writable".to_string()
                    }
                }
            }
        }
    };

    // Doctor's own config.json parse check (AppConfig::load() would silently
    // default on a corrupt file).
    let config_state = if !config_ok {
        status = Status::Fail;
        let dir = store::base_dir().ok();
        let path = dir.as_ref().map(|d| d.join("config.json"));
        if let Some(path) = path {
            if let Ok(bytes) = std::fs::read(&path) {
                if let Err(e) = serde_json::from_slice::<AppConfig>(&bytes) {
                    details.push(format!("config.json failed to parse: {e}"));
                }
            }
        }
        "config CORRUPT".to_string()
    } else {
        match store::base_dir().map(|d| d.join("config.json")) {
            Ok(path) if path.exists() => {
                // Credentials live in this file. koma writes it owner-only, so a
                // wider mode means something else changed it.
                if crate::model::secret_box::is_exposed(&path) == Some(true) {
                    if status == Status::Ok {
                        status = Status::Warn;
                    }
                    details.push(
                        "config.json is readable by other users; run: chmod 600 ~/.koma/config.json"
                            .to_string(),
                    );
                    "config readable by others".to_string()
                } else {
                    "config ok".to_string()
                }
            }
            _ => {
                details.push("no config.json yet (running on defaults)".to_string());
                "no config (defaults)".to_string()
            }
        }
    };

    // -v: error.log size/mtime, if present.
    if let Some(log_path) = store::global_error_log_path() {
        if let Ok(meta) = std::fs::metadata(&log_path) {
            let mtime_note = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| format!("{}s since epoch", d.as_secs()))
                .unwrap_or_else(|| "unknown mtime".to_string());
            details.push(format!(
                "~/.koma/error.log: {} bytes, modified {mtime_note}",
                meta.len()
            ));
        }
    }

    let headline = format!("koma ({version}, {dir_state}, {config_state})");
    CheckResult {
        status,
        headline,
        details,
    }
}

// ─── 2. Daemons ─────────────────────────────────────────────────────────────

fn check_daemons() -> CheckResult {
    let mut details = Vec::new();
    let mut status = Status::Ok;

    let socks = super::list_session_sockets().unwrap_or_default();
    let live: Vec<(String, std::path::PathBuf)> = socks
        .iter()
        .filter(|(_, _, alive)| *alive)
        .map(|(id, path, _)| (id.clone(), path.clone()))
        .collect();
    let stale: Vec<String> = socks
        .iter()
        .filter(|(_, _, alive)| !*alive)
        .map(|(id, _, _)| id.clone())
        .collect();

    if !stale.is_empty() {
        status = Status::Warn;
        details.push(format!(
            "{} stale session socket(s) ({}) — run: koma daemon clean",
            stale.len(),
            stale.join(", ")
        ));
    }

    let my_fingerprint = store::build_fingerprint();
    let mut mismatched: Vec<String> = Vec::new();
    for (id, path) in &live {
        match probe_session_hello(path) {
            Ok(Some(daemon_version)) => {
                if daemon_version != my_fingerprint {
                    mismatched.push(id.clone());
                }
            }
            Ok(None) => {
                // No Hello within the window — a very old daemon or a slow one.
                // Not treated as a mismatch (we simply couldn't confirm).
            }
            Err(e) => {
                details.push(format!(
                    "session {id}: could not probe build fingerprint: {e:#}"
                ));
            }
        }
    }
    if !mismatched.is_empty() {
        status = Status::Warn;
        for id in &mismatched {
            details.push(format!(
                "daemon {id} runs a different build — restart it (koma daemon restart)"
            ));
        }
    }

    let builds_note = if live.is_empty() {
        String::new()
    } else if mismatched.is_empty() {
        ", builds match".to_string()
    } else {
        format!(", {} build mismatch", mismatched.len())
    };

    // GLOBAL MCP daemon liveness + build-skew.
    let mcp_live = super::mcp::mcp_daemon_alive();
    let mcp_note = if mcp_live {
        if let Ok(path) = store::mcp_daemon_sock_path() {
            match super::mcp::probe_mcp_fingerprint(&path) {
                Ok(crate::ipc::mcp_proto::McpResponse::Fingerprint(fp)) if fp != my_fingerprint => {
                    status = Status::Warn;
                    details.push(
                        "MCP daemon runs a different build — restart it (koma daemon restart)"
                            .to_string(),
                    );
                    "MCP daemon running (build mismatch)".to_string()
                }
                Ok(_) => "MCP daemon running".to_string(),
                Err(e) => {
                    details.push(format!(
                        "MCP daemon: could not probe build fingerprint: {e:#}"
                    ));
                    "MCP daemon running".to_string()
                }
            }
        } else {
            "MCP daemon running".to_string()
        }
    } else {
        "MCP daemon not running".to_string()
    };

    // GLOBAL linker daemon liveness.
    #[cfg(feature = "linker")]
    let linker_live = super::linker::linker_daemon_alive();
    #[cfg(not(feature = "linker"))]
    let linker_live = false;
    let linker_note = if linker_live {
        "linker daemon running".to_string()
    } else {
        "linker daemon not running".to_string()
    };

    let headline = format!(
        "Daemons ({} session daemon{} live{builds_note}; {}, {})",
        live.len(),
        if live.len() == 1 { "" } else { "s" },
        mcp_note,
        linker_note
    );

    CheckResult {
        status,
        headline,
        details,
    }
}

/// Connect to a LIVE session daemon and run the SAME `Attach` handshake the
/// thin client does (`connect::connect_attach_and_handshake`), just synchronous
/// and minimal: send `Attach`, read frames until the first `Hello` (bounded by
/// the socket's own read timeout, set by [`super::connect_managed`]), then drop
/// the connection. Returns `Ok(Some(version))` on a `Hello`, `Ok(None)` if no
/// `Hello` arrived before the connection's frame budget/timeout, or `Err` on a
/// transport failure. Read-only: the daemon treats the dropped connection
/// exactly like any other client detaching.
fn probe_session_hello(path: &Path) -> anyhow::Result<Option<String>> {
    let (mut stream, mut reader) = super::connect_managed(path)?;
    super::send_request(
        &mut stream,
        &ClientRequest::Attach {
            foreground_id: None,
            cwd: None,
            sync: None,
        },
    )?;

    // Hello is sent first by contract, but tolerate a few frames ahead of it
    // (mirrors `daemon_session_count`'s tolerance loop) before giving up.
    for _ in 0..8 {
        let frame = match super::recv_frame(&mut stream, &mut reader) {
            Ok(f) => f,
            Err(_) => return Ok(None), // closed/timed out before Hello — not a mismatch
        };
        if let DaemonEvent::Hello { version, .. } = frame.event {
            return Ok(Some(version));
        }
    }
    Ok(None)
}

// ─── 3. Models ──────────────────────────────────────────────────────────────

fn check_models() -> CheckResult {
    let config = AppConfig::load();
    let mut details = Vec::new();

    if config.providers.is_empty() && config.oauth_conns.is_empty() {
        return CheckResult::fail(
            "Models (nothing configured)",
            vec![
                "no providers, OAuth connections, or koma-free entries — nothing can run"
                    .to_string(),
            ],
        );
    }

    let mut status = Status::Ok;
    let main_entry = config
        .models
        .iter()
        .find(|m| m.effective_roles().contains(&ModelRole::Main));

    let main_note = match main_entry {
        None => {
            status = Status::Warn;
            "no main model assigned".to_string()
        }
        Some(entry) => {
            let label = if !entry.name.is_empty() {
                entry.name.clone()
            } else {
                entry.model_id.clone()
            };
            if let Some(provider) = config
                .providers
                .iter()
                .find(|p| p.uuid == entry.provider_uuid)
            {
                // KomaFree and ClaudeAI (Plan) are keyless by design.
                if provider.api_key.is_empty()
                    && !matches!(provider.api_type, ApiType::KomaFree | ApiType::ClaudeSub)
                {
                    status = Status::Warn;
                    details.push("provider key missing".to_string());
                    format!("main -> {label}, provider key missing")
                } else {
                    format!("main -> {label}")
                }
            } else if config
                .oauth_conns
                .iter()
                .any(|c| c.uuid == entry.provider_uuid)
            {
                format!("main -> {label}")
            } else {
                status = Status::Warn;
                details.push(format!(
                    "main model's provider ({}) is missing",
                    entry.provider_uuid
                ));
                format!("main -> {label}, provider missing")
            }
        }
    };

    // Expired OAuth tokens, across every connection (not just Main's).
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    for conn in &config.oauth_conns {
        if conn.expires_at != 0 && conn.expires_at < now {
            status = Status::Warn;
            details.push(format!("oauth token expired ({:?})", conn.provider));
        }
    }

    // -v: every role and its holder.
    for role in [
        ModelRole::Main,
        ModelRole::Awareness,
        ModelRole::Safeguard,
        ModelRole::Compactor,
        ModelRole::Planner,
    ] {
        let holder = config
            .models
            .iter()
            .find(|m| m.effective_roles().contains(&role))
            .map(|m| {
                if !m.name.is_empty() {
                    m.name.clone()
                } else {
                    m.model_id.clone()
                }
            })
            .unwrap_or_else(|| "(unassigned)".to_string());
        details.push(format!("{role:?}: {holder}"));
    }

    CheckResult {
        status,
        headline: format!("Models ({main_note})"),
        details,
    }
}

// ─── 4. GUI ─────────────────────────────────────────────────────────────────

fn check_gui() -> CheckResult {
    let mut details = Vec::new();
    let mut status = Status::Ok;
    let gui_feature = cfg!(feature = "gui");

    if !gui_feature {
        status = Status::Warn;
        details.push(
            "built without gui feature — rebuild with: cargo build --features gui".to_string(),
        );
    }

    let (linux_notes, linux_status) = check_gui_linux(&mut details);
    if linux_status == Status::Fail || (status == Status::Ok && linux_status == Status::Warn) {
        status = linux_status;
    }

    let feature_note = if gui_feature {
        "gui feature"
    } else {
        "built without gui feature"
    };
    let headline = format!("GUI ({feature_note}{linux_notes})");
    CheckResult {
        status,
        headline,
        details,
    }
}

/// Linux-only shared-lib + display-server checks, folded out of [`check_gui`] so the
/// cfg-gated body has a single clean return point (no partially-initialised notes on
/// other platforms). Returns the `", …"`-prefixed headline suffix (empty off-Linux)
/// and the worst [`Status`] this sub-check produced (`Ok` off-Linux).
#[cfg(target_os = "linux")]
fn check_gui_linux(details: &mut Vec<String>) -> (String, Status) {
    let mut status = Status::Ok;
    let mut note = String::new();
    let os_release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();

    // Debian keeps ldconfig in /sbin, which is not on a regular user's PATH.
    let ldconfig = std::process::Command::new("ldconfig")
        .arg("-p")
        .output()
        .or_else(|_| {
            std::process::Command::new("/sbin/ldconfig")
                .arg("-p")
                .output()
        });
    match ldconfig {
        Ok(out) => {
            let list = String::from_utf8_lossy(&out.stdout);
            let has_webkit = list.contains("libwebkit2gtk-4.1.so");
            let has_gtk3 = list.contains("libgtk-3.so");
            if has_webkit && has_gtk3 {
                note.push_str(", webkit2gtk + gtk-3 present");
            } else {
                status = Status::Fail;
                details.push(gui_install_hint(&os_release));
                note.push_str(", missing shared libs");
            }
        }
        Err(e) => {
            details.push(format!("could not run ldconfig to check shared libs: {e}"));
        }
    }

    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        if status == Status::Ok {
            status = Status::Warn;
        }
        note.push_str(", no display server detected");
        details.push("no display server detected (GUI needs a desktop session)".to_string());
    } else {
        note.push_str(", display ok");
    }

    let (window_note, window_warn) =
        window_mode_note(crate::model::linux_window::configured(), &os_release);
    note.push_str(&format!(", window: {window_note}"));
    if window_warn {
        if status == Status::Ok {
            status = Status::Warn;
        }
        details.push(format!(
            "outside Debian/Ubuntu a transparent window may only paint under the cursor; rerun install.sh, or write `window=opaque` to {}",
            crate::model::linux_window::CONFIG_PATH
        ));
    }

    details.push(
        "WEBKIT_DISABLE_COMPOSITING_MODE is defaulted to 1 by koma on Linux so scroll layers repaint; View Transitions are disabled"
            .to_string(),
    );

    (note, status)
}

/// The window mode for the GUI headline, and whether it deserves a warning:
/// no `gui.conf` outside the Debian family keeps the transparent window that
/// WebKitGTK 2.54 paints only under the cursor.
#[cfg(any(target_os = "linux", test))]
fn window_mode_note(
    configured: Option<crate::model::linux_window::Mode>,
    os_release: &str,
) -> (String, bool) {
    match configured {
        Some(mode) => (
            format!(
                "{} ({})",
                mode.as_str(),
                crate::model::linux_window::CONFIG_PATH
            ),
            false,
        ),
        None => (
            "transparent (no gui.conf)".to_string(),
            !crate::model::linux_window::is_debian_family(os_release),
        ),
    }
}

/// Install command for the GUI libraries, picked from `/etc/os-release`.
/// WebKitGTK 4.1 depends on GTK 3 on every distro, so one package covers both.
#[cfg(any(target_os = "linux", test))]
fn gui_install_hint(os_release: &str) -> String {
    let family = crate::model::linux_window::os_ids(os_release);
    let is = |id: &str| family.contains(&id);
    let command = if is("debian") || is("ubuntu") {
        "sudo apt-get install libwebkit2gtk-4.1-0"
    } else if is("fedora") || is("rhel") || is("centos") {
        "sudo dnf install webkit2gtk4.1"
    } else if is("arch") {
        "sudo pacman -S webkit2gtk-4.1"
    } else if is("suse") || is("opensuse") {
        "sudo zypper install libwebkit2gtk-4_1-0"
    } else {
        return "install WebKitGTK 4.1 (libwebkit2gtk-4.1.so.0) and GTK 3 with your package manager"
            .to_string();
    };
    format!("install WebKitGTK 4.1: {command}")
}

#[cfg(not(target_os = "linux"))]
fn check_gui_linux(_details: &mut Vec<String>) -> (String, Status) {
    (String::new(), Status::Ok)
}

// ─── 5. Extensions ──────────────────────────────────────────────────────────

fn check_extensions() -> CheckResult {
    let config = AppConfig::load();
    if config.installed_extensions.is_empty() {
        return CheckResult::ok("Extensions (none installed)");
    }

    let mut details = Vec::new();
    let mut broken = 0usize;

    let ext_dir = store::extensions_dir();
    for ext in &config.installed_extensions {
        let Ok(base) = ext_dir.as_ref() else {
            broken += 1;
            details.push(format!("{}: cannot resolve extensions dir", ext.id));
            continue;
        };
        let ext_root = base.join(&ext.id);
        let manifest_path = ext_root.join("manifest.json");

        if !manifest_path.exists() {
            broken += 1;
            details.push(format!(
                "{}: manifest.json missing at {}",
                ext.id,
                manifest_path.display()
            ));
        } else {
            match std::fs::read(&manifest_path)
                .map_err(anyhow::Error::from)
                .and_then(|b| {
                    serde_json::from_slice::<koma_extension::protocol::ExtensionManifest>(&b)
                        .map_err(anyhow::Error::from)
                }) {
                Ok(_) => {}
                Err(e) => {
                    broken += 1;
                    details.push(format!("{}: manifest.json failed to parse: {e}", ext.id));
                }
            }
        }

        if ext.exec.is_empty() {
            broken += 1;
            details.push(format!("{}: no exec recorded", ext.id));
            continue;
        }
        let exec_path = ext_root.join(&ext.exec);
        if !exec_path.exists() {
            broken += 1;
            details.push(format!(
                "{}: exec missing at {}",
                ext.id,
                exec_path.display()
            ));
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let executable = std::fs::metadata(&exec_path)
                    .map(|m| m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false);
                if !executable {
                    broken += 1;
                    details.push(format!(
                        "{}: exec at {} is not executable",
                        ext.id,
                        exec_path.display()
                    ));
                }
            }
        }
    }

    let n = config.installed_extensions.len();
    if broken == 0 {
        CheckResult::ok(format!("Extensions ({n} installed, binaries present)"))
    } else {
        CheckResult::warn(
            format!("Extensions ({n} installed, {broken} with issues)"),
            details,
        )
    }
}

// ─── 6. Internet full-mode ──────────────────────────────────────────────────

fn check_internet_fullmode() -> CheckResult {
    #[cfg(windows)]
    {
        CheckResult {
            status: Status::Warn,
            headline: "Internet full-mode (not supported on Windows)".to_string(),
            details: Vec::new(),
        }
    }

    #[cfg(not(windows))]
    {
        let mut details = Vec::new();
        let mut any_issue = false;

        // 1. python3 availability
        let python3 = std::process::Command::new("python3")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        details.push(format!(
            "python3 on PATH: {}",
            if python3 { "yes" } else { "no" }
        ));
        if !python3 {
            any_issue = true;
        }

        if !crate::internet::is_installed() {
            if any_issue {
                details.push("install python3 first, then:".to_string());
            }
            details.push("optional — install with: koma --internet-fullmode-install".to_string());
            return CheckResult::warn("Internet full-mode (optional, not installed)", details);
        }

        // 2. scrapion_agent package importable?
        let python = crate::internet::venv_python().ok();
        let python_str = python.as_ref().and_then(|p| p.to_str()).unwrap_or("python");
        let import_ok = std::process::Command::new(python_str)
            .args(["-c", "import scrapion_agent"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        details.push(format!(
            "scrapion_agent importable: {}",
            if import_ok { "yes" } else { "no" }
        ));
        if !import_ok {
            any_issue = true;
            details.push(
                "broken install — re-run: koma --internet-fullmode-install --force".to_string(),
            );
        }

        // 3. playwright package importable?
        let playwright_ok = std::process::Command::new(python_str)
            .args(["-c", "import playwright"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        details.push(format!(
            "playwright importable: {}",
            if playwright_ok { "yes" } else { "no" }
        ));
        if !playwright_ok {
            any_issue = true;
            details.push(
                "missing playwright — re-run: koma --internet-fullmode-install --force".to_string(),
            );
        }

        // 4. playwright firefox browser installed?
        let firefox_check = std::process::Command::new(python_str)
            .args(["-c", "import pathlib,os;p=os.path.expanduser('~/.cache/ms-playwright');print(os.path.isdir(p) and any(pathlib.Path(p).glob('firefox-*')))"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        let firefox_installed = firefox_check == "True";
        details.push(format!(
            "playwright firefox: {}",
            if firefox_installed {
                "installed"
            } else if !playwright_ok {
                "unknown (playwright not importable)"
            } else {
                "not installed"
            }
        ));
        if !firefox_installed && playwright_ok {
            any_issue = true;
            details
                .push("install firefox: playwright install firefox (inside the venv)".to_string());
        }

        if any_issue {
            CheckResult::warn("Internet full-mode (installed, issues detected)", details)
        } else {
            CheckResult::ok("Internet full-mode (installed)")
        }
    }
}

// ─── 7. Language servers ────────────────────────────────────────────────────

fn check_language_servers() -> CheckResult {
    let rows = crate::lsp::status_all();
    let managed = rows
        .iter()
        .filter(|r| r.source == crate::lsp::Source::Managed)
        .count();
    let on_path = rows
        .iter()
        .filter(|r| r.source == crate::lsp::Source::Path)
        .count();
    let missing = rows
        .iter()
        .filter(|r| r.source == crate::lsp::Source::Missing)
        .count();
    let total = rows.len();
    let mut details = Vec::new();
    for r in &rows {
        details.push(format!(
            "{}: {}{}",
            r.id,
            r.source.as_str(),
            r.version
                .as_ref()
                .map(|v| format!(" ({v})"))
                .unwrap_or_default()
        ));
    }
    details.push(
        "optional — install with: koma lsp install --all  (or install.sh --with-lsp)".to_string(),
    );
    let headline = format!(
        "Language servers ({managed} managed, {on_path} on PATH, {missing}/{total} missing)"
    );
    if missing > 0 {
        CheckResult::warn(headline, details)
    } else {
        CheckResult::ok(headline)
    }
}

// ─── 8. MCP servers ─────────────────────────────────────────────────────────

fn check_mcp_servers(config_ok: bool) -> CheckResult {
    let config = AppConfig::load();
    let configured = config.mcp_servers.len();
    let enabled = config.mcp_servers.iter().filter(|s| s.enabled).count();

    let mut details = Vec::new();
    let mut unresolved = Vec::new();
    for s in &config.mcp_servers {
        details.push(format!(
            "{} ({:?}, {})",
            s.name,
            s.transport,
            if s.enabled { "enabled" } else { "disabled" }
        ));
        if s.enabled {
            if let Some(msg) = crate::app::mcp::resolve_for_doctor(s) {
                unresolved.push(format!("{}: {msg}", s.name));
            }
        }
    }
    let has_unresolved = !unresolved.is_empty();
    details.extend(unresolved);

    let headline = format!("MCP servers ({configured} configured, {enabled} enabled)");
    if !config_ok {
        details.push(
            "config.json is corrupt — these counts reflect defaults, not your real config"
                .to_string(),
        );
        return CheckResult::fail(headline, details);
    }
    if has_unresolved {
        return CheckResult::warn(headline, details);
    }
    CheckResult {
        status: Status::Ok,
        headline,
        details,
    }
}

// ─── 9. ClaudeAI (Plan) ─────────────────────────────────────────────────────

/// Upper bound for the whole Plan probe (`--version` + `auth status`, each
/// already capped at 20 s inside `detect`).
const PLAN_PROBE_TIMEOUT: Duration = Duration::from_secs(45);

/// What doctor learned about the claude CLI, gathered by [`check_claude_plan`]
/// and rendered by the pure [`plan_report`] (unit-tested without a real CLI).
struct PlanProbe {
    /// A "ClaudeAI (Plan)" provider exists in config.
    configured: bool,
    /// The Main role's model sits on that provider.
    main_on_plan: bool,
    /// `locate_binary()` result.
    bin: Option<std::path::PathBuf>,
    /// The detect outcome: `None` when it was not run (not configured, no
    /// binary) or did not answer in time (see `timed_out`).
    outcome: Option<Result<crate::service::claude_sub::detect::Detected, crate::service::claude_sub::detect::DetectError>>,
    timed_out: bool,
    /// claude CLI processes whose parent is a koma process (`None` = could not
    /// read the process table).
    live_children: Option<usize>,
    /// The overage policy/block line (`koma plan-overage status`), when configured.
    overage: Option<String>,
}

/// `ClaudeAI (Plan)`: the user's claude CLI path, version, signed-in state,
/// plan type, and how many claude children koma has running. Never runs the CLI
/// unless a Plan provider is configured; never reads or prints credentials,
/// email or org ids.
fn check_claude_plan() -> CheckResult {
    use crate::service::claude_sub::detect;
    let config = AppConfig::load();
    let plan_uuid = config
        .providers
        .iter()
        .find(|p| p.api_type == ApiType::ClaudeSub)
        .map(|p| p.uuid.clone());
    let configured = plan_uuid.is_some();
    let main_on_plan = plan_uuid.as_ref().is_some_and(|uuid| {
        config
            .models
            .iter()
            .find(|m| m.effective_roles().contains(&ModelRole::Main))
            .is_some_and(|m| &m.provider_uuid == uuid)
    });
    let bin = detect::locate_binary();

    let mut outcome = None;
    let mut timed_out = false;
    if configured && crate::service::claude_sub::SUPPORTED {
        if let Some(bin) = bin.clone() {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                let res = match rt {
                    Ok(rt) => rt.block_on(detect::detect_with(&bin)),
                    Err(e) => Err(detect::DetectError::Failed(e.kind().to_string())),
                };
                let _ = tx.send(res);
            });
            match rx.recv_timeout(PLAN_PROBE_TIMEOUT) {
                Ok(res) => outcome = Some(res),
                Err(_) => timed_out = true,
            }
        }
    } else if configured {
        outcome = Some(Err(detect::DetectError::Unsupported));
    }

    plan_report(PlanProbe {
        configured,
        main_on_plan,
        bin,
        outcome,
        timed_out,
        live_children: live_claude_children(),
        overage: configured
            .then(|| {
                let store = crate::service::claude_sub::limits::LimitsStore::new(
                    crate::service::claude_sub::limits::LimitsStore::default_path(),
                );
                crate::service::claude_sub::limits::run_cli(&store, "status").ok()
            })
            .flatten(),
    })
}

/// Render a [`PlanProbe`]. Pure; every string passes through [`plan_safe`].
fn plan_report(p: PlanProbe) -> CheckResult {
    use crate::service::claude_sub::{self, detect::DetectError};
    let mut details = Vec::new();
    let bin_line = match &p.bin {
        Some(b) => format!("claude CLI: {}", b.display()),
        None => "claude CLI: not found (PATH, ~/.local/bin, KOMA_CLAUDE_BIN)".to_string(),
    };
    details.push(bin_line);
    let live_line = match p.live_children {
        Some(n) => format!(
            "live claude children: {n} (cap {} session children machine-wide, idle ones stop after {} min)",
            claude_sub::MAX_LIVE_SESSION_CHILDREN,
            claude_sub::IDLE_KILL_SECS / 60
        ),
        None => "live claude children: unknown (could not read the process table)".to_string(),
    };

    if !p.configured {
        details.push(live_line);
        details.push(
            "optional, experimental: add \"ClaudeAI (Plan)\" in Connector to use your own claude CLI login"
                .to_string(),
        );
        return finish_plan(Status::Ok, "ClaudeAI (Plan) (not set up)".to_string(), details);
    }

    // A failure blocks every turn when Main is on Plan; otherwise it only
    // affects the models that use it.
    let bad = if p.main_on_plan { Status::Fail } else { Status::Warn };
    let mains = if p.main_on_plan { ", main" } else { "" };

    let (status, headline) = match (&p.bin, &p.outcome, p.timed_out) {
        (_, Some(Err(DetectError::Unsupported)), _) => {
            details.push(claude_sub::UNSUPPORTED_OS.to_string());
            (bad, format!("ClaudeAI (Plan) (macOS and Linux only{mains})"))
        }
        (None, _, _) => {
            details.push(DetectError::NotFound.to_string());
            (bad, format!("ClaudeAI (Plan) (claude CLI not found{mains})"))
        }
        (Some(_), _, true) | (Some(_), None, false) => {
            details.push(format!(
                "the claude CLI did not answer within {} s",
                PLAN_PROBE_TIMEOUT.as_secs()
            ));
            (Status::Warn, format!("ClaudeAI (Plan) (claude CLI not responding{mains})"))
        }
        (Some(_), Some(Ok(d)), false) => {
            let v = format!("{}.{}.{}", d.version.0, d.version.1, d.version.2);
            let (m0, m1, m2) = claude_sub::MIN_VERSION;
            if d.newer_untested {
                details.push(format!(
                    "version: {v} (newer than the tested {m0}.{m1}.{m2}; it should work — report problems)"
                ));
            } else {
                details.push(format!("version: {v}"));
            }
            details.push("signed in: yes (claude.ai login)".to_string());
            let sub = d
                .subscription_type
                .as_deref()
                .map(clean_token)
                .filter(|s| !s.is_empty());
            details.push(format!(
                "subscription: {}",
                sub.as_deref().unwrap_or("unknown")
            ));
            let plan_note = sub.map(|s| format!(", {s} plan")).unwrap_or_default();
            (
                Status::Ok,
                format!("ClaudeAI (Plan) (claude CLI {v}, signed in{plan_note}{mains})"),
            )
        }
        (Some(_), Some(Err(e)), false) => {
            let short = match e {
                DetectError::NotFound => "claude CLI not found",
                DetectError::TooOld { .. } => "claude CLI too old",
                DetectError::NotSignedIn => "not signed in",
                DetectError::ApiKey => "claude CLI uses an API key",
                DetectError::OtherProvider { .. } => "claude CLI not on a claude.ai plan",
                DetectError::Unsupported => "not supported",
                DetectError::Failed(_) => "claude CLI failed",
            };
            if matches!(e, DetectError::NotSignedIn) {
                details.push("signed in: no".to_string());
            }
            details.push(e.to_string());
            (bad, format!("ClaudeAI (Plan) ({short}{mains})"))
        }
    };
    details.push(live_line);
    if let Some(o) = p.overage {
        details.push(o);
    }
    details.push(
        "experimental: runs your own claude CLI with your own login; usage counts against your plan"
            .to_string(),
    );
    finish_plan(status, headline, details)
}

/// Final scrub for every Plan line: redact anything email-shaped and never name
/// the CLI's product (UI text says "the claude CLI").
fn finish_plan(status: Status, headline: String, details: Vec<String>) -> CheckResult {
    CheckResult {
        status,
        headline: plan_safe(&headline),
        details: details.iter().map(|d| plan_safe(d)).collect(),
    }
}

fn plan_safe(text: &str) -> String {
    crate::service::claude_sub::errors::ui_safe(text)
}

/// Keep a display token (e.g. the plan type `"max"`) to `[A-Za-z0-9_-]`, 32 chars.
fn clean_token(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(32)
        .collect()
}

/// Count claude CLI processes whose parent is a koma process (session children
/// and one-shots alike), from one `ps` snapshot. `None` on Windows or when `ps`
/// cannot run.
fn live_claude_children() -> Option<usize> {
    if !crate::service::claude_sub::SUPPORTED {
        return Some(0);
    }
    let out = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,comm="])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(count_claude_children(&String::from_utf8_lossy(&out.stdout)))
}

/// Parse `ps -A -o pid=,ppid=,comm=` output and count `claude` processes whose
/// parent's executable name starts with `koma`.
fn count_claude_children(ps: &str) -> usize {
    let mut names = std::collections::HashMap::new();
    let mut rows = Vec::new();
    for line in ps.lines() {
        let mut it = line.split_whitespace();
        let (Some(pid), Some(ppid)) = (it.next(), it.next()) else {
            continue;
        };
        let (Ok(pid), Ok(ppid)) = (pid.parse::<u32>(), ppid.parse::<u32>()) else {
            continue;
        };
        let comm = it.collect::<Vec<_>>().join(" ");
        let base = comm.rsplit('/').next().unwrap_or("").to_string();
        names.insert(pid, base.clone());
        rows.push((ppid, base));
    }
    rows.iter()
        .filter(|(ppid, base)| {
            base == "claude"
                && names
                    .get(ppid)
                    .is_some_and(|parent| parent.starts_with("koma"))
        })
        .count()
}

// ─── 10. Update ──────────────────────────────────────────────────────────────

fn check_update() -> CheckResult {
    let (tx, rx) = std::sync::mpsc::channel::<Option<crate::app::version::VersionInfo>>();
    std::thread::spawn(move || {
        let _ = tx.send(crate::app::version::fetch_latest().ok());
    });

    match rx.recv_timeout(UPDATE_CHECK_TIMEOUT) {
        Ok(Some(latest)) => {
            let current = store::current_version();
            let sha = store::current_sha();
            if crate::app::version::release_supersedes(&latest, current, sha) {
                let detail = if crate::app::version::is_newer(&latest.version, current) {
                    "run: koma update".to_string()
                } else {
                    "published commit changed — run: koma update".to_string()
                };
                CheckResult::warn(
                    format!("Update ({} available)", latest.version),
                    vec![detail],
                )
            } else {
                CheckResult::ok(format!("Update (up to date, {current})"))
            }
        }
        Ok(None) | Err(_) => CheckResult {
            status: Status::Ok,
            headline: "Update (check skipped)".to_string(),
            details: vec!["update check skipped — offline?".to_string()],
        },
    }
}

#[cfg(test)]
#[path = "doctor_test.rs"]
mod tests;
