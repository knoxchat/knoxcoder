// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Paths as the policy compares them (the path half of `core/tools/toolPolicy.ts`): with `/`, home and `file://`
//! resolved, and symlinks followed when it matters.

use super::glob;
use knox_util::js;
use std::path::{Component, Path, PathBuf};
use std::{env, fs, io};

/// `HOME`, or `USERPROFILE`; empty when neither is set.
pub fn home_dir() -> String {
    ["HOME", "USERPROFILE"].into_iter().filter_map(|name| env::var(name).ok()).find(|home| !home.is_empty()).unwrap_or_default()
}

fn posix(path: &str) -> String {
    path.replace('\\', "/")
}

fn has_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic())
}

fn is_absolute(path: &str) -> bool {
    path.starts_with('/') || has_drive(path)
}

fn join(base: &str, relative: &str) -> String {
    match (base, relative) {
        ("", relative) => relative.to_string(),
        (base, "") => base.to_string(),
        (base, relative) => format!("{}/{}", posix(base).trim_end_matches('/'), posix(relative).trim_start_matches('/')),
    }
}

/// Resolves `.` and `..` in the text. `/..` is `/`; TypeScript kept `/../x`, which no pattern matched.
pub fn normalize(path: &str) -> String {
    let path = posix(path);
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => drop(parts.pop()),
            ".." if absolute => {}
            _ => parts.push(part),
        }
    }
    format!("{}{}", if absolute { "/" } else { "" }, parts.join("/"))
}

fn expand_home(path: &str, home: &str) -> String {
    match path.strip_prefix('~') {
        Some("") if !home.is_empty() => home.to_string(),
        Some(rest) if !home.is_empty() && rest.starts_with(['/', '\\']) => join(home, &rest[1..]),
        _ => path.to_string(),
    }
}

/// The path of a `file://` URI; other text stays.
fn without_scheme(path: &str) -> String {
    let Some(rest) = path.strip_prefix("file://") else { return path.to_string() };
    let local = rest.strip_prefix('/').filter(|path| matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())).unwrap_or(rest);
    js::decode_uri_component(local).unwrap_or_else(|| rest.to_string())
}

/// A workspace folder as a plain path without a slash at the end.
fn root(dir: &str, home: &str) -> String {
    normalize(&without_scheme(&expand_home(dir, home))).trim_end_matches('/').to_string()
}

fn is_inside(path: &str, root: &str) -> bool {
    path.strip_prefix(root).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicyPath {
    /// The path in its workspace folder, or as it was given when it is in none.
    pub relative: String,
    pub absolute: String,
}

/// `normalizePolicyPath`.
pub fn resolve(raw: &str, workspace_dirs: &[String], home: &str) -> PolicyPath {
    let path = expand_home(&without_scheme(js::trim(raw)), home);
    let absolute = match workspace_dirs.first() {
        Some(dir) if !is_absolute(&path) && !dir.is_empty() => normalize(&join(&without_scheme(dir), &path)),
        _ => normalize(&path),
    };
    for dir in workspace_dirs {
        let root = root(dir, home);
        if absolute == root {
            return PolicyPath { relative: ".".into(), absolute };
        }
        if is_inside(&absolute, &root) {
            return PolicyPath { relative: absolute[root.len() + 1..].to_string(), absolute };
        }
    }
    PolicyPath { relative: posix(&path).trim_start_matches('/').to_string(), absolute }
}

/// `path.resolve` for an absolute path: `..` is resolved in the text.
fn resolve_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => drop(out.pop()),
            _ => out.push(component),
        }
    }
    out
}

fn real_path_at(path: &Path, depth: u32) -> io::Result<PathBuf> {
    for existing in path.ancestors() {
        let metadata = match fs::symlink_metadata(existing) {
            Ok(metadata) => metadata,
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => continue,
            Err(error) => return Err(error),
        };
        let real = match fs::canonicalize(existing) {
            Ok(real) => real,
            // A write through a dangling link creates its target, so that is the path to judge.
            Err(_) if metadata.is_symlink() && depth < 16 => {
                let target = resolve_lexically(&existing.parent().unwrap_or(existing).join(fs::read_link(existing)?));
                real_path_at(&target, depth + 1).unwrap_or(target)
            }
            Err(error) => return Err(error),
        };
        let rest = path.strip_prefix(existing).unwrap_or(Path::new(""));
        return Ok(if rest.as_os_str().is_empty() { real } else { real.join(rest) });
    }
    Ok(path.to_path_buf())
}

/// Follows the links of the deepest part that exists and adds the rest, so a new file under a linked folder resolves
/// too. A path that cannot be resolved stays as it is.
pub fn real_path_or_self(absolute: &str) -> String {
    let path = Path::new(absolute);
    if !path.is_absolute() {
        return absolute.to_string();
    }
    let Ok(real) = real_path_at(path, 0) else { return absolute.to_string() };
    let real = real.to_string_lossy();
    // Windows' `\\?\C:\x` is `C:\x`.
    real.strip_prefix(r"\\?\").filter(|path| has_drive(path)).unwrap_or(&real).to_string()
}

pub fn is_outside_workspace(raw: &str, workspace_dirs: &[String], home: &str) -> bool {
    if workspace_dirs.is_empty() {
        return false;
    }
    let absolute = resolve(raw, workspace_dirs, home).absolute;
    let roots: Vec<String> = workspace_dirs.iter().map(|dir| root(dir, home)).collect();
    if !roots.iter().any(|root| is_inside(&absolute, root)) {
        return true;
    }
    // Inside by its text, but a link may still lead out.
    let real = posix(&real_path_or_self(&absolute));
    !roots.iter().any(|root| is_inside(&real, posix(&real_path_or_self(root)).trim_end_matches('/')))
}

/// Inside the workspace by its text, and outside by its links.
pub(super) fn escapes_by_link(raw: &str, workspace_dirs: &[String], home: &str) -> bool {
    let absolute = resolve(raw, workspace_dirs, home).absolute;
    workspace_dirs.iter().any(|dir| is_inside(&absolute, &root(dir, home))) && is_outside_workspace(raw, workspace_dirs, home)
}

/// `pathMatchesPolicy`: a glob against the path in the workspace, the absolute path and the path as given.
pub fn matches(raw: &str, pattern: &str, workspace_dirs: &[String], home: &str) -> bool {
    let PolicyPath { relative, absolute } = resolve(raw, workspace_dirs, home);
    let trimmed = js::trim(raw);
    let candidates = [relative, absolute, posix(trimmed), posix(&expand_home(trimmed, home))];
    let expanded = expand_home(pattern, home);
    candidates.iter().any(|path| glob::matches(path, pattern) || glob::matches(path, &expanded))
}
