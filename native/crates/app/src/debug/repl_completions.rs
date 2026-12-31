//! replCompletions.ts: where a DAP completion item or a history entry goes in the Debug Console input. Offsets are
//! chars of the whole input; DAP's `start` and `length` are UTF-16 units of it.

use std::ops::Range;

use crate::editor::{char_column, utf16_column};

/// `getReplCompletionRange`: the range a DAP completion item replaces, or `None` when it is not a single range on the
/// cursor's line starting at or before the cursor. It always reaches the cursor, as the suggest widget replaces the
/// typed prefix.
pub fn completion_range(text: &str, cursor: usize, start: Option<u64>, length: Option<u64>) -> Option<Range<usize>> {
    let line = line_range(text, cursor);
    let length = length.unwrap_or(0) as usize;
    let Some(start) = start else {
        let line_text: String = text.chars().skip(line.start).take(cursor - line.start).collect();
        let column = utf16_column(&line_text, cursor - line.start);
        return Some(line.start + char_column(&line_text, column.saturating_sub(length))..cursor);
    };
    let start_char = char_column(text, start as usize);
    let end_char = char_column(text, start as usize + length);
    if !line.contains_or_ends(start_char) || !line.contains_or_ends(end_char) || start_char > cursor {
        return None;
    }
    Some(start_char..end_char.max(cursor))
}

/// `getReplHistoryCompletion`: the rest of a history entry that continues the lines before the cursor's line, with
/// the range from that line's start to the cursor; `None` when the entry does not continue them.
pub fn history_completion(text: &str, cursor: usize, entry: &str) -> Option<(String, Range<usize>)> {
    let line = line_range(text, cursor);
    let before: String = text.chars().take(line.start).collect();
    let mut prefix = String::new();
    for previous in before.split_terminator('\n') {
        prefix.push_str(previous.strip_suffix('\r').unwrap_or(previous));
        prefix.push('\n');
    }
    let entry = entry.replace("\r\n", "\n");
    let rest = entry.strip_prefix(&prefix)?;
    Some((rest.to_owned(), line.start..cursor))
}

/// The chars of the line `cursor` is on, without its line break.
fn line_range(text: &str, cursor: usize) -> LineRange {
    let mut start = 0;
    for (index, char) in text.chars().enumerate() {
        if char != '\n' {
            continue;
        }
        if index >= cursor {
            return LineRange { start, end: index };
        }
        start = index + 1;
    }
    LineRange { start, end: text.chars().count() }
}

struct LineRange {
    start: usize,
    end: usize,
}

impl LineRange {
    fn contains_or_ends(&self, offset: usize) -> bool {
        (self.start..=self.end).contains(&offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dap_completion_ranges() {
        // Replaces the full range even when it extends past the cursor.
        assert_eq!(completion_range("foo.barxyz", 8, Some(4), Some(6)), Some(4..10));
        // Honors a start offset of zero.
        assert_eq!(completion_range("foobar", 3, Some(0), Some(6)), Some(0..6));
        // Interprets start as an offset into the full input.
        assert_eq!(completion_range("foo\nbarxyz", 7, Some(4), Some(6)), Some(4..10));
        // Rejects ranges starting or ending on another line.
        assert_eq!(completion_range("foo\nbar", 6, Some(0), Some(3)), None);
        assert_eq!(completion_range("foo\nbar", 2, Some(0), Some(5)), None);
        // Rejects ranges starting after the cursor.
        assert_eq!(completion_range("foobar", 2, Some(4), Some(2)), None);
        // Extends a range that ends before the cursor up to the cursor.
        assert_eq!(completion_range("obj.ba", 6, Some(3), Some(1)), Some(3..6));
        assert_eq!(completion_range("obj.ba", 6, Some(3), None), Some(3..6));
        // Without start, replaces the chars before the cursor and clamps to the line start.
        assert_eq!(completion_range("foo.bar", 7, None, Some(3)), Some(4..7));
        assert_eq!(completion_range("foo.bar", 7, None, Some(20)), Some(0..7));
        assert_eq!(completion_range("foo.bar", 7, None, None), Some(7..7));
        // UTF-16 units: the emoji is two of them, one char.
        assert_eq!(completion_range("\u{1F600}.ab", 4, Some(3), Some(2)), Some(2..4));
    }

    #[test]
    fn history_completions() {
        // Inserts the whole entry on the first line.
        assert_eq!(history_completion("pr", 2, "print(0)\nprint(1)"), Some(("print(0)\nprint(1)".into(), 0..2)));
        // Only inserts the continuation of preceding lines.
        assert_eq!(history_completion("if True:\n    pr", 15, "if True:\n    print(0)"), Some(("    print(0)".into(), 9..15)));
        // Rejects entries that do not continue preceding lines.
        assert_eq!(history_completion("if True:\n    pr", 15, "if False:\n    print(0)"), None);
        // Normalizes CRLF history entries when matching and inserting.
        assert_eq!(history_completion("if True:\r\n    pr", 16, "if True:\r\n    print(0)\r\nprint(1)"), Some(("    print(0)\nprint(1)".into(), 10..16)));
    }
}
