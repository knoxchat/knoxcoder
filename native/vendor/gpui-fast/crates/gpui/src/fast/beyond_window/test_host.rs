//! The test platform's popup host: off until a test gives a window a room
//! ([`crate::Window::simulate_popup_room`]); then it records what it is
//! asked to show.

use gpui_util::collections::FxHashMap;

use crate::{Bounds, Pixels, Point, Scene, TestWindow, Window};

use super::{PlatformPopupHost, PopupFrame};

/// The [`TestWindow`] field.
#[derive(Default)]
pub(crate) struct TestPopupHost {
    room: Option<Bounds<Pixels>>,
    /// The visible areas of further screens, in window coordinates: a popup
    /// attached in one of them gets it instead of `room`.
    pub(crate) screens: Vec<Bounds<Pixels>>,
    /// The popups shown, by id, with how many operations each last drew.
    pub(crate) shown: FxHashMap<u64, (PopupFrame, usize)>,
    /// How many times a popup was presented, and hidden.
    pub(crate) presents: usize,
    pub(crate) hides: usize,
    /// The host places popups itself, as Wayland's does.
    pub(crate) places: bool,
    /// Where the host placed popups, by id, until GPUI asks.
    pub(crate) placements: FxHashMap<u64, (Bounds<Pixels>, Bounds<Pixels>)>,
}

/// `PlatformWindow::popup_host` of a [`TestWindow`].
pub(crate) fn host(window: &TestWindow) -> Option<&dyn PlatformPopupHost> {
    let simulated = window.0.lock().fast_popup_host.room.is_some();
    simulated.then_some(window as &dyn PlatformPopupHost)
}

pub(crate) fn set_room(window: &mut Window, room: Option<Bounds<Pixels>>) {
    if let Some(test_window) = window.platform_window.as_test() {
        test_window.0.lock().fast_popup_host.room = room;
    }
}

/// Gives the test platform's host of `window` further screens, whose
/// visible areas are `screens` (window coordinates); the room it was given
/// is the window's screen.
#[cfg(test)]
pub(crate) fn set_screens(window: &mut Window, screens: Vec<Bounds<Pixels>>) {
    if let Some(test_window) = window.platform_window.as_test() {
        test_window.0.lock().fast_popup_host.screens = screens;
    }
}

/// Has the test platform's host of `window` place popups itself, as a
/// Wayland compositor does.
#[cfg(test)]
pub(crate) fn place_popups(window: &mut Window) {
    if let Some(test_window) = window.platform_window.as_test() {
        let mut state = test_window.0.lock();
        let host = &mut state.fast_popup_host;
        host.places = true;
        host.room.get_or_insert_with(Bounds::default);
    }
}

/// The test platform's host of `window` placed popup `popup` at `placed`,
/// from where it was last laid out.
#[cfg(test)]
pub(crate) fn simulate_placement(window: &mut Window, popup: u64, placed: Bounds<Pixels>) {
    if let Some(test_window) = window.platform_window.as_test() {
        let mut state = test_window.0.lock();
        let host = &mut state.fast_popup_host;
        let frame = &host.shown[&popup].0;
        let shift = frame
            .anchored()
            .map_or_else(Default::default, |anchored| anchored.shift);
        let laid_out = Bounds::new(frame.bounds().origin - shift, frame.bounds().size);
        host.placements.insert(popup, (laid_out, placed));
    }
}

/// What the test platform's host of `window` shows, presented and hid.
#[cfg(test)]
pub(crate) fn with_host<R>(window: &mut Window, f: impl FnOnce(&TestPopupHost) -> R) -> R {
    let test_window = window
        .platform_window
        .as_test()
        .expect("a test platform window");
    f(&test_window.0.lock().fast_popup_host)
}

impl PlatformPopupHost for TestWindow {
    fn popup_room(&self, at: Point<Pixels>) -> Option<Bounds<Pixels>> {
        let state = self.0.lock();
        let host = &state.fast_popup_host;
        host.screens
            .iter()
            .find(|screen| screen.contains(&at))
            .copied()
            .or(host.room)
    }

    fn present_popup(&self, popup: &PopupFrame, scene: &Scene) {
        let mut state = self.0.lock();
        let host = &mut state.fast_popup_host;
        host.presents += 1;
        host.shown
            .insert(popup.id(), (popup.clone(), scene.paint_operations.len()));
    }

    fn places_popups(&self) -> bool {
        self.0.lock().fast_popup_host.places
    }

    fn take_popup_placement(&self, popup: u64) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
        self.0.lock().fast_popup_host.placements.remove(&popup)
    }

    fn hide_popup(&self, popup: u64) {
        let mut state = self.0.lock();
        let host = &mut state.fast_popup_host;
        host.hides += 1;
        host.shown.remove(&popup);
    }
}
