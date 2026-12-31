// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Lexical search over the records (ORG-003): FTS5 with `unicode61` and BM25. No embeddings, no vector index, no neural
//! reranking (contract I-1).
//!
//! The indexed text has two additions, so that plain words find code: runs of CJK characters get their overlapping pairs, so
//! 迁移 finds 每个迁移都要写; and identifiers in camel case get their parts, so `queue` finds `mergeQueue`.

use crate::types::{ParsedRow, RowKind};
use knox_brain::text::cjk::{bigrams, has_cjk, is_cjk};
use knox_util::js;
use serde_json::Value;

const MAX_INDEX_CHARS: usize = 64_000;
const MAX_QUERY_TERMS: usize = 32;

/// `merge`, `Queue` of `mergeQueue`; `HTTP`, `Server` of `HTTPServer`.
fn camel_parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    for word in re!(r"\b[A-Za-z][a-z0-9]*(?:[A-Z][a-z0-9]*)+\b").find_iter(text) {
        let word = word.as_str();
        let bytes = word.as_bytes();
        let starts_part =
            |at: usize| bytes[at].is_ascii_uppercase() && (!bytes[at - 1].is_ascii_uppercase() || bytes.get(at + 1).is_some_and(u8::is_ascii_lowercase));
        let mut start = 0;
        let mut found = Vec::new();
        for at in (1..word.len()).filter(|at| starts_part(*at)) {
            found.push(&word[start..at]);
            start = at;
        }
        found.push(&word[start..]);
        if found.len() > 1 {
            parts.append(&mut found);
        }
    }
    parts
}

/// The text in the index: the source, then the pairs of CJK characters and the parts of identifiers.
pub fn index_text(text: &str) -> String {
    let source = js::truncate(text, MAX_INDEX_CHARS);
    let pairs = bigrams(source);
    let extra: Vec<&str> = pairs.iter().map(String::as_str).chain(camel_parts(source)).collect();
    if extra.is_empty() { source.into() } else { format!("{source}\n{}", extra.join(" ")) }
}

/// The `MATCH` expression of a query in plain words; `None` when it has none. Every term is quoted, so a query cannot be FTS
/// syntax. BM25 ranks what has any of the terms, and Latin terms match as prefixes.
pub fn match_query(query: &str) -> Option<String> {
    let mut terms: Vec<String> = Vec::new();
    let mut add = |term: String| {
        if terms.len() < MAX_QUERY_TERMS && !terms.contains(&term) {
            terms.push(term);
        }
    };
    let mut rest = String::with_capacity(query.len());
    let mut run = String::new();
    for c in query.chars().map(Some).chain([None]) {
        match c {
            Some(c) if is_cjk(c) => run.push(c),
            c => {
                if !run.is_empty() {
                    if run.chars().nth(1).is_none() {
                        add(format!("\"{run}\""));
                    }
                    bigrams(&run).into_iter().for_each(|pair| add(format!("\"{pair}\"")));
                    run.clear();
                    rest.push(' ');
                }
                rest.extend(c);
            }
        }
    }
    for word in re!(r"[\p{L}\p{N}]+").find_iter(&rest.to_lowercase()).map(|word| word.as_str()).filter(|word| !has_cjk(word)) {
        add(format!("\"{word}\"*"));
    }
    if terms.is_empty() { None } else { Some(terms.join(" OR ")) }
}

/// The text of a row that is worth finding, a part per line. Kinds without prose have none.
pub fn searchable_text(kind: RowKind, row: &ParsedRow) -> String {
    let row = Value::Object(row.fields().clone());
    let mut parts: Vec<&str> = Vec::new();
    // `key`, `list.*` for a list of texts, or `list.*.key`.
    for path in paths_of(kind) {
        match path.split_once(".*") {
            Some((list, key)) => {
                let items = row.pointer(&format!("/{list}")).and_then(Value::as_array).into_iter().flatten();
                let keys: Vec<&str> = key.split('.').filter(|key| !key.is_empty()).collect();
                if keys.is_empty() {
                    parts.extend(items.filter_map(Value::as_str));
                } else {
                    parts.extend(items.flat_map(|item| keys.iter().filter_map(|key| item[*key].as_str())));
                }
            }
            None => parts.extend(row.pointer(&format!("/{path}")).and_then(Value::as_str)),
        }
    }
    parts.retain(|part| !part.is_empty());
    parts.join("\n")
}

/// `list.*.a.b` means `a` and `b` of each item.
fn paths_of(kind: RowKind) -> &'static [&'static str] {
    match kind {
        RowKind::Epic => &["title", "intent", "successMetric"],
        RowKind::Ticket => &["title", "description", "acceptance.*.text", "scope.*"],
        RowKind::Rfc => &["title", "problem", "options.*.title.summary", "decision", "consequences", "interfaces.*"],
        RowKind::Review => &["findings.*.file.message"],
        RowKind::Memo => &["subject", "body"],
        RowKind::Decision => &["question", "options.*.label.consequence", "answer/text"],
        RowKind::Handoff => &["stateOfWork", "nextStep", "gotchas.*"],
        RowKind::Incident => &["trigger", "timeline.*.summary", "postmortem/rootCause"],
        RowKind::TestReport => &["runs.*.command", "newTests.*"],
        RowKind::ScopeChange => &["reason", "note", "paths.*"],
        RowKind::Roadmap => &["title", "goal", "milestones.*.title", "items.*.title.intent"],
        RowKind::Team => &["name", "ownedPaths.*"],
        RowKind::ChangeRequest | RowKind::Standup | RowKind::Ledger | RowKind::Seat => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_has_parts_of_identifiers_and_pairs_of_cjk() {
        assert_eq!(index_text("fix mergeQueue and HTTPServer"), "fix mergeQueue and HTTPServer\nmerge Queue HTTP Server");
        assert_eq!(index_text("每个迁移 aB"), "每个迁移 aB\n每个 个迁 迁移 a B");
        assert_eq!(index_text("plain words, snake_case, ABC"), "plain words, snake_case, ABC");
        assert_eq!(index_text("aB1cDe x2Y XMLHttpRequest iOS éaB aBé"), "aB1cDe x2Y XMLHttpRequest iOS éaB aBé\na B1c De x2 Y XML Http Request i OS a B a B");
        assert_eq!(index_text("plain words"), "plain words");
    }

    #[test]
    fn every_term_is_quoted() {
        assert_eq!(match_query("say \"hi\" OR x*").unwrap(), "\"say\"* OR \"hi\"* OR \"or\"* OR \"x\"*");
        assert_eq!(match_query("迁移测试").unwrap(), "\"迁移\" OR \"移测\" OR \"测试\"");
        assert_eq!(match_query("迁 fix 迁").unwrap(), "\"迁\" OR \"fix\"*");
        assert_eq!(match_query("Straße ÀB_c d-e").unwrap(), "\"straße\"* OR \"àb\"* OR \"c\"* OR \"d\"* OR \"e\"*");
        assert_eq!(match_query("a迁移b").unwrap(), "\"迁移\" OR \"a\"* OR \"b\"*");
        assert_eq!(match_query("!!! ---"), None);
    }
}
