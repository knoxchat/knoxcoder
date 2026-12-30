use serde_json::{Value, json};

use super::*;
use crate::editor::{Position, TextDocument};
use crate::languages::Languages;

const LANGUAGE: &str = "plaintext";

/// completionModel.test.ts `createSuggestItem(label, 0)`: a property inserting its label, with the default score.
fn item(label: &str) -> CompletionItem {
    let dto = json!({ "a": label, "b": KIND_PROPERTY, "j": { "start": 0, "end": 0 } });
    CompletionItem::from_dto(&dto, 1, false, false, Position::new(0, 0), &Value::Null, |_| (Position::new(0, 0), Position::new(0, 0)))
}

fn items(labels: &[&str]) -> Vec<CompletionItem> {
    labels.iter().map(|label| item(label)).collect()
}

/// suggestMemory.test.ts's buffer; `select`/`memorize` take upstream's 1-based line and column.
const BUFFER: [&str; 3] = ["This is some text.", "this.", "foo: ,"];

fn document(lines: &[&str]) -> TextDocument {
    TextDocument::untitled(std::path::Path::new("Untitled-1"), &lines.join("\n"), Some(LANGUAGE), &Languages::new(&[]), &crate::default_settings().lock().unwrap())
}

fn select(memory: &Memory, lines: &[&str], (line, column): (usize, usize), items: &[CompletionItem]) -> usize {
    memory.select(&document(lines), &Languages::new(&[]), Position::new(line - 1, column - 1), items)
}

fn memorize(memory: &mut Memory, lines: &[&str], (line, column): (usize, usize), item: &CompletionItem) {
    memory.memorize(&document(lines), &Languages::new(&[]), Position::new(line - 1, column - 1), item);
}

#[test]
fn every_memory_honors_the_selection_boost() {
    let mut boosted = items(&["fazz", "bazz", "bazz", "bazz"]);
    boosted[1].preselect = true;
    boosted[2].preselect = true;
    for mode in ["first", "recentlyUsed", "recentlyUsedByPrefix"] {
        assert_eq!(select(&Memory::new(mode), &BUFFER, (1, 1), &boosted), 1, "{mode}");
    }
}

#[test]
fn no_memory_selects_the_first() {
    let mut memory = Memory::new("first");
    let foo_bar = items(&["foo", "bar"]);
    assert_eq!(select(&memory, &BUFFER, (1, 1), &foo_bar), 0);
    assert_eq!(select(&memory, &BUFFER, (1, 1), &[]), 0);
    memorize(&mut memory, &BUFFER, (1, 1), &foo_bar[0]);
    assert_eq!(memory.to_json(), None);
}

#[test]
fn lru_memory_selects_the_most_recent_top_item() {
    let mut memory = Memory::new("recentlyUsed");
    let foo_bar = items(&["foo", "bar"]);
    memorize(&mut memory, &BUFFER, (2, 6), &foo_bar[1]);
    assert_eq!(select(&memory, &BUFFER, (2, 6), &foo_bar), 1);
    assert_eq!(select(&memory, &BUFFER, (1, 3), &foo_bar), 0);
    memorize(&mut memory, &BUFFER, (2, 6), &foo_bar[0]);
    assert_eq!(select(&memory, &BUFFER, (2, 6), &foo_bar), 0);
    assert_eq!(select(&memory, &BUFFER, (2, 6), &items(&["new", "bar"])), 1);
    assert_eq!(select(&memory, &BUFFER, (2, 6), &items(&["new1", "new2"])), 0);
}

/// `"editor.suggestSelection": "recentlyUsed"` should be a little more sticky #78571.
#[test]
fn lru_memory_ignores_recent_items_after_whitespace_and_below_the_top_score() {
    let mut memory = Memory::new("recentlyUsed");
    let mut gamma_game = items(&["gamma", "game"]);
    memorize(&mut memory, &["    foo."], (1, 1), &gamma_game[1]);
    assert_eq!(select(&memory, &["    foo."], (1, 2), &gamma_game), 0);
    memorize(&mut memory, &["    foo."], (1, 9), &gamma_game[1]);
    assert_eq!(select(&memory, &["    foo."], (1, 9), &gamma_game), 1);
    assert_eq!(select(&memory, &["    foo.g"], (1, 10), &gamma_game), 1);
    gamma_game[0].score.score = 10;
    assert_eq!(select(&memory, &["    foo.g"], (1, 10), &gamma_game), 0);
}

/// intellisense is not showing top options first #43429.
#[test]
fn lru_memory_does_not_apply_after_a_whitespace_prefix() {
    let mut memory = Memory::new("recentlyUsed");
    let foo_bar = items(&["foo", "bar"]);
    memorize(&mut memory, &BUFFER, (2, 6), &foo_bar[1]);
    assert_eq!(select(&memory, &BUFFER, (2, 6), &foo_bar), 1);
    assert_eq!(select(&memory, &BUFFER, (3, 5), &foo_bar), 0);
    assert_eq!(select(&memory, &BUFFER, (3, 6), &foo_bar), 1);
}

#[test]
fn prefix_memory_selects_by_the_word_typed() {
    let mut memory = Memory::new("recentlyUsedByPrefix");
    let lines = ["constructor"];
    let list = items(&["console", "const", "constructor", "constant"]);
    memorize(&mut memory, &lines, (1, 2), &list[1]);
    memorize(&mut memory, &lines, (1, 3), &list[0]);
    memorize(&mut memory, &lines, (1, 4), &list[2]);
    assert_eq!(select(&memory, &lines, (1, 1), &list), 0);
    assert_eq!(select(&memory, &lines, (1, 2), &list), 1);
    assert_eq!(select(&memory, &lines, (1, 3), &list), 0);
    assert_eq!(select(&memory, &lines, (1, 4), &list), 2);
    assert_eq!(select(&memory, &lines, (1, 7), &list), 2);
}

/// The stored forms: the LRU cache's entries oldest first; the prefix memory's newest first, renumbered.
#[test]
fn memories_store_and_restore_as_upstream_writes_them() {
    let mut lru = Memory::new("recentlyUsed");
    let foo_bar = items(&["foo", "bar"]);
    memorize(&mut lru, &BUFFER, (2, 6), &foo_bar[1]);
    memorize(&mut lru, &BUFFER, (2, 6), &foo_bar[0]);
    let raw = lru.to_json().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&raw).unwrap(), json!([["plaintext/bar", { "touch": 0, "type": 9, "insertText": "bar" }], ["plaintext/foo", { "touch": 1, "type": 9, "insertText": "foo" }]]));
    let mut restored = Memory::new("recentlyUsed");
    restored.from_json(r#"[["plaintext/bar", {"touch": 7, "type": "property", "insertText": "bar"}]]"#);
    assert_eq!(select(&restored, &BUFFER, (2, 6), &foo_bar), 1);

    let mut prefix = Memory::new("recentlyUsedByPrefix");
    memorize(&mut prefix, &["constructor"], (1, 2), &foo_bar[1]);
    memorize(&mut prefix, &["constructor"], (1, 3), &foo_bar[0]);
    let raw = prefix.to_json().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&raw).unwrap(), json!([["plaintext/co", { "touch": 0, "type": 9, "insertText": "foo" }], ["plaintext/c", { "touch": 1, "type": 9, "insertText": "bar" }]]));
}
