// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `path.normalize` and `path.isAbsolute` of Node, for the paths that saved keys and the sandbox depend on.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Posix,
    Windows,
}

/// The style of this system.
pub const NATIVE: Style = if cfg!(windows) { Style::Windows } else { Style::Posix };

impl Style {
    pub fn separator(self) -> char {
        match self {
            Self::Posix => '/',
            Self::Windows => '\\',
        }
    }

    fn is_separator(self, c: char) -> bool {
        c == '/' || (self == Self::Windows && c == '\\')
    }

    pub fn is_absolute(self, path: &str) -> bool {
        let mut chars = path.chars();
        match chars.next() {
            Some(first) if self.is_separator(first) => true,
            Some(first) if self == Self::Windows && first.is_ascii_alphabetic() => {
                chars.next() == Some(':') && chars.next().is_some_and(|c| self.is_separator(c))
            }
            _ => false,
        }
    }

    /// The root of a path as it is written, with its separator: `/`, `C:\`, `\\server\share\`, or empty.
    fn root(self, path: &str) -> (String, &str) {
        if self == Self::Posix {
            return path.strip_prefix('/').map_or((String::new(), path), |rest| ("/".into(), rest));
        }
        let drive = path.split_at_checked(2).filter(|(drive, _)| drive.starts_with(|c: char| c.is_ascii_alphabetic()) && drive.ends_with(':'));
        if let Some((drive, rest)) = drive {
            return match rest.strip_prefix(['/', '\\']) {
                Some(rest) => (format!("{drive}\\"), rest),
                None => (drive.into(), rest),
            };
        }
        let Some(rest) = path.strip_prefix(['/', '\\']) else { return (String::new(), path) };
        if let Some(share) = rest.strip_prefix(['/', '\\']) {
            let mut parts = share.splitn(3, ['/', '\\']);
            if let (Some(server), Some(share)) = (parts.next(), parts.next())
                && !server.is_empty()
                && !share.is_empty()
            {
                return (format!("\\\\{server}\\{share}\\"), parts.next().unwrap_or_default());
            }
        }
        ("\\".into(), rest)
    }

    pub fn normalize(self, path: &str) -> String {
        let (root, rest) = self.root(path);
        let rooted = root.ends_with(['/', '\\']);
        let mut parts: Vec<&str> = Vec::new();
        for part in rest.split(|c| self.is_separator(c)) {
            match part {
                "" | "." => {}
                ".." if parts.last().is_some_and(|last| *last != "..") => {
                    parts.pop();
                }
                ".." if rooted => {}
                part => parts.push(part),
            }
        }
        let separator = self.separator().to_string();
        let mut out = root + &parts.join(&separator);
        if parts.is_empty() && !rooted {
            out.push('.');
        }
        if rest.ends_with(|c| self.is_separator(c)) && !out.ends_with(&separator) {
            out.push_str(&separator);
        }
        out
    }

    /// `path.relative` with `/`, for a path in or below the folder `root`; `None` for one elsewhere.
    pub fn below(self, root: &str, path: &str) -> Option<String> {
        let fold = |path: &str| if self == Self::Windows { path.to_lowercase() } else { path.to_owned() };
        let (root, path) = (self.normalize(root), self.normalize(path));
        let names = |path: &str| path.split(|c| self.is_separator(c)).filter(|name| !name.is_empty()).map(str::to_owned).collect::<Vec<_>>();
        let (above, names) = (names(&root), names(&path));
        let inside = names.len() >= above.len() && above.iter().zip(&names).all(|(a, b)| fold(a) == fold(b));
        inside.then(|| names[above.len()..].join("/"))
    }

    /// Whether a normalized path is nothing but a root.
    pub fn is_root(self, normalized: &str) -> bool {
        let (root, rest) = self.root(normalized);
        !root.is_empty() && rest.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The results are Node's.
    #[test]
    fn paths_are_normalized_like_in_node() {
        for (path, normalized) in
            [("/a//b/./c/../d/", "/a/b/d/"), ("../a/../../b", "../../b"), ("a/..", "."), ("./a", "a"), ("/../..", "/"), ("", "."), ("a\\..\\b", "a\\..\\b")]
        {
            assert_eq!(Style::Posix.normalize(path), normalized, "{path}");
        }
        for (path, normalized) in [
            ("C:/a/../b/", "C:\\b\\"),
            ("src\\..\\..\\x", "..\\x"),
            ("c:x/../../y", "c:..\\y"),
            ("\\\\server\\share\\a\\..\\b", "\\\\server\\share\\b"),
            ("/a/b", "\\a\\b"),
            ("a/..", "."),
        ] {
            assert_eq!(Style::Windows.normalize(path), normalized, "{path}");
        }
        for (style, root, path, below) in [
            (Style::Posix, "/ws/", "/ws/src//a.ts", Some("src/a.ts")),
            (Style::Posix, "/ws", "/ws", Some("")),
            (Style::Posix, "/ws", "/ws2/a.ts", None),
            (Style::Posix, "/ws", "/ws/../a.ts", None),
            (Style::Windows, "c:\\Ws", "C:/ws/Src\\a.ts", Some("Src/a.ts")),
        ] {
            assert_eq!(style.below(root, path).as_deref(), below, "{path}");
        }
        assert!(Style::Posix.is_root("/") && Style::Windows.is_root("C:\\") && !Style::Posix.is_root("/a"));
        assert!(!Style::Posix.is_absolute("C:\\a") && Style::Windows.is_absolute("C:\\a") && !Style::Windows.is_absolute("C:a"));
    }
}
