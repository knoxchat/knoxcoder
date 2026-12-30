//! testMessageColorizer.ts: a plain text test message's ANSI styles as decorations over its text, with the
//! control sequences stripped from the text the editor shows (strings.ts `forAnsiStringParts`).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use crate::editor::Position;
use crate::editor::decoration_types::TextDecoration;

/// `Classes.Prefix`: a decoration's key is its classes joined by spaces, as its `inlineClassName`.
pub(super) const PREFIX: &str = "tstm-ansidec-";

/// strings.ts `CONTROL_SEQUENCES`: CSI, OSC and ESC sequences.
static CONTROL_SEQUENCES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:(?:\x1b\[|\x{9b})[=?>!]?[0-9;:]*["$#'* ]?[a-zA-Z@^`{}|~]|(?:\x1b\]|\x{9d}).*?(?:\x1b\\|\x07|\x{9c})|\x1b(?:[ #%\(\)\*\+\-\./]?[a-zA-Z0-9\|}~@]))"#).unwrap()
});

/// strings.ts `forAnsiStringParts`: the text between control sequences, and the sequences, `true` for a sequence.
fn ansi_string_parts(text: &str) -> Vec<(bool, &str)> {
    let mut parts = Vec::new();
    let mut last = 0;
    for code in CONTROL_SEQUENCES.find_iter(text) {
        if code.start() != last {
            parts.push((false, &text[last..code.start()]));
        }
        parts.push((true, code.as_str()));
        last = code.end();
    }
    if last != text.len() {
        parts.push((false, &text[last..]));
    }
    parts
}

/// strings.ts `removeAnsiEscapeCodes`.
pub(super) fn remove_ansi_escape_codes(text: &str) -> String {
    ansi_string_parts(text).into_iter().filter(|(code, _)| !code).map(|(_, part)| part).collect()
}

/// `colorizeTestMessageInEditor`: a decoration per run of text after a `\x1b[<n>m` code, keyed by its classes.
/// Columns count chars, the port's model columns.
pub(super) fn colorize_test_message(message: &str) -> Vec<TextDecoration> {
    let (bold, italic, underline) = (format!("{PREFIX}1"), format!("{PREFIX}3"), format!("{PREFIX}4"));
    let (foreground, background) = (format!("{PREFIX}fg"), format!("{PREFIX}bg"));
    let mut decorations = Vec::new();
    let mut start = Position::new(0, 0);
    let mut classes: Vec<String> = Vec::new();
    for (is_code, part) in ansi_string_parts(message) {
        if is_code {
            // `colorAttrRe`: one number only, so `\x1b[1;31m` changes nothing.
            let Some(attr) = part.strip_prefix("\x1b[").and_then(|code| code.strip_suffix('m')).filter(|attr| !attr.is_empty() && attr.bytes().all(|byte| byte.is_ascii_digit())) else { continue };
            match attr.parse::<u64>().ok() {
                Some(0) => classes.clear(),
                Some(22) => classes.retain(|class| *class != bold && *class != italic),
                Some(23) => classes.retain(|class| *class != italic),
                Some(24) => classes.retain(|class| *class != underline),
                Some(30..=39 | 90..=99) => {
                    classes.retain(|class| !class.starts_with(&foreground));
                    classes.push(format!("{foreground}{attr}"));
                }
                Some(40..=49 | 100..=109) => {
                    classes.retain(|class| !class.starts_with(&background));
                    classes.push(format!("{background}{attr}"));
                }
                _ => classes.push(format!("{PREFIX}{attr}")),
            }
            continue;
        }
        let mut end = start;
        for char in part.chars() {
            if char == '\n' {
                end = Position::new(end.line + 1, 0);
            } else {
                end.column += 1;
            }
        }
        if !classes.is_empty() {
            decorations.push(TextDecoration::new(classes.join(" "), start, end));
        }
        start = end;
    }
    decorations
}

/// testMessageColorizer.css: the render options of a decoration's classes. Only `bg30` to `bg37` and `bg100` to
/// `bg107` have a rule, so `\x1b[41m` draws no background.
pub(super) fn decoration_options(key: &str) -> Value {
    const COLORS: [&str; 8] = ["Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White"];
    let color = |number: &str, base: usize, bright: usize| -> Option<Value> {
        let number: usize = number.parse().ok()?;
        let (prefix, index) = match number {
            _ if (base..base + 8).contains(&number) => ("ansi", number - base),
            _ if (bright..bright + 8).contains(&number) => ("ansiBright", number - bright),
            _ => return None,
        };
        Some(json!({ "id": format!("terminal.{prefix}{}", COLORS[index]) }))
    };
    let mut options = json!({});
    for class in key.split(' ').filter_map(|class| class.strip_prefix(PREFIX)) {
        match class {
            "1" => options["fontWeight"] = json!("bold"),
            "2" => options["opacity"] = json!("0.7"),
            "3" => options["fontStyle"] = json!("italic"),
            "4" => options["textDecoration"] = json!("underline"),
            _ => {}
        }
        if let Some(color) = class.strip_prefix("fg").and_then(|number| color(number, 30, 90)) {
            options["color"] = color;
        }
        if let Some(color) = class.strip_prefix("bg").and_then(|number| color(number, 30, 100)) {
            options["backgroundColor"] = color;
        }
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    /// testMessageColorizer.ts: each run after a color code is decorated with the classes in effect, and `0` clears them.
    #[test]
    fn ansi_codes_become_decorations_over_the_stripped_text() {
        let message = "a \x1b[31mred\x1b[1m bold\nnext\x1b[0m plain \x1b[1;32mx\x1b]8;;link\x07y";
        assert_eq!(remove_ansi_escape_codes(message), "a red bold\nnext plain xy");
        let decorations: Vec<_> = colorize_test_message(message).into_iter().map(|decoration| (decoration.key, decoration.start, decoration.end)).collect();
        let red = "tstm-ansidec-fg31".to_owned();
        assert_eq!(decorations, vec![(red.clone(), Position::new(0, 2), Position::new(0, 5)), (format!("{red} tstm-ansidec-1"), Position::new(0, 5), Position::new(1, 4))]);
        let options = decoration_options(&format!("{red} tstm-ansidec-1 tstm-ansidec-bg41 tstm-ansidec-bg101"));
        assert_eq!(options, json!({ "color": { "id": "terminal.ansiRed" }, "fontWeight": "bold", "backgroundColor": { "id": "terminal.ansiBrightRed" } }));
    }
}
