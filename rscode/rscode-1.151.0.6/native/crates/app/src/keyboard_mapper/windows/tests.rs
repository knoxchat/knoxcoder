//! windowsKeyboardMapper.test.ts over the upstream layout fixtures.

use serde_json::json;

use super::*;
use crate::keybindings::{electron_accelerator_in, parse_keybinding};
use crate::keyboard_mapper::tests::{fixture, raw_mapping};

fn mapper(name: &str, is_us_standard: bool) -> WindowsKeyboardMapper {
    WindowsKeyboardMapper::new(is_us_standard, &raw_mapping(name), false)
}

/// `IResolvedKeybinding`: label, aria label, electron accelerator, user settings label, WYSIWYG, dispatch parts.
type Resolved = (String, String, Option<String>, String, bool, Vec<Option<String>>);

fn resolved_of(mapper: &WindowsKeyboardMapper, chords: &[Chord]) -> Resolved {
    (
        mapper.label(chords),
        mapper.aria_label(chords),
        electron_accelerator_in(Os::Windows, chords),
        mapper.user_settings_label(chords),
        mapper.is_wysiwyg(chords),
        chords.iter().map(Chord::dispatch).collect(),
    )
}

fn resolve(mapper: &WindowsKeyboardMapper, keybinding: &str) -> Option<Resolved> {
    mapper.resolve_keybinding(&parse_keybinding(keybinding)).map(|chords| resolved_of(mapper, &chords))
}

fn resolved(label: &str, aria: &str, electron: Option<&str>, user_settings: &str, wysiwyg: bool, dispatch: &[&str]) -> Option<Resolved> {
    Some((label.into(), aria.into(), electron.map(str::to_string), user_settings.into(), wysiwyg, dispatch.iter().map(|part| Some(part.to_string())).collect()))
}

#[test]
fn mappings_match_the_fixture_dumps() {
    for (name, is_us_standard) in [("win_de_ch", false), ("win_en_us", true), ("win_por_ptb", false), ("win_ru", false)] {
        assert_eq!(mapper(name, is_us_standard).dump_debug_info(), fixture(&format!("{name}.txt")), "{name}");
    }
}

#[test]
fn de_ch_labels_the_keys_it_types() {
    let de = mapper("win_de_ch", false);
    assert_eq!(resolve(&de, "ctrl+a"), resolved("Ctrl+A", "Control+A", Some("Ctrl+A"), "ctrl+a", true, &["ctrl+A"]));
    assert_eq!(resolve(&de, "ctrl+z"), resolved("Ctrl+Z", "Control+Z", Some("Ctrl+Z"), "ctrl+z", true, &["ctrl+Z"]));
    assert_eq!(resolve(&de, "ctrl+]"), resolved("Ctrl+^", "Control+^", Some("Ctrl+]"), "ctrl+oem_6", false, &["ctrl+]"]));
    assert_eq!(resolve(&de, "shift+]"), resolved("Shift+^", "Shift+^", Some("Shift+]"), "shift+oem_6", false, &["shift+]"]));
    assert_eq!(resolve(&de, "ctrl+/"), resolved("Ctrl+§", "Control+§", Some("Ctrl+/"), "ctrl+oem_2", false, &["ctrl+/"]));
    assert_eq!(resolve(&de, "ctrl+shift+/"), resolved("Ctrl+Shift+§", "Control+Shift+§", Some("Ctrl+Shift+/"), "ctrl+shift+oem_2", false, &["ctrl+shift+/"]));
    assert_eq!(resolve(&de, "ctrl+k ctrl+\\"), resolved("Ctrl+K Ctrl+ä", "Control+K Control+ä", None, "ctrl+k ctrl+oem_5", false, &["ctrl+K", "ctrl+\\"]));
    assert_eq!(resolve(&de, "ctrl+k ctrl+="), None);
    assert_eq!(resolve(&de, "ctrl+down"), resolved("Ctrl+DownArrow", "Control+DownArrow", Some("Ctrl+Down"), "ctrl+down", true, &["ctrl+DownArrow"]));
    assert_eq!(resolve(&de, "ctrl+numpad0"), resolved("Ctrl+NumPad0", "Control+NumPad0", None, "ctrl+numpad0", true, &["ctrl+NumPad0"]));
    assert_eq!(resolve(&de, "ctrl+home"), resolved("Ctrl+Home", "Control+Home", Some("Ctrl+Home"), "ctrl+home", true, &["ctrl+Home"]));
}

/// `resolveKeyboardEvent` keeps the event's key code; AltGr counts as Ctrl+Alt with `keyboard.mapAltGrToCtrlAlt`.
#[test]
fn keyboard_events_keep_their_key_code() {
    let por = mapper("win_por_ptb", false);
    let event = |key: &str| Chord { ctrl: true, shift: false, alt: false, meta: false, key: key_code(key), scan_code: None };
    assert_eq!(resolved_of(&por, &[por.resolve_keyboard_event(event("ABNT_C1"), false)]), resolved("Ctrl+/", "Control+/", Some("Ctrl+ABNT_C1"), "ctrl+abnt_c1", false, &["ctrl+ABNT_C1"]).unwrap());
    assert_eq!(resolved_of(&por, &[por.resolve_keyboard_event(event("ABNT_C2"), false)]), resolved("Ctrl+.", "Control+.", Some("Ctrl+ABNT_C2"), "ctrl+abnt_c2", false, &["ctrl+ABNT_C2"]).unwrap());
    let us = WindowsKeyboardMapper::new(true, &raw_mapping("win_en_us"), true);
    let alt_gr_z = Chord { ctrl: false, ..event("Z") };
    assert_eq!(resolved_of(&us, &[us.resolve_keyboard_event(alt_gr_z, true)]), resolved("Ctrl+Alt+Z", "Control+Alt+Z", Some("Ctrl+Alt+Z"), "ctrl+alt+z", true, &["ctrl+alt+Z"]).unwrap());
}

/// Issues #24361 and #23513: a layout without Latin letters shows the US letters.
#[test]
fn layouts_without_latin_letters_show_the_us_letters() {
    let ru = mapper("win_ru", false);
    assert_eq!(resolve(&ru, "ctrl+k ctrl+k"), resolved("Ctrl+K Ctrl+K", "Control+K Control+K", None, "ctrl+k ctrl+k", true, &["ctrl+K", "ctrl+K"]));
    let arabic = json!({
        "KeyB": { "vkey": "VK_B", "value": "لا", "withShift": "لآ", "withAltGr": "", "withShiftAltGr": "" },
        "KeyG": { "vkey": "VK_G", "value": "ل", "withShift": "لأ", "withAltGr": "", "withShiftAltGr": "" },
    });
    let arabic = WindowsKeyboardMapper::new(false, &arabic, false);
    assert_eq!(resolve(&arabic, "ctrl+b"), resolved("Ctrl+B", "Control+B", Some("Ctrl+B"), "ctrl+b", true, &["ctrl+B"]));
}

/// A `[Code]` chord is the key code of its key on the layout.
#[test]
fn scan_code_chords_take_the_key_code_of_their_key() {
    let de = mapper("win_de_ch", false);
    assert_eq!(resolve(&de, "ctrl+[KeyY]"), resolved("Ctrl+Z", "Control+Z", Some("Ctrl+Z"), "ctrl+z", true, &["ctrl+Z"]));
}
