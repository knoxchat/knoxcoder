//! windowsKeyboardMapper.ts: Windows dispatches on key codes (the event's virtual key), so the layout only names the
//! key codes (`_keyCodeToLabel`), says which of them exist, and gives a `[Code]` chord the key code of its key.

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use serde_json::Value;

use super::{KeyMapping, immutable_key_code, key_code, pad, scan_code};
use crate::keybindings::key_codes::{KEY_CODES, NATIVE_WINDOWS_KEY_CODES};
use crate::keybindings::scan_codes::SCAN_CODE_INFO;
use crate::keybindings::{Chord, Os, aria_modifier_labels, ui_modifier_labels, user_settings_modifier_labels, with_modifiers};

pub struct WindowsKeyboardMapper {
    is_us_standard: bool,
    #[cfg_attr(not(any(windows, test)), expect(dead_code, reason = "read by resolve_keyboard_event"))]
    map_alt_gr_to_ctrl_alt: bool,
    code_info: HashMap<usize, KeyMapping>,
    scan_code_to_key_code: Vec<usize>,
    key_code_to_label: Vec<Option<String>>,
    key_code_exists: Vec<bool>,
}

impl WindowsKeyboardMapper {
    pub fn new(is_us_standard: bool, raw_mappings: &Value, map_alt_gr_to_ctrl_alt: bool) -> WindowsKeyboardMapper {
        let mut mapper = WindowsKeyboardMapper {
            is_us_standard,
            map_alt_gr_to_ctrl_alt,
            code_info: HashMap::new(),
            scan_code_to_key_code: vec![0; SCAN_CODE_INFO.len()],
            key_code_to_label: vec![None; KEY_CODES.len()],
            key_code_exists: vec![false; KEY_CODES.len()],
        };
        mapper.key_code_to_label[0] = Some(KEY_CODES[0].0.to_string());
        for scan_code in 0..SCAN_CODE_INFO.len() {
            if let Some(key) = immutable_key_code(scan_code) {
                mapper.scan_code_to_key_code[scan_code] = key;
                mapper.key_code_to_label[key] = Some(KEY_CODES[key].0.to_string());
                mapper.key_code_exists[key] = true;
            }
        }

        let mut produces_letter = [false; 26];
        let mut produces_letters = false;
        for (name, raw) in raw_mappings.as_object().into_iter().flatten() {
            let scan_code = scan_code(name);
            if scan_code == 0 {
                continue;
            }
            let key = native_key_code(raw["vkey"].as_str().unwrap_or_default());
            if let Some(immutable) = immutable_key_code(scan_code) {
                // NumpadComma does not always give VK_SEPARATOR, e.g. on POR - PTB.
                if key == 0 || immutable == key || name != "NumpadComma" {
                    continue;
                }
            }
            let mapping = KeyMapping::of(raw);
            let value = mapping.value.clone();
            mapper.code_info.insert(scan_code, mapping);
            mapper.scan_code_to_key_code[scan_code] = key;
            if key == 0 {
                continue;
            }
            mapper.key_code_exists[key] = true;
            let mut units = value.encode_utf16();
            mapper.key_code_to_label[key] = match (units.next(), units.next()) {
                (None, _) => None,
                (Some(_), Some(_)) => Some(value),
                (Some(unit), None) => {
                    if let Some(letter) = char::from_u32(unit.into()).filter(char::is_ascii_alphabetic) {
                        produces_letter[(letter.to_ascii_uppercase() as u8 - b'A') as usize] = true;
                        produces_letters = true;
                    }
                    Some(value.to_ascii_uppercase())
                }
            };
        }

        // Layouts that type no Latin letters (Cyrillic) keep the US letters as labels.
        for (index, letter) in ('A'..='Z').enumerate() {
            if !produces_letter[index] {
                mapper.key_code_to_label[key_code(&letter.to_string())] = Some(letter.to_string());
            }
        }
        // And, as most of the UI then shows US labels, the US labels of the other keys too.
        if !produces_letters {
            for symbol in [";", "=", ",", "-", ".", "/", "`", "[", "\\", "]", "'"] {
                mapper.key_code_to_label[key_code(symbol)] = Some(symbol.to_string());
            }
        }
        mapper
    }

    /// `_resolveChord`: a key code chord only when the layout has the key code, a `[Code]` chord as its key's code.
    pub fn resolve_chord(&self, chord: &Chord) -> Option<Chord> {
        let key = match chord.scan_code {
            Some(scan_code) => self.scan_code_to_key_code[scan_code],
            None => chord.key,
        };
        if chord.scan_code.is_some() && key == 0 || !self.key_code_exists[key] {
            return None;
        }
        Some(Chord { key, scan_code: None, ..*chord })
    }

    /// `resolveKeybinding`: every chord resolved, else nothing.
    pub fn resolve_keybinding(&self, chords: &[Chord]) -> Option<Vec<Chord>> {
        chords.iter().map(|chord| self.resolve_chord(chord)).collect::<Option<Vec<_>>>().filter(|chords| !chords.is_empty())
    }

    /// `resolveKeyboardEvent`: the event's key code, AltGr as Ctrl+Alt when `keyboard.mapAltGrToCtrlAlt` is on.
    #[cfg_attr(not(any(windows, test)), expect(dead_code, reason = "keyboard events resolve through this mapper only on Windows"))]
    pub fn resolve_keyboard_event(&self, chord: Chord, alt_graph: bool) -> Chord {
        let alt_gr = self.map_alt_gr_to_ctrl_alt && alt_graph;
        Chord { ctrl: chord.ctrl || alt_gr, alt: chord.alt || alt_gr, ..chord }
    }

    /// The boxes `KeybindingLabel.renderChord` draws on Windows: one per modifier, then the layout's key label.
    pub fn key_caps(&self, chord: &Chord) -> Vec<String> {
        let mut caps = Vec::new();
        let (labels, _) = ui_modifier_labels(Os::Windows);
        for (symbol, pressed) in labels.into_iter().zip(modifiers(chord)) {
            if pressed {
                caps.push(symbol.to_string());
            }
        }
        let key = self.chord_key(chord, self.key_label(chord.key));
        if !key.is_empty() {
            caps.push(key.to_string());
        }
        caps
    }

    /// `getUILabelForKeyCode` and `getAriaLabelForKeyCode`.
    pub fn key_label(&self, key: usize) -> &str {
        self.key_code_to_label[key].as_deref().filter(|label| !label.is_empty()).unwrap_or(KEY_CODES[0].0)
    }

    /// `getUserSettingsLabelForKeyCode`: the US names on the US layout, else the general ones (`oem_1`).
    pub fn user_settings_key(&self, key: usize) -> &'static str {
        if self.is_us_standard { KEY_CODES[key].1 } else { KEY_CODES[key].2 }
    }

    /// `__isWYSIWYG`: the arrows, and keys whose label is their user settings name.
    pub fn is_wysiwyg(&self, chords: &[Chord]) -> bool {
        chords.iter().all(|chord| matches!(KEY_CODES[chord.key].0, "LeftArrow" | "UpArrow" | "RightArrow" | "DownArrow") || self.key_label(chord.key) == self.user_settings_key(chord.key))
    }

    pub fn label(&self, chords: &[Chord]) -> String {
        let (labels, separator) = ui_modifier_labels(Os::Windows);
        let keys: Vec<String> = chords.iter().map(|chord| with_modifiers(modifiers(chord), labels, separator, self.chord_key(chord, self.key_label(chord.key)))).collect();
        keys.join(" ")
    }

    pub fn aria_label(&self, chords: &[Chord]) -> String {
        let keys: Vec<String> = chords.iter().map(|chord| with_modifiers(modifiers(chord), aria_modifier_labels(Os::Windows), "+", self.chord_key(chord, self.key_label(chord.key)))).collect();
        keys.join(" ")
    }

    pub fn user_settings_label(&self, chords: &[Chord]) -> String {
        let keys: Vec<String> = chords.iter().map(|chord| with_modifiers(modifiers(chord), user_settings_modifier_labels(Os::Windows), "+", &self.chord_key(chord, self.user_settings_key(chord.key)).to_lowercase())).collect();
        keys.join(" ")
    }

    fn chord_key<'a>(&self, chord: &Chord, key: &'a str) -> &'a str {
        let name = KEY_CODES[chord.key].0;
        let duplicate = (chord.ctrl && name == "Ctrl") || (chord.shift && name == "Shift") || (chord.alt && name == "Alt") || (chord.meta && name == "Meta");
        if duplicate { "" } else { key }
    }

    /// `dumpDebugInfo`: per layout dependent scan code (and ArrowUp and Numpad0 as samples), the character it types
    /// with no modifier, Shift, Ctrl+Alt and Ctrl+Shift+Alt, the key code chord it is and its labels.
    pub fn dump_debug_info(&self) -> String {
        let rule = "-".repeat(137);
        let mut result = vec![rule.clone()];
        let mut count = 0;
        for (scan_code, &(name, _)) in SCAN_CODE_INFO.iter().enumerate() {
            if immutable_key_code(scan_code).is_some() && !matches!(name, "ArrowUp" | "Numpad0") {
                continue;
            }
            if count % 6 == 0 {
                result.push("|       HW Code combination      |  Key  |    KeyCode combination    |          UI label         |        User settings       | WYSIWYG |".into());
                result.push(rule.clone());
            }
            count += 1;
            let mapping = self.code_info.get(&scan_code);
            for mods in [0b000u8, 0b010, 0b101, 0b111] {
                let (ctrl, shift, alt) = (mods & 1 != 0, mods & 2 != 0, mods & 4 != 0);
                let resolved = self.resolve_chord(&Chord { ctrl, shift, alt, meta: false, key: 0, scan_code: Some(scan_code) });
                let prefix = format!("{}{}{}", if ctrl { "Ctrl+" } else { "" }, if shift { "Shift+" } else { "" }, if alt { "Alt+" } else { "" });
                let out_key = produced_char(mapping, ctrl, shift, alt);
                let out_key_code = resolved.map(|chord| format!("{prefix}{}", KEY_CODES[chord.key].0));
                let ui_label = resolved.map(|chord| self.aria_label(&[chord]).replacen("Control+", "Ctrl+", 1));
                let user_settings = resolved.map(|chord| self.user_settings_label(&[chord]));
                let wysiwyg = if resolved.is_some_and(|chord| self.is_wysiwyg(&[chord])) { "       " } else { "   NO  " };
                result.push(format!(
                    "| {} | {out_key} | {} | {} |  {} | {wysiwyg} |",
                    pad(Some(&format!("{prefix}{name}")), 30),
                    pad(out_key_code.as_deref(), 25),
                    pad(ui_label.as_deref(), 25),
                    pad(user_settings.as_deref(), 25)
                ));
            }
            result.push(rule.clone());
        }
        result.join("\n")
    }
}

/// `NATIVE_WINDOWS_KEY_CODE_TO_KEY_CODE[vkey] || KeyCode.Unknown`.
pub fn native_key_code(vkey: &str) -> usize {
    NATIVE_WINDOWS_KEY_CODES.iter().find(|(name, _)| *name == vkey).map_or(0, |(_, key)| key_code(key))
}

fn modifiers(chord: &Chord) -> [bool; 4] {
    [chord.ctrl, chord.shift, chord.alt, chord.meta]
}

/// `WindowsNativeResolvedKeybinding.getProducedChar`.
fn produced_char(mapping: Option<&KeyMapping>, ctrl: bool, shift: bool, alt: bool) -> String {
    let text = match mapping {
        None => "",
        Some(mapping) if ctrl && shift && alt => &mapping.with_shift_alt_gr,
        Some(mapping) if ctrl && alt => &mapping.with_alt_gr,
        Some(mapping) if shift => &mapping.with_shift,
        Some(mapping) => &mapping.value,
    };
    if text.is_empty() { " --- ".into() } else { format!("  {text}  ") }
}

#[cfg(test)]
mod windows_key_caps_tests {
    use super::*;
    use crate::keybindings::parse_keybinding;
    use crate::keyboard_mapper::tests::raw_mapping;

    #[test]
    fn key_caps_and_alt_gr_mapping_match_windows_mapper_state() {
        let de = WindowsKeyboardMapper::new(false, &raw_mapping("win_de_ch"), true);
        let chord = de.resolve_chord(&parse_keybinding("ctrl+[KeyY]")[0]).unwrap();
        assert_eq!(de.key_caps(&chord), ["Ctrl", "Z"]);
        let alt_gr = de.resolve_keyboard_event(Chord { ctrl: false, shift: false, alt: false, meta: false, key: chord.key, scan_code: None }, true);
        assert!(alt_gr.ctrl && alt_gr.alt);
        let ctrl_only = de.resolve_chord(&parse_keybinding("ctrl")[0]).unwrap();
        assert_eq!(de.key_caps(&ctrl_only), ["Ctrl"]);
    }
}
