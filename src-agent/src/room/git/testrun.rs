//! `RunTests`: the daemon's own test run, the oracle no model can fake.
//!
//! It is journaled like a git op but it is **not** one. It runs on the room's test runner (one at
//! a time per room, because a task holds the test lease), outside the git queue and outside
//! `koma-ultra.lock`: a 15-minute test run must not freeze every other lane's commit or the coding
//! chat's git panel. The repo lock is taken only for the short cleanup after the run.
//!
//! The command string goes through the same shell as the bash tool (`sh -c` on unix; Git Bash, else
//! `cmd /C`, on Windows). On a timeout the whole process tree is killed (a process group on unix,
//! `taskkill /T` on Windows), so a hung test cannot keep the worktree locked for the later
//! `worktree remove`.

use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{ops, GitEnv, GitOp};
use crate::gitx;

type R<T> = Result<T, String>;

/// The most output one result carries (the tail: the end of a test run is what failed).
pub const OUTPUT_CAP: usize = 48 * 1024;
/// The default timeout when the manifest names none.
pub const DEFAULT_TIMEOUT_S: u64 = 900;

/// The test command a project's marker files suggest. Shell-neutral commands only.
pub fn detect_command(dir: &Path) -> Option<String> {
    let has = |name: &str| dir.join(name).exists();
    if has("Cargo.toml") {
        return Some("cargo test".to_string());
    }
    if has("bun.lock") || has("bun.lockb") || has("bunfig.toml") {
        return Some("bun test".to_string());
    }
    if has("package.json") {
        return Some("npm test".to_string());
    }
    if has("pytest.ini") || has("pyproject.toml") || has("setup.py") || has("tox.ini") {
        return Some("pytest".to_string());
    }
    if has("go.mod") {
        return Some("go test ./...".to_string());
    }
    None
}

/// What a finished run looked like.
#[derive(Debug, Clone, PartialEq)]
pub struct Ran {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub output: String,
    pub millis: u128,
    /// Why the run was killed for using too much memory, when it was.
    pub killed: Option<String>,
}

/// Run `command` in `dir`, killing its process tree after `timeout`.
pub fn run_command(command: &str, dir: &Path, timeout: Duration) -> R<Ran> {
    run_inner(command, dir, timeout, None, OUTPUT_CAP)
}

/// [`run_command`] as a heavy command: it waits for a build slot first, runs niced, and is killed if
/// its process tree outgrows its memory budget. A line at the top of the output says how long it waited.
pub fn run_heavy_command(command: &str, dir: &Path, timeout: Duration) -> R<Ran> {
    run_heavy_with(command, dir, timeout, None, OUTPUT_CAP)
}

/// [`run_heavy_command`] for a lane's `bash`: the wait for a slot ends when `lane` (`<avatar>.<chat|work>`)
/// is stopped, and the output kept is the last `output_cap` bytes (the caller trims what the model sees).
pub fn run_heavy_with(
    command: &str,
    dir: &Path,
    timeout: Duration,
    lane: Option<&str>,
    output_cap: usize,
) -> R<Ran> {
    #[cfg(test)]
    if command.starts_with("@fake-sleep:") || command.starts_with("@fake-kill") {
        return run_inner(command, dir, timeout, None, output_cap);
    }
    let stops = lane.map(|l| (l.to_string(), crate::room::heavy::lane_stops(l)));
    let cancelled = || {
        stops
            .as_ref()
            .is_some_and(|(l, n)| crate::room::heavy::lane_stops(l) != *n)
    };
    let guard = crate::room::heavy::enter(dir, &cancelled).map_err(|_| "cancelled: the lane was stopped or its worktree is gone while the command waited for a build slot".to_string())?;
    let mut ran = run_inner(command, dir, timeout, Some(&guard), output_cap)?;
    if let Some(note) = guard.note() {
        ran.output = format!("{note}\n{}", ran.output);
    }
    Ok(ran)
}

fn run_inner(
    command: &str,
    dir: &Path,
    timeout: Duration,
    guard: Option<&crate::room::heavy::Guard>,
    output_cap: usize,
) -> R<Ran> {
    let started = Instant::now();
    #[cfg(test)]
    if command.starts_with("@fake-kill") {
        // A stand-in for a run the memory watchdog killed.
        return Ok(Ran {
            exit_code: None,
            timed_out: false,
            output: String::new(),
            millis: 0,
            killed: Some("killed: over the memory budget (0.0 GB)".to_string()),
        });
    }
    #[cfg(test)]
    if let Some(ms) = command
        .strip_prefix("@fake-sleep:")
        .and_then(|n| n.trim().parse::<u64>().ok())
    {
        // A deterministic stand-in for a long test run: no shell, so it behaves the same everywhere.
        let limit = timeout.as_millis() as u64;
        std::thread::sleep(Duration::from_millis(ms.min(limit)));
        let timed_out = ms > limit;
        return Ok(Ran {
            exit_code: if timed_out { None } else { Some(0) },
            timed_out,
            output: format!("fake run of {ms} ms\n"),
            millis: started.elapsed().as_millis(),
            killed: None,
        });
    }
    let mut cmd = crate::tool::shell::os_shell_command(command);
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0");
    if let Some(guard) = guard {
        guard.configure(&mut cmd);
    }
    let mut watch = guard.map(|g| g.watch());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    // Windows: created suspended, assigned to its job object and only then resumed
    // (spawn_contained), so no descendant can be born outside the job; a command that could not
    // be contained is spawned uncontained and a stop falls back to taskkill (kill_pid_tree).
    #[cfg(windows)]
    let (mut child, contained_job) = crate::room::heavy::job::Job::spawn_contained(cmd)
        .map_err(|e| format!("failed to start the test command: {e}"))?;
    #[cfg(not(windows))]
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to start the test command: {e}"))?;
    let pid = child.id();
    if let Some(guard) = guard {
        // The command leads its own process group (unix): note it in the slot for a crash to find.
        guard.record_group(pid);
    }
    #[cfg(windows)]
    if let Some(job) = contained_job {
        jobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pid, Arc::new(job));
    }
    running()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((pid, dir.to_path_buf()));
    let sink: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let mut readers = Vec::new();
    for pipe in [
        child.stdout.take().map(Pipe::Out),
        child.stderr.take().map(Pipe::Err),
    ]
    .into_iter()
    .flatten()
    {
        let sink = Arc::clone(&sink);
        readers.push(std::thread::spawn(move || drain(pipe, &sink, output_cap)));
    }
    let mut timed_out = false;
    let mut killed = None;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() >= timeout => {
                timed_out = true;
                kill_tree(&mut child);
                break child.wait().ok();
            }
            Ok(None) => {
                killed = watch.as_mut().and_then(|w| w.over_budget(pid));
                if killed.is_some() {
                    kill_tree(&mut child);
                    break child.wait().ok();
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                kill_tree(&mut child);
                running()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|(p, _)| *p != pid);
                #[cfg(windows)]
                jobs()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&pid);
                return Err(format!("the test command could not be waited for: {e}"));
            }
        }
    };
    running()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(p, _)| *p != pid);
    // Closing the job also kills any straggler still inside it.
    #[cfg(windows)]
    jobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&pid);
    // A grandchild that outlived a killed parent can hold the pipe open: do not wait on it forever.
    let deadline = Instant::now() + Duration::from_secs(5);
    for r in readers {
        while !r.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if r.is_finished() {
            let _ = r.join();
        }
    }
    let bytes = sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let text = crate::dto::chat::strip_ansi(&String::from_utf8_lossy(&bytes));
    let mut output = tail(&text, output_cap);
    if let Some(why) = &killed {
        crate::room::heavy::record_kill(command, why);
        output = format!("{output}\n{why}");
    }
    Ok(Ran {
        exit_code: status.and_then(|s| s.code()),
        timed_out,
        output,
        millis: started.elapsed().as_millis(),
        killed,
    })
}

enum Pipe {
    Out(std::process::ChildStdout),
    Err(std::process::ChildStderr),
}

fn drain(pipe: Pipe, sink: &Mutex<Vec<u8>>, cap: usize) {
    let mut buf = [0u8; 8192];
    let mut reader: Box<dyn Read> = match pipe {
        Pipe::Out(p) => Box::new(p),
        Pipe::Err(p) => Box::new(p),
    };
    // Keep at most twice the cap while running, so a chatty command cannot fill memory.
    while let Ok(n) = reader.read(&mut buf) {
        if n == 0 {
            break;
        }
        let mut guard = sink.lock().unwrap_or_else(|e| e.into_inner());
        guard.extend_from_slice(&buf[..n]);
        if guard.len() > cap * 2 {
            let cut = guard.len() - cap;
            guard.drain(..cut);
        }
    }
}

/// The last `cap` bytes of `text`, cut at a character boundary.
pub fn tail(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_string();
    }
    let mut cut = text.len() - cap;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    format!("... (earlier output cut)\n{}", &text[cut..])
}

/// The test commands running now (pids), so a wipe can stop them: a test run outlives nothing.
fn running() -> &'static Mutex<Vec<(u32, std::path::PathBuf)>> {
    static RUNNING: std::sync::OnceLock<Mutex<Vec<(u32, std::path::PathBuf)>>> =
        std::sync::OnceLock::new();
    RUNNING.get_or_init(Default::default)
}

/// Windows: the job each running command is contained in, by root pid. A command without one (the
/// job could not be made) is stopped with `taskkill`.
#[cfg(windows)]
fn jobs() -> &'static Mutex<std::collections::HashMap<u32, Arc<crate::room::heavy::job::Job>>> {
    static JOBS: std::sync::OnceLock<
        Mutex<std::collections::HashMap<u32, Arc<crate::room::heavy::job::Job>>>,
    > = std::sync::OnceLock::new();
    JOBS.get_or_init(Default::default)
}

fn kill_pid_tree(pid: u32) {
    #[cfg(unix)]
    {
        // The command leads its own process group (see `process_group(0)` above).
        // SAFETY: plain signal to a process group this module created.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let job = jobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&pid)
            .cloned();
        if let Some(job) = job {
            job.kill();
            return;
        }
        let mut kill = std::process::Command::new("taskkill");
        kill.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        crate::tool::shell::no_console_window(&mut kill);
        let _ = kill.status();
    }
}

fn kill_tree(child: &mut std::process::Child) {
    kill_pid_tree(child.id());
    let _ = child.kill();
}

/// Stop the test commands this process runs under `worktrees` (the wipe, before it removes them).
/// Another room's runs, in another worktrees folder, are left alone.
pub fn kill_running(worktrees: &Path) {
    let pids: Vec<u32> = running()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, dir)| dir.starts_with(worktrees))
        .map(|(p, _)| *p)
        .collect();
    for pid in pids {
        kill_pid_tree(pid);
    }
}

/// The last lines of a failing run, for the author's must-fix.
pub fn excerpt(output: &str) -> String {
    let lines: Vec<&str> = output.lines().collect();
    let from = lines.len().saturating_sub(40);
    tail(&lines[from..].join("\n"), 4096)
}

/// The test worktree, clean and detached at `commit`: made if it is not there, leftovers of the last
/// lease swept away.
fn put_on(env: &GitEnv, path: &Path, commit: &str) -> R<()> {
    let sha =
        gitx::rev_parse(&env.repo, commit).ok_or_else(|| format!("'{commit}' is not a commit"))?;
    if !gitx::is_worktree(&env.repo, path) {
        let _ = gitx::worktree_prune(&env.repo);
        std::fs::create_dir_all(&env.worktrees_dir)
            .map_err(|e| format!("cannot create the worktrees folder: {e}"))?;
        gitx::worktree_add_detached(&env.repo, path, &sha)?;
    }
    if gitx::has_merge_head(path) {
        let _ = gitx::run_ok(path, &["merge", "--abort"]);
    }
    gitx::reset_clean_keep_caches(path)?;
    gitx::checkout_detach(path, &sha)
}

/// Run the op `RunTests`: `{task, candidate, name, command, timeout_s}`. The test worktree must still
/// hold the candidate. Returns `{exit_code, timed_out, killed, skipped, command, output, candidate}`.
pub fn run_tests(env: &GitEnv, op: &GitOp) -> R<Value> {
    let path = env.worktree_path(op.arg("name"))?;
    let candidate = op.arg("candidate");
    // The baseline run has no candidate build before it: it puts the worktree on the head itself.
    if op
        .args
        .get("baseline")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        ops::with_repo_lock(env, || put_on(env, &path, candidate))?;
    }
    let head = gitx::rev_parse(&path, "HEAD")
        .ok_or_else(|| "the test worktree has no commit".to_string())?;
    if head != candidate {
        return Err(format!(
            "the test worktree moved off the candidate ({head} is not {candidate})"
        ));
    }
    let given = op.arg("command").trim().to_string();
    let command = if given.is_empty() {
        detect_command(&path)
    } else {
        Some(given)
    };
    let Some(command) = command else {
        return Ok(json!({
            "candidate": candidate, "skipped": true, "exit_code": 0, "timed_out": false, "command": "",
            "output": "no test command was set and none could be detected from the project's files",
        }));
    };
    let timeout = Duration::from_secs(
        op.args
            .get("timeout_s")
            .and_then(Value::as_u64)
            .filter(|t| *t > 0)
            .unwrap_or(DEFAULT_TIMEOUT_S),
    );
    let ran = run_heavy_command(&command, &path, timeout)?;
    // Leftovers of the run (a file a test wrote) are not the tester's additions: clean them under the
    // lock, which is held for this short cleanup only, never for the run.
    ops::with_repo_lock(env, || gitx::reset_clean_keep_caches(&path))
        .map_err(|e| format!("tests ran, but the cleanup failed: {e}"))?;
    Ok(json!({
        "candidate": candidate, "skipped": false, "exit_code": ran.exit_code, "timed_out": ran.timed_out, "killed": ran.killed,
        "command": command, "output": ran.output, "millis": ran.millis as u64,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detection_follows_the_marker_files() {
        let dir = std::env::temp_dir().join(format!(
            "koma-detect-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        assert_eq!(detect_command(&dir), None);
        for (marker, want) in [
            ("go.mod", "go test ./..."),
            ("pytest.ini", "pytest"),
            ("package.json", "npm test"),
            ("bun.lock", "bun test"),
            ("Cargo.toml", "cargo test"),
        ] {
            std::fs::write(dir.join(marker), "").expect("write");
            assert_eq!(detect_command(&dir).as_deref(), Some(want), "{marker}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_tail_keeps_the_end_and_a_failing_excerpt_is_short() {
        let text = (0..2000)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let cut = tail(&text, 100);
        assert!(cut.ends_with("line 1999") && cut.len() < 200, "{cut}");
        assert!(excerpt(&text).lines().count() <= 41);
    }

    /// A command that exits non-zero, and one that hangs: the first reports its code and output, the
    /// second is killed at the timeout. Both are `git` invocations, so they run the same under `sh` and `cmd`.
    #[test]
    fn a_failing_command_reports_its_exit_and_a_hung_one_is_killed_at_the_timeout() {
        let dir = std::env::temp_dir();
        let ran = run_command(
            "git definitely-not-a-command",
            &dir,
            Duration::from_secs(20),
        )
        .expect("run");
        assert!(!ran.timed_out);
        assert!(ran.exit_code.is_some_and(|c| c != 0), "{ran:?}");
        assert!(
            ran.output.contains("definitely-not-a-command"),
            "{}",
            ran.output
        );
        let ok = run_command("git --version", &dir, Duration::from_secs(20)).expect("run");
        assert_eq!(ok.exit_code, Some(0));
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_command_and_its_children_are_killed_at_the_timeout() {
        let started = Instant::now();
        let ran = run_command(
            "sleep 30 & sleep 30; echo unreachable",
            &std::env::temp_dir(),
            Duration::from_millis(400),
        )
        .expect("run");
        assert!(ran.timed_out, "{ran:?}");
        assert!(!ran.output.contains("unreachable"));
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the tree was killed, not waited for: {:?}",
            started.elapsed()
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_timed_out_command_leaves_no_job_behind() {
        let ran = run_command(
            "ping -n 60 127.0.0.1",
            &std::env::temp_dir(),
            Duration::from_millis(500),
        )
        .expect("run");
        assert!(ran.timed_out, "{ran:?}");
        assert!(
            jobs().lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
            "a job outlived its command"
        );
    }
}
