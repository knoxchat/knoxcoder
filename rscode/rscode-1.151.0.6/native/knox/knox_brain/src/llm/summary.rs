// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The summary of a conversation, kept with the session and as a fact that other sessions find.

use super::{Ask, NoAnswer, post_action, require_live};
use crate::store::sessions::SessionUpdate;
use crate::store::{Db, audit, episodic, semantic, sessions};
use crate::text::words;
use crate::types::{BrainSession, EpisodicMemory, MemoryRef, SemanticCategory, StoreInput, SummaryDetail};
use anyhow::Result;
use knox_util::js;
use serde_json::json;

pub const NO_HISTORY: &str = "No conversation history found for this session.";

const TURNS_MAX: i64 = 500;
/// A summary shorter than this is written anew instead of brought up to date.
const SUMMARY_MIN: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSummary {
    pub summary: String,
    pub llm_used: bool,
}

/// A conversation as it is now.
struct Talk {
    session: Option<BrainSession>,
    turns: Vec<EpisodicMemory>,
    /// The summary to build on. One from before a turn was forgotten may still say what the turn said.
    summary: Option<String>,
}

impl Talk {
    /// `None` without a turn.
    fn read(db: &Db, session_id: &str) -> Result<Option<Self>> {
        let turns = episodic::newest_of_session(db, session_id, TURNS_MAX)?;
        if turns.is_empty() {
            return Ok(None);
        }
        let session = sessions::get(db, session_id)?;
        let forgot = db.exists("SELECT 1 FROM brain_episodic WHERE session_id = ? AND tombstoned_at IS NOT NULL", [session_id])?;
        let summary = session.as_ref().and_then(|session| session.summary.clone()).filter(|summary| !forgot && js::len(summary) > SUMMARY_MIN);
        Ok(Some(Self { session, turns, summary }))
    }

    fn title(&self) -> Option<&str> {
        self.session.as_ref().map(|session| session.title.as_str())
    }

    /// The last turns, each cut.
    fn excerpt(&self, turns: usize, chars: usize) -> String {
        let last = &self.turns[self.turns.len().saturating_sub(turns)..];
        last.iter().map(|turn| format!("[{}]: {}", turn.role, js::truncate(&turn.content, chars))).collect::<Vec<_>>().join("\n")
    }

    /// When the first and the last turn came.
    fn period(&self) -> [&str; 2] {
        [self.turns.first(), self.turns.last()].map(|turn| turn.map_or("", |turn| turn.created_at.as_str()))
    }

    /// The summary without a model: the important messages, and what the user asked for.
    fn digest(&self, title: &str) -> String {
        let line = |turn: &EpisodicMemory, max| {
            let more = if js::len(&turn.content) > max { "..." } else { "" };
            format!("{}{more}", js::truncate(&turn.content, max).replace('\n', " "))
        };
        let [from, to] = self.period();
        let mut lines = vec![format!("Session: {title}"), format!("Messages: {}", self.turns.len()), format!("Period: {from} — {to}"), String::new()];
        let mut important = self.turns.iter().filter(|turn| turn.importance_score >= 0.6).take(20).peekable();
        if important.peek().is_some() {
            lines.push("Key Topics:".into());
            lines.extend(important.map(|turn| format!("  [{}] {}", turn.role, line(turn, 200))));
            lines.push(String::new());
        }
        let mut requests = self.turns.iter().filter(|turn| turn.role == "user").take(30).peekable();
        if requests.peek().is_some() {
            lines.push("User Requests:".into());
            lines.extend(requests.map(|turn| format!("  - {}", line(turn, 150))));
        }
        lines.join("\n")
    }

    /// Keeps a summary with the session and as a fact.
    fn store(&self, db: &Db, session_id: &str, summary: &str, keywords: String, importance: f64) -> Result<()> {
        store_with_session(db, session_id, summary)?;
        let new = StoreInput {
            category: SemanticCategory::Summary,
            title: format!("Session Summary: {}", self.title().unwrap_or(session_id)),
            content: summary.into(),
            session_id: Some(session_id.into()),
            keywords: Some(keywords),
            importance: Some(importance),
            summary_of: self.sources(),
            ..StoreInput::default()
        };
        semantic::insert(db, &new)?;
        Ok(())
    }

    fn sources(&self) -> Vec<MemoryRef> {
        self.turns.iter().map(|turn| MemoryRef::episodic(turn.id)).collect()
    }
}

fn store_with_session(db: &Db, session_id: &str, summary: &str) -> Result<()> {
    sessions::update(db, session_id, &SessionUpdate { summary: Some(summary), ..SessionUpdate::default() })
}

/// Writes the summary of a session without a model (`summarizeSession`).
pub fn summarize_session(db: &Db, session_id: &str) -> Result<String> {
    db.atomic(|| {
        let Some(talk) = Talk::read(db, session_id)? else { return Ok(NO_HISTORY.into()) };
        let summary = talk.digest(talk.title().unwrap_or(session_id));
        audit::event(db, "session:summarized", &json!({ "session_id": session_id, "summary_length": js::len(&summary) }));
        talk.store(db, session_id, &summary, words::keywords(&summary), 0.7)?;
        Ok(summary)
    })
}

/// Has the model write the summary of a session, or bring the one it has up to date (`llmSummarizeSession`). Without a model,
/// or with `llm_summarization_enabled` off, the rule writes it; when the model does not answer, what there is is returned and
/// nothing is written.
pub async fn summarize(ask: &Ask<'_>, session_id: &str, detail: Option<SummaryDetail>) -> Result<SessionSummary> {
    let config = ask.config();
    if !ask.model.is_set() || !config.llm_summarization_enabled {
        return Ok(SessionSummary { summary: summarize_session(&*ask.brain.db()?, session_id)?, llm_used: false });
    }
    let Some(talk) = Talk::read(&*ask.brain.db()?, session_id)? else {
        return Ok(SessionSummary { summary: NO_HISTORY.into(), llm_used: false });
    };
    match write(ask, session_id, &talk, detail.unwrap_or(config.preferred_summary_detail)).await {
        Ok(summary) => Ok(SessionSummary { summary, llm_used: true }),
        Err(reason) => {
            reason.note("no summary from the model");
            // A turn may have been forgotten since the question.
            let summary = Talk::read(&*ask.brain.db()?, session_id)?
                .map_or_else(|| NO_HISTORY.into(), |talk| talk.summary.clone().unwrap_or_else(|| talk.digest(talk.title().unwrap_or("Untitled"))));
            Ok(SessionSummary { summary, llm_used: false })
        }
    }
}

async fn write(ask: &Ask<'_>, session_id: &str, talk: &Talk, detail: SummaryDetail) -> Result<String, NoAnswer> {
    let brief = detail == SummaryDetail::Brief;
    let (prompt, needs, max_tokens) = match &talk.summary {
        Some(summary) => (update_prompt(talk, summary, brief), 1000, if brief { 300 } else { 600 }),
        None => (prompt(talk, brief), 2000, if brief { 300 } else { 800 }),
    };
    let summary = ask.complete(&prompt, needs, max_tokens).await?;
    let db = ask.brain.db()?;
    db.atomic(|| {
        require_live(&db, &talk.sources())?;
        match talk.summary {
            // The fact from the first summary stays as it is, as in 2.x.
            Some(_) => store_with_session(&db, session_id, &summary),
            None => talk.store(&db, session_id, &summary, post_action::keywords(&summary), 0.75),
        }
    })?;
    Ok(summary)
}

fn prompt(talk: &Talk, brief: bool) -> String {
    let [from, to] = talk.period();
    format!(
        "Summarize the following conversation session. {}

Session Title: {}
Messages: {}
Time Period: {from} to {to}

Include:
1. **Main Topics**: What was discussed
2. **Key Decisions**: Any decisions made
3. **Problems Solved**: Errors fixed, issues resolved
4. **Action Items**: Any pending tasks or follow-ups
5. **Important Context**: Technical details, preferences stated, conventions established

Conversation:
{}",
        if brief { "Keep the summary concise (3-5 sentences)." } else { "Provide a detailed summary with sections." },
        talk.title().unwrap_or("Untitled"),
        talk.turns.len(),
        js::truncate(&talk.excerpt(100, 300), 6000)
    )
}

fn update_prompt(talk: &Talk, summary: &str, brief: bool) -> String {
    format!(
        "You have an existing summary of a conversation session. New messages have been added. Update the summary to incorporate the new content while keeping it coherent.

{}

Existing Summary:
{}

New Messages (recent window):
{}

Total messages in session: {}

Produce an UPDATED summary that merges old and new information. Drop outdated or superseded details. Keep the most important facts, decisions, and action items.",
        if brief { "Keep it concise (3-5 sentences)." } else { "Maintain detailed sections." },
        js::truncate(summary, 2000),
        js::truncate(&talk.excerpt(30, 250), 3000),
        talk.turns.len()
    )
}
