// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The passage of a long memory that answers a question (NEW-13).
//!
//! A memory over 1500 characters contributes the unit (a paragraph, or a few lines of a long one) that holds the most words
//! of the question, grown by neighbours that hold more of them up to 800 characters, and by any neighbour while it is under
//! 300. Without a hit it is the opening. Cut ends show "…" and a note says that there is more. Callers keep pinned memories,
//! recipes and workflows whole: steps must not be cut.

use super::split_sentences;
use super::words::content_words;
use knox_util::js;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

pub const MIN_CHARS: usize = 1500;
pub const MAX_CHARS: usize = 800;
const CONTEXT_CHARS: usize = 300;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Passage {
    pub text: String,
    /// Characters of the whole memory.
    pub of: usize,
    /// Distinct words of the question in the passage.
    pub hits: usize,
}

impl Passage {
    /// What the entry says after the passage.
    pub fn note(&self) -> String {
        format!(" [passage of a {}-character memory; builtin_memory read returns all of it]", self.of)
    }
}

fn push_chunks(text: &str, max: usize, units: &mut Vec<String>) {
    let mut rest = text;
    while !rest.is_empty() {
        // A first character of two units is more than `max` = 1 allows, and must still move on.
        let end = js::byte_index(rest, max).max(rest.chars().next().map_or(0, char::len_utf8));
        units.push(rest[..end].into());
        rest = &rest[end..];
    }
}

fn push_unit(piece: &str, max: usize, units: &mut Vec<String>) {
    let text = js::trim(piece);
    if text.is_empty() {
        return;
    }
    if js::len(text) <= max {
        units.push(text.into());
        return;
    }
    let parts: Vec<&str> = if text.contains('\n') { text.split('\n').collect() } else { split_sentences(text, false) };
    if parts.len() <= 1 {
        return push_chunks(text, max, units);
    }
    let mut buffer = String::new();
    for part in parts {
        if !buffer.is_empty() && js::len(&buffer) + js::len(part) + 1 > max {
            push_unit(&buffer, max, units);
            buffer.clear();
        }
        if !buffer.is_empty() {
            buffer.push('\n');
        }
        buffer.push_str(part);
    }
    if buffer != text { push_unit(&buffer, max, units) } else { push_chunks(&buffer, max, units) }
}

/// The paragraphs of `content`; one over `max` is cut at line ends, else at sentence ends.
pub fn units(content: &str, max: usize) -> Vec<String> {
    static PARAGRAPH: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\n\s*\n"));
    let mut units = Vec::new();
    for paragraph in PARAGRAPH.split(content) {
        push_unit(paragraph, max, &mut units);
    }
    units
}

/// The passage of `content` for `query`; `None` when the memory is short enough to stay whole.
pub fn best(content: &str, query: &str) -> Option<Passage> {
    let of = js::len(content);
    if of <= MIN_CHARS {
        return None;
    }
    let units = units(content, MAX_CHARS);
    if units.len() <= 1 {
        return None;
    }
    let words = content_words(query);
    let held: Vec<HashSet<&str>> = units
        .iter()
        .map(|unit| {
            let lower = unit.to_lowercase();
            words.iter().map(String::as_str).filter(|word| lower.contains(word)).collect()
        })
        .collect();
    let lengths: Vec<usize> = units.iter().map(|unit| js::len(unit)).collect();
    let best = (1..units.len()).fold(0, |best, i| if held[i].len() > held[best].len() { i } else { best });

    // Grow on the side that adds more words of the question; the following unit on a tie, as an answer follows its heading.
    let (mut lo, mut hi, mut length) = (best, best, lengths[best]);
    let mut got = held[best].clone();
    loop {
        let up = lo.checked_sub(1).filter(|i| length + lengths[*i] + 2 <= MAX_CHARS);
        let down = Some(hi + 1).filter(|i| *i < units.len() && length + lengths[*i] + 2 <= MAX_CHARS);
        let gain = |i: Option<usize>| i.map(|i| held[i].difference(&got).count());
        let (gain_up, gain_down) = (gain(up), gain(down));
        // `None`, no neighbour, is less than any gain.
        let (next, gained) = if gain_down >= gain_up { (down, gain_down) } else { (up, gain_up) };
        let Some(next) = next else { break };
        if gained == Some(0) && length >= CONTEXT_CHARS {
            break;
        }
        (lo, hi) = (lo.min(next), hi.max(next));
        length += lengths[next] + 2;
        got.extend(&held[next]);
    }
    let (before, after) = (if lo > 0 { "… " } else { "" }, if hi + 1 < units.len() { " …" } else { "" });
    Some(Passage { text: format!("{before}{}{after}", units[lo..=hi].join("\n\n")), of, hits: got.len() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fixture;

    fn filler(topic: &str) -> String {
        let paragraph = |i| format!("Paragraph {i} covers the {topic} checklist item and who signs it off each quarter.");
        (0..10).map(paragraph).collect::<Vec<_>>().join("\n\n")
    }

    fn runbook() -> String {
        let failover = "## Database failover\n\nPromote the replica with `pgctl promote`, then repoint the pgbouncer alias before restarting the workers.";
        [&filler("release"), failover, &filler("onboarding")].join("\n\n")
    }

    #[test]
    fn a_short_memory_stays_whole() {
        assert_eq!(best("The API listens on port 8080.", "api port"), None);
    }

    #[test]
    fn the_passage_holds_the_words_of_the_question() {
        let runbook = runbook();
        let passage = best(&runbook, "how do I promote the replica during failover").unwrap();
        assert!(passage.text.contains("pgctl promote") && passage.text.contains("Database failover"));
        assert!(js::len(&passage.text) <= MAX_CHARS + 4);
        assert!(passage.text.starts_with("… ") && passage.text.ends_with(" …"));
        assert_eq!(passage.of, runbook.len());
        assert!(passage.hits >= 3);
        let opening = best(&runbook, "zebra crossing").unwrap();
        assert!(opening.text.starts_with("Paragraph 0"));
        assert_eq!(opening.hits, 0);
    }

    #[test]
    fn a_long_paragraph_is_cut_at_its_sentences() {
        let long = (0..80).map(|i| format!("Sentence {i} is here.")).collect::<Vec<_>>().join(" ");
        let units = units(&long, MAX_CHARS);
        assert!(units.len() > 1 && units.iter().all(|unit| js::len(unit) <= MAX_CHARS));
        assert_eq!(units.join(" ").replace('\n', " "), long);
    }

    #[test]
    fn same_passages_as_typescript() {
        #[derive(serde::Deserialize)]
        struct Case {
            content: String,
            units: Vec<String>,
            passages: Vec<(String, Option<String>, usize)>,
        }
        let cases: Vec<Case> = fixture("text/passages.json");
        assert!(cases.len() >= 8);
        for case in cases {
            assert_eq!(units(&case.content, MAX_CHARS), case.units);
            for (query, text, hits) in case.passages {
                let passage = best(&case.content, &query);
                assert_eq!(passage.as_ref().map(|passage| &passage.text), text.as_ref(), "{query}");
                assert_eq!(passage.map_or(0, |passage| passage.hits), hits, "{query}");
            }
        }
    }
}
