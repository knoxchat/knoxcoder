//! Where an archive entry is written beneath the folder it unpacks into. A folder on the way may be a symbolic link
//! left on the disk, so the disk resolves each existing part, with its own letter case rule (APFS and NTFS ignore
//! case), and the part has to stay inside the folder, as the tar crate's `unpack` checks it.

use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail};

/// The folder `relative` beneath `root`, made where it is missing. `root` is canonical (`Path::canonicalize`, once
/// per archive). A part that is a symbolic link is followed only when it leads to a folder inside `root`.
pub(crate) fn folder(root: &Path, relative: &Path) -> anyhow::Result<PathBuf> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else { continue };
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let resolved = current.canonicalize().ok().filter(|resolved| resolved.starts_with(root) && resolved.is_dir());
                let Some(resolved) = resolved else { bail!("{} leads outside {}.", current.display(), root.display()) };
                current = resolved;
            }
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => bail!("{} is not a folder.", current.display()),
            Err(error) if error.kind() == ErrorKind::NotFound => std::fs::create_dir(&current).with_context(|| format!("creating {}", current.display()))?,
            Err(error) => return Err(error).with_context(|| format!("reading {}", current.display())),
        }
    }
    Ok(current)
}

/// The path to write the file `relative` beneath `root` at: its folder made as `folder` makes it, and what is in its
/// place removed, so writing makes a new file instead of writing through a symbolic or hard link to one outside.
pub(crate) fn file(root: &Path, relative: &Path) -> anyhow::Result<PathBuf> {
    let name = relative.file_name().with_context(|| format!("{} names no file", relative.display()))?;
    let path = folder(root, relative.parent().unwrap_or(Path::new("")))?.join(name);
    if std::fs::symlink_metadata(&path).is_ok_and(|metadata| !metadata.is_dir()) {
        std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
    }
    Ok(path)
}

#[cfg(all(test, unix))]
mod tests;
