//! node-pty's Windows `spawn` (conpty.cc `PtyStartProcess` and `PtyConnect`): the shell runs attached to a fresh
//! pseudoconsole; independent workers read output, write input and wait for exit.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedSender;
use crate::terminal::flow_control::FlowControl;
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT};
use windows_sys::Win32::System::Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, PSEUDOCONSOLE_INHERIT_CURSOR, ResizePseudoConsole};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
    InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

use super::{PtyEvent, args_to_command_line};

pub struct Pty {
    console: HPCON,
    pub(in crate::terminal) flow: Arc<FlowControl>,
    process: Arc<OwnedHandle>,
    /// windowsShellHelper.ts `shellTitle`, the started file's name until the first check.
    shell_name: Arc<Mutex<String>>,
    cwd: String,
    pub pid: i32,
}

impl Pty {
    pub fn spawn(executable: &Path, args: &[String], cwd: &Path, env: &HashMap<String, String>, cols: u16, rows: u16, conpty_inherit_cursor: bool, events: UnboundedSender<PtyEvent>, flow_control: Arc<FlowControl>) -> io::Result<Pty> {
        let (console_input, input) = pipe()?;
        let (output, console_output) = pipe()?;
        let mut console: HPCON = 0;
        // node-pty conpty.cc: the console asks for the cursor (DSR) and starts there instead of repainting from the top.
        let flags = if conpty_inherit_cursor { PSEUDOCONSOLE_INHERIT_CURSOR } else { 0 };
        // SAFETY: both pipe ends are open; the console duplicates them, so ours close at the end of this function.
        check_hresult(unsafe { CreatePseudoConsole(size(cols, rows), console_input.as_raw_handle(), console_output.as_raw_handle(), flags, &mut console) })?;
        drop((console_input, console_output));
        let started = start_process(console, executable, args, cwd, env);
        let (process, pid) = match started {
            Ok(started) => started,
            Err(error) => {
                drop((input, output));
                // SAFETY: the console CreatePseudoConsole returned, closed once.
                unsafe { ClosePseudoConsole(console) };
                return Err(error);
            }
        };
        let process = Arc::new(process);
        let shell_name = Arc::new(Mutex::new(process_name(&executable.to_string_lossy())));
        // The last output not followed by a shell check yet.
        let unchecked_output: Arc<Mutex<Option<Instant>>> = Arc::default();
        let data_events = events.clone();
        let output_at = unchecked_output.clone();
        let wait_flow = flow_control.clone();
        // Own the process and console before the first fallible worker start. On error
        // dropping the PTY terminates the child and releases any workers already running.
        let pty = Pty { console, flow: flow_control.clone(), process: process.clone(), shell_name: shell_name.clone(), cwd: cwd.to_string_lossy().into_owned(), pid: pid as i32 };
        // On writer startup failure drop the unread pipe before the console, even if
        // the close worker also fails to start and ClosePseudoConsole runs inline.
        let mut reader = output;
        let mut input = input;
        flow_control.start_writer(move |bytes| input.write_all(bytes))?;
        std::thread::Builder::new().name("pty-read".into()).spawn(move || {
            let mut buffer = vec![0; 64 * 1024];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        if !flow_control.send(&data_events, &buffer[..read]) {
                            break;
                        }
                        *output_at.lock().unwrap() = Some(Instant::now());
                    }
                }
            }
            flow_control.close();
        })?;
        let waited = process;
        let tracked_name = shell_name;
        std::thread::Builder::new().name("pty-wait".into()).spawn(move || {
            // windowsShellHelper.ts `checkShell`: 500 ms after the output stops (`@debounce(500)`), 300 ms more for the
            // shell to start what it runs, then the process tree is read again.
            // SAFETY: the process handle stays open while `waited` holds it.
            while unsafe { WaitForSingleObject(waited.as_raw_handle(), 100) } == WAIT_TIMEOUT {
                let due = unchecked_output.lock().unwrap().is_some_and(|at| at.elapsed() >= Duration::from_millis(500));
                if !due {
                    continue;
                }
                *unchecked_output.lock().unwrap() = None;
                std::thread::sleep(Duration::from_millis(300));
                if let Some(name) = crate::ps::shell_name(pid) {
                    *tracked_name.lock().unwrap() = process_name(&name);
                }
            }
            let mut code = 0;
            // SAFETY: as above.
            let exited = unsafe { WaitForSingleObject(waited.as_raw_handle(), INFINITE) == 0 && GetExitCodeProcess(waited.as_raw_handle(), &mut code) != 0 };
            // windowsPtyAgent.ts FLUSH_DATA_INTERVAL.
            wait_flow.drain(Duration::from_secs(1));
            let _ = events.unbounded_send(PtyEvent::Exit(exited.then_some(code as i32)));
        })?;
        Ok(pty)
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        // SAFETY: the console stays open until drop.
        unsafe { ResizePseudoConsole(self.console, size(cols, rows)) };
    }

    /// windowsTerminal.ts `kill(signal)` throws "Signals not supported on windows."; without a signal it ends the shell.
    pub fn kill(&self, signal: i32) {
        eprintln!("[terminal] signal {signal}: Signals not supported on windows.");
    }

    /// childProcessMonitor.ts `hasChildProcesses`: a process whose parent is the shell.
    pub fn has_child_processes(&self) -> bool {
        crate::ps::child_pids(self.pid as u32).is_some_and(|children| !children.is_empty())
    }

    /// The innermost shell or the program it runs (windowsShellHelper.ts `onShellNameChanged`).
    pub fn foreground_process(&self) -> Option<String> {
        Some(self.shell_name.lock().unwrap().clone())
    }

    /// terminalProcess.ts `getCwd` on Windows: the initial cwd, as no API reads another process's.
    pub fn cwd(&self) -> Option<String> {
        Some(self.cwd.clone())
    }
}

impl Drop for Pty {
    /// windowsPtyAgent.ts `kill`: the console closes, which ends the processes attached to it, then the shell ends.
    fn drop(&mut self) {
        self.flow.close();
        // SAFETY: the process handle is open.
        unsafe { TerminateProcess(self.process.as_raw_handle(), 1) };
        let console = ClosingConsole(self.console);
        // Before Windows 11 24H2 ClosePseudoConsole waits until its output is read; node-pty closes it off the main thread too.
        // If no thread can be started the closure still drops the console.
        let _ = std::thread::Builder::new().name("pty-close".into()).spawn(move || drop(console));
    }
}

struct ClosingConsole(HPCON);

impl Drop for ClosingConsole {
    fn drop(&mut self) {
        // SAFETY: Pty transferred sole ownership to this guard on disposal.
        unsafe { ClosePseudoConsole(self.0) };
    }
}

/// terminalInstance.ts `_updateTitleProperties` on Windows: `path.win32.parse(title).name`.
fn process_name(file: &str) -> String {
    Path::new(file).file_stem().map_or_else(|| file.to_owned(), |stem| stem.to_string_lossy().into_owned())
}

fn size(cols: u16, rows: u16) -> COORD {
    COORD { X: cols as i16, Y: rows as i16 }
}

/// A read end and a write end, neither inherited.
fn pipe() -> io::Result<(File, File)> {
    let (mut read, mut write): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: both out pointers are valid; on success each handle is owned once.
    if unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fresh handles CreatePipe returned.
    Ok(unsafe { (File::from_raw_handle(read), File::from_raw_handle(write)) })
}

fn check_hresult(result: i32) -> io::Result<()> {
    match result {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error)),
    }
}

/// conpty.cc `PtyConnect`: CreateProcessW with the console in the startup attributes, the environment as a sorted
/// UTF-16 block (libuv's `make_program_env`).
fn start_process(console: HPCON, executable: &Path, args: &[String], cwd: &Path, env: &HashMap<String, String>) -> io::Result<(OwnedHandle, u32)> {
    let mut command_line = wide(OsStr::new(&args_to_command_line(&executable.to_string_lossy(), args)));
    let cwd = wide(cwd.as_os_str());
    let mut variables: Vec<_> = env.iter().collect();
    variables.sort_by_key(|(name, _)| name.to_uppercase());
    let mut block: Vec<u16> = Vec::new();
    for (name, value) in variables {
        block.extend(OsStr::new(&format!("{name}={value}")).encode_wide());
        block.push(0);
    }
    // An empty block is two NULs.
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);

    let mut list_size = 0;
    // SAFETY: the size query with a null list, as documented.
    unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut list_size) };
    let mut list = vec![0u8; list_size];
    // SAFETY: STARTUPINFOEXW is integers and pointers, valid when zeroed.
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    // Without invalid std handles the shell writes to this process's redirected stdout, not the console (wezterm's
    // portable-pty psuedocon.rs does the same).
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
    startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
    startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
    startup.lpAttributeList = list.as_mut_ptr().cast();
    // SAFETY: `list` has the size the query gave and outlives the attribute list, deleted below.
    if unsafe { InitializeProcThreadAttributeList(startup.lpAttributeList, 1, 0, &mut list_size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the attribute value is the HPCON itself, as conpty.cc passes it.
    let updated = unsafe {
        UpdateProcThreadAttribute(startup.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize, console as *const _, std::mem::size_of::<HPCON>(), std::ptr::null_mut(), std::ptr::null())
    };
    // SAFETY: PROCESS_INFORMATION is handles and integers, valid when zeroed.
    let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: every pointer is valid for the call; the command line buffer is mutable as CreateProcessW requires.
    let created = updated != 0
        && unsafe {
            CreateProcessW(
                std::ptr::null(),
                command_line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                block.as_ptr().cast(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        } != 0;
    let error = io::Error::last_os_error();
    // SAFETY: initialized above.
    unsafe { DeleteProcThreadAttributeList(startup.lpAttributeList) };
    if !created {
        return Err(error);
    }
    // SAFETY: fresh handles CreateProcessW returned; the thread handle is not needed.
    unsafe {
        drop(OwnedHandle::from_raw_handle(info.hThread));
        Ok((OwnedHandle::from_raw_handle(info.hProcess), info.dwProcessId))
    }
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}
