// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The recent conversations (NEW-10): "where did we leave off?" names no topic, so no topical channel finds anything. The
//! answer is what the project's latest other conversations were about, and only such a message gets it.

use crate::project::ProjectScope;
use crate::store::Db;
use crate::store::compression::decompress;
use crate::text::flat;
use anyhow::Result;
use knox_util::js;
use regex::RegexSet;
use std::collections::HashSet;
use std::sync::LazyLock;

/// Conversations that a prompt gets.
pub const SESSIONS: usize = 2;
const TURNS: i64 = 3;
const TURN_CHARS: usize = 200;
const SUMMARY_CHARS: usize = 600;
const TITLE_CHARS: usize = 80;
/// A longer message is about something.
const QUESTION_CHARS: usize = 400;

const QUESTIONS: [&str; 9] = [
    r"\blast time\b",
    r"\b(?:previous|last|earlier|prior)\s+(?:session|conversation|chat|discussion)\b",
    r"\bwhere\s+(?:did|were|had)\s+we\s+(?:leave|left|stop|stopped|get to|got to)\b",
    r"\bleft off\b",
    r"\bwhat\s+(?:were|was|did)\s+(?:we|i)\s+(?:working on|doing|do|discuss(?:ing)?|talk(?:ing)? about)\b",
    r"\b(?:pick|picking)\s+(?:it\s+|this\s+)?(?:back\s+)?up\b",
    r"\bcontinue\s+(?:from\s+|with\s+)?(?:where|yesterday|last|what we)\b",
    r"\bwhat\s+(?:did|have)\s+we\s+(?:do|done|decide|decided)\s+(?:yesterday|last|so far|recently|before)\b",
    "上次|上一次|上回|之前的(?:对话|会话|聊天)|刚才的(?:对话|会话)|继续(?:上次|之前|昨天)|我们(?:昨天|之前)(?:做|聊|讨论)",
];

/// Whether a message asks what happened before, without naming what (`asksForTimeline`).
pub fn is_asked_for(message: &str) -> bool {
    #[expect(clippy::expect_used, reason = "the patterns are constants")]
    static ASKS: LazyLock<RegexSet> =
        LazyLock::new(|| RegexSet::new(QUESTIONS.iter().map(|pattern| js::translate(&format!("(?i){pattern}")))).expect("valid patterns"));
    !js::trim(message).is_empty() && js::len(message) <= QUESTION_CHARS && ASKS.is_match(message)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conversation {
    pub session_id: String,
    pub title: String,
    pub updated_at: String,
    /// The summary, or the last messages of the user where none was written yet.
    pub text: String,
    pub is_summary: bool,
}

/// The latest conversations in `scope` besides the current one, newest first (`recentConversations`).
pub fn conversations(db: &Db, session_id: Option<&str>, scope: &ProjectScope, limit: usize) -> Result<Vec<Conversation>> {
    let rows: Vec<(String, Option<String>, Option<String>, Option<String>)> = db.rows(
        "SELECT id, title, summary, updated_at FROM brain_sessions WHERE id != ? AND message_count > 0 ORDER BY updated_at DESC, rowid DESC LIMIT 200",
        [session_id.unwrap_or_default()],
    )?;
    let allowed: Option<HashSet<&str>> = scope.sessions.as_ref().map(|sessions| sessions.iter().map(String::as_str).collect());
    let mut found = Vec::new();
    for (id, title, summary, updated_at) in rows {
        if found.len() >= limit {
            break;
        }
        if allowed.as_ref().is_some_and(|allowed| !allowed.contains(id.as_str())) {
            continue;
        }
        let summary = flat(&summary.unwrap_or_default(), SUMMARY_CHARS);
        let is_summary = !summary.is_empty();
        let text = if is_summary { summary } else { last_messages(db, &id)? };
        if !text.is_empty() {
            found.push(Conversation { session_id: id, title: title.unwrap_or_default(), updated_at: updated_at.unwrap_or_default(), text, is_summary });
        }
    }
    Ok(found)
}

fn last_messages(db: &Db, session_id: &str) -> Result<String> {
    let mut turns: Vec<String> = db.values(
        "SELECT content FROM brain_episodic WHERE session_id = ? AND role = 'user' AND tombstoned_at IS NULL ORDER BY id DESC LIMIT ?",
        (session_id, TURNS),
    )?;
    turns.reverse();
    Ok(turns.into_iter().map(|turn| format!("- {}", flat(&decompress(turn), TURN_CHARS))).collect::<Vec<_>>().join("\n"))
}

/// `timelineText`.
pub fn format(conversations: &[Conversation]) -> String {
    let block = |conversation: &Conversation| {
        let title = flat(&conversation.title, TITLE_CHARS);
        let title = if title.is_empty() { "Untitled" } else { &title };
        let note = if conversation.is_summary { "" } else { " (the user's last messages)" };
        format!("[{}] {title}{note}\n{}", js::truncate(&conversation.updated_at, 10), conversation.text)
    };
    let blocks: Vec<String> = conversations.iter().map(block).collect();
    format!("=== Earlier conversations in this project, most recent first ===\n{}", blocks.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_about_before_is_told_from_others() {
        for question in [
            "Where did we leave off?",
            "what were we working on last time",
            "Let's pick up where we stopped",
            "continue from yesterday",
            "What did we decide in the previous session?",
            "继续上次的工作",
            "我们昨天做了什么",
        ] {
            assert!(is_asked_for(question), "{question}");
        }
        for question in ["How does the rate limiter work?", "Fix the upload test", "Pick a name for the last column", ""] {
            assert!(!is_asked_for(question), "{question}");
        }
        assert!(!is_asked_for(&format!("last time {}", "x".repeat(QUESTION_CHARS))));
    }
}
