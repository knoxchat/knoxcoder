// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files of a workspace (`workspaceScan.ts`, CP-11): one walk that never opens an ignored folder.

use super::KnownFiles;
use super::classify::Tracking;
use crate::ignore::Filter;
use crate::model::{SkipReason, SkippedFile};
use crate::parallel;
use crate::settings::Settings;
use crate::time::Time;
use knox_util::paths;
use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Instant;
use std::{fs, mem};

/// The time of a file can be older than the clock said when it was written: FAT rounds to two seconds, and virtual
/// machines differ. Unchanged files are found again by their hash.
pub const MTIME_SLACK_MS: i64 = 2000;

#[derive(Clone, Debug, PartialEq)]
pub struct ScannedFile {
    /// Relative to the workspace, with `/`.
    pub path: String,
    pub modified: Time,
    pub size: u64,
}

#[derive(Debug, Default)]
pub struct Scan {
    /// The files that a checkpoint holds, those of a folder before those of its subfolders.
    pub files: Vec<ScannedFile>,
    pub skipped: Vec<SkippedFile>,
    pub folders_read: usize,
    pub folders_ignored: usize,
    pub files_seen: usize,
    pub duration_ms: f64,
}

impl Scan {
    pub fn inventory(&self) -> Vec<String> {
        self.files.iter().map(|file| file.path.clone()).collect()
    }

    /// The files that may differ from `known`: new ones, those with another time or size, and those written after `since`.
    pub fn changed(&self, since: i64, known: &KnownFiles) -> Vec<String> {
        self.files.iter().filter(|file| file.may_differ(since, known)).map(|file| file.path.clone()).collect()
    }
}

impl ScannedFile {
    /// 2.x went by `since` alone. That missed a file replaced by an older one, and one that a filter had left out of the
    /// last checkpoint.
    pub fn may_differ(&self, since: i64, known: &KnownFiles) -> bool {
        let same = known.get(&self.path).is_some_and(|known| known.modified == self.modified && known.size == self.size);
        !same || self.modified.0 > since - MTIME_SLACK_MS
    }
}

/// Whether nothing is known of `path`, because it or a folder above it could not be read. Such a file is not deleted.
pub fn is_unreadable(skipped: &HashSet<&str>, path: &str) -> bool {
    !skipped.is_empty() && ancestors(path).any(|path| skipped.contains(path))
}

/// `a/b/c`, `a/b`, `a`.
pub fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(path), |path| path.rsplit_once('/').map(|(parent, _)| parent))
}

/// One folder; the files are complete, the subfolders are read later.
struct Folder {
    /// Loops through mounts show the same real folder twice.
    real: PathBuf,
    scan: Scan,
    subfolders: Vec<String>,
}

/// Whether a walk leaves out a file because of its name.
pub fn is_left_out(path: &str, tracking: &Tracking, filter: &Filter) -> bool {
    !tracking.tracks(path) || filter.ignores(path, false)
}

fn read_folder(root: &Path, path: &str, settings: &Settings, filter: &Filter) -> io::Result<Folder> {
    let full = root.join(path);
    let real = paths::real(&full)?;
    let mut entries = fs::read_dir(&full)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    let mut folder = Folder { real, scan: Scan { folders_read: 1, ..Scan::default() }, subfolders: Vec::new() };
    let scan = &mut folder.scan;
    for entry in entries {
        // Links are not followed: they may lead out of the workspace.
        let Ok(kind) = entry.file_type() else { continue };
        if !kind.is_dir() && !kind.is_file() {
            continue;
        }
        let name = entry.file_name();
        let path = if path.is_empty() { name.to_string_lossy().into_owned() } else { format!("{path}/{}", name.to_string_lossy()) };
        if kind.is_dir() {
            if filter.ignores_entry(&path, true) {
                scan.folders_ignored += 1;
            } else {
                folder.subfolders.push(path);
            }
            continue;
        }
        scan.files_seen += 1;
        if !settings.tracking.tracks(&path) || filter.ignores_entry(&path, false) {
            continue;
        }
        // A name that is no Unicode cannot be saved in JSON.
        let data = name.to_str().and_then(|_| entry.metadata().ok());
        match data {
            Some(data) if data.len() > settings.max_file_size => scan.skipped.push(SkippedFile { path, reason: SkipReason::TooLarge }),
            Some(data) => {
                let modified = data.modified().map_or(Time(i64::MAX), Time::from_system);
                scan.files.push(ScannedFile { path, modified, size: data.len() });
            }
            None => scan.skipped.push(SkippedFile { path, reason: SkipReason::Unreadable }),
        }
    }
    Ok(folder)
}

/// Walks the workspace, level by level.
pub fn scan(root: &Path, settings: &Settings, filter: &Filter) -> io::Result<Scan> {
    let started = Instant::now();
    let mut all = Scan::default();
    let mut seen = HashSet::new();
    let (mut level, mut depth) = (vec![String::new()], 0);
    while !level.is_empty() && (settings.max_scan_depth == 0 || depth < settings.max_scan_depth) {
        let folders = parallel::map(&level, |path| read_folder(root, path, settings, filter));
        for (path, folder) in mem::take(&mut level).into_iter().zip(folders) {
            let folder = match folder {
                Ok(folder) => folder,
                // Without the workspace itself every file would look deleted.
                Err(error) if path.is_empty() => return Err(error),
                Err(error) => {
                    if error.kind() != ErrorKind::NotFound {
                        all.skipped.push(SkippedFile { path, reason: SkipReason::Unreadable });
                    }
                    continue;
                }
            };
            if !seen.insert(folder.real) {
                continue;
            }
            all.files.extend(folder.scan.files);
            all.skipped.extend(folder.scan.skipped);
            all.folders_read += folder.scan.folders_read;
            all.folders_ignored += folder.scan.folders_ignored;
            all.files_seen += folder.scan.files_seen;
            level.extend(folder.subfolders);
        }
        depth += 1;
    }
    all.duration_ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::super::Known;
    use super::*;
    use knox_util::testing::TempDir;

    fn write(root: &Path, path: &str, text: &str) {
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::write(root.join(path), text).unwrap();
    }

    #[test]
    fn deep_folders_are_walked_and_ignored_ones_are_not_opened() {
        let dir = TempDir::new("scan");
        let deep = (0..12).map(|n| format!("d{n}/")).collect::<String>() + "deep.ts";
        write(dir.path(), &deep, "export const deep = 1;\n");
        write(dir.path(), "top.ts", "export const top = 1;\n");
        write(dir.path(), "node_modules/left-pad/nested/index.js", "module.exports = 1;\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path(), dir.path().join("loop")).unwrap();

        let filter = Filter::new([]);
        let all = scan(dir.path(), &Settings::default(), &filter).unwrap();
        assert_eq!(all.inventory(), ["top.ts", &deep]);
        assert_eq!((all.folders_read, all.folders_ignored, all.files_seen), (13, 1, 2));

        let shallow = scan(dir.path(), &Settings { max_scan_depth: 3, ..Settings::default() }, &filter).unwrap();
        assert_eq!(shallow.inventory(), ["top.ts"]);
        assert!(scan(dir.path(), &Settings::default(), &Filter::failed()).unwrap().files.is_empty());
    }

    #[test]
    fn large_files_are_named_but_not_taken() {
        let dir = TempDir::new("scan");
        write(dir.path(), "ok.ts", "export const ok = 1;\n");
        write(dir.path(), "huge.ts", &"x".repeat(2048));
        write(dir.path(), "debug.log", "");
        let scan = scan(dir.path(), &Settings { max_file_size: 1024, ..Settings::default() }, &Filter::new([])).unwrap();
        assert_eq!(scan.inventory(), ["ok.ts"]);
        assert_eq!(scan.skipped, [SkippedFile { path: "huge.ts".into(), reason: SkipReason::TooLarge }]);
    }

    #[test]
    fn a_folder_that_cannot_be_read_is_not_an_empty_one() {
        let dir = TempDir::new("scan");
        assert!(scan(&dir.path().join("gone"), &Settings::default(), &Filter::new([])).is_err());
        let skipped = HashSet::from(["src/secret"]);
        assert!(is_unreadable(&skipped, "src/secret/a.ts") && is_unreadable(&skipped, "src/secret"));
        assert!(!is_unreadable(&skipped, "src/secrets.ts") && !is_unreadable(&skipped, "src"));
    }

    #[test]
    fn changed_files_are_new_or_written_since() {
        let now = 1_000_000;
        let file = |path: &str, age: i64| ScannedFile { path: path.into(), modified: Time(now - age), size: 4 };
        let scan =
            Scan { files: vec![file("old.ts", MTIME_SLACK_MS), file("same.ts", 0), file("just-before.ts", 1), file("moved.ts", 60_000)], ..Scan::default() };
        let known = |file: &ScannedFile| (file.path.clone(), Known { hash: "h".into(), modified: file.modified, size: 4 });
        let mut files: KnownFiles = scan.files.iter().map(known).collect();
        assert_eq!(scan.changed(now, &files), ["same.ts", "just-before.ts"]);
        files.shift_remove("moved.ts");
        assert_eq!(scan.changed(now, &files), ["same.ts", "just-before.ts", "moved.ts"]);
        files["old.ts"].modified = Time(now);
        assert_eq!(scan.changed(now, &files), ["old.ts", "same.ts", "just-before.ts", "moved.ts"]);
    }
}
