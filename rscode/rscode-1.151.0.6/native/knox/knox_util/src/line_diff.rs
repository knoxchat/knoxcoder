// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The line diff of the npm package `diff` 10 (`diffLines`): Myers' algorithm with the same choice between scripts of
//! equal length, because hunks people accept and patches Knox saves were made with it.

use knox_types::{DiffLine, DiffLineType};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::ops::Range;

/// Lines that are the same in both texts, or old lines (perhaps none) in the place of new ones (perhaps none).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub same: bool,
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// A run of equal items at the end of a path through the edit graph.
struct Run {
    old: usize,
    new: usize,
    count: usize,
    previous: Option<usize>,
}

#[derive(Clone, Copy)]
struct Path {
    /// How many old items it has passed.
    old: isize,
    last: Option<usize>,
}

/// The hunks from `old` to `new`, in order; they cover both.
pub fn diff<T: Eq + Hash>(old: &[T], new: &[T]) -> Vec<Hunk> {
    diff_within(old, new, usize::MAX).unwrap_or_default()
}

/// [`diff`], but `None` when it takes more than `max_edits` removed and added items (`maxEditLength`): the time grows with them.
pub fn diff_within<T: Eq + Hash>(old: &[T], new: &[T], max_edits: usize) -> Option<Vec<Hunk>> {
    let prefix = old.iter().zip(new).take_while(|(old, new)| old == new).count();
    let mut hunks = Vec::new();
    let mut add = |same: bool, old: Range<usize>, new: Range<usize>| match hunks.last_mut() {
        _ if old.is_empty() && new.is_empty() => {}
        Some(Hunk { same: true, old: last_old, new: last_new }) if same => (last_old.end, last_new.end) = (old.end, new.end),
        _ => hunks.push(Hunk { same, old, new }),
    };
    add(true, 0..prefix, 0..prefix);
    let (mut next_old, mut next_new) = (prefix, prefix);
    for (at_old, at_new) in matches(old, new, prefix, max_edits)? {
        add(false, next_old..at_old, next_new..at_new);
        add(true, at_old..at_old + 1, at_new..at_new + 1);
        (next_old, next_new) = (at_old + 1, at_new + 1);
    }
    add(false, next_old..old.len(), next_new..new.len());
    Some(hunks)
}

/// The indexes of the items after `prefix` that both sides keep. Items that only one side has cannot be among them, so
/// they are left out before the search, whose time grows with the number of differences.
fn matches<T: Eq + Hash>(old: &[T], new: &[T], prefix: usize, max_edits: usize) -> Option<Vec<(usize, usize)>> {
    let all = old.len() + new.len() - 2 * prefix;
    let mut ids = HashMap::new();
    for item in &old[prefix..] {
        let next = ids.len();
        ids.entry(item).or_insert(next);
    }
    let in_new: HashSet<&T> = new[prefix..].iter().collect();
    let shared = |items: &[T]| -> Vec<(usize, usize)> {
        let items = items.iter().enumerate().skip(prefix);
        items.filter(|(_, item)| in_new.contains(item)).filter_map(|(index, item)| Some((*ids.get(item)?, index))).collect()
    };
    let (old, new) = (shared(old), shared(new));
    let max_edits = max_edits.checked_sub(all - old.len() - new.len())?;
    let mut pairs = Vec::new();
    let mut runs: Vec<Run> = Vec::new();
    let mut run = longest(&old, &new, max_edits, &mut runs)?;
    while let Some(index) = run {
        let Run { old: at_old, new: at_new, count, previous } = runs[index];
        pairs.extend((0..count).rev().map(|offset| (old[at_old + offset].1, new[at_new + offset].1)));
        run = previous;
    }
    pairs.reverse();
    Some(pairs)
}

/// The last run of the path the package picks. `best` holds the path that got furthest on each diagonal
/// (old position - new position). `None`: the path is longer than `max_edits`.
fn longest(old: &[(usize, usize)], new: &[(usize, usize)], max_edits: usize, runs: &mut Vec<Run>) -> Option<Option<usize>> {
    let (old_len, new_len) = (old.len() as isize, new.len() as isize);
    // Follows equal items from the end of a path on `diagonal`; answers the new position.
    let mut follow = |path: &mut Path, diagonal: isize| {
        let start = path.old;
        while path.old < old_len && path.old - diagonal < new_len && old[path.old as usize].0 == new[(path.old - diagonal) as usize].0 {
            path.old += 1;
        }
        if path.old > start {
            runs.push(Run { old: start as usize, new: (start - diagonal) as usize, count: (path.old - start) as usize, previous: path.last });
            path.last = Some(runs.len() - 1);
        }
        path.old - diagonal
    };
    let mut path = Path { old: 0, last: None };
    let reached = follow(&mut path, 0);
    if path.old >= old_len && reached >= new_len {
        return Some(path.last);
    }
    // A path at an edge of the graph ends the search beyond its diagonal.
    let mut lowest = if reached >= new_len { 1 } else { isize::MIN };
    let mut highest = if path.old >= old_len { -1 } else { isize::MAX };
    let slot = |diagonal: isize| (diagonal + new_len + 1) as usize;
    let mut best: Vec<Option<Path>> = vec![None; slot(old_len + 1) + 1];
    best[slot(0)] = Some(path);
    for length in 1..=(old_len + new_len).min(isize::try_from(max_edits).unwrap_or(isize::MAX)) {
        let mut diagonal = lowest.max(-length);
        while diagonal <= highest.min(length) {
            let removed = best[slot(diagonal - 1)].take().filter(|path| path.old < old_len);
            let added = best[slot(diagonal + 1)].filter(|path| path.old - diagonal <= new_len);
            let next = match (removed, added) {
                (None, None) => None,
                (Some(removed), Some(added)) if removed.old < added.old => Some(added),
                (Some(removed), _) => Some(Path { old: removed.old + 1, ..removed }),
                (None, added) => added,
            };
            let next = next.map(|mut path| {
                let reached = follow(&mut path, diagonal);
                (path, reached)
            });
            if let Some((path, reached)) = next {
                match (path.old >= old_len, reached >= new_len) {
                    (true, true) => return Some(path.last),
                    (true, false) => highest = highest.min(diagonal - 1),
                    (false, true) => lowest = lowest.max(diagonal + 1),
                    (false, false) => {}
                }
            }
            best[slot(diagonal)] = next.map(|(path, _)| path);
            diagonal += 2;
        }
    }
    None
}

/// The lines of a text without their `\n`; one at the very end does not start another line.
pub fn lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

/// `myersDiff`: every line of both texts, the old ones of a hunk first. Empty old lines at the end are left out.
pub fn diff_lines(old: &[&str], new: &[&str]) -> Vec<DiffLine> {
    let mut result = Vec::with_capacity(old.len().max(new.len()));
    let mut add = |kind: DiffLineType, lines: &[&str]| result.extend(lines.iter().map(|line| DiffLine { kind, line: (*line).to_owned() }));
    for hunk in diff(old, new) {
        if hunk.same {
            add(DiffLineType::Same, &new[hunk.new]);
        } else {
            add(DiffLineType::Old, &old[hunk.old]);
            add(DiffLineType::New, &new[hunk.new]);
        }
    }
    while result.last().is_some_and(|line| line.kind == DiffLineType::Old && line.line.is_empty()) {
        result.pop();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gives_up_on_too_many_edits() {
        let (old, new) = (["a", "x", "b", "c"], ["a", "b", "c", "y", "z"]);
        let all = diff(&old, &new);
        assert_eq!(diff_within(&old, &new, 3), Some(all));
        assert_eq!(diff_within(&old, &new, 2), None);
        assert_eq!(diff_within(&["a", "b"], &["b", "a"], 2).map(|hunks| hunks.len()), Some(3));
        assert_eq!(diff_within(&["a", "b"], &["b", "a"], 1), None);
        assert_eq!(diff_within(&["a"], &["a"], 0).map(|hunks| hunks.len()), Some(1));
    }

    /// Each line: old items, new items and the script the package made of them (`=`, `-` and `+` with a count).
    const SCRIPTS: &str = include_str!("../fixtures/line_diff.txt");

    fn script(old: &[&str], new: &[&str]) -> String {
        let mut script = String::new();
        for hunk in diff(old, new) {
            let parts = if hunk.same { [('=', hunk.new.len()), ('=', 0)] } else { [('-', hunk.old.len()), ('+', hunk.new.len())] };
            script.extend(parts.into_iter().filter(|(_, count)| *count > 0).map(|(sign, count)| format!("{sign}{count}")));
        }
        script
    }

    #[test]
    fn picks_the_scripts_of_the_package() {
        assert!(SCRIPTS.lines().count() > 300);
        for case in SCRIPTS.lines() {
            let [old, new, expected] = case.split('|').collect::<Vec<_>>()[..] else { panic!("{case}") };
            let items = |text: &str| -> Vec<String> { text.chars().map(String::from).collect() };
            let (old, new) = (items(old), items(new));
            let [old, new] = [&old, &new].map(|items| items.iter().map(String::as_str).collect::<Vec<_>>());
            assert_eq!(script(&old, &new), expected, "{case}");
        }
    }

    #[test]
    fn lists_the_lines_of_both_texts() {
        let diff = |old: &str, new: &str| -> Vec<String> {
            let sign = |kind| match kind {
                DiffLineType::Same => ' ',
                DiffLineType::Old => '-',
                DiffLineType::New => '+',
            };
            diff_lines(&lines(old), &lines(new)).iter().map(|line| format!("{}{}", sign(line.kind), line.line)).collect()
        };
        assert_eq!(diff("a\nb\nc\n", "a\nB\nc"), [" a", "-b", "+B", " c"]);
        assert_eq!(diff("A\n", "A\n\n"), [" A", "+"]);
        assert_eq!(diff("a\n\n\n", "a\n"), [" a"]);
        assert_eq!(diff("", "x\ny\n"), ["+x", "+y"]);
        assert_eq!(diff("", ""), Vec::<String>::new());
    }
}
