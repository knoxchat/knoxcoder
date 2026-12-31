// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What differs between two checkpoints (`diff.ts`): the files with their counts, and the lines of one file with the words
//! that changed. Both are computed once, when the answer or the file is new.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use knox_types::checkpoint::CheckpointRef;
use knox_types::protocol::host::{ContentDiff, ContentDiffFile};
use knox_util::js;

use super::details::{format_size, image_mime};
use super::tree::Tree;
use crate::text::Text;

/// Changed lines after which a file counts as rewritten: the search for a smaller diff takes their square.
const MOST_EDITS: usize = 4000;
/// Pairs of words after which a line is not searched for the words that stayed (a minified file).
const MOST_WORD_PAIRS: usize = 1_000_000;
/// Lines that show around a change.
const CONTEXT: usize = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileStatus {
    Added,
    Deleted,
    #[default]
    Modified,
    Unchanged,
    Renamed,
    Copied,
}

/// A file on one side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Content {
    pub text: Arc<str>,
    pub encoding: Option<String>,
}

impl Content {
    pub(crate) fn new(text: String, encoding: Option<String>) -> Self {
        Self { text: text.into(), encoding: encoding.filter(|encoding| !encoding.is_empty()) }
    }

    fn is_binary(&self) -> bool {
        self.encoding.as_deref() == Some("base64")
    }

    fn bytes(&self) -> u64 {
        if self.is_binary() { self.text.trim_end_matches('=').len() as u64 * 3 / 4 } else { js::len(&self.text) as u64 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    pub status: FileStatus,
    /// Where a renamed or copied file comes from (CP-40).
    pub old_path: Option<String>,
    pub old: Option<Content>,
    pub new: Option<Content>,
    pub is_binary: bool,
    pub additions: usize,
    pub deletions: usize,
}

/// One side of a binary file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BinarySide {
    pub title_key: &'static str,
    /// The MIME type and the bytes in base64, when it is an image. Otherwise the text `binaryFileNotice` shows.
    pub image: Option<(&'static str, Arc<str>)>,
    pub size: Option<String>,
}

/// The lines that were added and removed, by how often each one occurs.
fn count_delta(old: &str, new: &str) -> (usize, usize) {
    if old == new {
        return (0, 0);
    }
    let (old, new) = (split(old), split(new));
    let mut left: HashMap<&str, usize> = HashMap::new();
    old.iter().for_each(|line| *left.entry(line).or_default() += 1);
    let stayed = |line: &&&str| left.get_mut(**line).is_some_and(|count| std::mem::replace(count, count.saturating_sub(1)) > 0);
    let common = new.iter().filter(stayed).count();
    (new.len() - common, old.len() - common)
}

fn split(text: &str) -> Vec<&str> {
    if text.is_empty() { Vec::new() } else { text.split('\n').collect() }
}

impl DiffFile {
    /// `status` is what the host found. The contents decide when it does not say.
    pub(crate) fn new(path: String, status: &str, old_path: Option<String>, old: Option<Content>, new: Option<Content>) -> Self {
        let text = |side: &Option<Content>| side.as_ref().map_or_else(|| Arc::from(""), |side| side.text.clone());
        let (old_text, new_text) = (text(&old), text(&new));
        let status = match status {
            "renamed" => FileStatus::Renamed,
            "copied" => FileStatus::Copied,
            "added" => FileStatus::Added,
            _ if old_text.is_empty() && new.is_some() => FileStatus::Added,
            "deleted" => FileStatus::Deleted,
            _ if old.is_some() && new.is_none() => FileStatus::Deleted,
            _ if old_text == new_text => FileStatus::Unchanged,
            _ => FileStatus::Modified,
        };
        let is_binary = [&old, &new].into_iter().flatten().any(Content::is_binary);
        let (additions, deletions) = if is_binary { (0, 0) } else { count_delta(&old_text, &new_text) };
        Self { path, status, old_path: old_path.filter(|path| !path.is_empty()), old, new, is_binary, additions, deletions }
    }

    pub fn title(&self) -> Text {
        match &self.old_path {
            Some(from) if self.status == FileStatus::Copied => Text::with("copiedFrom", &[("path", &self.path), ("from", from)]),
            Some(from) => Text::with("renamedFrom", &[("path", &self.path), ("from", from)]),
            None => Text::Plain(self.path.clone()),
        }
    }

    /// The letter in the file tree. Without one, and unless it is binary, the counts show.
    pub fn letter(&self) -> Option<char> {
        match self.status {
            FileStatus::Added => Some('A'),
            FileStatus::Deleted => Some('D'),
            FileStatus::Renamed => Some('R'),
            FileStatus::Copied => Some('C'),
            FileStatus::Modified | FileStatus::Unchanged => None,
        }
    }

    /// What shows for a binary file: the old and the new one, unless it was added or deleted.
    pub fn binary_sides(&self) -> Vec<BinarySide> {
        let side = |title_key, content: &Option<Content>| {
            let mime = content.as_ref().and_then(|content| image_mime(&self.path, content.encoding.as_deref()));
            let image = mime.zip(content.as_ref().map(|content| content.text.clone()).filter(|text| !text.is_empty()));
            let size = content.as_ref().filter(|_| image.is_none()).map(|content| format_size(content.bytes()));
            BinarySide { title_key, image, size }
        };
        let old = (self.status != FileStatus::Added).then(|| side("previousVersion", &self.old));
        let new = (self.status != FileStatus::Deleted).then(|| side("currentVersion", &self.new));
        old.into_iter().chain(new).collect()
    }
}

impl From<ContentDiffFile> for DiffFile {
    fn from(file: ContentDiffFile) -> Self {
        let old = file.old_content.map(|text| Content::new(text, file.old_encoding));
        let new = file.new_content.map(|text| Content::new(text, file.new_encoding));
        Self::new(file.relative_path, &file.status, file.old_path, old, new)
    }
}

/// The files that changed between two checkpoints.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CheckpointDiff {
    pub old: CheckpointRef,
    pub new: CheckpointRef,
    pub files: Vec<DiffFile>,
    pub tree: Tree,
    pub additions: usize,
    pub deletions: usize,
}

impl CheckpointDiff {
    pub(crate) fn new(old: CheckpointRef, new: CheckpointRef, files: impl Iterator<Item = DiffFile>) -> Self {
        let files: Vec<DiffFile> = files.filter(|file| !file.path.is_empty() && file.status != FileStatus::Unchanged).collect();
        let tree = Tree::new(&files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>());
        let (additions, deletions) = files.iter().fold((0, 0), |sum, file| (sum.0 + file.additions, sum.1 + file.deletions));
        Self { old, new, files, tree, additions, deletions }
    }
}

impl From<ContentDiff> for CheckpointDiff {
    fn from(diff: ContentDiff) -> Self {
        Self::new(diff.old_checkpoint.unwrap_or_default(), diff.new_checkpoint, diff.files.into_iter().map(DiffFile::from))
    }
}

/// A line, by its place in the old and the new text. It is removed when only the old one has it, and added when only the
/// new one does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffLine {
    old: Option<usize>,
    new: Option<usize>,
    /// The words that changed, in bytes of the text.
    pub words: Vec<Range<usize>>,
}

impl DiffLine {
    /// 1-based.
    pub fn old_number(&self) -> Option<usize> {
        self.old.map(|line| line + 1)
    }

    pub fn new_number(&self) -> Option<usize> {
        self.new.map(|line| line + 1)
    }

    pub fn is_added(&self) -> bool {
        self.old.is_none()
    }

    pub fn is_removed(&self) -> bool {
        self.new.is_none()
    }

    fn is_context(&self) -> bool {
        self.old.is_some() && self.new.is_some()
    }
}

/// Where the lines of a text are.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Lines {
    text: Arc<str>,
    starts: Vec<usize>,
}

impl Lines {
    fn new(text: Arc<str>) -> Self {
        let starts = split(&text).iter().scan(0, |at, line| Some(std::mem::replace(at, *at + line.len() + 1))).collect();
        Self { text, starts }
    }

    fn get(&self, line: usize) -> &str {
        let end = self.starts.get(line + 1).map_or(self.text.len(), |next| next - 1);
        self.starts.get(line).map_or("", |start| &self.text[*start..end])
    }
}

/// A run of lines that shows, or one that is folded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub is_gap: bool,
    pub lines: Range<usize>,
}

/// The lines of one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLines {
    old: Lines,
    new: Lines,
    pub lines: Vec<DiffLine>,
    pub segments: Vec<Segment>,
}

impl FileLines {
    pub(crate) fn new(file: &DiffFile) -> Self {
        let lines = |side: &Option<Content>| Lines::new(side.as_ref().map_or_else(|| Arc::from(""), |side| side.text.clone()));
        let (old, new) = (lines(&file.old), lines(&file.new));
        let mut lines = diff(&split(&old.text), &split(&new.text));
        mark_words(&mut lines, &old, &new);
        let segments = segments(&lines);
        Self { old, new, lines, segments }
    }

    pub fn text(&self, line: usize) -> &str {
        match self.lines.get(line) {
            Some(DiffLine { new: Some(line), .. }) => self.new.get(*line),
            Some(DiffLine { old: Some(line), .. }) => self.old.get(*line),
            _ => "",
        }
    }
}

fn diff(old: &[&str], new: &[&str]) -> Vec<DiffLine> {
    // The common start and end first: a small change in a large file stays cheap.
    let same = |pair: &(&&str, &&str)| pair.0 == pair.1;
    let start = old.iter().zip(new).take_while(same).count();
    let end = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(same).count();
    let line = |old, new| DiffLine { old, new, words: Vec::new() };
    let middle = edits(&old[start..old.len() - end], &new[start..new.len() - end]);
    let moved = |at: Option<usize>| at.map(|at| at + start);
    let head = (0..start).map(|at| line(Some(at), Some(at)));
    let tail = (0..end).map(|at| line(Some(old.len() - end + at), Some(new.len() - end + at)));
    head.chain(middle.into_iter().map(|(old, new)| line(moved(old), moved(new)))).chain(tail).collect()
}

type Edit = (Option<usize>, Option<usize>);

/// Myers' diff. A removed line comes before the added ones when both are as short.
fn edits(old: &[&str], new: &[&str]) -> Vec<Edit> {
    let rewritten = || (0..old.len()).map(|at| (Some(at), None)).chain((0..new.len()).map(|at| (None, Some(at)))).collect();
    if old.is_empty() || new.is_empty() {
        return rewritten();
    }
    let most = (old.len() + new.len()).min(MOST_EDITS);
    // How far each diagonal `k = x - y` got, at `k + offset`; 0 where none was.
    let offset = most as isize + 1;
    let mut reached = vec![0_usize; 2 * most + 3];
    let at = |k: isize| (k + offset) as usize;
    let is_down = |reached: &dyn Fn(isize) -> usize, k: isize, d: isize| k == -d || (k != d && reached(k - 1) < reached(k + 1));
    // `reached` before each step, only its part that the step can read.
    let mut trace: Vec<Vec<u32>> = Vec::new();
    let mut last = None;
    'search: for d in 0..=most as isize {
        trace.push(reached[at(-d - 1)..=at(d + 1)].iter().map(|x| *x as u32).collect());
        for k in (-d..=d).step_by(2) {
            let mut x = if is_down(&|k| reached[at(k)], k, d) { reached[at(k + 1)] } else { reached[at(k - 1)] + 1 };
            let mut y = (x as isize - k) as usize;
            while x < old.len() && y < new.len() && old[x] == new[y] {
                (x, y) = (x + 1, y + 1);
            }
            reached[at(k)] = x;
            if x >= old.len() && y >= new.len() {
                last = Some(d);
                break 'search;
            }
        }
    }
    let Some(last) = last else { return rewritten() };
    let mut found = Vec::new();
    let (mut x, mut y) = (old.len(), new.len());
    for d in (0..=last).rev() {
        let row = &trace[d as usize];
        let before = |k: isize| row[(k + d + 1) as usize] as usize;
        let k = x as isize - y as isize;
        let from = if is_down(&before, k, d) { k + 1 } else { k - 1 };
        let start = if d == 0 { (0, 0) } else { (before(from), (before(from) as isize - from) as usize) };
        while x > start.0 && y > start.1 {
            (x, y) = (x - 1, y - 1);
            found.push((Some(x), Some(y)));
        }
        if d > 0 {
            if x == start.0 {
                y -= 1;
                found.push((None, Some(y)));
            } else {
                x -= 1;
                found.push((Some(x), None));
            }
        }
    }
    found.reverse();
    found
}

/// The runs of removed and added lines, each with the context lines before it left out.
fn changes(lines: &[DiffLine]) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at + lines[at..].iter().position(|line| !line.is_context())?;
        at = lines[start..].iter().position(DiffLine::is_context).map_or(lines.len(), |length| start + length);
        Some(start..at)
    })
}

/// Pairs the removed and added lines of a run, in order.
fn sides(lines: &[DiffLine], run: Range<usize>) -> (Vec<usize>, Vec<usize>) {
    run.partition(|line| lines[*line].is_removed())
}

fn mark_words(lines: &mut [DiffLine], old: &Lines, new: &Lines) {
    for run in changes(lines).collect::<Vec<_>>() {
        let (removed, added) = sides(lines, run);
        for (removed, added) in removed.into_iter().zip(added) {
            let Some((before, after)) = lines[removed].old.zip(lines[added].new) else { continue };
            (lines[removed].words, lines[added].words) = changed_words(old.get(before), new.get(after));
        }
    }
}

struct Word<'a> {
    text: &'a str,
    start: usize,
    is_space: bool,
    stayed: bool,
}

fn words(text: &str) -> Vec<Word<'_>> {
    let word =
        |found: regex::Match<'_>| Word { start: found.start(), is_space: re!(r"^\s").is_match(found.as_str()), stayed: false, text: &text[found.range()] };
    re!(r"\s+|[A-Za-z0-9_]+|[^\sA-Za-z0-9_]").find_iter(text).map(word).collect()
}

/// The words of two versions of a line that are not in the other one.
fn changed_words(before: &str, after: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let (mut a, mut b) = (words(before), words(after));
    if a.len().saturating_mul(b.len()) > MOST_WORD_PAIRS {
        return (Vec::new(), Vec::new());
    }
    // The longest common part of the first `i` and `j` words is at `i * width + j`.
    let width = b.len() + 1;
    let mut common = vec![0_u32; (a.len() + 1) * width];
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let longer = common[(i - 1) * width + j].max(common[i * width + j - 1]);
            common[i * width + j] = if a[i - 1].text == b[j - 1].text { common[(i - 1) * width + j - 1] + 1 } else { longer };
        }
    }
    let (mut i, mut j) = (a.len(), b.len());
    while i > 0 && j > 0 {
        if a[i - 1].text == b[j - 1].text {
            (a[i - 1].stayed, b[j - 1].stayed) = (true, true);
            (i, j) = (i - 1, j - 1);
        } else if common[i * width + j - 1] >= common[(i - 1) * width + j] {
            j -= 1;
        } else {
            i -= 1;
        }
    }
    (changed_ranges(&a), changed_ranges(&b))
}

/// Changed words next to each other are one range, with the spaces between them.
fn changed_ranges(words: &[Word]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut continues = false;
    for word in words {
        let end = word.start + word.text.len();
        match ranges.last_mut() {
            Some(range) if continues && !word.stayed => range.end = end,
            _ if !word.stayed && !word.is_space => ranges.push(word.start..end),
            _ => {}
        }
        continues = if word.stayed { continues && word.is_space } else { continues || !word.is_space };
    }
    ranges
}

fn segments(lines: &[DiffLine]) -> Vec<Segment> {
    let mut segments: Vec<Segment> = Vec::new();
    let mut add = |is_gap, lines: Range<usize>| {
        if !lines.is_empty() {
            segments.push(Segment { is_gap, lines });
        }
    };
    let mut shown: Option<Range<usize>> = None;
    let mut end = 0;
    for run in changes(lines) {
        let (start, stop) = (run.start.saturating_sub(CONTEXT), (run.end + CONTEXT).min(lines.len()));
        match &mut shown {
            Some(shown) if start <= shown.end => shown.end = stop,
            _ => {
                if let Some(shown) = shown.replace(start..stop) {
                    end = shown.end;
                    add(false, shown);
                }
                add(true, end..start);
            }
        }
    }
    if let Some(shown) = shown {
        end = shown.end;
        add(false, shown);
    }
    add(true, end..lines.len());
    segments
}

/// A row of the viewer. The numbers are indexes of [`FileLines::lines`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffRow {
    /// Unchanged lines that a click shows, by the line they start at.
    Gap {
        start: usize,
        hidden: usize,
    },
    /// `@@ -old +new @@`
    Head {
        old: usize,
        new: usize,
    },
    Line(usize),
    /// Side by side.
    Pair {
        old: Option<usize>,
        new: Option<usize>,
    },
}

impl DiffRow {
    /// The text of a gap or a head.
    pub fn label(&self) -> Option<Text> {
        match self {
            Self::Gap { hidden, .. } => Some(Text::with("linesHiddenExpand", &[("hidden", hidden)])),
            Self::Head { old, new } => Some(Text::Plain(format!("@@ -{old} +{new} @@"))),
            Self::Line(_) | Self::Pair { .. } => None,
        }
    }
}

impl FileLines {
    /// The rows of the viewer, with the lines side by side unless `is_unified`. `opened` are the starts of gaps.
    pub(crate) fn rows(&self, is_unified: bool, opened: &HashSet<usize>) -> Vec<DiffRow> {
        let mut rows = Vec::new();
        for segment in &self.segments {
            let run = segment.lines.clone();
            if segment.is_gap && !opened.contains(&run.start) {
                rows.push(DiffRow::Gap { start: run.start, hidden: run.len() });
                continue;
            }
            let lines = &self.lines[run.clone()];
            if !segment.is_gap {
                let first = |number: fn(&DiffLine) -> Option<usize>| lines.iter().find_map(number).unwrap_or(0);
                rows.push(DiffRow::Head { old: first(DiffLine::old_number), new: first(DiffLine::new_number) });
            }
            if is_unified {
                rows.extend(run.map(DiffRow::Line));
                continue;
            }
            let mut context = run.start;
            for change in changes(lines) {
                let change = change.start + run.start..change.end + run.start;
                rows.extend((context..change.start).map(|line| DiffRow::Pair { old: Some(line), new: Some(line) }));
                context = change.end;
                let (removed, added) = sides(&self.lines, change);
                let pair = |at: usize| DiffRow::Pair { old: removed.get(at).copied(), new: added.get(at).copied() };
                rows.extend((0..removed.len().max(added.len())).map(pair));
            }
            rows.extend((context..run.end).map(|line| DiffRow::Pair { old: Some(line), new: Some(line) }));
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::text::assert_translated;

    fn text(text: &str) -> Option<Content> {
        Some(Content::new(text.into(), None))
    }

    fn file(old: Option<Content>, new: Option<Content>) -> DiffFile {
        DiffFile::new("a.ts".into(), "", None, old, new)
    }

    /// `computeLineDiff`, `countLineDelta`, `alignSplitDiffRows` and `buildDiffSegments` of 2.x.
    #[test]
    fn lines_are_compared_like_in_2_x() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../../fixtures/checkpoint_diffs.json")).unwrap();
        for case in &cases {
            let file = file(text(case["old"].as_str().unwrap()), text(case["new"].as_str().unwrap()));
            assert_eq!(json!([file.additions, file.deletions]), case["stats"], "{case}");
            let lines = FileLines::new(&file);
            let sign = |line: &DiffLine| {
                if line.is_added() {
                    "+"
                } else if line.is_removed() {
                    "-"
                } else {
                    " "
                }
            };
            let shown: Vec<_> = lines.lines.iter().map(|line| json!([sign(line), line.old_number(), line.new_number()])).collect();
            assert_eq!(json!(shown), case["lines"], "{case}");
            let segments: Vec<_> = lines.segments.iter().map(|it| json!([if it.is_gap { "gap" } else { "lines" }, it.lines.start, it.lines.end])).collect();
            assert_eq!(json!(segments), case["segments"], "{case}");
            let all_gaps = lines.segments.iter().map(|segment| segment.lines.start).collect();
            let pairs =
                lines.rows(false, &all_gaps).into_iter().filter_map(|row| if let DiffRow::Pair { old, new } = row { Some(json!([old, new])) } else { None });
            assert_eq!(json!(pairs.collect::<Vec<_>>()), case["rows"], "{case}");
        }
        assert!(cases.len() > 30);
    }

    /// `wordAltRanges` of 2.x, whose ranges count UTF-16 units.
    #[test]
    fn words_are_compared_like_in_2_x() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../../fixtures/checkpoint_words.json")).unwrap();
        for case in &cases {
            let [old, new] = ["old", "new"].map(|side| case[side].as_str().unwrap());
            let (before, after) = changed_words(old, new);
            let units = |text: &str, ranges: Vec<Range<usize>>| {
                ranges.iter().map(|range| [js::len(&text[..range.start]), js::len(&text[..range.end])]).collect::<Vec<_>>()
            };
            assert_eq!((json!(units(old, before)), json!(units(new, after))), (case["before"].clone(), case["after"].clone()), "{case}");
        }
        let long = "a ".repeat(2000);
        assert_eq!(changed_words(&long, &format!("{long}b")), (vec![], vec![]), "a minified file has no marks");
    }

    #[test]
    fn a_rewritten_file_is_not_searched_for_long() {
        let lines = |prefix: &str| (0..5000).map(|line| format!("{prefix}{line}")).collect::<Vec<_>>().join("\n");
        let lines = FileLines::new(&file(text(&lines("a")), text(&lines("b"))));
        assert_eq!((lines.lines.len(), lines.segments.len()), (10_000, 1));
        assert!(lines.lines[4999].is_removed() && lines.lines[5000].is_added());
        assert_eq!((lines.text(4999), lines.text(5000)), ("a4999", "b0"));
    }

    #[test]
    fn rows_of_the_viewer() {
        let numbered = |changed: &str| (0..12).map(|line| if line == 0 { changed.into() } else { format!("l{line}") }).collect::<Vec<_>>().join("\n");
        let lines = FileLines::new(&file(text(&numbered("l0")), text(&numbered("changed"))));
        let folded = lines.rows(true, &HashSet::new());
        assert_eq!(folded.first(), Some(&DiffRow::Head { old: 1, new: 1 }));
        assert_eq!(
            folded[1..],
            [DiffRow::Line(0), DiffRow::Line(1), DiffRow::Line(2), DiffRow::Line(3), DiffRow::Line(4), DiffRow::Gap { start: 5, hidden: 8 }]
        );
        assert_eq!(lines.rows(true, &HashSet::from([5])).len(), 1 + 13);
        assert_eq!(lines.rows(false, &HashSet::new())[1], DiffRow::Pair { old: Some(0), new: Some(1) });
        assert_eq!(
            FileLines::new(&file(None, text("x"))).rows(false, &HashSet::new()),
            [DiffRow::Head { old: 0, new: 1 }, DiffRow::Pair { old: None, new: Some(0) }]
        );
        assert_eq!(folded[0].label(), Some(Text::Plain("@@ -1 +1 @@".into())));
        assert_translated(["linesHiddenExpand", "copiedFrom", "renamedFrom", "previousVersion", "currentVersion", "binaryFileNotice"]);
    }

    #[test]
    fn what_happened_to_a_file() {
        let new = |status: &str, old: Option<Content>, new: Option<Content>| DiffFile::new("x".into(), status, Some("w".into()), old, new).status;
        for (status, old, after, expected) in [
            ("modified", text("a"), text("b"), FileStatus::Modified),
            ("modified", text("a"), text("a"), FileStatus::Unchanged),
            ("renamed", text("a"), text("a"), FileStatus::Renamed),
            ("copied", None, text("a"), FileStatus::Copied),
            ("", None, text(""), FileStatus::Added),
            ("modified", text(""), text("a"), FileStatus::Added),
            ("deleted", text("a"), None, FileStatus::Deleted),
            ("", text("a"), None, FileStatus::Deleted),
            ("", None, None, FileStatus::Unchanged),
        ] {
            assert_eq!(new(status, old, after), expected, "{status}");
        }
        let renamed = DiffFile::new("x".into(), "renamed", Some("w".into()), text("a"), text("a"));
        assert_eq!((renamed.title(), renamed.letter()), (Text::with("renamedFrom", &[("path", &"x"), ("from", &"w")]), Some('R')));
        assert_eq!((file(text("a"), text("b")).title(), file(text("a"), text("b")).letter()), (Text::Plain("a.ts".into()), None));
    }

    #[test]
    fn binary_files() {
        let bytes = |content: &str| Some(Content::new(content.into(), Some("base64".into())));
        let named = |path: &str, old, new| DiffFile::new(path.into(), "", None, old, new);
        let image = named("a.PNG", bytes("AAAA"), bytes("BBBB"));
        assert!(image.is_binary && (image.additions, image.deletions) == (0, 0));
        let sides = image.binary_sides();
        assert_eq!(
            sides.iter().map(|side| (side.title_key, side.image.clone())).collect::<Vec<_>>(),
            [("previousVersion", Some(("image/png", "AAAA".into()))), ("currentVersion", Some(("image/png", "BBBB".into())))]
        );
        let archive = named("a.zip", None, bytes("AAAAAA=="));
        assert_eq!(archive.binary_sides(), [BinarySide { title_key: "currentVersion", image: None, size: Some("4 B".into()) }]);
        assert_eq!(named("a.zip", bytes("AAAA"), None).binary_sides().len(), 1);
    }

    #[test]
    fn unchanged_files_are_left_out() {
        let files = [file(text("a"), text("a")), DiffFile { path: "b/c.ts".into(), ..file(text("a\nb"), text("a\nc\nd")) }, DiffFile::default()];
        let diff = CheckpointDiff::new(CheckpointRef::default(), CheckpointRef::default(), files.into_iter());
        assert_eq!((diff.files.len(), diff.additions, diff.deletions, diff.tree.entries().len()), (1, 2, 1, 2));
    }
}
