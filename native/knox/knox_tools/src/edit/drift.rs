// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! An old text that is partly out of date: the model read the file some time ago, or left a line out. What it wants to change is the
//! difference of its old and its new text, and only that is changed. Every other line stays as it is in the file.
//!
//! It never guesses. The lines to change have to be in the file, one after the other, and so has a line beside them that is nowhere else in
//! it; for lines to add, those around them. 2.x refused such an edit.

use super::matching::{indent, line_key, reindent};
use knox_util::js;
use knox_util::line_diff::{self, Hunk};
use std::collections::HashMap;
use std::ops::Range;

/// Lines of the file around the old text that are searched, for lines that were added to it.
const SLACK: usize = 12;
const MAX_LINES: usize = 2000;
/// Letters and digits in a line that can tell a place: `}` and `else {` cannot.
const MIN_TELLING: usize = 6;

/// `content` with what turns `old` into `new`, both with LF only.
pub fn merge(content: &str, old: &str, new: &str) -> Option<String> {
    if !js::trim(new).is_empty() && old.ends_with('\n') != new.ends_with('\n') {
        return None;
    }
    let (old, new) = (line_diff::lines(old), line_diff::lines(new));
    if !(2..=MAX_LINES).contains(&old.len()) {
        return None;
    }
    let file: Vec<&str> = content.split('\n').collect();
    let changes: Vec<Hunk> = line_diff::diff(&old, &new).into_iter().filter(|hunk| !hunk.same).collect();
    let place = Place::find(&old, &file, &changes)?;
    let mut result: Vec<String> = Vec::new();
    let mut copied = 0;
    for change in &changes {
        let (range, lines) = place.change(change, &new)?;
        result.extend(file.get(copied..range.start)?.iter().map(|line| (*line).to_string()));
        result.extend(lines);
        copied = range.end;
    }
    result.extend(file[copied..].iter().map(|line| (*line).to_string()));
    Some(result.join("\n"))
}

/// Where the lines of the old text are in the file.
struct Place<'a> {
    old: &'a [&'a str],
    file: &'a [&'a str],
    /// For each old line its line in the file; blank lines have none.
    at: Vec<Option<usize>>,
    /// For each old line the number of its run: lines that follow each other in both, blank ones aside.
    run: Vec<usize>,
    /// The runs that can only be the ones that were meant.
    sure: Vec<bool>,
}

fn is_blank(line: &str) -> bool {
    js::trim(line).is_empty()
}

impl<'a> Place<'a> {
    fn find(old: &'a [&'a str], file: &'a [&'a str], changes: &[Hunk]) -> Option<Self> {
        let keys = |lines: &[&str]| lines.iter().map(|line| line_key(line)).collect::<Vec<_>>();
        let (old_keys, file_keys) = (keys(old), keys(file));
        let count = |keys: &'_ [String]| {
            let mut counts: HashMap<String, usize> = HashMap::new();
            keys.iter().for_each(|key| *counts.entry(key.clone()).or_default() += 1);
            counts
        };
        let (in_old, in_file) = (count(&old_keys), count(&file_keys));
        let is_telling =
            |key: &String| key.chars().filter(|c| c.is_alphanumeric()).count() >= MIN_TELLING && in_old.get(key) == Some(&1) && in_file.get(key) == Some(&1);
        let telling: Vec<(usize, usize)> = (old_keys.iter().enumerate())
            .filter(|(_, key)| is_telling(key))
            .filter_map(|(index, key)| Some((index, file_keys.iter().position(|other| other == key)?)))
            .collect();
        let (first, last) = (telling.first()?, telling.last()?);
        if telling.windows(2).any(|pair| pair[0].1 >= pair[1].1) || last.1 - first.1 > last.0 - first.0 + 4 * SLACK {
            return None;
        }
        let start = first.1.saturating_sub(first.0 + SLACK);
        let end = file.len().min(last.1 + old.len() - last.0 + SLACK);

        let mut at = vec![None; old.len()];
        for hunk in line_diff::diff(&old_keys, &file_keys[start..end]).into_iter().filter(|hunk| hunk.same) {
            for (line, there) in hunk.old.zip(hunk.new) {
                at[line] = Some(start + there).filter(|_| !old_keys[line].is_empty());
            }
        }
        let asked = old_keys.iter().filter(|key| !key.is_empty()).count();
        if at.iter().flatten().count() * 2 < asked {
            return None;
        }

        // Each run with its first and last old line.
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut run = vec![0; old.len()];
        for line in (0..old.len()).filter(|line| at[*line].is_some()) {
            let follows = runs.last().is_some_and(|(_, last)| {
                let between = file.get(at[*last].unwrap_or(0) + 1..at[line].unwrap_or(0)).unwrap_or_default();
                old_keys[last + 1..line].iter().all(String::is_empty) && between.iter().all(|line| is_blank(line))
            });
            match runs.last_mut().filter(|_| follows) {
                Some((_, last)) => *last = line,
                None => runs.push((line, line)),
            }
            run[line] = runs.len() - 1;
        }
        let stays = |line: &usize| !changes.iter().any(|change| change.old.contains(line));
        // At most one line more than the model knows of is between two runs. Else the second can be the end of another function.
        let is_near = |before: usize, after: usize| {
            let (from, to) = (runs[before].1 + 1, runs[after].0);
            let lines = file[at[from - 1].unwrap_or(0) + 1..at[to].unwrap_or(0)].iter().filter(|line| !is_blank(line)).count();
            lines <= old_keys[from..to].iter().filter(|key| !key.is_empty()).count() + 1
        };
        let sure = (0..runs.len()).map(|index| {
            let (first, last) = runs[index];
            let mut telling = (first..=last).filter(|line| at[*line].is_some() && is_telling(&old_keys[*line])).peekable();
            if telling.peek().is_none() {
                return false;
            }
            let (before, after) = (index.checked_sub(1), Some(index + 1).filter(|next| *next < runs.len()));
            let is_alone = before.is_none() && after.is_none() && first == last;
            telling.any(|line| stays(&line))
                || !is_alone && before.is_none_or(|before| is_near(before, index)) && after.is_none_or(|after| is_near(index, after))
        });
        let sure = sure.collect();
        Some(Self { old, file, at, run, sure })
    }

    /// The line of the file for an old line whose place is sure.
    fn sure_line(&self, line: usize) -> Option<usize> {
        self.at[line].filter(|_| self.sure[self.run[line]])
    }

    /// The lines of the file that a change replaces, and what comes there.
    fn change(&self, change: &Hunk, new: &[&str]) -> Option<(Range<usize>, Vec<String>)> {
        let (from, to) = (change.old.start, change.old.end);
        let written = |line: &usize| !is_blank(self.old[*line]);
        let removed: Vec<usize> = (from..to).filter(written).collect();
        let blank_before = |at: usize, most: usize| self.file[..at].iter().rev().take(most).take_while(|line| is_blank(line)).count();
        let blank_after = |at: usize, most: usize| self.file[at..].iter().take(most).take_while(|line| is_blank(line)).count();
        let added = |like: usize, there: usize, lines: &[&str]| -> Vec<String> {
            let (model, file) = (indent(self.old[like]), indent(self.file[there]));
            lines.iter().map(|line| if model == file { (*line).to_string() } else { reindent(line, model, file) }).collect()
        };
        if let (Some(first), Some(last)) = (removed.first().copied(), removed.last().copied()) {
            let (start, end) = (self.sure_line(first)?, self.sure_line(last)?);
            if removed.iter().any(|line| self.at[*line].is_none() || self.run[*line] != self.run[first]) {
                return None;
            }
            let range = start - blank_before(start, first - from)..end + 1 + blank_after(end + 1, to - 1 - last);
            return Some((range, added(first, start, &new[change.new.clone()])));
        }
        let before = (0..from).rev().find(written).and_then(|line| Some((line, self.sure_line(line)?)));
        let after = (to..self.old.len()).find(written).and_then(|line| Some((line, self.sure_line(line)?)));
        match (before, after) {
            // At most blank lines are between them.
            (Some((line, there)), Some((next, _))) if self.run[line] == self.run[next] && change.old.is_empty() && from == line + 1 => {
                Some((there + 1..there + 1, added(line, there, &new[change.new.clone()])))
            }
            (Some((line, there)), Some((next, end))) if self.run[line] == self.run[next] => {
                let lines = [&self.old[line + 1..from], &new[change.new.clone()], &self.old[to..next]].concat();
                Some((there + 1..end, added(line, there, &lines)))
            }
            // There is something else between them now, so the place could be before or after it.
            (Some(_), Some(_)) => None,
            (Some((line, there)), None) => {
                let at = there + 1 + blank_after(there + 1, from - line - 1);
                Some((at..at, added(line, there, &new[change.new.clone()])))
            }
            (None, Some((next, there))) => {
                let at = there - blank_before(there, next - to);
                Some((at..at, added(next, there, &new[change.new.clone()])))
            }
            (None, None) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "import a from \"a\";\n\nfunction load(path) {\n\t// Cached since 2.1\n\tconst text = read(path);\n\tif (!text) {\n\t\treturn null;\n\t}\n\treturn parse(text);\n}\n\nfunction save(path) {\n\tif (!path) {\n\t\treturn null;\n\t}\n}\n";

    #[test]
    fn only_the_change_goes_into_the_file() {
        // The model forgot the comment and remembers another last line.
        let old = "function load(path) {\n\tconst text = read(path);\n\tif (!text) {\n\t\treturn null;\n\t}\n\treturn JSON.parse(text);";
        let new = old.replace("return null", "throw new Error(path)");
        assert_eq!(merge(FILE, old, &new).unwrap(), FILE.replacen("return null", "throw new Error(path)", 1));
    }

    #[test]
    fn lines_get_the_indentation_of_the_file() {
        let old = "function load(file) {\n    const text = read(path);\n    if (!text) {";
        let new = "function load(file) {\n    const text = read(path);\n    log(text);\n    if (!text) {";
        assert_eq!(merge(FILE, old, new).unwrap(), FILE.replace("read(path);\n", "read(path);\n\tlog(text);\n"));
    }

    #[test]
    fn what_is_to_change_has_to_be_there() {
        let edit = |old: &str, new: &str| merge(FILE, old, new);
        assert_eq!(edit("function load(path) {\n\tconst text = open(path);", "function load(path) {\n\tconst text = fetch(path);"), None, "another line");
        assert_eq!(
            edit("\tif (!path) {\n\t\treturn null;\n\t}", "\tif (!path) {\n\t\treturn 0;\n\t}").as_deref(),
            Some(&*FILE.replace("path) {\n\t\treturn null", "path) {\n\t\treturn 0"))
        );
        assert_eq!(edit("one\n\t\treturn null;\n\t}", "one\n\t\treturn 0;\n\t}"), None, "in two places");
        // `return null;` of `save` is not the one of `load`, whose lines are gone.
        let file = "function load(path) {\n\treturn parse(path);\n}\n\nfunction save(path) {\n\treturn null;\n}\n";
        assert_eq!(merge(file, "function load(path) {\n\treturn null;\n}", "function load(path) {\n\treturn 0;\n}"), None);
        let file = "def first():\n    return 1\n\ndef second():\n    return None\n";
        assert_eq!(merge(file, "def first():\n    return None", "def first():\n    return 2"), None);
        // A line was added where the new one would go.
        assert_eq!(edit("function load(path) {\n\tconst text = read(path);", "function load(path) {\n\tlog(path);\n\tconst text = read(path);"), None);
    }

    #[test]
    fn blank_lines_do_not_get_in_the_way() {
        let file = "first line\n\n\nsecond line\nthird line\n";
        assert_eq!(merge(file, "first line\nsecond line", "first line\nmore\nsecond line").unwrap(), "first line\nmore\n\n\nsecond line\nthird line\n");
        assert_eq!(merge(file, "first line\nsecond line\nthird line\n", "first line\n").unwrap(), "first line\n\n\n");
        assert_eq!(
            merge(file, "gone\nsecond line\nthird line", "gone\nsecond line\nthird line\nfourth").unwrap(),
            "first line\n\n\nsecond line\nthird line\nfourth\n"
        );
    }
}
