// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Where a path of a checkpoint may lead: only below the workspace folder (`checkpointPath.ts`). Manifests, bundles and
//! pages name paths, so every read and write of a workspace file goes through [`resolve`].

use crate::node_path::{NATIVE, Style};
use std::fmt;
use std::path::{Path, PathBuf};

/// Why a path was refused (`CheckpointPathEscapeError`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Escape(pub &'static str);

impl fmt::Display for Escape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Escape {}

/// The absolute path of `relative` below `root`.
pub fn resolve(root: &Path, relative: &str) -> Result<PathBuf, Escape> {
    let normalized = normalize(NATIVE, relative)?;
    Ok(if normalized == "." { root.to_path_buf() } else { root.join(normalized) })
}

pub fn is_unsafe(relative: &str) -> bool {
    normalize(NATIVE, relative).is_err()
}

fn normalize(style: Style, relative: &str) -> Result<String, Escape> {
    if relative.is_empty() {
        return Err(Escape("empty path"));
    }
    if relative.contains('\0') {
        return Err(Escape("NUL byte in path"));
    }
    // On any system: a bundle may come from another one.
    let is_absolute = |path: &str| Style::Posix.is_absolute(path) || Style::Windows.is_absolute(path);
    let mut normalized = style.normalize(relative);
    if is_absolute(relative) || is_absolute(&normalized) {
        return Err(Escape("absolute path"));
    }
    if normalized.split(['/', '\\']).any(|part| part == "..") {
        return Err(Escape("path traversal"));
    }
    // `D:x` is relative to the current folder of that drive.
    if style == Style::Windows && normalized.as_bytes().get(1) == Some(&b':') {
        return Err(Escape("path escapes workspace"));
    }
    if normalized.ends_with(style.separator()) {
        normalized.pop();
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_below_the_workspace() {
        for (style, path, result) in [
            (Style::Posix, "src/a.ts", Ok("src/a.ts")),
            (Style::Posix, "./src//b/", Ok("src/b")),
            (Style::Posix, "src/../a.ts", Ok("a.ts")),
            (Style::Posix, "../outside.txt", Err("path traversal")),
            (Style::Posix, "src/../../outside.txt", Err("path traversal")),
            (Style::Posix, "a\\..\\..\\b", Err("path traversal")),
            (Style::Posix, "/etc/passwd", Err("absolute path")),
            (Style::Posix, "C:\\Windows\\x", Err("absolute path")),
            (Style::Posix, "src/\0a.ts", Err("NUL byte in path")),
            (Style::Posix, "", Err("empty path")),
            (Style::Windows, "src\\a.ts", Ok("src\\a.ts")),
            (Style::Windows, "src/a.ts", Ok("src\\a.ts")),
            (Style::Windows, "..\\outside.txt", Err("path traversal")),
            (Style::Windows, "C:\\Windows\\System32\\x", Err("absolute path")),
            (Style::Windows, "\\\\server\\share\\file.txt", Err("absolute path")),
            (Style::Windows, "D:x", Err("path escapes workspace")),
        ] {
            assert_eq!(normalize(style, path), result.map(String::from).map_err(Escape), "{path}");
        }
        assert!(is_unsafe("../x") && !is_unsafe("src/ok.ts"));
        assert_eq!(resolve(Path::new("/ws"), "a/.."), Ok(PathBuf::from("/ws")));
    }
}
