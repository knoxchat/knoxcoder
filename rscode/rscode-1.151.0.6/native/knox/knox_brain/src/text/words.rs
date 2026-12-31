// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The words of a text that say what it is about (REL-01), and whether a message continues the task at hand.

use super::cjk;
use indexmap::IndexMap;
use knox_util::js;
use regex::Regex;
use std::collections::HashSet;
use std::hash::Hash;
use std::sync::LazyLock;

/// A message under this length without content words continues the conversation.
pub const SHORT_CONTINUATION_CHARS: usize = 40;

/// Shared by retrieval and topic keywords. It has the filler of a follow-up ("ok now"), which must never be searched for.
static STOPWORDS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    "the a an is are was were be been being have has had do does did will would could should may might shall can to of in for on with at by from as this \
     that it its i me my we our you your and or but not just also like well yes yeah yep no ok okay sure please now then than too very still here there so \
     if into up out about over again further once only own same think know want need get let make see how what why when where who which continue continuing \
     continued"
        .split_whitespace()
        .collect()
});

pub fn is_stopword(word: &str) -> bool {
    STOPWORDS.contains(word) || STOPWORDS.contains(word.to_lowercase().as_str())
}

/// Words that say little about a subject in a coding project: they weigh less in coverage and start no learned link.
static GENERIC: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    "write make use using used add adding added create change changed update updated fix fixed fixing build run running runs set get new old need needs want \
     work works working code file files thing things help show check implement try find convert say says one two first last put without instead getting see \
     seeing look error errors issue problem wrong fail fails failed failing broke broken test tests function functions method class variable value values \
     return returns name names line lines message string number list explain difference between many much every each some any all more \
     recall remember remind memory memories note notes tell know \
     src lib dist packages apps pkg index main app ts tsx js jsx py rs go md json yaml yml toml sql"
        .split_whitespace()
        .collect()
});

/// `GENERIC_TERMS`.
pub fn is_generic(word: &str) -> bool {
    GENERIC.contains(word)
}

/// The distinct words of `text` without stopwords, lower case; pairs of characters for CJK, which come first.
pub fn content_words(text: &str) -> Vec<String> {
    let mut words = cjk::bigrams(text);
    let mut seen: HashSet<String> = words.iter().cloned().collect();
    let word_char = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    for word in text.to_lowercase().split(|c| !word_char(c)) {
        if word.len() >= 2 && word != "near" && !STOPWORDS.contains(word) && !seen.contains(word) {
            seen.insert(word.into());
            words.push(word.into());
        }
    }
    words
}

/// Shared share of two sets; 0 when either is empty.
pub fn jaccard<T: Eq + Hash>(a: &HashSet<T>, b: &HashSet<T>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let shared = a.intersection(b).count();
    shared as f64 / (a.len() + b.len() - shared) as f64
}

pub fn word_set(text: &str) -> HashSet<String> {
    content_words(text).into_iter().collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    Continuation,
    NewTask,
}

/// Does the message go on with the topic, or start something new? `topic_shift` is the setting `topic_shift_jaccard`.
pub fn detect_intent(message: &str, topic_keywords: &str, topic_shift: f64) -> Intent {
    static CONTINUES: LazyLock<Regex> = LazyLock::new(|| {
        js::regex(
            r"(?i)^(?:please\s+)?(?:continue|ok|okay|yes|yeah|yep|sure|and then|also|same for|do the same|keep going|go on|proceed)(?:\s*,?\s*(?:continue|please|now|then))?\b",
        )
    });
    static NEW_QUESTION: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)^(?:new question|new task|different question)\s*:?\s*"));
    let message = js::trim(message);
    if message.is_empty() {
        return Intent::Continuation;
    }
    if NEW_QUESTION.is_match(message) {
        return Intent::NewTask;
    }
    if let Some(prefix) = CONTINUES.find(message) {
        let rest = word_set(&message[prefix.end()..]);
        let on_topic = || !topic_keywords.is_empty() && jaccard(&rest, &word_set(topic_keywords)) >= topic_shift;
        return if rest.len() <= 1 || on_topic() { Intent::Continuation } else { Intent::NewTask };
    }
    if content_words(message).is_empty() { Intent::Continuation } else { Intent::NewTask }
}

/// The words of a memory that its writer gave no keywords for: up to 20, the most frequent first.
pub fn keywords(text: &str) -> String {
    static FILLER: LazyLock<HashSet<&str>> = LazyLock::new(|| {
        "the a an is are was were be been being have has had do does did will would could should may might shall can to of in for on with at by from as \
         into through during before after above below between under again further then once here there when where why how all each every both few more \
         most other some such no nor not only own same so than too very just because but and or if this that these those it its i me my we our you your \
         he she they them what"
            .split_whitespace()
            .collect()
    });
    let text = text.to_lowercase();
    let mut counts: IndexMap<&str, usize> = IndexMap::new();
    for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')) {
        if word.len() > 2 && !FILLER.contains(word) {
            *counts.entry(word).or_default() += 1;
        }
    }
    counts.sort_by(|_, a, _, b| b.cmp(a));
    counts.keys().take(20).copied().collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{fixture, fixture_path};

    #[test]
    fn content_words_drop_filler_and_keep_cjk_pairs() {
        assert_eq!(content_words("now update the README"), ["update", "readme"]);
        let words = content_words("我要给用户表加一个字段，迁移怎么写");
        assert!(words.contains(&"迁移".into()) && words.contains(&"怎么".into()));
        assert_eq!(content_words("Rate-limiter NEAR rate-limiter, é2e x"), ["rate-limiter", "2e"]);
        assert!(content_words("  ").is_empty());
        assert!(is_stopword("The") && !is_stopword("theme"));
    }

    #[test]
    fn same_words_as_typescript() {
        #[derive(serde::Deserialize)]
        struct Case {
            text: String,
            words: Vec<String>,
            /// What the FTS triggers index.
            expanded: String,
            /// `lex_extra`.
            parts: String,
        }
        let cases: Vec<Case> = fixture("text/words.json");
        assert!(cases.len() >= 15);
        for case in cases {
            assert_eq!(content_words(&case.text), case.words, "{}", case.text);
            assert_eq!(cjk::expand(&case.text), case.expanded);
            assert_eq!(super::super::ident::parts_text(&[&case.text, "RateLimiter"]), case.parts);
        }
        assert_eq!(cjk::expand_sql("new.content").unwrap() + "\n", std::fs::read_to_string(fixture_path("text/expand.sql")).unwrap());
    }

    #[test]
    fn same_intents_as_typescript() {
        let cases: Vec<(String, String, String)> = fixture("text/intents.json");
        assert!(cases.len() >= 40);
        for (message, topic, intent) in cases {
            let expected = if intent == "continuation" { Intent::Continuation } else { Intent::NewTask };
            assert_eq!(detect_intent(&message, &topic, 0.35), expected, "{message} / {topic}");
        }
    }

    #[test]
    fn keywords_are_the_frequent_words() {
        assert_eq!(keywords("The cache of the build-cache is a cache: Redis, redis_1 and 数据库"), "cache, build-cache, redis, redis_1");
        assert_eq!(keywords(""), "");
        assert_eq!(keywords(&(0..30).map(|n| format!("word{n} ")).collect::<String>()).split(", ").count(), 20);
    }
}
