// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which file of the workspace a path from a model means (`core/util/ideUtils.ts`).

use crate::policy::paths::normalize;
use anyhow::{Result, bail};
use knox_types::Ide;
use knox_util::i18n::{t, t_with};
use knox_util::paths::without_verbatim;
use knox_util::{js, tool_path, uri};

fn is_uri(path: &str) -> bool {
    re!(r"^[a-zA-Z][a-zA-Z0-9+.-]*://").is_match(path)
}

/// The URI of an absolute path, encoded like [`uri::join`] does it; `None` for a relative path.
fn absolute_uri(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let path = if cfg!(windows) { without_verbatim(&path).map_or(path, |path| path.replace('\\', "/")) } else { path };
    if let Some(share) = path.strip_prefix("//").filter(|_| cfg!(windows)) {
        return Some(format!("file://{}", uri::path_to_uri_segment(share)));
    }
    if path.starts_with('/') {
        return Some(format!("file:///{}", uri::path_to_uri_segment(&path)));
    }
    let drive = re!(r"^[A-Za-z]:/").find(&path)?.end();
    Some(format!("file:///{}{}", &path[..drive], uri::path_to_uri_segment(&path[drive..])))
}

/// `path` without the name of a workspace folder in front: models write `tetris/src/main.rs` in the folder `tetris`.
fn without_folder<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    match path.strip_prefix(folder).filter(|_| !folder.is_empty())? {
        "" => Some("."),
        rest => rest.strip_prefix('/').filter(|rest| !rest.is_empty()),
    }
}

/// What a relative path may mean, the likeliest first.
pub fn candidates(path: &str, dirs: &[String]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for path in [tool_path::sanitize(path), path.to_string()] {
        let path = path.replace('\\', "/");
        let path = js::trim(path.strip_prefix("./").unwrap_or(&path));
        let names: Vec<String> = dirs.iter().map(|dir| uri::basename(dir)).collect();
        for path in std::iter::once(path).chain(names.iter().filter_map(|name| without_folder(path, name))) {
            if !path.is_empty() && !found.iter().any(|known| known == path) {
                found.push(path.to_string());
            }
        }
    }
    found
}

/// The URI of a file or folder that is there.
pub async fn existing(ide: &dyn Ide, path: &str) -> Result<Option<String>> {
    let path = js::trim(path);
    let dirs = ide.workspace_dirs().await?;
    let absolute = is_uri(path).then(|| path.to_string());
    for uri in absolute.into_iter().chain(absolute_uri(path)) {
        if ide.file_exists(&uri).await? {
            return Ok(Some(uri::in_dirs(&uri, &dirs).unwrap_or(uri)));
        }
    }
    for candidate in candidates(path, &dirs) {
        if candidate == "." {
            if let Some(dir) = dirs.first()
                && ide.file_exists(dir).await?
            {
                return Ok(Some(dir.clone()));
            }
            continue;
        }
        for dir in &dirs {
            let uri = uri::join(dir, &[&candidate])?;
            if ide.file_exists(&uri).await? {
                return Ok(Some(uri));
            }
        }
    }
    Ok(None)
}

/// The folders that have this path, which is encoded.
async fn holders<'a>(ide: &dyn Ide, dirs: &'a [String], path: &str) -> Result<Vec<&'a String>> {
    let mut holders = Vec::new();
    for dir in dirs {
        if ide.file_exists(&uri::join_encoded(dir, path)?).await? {
            holders.push(dir);
        }
    }
    Ok(holders)
}

/// The URI of a file to write, which need not be there. With several workspace folders it is in the one that holds the
/// longest known part of the path.
pub async fn to_write(ide: &dyn Ide, path: &str) -> Result<String> {
    let path = js::trim(path);
    if path.is_empty() {
        bail!(t_with("invalidRelativePath", &[("path", &path)]));
    }
    let dirs = ide.workspace_dirs().await?;
    let Some(first) = dirs.first() else { bail!(t("noDirsProvided")) };

    // 2.x put an absolute path below the workspace folder, which is not the file that the policy had looked at.
    let absolute = if is_uri(path) { Some(path.to_string()) } else { absolute_uri(&normalize(path)) };
    if let Some(uri) = absolute.and_then(|uri| uri::in_dirs(&uri, &dirs)) {
        return Ok(uri);
    }

    let path = candidates(path, &dirs).into_iter().next().unwrap_or_else(|| path.to_string());
    let parent = path.rsplit_once('/').map_or(path.as_str(), |(parent, _)| parent);
    for dir in &dirs {
        // In a folder `app` with a package `app`, `app/main.py` is a file of the package.
        if let Some(rest) = without_folder(&path, &uri::basename(dir))
            && holders(ide, &dirs, &uri::path_to_uri_segment(parent)).await?.is_empty()
        {
            return uri::join(dir, &[rest]);
        }
    }

    let encoded = uri::path_to_uri_segment(&path);
    let ends = std::iter::once(encoded.as_str()).chain(encoded.rmatch_indices('/').map(|(at, _)| &encoded[at + 1..]));
    for end in ends {
        if let [dir] = holders(ide, &dirs, end).await?[..] {
            return uri::join_encoded(dir, &encoded);
        }
    }

    // Models often give only the name of the file that is open.
    if let Some(open) = ide.current_file().await?
        && let Some(rest) = open.path.strip_suffix(&path).or_else(|| open.path.strip_suffix(&encoded))
        && rest.ends_with('/')
    {
        return Ok(open.path);
    }
    uri::join(first, &[&path])
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::fs_ide::FileSystemIde;
    use knox_util::testing::TempDir;
    use std::fs;
    use std::path::Path;

    #[test]
    fn a_path_has_several_meanings() {
        for (path, dir, expected) in [
            ("tetris/src/main.rs", "tetris", &["tetris/src/main.rs", "src/main.rs"] as &[_]),
            ("src/main.rs", "tetris", &["src/main.rs"]),
            (">kernel/src/interrupts.rs", "kernel", &["kernel/src/interrupts.rs", "src/interrupts.rs", ">kernel/src/interrupts.rs"]),
            ("tetris", "tetris", &["tetris", "."]),
            (".\\src\\a.rs", "w", &["src/a.rs"]),
            (" ", "w", &[]),
        ] {
            assert_eq!(candidates(path, &[format!("file:///Users/knox/{dir}")]), expected, "{path}");
        }
    }

    /// Folders `one` and `two` with these files.
    fn workspace(files: &[&str]) -> (TempDir, Vec<String>) {
        let temp = TempDir::new("project-path");
        for file in files {
            let file = temp.path().join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "x").unwrap();
        }
        let dirs = ["one", "two"].map(|name| {
            fs::create_dir_all(temp.path().join(name)).unwrap();
            uri::from_path(&temp.path().join(name))
        });
        (temp, dirs.into())
    }

    fn ide(dirs: &[String]) -> FileSystemIde {
        dirs[1..].iter().fold(FileSystemIde::new(&dirs[0]), |ide, dir| ide.with_workspace_dir(dir))
    }

    #[tokio::test]
    async fn existing_files_are_found() {
        let (temp, dirs) = workspace(&["one/src/main.rs", "one/a b.rs", "two/lib.rs"]);
        let ide = ide(&dirs);
        let absolute = |path: &str| temp.path().join(path).to_string_lossy().into_owned();
        for (path, expected) in [
            ("src/main.rs", Some("one/src/main.rs")),
            ("one/src/main.rs", Some("one/src/main.rs")),
            (">src/main.rs", Some("one/src/main.rs")),
            ("a b.rs", Some("one/a%20b.rs")),
            ("lib.rs", Some("two/lib.rs")),
            ("two/lib.rs", Some("two/lib.rs")),
            ("one", Some("one")),
            ("missing.rs", None),
            (&absolute("two/lib.rs"), Some("two/lib.rs")),
            (&uri::from_path(Path::new(&absolute("two/lib.rs"))), Some("two/lib.rs")),
        ] {
            let expected = expected.map(|path| format!("{}/{path}", uri::from_path(temp.path())));
            assert_eq!(existing(&ide, path).await.unwrap(), expected, "{path}");
        }
    }

    #[tokio::test]
    async fn new_files_go_to_the_folder_that_knows_their_path() {
        let (temp, dirs) = workspace(&["one/one/main.py", "one/src/ab.rs", "one/src/index.ts", "two/index.ts", "two/web/app/x.ts", "outside.rs"]);
        let ide = ide(&dirs).with_open_files([format!("{}/src/ab.rs", dirs[0])]);
        let absolute = |path: &str| temp.path().join(path).to_string_lossy().into_owned();
        for (path, expected) in [
            ("new.rs", "one/new.rs"),
            ("two/new.rs", "two/new.rs"),
            ("\"new.rs\"", "one/new.rs"),
            ("web/app/y.ts", "one/web/app/y.ts"),
            ("web/app/x.ts", "two/web/app/x.ts"),
            // Each of these went to a wrong file in 2.x.
            ("one/main.py", "one/one/main.py"),
            ("one/src/new.rs", "one/src/new.rs"),
            ("src/index.ts", "one/src/index.ts"),
            ("b.rs", "one/b.rs"),
            (&absolute("two/new.rs"), "two/new.rs"),
            (&absolute("two/../one/new.rs"), "one/new.rs"),
            // The file that is open.
            ("ab.rs", "one/src/ab.rs"),
        ] {
            assert_eq!(to_write(&ide, path).await.unwrap(), format!("{}/{expected}", uri::from_path(temp.path())), "{path}");
        }
        let outside = to_write(&ide, &absolute("outside.rs")).await.unwrap();
        assert!(outside.starts_with(&format!("{}/", dirs[0])), "{outside}");
        assert_eq!(to_write(&ide, " ").await.unwrap_err().to_string(), "Invalid relative path: ");
    }
}
