// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Three-way merges of trees and of texts (CP-24, CP-43, `branchLogic.ts`). By lines and hashes only: no model decides
//! what stays of a file.

use super::branch::{ancestors, by_creation};
use super::lcs;
use super::replay::{FileState, Tree};
use super::{Engine, LOG};
use crate::model::Checkpoint;
use crate::store::blobs;
use anyhow::Context;
use knox_util::js;
use std::collections::HashSet;

const OURS: &str = "<<<<<<<";
const MIDDLE: &str = "=======";
const THEIRS: &str = ">>>>>>>";

/// A file that both sides changed, with its blobs; a side without one deleted it (`BranchMergeConflict`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conflict {
    pub path: String,
    pub base: Option<String>,
    pub source: Option<String>,
    pub target: Option<String>,
}

fn blob(tree: &Tree, path: &str) -> Option<String> {
    tree.get(path)?.hash.clone()
}

/// The paths of several trees, sorted as JavaScript sorts them.
pub fn all_paths<'a>(trees: &[&'a Tree]) -> Vec<&'a str> {
    let paths: HashSet<&str> = trees.iter().flat_map(|tree| tree.keys()).map(String::as_str).collect();
    let mut paths: Vec<&str> = paths.into_iter().collect();
    paths.sort_by(|a, b| js::compare(a, b));
    paths
}

/// Takes for each file the side that changed it. What both changed is a conflict, and never overwritten
/// (`threeWayMergeHashes`). Every file needs its blob, see [`Engine::tree`].
pub fn merge_trees(base: &Tree, source: &Tree, target: &Tree) -> (Tree, Vec<Conflict>) {
    let (mut merged, mut conflicts) = (Tree::new(), Vec::new());
    for path in all_paths(&[base, source, target]) {
        let conflict = Conflict { path: path.into(), base: blob(base, path), source: blob(source, path), target: blob(target, path) };
        let side = if conflict.source == conflict.target || conflict.source == conflict.base {
            target
        } else if conflict.target == conflict.base {
            source
        } else {
            conflicts.push(conflict);
            continue;
        };
        if let Some(file) = side.get(path) {
            merged.insert(path.into(), file.clone());
        }
    }
    (merged, conflicts)
}

/// Old lines that new ones replace.
struct Hunk<'a> {
    start: usize,
    deleted: usize,
    inserted: &'a [&'a str],
}

impl Hunk<'_> {
    /// An insertion counts as one line: two at the same place have no order.
    fn end(&self) -> usize {
        self.start + self.deleted.max(1)
    }
}

fn hunks<'a>(base: &[&str], side: &'a [&'a str]) -> Option<Vec<Hunk<'a>>> {
    let (mut hunks, mut next) = (Vec::new(), (0, 0));
    for (at_base, at_side) in lcs::matches(base, side)?.into_iter().chain([(base.len(), side.len())]) {
        if (at_base, at_side) != next {
            hunks.push(Hunk { start: next.0, deleted: at_base - next.0, inserted: &side[next.1..at_side] });
        }
        next = (at_base + 1, at_side + 1);
    }
    Some(hunks)
}

/// Merges the lines of a text. `None` is a conflict (`threeWayMergeText`).
pub fn merge_text(base: &str, ours: &str, theirs: &str) -> Option<String> {
    if ours == theirs || theirs == base {
        return Some(ours.into());
    }
    if ours == base {
        return Some(theirs.into());
    }
    let lines = |text| str::split(text, '\n').collect::<Vec<_>>();
    let (base, ours, theirs) = (lines(base), lines(ours), lines(theirs));
    let (ours, theirs) = (hunks(&base, &ours)?, hunks(&base, &theirs)?);
    if ours.iter().any(|a| theirs.iter().any(|b| a.start < b.end() && b.start < a.end())) {
        return None;
    }
    let mut all: Vec<Hunk> = ours.into_iter().chain(theirs).collect();
    all.sort_by_key(|hunk| hunk.start);
    let (mut merged, mut next) = (Vec::with_capacity(base.len()), 0);
    for hunk in all {
        merged.extend_from_slice(&base[next..hunk.start]);
        merged.extend_from_slice(hunk.inserted);
        next = hunk.start + hunk.deleted;
    }
    merged.extend_from_slice(&base[next..]);
    Some(merged.join("\n"))
}

/// Both versions of a file with the marks that git writes.
pub fn conflict_markers(ours: &str, theirs: &str, our_label: &str, their_label: &str) -> String {
    let ended = |text: &str| if text.is_empty() || text.ends_with('\n') { text.to_owned() } else { format!("{text}\n") };
    // A description can have several lines, and a mark has one.
    let line = |label: &str| label.lines().next().unwrap_or_default().to_owned();
    format!("{OURS} {}\n{}{MIDDLE}\n{}{THEIRS} {}\n", line(our_label), ended(ours), ended(theirs), line(their_label))
}

pub fn has_conflict_markers(text: &str) -> bool {
    [OURS, MIDDLE, THEIRS].iter().all(|mark| text.contains(mark))
}

/// The newest checkpoint that led to both (`lowestCommonAncestorId`).
///
/// 2.x followed only the first parent of a merge. A branch that was merged once then brought all of its conflicts again.
pub fn common_ancestor<'a>(history: &'a [Checkpoint], source: &str, target: &str) -> Option<&'a str> {
    let (source, target) = (ancestors(history, source), ancestors(history, target));
    let common = history.iter().filter(|checkpoint| [&source, &target].iter().all(|line| line.contains(checkpoint.id.as_str())));
    common.max_by(|a, b| by_creation(a, b)).map(|checkpoint| checkpoint.id.as_str())
}

impl Engine {
    /// The files at a checkpoint, each with a blob: the contents of schema 1 become blobs here.
    pub(super) fn tree(&self, id: &str) -> anyhow::Result<Tree> {
        let mut tree = self.state_at(id)?.with_context(|| format!("Checkpoint {id} not found"))?;
        for (path, file) in tree.iter_mut().filter(|(_, file)| file.hash.is_none()) {
            let content = file.content.take().with_context(|| format!("{path} has neither a blob nor contents in checkpoint {id}"))?;
            let bytes = file.encoding().encode(&content);
            (file.size, file.hash) = (bytes.len() as u64, Some(blobs::put(&self.store, &bytes, &self.put_options()?)?));
        }
        Ok(tree)
    }

    /// The text of a blob. `None` when it is binary, no UTF-8, or cannot be read. 2.x merged text that is not UTF-8 too, and
    /// so replaced every byte that it could not read.
    pub(super) fn blob_text(&self, hash: &str, key: Option<&crate::store::encryption::Key>) -> Option<String> {
        let bytes = blobs::get(&self.store, hash, key).inspect_err(|error| LOG.warn(format!("Cannot read blob {hash}: {error:#}"))).ok()?;
        String::from_utf8(bytes).ok().filter(|text| !text.contains('\0'))
    }

    /// Merges the lines of files that both sides changed, puts the results into `merged`, and returns what stays a
    /// conflict (`resolveContentConflicts`).
    ///
    /// A file that one side deleted always stays one. 2.x took it as empty, and could bring back a part of it.
    pub(super) fn merge_contents(&self, merged: &mut Tree, conflicts: Vec<Conflict>) -> anyhow::Result<Vec<Conflict>> {
        if conflicts.is_empty() {
            return Ok(conflicts);
        }
        let (options, key) = (self.put_options()?, self.read_key()?);
        let mut left = Vec::new();
        for conflict in conflicts {
            let text = |hash: &str| self.blob_text(hash, key.as_ref());
            let merge = || {
                let base = conflict.base.as_deref().map_or_else(|| Some(String::new()), text)?;
                merge_text(&base, &text(conflict.target.as_deref()?)?, &text(conflict.source.as_deref()?)?)
            };
            match merge() {
                Some(text) => {
                    let hash = Some(blobs::put(&self.store, text.as_bytes(), &options)?);
                    let encoding = super::classify::detect(&conflict.path, text.as_bytes()).as_str().into();
                    merged.insert(conflict.path, FileState { hash, encoding, size: text.len() as u64, content: None });
                }
                None => left.push(conflict),
            }
        }
        Ok(left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fixture;
    use crate::time::Time;

    fn tree(files: &[(&str, &str)]) -> Tree {
        let file = |hash: &str| FileState { hash: Some(hash.into()), encoding: "utf8".into(), size: hash.len() as u64, content: None };
        files.iter().map(|(path, hash)| ((*path).to_owned(), file(hash))).collect()
    }

    fn hashes(tree: &Tree) -> Vec<(&str, &str)> {
        tree.iter().map(|(path, file)| (path.as_str(), file.hash.as_deref().unwrap())).collect()
    }

    #[test]
    fn changes_of_different_files_merge() {
        let base = tree(&[("a.ts", "a"), ("b.ts", "b"), ("c.ts", "c")]);
        let source = tree(&[("a.ts", "a2"), ("b.ts", "b"), ("c.ts", "c")]);
        let target = tree(&[("a.ts", "a"), ("b.ts", "b2"), ("c.ts", "c")]);
        let (merged, conflicts) = merge_trees(&base, &source, &target);
        assert_eq!(conflicts, []);
        assert_eq!(hashes(&merged), [("a.ts", "a2"), ("b.ts", "b2"), ("c.ts", "c")]);
    }

    #[test]
    fn a_file_that_both_changed_is_a_conflict_of_no_side() {
        let (merged, conflicts) = merge_trees(&tree(&[("a.ts", "a")]), &tree(&[("a.ts", "s")]), &tree(&[("a.ts", "t")]));
        assert!(merged.is_empty());
        assert_eq!(conflicts, [Conflict { path: "a.ts".into(), base: Some("a".into()), source: Some("s".into()), target: Some("t".into()) }]);
    }

    #[test]
    fn deleted_files_stay_deleted() {
        let base = tree(&[("both", "1"), ("changed", "1"), ("source", "1"), ("target", "1")]);
        let (merged, conflicts) = merge_trees(&base, &tree(&[("changed", "2"), ("target", "1")]), &tree(&[("source", "1")]));
        assert!(merged.is_empty());
        assert_eq!(conflicts, [Conflict { path: "changed".into(), base: Some("1".into()), source: Some("2".into()), target: None }]);
    }

    #[test]
    fn changes_of_different_lines_merge() {
        assert_eq!(merge_text("keep\nshared\n", "keep-ours\nshared\n", "keep\nshared-theirs\n").unwrap(), "keep-ours\nshared-theirs\n");
        assert_eq!(merge_text("a\nb\nc", "x\na\nb\nc", "a\nb\nc\ny").unwrap(), "x\na\nb\nc\ny");
    }

    #[test]
    fn changes_of_the_same_line_are_a_conflict() {
        assert_eq!(merge_text("A0\n", "A-ours\n", "A-theirs\n"), None);
        // Two new lines at the same place, and a new line where the other side deleted.
        assert_eq!(merge_text("a\nb\n", "a\nx\nb\n", "a\ny\nb\n"), None);
        assert_eq!(merge_text("a\nb\n", "a\n", "a\nx\nb\n"), None);
        for case in fixture("lines-2x.json")["merges"].as_array().unwrap() {
            let [base, ours, theirs] = ["base", "ours", "theirs"].map(|key| case[key].as_str().unwrap());
            assert_eq!(merge_text(base, ours, theirs).as_deref(), case["result"].as_str(), "{case}");
        }
    }

    #[test]
    fn conflicts_are_marked_as_git_marks_them() {
        let marked = conflict_markers("ours\n", "theirs", "HEAD", "feature\nmore");
        assert_eq!(marked, "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> feature\n");
        assert!(has_conflict_markers(&marked));
        assert!(!has_conflict_markers("plain\n"));
        assert!(!has_conflict_markers("Title\n=======\n"));
    }

    #[test]
    fn lines_meet_where_they_parted() {
        let checkpoint = |id: &str, day: i64, parent: Option<&str>| Checkpoint {
            id: id.into(),
            created: Time(day),
            parent_checkpoint_id: parent.map(String::from),
            ..Checkpoint::default()
        };
        let history =
            [checkpoint("cp_1", 1, None), checkpoint("cp_2", 2, Some("cp_1")), checkpoint("cp_feat", 3, Some("cp_2")), checkpoint("cp_main2", 4, Some("cp_2"))];
        assert_eq!(common_ancestor(&history, "cp_feat", "cp_main2"), Some("cp_2"));
        assert_eq!(common_ancestor(&history, "cp_feat", "missing"), None);

        // After a merge, both lines have what was merged.
        let mut merged = history.to_vec();
        merged.push(Checkpoint { parent_checkpoint_ids: Some(vec!["cp_main2".into(), "cp_feat".into()]), ..checkpoint("cp_merge", 5, Some("cp_main2")) });
        merged.push(checkpoint("cp_feat2", 6, Some("cp_feat")));
        assert_eq!(common_ancestor(&merged, "cp_feat2", "cp_merge"), Some("cp_feat"));
    }
}
