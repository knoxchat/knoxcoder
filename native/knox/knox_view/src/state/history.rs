// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The messages of the chat (`IKnoxGuiHistoryItem`). Their JSON is the draft that 2.x left in `knox.gui.draftSession`.

use std::ops::Deref;
use std::sync::Arc;

use indexmap::IndexMap;
use knox_types::protocol::events::Hold;
use knox_types::protocol::turn::ProjectRule;
use knox_types::{ChatRole, PromptLog, ToolStatus};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::input::Doc;

/// Something the model gets with a message: a file, a mention or a selection.
#[serde_with::skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AttachedContext {
    pub name: String,
    pub content: String,
    pub provider: Option<String>,
    pub description: Option<String>,
    /// A `file:` uri.
    pub uri: Option<String>,
    /// A web address.
    pub url: Option<String>,
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

#[serde_with::skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolOutputItem {
    pub name: Option<String>,
    pub description: Option<String>,
    pub content: String,
}

/// A question of the ask-user tool.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AskQuestion {
    pub id: String,
    pub prompt: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    pub allow_multiple: bool,
    pub allow_freeform: bool,
}

#[serde_with::skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The JSON as the model wrote it; incomplete while it streams.
    #[serde(default)]
    pub arguments: String,
    pub status: ToolStatus,
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_items: Vec<ToolOutputItem>,
    /// Unset until the user opens or closes the card.
    pub collapsed: Option<bool>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub parsed_args: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<AskQuestion>,
    /// By the id of the question.
    pub answers: Option<IndexMap<String, String>>,
    /// The loop asked for this call, so its card waits for Deny, Always or Approve, whatever the permission mode.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_approval: bool,
    /// The rule of the project that would let it run, for the user to answer.
    #[serde(skip)]
    pub project_rule: Option<ProjectRule>,
}

impl ToolCall {
    pub fn new(id: impl Into<String>, name: impl Into<String>, arguments: impl Into<String>, status: ToolStatus) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
            status,
            output: None,
            output_items: Vec::new(),
            collapsed: None,
            parsed_args: Map::new(),
            questions: Vec::new(),
            answers: None,
            awaiting_approval: false,
            project_rule: None,
        }
    }
}

#[serde_with::skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryItem {
    pub id: String,
    pub role: ChatRole,
    pub content: String,
    pub created_at: Option<String>,
    pub thinking: Option<String>,
    /// Unset = open only while thinking is the live step.
    pub thinking_collapsed: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub thinking_active: bool,
    pub thinking_start_at: Option<i64>,
    pub thinking_end_at: Option<i64>,
    pub redacted_thinking: Option<String>,
    /// Anthropic's signature; the thinking block goes back with it.
    pub thinking_signature: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    pub input_doc: Option<Doc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_items: Vec<AttachedContext>,
    /// Goes to the model before `content` and is not shown (the edit prompt for several files).
    pub prompt_preamble: Option<String>,
    pub checkpoint_id: Option<String>,
    pub error: Option<String>,
    /// Never saved with a draft: they hold whole prompts.
    #[serde(skip)]
    pub prompt_logs: Vec<PromptLog>,
    /// The loop did not let this reply end the turn.
    pub hold: Option<Hold>,
}

impl HistoryItem {
    pub fn new(role: ChatRole, content: impl Into<String>) -> Self {
        Self {
            id: knox_util::crypto::uuid(),
            role,
            content: content.into(),
            created_at: None,
            thinking: None,
            thinking_collapsed: None,
            thinking_active: false,
            thinking_start_at: None,
            thinking_end_at: None,
            redacted_thinking: None,
            thinking_signature: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
            input_doc: None,
            context_items: Vec::new(),
            prompt_preamble: None,
            checkpoint_id: None,
            error: None,
            prompt_logs: Vec::new(),
            hold: None,
        }
    }

    /// An empty reply that the stream fills.
    pub fn reply() -> Self {
        Self { created_at: Some(knox_util::clock::now_iso()), ..Self::new(ChatRole::Assistant, "") }
    }

    /// Nothing to show: no text, tool or thinking.
    pub fn is_blank_reply(&self) -> bool {
        self.role == ChatRole::Assistant && self.content.trim().is_empty() && self.tool_calls.is_empty() && self.thinking.is_none()
    }

    pub fn finish_thinking(&mut self, now: i64) {
        self.thinking_active = false;
        self.thinking_end_at.get_or_insert(now);
    }
}

/// The messages. Cloning is cheap and changing one copies that one at most, so a chunk of a stream does not copy a long
/// chat that the window still draws.
#[derive(Clone, Debug, Default)]
pub struct History {
    items: Vec<Arc<HistoryItem>>,
    revision: u64,
}

impl Deref for History {
    type Target = [Arc<HistoryItem>];

    fn deref(&self) -> &Self::Target {
        &self.items
    }
}

impl From<Vec<HistoryItem>> for History {
    fn from(items: Vec<HistoryItem>) -> Self {
        Self { items: items.into_iter().map(Arc::new).collect(), revision: 1 }
    }
}

impl History {
    /// Grows with every change.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn set(&mut self, items: Vec<HistoryItem>) {
        self.items = items.into_iter().map(Arc::new).collect();
        self.revision += 1;
    }

    pub fn push(&mut self, item: HistoryItem) {
        self.items.push(Arc::new(item));
        self.revision += 1;
    }

    pub fn truncate(&mut self, len: usize) {
        if len < self.items.len() {
            self.items.truncate(len);
            self.revision += 1;
        }
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.items.len() {
            self.items.remove(index);
            self.revision += 1;
        }
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut HistoryItem> {
        let item = self.items.get_mut(index)?;
        self.revision += 1;
        Some(Arc::make_mut(item))
    }

    pub fn by_id(&mut self, id: &str) -> Option<&mut HistoryItem> {
        let index = self.items.iter().position(|item| item.id == id)?;
        self.get_mut(index)
    }

    /// The newest reply.
    pub fn last_reply(&mut self) -> Option<&mut HistoryItem> {
        let index = self.items.iter().rposition(|item| item.role == ChatRole::Assistant)?;
        self.get_mut(index)
    }

    /// The last message, if it is a reply.
    pub fn trailing_reply(&mut self) -> Option<&mut HistoryItem> {
        let index = self.items.len().checked_sub(1)?;
        if self.items[index].role == ChatRole::Assistant { self.get_mut(index) } else { None }
    }

    pub fn tool(&self, id: &str) -> Option<&ToolCall> {
        self.items.iter().rev().flat_map(|item| &item.tool_calls).find(|call| call.id == id)
    }

    /// Changes the call `id`, or returns `None` when there is none.
    pub fn tool_mut(&mut self, id: &str) -> Option<&mut ToolCall> {
        let index = self.items.iter().rposition(|item| item.tool_calls.iter().any(|call| call.id == id))?;
        self.get_mut(index)?.tool_calls.iter_mut().find(|call| call.id == id)
    }

    /// Changes every message that `matches`, and copies no other.
    pub fn change_where(&mut self, matches: impl Fn(&HistoryItem) -> bool, mut change: impl FnMut(&mut HistoryItem)) {
        for item in self.items.iter_mut().filter(|item| matches(item)) {
            change(Arc::make_mut(item));
            self.revision += 1;
        }
    }

    pub fn finish_thinking(&mut self, now: i64) {
        self.change_where(|item| item.thinking_active, |item| item.finish_thinking(now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_copies_only_its_message() {
        let mut history = History::from(vec![HistoryItem::new(ChatRole::User, "hi"), HistoryItem::reply()]);
        let drawn = history.clone();
        history.last_reply().unwrap().content.push_str("hello");
        assert!(Arc::ptr_eq(&history[0], &drawn[0]) && !Arc::ptr_eq(&history[1], &drawn[1]));
        assert_eq!((drawn[1].content.as_str(), history[1].content.as_str()), ("", "hello"));
        assert!(history.revision() > drawn.revision());
        let revision = history.revision();
        history.finish_thinking(1);
        assert_eq!(history.revision(), revision);
    }

    #[test]
    fn reads_what_2x_saved() {
        let raw = serde_json::json!({
            "id": "a", "role": "assistant", "content": "ok", "thinking": "hm", "thinkingActive": false, "thinkingStartAt": 5, "thinkingEndAt": 9,
            "toolCalls": [{"id": "t", "name": "builtin_read_file", "arguments": "{}", "status": "errored", "parsedArgs": {"filepath": "a.rs"}, "answers": {"q": "yes"}}],
            "contextItems": [{"name": "a.rs", "content": "x", "uri": "file:///a.rs"}], "hold": {"kind": "oracle", "errors": 2},
        });
        let item: HistoryItem = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!((item.tool_calls[0].status, item.hold), (ToolStatus::Errored, Some(Hold::Oracle { errors: 2 })));
        let mut expected = raw;
        expected.as_object_mut().unwrap().remove("thinkingActive");
        assert_eq!(serde_json::to_value(item).unwrap(), expected);
    }
}
