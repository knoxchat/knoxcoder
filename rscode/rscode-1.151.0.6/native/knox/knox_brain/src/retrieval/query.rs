// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What to search for when the user says something (REL-01).
//!
//! The raw text of a follow-up ("continue", "ok now do it") must not be searched. This module drops the filler, adds the
//! topic at hand and the last message of substance to a follow-up, and writes the FTS5 query. What the user sees and the
//! goal of the turn stay the message itself; only the search is rewritten.

use crate::store::filters::AsOf;
use crate::store::{Db, episodic, topics};
use crate::text::cjk::has_cjk;
use crate::text::when::Day;
use crate::text::words::{Intent, SHORT_CONTINUATION_CHARS, content_words, detect_intent, jaccard, word_set};
use crate::time;
use anyhow::Result;
use knox_util::js;
use regex::Regex;
use std::sync::LazyLock;

/// Most words of an expanded query (`RETRIEVAL_QUERY_WORD_CAP`).
pub const WORDS_MAX: usize = 16;
/// At most so many terms, the longest, have to match together: more of them find nothing.
const AND_TERMS_MAX: usize = 3;
/// Words that a follow-up takes from the last message of substance.
const LAST_TURN_WORDS: usize = 12;
/// T6: a new task that still shares this much with the topic at hand is expanded like a follow-up. Below it the topic
/// changed, and words of the last message must stay out.
const SAME_TOPIC_JACCARD: f64 = 0.15;
/// The shift of topic that [`detect_intent`] assumes where no setting applies.
const TOPIC_SHIFT: f64 = 0.35;

/// `RetrievalQueryResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetrievalQuery {
    pub intent: Intent,
    /// The words of `text`.
    pub words: Vec<String>,
    /// What is searched for; empty when nothing can be.
    pub text: String,
    /// For the lexical index; `None` when nothing can be searched.
    pub fts: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct ExpandInput<'a> {
    pub message: &'a str,
    /// The topic at hand with its keywords, or nothing.
    pub topic: &'a str,
    pub last_turn: Option<&'a str>,
    /// `retrieval_continuation_expand`.
    pub expand: bool,
    /// `topic_shift_jaccard`.
    pub topic_shift: f64,
    /// `fts5_use_and_for_content`.
    pub use_and: bool,
}

impl<'a> ExpandInput<'a> {
    pub const fn new(message: &'a str) -> Self {
        Self { message, topic: "", last_turn: None, expand: true, topic_shift: TOPIC_SHIFT, use_and: true }
    }
}

/// A text that the working memory holds, for the last message of substance.
#[derive(Clone, Copy, Debug)]
pub struct HeldText<'a> {
    pub content: &'a str,
    pub source: &'a str,
    pub added_at: i64,
}

/// The FTS5 `MATCH` for `query` (`buildFts5Query`). Its words have to match together unless `use_and` is off or one of them
/// is a CJK pair; quoted phrases stay whole; the words of `or_terms` are alternatives.
pub fn fts_query<S: AsRef<str>>(query: &str, use_and: bool, or_terms: &[S]) -> Option<String> {
    static PHRASE: LazyLock<Regex> = LazyLock::new(|| js::regex(r#""([^"]+)""#));
    let phrases = PHRASE.find_iter(query).map(|phrase| phrase.as_str().to_owned());
    let mut terms = content_words(&PHRASE.replace_all(query, ""));
    let more: Vec<String> = or_terms.iter().flat_map(|term| content_words(term.as_ref())).filter(|term| !terms.contains(term)).map(quoted).collect();
    let use_and = use_and && !terms.iter().any(|term| has_cjk(term));
    if use_and && terms.len() > AND_TERMS_MAX {
        terms.sort_by_key(|term| std::cmp::Reverse(js::len(term)));
        terms.truncate(AND_TERMS_MAX);
    }
    let own: Vec<String> = phrases.chain(terms.into_iter().map(quoted)).collect();
    let own_clause = own.join(if use_and { " AND " } else { " OR " });
    match (own.is_empty(), more.is_empty()) {
        (true, true) => None,
        (false, true) => Some(own_clause),
        (true, false) => Some(more.join(" OR ")),
        (false, false) => Some(format!("({own_clause}) OR {}", more.join(" OR "))),
    }
}

/// A term as FTS5 reads it. No prefix search: the porter tokenizer finds nothing for `auth*`.
fn quoted(term: String) -> String {
    let is_word = term.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if is_word { term } else { format!("\"{}\"", term.replace('"', "")) }
}

/// The newest of `candidates` that says something of its own: not the current message, not a mere follow-up.
fn last_substantial_turn<'a>(candidates: impl IntoIterator<Item = &'a str>, message: &str) -> Option<&'a str> {
    let current = js::trim(message).to_lowercase();
    candidates.into_iter().map(js::trim).find(|text| {
        if text.is_empty() || text.to_lowercase() == current {
            return false;
        }
        let words = content_words(text).len();
        words >= 2 || (js::len(text) >= SHORT_CONTINUATION_CHARS && detect_intent(text, "", TOPIC_SHIFT) == Intent::NewTask)
    })
}

/// Expands a message into what to search for (`expandRetrievalQuery`). A follow-up gets the words of the topic and of the
/// last message of substance, and so does a new task on much the same topic.
pub fn expand(input: &ExpandInput<'_>) -> RetrievalQuery {
    let intent = detect_intent(input.message, input.topic, input.topic_shift);
    let own = content_words(input.message);
    let same_topic = || !input.topic.is_empty() && jaccard(&word_set(input.message), &word_set(input.topic)) >= SAME_TOPIC_JACCARD;
    let mut words = own.clone();
    if input.expand && (intent == Intent::Continuation || same_topic()) {
        words.extend(content_words(input.topic));
        words.extend(content_words(input.last_turn.unwrap_or_default()).into_iter().take(LAST_TURN_WORDS));
    }
    let words = words.into_iter().take_unique(WORDS_MAX);
    let text = words.join(" ");
    // The user's own words have to match. A follow-up without any takes one of the added words, else nothing would.
    let fts = if own.is_empty() { fts_query::<&str>(&text, false, &[]) } else { fts_query::<&str>(&own.join(" "), input.use_and, &[]) };
    RetrievalQuery { intent, words, text, fts }
}

trait TakeUnique: Iterator<Item = String> + Sized {
    fn take_unique(self, max: usize) -> Vec<String> {
        let mut unique: Vec<String> = Vec::new();
        for word in self {
            if unique.len() < max && !unique.contains(&word) {
                unique.push(word);
            }
        }
        unique
    }
}

impl<I: Iterator<Item = String>> TakeUnique for I {}

/// What to search for, from the topic of the session, its history and the working memory (`resolveRetrievalQuery`).
pub fn resolve(db: &Db, message: &str, session_id: Option<&str>, held: &[HeldText<'_>]) -> Result<RetrievalQuery> {
    let config = db.config();
    let mut topic = String::new();
    let mut turns = Vec::new();
    if let Some(session) = session_id.filter(|session| !session.is_empty()) {
        if let Some(found) = topics::latest_topic(db, session)? {
            topic = [found.topic, found.keywords].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ");
        }
        turns = episodic::last_user_messages(db, session, 8)?;
    }
    let mut held: Vec<&HeldText<'_>> = held.iter().filter(|item| matches!(item.source, "user" | "episodic")).collect();
    held.sort_by_key(|item| std::cmp::Reverse(item.added_at));
    let candidates = turns.iter().map(String::as_str).chain(held.iter().map(|item| item.content));
    Ok(expand(&ExpandInput {
        message,
        topic: &topic,
        last_turn: last_substantial_turn(candidates, message),
        expand: config.retrieval_continuation_expand,
        topic_shift: config.topic_shift_jaccard,
        use_and: config.fts5_use_and_for_content,
    }))
}

/// A search that the caller names itself, which is not expanded (`retrievalQueryOverride`).
pub fn given(message: &str, text: &str) -> RetrievalQuery {
    let text = js::trim(text);
    RetrievalQuery {
        intent: detect_intent(message, "", TOPIC_SHIFT),
        words: content_words(text),
        text: text.to_owned(),
        fts: fts_query::<&str>(text, true, &[]),
    }
}

// ── MEM-65: questions about the past ──────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsOfKind {
    Date,
    Relative,
    /// "originally", "used to": the past without a time.
    Originally,
}

/// The time a question is about, and the words that say so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsOfIntent {
    pub as_of: AsOf,
    pub phrase: String,
    pub kind: AsOfKind,
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// Reads the past time that a question names, by rule (`detectAsOfIntent`). `None`: it is about now. "Originally" and the
/// like name no time, so they search all of history, superseded facts included (FIX-30).
pub fn detect_as_of(text: &str, now_ms: i64) -> Option<AsOfIntent> {
    static ISO: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\b((?:20|19)\d{2}-\d{2}-\d{2})\b"));
    static MONTH: LazyLock<Regex> = LazyLock::new(|| {
        js::regex(
            r"\b(january|february|march|april|may|june|july|august|september|october|november|december|jan|feb|mar|apr|jun|jul|aug|sep|oct|nov|dec)\s+(20\d{2}|19\d{2})\b",
        )
    });
    static AGO: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\b(\d+)\s+(day|week|month|year)s?\s+ago\b"));
    static NEAR: LazyLock<[Regex; 4]> = LazyLock::new(|| [r"\byesterday\b", r"\blast\s+week\b", r"\blast\s+month\b", r"\blast\s+year\b"].map(js::regex));
    static ORIGINALLY: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\b(?:what did we use before|originally|previously|used to|back then|at the time)\b"));

    let at = |day: Day, phrase: &str, kind| Some(AsOfIntent { as_of: AsOf::At(time::to_sqlite(day.ms())), phrase: phrase.to_owned(), kind });
    let date = |year, month, day| Day { year, month, day, in_day: 0 };
    let raw = js::trim(text);
    if let Some(found) = ISO.find(raw) {
        let start = format!("{} 00:00:00", found.as_str());
        if time::parse(&start).is_some() {
            return Some(AsOfIntent { as_of: AsOf::At(start), phrase: found.as_str().to_owned(), kind: AsOfKind::Date });
        }
    }
    let lower = raw.to_lowercase();
    if let Some(found) = MONTH.captures(&lower) {
        let month = 1 + MONTHS.iter().position(|month| found[1].starts_with(month))? as i64;
        return at(date(found[2].parse().ok()?, month, 1), &found[0], AsOfKind::Date);
    }
    let now = Day::of(now_ms);
    if let Some(found) = AGO.captures(&lower) {
        // More than this is before any memory; JavaScript's date would be invalid.
        let n = found[1].parse::<i64>().unwrap_or(i64::MAX).min(100_000);
        let day = match &found[2] {
            "day" => Day { day: now.day - n, ..now },
            "week" => Day { day: now.day - 7 * n, ..now },
            "month" => Day { month: now.month - n, ..now },
            _ => Day { year: now.year - n, ..now },
        };
        return at(day, &found[0], AsOfKind::Relative);
    }
    let near = [
        ("yesterday", date(now.year, now.month, now.day - 1)),
        ("last week", Day { day: now.day - 7, ..now }),
        ("last month", date(now.year, now.month - 1, 1)),
        ("last year", date(now.year - 1, 1, 1)),
    ];
    if let Some((_, (phrase, day))) = NEAR.iter().zip(near).find(|(pattern, _)| pattern.is_match(&lower)) {
        return at(day, phrase, AsOfKind::Relative);
    }
    let phrase = ORIGINALLY.find(&lower)?.as_str().to_owned();
    Some(AsOfIntent { as_of: AsOf::History, phrase, kind: AsOfKind::Originally })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: &[&str] = &[];

    #[test]
    fn a_new_task_is_searched_for_with_its_own_words() {
        let query = expand(&ExpandInput::new("now update the README"));
        assert_eq!((query.intent, query.text.as_str(), query.fts.as_deref()), (Intent::NewTask, "update readme", Some("update AND readme")));
        assert_eq!(fts_query("ok now update the README please", true, NONE).as_deref(), Some("update AND readme"));
        assert_eq!(fts_query("build-cache invalidation", true, NONE).as_deref(), Some("\"build-cache\" AND invalidation"), "a hyphen is quoted");
        assert_eq!(fts_query("auth jwt", true, &["login", "signin", "auth"]).as_deref(), Some("(auth AND jwt) OR login OR signin"));
        assert_eq!(fts_query("\"exact words\" a bb ccc dddd eeeee", true, NONE).as_deref(), Some("\"exact words\" AND eeeee AND dddd AND ccc"));
        let migration = fts_query("我要给用户表加一个字段，迁移怎么写", true, NONE).unwrap();
        assert!(migration.contains("\"迁移\"") && migration.contains(" OR ") && !migration.contains(" AND "), "{migration}");
        assert_eq!(fts_query("迁移", true, &["schema"]).as_deref(), Some("(\"迁移\") OR schema"));
        assert_eq!((fts_query("the", true, NONE), fts_query("the", true, &["login"]).as_deref()), (None, Some("login")));
    }

    #[test]
    fn a_follow_up_takes_the_topic_and_the_last_turn() {
        let topic = "auth, jwt, oauth";
        let last_turn = Some("How should we implement JWT refresh tokens?");
        let query = expand(&ExpandInput { topic, last_turn, ..ExpandInput::new("continue") });
        assert_eq!(query.intent, Intent::Continuation);
        assert_eq!(query.words, ["auth", "jwt", "oauth", "implement", "refresh", "tokens"]);
        assert_eq!(query.fts.as_deref(), Some("auth OR jwt OR oauth OR implement OR refresh OR tokens"));
        let left = expand(&ExpandInput { topic, last_turn, ..ExpandInput::new("now update the README badges") });
        assert_eq!((left.intent, left.text.as_str()), (Intent::NewTask, "update readme badges"), "the topic changed");
        // T6: still on the topic.
        let stays = expand(&ExpandInput { topic: "auth, jwt, oauth, login", last_turn, ..ExpandInput::new("how should we rotate the jwt tokens?") });
        assert_eq!(stays.intent, Intent::NewTask);
        assert!(["jwt", "auth", "oauth", "refresh"].iter().all(|word| stays.words.contains(&(*word).into())));
        let off = expand(&ExpandInput { topic, last_turn, expand: false, ..ExpandInput::new("continue") });
        assert_eq!((off.text.as_str(), off.fts), ("", None));
    }

    #[test]
    fn the_last_turn_says_something() {
        let turns = ["continue", "ok", "How should we implement JWT refresh tokens?", "hi"];
        assert_eq!(last_substantial_turn(turns, "continue"), Some(turns[2]));
        assert_eq!(last_substantial_turn(turns, " HOW should we implement JWT refresh tokens?"), None);
        assert_eq!(last_substantial_turn(["continue"], "x"), None);
    }

    #[test]
    fn the_past_is_read_by_rule() {
        let now = time::parse("2026-07-15 12:00:00").unwrap();
        for (text, as_of, kind) in [
            ("what was the port on 2026-03-01?", "2026-03-01 00:00:00", AsOfKind::Date),
            ("what did we use in March 2026", "2026-03-01 00:00:00", AsOfKind::Date),
            ("the cache 3 days ago", "2026-07-12 12:00:00", AsOfKind::Relative),
            ("the cache 2 weeks ago", "2026-07-01 12:00:00", AsOfKind::Relative),
            ("the cache 5 months ago", "2026-02-15 12:00:00", AsOfKind::Relative),
            ("yesterday's decision", "2026-07-14 00:00:00", AsOfKind::Relative),
            ("last week", "2026-07-08 12:00:00", AsOfKind::Relative),
            ("last month", "2026-06-01 00:00:00", AsOfKind::Relative),
            ("last year", "2025-01-01 00:00:00", AsOfKind::Relative),
        ] {
            let found = detect_as_of(text, now).unwrap();
            assert_eq!((found.as_of, found.kind), (AsOf::At(as_of.into()), kind), "{text}");
        }
        let past = detect_as_of("What did we originally use?", now).unwrap();
        assert_eq!((past.as_of, past.phrase.as_str(), past.kind), (AsOf::History, "originally", AsOfKind::Originally));
        assert_eq!(detect_as_of("what port do we use", now), None);
        assert_eq!(detect_as_of("on 2026-13-45", now), None);
        assert_eq!(detect_as_of("  ", now), None);
    }
}
