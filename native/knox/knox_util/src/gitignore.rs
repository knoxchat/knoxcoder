// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Gitignore rules as the npm package `ignore` 7.0.18 reads them, which 2.x uses. A tree must have the same files whether
//! 2.x or this version captured it, so `knox_checkpoints` compares the results with that package in `tests/ignore.rs`.
//!
//! Each line becomes a regular expression. `regex` finds all rules that match in one pass; the last one decides.

use regex::{RegexSet, RegexSetBuilder};

/// Rules of one set. More would make the automaton of the set too large for its cache.
const SET_SIZE: usize = 128;

#[derive(Default)]
pub struct Gitignore {
    rules: Vec<Rule>,
    /// Rules without an inner slash: they only see the last part of a path, as in Git.
    names: Sets,
    paths: Sets,
}

struct Rule {
    source: String,
    negative: bool,
    name_only: bool,
}

/// Rules in groups, with their indices in [`Gitignore::rules`].
#[derive(Default)]
struct Sets(Vec<(RegexSet, Vec<usize>)>);

impl Sets {
    fn new(rules: &[Rule], name_only: bool, case_insensitive: bool) -> Result<Self, regex::Error> {
        let indices: Vec<usize> = (0..rules.len()).filter(|index| rules[*index].name_only == name_only).collect();
        let sets = indices.chunks(SET_SIZE).map(|indices| {
            let sources = indices.iter().map(|index| &rules[*index].source);
            let set = RegexSetBuilder::new(sources).case_insensitive(case_insensitive).size_limit(1 << 28).dfa_size_limit(1 << 24).build()?;
            Ok((set, indices.to_vec()))
        });
        sets.collect::<Result<_, _>>().map(Self)
    }

    /// The last rule that matches.
    fn last(&self, text: &str) -> Option<usize> {
        self.0.iter().rev().find_map(|(set, indices)| set.matches(text).iter().next_back().map(|at| indices[at]))
    }
}

impl Gitignore {
    /// The rules of all `texts`, in this order; each is a file or a list of lines.
    pub fn new<'a>(texts: impl IntoIterator<Item = &'a str>) -> Result<Self, regex::Error> {
        Self::of(texts, true)
    }

    /// The same for names that differ by their case (`ignorecase: false`).
    pub fn case_sensitive<'a>(texts: impl IntoIterator<Item = &'a str>) -> Result<Self, regex::Error> {
        Self::of(texts, false)
    }

    fn of<'a>(texts: impl IntoIterator<Item = &'a str>, case_insensitive: bool) -> Result<Self, regex::Error> {
        let mut rules = Vec::new();
        for text in texts {
            let text = text.strip_prefix('\u{feff}').unwrap_or(text);
            rules.extend(text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).filter_map(Rule::parse));
        }
        Ok(Self { names: Sets::new(&rules, true, case_insensitive)?, paths: Sets::new(&rules, false, case_insensitive)?, rules })
    }

    /// Whether the rules exclude `path` itself, not looking at the folders above it. A folder ends with a slash.
    pub fn excludes(&self, path: &str) -> bool {
        self.verdict(path) == Some(true)
    }

    /// What the last rule that matches `path` itself says: `true` excludes it, `false` includes it again. `None`: no rule is about it.
    pub fn verdict(&self, path: &str) -> Option<bool> {
        let name = path.trim_end_matches('/').rfind('/').map_or(path, |at| &path[at + 1..]);
        self.names.last(name).max(self.paths.last(path)).map(|rule| !self.rules[rule].negative)
    }

    /// Whether `path` or a folder above it is excluded: nothing in an excluded folder can be included again.
    pub fn ignores(&self, path: &str) -> bool {
        let folders = path.match_indices('/').map(|(at, _)| &path[..=at]).filter(|folder| folder.len() < path.len());
        folders.chain([path]).any(|path| self.excludes(path))
    }
}

/// Whether rules can speak about `path`. The npm package throws on one that is empty or leaves its folder.
pub fn is_relative(path: &str) -> bool {
    !matches!(path, "" | "." | "..") && !["/", "./", "../"].iter().any(|start| path.starts_with(start))
}

/// A part of a pattern.
enum Piece {
    Slash,
    Stars(usize),
    /// A regular expression for one character.
    One(String),
    /// `\/`: a slash that is no separator for `**`.
    QuotedSlash,
    /// Git gives up on the pattern: it matches nothing.
    Never,
}

impl Rule {
    fn parse(line: &str) -> Option<Self> {
        if line.starts_with('#') {
            return None;
        }
        let (negative, body) = line.strip_prefix('!').map_or((false, line), |body| (true, body));
        let trimmed = body.trim_end_matches(' ');
        let ends_quoted = |text: &str| text.bytes().rev().take_while(|byte| *byte == b'\\').count() % 2 == 1;
        // `a\ ` ends with a quoted space.
        let body = if trimmed.len() < body.len() && ends_quoted(trimmed) { format!("{} ", &trimmed[..trimmed.len() - 1]) } else { trimmed.into() };
        if body.is_empty() || ends_quoted(&body) {
            return None;
        }
        let mut body = body.as_str();
        for quoted in ["\\!", "\\#"] {
            if body.starts_with(quoted) {
                body = &body[1..];
            }
        }
        let name_only = body.find('/').is_none_or(|at| at == body.len() - 1);
        // `/**` is `**`.
        if body.len() > 2 && body.starts_with('/') && body[1..].bytes().all(|byte| byte == b'*') {
            body = "**";
        }
        Some(Self { source: translate(body), negative, name_only })
    }
}

/// The regular expression of a pattern.
fn translate(body: &str) -> String {
    let pieces = pieces(body);
    let mut rest = pieces.as_slice();
    let mut out = String::from("^");
    let anchored = matches!(rest, [Piece::Slash, ..]);
    if anchored {
        rest = &rest[1..];
    }
    let any_folder = matches!(rest, [Piece::Stars(2..), Piece::Slash, ..]);
    while let [Piece::Stars(2..), Piece::Slash, more @ ..] = rest {
        rest = more;
    }
    // A pattern without an inner slash is only compared with the last part of a path, so it starts at the start too.
    if any_folder {
        out = "(?:^|/)".into();
    }
    let mut after_slash = false;
    while let Some((piece, more)) = rest.split_first() {
        let was_after_slash = std::mem::replace(&mut after_slash, matches!(piece, Piece::Slash | Piece::QuotedSlash));
        match (piece, more) {
            // Everything in the folder, but not the folder.
            (Piece::Slash, [Piece::Stars(2..)]) => return out + "/(?s:.)",
            (Piece::Slash, [Piece::Stars(2..), more @ ..]) if matches!(more, [Piece::Slash, ..]) => {
                out.push_str(if more.len() == 1 { "(?:/[^/]+)+" } else { "(?:/[^/]+)*" });
                rest = more;
                continue;
            }
            (Piece::Slash, []) => return out + "/$",
            (Piece::Slash | Piece::QuotedSlash, _) => out.push('/'),
            (Piece::Stars(1), []) if was_after_slash => out.push_str("[^/]+"),
            (Piece::Stars(_), _) => out.push_str("[^/]*"),
            (Piece::One(source), _) => out.push_str(source),
            (Piece::Never, _) => out.push_str(r"[^\s\S]"),
        }
        rest = more;
    }
    out + "/?$"
}

fn pieces(body: &str) -> Vec<Piece> {
    let chars: Vec<char> = body.chars().collect();
    let one = |c: char| Piece::One(regex::escape(c.encode_utf8(&mut [0; 4])));
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(&c) = chars.get(at) {
        at += 1;
        match c {
            '/' => out.push(Piece::Slash),
            '*' => match out.last_mut() {
                Some(Piece::Stars(count)) => *count += 1,
                _ => out.push(Piece::Stars(1)),
            },
            '?' => out.push(Piece::One("[^/]".into())),
            '\\' => {
                out.push(match chars.get(at) {
                    Some('/') if at + 1 == chars.len() => Piece::Never,
                    Some('/') => Piece::QuotedSlash,
                    Some(quoted) => one(*quoted),
                    None => Piece::Never,
                });
                at += 1;
            }
            '[' => match class(&chars, at) {
                Some((source, end)) => {
                    out.push(Piece::One(source));
                    at = end;
                }
                None => {
                    out.push(Piece::Never);
                    break;
                }
            },
            c => out.push(one(c)),
        }
    }
    out
}

/// The bracket expression after the `[` before `at`, and where it ends, by the rules of Git's `wildmatch.c`: a `]` in the
/// first place is a member, and an unterminated expression matches nothing. It never matches a slash.
fn class(chars: &[char], mut at: usize) -> Option<(String, usize)> {
    let member = |c: char| format!("\\x{{{:x}}}", u32::from(c));
    let negated = matches!(chars.get(at), Some('!' | '^'));
    at += usize::from(negated);
    let mut body = String::new();
    // What a `-` could start a range from.
    let mut previous = None;
    loop {
        match *chars.get(at)? {
            '\\' => {
                at += 1;
                let c = *chars.get(at)?;
                body.push_str(&member(c));
                previous = Some(c);
            }
            '-' if previous.is_some() && chars.get(at + 1).is_some_and(|next| *next != ']') => {
                at += 1;
                if chars[at] == '\\' {
                    at += 1;
                }
                let to = *chars.get(at)?;
                // A range the wrong way round is only its first character.
                if previous.take()? <= to {
                    body.push_str(&format!("-{}", member(to)));
                }
            }
            '[' if chars.get(at + 1) == Some(&':') => {
                let name = at + 2;
                let end = name + chars.get(name..)?.iter().position(|c| *c == ']')?;
                if end > name && chars[end - 1] == ':' {
                    body.push_str(posix(&chars[name..end - 1].iter().collect::<String>())?);
                    previous = None;
                    at = end;
                } else {
                    body.push_str(&member('['));
                    previous = Some('[');
                }
            }
            c => {
                body.push_str(&member(c));
                previous = Some(c);
            }
        }
        at += 1;
        if chars.get(at) == Some(&']') {
            let source = if negated { format!("[^/{body}]") } else { format!("[[{body}]&&[^/]]") };
            return Some((source, at + 1));
        }
    }
}

/// The members of `[:name:]` in Git, which only knows ASCII.
fn posix(name: &str) -> Option<&'static str> {
    Some(match name {
        "alnum" => "0-9A-Za-z",
        "alpha" => "A-Za-z",
        "blank" => r" \t",
        "cntrl" => r"\x00-\x1f\x7f",
        "digit" => "0-9",
        "graph" => r"!-\.0-\x7e",
        "lower" => "a-z",
        "print" => r" -\.0-\x7e",
        "punct" => r"!-\.:-@\[-`\{-\x7e",
        "space" => r" \t\n\r",
        "upper" => "A-Z",
        "xdigit" => "0-9A-Fa-f",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_rule_about_a_path_decides_and_the_case_can_count() {
        let rules = "*.log\n!keep.log\n/Build/\n";
        let (any, exact) = (Gitignore::new([rules]).unwrap(), Gitignore::case_sensitive([rules]).unwrap());
        for (path, of_any, of_exact) in [
            ("a/b.log", Some(true), Some(true)),
            ("a/keep.log", Some(false), Some(false)),
            ("a/b.LOG", Some(true), None),
            ("build/", Some(true), None),
            ("Build/", Some(true), Some(true)),
            ("a.txt", None, None),
        ] {
            assert_eq!((any.verdict(path), exact.verdict(path)), (of_any, of_exact), "{path}");
            assert_eq!(exact.excludes(path), of_exact == Some(true), "{path}");
        }
    }
}
