// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The gate behind the fusion (REL-03): a candidate needs a reason to be shown.
//!
//! It passes with a shared word that says something, a shared entity, a lexical score over the bar, an exact hit or enough
//! coverage. Recency and importance are no reason. A pinned memory passes without one, and says so.

use crate::entity_names::{alias_group, aliases, has_word, mentions, name_like_tokens};
use crate::store::Db;
use crate::text::words::{content_words, is_stopword, word_set};
use crate::time;
use crate::types::SemanticMemory;
use anyhow::Result;
use knox_util::{clock, js};
use std::collections::HashSet;
use std::sync::LazyLock;

/// The lexical score that is evidence on its own.
pub const LEXICAL_SCORE_MIN: f64 = 0.25;
/// Only the start of a memory is compared with the question.
const SNIPPET_CHARS: usize = 280;
/// REL-12, REL-14: what each "Not relevant" takes from the score while the demotion lasts.
const MISMATCH_PENALTY: f64 = 0.15;
/// Entities of the graph that a question may name.
const QUERY_ENTITIES: usize = 8;

/// Words of nearly every task and note ("write a haiku", "Write unit tests"): sharing one is no evidence (MC-50).
pub(super) static GENERIC: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    "write make use using used add create change update fix build run set get new need want work works code file files thing things help show how should does \
     check implement do try find convert about this that"
        .split_whitespace()
        .collect()
});

/// A candidate and what is known of it. The fields speak for it except `demoted` and `mismatches`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Candidate<'a> {
    pub title: &'a str,
    pub keywords: &'a str,
    pub content: &'a str,
    /// The scores of the words and of the trigrams together.
    pub lexical_score: f64,
    pub pinned: bool,
    /// The user said "Not relevant", and it still applies (REL-14).
    pub demoted: bool,
    /// How often the user said so, ever. A score alone no longer admits such a memory (MC-50).
    pub mismatches: i64,
    /// It led to verified turns and never to a revert: the bar is half as high (MC-50).
    pub verified: bool,
    /// MEM-23: the exact string, in the memory or in a file it names.
    pub ripgrep_hit: bool,
    /// Its index holds at least the floor's share of the question.
    pub covered: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub passed: bool,
    pub reason: String,
    pub shared_words: Vec<String>,
    pub shared_entities: Vec<String>,
}

/// The question, taken apart once for all candidates.
#[derive(Clone, Debug)]
pub struct Gate {
    words: Vec<String>,
    /// With the other names of the same thing.
    entities: Vec<(String, Vec<&'static str>)>,
    /// `retrieval_require_lexical`; off, every candidate passes that is not demoted (REL-20).
    require_evidence: bool,
    bar: f64,
}

impl Gate {
    /// `entities` are the names that the question was found to mean ([`query_entities`]).
    pub fn new(query: &str, entities: &[String], require_evidence: bool) -> Self {
        let entities = if entities.is_empty() { asked_for(name_like_tokens(query), query) } else { asked_for(entities.iter().map(String::as_str), query) };
        let with_aliases = |name: String| {
            let aliases = aliases(&name).collect();
            (name, aliases)
        };
        Self { words: tokens(query), entities: entities.into_iter().map(with_aliases).collect(), require_evidence, bar: LEXICAL_SCORE_MIN }
    }

    /// With another lowest score that is evidence, to replay old decisions with (MC-47, `lexicalScoreMin`).
    pub fn with_bar(self, bar: f64) -> Self {
        Self { bar, ..self }
    }

    /// `evaluateRelevanceGate`.
    pub fn check(&self, candidate: &Candidate<'_>) -> Verdict {
        let snippet = js::truncate(candidate.content, SNIPPET_CHARS);
        let text = [candidate.title, candidate.keywords, snippet].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
        let has: HashSet<String> = tokens(&text).into_iter().collect();
        let shared_words: Vec<String> = self.words.iter().filter(|word| has.contains(*word) && !GENERIC.contains(word.as_str())).cloned().collect();
        let is_in = |(name, aliases): &&(String, Vec<&str>)| has_word(&text, name) || aliases.iter().any(|alias| has_word(&text, alias));
        let shared_entities: Vec<String> = self.entities.iter().filter(is_in).map(|(name, _)| name.clone()).collect();
        let bar = if candidate.verified { self.bar / 2.0 } else { self.bar };
        let score_counts = candidate.mismatches <= 0 || candidate.pinned;
        let strong = score_counts && candidate.lexical_score > 0.0 && candidate.lexical_score >= bar;
        // Coverage reads the index, which also has the words written for a memory; one that the user rejected must share
        // its own.
        let covered = candidate.covered && score_counts;

        let mut reasons = Vec::new();
        if candidate.pinned {
            reasons.push("pinned".to_owned());
        }
        if !shared_words.is_empty() {
            reasons.push(format!("lexical: {}", shared_words[..shared_words.len().min(4)].join(", ")));
        }
        if !shared_entities.is_empty() {
            reasons.push(format!("entity: {}", shared_entities[..shared_entities.len().min(3)].join(", ")));
        }
        if reasons.is_empty() {
            if strong {
                reasons.push(format!("lexical-score: {}", js::to_fixed(candidate.lexical_score, 2)));
            } else if candidate.ripgrep_hit {
                reasons.push("lexical: exact".into());
            } else if covered {
                reasons.push("lexical: index terms".into());
            }
        }
        let demoted = candidate.demoted && !candidate.pinned;
        Verdict {
            passed: !demoted && (!self.require_evidence || !reasons.is_empty()),
            reason: match reasons.is_empty() {
                _ if demoted => "demoted".into(),
                true => "no-evidence".into(),
                false => reasons.join("; "),
            },
            shared_words,
            shared_entities,
        }
    }
}

/// The content words and the parts of those with `-` or `_`, so `galaxy-nebula-alpha` shares "galaxy" (`gateTokens`).
fn tokens(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for word in content_words(text) {
        let parts = word.contains(['-', '_']).then(|| word.split(['-', '_'])).into_iter().flatten();
        for part in std::iter::once(word.as_str()).chain(parts) {
            if js::len(part) >= 2 && !is_stopword(part) && seen.insert(part.to_owned()) {
                out.push(part.to_owned());
            }
        }
    }
    out
}

/// Those of `names` that the question is about, each once (`entitiesRelevantToQuery`).
fn asked_for<'a>(names: impl IntoIterator<Item = &'a str>, query: &str) -> Vec<String> {
    let words = word_set(query);
    let own: HashSet<String> = name_like_tokens(query).into_iter().map(str::to_lowercase).collect();
    let is_asked = |name: &str| {
        (js::len(name) >= 3 || alias_group(name).is_some())
            && (content_words(name).iter().any(|word| words.contains(word)) || own.contains(&name.to_lowercase()) || mentions(query, name))
    };
    let mut seen = HashSet::new();
    names.into_iter().map(js::trim).filter(|name| !name.is_empty() && is_asked(name) && seen.insert(name.to_lowercase())).map(str::to_owned).collect()
}

/// The names in a question, and the entities of the graph that it means (`resolveQueryEntities`).
pub fn query_entities(db: &Db, query: &str) -> Result<Vec<String>> {
    let found = super::graph::search_entities(db, query, None, QUERY_ENTITIES)?;
    Ok(asked_for(name_like_tokens(query).into_iter().chain(found.iter().map(|entity| entity.name.as_str())), query))
}

/// REL-14: the demotion still lasts and is for this topic, or for all.
pub fn is_mismatch_active(memory: &SemanticMemory, topic_id: Option<i64>) -> bool {
    let lasts = memory.mismatch_until.as_deref().and_then(time::parse).is_some_and(|until| until > clock::now_ms());
    lasts && memory.mismatch_topic_id.zip(topic_id).is_none_or(|(theirs, ours)| theirs == ours)
}

/// The score of a demoted memory. After the demotion the count is history: a scar of 0.15 is ten times what one channel
/// gives, and would hide a right answer for good (MEM-21).
pub fn penalize(score: f64, mismatches: i64) -> f64 {
    if mismatches <= 0 { score } else { (score - MISMATCH_PENALTY * mismatches as f64).max(0.0) }
}

/// Whether the reason of a shown item is evidence, so that the working memory may attend to it again (REL-06,
/// `injectedItemPassedGate`).
pub fn is_evidence(reason: &str) -> bool {
    let reason = js::trim(reason);
    let pinned = reason.strip_prefix("pinned").is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'));
    pinned || ["lexical:", "entity:", "lexical-score:"].iter().any(|start| reason.starts_with(start))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(query: &str, entities: &[&str], candidate: Candidate<'_>) -> Verdict {
        Gate::new(query, &entities.iter().map(|&name| name.to_owned()).collect::<Vec<_>>(), true).check(&candidate)
    }

    const JWT: Candidate<'_> = Candidate {
        title: "Use JWT refresh with OAuth",
        keywords: "auth, jwt, oauth",
        content: "oauth-jwt-refresh-token-alpha is the auth approach.",
        lexical_score: 0.04,
        pinned: false,
        demoted: false,
        mismatches: 0,
        verified: false,
        ripgrep_hit: false,
        covered: false,
    };

    #[test]
    fn a_candidate_needs_a_reason() {
        let miss = check("update the README badges", &[], JWT);
        assert_eq!((miss.passed, miss.reason.as_str(), miss.shared_words.len()), (false, "no-evidence", 0));
        let readme = Candidate { title: "README badge layout", keywords: "readme, badges, shields", lexical_score: 0.2, ..Candidate::default() };
        let hit = check("update the README badges", &[], readme);
        assert!(hit.passed && hit.reason.starts_with("lexical: readme, badges"), "{}", hit.reason);
        let pinned = check("explain git checkpoints", &[], Candidate { pinned: true, ..JWT });
        assert_eq!((pinned.passed, pinned.reason.as_str()), (true, "pinned"));
        let score = check("handler wiring", &[], Candidate { title: "Unrelated title xyz", lexical_score: 0.26, ..Candidate::default() });
        assert_eq!((score.passed, score.reason.as_str()), (true, "lexical-score: 0.26"));
        let exact = check("knoxRgGateTokenAlpha", &[], Candidate { title: "Decision about src/auth.ts", ripgrep_hit: true, ..Candidate::default() });
        assert_eq!((exact.passed, exact.reason.as_str()), (true, "lexical: exact"), "MEM-23");
        let covered = check("zebra", &[], Candidate { covered: true, ..JWT });
        assert_eq!((covered.passed, covered.reason.as_str()), (true, "lexical: index terms"));
        assert!(!check("zebra", &[], Candidate { covered: true, mismatches: 1, ..JWT }).passed);
        let open = Gate::new("update the README badges", &[], false).check(&JWT);
        assert_eq!((open.passed, open.reason.as_str()), (true, "no-evidence"), "REL-20");
    }

    #[test]
    fn a_shared_name_is_a_reason() {
        let service = Candidate { title: "AuthService config", content: "wire AuthService in the DI container", ..Candidate::default() };
        let named = check("AuthService handler", &["AuthService"], service);
        assert!(named.passed && named.reason.contains("entity: AuthService"));
        let other = check("login button", &["file"], Candidate { title: "file watcher", content: "watches the file tree", ..Candidate::default() });
        assert_eq!((other.passed, other.shared_entities.len()), (false, 0), "the question does not name it");
        let parts = check("galaxy-nebula-scoped-alpha", &[], Candidate { content: "galaxy-nebula-scoped-alpha-unique-token", ..Candidate::default() });
        assert!(parts.passed && ["galaxy", "nebula", "scoped", "alpha"].iter().all(|part| parts.shared_words.contains(&(*part).into())));
        assert_eq!(name_like_tokens("fix AuthService login"), ["AuthService"]);
        assert_eq!(name_like_tokens("mention knoxRgCorpusTokenAlpha"), ["knoxRgCorpusTokenAlpha"]);
    }

    /// MC-50.
    #[test]
    fn generic_words_and_rejected_memories_need_more() {
        let tests = Candidate { title: "Write unit tests with vitest", keywords: "test, vitest", content: "Prefer vitest over jest.", ..Candidate::default() };
        assert!(!check("write a haiku about autumn", &[], tests).passed);
        assert!(check("write vitest cases for the parser", &[], tests).passed);
        assert!(check("write a haiku", &[], Candidate { pinned: true, ..tests }).passed);
        let weak = |lexical_score, verified, mismatches| {
            check("zzz", &[], Candidate { title: "Unrelated note", lexical_score, verified, mismatches, ..Candidate::default() }).passed
        };
        assert!(!weak(0.15, false, 0) && weak(0.3, false, 0));
        assert!(weak(0.15, true, 0) && !weak(0.0, true, 0), "half the bar, but not nothing");
        assert!(!weak(0.3, false, 1));
        let gate = Gate::new("zzz", &[], true).with_bar(0.35);
        let passes = |lexical_score, verified| gate.check(&Candidate { title: "Unrelated note", lexical_score, verified, ..Candidate::default() }).passed;
        assert!(!passes(0.3, false) && passes(0.35, false) && passes(0.2, true), "a trial bar moves both");
        assert!(check("vitest parser", &[], Candidate { title: "Vitest", lexical_score: 0.3, mismatches: 1, ..Candidate::default() }).passed);
    }

    /// REL-14.
    #[test]
    fn a_demotion_has_a_topic_and_an_end() {
        let demoted = check("oauth jwt refresh", &[], Candidate { demoted: true, ..JWT });
        assert_eq!((demoted.passed, demoted.reason.as_str()), (false, "demoted"));
        let pinned = check("update the README badges", &[], Candidate { demoted: true, pinned: true, ..JWT });
        assert!(pinned.passed && pinned.reason.starts_with("pinned"));

        let day = 86_400_000;
        let memory = |until: i64, topic| {
            let json = serde_json::json!({ "id": 1, "title": "", "content": "", "mismatch_until": js::iso_string(until), "mismatch_topic_id": topic });
            serde_json::from_value::<SemanticMemory>(json).unwrap()
        };
        let now = clock::now_ms();
        assert!(is_mismatch_active(&memory(now + day, Some(5)), Some(5)) && !is_mismatch_active(&memory(now + day, Some(5)), Some(9)));
        assert!(!is_mismatch_active(&memory(now - day, Some(5)), Some(5)) && is_mismatch_active(&memory(now + day, None), Some(5)));
        assert_eq!([penalize(0.8, 2), penalize(0.1, 3), penalize(0.5, 0)], [0.8 - 2.0 * MISMATCH_PENALTY, 0.0, 0.5]);
    }

    #[test]
    fn evidence_is_told_by_the_reason() {
        for (reason, is) in [
            ("pinned", true),
            ("pinned; lexical: a", true),
            ("lexical-score: 0.30", true),
            ("entity: X", true),
            ("no-evidence", false),
            ("demoted", false),
            ("", false),
        ] {
            assert_eq!(is_evidence(reason), is, "{reason}");
        }
    }
}
