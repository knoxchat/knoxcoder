//! The extension's work directory: the one folder its code may write, where downloads land and from which the
//! commands it returns are resolved.

use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// How `download-file` unpacks what it fetched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Bzip2,
    Bzip2Tar,
    Gzip,
    GzipTar,
    Uncompressed,
    Zip,
}

/// `path` relative to `root` (or absolute inside it), normalized without touching the disk, and inside `root` again
/// once the symbolic links of the part that exists are resolved: where the extension may write in its work
/// directory, and what it may read of a worktree.
pub fn confined_path(root: &Path, path: &str) -> Result<PathBuf, String> {
    let outside = || format!("the path '{path}' is outside '{}'", root.display());
    let requested = Path::new(path);
    let joined = if requested.is_absolute() { requested.to_path_buf() } else { root.join(requested) };
    let normalized = normalize(&joined).ok_or_else(outside)?;
    if !normalized.starts_with(root) {
        return Err(outside());
    }
    let canonical_root = root.canonicalize().map_err(|error| format!("{}: {error}", root.display()))?;
    let existing = normalized.ancestors().find(|ancestor| ancestor.symlink_metadata().is_ok()).unwrap_or(root);
    let resolved = existing.canonicalize().map_err(|_| outside())?;
    if !resolved.starts_with(&canonical_root) {
        return Err(outside());
    }
    Ok(normalized)
}

/// `.` and `..` folded away lexically; `None` when `..` climbs above the root.
fn normalize(path: &Path) -> Option<PathBuf> {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normal.pop() {
                    return None;
                }
            }
            other => normal.push(other),
        }
    }
    Some(normal)
}

/// The bytes of a download written to `target` as `kind` says: a file for `gzip` and `uncompressed`, a folder for
/// the archives. Archive entries that would leave `target` fail the whole download.
pub fn unpack(bytes: &[u8], kind: FileKind, target: &Path) -> Result<(), String> {
    let text = |error: anyhow::Error| format!("{error:#}");
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    match kind {
        FileKind::Bzip2 | FileKind::Bzip2Tar => Err("bzip2 downloads are not supported".to_owned()),
        FileKind::Gzip => {
            let mut contents = Vec::new();
            flate2::read::GzDecoder::new(bytes).read_to_end(&mut contents).map_err(|error| format!("gzip: {error}"))?;
            std::fs::write(target, contents).map_err(|error| error.to_string())
        }
        FileKind::GzipTar => exthost::targz::Package::open(bytes).and_then(|package| package.extract(target)).map_err(text),
        FileKind::Uncompressed => std::fs::write(target, bytes).map_err(|error| error.to_string()),
        FileKind::Zip => exthost::zip::Archive::open(bytes.to_vec()).and_then(|archive| archive.extract("", target)).map_err(text),
    }
}

/// `make-file-executable`: the owner, group and others may run it.
pub fn make_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path).map_err(|error| format!("{}: {error}", path.display()))?.permissions();
        permissions.set_mode(permissions.mode() | 0o755);
        std::fs::set_permissions(path, permissions).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests;
