// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Writes that leave the old or the new content after a crash, never half a file (`core/util/atomicWrite.ts`).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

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
        fs::rename(&temporary, path)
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
