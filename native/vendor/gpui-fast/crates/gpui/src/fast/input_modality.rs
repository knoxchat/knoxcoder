//! Which key presses switch a window to keyboard modality.
//!
//! Keyboard modality is what `Window::last_input_was_keyboard` reports: focus
//! rings show only in it, and hover is hidden while it lasts. Upstream switches
//! to it on every key press, so a shortcut such as `cmd-w` or `ctrl-c` makes a
//! focus ring appear on whatever a mouse click focused, even though the focus
//! did not move and the user is not navigating with the keyboard.
//!
//! Browsers decide `:focus-visible` the same way minus the shortcuts: a key
//! press held with the platform key (`cmd` / `super` / `win`) or `control` is a
//! command, not navigation, and leaves the modality as it was. `alt` and
//! `shift` still count: `alt` types characters on macOS and moves by word in
//! text, `shift-tab` moves focus. A key press that prefers character input
//! (AltGr on Windows reports `control` and `alt`) is typing, so it counts too.

use crate::KeyDownEvent;

/// Whether `event` switches the window to keyboard modality.
pub(crate) fn counts_as_keyboard(event: &KeyDownEvent) -> bool {
    let modifiers = &event.keystroke.modifiers;
    event.prefer_character_input || !(modifiers.platform || modifiers.control)
}

#[cfg(test)]
mod tests {
    use super::counts_as_keyboard;
    use crate::{KeyDownEvent, Keystroke};

    fn key_down(keystroke: &'static str, prefer_character_input: bool) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke::parse(keystroke).unwrap(),
            is_held: false,
            prefer_character_input,
        }
    }

    #[test]
    fn navigation_and_typing_count() {
        for keystroke in [
            "tab",
            "shift-tab",
            "down",
            "enter",
            "space",
            "a",
            "alt-left",
        ] {
            assert!(
                counts_as_keyboard(&key_down(keystroke, false)),
                "{keystroke} counts"
            );
        }
    }

    #[test]
    fn shortcuts_do_not_count() {
        for keystroke in [
            "cmd-w",
            "cmd-c",
            "ctrl-c",
            "ctrl-w",
            "cmd-shift-p",
            "ctrl-tab",
        ] {
            assert!(
                !counts_as_keyboard(&key_down(keystroke, false)),
                "{keystroke} does not count"
            );
        }
    }

    #[test]
    fn altgr_typing_counts() {
        assert!(counts_as_keyboard(&key_down("ctrl-alt-q", true)));
    }
}
