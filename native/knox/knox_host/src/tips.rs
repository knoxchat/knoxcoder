// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The tips in the text (KN-345, `activation/inlineTip.ts`): Chat and Edit with their keys beside a selection, and what an
//! empty file is good for. The window draws them.

use crate::{TEXTS, Window};
use anyhow::Result;
use knox_util::js;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

pub const SETTING: &str = "knoxchat.showInlineTip";
pub const HIDE_COMMAND: &str = "knoxchat.hideInlineTip";
/// How long a selection rests before it gets its tip.
pub const DELAY: Duration = Duration::from_millis(500);
/// Between the text and the tip.
const OFFSET: usize = 4;
const CHAT_KEY: &str = "L";
const EDIT_KEY: &str = "I";

/// A line and a column in UTF-16 units, both counted from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub line: usize,
    pub column: usize,
}

/// A part of a tip, and whether it is a key.
pub type Part = (String, bool);

/// What a tip may stand in: not the output, comments and the inline chat.
pub fn has_tips(uri: &str) -> bool {
    !["output:", "comment:", "vscode://inline-chat"].iter().any(|prefix| uri.starts_with(prefix))
}

/// `calculateInlineTipPosition`: after the line of the selection; for a part of several lines after the longer one of the
/// first line with text and the line above. `None` when nothing but space is selected.
pub fn place<'a>(line: impl Fn(usize) -> &'a str, start: Place, end: Place) -> Option<Place> {
    let is_blank = |at: usize| js::trim(line(at)).is_empty();
    let width = |at: usize| js::len(line(at).trim_end_matches(js::is_space));
    let end_of_last = if end.line > start.line { 0 } else { js::len(line(end.line)) };
    let whole_lines = start.column == 0 && end.column == end_of_last;
    let first = (start.line..=end.line).find(|at| !is_blank(*at))?;
    let width = if whole_lines || start.line == end.line { width(first) } else { width(first).max(width(start.line.saturating_sub(1))) };
    Some(Place { line: first, column: width + OFFSET })
}

/// The tip of a selection: Chat and Edit, each with its key.
pub fn selection_tip(meta_key: &str) -> [Part; 4] {
    let key = |key: &str| (format!("{meta_key} + {key}"), true);
    [(TEXTS.t("inlineTip.chat"), false), key(CHAT_KEY), (TEXTS.t("inlineTip.edit"), false), key(EDIT_KEY)]
}

/// The tip of an empty file. `meta_key` is the name of the key, such as `Ctrl`.
pub fn empty_file_tip(meta_key: &str) -> String {
    TEXTS.t_with("inlineTip.emptyFile", &[("key", &meta_key)])
}

/// The Markdown of the hover over a tip.
pub fn hide_link() -> String {
    format!("[{}](command:{HIDE_COMMAND})", TEXTS.t("inlineTip.hide"))
}

/// 2.x linked to this command without having it.
pub(crate) async fn hide(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.editor.set_setting(SETTING, Some(json!(false))).await.map(|()| Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_texts_name_the_keys_and_the_command() {
        assert_eq!(selection_tip("⌘").map(|part| part.0), ["Chat ", "⌘ + L", "Edit ", "⌘ + I"]);
        assert_eq!(selection_tip("Ctrl")[3], ("Ctrl + I".into(), true));
        assert_eq!(empty_file_tip("Cmd"), "Use Cmd + I to generate code");
        assert_eq!(hide_link(), "[Hide hint](command:knoxchat.hideInlineTip)");
        assert_eq!(DELAY.as_millis(), 500);
    }

    #[test]
    fn output_and_comments_have_no_tips() {
        assert!(has_tips("file:///src/a.ts") && has_tips("untitled:Untitled-1"));
        for uri in ["output:extension-output-vscode.knox", "vscode://inline-chat/session", "comment://thread"] {
            assert!(!has_tips(uri), "{uri}");
        }
    }

    fn placed(lines: &[&str], start: (usize, usize), end: (usize, usize)) -> Option<(usize, usize)> {
        let at = |(line, column)| Place { line, column };
        place(|line| lines[line], at(start), at(end)).map(|place| (place.line, place.column))
    }

    #[test]
    fn a_tip_stands_after_the_line_of_a_selection() {
        assert_eq!(placed(&["   "], (0, 0), (0, 2)), None);
        assert_eq!(placed(&["hello"], (0, 0), (0, 5)), Some((0, 9)));
        assert_eq!(placed(&["hello  "], (0, 0), (0, 3)), Some((0, 9)));
        assert_eq!(placed(&["ä😀 "], (0, 0), (0, 1)), Some((0, 7)));
    }

    #[test]
    fn a_tip_of_several_lines_stands_after_the_longer_first_one() {
        assert_eq!(placed(&["short", "longer line", "x"], (1, 1), (2, 1)), Some((1, 15)));
        assert_eq!(placed(&["very long prefix here", "hi", "z"], (1, 0), (2, 1)), Some((1, 25)));
        assert_eq!(placed(&["a", "bbb", "cc", "d"], (1, 0), (3, 0)), Some((1, 7)));
        assert_eq!(placed(&["", "", ""], (0, 0), (2, 0)), None);
        assert_eq!(placed(&["", "  ", "code"], (0, 0), (2, 2)), Some((2, 8)));
    }
}
