// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A change on top of a tree that has moved since it was made (ORG-061). Files that are no text are never merged: they go on the tree only
//! when nobody touched them there.

use crate::ports::{FileContents, Writes, is_binary_token};
use crate::trees::{FileVersion, FileVersions};
use knox_brain::recipes::merge3::{merge3, unified};
use knox_util::js;

const DIFF_LINES: usize = 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub path: String,
    pub reason: String,
    /// What the author did to the file.
    pub ours: String,
    /// What happened to it on the tree.
    pub theirs: String,
}

/// A change with the files of the tree under it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rebased {
    /// What the tree has now.
    pub current: FileContents,
    /// What it gets. A file with a conflict is not here: the author starts again from the one of the tree.
    pub files: FileContents,
    /// Where the change was merged into a file that had moved.
    pub moved: Vec<String>,
    pub conflicts: Vec<Conflict>,
}

fn merge(version: &FileVersion, current: Option<&str>) -> Result<Option<String>, String> {
    let (base, result) = (version.base.as_deref(), version.result.as_deref());
    if current == base || current == result {
        return Ok(version.result.clone());
    }
    if result == base {
        return Ok(current.map(str::to_string));
    }
    let refused = |why: &str| Err(why.to_string());
    if version.is_binary || current.is_some_and(is_binary_token) {
        return refused("binary file changed on the tree since the change was made");
    }
    match (base, result, current) {
        (None, ..) => refused("added here, and added differently on the tree"),
        (_, None, _) => refused("deleted here, changed on the tree"),
        (.., None) => refused("changed here, deleted on the tree"),
        (Some(base), Some(result), Some(current)) => merge3(base, current, result).map(Some).map_err(|conflict| conflict.to_string()),
    }
}

/// Puts a change on the files that the tree has now (`rebaseChange`).
pub fn rebase(versions: &FileVersions, current: FileContents) -> Rebased {
    let mut files: Vec<(&String, &FileVersion)> = versions.iter().collect();
    files.sort_by(|(a, _), (b, _)| js::locale_compare(a, b));
    let mut rebased = Rebased::default();
    for (path, version) in files {
        let now = current.get(path).and_then(|text| text.as_deref());
        match merge(version, now) {
            Ok(text) => {
                if now != version.base.as_deref() && version.base != version.result {
                    rebased.moved.push(path.clone());
                }
                rebased.files.insert(path.clone(), text);
            }
            Err(reason) => {
                let diff = |after| unified(path, version.base.as_deref(), after, DIFF_LINES);
                rebased.conflicts.push(Conflict { path: path.clone(), reason, ours: diff(version.result.as_deref()), theirs: diff(now) });
            }
        }
    }
    Rebased { current, ..rebased }
}

impl Rebased {
    /// What the change puts on the tree: texts, bytes and executable bits. A file that it does not change is not written.
    pub fn writes(&self, versions: &FileVersions) -> Writes {
        let mut writes = Writes::default();
        for (path, text) in &self.files {
            let Some(version) = versions.get(path) else { continue };
            if version.base == version.result {
                // Only its mode is another one.
            } else if version.is_binary {
                writes.bytes.insert(path.clone(), version.bytes.clone());
            } else {
                writes.texts.insert(path.clone(), text.clone());
            }
            if text.is_some() {
                writes.modes.extend(version.new_mode().map(|is_exec| (path.clone(), is_exec)));
            }
        }
        writes
    }
}

/// The conflicts, for the author's next session.
pub fn format_conflicts(conflicts: &[Conflict]) -> String {
    let format = |Conflict { path, reason, ours, theirs }: &Conflict| {
        format!("### {path}: {reason}\nYour change (re-apply it on the current file):\n{ours}\nWhat landed meanwhile (now in your worktree):\n{theirs}")
    };
    conflicts.iter().map(format).collect::<Vec<_>>().join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::binary_token;

    const BASE: &str = "a\nb\nc\nd\ne\nf\ng\n";
    const OURS: &str = "A\nb\nc\nd\ne\nf\ng\n";

    type File<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>);

    /// Each file with its text before the change, after it, and on the tree now.
    fn change(files: &[File]) -> (FileVersions, FileContents) {
        let text = |text: Option<&str>| text.map(str::to_string);
        let version = |base, result| FileVersion {
            base: text(base),
            result: text(result),
            is_binary: text(base).is_some_and(|base| is_binary_token(&base)),
            ..FileVersion::default()
        };
        let versions = files.iter().map(|(path, base, result, _)| (path.to_string(), version(*base, *result))).collect();
        (versions, files.iter().map(|(path, _, _, now)| (path.to_string(), text(*now))).collect())
    }

    fn rebase_files(files: &[File]) -> Rebased {
        let (versions, current) = change(files);
        rebase(&versions, current)
    }

    #[test]
    fn a_change_goes_on_a_tree_that_moved_elsewhere() {
        let (old, new) = (binary_token("old"), binary_token("new"));
        let theirs = "a\nb\nc\nd\ne\nf\nG\n";
        for (file, text, is_moved) in [
            (("x.ts", Some(BASE), Some(OURS), Some(BASE)), Some(OURS), false),
            (("new.ts", None, Some("n\n"), None), Some("n\n"), false),
            (("gone.ts", Some(BASE), None, Some(BASE)), None, false),
            (("x.ts", Some(BASE), Some(OURS), Some(theirs)), Some("A\nb\nc\nd\ne\nf\nG\n"), true),
            (("same.ts", Some(BASE), Some("z\n"), Some("z\n")), Some("z\n"), true),
            (("mode.ts", Some(BASE), Some(BASE), Some("moved\n")), Some("moved\n"), false),
            (("img.png", Some(&old), Some(&new), Some(&old)), Some(new.as_str()), false),
        ] {
            let rebased = rebase_files(&[file]);
            assert_eq!(rebased.conflicts, []);
            assert_eq!(rebased.files[file.0].as_deref(), text, "{}", file.0);
            assert_eq!(!rebased.moved.is_empty(), is_moved, "{}", file.0);
        }
    }

    #[test]
    fn overlapping_edits_come_with_both_sides() {
        let clash = ("clash.ts", Some(BASE), Some("a\nOURS\nc\nd\ne\nf\ng\n"), Some("a\nTHEIRS\nc\nd\ne\nf\ng\n"));
        let rebased = rebase_files(&[("fine.ts", Some(BASE), Some(OURS), Some(BASE)), clash]);
        assert_eq!(rebased.files.keys().collect::<Vec<_>>(), ["fine.ts"]);
        let text = format_conflicts(&rebased.conflicts);
        let diff = |line: &str| format!("--- a/clash.ts\n+++ b/clash.ts\n@@ -1,4 @@\n a\n-b\n+{line}\n c\n d");
        let expected = format!(
            "### clash.ts: conflicting edits near line 2\nYour change (re-apply it on the current file):\n{}\nWhat landed meanwhile (now in your worktree):\n{}",
            diff("OURS"),
            diff("THEIRS")
        );
        assert_eq!(text, expected);
    }

    #[test]
    fn what_cannot_be_merged_is_refused() {
        let token = binary_token;
        let (old, new, other) = (token("old"), token("new"), token("other"));
        let files = [
            ("moddel.ts", Some(BASE), Some("changed\n"), None),
            ("img.png", Some(old.as_str()), Some(new.as_str()), Some(other.as_str())),
            ("delmod.ts", Some(BASE), None, Some("changed\n")),
            ("became.ts", Some(BASE), Some(OURS), Some(other.as_str())),
            ("addadd.ts", None, Some("mine\n"), Some("theirs\n")),
        ];
        let rebased = rebase_files(&files);
        let refused: Vec<(&str, &str)> = rebased.conflicts.iter().map(|conflict| (conflict.path.as_str(), conflict.reason.as_str())).collect();
        let binary = "binary file changed on the tree since the change was made";
        assert_eq!(
            refused,
            [
                ("addadd.ts", "added here, and added differently on the tree"),
                ("became.ts", binary),
                ("delmod.ts", "deleted here, changed on the tree"),
                ("img.png", binary),
                ("moddel.ts", "changed here, deleted on the tree"),
            ]
        );
    }

    #[test]
    fn the_order_of_the_files_does_not_matter() {
        let mut files = [("b.ts", Some(BASE), Some("B\n"), Some(BASE)), ("a.ts", Some(BASE), Some("A\n"), Some(BASE))];
        let first = rebase_files(&files);
        files.reverse();
        assert_eq!(rebase_files(&files).files.into_iter().collect::<Vec<_>>(), first.files.into_iter().collect::<Vec<_>>());
    }

    #[test]
    fn only_what_the_change_changes_is_written() {
        let (mut versions, current) = change(&[
            ("mode.sh", Some("x"), Some("x"), Some("moved")),
            ("a.png", Some(&binary_token("old")), Some(&binary_token("new")), Some(&binary_token("old"))),
            ("gone.sh", Some("x"), None, Some("x")),
        ]);
        versions["mode.sh"].is_exec = true;
        versions["a.png"].bytes = Some(b"\0new".to_vec());
        versions["gone.sh"].was_exec = true;
        let writes = rebase(&versions, current).writes(&versions);
        assert_eq!(writes.texts.into_iter().collect::<Vec<_>>(), [("gone.sh".to_string(), None)]);
        assert_eq!(writes.bytes.into_iter().collect::<Vec<_>>(), [("a.png".to_string(), Some(b"\0new".to_vec()))]);
        assert_eq!(writes.modes.into_iter().collect::<Vec<_>>(), [("mode.sh".to_string(), true)]);
    }
}
