// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Writes that leave the old or the new content after a crash, never half a file (`core/util/atomicWrite.ts`).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn temporary(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{}.{}.tmp", std::process::id(), crate::crypto::uuid()));
    PathBuf::from(name)
}

fn create(path: &Path, mode: Option<u32>) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(mode) = mode {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path)
}

/// Writes a temporary sibling, syncs it, then renames it over `path`. `mode` is the Unix mode of the new file.
pub fn write_with_mode(path: &Path, data: impl AsRef<[u8]>, mode: Option<u32>) -> io::Result<()> {
    let temporary = temporary(path);
    let written = create(&temporary, mode).and_then(|mut file| {
        file.write_all(data.as_ref())?;
        file.sync_all()?;
        drop(file);
        rename(&temporary, path)
    });
    if written.is_err() {
        // The write error is the one to report.
        let _ = fs::remove_file(&temporary);
    }
    written
}

pub fn write(path: &Path, data: impl AsRef<[u8]>) -> io::Result<()> {
    write_with_mode(path, data, None)
}

/// Writes a file that must not exist yet: the whole content appears at once, or `AlreadyExists` says that somebody was faster.
pub fn write_new(path: &Path, data: impl AsRef<[u8]>, mode: Option<u32>) -> io::Result<()> {
    let temporary = temporary(path);
    let written = create(&temporary, mode).and_then(|mut file| {
        file.write_all(data.as_ref())?;
        file.sync_all()?;
        drop(file);
        // A rename would replace the file of the other one.
        fs::hard_link(&temporary, path)
    });
    let removed = fs::remove_file(&temporary);
    written.and(removed)
}

/// Removes the temporary siblings that writes of `path` left when their process died. Nobody may be writing it now.
pub fn remove_abandoned(path: &Path) -> io::Result<()> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name().and_then(|name| name.to_str())) else { return Ok(()) };
    let entries = match fs::read_dir(folder) {
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        let sibling = entry.file_name();
        let middle = sibling.to_str().and_then(|sibling| sibling.strip_prefix(name)?.strip_prefix('.')?.strip_suffix(".tmp")?.split_once('.'));
        let is_temporary =
            |(process, id): (&str, &str)| process.parse::<u32>().is_ok() && id.len() == 36 && id.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-');
        if middle.is_some_and(is_temporary) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Renames over a file that may be open. On Windows that fails while another thread, process or virus scanner holds either file,
/// usually for a few milliseconds, so it is tried again for about a second.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    retry_while(is_held, || fs::rename(from, to))
}

/// Removes a folder with everything in it. Windows refuses that while a process that is just ending has a file or the folder open.
pub fn remove_folder(folder: &Path) -> io::Result<()> {
    let is_held = |error: &io::Error| is_held(error) || (cfg!(windows) && error.kind() == io::ErrorKind::DirectoryNotEmpty);
    retry_while(is_held, || fs::remove_dir_all(folder))
}

fn is_held(error: &io::Error) -> bool {
    // ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION.
    cfg!(windows) && (error.kind() == io::ErrorKind::PermissionDenied || matches!(error.raw_os_error(), Some(32 | 33)))
}

fn retry_while(is_held: impl Fn(&io::Error) -> bool, mut work: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    for wait in [5, 10, 20, 40, 80, 160, 320, 400] {
        match work() {
            Err(error) if is_held(&error) => std::thread::sleep(Duration::from_millis(wait)),
            result => return result,
        }
    }
    work()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_never_replaces_one() {
        let dir = crate::testing::TempDir::new("atomic");
        let file = dir.path().join("key");
        write_new(&file, "first", Some(0o600)).unwrap();
        assert_eq!(write_new(&file, "second", None).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&file).unwrap(), "first");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn only_temporary_files_of_the_path_are_removed() {
        let dir = crate::testing::TempDir::new("atomic");
        let file = dir.path().join("a.ts");
        let abandoned = temporary(&file);
        for path in [&abandoned, &temporary(&dir.path().join("b.ts")), &dir.path().join("a.ts.1.notes.tmp")] {
            fs::write(path, "half").unwrap();
        }
        remove_abandoned(&file).unwrap();
        remove_abandoned(&dir.path().join("none/a.ts")).unwrap();
        assert!(!abandoned.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_held_file_is_tried_again() {
        let run = |fails: usize, kind: io::ErrorKind| {
            let mut calls = 0;
            let result = retry_while(
                |error| error.kind() == io::ErrorKind::PermissionDenied,
                || {
                    calls += 1;
                    if calls <= fails { Err(kind.into()) } else { Ok(()) }
                },
            );
            (result.is_ok(), calls)
        };
        assert_eq!(run(1, io::ErrorKind::PermissionDenied), (true, 2));
        assert_eq!(run(1, io::ErrorKind::NotFound), (false, 1));
        let elsewhere = is_held(&io::ErrorKind::PermissionDenied.into());
        assert_eq!(elsewhere, cfg!(windows));
    }
}
