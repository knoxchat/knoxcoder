//! `window.titleBarStyle` and `window.controlsStyle` on Linux (window.ts `getTitleBarStyle`, `getWindowControlsStyle`,
//! electron-browser titlebarPart.ts); the design and its differences from upstream are in port/notes.md, milestone 23.

#[cfg(all(test, target_os = "linux"))]
mod tests;

use std::cell::Cell;
use std::rc::Rc;

use gpui::{AnyWindowHandle, CursorStyle, Decorations, DispatchPhase, Div, InteractiveElement, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, ResizeEdge, Styled, Window, WindowDecorations, div, px};

/// A frameless window's resize border (titlebarpart.css `.resizer`, 4px, and Electron's resize border on the other
/// edges) and its corners.
const RESIZE_BORDER: Pixels = px(4.);
const RESIZE_CORNER: Pixels = px(8.);
/// GTK's `gtk-dnd-drag-threshold` default, which Chromium's views take on Linux.
const DRAG_THRESHOLD: Pixels = px(8.);

/// A press on a frameless window's title bar, until it moves the window or is released.
pub type TitleBarPress = Rc<Cell<Option<(AnyWindowHandle, Point<Pixels>)>>>;

/// The `WindowOptions::window_decorations` of a workbench window: on Linux `custom` is a frameless window (windows.ts
/// `defaultBrowserWindowOptions`, `frame: false`), the platform's default elsewhere.
pub fn window_options_decorations(native_title_bar: bool) -> Option<WindowDecorations> {
    cfg!(target_os = "linux").then(|| if native_title_bar { WindowDecorations::Server } else { WindowDecorations::Client })
}

/// Whether the workbench draws the window's frame: on Linux when the window got client decorations, which can differ
/// from what it asked for (X11 without a compositor keeps the server's, a Wayland compositor without
/// xdg-decoration gives the client's).
pub fn draws_window_frame(window: &Window) -> bool {
    cfg!(target_os = "linux") && matches!(window.window_decorations(), Decorations::Client { .. })
}

/// The edges that resize a window the workbench draws the frame of, over the rest of the window's root. An edge tiled
/// against the screen or another window, and every edge of a maximized or full screen window, does not resize.
pub fn resize_edges(window: &Window) -> Option<Div> {
    if !cfg!(target_os = "linux") || crate::full_screen::is_full_screen(window) || window.is_maximized() {
        return None;
    }
    let Decorations::Client { tiling } = window.window_decorations() else { return None };
    let edge = |id: &'static str, edge: ResizeEdge, cursor: CursorStyle| {
        div().id(id).debug_selector(move || id.to_owned()).absolute().occlude().cursor(cursor).on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            window.start_window_resize(edge);
        })
    };
    // An edge leaves its ends to the corners, and runs to the window's corner where the neighbouring edge is tiled
    // (no corner there).
    let end = |neighbour_tiled: bool| if neighbour_tiled { px(0.) } else { RESIZE_CORNER };
    let mut edges = Vec::new();
    if !tiling.top {
        edges.push(edge("window-resize-top", ResizeEdge::Top, CursorStyle::ResizeUpDown).top_0().left(end(tiling.left)).right(end(tiling.right)).h(RESIZE_BORDER));
    }
    if !tiling.bottom {
        edges.push(edge("window-resize-bottom", ResizeEdge::Bottom, CursorStyle::ResizeUpDown).bottom_0().left(end(tiling.left)).right(end(tiling.right)).h(RESIZE_BORDER));
    }
    if !tiling.left {
        edges.push(edge("window-resize-left", ResizeEdge::Left, CursorStyle::ResizeLeftRight).left_0().top(end(tiling.top)).bottom(end(tiling.bottom)).w(RESIZE_BORDER));
    }
    if !tiling.right {
        edges.push(edge("window-resize-right", ResizeEdge::Right, CursorStyle::ResizeLeftRight).right_0().top(end(tiling.top)).bottom(end(tiling.bottom)).w(RESIZE_BORDER));
    }
    if !(tiling.top || tiling.left) {
        edges.push(edge("window-resize-top-left", ResizeEdge::TopLeft, CursorStyle::ResizeUpLeftDownRight).size(RESIZE_CORNER).top_0().left_0());
    }
    if !(tiling.top || tiling.right) {
        edges.push(edge("window-resize-top-right", ResizeEdge::TopRight, CursorStyle::ResizeUpRightDownLeft).size(RESIZE_CORNER).top_0().right_0());
    }
    if !(tiling.bottom || tiling.left) {
        edges.push(edge("window-resize-bottom-left", ResizeEdge::BottomLeft, CursorStyle::ResizeUpRightDownLeft).size(RESIZE_CORNER).bottom_0().left_0());
    }
    if !(tiling.bottom || tiling.right) {
        edges.push(edge("window-resize-bottom-right", ResizeEdge::BottomRight, CursorStyle::ResizeUpLeftDownRight).size(RESIZE_CORNER).bottom_0().right_0());
    }
    Some(div().absolute().size_full().top_0().left_0().children(edges))
}

/// The title bar of a frameless window moves it once a press moved past the drag threshold (a move started on the
/// press takes the pointer to the window manager and eats the double click), and a double click maximizes it.
/// The press is followed by window-level listeners: a fast drag leaves the bar before the threshold, and a release
/// anywhere ends it.
pub fn drag_region(bar: Div, press: &TitleBarPress) -> Div {
    let tracked = press.clone();
    let tracker = gpui::canvas(|_, _, _| (), move |_, _, window, _| {
        let released = tracked.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
            let Some((pressed_in, origin)) = tracked.get().filter(|_| phase == DispatchPhase::Capture) else { return };
            if pressed_in != window.window_handle() {
                return;
            }
            if event.pressed_button != Some(MouseButton::Left) {
                return tracked.set(None);
            }
            let delta = event.position - origin;
            if delta.x.abs() > DRAG_THRESHOLD || delta.y.abs() > DRAG_THRESHOLD {
                tracked.set(None);
                window.start_window_move();
            }
        });
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, _| {
            if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                released.set(None);
            }
        });
    });
    let press = press.clone();
    bar.child(tracker.absolute().size_0()).on_mouse_down(MouseButton::Left, move |event, window, _| match event.click_count {
        2 => {
            press.set(None);
            window.zoom_window();
        }
        _ => press.set(Some((window.window_handle(), event.position))),
    })
}

impl super::Workbench {
    /// window.ts `hasNativeMenu` off macOS (`hasNativeContextMenu`): the menu of a `native` title bar, unless
    /// `window.menuStyle` is `custom`. The port draws it as a row under the desktop's title bar (`native_menu_bar`).
    pub(super) fn has_native_menu(&self) -> bool {
        cfg!(target_os = "linux") && self.native_title_bar && self.setting("window.menuStyle") != "custom"
    }

    /// layoutService.ts `shouldShowCustomTitleBar` for the main window, without the menu bar's Alt toggle.
    pub(super) fn shows_custom_title_bar(&self, window: &Window) -> bool {
        let fullscreen = crate::full_screen::is_full_screen(window);
        let native_title_bar = cfg!(target_os = "linux") && self.native_title_bar;
        match self.setting("window.customTitleBarVisibility").as_str() {
            Some("never") if native_title_bar => return false,
            Some("windowed") if fullscreen => return false,
            _ => {}
        }
        if !self.is_title_bar_empty() {
            return true;
        }
        if native_title_bar && self.has_native_menu() {
            return false;
        }
        if !fullscreen {
            return true;
        }
        cfg!(not(target_os = "macos")) && super::menubar::menubar_visibility(&self.setting("window.menuBarVisibility")) == "visible"
    }

    /// layoutService.ts `isTitleBarEmpty` for the main window.
    fn is_title_bar_empty(&self) -> bool {
        let activity_bar = self.setting("workbench.activityBar.location");
        let editor_actions = self.setting("workbench.editor.editorActionsLocation");
        let compact_menu = activity_bar == "hidden" && super::menubar::menubar_visibility(&self.setting("window.menuBarVisibility")) == "compact";
        let editor_actions_on_top = editor_actions == "titleBar" || (editor_actions == "default" && self.setting("workbench.editor.showTabs") == "none");
        !(self.setting("window.commandCenter") == true || activity_bar == "top" || activity_bar == "bottom" || compact_menu || editor_actions_on_top || self.setting("workbench.layoutControl.enabled") == true)
    }
}

/// GPUI reports a decorations mode change (X11 `request_decorations`, a Wayland xdg-decoration configure) as an
/// appearance change, which redraws nothing by itself: the title bar is a cached part view. Tiling comes with a resize.
pub fn refresh_on_decorations_change(window: &Window) {
    if cfg!(target_os = "linux") {
        window.observe_window_appearance(|window, _| window.refresh()).detach();
    }
}
