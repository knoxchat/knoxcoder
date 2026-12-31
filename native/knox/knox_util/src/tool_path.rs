// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Cleans the file paths models put in tool arguments (`core/util/toolFilePath.ts`, and the GUI's copy of it).
//!
//! Common junk: Markdown quotes, a `>` left over from tool-call markup, `@` and `#` chips of the composer, `filepath=`
//! prefixes, and `:line` or `#L` from grep and the compiler.

use crate::js;

/// A constant pattern in JavaScript's syntax, compiled once.
macro_rules! re {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| js::regex($pattern));
        &*PATTERN
    }};
}

/// Tool arguments that are paths, not search queries or commands.
pub const PATH_ARGS: &[&str] = &[
    "filepath",
    "file_path",
    "filePath",
    "file",
    "filename",
    "target_file",
    "relativeFilepath",
    "relative_filepath",
    "outputPath",
    "output_path",
    "directory_path",
    "directory",
    "dir",
    "target_directory",
    "working_directory",
    "cwd",
    "path",
];

/// Tool arguments that are globs: wrappers go, but `*` is never junk.
pub const GLOB_ARGS: &[&str] = &["fileGlob", "excludeGlob", "glob", "include", "include_glob", "exclude", "exclude_glob"];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolFilePath {
    pub filepath: String,
    pub start_line: Option<u32>,
    pub end_line: Option<u32>,
}

fn is_uri(text: &str) -> bool {
    re!(r"^[a-zA-Z][a-zA-Z0-9+.-]*:\/\/").is_match(text)
}

fn looks_like_path(text: &str) -> bool {
    let text = js::trim(text);
    if text.is_empty() || js::len(text) > 512 || text.contains(['=', '<', '>']) {
        return false;
    }
    if text.contains(js::is_space) && !re!(r"^[A-Za-z]:[\\/]").is_match(text) {
        return false;
    }
    text.contains(['\\', '/']) || re!(r"\.[A-Za-z0-9]{1,8}$").is_match(text)
}

fn unwrap_once(text: &str) -> &str {
    for (open, close) in [('"', '"'), ('\'', '\''), ('`', '`'), ('\u{201c}', '\u{201d}'), ('\u{2018}', '\u{2019}')] {
        if let Some(inner) = text.strip_prefix(open).and_then(|rest| rest.strip_suffix(close)).filter(|inner| !inner.is_empty()) {
            return js::trim(inner);
        }
    }
    // Links, images, <...>, **...** and __...__, each only around something like a path.
    for (pattern, groups) in [
        (re!(r"^\[([^\]]*)\]\(([^)]+)\)$"), &[2, 1][..]),
        (re!(r"^!\[([^\]]*)\]\(([^)]+)\)$"), &[2]),
        (re!(r"^<([^<>]+)>$"), &[1]),
        (re!(r"^\*{1,2}([^*]+)\*{1,2}$"), &[1]),
        (re!(r"^_{1,2}([^_]+)_{1,2}$"), &[1]),
    ] {
        let inner = pattern.captures(text).and_then(|found| groups.iter().filter_map(|group| found.get(*group)).find(|inner| looks_like_path(inner.as_str())));
        if let Some(inner) = inner {
            return inner.as_str();
        }
    }
    match text.strip_prefix('|').and_then(|rest| rest.strip_suffix('|')) {
        Some(cell) if !cell.is_empty() => js::trim(cell),
        _ => text,
    }
}

fn strip_leading_junk(text: &str) -> &str {
    let escaped = re!(r"(?i)^(?:&gt;)*(?:&lt;)*").find(text).map_or(0, |junk| junk.end());
    let mut text = text[escaped..].trim_start_matches(['>', '|']);
    if !re!(r"(?i)^#+L?\d+").is_match(text) {
        text = text.trim_start_matches('#');
    }
    // `@types/node` stays.
    if let Some(chip) = text.strip_prefix('@')
        && (chip.starts_with(['/', '.']) || re!(r"^\.?[\w.-]+\.[A-Za-z0-9]{1,8}$").is_match(chip))
    {
        text = chip;
    }
    js::trim(text)
}

fn strip_location(text: &str) -> ToolFilePath {
    let is_path = (!is_uri(text) || re!(r"(?i)^file:").is_match(text)) && !text.contains(['*', '?', '[', ']']);
    let drive = if re!(r"^[A-Za-z]:[\\/]").is_match(text) { 2 } else { 0 };
    let found = [
        re!(r"^(.*\.[A-Za-z0-9]{1,8}):(\d+)-(\d+)$"),
        re!(r"^(.*\.[A-Za-z0-9]{1,8}):(\d+)(?::\d+)?$"),
        re!(r"(?i)^(.*\.[A-Za-z0-9]{1,8})#L?(\d+)(?:-L?(\d+))?$"),
        re!(r"(?i)^(.*\.[A-Za-z0-9]{1,8})\s*\((?:lines?\s*)?(\d+)(?:\s*[-–]\s*(\d+))?\)$"),
    ]
    .into_iter()
    .filter(|_| is_path)
    .find_map(|pattern| pattern.captures(&text[drive..]));
    let Some(found) = found else { return ToolFilePath { filepath: text.to_string(), ..Default::default() } };
    let line = |group| found.get(group).map(|digits| digits.as_str().parse().unwrap_or(u32::MAX));
    ToolFilePath { filepath: format!("{}{}", &text[..drive], &found[1]), start_line: line(2), end_line: line(3) }
}

/// The path without junk, and the lines of a `:12`, `:10-20`, `#L10-L20` or `(lines 8-12)` after it.
pub fn parse(raw: &str) -> ToolFilePath {
    let text = raw.replace(['\u{200b}', '\u{200c}', '\u{200d}', '\u{feff}'], "").replace('\u{a0}', " ");
    let first_line = text.split('\n').next().unwrap_or_default();
    let mut text = js::trim(first_line).to_string();
    for _ in 0..8 {
        let mut next = unwrap_once(&text);
        if !is_uri(next)
            && let Some(key) = re!(r"(?i)^(?:filepath|file_path|target_file|filename|relative_?filepath|directory_path)\s*[=:]\s*").find(next)
        {
            next = js::trim(&next[key.end()..]);
        }
        let next = strip_leading_junk(next);
        let next = if is_uri(next) { next.to_string() } else { next.replace('\\', "/") };
        let next = js::trim(next.strip_prefix("./").unwrap_or(&next)).to_string();
        if next == text {
            break;
        }
        text = next;
    }
    if !is_uri(&text) && text != "." && text != ".." {
        let stripped = text.trim_end_matches(['.', ',', ';']);
        if !stripped.is_empty() {
            text.truncate(stripped.len());
        }
    }
    let mut path = strip_location(&text);
    path.filepath = js::trim(path.filepath.strip_prefix("./").unwrap_or(&path.filepath)).to_string();
    path
}

/// `sanitizeToolFilePath`.
pub fn sanitize(raw: &str) -> String {
    parse(raw).filepath
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junk_is_removed() {
        for (raw, path) in [
            (">kernel/src/interrupts.rs", "kernel/src/interrupts.rs"),
            (">> kernel/src/interrupts.rs", "kernel/src/interrupts.rs"),
            ("&gt;kernel/src/interrupts.rs", "kernel/src/interrupts.rs"),
            ("\"src/main.rs\"", "src/main.rs"),
            ("'src/main.rs'", "src/main.rs"),
            ("`src/main.rs`", "src/main.rs"),
            ("\u{201c}src/main.rs\u{201d}", "src/main.rs"),
            ("<src/main.rs>", "src/main.rs"),
            ("[src/main.rs](src/main.rs)", "src/main.rs"),
            ("**src/main.rs**", "src/main.rs"),
            ("|src/main.rs|", "src/main.rs"),
            ("\">kernel/src/interrupts.rs:42\"", "kernel/src/interrupts.rs"),
            ("./src/main.rs", "src/main.rs"),
            ("filepath=src/main.rs", "src/main.rs"),
            ("src/main.rs.", "src/main.rs"),
            ("C:\\w\\a.rs", "C:/w/a.rs"),
            ("file:///tmp/a.rs", "file:///tmp/a.rs"),
            ("@types/node/index.d.ts", "@types/node/index.d.ts"),
            ("@Cargo.toml", "Cargo.toml"),
            ("@./src/main.rs", "src/main.rs"),
            ("kernel/src/interrupts.rs", "kernel/src/interrupts.rs"),
            (".", "."),
            ("..", ".."),
            ("", ""),
            ("a.rs\nb.rs", "a.rs"),
        ] {
            assert_eq!(sanitize(raw), path, "{raw}");
        }
    }

    #[test]
    fn lines_are_read_from_the_end() {
        for (raw, filepath, start_line, end_line) in [
            ("src/main.rs:10", "src/main.rs", Some(10), None),
            ("src/main.rs:10:4", "src/main.rs", Some(10), None),
            ("src/main.rs:10-20", "src/main.rs", Some(10), Some(20)),
            ("src/main.rs#L10-L20", "src/main.rs", Some(10), Some(20)),
            ("src/main.rs (lines 8-12)", "src/main.rs", Some(8), Some(12)),
            ("C:\\w\\a.rs:12", "C:/w/a.rs", Some(12), None),
            (">**/*.rs", "**/*.rs", None, None),
            ("https://x.io/a.rs:10", "https://x.io/a.rs:10", None, None),
        ] {
            assert_eq!(parse(raw), ToolFilePath { filepath: filepath.into(), start_line, end_line }, "{raw}");
        }
    }
}
