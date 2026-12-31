// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Replacing a file through a hidden sibling, so that a crash leaves the old or the new one.
//!
//! Not `knox_util::atomic`: that one names its temporary files otherwise, which 2.x would count as store content, and
//! waits for the disk, which a capture of thousands of blobs cannot afford.

use anyhow::Context;
use knox_util::{crypto, private};
use std::io::ErrorKind;
use std::path::Path;
use std::{fs, io};

/// Writes `bytes` to `path` for the user alone, creating its folder.
pub fn write(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    replace(path, bytes, private::write_new).with_context(|| format!("cannot write {}", path.display()))
}

/// [`write`] for a file that the user saves somewhere, with the rights that files have there.
pub fn write_out(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    replace(path, bytes, |path, bytes| fs::write(path, bytes)).with_context(|| format!("cannot write {}", path.display()))
}

fn replace(path: &Path, bytes: &[u8], write: impl FnOnce(&Path, &[u8]) -> io::Result<()>) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temporary = path.with_file_name(format!(".{name}.{}.tmp", crypto::uuid()));
    let result = write(&temporary, bytes).and_then(|()| move_over(&temporary, path));
    if result.is_err() {
        // It may never have been created.
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// `rename`, also where the system refuses to replace a file that is there.
pub fn move_over(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Err(error) if matches!(error.kind(), ErrorKind::AlreadyExists | ErrorKind::PermissionDenied) => {
            fs::remove_file(to)?;
            fs::rename(from, to)
        }
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    #[test]
    fn a_write_replaces_the_file_and_leaves_no_temporary_one() {
        let dir = TempDir::new("atomic");
        let path = dir.path().join("sub/cp_example.json");
        for bytes in [&b"{\"old\":true}"[..], b"{\n  \"id\": \"cp_new\"\n}", &[0, 1, 2, 255]] {
            write(&path, bytes).unwrap();
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);

        // The target is a folder: the error names it and nothing is left.
        let folder = dir.path().join("folder");
        fs::create_dir_all(folder.join("full")).unwrap();
        assert!(write(&folder, b"x").unwrap_err().to_string().contains("folder"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
