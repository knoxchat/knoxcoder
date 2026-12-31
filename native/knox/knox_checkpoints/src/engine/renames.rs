// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Renamed and copied files (CP-40, `renameDetect.ts`): the same blob, or text of which most lines are the same. Lexical
//! only.

use super::diff::{FileDiff, Status};
use super::{Engine, KnownFiles};
use crate::model::{ChangeType, FileSnapshot};
use crate::parallel;
use crate::store::blobs;
use crate::store::encoding::Encoding;
use knox_util::js;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// Percent of equal lines from which two files are one that moved.
const THRESHOLD: u32 = 60;
/// Larger files match by their blob only.
const SIZE_LIMIT: usize = 256 * 1024;
/// Lines of both files together above which their order does not count.
const LINE_LIMIT: usize = 8000;
/// With more files left in place than this, a changed copy is not searched.
const COPY_SOURCES: usize = 32;

/// A file that may have been renamed or copied.
#[derive(Clone, Debug, Default)]
pub struct Candidate {
    pub path: String,
    pub hash: Option<String>,
    /// Unset when it was not read.
    pub text: Option<String>,
    /// Binary or large: only an equal file matches.
    pub whole: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Rename,
    Copy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub kind: Kind,
    pub from: String,
    pub to: String,
    /// Percent, as git shows it.
    pub score: u32,
}

/// The lines of files as numbers, which compare faster.
#[derive(Default)]
struct Lines<'a> {
    ids: HashMap<&'a str, u32>,
}

impl<'a> Lines<'a> {
    /// `None` when the lines do not count.
    fn read(&mut self, file: &'a Candidate) -> Option<Vec<u32>> {
        let text = file.text.as_deref().filter(|_| !file.whole)?;
        if text.is_empty() {
            return Some(Vec::new());
        }
        let line = |line| {
            let next = self.ids.len() as u32;
            *self.ids.entry(line).or_insert(next)
        };
        Some(text.split('\n').map(line).collect())
    }
}

/// The lines that both have, whatever their order.
fn common(a: &[u32], b: &[u32]) -> usize {
    let mut left: HashMap<u32, usize> = HashMap::new();
    for line in a {
        *left.entry(*line).or_default() += 1;
    }
    let mut take = |line: &&u32| left.get_mut(line).filter(|count| **count > 0).map(|count| *count -= 1).is_some();
    b.iter().filter(|line| take(line)).count()
}

/// The length of the longest common subsequence.
fn in_order(a: &[u32], b: &[u32]) -> usize {
    let start = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let (a, b) = (&a[start..], &b[start..]);
    let end = a.iter().rev().zip(b.iter().rev()).take_while(|(a, b)| a == b).count();
    let (a, b) = (&a[..a.len() - end], &b[..b.len() - end]);
    let mut row = vec![0; b.len() + 1];
    for line in a {
        let mut diagonal = 0;
        for (at, other) in b.iter().enumerate() {
            let above = row[at + 1];
            row[at + 1] = if line == other { diagonal + 1 } else { above.max(row[at]) };
            diagonal = above;
        }
    }
    start + end + row[b.len()]
}

fn percent(common: usize, lines: usize) -> u32 {
    js::round(2.0 * common as f64 / lines as f64 * 100.0) as u32
}

/// The similarity of two texts when it reaches [`THRESHOLD`].
fn similar(a: &[u32], b: &[u32]) -> Option<u32> {
    let lines = a.len() + b.len();
    if a.is_empty() || b.is_empty() {
        return (lines == 0).then_some(100);
    }
    // Both are upper limits, and much cheaper than the lines in order.
    if percent(a.len().min(b.len()), lines) < THRESHOLD {
        return None;
    }
    let unordered = percent(common(a, b), lines);
    let score = if unordered < THRESHOLD || lines > LINE_LIMIT { unordered } else { percent(in_order(a, b), lines) };
    (score >= THRESHOLD).then_some(score)
}

#[derive(Default)]
struct Matches {
    found: Vec<Match>,
    added: HashSet<String>,
    removed: HashSet<String>,
}

impl Matches {
    /// A new file has one origin, and a removed file moved only once.
    fn take(&mut self, kind: Kind, from: &str, to: &str, score: u32) {
        if from.is_empty() || to.is_empty() || from == to || self.added.contains(to) || kind == Kind::Rename && self.removed.contains(from) {
            return;
        }
        self.added.insert(to.into());
        if kind == Kind::Rename {
            self.removed.insert(from.into());
        }
        self.found.push(Match { kind, from: from.into(), to: to.into(), score });
    }
}

fn by_hash(files: &[Candidate]) -> HashMap<&str, Vec<&Candidate>> {
    let mut map: HashMap<&str, Vec<&Candidate>> = HashMap::new();
    for file in files {
        if let Some(hash) = &file.hash {
            map.entry(hash).or_default().push(file);
        }
    }
    map
}

fn same_blob<'a, 'b>(files: &'a HashMap<&str, Vec<&'b Candidate>>, file: &Candidate) -> &'a [&'b Candidate] {
    file.hash.as_deref().and_then(|hash| files.get(hash)).map_or(&[], Vec::as_slice)
}

/// Where the added files come from (`detectRenamesAndCopies`). `surviving` are the files that stayed.
pub fn detect(added: &[Candidate], removed: &[Candidate], surviving: &[Candidate]) -> Vec<Match> {
    let mut matches = Matches::default();
    let (removed_by_hash, surviving_by_hash) = (by_hash(removed), by_hash(surviving));
    for file in added {
        if let Some(source) = same_blob(&removed_by_hash, file).iter().find(|source| !matches.removed.contains(&source.path)) {
            matches.take(Kind::Rename, &source.path, &file.path, 100);
        }
    }
    for file in added {
        if let Some(source) = same_blob(&surviving_by_hash, file).first().or_else(|| same_blob(&removed_by_hash, file).first()) {
            matches.take(Kind::Copy, &source.path, &file.path, 100);
        }
    }

    let mut lines = Lines::default();
    let [added_lines, removed_lines, surviving_lines] = [added, removed, surviving].map(|files| files.iter().map(|file| lines.read(file)).collect::<Vec<_>>());
    let mut candidates = Vec::new();
    for (file, file_lines) in added.iter().zip(&added_lines).filter(|(file, _)| !matches.added.contains(&file.path)) {
        let moved = |source: &Candidate| if matches.removed.contains(&source.path) { Kind::Copy } else { Kind::Rename };
        let gone = removed.iter().zip(&removed_lines).map(|(source, lines)| (moved(source), source, lines));
        let live = surviving.iter().zip(&surviving_lines).map(|(source, lines)| (Kind::Copy, source, lines));
        for (kind, source, source_lines) in gone.chain(live) {
            let score = match (source_lines, file_lines) {
                _ if file.text.is_some() && source.text == file.text => Some(100),
                (Some(a), Some(b)) => similar(a, b),
                _ => None,
            };
            candidates.extend(score.map(|score| Match { kind, from: source.path.clone(), to: file.path.clone(), score }));
        }
    }
    let order = |a: &Match, b: &Match| -> Ordering {
        let paths = || js::locale_compare(&a.to, &b.to).then_with(|| js::locale_compare(&a.from, &b.from));
        b.score.cmp(&a.score).then(a.kind.cmp(&b.kind)).then_with(paths)
    };
    candidates.sort_by(order);
    for Match { kind, from, to, score } in candidates {
        matches.take(kind, &from, &to, score);
    }
    matches.found
}

fn apply(snapshots: &mut [FileSnapshot], matches: &[Match]) {
    let to: HashMap<&str, &Match> = matches.iter().rev().map(|found| (found.to.as_str(), found)).collect();
    for snapshot in snapshots.iter_mut().filter(|snapshot| !snapshot.is_deleted()) {
        let Some(found) = to.get(snapshot.posix_path().as_str()).copied() else { continue };
        match found.kind {
            Kind::Rename => snapshot.renamed_from.get_or_insert_with(|| found.from.clone()),
            Kind::Copy if snapshot.renamed_from.is_none() => snapshot.copied_from.get_or_insert_with(|| found.from.clone()),
            Kind::Copy => continue,
        };
    }
}

/// Marks what was renamed or copied since the state `before` (`annotateSnapshotsFromParentIndex`). `load` reads the text
/// of a blob.
pub fn annotate(snapshots: &mut [FileSnapshot], before: &KnownFiles, load: impl Fn(&str, &str) -> Option<String> + Sync) {
    if before.is_empty() {
        return;
    }
    let (mut added, mut removed, mut encodings) = (Vec::new(), Vec::new(), HashMap::new());
    for snapshot in &*snapshots {
        let path = snapshot.posix_path();
        let candidate = |hash: Option<&String>| Candidate { path: path.clone(), hash: hash.cloned(), ..Candidate::default() };
        if snapshot.is_deleted() {
            removed.push(candidate(snapshot.hash.as_ref().or_else(|| before.get(&path).map(|known| &known.hash))));
        } else if snapshot.change_type == Some(ChangeType::Created) || !before.contains_key(&path) {
            added.push(candidate(snapshot.hash.as_ref()));
            encodings.insert(path, snapshot.encoding.clone());
        }
    }
    if added.is_empty() {
        return;
    }
    let gone: HashSet<&str> = removed.iter().map(|file| file.path.as_str()).collect();
    let surviving = before.iter().filter(|(path, _)| !gone.contains(path.as_str()));
    let mut surviving: Vec<Candidate> =
        surviving.map(|(path, known)| Candidate { path: path.clone(), hash: Some(known.hash.clone()), ..Candidate::default() }).collect();

    let same = detect(&added, &removed, &surviving);
    apply(snapshots, &same);
    added.retain(|file| !same.iter().any(|found| found.to == file.path));
    removed.retain(|file| !same.iter().any(|found| found.kind == Kind::Rename && found.from == file.path));
    if added.is_empty() {
        return;
    }
    let read = |files: &mut Vec<Candidate>| {
        let encoding = |file: &Candidate| encodings.get(&file.path).map_or("utf8", String::as_str);
        let texts = parallel::map(files, |file| file.hash.as_ref().and_then(|hash| load(hash, encoding(file))));
        for (file, text) in files.iter_mut().zip(texts) {
            file.text = text;
        }
    };
    read(&mut added);
    if added.iter().all(|file| file.text.is_none()) {
        return;
    }
    read(&mut removed);
    if removed.iter().all(|file| file.text.is_none()) && surviving.len() <= COPY_SOURCES {
        read(&mut surviving);
    }
    apply(snapshots, &detect(&added, &removed, &surviving));
}

impl Engine {
    /// [`annotate`] for a new checkpoint. Its blobs are saved already.
    pub(super) fn annotate_renames(&self, snapshots: &mut [FileSnapshot], before: &KnownFiles) -> anyhow::Result<()> {
        if snapshots.is_empty() || before.is_empty() {
            return Ok(());
        }
        let key = self.read_key()?;
        let load = |hash: &str, encoding: &str| {
            let encoding = Encoding::parse(encoding);
            // Without the text there is no rename, only a new file and a deleted one.
            let bytes = blobs::get(&self.store, hash, key.as_ref()).ok().filter(|bytes| bytes.len() <= SIZE_LIMIT && !encoding.is_binary())?;
            (encoding != Encoding::Utf8 || !bytes.contains(&0)).then(|| encoding.decode(&bytes))
        };
        annotate(snapshots, before, load);
        Ok(())
    }
}

/// The entries of a diff that have an origin, and those that are one.
#[derive(Default)]
struct Origins {
    targets: HashSet<usize>,
    used: HashSet<usize>,
}

impl Origins {
    fn adopt(&mut self, files: &mut [FileDiff], to: usize, status: Status, from: String, source: Option<usize>) {
        if !self.used.insert(to) {
            return;
        }
        self.targets.insert(to);
        if status == Status::Renamed {
            self.used.extend(source);
        }
        let source = source.map(|at| files[at].clone());
        let file = &mut files[to];
        match source {
            Some(source) if source.old_content.is_some() => (file.old_content, file.old_encoding) = (source.old_content, source.old_encoding),
            Some(source) if status == Status::Copied && file.old_content.is_none() => {
                (file.old_content, file.old_encoding) = (source.new_content, source.new_encoding);
            }
            _ => {}
        }
        (file.status, file.old_path) = (status, Some(from));
    }
}

/// Shows a deleted and an added file as one that was renamed (`collapseDiffByLineage`), in the order of their paths.
/// `snapshots` may name the origin.
pub fn collapse(mut files: Vec<FileDiff>, snapshots: &[&FileSnapshot]) -> Vec<FileDiff> {
    let at: HashMap<String, usize> = files.iter().enumerate().map(|(at, file)| (file.path.replace('\\', "/"), at)).collect();
    let mut origins = Origins::default();
    for snapshot in snapshots.iter().filter(|snapshot| !snapshot.is_deleted()) {
        let named = |path: &Option<String>| path.as_ref().filter(|path| !path.is_empty()).map(|path| path.replace('\\', "/"));
        let Some(to) = at.get(&snapshot.posix_path()).copied() else { continue };
        let renamed = named(&snapshot.renamed_from).map(|from| (Status::Renamed, from));
        if let Some((status, from)) = renamed.or_else(|| Some((Status::Copied, named(&snapshot.copied_from)?))) {
            let source = at.get(&from).copied();
            origins.adopt(&mut files, to, status, from, source);
        }
    }
    let candidates = |status: Status| -> Vec<Candidate> {
        let left = files.iter().enumerate().filter(|(at, file)| file.status == status && !origins.used.contains(at));
        let candidate = |(_, file): (usize, &FileDiff)| {
            let (text, encoding) = if status == Status::Added { (&file.new_content, &file.new_encoding) } else { (&file.old_content, &file.old_encoding) };
            let whole = encoding.as_deref() == Some("base64") || text.as_ref().is_some_and(|text| text.contains('\0') || js::len(text) > SIZE_LIMIT);
            Candidate { path: file.path.replace('\\', "/"), hash: None, text: text.clone(), whole }
        };
        left.map(candidate).collect()
    };
    for found in detect(&candidates(Status::Added), &candidates(Status::Deleted), &[]) {
        let status = if found.kind == Kind::Rename { Status::Renamed } else { Status::Copied };
        let source = at.get(&found.from).copied();
        origins.adopt(&mut files, at[&found.to], status, found.from, source);
    }
    let kept = files.into_iter().enumerate().filter(|(at, _)| origins.targets.contains(at) || !origins.used.contains(at));
    let mut collapsed: Vec<FileDiff> = kept.map(|(_, file)| file).collect();
    collapsed.sort_by(|a, b| js::locale_compare(&a.path, &b.path));
    collapsed
}

#[cfg(test)]
mod tests {
    use super::super::Known;
    use super::*;
    use crate::time::Time;

    fn candidate(path: &str, hash: Option<&str>, text: Option<&str>) -> Candidate {
        Candidate { path: path.into(), hash: hash.map(String::from), text: text.map(String::from), whole: false }
    }

    fn found(matches: Vec<Match>) -> Vec<(Kind, String, String, u32)> {
        matches.into_iter().map(|found| (found.kind, found.from, found.to, found.score)).collect()
    }

    fn score(a: &str, b: &str) -> u32 {
        let (mut lines, files) = (Lines::default(), [candidate("a", None, Some(a)), candidate("b", None, Some(b))]);
        let [a, b] = files.each_ref().map(|file| lines.read(file).unwrap());
        percent(in_order(&a, &b), a.len() + b.len())
    }

    fn snapshot(path: &str, change: ChangeType, hash: &str) -> FileSnapshot {
        serde_json::from_value(serde_json::json!({"relativePath": path, "changeType": change, "hash": hash})).unwrap()
    }

    fn diff(path: &str, status: Status, old: Option<&str>, new: Option<&str>) -> FileDiff {
        let utf8 = |text: Option<&str>| text.map(|_| "utf8".to_owned());
        FileDiff {
            path: path.into(),
            status,
            old_path: None,
            old_content: old.map(String::from),
            new_content: new.map(String::from),
            old_encoding: utf8(old),
            new_encoding: utf8(new),
        }
    }

    #[test]
    fn similarity_is_the_share_of_equal_lines() {
        assert_eq!(score("alpha\nbeta\n", "alpha\nbeta\n"), 100);
        assert_eq!(score("alpha\nbeta\n", "alpha\ngamma\n"), 67);
        assert_eq!(score("alpha\nbeta\n", "zzzz\nyyyy\n"), 33);
        assert_eq!(score("a\nb\nc\nd", "b\nx\nd\na"), 50);
        assert_eq!(similar(&[], &[]), Some(100));
        assert_eq!(similar(&[], &[1]), None);
        assert_eq!(similar(&[1, 2, 3], &[3, 2, 1]), None);
    }

    #[test]
    fn the_same_blob_is_a_rename_or_a_copy() {
        let (a, b, c) = (candidate("a.ts", Some("abc"), None), candidate("b.ts", Some("abc"), None), candidate("c.ts", Some("abc"), None));
        let rename = (Kind::Rename, "a.ts".to_owned(), "b.ts".to_owned(), 100);
        assert_eq!(found(detect(&[b.clone()], &[a.clone()], &[])), [rename.clone()]);
        assert_eq!(found(detect(&[b.clone()], &[], &[a.clone()])), [(Kind::Copy, "a.ts".into(), "b.ts".into(), 100)]);
        assert_eq!(found(detect(&[b, c], &[a], &[])), [rename, (Kind::Copy, "a.ts".into(), "c.ts".into(), 100)]);
    }

    #[test]
    fn similar_text_is_a_rename_and_other_text_is_not() {
        let before = candidate("a.ts", None, Some("one\ntwo\nthree\nfour\nfive\nsix\n"));
        let after = candidate("b.ts", None, Some("one\ntwo\nTHREE\nfour\nfive\nsix\n"));
        assert_eq!(found(detect(&[after.clone()], &[before.clone()], &[])), [(Kind::Rename, "a.ts".into(), "b.ts".into(), 86)]);
        let whole = |file: &Candidate| Candidate { whole: true, ..file.clone() };
        assert_eq!(detect(&[whole(&after)], &[whole(&before)], &[]), []);
        assert_eq!(detect(&[whole(&after)], &[Candidate { path: "a.ts".into(), ..whole(&after) }], &[])[0].score, 100);
        let (b, a) = (candidate("b.ts", None, Some("export const b = 1;\n")), candidate("a.ts", None, Some("fn totally_different() {}\n")));
        assert_eq!(detect(&[b], &[a], &[]), []);
    }

    #[test]
    fn snapshots_name_their_origin() {
        let known = |hash: &str| Known { hash: hash.into(), modified: Time(0), size: 0 };
        let before = KnownFiles::from([("a.ts".into(), known("hash-a")), ("keep.ts".into(), known("hash-k"))]);
        let mut snapshots = [
            snapshot("a.ts", ChangeType::Deleted, "hash-a"),
            snapshot("b.ts", ChangeType::Created, "hash-a"),
            snapshot("copy.ts", ChangeType::Created, "hash-k"),
            snapshot("changed.ts", ChangeType::Created, "hash-c"),
        ];
        annotate(&mut snapshots, &before, |hash, _| ["hash-k", "hash-c"].contains(&hash).then(|| format!("1\n2\n3\n4\n5\n{hash}")));
        let origins: Vec<_> = snapshots.iter().map(|snapshot| (snapshot.renamed_from.as_deref(), snapshot.copied_from.as_deref())).collect();
        assert_eq!(origins, [(None, None), (Some("a.ts"), None), (None, Some("keep.ts")), (None, Some("keep.ts"))]);
    }

    #[test]
    fn a_renamed_file_is_one_entry_of_a_diff() {
        let files = vec![
            diff("a.ts", Status::Deleted, Some("hello"), None),
            diff("b.ts", Status::Added, None, Some("hello")),
            diff("c.ts", Status::Modified, Some("x"), Some("y")),
        ];
        let named = FileSnapshot { renamed_from: Some("a.ts".into()), ..snapshot("b.ts", ChangeType::Created, "h") };
        for snapshots in [&[&named][..], &[]] {
            let shown = collapse(files.clone(), snapshots);
            let paths: Vec<_> = shown.iter().map(|file| (file.path.as_str(), file.status, file.old_path.as_deref())).collect();
            assert_eq!(paths, [("b.ts", Status::Renamed, Some("a.ts")), ("c.ts", Status::Modified, None)]);
            assert_eq!((shown[0].old_content.as_deref(), shown[0].new_content.as_deref()), (Some("hello"), Some("hello")));
        }
    }
}
