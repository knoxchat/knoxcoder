use serde_json::{Value, json};

use super::*;
use crate::suggest::{CompletionModel, KIND_KEYWORD, LineContext, SnippetSort};
use crate::filters::FuzzyScoreOptions;
use crate::languages::Languages;

fn word_distance(text: &str, position: Position, ranges: Vec<Span>) -> Option<WordDistance> {
    let languages = Languages::new(&[]);
    let document = TextDocument::untitled(std::path::Path::new("Untitled-1"), text, Some("plaintext"), &languages, &crate::default_settings().lock().unwrap());
    WordDistance::new(&document, &languages, position, ranges)
}

/// wordDistance.test.ts `createSuggestItem`: `overwrite_before` chars before `position` (0-based column) are replaced.
fn item(label: &str, overwrite_before: usize, position: Position) -> CompletionItem {
    let dto = json!({ "a": label, "b": 0, "j": { "start": position.column - overwrite_before, "end": position.column } });
    CompletionItem::from_dto(&dto, 1, false, false, position, &Value::Null, |range| {
        (Position::new(position.line, range["start"].as_u64().unwrap() as usize), Position::new(position.line, range["end"].as_u64().unwrap() as usize))
    })
}

/// What `BracketSelectionRangeProvider` gives inside `{` at (0, 21) and `}` at (2, 1), 1-based columns: the inside,
/// the pair, the pair from the line's start.
fn block_ranges() -> Vec<Span> {
    let inside = (Position::new(0, 22), Position::new(2, 1));
    let pair = (Position::new(0, 21), Position::new(2, 2));
    let leading = (Position::new(0, 1), Position::new(2, 2));
    vec![inside, pair, leading, leading]
}

#[test]
fn suggest_locality_bonus_can_boost_current_word_90515() {
    let position = Position::new(1, 1);
    let distance = word_distance("function abc(aa, ab){\na\n}", position, block_ranges()).unwrap();
    let d1 = distance.distance(1, position, &item("a", 1, position));
    let d2 = distance.distance(1, position, &item("aa", 1, position));
    let d3 = distance.distance(1, position, &item("ab", 1, position));
    assert!(d1 > d2);
    assert_eq!(d2, d3);
}

#[test]
fn equal_scores_sort_the_word_used_in_the_block_first() {
    let text = "function f(){\n  near\n  \n}\nfar";
    let position = Position::new(2, 2);
    let ranges = vec![(Position::new(0, 14), Position::new(3, 1)), (Position::new(0, 13), Position::new(3, 2)), (Position::new(0, 1), Position::new(3, 2))];
    let distance = word_distance(text, position, ranges);
    let items = vec![item("far", 0, position), item("near", 0, position)];
    let context = LineContext { leading_line_content: "  ".into(), character_count_delta: 0 };
    let mut model = CompletionModel::new(items, 2, context, true, SnippetSort::Inline, FuzzyScoreOptions::default(), distance);
    let labels: Vec<_> = model.items().iter().map(|item| item.label.clone()).collect();
    assert_eq!(labels, ["near", "far"]);
}

#[test]
fn a_moved_cursor_or_a_keyword_ends_the_bonus() {
    let position = Position::new(1, 1);
    let distance = word_distance("function abc(aa, ab){\na\n}", position, block_ranges()).unwrap();
    assert_eq!(distance.distance(2, position, &item("aa", 1, position)), 0);
    let mut keyword = item("aa", 1, position);
    keyword.kind = KIND_KEYWORD;
    assert_eq!(distance.distance(1, position, &keyword), 2 << 20);
    assert!(word_distance("a", Position::new(0, 1), Vec::new()).is_none());
}
