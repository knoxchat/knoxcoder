//! native-keymap's keyboard_win.cc: the active layout's KLID with its registry id and name, and per DOM code the
//! virtual key of its scan code and the characters `ToUnicode` gives with no modifier, Shift, Ctrl+Alt (AltGr) and
//! Ctrl+Shift+Alt.

use std::sync::Mutex;

use serde_json::{Map, Value, json};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, GetKeyboardLayoutNameW, MAPVK_VK_TO_VSC, MAPVK_VSC_TO_VK, MapVirtualKeyW, ToUnicode, VK_CONTROL, VK_DECIMAL, VK_MENU, VK_SHIFT, VkKeyScanW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::KL_NAMELENGTH;

use super::{KeyEvent, is_control};

pub fn current_key_event() -> Option<KeyEvent> {
    None
}

/// `GetCurrentKeyboardLayoutImpl`: `{ name, id, text }`, the KLID and its `Layout Id` and `Layout Text`; null when
/// the KLID cannot be read. Read again only after the thread's layout (HKL) changes, as every key down asks.
/// native-keymap first activates the foreground window's layout, which on the UI thread is this thread's already.
pub fn current_layout_info() -> Value {
    static READ: Mutex<Option<(usize, Value)>> = Mutex::new(None);
    // SAFETY: reads the calling thread's active layout handle.
    let layout = unsafe { GetKeyboardLayout(0) } as usize;
    let mut read = READ.lock().expect("the layout cache lock is never poisoned");
    if let Some((cached, info)) = read.as_ref()
        && *cached == layout
    {
        return info.clone();
    }
    let info = read_layout_info();
    *read = Some((layout, info.clone()));
    info
}

fn read_layout_info() -> Value {
    let mut name = [0u16; KL_NAMELENGTH as usize];
    // SAFETY: the buffer holds the KL_NAMELENGTH characters the call writes, its NUL included.
    if unsafe { GetKeyboardLayoutNameW(name.as_mut_ptr()) } == 0 {
        return Value::Null;
    }
    let name = String::from_utf16_lossy(&name[..name.iter().position(|unit| *unit == 0).unwrap_or(name.len())]);
    let key = format!(r"System\CurrentControlSet\Control\Keyboard Layouts\{name}");
    let read = |value: &str| windows_registry::LOCAL_MACHINE.open(&key).and_then(|key| key.get_string(value)).unwrap_or_default();
    json!({ "name": name, "id": read("Layout Id"), "text": read("Layout Text") })
}

/// `GetKeyMapImpl`: per DOM code with a Windows scan code, its virtual key (`VKeyToStr`) and four characters.
pub fn current_raw_mapping() -> Value {
    // SAFETY: a table lookup of the calling thread's layout.
    let clear_scan_code = unsafe { MapVirtualKeyW(VK_DECIMAL.into(), MAPVK_VK_TO_VSC) };
    let mut result = Map::new();
    for (code, scan_code) in WINDOWS_SCAN_CODES {
        // SAFETY: as above.
        let key_code = unsafe { MapVirtualKeyW(scan_code.into(), MAPVK_VSC_TO_VK) };
        let text = |modifiers: &[u16]| key_press_text(key_code, modifiers, clear_scan_code);
        result.insert(
            code.to_string(),
            json!({
                "vkey": vkey_name(key_code),
                "value": text(&[]),
                "withShift": text(&[VK_SHIFT]),
                "withAltGr": text(&[VK_CONTROL, VK_MENU]),
                "withShiftAltGr": text(&[VK_SHIFT, VK_CONTROL, VK_MENU]),
            }),
        );
    }
    Value::Object(result)
}

/// `GetStrFromKeyPress`: the characters the key types with `modifiers` held, a dead key's own character, none for a
/// control character; then `ClearKeyboardBuffer` presses NumpadDecimal until the dead key state is gone.
fn key_press_text(key_code: u32, modifiers: &[u16], clear_scan_code: u32) -> String {
    let mut state = [0u8; 256];
    for modifier in modifiers {
        state[usize::from(*modifier)] |= 0x80;
    }
    let mut chars = [0u16; 5];
    // SAFETY: a table lookup, then ToUnicode reads the 256 key states and writes at most 4 units of the 5.
    let mut count = unsafe {
        let scan_code = MapVirtualKeyW(key_code, MAPVK_VK_TO_VSC);
        ToUnicode(key_code, scan_code, state.as_ptr(), chars.as_mut_ptr(), 4, 0)
    };
    let control = |unit: u16| char::from_u32(unit.into()).is_some_and(is_control);
    if count == -1 {
        if chars[0] == 0 || control(chars[0]) {
            return String::new();
        }
        count = 1;
    }
    let mut clear = [0u16; 5];
    loop {
        // SAFETY: as above, with no key held.
        let cleared = unsafe { ToUnicode(VK_DECIMAL.into(), clear_scan_code, [0u8; 256].as_ptr(), clear.as_mut_ptr(), 4, 0) };
        if cleared >= 0 {
            break;
        }
    }
    if count <= 0 || (count == 1 && control(chars[0])) {
        return String::new();
    }
    String::from_utf16_lossy(&chars[..count as usize])
}

/// The virtual key of a character GPUI names (`VkKeyScanW` on the thread's layout) and whether it needs Shift; none
/// for a named key (`enter`) or a character the layout cannot type.
pub fn virtual_key(key: &str) -> Option<(&'static str, bool)> {
    let mut units = key.encode_utf16();
    let (Some(unit), None) = (units.next(), units.next()) else { return None };
    // SAFETY: a table lookup of the calling thread's layout.
    let scanned = unsafe { VkKeyScanW(unit) };
    if scanned == -1 {
        return None;
    }
    Some((vkey_name(u32::from(scanned as u16 & 0xff)), scanned as u16 & 0x100 != 0))
}

fn vkey_name(key_code: u32) -> &'static str {
    vkeys::VKEY_NAMES.iter().find(|(vkey, _)| u32::from(*vkey) == key_code).map_or("VK_UNKNOWN", |(_, name)| name)
}

/// Chromium's `dom_code_data.inc` DOM codes with their Windows scan codes, native-keymap's `usb_keycode_map` on Windows.
const WINDOWS_SCAN_CODES: [(&str, u16); 155] = [
    ("Sleep", 0xe05f), ("WakeUp", 0xe063), ("KeyA", 0x001e), ("KeyB", 0x0030), ("KeyC", 0x002e), ("KeyD", 0x0020), ("KeyE", 0x0012),
    ("KeyF", 0x0021), ("KeyG", 0x0022), ("KeyH", 0x0023), ("KeyI", 0x0017), ("KeyJ", 0x0024), ("KeyK", 0x0025), ("KeyL", 0x0026),
    ("KeyM", 0x0032), ("KeyN", 0x0031), ("KeyO", 0x0018), ("KeyP", 0x0019), ("KeyQ", 0x0010), ("KeyR", 0x0013), ("KeyS", 0x001f),
    ("KeyT", 0x0014), ("KeyU", 0x0016), ("KeyV", 0x002f), ("KeyW", 0x0011), ("KeyX", 0x002d), ("KeyY", 0x0015), ("KeyZ", 0x002c),
    ("Digit1", 0x0002), ("Digit2", 0x0003), ("Digit3", 0x0004), ("Digit4", 0x0005), ("Digit5", 0x0006), ("Digit6", 0x0007), ("Digit7", 0x0008),
    ("Digit8", 0x0009), ("Digit9", 0x000a), ("Digit0", 0x000b), ("Enter", 0x001c), ("Escape", 0x0001), ("Backspace", 0x000e), ("Tab", 0x000f),
    ("Space", 0x0039), ("Minus", 0x000c), ("Equal", 0x000d), ("BracketLeft", 0x001a), ("BracketRight", 0x001b), ("Backslash", 0x002b), ("Semicolon", 0x0027),
    ("Quote", 0x0028), ("Backquote", 0x0029), ("Comma", 0x0033), ("Period", 0x0034), ("Slash", 0x0035), ("CapsLock", 0x003a), ("F1", 0x003b),
    ("F2", 0x003c), ("F3", 0x003d), ("F4", 0x003e), ("F5", 0x003f), ("F6", 0x0040), ("F7", 0x0041), ("F8", 0x0042),
    ("F9", 0x0043), ("F10", 0x0044), ("F11", 0x0057), ("F12", 0x0058), ("PrintScreen", 0xe037), ("ScrollLock", 0x0046), ("Pause", 0x0045),
    ("Insert", 0xe052), ("Home", 0xe047), ("PageUp", 0xe049), ("Delete", 0xe053), ("End", 0xe04f), ("PageDown", 0xe051), ("ArrowRight", 0xe04d),
    ("ArrowLeft", 0xe04b), ("ArrowDown", 0xe050), ("ArrowUp", 0xe048), ("NumLock", 0xe045), ("NumpadDivide", 0xe035), ("NumpadMultiply", 0x0037), ("NumpadSubtract", 0x004a),
    ("NumpadAdd", 0x004e), ("NumpadEnter", 0xe01c), ("Numpad1", 0x004f), ("Numpad2", 0x0050), ("Numpad3", 0x0051), ("Numpad4", 0x004b), ("Numpad5", 0x004c),
    ("Numpad6", 0x004d), ("Numpad7", 0x0047), ("Numpad8", 0x0048), ("Numpad9", 0x0049), ("Numpad0", 0x0052), ("NumpadDecimal", 0x0053), ("IntlBackslash", 0x0056),
    ("ContextMenu", 0xe05d), ("Power", 0xe05e), ("NumpadEqual", 0x0059), ("F13", 0x0064), ("F14", 0x0065), ("F15", 0x0066), ("F16", 0x0067),
    ("F17", 0x0068), ("F18", 0x0069), ("F19", 0x006a), ("F20", 0x006b), ("F21", 0x006c), ("F22", 0x006d), ("F23", 0x006e),
    ("F24", 0x0076), ("Help", 0xe03b), ("Undo", 0xe008), ("Cut", 0xe017), ("Copy", 0xe018), ("Paste", 0xe00a), ("AudioVolumeMute", 0xe020),
    ("AudioVolumeUp", 0xe030), ("AudioVolumeDown", 0xe02e), ("NumpadComma", 0x007e), ("IntlRo", 0x0073), ("KanaMode", 0x0070), ("IntlYen", 0x007d), ("Convert", 0x0079),
    ("NonConvert", 0x007b), ("Lang1", 0x0072), ("Lang2", 0x0071), ("Lang3", 0x0078), ("Lang4", 0x0077), ("ControlLeft", 0x001d), ("ShiftLeft", 0x002a),
    ("AltLeft", 0x0038), ("MetaLeft", 0xe05b), ("ControlRight", 0xe01d), ("ShiftRight", 0x0036), ("AltRight", 0xe038), ("MetaRight", 0xe05c), ("MediaTrackNext", 0xe019),
    ("MediaTrackPrevious", 0xe010), ("MediaStop", 0xe024), ("Eject", 0xe02c), ("MediaPlayPause", 0xe022), ("MediaSelect", 0xe06d), ("LaunchMail", 0xe06c), ("LaunchApp2", 0xe021),
    ("LaunchApp1", 0xe06b), ("BrowserSearch", 0xe065), ("BrowserHome", 0xe032), ("BrowserBack", 0xe06a), ("BrowserForward", 0xe069), ("BrowserStop", 0xe068), ("BrowserRefresh", 0xe067),
    ("BrowserFavorites", 0xe066),
];

/// `VKeyToStr`.
mod vkeys {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

    pub const VKEY_NAMES: [(u16, &str); 172] = [
        (VK_LBUTTON, "VK_LBUTTON"), (VK_RBUTTON, "VK_RBUTTON"), (VK_CANCEL, "VK_CANCEL"), (VK_MBUTTON, "VK_MBUTTON"), (VK_XBUTTON1, "VK_XBUTTON1"),
        (VK_XBUTTON2, "VK_XBUTTON2"), (VK_BACK, "VK_BACK"), (VK_TAB, "VK_TAB"), (VK_CLEAR, "VK_CLEAR"), (VK_RETURN, "VK_RETURN"),
        (VK_SHIFT, "VK_SHIFT"), (VK_CONTROL, "VK_CONTROL"), (VK_MENU, "VK_MENU"), (VK_PAUSE, "VK_PAUSE"), (VK_CAPITAL, "VK_CAPITAL"),
        (VK_KANA, "VK_KANA"), (VK_JUNJA, "VK_JUNJA"), (VK_FINAL, "VK_FINAL"), (VK_HANJA, "VK_HANJA"), (VK_ESCAPE, "VK_ESCAPE"),
        (VK_CONVERT, "VK_CONVERT"), (VK_NONCONVERT, "VK_NONCONVERT"), (VK_ACCEPT, "VK_ACCEPT"), (VK_MODECHANGE, "VK_MODECHANGE"), (VK_SPACE, "VK_SPACE"),
        (VK_PRIOR, "VK_PRIOR"), (VK_NEXT, "VK_NEXT"), (VK_END, "VK_END"), (VK_HOME, "VK_HOME"), (VK_LEFT, "VK_LEFT"),
        (VK_UP, "VK_UP"), (VK_RIGHT, "VK_RIGHT"), (VK_DOWN, "VK_DOWN"), (VK_SELECT, "VK_SELECT"), (VK_PRINT, "VK_PRINT"),
        (VK_EXECUTE, "VK_EXECUTE"), (VK_SNAPSHOT, "VK_SNAPSHOT"), (VK_INSERT, "VK_INSERT"), (VK_DELETE, "VK_DELETE"), (VK_HELP, "VK_HELP"),
        (b'0' as u16, "VK_0"), (b'1' as u16, "VK_1"), (b'2' as u16, "VK_2"), (b'3' as u16, "VK_3"), (b'4' as u16, "VK_4"),
        (b'5' as u16, "VK_5"), (b'6' as u16, "VK_6"), (b'7' as u16, "VK_7"), (b'8' as u16, "VK_8"), (b'9' as u16, "VK_9"),
        (b'A' as u16, "VK_A"), (b'B' as u16, "VK_B"), (b'C' as u16, "VK_C"), (b'D' as u16, "VK_D"), (b'E' as u16, "VK_E"),
        (b'F' as u16, "VK_F"), (b'G' as u16, "VK_G"), (b'H' as u16, "VK_H"), (b'I' as u16, "VK_I"), (b'J' as u16, "VK_J"),
        (b'K' as u16, "VK_K"), (b'L' as u16, "VK_L"), (b'M' as u16, "VK_M"), (b'N' as u16, "VK_N"), (b'O' as u16, "VK_O"),
        (b'P' as u16, "VK_P"), (b'Q' as u16, "VK_Q"), (b'R' as u16, "VK_R"), (b'S' as u16, "VK_S"), (b'T' as u16, "VK_T"),
        (b'U' as u16, "VK_U"), (b'V' as u16, "VK_V"), (b'W' as u16, "VK_W"), (b'X' as u16, "VK_X"), (b'Y' as u16, "VK_Y"),
        (b'Z' as u16, "VK_Z"), (VK_LWIN, "VK_LWIN"), (VK_RWIN, "VK_RWIN"), (VK_APPS, "VK_APPS"), (VK_SLEEP, "VK_SLEEP"),
        (VK_NUMPAD0, "VK_NUMPAD0"), (VK_NUMPAD1, "VK_NUMPAD1"), (VK_NUMPAD2, "VK_NUMPAD2"), (VK_NUMPAD3, "VK_NUMPAD3"), (VK_NUMPAD4, "VK_NUMPAD4"),
        (VK_NUMPAD5, "VK_NUMPAD5"), (VK_NUMPAD6, "VK_NUMPAD6"), (VK_NUMPAD7, "VK_NUMPAD7"), (VK_NUMPAD8, "VK_NUMPAD8"), (VK_NUMPAD9, "VK_NUMPAD9"),
        (VK_MULTIPLY, "VK_MULTIPLY"), (VK_ADD, "VK_ADD"), (VK_SEPARATOR, "VK_SEPARATOR"), (VK_SUBTRACT, "VK_SUBTRACT"), (VK_DECIMAL, "VK_DECIMAL"),
        (VK_DIVIDE, "VK_DIVIDE"), (VK_F1, "VK_F1"), (VK_F2, "VK_F2"), (VK_F3, "VK_F3"), (VK_F4, "VK_F4"),
        (VK_F5, "VK_F5"), (VK_F6, "VK_F6"), (VK_F7, "VK_F7"), (VK_F8, "VK_F8"), (VK_F9, "VK_F9"),
        (VK_F10, "VK_F10"), (VK_F11, "VK_F11"), (VK_F12, "VK_F12"), (VK_F13, "VK_F13"), (VK_F14, "VK_F14"),
        (VK_F15, "VK_F15"), (VK_F16, "VK_F16"), (VK_F17, "VK_F17"), (VK_F18, "VK_F18"), (VK_F19, "VK_F19"),
        (VK_F20, "VK_F20"), (VK_F21, "VK_F21"), (VK_F22, "VK_F22"), (VK_F23, "VK_F23"), (VK_F24, "VK_F24"),
        (VK_NUMLOCK, "VK_NUMLOCK"), (VK_SCROLL, "VK_SCROLL"), (VK_LSHIFT, "VK_LSHIFT"), (VK_RSHIFT, "VK_RSHIFT"), (VK_LCONTROL, "VK_LCONTROL"),
        (VK_RCONTROL, "VK_RCONTROL"), (VK_LMENU, "VK_LMENU"), (VK_RMENU, "VK_RMENU"), (VK_BROWSER_BACK, "VK_BROWSER_BACK"), (VK_BROWSER_FORWARD, "VK_BROWSER_FORWARD"),
        (VK_BROWSER_REFRESH, "VK_BROWSER_REFRESH"), (VK_BROWSER_STOP, "VK_BROWSER_STOP"), (VK_BROWSER_SEARCH, "VK_BROWSER_SEARCH"), (VK_BROWSER_FAVORITES, "VK_BROWSER_FAVORITES"), (VK_BROWSER_HOME, "VK_BROWSER_HOME"),
        (VK_VOLUME_MUTE, "VK_VOLUME_MUTE"), (VK_VOLUME_DOWN, "VK_VOLUME_DOWN"), (VK_VOLUME_UP, "VK_VOLUME_UP"), (VK_MEDIA_NEXT_TRACK, "VK_MEDIA_NEXT_TRACK"), (VK_MEDIA_PREV_TRACK, "VK_MEDIA_PREV_TRACK"),
        (VK_MEDIA_STOP, "VK_MEDIA_STOP"), (VK_MEDIA_PLAY_PAUSE, "VK_MEDIA_PLAY_PAUSE"), (VK_LAUNCH_MAIL, "VK_LAUNCH_MAIL"), (VK_LAUNCH_MEDIA_SELECT, "VK_LAUNCH_MEDIA_SELECT"), (VK_LAUNCH_APP1, "VK_LAUNCH_APP1"),
        (VK_LAUNCH_APP2, "VK_LAUNCH_APP2"), (VK_OEM_1, "VK_OEM_1"), (VK_OEM_PLUS, "VK_OEM_PLUS"), (VK_OEM_COMMA, "VK_OEM_COMMA"), (VK_OEM_MINUS, "VK_OEM_MINUS"),
        (VK_OEM_PERIOD, "VK_OEM_PERIOD"), (VK_OEM_2, "VK_OEM_2"), (VK_OEM_3, "VK_OEM_3"), (0xC1, "VK_ABNT_C1"), (0xC2, "VK_ABNT_C2"),
        (VK_OEM_4, "VK_OEM_4"), (VK_OEM_5, "VK_OEM_5"), (VK_OEM_6, "VK_OEM_6"), (VK_OEM_7, "VK_OEM_7"), (VK_OEM_8, "VK_OEM_8"),
        (VK_OEM_102, "VK_OEM_102"), (VK_PROCESSKEY, "VK_PROCESSKEY"), (VK_PACKET, "VK_PACKET"), (VK_ATTN, "VK_ATTN"), (VK_CRSEL, "VK_CRSEL"),
        (VK_EXSEL, "VK_EXSEL"), (VK_EREOF, "VK_EREOF"), (VK_PLAY, "VK_PLAY"), (VK_ZOOM, "VK_ZOOM"), (VK_NONAME, "VK_NONAME"),
        (VK_PA1, "VK_PA1"), (VK_OEM_CLEAR, "VK_OEM_CLEAR"),
    ];
}
