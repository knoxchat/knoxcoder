//! xterm.js `KittyKeyboard` (common/input/KittyKeyboard.ts): the bytes a key sends once a program asked for the kitty
//! keyboard protocol with `CSI > flags u`. libghostty-vt keeps the flags; `keys.rs` has the encoding without them.

use gpui::Keystroke;

use super::keys;

/// `KittyKeyboardFlags`.
const DISAMBIGUATE_ESCAPE_CODES: u8 = 1;
const REPORT_EVENT_TYPES: u8 = 1 << 1;
const REPORT_ALTERNATE_KEYS: u8 = 1 << 2;
const REPORT_ALL_KEYS_AS_ESCAPE_CODES: u8 = 1 << 3;
const REPORT_ASSOCIATED_TEXT: u8 = 1 << 4;

const ENTER: u32 = 13;
const TAB: u32 = 9;
const BACKSPACE: u32 = 127;

/// Whether a program with these flags wants key releases (keyboardService.ts `evaluateKeyUp`).
pub fn reports_releases(flags: u8) -> bool {
    flags & REPORT_EVENT_TYPES != 0
}

/// The parts of a DOM keyboard event the protocol reads.
#[derive(Clone, Debug)]
pub struct KeyEvent<'a> {
    keystroke: &'a Keystroke,
    /// The DOM `code`, known on macOS only.
    code: Option<&'static str>,
    /// GPUI drops Shift from the keystroke of a character Shift types (`_`).
    shift: bool,
    repeat: bool,
    release: bool,
}

/// `_csiLetterKeys`, `_ss3FunctionKeys`, `_csiTildeKeys` and `_functionalKeyCodes`.
enum FunctionKey {
    CsiLetter(char),
    Ss3(char),
    Tilde(u8),
    Code(u32),
}

fn function_key(key: &str) -> Option<FunctionKey> {
    use FunctionKey::*;
    Some(match key {
        "up" => CsiLetter('A'),
        "down" => CsiLetter('B'),
        "right" => CsiLetter('C'),
        "left" => CsiLetter('D'),
        "home" => CsiLetter('H'),
        "end" => CsiLetter('F'),
        "f1" => Ss3('P'),
        "f2" => Ss3('Q'),
        "f3" => Ss3('R'),
        "f4" => Ss3('S'),
        "insert" => Tilde(2),
        "delete" => Tilde(3),
        "pageup" => Tilde(5),
        "pagedown" => Tilde(6),
        "f5" => Tilde(15),
        "f6" => Tilde(17),
        "f7" => Tilde(18),
        "f8" => Tilde(19),
        "f9" => Tilde(20),
        "f10" => Tilde(21),
        "f11" => Tilde(23),
        "f12" => Tilde(24),
        "escape" => Code(27),
        "enter" => Code(ENTER),
        "tab" => Code(TAB),
        "backspace" => Code(BACKSPACE),
        _ => Code(57376 - 13 + key.strip_prefix('f')?.parse::<u32>().ok().filter(|number| (13..=25).contains(number))?),
    })
}

/// `_getNumpadKeyCode`.
fn numpad_code(code: &str) -> Option<u32> {
    let suffix = code.strip_prefix("Numpad")?;
    Some(match suffix {
        "Decimal" => 57409,
        "Divide" => 57410,
        "Multiply" => 57411,
        "Subtract" => 57412,
        "Add" => 57413,
        "Enter" => 57414,
        "Equal" => 57415,
        _ => 57399 + suffix.parse::<u32>().ok().filter(|digit| *digit <= 9)?,
    })
}

impl<'a> KeyEvent<'a> {
    /// `shift` is the window's Shift state, for the keystrokes GPUI drops it from.
    pub fn new(keystroke: &'a Keystroke, shift: bool, release: bool) -> Self {
        #[cfg(target_os = "macos")]
        if let Some((code, shift, repeat)) = crate::keyboard_layout::current_physical_key(release) {
            return Self { keystroke, code: Some(code), shift, repeat, release };
        }
        Self { keystroke, code: None, shift: shift || keystroke.modifiers.shift, repeat: false, release }
    }

    #[cfg(target_os = "macos")]
    pub fn is_numpad(&self) -> bool {
        self.code.and_then(numpad_code).is_some()
    }

    /// CoreBrowserTerminal.ts `_isThirdLevelShift` on key down: Option on macOS and AltGr on Windows type text.
    pub fn is_third_level_shift(&self, mac_option_is_meta: bool) -> bool {
        let m = &self.keystroke.modifiers;
        match crate::keybindings::OS {
            crate::keybindings::Os::Macintosh => keys::is_third_level_shift(self.keystroke, mac_option_is_meta),
            crate::keybindings::Os::Windows => m.alt && m.control && !m.platform && self.character().is_some_and(|character| character != ' '),
            crate::keybindings::Os::Linux => false,
        }
    }

    /// macOS: Cmd with a character that no keybinding takes stays with the app, as the port sees a key before the
    /// menu does (Cmd+H, Cmd+M, Cmd+`).
    pub fn is_menu_key(&self) -> bool {
        crate::keybindings::OS == crate::keybindings::Os::Macintosh && self.keystroke.modifiers.platform && self.character().is_some()
    }

    /// `KeyboardEvent.key` of a key that types one UTF-16 unit; none for every other key.
    fn character(&self) -> Option<char> {
        let single = |text: &str| {
            let mut characters = text.chars();
            characters.next().filter(|character| characters.next().is_none() && character.len_utf16() == 1 && !character.is_control())
        };
        let key = self.keystroke.key.as_str();
        if function_key(key).is_some() {
            return None;
        }
        if let Some(character) = self.keystroke.key_char.as_deref().and_then(single) {
            return Some(character);
        }
        match single(key) {
            Some(character) if self.keystroke.modifiers.shift && character.is_ascii_lowercase() => Some(character.to_ascii_uppercase()),
            Some(character) if self.keystroke.modifiers.shift => Some(keys::shifted(character)),
            None if key == "space" => Some(' '),
            character => character,
        }
    }

    /// `_getKeyCode` of a key that types `character`: its unshifted code point.
    fn character_code(&self, character: char, mac_option_is_meta: bool) -> u32 {
        let option_as_alt = mac_option_is_meta && crate::keybindings::OS == crate::keybindings::Os::Macintosh && self.keystroke.modifiers.alt;
        if self.shift || option_as_alt {
            let key = match self.code {
                Some(code) => code.strip_prefix("Digit").or_else(|| code.strip_prefix("Key")).unwrap_or_default(),
                None => &self.keystroke.key,
            };
            if let [byte] = key.as_bytes() && byte.is_ascii_alphanumeric() {
                return byte.to_ascii_lowercase().into();
            }
        }
        character.to_ascii_lowercase().into()
    }

    /// `evaluate`: what the key sends; none when the protocol does not report it.
    pub fn evaluate(&self, flags: u8, mac_option_is_meta: bool) -> Option<String> {
        let report_events = reports_releases(flags);
        let report_all = flags & REPORT_ALL_KEYS_AS_ESCAPE_CODES != 0;
        if self.release && !report_events {
            return None;
        }
        let m = &self.keystroke.modifiers;
        let bits = self.shift as u8 | (m.alt as u8) << 1 | (m.control as u8) << 2 | (m.platform as u8) << 3;
        // `_encodeModifiers`: 0 without modifiers.
        let modifiers = if bits > 0 { bits + 1 } else { 0 };
        let event_type = match (self.release, self.repeat) {
            (true, _) => 3,
            (_, true) => 2,
            _ => 1,
        };
        // The `;modifiers:event` parameter of the legacy forms.
        let parameter = match (modifiers, report_events && event_type != 1) {
            (0, false) => None,
            (_, false) => Some(modifiers.to_string()),
            (_, true) => Some(format!("{}:{event_type}", modifiers.max(1))),
        };

        let numpad = self.code.and_then(numpad_code);
        let character = self.character();
        let key_code = match (function_key(&self.keystroke.key), character) {
            (Some(FunctionKey::CsiLetter(letter)), _) => return Some(parameter.map_or_else(|| format!("\x1b[{letter}"), |parameter| format!("\x1b[1;{parameter}{letter}"))),
            (Some(FunctionKey::Ss3(letter)), _) => return Some(parameter.map_or_else(|| format!("\x1bO{letter}"), |parameter| format!("\x1b[1;{parameter}{letter}"))),
            (Some(FunctionKey::Tilde(number)), _) => return Some(parameter.map_or_else(|| format!("\x1b[{number}~"), |parameter| format!("\x1b[{number};{parameter}~"))),
            (Some(FunctionKey::Code(code)), _) => numpad.unwrap_or(code),
            (None, Some(character)) => numpad.unwrap_or_else(|| self.character_code(character, mac_option_is_meta)),
            // Text of several units (an emoji) comes from the input event, not from a key.
            (None, None) => {
                let text = self.keystroke.key_char.as_deref()?;
                return (!self.release && !text.is_empty() && !text.contains(char::is_control) && !m.control && !m.alt && !m.platform).then(|| text.to_owned());
            }
        };

        // Enter, Tab and Backspace keep their bytes unless modified, and have no release without Report All Keys.
        let special = matches!(key_code, ENTER | TAB | BACKSPACE);
        if special && self.release && !report_all {
            return None;
        }
        let functional = numpad.is_some() || character.is_none();
        let disambiguates = flags & DISAMBIGUATE_ESCAPE_CODES != 0 || report_events;
        let modified = if character.is_none() { bits > 0 } else { bits > 1 };
        if !(report_all || self.release || disambiguates && (functional && !special || modified)) {
            return match key_code {
                ENTER => Some("\r".into()),
                TAB => Some("\t".into()),
                BACKSPACE => Some("\x7f".into()),
                _ => character.filter(|_| !m.control && !m.alt && !m.platform).map(String::from),
            };
        }

        // `_buildCsiUSequence`.
        let character = character.filter(|_| !functional);
        let mut sequence = format!("\x1b[{key_code}");
        if let Some(shifted) = character.filter(|_| flags & REPORT_ALTERNATE_KEYS != 0 && self.shift) {
            sequence += &format!(":{}", shifted as u32);
        }
        let text = character.filter(|_| flags & REPORT_ASSOCIATED_TEXT != 0 && !self.release && !m.control);
        let event = Some(event_type).filter(|event| report_events && *event != 1 && (self.release || text.is_none()));
        if modifiers > 0 || event.is_some() || text.is_some() {
            sequence.push(';');
            if modifiers > 0 || event.is_some() {
                sequence += &modifiers.max(1).to_string();
            }
            if let Some(event) = event {
                sequence += &format!(":{event}");
            }
        }
        if let Some(text) = text {
            sequence += &format!(";{}", text as u32);
        }
        sequence.push('u');
        Some(sequence)
    }
}

#[cfg(test)]
mod tests;
