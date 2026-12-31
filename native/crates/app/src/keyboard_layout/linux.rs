//! native-keymap's `keyboard_x.cc` over x11rb and xkbcommon: the XKB rules names and group of the X server, and
//! the character each key gives in the active group.

use std::sync::OnceLock;

use serde_json::{json, Value};
use x11rb::connection::Connection;
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
use x11rb::xcb_ffi::XCBConnection;
use xkbcommon::xkb as xkbc;

use super::KeyEvent;

pub fn current_key_event() -> Option<KeyEvent> {
    None
}

pub fn xkb_key_code(dom_code: &str) -> Option<u32> {
    XKB_KEY_CODES.iter().find(|(code, _)| code.eq_ignore_ascii_case(dom_code)).map(|(_, key_code)| *key_code)
}

/// `GetCurrentKeyboardLayoutImpl`: `XkbRF_GetNamesProp` and `XkbGetState`, null without an X display.
pub fn current_layout_info() -> Value {
    let Some((connection, screen)) = x_connection() else {
        return Value::Null;
    };
    let root = connection.setup().roots[*screen].root;
    let (Some(group), Some(names)) = (xkb_group(connection), rules_names(connection, root)) else {
        return Value::Null;
    };
    let name = |index: usize| names.get(index).cloned().unwrap_or_default();
    json!({
        "model": name(1),
        "group": group,
        "layout": name(2),
        "variant": name(3),
        "options": name(4),
        "rules": name(0),
    })
}

/// `GetKeyMapImpl`: each key with an XKB keycode looked up with no modifiers, Shift, Level3 (AltGr), Shift Level3,
/// Level5 and Level3 Level5, in the active group; `{}` without an X display.
pub fn current_raw_mapping() -> Value {
    let mut result = serde_json::Map::new();
    let Some((connection, _)) = x_connection() else {
        return Value::Object(result);
    };
    let Some(group) = xkb_group(connection) else {
        return Value::Object(result);
    };
    let context = xkbc::Context::new(xkbc::CONTEXT_NO_FLAGS);
    let device = xkbc::x11::get_core_keyboard_device_id(connection);
    let keymap = xkbc::x11::keymap_new_from_device(&context, connection, device, xkbc::KEYMAP_COMPILE_NO_FLAGS);
    let mut state = xkbc::State::new(&keymap);
    let (level3, level5) = level_modifiers(connection, &keymap);
    let shift = 1 << 0;
    for (code, keycode) in XKB_KEY_CODES {
        let mut character = |mods: u32| {
            state.update_mask(mods, 0, 0, 0, 0, group);
            let utf32 = xkbc::keysym_to_utf32(state.key_get_one_sym(keycode.into()));
            // Chromium's `GetUnicodeCharacterFromXKeySym` returns one UTF-16 unit.
            char::from_u32(utf32).filter(|_| utf32 != 0 && utf32 <= 0xFFFF).map(String::from).unwrap_or_default()
        };
        result.insert(
            code.to_string(),
            json!({
                "value": character(0),
                "withShift": character(shift),
                "withAltGr": character(level3),
                "withShiftAltGr": character(shift | level3),
                "withLevel5": character(level5),
                "withLevel3Level5": character(level3 | level5),
            }),
        );
    }
    Value::Object(result)
}

/// One connection for the process: connects racing each other fail with `UnknownError` under Xvfb.
fn x_connection() -> Option<&'static (XCBConnection, usize)> {
    static CONNECTION: OnceLock<Option<(XCBConnection, usize)>> = OnceLock::new();
    CONNECTION.get_or_init(|| XCBConnection::connect(None).ok()).as_ref()
}

fn xkb_group(connection: &XCBConnection) -> Option<u32> {
    connection.xkb_use_extension(1, 0).ok()?.reply().ok()?;
    let state = connection.xkb_get_state(xkb::ID::USE_CORE_KBD.into()).ok()?.reply().ok()?;
    Some(u8::from(state.group).into())
}

/// `XkbRF_GetNamesProp`: the `_XKB_RULES_NAMES` root property, rules, model, layout, variant and options.
fn rules_names(connection: &XCBConnection, root: u32) -> Option<Vec<String>> {
    let atom = connection.intern_atom(true, b"_XKB_RULES_NAMES").ok()?.reply().ok()?.atom;
    if atom == 0 {
        return None;
    }
    let property = connection.get_property(false, root, atom, AtomEnum::STRING, 0, 1024).ok()?.reply().ok()?;
    if property.format != 8 {
        return None;
    }
    Some(property.value.split(|byte| *byte == 0).map(|name| String::from_utf8_lossy(name).into_owned()).collect())
}

/// `KeyModifierMaskToXModifierMask::Initialize`: the modifiers whose keys give `ISO_Level3_Shift` and
/// `ISO_Level5_Shift`.
fn level_modifiers(connection: &XCBConnection, keymap: &xkbc::Keymap) -> (u32, u32) {
    let (mut level3, mut level5) = (0, 0);
    let Some(mapping) = connection.get_modifier_mapping().ok().and_then(|cookie| cookie.reply().ok()) else {
        return (level3, level5);
    };
    let keys_per_modifier = usize::from(mapping.keycodes_per_modifier());
    for (index, key) in mapping.keycodes.iter().enumerate() {
        if *key == 0 {
            continue;
        }
        let modifier = 1 << (index / keys_per_modifier);
        match keymap.key_get_syms_by_level(u32::from(*key).into(), 0, 0).first().map(|keysym| keysym.raw()) {
            Some(xkbc::keysyms::KEY_ISO_Level3_Shift) => level3 = modifier,
            Some(xkbc::keysyms::KEY_ISO_Level5_Shift) => level5 = modifier,
            _ => {}
        }
    }
    (level3, level5)
}

/// Chromium's `dom_code_data.inc` DOM codes with their XKB keycodes, native-keymap's `usb_keycode_map` on Linux.
const XKB_KEY_CODES: [(&str, u32); 183] = [
    ("PrivacyScreenToggle", 641), ("MicrophoneMuteToggle", 256), ("KeyboardBacklightToggle", 236), ("Sleep", 150), ("WakeUp", 151), ("DisplayToggleIntExt", 235), ("KeyA", 38),
    ("KeyB", 56), ("KeyC", 54), ("KeyD", 40), ("KeyE", 26), ("KeyF", 41), ("KeyG", 42), ("KeyH", 43),
    ("KeyI", 31), ("KeyJ", 44), ("KeyK", 45), ("KeyL", 46), ("KeyM", 58), ("KeyN", 57), ("KeyO", 32),
    ("KeyP", 33), ("KeyQ", 24), ("KeyR", 27), ("KeyS", 39), ("KeyT", 28), ("KeyU", 30), ("KeyV", 55),
    ("KeyW", 25), ("KeyX", 53), ("KeyY", 29), ("KeyZ", 52), ("Digit1", 10), ("Digit2", 11), ("Digit3", 12),
    ("Digit4", 13), ("Digit5", 14), ("Digit6", 15), ("Digit7", 16), ("Digit8", 17), ("Digit9", 18), ("Digit0", 19),
    ("Enter", 36), ("Escape", 9), ("Backspace", 22), ("Tab", 23), ("Space", 65), ("Minus", 20), ("Equal", 21),
    ("BracketLeft", 34), ("BracketRight", 35), ("Backslash", 51), ("Semicolon", 47), ("Quote", 48), ("Backquote", 49), ("Comma", 59),
    ("Period", 60), ("Slash", 61), ("CapsLock", 66), ("F1", 67), ("F2", 68), ("F3", 69), ("F4", 70),
    ("F5", 71), ("F6", 72), ("F7", 73), ("F8", 74), ("F9", 75), ("F10", 76), ("F11", 95),
    ("F12", 96), ("PrintScreen", 107), ("ScrollLock", 78), ("Pause", 127), ("Insert", 118), ("Home", 110), ("PageUp", 112),
    ("Delete", 119), ("End", 115), ("PageDown", 117), ("ArrowRight", 114), ("ArrowLeft", 113), ("ArrowDown", 116), ("ArrowUp", 111),
    ("NumLock", 77), ("NumpadDivide", 106), ("NumpadMultiply", 63), ("NumpadSubtract", 82), ("NumpadAdd", 86), ("NumpadEnter", 104), ("Numpad1", 87),
    ("Numpad2", 88), ("Numpad3", 89), ("Numpad4", 83), ("Numpad5", 84), ("Numpad6", 85), ("Numpad7", 79), ("Numpad8", 80),
    ("Numpad9", 81), ("Numpad0", 90), ("NumpadDecimal", 91), ("IntlBackslash", 94), ("ContextMenu", 135), ("Power", 124), ("NumpadEqual", 125),
    ("F13", 191), ("F14", 192), ("F15", 193), ("F16", 194), ("F17", 195), ("F18", 196), ("F19", 197),
    ("F20", 198), ("F21", 199), ("F22", 200), ("F23", 201), ("F24", 202), ("Open", 142), ("Help", 146),
    ("Select", 140), ("Again", 137), ("Undo", 139), ("Cut", 145), ("Copy", 141), ("Paste", 143), ("Find", 144),
    ("AudioVolumeMute", 121), ("AudioVolumeUp", 123), ("AudioVolumeDown", 122), ("NumpadComma", 129), ("IntlRo", 97), ("KanaMode", 101), ("IntlYen", 132),
    ("Convert", 100), ("NonConvert", 102), ("Lang1", 130), ("Lang2", 131), ("Lang3", 98), ("Lang4", 99), ("Lang5", 93),
    ("NumpadParenLeft", 187), ("NumpadParenRight", 188), ("ControlLeft", 37), ("ShiftLeft", 50), ("AltLeft", 64), ("MetaLeft", 133), ("ControlRight", 105),
    ("ShiftRight", 62), ("AltRight", 108), ("MetaRight", 134), ("BrightnessUp", 233), ("BrightnessDown", 232), ("MediaPlay", 215), ("MediaPause", 209),
    ("MediaRecord", 175), ("MediaFastForward", 216), ("MediaRewind", 176), ("MediaTrackNext", 171), ("MediaTrackPrevious", 173), ("MediaStop", 174), ("Eject", 169),
    ("MediaPlayPause", 172), ("MediaSelect", 179), ("LaunchMail", 163), ("LaunchApp2", 148), ("LaunchApp1", 152), ("LaunchControlPanel", 587), ("SelectTask", 588),
    ("LaunchScreenSaver", 589), ("LaunchAssistant", 591), ("BrowserSearch", 225), ("BrowserHome", 180), ("BrowserBack", 166), ("BrowserForward", 167), ("BrowserStop", 136),
    ("BrowserRefresh", 181), ("BrowserFavorites", 164), ("ZoomToggle", 380), ("MailReply", 240), ("MailForward", 241), ("MailSend", 239), ("KeyboardLayoutSelect", 592),
    ("ShowAllWindows", 128),
];
