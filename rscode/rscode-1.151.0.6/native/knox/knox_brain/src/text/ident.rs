// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The parts of compound identifiers (FIX-27).
//!
//! The tokenizer keeps `fetchWithRetry` as one word, so a question about "retry" never met it. The parts of every compound
//! name in a memory go to a column of their own (`lex_extra`), which the FTS triggers index beside the content. Names with
//! `_`, `-` or `.` are split by the tokenizer already. The parts come from the text, so an erase blanks them with it.

use knox_util::js;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// Most distinct parts kept for one memory.
pub const PARTS_MAX: usize = 96;

/// `fetchWithRetry`: fetch, with, retry. `HTTPServerV2`: http, server, v, 2. Empty when the name is not compound.
pub fn split(name: &str) -> Vec<String> {
    static RULES: LazyLock<[Regex; 4]> =
        LazyLock::new(|| ["([a-z0-9])([A-Z])", "([A-Z]+)([A-Z][a-z])", "([A-Za-z])([0-9])", "([0-9])([A-Za-z])"].map(js::regex));
    let spaced = RULES.iter().fold(name.to_owned(), |text, rule| rule.replace_all(&text, "$1 $2").into_owned());
    let parts: Vec<_> = spaced.split(js::is_space).filter(|part| !part.is_empty()).map(str::to_lowercase).collect();
    if parts.len() > 1 { parts } else { Vec::new() }
}

/// The compound names of `text` with their parts, in order, each once.
pub fn compounds(text: &str) -> Vec<(&str, Vec<String>)> {
    static COMPOUND: LazyLock<Regex> =
        LazyLock::new(|| js::regex("[A-Za-z][A-Za-z0-9]*(?:[a-z0-9][A-Z]|[A-Z]{2}[a-z]|[A-Za-z][0-9]|[0-9][A-Za-z])[A-Za-z0-9]*"));
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for found in COMPOUND.find_iter(text) {
        let key = found.as_str().to_lowercase();
        if seen.contains(&key) {
            continue;
        }
        let parts = split(found.as_str());
        if !parts.is_empty() {
            seen.insert(key);
            out.push((found.as_str(), parts));
        }
    }
    out
}

/// The `lex_extra` of a memory; empty when its texts have no compound name. " . " keeps two names from forming a phrase.
pub fn parts_text(texts: &[&str]) -> String {
    let mut groups: Vec<String> = Vec::new();
    let mut count = 0;
    for (_, parts) in texts.iter().flat_map(|text| compounds(text)) {
        let group = parts.join(" ");
        if groups.contains(&group) {
            continue;
        }
        if count + parts.len() > PARTS_MAX {
            break;
        }
        count += parts.len();
        groups.push(group);
    }
    groups.join(" . ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_their_parts() {
        for (name, parts) in [
            ("fetchWithRetry", vec!["fetch", "with", "retry"]),
            ("RateLimiter", vec!["rate", "limiter"]),
            ("HTTPServerV2", vec!["http", "server", "v", "2"]),
            ("retry", vec![]),
            ("README", vec![]),
        ] {
            assert_eq!(split(name), parts, "{name}");
        }
        assert_eq!(compounds("Call fetchWithRetry, then FetchWithRetry and x.").len(), 1);
        assert_eq!(parts_text(&["RateLimiter wraps fetchWithRetry", "RateLimiter"]), "rate limiter . fetch with retry");
        assert_eq!(parts_text(&["nothing here"]), "");
    }
}
