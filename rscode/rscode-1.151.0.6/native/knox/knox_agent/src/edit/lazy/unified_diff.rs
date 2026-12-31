// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Unified diffs as models write them. The line numbers are often wrong, so a hunk goes where its old lines are.

use super::super::split_lines;
use anyhow::{Result, bail};
use knox_types::{DiffLine, DiffLineType};
use knox_util::{i18n::t, js};

/// Whether the text has a hunk header and lines of a hunk.
pub(super) fn is_unified_diff(text: &str) -> bool {
    let lines: Vec<&str> = js::trim(text).split('\n').collect();
    let is_header = |line: &&str| re!(r"^@@ -\d+,?\d* \+\d+,?\d* @@").is_match(line);
    let is_content = |line: &&str| !line.starts_with("---") && !line.starts_with("+++") && (line.is_empty() || line.starts_with(['+', ' ', '-']));
    lines.len() >= 3 && lines.iter().any(|line| is_header(&line)) && lines.iter().any(|line| is_content(&line))
}

/// Fails when the old lines of a hunk are not in the source after the hunk before it.
pub(super) fn apply(source: &str, diff: &str) -> Result<Vec<DiffLine>> {
    let source = split_lines(source);
    let mut result = Vec::new();
    let mut add = |kind, line: &str| result.push(DiffLine { kind, line: line.to_owned() });
    let mut at = 0;
    for hunk in hunks(diff) {
        let old_lines: Vec<&str> = hunk.iter().filter(|line| !line.starts_with('+')).map(|line| without_sign(line)).collect();
        let Some(start) = find(&source, &old_lines, at) else { bail!(t("hunkCouldNotBeApplied")) };
        for line in &source[at..start] {
            add(DiffLineType::Same, line);
        }
        at = start;
        for line in hunk {
            if line.starts_with('+') {
                add(DiffLineType::New, without_sign(line));
                continue;
            }
            // The line of the source, as the diff may have its indentation wrong.
            add(if line.starts_with('-') { DiffLineType::Old } else { DiffLineType::Same }, source[at]);
            at += 1;
        }
    }
    for line in &source[at..] {
        add(DiffLineType::Same, line);
    }
    Ok(result)
}

fn without_sign(line: &str) -> &str {
    let mut chars = line.chars();
    chars.next();
    chars.as_str()
}

fn hunks(diff: &str) -> Vec<Vec<&str>> {
    let mut lines = split_lines(diff);
    // The line break at the end of the text, not an empty line of the source.
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    let mut hunks: Vec<Vec<&str>> = Vec::new();
    let mut at = 0;
    while let Some(&line) = lines.get(at) {
        at += 1;
        // In a hunk, `--- x` can also be the removed line `-- x`; a file header has its other two lines after it.
        let next = |ahead: usize, start: &str| lines.get(at + ahead).is_some_and(|line| line.starts_with(start));
        if line.starts_with("---") && next(0, "+++") && next(1, "@@") {
            at += 1;
        } else if line.starts_with("@@") {
            hunks.push(Vec::new());
        } else if let Some(hunk) = hunks.last_mut()
            && line != r"\ No newline at end of file"
        {
            hunk.push(line);
        }
    }
    hunks
}

fn find(source: &[&str], old_lines: &[&str], from: usize) -> Option<usize> {
    let is_same = |(a, b): (&&str, &&str)| a.trim_start_matches(js::is_space) == b.trim_start_matches(js::is_space);
    let last = source.len().checked_sub(old_lines.len())?;
    (from..=last).find(|&at| source[at..].iter().zip(old_lines).all(is_same))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::signed;

    fn applied(source: &str, diff: &str) -> Option<String> {
        Some(signed(&apply(source, diff).ok()?).join("\n"))
    }

    #[test]
    fn takes_a_line_break_at_the_end_of_the_diff() {
        // 2.x looked for an empty line after `b` and failed.
        assert_eq!(applied("a\nb\nc\n", "@@ -1,2 +1,2 @@\n a\n-b\n+B\n").as_deref(), Some(" a\n-b\n+B\n c\n "));
    }

    #[test]
    fn removes_a_line_that_looks_like_a_header() {
        // 2.x took `--- old` for a header, and the diff failed.
        assert_eq!(applied("x\n-- old\ny", "--- a/q.sql\n+++ b/q.sql\n@@ -1,3 +1,3 @@\n x\n--- old\n+-- new\n y").as_deref(), Some(" x\n--- old\n+-- new\n y"));
    }

    #[test]
    fn reads_a_diff_from_git() {
        let diff =
            "diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n\\ No newline at end of file\n--- a/y\n+++ b/y\n@@ -1 +1 @@\n-c\n+d";
        assert_eq!(applied("a\nc", diff).as_deref(), Some("-a\n+b\n-c\n+d"));
    }

    #[test]
    fn fails_when_a_hunk_is_not_in_the_source() {
        assert_eq!(applied("a\nb", "@@ -1 +1 @@\n-c\n+d"), None);
        assert_eq!(applied("a", "@@ -1,2 +1 @@\n-a\n-b\n+d"), None);
    }
}
