//! suggestMemory.ts: the item a suggest session focuses first, as `editor.suggestSelection` says (`first`,
//! `recentlyUsed`, `recentlyUsedByPrefix`), and what accepting an item remembers.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{CompletionItem, KIND_PROPERTY, select_first};
use crate::editor::{Position, TextDocument};
use crate::languages::Languages;

/// `new LRUCache(300, 0.66)`: past 300 entries it keeps the newest `Math.round(300 * 0.66)`.
const LRU_LIMIT: usize = 300;
const LRU_TRIMMED: usize = 198;
/// `PrefixMemory.toJSON` keeps the 200 most recent entries.
const PREFIX_SAVED: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct MemItem {
    kind: u64,
    insert_text: String,
    touch: u64,
}

pub enum Memory {
    First,
    /// `LRUMemory`: the cache from the least to the most recently set entry.
    RecentlyUsed { cache: Vec<(String, MemItem)>, seq: u64 },
    RecentlyUsedByPrefix { trie: BTreeMap<String, MemItem>, seq: u64 },
}

impl Memory {
    /// `SuggestMemoryService._strategyCtors`, `NoMemory` for an unknown mode.
    pub fn new(mode: &str) -> Memory {
        match mode {
            "recentlyUsed" => Memory::RecentlyUsed { cache: Vec::new(), seq: 0 },
            "recentlyUsedByPrefix" => Memory::RecentlyUsedByPrefix { trie: BTreeMap::new(), seq: 0 },
            _ => Memory::First,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Memory::First => "first",
            Memory::RecentlyUsed { .. } => "recentlyUsed",
            Memory::RecentlyUsedByPrefix { .. } => "recentlyUsedByPrefix",
        }
    }

    /// `select` at `position` of a model, its column in chars.
    pub fn select(&self, document: &TextDocument, languages: &Languages, position: Position, items: &[CompletionItem]) -> usize {
        let language = &document.language_id;
        match self {
            Memory::First => select_first(items),
            Memory::RecentlyUsed { cache, .. } => {
                if items.is_empty() {
                    return 0;
                }
                if line_suffix(&document.lines[position.line], position.column).ends_with(char::is_whitespace) {
                    return select_first(items);
                }
                let top = items[0].score.score;
                let mut recency = None;
                let mut seq = -1;
                for (index, item) in items.iter().enumerate() {
                    if item.score.score != top {
                        break;
                    }
                    let key = format!("{language}/{}", item.label);
                    if let Some((_, memorized)) = cache.iter().find(|(stored, _)| *stored == key)
                        && memorized.touch as i64 > seq
                        && memorized.kind == item.kind
                        && memorized.insert_text == item.insert_text
                    {
                        seq = memorized.touch as i64;
                        recency = Some(index);
                    }
                    if item.preselect {
                        return index;
                    }
                }
                recency.unwrap_or(0)
            }
            Memory::RecentlyUsedByPrefix { trie, .. } => {
                let word = word_until(document, languages, position);
                if word.is_empty() {
                    return select_first(items);
                }
                let key = format!("{language}/{word}");
                // `get`, else `findSubstr`: the longest remembered key that starts the key.
                let boundaries = key.char_indices().map(|(offset, _)| offset).skip(1).chain([key.len()]);
                let memorized = boundaries.collect::<Vec<_>>().into_iter().rev().find_map(|end| trie.get(&key[..end]));
                if let Some(memorized) = memorized
                    && let Some(index) = items.iter().position(|item| item.kind == memorized.kind && item.insert_text == memorized.insert_text)
                {
                    return index;
                }
                select_first(items)
            }
        }
    }

    pub fn memorize(&mut self, document: &TextDocument, languages: &Languages, position: Position, item: &CompletionItem) {
        let language = &document.language_id;
        match self {
            Memory::First => {}
            Memory::RecentlyUsed { cache, seq } => {
                let value = MemItem { kind: item.kind, insert_text: item.insert_text.clone(), touch: *seq };
                *seq += 1;
                lru_set(cache, format!("{language}/{}", item.label), value);
            }
            Memory::RecentlyUsedByPrefix { trie, seq } => {
                let value = MemItem { kind: item.kind, insert_text: item.insert_text.clone(), touch: *seq };
                *seq += 1;
                trie.insert(format!("{language}/{}", word_until(document, languages, position)), value);
            }
        }
    }

    /// `JSON.stringify(strategy)`: `None` for `NoMemory`, whose `toJSON` gives `undefined`. `PrefixMemory.toJSON`
    /// renumbers the remembered touches as it sorts them, as upstream's does.
    pub fn to_json(&mut self) -> Option<String> {
        let entry = |key: &str, item: &MemItem| json!([key, { "touch": item.touch, "type": item.kind, "insertText": item.insert_text }]);
        match self {
            Memory::First => None,
            Memory::RecentlyUsed { cache, .. } => Some(Value::Array(cache.iter().map(|(key, item)| entry(key, item)).collect()).to_string()),
            Memory::RecentlyUsedByPrefix { trie, .. } => {
                let mut keys: Vec<(String, u64)> = trie.iter().map(|(key, item)| (key.clone(), item.touch)).collect();
                keys.sort_by(|a, b| b.1.cmp(&a.1));
                let mut entries = Vec::new();
                for (touch, (key, _)) in keys.into_iter().enumerate() {
                    let item = trie.get_mut(&key).expect("a key of the trie");
                    item.touch = touch as u64;
                    if touch < PREFIX_SAVED {
                        entries.push(entry(&key, item));
                    }
                }
                Some(Value::Array(entries).to_string())
            }
        }
    }

    /// `fromJSON` of the stored text; text that does not parse leaves the memory empty.
    pub fn from_json(&mut self, raw: &str) {
        let Ok(Value::Array(data)) = serde_json::from_str::<Value>(raw) else { return };
        let entries: Vec<(String, MemItem)> = data.iter().filter_map(|entry| Some((entry[0].as_str()?.to_owned(), mem_item(&entry[1])))).collect();
        match self {
            Memory::First => {}
            Memory::RecentlyUsed { cache, seq } => {
                cache.clear();
                for (key, mut item) in entries {
                    item.touch = 0;
                    lru_set(cache, key, item);
                }
                *seq = cache.len() as u64;
            }
            Memory::RecentlyUsedByPrefix { trie, seq } => {
                trie.clear();
                if let Some((_, first)) = entries.first() {
                    *seq = first.touch + 1;
                }
                trie.extend(entries);
            }
        }
    }
}

fn mem_item(value: &Value) -> MemItem {
    let kind = match &value["type"] {
        Value::String(name) => kind_from_string(name),
        kind => kind.as_u64().unwrap_or(KIND_PROPERTY),
    };
    MemItem { kind, insert_text: value["insertText"].as_str().unwrap_or_default().to_owned(), touch: value["touch"].as_u64().unwrap_or(0) }
}

/// `LRUCache.set`: the entry becomes the most recent; past the limit the oldest go.
fn lru_set(cache: &mut Vec<(String, MemItem)>, key: String, value: MemItem) {
    cache.retain(|(stored, _)| *stored != key);
    cache.push((key, value));
    if cache.len() > LRU_LIMIT {
        cache.drain(..cache.len() - LRU_TRIMMED);
    }
}

/// `model.getWordUntilPosition(pos).word`.
fn word_until(document: &TextDocument, languages: &Languages, position: Position) -> String {
    match document.word_at(languages, position.line, position.column) {
        Some(word) if word.start < position.column => document.lines[position.line].chars().skip(word.start).take(position.column - word.start).collect(),
        _ => String::new(),
    }
}

/// `getLineContent(lineNumber).substr(column - 10, column - 1)` with the 1-based column, in UTF-16 units: a
/// negative start counts from the line's end.
fn line_suffix(line: &str, column: usize) -> String {
    let units: Vec<u16> = line.encode_utf16().collect();
    let column = crate::editor::utf16_column(line, column) as isize + 1;
    let start = column - 10;
    let start = if start < 0 { (units.len() as isize + start).max(0) } else { start.min(units.len() as isize) } as usize;
    let end = (start + (column - 1).max(0) as usize).min(units.len());
    String::from_utf16_lossy(&units[start..end])
}

/// `CompletionItemKinds.fromString`, not strict: older stored memories name the kind.
pub(crate) fn kind_from_string(name: &str) -> u64 {
    const NAMES: [(&str, u64); 31] = [
        ("method", 0), ("function", 1), ("constructor", 2), ("field", 3), ("variable", 4), ("class", 5), ("struct", 6), ("interface", 7),
        ("module", 8), ("property", 9), ("event", 10), ("operator", 11), ("unit", 12), ("value", 13), ("constant", 14), ("enum", 15),
        ("enum-member", 16), ("enumMember", 16), ("keyword", 17), ("snippet", 28), ("text", 18), ("color", 19), ("file", 20), ("reference", 21),
        ("customcolor", 22), ("folder", 23), ("type-parameter", 24), ("typeParameter", 24), ("account", 25), ("issue", 26), ("tool", 27),
    ];
    NAMES.iter().find(|(known, _)| *known == name).map_or(KIND_PROPERTY, |(_, kind)| *kind)
}

#[cfg(test)]
mod tests;
