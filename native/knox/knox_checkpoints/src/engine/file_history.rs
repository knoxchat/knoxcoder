// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The versions of one file (CP-19), also under the names that it had before (CP-40) (`fileHistory.ts`).

use super::renames::{Candidate, Kind, detect};
use super::replay::FileState;
use super::{Engine, filter};
use crate::model::{ChangeType, FileSnapshot, Manifest};
use crate::sandbox;
use crate::time::Time;
use knox_util::crypto;
use std::collections::HashMap;

/// A checkpoint that changed the file (`FileCheckpointVersion`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileVersion {
    pub checkpoint_id: String,
    pub description: String,
    pub label: Option<String>,
    pub created: Time,
    /// The name that it had then.
    pub path: String,
    /// `None` when the checkpoint deleted it.
    pub file: Option<FileState>,
}

/// The files that a checkpoint renamed, from the old path to the new one: those it names, and those that are the same under
/// another name (`lineageEdgesForCheckpoint`). `before` has the hashes of the files before it.
fn renames(files: &[FileSnapshot], before: &HashMap<String, String>) -> Vec<(String, String)> {
    let live = || files.iter().filter(|file| !file.is_deleted());
    let mut renames: Vec<(String, String)> = live().filter_map(|file| Some((filter::posix(file.renamed_from.as_ref()?), file.posix_path()))).collect();
    let candidate = |file: &FileSnapshot| {
        let path = file.posix_path();
        let hash = file.hash.clone().or_else(|| before.get(&path).cloned().filter(|_| file.is_deleted()));
        Candidate { hash, path, text: file.content.clone().filter(|_| file.encoding != "base64"), whole: false }
    };
    let added = live().filter(|file| file.change_type == Some(ChangeType::Created) || !before.contains_key(&file.posix_path()));
    let added: Vec<Candidate> = added.map(candidate).filter(|file| !renames.iter().any(|(_, to)| *to == file.path)).collect();
    let removed: Vec<Candidate> = files.iter().filter(|file| file.is_deleted()).map(candidate).collect();
    if !added.is_empty() && !removed.is_empty() {
        renames.extend(detect(&added, &removed, &[]).into_iter().filter(|found| found.kind == Kind::Rename).map(|found| (found.from, found.to)));
    }
    renames
}

/// The names of a file: the one before each checkpoint, and then the one at the end, which is `path`.
///
/// 2.x went back to the first name, and then forward from there. It ended at another file when two had had that name.
pub(super) fn names(checkpoints: &[Manifest], path: &str) -> Vec<String> {
    let mut before = HashMap::new();
    let renames: Vec<_> = checkpoints
        .iter()
        .map(|checkpoint| {
            let renames = renames(&checkpoint.file_snapshots, &before);
            for file in &checkpoint.file_snapshots {
                match file.hash.clone().filter(|_| !file.is_deleted()) {
                    Some(hash) => drop(before.insert(file.posix_path(), hash)),
                    None if file.is_deleted() => drop(before.remove(&file.posix_path())),
                    None => {}
                }
            }
            renames
        })
        .collect();
    let mut names = vec![path.to_owned()];
    for renames in renames.iter().rev() {
        let last = &names[names.len() - 1];
        let name = renames.iter().find(|(_, to)| to == last).map_or(last, |(from, _)| from).clone();
        names.push(name);
    }
    names.reverse();
    names
}

/// The checkpoints that changed the file with these [`names`]. One that saved it again as it was does not count.
pub(super) fn versions(checkpoints: &[Manifest], names: &[String]) -> Vec<FileVersion> {
    let mut versions: Vec<FileVersion> = Vec::new();
    let mut last = None;
    for (checkpoint, name) in checkpoints.iter().zip(&names[1..]) {
        let Some(snapshot) = checkpoint.file_snapshots.iter().find(|file| file.posix_path() == *name) else { continue };
        let mut tree = super::replay::Tree::new();
        super::replay::apply(&mut tree, std::slice::from_ref(snapshot));
        let file = tree.shift_remove(name);
        // The contents, whether they are in a blob or, in schema 1, in the manifest.
        let hash = |file: &FileState| file.hash.clone().or_else(|| Some(crypto::sha256_hex(file.encoding().encode(file.content.as_ref()?))));
        let contents = Some(file.as_ref().map(hash));
        if contents == last {
            continue;
        }
        last = contents;
        let info = &checkpoint.info;
        versions.push(FileVersion {
            checkpoint_id: info.id.clone(),
            description: info.description.clone(),
            label: info.label.clone(),
            created: info.created,
            path: snapshot.relative_path.clone(),
            file,
        });
    }
    versions
}

impl Engine {
    /// The versions of a file on all branches, the oldest first; `follow` adds those under earlier names
    /// (`listFileCheckpointHistory`).
    pub fn file_history(&self, path: &str, follow: bool) -> Vec<FileVersion> {
        let path = filter::posix(path);
        if sandbox::is_unsafe(&path) {
            return Vec::new();
        }
        let checkpoints = self.readable(&self.chronological());
        let names = if follow { names(&checkpoints, &path) } else { vec![path; checkpoints.len() + 1] };
        versions(&checkpoints, &names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Checkpoint;
    use crate::testing::Workspace;

    fn snapshot(path: &str, hash: &str) -> FileSnapshot {
        FileSnapshot {
            relative_path: path.into(),
            hash: Some(hash.into()),
            encoding: "utf8".into(),
            last_modified: Time(0),
            size: 10,
            deleted: false,
            change_type: None,
            renamed_from: None,
            copied_from: None,
            content: None,
        }
    }

    fn deleted(path: &str, hash: &str) -> FileSnapshot {
        FileSnapshot { deleted: true, change_type: Some(ChangeType::Deleted), ..snapshot(path, hash) }
    }

    fn renamed(from: &str, to: &str, hash: &str) -> FileSnapshot {
        FileSnapshot { change_type: Some(ChangeType::Created), renamed_from: Some(from.into()), ..snapshot(to, hash) }
    }

    /// Checkpoint, path and contents of each version; `-` when it was deleted.
    fn history(checkpoints: Vec<Vec<FileSnapshot>>, path: &str, follow: bool) -> Vec<(String, String, String)> {
        let manifest = |(at, file_snapshots)| Manifest {
            info: Checkpoint { id: format!("cp{}", at + 1), created: Time(at as i64), ..Checkpoint::default() },
            file_snapshots,
            ..Manifest::default()
        };
        let checkpoints: Vec<Manifest> = checkpoints.into_iter().enumerate().map(manifest).collect();
        let names = if follow { names(&checkpoints, path) } else { vec![path.to_owned(); checkpoints.len() + 1] };
        let row = |version: FileVersion| (version.checkpoint_id, version.path, version.file.and_then(|file| file.hash).unwrap_or_else(|| "-".into()));
        versions(&checkpoints, &names).into_iter().map(row).collect()
    }

    fn rows(rows: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
        rows.iter().map(|(id, path, hash)| ((*id).into(), (*path).into(), (*hash).into())).collect()
    }

    #[test]
    fn only_checkpoints_that_changed_the_file_count() {
        let checkpoints = vec![
            vec![snapshot("a.ts", "a1"), snapshot("b.ts", "b1")],
            vec![snapshot("b.ts", "b2")],
            vec![snapshot("a.ts", "a2")],
            vec![snapshot("a.ts", "a2"), snapshot("c.ts", "c1")],
            vec![snapshot("a.ts", "a3")],
        ];
        assert_eq!(history(checkpoints, "a.ts", false), rows(&[("cp1", "a.ts", "a1"), ("cp3", "a.ts", "a2"), ("cp5", "a.ts", "a3")]));

        let checkpoints = vec![vec![snapshot("src\\a.ts", "a1")], vec![deleted("src/a.ts", "a1")], vec![snapshot("src/a.ts", "a1")]];
        assert_eq!(history(checkpoints, "src/a.ts", false), rows(&[("cp1", "src\\a.ts", "a1"), ("cp2", "src/a.ts", "-"), ("cp3", "src/a.ts", "a1")]));
    }

    #[test]
    fn earlier_names_are_followed() {
        let recorded = || vec![vec![snapshot("a.ts", "a1")], vec![deleted("a.ts", "a1"), renamed("a.ts", "b.ts", "a1")], vec![snapshot("b.ts", "a2")]];
        assert_eq!(history(recorded(), "b.ts", true), rows(&[("cp1", "a.ts", "a1"), ("cp3", "b.ts", "a2")]));
        assert_eq!(history(recorded(), "b.ts", false), rows(&[("cp2", "b.ts", "a1"), ("cp3", "b.ts", "a2")]));

        // Nobody wrote down the rename, but the file is the same.
        let found = vec![vec![snapshot("a.ts", "a1")], vec![deleted("a.ts", ""), snapshot("b.ts", "a1")]];
        let found =
            found.into_iter().map(|files| files.into_iter().map(|file| FileSnapshot { hash: file.hash.filter(|hash| !hash.is_empty()), ..file }).collect());
        assert_eq!(history(found.collect(), "b.ts", true), rows(&[("cp1", "a.ts", "a1")]));

        // Another file had the name before.
        let twice = vec![
            vec![snapshot("a.ts", "old")],
            vec![deleted("a.ts", "old"), renamed("a.ts", "c.ts", "old")],
            vec![snapshot("a.ts", "new")],
            vec![deleted("a.ts", "new"), renamed("a.ts", "b.ts", "new")],
            vec![snapshot("b.ts", "newer"), snapshot("c.ts", "older")],
        ];
        let expected = rows(&[("cp1", "a.ts", "old"), ("cp2", "a.ts", "-"), ("cp3", "a.ts", "new"), ("cp5", "b.ts", "newer")]);
        assert_eq!(history(twice, "b.ts", true), expected);
    }

    #[test]
    fn an_old_version_of_one_file_comes_back_alone() {
        let ws = Workspace::new(&[("a.ts", "export const a = 1;\n"), ("b.ts", "export const b = 1;\n")]);
        let first = ws.checkpoint("a v1");
        ws.write("a.ts", "export const a = 2;\n");
        let second = ws.checkpoint("a v2");
        ws.write("b.ts", "export const b = 2;\n");
        ws.checkpoint("only b");
        ws.write("a.ts", "export const a = 3;\n");
        let third = ws.checkpoint("a v3");
        let versions = ws.engine.file_history("./a.ts", true);
        assert_eq!(versions.iter().map(|version| &version.checkpoint_id).collect::<Vec<_>>(), [&first, &second, &third]);
        assert_eq!(ws.engine.restore_files(&first, &["a.ts".into()]).unwrap().restored, ["a.ts"]);
        assert_eq!((ws.read("a.ts").as_str(), ws.read("b.ts").as_str()), ("export const a = 1;\n", "export const b = 2;\n"));
        for path in ["../outside.txt", "", "/etc/passwd"] {
            assert_eq!(ws.engine.file_history(path, true), []);
        }
    }

    #[test]
    fn an_edited_file_keeps_its_history_after_a_rename() {
        let text = |count: usize| (0..count).map(|line| format!("line {line} of the file\n")).collect::<String>();
        let ws = Workspace::new(&[("old.ts", &text(20)), ("other.ts", "x\n")]);
        let first = ws.checkpoint("created");
        ws.remove("old.ts");
        ws.write("new.ts", text(21));
        let second = ws.checkpoint("renamed and edited");
        let versions: Vec<_> = ws.engine.file_history("new.ts", true).into_iter().map(|version| (version.checkpoint_id, version.path)).collect();
        assert_eq!(versions, [(first, "old.ts".into()), (second, "new.ts".into())]);
        assert_eq!(ws.engine.file_history("new.ts", false).len(), 1);
    }
}
