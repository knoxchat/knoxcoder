// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Keeps other users of the computer out of the user's data. On Windows the rights of the profile folder do that already.
//!
//! The rights of the data folder protect all in it, also what is old. New files with private text are for the user alone
//! besides, because a copy or a moved folder keeps their rights.

use crate::atomic;
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// `KNOX_GLOBAL_DIR` names a folder that several users work in. A file for one of them alone would lock out the others.
static IS_SHARED: AtomicBool = AtomicBool::new(false);

/// The Unix mode of a new file with private text; `None` leaves it to the system.
pub fn mode() -> Option<u32> {
    (!IS_SHARED.load(Ordering::Relaxed)).then_some(0o600)
}

/// [`atomic::write`] for private text.
pub fn write(path: &Path, data: impl AsRef<[u8]>) -> io::Result<()> {
    atomic::write_with_mode(path, data, mode())
}

fn set_mode(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    if let Some(mode) = mode() {
        std::os::unix::fs::OpenOptionsExt::mode(options, mode);
    }
    options
}

/// Writes a file that must not exist yet, without waiting for the disk.
pub fn write_new(path: &Path, data: &[u8]) -> io::Result<()> {
    set_mode(OpenOptions::new().write(true).create_new(true)).open(path)?.write_all(data)
}

/// Opens a file to add to it, and creates it when it is missing.
pub fn open_to_append(path: &Path) -> io::Result<File> {
    set_mode(OpenOptions::new().create(true).append(true)).open(path)
}

/// Creates an empty file unless there is one. SQLite takes it for a new database, and gives its log files the same rights.
pub fn create(path: &Path) -> io::Result<()> {
    match set_mode(OpenOptions::new().write(true).create_new(true)).open(path) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => Err(error),
        _ => Ok(()),
    }
}

/// Makes the data folder, for the user alone. One that is there loses the rights of others, unless `KNOX_GLOBAL_DIR` names
/// it: that one may be shared on purpose. Call it before anything else asks for the folder.
pub fn protect_global() {
    #[cfg(unix)]
    unix::protect_global();
}

/// Makes a folder of the user's own data, such as logs, for the user alone. One that is there loses the rights of others.
pub fn folder(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return unix::protect(dir, false).map(drop);
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir)
}

#[cfg(unix)]
mod unix {
    use super::IS_SHARED;
    use crate::log::Logger;
    use crate::paths;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;
    use std::{env, fs, io};

    const LOG: Logger = Logger("Paths");

    pub(super) fn protect_global() {
        // The folder of a test.
        let of_test = paths::set_override(None);
        paths::set_override(of_test.clone());
        let named = if of_test.is_some() { None } else { env::var_os("KNOX_GLOBAL_DIR").map(PathBuf::from) };
        let is_named = named.is_some();
        let own = || Some(env::home_dir()?.join(paths::KNOX_GLOBAL_DIR_NAME));
        let Some(dir) = of_test.or(named).or_else(own) else { return };
        match protect(&dir, is_named) {
            Ok(is_shared) if is_named => IS_SHARED.store(is_shared, Ordering::Relaxed),
            Ok(_) => {}
            Err(error) => LOG.warn(format!("Other users may be able to read {}: {error}", dir.display())),
        }
    }

    /// Whether other users work in the folder too.
    pub(super) fn protect(dir: &Path, is_named: bool) -> io::Result<bool> {
        let found = match fs::metadata(dir) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Some(parent) = dir.parent() {
                    fs::create_dir_all(parent)?;
                }
                match fs::DirBuilder::new().mode(0o700).create(dir) {
                    // Another window was faster.
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => fs::metadata(dir)?,
                    created => return created.map(|()| false),
                }
            }
            found => found?,
        };
        let is_own = found.uid() == rustix::process::geteuid().as_raw();
        if is_named {
            let (of_group, of_others) = (found.mode() & 0o020 != 0, found.mode() & 0o002 != 0);
            // Where every user has a group of their own, its rights are those of the user.
            return Ok(!is_own || of_others || (of_group && found.gid() != rustix::process::getegid().as_raw()));
        }
        if is_own && found.mode() & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(found.mode() & 0o7700))?;
        }
        Ok(false)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::paths;
    use crate::testing::{GlobalDir, TempDir};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn set(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn the_data_folder_is_for_the_user_alone() {
        let _global = GlobalDir::new();
        let dir = paths::global();
        fs::write(dir.join("old.json"), "{}").unwrap();
        for before in [0o755, 0o777, 0o700, 0o500] {
            set(&dir, before);
            protect_global();
            assert_eq!(mode_of(&dir), before & 0o700, "{before:o}");
        }
        set(&dir, 0o700);
        fs::remove_dir_all(&dir).unwrap();
        protect_global();
        assert_eq!(mode_of(&dir), 0o700, "also when Knox makes it");
        assert_eq!(paths::global(), dir);
    }

    #[test]
    fn a_folder_that_the_user_named_keeps_its_rights() {
        let root = TempDir::new("named");
        let dir = root.path().join("deep/knox");
        assert!(!unix::protect(&dir, true).unwrap());
        assert_eq!(mode_of(&dir), 0o700, "a new one is private");
        for (mode, is_shared) in [(0o755, false), (0o777, true), (0o1777, true)] {
            set(&dir, mode);
            assert_eq!((unix::protect(&dir, true).unwrap(), mode_of(&dir)), (is_shared, mode), "{mode:o}");
        }
        // One of somebody else. Root may change it, so it has to be left alone and not only to fail.
        assert!(unix::protect(Path::new("/"), true).is_ok());
        let file = root.path().join("file");
        fs::write(&file, "").unwrap();
        assert!(unix::protect(&file.join("knox"), true).is_err(), "reported and not a panic");
    }

    #[test]
    fn a_folder_of_logs_is_for_the_user_alone() {
        let root = TempDir::new("logs");
        let dir = root.path().join("deep/logs");
        folder(&dir).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
        set(&dir, 0o755);
        folder(&dir).unwrap();
        assert_eq!(mode_of(&dir), 0o700, "also when somebody else made it");
    }

    #[test]
    fn new_files_are_for_the_user_alone() {
        let dir = TempDir::new("private");
        let path = |name: &str| dir.path().join(name);
        write(&path("a"), "a").unwrap();
        open_to_append(&path("b")).unwrap();
        create(&path("c")).unwrap();
        write_new(&path("e"), b"e").unwrap();
        fs::write(path("d"), "kept").unwrap();
        create(&path("d")).unwrap();
        assert_eq!(["a", "b", "c", "e"].map(|name| mode_of(&path(name))), [0o600; 4]);
        assert_eq!(fs::read_to_string(path("d")).unwrap(), "kept");
    }
}
