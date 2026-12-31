// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How the text in an editor differs from a checkpoint, line by line and word by word (CP-29, `inlineDiffLines.ts`).

use knox_util::line_diff::{self, Hunk};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineChange {
    Added,
    /// The line stood before line `line` of the current text.
    Removed {
        original: String,
    },
    Modified {
        original: String,
        /// The bytes of the current line that are new.
        words: Vec<Range<usize>>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineChange {
    /// Counted from 0, in the current text.
    pub line: usize,
    pub change: LineChange,
}

/// The changed lines from `original` to `current`, in order (`computeInlineLineDiffs`).
///
/// 2.x compared every replaced line with the first new one, and listed the new ones a second time as added.
pub fn changed_lines(original: &str, current: &str) -> Vec<InlineChange> {
    let (old, new) = (line_diff::lines(original), line_diff::lines(current));
    let mut changes = Vec::new();
    for Hunk { old: before, new: after, .. } in line_diff::diff(&old, &new).into_iter().filter(|hunk| !hunk.same) {
        let pairs = before.len().min(after.len());
        for (from, to) in before.clone().zip(after.clone()) {
            let change = LineChange::Modified { original: old[from].into(), words: new_words(old[from], new[to]) };
            changes.push(InlineChange { line: to, change });
        }
        let removed = before.skip(pairs).map(|line| InlineChange { line: after.end, change: LineChange::Removed { original: old[line].into() } });
        changes.extend(removed);
        changes.extend(after.clone().skip(pairs).map(|line| InlineChange { line, change: LineChange::Added }));
    }
    changes
}

/// The words and signs of a line. White space has one only when there is nothing else.
fn words(line: &str) -> Vec<Range<usize>> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| {
        let letters = r"a-zA-Z0-9_\u{AD}\u{C0}-\u{D6}\u{D8}-\u{F6}\u{F8}-\u{2C6}\u{2C8}-\u{2D7}\u{2DE}-\u{2FF}\u{1E00}-\u{1EFF}";
        Regex::new(&format!(r"[{letters}]+|[^\s{letters}]")).expect("a constant")
    });
    let words: Vec<Range<usize>> = WORD.find_iter(line).map(|word| word.range()).collect();
    if words.is_empty() && !line.is_empty() { vec![0..0] } else { words }
}

/// The parts of a line that are not in the old one, as `diffWords` of the npm package `diff` 10 shows them: white space
/// around words makes no difference, and belongs to what is new only where the old line has none like it.
pub fn new_words(old: &str, new: &str) -> Vec<Range<usize>> {
    let (old_words, new_words) = (words(old), words(new));
    let texts = |line: &str, words: &[Range<usize>]| words.iter().map(|word| line[word.clone()].to_owned()).collect::<Vec<_>>();
    let hunks = line_diff::diff(&texts(old, &old_words), &texts(new, &new_words));
    // The white space before the first and after the last word of a range.
    let around = |line: &str, words: &[Range<usize>], range: &Range<usize>| {
        let start = range.start.checked_sub(1).map_or(0, |before| words[before].end);
        let end = words.get(range.end).map_or(line.len(), |after| after.start);
        (line[start..words[range.start].start].to_owned(), line[words[range.end - 1].end..end].to_owned())
    };
    let mut parts = Vec::new();
    for Hunk { old: gone, new: range, .. } in hunks.into_iter().filter(|hunk| !hunk.same && !hunk.new.is_empty()) {
        let (follows, precedes) = (range.start > 0, range.end < new_words.len());
        let (before, after) = around(new, &new_words, &range);
        let (mut start, mut end) = (new_words[range.start].start - before.len(), new_words[range.end - 1].end + after.len());
        if gone.is_empty() {
            start += if follows { before.len() } else { 0 };
        } else {
            let (old_before, old_after) = around(old, &old_words, &gone);
            let same = |a: &mut dyn Iterator<Item = char>, b: &mut dyn Iterator<Item = char>| -> usize {
                a.zip(b).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum()
            };
            start += if follows { same(&mut before.chars(), &mut old_before.chars()) } else { 0 };
            end -= if precedes { same(&mut after.chars().rev(), &mut old_after.chars().rev()) } else { 0 };
        }
        parts.push(start..end);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fixture;
    use serde_json::json;

    #[test]
    fn new_words_are_those_of_the_package() {
        let cases = fixture("words-2x.json");
        let cases = cases.as_array().unwrap();
        assert!(cases.len() >= 300);
        for case in cases {
            let words = new_words(case[0].as_str().unwrap(), case[1].as_str().unwrap());
            let words: Vec<[usize; 2]> = words.into_iter().map(|range| [range.start, range.end]).collect();
            assert_eq!(json!(words), case[2], "{case}");
        }
    }

    #[test]
    fn lines_are_added_removed_and_modified() {
        let modified = |line: usize, original: &str, words: &[Range<usize>]| InlineChange {
            line,
            change: LineChange::Modified { original: original.into(), words: words.to_vec() },
        };
        let added = |line| InlineChange { line, change: LineChange::Added };
        let removed = |line, original: &str| InlineChange { line, change: LineChange::Removed { original: original.into() } };
        let one = 10..11;
        let one = std::slice::from_ref(&one);
        assert_eq!(changed_lines("const a = 1;\nconst b = 2;\n", "const a = 1;\nconst b = 3;\nconst c = 4;\n"), [modified(1, "const b = 2;", one), added(2)]);
        assert_eq!(changed_lines("a\nb1\nb2\nc\n", "a\nB1\nc\nd"), [modified(1, "b1", &[0..2]), removed(2, "b2"), added(3)]);
        assert_eq!(changed_lines("a\n\nb\n", "b\n"), [removed(0, "a"), removed(0, "")]);
        assert_eq!(changed_lines("export const n = 1;\n", "export const n = 1;\n"), []);
        assert_eq!(changed_lines("", "x"), [added(0)]);
    }
}
