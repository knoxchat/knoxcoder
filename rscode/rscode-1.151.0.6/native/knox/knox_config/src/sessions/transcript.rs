// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Makes a session of a transcript in Markdown, as `/share` and the export write it. Only the texts come back, not tool calls and
//! context, and secrets are blacked out again.

use knox_types::{ChatHistoryItem, ChatMessage, ChatRole, Session};
use knox_util::redact::redact_secrets;
use knox_util::{crypto, js};

/// 5 MiB.
const MAX_LENGTH: usize = 5 * 1024 * 1024;
const MAX_MESSAGES: usize = 2000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transcript {
    /// Of the user and the assistant.
    pub messages: Vec<(ChatRole, String)>,
    pub title: String,
    /// It had more messages, and only the last ones are here.
    pub is_cut: bool,
}

/// Reads a transcript. None when no one says anything in it, or when it is too long.
pub fn parse(text: &str) -> Option<Transcript> {
    if js::len(text) > MAX_LENGTH {
        return None;
    }
    let mut messages = Vec::new();
    let mut turn: Option<(ChatRole, Vec<&str>)> = None;
    let mut in_code = false;
    for line in text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)) {
        in_code ^= re!(r"^\s*>?\s*```").is_match(line);
        let heading = re!(r"(?i)^#{2,4}\s*_?\*?(User|Assistant|Human|AI)\*?_?\s*:?\s*$");
        if let Some(found) = heading.captures(js::trim(line)).filter(|_| !in_code) {
            messages.extend(turn.take().and_then(message));
            let is_user = ["user", "human"].iter().any(|name| found[1].eq_ignore_ascii_case(name));
            turn = Some((if is_user { ChatRole::User } else { ChatRole::Assistant }, Vec::new()));
        } else if let Some((_, lines)) = &mut turn {
            lines.push(line);
        }
    }
    messages.extend(turn.and_then(message));
    if messages.is_empty() {
        return None;
    }
    let is_cut = messages.len() > MAX_MESSAGES;
    messages.drain(..messages.len().saturating_sub(MAX_MESSAGES));
    let first = messages.iter().find(|(role, _)| *role == ChatRole::User).map_or("Imported session", |(_, text)| text);
    let title = format!("Imported: {}", js::truncate(&re!(r"\s+").replace_all(first, " "), 60));
    Some(Transcript { messages, title, is_cut })
}

/// The message of a turn, out of its quote.
fn message((role, mut lines): (ChatRole, Vec<&str>)) -> Option<(ChatRole, String)> {
    let mut said = lines.iter().filter(|line| !js::trim(line).is_empty()).peekable();
    if said.peek().is_some() && said.all(|line| line.starts_with('>')) {
        for line in &mut lines {
            let inner = line.strip_prefix('>').unwrap_or(line);
            *line = if inner.len() < line.len() && inner.starts_with(js::is_space) { &inner[inner.chars().next().map_or(0, char::len_utf8)..] } else { inner };
        }
    }
    let text = lines.join("\n");
    let text = js::trim(&text);
    (!text.is_empty()).then(|| (role, redact_secrets(text).into_owned()))
}

impl Transcript {
    /// A new session with the messages.
    pub fn into_session(self, workspace_directory: &str) -> Session {
        let message = |(role, text): (ChatRole, String)| {
            ChatHistoryItem::new(if role == ChatRole::User { ChatMessage::user(text) } else { ChatMessage::assistant(text) })
        };
        Session {
            session_id: crypto::uuid(),
            title: self.title,
            workspace_directory: workspace_directory.into(),
            history: self.messages.into_iter().map(message).collect(),
            ..Session::default()
        }
    }
}
