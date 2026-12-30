//! extensionHostProcess.ts watches the parent even when the host's event loop is stuck.
//! A private Windows job also covers a blocked curl and the interval before the host connects.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::{Child, Command};
use std::ptr::null;

use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};

pub(super) fn spawn(command: &mut Command) -> io::Result<(Child, OwnedHandle)> {
    // SAFETY: null attributes give a non-inheritable handle. The job has no name.
    let handle = unsafe { CreateJobObjectW(null(), null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateJobObjectW returned a new handle. Only this OwnedHandle closes it.
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // Like libuv's uv__job_create, own only the direct child. An extension can launch an independent app.
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
    // SAFETY: the job stays open and the initialized limits match the information class and byte count.
    if unsafe { SetInformationJobObject(handle, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32) } == 0 {
        return Err(io::Error::last_os_error());
    }

    let mut child = command.spawn()?;
    // SAFETY: both handles are live and the process handle belongs to the child we just started.
    if unsafe { AssignProcessToJobObject(handle, child.as_raw_handle()) } == 0 {
        let error = io::Error::last_os_error();
        // A short command can finish before assignment. Preserve its output and exit status.
        if !matches!(child.try_wait(), Ok(Some(_))) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    }
    Ok((child, job))
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;

    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Console::GetConsoleCP;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    use super::*;
    use crate::BackgroundJob;

    #[test]
    fn a_leaf_has_no_console() {
        const PROBE: &str = "RSCODE_TEST_DETACHED_LEAF";
        if std::env::var_os(PROBE).is_some() {
            // SAFETY: this reads the calling process's console code page and takes no pointers.
            let code_page = unsafe { GetConsoleCP() };
            // A distinct exit code also catches an empty test filter in the child.
            std::process::exit(if code_page == 0 { 42 } else { 1 });
        }
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "job::tests::a_leaf_has_no_console"]).env(PROBE, "1").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let (mut child, _job) = BackgroundJob::spawn_leaf(&mut command).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(42));
    }

    #[test]
    fn dropping_one_job_stops_only_its_child() {
        let start = || {
            let mut command = Command::new("ping");
            command.args(["-n", "61", "127.0.0.1"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            crate::hide_console(&mut command);
            BackgroundJob::spawn(&mut command).unwrap()
        };
        let (mut first, job) = start();
        let (mut other, _other_job) = start();
        assert!(first.try_wait().unwrap().is_none());
        drop(job);
        // SAFETY: first owns the process handle and keeps it open throughout the wait.
        let result = unsafe { WaitForSingleObject(first.as_raw_handle(), 5000) };
        let _ = first.kill();
        assert_eq!(result, WAIT_OBJECT_0);
        assert!(other.try_wait().unwrap().is_none());
    }
}
