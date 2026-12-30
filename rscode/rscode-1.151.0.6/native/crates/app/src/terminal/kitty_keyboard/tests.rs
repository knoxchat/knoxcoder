use gpui::Modifiers;

use super::*;

/// What xterm.js 6.1.0-beta.337's `KittyKeyboard.evaluate` gives, with the key as GPUI names it on macOS: the key, its
/// DOM code, the keystroke's modifiers (s, a, c, m), whether Shift is down, press, repeat or release (p, r, l) and the
/// character it types, then the bytes with the flags 1, 3, 5, 8 and 31. `^` is ESC and `-` nothing.
const XTERM_JS: &str = "
enter Enter - - p - CR CR CR ^[13u ^[13u
enter Enter s s p - ^[13;2u ^[13;2u ^[13;2u ^[13;2u ^[13;2u
enter Enter a - p - ^[13;3u ^[13;3u ^[13;3u ^[13;3u ^[13;3u
enter Enter - - l - - - - - ^[13;1:3u
tab Tab s s p - ^[9;2u ^[9;2u ^[9;2u ^[9;2u ^[9;2u
backspace Backspace - - p - DEL DEL DEL ^[127u ^[127u
backspace Backspace c - p - ^[127;5u ^[127;5u ^[127;5u ^[127;5u ^[127;5u
escape Escape - - p - ^[27u ^[27u ^[27u ^[27u ^[27u
up ArrowUp - - p - ^[A ^[A ^[A ^[A ^[A
up ArrowUp s s r - ^[1;2A ^[1;2:2A ^[1;2A ^[1;2A ^[1;2:2A
up ArrowUp - - l - - ^[1;1:3A - - ^[1;1:3A
f1 F1 - - p - ^OP ^OP ^OP ^OP ^OP
f5 F5 c - p - ^[15;5~ ^[15;5~ ^[15;5~ ^[15;5~ ^[15;5~
delete Delete - - l - - ^[3;1:3~ - - ^[3;1:3~
f13 F13 - - p - ^[57376u ^[57376u ^[57376u ^[57376u ^[57376u
space Space s s p SP SP SP SP ^[32;2u ^[32:32;2;32u
space Space c - p - ^[32;5u ^[32;5u ^[32;5u ^[32;5u ^[32;5u
a KeyA - - p a a a a ^[97u ^[97;;97u
a KeyA s s p A A A A ^[97;2u ^[97:65;2;65u
a KeyA - - l a - ^[97;1:3u - - ^[97;1:3u
a KeyA a - l å - ^[229;3:3u - - ^[229;3:3u
a KeyA c - p - ^[97;5u ^[97;5u ^[97;5u ^[97;5u ^[97;5u
a KeyA sc s p - ^[97;6u ^[97;6u ^[97:65;6u ^[97;6u ^[97:65;6u
a KeyA m - p - ^[97;9u ^[97;9u ^[97;9u ^[97;9u ^[97;9;97u
_ Minus c s p - ^[95;6u ^[95;6u ^[95:95;6u ^[95;6u ^[95:95;6u
! Digit1 c s p - ^[49;6u ^[49;6u ^[49:33;6u ^[49;6u ^[49:33;6u
é Digit2 - - p é é é é ^[233u ^[233;;233u
1 Numpad1 - - p 1 ^[57400u ^[57400u ^[57400u ^[57400u ^[57400u
enter NumpadEnter - - p - ^[57414u ^[57414u ^[57414u ^[57414u ^[57414u
";

fn check(table: &str, flags: &[u8]) {
    for row in table.lines().filter(|row| !row.is_empty()) {
        let columns: Vec<&str> = row.split(' ').collect();
        let [key, code, modifiers, shift, event, character] = columns[..6] else { panic!("{row}") };
        let modifiers = Modifiers { shift: modifiers.contains('s'), alt: modifiers.contains('a'), control: modifiers.contains('c'), platform: modifiers.contains('m'), function: false };
        let key_char = (character != "-").then(|| if character == "SP" { " ".into() } else { character.into() });
        let keystroke = Keystroke { modifiers, key: key.into(), key_char };
        let key = KeyEvent { keystroke: &keystroke, code: Some(code.to_owned().leak()), shift: shift == "s", repeat: event == "r", release: event == "l" };
        for (flags, expected) in flags.iter().zip(&columns[6..]) {
            let sent = key.evaluate(*flags, false).map_or("-".into(), |sent| sent.replace('\x1b', "^").replace('\r', "CR").replace('\t', "TAB").replace('\x7f', "DEL").replace(' ', "SP"));
            assert_eq!(sent, *expected, "flags {flags}: {row}");
        }
    }
}

#[test]
fn keys_send_what_xterm_js_sends() {
    check(XTERM_JS, &[1, 3, 5, 8, 31]);
}

#[test]
fn a_key_without_a_native_event_is_read_from_the_keystroke() {
    let sent = |keystroke: &str, flags| KeyEvent::new(&crate::parse_keystroke(keystroke).unwrap(), false, false).evaluate(flags, false);
    assert_eq!(sent("shift-enter", 1).as_deref(), Some("\x1b[13;2u"));
    assert_eq!(sent("ctrl-shift-a", 5).as_deref(), Some("\x1b[97:65;6u"));
    assert_eq!(sent("ctrl-shift-2", 1).as_deref(), Some("\x1b[50;6u"));
    assert_eq!(sent("shift", 1), None);
}
