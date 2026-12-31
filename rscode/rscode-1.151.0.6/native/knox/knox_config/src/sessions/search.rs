// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Finds a text in saved sessions (K-043). It reads the files one by one, with limits that keep a long history cheap.

use super::{LOG, file_of};
use anyhow::Result;
use knox_types::protocol::core::SessionSearchHit;
use knox_util::js;
use serde::Deserialize;
use serde::de::IgnoredAny;
use std::fs;

const MIN_QUERY: usize = 2;
const MAX_HITS: usize = 50;
/// Larger files are mostly output of tools.
const MAX_FILE_BYTES: u64 = 8_000_000;
/// Characters around the match.
const RADIUS: usize = 48;

/// What is read of a session: the messages, and nothing of their context and tool calls.
#[derive(Deserialize)]
pub(super) struct Messages {
    #[serde(default)]
    history: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    message: Option<Message>,
}

#[derive(Deserialize)]
struct Message {
    #[serde(default)]
    role: String,
    content: Option<Content>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Parts(Vec<Part>),
    Other(IgnoredAny),
}

#[derive(Deserialize)]
struct Part {
    text: Option<String>,
}

pub(super) fn search(ids: impl Iterator<Item = String>, query: &str, limit: Option<usize>) -> Vec<SessionSearchHit> {
    let query = js::trim(query).to_lowercase();
    if js::len(&query) < MIN_QUERY {
        return Vec::new();
    }
    let hits = ids.filter_map(|session_id| {
        let messages = read(&session_id).unwrap_or_else(|error| {
            LOG.debug(format_args!("session {session_id} is not searched: {error}"));
            None
        })?;
        Some(SessionSearchHit { snippet: messages.find(&query)?, session_id })
    });
    hits.take(limit.unwrap_or(MAX_HITS)).collect()
}

fn read(id: &str) -> Result<Option<Messages>> {
    let file = file_of(id)?;
    if !file.exists() || fs::metadata(&file)?.len() > MAX_FILE_BYTES {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&fs::read(file)?)?))
}

impl Messages {
    /// The text around the first match, in one line. `query` is in lower case.
    pub(super) fn find(&self, query: &str) -> Option<String> {
        // Tools write a lot, and a match in it would be noise.
        self.history.iter().filter_map(|item| item.message.as_ref()).filter(|message| message.role != "tool").find_map(|message| {
            let joined;
            let text = match message.content.as_ref()? {
                Content::Text(text) => text,
                Content::Parts(parts) => {
                    joined = parts.iter().map(|part| part.text.as_deref().unwrap_or_default()).collect::<Vec<_>>().join("\n");
                    &joined
                }
                Content::Other(_) => return None,
            };
            let lower = text.to_lowercase();
            let at = js::len(&lower[..lower.find(query)?]);
            let (start, end, length) = (at.saturating_sub(RADIUS), at + js::len(query) + RADIUS, js::len(text));
            let around = js::slice(text, start as isize, Some(end as isize));
            let around = re!(r"\s+").replace_all(around, " ");
            let dots = |cut: bool| if cut { "…" } else { "" };
            Some(format!("{}{}{}", dots(start > 0), js::trim(&around), dots(end < length)))
        })
    }
}
