// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Where the text a model wants to replace is in a file, also when it differs in quotes, dashes, spaces or wrapping
//! (`core/tools/fileEditCore.ts`). Lines without a change keep their bytes.

use knox_util::js;
use std::borrow::Cow;
use std::ops::Range;
use unicode_normalization::UnicodeNormalization;

/// Shorter texts are not looked for across line breaks: they would match by chance.
const MIN_WRAPPED_LEN: usize = 12;

/// `text.split(/\r?\n/)`.
pub fn lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if let Some((_, rest)) = lines.split_last_mut() {
        for line in rest {
            *line = line.strip_suffix('\r').unwrap_or(line);
        }
    }
    lines
}

pub fn to_lf(text: &str) -> Cow<'_, str> {
    if text.contains('\r') { Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n")) } else { Cow::Borrowed(text) }
}

/// Every line break becomes CRLF, those that are already stay.
pub fn to_crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// The first line break is CRLF.
pub fn starts_with_crlf(text: &str) -> bool {
    text.find('\n').is_some_and(|at| text[..at].ends_with('\r'))
}

pub fn has_bare_lf(text: &str) -> bool {
    text.match_indices('\n').any(|(at, _)| !text[..at].ends_with('\r'))
}

/// `isCrlfFile`: there are line breaks, and all are CRLF.
pub fn is_crlf(text: &str) -> bool {
    text.contains("\r\n") && !has_bare_lf(text)
}

/// The text as it is matched and written back: without a byte order mark, with LF only.
pub struct Plain<'a> {
    pub text: Cow<'a, str>,
    bom: &'a str,
    crlf: bool,
}

impl<'a> Plain<'a> {
    pub fn new(content: &'a str) -> Self {
        let (bom, text) = content.split_at(if content.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 });
        Self { text: to_lf(text), bom, crlf: starts_with_crlf(text) }
    }

    /// `text` with the mark and the line breaks of the original.
    pub fn restore(&self, text: &str) -> String {
        format!("{}{}", self.bom, if self.crlf { Cow::Owned(text.replace('\n', "\r\n")) } else { Cow::Borrowed(text) })
    }
}

/// `normalizeForFuzzyMatch`: without trailing space, with plain quotes, dashes and spaces. Indentation stays; it is handled apart.
pub fn normalized(text: &str) -> String {
    let compatible: Cow<str> = if text.is_ascii() { Cow::Borrowed(text) } else { Cow::Owned(text.nfkc().collect()) };
    let mut result = String::with_capacity(compatible.len());
    for (index, line) in compatible.split('\n').enumerate() {
        if index > 0 {
            result.push('\n');
        }
        result.extend(line.trim_end_matches(js::is_space).chars().map(plain_char));
    }
    result
}

fn plain_char(c: char) -> char {
    match c {
        '\u{2018}'..='\u{201b}' => '\'',
        '\u{201c}'..='\u{201f}' => '"',
        '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        '\u{a0}' | '\u{2002}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' => ' ',
        c => c,
    }
}

/// `collapseWhitespace`: a text with each run of space as one, and where each byte of it was.
struct Collapsed {
    text: String,
    origins: Vec<usize>,
}

impl Collapsed {
    fn new(text: &str) -> Self {
        let mut collapsed = Self { text: String::with_capacity(text.len()), origins: Vec::with_capacity(text.len()) };
        let mut gap = None;
        for (at, c) in text.char_indices() {
            if js::is_space(c) {
                gap = Some(at);
                continue;
            }
            if let Some(space) = gap.take()
                && !collapsed.text.is_empty()
            {
                collapsed.push(' ', space);
            }
            collapsed.push(plain_char(c), at);
        }
        collapsed
    }

    fn push(&mut self, c: char, at: usize) {
        self.text.push(c);
        self.origins.resize(self.text.len(), at);
    }
}

/// `findAllCollapsedWhitespaceSpans`: where `needle` is in `content` when wrapping and indentation do not count.
pub fn wrapped_spans(content: &str, needle: &str) -> Vec<Range<usize>> {
    let needle = Collapsed::new(needle).text;
    if js::len(&needle) < MIN_WRAPPED_LEN {
        return Vec::new();
    }
    let hay = Collapsed::new(content);
    let end_of_char = |at: usize| at + content[at..].chars().next().map_or(0, char::len_utf8);
    hay.text.match_indices(&needle).map(|(at, found)| hay.origins[at]..end_of_char(hay.origins[at + found.len() - 1])).collect()
}

/// Why edits do not apply (`FileEditMatchError`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mismatch {
    NotFound,
    NotUnique,
    /// The result is the same text.
    NoChange,
    /// The call itself is wrong; the message is for the model.
    Invalid(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    pub text: String,
    pub replaced: usize,
    /// A text matched only after [`normalized`].
    pub loosely: bool,
}

struct Replacement<'a> {
    at: Range<usize>,
    with: &'a str,
    edit: usize,
}

/// `applyEditsAgainstOriginal`: all `(old, new)` pairs are found in the text as it was, so they must not touch each other.
pub fn apply_all(content: &str, edits: &[(&str, &str)], path: &str) -> Result<Applied, Mismatch> {
    let edits: Vec<(Cow<str>, Cow<str>)> = edits.iter().map(|(old, new)| (to_lf(old), to_lf(new))).filter(|(old, new)| old != new).collect();
    if edits.is_empty() {
        return Err(Mismatch::NoChange);
    }
    if let Some(index) = edits.iter().position(|(old, _)| old.is_empty()) {
        let which = if edits.len() == 1 { String::new() } else { format!("edits[{index}].") };
        return Err(Mismatch::Invalid(format!("{which}oldText must not be empty in {path}.")));
    }
    // One loose match makes all of them loose, because they must be places in the same text.
    let loosely = edits.iter().any(|(old, _)| !content.contains(&**old)) && {
        let hay = normalized(content);
        edits.iter().any(|(old, _)| !content.contains(&**old) && find_normalized(&hay, old).is_some())
    };
    let base = if loosely { Cow::Owned(normalized(content)) } else { Cow::Borrowed(content) };
    let mut replacements = Vec::with_capacity(edits.len());
    for (edit, (old, new)) in edits.iter().enumerate() {
        let exact = base.find(&**old).map(|at| (at, old.clone()));
        let (at, needle) = match exact {
            Some(found) => found,
            None if loosely => find_normalized(&base, old).map(|(at, needle)| (at, Cow::Owned(needle))).ok_or(Mismatch::NotFound)?,
            None => return Err(Mismatch::NotFound),
        };
        let end = at + needle.len();
        if base[end..].contains(&*needle) {
            return Err(Mismatch::NotUnique);
        }
        replacements.push(Replacement { at: at..end, with: new, edit });
    }
    replacements.sort_by_key(|replacement| replacement.at.start);
    if let Some(pair) = replacements.windows(2).find(|pair| pair[0].at.end > pair[1].at.start) {
        return Err(Mismatch::Invalid(format!(
            "edits[{}] and edits[{}] overlap in {path}. Merge them into one edit or target disjoint regions.",
            pair[0].edit, pair[1].edit
        )));
    }
    let text = if loosely { overlay(content, &base, &replacements) } else { splice(&base, 0..base.len(), &replacements) };
    if text == content { Err(Mismatch::NoChange) } else { Ok(Applied { text, replaced: replacements.len(), loosely }) }
}

/// A text that is only space is nothing after [`normalized`], which would be everywhere.
fn find_normalized(normalized_hay: &str, needle: &str) -> Option<(usize, String)> {
    let needle = normalized(needle);
    (!needle.is_empty()).then(|| normalized_hay.find(&needle)).flatten().map(|at| (at, needle))
}

/// `base[part]` with the replacements in it.
fn splice(base: &str, part: Range<usize>, replacements: &[Replacement]) -> String {
    let mut result = String::with_capacity(part.len());
    let mut copied = part.start;
    for replacement in replacements {
        result.push_str(&base[copied..replacement.at.start]);
        result.push_str(replacement.with);
        copied = replacement.at.end;
    }
    result.push_str(&base[copied..part.end]);
    result
}

/// `applyReplacementsPreservingUnchangedLines`: the replacements are places in `base`, the normalized text. Lines without one come from
/// `original`, which has the same lines and perhaps a blank one more at the end.
fn overlay(original: &str, base: &str, replacements: &[Replacement]) -> String {
    let original: Vec<&str> = original.split_inclusive('\n').collect();
    let starts: Vec<usize> = std::iter::once(0).chain(base.match_indices('\n').map(|(at, _)| at + 1)).collect();
    let lines_of = |at: &Range<usize>| (starts.partition_point(|start| *start <= at.start) - 1, starts.partition_point(|start| *start < at.end));
    let mut result = String::new();
    let mut copied = 0;
    let mut rest = replacements;
    while let Some(first) = rest.first() {
        let (start, mut end) = lines_of(&first.at);
        let mut count = 1;
        while let Some((next_start, next_end)) = rest.get(count).map(|next| lines_of(&next.at))
            && next_start < end
        {
            end = end.max(next_end);
            count += 1;
        }
        result.extend(original[copied..start].iter().copied());
        result.push_str(&splice(base, starts[start]..starts.get(end).copied().unwrap_or(base.len()), &rest[..count]));
        copied = end;
        rest = &rest[count..];
    }
    result.extend(original.get(copied..).unwrap_or_default().iter().copied());
    result
}

fn squashed(text: &str) -> String {
    text.split(js::is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// `findClosestLines`: up to three lines the first line of `needle` probably meant, with their numbers, so that the model sends the
/// exact text next time.
pub fn closest_lines(content: &str, needle: &str) -> Vec<String> {
    const LIMIT: usize = 3;
    let target = lines(needle).into_iter().map(squashed).find(|line| !line.is_empty()).unwrap_or_default();
    if target.is_empty() {
        return Vec::new();
    }
    let key_len = target.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '"'))).unwrap_or(target.len());
    let key = Some(&target[..key_len]).filter(|key| key.len() >= 3);
    let file = lines(content);
    let (mut containing, mut same_key) = (Vec::new(), Vec::new());
    for (index, line) in file.iter().enumerate() {
        let squashed = squashed(line);
        if squashed.contains(&target) {
            containing.push(format!("{}: {line}", index + 1));
        } else if key.is_some_and(|key| squashed.starts_with(key)) {
            same_key.push(format!("{}: {line}", index + 1));
        }
    }
    containing.append(&mut same_key);
    if !containing.is_empty() {
        containing.truncate(LIMIT);
        return containing;
    }
    let hay = Collapsed::new(content);
    let needle = Collapsed::new(needle).text;
    let words: Vec<&str> = needle.split(' ').filter(|word| !word.is_empty()).collect();
    (3..=words.len().min(12))
        .rev()
        .map(|count| words[..count].join(" "))
        .filter(|probe| js::len(probe) >= MIN_WRAPPED_LEN)
        .find_map(|probe| hay.text.find(&probe))
        .map(|at| {
            let line = content[..hay.origins[at]].matches('\n').count();
            format!("{}: {}", line + 1, file.get(line).copied().unwrap_or_default())
        })
        .into_iter()
        .collect()
}

/// `findLineSequence`: where these lines start in the file. Exact places count first, then those that differ in trailing space, quotes
/// or dashes, then those that differ in indentation.
pub fn line_sequence(hay: &[&str], needle: &[&str]) -> Vec<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return Vec::new();
    }
    let exact = positions(hay, needle);
    if !exact.is_empty() {
        return exact;
    }
    let normal = |lines: &[&str]| lines.iter().map(|line| normalized(line)).collect::<Vec<_>>();
    let (hay, needle) = (normal(hay), normal(needle));
    let loose = positions(&hay, &needle);
    if !loose.is_empty() {
        return loose;
    }
    let trimmed = |lines: &[String]| lines.iter().map(|line| js::trim(line).to_string()).collect::<Vec<_>>();
    let needle = trimmed(&needle);
    if needle.iter().all(String::is_empty) { Vec::new() } else { positions(&trimmed(&hay), &needle) }
}

fn positions<T: PartialEq>(hay: &[T], needle: &[T]) -> Vec<usize> {
    hay.windows(needle.len()).enumerate().filter(|(_, window)| *window == needle).map(|(at, _)| at).collect()
}

/// The space and tabs a line starts with.
pub fn indent(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// The indentation of a model's first line, swapped for the file's in a line of the new text.
pub fn reindent(line: &str, model: &str, file: &str) -> String {
    line.strip_prefix(model).map_or_else(|| line.to_string(), |rest| format!("{file}{rest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_apart_from_each_other_apply_to_the_original() {
        let edits = [("const a = 1;", "const a = 9;"), ("const b = 2;", "const b = 8;")];
        let expected = Applied { text: "const a = 9;\nconst b = 8;\n".into(), replaced: 2, loosely: false };
        assert_eq!(apply_all("const a = 1;\nconst b = 2;\n", &edits, "a.ts"), Ok(expected));
        let overlapping = [("foo bar", "FOO"), ("bar baz", "BAZ")];
        assert!(matches!(apply_all("foo bar baz\n", &overlapping, "a.ts"), Err(Mismatch::Invalid(message)) if message.contains("overlap")));
    }

    #[test]
    fn quotes_and_trailing_space_may_differ() {
        let applied = apply_all("x  \nconst msg = \"hi\";  \ny \u{2014}  \n", &[("const msg = \u{201c}hi\u{201d};", "const msg = \"ok\";")], "a.ts");
        assert_eq!(applied, Ok(Applied { text: "x  \nconst msg = \"ok\";\ny \u{2014}  \n".into(), replaced: 1, loosely: true }));
    }

    /// 2.x failed on a blank last line, and put the text at the start of the file when the old text was only space.
    #[test]
    fn blank_ends_and_blank_texts() {
        let applied = apply_all("say \u{201c}a\u{201d}\n  ", &[("say \"a\"", "b")], "a").unwrap();
        assert_eq!(applied.text, "b\n  ");
        assert_eq!(apply_all("a\n", &[("   ", "b")], "a"), Err(Mismatch::NotFound));
    }

    #[test]
    fn a_line_sequence_tolerates_drift() {
        assert_eq!(line_sequence(&["const b = 2;  "], &["const b = 2;"]), [0]);
        assert_eq!(line_sequence(&["    const b = 2;"], &["  const b = 2;"]), [0]);
        assert_eq!(line_sequence(&["a", "b", "a", "b"], &["a", "b"]), [0, 2]);
        assert_eq!((line_sequence(&["a", ""], &["  ", ""]), line_sequence(&["a"], &[])), (vec![], vec![]));
    }

    #[test]
    fn wrapping_does_not_count() {
        let content =
            "spliced at msgsCopy, then moves it to the head (:509). The volatile plan/serial injects therefore sit inside the same system message that\n";
        let needle =
            "spliced at msgsCopy, then moves it to\nthe head\n(:509). The volatile plan/serial injects therefore sit inside the same system message that";
        assert_eq!(wrapped_spans(content, needle), [0..content.len() - 1]);
        let quoted = "é  “longer  text”";
        assert_eq!(wrapped_spans(&format!("{quoted}  é"), "\"longer text\" "), [4..quoted.len()]);
        assert!(wrapped_spans("short text", "short\ntext").is_empty());
    }

    #[test]
    fn the_closest_line_of_wrapped_text() {
        let content = "The helper is spliced at `msgsCopy.splice(-1, 0, ...)` (`countTokens.ts:440-456`), then moved to the head.\n";
        let closest = closest_lines(content, "spliced at `msgsCopy.splice(-1, 0, ...)` (`countTokens.ts:440-452`), then moves it to");
        assert_eq!(closest, [format!("1: {}", content.trim_end())]);
    }
}
