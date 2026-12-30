//! snippetCompletionProvider.ts `SnippetLine` (1.150.0, #350764, #350815): the snippet anchors from the first
//! column a snippet prefix can match, found with a bounded number of word lookups on a long line.

use std::ops::Range;

use crate::editor::folding::marker_regex;
use crate::editor::smart_select::pattern_word_at;
use crate::editor::{TextDocument, word_definition, word_definition_source};
use crate::languages::Languages;

/// `getWordAtTextMaxLength`.
const MAX_LEN: usize = 1000;
/// `maxRecoveryLookups`: recovering a resume point for word patterns with assertions needs a full word lookup per
/// position, so those are capped per request.
const MAX_RECOVERY_LOOKUPS: usize = 64;

#[cfg(test)]
thread_local! {
    /// The regex runs of the scan, which the tests count as upstream's count `exec` calls.
    pub(super) static REGEX_RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn count_regex_run() {
    #[cfg(test)]
    REGEX_RUNS.with(|runs| runs.set(runs.get() + 1));
}

/// `_computeSnippetPositions`: the anchors at or after char `first_match` (0-based, as `word`): word starts, the
/// char after each word and every other char before the cursor's word, then the cursor's word.
pub(super) fn snippet_positions(document: &TextDocument, languages: &Languages, line: usize, word: Range<usize>, first_match: usize) -> Vec<usize> {
    let line = SnippetLine::new(document, languages, line);
    // Upstream's 1-based columns from here on.
    let (first_match, word_start) = (first_match + 1, word.start + 1);
    let mut result = Vec::new();
    let mut column = line.scan_start(first_match, word_start);
    while column < word_start {
        let word_info = line.word_at(column);
        if column >= first_match {
            result.push(column - 1);
        }
        if let Some(found) = word_info {
            column = found.end;
            // the character right after a word is an anchor, always
            if column >= first_match {
                result.push(column - 1);
            }
        }
        column += 1;
    }
    if !word.is_empty() || word_start == 1 {
        result.push(word.start);
    }
    result
}

/// `ILineWordScope`: a run of one language on the line.
struct Scope<'a> {
    /// The run's first char in the line.
    offset: usize,
    text: &'a str,
    /// The byte offset of each char of `text`, then `text.len()`.
    chars: Vec<usize>,
    pattern: &'a onig::Regex,
    characters: Option<WordCharacters>,
}

impl Scope<'_> {
    fn len(&self) -> usize {
        self.chars.len() - 1
    }

    fn char(&self, index: usize) -> char {
        self.text[self.chars[index]..].chars().next().expect("a char of the scope")
    }

    /// `getWordAtText` with its 1000-char clipping, on the clipped text only: the word touching char `pos`.
    fn word_at(&self, pos: usize) -> Option<Range<usize>> {
        let (first, last) = if self.len() > MAX_LEN { ((pos + 1).saturating_sub(MAX_LEN / 2), (pos + 1 + MAX_LEN / 2).min(self.len())) } else { (0, self.len()) };
        count_regex_run();
        let word = pattern_word_at(self.pattern, &self.text[self.chars[first]..self.chars[last]], pos - first)?;
        Some(first + word.start..first + word.end)
    }

    /// A sticky match of the word pattern at char `at` of the text from char `origin` up to `MAX_LEN` chars
    /// (all of it when `full`): the char where the match ends.
    fn sticky_match_end(&self, origin: usize, at: usize, full: bool) -> Option<usize> {
        let end = if full { self.len() } else { (origin + MAX_LEN).min(self.len()) };
        let base = self.chars[origin];
        count_regex_run();
        let length = self.pattern.match_with_options(&self.text[base..self.chars[end]], self.chars[at] - base, onig::SearchOptions::SEARCH_OPTION_NONE, None)?;
        Some(self.chars.partition_point(|&offset| offset < self.chars[at] + length))
    }
}

struct SnippetLine<'a> {
    scopes: Vec<Scope<'a>>,
}

impl<'a> SnippetLine<'a> {
    fn new(document: &'a TextDocument, languages: &'a Languages, line: usize) -> Self {
        let text = &document.lines[line];
        let mut scopes = Vec::new();
        let mut offset = 0;
        for (start, end, language) in document.language_runs(line) {
            let run = &text[start..end];
            let mut chars: Vec<usize> = run.char_indices().map(|(index, _)| index).collect();
            chars.push(run.len());
            let (source, flags) = word_definition_source(languages, &language);
            scopes.push(Scope { offset, text: run, pattern: word_definition(languages, &language), characters: word_characters(source, flags), chars });
            offset += scopes.last().expect("pushed").len();
        }
        SnippetLine { scopes }
    }

    /// `_scopeAt`: the scope holding char `offset`, the last one past the line's end.
    fn scope_at(&self, offset: usize) -> &Scope<'a> {
        &self.scopes[self.scopes.partition_point(|scope| scope.offset <= offset).max(1) - 1]
    }

    /// `getWordAtColumn` (supports.ts): the word touching 1-based `column`; at a language boundary the right
    /// language's word, then the left one's. Columns of the result are 1-based.
    fn word_at(&self, column: usize) -> Option<Range<usize>> {
        let offset = column - 1;
        let lookup = |scope: &Scope| scope.word_at(offset - scope.offset).map(|word| scope.offset + word.start + 1..scope.offset + word.end + 1);
        let index = self.scopes.partition_point(|scope| scope.offset <= offset).max(1) - 1;
        lookup(&self.scopes[index]).or_else(|| (index > 0 && self.scopes[index].offset == offset).then(|| lookup(&self.scopes[index - 1])).flatten())
    }

    /// `scanStart`: a column where the forward walk can resume without inventing or losing an anchor.
    fn scan_start(&self, first_match_column: usize, word_start: usize) -> usize {
        let mut start = first_match_column.min(word_start);
        // Replaying the walk through an unbroken run of word characters costs time proportional to the run.
        // Beyond two lookup windows the original anchors only depend on where clipped lookups landed, so stop there.
        let limit = start.saturating_sub(2 * MAX_LEN).max(1);
        let mut budget = MAX_RECOVERY_LOOKUPS;
        while start > limit {
            let scope = self.scope_at(start - 2);
            let offset = start - 1 - scope.offset;
            if let Some(characters) = &scope.characters {
                if !characters.consumes(scope.char(offset - 1)) || (start < word_start && offset < scope.len() && !characters.consumes(scope.char(offset))) {
                    return start;
                }
            }
            // A word ending at the cutoff emits that anchor and advances past it.
            let can_join_at_end = start < word_start && self.word_at(start).map_or(start, |word| word.end) == start;
            let Some(crossing) = self.crossing_word_start(scope, offset, if can_join_at_end { offset + 1 } else { offset }, &mut budget) else {
                return start;
            };
            start = crossing.max(limit);
        }
        start
    }

    /// `_crossingWordStart`: a word that skips the cutoff must start within one word-lookup window to its left.
    fn crossing_word_start(&self, scope: &Scope, cutoff: usize, required_end: usize, budget: &mut usize) -> Option<usize> {
        if required_end > scope.len() {
            return None;
        }
        let mut from = required_end.saturating_sub(MAX_LEN);
        if let Some(characters) = &scope.characters {
            // A crossing word consumes every character up to the required end, so it starts after the last one it can't consume.
            if let Some(blocked) = (from..required_end).rev().find(|&i| !characters.consumes(scope.char(i))) {
                from = blocked + 1;
            }
        }
        let full_scope = scope.len() <= MAX_LEN;
        if full_scope || scope.characters.as_ref().is_some_and(|characters| characters.sliceable) {
            // For simple patterns, the longest permissible input covers matches on shorter clipped windows too.
            for i in from..cutoff {
                let origin = if full_scope { 0 } else { i };
                if scope.sticky_match_end(origin, i, full_scope).is_some_and(|end| end >= required_end) {
                    return Some(scope.offset + i + 1);
                }
            }
        } else {
            // A clipped input can change what an assertion matches; use the editor's actual lookup in that case.
            for i in from..cutoff {
                if *budget == 0 {
                    break;
                }
                *budget -= 1;
                if let Some(word) = self.word_at(scope.offset + i + 1).filter(|word| word.end >= scope.offset + required_end + 1) {
                    return Some(word.start);
                }
            }
        }
        None
    }
}

/// `IWordCharacters`.
struct WordCharacters {
    /// Matches every character that a match of the word definition can consume.
    consumable: onig::Regex,
    /// Whether a match on a slice of the text is also a match on the whole text, which assertions can break.
    sliceable: bool,
}

impl WordCharacters {
    fn consumes(&self, c: char) -> bool {
        self.consumable.find(c.encode_utf8(&mut [0; 4])).is_some()
    }
}

/// `wordCharacters`: for a simple word definition, a character no atom matches is a guaranteed word boundary.
/// Assertions consume nothing, so their atoms don't count.
fn word_characters(source: &str, flags: &str) -> Option<WordCharacters> {
    if !flags.chars().all(|flag| flag == 'g' || flag == 'i') {
        return None;
    }
    let chars: Vec<char> = source.chars().collect();
    let mut atoms: Vec<String> = Vec::new();
    let mut sliceable = true;
    let mut i = 0;
    while i < chars.len() {
        let rest = &chars[i..];
        let atom_end = match rest {
            ['(', '?', '=' | '!', ..] | ['(', '?', '<', '=' | '!', ..] => {
                i = end_of_group(&chars, i + if rest[2] == '<' { 4 } else { 3 })?;
                sliceable = false;
                continue;
            }
            ['[', ..] => {
                let mut j = i + 1;
                while chars.get(j)? != &']' {
                    j += if chars[j] == '\\' { 2 } else { 1 };
                }
                j + 1
            }
            ['\\', 'd' | 'D' | 's' | 'S' | 'w' | 'W', ..] => i + 2,
            ['\\', escaped, ..] if !(escaped.is_ascii_alphanumeric() || *escaped == '_') => i + 2,
            ['(', '?', ':', ..] => {
                i += 3;
                continue;
            }
            ['(', next, ..] if *next != '?' => {
                i += 1;
                continue;
            }
            [')' | '|' | '?' | '*' | '+', ..] | ['('] => {
                i += 1;
                continue;
            }
            ['.', ..] => i + 1,
            [c, ..] if !"\\[]().|*+?{}^$".contains(*c) => i + 1,
            _ => return None,
        };
        let atom: String = chars[i..atom_end].iter().collect();
        if !atoms.contains(&atom) {
            atoms.push(atom);
        }
        i = atom_end;
    }
    if atoms.is_empty() {
        return None;
    }
    let consumable = marker_regex(&atoms.join("|"), if flags.contains('i') { "i" } else { "" }).ok()?;
    Some(WordCharacters { consumable, sliceable })
}

/// `endOfGroup`: the index after the parenthesis that closes a group whose content starts at `start`.
fn end_of_group(source: &[char], start: usize) -> Option<usize> {
    let mut depth = 1;
    let mut i = start;
    while i < source.len() {
        match source[i] {
            '\\' => i += 1,
            '[' => {
                i += 1;
                while i < source.len() && source[i] != ']' {
                    if source[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}
