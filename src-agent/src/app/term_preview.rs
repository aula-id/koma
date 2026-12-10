//! New terminal. Spawns the OpenTUI client in `src-term`. `koma` opens a new
//! session. `koma agents` and `koma --resume` open the resume hub. The client
//! starts a session daemon only when a session is opened. `koma legacy` is the
//! ratatui client.

use std::process::{Command, Stdio};

use anyhow::{anyhow, Context, Result};

/// Where the new terminal lands on launch.
pub enum TermStart {
    /// Resume hub. No daemon until a row is opened.
    Hub,
    Remote {
        target: String,
        key: Option<String>,
        port: Option<u16>,
        session: Option<String>,
    },
    /// A session. `None` means the client mints a fresh id.
    Session(Option<String>),
}

/// Client exit code for `/update`: the client has written its session id to
/// `KOMA_UPDATE_FILE` and wants this process to install and reopen it.
const UPDATE_EXIT: i32 = 75;

/// Client exit code when the view is retained past the point a sweep can help.
/// The session id is in `KOMA_UPDATE_FILE`. This process respawns the view.
const RECYCLE_EXIT: i32 = 76;

/// Matches `RECYCLE_GAP_MS` in the terminal client. A second request inside
/// this window is refused so a still-hot view cannot respawn in a loop.
const RECYCLE_GAP_MS: u64 = 600_000;

/// A normal launch may recycle. After one recycle, the next request waits out the gap.
fn recycle_cooled(last_ms: Option<u64>, now_ms: u64, gap_ms: u64) -> bool {
    last_ms
        .map(|at| now_ms.saturating_sub(at) >= gap_ms)
        .unwrap_or(true)
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Spawn the OpenTUI preview and wait until it exits.
///
/// The preview owns the terminal. On Unix it is moved into the foreground
/// process group so Ctrl-C reaches OpenTUI, which restores the screen, instead
/// of killing this process mid-frame.
pub fn run_term_preview(start: TermStart) -> Result<()> {
    let update_file =
        crate::model::store::base_dir()?.join(format!("update-{}.session", std::process::id()));
    // Captured before the installer renames a new binary over this one.
    let exe = std::env::current_exe().ok();
    let mut start = start;
    let mut recycled_at: Option<u64> = None;
    let mut blocked = false;
    loop {
        let code = run_client(&start, &update_file, recycled_at)?;
        if code == Some(UPDATE_EXIT) {
            let session = std::fs::read_to_string(&update_file).unwrap_or_default();
            let _ = std::fs::remove_file(&update_file);
            return update_and_reopen(exe, session.trim());
        }
        if code == Some(RECYCLE_EXIT) {
            let session = std::fs::read_to_string(&update_file).unwrap_or_default();
            let _ = std::fs::remove_file(&update_file);
            let session = session.trim();
            if session.is_empty() {
                anyhow::bail!("the terminal asked to recycle without a session");
            }
            let now = unix_ms();
            if blocked || !recycle_cooled(recycled_at, now, RECYCLE_GAP_MS) {
                // The view asked again inside the quiet gap. Respawn once, disarmed,
                // and leave if that process asks too.
                if blocked {
                    eprintln!("koma: terminal recycle repeated inside the quiet gap; the session daemon is still running");
                    return Ok(());
                }
                blocked = true;
            }
            recycled_at = Some(now);
            start = TermStart::Session(Some(session.to_string()));
            continue;
        }
        match code {
            Some(0) => return Ok(()),
            Some(code) => std::process::exit(code),
            None => std::process::exit(1),
        }
    }
}

/// Install the latest release on this terminal, then replace this process with
/// the new binary attached to `session`. A failed install reopens the session on
/// the current binary once the user has read the error.
#[cfg(not(windows))]
fn update_and_reopen(exe: Option<std::path::PathBuf>, session: &str) -> Result<()> {
    use std::os::unix::process::CommandExt;

    let exe = exe.ok_or_else(|| anyhow!("cannot locate the koma binary to reopen"))?;
    if let Err(e) = super::update::install_latest(exe.parent()) {
        eprintln!("koma update failed: {e:#}");
        if session.is_empty() {
            std::process::exit(1);
        }
        eprintln!("Press Enter to return to your session.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
    let mut cmd = Command::new(&exe);
    if !session.is_empty() {
        cmd.args(["--attach", "--session", session]);
    }
    Err(anyhow!("failed to reopen koma: {}", cmd.exec()))
}

/// Windows cannot replace a running executable, so this runs the MSI flow
/// (which stops the daemons) and leaves reopening to the user.
#[cfg(windows)]
fn update_and_reopen(_exe: Option<std::path::PathBuf>, _session: &str) -> Result<()> {
    super::run_update()
}

/// JavaScriptCore options the launcher sets for the client only. FTL and the
/// wasm OMG tier leave tens of MB of transient allocations in Bun's allocator and
/// burn CPU on compiler threads. The release self-test runs with the same list, so
/// a runtime that renames an option fails the gate (Bun exits 1 on unknown names).
pub(crate) const CLIENT_JSC_ENV: [(&str, &str); 5] = [
    ("BUN_JSC_useFTLJIT", "0"),
    ("BUN_JSC_useOMGJIT", "0"),
    ("BUN_JSC_numberOfDFGCompilerThreads", "1"),
    ("BUN_JSC_numberOfBaselineCompilerThreads", "1"),
    ("BUN_JSC_numberOfWasmCompilerThreads", "1"),
];

/// Environment the launcher forces on the client. `KOMA_PARENT_NODE_ENV` is
/// always set; empty means the parent had no NODE_ENV. A JSC option the user
/// already set keeps the user's value. `KOMA_CLIENT_ONLY_ENV` lists the names the
/// launcher added itself (empty when none), so the client strips only those from
/// its children.
fn client_env(parent: &dyn Fn(&str) -> Option<String>) -> Vec<(&'static str, String)> {
    let mut env = Vec::new();
    let mut added = Vec::new();
    for (name, value) in CLIENT_JSC_ENV {
        if parent(name).is_none() {
            env.push((name, value.to_string()));
            added.push(name);
        }
    }
    env.push(("KOMA_CLIENT_ONLY_ENV", added.join(",")));
    env.push(("NODE_ENV", "production".to_string()));
    env.push(("KOMA_PARENT_NODE_ENV", parent("NODE_ENV").unwrap_or_default()));
    env
}

/// Run the client until it exits. `None` means it was killed by a signal.
/// `recycled_at` is set when this view replaces one that could not return memory.
fn run_client(
    start: &TermStart,
    update_file: &std::path::Path,
    recycled_at: Option<u64>,
) -> Result<Option<i32>> {
    let launch = super::term_bundle::prepare().context(
        "the new terminal could not be prepared on this machine.\n  \
         Use `koma legacy` to open the legacy terminal.",
    )?;
    let term_dir = launch.dir;
    let bun = launch.bun;

    let mut cmd = Command::new(&bun);
    // Absolute entry so the client keeps the user's working directory.
    // A new session is bucketed from that directory, not from src-term.
    cmd.arg(term_dir.join("src/index.tsx"))
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    // The client shells out to this binary for `sessions --json` and
    // `--daemon --session`. `current_exe` stays correct if the binary was renamed.
    if let Ok(exe) = std::env::current_exe() {
        cmd.env("KOMA_BIN", exe);
    }
    // JSC options (see CLIENT_JSC_ENV): no FTL or wasm OMG, one compiler thread per
    // tier. The client removes the ones set here from its children's environment
    // (KOMA_CLIENT_ONLY_ENV), so the user's own bun commands never see them.
    // NODE_ENV=production: React's dev build retains a performance.measure entry
    // per re-render, natively and without bound. Setting it inside the app is too
    // late. The client restores the parent's value for every child it spawns
    // (src-term/src/child-env.ts). `bun test` and the packaging self-test keep
    // the dev build.
    cmd.envs(client_env(&|k| std::env::var(k).ok()));
    // Hello.version is this fingerprint. The client restarts a session daemon
    // that was built from an older binary, which would reject ReplaceInput.
    cmd.env("KOMA_DATA_DIR", crate::model::store::base_dir()?);
    cmd.env("KOMA_BUILD", crate::model::store::build_fingerprint());
    cmd.env("KOMA_VERSION", crate::model::store::current_version());
    cmd.env("KOMA_UPDATE_FILE", update_file);
    if let Some(at) = recycled_at {
        cmd.env("KOMA_RECYCLED_AT", at.to_string());
    }
    match start {
        TermStart::Remote {
            target,
            key,
            port,
            session,
        } => {
            let mut parsed = crate::remote::parse_target(target)?;
            if let Some(port) = port {
                parsed.port = Some(*port);
            }
            let target = match parsed.port {
                Some(port) => format!("{}@{}:{}", parsed.user, parsed.host, port),
                None => format!("{}@{}", parsed.user, parsed.host),
            };
            cmd.env("KOMA_REMOTE",serde_json::to_string(&serde_json::json!({"target":target,"key":key,"newSession":false,"sessionId":session,"hostId":null}))?);
        }
        TermStart::Hub => {
            cmd.env("KOMA_START", "hub");
        }
        TermStart::Session(id) => {
            cmd.env("KOMA_START", "session");
            if let Some(id) = id {
                cmd.env("KOMA_SESSION", id);
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to start {}", bun.display()))?;

    #[cfg(unix)]
    let _foreground = ForegroundGuard::handoff(child.id());
    // Ctrl+C is delivered to the foreground job. If this parent is still in
    // that group, the default action kills it and the hub vanishes before the
    // client can open the quit screen. Ignore it here; the client handles it.
    #[cfg(unix)]
    let _interrupt = InterruptGuard::ignore();
    // A resize signal often hits this parent, not the client. Forward it so
    // the client sees the real width and can replace the UI under 50 columns.
    #[cfg(unix)]
    let _winch = WinchGuard::forward(child.id());

    let status = child
        .wait()
        .context("the new terminal stopped before it could exit")?;
    Ok(status.code())
}

#[cfg(unix)]
static TERM_CHILD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

#[cfg(unix)]
extern "C" fn forward_winch(_: libc::c_int) {
    let pid = TERM_CHILD.load(std::sync::atomic::Ordering::Relaxed);
    if pid > 0 {
        unsafe {
            libc::kill(pid, libc::SIGWINCH);
        }
    }
}

/// Forwards SIGWINCH to the terminal client.
#[cfg(unix)]
struct WinchGuard;

#[cfg(unix)]
impl WinchGuard {
    fn forward(pid: u32) -> Self {
        TERM_CHILD.store(pid as i32, std::sync::atomic::Ordering::Relaxed);
        unsafe {
            libc::signal(
                libc::SIGWINCH,
                forward_winch as *const () as libc::sighandler_t,
            );
        }
        Self
    }
}

#[cfg(unix)]
impl Drop for WinchGuard {
    fn drop(&mut self) {
        TERM_CHILD.store(0, std::sync::atomic::Ordering::Relaxed);
        unsafe {
            libc::signal(libc::SIGWINCH, libc::SIG_DFL);
        }
    }
}

/// Ignores SIGINT and SIGQUIT in this process while the client is running.
#[cfg(unix)]
struct InterruptGuard;

#[cfg(unix)]
impl InterruptGuard {
    fn ignore() -> Self {
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_IGN);
            libc::signal(libc::SIGQUIT, libc::SIG_IGN);
        }
        Self
    }
}

#[cfg(unix)]
impl Drop for InterruptGuard {
    fn drop(&mut self) {
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            libc::signal(libc::SIGQUIT, libc::SIG_DFL);
        }
    }
}

/// Puts the preview in the foreground while it runs, then hands the terminal back.
#[cfg(unix)]
struct ForegroundGuard {
    previous: libc::pid_t,
    active: bool,
}

#[cfg(unix)]
impl ForegroundGuard {
    fn handoff(child: u32) -> Self {
        let previous = unsafe { libc::getpgrp() };
        let tty = unsafe { libc::isatty(libc::STDIN_FILENO) } == 1;
        if !tty {
            return Self {
                previous,
                active: false,
            };
        }
        unsafe {
            libc::signal(libc::SIGTTOU, libc::SIG_IGN);
            libc::tcsetpgrp(libc::STDIN_FILENO, child as libc::pid_t);
        }
        Self {
            previous,
            active: true,
        }
    }
}

#[cfg(unix)]
impl Drop for ForegroundGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        unsafe {
            libc::tcsetpgrp(libc::STDIN_FILENO, self.previous);
            libc::signal(libc::SIGTTOU, libc::SIG_DFL);
        }
    }
}

/// SSH into a saved host, then return so the OpenTUI client can resume.
///
/// Invoked as `koma term-remote --target user@host`. The password never appears
/// on the command line; the existing TUI auth modal asks when a key is not enough.
pub fn run_term_remote() -> Result<()> {
    let mut target_str = None;
    let mut key = None;
    let mut session_id = None;
    let mut host_id = None;
    let mut new_session = false;
    let mut args = std::env::args().skip(2);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--target" => target_str = args.next(),
            "--key" => key = blank_to_none(args.next()),
            "--session" => session_id = blank_to_none(args.next()),
            "--host" => host_id = blank_to_none(args.next()),
            "--new" => new_session = true,
            other => anyhow::bail!("unknown term-remote argument: {other}"),
        }
    }
    let target_str = target_str.ok_or_else(|| anyhow!("term-remote requires --target"))?;
    let mut parsed = crate::remote::parse_target(&target_str)?;
    if let Some(ref path) = key {
        parsed.key = Some(path.clone());
    }
    let host = host_id.or_else(|| {
        crate::remote::secrets::host_id_for_address(&parsed.user, &parsed.host, parsed.port)
    });
    crate::remote::term_helper::run(parsed, host, session_id, new_session)
}

fn blank_to_none(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::{client_env, CLIENT_JSC_ENV};

    fn none(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn client_env_forces_production_and_records_missing_parent() {
        let env = client_env(&none);
        assert!(env.contains(&("NODE_ENV", "production".to_string())));
        assert!(env.contains(&("KOMA_PARENT_NODE_ENV", String::new())));
    }

    #[test]
    fn client_env_records_parent_value() {
        let env = client_env(&|k| (k == "NODE_ENV").then(|| "test".to_string()));
        assert!(env.contains(&("KOMA_PARENT_NODE_ENV", "test".to_string())));
        assert!(env.contains(&("NODE_ENV", "production".to_string())));
    }

    #[test]
    fn client_env_sets_and_lists_all_jsc_options() {
        let env = client_env(&none);
        let names: Vec<&str> = CLIENT_JSC_ENV.iter().map(|(n, _)| *n).collect();
        assert_eq!(names.len(), 5);
        for (name, value) in CLIENT_JSC_ENV {
            assert!(env.contains(&(name, value.to_string())), "{name}");
        }
        assert!(env.contains(&("KOMA_CLIENT_ONLY_ENV", names.join(","))));
    }

    #[test]
    fn client_env_keeps_a_user_jsc_option() {
        let env = client_env(&|k| (k == "BUN_JSC_useFTLJIT").then(|| "1".to_string()));
        assert!(!env.iter().any(|(n, _)| *n == "BUN_JSC_useFTLJIT"));
        let (_, listed) = env.iter().find(|(n, _)| *n == "KOMA_CLIENT_ONLY_ENV").unwrap();
        assert!(!listed.contains("useFTLJIT"));
        assert!(listed.contains("BUN_JSC_useOMGJIT"));
    }
    use super::recycle_cooled;

    #[test]
    fn a_recycle_blocks_a_second_until_the_gap() {
        assert!(recycle_cooled(None, 1_000, 600_000));
        assert!(!recycle_cooled(Some(1_000), 1_000 + 599_000, 600_000));
        assert!(recycle_cooled(Some(1_000), 1_000 + 600_000, 600_000));
    }
}
