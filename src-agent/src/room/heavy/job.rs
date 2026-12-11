//! Windows: a heavy command runs inside its own Job Object (`KILL_ON_JOB_CLOSE`).
//!
//! Windows has no process groups, so the unix record-the-pgid way of finding a crashed holder's
//! leftover build does not exist. A job does the same, and better: the kernel kills every process
//! in it, orphans included, when the last handle closes. That happens on a normal end, on
//! [`Job::kill`] (timeout, over budget, wipe) and when the holding process dies for any reason.
//!
//! The command is created suspended, assigned to the job, and only then resumed ([`Job::spawn_contained`]):
//! a suspended process cannot be running yet, so it cannot have started a grandchild outside the job
//! before assignment (children inherit their creator's job). Resuming the main thread of a
//! `std::process::Child` needs a thread handle std does not expose, so the resume walks the process's
//! threads with a Toolhelp snapshot (`resume_threads` below — the same approach process-wrap's job
//! object support uses). Every failure path kills and reaps the child before returning, so no
//! suspended process is ever leaked. When the job cannot be made or assigned (an enclosing job that
//! forbids nesting) the command runs uncontained instead and a kill falls back to `taskkill /T`.
//! The memory watchdog stays off on Windows.

use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt as _;
use std::process::{Child, Command};
use std::sync::Once;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    OpenThread, ResumeThread, CREATE_SUSPENDED, THREAD_SUSPEND_RESUME,
};

/// An owned job handle; closing it kills whatever is still inside.
pub struct Job(HANDLE);

// SAFETY: a job handle is a kernel object reference usable from any thread.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

impl Job {
    /// Spawn `command` suspended, assign it to a new kill-on-close job, then resume it: the child
    /// cannot run (and cannot start descendants) before it is inside the job, so nothing escapes.
    ///
    /// When the job cannot be made or the assignment is refused (an enclosing job that forbids
    /// nesting), the command is still spawned — now resumed, uncontained — and `None` is returned
    /// (logged once): a stop then falls back to `taskkill /T`. A spawn failure is the caller's
    /// `Err`, not a `None`.
    pub fn spawn_contained(mut command: Command) -> std::io::Result<(Child, Option<Job>)> {
        command.creation_flags(CREATE_SUSPENDED);
        let mut child = command.spawn()?;
        match Self::try_contain(&child) {
            Ok(job) => match resume_threads(child.id()) {
                Ok(()) => Ok((child, Some(job))),
                Err(why) => {
                    // Assigned but never resumed: kill the job (the child is inside it) and reap
                    // the child ourselves so no suspended process is left behind, then report Spawning,
                    // matching std: a process that will not run is a failed spawn.
                    log_no_job_once(&why);
                    job.kill();
                    let _ = child.kill();
                    let _ = child.wait();
                    Err(std::io::Error::other(format!(
                        "resuming the command in its job object failed: {why}"
                    )))
                }
            },
            Err(why) => {
                // No job: resume the child so it runs uncontained, exactly as a plain spawn would.
                log_no_job_once(&why);
                if let Err(resume_why) = resume_threads(child.id()) {
                    // Uncontained AND unresumed: leave nothing suspended behind.
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(std::io::Error::other(format!(
                        "resuming the command failed: {resume_why}"
                    )));
                }
                Ok((child, None))
            }
        }
    }

    /// A new kill-on-close job holding `child`, or None (logged once) when that is not possible.
    ///
    /// For a child that is already running: descendants it starts from here on join the job too
    /// (children inherit their creator's job), but any it already started stay outside. Prefer
    /// [`Self::spawn_contained`], which closes that window by assigning before resuming.
    pub fn contain(child: &Child) -> Option<Job> {
        match Self::try_contain(child) {
            Ok(job) => Some(job),
            Err(why) => {
                log_no_job_once(&why);
                None
            }
        }
    }

    fn try_contain(child: &Child) -> Result<Job, String> {
        // SAFETY: plain Win32 calls with correct argument types; the handle is null-checked and
        // owned by the returned Job (closed on drop) or closed on the failure paths here.
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(format!(
                    "CreateJobObjectW failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            let job = Job(handle);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return Err(format!(
                    "SetInformationJobObject failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            if AssignProcessToJobObject(handle, child.as_raw_handle() as HANDLE) == 0 {
                return Err(format!(
                    "AssignProcessToJobObject failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(job)
        }
    }

    /// Kill every process in the job.
    pub fn kill(&self) {
        // SAFETY: the handle is valid for the life of self.
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed exactly once; KILL_ON_JOB_CLOSE reaps stragglers.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Log why there is no job object, once per process (the fallback is the same every time).
fn log_no_job_once(why: &str) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        eprintln!(
            "heavy: no job object for the build command ({why}); a stop falls back to taskkill"
        )
    });
}

/// Resume every thread of the (suspended) process `pid`, once each.
///
/// A `CREATE_SUSPENDED` process has exactly its main thread, created suspended; no other thread
/// can exist until that one runs and spawns them. So this resumes the main thread — the only
/// thread a snapshot can show — through the Toolhelp walk std's `Child` cannot do (it exposes no
/// thread handle). The walk is repeated until a full pass resumes nothing, which also covers a
/// thread racing into existence; that terminates because a just-resumed process that never got to
/// run cannot be suspended again.
/// SAFETY (caller): `pid` is a just-spawned suspended child of this process, not yet resumed.
fn resume_threads(pid: u32) -> Result<(), String> {
    // SAFETY: plain Win32 calls with correct argument types; every handle obtained here is
    // null-checked and closed exactly once on every path.
    unsafe {
        loop {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
                return Err(format!(
                    "CreateToolhelp32Snapshot failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            let mut resumed_any = false;
            if Thread32First(snapshot, &mut entry) != 0 {
                loop {
                    if entry.th32OwnerProcessID == pid {
                        let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                        if thread.is_null() {
                            let why = format!(
                                "OpenThread({}) failed: {}",
                                entry.th32ThreadID,
                                std::io::Error::last_os_error()
                            );
                            CloseHandle(snapshot);
                            return Err(why);
                        }
                        let previous = ResumeThread(thread);
                        CloseHandle(thread);
                        if previous == u32::MAX {
                            let why = format!(
                                "ResumeThread({}) failed: {}",
                                entry.th32ThreadID,
                                std::io::Error::last_os_error()
                            );
                            CloseHandle(snapshot);
                            return Err(why);
                        }
                        if previous > 0 {
                            resumed_any = true;
                        }
                    }
                    if Thread32Next(snapshot, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snapshot);
            if !resumed_any {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    fn sleeper_command() -> Command {
        let mut cmd = Command::new("ping");
        cmd.args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    fn wait_gone(child: &mut Child) -> bool {
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            if child.try_wait().ok().flatten().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn killing_the_job_ends_the_command() {
        let (mut child, job) =
            Job::spawn_contained(sleeper_command()).expect("spawn ping in its job");
        let job = job.expect("a job for the command");
        job.kill();
        assert!(wait_gone(&mut child), "the command outlived its job");
    }

    #[test]
    fn closing_the_job_ends_the_command() {
        let (mut child, job) =
            Job::spawn_contained(sleeper_command()).expect("spawn ping in its job");
        let job = job.expect("a job for the command");
        drop(job);
        assert!(wait_gone(&mut child), "the command outlived its closed job");
    }

    /// Count running copies of `name` by image name; the last tasklist output (with its exit
    /// status) is returned alongside so a failure can show what detection actually saw.
    fn count_named(name: &str) -> (usize, String) {
        match Command::new("tasklist")
            .args(["/FI", &format!("IMAGENAME eq {name}"), "/FO", "CSV", "/NH"])
            .output()
        {
            Ok(out) => {
                let text = format!(
                    "tasklist exited {}: {} {}",
                    out.status,
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                let count = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .filter(|l| l.contains(name))
                    .count();
                (count, text)
            }
            Err(e) => (0, format!("tasklist could not be run: {e}")),
        }
    }

    #[test]
    fn killing_the_job_ends_a_grandchild_too() {
        // A uniquely named copy of ping, so the count is not disturbed by the other tests' pings.
        let exe = std::env::temp_dir().join(format!("koma_gc_{}.exe", std::process::id()));
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        std::fs::copy(
            std::path::Path::new(&system)
                .join("System32")
                .join("PING.EXE"),
            &exe,
        )
        .expect("copy ping");
        // Every cleanup step below runs unconditionally once the copy exists; the assertions
        // afterwards only report. A panicking assert before cleanup would leak the shell, the
        // two 60 s pings and the still-running exe copy (unremovable while running).
        let name = exe.file_name().unwrap().to_string_lossy().to_string();
        let path = exe.display().to_string();
        // `raw_arg` hands cmd the line verbatim; std's own quoting would escape the embedded
        // quotes MSVC-style, which cmd's /C handling then mishandles and the shell dies before
        // starting anything. That is only safe for a path cmd cannot misread, so refuse
        // surprising ones (checked below).
        assert!(
            !path.contains(['"', ' ', '&', '%', '\n', '\r']),
            "the temp exe path is not safe to hand to cmd verbatim: {path}"
        );
        // cmd starts a detached grandchild, then waits on a second one. It is spawned suspended,
        // assigned to the job and resumed (spawn_contained), so `start /b` — cmd's first command —
        // cannot race the assignment: the descendants are born inside the job.
        let line = format!(
            "start /b \"\" \"{p}\" -n 60 127.0.0.1 >nul & \"{p}\" -n 60 127.0.0.1 >nul",
            p = path
        );
        // The shell's stderr goes to a temp file, not a pipe: a pipe read to end would block on
        // handles any surviving descendant inherited, a file read never does.
        let err_file_path =
            std::env::temp_dir().join(format!("koma_gc_{}.err", std::process::id()));
        let err_file = match std::fs::File::create(&err_file_path) {
            Ok(file) => file,
            Err(e) => {
                let _ = std::fs::remove_file(&exe);
                panic!("create the shell stderr file: {e}");
            }
        };
        let mut cmd = Command::new("cmd");
        cmd.raw_arg(format!("/c \"{line}\""))
            .stdout(Stdio::null())
            .stderr(err_file);
        let spawned = Job::spawn_contained(cmd);
        let (mut shell, job) = match spawned {
            Ok(pair) => pair,
            Err(e) => {
                let _ = std::fs::remove_file(&err_file_path);
                let _ = std::fs::remove_file(&exe);
                panic!("spawn cmd in its job: {e}");
            }
        };
        // Poll for both descendants; also watch the shell itself, so a cmd that exits at once
        // (quoting, bad path) fails fast with its own stderr instead of timing out silently.
        // `setup_tasklist` is what the startup assert reports; the cleanup poll below uses its
        // own variable so it cannot clobber the setup evidence.
        let until = Instant::now() + Duration::from_secs(30);
        let mut seen = 0;
        let mut setup_tasklist: String;
        let mut shell_exited_early: Option<std::process::ExitStatus> = None;
        loop {
            match shell.try_wait() {
                Ok(Some(status)) => {
                    shell_exited_early = Some(status);
                    setup_tasklist =
                        "the shell exited before its descendants were counted".to_string();
                    break;
                }
                Ok(None) => {}
                Err(e) => {
                    setup_tasklist = format!("waiting on the shell failed: {e}");
                    break;
                }
            }
            let (n, text) = count_named(&name);
            seen = n;
            setup_tasklist = text;
            if n >= 2 || Instant::now() >= until {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let descendants_started = seen >= 2 && shell_exited_early.is_none();

        // Cleanup, always: kill the job (if any) or the shell (if uncontained — a descendant then
        // may outlive it, which the count below reports), reap the shell, drain its stderr, and
        // remove the exe copy. Only then assert, with everything the setup saw.
        match &job {
            Some(job) => job.kill(),
            None => {
                let _ = shell.kill();
            }
        }
        let shell_gone = wait_gone(&mut shell);
        let shell_err_text = std::fs::read_to_string(&err_file_path).unwrap_or_default();
        let _ = std::fs::remove_file(&err_file_path);
        let until = Instant::now() + Duration::from_secs(10);
        let mut last_tasklist: String;
        loop {
            let (n, text) = count_named(&name);
            seen = n;
            last_tasklist = text;
            if n == 0 || Instant::now() >= until {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let left = seen;
        let _ = std::fs::remove_file(&exe);

        assert!(
            descendants_started,
            "the shell did not start its descendants (early exit: {shell_exited_early:?}); \
             shell stderr: {shell_err_text}; setup: {setup_tasklist}"
        );
        assert!(shell_gone, "the shell outlived its job");
        assert_eq!(
            left, 0,
            "a descendant outlived the killed job (last poll: {last_tasklist})"
        );
    }
}
