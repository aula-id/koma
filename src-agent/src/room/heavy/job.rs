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
}
