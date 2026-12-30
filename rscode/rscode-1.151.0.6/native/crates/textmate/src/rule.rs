//! Rules and their compiled scanners, as vscode-textmate's rule.ts builds them from raw grammars.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use onig::{MatchParam, Regex, RegexOptions, Region, SearchOptions, Syntax};

use crate::required::{ByteSet, ascii_bytes, required_sets};

/// Rule ids are indexes into `Rules::rules`; the scanner uses these two for a matched `end` or `while`.
pub const END_RULE_ID: i64 = -1;
pub const WHILE_RULE_ID: i64 = -2;

/// Start and end byte offsets of each group; a group that did not take part is `(usize::MAX, usize::MAX)`,
/// which reads as empty text, as vscode-oniguruma's unsigned -1 offsets do.
pub type Captures = Vec<(usize, usize)>;

pub fn capture_text<'a>(line: &'a str, capture: (usize, usize)) -> &'a str {
    line.get(capture.0..capture.1).unwrap_or("")
}

pub struct Rule {
    name: Option<String>,
    name_is_capturing: bool,
    content_name: Option<String>,
    content_name_is_capturing: bool,
    pub kind: RuleKind,
    /// Some of the rule's patterns were includes that resolved to nothing.
    pub has_missing_patterns: bool,
    pub(crate) cached: RefCell<Option<RegExpSourceList>>,
    pub(crate) cached_while: RefCell<Option<RegExpSourceList>>,
}

pub enum RuleKind {
    Capture { retokenize_with: Option<usize> },
    Match { regex: RegExpSource, captures: Vec<Option<usize>> },
    IncludeOnly { patterns: Vec<usize> },
    BeginEnd { begin: RegExpSource, begin_captures: Vec<Option<usize>>, end: RegExpSource, end_captures: Vec<Option<usize>>, apply_end_pattern_last: bool, patterns: Vec<usize> },
    BeginWhile { begin: RegExpSource, begin_captures: Vec<Option<usize>>, while_: RegExpSource, while_captures: Vec<Option<usize>>, patterns: Vec<usize> },
}

impl Rule {
    pub fn new(name: Option<String>, content_name: Option<String>, kind: RuleKind) -> Rule {
        Rule {
            name_is_capturing: name.as_deref().is_some_and(has_captures),
            content_name_is_capturing: content_name.as_deref().is_some_and(has_captures),
            name,
            content_name,
            kind,
            has_missing_patterns: false,
            cached: RefCell::default(),
            cached_while: RefCell::default(),
        }
    }

    pub fn name(&self, line: Option<&str>, captures: Option<&Captures>) -> Option<String> {
        match (self.name_is_capturing, line, captures) {
            (true, Some(line), Some(captures)) => Some(replace_captures(self.name.as_deref()?, line, captures)),
            _ => self.name.clone(),
        }
    }

    pub fn content_name(&self, line: &str, captures: &Captures) -> Option<String> {
        if !self.content_name_is_capturing {
            return self.content_name.clone();
        }
        Some(replace_captures(self.content_name.as_deref()?, line, captures))
    }

    /// For the `hasMissingPatterns && patterns.length === 0` check of `_compilePatterns`.
    pub fn patterns(&self) -> Option<&[usize]> {
        match &self.kind {
            RuleKind::IncludeOnly { patterns } | RuleKind::BeginEnd { patterns, .. } | RuleKind::BeginWhile { patterns, .. } => Some(patterns),
            _ => None,
        }
    }
}

/// `$1` or `${1:/downcase}` style references in a name.
fn has_captures(source: &str) -> bool {
    let bytes = source.as_bytes();
    (0..bytes.len()).any(|i| bytes[i] == b'$' && capture_reference(source, i).is_some())
}

/// Parses `$N` or `${N:/downcase|upcase}` at `i`: (capture index, command, length).
fn capture_reference(source: &str, i: usize) -> Option<(usize, Option<&str>, usize)> {
    let rest = &source[i + 1..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        return Some((rest[..digits].parse().ok()?, None, 1 + digits));
    }
    let inner = rest.strip_prefix('{')?;
    let digits = inner.bytes().take_while(u8::is_ascii_digit).count();
    let after = inner[digits..].strip_prefix(":/")?;
    for command in ["downcase", "upcase"] {
        if digits > 0 && after.starts_with(command) && after[command.len()..].starts_with('}') {
            return Some((inner[..digits].parse().ok()?, Some(command), 2 + digits + 2 + command.len() + 1));
        }
    }
    None
}

/// `RegexSource.replaceCaptures`.
fn replace_captures(source: &str, line: &str, captures: &Captures) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < source.len() {
        if source.as_bytes()[i] == b'$'
            && let Some((index, command, length)) = capture_reference(source, i)
        {
            match captures.get(index) {
                Some(&capture) => {
                    let text = capture_text(line, capture).trim_start_matches('.');
                    match command {
                        Some("downcase") => out.push_str(&text.to_lowercase()),
                        Some("upcase") => out.push_str(&text.to_uppercase()),
                        _ => out.push_str(text),
                    }
                }
                None => out.push_str(&source[i..i + length]),
            }
            i += length;
            continue;
        }
        let c = source[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// `escapeRegExpCharacters`.
pub fn escape_regexp(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if "-\\{}*+?|^$.,[]()#".contains(c) || c.is_whitespace() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[derive(Clone)]
pub struct RegExpSource {
    pub source: String,
    pub rule_id: i64,
    has_anchor: bool,
    pub has_back_references: bool,
    /// A0_G0, A0_G1, A1_G0, A1_G1.
    anchor_cache: Option<[String; 4]>,
}

impl RegExpSource {
    pub fn new(regex: &str, rule_id: i64) -> RegExpSource {
        let mut source = String::with_capacity(regex.len());
        let mut has_anchor = false;
        let mut chars = regex.chars();
        while let Some(c) = chars.next() {
            source.push(c);
            if c != '\\' {
                continue;
            }
            let Some(next) = chars.next() else { break };
            if next == 'z' {
                source.pop();
                source.push_str("$(?!\\n)(?<!\\n)");
                continue;
            }
            has_anchor |= next == 'A' || next == 'G';
            source.push(next);
        }
        let mut result = RegExpSource { has_back_references: has_back_references(&source), source, rule_id, has_anchor, anchor_cache: None };
        result.build_anchor_cache();
        result
    }

    pub fn set_source(&mut self, source: &str) {
        if self.source != source {
            self.source = source.to_string();
            self.build_anchor_cache();
        }
    }

    fn build_anchor_cache(&mut self) {
        if !self.has_anchor {
            return;
        }
        let mut variants: [String; 4] = Default::default();
        let mut chars = self.source.chars();
        while let Some(c) = chars.next() {
            variants.iter_mut().for_each(|v| v.push(c));
            if c != '\\' {
                continue;
            }
            let Some(next) = chars.next() else { break };
            let replaced = match next {
                'A' => ['\u{FFFF}', '\u{FFFF}', 'A', 'A'],
                'G' => ['\u{FFFF}', 'G', '\u{FFFF}', 'G'],
                _ => [next; 4],
            };
            for (variant, c) in variants.iter_mut().zip(replaced) {
                variant.push(c);
            }
        }
        self.anchor_cache = Some(variants);
    }

    fn resolve_anchors(&self, allow_a: bool, allow_g: bool) -> &str {
        match &self.anchor_cache {
            Some(variants) => &variants[(allow_a as usize) * 2 + allow_g as usize],
            None => &self.source,
        }
    }

    /// Whether the grammar's rules may share one compiled pattern. Not with back references: `set_source` puts text of
    /// the document in the source, so the pool would grow without end. Not with `\K` or a callout `(*NAME)`: what they
    /// find from a later start does not follow from an earlier search.
    fn is_shareable(&self) -> bool {
        !self.has_back_references && !self.source.contains("\\K") && !self.source.contains("(*")
    }

    /// The `end` or `while` pattern with `\N` replaced by the escaped text of begin capture N.
    pub fn resolve_back_references(&self, line: &str, captures: &Captures) -> String {
        let mut out = String::new();
        let mut rest = self.source.as_str();
        while let Some(i) = rest.find('\\') {
            let digits = rest[i + 1..].bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                out.push_str(&rest[..i + 1]);
                rest = &rest[i + 1..];
                continue;
            }
            out.push_str(&rest[..i]);
            let index: usize = rest[i + 1..i + 1 + digits].parse().unwrap_or(usize::MAX);
            out.push_str(&escape_regexp(captures.get(index).map_or("", |&c| capture_text(line, c))));
            rest = &rest[i + 1 + digits..];
        }
        out.push_str(rest);
        out
    }
}

/// `/\\(\d+)/.test(source)`.
fn has_back_references(source: &str) -> bool {
    source.match_indices('\\').any(|(i, _)| source.as_bytes().get(i + 1).is_some_and(u8::is_ascii_digit))
}

#[derive(Default)]
pub struct RegExpSourceList {
    pub items: Vec<RegExpSource>,
    has_anchors: bool,
    /// Index 4 without anchors, else `A * 2 + G`.
    cached: [Option<Rc<Scanner>>; 5],
}

impl RegExpSourceList {
    pub fn push(&mut self, item: RegExpSource) {
        self.has_anchors |= item.has_anchor;
        self.items.push(item);
    }

    pub fn unshift(&mut self, item: RegExpSource) {
        self.has_anchors |= item.has_anchor;
        self.items.insert(0, item);
    }

    pub fn set_source(&mut self, index: usize, source: &str) {
        if self.items[index].source != source {
            self.cached = Default::default();
            self.items[index].set_source(source);
        }
    }

    pub fn compile_ag(&mut self, allow_a: bool, allow_g: bool, pool: &PatternPool) -> Result<Rc<Scanner>, onig::Error> {
        let slot = if self.has_anchors { (allow_a as usize) * 2 + allow_g as usize } else { 4 };
        if let Some(scanner) = &self.cached[slot] {
            return Ok(scanner.clone());
        }
        let mut patterns = Vec::with_capacity(self.items.len());
        for item in &self.items {
            let source = if self.has_anchors { item.resolve_anchors(allow_a, allow_g) } else { &item.source };
            let pattern = if item.is_shareable() { pooled_pattern(source, pool)? } else { Rc::new(Pattern::new(source)?) };
            patterns.push(ScannerPattern { pattern, rule_id: item.rule_id, failed_line: Cell::new(0) });
        }
        let scanner = Rc::new(Scanner { patterns });
        self.cached[slot] = Some(scanner.clone());
        Ok(scanner)
    }
}

/// A grammar's compiled patterns by their final text. The rules that include a pattern share its last search too.
pub type PatternPool = RefCell<HashMap<String, Rc<Pattern>>>;

fn pooled_pattern(source: &str, pool: &PatternPool) -> Result<Rc<Pattern>, onig::Error> {
    if let Some(pattern) = pool.borrow().get(source) {
        return Ok(pattern.clone());
    }
    let pattern = Rc::new(Pattern::new(source)?);
    pool.borrow_mut().insert(source.to_string(), pattern.clone());
    Ok(pattern)
}

/// The text being scanned: a line, or the part of it up to the end of a capture.
pub struct Line<'a> {
    pub text: &'a str,
    /// Fresh per text, so scanners can cache searches on it.
    id: u64,
    /// At least those of the whole text, not of the rest of it: a lookbehind reads bytes before the start of a search.
    bytes: ByteSet,
}

impl<'a> Line<'a> {
    pub fn new(text: &'a str, id: u64) -> Line<'a> {
        Line { text, id, bytes: ascii_bytes(text) }
    }

    /// The line up to `end`, for a capture. It keeps the bytes of the whole line: reading its own for each capture of a
    /// long line is quadratic, and more bytes only skip fewer searches.
    pub fn up_to(&self, end: usize, id: u64) -> Line<'a> {
        Line { text: &self.text[..end], id, bytes: self.bytes }
    }
}

/// vscode-oniguruma's `OnigScanner`: the leftmost match of all patterns, the first pattern on a tie.
pub struct Scanner {
    patterns: Vec<ScannerPattern>,
}

struct ScannerPattern {
    pattern: Rc<Pattern>,
    rule_id: i64,
    /// The line this scanner's last search failed on (the retry limit), else 0: it finds nothing on the rest of it.
    /// Not in the shared `last`: another rule's search from a later start can still match.
    failed_line: Cell<u64>,
}

pub struct Pattern {
    regex: Regex,
    /// A line without a byte of each set has no match.
    required: Vec<ByteSet>,
    /// Results depend on the search start only through `\G`; others reuse the last search on the same line.
    has_g_anchor: bool,
    last: RefCell<LastSearch>,
}

struct LastSearch {
    /// 0 when there is none.
    line_id: u64,
    from: usize,
    start: Option<usize>,
    /// The groups of the match at `start`, in the buffers every search of the pattern reuses, as vscode-oniguruma's
    /// `OnigRegExp` does.
    region: Region,
}

impl Scanner {
    pub fn find_next_match(&self, line: &Line, from: usize) -> Option<(i64, Captures)> {
        let mut best: Option<(usize, &ScannerPattern)> = None;
        for item in &self.patterns {
            let Some(start) = item.search(line, from) else { continue };
            if best.is_none_or(|(best, _)| start < best) {
                best = Some((start, item));
                if start == from {
                    break;
                }
            }
        }
        best.map(|(_, item)| (item.rule_id, item.pattern.last_captures()))
    }
}

impl ScannerPattern {
    fn search(&self, line: &Line, from: usize) -> Option<usize> {
        if self.failed_line.get() == line.id {
            return None;
        }
        let found = self.pattern.search(line, from);
        self.failed_line.set(if found.is_err() && !self.pattern.has_g_anchor { line.id } else { 0 });
        found.ok().flatten()
    }
}

impl Pattern {
    fn new(source: &str) -> Result<Pattern, onig::Error> {
        let regex = Regex::with_options(source, RegexOptions::REGEX_OPTION_CAPTURE_GROUP, Syntax::default())?;
        Ok(Pattern { regex, required: required_sets(source), has_g_anchor: source.contains("\\G"), last: RefCell::new(LastSearch { line_id: 0, from: 0, start: None, region: Region::new() }) })
    }

    /// The start of the first match at or after `from`.
    fn search(&self, line: &Line, from: usize) -> Result<Option<usize>, onig::Error> {
        let last = &mut *self.last.borrow_mut();
        if !self.has_g_anchor && last.line_id == line.id && last.from <= from && last.start.is_none_or(|start| start >= from) {
            return Ok(last.start);
        }
        if self.required.iter().any(|set| set & line.bytes == 0) {
            debug_assert_eq!(self.regex.search_with_options(line.text, from, line.text.len(), SearchOptions::SEARCH_OPTION_NONE, None), None, "a skipped search matches {:?}", line.text);
            return Ok(None);
        }
        // A search that fails leaves no answer, and its region holds nothing.
        last.line_id = 0;
        let found = self.regex.search_with_param(line.text, from, line.text.len(), SearchOptions::SEARCH_OPTION_NONE, Some(&mut last.region), MatchParam::default())?;
        last.line_id = line.id;
        last.from = from;
        // Not `found`, where the match begins: `\K` moves the start of the group 0.
        last.start = found.and_then(|_| Some(last.region.pos(0)?.0));
        Ok(last.start)
    }

    fn last_captures(&self) -> Captures {
        let region = &self.last.borrow().region;
        (0..region.len()).map(|i| region.pos(i).unwrap_or((usize::MAX, usize::MAX))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_take_captures() {
        let line = "foo.bar baz";
        let captures = vec![(0, 11), (0, 7), (8, 11)];
        assert_eq!(replace_captures("entity.$1.${2:/upcase}.$9", line, &captures), "entity.foo.bar.BAZ.$9");
        assert!(has_captures("a.$1"));
        assert!(!has_captures("a.$b"));
    }

    #[test]
    fn anchors_and_back_references() {
        let source = RegExpSource::new("\\G(a)\\z\\1", 3);
        assert_eq!(source.source, "\\G(a)$(?!\\n)(?<!\\n)\\1");
        assert_eq!(source.resolve_anchors(false, false), "\\\u{FFFF}(a)$(?!\\n)(?<!\\n)\\1");
        assert_eq!(source.resolve_back_references("x.y", &vec![(0, 3), (0, 3)]), "\\G(a)$(?!\\n)(?<!\\n)x\\.y");
    }

    #[test]
    fn scanner_takes_the_leftmost_then_first_pattern() {
        let mut list = RegExpSourceList::default();
        list.push(RegExpSource::new("b+", 1));
        list.push(RegExpSource::new("a", 2));
        list.push(RegExpSource::new("ab", 3));
        let scanner = list.compile_ag(false, false, &PatternPool::default()).unwrap();
        assert_eq!(scanner.find_next_match(&Line::new("xxabbb", 1), 0), Some((2, vec![(2, 3)])));
        assert_eq!(scanner.find_next_match(&Line::new("xxabbb", 1), 3), Some((1, vec![(3, 6)])));
        assert_eq!(scanner.find_next_match(&Line::new("xxabbb", 1), 6), None);
    }

    #[test]
    fn scanner_treats_a_search_error_as_no_match() {
        let mut list = RegExpSourceList::default();
        // rscode#311: exponential backtracking hits Oniguruma's retry limit, an error the vendored onig reads as no match.
        list.push(RegExpSource::new("(?:a|aa)*(?!a)(?<!a)", 1));
        list.push(RegExpSource::new("x", 2));
        let scanner = list.compile_ag(false, false, &PatternPool::default()).unwrap();
        let line = format!("{}x", "a".repeat(40));
        assert_eq!(scanner.find_next_match(&Line::new(&line, 1), 0), Some((2, vec![(40, 41)])));
    }

    fn scanner(regex: &str, pool: &PatternPool) -> Rc<Scanner> {
        let mut list = RegExpSourceList::default();
        list.push(RegExpSource::new(regex, 1));
        list.compile_ag(false, false, pool).unwrap()
    }

    #[test]
    fn rules_share_a_compiled_pattern_unless_it_takes_text_of_the_document() {
        let pool = PatternPool::default();
        let (first, second) = (scanner("a+", &pool), scanner("a+", &pool));
        assert!(Rc::ptr_eq(&first.patterns[0].pattern, &second.patterns[0].pattern));
        let mut list = RegExpSourceList::default();
        list.push(RegExpSource::new("^\\1$", END_RULE_ID));
        list.set_source(0, "^EOF$");
        assert!(list.compile_ag(false, false, &pool).unwrap().find_next_match(&Line::new("EOF", 1), 0).is_some());
        assert_eq!(pool.borrow().keys().collect::<Vec<_>>(), ["a+"]);
    }

    #[test]
    fn a_rule_searches_again_where_another_rules_search_is_no_answer() {
        let pool = PatternPool::default();
        let (first, second) = (scanner("a\\Kb", &pool), scanner("a\\Kb", &pool));
        assert_eq!(first.find_next_match(&Line::new("ab", 1), 0), Some((1, vec![(1, 2)])));
        assert_eq!(second.find_next_match(&Line::new("ab", 1), 1), None);
        // `(*SKIP)` makes the search from 0 pass over the `b`.
        let (first, second) = (scanner("ab(*SKIP)c|b", &pool), scanner("ab(*SKIP)c|b", &pool));
        assert_eq!(first.find_next_match(&Line::new("abd", 1), 0), None);
        assert_eq!(second.find_next_match(&Line::new("abd", 1), 1), Some((1, vec![(1, 2)])));
        // The search from 0 fails at the retry limit. It stands for the rest of the line in its own scanner only.
        let (first, second) = (scanner("(?:a|aa)*(?!a)(?<!a)|x", &pool), scanner("(?:a|aa)*(?!a)(?<!a)|x", &pool));
        let line = format!("{}x", "a".repeat(40));
        assert_eq!(first.find_next_match(&Line::new(&line, 1), 0), None);
        assert_eq!(first.find_next_match(&Line::new(&line, 1), 40), None);
        assert_eq!(second.find_next_match(&Line::new(&line, 1), 40), Some((1, vec![(40, 41)])));
    }

    #[test]
    fn a_line_without_a_byte_the_pattern_needs_is_not_searched() {
        let scanner = scanner("(?<=a)b(?=\n)", &PatternPool::default());
        let last_line = || scanner.patterns[0].pattern.last.borrow().line_id;
        assert_eq!(scanner.find_next_match(&Line::new("b\n", 1), 0), None);
        assert_eq!(last_line(), 0);
        // The `a` is before the start, the line break is the one the tokenizer appends.
        assert_eq!(scanner.find_next_match(&Line::new("ab\n", 2), 1), Some((1, vec![(1, 2)])));
        assert_eq!(last_line(), 2);
    }

    #[test]
    fn a_failed_search_leaves_no_answer_for_the_line_before_it() {
        let scanner = scanner("(?:a|aa)+(?!a)(?<!a)|(x)", &PatternPool::default());
        let found = Some((1, vec![(1, 2), (1, 2)]));
        assert_eq!(scanner.find_next_match(&Line::new("ax", 1), 0), found);
        // The retry limit, as for a capture's text in the middle of a line.
        assert_eq!(scanner.find_next_match(&Line::new(&"a".repeat(40), 2), 0), None);
        assert_eq!(scanner.find_next_match(&Line::new("ax", 1), 0), found);
    }
}
