// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Sessions tab: past sessions, what is found in them, and the messages and memories of one.

use knox_types::protocol::brain::{BacklogMatches, MemorySession, MemoryTurn, SessionHistory};
use knox_util::i18n::Language;
use knox_util::js;

use super::format::{self, grouped};
use crate::text::Text;

/// A shorter query is not searched for in the messages.
pub const MIN_SEARCH: usize = 2;
const SHOWN_MATCHES: usize = 15;
const SHOWN_TURNS: usize = 20;
const SHOWN_MEMORIES: usize = 10;

/// `query` is trimmed and in lower case.
fn matches(session: &MemorySession, query: &str) -> bool {
    [Some(&session.title), Some(&session.id), session.summary.as_ref()].into_iter().flatten().any(|text| text.to_lowercase().contains(query))
}

pub fn filtered<'a>(sessions: &'a [MemorySession], query: &str) -> Vec<&'a MemorySession> {
    let query = js::trim(query).to_lowercase();
    sessions.iter().filter(|session| matches(session, &query)).collect()
}

/// A row of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRow {
    pub title: String,
    pub is_active: bool,
    pub messages: Text,
    pub updated: String,
    pub summary: Option<String>,
}

impl SessionRow {
    pub fn new(session: &MemorySession, language: Language) -> Self {
        Self {
            title: if session.title.is_empty() { js::truncate(&session.id, 12).into() } else { session.title.clone() },
            is_active: session.is_active,
            messages: Text::with("memoryMsgs", &[("count", &session.message_count.unwrap_or(0))]),
            updated: session.updated_at.as_deref().map(|date| format::date(date, language)).unwrap_or_default(),
            summary: session.summary.as_deref().filter(|summary| !summary.is_empty()).map(plain),
        }
    }
}

/// Markdown as text on one line.
fn plain(markdown: &str) -> String {
    let text = re!(r"```[\s\S]*?```").replace_all(markdown, " ");
    let text = re!(r"(?m)^\s{0,3}#{1,6}\s*").replace_all(&text, "");
    let text = re!(r"(?m)^\s*(?:[-*+]|\d+\.)\s+").replace_all(&text, "");
    let text = re!(r"(?m)^\s*>\s?").replace_all(&text, "");
    let text = re!(r"!?\[([^\]]*)\]\([^)]*\)").replace_all(&text, "$1");
    let text = re!(r"(\*\*|__|\*|_|`|~~)").replace_all(&text, "");
    js::trim(&re!(r"\s+").replace_all(&text, " ")).into()
}

/// A memory or a message that holds what was searched for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Match {
    /// The memory's category, or who wrote the message.
    pub label: String,
    pub title: Option<String>,
    pub content: String,
    pub session_id: Option<String>,
}

impl Match {
    /// The start of the session's id.
    pub fn session(&self) -> Option<Text> {
        self.session_id.as_deref().map(|id| Text::with("memorySessionHistoryCrossSearchSession", &[("id", &js::truncate(id, 8))]))
    }
}

/// The memories come first.
pub fn matches_of(found: BacklogMatches) -> Vec<Match> {
    let filled = |text: Option<String>| text.filter(|text| !text.is_empty());
    let memories = found.semantic.into_iter().map(|row| Match {
        label: filled(row.category).unwrap_or_else(|| "semantic".into()),
        title: Some(row.title).filter(|title| !title.is_empty()),
        content: row.content,
        session_id: filled(row.source_session_id),
    });
    let turns = found.episodic.into_iter().map(|turn| Match {
        label: filled(turn.role).unwrap_or_else(|| "episodic".into()),
        title: None,
        content: turn.content,
        session_id: filled(turn.session_id),
    });
    memories.chain(turns).collect()
}

/// The page shows these of them.
pub fn shown_matches(matches: &[Match]) -> &[Match] {
    &matches[..matches.len().min(SHOWN_MATCHES)]
}

/// An opened session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionDetails {
    pub counts: [(&'static str, String); 4],
    pub topics: Vec<String>,
    pub turns: Vec<Turn>,
    /// How many more there are.
    pub hidden_turns: Option<Text>,
    /// Category, title and content, which is Markdown.
    pub memories: Vec<(Option<String>, String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnRole {
    User,
    Assistant,
    System,
    Tool,
    Other,
}

/// A message, or what a tool did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub role: TurnRole,
    pub label: String,
    /// Of a tool: its name, and whether it worked.
    pub tool: Option<String>,
    pub ok: Option<bool>,
    /// Markdown.
    pub content: String,
}

impl SessionDetails {
    pub fn new(history: &SessionHistory) -> Self {
        let (turns, memories) = (&history.episodic, &history.semantic);
        let hidden = turns.len().saturating_sub(SHOWN_TURNS);
        Self {
            counts: [
                ("memorySessionHistoryMessages", history.message_count.unwrap_or(turns.len() as u64).to_string()),
                ("memorySessionHistoryTokens", grouped(history.token_estimate.unwrap_or(0) as f64)),
                ("memoryEpisodic", turns.len().to_string()),
                ("memorySemantic", memories.len().to_string()),
            ],
            topics: history.topics.iter().map(|topic| topic.topic.clone()).filter(|topic| !topic.is_empty()).collect(),
            turns: turns.iter().take(SHOWN_TURNS).map(Turn::new).collect(),
            hidden_turns: (hidden > 0).then(|| Text::with("memorySessionHistoryTruncated", &[("count", &hidden)])),
            memories: memories
                .iter()
                .take(SHOWN_MEMORIES)
                .map(|row| (row.category.clone().filter(|it| !it.is_empty()), row.title.clone(), row.content.clone()))
                .collect(),
        }
    }
}

impl Turn {
    fn new(turn: &MemoryTurn) -> Self {
        let label = turn.role.clone().filter(|role| !role.is_empty()).unwrap_or_else(|| "unknown".into());
        let role = match label.to_lowercase().as_str() {
            "user" => TurnRole::User,
            "assistant" => TurnRole::Assistant,
            "system" => TurnRole::System,
            "tool" => TurnRole::Tool,
            _ => TurnRole::Other,
        };
        let (tool, ok, content) = if role == TurnRole::Tool { parse_soul_event(&turn.content) } else { (None, None, turn.content.clone()) };
        Self { role, label, tool, ok, content }
    }
}

/// Reads `[soul tool_success] tool=x checkpoint=y ok=true …`, as the memory records a call: the tool, whether it worked,
/// and the rest.
fn parse_soul_event(content: &str) -> (Option<String>, Option<bool>, String) {
    let Some(found) = re!(r"^\[soul (\w+)\]\s*([\s\S]*)$").captures(content) else { return (None, None, content.into()) };
    let mut rest = found[2].to_string();
    let mut take = |pattern: &regex::Regex| {
        let (range, value) = pattern.captures(&rest).map(|found| (found.get_match().range(), found[1].to_string()))?;
        rest.replace_range(range, " ");
        Some(value)
    };
    let tool = take(re!(r"(?:^|\s)tool=(\S+)"));
    _ = take(re!(r"(?:^|\s)checkpoint=(\S+)"));
    let ok = take(re!(r"(?:^|\s)ok=(\S+)")).map(|ok| ok == "true");
    (tool, ok, js::trim(&rest).into())
}

#[cfg(test)]
mod tests {
    use knox_types::protocol::brain::{MemoryRow, MemoryTopic};

    use super::*;

    fn session(id: &str, title: &str, summary: &str) -> MemorySession {
        MemorySession { id: id.into(), title: title.into(), summary: Some(summary.into()), ..Default::default() }
    }

    fn turn(role: &str, content: &str) -> MemoryTurn {
        MemoryTurn { role: Some(role.into()), content: content.into(), ..Default::default() }
    }

    #[test]
    fn a_session_is_found_by_title_id_and_summary() {
        let sessions = [session("s1", "Ship it", ""), session("abc", "Other", "the ship log"), session("ship-2", "", "")];
        let ids = |query: &str| filtered(&sessions, query).iter().map(|it| it.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids(" SHIP "), ["s1", "abc", "ship-2"]);
        assert_eq!(ids("other"), ["abc"]);
        assert_eq!(ids("").len(), 3);
        assert_eq!(ids("none"), Vec::<&str>::new());
    }

    #[test]
    fn rows() {
        let row = SessionRow::new(&session("0123456789abcdef", "", "# Plan\n- **one** `two`\n> three [link](http://x) ```\ncode\n``` end"), Language::English);
        assert_eq!((row.title.as_str(), row.summary.as_deref()), ("0123456789ab", Some("Plan one two three link end")));
        assert_eq!((row.messages.show(Language::English).as_str(), row.updated.as_str()), ("0 msgs", ""));
        assert_eq!(SessionRow::new(&session("s", "T", ""), Language::English).summary, None);
    }

    #[test]
    fn matches_name_their_session() {
        let found = BacklogMatches {
            semantic: vec![MemoryRow { title: "auth".into(), content: "jwt".into(), category: Some("fact".into()), ..Default::default() }],
            episodic: vec![MemoryTurn { session_id: Some("0123456789".into()), ..turn("user", "jwt?") }, MemoryTurn::default()],
            ..Default::default()
        };
        let found = matches_of(found);
        assert_eq!(found.iter().map(|it| it.label.as_str()).collect::<Vec<_>>(), ["fact", "user", "episodic"]);
        assert_eq!((found[0].session(), found[1].session_id.as_deref()), (None, Some("0123456789")));
        assert!(found[1].session().unwrap().show(Language::English).contains("01234567"));
        assert_eq!(shown_matches(&vec![Match::default(); 20]).len(), 15);
    }

    #[test]
    fn an_opened_session() {
        let history = SessionHistory {
            episodic: (0..23).map(|i| turn("user", &i.to_string())).collect(),
            semantic: vec![MemoryRow { title: "t".into(), ..Default::default() }; 12],
            topics: vec![MemoryTopic { topic: "auth".into() }, MemoryTopic::default()],
            token_estimate: Some(12_345),
            ..Default::default()
        };
        let details = SessionDetails::new(&history);
        assert_eq!(details.counts.iter().map(|(_, count)| count.as_str()).collect::<Vec<_>>(), ["23", "12,345", "23", "12"]);
        assert_eq!((details.turns.len(), details.memories.len(), details.topics), (20, 10, vec!["auth".to_string()]));
        assert!(details.hidden_turns.unwrap().show(Language::English).contains('3'));
    }

    #[test]
    fn what_a_tool_did() {
        let of = |role: &str, content: &str| Turn::new(&turn(role, content));
        let call = of("tool", "[soul tool_success] tool=edit_file checkpoint=cp-1 ok=true files=a.ts\nchanged");
        assert_eq!((call.role, call.tool.as_deref(), call.ok, call.content.as_str()), (TurnRole::Tool, Some("edit_file"), Some(true), "files=a.ts\nchanged"));
        assert_eq!(of("tool", "[soul tool_error] tool=run ok=false").ok, Some(false));
        let plain = of("tool", "no log");
        assert_eq!((plain.tool, plain.ok, plain.content.as_str()), (None, None, "no log"));
        assert_eq!(of("User", "[soul x] tool=y").content, "[soul x] tool=y");
        assert_eq!((of("", "x").label.as_str(), of("", "x").role), ("unknown", TurnRole::Other));
    }
}
