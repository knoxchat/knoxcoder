// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Windows knows the running app by: its taskbar entry (main.ts `app.setAppUserModelId`) and the mutex that tells the
//! setup that the app runs (app.ts `win32MutexName`). Both are KnoxCoder 2.x's, so that a pinned icon stays and the setup of
//! either waits for the other.

use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::core::HSTRING;
use windows_sys::Win32::System::Threading::CreateMutexW;

/// A build from source has neither name.
pub fn announce() {
    let name = |key: &str| crate::product::get(key).as_str().filter(|name| !name.is_empty()).map(HSTRING::from);
    if let Some(id) = name("win32AppUserModelId") {
        // SAFETY: the string ends with a NUL and lives through the call, which copies it.
        if let Err(error) = unsafe { SetCurrentProcessExplicitAppUserModelID(&id) } {
            eprintln!("[windows] the taskbar's id: {error}");
        }
    }
    if let Some(mutex) = name("win32MutexName") {
        // SAFETY: the string ends with a NUL and lives through the call. The handle stays open on purpose: the mutex exists
        // until the process ends.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, mutex.as_ptr()) };
        if handle.is_null() {
            eprintln!("[windows] the setup's mutex: {}", std::io::Error::last_os_error());
        }
    }
}
