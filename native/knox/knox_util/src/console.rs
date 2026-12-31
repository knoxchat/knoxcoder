// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The console that the programs of this process get from it.

/// Lets Ctrl-C end the programs that this process starts. Windows makes a process that leads a new group ignore it (`knoxcoder .` starts
/// the app so), and every program in a terminal of that process would inherit this. node-pty does the same (`src/win/conpty.cc`).
#[cfg(windows)]
pub fn allow_ctrl_c() {
    // SAFETY: without a handler the call takes no pointer and only clears a flag of this process.
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) };
}

/// A terminal resets the signals of the program in it.
#[cfg(not(windows))]
pub fn allow_ctrl_c() {}
