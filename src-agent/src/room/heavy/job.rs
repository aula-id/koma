//! Windows: a heavy command runs inside its own Job Object (`KILL_ON_JOB_CLOSE`).
//!
//! Windows has no process groups, so the unix record-the-pgid way of finding a crashed holder's
//! leftover build does not exist. A job does the same, and better: the kernel kills every process
//! in it, orphans included, when the last handle closes. That happens on a normal end, on
//! [`Job::kill`] (timeout, over budget, wipe) and when the holding process dies for any reason.
//!
//! The command is spawned and then assigned, not started suspended: resuming the main thread of a
//! `std::process::Child` needs a thread handle that std does not expose (a Toolhelp walk or
//! `NtResumeProcess`), and this keeps the dependency set as it is. The accepted limit is the small
//! window between spawn and assign, in which the shell could already have started a grandchild
//! that then stays outside the job. When the job cannot be made or assigned (an enclosing job that
//! forbids nesting) the command runs without it and a kill falls back to `taskkill /T`.
//! The memory watchdog stays off on Windows.

use std::os::windows::io::AsRawHandle;
use std::process::Child;
use std::sync::Once;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

/// An owned job handle; closing it kills whatever is still inside.
pub struct Job(HANDLE);

// SAFETY: a job handle is a kernel object reference usable from any thread.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

impl Job {
    /// A new kill-on-close job holding `child`, or None (logged once) when that is not possible.
    pub fn contain(child: &Child) -> Option<Job> {
        match Self::try_contain(child) {
            Ok(job) => Some(job),
            Err(why) => {
                static ONCE: Once = Once::new();
                ONCE.call_once(|| eprintln!("heavy: no job object for the build command ({why}); a stop falls back to taskkill"));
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
                return Err(format!("CreateJobObjectW failed: {}", std::io::Error::last_os_error()));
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
                return Err(format!("SetInformationJobObject failed: {}", std::io::Error::last_os_error()));
            }
            if AssignProcessToJobObject(handle, child.as_raw_handle() as HANDLE) == 0 {
                return Err(format!("AssignProcessToJobObject failed: {}", std::io::Error::last_os_error()));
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn sleeper() -> Child {
        Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("spawn ping")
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
        let mut child = sleeper();
        let job = Job::contain(&child).expect("a job for the command");
        job.kill();
        assert!(wait_gone(&mut child), "the command outlived its job");
    }

    #[test]
    fn closing_the_job_ends_the_command() {
        let mut child = sleeper();
        let job = Job::contain(&child).expect("a job for the command");
        drop(job);
        assert!(wait_gone(&mut child), "the command outlived its closed job");
    }

    #[test]
    fn killing_the_job_ends_a_grandchild_too() {
        // A uniquely named copy of ping, so the count is not disturbed by the other tests' pings.
        let exe = std::env::temp_dir().join(format!("koma_gc_{}.exe", std::process::id()));
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        std::fs::copy(std::path::Path::new(&system).join("System32").join("PING.EXE"), &exe).expect("copy ping");
        let name = exe.file_name().unwrap().to_string_lossy().to_string();
        let count = |name: &str| {
            let out = Command::new("tasklist").args(["/FI", &format!("IMAGENAME eq {name}"), "/FO", "CSV", "/NH"]).output().expect("tasklist");
            String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.contains(name)).count()
        };
        // cmd starts a detached grandchild, then waits on a second one.
        let line = format!("start /b \"\" \"{p}\" -n 60 127.0.0.1 >nul & \"{p}\" -n 60 127.0.0.1 >nul", p = exe.display());
        let mut shell = Command::new("cmd").args(["/c", &line]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("spawn cmd");
        let job = Job::contain(&shell).expect("a job for the command");
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until && count(&name) < 2 {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(count(&name) >= 2, "the shell did not start its descendants");
        job.kill();
        assert!(wait_gone(&mut shell), "the shell outlived its job");
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until && count(&name) > 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        let left = count(&name);
        let _ = std::fs::remove_file(&exe);
        assert_eq!(left, 0, "a descendant outlived the killed job");
    }
}
