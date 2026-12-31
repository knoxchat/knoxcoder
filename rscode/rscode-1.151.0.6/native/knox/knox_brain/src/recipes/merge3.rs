// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-35 and MC-36: the difference of two texts by lines, and a careful three-way merge (`merge3.ts`).
//!
//! [`merge3`] keeps what the user changed and applies what the recipe changed. Edits that overlap or touch are a conflict:
//! it never guesses. The diff is not the one of `knox_util`, because where the two place an edit differently the merge
//! would find other conflicts than 2.x.

use std::fmt;

/// Replaces the lines `start..end` of the old text with `lines`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk<'a> {
    pub start: usize,
    pub end: usize,
    pub lines: Vec<&'a str>,
}

/// Over this many cells two texts are not compared; they count as changed throughout.
const MAX_CELLS: usize = 4_000_000;
/// Lines around a change in [`unified`].
const CONTEXT: usize = 2;
/// Lines of a diff that a preview shows.
pub const MAX_DIFF_LINES: usize = 200;

/// The lines of a text; an empty text has none.
fn lines(text: &str) -> Vec<&str> {
    if text.is_empty() { Vec::new() } else { text.split('\n').collect() }
}

/// What turns `a` into `b`, or `None` when they are too large to compare.
pub fn diff<'a>(a: &[&str], b: &[&'a str]) -> Option<Vec<Hunk<'a>>> {
    let head = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let (a, b) = (&a[head..], &b[head..]);
    let tail = a.iter().rev().zip(b.iter().rev()).take_while(|(a, b)| a == b).count();
    let (a, b) = (&a[..a.len() - tail], &b[..b.len() - tail]);
    if a.is_empty() && b.is_empty() {
        return Some(Vec::new());
    }
    let width = b.len() + 1;
    let cells = (a.len() + 1).checked_mul(width).filter(|cells| *cells <= MAX_CELLS)?;
    // The longest common part of what follows, from the end.
    let mut common = vec![0_u32; cells];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            let (down, right) = (common[(i + 1) * width + j], common[i * width + j + 1]);
            common[i * width + j] = if a[i] == b[j] { common[(i + 1) * width + j + 1] + 1 } else { down.max(right) };
        }
    }
    let mut hunks = Vec::new();
    let mut open: Option<Hunk<'a>> = None;
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            hunks.extend(open.take());
            i += 1;
            j += 1;
            continue;
        }
        let hunk = open.get_or_insert_with(|| Hunk { start: head + i, end: head + i, lines: Vec::new() });
        if j < b.len() && (i == a.len() || common[i * width + j + 1] >= common[(i + 1) * width + j]) {
            hunk.lines.push(b[j]);
            j += 1;
        } else {
            i += 1;
            hunk.end = head + i;
        }
    }
    hunks.extend(open);
    Some(hunks)
}

/// Why two versions cannot be merged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    TooLarge,
    /// Both changed the text near this line, counted from 1.
    Near(usize),
}

impl fmt::Display for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("file too large to merge"),
            Self::Near(line) => write!(f, "conflicting edits near line {line}"),
        }
    }
}

impl std::error::Error for Conflict {}

/// `current` with the edits that turn `base` into `result`.
pub fn merge3(base: &str, current: &str, result: &str) -> Result<String, Conflict> {
    if current == result || current == base {
        return Ok(result.to_owned());
    }
    if result == base {
        return Ok(current.to_owned());
    }
    let base = lines(base);
    let (current, result) = (lines(current), lines(result));
    let (Some(ours), Some(theirs)) = (diff(&base, &current), diff(&base, &result)) else { return Err(Conflict::TooLarge) };

    let mut out: Vec<&str> = Vec::new();
    let mut at = 0;
    let (mut ours, mut theirs) = (ours.into_iter().peekable(), theirs.into_iter().peekable());
    loop {
        let hunk = match (ours.peek(), theirs.peek()) {
            (Some(a), Some(b)) if a.start <= b.end && b.start <= a.end => {
                if a != b {
                    return Err(Conflict::Near(a.start.min(b.start) + 1));
                }
                theirs.next();
                ours.next()
            }
            (Some(a), Some(b)) if a.start < b.start => ours.next(),
            (Some(_), None) => ours.next(),
            _ => theirs.next(),
        };
        let Some(hunk) = hunk else { break };
        out.extend(&base[at..hunk.start]);
        out.extend(hunk.lines);
        at = hunk.end;
    }
    out.extend(&base[at..]);
    Ok(out.join("\n"))
}

/// How many lines a change adds and removes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Delta {
    pub added: usize,
    pub removed: usize,
}

impl std::ops::AddAssign for Delta {
    fn add_assign(&mut self, other: Self) {
        self.added += other.added;
        self.removed += other.removed;
    }
}

pub fn delta(before: &str, after: &str) -> Delta {
    let (before, after) = (lines(before), lines(after));
    let Some(hunks) = diff(&before, &after) else { return Delta { added: after.len(), removed: before.len() } };
    let mut sum = Delta::default();
    for hunk in hunks {
        sum += Delta { added: hunk.lines.len(), removed: hunk.end - hunk.start };
    }
    sum
}

/// A short diff for people and the model, with at most `max_lines` lines. `None` is a file that does not exist.
pub fn unified(path: &str, before: Option<&str>, after: Option<&str>, max_lines: usize) -> String {
    let (a, b) = (lines(before.unwrap_or_default()), lines(after.unwrap_or_default()));
    let name = |side: &str, exists: bool| if exists { format!("{side}/{path}") } else { "/dev/null".into() };
    let mut out = vec![format!("--- {}", name("a", before.is_some())), format!("+++ {}", name("b", after.is_some()))];
    let Some(hunks) = diff(&a, &b) else {
        out.push("(file too large to diff)".into());
        return out.join("\n");
    };
    for hunk in hunks {
        let (from, to) = (hunk.start.saturating_sub(CONTEXT), a.len().min(hunk.end + CONTEXT));
        out.push(format!("@@ -{},{} @@", from + 1, to - from));
        out.extend(a[from..hunk.start].iter().map(|line| format!(" {line}")));
        out.extend(a[hunk.start..hunk.end].iter().map(|line| format!("-{line}")));
        out.extend(hunk.lines.iter().map(|line| format!("+{line}")));
        out.extend(a[hunk.end..to].iter().map(|line| format!(" {line}")));
    }
    if out.len() > max_lines {
        let more = out.len() - max_lines;
        out.truncate(max_lines);
        out.push(format!("… ({more} more lines)"));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "a\nb\nc\nd\ne\nf";

    #[test]
    fn edits_apart_from_each_other_are_combined() {
        assert_eq!(merge3(BASE, "A\nb\nc\nd\ne\nf", "a\nb\nc\nd\ne\nF").as_deref(), Ok("A\nb\nc\nd\ne\nF"));
        let same = "a\nb\nz\nd\ne\nf";
        assert_eq!(merge3(BASE, same, same).as_deref(), Ok(same));
        assert_eq!(merge3(BASE, BASE, "x").as_deref(), Ok("x"));
        assert_eq!(merge3(BASE, "x", BASE).as_deref(), Ok("x"));
        // Both made the same edit, and the recipe one more.
        assert_eq!(merge3(BASE, "a\nz\nc\nd\ne\nf", "a\nz\nc\nd\ne\nF").as_deref(), Ok("a\nz\nc\nd\ne\nF"));
    }

    #[test]
    fn edits_that_meet_are_a_conflict() {
        assert_eq!(merge3(BASE, "a\nb\nuser\nd\ne\nf", "a\nb\nrecipe\nd\ne\nf"), Err(Conflict::Near(3)));
        assert_eq!(merge3(BASE, "a\nx\nc\nd\ne\nf", "a\nb\ny\nd\ne\nf"), Err(Conflict::Near(2)));
        let (long, other) = ("x\n".repeat(2500), "y\n".repeat(2500));
        assert_eq!(merge3(&long, &format!("a{long}"), &other).unwrap_err().to_string(), "file too large to merge");
    }

    #[test]
    fn deltas_and_diffs() {
        assert_eq!(delta("a\nb", "a\nc\nd"), Delta { added: 2, removed: 1 });
        assert_eq!(unified("x.ts", Some("a\nb"), Some("a\nc"), MAX_DIFF_LINES), "--- a/x.ts\n+++ b/x.ts\n@@ -1,2 @@\n a\n-b\n+c");
        assert!(unified("n.ts", None, Some("hi"), MAX_DIFF_LINES).starts_with("--- /dev/null\n+++ b/n.ts"));
        assert!(unified("n.ts", Some("hi"), None, MAX_DIFF_LINES).contains("+++ /dev/null"));
        assert!(unified("n.ts", None, Some(&"x\n".repeat(50)), 10).ends_with("\n… (44 more lines)"));
    }
}
