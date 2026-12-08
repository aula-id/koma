//! CLI argument parsing.
//!
//! # User-facing surface (what `--help` should advertise)
//!
//! - `koma`                        — new terminal: a fresh session.
//! - `koma legacy`                 — current terminal: spawn-or-attach the daemon, then the ratatui client.
//! - `koma legacy agents`          — current session hub (friendly alias for `--resume`).
//! - `koma legacy alone`           — current standalone no-daemon TUI (friendly alias for `--local`).
//! - `koma daemon <status|kill|restart|clean|delete>` — daemon management CLI.
//! - `koma ext install --dev <zip|dir>` — sideload an unsigned local extension
//!   (dev-only; `koma ext`/`koma ext install` with no `--dev` prints usage — the
//!   in-app store is the normal, signed install path).
//! - `koma doctor [-v|--verbose]` — flutter-doctor-style readiness report
//!   (config/daemons/models/GUI deps/extensions/optional subsystems/MCP/update);
//!   strictly read-only, exits non-zero only on a hard failure.
//! - `koma lsp <status|install|uninstall>` — manage language servers for the
//!   coding panel (`~/.koma/lsp/`). Opt-in; never auto-installed by default curl|sh.
//! - `koma run --prompt '…'|--prompt-file PATH` — headless one-shot against the
//!   default session-daemon (optional `--name`, `--workdir`, `--once`, `--timeout`).
//!   Not standalone / `alone`.
//! - `koma sdk serve` — SDK stdio adapter (no flags); `koma sdk --help` for
//!   dedicated help. Routed separately before this permissive legacy parser.
//! - `--internet-fullmode-install` — provision the Python full-mode (browser) environment and exit.
//! - `--internet-fullmode-uninstall` — remove the Python full-mode environment and exit.
//! - `--force`                     — modifier for `--internet-fullmode-install`: force a reinstall
//!   even when the environment is already present.
//!
//! # Hidden plumbing (still parsed + functional, just not advertised)
//!
//! These remain so the default launch / management paths can drive them internally
//! (e.g. `spawn_daemon` execs `koma --daemon`), but they are no longer surfaced to users
//! — the friendly verbs above front them:
//! - `--resume` is fronted by `agents`; `--local` is fronted by `alone`.
//! - `--daemon`         — run the headless koma-daemon event loop (no terminal).
//! - `--attach`         — run as a thin client that attaches to a running daemon.
//! - `--local`          — force the OLD standalone local TUI (the escape hatch from the
//!   daemon-by-default launch). Refuses to run if a daemon is already alive (it would corrupt the
//!   daemon's session locks); use plain `koma` to attach, or `koma daemon kill` first.
//! - `--ipc-selftest`   — round-trip the daemon IPC transport end-to-end, then exit.
//! - `--daemon-selftest` — drive the full daemon stack (bind/accept/per-client/loop) end-to-end, then exit.
//!
//! # Positional verbs / subcommands (distinct from the `--flags`)
//!
//! - `legacy` — prefix. The rest of the command is parsed as before and opens the
//!   current ratatui terminal. Without it, interactive launches open the new preview.
//! - `agents` — alias for `--resume` (open the session hub). Sets the same `resume` bit.
//! - `alone`  — alias for `--local` (standalone TUI). Sets the same `local` bit, so `main`
//!   reuses the identical `--local` branch, daemon-alive guard included.
//! - `daemon <status|kill|restart|clean|delete>` — the daemon management CLI (#118). Parsed
//!   into [`Opts::subcommand`] and short-circuited in `main` BEFORE the TUI, so it
//!   works even when the TUI can't start.
//!
//! `parse` accepts anything that yields `String` items so it can be called
//! with `std::env::args()` directly from `main`.

/// A `koma daemon <verb>` management subcommand (#118).
///
/// Parsed POSITIONALLY (the literal token `daemon` followed by a verb), separate
/// from the `--flags`. `main` short-circuits these BEFORE starting the TUI, so they
/// must run even when the terminal can't be set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonSub {
    /// `koma daemon status` — report whether a daemon is live (+ PID / socket / session count).
    Status,
    /// `koma daemon kill` — stop every live session-daemon (or one id when `--session` is set).
    Kill,
    /// `koma daemon restart` — kill then spawn a fresh detached daemon, reporting the new PID.
    Restart,
    /// `koma daemon clean` — nuke a stale socket/pidfile when NO daemon is running (refuses if one is).
    Clean,
    /// `koma daemon delete --session <id>` — physically delete one on-disk history session.
    Delete,
}

impl DaemonSub {
    /// Map a verb token (`status`/`kill`/`restart`/`clean`/`delete`) to a [`DaemonSub`].
    /// Returns `None` for anything else so the caller can print usage rather than guess.
    fn from_verb(verb: &str) -> Option<Self> {
        match verb {
            "status" => Some(DaemonSub::Status),
            "kill" => Some(DaemonSub::Kill),
            "restart" => Some(DaemonSub::Restart),
            "clean" => Some(DaemonSub::Clean),
            "delete" => Some(DaemonSub::Delete),
            _ => None,
        }
    }
}

/// The outcome of detecting a `koma daemon …` invocation.
///
/// One field on [`Opts`] captures all three cases so `main` can short-circuit the
/// TUI for ANY `daemon` invocation (valid OR malformed) — a bare/unknown verb must
/// print usage and exit, NOT silently fall through to launching the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonCli {
    /// `daemon <valid-verb>` — run that management action.
    Run(DaemonSub),
    /// `daemon` with no verb or an unrecognised one — print usage and exit non-zero.
    Usage,
}

/// The outcome of detecting a `koma ext …` invocation (dev-sideload verb family).
///
/// Mirrors [`DaemonCli`]'s shape: `main` short-circuits the TUI for ANY `ext`
/// invocation, valid or malformed. Today the only real verb is `install --dev
/// <path>`; `ext`, `ext install` (no `--dev`), or anything else prints usage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtCli {
    /// `ext install --dev <path>` — sideload an unsigned `.zip` or directory from
    /// local disk into `~/.koma/extensions/<id>/`, no store/signature/signin.
    InstallDev(String),
    /// `ext` alone, `ext install` without `--dev`, or an unrecognised verb — print
    /// usage and exit non-zero.
    Usage,
}

/// Parsed `koma run …` headless one-shot (default session-daemon path, not standalone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunCli {
    /// Display name for the session (`--name`).
    pub name: Option<String>,
    /// Inline prompt text (`--prompt`). Mutually exclusive with [`Self::prompt_file`].
    pub prompt: Option<String>,
    /// Path to a prompt file (`--prompt-file`). Mutually exclusive with [`Self::prompt`].
    pub prompt_file: Option<String>,
    /// Inline extra system-prompt suffix (`--system`). Mutually exclusive with
    /// [`Self::system_file`]. Appended last, after coding / security / yolo.
    pub system: Option<String>,
    /// Path to extra system-prompt suffix (`--system-file`). Mutually exclusive
    /// with [`Self::system`].
    pub system_file: Option<String>,
    /// When true, block until the agent is idle (or timeout / approval).
    pub once: bool,
    /// Wall-clock seconds for `--once` (default 14400 = 4h).
    pub timeout_sec: u64,
    /// Optional existing session id (`--session`); otherwise a new UUID is minted.
    pub session: Option<String>,
    /// Optional absolute working directory for the session-daemon spawn (`--workdir` / `--cwd`).
    pub workdir: Option<String>,
    /// Optional Main-model pick (`--model`): same slug as agent `model:` —
    /// catalogue `name` | `model_id` | `uuid` (see `find_model_entry_by_slug`).
    /// Only sets the session Main role (via `SetSessionMain`); never mutates other roles.
    pub model: Option<String>,
    /// Optional reasoning effort (`--effort`): `off`/`none`/`default`/`low`/`high`/….
    pub effort: Option<String>,
    /// Optional agent mode (`--mode`): `auto`/`normal`/`plan`/`yolo`/`sdlc`.
    /// `yolo` arms itself for this headless run.
    pub mode: Option<String>,
    /// Optional reply limit (`--max-tokens N`). `0` = 128k fallback, bounded by context.
    pub max_tokens: Option<u32>,
    /// DRSS master switch and context overrides, matching General settings.
    pub short_send: Option<bool>,
    pub context_window_limit: Option<u64>,
    pub context_model_alias: Option<String>,
    /// Session-local extension selection; global activation policy is unchanged.
    pub extensions: Vec<String>,
    pub unload_extensions: Vec<String>,
    /// Inspect/configure an existing session without submitting a prompt.
    pub status: bool,
    /// Invalid flags must fail before a session is started or changed.
    pub error: Option<String>,
}

impl Default for RunCli {
    fn default() -> Self {
        Self {
            name: None,
            prompt: None,
            prompt_file: None,
            system: None,
            system_file: None,
            once: false,
            timeout_sec: 14_400,
            session: None,
            workdir: None,
            model: None,
            effort: None,
            mode: None,
            max_tokens: None,
            short_send: None,
            context_window_limit: None,
            context_model_alias: None,
            extensions: Vec::new(),
            unload_extensions: Vec::new(),
            status: false,
            error: None,
        }
    }
}

/// Parsed command-line options passed through to the runtime.
#[derive(Debug, Clone, Default)]
pub struct Opts {
    /// When `true`, show the session picker on startup (`--resume` flag).
    pub resume: bool,
    /// When `true`, provision the Python full-mode (browser) environment then exit.
    pub internet_fullmode_install: bool,
    /// When `true`, remove the Python full-mode (browser) environment then exit.
    pub internet_fullmode_uninstall: bool,
    /// Modifier for `--internet-fullmode-install`: overwrite an existing install.
    pub force: bool,
    /// When `true`, run the daemon IPC transport self-test then exit
    /// (`--ipc-selftest` flag).
    pub ipc_selftest: bool,
    /// When `true`, run the END-TO-END daemon self-test (bind + accept loop +
    /// per-client tasks + real `daemon_loop`: a client attaches, submits, observes
    /// the resulting delta, then quits the daemon) then exit (`--daemon-selftest`).
    pub daemon_selftest: bool,
    /// When `true`, run the headless koma-daemon event loop with no terminal
    /// (`--daemon` flag). Owns the agent runtime; a TUI attaches as a client.
    pub daemon: bool,
    /// When `true`, run the GLOBAL MCP daemon with no terminal (`--mcp-daemon` flag):
    /// a singleton process that owns every configured MCP server connection so
    /// session-daemons can proxy to it (`~/.koma/mcp.sock`) instead of each spawning
    /// their own copies. No `--session` — it is not keyed to any session. Spawned by
    /// `ensure_mcp_daemon_running`; consumed by the session-daemon MCP proxy in the
    /// next commit.
    pub mcp_daemon: bool,
    /// When `true`, run the GLOBAL OAuth keep-alive daemon with no terminal
    /// (`--oauth-daemon` flag): a singleton process that proactively refreshes OAuth
    /// tokens so session-daemons get fresh tokens on demand. No `--session` — it is
    /// not keyed to any session. Spawned by `ensure_oauth_daemon_running`.
    pub oauth_daemon: bool,
    /// When `true`, run as the global linker daemon (import graph background service)
    /// with no terminal (`--linker-daemon` flag): a singleton process that owns an
    /// in-memory import graph for every registered project. Session clients query it
    /// via IPC for dependency info. Spawned by `ensure_linker_daemon_running`.
    #[cfg(feature = "linker")]
    pub linker_daemon: bool,
    /// When `true`, run as a thin client that attaches to a running daemon
    /// (`--attach` flag): connect to `~/.koma/daemon.sock`, render the daemon's
    /// foreground session from streamed snapshots/deltas, and forward input.
    pub attach: bool,
    /// When `true`, force the OLD standalone local TUI (`--local` flag) — the escape
    /// hatch from the daemon-by-default launch. `main` refuses this if a daemon is
    /// already alive (running a second writer against the daemon's sessions would
    /// corrupt the session locks); with no daemon up it runs the fully-standalone TUI.
    pub local: bool,
    /// When `true`, this invocation asked for the current ratatui terminal
    /// (`koma legacy …`). Interactive launches without it open the new preview.
    pub legacy_tui: bool,
    /// A `koma daemon …` management invocation, if one was given (#118).
    /// `Some(Run(sub))` short-circuits `main` into that management action; `Some(Usage)`
    /// short-circuits into a usage print + non-zero exit (bare/unknown verb); `None`
    /// is the normal path (TUI / other flags). Either `Some` exits before the TUI.
    pub subcommand: Option<DaemonCli>,
    /// A `koma ext …` invocation, if one was given: the dev-sideload verb family
    /// (`ext install --dev <path>`). Mirrors `subcommand`'s short-circuit shape —
    /// `Some(_)` (valid or [`ExtCli::Usage`]) diverts `main` before the TUI starts.
    pub ext: Option<ExtCli>,
    /// When `true`, stop the running daemon then run the installer to fetch the
    /// latest release binary, then exit (`koma update` positional verb).
    pub update: bool,
    /// When `true`, write the Linux desktop entry or the macOS app bundle and
    /// exit (`koma launcher-install`). Hidden plumbing for `install.sh`.
    pub launcher_install: bool,
    /// Daemon kind (`--kind <name>`). `Some("secure")` runs the room daemon
    /// instead of the coding daemon. Absent on every coding launch.
    pub kind: Option<String>,
    /// The preset of an ultra room daemon (`--kind ultra --preset <p>`).
    pub preset: Option<String>,
    /// The session UUID this invocation is bound to (`--session <id>`).
    ///
    /// Daemon-per-session: a fresh `koma` MINTS this on the CLIENT side, then spawns its
    /// daemon with `--daemon --session <id>` and connects to the matching keyed socket
    /// (`run/<id>.sock`). On the DAEMON side it is REQUIRED — the daemon binds that
    /// socket and create-or-loads exactly session `<id>`. `None` on a bare `koma` until
    /// `main` mints one; a stray `--session` on a path that ignores it is harmless.
    pub session: Option<String>,
    /// The remote working directory for `koma server` startup.
    pub cwd: Option<String>,
    /// When `true`, launch the feature-gated desktop GUI (`koma gui` positional verb):
    /// a wry webview hosting xterm.js that renders the real koma client in a PTY.
    pub gui: bool,
    /// When `true`, run the flutter-doctor-style readiness report (`koma doctor`
    /// positional verb) then exit. Read-only — never spawns/restarts/installs/kills
    /// anything.
    pub doctor: bool,
    /// Modifier for `doctor`: `-v`/`--verbose` — always show every category's
    /// sub-detail lines, not just the ones for [!]/[✗] categories.
    pub doctor_verbose: bool,
    /// When `true`, run as a headless daemon over stdio (`koma server` positional
    /// verb). Speaks the IPC protocol over stdin/stdout instead of a unix socket —
    /// designed for SSH remote development.
    pub server: bool,
    /// When `true`, run the Coding-panel remote thin client over stdio
    /// (`koma remote-fs` positional verb). Private File* protocol — not session IPC.
    pub remote_fs: bool,
    /// When `true`, run the Source-Control remote thin client over stdio
    /// (`koma remote-git` positional verb).
    pub remote_git: bool,
    /// Legacy `koma remote-usage` positional verb. No longer spawns a thin client —
    /// usage/analytics are served via the session daemon when attached.
    pub remote_usage: bool,
    /// When `true`, run the Import-Graph remote thin client over stdio
    /// (`koma remote-linker` positional verb). Feature-gated like `linker_daemon`.
    #[cfg(feature = "linker")]
    pub remote_linker: bool,
    /// When `true`, `koma remote` opens the saved remote-host selector.
    pub remote_picker: bool,
    /// When `true`, enter the remote client directly and open its remote resume hub.
    pub remote_entry: bool,
    /// A `koma remote <user@host>` invocation: the target string for SSH connection.
    pub remote_target: Option<String>,
    /// SSH key path for remote connections (`--key <path>`).
    pub remote_key: Option<String>,
    /// SSH port for remote connections (`--port <n>`).
    pub remote_port: Option<u16>,
    /// When `true`, list remote koma sessions as JSON and exit
    /// (`koma sessions` positional verb, hidden internal subcommand).
    pub sessions: bool,
    /// `koma lsp <status|install|uninstall …>` — manage language servers for the
    /// coding panel. Short-circuited in `main` before the TUI (same pattern as
    /// `doctor` / `ext`).
    pub lsp: Option<crate::lsp::LspCli>,
    /// `koma mcp <list|get|add|add-json|remove|approve …>` — manage MCP servers. Short-
    /// circuited first in `main`, so server arguments such as `--local` stay inert.
    pub mcp: Option<crate::app::mcp::cli::McpCli>,
    /// `koma room …`: read-only views of a secure-room session. Short-circuited
    /// in `main` before the TUI (same pattern as `lsp`).
    pub room: Option<crate::room::cli::RoomCli>,
    /// `koma run …` headless one-shot against the default session-daemon path.
    /// Short-circuited in `main` before the TUI (never uses `--local` / standalone).
    pub run: Option<RunCli>,
    /// First unknown positional verb (e.g. `koma docker` typo for `doctor`).
    /// `main` prints help and exits non-zero instead of launching the default TUI.
    pub unknown_command: Option<String>,
}

/// Parse `on`/`off`/`true`/`false`/`1`/`0` (case-insensitive). Unknown → `None`.
pub(crate) fn parse_on_off(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" => Some(true),
        "off" | "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

/// Print `koma <version>` to STDOUT and return the process exit code (`0`).
///
/// Handles `--version`/`-V` (#75). Unlike [`crate::app::print_daemon_usage`] this is
/// requested output, not error usage, so it goes to STDOUT with a zero exit code.
pub fn print_version() -> i32 {
    let sha = crate::model::store::current_sha();
    if sha == "unknown" {
        println!("koma {}", env!("CARGO_PKG_VERSION"));
    } else {
        println!("koma {} {sha}", env!("CARGO_PKG_VERSION"));
    }
    0
}

/// Print the user-facing CLI usage block to STDOUT and return the process exit
/// code (`0`).
///
/// Handles `--help`/`-h` (#75). Mirrors the module-level doc comment above (the
/// "User-facing surface" / "Positional verbs" sections) — only the advertised
/// surface, NOT the hidden plumbing flags (`--local`, `--daemon`, `--attach`,
/// `--ipc-selftest`, `--daemon-selftest`, `--mcp-daemon`).
///
/// Unknown positional verbs (`koma docker` instead of `doctor`) also end here via
/// [`print_unknown_command`] (stderr notice + this help, exit `1`).
pub fn print_help() -> i32 {
    println!(
        "koma — an agentic coding TUI\n\
         \n\
         usage: koma [command] [flags]\n\
         \n\
         commands:\n\
         \x20 (none)                        new session\n\
         \x20 legacy [command]               current terminal — same commands koma used to take\n\
         \x20 agents                         resume hub\n\
         \x20 alone                          no-daemon terminal is `koma legacy alone`\n\
         \x20 gui                            launch the desktop GUI client\n\
         \x20 update                         stop the daemon, install the latest release and app-list entry, then exit\n\
         \x20 daemon <status|kill|restart|clean|delete>  daemon management CLI\n\
         \x20 ext install --dev <zip|dir>    sideload an unsigned local extension (dev-only)\n\
         \x20 doctor [-v|--verbose]          readiness report (config/daemons/models/gui/…)\n\
         \x20 lsp <status|install|uninstall> manage language servers for the coding panel\n\
         \x20 mcp <list|get|add|add-json|remove|approve>  manage MCP servers (koma mcp for details)\n\
         \x20 server                         headless daemon over stdio (for remote dev via SSH)\n\
         \x20 remote <user@host>              SSH-connect to a remote machine and run koma\n\
         \x20 run                            headless one-shot against the session daemon\n\
         \x20 sdk serve                      SDK stdio adapter (no flags; see `koma sdk --help`)\n\
         \n\
         flags:\n\
         \x20 --resume                       open the resume hub\n\
         \x20 --session <id>                 bind this invocation to a specific session id\n\
         \x20 --internet-fullmode-install    install internet full-mode (Playwright) stack\n\
         \x20 --version, -V                  print the version and exit\n\
         \x20 --help, -h                     print this help and exit\n\
         \n\
         koma run:\n\
         \x20 koma run --prompt '…' [options]\n\
         \x20 koma run --prompt-file PATH [options]\n\
         \x20 koma run --session ID --status [options]\n\
         \x20   --name NAME          session display name\n\
         \x20   --workdir|--cwd DIR  session working directory\n\
         \x20   --session ID         attach existing session (else mint)\n\
         \x20   --model SLUG         set Main only (name|model_id|uuid; same as agent model:)\n\
         \x20   --effort LEVEL       off|none|default|low|medium|high|…\n\
         \x20   --mode MODE          auto|normal|plan|yolo|sdlc\n\
         \x20   --max-tokens N       reply limit (0=128k fallback; bounded by context)\n\
         \x20   --short-send on|off  enable/disable DRSS for this session\n\
         \x20   --context-window-limit N  context override (0=detected, bumped down to 300000; a positive N may exceed 300000 up to the detected model window)\n\
         \x20   --context-model-alias ID  model name used for context detection\n\
         \x20   --system TEXT       append to the bottom of the system prompt\n\
         \x20   --system-file PATH  same, from a file (not with --system)\n\
         \x20   --extension ID       load an extension in this session (repeatable)\n\
         \x20   --unload-extension ID  unload an on-demand extension (repeatable)\n\
         \x20   --status             report applied settings/extensions; no prompt\n\
         \x20   --once               wait until idle (default timeout 14400s)\n\
         \x20   --timeout SECS       --once wall clock\n\
         \x20   exit 0 ok · 1 error · 2 timeout · 3 approval-parked\n\
         \x20   uses the default session-daemon path (not standalone / alone)\n\
         \n\
         unknown commands print this help and exit 1 (e.g. typo: koma docker)"
    );
    // Hidden until the release flip: only a coding daemon started with KOMA_ULTRA_DEV=1 knows /ultra.
    print!("{}", ultra_help(crate::room::ultra::entry::dev_gate()));
    0
}

/// The `koma ultra` block of `--help`: empty unless the dev gate is on.
pub fn ultra_help(gate: bool) -> &'static str {
    if gate {
        "\nkoma ultra (dev):\n  koma ultra <trajectory|attach|retire|list>  views and wipe of a /ultra room (koma ultra for details)\n"
    } else {
        ""
    }
}

/// Unknown positional verb: notice on stderr, full help on stdout, exit `1`.
pub fn print_unknown_command(cmd: &str) -> i32 {
    eprintln!("error: unknown command `{cmd}`");
    eprintln!("run `koma --help` for the command list");
    let _ = print_help();
    1
}

/// Parse command-line arguments into [`Opts`].
///
/// All flags may appear anywhere in the argument list; position is not
/// significant. Unknown flags are silently ignored.
///
/// The positional VERBS are read from the first non-`--` argument (after `argv[0]`):
/// - `legacy` sets [`Opts::legacy_tui`] and the following positional is the real verb.
/// - `agents` sets `resume` (alias for `--resume`).
/// - `alone` sets `local` (alias for `--local`).
/// - `run` sets [`Opts::run`] (headless one-shot).
/// - `daemon` makes this a daemon-CLI invocation; the following non-`--` argument is
///   its verb — a valid one yields `Some(DaemonCli::Run(sub))`, a missing/unrecognised
///   one yields `Some(DaemonCli::Usage)`. EITHER short-circuits the TUI in `main`, so a
///   typo like `koma daemon staus` prints usage instead of silently opening the terminal.
/// - Any other first positional sets [`Opts::unknown_command`] so `main` prints help
///   and exits (e.g. `koma docker` typo) instead of launching a session.
///
/// Because `agents`/`alone` only set a bool the equivalent flag already sets, `main`'s
/// routing is unchanged — the verbs reuse the same resume / `--local` (guarded) paths.
pub fn parse(args: impl IntoIterator<Item = String>) -> Opts {
    let mut opts = Opts::default();

    // Collect once so we can both flag-match and positionally scan for the
    // `daemon <verb>` subcommand. `argv[0]` (the program path) is skipped for the
    // positional scan so a binary literally named `daemon` can't be mistaken for the
    // subcommand, while still being flag-matched (it lands in the `_` arm, a no-op).
    let all: Vec<String> = args.into_iter().collect();

    for arg in &all {
        match arg.as_str() {
            "--resume" => opts.resume = true,
            "--internet-fullmode-install" => opts.internet_fullmode_install = true,
            "--internet-fullmode-uninstall" => opts.internet_fullmode_uninstall = true,
            "--force" => opts.force = true,
            "--ipc-selftest" => opts.ipc_selftest = true,
            "--daemon-selftest" => opts.daemon_selftest = true,
            "--daemon" => opts.daemon = true,
            "--mcp-daemon" => opts.mcp_daemon = true,
            "--oauth-daemon" => opts.oauth_daemon = true,
            #[cfg(feature = "linker")]
            "--linker-daemon" => opts.linker_daemon = true,
            "--attach" => opts.attach = true,
            "--local" => opts.local = true,
            _ => {}
        }
    }

    // `--session <id>` takes a VALUE, so it can't be handled in the value-less match
    // above. Scan consecutive pairs and capture the token AFTER `--session` (last one
    // wins). The value is not validated here — the daemon/client treat it as an opaque
    // socket key; a missing value (trailing `--session`) leaves `session = None`.
    for pair in all.windows(2) {
        if pair[0] == "--session" {
            opts.session = Some(pair[1].clone());
        }
        if pair[0] == "--cwd" {
            opts.cwd = Some(pair[1].clone());
        }
        if pair[0] == "--kind" {
            opts.kind = Some(pair[1].clone());
        }
        if pair[0] == "--preset" {
            opts.preset = Some(pair[1].clone());
        }
    }

    // Positional verb/subcommand scan: skip argv[0] and look at the FIRST positional
    // (non-flag) token. Flag *values* (the token after `--session`, `--cwd`, …) must
    // NOT count as positionals — otherwise `koma --daemon --session <uuid>` treats the
    // uuid as an unknown command and never starts the daemon.
    //
    // - `agents` — alias for `--resume`: open the session hub. Sets the SAME
    //   `opts.resume` bit the flag does, so `main` reuses the identical resume path
    //   (no duplicated routing).
    // - `alone`  — alias for `--local`: standalone no-daemon TUI. Sets the SAME
    //   `opts.local` bit the flag does, so `main` reuses the identical `--local`
    //   branch INCLUDING its daemon-alive guard (the guard is not re-implemented here).
    // - `daemon <verb>` — management subcommand: read the next positional as the verb.
    //   A bare `daemon` (no following positional) or an unknown verb maps to
    //   `DaemonCli::Usage` so `main` prints usage instead of dropping into the TUI.
    //
    // Only the FIRST real positional selects a verb; `agents`/`alone` consume no further
    // positionals, so they cannot collide with the `daemon <verb>` parsing.
    const VALUE_FLAGS: &[&str] = &[
        "--session",
        "--kind",
        "--preset",
        "--cwd",
        "--key",
        "--port",
        "--dev",
        "--name",
        "--prompt",
        "--prompt-file",
        "--system",
        "--system-file",
        "--timeout",
        "--workdir",
        "--model",
        "--effort",
        "--mode",
        "--max-tokens",
        "--short-send",
        "--context-window-limit",
        "--context-model-alias",
        "--extension",
        "--unload-extension",
    ];
    let mut positionals: Vec<&String> = Vec::new();
    {
        let mut skip_value = false;
        for a in all.iter().skip(1) {
            if skip_value {
                skip_value = false;
                continue;
            }
            if a.starts_with("--") {
                if VALUE_FLAGS.iter().any(|f| f == a) {
                    skip_value = true;
                }
                continue;
            }
            positionals.push(a);
        }
    }
    let mut positional = positionals.into_iter();
    // `koma legacy <command>` is the current terminal. Peel the prefix and parse
    // the rest with the same verb table, so `koma legacy agents` is today's hub.
    if positional
        .as_slice()
        .first()
        .is_some_and(|token| token.as_str() == "legacy")
    {
        opts.legacy_tui = true;
        positional.next();
    }
    match positional.next().map(String::as_str) {
        Some("agents") => opts.resume = true,
        Some("alone") => opts.local = true,
        Some("update") => opts.update = true,
        Some("launcher-install") => opts.launcher_install = true,
        Some("gui") => {
            opts.gui = true;
            // `gui remote user@host` — second-window remote attach (with --session).
            // Scan remaining positionals for optional `remote <target>`.
            if let Some(next) = positional.next() {
                if next == "remote" {
                    if let Some(target) = positional.next() {
                        opts.remote_target = Some(target.clone());
                    }
                }
            }
            for pair in all.windows(2) {
                if pair[0] == "--key" {
                    opts.remote_key = Some(pair[1].clone());
                }
                if pair[0] == "--port" {
                    if let Ok(p) = pair[1].parse::<u16>() {
                        opts.remote_port = Some(p);
                    }
                }
            }
        }
        Some("server") => opts.server = true,
        // Panel thin clients for remote GUI (Coding / Source Control / Usage / Import Graph).
        // Hidden plumbing — spawned over SSH by the local host, not advertised in --help.
        Some("remote-fs") => opts.remote_fs = true,
        Some("remote-git") => opts.remote_git = true,
        Some("remote-usage") => opts.remote_usage = true,
        #[cfg(feature = "linker")]
        Some("remote-linker") => opts.remote_linker = true,
        Some("sessions") => opts.sessions = true,
        // Hidden plumbing for "ClaudeAI (Plan)": the stdio MCP shim. `main` runs it
        // before `parse`; listed here only so it never counts as an unknown verb.
        Some("plan-mcp") | Some("plan-overage") => {}
        Some("remote") => {
            // `remote <user@host>` connects directly; bare `remote` opens the saved-host picker.
            if let Some(target) = positional.next() {
                opts.remote_target = Some(target.clone());
            } else {
                opts.remote_picker = true;
            }
            // Scan for `--key <path>` and `--port <n>` in the remaining args.
            for pair in all.windows(2) {
                if pair[0] == "--key" {
                    opts.remote_key = Some(pair[1].clone());
                }
                if pair[0] == "--port" {
                    if let Ok(p) = pair[1].parse::<u16>() {
                        opts.remote_port = Some(p);
                    }
                }
            }
        }
        Some("doctor") => {
            opts.doctor = true;
            opts.doctor_verbose = all.iter().any(|a| a == "-v" || a == "--verbose");
        }
        Some("lsp") => {
            // Remaining argv after the `lsp` verb (flags + sub-verb + id).
            // Re-collect from `all` so `--force`/`--all` survive the non-`--`
            // positional filter above.
            let lsp_args: Vec<String> = all
                .iter()
                .skip(1) // argv[0]
                .skip_while(|a| a.as_str() != "lsp")
                .skip(1) // the `lsp` token itself
                .cloned()
                .collect();
            opts.lsp = Some(crate::lsp::LspCli::parse(&lsp_args));
        }
        Some("mcp") => {
            // Re-collect from `all`: server flags after `--` must reach the parser intact.
            let mcp_args: Vec<String> = all
                .iter()
                .skip(1) // argv[0]
                .skip_while(|a| a.as_str() != "mcp")
                .skip(1) // the `mcp` token itself
                .cloned()
                .collect();
            opts.mcp = Some(crate::app::mcp::cli::McpCli::parse(&mcp_args));
        }
        Some("room") => {
            // Everything after the `room` verb; re-collected from `all` so flag
            // values such as `--goal x` survive the non-`--` positional filter.
            let room_args: Vec<String> = all
                .iter()
                .skip(1) // argv[0]
                .skip_while(|a| a.as_str() != "room")
                .skip(1) // the `room` token itself
                .cloned()
                .collect();
            opts.room = Some(crate::room::cli::RoomCli::parse(&room_args));
        }
        // `koma ultra …` exists only under the dev gate; without it the verb is unknown.
        Some("ultra") if crate::room::ultra::entry::dev_gate() => {
            let ultra_args: Vec<String> = all.iter().skip(1).skip_while(|a| a.as_str() != "ultra").skip(1).cloned().collect();
            opts.room = Some(crate::room::cli::RoomCli::parse_ultra(&ultra_args));
        }
        Some("run") => {
            opts.run = Some(run_args::parse(&all[1..]));
        }
        Some("daemon") => {
            opts.subcommand = Some(
                match positional.next().and_then(|v| DaemonSub::from_verb(v)) {
                    Some(sub) => DaemonCli::Run(sub),
                    None => DaemonCli::Usage,
                },
            );
        }
        Some("ext") => {
            // `ext install --dev <path>` is the only real verb; `--dev`'s value is
            // NOT a positional (the loop above only iterates non-`--` tokens), so it
            // is read the same way `--session <id>` is: scan consecutive pairs in
            // `all` for the token right after `--dev`.
            opts.ext = Some(match positional.next().map(String::as_str) {
                Some("install") => {
                    let dev_path = all
                        .windows(2)
                        .find(|pair| pair[0] == "--dev")
                        .map(|pair| pair[1].clone());
                    match dev_path {
                        Some(path) => ExtCli::InstallDev(path),
                        None => ExtCli::Usage,
                    }
                }
                _ => ExtCli::Usage,
            });
        }
        Some(other) => {
            // Typo / unknown verb (e.g. `koma docker` for `doctor`): do NOT fall through
            // to the default session launch — main prints help and exits non-zero.
            opts.unknown_command = Some(other.to_string());
        }
        None => {}
    }

    opts
}

#[path = "cli_run.rs"]
mod run_args;

#[cfg(test)]
#[path = "cli_test.rs"]
mod tests;
