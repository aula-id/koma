//! Binary entry point for the koma TUI.
//!
//! Parses CLI arguments via [`cli::parse`], handles any short-circuit modes
//! (provisioner flags), then routes into one of the launch paths below.
//!
//! # Launch routing (Stage 7: daemon-by-default)
//!
//! User-facing surface (what `--help` advertises):
//!
//! | Invocation | Action |
//! |---|---|
//! | `koma` (no args) | new terminal, a fresh session. The client starts that session's daemon. |
//! | `koma legacy` | **current terminal** — ensure a daemon is running, then attach the ratatui client. NO fallback to local. |
//! | `koma legacy agents` / `koma legacy --resume` | current session hub. |
//! | `koma legacy alone` | current standalone no-daemon TUI ([`app::run`]); REFUSES if a daemon is already alive. |
//! | `koma daemon <status\|kill\|restart\|clean\|delete>` | daemon management CLI then exit. |
//! | `koma ext install --dev <zip\|dir>` | sideload an unsigned local extension (offline, no koma.run account) then exit. |
//! | `koma sdk serve` | SDK stdio adapter on a Tokio runtime (no flags; `koma sdk --help` for dedicated help). |
//! | `koma doctor [-v\|--verbose]` | flutter-doctor-style readiness report, then exit. Read-only. |
//! | `koma gui` | feature-gated (`--features gui`) desktop client — a wry webview hosting xterm.js that renders the real koma terminal client spawned in a PTY. |
//! | `koma --internet-fullmode-install [--force]` | provision Python full-mode (browser) env then exit. |
//! | `koma --internet-fullmode-uninstall` | remove Python full-mode env then exit. |
//!
//! Hidden plumbing (still parsed + functional, just not advertised — the verbs above
//! front them, and the default/management paths drive them internally):
//!
//! | Flag | Action |
//! |---|---|
//! | `--local` | fronted by `koma alone`: force the OLD standalone local TUI; REFUSES if a daemon is already alive. |
//! | `--daemon` | run the headless koma-daemon event loop (no TUI). The default path execs this to spawn the daemon. |
//! | `--attach` | attach to an ALREADY-running daemon as a thin client (does not spawn one). |
//! | `--ipc-selftest` | round-trip the daemon IPC transport then exit. |
//! | `--daemon-selftest` | drive the full daemon stack end-to-end then exit. |
//!
//! Data flow overview:
//! ```text
//! terminal event
//!     → controller::input::handle_key  (KeyEvent → Action)
//!     → app::runtime (Action → state mutation + optional async API call)
//!     → view::draw   (AppState → rendered Frame)
//! ```

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

mod app;
mod cli;
mod cli_sdk;
mod coding;
mod config;
mod controller;
mod dto;
mod gitx;
mod internet;
mod ipc;
#[cfg(feature = "linker")]
mod linker;
mod lsp;
mod model;
mod re_util;
mod remote;
mod resources;
mod room;
mod service;
mod tool;
mod view;

/// Interactive ratatui client. Without `legacy`, this is the new-terminal preview.
fn open_client(opts: cli::Opts) -> anyhow::Result<()> {
    if opts.legacy_tui {
        app::client_run(opts)
    } else if let Some(target) = opts.remote_target.clone() {
        app::run_term_preview(app::TermStart::Remote {
            target,
            key: opts.remote_key.clone(),
            port: opts.remote_port,
            session: opts.session.clone(),
        })
    } else if opts.resume {
        app::run_term_preview(app::TermStart::Hub)
    } else {
        app::run_term_preview(app::TermStart::Session(opts.session.clone()))
    }
}

/// Standalone ratatui session (`koma legacy alone`, the remote host picker).
fn open_standalone(opts: cli::Opts) -> anyhow::Result<()> {
    if opts.legacy_tui {
        app::run(opts)
    } else {
        app::run_term_preview(app::TermStart::Hub)
    }
}

fn main() -> anyhow::Result<()> {
    #[cfg(windows)]
    if std::env::var_os(remote::auth_windows::PIPE_ENV).is_some() {
        return remote::auth_windows::run_helper();
    }
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some("--ssh-askpass-self-test") {
        return remote::auth_windows::self_test();
    }
    // `koma plan-mcp --sock <path>`: the stdio MCP shim the claude CLI starts for
    // "ClaudeAI (Plan)". Hidden plumbing; skips every app init and only relays bytes.
    if service::claude_sub::SUPPORTED
        && std::env::args().nth(1).as_deref() == Some(service::claude_sub::shim::SUBCOMMAND)
    {
        return service::claude_sub::shim::main();
    }
    // `koma plan-overage [status|allow|stop|clear]`: the overage hard stop's way
    // out (lift a block, or opt in to continue on extra usage).
    if service::claude_sub::SUPPORTED
        && std::env::args().nth(1).as_deref() == Some(service::claude_sub::OVERAGE_SUBCOMMAND)
    {
        let rest: Vec<String> = std::env::args().skip(2).collect();
        return service::claude_sub::limits::cli(&rest);
    }
    if std::env::args().nth(1).as_deref() == Some("remote-usage") {
        return model::usage::reader::run();
    }
    if std::env::args().nth(1).as_deref() == Some("--terminal-self-test") {
        return app::term_bundle::self_test();
    }
    if std::env::args().nth(1).as_deref() == Some("term-remote") {
        return app::run_term_remote();
    }
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some("coding-pty-gate") {
        return coding::pty_gate_main();
    }
    if std::env::args().nth(1).as_deref() == Some("coding-daemon") {
        return coding::daemon_main();
    }
    if std::env::args().nth(1).as_deref() == Some("coding-provision") {
        return coding::provision_main();
    }
    if std::env::args().nth(1).as_deref() == Some("coding-worker") {
        return coding::worker_main();
    }
    if std::env::args().nth(1).as_deref() == Some("coding-test-cargo") {
        return coding::cargo_tests_main();
    }
    if std::env::args().nth(1).as_deref() == Some("coding-test-framework") {
        return coding::framework_tests_main();
    }
    // Install a panic hook that logs to ~/.koma/error.log before exiting.
    // Daemon stderr goes to /dev/null, so the default hook's eprintln is invisible.
    // This makes every panic (including .expect()/.unwrap() failures) diagnosable.
    {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current();
            let thread_name = thread.name().unwrap_or("<unnamed>");
            let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "Box<dyn Any>".to_string()
            };
            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "<unknown>".to_string());
            let backtrace = std::backtrace::Backtrace::force_capture();
            let msg =
                format!("PANIC on thread '{thread_name}': {payload}\nat {location}\n{backtrace}");
            crate::model::store::append_global_error_log("panic", &msg);
            // Also print to stderr in case it's visible (non-daemon invocations).
            eprintln!("FATAL: {msg}");
            // Call the default hook to get the normal abort behaviour.
            default_hook(info);
        }));
    }

    if let Some(result) = app::git_editor_helper() {
        return result;
    }

    // SDK owns its complete argument tail, including help/version-like tokens.
    // Dispatch before the global all-args scan, config migration, catalogue refresh,
    // launcher rewriting, or terminal initialization. Stdout belongs to the protocol.
    if let Some(command) = cli_sdk::parse(std::env::args()) {
        return match command {
            cli_sdk::SdkCli::Serve => {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()?;
                let result = runtime.block_on(crate::app::runtime::sdk::serve());
                // Tokio stdin may have an uncancellable blocking read pending.
                // Detach must not wait for the parent to write another line.
                runtime.shutdown_timeout(std::time::Duration::from_millis(250));
                result
            }
            cli_sdk::SdkCli::Help => std::process::exit(cli_sdk::print_help()),
            cli_sdk::SdkCli::Usage(error) => {
                std::process::exit(cli_sdk::print_usage(&error));
            }
        };
    }

    // --- short-circuit: `--version`/`-V`/`--help`/`-h` (#75) ---
    // Must run BEFORE any side effect (legacy-dir migration, catalogue overlay init,
    // daemon spawn) — these just print and exit, they must not touch disk or state.
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--version" | "-V" => std::process::exit(cli::print_version()),
            "--help" | "-h" => std::process::exit(cli::print_help()),
            _ => {}
        }
    }

    // Migrate legacy config dir (~/.simple-coder -> ~/.koma) before anything
    // reads base_dir(), so every entry path (TUI, --internet-fullmode-install,
    // --resume) sees the migrated directory.
    model::store::migrate_legacy_dir();

    // Seed the catalogue overlay (reasoning/pricing metadata for non-OpenRouter
    // providers) and kick off its non-blocking background refresh. Runs here,
    // before the CLI subcommand fork, so both `koma` (TUI/daemon) and `koma gui`
    // (which execs a bare `koma` client) hit it exactly once at startup.
    service::catalogue_overlay::init();

    let args = app::launcher::args_for_launch(std::env::args().collect());
    let mut opts = cli::parse(args);

    // --- short-circuit: `koma mcp …` (no TUI, no daemon) ---
    // First of all, so flags inside a server command (`-- npx srv --daemon`) cannot
    // select another mode.
    if let Some(cmd) = opts.mcp.take() {
        std::process::exit(app::run_mcp_cli(cmd));
    }

    // --- short-circuit: unknown positional verb (typo) → help, no TUI ---
    // e.g. `koma docker` instead of `doctor`. Must not mint a session / spawn a daemon.
    if let Some(cmd) = opts.unknown_command.as_deref() {
        std::process::exit(cli::print_unknown_command(cmd));
    }

    // --- short-circuit: `koma daemon <verb>` management CLI (no TUI) ---
    // Mirrors how the provisioner / self-test flags short-circuit BEFORE the TUI, but
    // this is a positional SUBCOMMAND (status/kill/restart/clean) — the operator
    // control surface for the headless daemon (#118). It must work even when the TUI
    // can't start, so it runs first and exits the process directly. A bare/unknown verb
    // (`DaemonCli::Usage`) prints usage and exits non-zero. The default launch path is
    // unchanged — `daemon` is the only token that diverts here.
    if let Some(sub) = opts.subcommand {
        match sub {
            cli::DaemonCli::Run(verb) => {
                return match app::run_daemon_subcommand(verb, opts.session.as_deref()) {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        eprintln!("error: {e:#}");
                        std::process::exit(1);
                    }
                };
            }
            cli::DaemonCli::Usage => {
                std::process::exit(app::print_daemon_usage());
            }
        }
    }

    // --- short-circuit: `koma ext install --dev <path>` (no TUI, no daemon) ---
    // Pre-daemon, offline sideload: verify+unpack an unsigned local zip/dir straight
    // into `~/.koma/extensions/<id>/` and the config registry. Mirrors the `daemon`
    // subcommand short-circuit above — must work even when the TUI can't start.
    if let Some(sub) = opts.ext.clone() {
        return match sub {
            cli::ExtCli::InstallDev(path) => match app::run_ext_install_dev(&path) {
                Ok(()) => Ok(()),
                Err(e) => {
                    eprintln!("error: {e:#}");
                    std::process::exit(1);
                }
            },
            cli::ExtCli::Usage => {
                std::process::exit(app::print_ext_usage());
            }
        };
    }

    // --- short-circuit: `koma doctor [-v|--verbose]` readiness report (no TUI) ---
    // Strictly read-only — never spawns/restarts/installs/kills anything. Runs before
    // the legacy-daemon migration below since doctor must reflect the pre-migration
    // on-disk state, and it needs no daemon/session of its own.
    if opts.doctor {
        std::process::exit(app::run_doctor(opts.doctor_verbose));
    }

    // --- short-circuit: `koma lsp <status|install|uninstall>` (no TUI) ---
    // Provisions / reports language servers under `~/.koma/lsp/`. Must work even
    // when the TUI can't start; install uses blocking HTTP so it stays off any
    // tokio runtime (this path never enters one).
    if let Some(cmd) = opts.lsp {
        std::process::exit(lsp::run_cli(cmd));
    }

    // --- short-circuit: `koma room …` read-only secure-room views (no TUI, no daemon) ---
    if let Some(cmd) = opts.room {
        std::process::exit(room::cli::run(cmd));
    }

    // --- short-circuit: `koma run` headless one-shot (default session-daemon) ---
    // Mint/attach a session-daemon, SubmitInput, optional --once wait. Never standalone.
    if let Some(run) = opts.run.clone() {
        std::process::exit(app::run_headless(run));
    }

    // --- short-circuit: `koma sessions --json` — list live sessions (no TUI) ---
    if opts.sessions {
        let code = run_sessions_json();
        std::process::exit(code);
    }

    // --- short-circuit: `koma launcher-install` — desktop entry / app bundle ---
    // install.sh calls this after the binary is on disk. Icons are embedded, so
    // the app list does not depend on a second download. Before daemon migration
    // so placing a shortcut does not signal a running daemon.
    if opts.launcher_install {
        return match app::launcher::install() {
            Ok(installed) => {
                println!("Koma is in the app list: {}", installed.location.display());
                Ok(())
            }
            Err(e) => {
                eprintln!("koma launcher-install failed: {e:#}");
                std::process::exit(1);
            }
        };
    }

    // --- upgrade migration: reap any pre-0.2.0 global daemon on first 0.2.0 launch ---
    // The old 0.1.x daemon bound a bare `<base_dir>/daemon.sock`. 0.2.0 never creates
    // that path; its presence means a pre-0.2.0 orphan is still running. We SIGTERM it
    // here (best-effort) so it releases any session write-locks it holds and vacates disk.
    // Skip in the daemon/mcp-daemon children — they are spawned AFTER this migration runs
    // in the parent, and a child re-running migrate would be a no-op race anyway.
    if !opts.daemon
        && !opts.mcp_daemon
        && !opts.oauth_daemon
        && !opts.server
        && !opts.remote_fs
        && !opts.remote_git
        && !opts.remote_usage
    {
        #[cfg(feature = "linker")]
        if !opts.linker_daemon && !opts.remote_linker {
            app::migrate_legacy_daemon();
        }
        #[cfg(not(feature = "linker"))]
        app::migrate_legacy_daemon();
    }

    // --- short-circuit: `koma update` — stop daemon + run installer (no TUI) ---
    if opts.update {
        return match crate::app::run_update() {
            Ok(()) => Ok(()),
            Err(e) => {
                eprintln!("koma update failed: {e}");
                std::process::exit(1);
            }
        };
    }

    // --- short-circuit: provisioner modes (no TUI) ---

    if opts.internet_fullmode_install {
        return match internet::install(opts.force) {
            Ok(()) => Ok(()),
            Err(e) => {
                eprintln!("error: {e:#}");
                std::process::exit(1);
            }
        };
    }

    if opts.internet_fullmode_uninstall {
        return match internet::uninstall() {
            Ok(()) => Ok(()),
            Err(e) => {
                eprintln!("error: {e:#}");
                std::process::exit(1);
            }
        };
    }

    // --- short-circuit: IPC transport self-test (no TUI) ---
    // Exercises frame.rs + server.rs + client.rs end-to-end; never returns
    // (always exits the process with OK/FAIL status).
    if opts.ipc_selftest {
        ipc::selftest::run();
    }

    // --- short-circuit: END-TO-END daemon self-test (no TUI) ---
    // Drives the full stage-5 stack (bind + accept loop + per-client tasks + the
    // real daemon_loop hub) over a real socket: a client attaches, submits, sees
    // the resulting delta, then quits the daemon. Never returns (OK/FAIL exit).
    if let Some(kind) = opts.kind.as_deref() {
        if kind != "secure" && kind != "ultra" {
            eprintln!("error: unknown daemon kind '{kind}'");
            std::process::exit(1);
        }
    }

    if opts.daemon_selftest {
        if opts.kind.as_deref() == Some("secure") {
            return room::daemon::run_secure_daemon(opts);
        }
        if opts.kind.as_deref() == Some("ultra") {
            return room::daemon::run_ultra_daemon(opts);
        }
        app::run_daemon_selftest();
    }

    // --- headless path: run the GLOBAL MCP daemon (no TUI) ---
    // A singleton process that owns every configured MCP server connection so
    // session-daemons proxy to it (`~/.koma/mcp.sock`) instead of each spawning their
    // own copies of a heavyweight server (e.g. `serena`). No `--session`; it is not
    // keyed to any session. Persists until signalled. Checked BEFORE `--daemon` so a
    // stray combination can't accidentally take the session-daemon branch.
    if opts.mcp_daemon {
        return app::run_mcp_daemon(opts);
    }

    // --- headless path: run the OAuth keep-alive daemon (no TUI) ---
    // A singleton process that proactively refreshes every configured OAuth token.
    if opts.oauth_daemon {
        return app::run_oauth_daemon(opts);
    }

    // --- headless path: run the GLOBAL linker daemon (no TUI) ---
    // A singleton process that owns an in-memory import graph for every registered
    // project. Session clients query it via IPC for dependency info.
    #[cfg(feature = "linker")]
    if opts.linker_daemon {
        return app::run_linker_daemon(opts);
    }

    // --- desktop GUI path: feature-gated wry + xterm.js client ---
    // `koma gui` and `koma gui remote user@host --session <id>` both land here.
    // Checked BEFORE bare `remote` so a second-window GUI attach is not diverted
    // into the TUI remote client.
    #[cfg(feature = "gui")]
    if opts.gui {
        return app::run_gui(opts);
    }
    #[cfg(not(feature = "gui"))]
    if opts.gui {
        eprintln!(
            "koma was built without the `gui` feature. Rebuild with: cargo build --features gui"
        );
        std::process::exit(1);
    }

    // --- remote development: saved-host picker or direct target ---
    if opts.remote_picker {
        return open_standalone(opts);
    }
    if opts.remote_target.is_some() {
        let mut opts = opts;
        opts.remote_entry = true;
        return open_client(opts);
    }
    // Speaks the IPC protocol over stdin/stdout instead of a unix socket.
    // Checked BEFORE `--daemon` since `server` is a distinct mode.
    if opts.server {
        return app::run_server(opts);
    }
    // Panel thin clients for remote GUI (stdio, private protocols — not session IPC).
    // Spawned over SSH by the local host beside `koma server`.
    if opts.remote_fs {
        return app::run_remote_fs(opts);
    }
    if opts.remote_git {
        return app::run_remote_git(opts);
    }
    if opts.remote_usage {
        return model::usage::reader::run();
    }
    #[cfg(feature = "linker")]
    if opts.remote_linker {
        return app::run_remote_linker(opts);
    }

    // --- headless path: run the koma-daemon event loop (no TUI) ---
    // Owns the agent runtime with no terminal; a TUI attaches as a thin client via
    // `--attach`. Stays in this branch (loops forever) until QuitDaemon / Ctrl-C.
    if opts.daemon {
        if opts.kind.as_deref() == Some("secure") {
            return room::daemon::run_secure_daemon(opts);
        }
        if opts.kind.as_deref() == Some("ultra") {
            return room::daemon::run_ultra_daemon(opts);
        }
        return app::run_daemon(opts);
    }
    if let Some(kind @ ("secure" | "ultra")) = opts.kind.as_deref() {
        eprintln!("error: --kind {kind} requires --daemon");
        std::process::exit(1);
    }

    // --- explicit thin-client path: attach to an ALREADY-running daemon ---
    // Daemon-per-session: connects to the keyed socket `run/<id>.sock` of the session
    // named by `--session <id>` (REQUIRED here — there is no longer a single global
    // socket to default to), renders that daemon's foreground session from streamed
    // snapshots/deltas, and forwards input. Detaching (Ctrl-C) leaves the daemon running.
    // Unlike the default path below, `--attach` does NOT spawn a daemon: a missing daemon
    // (or a missing `--session`) surfaces as an error (the operator asked to attach to one
    // that should already exist).
    if opts.attach {
        return open_client(opts);
    }

    // --- escape hatch: force the OLD standalone local TUI (`--local`) ---
    // The fully-standalone single-process TUI that owns its own session runtime — the
    // way `koma` launched before the daemon-by-default flip (Stage 7). GUARDED: if a
    // daemon is ALREADY alive (bind-as-oracle probe), refuse, because a local TUI is a
    // SECOND writer against the same on-disk sessions/locks and dual-PID ownership
    // corrupts the locks. Direct the user to attach (plain `koma`) or kill the daemon
    // first, and exit non-zero. With no daemon up, run the standalone TUI normally.
    if opts.local {
        if !opts.legacy_tui {
            return app::run_term_preview(app::TermStart::Hub);
        }
        if app::any_daemon_alive() {
            eprintln!(
                "error: a koma daemon is running; use `koma legacy` to attach to it, \
                 or `koma daemon kill` first (refusing to run a standalone local TUI \
                 against a live daemon — it would corrupt the session locks)"
            );
            std::process::exit(1);
        }
        return app::run(opts);
    }

    // --- DEFAULT: ensure a daemon is running, then attach as a thin client ---
    // This is THE daemon-by-default launch: `koma` with no flags first guarantees a
    // daemon is accepting (connect if one is up, else spawn a DETACHED `koma --daemon`
    // and poll-connect until it accepts — the Stage-13 spawn-or-attach machinery), then
    // hands off to the SAME thin client `--attach` uses (`client_run` opens its own
    // connection to the now-live daemon and renders its foreground session).
    //
    // NO AUTO-FALLBACK TO LOCAL: if the daemon can't be spawned/connected, surface a
    // CLEAR error and exit — never silently drop into a standalone local TUI. A local
    // TUI here would be a second writer against the daemon's sessions (the dual-writer
    // corruption trap); `--local` is the explicit, guarded opt-in for standalone mode.
    //
    // Creds note: a freshly-spawned daemon whose session has no api_key sits in KeyInput
    // mode, which the client now renders (#122) — the user enters creds via the client,
    // forwarded to the daemon. So a first-ever `koma` (no prior creds) reaches a usable
    // KeyInput screen through the client, not a crash.
    //
    // Daemon-per-session: a fresh `koma` MINTS a new session UUID on the CLIENT side,
    // spawns its OWN daemon bound to `run/<id>.sock` via `--daemon --session <id>`, then
    // connects to that same keyed socket. Two `koma` in two terminals mint two different
    // ids → two fully independent daemons. The minted id is always new, so the daemon's
    // create-or-load always takes the CREATE branch here.
    //
    // `--resume` / `koma agents` is DIFFERENT: it opens the CLIENT-SIDE daemon swapper
    // FIRST and spawns/attaches NOTHING up front. We hand control straight to `client_run`
    // WITHOUT minting a session or spawning a daemon — seeing `opts.resume`, it starts in
    // its Swapper state, lists live + on-disk sessions, and only on a pick does it
    // ensure+attach the chosen session's daemon (minting a fresh id only for `[+ new
    // session]`). So a `--resume` launch never creates a stray empty session-daemon.
    if opts.resume {
        return open_client(opts);
    }

    // Bare `koma` is the new terminal. `koma legacy` keeps the spawn-or-attach
    // ratatui client below, including minting a session daemon.
    if !opts.legacy_tui {
        return app::run_term_preview(app::TermStart::Session(None));
    }

    let session_id = uuid::Uuid::new_v4().to_string();
    if let Err(e) = app::ensure_daemon_running(&session_id, false, None) {
        eprintln!("error: could not start the koma daemon: {e:#} — try `koma legacy alone`");
        std::process::exit(1);
    }
    // Hand the minted id to the client so it connects to THIS session's keyed socket.
    opts.session = Some(session_id);
    app::client_run(opts)
}

/// List remote-hub sessions as JSON (machine-readable, for SSH discovery).
///
/// Emits `{ "live": [...], "history": [...] }`:
/// - `live` — daemons currently accepting on sockets
/// - `history` — registry rows minus live ids (cheap: no message_count)
///
/// Laptop clients fill the remote hub HISTORY pane from this. Host reopen stays
/// `koma --resume` / `koma agents` (local hub already uses `list_all_sessions`).
/// Diagnostics go to stderr.
fn run_sessions_json() -> i32 {
    use app::runtime::list_live_sessions;
    use model::session_registry;
    use model::store;

    let statuses = list_live_sessions();
    let live_ids: std::collections::HashSet<&str> =
        statuses.iter().map(|s| s.session_id.as_str()).collect();

    let live: Vec<serde_json::Value> = statuses
        .iter()
        .map(|s| {
            serde_json::json!({
                "session_id": s.session_id,
                "name": s.name,
                "pwd": s.pwd,
                "working": s.working,
                "is_foreground": false
            })
        })
        .collect();

    // Registry-only walk — skip message_count (too expensive over SSH).
    let history: Vec<serde_json::Value> = session_registry::list_all()
        .unwrap_or_else(|_| Vec::new())
        .into_iter()
        .filter(|row| !live_ids.contains(row.uuid.as_str()))
        .map(|row| {
            let updated_at = if row.updated_at < 0 {
                0u64
            } else {
                row.updated_at as u64
            };
            serde_json::json!({
                "session_id": row.uuid,
                "name": row.name,
                "pwd": row.workdir,
                "updated_at": updated_at,
                "dir_label": store::dir_basename(&row.workdir),
            })
        })
        .collect();

    let payload = serde_json::json!({
        "live": live,
        "history": history,
    });

    match serde_json::to_string(&payload) {
        Ok(json) => {
            println!("{json}");
            0
        }
        Err(e) => {
            eprintln!("error: failed to serialize sessions: {e}");
            1
        }
    }
}
