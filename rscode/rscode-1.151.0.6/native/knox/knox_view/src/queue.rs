// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Messages typed while a turn runs (K-042). They survive a restart, and nothing sends them behind the user's back.

use knox_util::js;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_QUEUED: usize = 20;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessage {
    pub id: String,
    pub session_id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    #[serde(default)]
    pub created_at: i64,
}

impl QueuedMessage {
    fn is_empty(&self) -> bool {
        js::trim(&self.text).is_empty() && self.images.is_empty()
    }
}

/// Appends `message` unless it is empty; the oldest go when there are too many.
pub fn enqueue(queue: &mut Vec<QueuedMessage>, message: QueuedMessage) {
    if !message.is_empty() {
        queue.push(message);
        queue.drain(..queue.len().saturating_sub(MAX_QUEUED));
    }
}

pub fn of_session<'a>(queue: &'a [QueuedMessage], session_id: &str) -> impl Iterator<Item = &'a QueuedMessage> {
    queue.iter().filter(move |message| message.session_id == session_id)
}

/// How a turn ended.
#[derive(Clone, Copy, Debug, Default)]
pub struct TurnEnd {
    /// The user pressed Stop.
    pub aborted: bool,
    /// A permission or a question waits, which would reject a new message.
    pub blocked_by_tool: bool,
    /// The user decides what to do about an error.
    pub has_error: bool,
    pub is_streaming: bool,
}

/// What to send after the turn, if anything.
pub fn next_to_send<'a>(queue: &'a [QueuedMessage], session_id: &str, end: TurnEnd) -> Option<&'a QueuedMessage> {
    let ended_well = !(end.aborted || end.blocked_by_tool || end.has_error || end.is_streaming);
    of_session(queue, session_id).next().filter(|_| ended_well)
}

/// Drops entries that are damaged.
pub fn from_storage(raw: Option<&str>) -> Vec<QueuedMessage> {
    let entries: Vec<Value> = raw.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
    let messages = entries.into_iter().filter_map(|entry| serde_json::from_value::<QueuedMessage>(entry).ok());
    let mut queue: Vec<_> = messages.filter(|message| !message.id.is_empty() && !message.is_empty()).collect();
    queue.drain(..queue.len().saturating_sub(MAX_QUEUED));
    queue
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, text: &str, session_id: &str) -> QueuedMessage {
        QueuedMessage { id: id.into(), session_id: session_id.into(), text: text.into(), images: Vec::new(), created_at: 1 }
    }

    fn ids<'a>(queue: impl IntoIterator<Item = &'a QueuedMessage>) -> Vec<&'a str> {
        queue.into_iter().map(|message| message.id.as_str()).collect()
    }

    #[test]
    fn keeps_order_ignores_empty_messages_and_caps_the_length() {
        let mut queue = Vec::new();
        for (id, text) in [("a", "one"), ("b", "   "), ("c", "two")] {
            enqueue(&mut queue, message(id, text, "s1"));
        }
        assert_eq!(ids(&queue), ["a", "c"]);
        for i in 0..MAX_QUEUED + 5 {
            enqueue(&mut queue, message(&format!("n{i}"), "m", "s1"));
        }
        assert_eq!((queue.len(), queue[MAX_QUEUED - 1].id.as_str()), (MAX_QUEUED, "n24"));
    }

    #[test]
    fn sends_per_session_and_only_when_the_turn_ended_by_itself() {
        let queue = [message("a", "one", "s2"), message("b", "two", "s1"), message("c", "three", "s1")];
        let next = |session, end| next_to_send(&queue, session, end).map(|message| message.id.as_str());
        let idle = TurnEnd::default();
        assert_eq!(next("s1", idle), Some("b"));
        assert_eq!(next("s3", idle), None);
        for end in [
            TurnEnd { aborted: true, ..idle },
            TurnEnd { blocked_by_tool: true, ..idle },
            TurnEnd { has_error: true, ..idle },
            TurnEnd { is_streaming: true, ..idle },
        ] {
            assert_eq!(next("s1", end), None);
        }
        assert_eq!(ids(of_session(&queue, "s1")), ["b", "c"]);
    }

    #[test]
    fn survives_a_restart_and_drops_damaged_entries() {
        let queue = vec![message("a", "one", "s1"), QueuedMessage { images: vec!["data:image/png;base64,AAA".into()], ..message("b", "with image", "s1") }];
        assert_eq!(from_storage(Some(&serde_json::to_string(&queue).unwrap())), queue);
        assert_eq!(from_storage(Some("{not json")), []);
        assert_eq!(from_storage(None), []);
        let damaged = r#"[null, 3, {"id": "x"}, {"id": "y", "sessionId": "s", "text": "  "}, {"id": "ok", "sessionId": "s", "text": "hi", "createdAt": 5}]"#;
        assert_eq!(from_storage(Some(damaged)), [QueuedMessage { created_at: 5, ..message("ok", "hi", "s") }]);
    }
}
