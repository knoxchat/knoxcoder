//! explorerViewer.ts `FilesFilter`: `files.exclude` of the item's workspace root and, with `explorer.excludeGitIgnore`,
//! the `.gitignore` files from the root down to the item's folder.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use files::glob::{self, ExcludeExpression, ExcludeTreeEntry, Options};
use search::ignore_file::IgnoreFile;
use serde_json::Value;

/// The disk has PathCaseSensitive on Linux only (diskFileSystemProvider.ts), so elsewhere upstream matches
/// `files.exclude` and `.gitignore` case-insensitively (#352205).
const IGNORE_CASE: bool = !cfg!(target_os = "linux");

/// What a folder's filter is built from: a folder's entries are read again when it changes.
#[derive(Clone, PartialEq)]
pub(super) struct FilterKey {
    root: PathBuf,
    exclude: Value,
    /// With `explorer.excludeGitIgnore`, each `.gitignore` from the root down to the folder, with its mtime.
    gitignores: Option<Vec<(PathBuf, SystemTime)>>,
}

impl FilterKey {
    pub(super) fn new(root: &Path, folder: &Path, exclude: Value, exclude_git_ignore: bool) -> Self {
        let gitignores = exclude_git_ignore.then(|| {
            let mut files = Vec::new();
            for dir in folder.ancestors().take_while(|dir| dir.starts_with(root)) {
                let file = dir.join(".gitignore");
                if let Ok(mtime) = std::fs::metadata(&file).and_then(|metadata| metadata.modified()) {
                    files.push((file, mtime));
                }
            }
            files.reverse();
            files
        });
        FilterKey { root: root.to_path_buf(), exclude, gitignores }
    }
}

pub(super) struct FilesFilter {
    root: PathBuf,
    exclude: ExcludeExpression,
    /// The `.gitignore` files root first, each with its folder and a trailing `/`; `None` without `excludeGitIgnore`.
    ignore_files: Option<Vec<(String, Arc<IgnoreFile>)>>,
}

impl FilesFilter {
    pub(super) fn new(key: &FilterKey) -> Self {
        let exclude = glob::parse_exclude_expression(&key.exclude.as_object().cloned().unwrap_or_default(), Options { ignore_case: IGNORE_CASE, ..Options::default() });
        let ignore_files = key.gitignores.as_ref().map(|gitignores| {
            let mut files: Vec<(String, Arc<IgnoreFile>)> = Vec::new();
            for (file, _) in gitignores {
                let dir = uri_path(file.parent().expect("a .gitignore has a folder"));
                // A file deleted since it was listed reads as empty, as the next frame lists it no more.
                let contents = std::fs::read_to_string(file).unwrap_or_default();
                let parent = files.last().map(|(_, parent)| parent.clone());
                files.push((format!("{dir}/"), Arc::new(IgnoreFile::new(&contents, &dir, parent, IGNORE_CASE))));
            }
            files
        });
        FilesFilter { root: key.root.clone(), exclude, ignore_files }
    }

    /// `isVisible` for an item of `folder`: shown unless excluded, or excluded but an exception may match beneath it.
    /// `.gitignore` itself shows while ignore files are read (`filter`).
    pub(super) fn is_visible(&self, path: &Path, is_dir: bool, folder_excluded: bool, has_sibling: &dyn Fn(&str) -> bool) -> bool {
        if self.ignore_files.is_some() && path.file_name().is_some_and(|name| name == ".gitignore") {
            return true;
        }
        let evaluation = self.evaluate(path, is_dir, folder_excluded, has_sibling);
        !evaluation.is_excluded || evaluation.is_visited
    }

    /// Whether the items of a shown `folder` count as under an excluded folder (`isParentExcluded`): the folder was
    /// excluded and shown only because an exception may match beneath it. Walks from the root down.
    pub(super) fn is_folder_excluded(&self, folder: &Path) -> bool {
        let mut excluded = false;
        let Ok(relative) = folder.strip_prefix(&self.root) else { return false };
        let mut dir = self.root.clone();
        for name in relative.components() {
            let parent = dir.clone();
            dir.push(name);
            excluded = self.evaluate(&dir, true, excluded, &|sibling| parent.join(sibling).exists()).is_excluded;
        }
        excluded
    }

    fn evaluate(&self, path: &Path, is_dir: bool, is_parent_excluded: bool, has_sibling: &dyn Fn(&str) -> bool) -> glob::Evaluation {
        let relative = path.strip_prefix(&self.root).expect("an Explorer item is under its root").to_string_lossy();
        let basename = path.file_name().map(|name| name.to_string_lossy());
        let entry = ExcludeTreeEntry {
            path: &relative,
            basename: basename.as_deref(),
            is_directory: is_dir,
            is_parent_excluded,
            is_hidden: self.is_git_ignored(path, is_dir),
            has_sibling: Some(has_sibling),
        };
        glob::evaluate_exclude_tree_entry(&self.exclude, &entry)
    }

    /// `isGitIgnored`: by the `.gitignore` of the nearest folder above the item that has one.
    fn is_git_ignored(&self, path: &Path, is_dir: bool) -> bool {
        let Some(files) = &self.ignore_files else { return false };
        let path = uri_path(path);
        let nearest = files.iter().rev().find(|(dir, _)| path.starts_with(dir.as_str()));
        nearest.is_some_and(|(_, file)| !file.is_path_included_in_traversal(&path, is_dir))
    }
}

/// explorerFileFilter.ts matches ignore files against `resource.path`, `/c:/a` on Windows.
fn uri_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    match cfg!(windows) {
        true => crate::uri::Uri::file(&path).path,
        false => path.into_owned(),
    }
}
