//! Full screen of a workbench window: windowImpl.ts `toggleFullScreen`, `setFullScreen` and `isFullScreen`. Native full
//! screen is GPUI's (AppKit `toggleFullScreen:` on macOS, a Space of its own). With `window.nativeFullScreen` off on
//! macOS it is Electron's simple full screen (`NativeWindowMac::SetSimpleFullScreen`, shell/browser/native_window_mac.mm):
//! the window covers its screen in the Space it is in while the menu bar and the Dock hide (port/notes.md, milestone 11).

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{App, Bounds, Pixels, Window, WindowBounds, WindowId};
use serde_json::Value;

/// A window in simple full screen.
struct Simple {
    /// The window's bounds before, which its stored state keeps for its full screen mode (windowImpl.ts
    /// `serializeWindowState`).
    restore_bounds: Bounds<Pixels>,
    /// What the platform changed; none on GPUI's test platform.
    saved: Option<platform::Saved>,
}

thread_local! {
    /// The windows in simple full screen. GPUI reports only native full screen (`Window::is_fullscreen`).
    static SIMPLE: RefCell<HashMap<WindowId, Simple>> = Default::default();
}

/// window.ts `useNativeFullScreen` turned around, on macOS only (windows.ts `defaultBrowserWindowOptions`): simple full
/// screen when `window.nativeFullScreen` is `false`, unless `window.nativeTabs` is on.
pub fn uses_simple_full_screen(native_full_screen: &Value, native_tabs: &Value) -> bool {
    cfg!(target_os = "macos") && *native_full_screen == Value::Bool(false) && *native_tabs != Value::Bool(true)
}

/// windows.ts `defaultBrowserWindowOptions`, `fullscreenable: false` with simple full screen: the window's green button
/// zooms instead of opening a Space.
pub fn prepare_window(window: &Window, simple: bool) {
    if simple {
        platform::prepare(window);
    }
}

/// windowImpl.ts `isFullScreen`: native or simple full screen.
pub fn is_full_screen(window: &Window) -> bool {
    window.is_fullscreen() || is_simple(window)
}

fn is_simple(window: &Window) -> bool {
    let id = window.window_handle().window_id();
    SIMPLE.with_borrow(|windows| windows.contains_key(&id))
}

/// `Window::window_bounds` with simple full screen as `Fullscreen` over the bounds it restores, as windowImpl.ts
/// `serializeWindowState` stores it.
pub fn window_bounds(window: &Window) -> WindowBounds {
    let id = window.window_handle().window_id();
    SIMPLE.with_borrow(|windows| windows.get(&id).map(|simple| WindowBounds::Fullscreen(simple.restore_bounds))).unwrap_or_else(|| window.window_bounds())
}

/// windowImpl.ts `toggleFullScreen`.
pub fn toggle_full_screen(window: &mut Window, simple: bool) {
    set_full_screen(window, !is_full_screen(window), simple);
}

/// windowImpl.ts `setFullScreen`: `setSimpleFullScreen` leaves native full screen first, `setNativeFullScreen` leaves
/// simple full screen first.
pub fn set_full_screen(window: &mut Window, full_screen: bool, simple: bool) {
    if simple {
        if window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        set_simple(window, full_screen);
    } else {
        set_simple(window, false);
        if window.is_fullscreen() != full_screen {
            window.toggle_fullscreen();
        }
    }
    // The title bar and the `isFullscreen` key read the state; a window already the size of its screen gets no resize.
    window.refresh();
}

fn set_simple(window: &mut Window, on: bool) {
    let id = window.window_handle().window_id();
    if on == SIMPLE.with_borrow(|windows| windows.contains_key(&id)) {
        return;
    }
    if on {
        let simple = Simple { restore_bounds: window.bounds(), saved: platform::enter(window) };
        SIMPLE.with_borrow_mut(|windows| windows.insert(id, simple));
    } else if let Some(simple) = SIMPLE.with_borrow_mut(|windows| windows.remove(&id))
        && let Some(saved) = simple.saved
    {
        platform::leave(window, saved);
    }
}

/// A window closed in simple full screen gives the app's menu bar and Dock back.
pub fn watch_closed_windows(cx: &mut App) {
    cx.on_window_closed(|_, id| {
        if let Some(saved) = SIMPLE.with_borrow_mut(|windows| windows.remove(&id)).and_then(|simple| simple.saved) {
            platform::closed(saved);
        }
    })
    .detach();
}

/// Off macOS full screen is always native.
#[cfg(not(target_os = "macos"))]
mod platform {
    use gpui::Window;

    pub enum Saved {}

    pub fn prepare(_: &Window) {}

    pub fn enter(_: &Window) -> Option<Saved> {
        None
    }

    pub fn leave(_: &Window, saved: Saved) {
        match saved {}
    }

    pub fn closed(saved: Saved) {
        match saved {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::uses_simple_full_screen;

    /// window.ts `useNativeFullScreen`: only a boolean `false` turns native full screen off, and native tabs keep it on.
    #[test]
    fn simple_full_screen_follows_native_full_screen_off_on_macos() {
        let simple = cfg!(target_os = "macos");
        assert_eq!(uses_simple_full_screen(&json!(false), &json!(false)), simple);
        assert_eq!(uses_simple_full_screen(&json!(false), &json!(null)), simple);
        assert!(!uses_simple_full_screen(&json!(true), &json!(false)));
        assert!(!uses_simple_full_screen(&json!(null), &json!(false)));
        assert!(!uses_simple_full_screen(&json!("false"), &json!(false)));
        assert!(!uses_simple_full_screen(&json!(false), &json!(true)));
    }
}
