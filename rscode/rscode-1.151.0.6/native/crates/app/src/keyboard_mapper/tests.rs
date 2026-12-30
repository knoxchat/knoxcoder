//! macLinuxKeyboardMapper.test.ts, the macOS suites and Linux en_us cases, over the upstream layout fixtures.

use std::path::Path;

use serde_json::{Map, Value};

use super::*;
use crate::keybindings::parse_keybinding;

pub(crate) fn fixture(name: &str) -> String {
    let path = Path::new(env!("VSCODE_SRC")).join("src/vs/workbench/services/keybinding/test/node").join(name);
    std::fs::read_to_string(path).unwrap().replace("\r\n", "\n")
}

/// `readRawMapping`: the fixture's `define({ Code: { name: 'text', nameIsDeadKey: false }, ... })` object literal.
pub(crate) fn raw_mapping(name: &str) -> Value {
    let mut mapping = Map::new();
    let mut current: Option<(String, Map<String, Value>)> = None;
    for line in fixture(&format!("{name}.js")).lines() {
        let line = line.trim();
        if let Some(code) = line.strip_suffix(": {") {
            current = Some((code.to_string(), Map::new()));
        } else if line.starts_with('}') {
            if let Some((code, entry)) = current.take() {
                mapping.insert(code, Value::Object(entry));
            }
        } else if let (Some((_, entry)), Some((key, value))) = (current.as_mut(), line.trim_end_matches(',').split_once(": ")) {
            let value = match value.strip_prefix('\'').and_then(|value| value.strip_suffix('\'')) {
                Some(text) => Value::from(text.replace("\\'", "'").replace("\\\"", "\"").replace("\\\\", "\\")),
                None => Value::from(value == "true"),
            };
            entry.insert(key.to_string(), value);
        }
    }
    Value::Object(mapping)
}

/// A mapper of the macOS fixtures, created with `OperatingSystem.Macintosh` as macLinuxKeyboardMapper.test.ts does.
fn mapper(name: &str, is_us_standard: bool) -> KeyboardMapper {
    KeyboardMapper { linux: false, os: Os::Macintosh, ..KeyboardMapper::new(is_us_standard, &raw_mapping(name), false) }
}

/// `IResolvedKeybinding`: label, aria label, electron accelerator, user settings label, WYSIWYG, dispatch parts,
/// single modifier dispatch parts.
type Resolved = (Option<String>, Option<String>, Option<String>, Option<String>, bool, Vec<Option<String>>, Vec<Option<&'static str>>);

fn resolved_of(mapper: &KeyboardMapper, chords: &[ScanCodeChord]) -> Resolved {
    (
        mapper.label(chords),
        mapper.aria_label(chords),
        mapper.electron_accelerator(chords),
        mapper.user_settings_label(chords),
        mapper.is_wysiwyg_keybinding(chords),
        chords.iter().map(|chord| mapper.dispatch(chord)).collect(),
        chords.iter().map(|chord| mapper.single_modifier_dispatch(chord)).collect(),
    )
}

fn resolved(label: &str, aria: &str, electron: Option<&str>, user_settings: &str, wysiwyg: bool, dispatch: &[Option<&str>]) -> Resolved {
    let dispatch: Vec<Option<String>> = dispatch.iter().map(|part| part.map(str::to_string)).collect();
    let single = vec![None; dispatch.len()];
    (Some(label.into()), Some(aria.into()), electron.map(str::to_string), Some(user_settings.into()), wysiwyg, dispatch, single)
}

fn resolve_keybinding(mapper: &KeyboardMapper, keybinding: &str) -> Vec<Resolved> {
    mapper.resolve_keybinding(&parse_keybinding(keybinding)).iter().map(|chords| resolved_of(mapper, chords)).collect()
}

fn resolve_event(mapper: &KeyboardMapper, meta: bool, code: &str) -> Resolved {
    let code = SCAN_CODE_INFO[scan_code(code)].0;
    resolved_of(mapper, &[mapper.resolve_keyboard_event(KeyEvent { code, ctrl: false, shift: false, alt: false, meta }, None, false)])
}

/// `_assertKeybindingTranslation`: the scan code combos of a key code chord as user settings labels of scan codes.
fn translation(mapper: &KeyboardMapper, keybinding: &str) -> Vec<String> {
    let chord = parse_keybinding(keybinding)[0];
    let chords = mapper.key_code_chord_to_scan_code_chords(&chord);
    chords.iter().map(|chord| with_modifiers(chord.modifiers(), ["ctrl", "shift", "alt", "cmd"], "+", SCAN_CODE_INFO[chord.scan_code].0)).collect()
}

#[test]
fn mac_de_ch_mapping() {
    assert_eq!(mapper("mac_de_ch", false).dump_debug_info(), fixture("mac_de_ch.txt"));
}

#[test]
fn mac_en_us_mapping() {
    assert_eq!(mapper("mac_en_us", true).dump_debug_info(), fixture("mac_en_us.txt"));
}

#[test]
fn mac_zh_hant_mapping() {
    assert_eq!(mapper("mac_zh_hant", false).dump_debug_info(), fixture("mac_zh_hant.txt"));
}

#[test]
fn mac_zh_hant2_mapping() {
    assert_eq!(mapper("mac_zh_hant2", false).dump_debug_info(), fixture("mac_zh_hant2.txt"));
}

#[test]
fn mac_de_ch_kb_to_hw() {
    let mapper = mapper("mac_de_ch", false);
    assert_eq!(translation(&mapper, "cmd+1"), ["cmd+Digit1"]);
    assert_eq!(translation(&mapper, "cmd+b"), ["cmd+KeyB"]);
    assert_eq!(translation(&mapper, "shift+cmd+b"), ["shift+cmd+KeyB"]);
    assert_eq!(translation(&mapper, "ctrl+shift+alt+cmd+b"), ["ctrl+shift+alt+cmd+KeyB"]);
    assert_eq!(translation(&mapper, "cmd+z"), ["cmd+KeyY"]);
    assert_eq!(translation(&mapper, "cmd+y"), ["cmd+KeyZ"]);
    assert_eq!(translation(&mapper, "cmd+/"), ["shift+cmd+Digit7"]);
}

#[test]
fn mac_de_ch_resolve() {
    let mapper = mapper("mac_de_ch", false);
    let one = |keybinding| resolve_keybinding(&mapper, keybinding);
    assert_eq!(one("cmd+a"), [resolved("⌘A", "Command+A", Some("Cmd+A"), "cmd+a", true, &[Some("meta+[KeyA]")])]);
    assert_eq!(one("cmd+b"), [resolved("⌘B", "Command+B", Some("Cmd+B"), "cmd+b", true, &[Some("meta+[KeyB]")])]);
    assert_eq!(one("cmd+z"), [resolved("⌘Z", "Command+Z", Some("Cmd+Z"), "cmd+z", true, &[Some("meta+[KeyY]")])]);
    assert_eq!(resolve_event(&mapper, true, "KeyY"), resolved("⌘Z", "Command+Z", Some("Cmd+Z"), "cmd+z", true, &[Some("meta+[KeyY]")]));
    assert_eq!(one("cmd+]"), [resolved("⌃⌥⌘6", "Control+Option+Command+6", Some("Ctrl+Alt+Cmd+6"), "ctrl+alt+cmd+6", true, &[Some("ctrl+alt+meta+[Digit6]")])]);
    assert_eq!(resolve_event(&mapper, true, "BracketRight"), resolved("⌘¨", "Command+¨", None, "cmd+[BracketRight]", false, &[Some("meta+[BracketRight]")]));
    assert_eq!(one("shift+]"), [resolved("⌃⌥9", "Control+Option+9", Some("Ctrl+Alt+9"), "ctrl+alt+9", true, &[Some("ctrl+alt+[Digit9]")])]);
    assert_eq!(one("cmd+/"), [resolved("⇧⌘7", "Shift+Command+7", Some("Shift+Cmd+7"), "shift+cmd+7", true, &[Some("shift+meta+[Digit7]")])]);
    assert_eq!(one("cmd+shift+/"), [resolved("⇧⌘'", "Shift+Command+'", None, "shift+cmd+[Minus]", false, &[Some("shift+meta+[Minus]")])]);
    assert_eq!(
        one("cmd+k cmd+\\"),
        [resolved("⌘K ⌃⇧⌥⌘7", "Command+K Control+Shift+Option+Command+7", None, "cmd+k ctrl+shift+alt+cmd+7", true, &[Some("meta+[KeyK]"), Some("ctrl+shift+alt+meta+[Digit7]")])]
    );
    assert_eq!(one("cmd+k cmd+="), [resolved("⌘K ⇧⌘0", "Command+K Shift+Command+0", None, "cmd+k shift+cmd+0", true, &[Some("meta+[KeyK]"), Some("shift+meta+[Digit0]")])]);
    assert_eq!(one("cmd+down"), [resolved("⌘↓", "Command+DownArrow", Some("Cmd+Down"), "cmd+down", true, &[Some("meta+[ArrowDown]")])]);
    assert_eq!(one("cmd+numpad0"), [resolved("⌘NumPad0", "Command+NumPad0", None, "cmd+numpad0", true, &[Some("meta+[Numpad0]")])]);
    assert_eq!(one("cmd+home"), [resolved("⌘Home", "Command+Home", Some("Cmd+Home"), "cmd+home", true, &[Some("meta+[Home]")])]);
    assert_eq!(resolve_event(&mapper, true, "Home"), resolved("⌘Home", "Command+Home", Some("Cmd+Home"), "cmd+home", true, &[Some("meta+[Home]")]));
    assert_eq!(one("cmd+[comma] cmd+/"), [resolved("⌘, ⇧⌘7", "Command+, Shift+Command+7", None, "cmd+[Comma] shift+cmd+7", false, &[Some("meta+[Comma]"), Some("shift+meta+[Digit7]")])]);
    assert_single_modifier_meta(&mapper);
}

/// 'resolveKeyboardEvent Single Modifier MetaLeft+' and 'MetaRight+'.
fn assert_single_modifier_meta(mapper: &KeyboardMapper) {
    for code in ["MetaLeft", "MetaRight"] {
        let expected = (Some("⌘".into()), Some("Command".into()), None, Some("cmd".into()), true, vec![None], vec![Some("meta")]);
        assert_eq!(resolve_event(mapper, true, code), expected, "{code}");
    }
}

#[test]
fn mac_en_us_resolve() {
    let mapper = mapper("mac_en_us", true);
    assert_eq!(
        resolve_keybinding(&mapper, "cmd+[comma] cmd+/"),
        [resolved("⌘, ⌘/", "Command+, Command+/", None, "cmd+, cmd+/", true, &[Some("meta+[Comma]"), Some("meta+[Slash]")])]
    );
    assert_single_modifier_meta(&mapper);
}

#[test]
fn mac_en_us_alt_gr_maps_to_ctrl_alt() {
    let mapper = KeyboardMapper { linux: false, os: Os::Macintosh, ..KeyboardMapper::new(true, &raw_mapping("mac_en_us"), true) };
    let chord = mapper.resolve_keyboard_event(KeyEvent { code: "KeyZ", ctrl: false, shift: false, alt: false, meta: false }, None, true);
    assert_eq!(resolved_of(&mapper, &[chord]), resolved("⌃⌥Z", "Control+Option+Z", Some("Ctrl+Alt+Z"), "ctrl+alt+z", true, &[Some("ctrl+alt+[KeyZ]")]));
}

/// 'keyboardMapper - LINUX en_us': Linux labels name the modifiers, join them with `+` and keep arrow names.
#[test]
fn linux_en_us_resolve() {
    let mapper = KeyboardMapper { linux: true, os: Os::Linux, ..KeyboardMapper::new(true, &raw_mapping("linux_en_us"), false) };
    let one = |keybinding| resolve_keybinding(&mapper, keybinding);
    assert_eq!(one("ctrl+a"), [resolved("Ctrl+A", "Control+A", Some("Ctrl+A"), "ctrl+a", true, &[Some("ctrl+[KeyA]")])]);
    assert_eq!(one("shift+]"), [resolved("Shift+]", "Shift+]", Some("Shift+]"), "shift+]", true, &[Some("shift+[BracketRight]")])]);
    assert_eq!(one("ctrl+k ctrl+\\"), [resolved("Ctrl+K Ctrl+\\", "Control+K Control+\\", None, "ctrl+k ctrl+\\", true, &[Some("ctrl+[KeyK]"), Some("ctrl+[Backslash]")])]);
    assert_eq!(one("ctrl+down"), [resolved("Ctrl+DownArrow", "Control+DownArrow", Some("Ctrl+Down"), "ctrl+down", true, &[Some("ctrl+[ArrowDown]")])]);
    for code in ["MetaLeft", "MetaRight"] {
        let expected = (Some("Super".into()), Some("Super".into()), None, Some("meta".into()), true, vec![None], vec![Some("meta")]);
        assert_eq!(resolve_event(&mapper, true, code), expected, "{code}");
    }
    let chord = ScanCodeChord { ctrl: true, shift: true, alt: false, meta: false, scan_code: scan_code("KeyR") };
    assert_eq!(mapper.key_caps(&chord), ["Ctrl", "Shift", "R"]);
}

/// 'issue #28237 resolveKeybinding Cmd+C'.
#[test]
fn mac_zh_hant_cmd_c() {
    let mapper = mapper("mac_zh_hant", false);
    assert_eq!(resolve_keybinding(&mapper, "cmd+c"), [resolved("⌘C", "Command+C", Some("Cmd+C"), "cmd+c", true, &[Some("meta+[KeyC]")])]);
}

/// nativeKeyboardLayout.ts `createKeyboardMapper`: key code dispatch for `keyboard.dispatch: keyCode`, an empty
/// key map and Dvorak - QWERTY ⌘.
#[test]
fn for_layout_falls_back_to_key_codes() {
    let raw = raw_mapping("mac_en_us");
    let us = serde_json::json!({ "id": "com.apple.keylayout.US" });
    assert!(for_layout(&us, &raw, false, false).is_some_and(|mapper| mapper.is_us_standard || cfg!(target_os = "linux")));
    assert!(for_layout(&us, &raw, true, false).is_none());
    assert!(for_layout(&us, &serde_json::json!({}), false, false).is_none());
    assert!(for_layout(&serde_json::json!({ "id": "com.apple.keylayout.DVORAK-QWERTYCMD" }), &raw, false, false).is_none());
}

/// nativeKeyboardLayout.ts `isUSStandard` on Linux: the layout of the active XKB group.
#[cfg(target_os = "linux")]
#[test]
fn us_standard_is_the_active_xkb_group_on_linux() {
    let raw = raw_mapping("mac_en_us");
    let is_us_standard = |layout: &str, group: u64| for_layout(&serde_json::json!({ "layout": layout, "group": group }), &raw, false, false).unwrap().is_us_standard;
    assert!(is_us_standard("us", 0));
    assert!(is_us_standard("de,us", 1));
    assert!(!is_us_standard("de,us", 0));
    assert!(!is_us_standard("us", 1));
}

/// Electron mishandles OEM keys on Linux outside US Standard (macLinuxKeyboardMapper.ts, microsoft/vscode#23706).
#[cfg(target_os = "linux")]
#[test]
fn electron_accelerators_drop_oem_keys_outside_us_standard_on_linux() {
    let raw = raw_mapping("mac_en_us");
    let german = for_layout(&serde_json::json!({ "layout": "de", "group": 0 }), &raw, false, false).unwrap();
    let us = for_layout(&serde_json::json!({ "layout": "us", "group": 0 }), &raw, false, false).unwrap();
    let semicolon = ScanCodeChord { ctrl: true, shift: false, alt: false, meta: false, scan_code: scan_code("Semicolon") };
    assert_eq!(german.electron_accelerator(&[semicolon]), None);
    assert_eq!(us.electron_accelerator(&[semicolon]).as_deref(), Some("Ctrl+;"));
}

fn chord(shift: bool, alt: bool, code: &str) -> ScanCodeChord {
    ScanCodeChord { ctrl: false, shift, alt, meta: true, scan_code: scan_code(code) }
}

/// macLinuxKeyboardMapper.test.ts "unstable Swiss punctuation does not gain a shifted accelerator" (1.150.0).
#[test]
fn mac_de_ch_unstable_punctuation_gains_no_shifted_accelerator() {
    let mapper = mapper("mac_de_ch", false);
    let (unshifted, shifted) = ([chord(false, false, "Minus")], [chord(true, false, "Minus")]);
    assert_eq!(mapper.electron_menu_accelerator(&unshifted).as_deref(), Some("Cmd+'"));
    assert_eq!(mapper.electron_accelerator(&unshifted), None);
    assert_eq!(mapper.electron_menu_accelerator(&shifted), None);
    assert_eq!(mapper.electron_accelerator(&shifted), None);
    assert_eq!(mapper.dispatch(&shifted[0]).as_deref(), Some("shift+meta+[Minus]"));
}

/// macLinuxKeyboardMapper.test.ts "keyboardMapper - MAC layout-dependent accelerators" (1.150.0): the Equal key typing
/// `value` (default `+`, Shift `:`) pressed with Cmd.
#[test]
fn mac_layout_dependent_accelerators() {
    use serde_json::json;
    let resolve = |mapping: Value, shift: bool, alt: bool, os: Os| {
        let mut raw = json!({ "value": "+", "valueIsDeadKey": false, "withShift": ":", "withShiftIsDeadKey": false, "withAltGr": "", "withAltGrIsDeadKey": false, "withShiftAltGr": "", "withShiftAltGrIsDeadKey": false });
        raw.as_object_mut().unwrap().extend(mapping.as_object().unwrap().clone());
        let mapper = KeyboardMapper { linux: os == Os::Linux, os, ..KeyboardMapper::new(false, &json!({ "Equal": raw }), false) };
        let chord = [mapper.resolve_keyboard_event(KeyEvent { code: "Equal", ctrl: false, shift, alt, meta: true }, None, false)];
        (mapper.electron_menu_accelerator(&chord), mapper.electron_accelerator(&chord))
    };
    let cases: [(&str, Value, bool, bool, Option<&str>); 18] = [
        ("plus", json!({}), false, false, Some("Cmd+Plus")),
        ("space", json!({ "value": " " }), false, false, Some("Cmd+Space")),
        ("digit", json!({ "value": "1" }), false, false, Some("Cmd+1")),
        ("question mark", json!({ "value": "?", "withShift": "é" }), false, false, Some("Cmd+?")),
        ("shifted apostrophe", json!({ "value": "'", "withShift": "?" }), true, false, None),
        ("shifted plus", json!({}), true, false, None),
        ("shifted exclamation mark", json!({ "value": "!" }), true, false, None),
        ("base dead key", json!({ "value": "`", "valueIsDeadKey": true }), false, false, None),
        ("shift dead key", json!({ "value": "'", "withShift": "?", "withShiftIsDeadKey": true }), true, false, None),
        ("option dead key", json!({ "withAltGrIsDeadKey": true }), false, true, None),
        ("shift option dead key", json!({ "withShiftAltGrIsDeadKey": true }), true, true, None),
        ("inactive dead key", json!({ "withAltGrIsDeadKey": true }), false, false, Some("Cmd+Plus")),
        ("uppercase", json!({ "value": "A" }), false, false, None),
        ("non-ASCII", json!({ "value": "é", "withShift": "É" }), false, false, None),
        ("CJK bracket", json!({ "value": "【", "withShift": "「" }), false, false, None),
        ("CJK punctuation", json!({ "value": "。", "withShift": "；" }), false, false, None),
        ("multiple characters", json!({ "value": "+x" }), false, false, None),
        ("empty value", json!({ "value": "" }), false, false, None),
    ];
    for (name, mapping, shift, alt, expected) in cases {
        assert_eq!(resolve(mapping, shift, alt, Os::Macintosh), (expected.map(str::to_string), None), "{name}");
    }
    assert_eq!(resolve(json!({}), false, false, Os::Linux).0, None, "does not enable the character fallback on Linux");
}

/// macLinuxKeyboardMapper.test.ts "keyboardMapper - MAC pt_pt" (1.150.0), over `mac_pt_pt.json`.
#[test]
fn mac_pt_pt_plus_is_a_menu_only_accelerator() {
    let raw: Value = serde_json::from_str(&fixture("mac_pt_pt.json")).unwrap();
    let mapper = KeyboardMapper { linux: false, os: Os::Macintosh, ..KeyboardMapper::new(false, &raw, false) };
    let equal = [chord(false, false, "Equal")];
    assert_eq!(mapper.electron_menu_accelerator(&equal).as_deref(), Some("Cmd+Plus"), "Portuguese Zoom In");
    assert_eq!(mapper.electron_accelerator(&equal), None);
    assert_eq!(mapper.dispatch(&equal[0]).as_deref(), Some("meta+[Equal]"));
    assert_eq!(mapper.user_settings_label(&equal).as_deref(), Some("cmd+[Equal]"));
    assert_eq!(mapper.label(&equal).as_deref(), Some("⌘+"));

    let shifted = [chord(true, false, "Equal")];
    assert_eq!((mapper.electron_menu_accelerator(&shifted), mapper.electron_accelerator(&shifted)), (None, None), "shifted physical plus");
    assert_eq!(mapper.dispatch(&shifted[0]).as_deref(), Some("shift+meta+[Equal]"));

    let option = [chord(false, true, "Equal")];
    assert_eq!((mapper.electron_menu_accelerator(&option).as_deref(), mapper.electron_accelerator(&option)), (Some("Alt+Cmd+Plus"), None), "Option plus");
    assert_eq!(mapper.dispatch(&option[0]).as_deref(), Some("alt+meta+[Equal]"));

    for mask in 0..16u8 {
        let key_a = [ScanCodeChord { ctrl: mask & 1 != 0, shift: mask & 2 != 0, alt: mask & 4 != 0, meta: mask & 8 != 0, scan_code: scan_code("KeyA") }];
        assert_eq!(mapper.electron_accelerator(&key_a), mapper.electron_menu_accelerator(&key_a), "stable keys, mask {mask}");
    }
}

/// rscode#779: a key the layout types that has no US key code (§ on every layout, ü ö ä on mac_de_ch, the punctuation
/// of mac_zh_hant) dispatches by its scan code, alone and with Ctrl (abstractKeybindingService.ts `_doDispatch`), and
/// the keybinding the recorders write for it dispatches the same.
#[test]
fn mac_keys_with_no_us_key_code_dispatch_and_record_by_scan_code() {
    let mut keys = Vec::new();
    for name in ["mac_en_us", "mac_de_ch", "mac_zh_hant", "mac_zh_hant2"] {
        let mapper = mapper(name, false);
        let layout = raw_mapping(name);
        // `KeyEvent` takes a static name: walk the scan codes the layout lists.
        for (code, _) in super::SCAN_CODE_INFO.iter().filter(|(code, _)| layout.get(*code).is_some()) {
            for ctrl in [false, true] {
                let pressed = mapper.resolve_keyboard_event(KeyEvent { code, ctrl, shift: false, alt: false, meta: false }, None, false);
                if mapper.key_code_of(&pressed).is_some() {
                    continue;
                }
                let dispatch = format!("{}[{code}]", if ctrl { "ctrl+" } else { "" });
                assert_eq!(mapper.dispatch(&pressed).as_deref(), Some(dispatch.as_str()), "{name} {code} ctrl={ctrl} dispatches by scan code");
                let recorded = mapper.user_settings_label(&[pressed]).unwrap();
                assert_eq!(mapper.resolve_keybinding(&parse_keybinding(&recorded)), [vec![pressed]], "{name} {code} ctrl={ctrl}: {recorded} dispatches the same");
                keys.push(format!("{name} {dispatch}"));
            }
        }
    }
    for key in ["mac_en_us ctrl+[IntlBackslash]", "mac_de_ch [BracketLeft]", "mac_de_ch ctrl+[Semicolon]", "mac_de_ch ctrl+[Quote]", "mac_zh_hant ctrl+[Comma]"] {
        assert!(keys.iter().any(|checked| checked == key), "{key} is one of the keys checked");
    }
}
