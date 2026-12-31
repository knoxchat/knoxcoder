// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A line diff against lines that still arrive.

use super::distance::{RelativeTo, within};
use super::{DiffStream, LineStream};
use async_stream::try_stream;
use futures::StreamExt;
use knox_types::{DiffLine, DiffLineType};
use knox_util::js;

/// Compares the new lines with the old ones in the order they arrive. Every old and every new line comes out once, `same`
/// for both; the old lines of a change come before its new ones.
pub fn stream_diff(old_lines: Vec<String>, mut new_lines: LineStream) -> DiffStream {
    try_stream! {
        let mut old = old_lines.into_iter();
        // After one mistake in the indentation others are likely.
        let mut seen_indentation_mistake = false;
        while let Some(new_line) = new_lines.next().await.transpose()? {
            let Some(found) = find_match(&new_line, old.as_slice(), seen_indentation_mistake) else {
                yield DiffLine { kind: DiffLineType::New, line: new_line };
                continue;
            };
            seen_indentation_mistake |= found.differs_in_space;
            for line in old.by_ref().take(found.index) {
                yield DiffLine { kind: DiffLineType::Old, line };
            }
            let Some(line) = old.next() else { continue };
            if found.is_perfect {
                yield DiffLine { kind: DiffLineType::Same, line };
            } else {
                yield DiffLine { kind: DiffLineType::Old, line };
                yield DiffLine { kind: DiffLineType::New, line: new_line };
            }
        }
        for line in old {
            yield DiffLine { kind: DiffLineType::Old, line };
        }
    }
    .boxed()
}

#[derive(Debug, PartialEq)]
struct Match {
    index: usize,
    /// The old line stays, also when the model got its indentation wrong.
    is_perfect: bool,
    differs_in_space: bool,
}

/// The first old line that `new_line` stands for (`matchLine`).
fn find_match(new_line: &str, old_lines: &[String], ignore_indentation: bool) -> Option<Match> {
    let trimmed = js::trim(new_line);
    // An empty line only stands for the very next one.
    if trimmed.is_empty() && old_lines.first().is_some_and(|line| js::trim(line).is_empty()) {
        return Some(Match { index: 0, is_perfect: true, differs_in_space: !new_line.is_empty() });
    }
    // An end bracket too far away belongs to something else.
    let reach = if matches!(trimmed, "}" | "});" | "})") { 5 } else { usize::MAX };
    let new_line_end_trimmed = new_line.trim_end_matches(js::is_space);
    for (index, old_line) in old_lines.iter().enumerate().take(reach) {
        let old_line_end_trimmed = old_line.trim_end_matches(js::is_space);
        if new_line_end_trimmed == old_line_end_trimmed && !new_line_end_trimmed.is_empty() {
            return Some(Match { index, is_perfect: true, differs_in_space: false });
        }
        if lines_match(new_line_end_trimmed, old_line_end_trimmed, index) {
            // Corrects the indentation, but not of a line so short that it could be another one.
            let is_perfect = trimmed == js::trim(old_line) && (ignore_indentation || js::len(trimmed) > 8);
            return Some(Match { index, is_perfect, differs_in_space: is_perfect && new_line != old_line });
        }
    }
    None
}

fn lines_match(new_line: &str, old_line: &str, lines_between: usize) -> bool {
    let trimmed = js::trim(new_line);
    if trimmed == js::trim(old_line) {
        return !trimmed.is_empty();
    }
    // One edit away from an empty line and from each other.
    if trimmed.is_empty() || matches!(trimmed, "}" | "*" | "});" | "})") {
        return false;
    }
    // The further away, the less likely it is the same line.
    let limit = 0.48 - lines_between as f64 * 0.06;
    limit > 0.0 && within(new_line, old_line, limit, RelativeTo::Longer)
}
