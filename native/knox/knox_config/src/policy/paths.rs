// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Paths as the policy compares them (the path half of `core/tools/toolPolicy.ts`): with `/`, home and `file://`
//! resolved, and symlinks followed when it matters.
//!
//! Windows gives a file many names: another case, `\` or `/`, `\\?\C:\x`, `x.`, `x::$DATA`, `LONGNA~1`, and `C:x` or `\x` from the current
//! folder. [`normalize`] and [`resolve`] lead them to one, because a rule that misses one of them is no rule.

use super::glob;
use knox_util::paths::{fold_case, real, windows_name, without_verbatim};
use knox_util::redact::is_sensitive_secret_file;
use knox_util::{js, uri};
use std::path::{Component, Path, PathBuf};
use std::{env, fs, io};

const WINDOWS: bool = cfg!(windows);

/// `HOME`, or `USERPROFILE`; empty when neither is set.
pub fn home_dir() -> String {
    ["HOME", "USERPROFILE"].into_iter().filter_map(|name| env::var(name).ok()).find(|home| !home.is_empty()).unwrap_or_default()
}

fn posix(path: &str) -> String {
    path.replace('\\', "/")
}

/// `C:` in front of a path, also of `C:x`.
fn drive(path: &str) -> Option<&str> {
    path.get(..2).filter(|drive| drive.ends_with(':') && drive.starts_with(|c: char| c.is_ascii_alphabetic()))
}

fn has_drive(path: &str) -> bool {
    drive(path).is_some() && path[2..].starts_with(['/', '\\'])
}

fn is_absolute(path: &str) -> bool {
    path.starts_with('/') || has_drive(path) || WINDOWS && (path.starts_with('\\') || drive(path).is_some())
}

/// `//server/share/x`: to look at it signs in on another machine.
fn is_share(path: &str) -> bool {
    WINDOWS && path.starts_with("//")
}

fn join(base: &str, relative: &str) -> String {
    match (base, relative) {
        ("", relative) => relative.to_string(),
        (base, "") => base.to_string(),
        (base, relative) => format!("{}/{}", posix(base).trim_end_matches('/'), posix(relative).trim_start_matches('/')),
    }
}

/// Resolves `.` and `..` in the text. `/..` is `/`; TypeScript kept `/../x`, which no pattern matched. On Windows also the names
/// that mean the same file.
pub fn normalize(path: &str) -> String {
    normalize_in(WINDOWS, path)
}

fn normalize_in(windows: bool, path: &str) -> String {
    let path = posix(path);
    let path = if windows { without_verbatim(&path).map_or(path, |path| posix(&path)) } else { path };
    let (root, rest) = match path.strip_prefix("//").filter(|_| windows) {
        Some(share) => ("//".to_string(), share),
        None if path.starts_with('/') => ("/".to_string(), path.as_str()),
        None => match drive(&path).filter(|_| windows) {
            Some(drive) => (format!("{drive}/"), &path[2..]),
            None => (String::new(), path.as_str()),
        },
    };
    // The server and the share.
    let fixed = if root == "//" { 2 } else { 0 };
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('/') {
        match if windows { windows_name(part) } else { part } {
            "" | "." => {}
            ".." if parts.len() > fixed && parts.last().is_some_and(|last| *last != "..") => drop(parts.pop()),
            ".." if !root.is_empty() => {}
            part => parts.push(part),
        }
    }
    format!("{root}{}", parts.join("/"))
}

/// `C:/x` of `//localhost/C$/x`.
fn without_own_share(path: &str) -> Option<String> {
    let (server, rest) = path.strip_prefix("//")?.split_once('/')?;
    let (share, rest) = rest.split_once('/').unwrap_or((rest, ""));
    let is_own = ["localhost", "127.0.0.1"].contains(&server.to_lowercase().as_str());
    let drive = share.strip_suffix('$').filter(|drive| drive.len() == 1 && drive.starts_with(|c: char| c.is_ascii_alphabetic()))?;
    is_own.then(|| format!("{drive}:/{rest}"))
}

/// An absolute path in one form. Windows takes `\x` and `C:x` from its current folders, and still knows the short names of MS-DOS.
fn normalize_absolute(path: &str) -> String {
    if !WINDOWS {
        return normalize(path);
    }
    let path = without_verbatim(path).unwrap_or_else(|| path.to_string());
    let is_whole = has_drive(&path) || posix(&path).starts_with("//");
    let path = if is_whole { path } else { std::path::absolute(&path).map_or(path, |path| path.to_string_lossy().into_owned()) };
    let path = normalize(&path);
    let path = without_own_share(&path).unwrap_or(path);
    let is_device = path.starts_with("//?/") || path.starts_with("//./");
    if is_device || has_drive(&path) && path.contains('~') { posix(&real_path_or_self(&path)) } else { path }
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
    if WINDOWS {
        return uri::to_path(path).to_string_lossy().into_owned();
    }
    let local = rest.strip_prefix('/').filter(|path| matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())).unwrap_or(rest);
    js::decode_uri_component(local).unwrap_or_else(|| rest.to_string())
}

/// A workspace folder as a plain path without a slash at the end.
fn root(dir: &str, home: &str) -> String {
    normalize_absolute(&without_scheme(&expand_home(dir, home))).trim_end_matches('/').to_string()
}

/// `path` below `root`, empty for `root` itself; `None` when it is elsewhere.
fn below<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    below_in(WINDOWS, path, root)
}

fn below_in<'a>(windows: bool, path: &'a str, root: &str) -> Option<&'a str> {
    let rest = if windows {
        // Letters may change their length with their case.
        let end = path.match_indices('/').nth(root.matches('/').count()).map_or(path.len(), |(at, _)| at);
        (fold_case(&path[..end]) == fold_case(root)).then(|| &path[end..])?
    } else {
        path.strip_prefix(root)?
    };
    if rest.is_empty() { Some(rest) } else { rest.strip_prefix('/') }
}

fn is_inside(path: &str, root: &str) -> bool {
    below(path, root).is_some()
}

/// A file that may hold secrets, by any of its names.
pub(super) fn is_secret(raw: &str, workspace_dirs: &[String], home: &str) -> bool {
    is_sensitive_secret_file(raw) || WINDOWS && is_sensitive_secret_file(&resolve(raw, workspace_dirs, home).absolute)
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
        Some(dir) if !is_absolute(&path) && !dir.is_empty() => normalize_absolute(&join(&without_scheme(dir), &path)),
        _ if is_absolute(&path) => normalize_absolute(&path),
        _ => normalize(&path),
    };
    for dir in workspace_dirs {
        match below(&absolute, &root(dir, home)) {
            Some("") => return PolicyPath { relative: ".".into(), absolute },
            Some(relative) => return PolicyPath { relative: relative.to_string(), absolute },
            None => {}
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
        let real = match real(existing) {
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
    real.to_string_lossy().into_owned()
}

/// Where a path leads by its links, for the rules that no setting can change. A share outside the workspace is not looked at: that signs
/// in on another machine, and nobody has allowed it yet.
pub(super) fn real_target(raw: &str, workspace_dirs: &[String], home: &str) -> String {
    let absolute = resolve(raw, workspace_dirs, home).absolute;
    let is_known = || workspace_dirs.iter().any(|dir| is_inside(&absolute, &root(dir, home)));
    if is_share(&absolute) && !is_known() { absolute } else { real_path_or_self(&absolute) }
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

/// The places of an evaluation behind their links, to compare with [`real_target`]: the home folder or the workspace may be a link itself.
pub(super) struct RealPlaces {
    dirs: Vec<String>,
    home: String,
}

impl RealPlaces {
    pub fn new(workspace_dirs: &[String], home: &str) -> Self {
        Self { dirs: workspace_dirs.iter().map(|dir| real_target(dir, &[], home)).collect(), home: real_path_or_self(home) }
    }

    /// Whether the pattern of a rule fits where the links of a path lead. `real` is of [`real_target`].
    pub fn matches(&self, real: &str, pattern: &str) -> bool {
        matches(real, pattern, &self.dirs, &self.home)
    }
}

/// [`matches`] for a rule that allows. `docs/../src` is in `src` and not in `docs`, whatever its text begins with.
pub(super) fn is_allowed_by(raw: &str, pattern: &str, workspace_dirs: &[String], home: &str) -> bool {
    matches(&resolve(raw, workspace_dirs, home).absolute, pattern, workspace_dirs, home)
}

/// `pathMatchesPolicy`: a glob against the path in the workspace, the absolute path and the path as given.
pub fn matches(raw: &str, pattern: &str, workspace_dirs: &[String], home: &str) -> bool {
    let PolicyPath { relative, absolute } = resolve(raw, workspace_dirs, home);
    let trimmed = js::trim(raw);
    let candidates = [relative, absolute, posix(trimmed), posix(&expand_home(trimmed, home))];
    let expanded = if WINDOWS { expand_home(pattern, &normalize_absolute(home)) } else { expand_home(pattern, home) };
    candidates.iter().any(|path| glob::matches(path, pattern) || glob::matches(path, &expanded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_name_for_all_that_windows_gives_a_file() {
        for (path, normalized) in [
            (r"C:\ws\.\src\..\a.ts", "C:/ws/a.ts"),
            (r"C:\..\..\a", "C:/a"),
            (r"\\?\C:\ws\a", "C:/ws/a"),
            (r"\\server\share\..\..\a", "//server/share/a"),
            (r"\\?\UNC\server\share\a", "//server/share/a"),
            (r"src\a.ts.", "src/a.ts"),
            (r"src \.env::$DATA", "src/.env"),
            (r"..\a", "../a"),
            ("/a//b", "/a/b"),
        ] {
            assert_eq!(normalize_in(true, path), normalized, "{path}");
        }
        assert_eq!(normalize_in(false, "/a:b/c./x "), "/a:b/c./x ");
        assert_eq!(without_own_share("//LocalHost/c$/a/b").as_deref(), Some("c:/a/b"));
        assert_eq!(without_own_share("//server/c$/a"), None);
    }

    #[test]
    fn folders_are_compared_as_the_system_does() {
        for (path, root, rest) in [
            ("C:/Work/ws/a", "c:/work/WS", Some("a")),
            ("C:/work/ws", "c:/work/ws", Some("")),
            ("C:/work/ws2/a", "c:/work/ws", None),
            ("C:/a", "C:", Some("a")),
            ("//s/share/a", "//S/Share", Some("a")),
            // The Kelvin sign is no `k` in a file system.
            ("C:/wor\u{212a}/a", "C:/work", None),
        ] {
            assert_eq!(below_in(true, path, root), rest, "{path}");
        }
        assert_eq!((below_in(false, "/Ws/a", "/ws"), below_in(false, "/ws/a", "/ws")), (None, Some("a")));
    }
}
