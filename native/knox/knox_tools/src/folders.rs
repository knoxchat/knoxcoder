// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The workspace as a place to run programs in.

use anyhow::{Context as _, Result};
use knox_config::policy::paths::{home_dir, is_outside_workspace};
use knox_config::project_path;
use knox_shell::session::workspace_key;
use knox_types::Ide;
use knox_util::log::Logger;
use knox_util::{js, uri};
use std::path::{Component, Path, PathBuf};

const LOG: Logger = Logger("Folders");

pub(crate) struct Folders {
    /// As the editor names them, never empty.
    dirs: Vec<String>,
    root: PathBuf,
}

impl Folders {
    pub async fn of(ide: &dyn Ide) -> Result<Self> {
        let dirs = ide.workspace_dirs().await?;
        let root = uri::to_path(dirs.first().context("No workspace folder is open; cannot run a command.")?);
        Ok(Self { dirs, root })
    }

    /// The first folder, where a command starts.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The key of the terminal in [`knox_shell::session::ShellSessions`].
    pub fn key(&self) -> &str {
        workspace_key(&self.dirs)
    }

    /// The folder that an argument names: an absolute path, or one in the first folder.
    pub fn resolve(&self, path: &str) -> String {
        let path = js::trim(path);
        if Path::new(path).is_absolute() { path.into() } else { display(&resolve(&self.root, path)) }
    }

    /// Also by the links in it.
    pub fn holds(&self, path: &str) -> bool {
        !is_outside_workspace(path, &self.dirs, &home_dir())
    }
}

/// The text of a file that a tool knows by name; the text in `Err` is for the model. `given` is the path from an argument, else the first of
/// `names` in the first folder is read.
pub(crate) async fn read_named(ide: &dyn Ide, given: Option<&str>, names: &[&str], missing: &'static str) -> Result<Result<String, &'static str>> {
    let dirs = ide.workspace_dirs().await?;
    let Some(root) = dirs.first() else { return Ok(Err("No workspace.")) };
    let mut files = Vec::new();
    match given {
        Some(path) => files.extend(project_path::existing(ide, path).await?),
        None => {
            for name in names {
                files.push(uri::join(root, &[name])?);
            }
        }
    }
    for file in files {
        if ide.file_exists(&file).await.unwrap_or(false) {
            match ide.read_file(&file).await {
                Ok(text) => return Ok(Ok(text)),
                Err(error) => LOG.warn(format_args!("cannot read {file}: {error}")),
            }
        }
    }
    Ok(Err(missing))
}

/// There is such a file in the first folder.
pub(crate) async fn has_file(ide: &dyn Ide, path: &str) -> Result<bool> {
    let dirs = ide.workspace_dirs().await?;
    let Some(root) = dirs.first() else { return Ok(false) };
    Ok(ide.file_exists(&uri::join(root, &[path])?).await.unwrap_or(false))
}

pub(crate) fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `path.resolve`: `..` is resolved in the text.
pub(crate) fn resolve(base: &Path, path: impl AsRef<Path>) -> PathBuf {
    let mut resolved = PathBuf::new();
    for part in base.join(path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            part => resolved.push(part),
        }
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::fs_ide::FileSystemIde;
    use knox_util::testing::TempDir;

    #[tokio::test]
    async fn arguments_name_folders_of_the_workspace() {
        let dir = TempDir::new("folders");
        let ide = FileSystemIde::new(uri::from_path(dir.path()));
        let folders = Folders::of(&ide).await.unwrap();
        assert_eq!((folders.root(), folders.key()), (dir.path(), uri::from_path(dir.path()).as_str()));
        let at = |path: &str| display(&dir.path().join(path));
        assert_eq!(folders.resolve(" src/../lib/. "), at("lib"));
        assert_eq!(folders.resolve(&at("lib")), at("lib"));
        assert!(folders.holds(&at("lib")) && folders.holds(&at("")));
        assert!(!folders.holds(&folders.resolve("../other")));
        #[cfg(windows)]
        for name in ["file:///d%3A/a/ws", "file:///D:/a/ws", r"d:\a\ws", r"\\?\D:\a\ws"] {
            let folders = Folders::of(&FileSystemIde::new(name)).await.unwrap();
            // The terminal starts in the folder, and the model names places in it.
            for path in [&display(folders.root()), r"d:\a\ws", r"D:\A\ws\src", "d:/a/ws/src", &folders.resolve("src")] {
                assert!(folders.holds(path), "{name}: {path}");
            }
            for path in [r"d:\a\ws2", r"c:\a\ws", r"d:\a\ws\..\x", r"\\server\a\ws"] {
                assert!(!folders.holds(path), "{name}: {path}");
            }
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/", dir.path().join("link")).unwrap();
            assert!(!folders.holds(&at("link/etc")));
        }
    }
}
