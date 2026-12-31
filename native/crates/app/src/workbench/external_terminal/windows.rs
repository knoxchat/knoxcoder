//! An interactive console for externalTerminalService.ts `spawnTerminal`. The CLI can start the app
//! with NUL stdio. Command::spawn can pass those handles on with STARTF_USESTDHANDLES, even with
//! CREATE_NEW_CONSOLE. Let Windows supply all three handles and keep Ctrl+C enabled (#205417).

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr;

use windows_sys::Win32::System::Threading::{CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW};

pub(super) fn spawn(program: &Path, cwd: Option<&Path>) -> io::Result<()> {
    start_process(program, &quoted_program(program), cwd).map(drop)
}

fn quoted_program(program: &Path) -> OsString {
    let mut line = OsString::from("\"");
    line.push(program);
    line.push("\"");
    line
}

fn wide(text: &OsStr) -> io::Result<Vec<u16>> {
    let mut units: Vec<_> = text.encode_wide().collect();
    if units.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL in terminal launch"));
    }
    units.push(0);
    Ok(units)
}

fn environment(variables: impl Iterator<Item = (OsString, OsString)>) -> io::Result<Vec<u16>> {
    let mut variables: Vec<_> = variables.filter(|(key, _)| !key.to_str().is_some_and(crate::terminal::sanitized_away)).collect();
    variables.sort_by_cached_key(|(name, _)| name.to_string_lossy().to_uppercase().encode_utf16().collect::<Vec<_>>());
    let mut block = Vec::new();
    for (mut key, value) in variables {
        key.push("=");
        key.push(value);
        block.extend(wide(&key)?);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

fn start_process(program: &Path, line: &OsStr, cwd: Option<&Path>) -> io::Result<OwnedHandle> {
    let program = wide(program.as_os_str())?;
    let mut line = wide(line)?;
    let cwd = cwd.map(|path| wide(path.as_os_str())).transpose()?;
    let block = environment(std::env::vars_os())?;
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: NUL-terminated buffers, double-NUL environment and both structs live through the call.
    // The command line is writable and the optional cwd is null when absent.
    let created = unsafe {
        CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
            block.as_ptr().cast(),
            cwd.as_ref().map_or(ptr::null(), |path| path.as_ptr()),
            &startup,
            &mut info,
        )
    };
    if created == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful CreateProcessW transfers a fresh process and thread handle, each owned once.
    unsafe {
        drop(OwnedHandle::from_raw_handle(info.hThread));
        Ok(OwnedHandle::from_raw_handle(info.hProcess))
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::io::AsRawHandle;
    use std::process::{Command, Stdio};

    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};

    use super::*;

    #[test]
    fn environment_is_sorted_sanitized_and_double_terminated() {
        let vars = [("Z", "last"), ("VSCODE_CLI", "1"), ("alpha", "a=b"), ("ELECTRON_RUN_AS_NODE", "1")];
        let block = environment(vars.into_iter().map(|(key, value)| (key.into(), value.into()))).unwrap();
        assert_eq!(block, "alpha=a=b\0Z=last\0\0".encode_utf16().collect::<Vec<_>>());
        assert_eq!(environment(std::iter::empty()).unwrap(), [0, 0]);
        assert!(environment(std::iter::once(("key".into(), "value\0injected".into()))).is_err());
        assert!(spawn(Path::new("bad\0program"), None).is_err());
        assert!(spawn(Path::new("cmd.exe"), Some(Path::new("bad\0cwd"))).is_err());
    }

    #[test]
    fn interactive_console_gets_fresh_stdio() {
        const TEST: &str = "workbench::external_terminal::windows::tests::interactive_console_gets_fresh_stdio";
        const PROBE: &str = "RSCODE_TEST_TERMINAL_STDIO";
        let exe = std::env::current_exe().unwrap();
        if std::env::var_os(PROBE).is_none() {
            // Reproduce cli.rs spawn_app, including all three redirected handles.
            let status = Command::new(exe).args(["--exact", TEST]).env(PROBE, "1").env("VSCODE_CLI", "1")
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
            assert_eq!(status.code(), Some(42));
            return;
        }

        // The app test binary uses the Windows GUI subsystem. Probe with a console executable.
        let root = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let exe = root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut line = quoted_program(&exe);
        line.push(concat!(
            " -NoProfile -NonInteractive -Command \"",
            "if ([Console]::IsInputRedirected -or [Console]::IsOutputRedirected -or [Console]::IsErrorRedirected) { exit 1 } ",
            "if ($env:VSCODE_CLI -or [Environment]::CurrentDirectory -ne $env:SystemRoot) { exit 2 } exit 42\""
        ));
        let child = start_process(&exe, &line, Some(&root)).unwrap();
        let mut code = 0;
        // SAFETY: child owns the handle through the wait and exit query, and code is writable.
        unsafe {
            assert_eq!(WaitForSingleObject(child.as_raw_handle(), 15000), 0);
            assert_ne!(GetExitCodeProcess(child.as_raw_handle(), &mut code), 0);
        }
        std::process::exit(code as i32);
    }
}
