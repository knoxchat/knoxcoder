// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The output of a long build as the model gets it (HL-09, `formatShellLog.ts`): the errors and the last lines, with the
//! path of the whole log.

use super::diagnostics::format_build_diagnostics;
use super::lines;
use knox_util::js;
use knox_util::log::Logger;

const LOG: Logger = Logger("shell");
pub const SHELL_LOG_TAIL_LINES: usize = 80;

/// Commands that print a line for every file.
pub fn is_verbose_build_command(command: &str) -> bool {
    pattern!(
        r"(?i)(?:^|[\s;|&])(?:make|gmake|ninja|cmake|meson|gcc|g\+\+|clang(?:\+\+)?|ld(?:\.lld)?|qemu-system-[\w-]+|\.\/configure|cargo(?:\s+\+\S+)?\s+(?:check|build|test|clippy|nextest|bench|doc|miri))\b"
    )
    .is_match(command)
}

/// The last `count` lines, without empty ones at the end.
pub fn tail_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = lines(text).collect();
    if lines.len() <= count {
        return text.trim_end_matches('\n').to_string();
    }
    lines[lines.len() - count..].join("\n").trim_end_matches('\n').to_string()
}

fn or_empty(text: String) -> String {
    if text.is_empty() { "(empty)".into() } else { text }
}

/// The body of a tool result for a verbose command.
pub fn compact_shell_body(stdout: &str, stderr: &str, log_path: Option<&str>) -> String {
    let output = [stdout, stderr].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n");
    let log = log_path.map_or_else(|| "(in-memory only; truncated to last 200KB)".to_string(), str::to_string);
    let tail = or_empty(tail_lines(&output, SHELL_LOG_TAIL_LINES));
    format!("{}\nFull log: {log}\n--- last 80 lines ---\n{tail}", format_build_diagnostics(&output))
}

/// What `builtin_await_shell` shows of a job.
#[derive(Clone, Debug, Default)]
pub struct JobOutputFilters {
    pub tail_lines: Option<usize>,
    /// A JavaScript pattern from the model.
    pub grep: Option<String>,
    pub errors_only: bool,
}

/// A JavaScript pattern in the syntax of [`js::translate`]: what only JavaScript allows is spelled out. None: it is not
/// valid, though the crate would take it, like the `g++` that a model looks for.
fn plain_syntax(pattern: &str) -> Option<String> {
    /// What a quantifier would repeat.
    #[derive(PartialEq)]
    enum Before {
        Nothing,
        Atom,
        Quantifier,
        LazyQuantifier,
    }
    let mut out = String::with_capacity(pattern.len());
    let mut before = Before::Nothing;
    let mut in_class = false;
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        let count = pattern!(r"^\d+(?:,\d*)?\}").find(rest);
        if c == '\\' {
            let escaped = rest.chars().next()?;
            rest = &rest[escaped.len_utf8()..];
            before = Before::Atom;
            match escaped {
                'u' if rest.len() >= 4 && rest.bytes().take(4).all(|byte| byte.is_ascii_hexdigit()) => {
                    out.push_str(&format!(r"\x{{{}}}", &rest[..4]));
                    rest = &rest[4..];
                }
                '0' => out.push_str(r"\x00"),
                'b' if in_class => out.push_str(r"\x08"),
                // Spelled out, because `fancy_regex` only has the Unicode ones.
                'b' | 'B' => {
                    out.push_str(if escaped == 'b' { r"(?:(?<=\w)(?!\w)|(?<!\w)(?=\w))" } else { r"(?:(?<=\w)(?=\w)|(?<!\w)(?!\w))" });
                    before = Before::Nothing;
                }
                'd' | 'D' | 'w' | 'W' | 's' | 'S' | 'n' | 'r' | 't' | 'v' | 'f' | 'x' | 'k' | '1'..='9' => out.extend(['\\', escaped]),
                // Any other letter stands for itself.
                _ if escaped.is_alphanumeric() || !escaped.is_ascii() || matches!(escaped, '<' | '>') => out.push(escaped),
                _ => out.extend(['\\', escaped]),
            }
        } else if in_class {
            in_class = c != ']';
            // Two of them would be a difference of classes.
            out.push_str(if c == '-' && rest.starts_with('-') { r"\" } else { "" });
            out.push(c);
        } else if c == '[' {
            before = Before::Atom;
            if let Some(after) = rest.strip_prefix("^]").or_else(|| rest.strip_prefix(']')) {
                out.push_str(if rest.starts_with('^') { r"[\s\S]" } else { r"[^\s\S]" });
                rest = after;
            } else {
                in_class = true;
                out.push(c);
            }
        } else if matches!(c, '*' | '+' | '?') || (c == '{' && count.is_some()) {
            before = match before {
                Before::Atom => Before::Quantifier,
                Before::Quantifier if c == '?' => Before::LazyQuantifier,
                _ => return None,
            };
            let count = count.filter(|_| c == '{').map_or("", |count| count.as_str());
            out.push(c);
            out.push_str(count);
            rest = &rest[count.len()..];
        } else {
            before = if matches!(c, '(' | '|' | '^' | '$') { Before::Nothing } else { Before::Atom };
            out.push_str(if c == '{' { r"\" } else { "" });
            out.push(c);
            if c == '('
                && let Some(after) = rest.strip_prefix('?')
            {
                out.push('?');
                rest = after;
            }
        }
    }
    Some(out)
}

/// The lines that match a JavaScript pattern, look-around included; one that is not valid is searched as text.
pub fn grep_lines(text: &str, pattern: &str) -> String {
    if pattern.is_empty() {
        return text.to_string();
    }
    let regex = plain_syntax(pattern).and_then(|pattern| fancy_regex::Regex::new(&js::translate(&pattern)).ok());
    let matches = |line: &&str| match &regex {
        Some(regex) => regex.is_match(line).unwrap_or_else(|error| {
            LOG.warn(format!("a line is too hard for the pattern of a grep: {error}"));
            false
        }),
        None => line.contains(pattern),
    };
    lines(text).filter(matches).collect::<Vec<_>>().join("\n")
}

/// `text` has been cut at the byte the model asked for already, by [`job_output_since`](crate::jobs::job_output_since).
pub fn apply_job_output_filters(text: &str, filters: &JobOutputFilters) -> String {
    let text = grep_lines(text, filters.grep.as_deref().unwrap_or_default());
    let tail = filters.tail_lines.filter(|count| *count > 0);
    if filters.errors_only {
        let tail = or_empty(tail_lines(&text, tail.unwrap_or(SHELL_LOG_TAIL_LINES)));
        return format!("{}\n--- last lines ---\n{tail}", format_build_diagnostics(&text));
    }
    tail.map_or_else(|| text.clone(), |count| tail_lines(&text, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_emulators_are_verbose() {
        for (command, verbose) in [
            ("make -j8", true),
            ("ninja", true),
            ("gcc -c foo.c", true),
            ("qemu-system-x86_64 -kernel bzImage", true),
            ("./configure --target-list=x86_64-softmmu", true),
            ("cargo check --workspace", true),
            ("cargo test", true),
            ("cargo clippy -- -D warnings", true),
            ("echo hi", false),
            ("npm test", false),
            ("git status", false),
            ("cargo metadata", false),
            ("cargo fmt --check", false),
        ] {
            assert_eq!(is_verbose_build_command(command), verbose, "{command}");
        }
    }

    #[test]
    fn a_long_log_becomes_errors_and_a_tail() {
        let spam = |line: fn(usize) -> String| (0..400).map(line).collect::<Vec<_>>().join("\n");
        let make =
            format!("{}\nfoo.c:12:3: error: implicit declaration of function 'bar'\nmake: *** [foo] Error 1\n", spam(|i| format!("  CC      file{i}.o")));
        let text = compact_shell_body(&make, "", Some("/tmp/.knoxcoder/jobs/sh_1.log"));
        assert!(text.contains("foo.c:12:3") && text.contains("Full log: /tmp/.knoxcoder/jobs/sh_1.log"));
        assert!(!text.contains("file0.o") && text.len() < 8_000);

        let cargo = format!("{}\nerror[E0502]: cannot borrow `x` as mutable\n --> src/borrow.rs:12:9\n", spam(|i| format!("   Compiling crate{i} v0.1.0")));
        let text = compact_shell_body(&cargo, "", None);
        assert!(text.contains("E0502") && text.contains("src/borrow.rs:12:9") && text.contains("Full log: (in-memory only"));
        assert!(!text.contains("crate0 v0.1.0") && text.len() < 8_000);
        assert!(compact_shell_body("", "", None).ends_with("--- last 80 lines ---\n(empty)"));
    }

    #[test]
    fn the_tail_has_the_last_lines() {
        assert_eq!(tail_lines("a\nb\nc", 2), "b\nc");
        assert_eq!(tail_lines("a\nb\nc\n\n", 9), "a\nb\nc");
        assert_eq!(tail_lines("a\r\nb\r\nc\n", 3), "b\nc");
        assert_eq!(tail_lines("", 3), "");
    }

    #[test]
    fn output_is_filtered_with_javascript_patterns() {
        let log = "a.c:1: error: x\na.c:2: warning: y\nfn main() {\npath/to 12\n";
        for (pattern, lines) in [
            (r"error|warning", "a.c:1: error: x\na.c:2: warning: y"),
            (r"^(?!.*warning).*:\d+:", "a.c:1: error: x"),
            (r"(\w)\.c:1", "a.c:1: error: x"),
            (r"main() {", ""),
            (r"main\(\) {", "fn main() {"),
            (r"path\/to\s\d{2}$", "path/to 12"),
            (r"\u0066n[^]main", "fn main() {"),
            (r"\bmain\b", "fn main() {"),
            // Not valid: searched as text.
            (r"main(", "fn main() {"),
            (r"x++", ""),
            ("", log),
        ] {
            assert_eq!(grep_lines(log, pattern), lines, "{pattern}");
        }
        let filters = |tail_lines, grep: Option<&str>, errors_only| JobOutputFilters { tail_lines, grep: grep.map(Into::into), errors_only };
        assert_eq!(apply_job_output_filters(log, &filters(Some(1), Some("a.c"), false)), "a.c:2: warning: y");
        assert_eq!(apply_job_output_filters(log, &filters(Some(0), None, false)), log);
        let errors = apply_job_output_filters("a.c:1:2: error: x\nend", &filters(Some(1), None, true));
        assert_eq!(errors, "Build diagnostics: 1 error(s), 0 warning(s).\na.c:1:2: error: x\n--- last lines ---\nend");
    }
}
