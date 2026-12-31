//! powerMonitor on Windows as Electron's power_monitor_win.cc and Chromium's idle_win.cc, and the accessibility
//! settings Chromium's native_theme_win.cc reads.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once};

use futures::channel::mpsc::UnboundedSender;
use serde_json::json;
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, POWER_REQUEST_TYPE, PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired, PowerRequestExecutionRequired, PowerSetRequest, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, UOI_NAME};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
use windows_sys::Win32::System::Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0};
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, PBT_APMPOWERSTATUSCHANGE, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND, RegisterClassW, SPI_GETCLIENTAREAANIMATION,
    SPI_GETHIGHCONTRAST, SPI_GETSCREENREADER, SPI_GETSCREENSAVERRUNNING, SPI_SETCLIENTAREAANIMATION, SPI_SETHIGHCONTRAST, SPI_SETSCREENREADER, SYSTEM_PARAMETERS_INFO_ACTION, SystemParametersInfoW,
    TranslateMessage, WM_POWERBROADCAST, WM_SETTINGCHANGE, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_EX_NOACTIVATE, WS_POPUP, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};
use windows_sys::w;

use super::PowerEvent;

/// `CalculateIdleTime`: seconds since the last input, through the tick count's wrap at 49.7 days.
pub fn system_idle_time() -> u64 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: `info` is a LASTINPUTINFO with its size set.
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return 0;
    }
    // SAFETY: no arguments.
    u64::from(unsafe { GetTickCount() }.wrapping_sub(info.dwTime) / 1000)
}

/// `CheckIdleStateIsLocked`: the input desktop is not `Default` (the lock screen's is `Winlogon`), or the screen
/// saver runs.
pub(super) fn screen_locked() -> bool {
    workstation_locked() || system_parameter(SPI_GETSCREENSAVERRUNNING)
}

fn workstation_locked() -> bool {
    // SAFETY: no pointers; the desktop handle is closed below.
    let desktop = unsafe { OpenInputDesktop(0, 0, GENERIC_READ) };
    if desktop.is_null() {
        return true;
    }
    let mut name = [0u16; 256];
    let mut needed = 0;
    // SAFETY: `name` is a buffer of the size passed; `desktop` is the handle opened above, closed once.
    let named = unsafe {
        let named = GetUserObjectInformationW(desktop, UOI_NAME, name.as_mut_ptr().cast(), size_of_val(&name) as u32, &mut needed) != 0;
        CloseDesktop(desktop);
        named
    };
    let length = name.iter().position(|&unit| unit == 0).unwrap_or(name.len());
    !named || !String::from_utf16_lossy(&name[..length]).eq_ignore_ascii_case("default")
}

/// Electron has a thermal state on macOS only.
pub fn thermal_state() -> &'static str {
    "unknown"
}

/// Chromium's `IsOnBatteryPower`: the AC line is offline.
pub fn on_battery_power() -> bool {
    // SAFETY: a zeroed SYSTEM_POWER_STATUS of plain integers, filled by the call.
    let mut status: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    // SAFETY: `status` is alive for the call.
    unsafe { GetSystemPowerStatus(&mut status) != 0 && status.ACLineStatus == 0 }
}

/// Chromium's `prefers-reduced-motion` on Windows: client area animations are off.
pub fn animations_disabled() -> bool {
    !system_parameter(SPI_GETCLIENTAREAANIMATION)
}

/// Electron's `nativeTheme.shouldUseHighContrastColors`.
pub fn high_contrast() -> bool {
    let mut contrast = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, dwFlags: 0, lpszDefaultScheme: std::ptr::null_mut() };
    // SAFETY: `contrast` is a HIGHCONTRASTW with its size set, alive for the call.
    let read = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, contrast.cbSize, (&raw mut contrast).cast(), 0) } != 0;
    read && contrast.dwFlags & HCF_HIGHCONTRASTON != 0
}

/// Chromium turns accessibility on when the system flag that a screen reader sets is on (Narrator, NVDA, JAWS).
/// Read on every frame, so kept by the observer thread from `watch_accessibility_display` on.
pub fn screen_reader() -> bool {
    SCREEN_READER.load(Ordering::Relaxed)
}

fn system_parameter(action: SYSTEM_PARAMETERS_INFO_ACTION) -> bool {
    let mut value = 0i32;
    // SAFETY: each action read here writes one BOOL into `value`.
    unsafe { SystemParametersInfoW(action, 0, (&raw mut value).cast(), 0) != 0 && value != 0 }
}

/// The request handle as an address: BLOCKERS is a static, and a raw pointer is not `Send`.
pub(super) type Assertion = (usize, POWER_REQUEST_TYPE);

/// Chromium's power_save_blocker_win.cc: a power request, display required or execution required.
pub(super) fn create_assertion(blocker_type: &str) -> Option<Assertion> {
    let request_type = match blocker_type {
        "prevent-display-sleep" => PowerRequestDisplayRequired,
        _ => PowerRequestExecutionRequired,
    };
    let mut reason: Vec<u16> = "Electron".encode_utf16().chain([0]).collect();
    let context = REASON_CONTEXT { Version: POWER_REQUEST_CONTEXT_VERSION, Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING, Reason: REASON_CONTEXT_0 { SimpleReasonString: reason.as_mut_ptr() } };
    // SAFETY: `context` and the `reason` buffer it points at are alive for the call.
    let request = unsafe { PowerCreateRequest(&context) };
    if request == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: `request` is the valid handle made above.
    if unsafe { PowerSetRequest(request, request_type) } == 0 {
        // SAFETY: `request` is valid and not used after this.
        unsafe { CloseHandle(request) };
        return None;
    }
    Some((request as usize, request_type))
}

pub(super) fn release_assertion((request, request_type): Assertion) {
    // SAFETY: `request` is the handle create_assertion returned, closed once here.
    unsafe {
        PowerClearRequest(request as HANDLE, request_type);
        CloseHandle(request as HANDLE);
    }
}

static EVENTS: Mutex<Vec<UnboundedSender<PowerEvent>>> = Mutex::new(Vec::new());
static DISPLAY_CHANGES: Mutex<Vec<UnboundedSender<()>>> = Mutex::new(Vec::new());
static OBSERVING: Once = Once::new();
static ON_BATTERY: AtomicBool = AtomicBool::new(false);
static SCREEN_READER: AtomicBool = AtomicBool::new(false);

/// powerMonitor's Windows events as ExtHostPower methods; Electron has no `shutdown` event on Windows.
pub fn watch(events: UnboundedSender<PowerEvent>) {
    EVENTS.lock().unwrap().push(events);
    observe();
}

/// Electron's `nativeTheme` `updated`: reduced motion, high contrast or the screen reader flag changed.
pub fn watch_accessibility_display(changed: UnboundedSender<()>) {
    DISPLAY_CHANGES.lock().unwrap().push(changed);
    observe();
}

fn send(event: PowerEvent) {
    EVENTS.lock().unwrap().retain(|events| events.unbounded_send(event.clone()).is_ok());
}

/// power_monitor_win.cc's hidden top-level window on a thread of its own: a message-only window gets no
/// WM_POWERBROADCAST or WM_SETTINGCHANGE broadcast. The thread and its window live as long as the app.
fn observe() {
    OBSERVING.call_once(|| {
        ON_BATTERY.store(on_battery_power(), Ordering::Relaxed);
        SCREEN_READER.store(system_parameter(SPI_GETSCREENREADER), Ordering::Relaxed);
        std::thread::spawn(|| {
            let class = w!("KnoxCoderPowerMonitorHostWindow");
            // SAFETY: the class is registered once with a static window procedure; `msg` is alive for each call.
            unsafe {
                let instance = GetModuleHandleW(std::ptr::null());
                RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(window_proc), hInstance: instance, lpszClassName: class, ..std::mem::zeroed() });
                let window = CreateWindowExW(WS_EX_NOACTIVATE, class, std::ptr::null(), WS_POPUP, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), instance, std::ptr::null());
                if window.is_null() {
                    return;
                }
                WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION);
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        });
    });
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match (message, wparam as u32) {
        (WM_POWERBROADCAST, PBT_APMPOWERSTATUSCHANGE) => {
            let on_battery = on_battery_power();
            if ON_BATTERY.swap(on_battery, Ordering::Relaxed) != on_battery {
                send(("$onDidChangeOnBatteryPower", vec![json!(on_battery)]));
            }
        }
        (WM_POWERBROADCAST, PBT_APMSUSPEND) => send(("$onDidSuspend", Vec::new())),
        (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC) => send(("$onDidResume", Vec::new())),
        (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK) => send(("$onDidLockScreen", Vec::new())),
        (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK) => send(("$onDidUnlockScreen", Vec::new())),
        (WM_SETTINGCHANGE, SPI_SETCLIENTAREAANIMATION | SPI_SETHIGHCONTRAST | SPI_SETSCREENREADER) => {
            SCREEN_READER.store(system_parameter(SPI_GETSCREENREADER), Ordering::Relaxed);
            DISPLAY_CHANGES.lock().unwrap().retain(|changed| changed.unbounded_send(()).is_ok());
        }
        _ => {}
    }
    // SAFETY: the arguments Windows passed this window procedure.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}
