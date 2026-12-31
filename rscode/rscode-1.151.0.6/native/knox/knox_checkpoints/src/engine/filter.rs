// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which files the caller wants in a checkpoint (`pathFilter.ts`). A pattern is a file, or a folder with everything below.

use crate::node_path::{NATIVE, Style};

/// Forward slashes and no `./` at the start (`toPosixRelative`).
pub fn posix(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.strip_prefix("./").map(String::from).unwrap_or(path)
}

/// A relative or absolute path as a path in the workspace; `..` when it is elsewhere (`normalizeCapturePath`).
pub fn in_workspace(root: &str, path: &str) -> String {
    let path = knox_util::js::trim(path);
    if NATIVE.is_absolute(path) || Style::Windows.is_absolute(path) && path.contains(':') {
        return NATIVE.below(root, path).unwrap_or_else(|| "..".into());
    }
    posix(path).trim_end_matches('/').into()
}

/// Whether [`in_workspace`] gave a path outside.
pub fn is_outside(path: &str) -> bool {
    path == ".." || path.starts_with("../")
}

fn matches(path: &str, pattern: &str) -> bool {
    if path.is_empty() || pattern.is_empty() || pattern == "." || is_outside(pattern) {
        return false;
    }
    path.strip_prefix(pattern).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureFilter {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

impl CaptureFilter {
    pub fn new<'a>(root: &str, include: impl IntoIterator<Item = &'a String>, exclude: impl IntoIterator<Item = &'a String>) -> Self {
        let include = include.into_iter().map(|path| in_workspace(root, path)).collect();
        let exclude = exclude.into_iter().map(|path| in_workspace(root, path)).collect();
        Self { include, exclude }
    }

    pub fn is_active(&self) -> bool {
        !self.include.is_empty() || !self.exclude.is_empty()
    }

    /// Whether a workspace-relative path is wanted.
    pub fn wants(&self, path: &str) -> bool {
        let path = posix(path);
        let any = |patterns: &[String]| patterns.iter().any(|pattern| matches(&path, pattern));
        (self.include.is_empty() || any(&self.include)) && !any(&self.exclude)
    }

    /// Whether the path itself is included, not only its folder: then the ignore rules do not count.
    pub fn names(&self, path: &str) -> bool {
        let path = posix(path);
        self.include.contains(&path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "/tmp/proj";

    fn list(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| (*path).into()).collect()
    }

    fn filter(include: &[&str], exclude: &[&str]) -> CaptureFilter {
        CaptureFilter::new(ROOT, &list(include), &list(exclude))
    }

    #[test]
    fn a_pattern_is_a_file_or_a_folder() {
        for (path, pattern, wanted) in [
            ("a.ts", "a.ts", true),
            ("b.ts", "a.ts", false),
            ("src/a.ts", "src", true),
            ("src/a.ts", "src/", true),
            ("srcfoo.ts", "src", false),
            ("src/a.ts", "/tmp/proj/src/a.ts", true),
            ("src\\a.ts", "src/a.ts", true),
            ("a.ts", "/tmp/other", false),
            ("a.ts", ".", false),
            ("a.ts", " ", false),
        ] {
            assert_eq!(filter(&[pattern], &[]).wants(path), wanted, "{path} {pattern}");
        }
        for (path, normalized) in
            [("/tmp/proj/src/a.ts", "src/a.ts"), ("./src/", "src"), (" b.ts ", "b.ts"), ("/tmp/projx/a", ".."), ("../a", "../a"), ("C:\\x\\a", "..")]
        {
            assert_eq!(in_workspace(ROOT, path), normalized, "{path}");
        }
    }

    #[test]
    fn includes_come_before_excludes() {
        assert!(filter(&["a.ts"], &[]).wants("a.ts") && !filter(&["a.ts"], &[]).wants("b.ts"));
        assert!(!filter(&[], &["src"]).wants("src/a.ts") && filter(&[], &["src"]).wants("a.ts"));
        let both = filter(&["a.ts", "b.ts"], &["b.ts"]);
        assert!(both.wants("a.ts") && !both.wants("b.ts"));
        assert!(filter(&["a.ts"], &[]).names("a.ts") && !filter(&["src"], &[]).names("src/a.ts"));
        assert!(filter(&["a.ts"], &[]).is_active() && !CaptureFilter::default().is_active());
    }
}
