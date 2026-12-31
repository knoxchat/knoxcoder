// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Keeps a tool call and its results together: providers reject one without the other.

use knox_types::ChatMessage;
use std::collections::BTreeSet;

fn calls(message: &ChatMessage, id: &str) -> bool {
    matches!(message, ChatMessage::Assistant(_)) && message.tool_calls().iter().any(|call| call.id.as_deref() == Some(id))
}

fn result_id(message: &ChatMessage) -> Option<&str> {
    match message {
        ChatMessage::Tool(result) => Some(result.tool_call_id.as_str()).filter(|id| !id.is_empty()),
        _ => None,
    }
}

/// The message before `index` that made the call `id`, in the same turn of the user.
fn call_before(messages: &[ChatMessage], index: usize, id: &str) -> Option<usize> {
    let same_turn = messages[..index].iter().enumerate().rev().take_while(|(_, message)| !matches!(message, ChatMessage::User { .. }));
    same_turn.map(|(at, message)| (at, calls(message, id))).find_map(|(at, calls)| calls.then_some(at))
}

/// Moves a boundary between old and recent messages back until it does not separate a call from its result.
pub(super) fn adjust_boundary(messages: &[ChatMessage], mut boundary: usize) -> usize {
    while let Some(call) = messages.get(boundary).and_then(result_id).and_then(|id| call_before(messages, boundary, id)) {
        boundary = call;
    }
    boundary
}

/// The message at `index` with all calls and results that belong to it.
pub(super) fn with_tool_pairs(messages: &[ChatMessage], index: usize) -> BTreeSet<usize> {
    let mut found = BTreeSet::from([index]);
    let mut open = vec![index];
    while let Some(index) = open.pop() {
        let message = &messages[index];
        let mut related: Vec<usize> = Vec::new();
        if !message.tool_calls().is_empty() {
            let results = messages[index + 1..].iter().map_while(result_id).enumerate();
            related.extend(results.filter(|(_, id)| calls(message, id)).map(|(at, _)| index + 1 + at));
        }
        related.extend(result_id(message).and_then(|id| call_before(messages, index, id)));
        open.extend(related.into_iter().filter(|index| found.insert(*index)));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::assistant_with_call;

    #[test]
    fn moves_the_boundary_before_the_call() {
        let messages = [ChatMessage::user("a"), assistant_with_call("b", "t1", "read_file", "{}"), ChatMessage::tool("t1", "result"), ChatMessage::user("c")];
        assert_eq!(adjust_boundary(&messages, 2), 1);
        assert_eq!([0, 1, 3, 4].map(|at| adjust_boundary(&messages, at)), [0, 1, 3, 4]);
    }

    #[test]
    fn finds_the_call_of_a_result_and_the_results_of_a_call() {
        let messages = [ChatMessage::user("a"), assistant_with_call("b", "t1", "read_file", "{}"), ChatMessage::tool("t1", "result")];
        assert_eq!(with_tool_pairs(&messages, 2), BTreeSet::from([1, 2]));
        assert_eq!(with_tool_pairs(&messages, 1), BTreeSet::from([1, 2]));
        assert_eq!(with_tool_pairs(&messages, 0), BTreeSet::from([0]));
    }
}
