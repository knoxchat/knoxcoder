// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Find in the chat.

use knox_util::js;
use regex::{Regex, RegexBuilder};

use crate::state::chat::Find;
use crate::state::{History, HistoryItem};

/// `None` when the query is empty or not a pattern.
fn pattern(find: &Find) -> Option<Regex> {
    if find.query.is_empty() {
        return None;
    }
    let pattern = if find.regex { js::translate(&find.query) } else { regex::escape(&find.query) };
    RegexBuilder::new(&pattern).case_insensitive(!find.case_sensitive).build().ok()
}

pub fn is_invalid(find: &Find) -> bool {
    find.regex && !find.query.is_empty() && pattern(find).is_none()
}

fn contains(item: &HistoryItem, pattern: &Regex) -> bool {
    let tools = item.tool_calls.iter().flat_map(|call| {
        let output = call.output_items.iter().map(|item| item.content.as_str());
        [call.name.as_str(), &call.arguments, call.output.as_deref().unwrap_or_default()].into_iter().chain(output)
    });
    let context = item.context_items.iter().flat_map(|item| [item.name.as_str(), &item.content]);
    let mut texts = [item.content.as_str(), item.thinking.as_deref().unwrap_or_default()].into_iter().chain(context).chain(tools);
    texts.any(|text| pattern.is_match(text))
}

/// The messages that contain the query, also in their tools and context.
pub fn matches(history: &History, find: &Find) -> Vec<usize> {
    let Some(pattern) = pattern(find) else { return Vec::new() };
    history.iter().enumerate().filter(|(_, item)| contains(item, &pattern)).map(|(index, _)| index).collect()
}

#[cfg(test)]
mod tests {
    use knox_types::{ChatRole, ToolStatus};

    use super::*;
    use crate::state::ToolCall;

    #[test]
    fn finds_in_all_of_a_message() {
        let reply = HistoryItem {
            tool_calls: vec![ToolCall { output: Some("needle.rs".into()), ..ToolCall::new("t", "read", "{}", ToolStatus::Done) }],
            ..HistoryItem::new(ChatRole::Assistant, "Look at main.rs")
        };
        let history = History::from(vec![HistoryItem::new(ChatRole::User, "Find the Needle"), reply]);
        for (query, case_sensitive, regex, expected) in [
            ("needle", false, false, &[0, 1][..]),
            ("Needle", true, false, &[0]),
            (r"\w+\.rs", false, true, &[1]),
            (".rs", false, false, &[1]),
            ("(", false, true, &[]),
            ("(", false, false, &[]),
            ("", false, false, &[]),
        ] {
            let find = Find { query: query.into(), case_sensitive, regex, ..Default::default() };
            assert_eq!(matches(&history, &find), expected, "{query}");
            assert_eq!(is_invalid(&find), query == "(" && regex, "{query}");
        }
    }
}
