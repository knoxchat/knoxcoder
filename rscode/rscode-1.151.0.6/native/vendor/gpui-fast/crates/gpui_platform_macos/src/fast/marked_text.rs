//! Keys that end an input method composition on macOS.
//!
//! With a dead key pending (U.S. input, Option-E) or a composing input method
//! (Korean 2-Set, Vietnamese Telex), AppKit handles a following Return or
//! Escape by committing the marked text and only then calling
//! `doCommandBySelector:`. By that point the input handler has no marked
//! text left, so the keystroke would reach the application as an ordinary
//! key. Whether it should is the input handler's choice
//! (`InputHandler::dispatches_key_ending_composition`): a chat box would
//! send the unfinished draft on that Enter (longbridge/gpui-kit#3456), a
//! terminal runs the line on it. Whether the key began during a composition
//! is therefore captured before AppKit sees the event, and kept for that one
//! event.

use std::cell::Cell;

use gpui::Keystroke;

thread_local! {
    /// Whether the key AppKit is handling began while text was marked.
    /// Key events arrive on the main thread, one at a time.
    static COMPOSING: Cell<bool> = const { Cell::new(false) };
}

/// Notes, before a key goes to the input context, whether text is marked.
pub(crate) fn begin_key(is_composing: bool) {
    COMPOSING.set(is_composing);
}

/// Called from `doCommandBySelector:`: whether the key only ends the
/// composition it began in, so it is not dispatched to the application.
/// `dispatches` asks the input handler, and is called only for such a key;
/// it gives `None` when the window has no input handler, which keeps
/// `InputHandler`'s default.
pub(crate) fn finishes(keystroke: &Keystroke, dispatches: impl FnOnce() -> Option<bool>) -> bool {
    COMPOSING.replace(false) && !dispatches().unwrap_or(keystroke.key != "enter")
}

#[cfg(test)]
mod tests {
    use super::{begin_key, finishes};
    use gpui::Keystroke;

    #[test]
    fn the_handler_decides_a_key_that_ends_a_composition() {
        let enter = Keystroke::parse("enter").unwrap();
        begin_key(true);
        assert!(finishes(&enter, || Some(false)));
        begin_key(true);
        assert!(!finishes(&enter, || Some(true)));
    }

    #[test]
    fn without_a_handler_enter_ends_composition_with_any_modifiers() {
        for source in ["enter", "cmd-enter", "shift-enter", "alt-enter"] {
            let keystroke = Keystroke::parse(source).unwrap();
            begin_key(true);
            assert!(finishes(&keystroke, || None), "{source}");
            begin_key(false);
            assert!(!finishes(&keystroke, || None), "{source}");
        }
    }

    #[test]
    fn without_a_handler_other_keys_reach_the_application() {
        for source in ["escape", "tab", "left", "cmd-a", "backspace"] {
            let keystroke = Keystroke::parse(source).unwrap();
            begin_key(true);
            assert!(!finishes(&keystroke, || None), "{source}");
        }
    }

    #[test]
    fn composition_state_lasts_one_key() {
        let enter = Keystroke::parse("cmd-enter").unwrap();
        begin_key(true);
        assert!(finishes(&enter, || None));
        assert!(!finishes(&enter, || None));
    }

    #[test]
    fn the_handler_is_not_asked_outside_a_composition() {
        let enter = Keystroke::parse("enter").unwrap();
        begin_key(false);
        assert!(!finishes(&enter, || panic!("asked")));
    }
}
