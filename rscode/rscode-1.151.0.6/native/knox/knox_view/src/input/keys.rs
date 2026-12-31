// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a key does in the composer and in its pickers (`knoxGuiInput/keys.ts`).

/// Enter and Tab are ignored this long after an input method ended a composition: some deliver the Enter that confirms a
/// candidate only then.
pub const IME_SUBMIT_GUARD_MS: i64 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Char(char),
}

impl Key {
    /// Where an arrow, Home or End goes from a tab in a row of `count`.
    pub(crate) fn next_tab(self, index: usize, count: usize) -> Option<usize> {
        match self {
            Self::Right => Some((index + 1) % count),
            Self::Left => Some((index + count - 1) % count),
            Self::Home => Some(0),
            Self::End => Some(count - 1),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPress {
    pub key: Key,
    pub shift: bool,
    pub alt: bool,
    /// Command or Control.
    pub meta: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerAction {
    Move(usize),
    Select,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// `alt` inverts whether the active file goes along.
    Submit {
        alt: bool,
    },
    NewLine,
    /// Command-Backspace: stops the answer.
    Stop,
    AcceptDiffs,
    RejectDiffs,
    HistoryPrevious,
    HistoryNext,
    Picker(PickerAction),
    ExitSubmenu,
    Undo,
    Redo,
}

/// The open `@`, `/` or `#` picker.
#[derive(Clone, Copy, Debug, Default)]
pub struct PickerState {
    pub in_submenu: bool,
    pub selected: usize,
    pub count: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct KeyContext {
    pub picker: Option<PickerState>,
    pub is_streaming: bool,
    pub caret_at_start: bool,
    pub caret_at_end: bool,
    /// An input method composes a character.
    pub composing: bool,
    /// When the last composition ended, in ms.
    pub composed_at: Option<i64>,
}

fn picker_action(key: Key, picker: PickerState) -> Option<PickerAction> {
    let PickerState { selected, count, .. } = picker;
    let wrap = |index: usize| if count == 0 { 0 } else { index % count };
    Some(match key {
        Key::Up => PickerAction::Move(wrap(selected + count.saturating_sub(1))),
        Key::Down => PickerAction::Move(wrap(selected + 1)),
        Key::Home => PickerAction::Move(0),
        Key::End => PickerAction::Move(count.saturating_sub(1)),
        Key::Enter | Key::Tab => PickerAction::Select,
        Key::Escape => PickerAction::Close,
        Key::Char(' ') if count == 1 => PickerAction::Select,
        _ => return None,
    })
}

/// `None` leaves the key to the text field.
pub fn key_action(press: KeyPress, context: &KeyContext, now: i64) -> Option<KeyAction> {
    let KeyPress { key, shift, alt, meta } = press;
    if context.composing {
        return None;
    }
    if matches!(key, Key::Enter | Key::Tab) && context.composed_at.is_some_and(|at| at + IME_SUBMIT_GUARD_MS > now) {
        return None;
    }
    let letter = if let Key::Char(c) = key { Some(c.to_ascii_lowercase()) } else { None };
    match (letter, key) {
        (Some('z'), _) if meta && !alt => return Some(if shift { KeyAction::Redo } else { KeyAction::Undo }),
        (Some('y'), _) if meta && !alt && !shift => return Some(KeyAction::Redo),
        (_, Key::Enter) if meta && shift => return Some(KeyAction::AcceptDiffs),
        (_, Key::Backspace) if meta && shift => return Some(KeyAction::RejectDiffs),
        (_, Key::Backspace) if meta => return context.is_streaming.then_some(KeyAction::Stop),
        (_, Key::Enter) if meta || alt && !shift => return Some(KeyAction::Submit { alt }),
        _ => {}
    }
    if let Some(picker) = context.picker {
        if key == Key::Left && picker.in_submenu {
            return Some(KeyAction::ExitSubmenu);
        }
        return picker_action(key, picker).map(KeyAction::Picker);
    }
    match key {
        Key::Enter if shift => Some(KeyAction::NewLine),
        Key::Enter => Some(KeyAction::Submit { alt }),
        Key::Up if context.caret_at_start => Some(KeyAction::HistoryPrevious),
        Key::Down if context.caret_at_end => Some(KeyAction::HistoryNext),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: Key) -> KeyPress {
        KeyPress { key, shift: false, alt: false, meta: false }
    }

    #[test]
    fn keys_of_the_composer() {
        let context = KeyContext { caret_at_start: true, ..Default::default() };
        let shift = |press: KeyPress| KeyPress { shift: true, ..press };
        let alt = |press: KeyPress| KeyPress { alt: true, ..press };
        let meta = |press: KeyPress| KeyPress { meta: true, ..press };
        for (press, expected) in [
            (press(Key::Enter), Some(KeyAction::Submit { alt: false })),
            (shift(press(Key::Enter)), Some(KeyAction::NewLine)),
            (alt(press(Key::Enter)), Some(KeyAction::Submit { alt: true })),
            (meta(press(Key::Enter)), Some(KeyAction::Submit { alt: false })),
            (alt(meta(press(Key::Enter))), Some(KeyAction::Submit { alt: true })),
            (meta(shift(press(Key::Enter))), Some(KeyAction::AcceptDiffs)),
            (meta(shift(press(Key::Backspace))), Some(KeyAction::RejectDiffs)),
            (meta(press(Key::Backspace)), None),
            (press(Key::Backspace), None),
            (meta(press(Key::Char('z'))), Some(KeyAction::Undo)),
            (meta(shift(press(Key::Char('Z')))), Some(KeyAction::Redo)),
            (meta(press(Key::Char('y'))), Some(KeyAction::Redo)),
            (press(Key::Up), Some(KeyAction::HistoryPrevious)),
            (press(Key::Down), None),
            (press(Key::Tab), None),
        ] {
            assert_eq!(key_action(press, &context, 0), expected, "{press:?}");
        }
        let streaming = KeyContext { is_streaming: true, ..context };
        assert_eq!(key_action(meta(press(Key::Backspace)), &streaming, 0), Some(KeyAction::Stop));
    }

    #[test]
    fn keys_of_a_picker() {
        let action = |key, picker| key_action(press(key), &KeyContext { picker: Some(picker), caret_at_start: true, ..Default::default() }, 0);
        let picker = PickerState { in_submenu: false, selected: 0, count: 3 };
        for (key, expected) in [
            (Key::Up, Some(PickerAction::Move(2))),
            (Key::Down, Some(PickerAction::Move(1))),
            (Key::End, Some(PickerAction::Move(2))),
            (Key::Home, Some(PickerAction::Move(0))),
            (Key::Tab, Some(PickerAction::Select)),
            (Key::Escape, Some(PickerAction::Close)),
            (Key::Char(' '), None),
            (Key::Left, None),
        ] {
            assert_eq!(action(key, picker), expected.map(KeyAction::Picker), "{key:?}");
        }
        assert_eq!(action(Key::Left, PickerState { in_submenu: true, ..picker }), Some(KeyAction::ExitSubmenu));
        assert_eq!(action(Key::Char(' '), PickerState { count: 1, ..picker }), Some(KeyAction::Picker(PickerAction::Select)));
        assert_eq!(action(Key::Up, PickerState::default()), Some(KeyAction::Picker(PickerAction::Move(0))));
    }

    #[test]
    fn an_input_method_keeps_its_keys() {
        let composing = KeyContext { composing: true, ..Default::default() };
        assert_eq!(key_action(press(Key::Enter), &composing, 0), None);
        let composed = KeyContext { composed_at: Some(1000), ..Default::default() };
        assert_eq!(key_action(press(Key::Enter), &composed, 1099), None);
        assert_eq!(key_action(press(Key::Enter), &composed, 1100), Some(KeyAction::Submit { alt: false }));
    }
}
