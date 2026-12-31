// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MEM-26: names that mean one thing (TS is TypeScript) share a node of the graph, and facts hold for a span of time.
//! REL-11: which names of a text may lead to an entity, so that common words do not pull in the whole graph.
//! Written rules only.

use crate::text::words::{content_words, is_stopword};
use crate::time;
use knox_util::js;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// The preferred name comes first.
const GROUPS: [&[&str]; 11] = [
    &["TypeScript", "TS", "Typescript"],
    &["JavaScript", "JS", "Javascript", "ECMAScript"],
    &["Kubernetes", "k8s", "K8s"],
    &["PostgreSQL", "Postgres"],
    &["MongoDB", "Mongo"],
    &["Node.js", "NodeJS", "nodejs"],
    &["Next.js", "NextJS", "nextjs"],
    &["VS Code", "VSCode", "vscode"],
    &["C++", "cpp", "cxx"],
    &["C#", "csharp"],
    &["WebSocket", "WebSockets"],
];

/// `normalizeEntityName`: lower case, single spaces.
pub fn normalize(name: &str) -> String {
    let words: Vec<&str> = name.split(js::is_space).filter(|word| !word.is_empty()).collect();
    words.join(" ").to_lowercase()
}

/// `entityNameKey`: also without `.`, `-`, `_` and `/`, so `Node.js` is `nodejs`.
pub fn key(name: &str) -> String {
    normalize(name).replace(['.', '-', '_', '/'], "")
}

/// All names of the groups.
pub fn known_names() -> impl Iterator<Item = &'static str> {
    GROUPS.into_iter().flatten().copied()
}

/// The names that mean the same as `name`, with `name` itself.
pub fn alias_group(name: &str) -> Option<&'static [&'static str]> {
    let (normalized, key_of_name) = (normalize(name), key(name));
    let is = |text: &str| !text.is_empty() && (text == normalized || text == key_of_name);
    GROUPS.into_iter().find(|group| group.iter().any(|alias| is(&normalize(alias)) || is(&key(alias))))
}

pub fn preferred(name: &str) -> &str {
    alias_group(name).map_or(js::trim(name), |group| group[0])
}

/// The other names of the thing.
pub fn aliases(name: &str) -> impl Iterator<Item = &'static str> + use<> {
    let own = key(name);
    alias_group(name).unwrap_or_default().iter().copied().filter(move |alias| key(alias) != own)
}

pub fn same_thing(a: &str, b: &str) -> bool {
    alias_group(a).is_some_and(|group| alias_group(b) == Some(group))
}

/// Does a fact with these bounds hold at `at_ms`? No bound is open, and the end is excluded, so a fact that was superseded
/// just now is gone.
pub fn is_valid_at(valid_from: Option<&str>, valid_to: Option<&str>, at_ms: i64) -> bool {
    valid_from.and_then(time::parse).is_none_or(|from| from <= at_ms) && valid_to.and_then(time::parse).is_none_or(|to| to > at_ms)
}

/// `needle` in `text` with no letter, digit or `_` beside it, in any case (`hasWordBoundary`). Retrieval asks this for every
/// candidate and name, so no pattern is compiled.
pub fn has_word(text: &str, needle: &str) -> bool {
    let needle = js::trim(needle);
    if needle.is_empty() {
        return false;
    }
    if !needle.is_ascii() {
        return has_word_at(&text.to_lowercase(), needle.to_lowercase().as_bytes());
    }
    has_word_at(text, needle.as_bytes())
}

fn has_word_at(text: &str, needle: &[u8]) -> bool {
    // A byte of another alphabet is no part of a word here.
    let in_word = |byte: Option<&u8>| byte.is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_');
    let text = text.as_bytes();
    text.windows(needle.len()).enumerate().any(|(at, window)| {
        window.eq_ignore_ascii_case(needle) && !in_word(at.checked_sub(1).and_then(|before| text.get(before))) && !in_word(text.get(at + needle.len()))
    })
}

/// The text has `name` or another name of the thing.
pub fn mentions(text: &str, name: &str) -> bool {
    has_word(text, name) || aliases(name).any(|alias| has_word(text, alias))
}

/// The words of a query that are such names, also short ones like `TS`.
pub fn known_alias_tokens(query: &str) -> Vec<&str> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| js::regex("[A-Za-z0-9+#]+"));
    let mut seen = HashSet::new();
    TOKEN.find_iter(query).map(|token| token.as_str()).filter(|token| alias_group(token).is_some() && seen.insert(key(token))).collect()
}

/// Quoted words and names in CamelCase, CAPITALS or snake_case, each once (`extractEntityLikeTokens`).
pub fn name_like_tokens(text: &str) -> Vec<&str> {
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| js::regex(r#""[^"]{3,}"|'[^']{3,}'|`[^`]{3,}`"#));
    static NAME: LazyLock<Regex> = LazyLock::new(|| {
        js::regex(r"\b[A-Z][a-zA-Z0-9]*(?:[A-Z][a-zA-Z0-9]+)+\b|\b[A-Z]{2,}[a-zA-Z0-9]*\b|\b[a-z][a-zA-Z0-9]*(?:_[a-zA-Z0-9]+)+\b|\b[a-z]+[A-Z][a-zA-Z0-9]*\b")
    });
    let quoted = QUOTED.find_iter(text).map(|found| js::trim(&found.as_str()[1..found.len() - 1]));
    let mut seen = HashSet::new();
    quoted.chain(NAME.find_iter(text).map(|found| found.as_str())).filter(|name| !name.is_empty() && seen.insert(name.to_lowercase())).collect()
}

/// Common nouns that are entities only when the question names them.
static COMMON_NOUNS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    "file files user users config error errors memory test tests data item items name type value code text line path list object string number class \
     function method module system service client server request response index key id"
        .split_whitespace()
        .collect()
});

pub fn is_common_noun(name: &str) -> bool {
    let name = js::trim(name).to_lowercase();
    let words = content_words(&name);
    COMMON_NOUNS.contains(name.as_str()) || (!words.is_empty() && words.iter().all(|word| COMMON_NOUNS.contains(word.as_str())))
}

/// Up to 4 characters, or a common noun: such a name is looked up whole, never as a part of a word.
pub fn needs_whole_match(name: &str) -> bool {
    let len = js::len(js::trim(name));
    (len > 0 && len <= 4) || is_common_noun(name)
}

pub fn is_asked_for(query: &str, name: &str) -> bool {
    let name = js::trim(name);
    !name.is_empty() && (mentions(query, name) || name_like_tokens(query).iter().any(|token| token.to_lowercase() == name.to_lowercase()))
}

/// The words of a question to look up entities by, with their other names (`entitySearchTerms`).
pub fn search_terms(query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut terms: Vec<String> = Vec::new();
    let mut push = |raw: &str| {
        let term = js::trim(raw);
        let key = term.to_lowercase();
        let known = js::len(term) >= 3 || alias_group(term).is_some();
        if known && !seen.contains(&key) && !is_stopword(&key) && (!is_common_noun(term) || is_asked_for(query, term)) {
            seen.insert(key);
            terms.push(term.into());
        }
    };
    let own: Vec<String> = name_like_tokens(query).into_iter().map(str::to_owned).chain(content_words(query)).collect();
    own.iter().for_each(|term| push(term));
    let short = known_alias_tokens(query);
    short.iter().for_each(|term| push(term));
    for alias in own.iter().map(String::as_str).chain(short).flat_map(aliases) {
        push(alias);
    }
    terms
}

/// Whether a neighbour in the graph may bring in the memories that name it.
pub fn leads_to_memories(query: &str, name: &str) -> bool {
    let name = js::trim(name);
    if name.is_empty() || is_stopword(name) {
        return false;
    }
    if js::len(name) < 3 {
        return alias_group(name).is_some() && is_asked_for(query, name);
    }
    !is_common_noun(name) || is_asked_for(query, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_thing_has_many_names() {
        assert_eq!(alias_group("ts"), alias_group("TypeScript"));
        assert!(same_thing("node.js", "NodeJS") && same_thing("vs  code", "vscode") && !same_thing("TS", "JS") && !same_thing("foo", "foo"));
        for (name, wanted) in [("ts", "TypeScript"), ("nodejs", "Node.js"), ("Next-JS", "Next.js"), (" Redis ", "Redis"), ("", "")] {
            assert_eq!(preferred(name), wanted, "{name}");
        }
        assert_eq!(aliases("k8s").collect::<Vec<_>>(), ["Kubernetes"]);
        assert_eq!(aliases("Redis").count(), 0);
        assert_eq!(known_alias_tokens("Does TS or ts beat C++ and redis on k8s?"), ["TS", "C++", "k8s"]);
    }

    #[test]
    fn mentions_are_whole_words() {
        for (text, name, found) in [
            ("we use TS here", "TypeScript", true),
            ("lots of tests", "TypeScript", false),
            ("C++ code", "cpp", true),
            ("the redis_cache", "redis", false),
            ("Redis.", "redis", true),
            ("", "redis", false),
        ] {
            assert_eq!(mentions(text, name), found, "{text}");
        }
    }

    #[test]
    fn terms_of_a_question() {
        assert_eq!(name_like_tokens("wire AuthService to `the cache` and MAX_LEN, HTTP or snake_case"), ["the cache", "AuthService", "HTTP", "snake_case"]);
        assert_eq!(search_terms("wire AuthService tokens"), ["AuthService", "wire", "tokens"]);
        assert!(search_terms("*").is_empty() && search_terms("how do we do it").is_empty());
    }

    #[test]
    fn same_names_as_typescript() {
        #[derive(serde::Deserialize)]
        struct Question {
            query: String,
            tokens: Vec<String>,
            terms: Vec<String>,
            asked: Vec<bool>,
            leads: Vec<bool>,
        }
        #[derive(serde::Deserialize)]
        struct Cases {
            queries: Vec<Question>,
            names: Vec<String>,
            whole: Vec<bool>,
        }
        let cases: Cases = crate::testing::fixture("text/names.json");
        assert_eq!(cases.names.iter().map(|name| needs_whole_match(name)).collect::<Vec<_>>(), cases.whole);
        for Question { query, tokens, terms, asked, leads } in cases.queries {
            assert_eq!(name_like_tokens(&query), tokens, "{query}");
            assert_eq!(search_terms(&query), terms, "{query}");
            assert_eq!(cases.names.iter().map(|name| is_asked_for(&query, name)).collect::<Vec<_>>(), asked, "{query}");
            assert_eq!(cases.names.iter().map(|name| leads_to_memories(&query, name)).collect::<Vec<_>>(), leads, "{query}");
        }
    }

    #[test]
    fn spans_of_time() {
        let now = time::parse("2026-06-01 12:00:00").unwrap();
        for (from, to, valid) in [
            (None, None, true),
            (Some("2026-06-01 12:00:00"), None, true),
            (Some("2026-06-01T12:00:01Z"), None, false),
            (None, Some("2026-06-01 12:00:00"), false),
            (None, Some("2026-06-02"), true),
            (Some("someday"), Some(""), true),
        ] {
            assert_eq!(is_valid_at(from, to, now), valid, "{from:?} {to:?}");
        }
    }
}
