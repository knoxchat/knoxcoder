// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which paths a recipe may name. A recipe can come from somebody else, so every path is hostile until it is checked here.

use knox_util::{js, paths};
use std::io::ErrorKind;
use std::path::Path;

/// Whether `path` names something below the workspace by its text alone (`isSafeRelPath`): relative, with `/`, without `..`,
/// and not in `.git`, where a written hook would run on the next commit.
pub fn is_safe(path: &str) -> bool {
    let bytes = path.as_bytes();
    let has_drive = bytes.len() > 1 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    !path.is_empty()
        && js::len(path) <= 400
        && !path.contains(['\0', '\\'])
        && !path.starts_with(['/', '~'])
        && !has_drive
        && !path.split('/').any(|segment| leads_up(segment) || is_git_dir(segment))
}

/// `..` as Windows reads it, which drops spaces and dots at the end.
fn leads_up(segment: &str) -> bool {
    segment.starts_with("..") && segment.trim_end_matches(['.', ' ']).is_empty()
}

/// `.git` in the spellings that Windows and macOS take for it: `.git `, `git~1`, `.git::$INDEX_ALLOCATION`, or with a
/// character in it that has no width.
fn is_git_dir(segment: &str) -> bool {
    let has_width = |c: &char| !matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}');
    let name: String = segment.split(':').next().unwrap_or_default().chars().filter(has_width).collect();
    let name = name.trim_end_matches(['.', ' ']);
    name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case("git~1")
}

/// Whether what is written to `path` lands below `root`, also when a folder on the way or the file itself is a link. For
/// [`super::ports::Files::stays_inside`].
pub fn stays_inside(root: &Path, path: &str) -> bool {
    let Ok(root) = paths::real(root) else { return false };
    if !is_safe(path) {
        return false;
    }
    let mut at = root.clone();
    for segment in path.split('/') {
        at.push(segment);
        match std::fs::symlink_metadata(&at) {
            // Nothing below something that does not exist can be a link.
            Err(error) if error.kind() == ErrorKind::NotFound => return true,
            Ok(found) if !found.is_symlink() => {}
            // A link to nowhere creates its target when it is written, so it is refused too.
            _ => match paths::real(&at) {
                Ok(target) if target.starts_with(&root) => at = target,
                _ => return false,
            },
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use knox_util::testing::TempDir;

    #[test]
    fn only_paths_below_the_workspace_are_safe() {
        for path in ["src/a.ts", "a", ".github/workflows/x.yml", ".gitignore", "a/./b", "..a", "docs/12:30.md", &"a".repeat(400)] {
            assert!(is_safe(path), "{path}");
        }
        for path in ["", "../secret", "/etc/passwd", "~/x", "C:/x", "a/../../b", "a\\b", "a\0b", &"a".repeat(401)] {
            assert!(!is_safe(path), "{path}");
        }
        for path in [
            ".git/hooks/pre-commit",
            "sub/.GIT/config",
            ".git./config",
            "git~1/config",
            ".git::$INDEX_ALLOCATION/config",
            ".g\u{200c}it/config",
            "a/.. /b",
            "...",
        ] {
            assert!(!is_safe(path), "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_cannot_lead_out() {
        use std::os::unix::fs::symlink;
        let (workspace, outside) = (TempDir::new("recipe-root"), TempDir::new("recipe-outside"));
        let root = workspace.path();
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::write(outside.path().join("secret"), "x").unwrap();
        symlink(outside.path(), root.join("out")).unwrap();
        symlink(outside.path().join("secret"), root.join("file")).unwrap();
        symlink(outside.path().join("new"), root.join("dangling")).unwrap();
        symlink("deep", root.join("src/link")).unwrap();
        symlink("../../..", root.join("src/deep/up")).unwrap();
        for path in ["src/a.ts", "src/deep/new/a.ts", "src/link/a.ts", "new/folder/a.ts"] {
            assert!(stays_inside(root, path), "{path}");
        }
        for path in ["out/a.ts", "out", "file", "dangling", "src/link/up/a.ts", "../a.ts"] {
            assert!(!stays_inside(root, path), "{path}");
        }
        assert!(!stays_inside(&root.join("missing"), "a.ts"));
    }
}
