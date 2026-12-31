// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Globs for workspace files (`core/tools/globMatch.ts`) and for shell commands. Not a full minimatch: `*`, `?` and `**`.
//!
//! A pattern is matched by following every state at once, so the time is bounded for any pattern and any text.

use knox_util::js;
use knox_util::paths::IGNORES_CASE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token {
    Unit(u16),
    /// One unit that is not `/`.
    One,
    /// Any units that are not `/`.
    Segment,
    /// Any units of one line.
    Any,
    /// `**/`: nothing, or folders.
    Folders,
    /// One unit of the line (`?` in a command).
    OneOfLine,
}

const SLASH: u16 = b'/' as u16;

/// JavaScript's `.`.
fn in_line(unit: u16) -> bool {
    !matches!(unit, 0x0A | 0x0D | 0x2028 | 0x2029)
}

/// A compiled pattern (`globToRegExp`). It matches UTF-16 units, as JavaScript does.
#[derive(Clone, Debug)]
pub struct Glob {
    tokens: Vec<Token>,
    ignore_case: bool,
}

/// Bare file names (`*.ts`) match at any depth.
pub fn normalize(pattern: &str) -> String {
    let trimmed = js::trim(pattern).replace('\\', "/");
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains("**") { trimmed } else { format!("**/{trimmed}") }
}

impl Glob {
    pub fn new(pattern: &str) -> Self {
        let units: Vec<u16> = normalize(pattern).encode_utf16().collect();
        let star = u16::from(b'*');
        let mut tokens = Vec::with_capacity(units.len());
        let mut rest = units.as_slice();
        loop {
            let (token, length) = match rest {
                [] => break,
                [a, b, SLASH, ..] if *a == star && *b == star => (Token::Folders, 3),
                [a, b, ..] if *a == star && *b == star => (Token::Any, 2),
                [a, ..] if *a == star => (Token::Segment, 1),
                [a, ..] if *a == u16::from(b'?') => (Token::One, 1),
                [unit, ..] => (Token::Unit(*unit), 1),
            };
            tokens.push(token);
            rest = &rest[length..];
        }
        Self { tokens, ignore_case: false }
    }

    /// The pattern of a rule about paths: where the system does not tell `Src` from `src`, a rule does not either.
    pub fn rule(pattern: &str) -> Self {
        Self::new(pattern).in_any_case(IGNORES_CASE)
    }

    fn in_any_case(mut self, ignore_case: bool) -> Self {
        if ignore_case {
            for token in &mut self.tokens {
                if let Token::Unit(unit) = token {
                    *unit = fold(*unit);
                }
            }
        }
        self.ignore_case = ignore_case;
        self
    }

    /// `git *`: `*` matches anything and `?` one character, in any case, with white space collapsed.
    pub fn command(pattern: &str) -> Self {
        let token = |unit: u16| match u8::try_from(unit) {
            Ok(b'*') => Token::Any,
            Ok(b'?') => Token::OneOfLine,
            _ => Token::Unit(fold(unit)),
        };
        Self { tokens: collapse_spaces(pattern).encode_utf16().map(token).collect(), ignore_case: true }
    }

    pub fn is_match(&self, text: &str) -> bool {
        let last = self.tokens.len();
        // `active[i]`: the text so far matches the first `i` tokens. `inside[i]`: the folders of token `i` have begun.
        let mut active = vec![false; last + 1];
        let mut inside = vec![false; last];
        let mut next = active.clone();
        active[0] = true;
        self.skip_optional(&mut active);
        for unit in text.encode_utf16() {
            let unit = if self.ignore_case { fold(unit) } else { unit };
            next.fill(false);
            for (at, token) in self.tokens.iter().enumerate() {
                match token {
                    Token::Folders => {
                        let here = active[at] || inside[at];
                        next[at + 1] |= here && unit == SLASH;
                        inside[at] = here && in_line(unit);
                    }
                    _ if !active[at] => {}
                    Token::Unit(expected) => next[at + 1] |= unit == *expected,
                    Token::One => next[at + 1] |= unit != SLASH,
                    Token::OneOfLine => next[at + 1] |= in_line(unit),
                    Token::Segment => next[at] |= unit != SLASH,
                    Token::Any => next[at] |= in_line(unit),
                }
            }
            std::mem::swap(&mut active, &mut next);
            self.skip_optional(&mut active);
            if !active.contains(&true) && !inside.contains(&true) {
                return false;
            }
        }
        active[last]
    }

    fn skip_optional(&self, active: &mut [bool]) {
        for (at, token) in self.tokens.iter().enumerate() {
            if active[at] && matches!(token, Token::Segment | Token::Any | Token::Folders) {
                active[at + 1] = true;
            }
        }
    }
}

/// The case folding of `/i` without `u`: a letter outside ASCII never equals one inside.
fn fold(unit: u16) -> u16 {
    let Some(c) = char::from_u32(u32::from(unit)) else { return unit };
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(upper), None) if unit < 128 || !upper.is_ascii() => u16::try_from(u32::from(upper)).unwrap_or(unit),
        _ => unit,
    }
}

fn collapse_spaces(text: &str) -> String {
    text.split(js::is_space).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Matches the path, or its last part.
pub fn matches(relative_path: &str, pattern: &str) -> bool {
    let path = relative_path.replace('\\', "/");
    let glob = Glob::rule(pattern);
    glob.is_match(&path) || glob.is_match(path.rsplit('/').next().unwrap_or(&path))
}

/// `matchCommandPattern`.
pub fn matches_command(command: &str, pattern: &str) -> bool {
    Glob::command(pattern).is_match(&collapse_spaces(command))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_names_match_at_any_depth() {
        for (pattern, normalized) in [("*.ts", "**/*.ts"), ("README.md", "**/README.md"), ("src/**/*.ts", "src/**/*.ts"), ("**/*.tsx", "**/*.tsx"), (" ", "")] {
            assert_eq!(normalize(pattern), normalized);
        }
    }

    #[test]
    fn paths() {
        for (path, pattern, matched) in [
            ("a.ts", "**/*.ts", true),
            ("src/a.ts", "**/*.ts", true),
            ("src/foo/a.ts", "**/*.ts", true),
            ("src/a.js", "**/*.ts", false),
            ("src/a.tsx", "src/**/*.tsx", true),
            ("src/components/B.tsx", "src/**/*.tsx", true),
            ("lib/a.tsx", "src/**/*.tsx", false),
            ("package.json", "*.json", true),
            ("src/tsconfig.json", "*.json", true),
            ("file1.ts", "file?.ts", true),
            ("file12.ts", "file?.ts", false),
            ("a\\b\\c.rs", "a/**", true),
            ("ab", "a**b", true),
            ("a/x/b", "a/**/b", true),
            ("a/b", "a/**/b", true),
            ("ab", "a/**/b", false),
            ("a+b(1).ts", "a+b(1).ts", true),
            ("", "**", true),
        ] {
            assert_eq!(matches(path, pattern), matched, "{path} {pattern}");
        }
    }

    #[test]
    fn commands() {
        for (command, pattern, matched) in [
            ("git status", "git *", true),
            ("npm test --watch", "npm test*", true),
            ("npm install", "npm test*", false),
            ("  GIT \t push ", "git push", true),
            ("rm -rf /", "RM  -RF *", true),
            ("a\nb", "a?b", true),
        ] {
            assert_eq!(matches_command(command, pattern), matched, "{command} {pattern}");
        }
    }

    #[test]
    fn hostile_patterns_are_quick() {
        let start = std::time::Instant::now();
        assert!(!matches(&"a/".repeat(2000), &format!("{}b", "**/".repeat(200))));
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }
}
