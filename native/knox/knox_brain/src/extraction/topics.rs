// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! When a conversation changes its topic (REL-05). A message that shares no word with the topic at hand starts a new one at once; else
//! the older and the newer half of the last messages are compared.

use crate::store::Db;
use crate::store::topics::{self, NewTopic};
use crate::text::words::{content_words, is_stopword};
use anyhow::Result;
use indexmap::{IndexMap, IndexSet};

/// Messages that are compared at least.
const WINDOW: usize = 4;
/// Halves with less in common than this are about two topics.
const COMMON_MIN: f64 = 0.65;
/// How sure a topic is that was only just begun.
const NEW_CONFIDENCE: f64 = 0.4;
const CLOSING_CONFIDENCE: f64 = 0.5;

/// The messages since the topic began.
#[derive(Clone, Debug, Default)]
pub struct Recent(Vec<Message>);

#[derive(Clone, Debug)]
struct Message {
    content: String,
    /// The id of its row.
    index: i64,
}

/// The topic that was found.
#[derive(Clone, Debug, PartialEq)]
pub struct Shift {
    pub topic: String,
    pub keywords: String,
    pub confidence: f64,
}

/// The twenty most frequent words.
fn frequent(messages: &[Message]) -> IndexSet<String> {
    let mut counts: IndexMap<String, usize> = IndexMap::new();
    for message in messages {
        let text = message.content.to_lowercase();
        for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).filter(|word| word.len() > 2 && !is_stopword(word)) {
            *counts.entry(word.into()).or_default() += 1;
        }
    }
    counts.sort_by(|_, a, _, b| b.cmp(a));
    counts.into_keys().take(20).collect()
}

/// Two halves without any words are the same topic.
fn common(a: &IndexSet<String>, b: &IndexSet<String>) -> f64 {
    let shared = a.intersection(b).count();
    let all = a.len() + b.len() - shared;
    if all == 0 { 1.0 } else { shared as f64 / all as f64 }
}

fn label(words: &IndexSet<String>) -> String {
    let capitalized = words.iter().take(4).map(|word| {
        let mut chars = word.chars();
        chars.next().map(|first| first.to_uppercase().chain(chars).collect::<String>()).unwrap_or_default()
    });
    let label = capitalized.collect::<Vec<_>>().join(" / ");
    if label.is_empty() { "General Discussion".into() } else { label }
}

fn add(db: &Db, session_id: &str, messages: &[Message], end: Option<i64>, confidence: f64) -> Result<Option<Shift>> {
    let (Some(first), Some(last)) = (messages.first(), messages.last()) else { return Ok(None) };
    let words = frequent(messages);
    let shift = Shift { topic: label(&words), keywords: words.into_iter().take(15).collect::<Vec<_>>().join(", "), confidence };
    let (start, end) = (first.index, end.unwrap_or(last.index));
    topics::add_topic(db, &NewTopic { session_id, topic: &shift.topic, keywords: &shift.keywords, start, end, confidence })?;
    Ok(Some(shift))
}

impl Recent {
    /// Takes a message in and says whether it began a new topic (`detectTopicShift`). `index` is the id of its row.
    pub fn note(&mut self, db: &Db, session_id: &str, content: &str, index: i64) -> Result<Option<Shift>> {
        self.0.push(Message { content: content.into(), index });
        if self.leaves_topic(db, session_id)? {
            self.0.drain(..self.0.len() - 1);
            return add(db, session_id, &self.0, None, 1.0);
        }
        if self.0.len() < WINDOW {
            return Ok(None);
        }
        let half = self.0.len() / 2;
        let common = common(&frequent(&self.0[..half]), &frequent(&self.0[half..]));
        if common < COMMON_MIN {
            // The topic that ended is what is found; the new one is there so that what is learned now names it.
            let ended = db.atomic(|| {
                let ended = add(db, session_id, &self.0[..half], None, (1.0 - common).max(0.3))?;
                add(db, session_id, &self.0[half..], None, NEW_CONFIDENCE)?;
                Ok(ended)
            })?;
            self.0.drain(..half);
            return Ok(ended);
        }
        if self.0.len() > WINDOW * 3 {
            self.0.drain(..half);
        }
        Ok(None)
    }

    /// The last message has words, and none of them is of the topic at hand.
    fn leaves_topic(&self, db: &Db, session_id: &str) -> Result<bool> {
        let (Some(message), Some(topic)) = (self.0.last(), topics::latest_topic(db, session_id)?) else { return Ok(false) };
        let words = content_words(&message.content);
        let of_topic = content_words(&format!("{} {}", topic.topic, topic.keywords));
        Ok(words.len() >= 2 && !of_topic.is_empty() && db.config().topic_shift_jaccard > 0.0 && !words.iter().any(|word| of_topic.contains(word)))
    }

    /// The rest of a conversation that is closed is its last topic (`flushSessionTopics`), if it is more than a word or two.
    pub fn close(self, db: &Db, session_id: &str, last_index: i64) -> Result<Option<Shift>> {
        if self.0.len() < 3 { Ok(None) } else { add(db, session_id, &self.0, Some(last_index), CLOSING_CONFIDENCE) }
    }
}

#[cfg(test)]
mod tests;
