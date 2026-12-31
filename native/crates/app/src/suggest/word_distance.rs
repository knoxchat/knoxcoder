//! wordDistance.ts, `editor.suggest.localityBonus`: how many blocks around the cursor lie between it and the
//! nearest occurrence of an item's word, so items used nearby sort first among equal scores.

use std::collections::HashMap;

use super::{CompletionItem, KIND_KEYWORD};
use crate::editor::{Position, TextDocument, pattern_words, word_definition};
use crate::languages::Languages;

/// A range with 0-based lines and 1-based columns, as smart_select.rs's `Span`.
pub type Span = (Position, Position);

/// `2 << 20`: the distance of a keyword and of a word not in the block.
const FAR: usize = 2 << 20;

pub struct WordDistance {
    /// The cursor when the session triggered, columns 0-based.
    position: Position,
    /// The `BracketSelectionRangeProvider` ranges at the cursor, innermost first.
    ranges: Vec<Span>,
    /// `computeWordRanges` of the innermost range: each word's ranges in document order.
    word_ranges: HashMap<String, Vec<Span>>,
}

impl WordDistance {
    /// `WordDistance.create` for the cursor at `position`: `None` (`WordDistance.None`) without brackets around it.
    pub fn new(document: &TextDocument, languages: &Languages, position: Position, ranges: Vec<Span>) -> Option<WordDistance> {
        let &(start, end) = ranges.first()?;
        let mut word_ranges = compute_word_ranges(&document.lines, word_definition(languages, &document.language_id), start.line, end.line);
        let text = &document.lines[position.line];
        if let Some(word) = document.word_at(languages, position.line, position.column).filter(|word| word.start < position.column) {
            word_ranges.remove(&text.chars().skip(word.start).take(position.column - word.start).collect::<String>());
        }
        Some(WordDistance { position, ranges, word_ranges })
    }

    /// `distance(anchor, item)` with the cursor at char `cursor_column` of the session's line: 0 once it moved.
    pub fn distance(&self, cursor_column: usize, anchor: Position, item: &CompletionItem) -> usize {
        if cursor_column != self.position.column {
            return 0;
        }
        if item.kind == KIND_KEYWORD {
            return FAR;
        }
        let Some(word_lines) = self.word_ranges.get(&item.label).filter(|ranges| !ranges.is_empty()) else { return FAR };
        let anchor = Position::new(anchor.line, anchor.column + 1);
        // `binarySearch` with `compareRangesUsingStarts`: the range at the anchor, else the one before it.
        let best = match word_lines.binary_search_by(|range| range.0.cmp(&anchor).then(range.1.cmp(&anchor))) {
            Ok(index) => word_lines[index],
            Err(insert) => word_lines[insert.saturating_sub(1)],
        };
        let mut block_distance = self.ranges.len();
        for range in &self.ranges {
            if !(range.0 <= best.0 && best.1 <= range.1) {
                break;
            }
            block_distance -= 1;
        }
        block_distance
    }
}

/// editorWebWorker.ts `$computeWordRanges`: the words of lines `start` up to, not including, `end`, numbers left out.
fn compute_word_ranges(lines: &[String], word_definition: &onig::Regex, start: usize, end: usize) -> HashMap<String, Vec<Span>> {
    let mut result: HashMap<String, Vec<Span>> = HashMap::new();
    for (line_index, line) in lines.iter().enumerate().take(end).skip(start) {
        for word in pattern_words(word_definition, line) {
            let text: String = line.chars().skip(word.start).take(word.len()).collect();
            if text.parse::<f64>().is_ok() {
                continue;
            }
            result.entry(text).or_default().push((Position::new(line_index, word.start + 1), Position::new(line_index, word.end + 1)));
        }
    }
    result
}

#[cfg(test)]
mod tests;
