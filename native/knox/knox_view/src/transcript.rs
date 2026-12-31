// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How the messages of the chat are shown.

use std::ops::Range;

use knox_types::{ChatRole, ToolStatus};
use knox_util::js;
use regex::Regex;

use crate::input::Doc;
use crate::state::{ChatMode, ChatState, History, HistoryItem, ToolCall};
use crate::tools::status::is_live;

/// A question and everything until the next one. Messages before the first question are a turn without one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub user: Option<usize>,
    pub items: Range<usize>,
}

pub fn turns(history: &History) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    for (index, item) in history.iter().enumerate() {
        let is_user = item.role == ChatRole::User;
        match turns.last_mut() {
            Some(turn) if !is_user => turn.items.end = index + 1,
            _ => turns.push(Turn { user: is_user.then_some(index), items: index..index + 1 }),
        }
    }
    turns
}

pub fn last_user(history: &History) -> Option<usize> {
    history.iter().rposition(|item| item.role == ChatRole::User)
}

/// The text without tool calls that the model wrote as markup, and control tags like
/// `<budget:token_budget>200000</budget:token_budget>`.
pub fn strip_markup(text: &str) -> String {
    let calls = [
        re!(r"(?i)<\s*\/?(?:\s*\/)*\s*[|\uFF5C](?:\s*[|\uFF5C])*\s*DSML"),
        re!(r"(?i)<\s*\/?\s*tool_calls?\b"),
        re!(r"(?i)<\s*\/?\s*function_calls?\b"),
        re!(r"(?i)<\s*\/?\s*invoke\b"),
        re!(r"(?i)<\s*function\s*="),
        re!(r"(?i)<\s*function\s+"),
    ];
    let end = calls.iter().filter_map(|call| call.find(text)).map(|found| found.start()).min().unwrap_or(text.len());
    let text = strip_control_tags(&text[..end]);
    let text = re!(r"[ \t]+\n").replace_all(&text, "\n");
    re!(r"\n{3,}").replace_all(&text, "\n\n").trim_end_matches(js::is_space).to_string()
}

fn strip_control_tags(text: &str) -> String {
    macro_rules! tag {
        ($before:literal, $after:literal) => {
            re!(concat!(
                $before,
                r"((?:budget|token_budget|thinking_budget|reasoning_budget|context_budget):[A-Za-z_][\w-]*|[A-Za-z_][\w]*:(?:budget|token_budget|thinking_budget|reasoning_budget|context_budget))",
                $after
            ))
        };
    }
    if !text.contains('<') {
        return text.to_string();
    }
    let open: &Regex = tag!(r"(?i)<\s*", r"\b[^>]*>");
    let close: &Regex = tag!(r"(?i)<\/\s*", r"\s*>");
    // A pair goes with what is in it.
    let mut text = text.to_string();
    let mut from = 0;
    while let Some(found) = open.captures_at(&text, from) {
        let (start, end) = found.get(0).map_or((0, 0), |tag| (tag.start(), tag.end()));
        let pair = close.captures_iter(&text[end..]).find(|other| other[1].eq_ignore_ascii_case(&found[1]));
        match pair.and_then(|pair| pair.get(0)).map(|tag| end + tag.end()) {
            Some(end) => text.replace_range(start..end, ""),
            None => from = end,
        }
    }
    let text = tag!(r"(?i)<\s*", r#"\b[^>]*>\s*-?\d+\s*"?"#).replace_all(&text, "");
    let text = tag!(r"(?i)<\|\s*", r#"\s*\|>\s*-?\d*\s*"?"#).replace_all(&text, "");
    tag!(r"(?i)<\s*\/?\s*", r"\b[^>]*>").replace_all(&text, "").into_owned()
}

/// The reply as it is shown.
pub fn reply_text(item: &HistoryItem) -> String {
    js::trim(&strip_markup(&item.content)).to_string()
}

/// Whether the reply says the same as the one before it, so that it is not shown twice.
pub fn is_duplicate_reply(history: &History, index: usize) -> bool {
    let Some(item) = history.get(index).filter(|item| item.role == ChatRole::Assistant && !js::trim(&item.content).is_empty()) else { return false };
    let before = history[..index].iter().rev().find(|item| item.role != ChatRole::Thinking);
    before.is_some_and(|before| before.role == ChatRole::Assistant && reply_text(before) == reply_text(item) && !reply_text(item).is_empty())
}

/// Whether the turn shows anything yet. Until then the frame of the question shines.
pub fn has_progress(history: &History, user: usize) -> bool {
    let has_text = |text: &str| !js::trim(text).is_empty();
    history
        .iter()
        .skip(user + 1)
        .take_while(|item| item.role != ChatRole::User)
        .any(|item| !item.tool_calls.is_empty() || item.role == ChatRole::Thinking || item.thinking.as_deref().is_some_and(has_text) || has_text(&item.content))
}

/// Whether a finished reply stops in the middle of a sentence, so that Continue is offered.
pub fn is_cut_off(content: &str) -> bool {
    let content = js::trim(content);
    let ends_well = [".", "?", "!", "```", ":"].iter().any(|end| content.ends_with(end));
    !content.is_empty() && !ends_well && !re!(r"\p{Emoji}").is_match(js::slice(content, -2, None))
}

/// The call that the composer asks about: the newest one that is not finished, else the last.
pub fn current_tool_call(history: &History) -> Option<&ToolCall> {
    let calls = history.iter().rev().map(|item| &item.tool_calls).find(|calls| !calls.is_empty())?;
    calls.iter().rfind(|call| is_live(call.status)).or(calls.last())
}

/// Whether the message at the end of the chat shows "Thinking…".
pub fn shows_thinking_placeholder(chat: &ChatState, item: &HistoryItem, model_thinks: bool) -> bool {
    chat.is_streaming
        && !chat.is_gathering_context
        && model_thinks
        && item.content.is_empty()
        && item.thinking.as_deref().unwrap_or_default().is_empty()
        && item.tool_calls.iter().all(|call| call.status != ToolStatus::Generated)
}

/// Thoughts are open only while thinking is all there is, unless the user chose.
pub fn is_thinking_collapsed(item: &HistoryItem) -> bool {
    item.thinking_collapsed.unwrap_or_else(|| !item.thinking_active || !item.tool_calls.is_empty() || !reply_text(item).is_empty())
}

/// How long the model thought, or has been thinking.
pub fn thinking_time(item: &HistoryItem, now: i64) -> Option<String> {
    let start = item.thinking_start_at.filter(|start| *start != 0)?;
    Some(js::to_fixed((item.thinking_end_at.unwrap_or(now) - start) as f64 / 1000., 1) + "s")
}

/// What the user wrote, to edit it.
pub fn user_doc(item: &HistoryItem) -> Doc {
    item.input_doc.clone().filter(|doc| !doc.0.is_empty()).unwrap_or_else(|| Doc::from_text(&item.content))
}

/// Edit mode lists its code above the first message, or above the composer while there is none.
pub fn shows_code_to_edit(mode: ChatMode, index: usize) -> bool {
    mode == ChatMode::Edit && index == 0
}

/// Whether the last question stays at the top while the reply runs below it.
pub fn floats_last_user(chat: &ChatState, is_following: bool) -> bool {
    chat.is_streaming && is_following && last_user(&chat.history).is_some()
}

/// Pixels from the end that count as the end.
const END_THRESHOLD: f32 = 24.;

/// Whether the chat goes on following the reply. Scrolling up pauses it, also near the end, so that it does not fight the
/// wheel; reaching the end resumes. What the layout does by itself changes nothing.
pub fn follows(is_following: bool, user_scrolled_by: f32, distance_to_end: f32) -> bool {
    if user_scrolled_by < 0. { false } else { is_following || (user_scrolled_by > 0. && distance_to_end <= END_THRESHOLD) }
}

/// Characters of a saved tool output that the chat keeps.
const MAX_OUTPUT: usize = 32_000;

/// The end of a long text, from the start of a line.
pub fn cap_output(text: &str) -> &str {
    if js::len(text) <= MAX_OUTPUT {
        return text;
    }
    let tail = js::slice(text, -(MAX_OUTPUT as isize), None);
    tail.split_once('\n').map(|(_, rest)| rest).filter(|rest| !rest.is_empty()).unwrap_or(tail)
}

/// Whether the chat is so long that a new one is offered.
pub fn is_large(history: &History) -> bool {
    let sizes = history.iter().map(|item| {
        let tools = item.tool_calls.iter().map(|call| js::len(&call.arguments) + call.output.as_deref().map_or(0, js::len));
        js::len(&item.content) + item.thinking.as_deref().map_or(0, js::len) + tools.sum::<usize>()
    });
    64 + 2 * sizes.sum::<usize>() > 8_000_000
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history(items: &[(ChatRole, &str)]) -> History {
        History::from(items.iter().map(|(role, content)| HistoryItem::new(*role, *content)).collect::<Vec<_>>())
    }

    use ChatRole::{Assistant, Thinking, Tool, User};

    #[test]
    fn questions_split_the_chat() {
        let chat = history(&[Assistant, Tool, User, Assistant, Tool, User, Assistant].map(|role| (role, "")));
        let turn = |user, items| Turn { user, items };
        assert_eq!(turns(&chat), [turn(None, 0..2), turn(Some(2), 2..5), turn(Some(5), 5..7)]);
        assert_eq!((last_user(&chat), turns(&history(&[]))), (Some(5), vec![]));
        let chat = |is_streaming| ChatState { is_streaming, history: chat.clone(), ..ChatState::default() };
        assert!(floats_last_user(&chat(true), true) && !floats_last_user(&chat(true), false) && !floats_last_user(&chat(false), true));
        assert!(!floats_last_user(&ChatState { is_streaming: true, ..ChatState::default() }, true));
    }

    #[test]
    fn replies() {
        let chat = history(&[(Assistant, "hello"), (Thinking, "x"), (Assistant, "hello "), (Assistant, "later"), (User, "later"), (Assistant, "later")]);
        assert_eq!((0..6).filter(|index| is_duplicate_reply(&chat, *index)).collect::<Vec<_>>(), [2]);
        assert!(has_progress(&history(&[(User, "fix it"), (Assistant, "hello")]), 0));
        assert!(!has_progress(&history(&[(User, "fix it"), (Assistant, " "), (User, "x"), (Assistant, "y")]), 0));
        for (content, expected) in [("unfinished thought", true), ("Done.", false), ("```\nx\n```", false), ("Great 🎉", false), ("", false)] {
            assert_eq!(is_cut_off(content), expected, "{content}");
        }
    }

    #[test]
    fn markup_of_tools_is_not_shown() {
        for (text, expected) in [
            ("Hi  \n\n\n\nthere\n", "Hi\n\nthere"),
            ("Reading.\n<tool_calls>\n<invoke name=\"x\">", "Reading."),
            ("ok <｜DSML｜function_calls>", "ok"),
            ("a <function=read>", "a"),
            ("a<budget:token_budget>200000</budget:token_budget>b", "ab"),
            ("a <budget:token_budget>200000", "a"),
            ("a <|x:budget|> 12 b", "a b"),
            ("a < b and <div>", "a < b and <div>"),
        ] {
            assert_eq!(strip_markup(text), expected, "{text}");
        }
    }

    #[test]
    fn the_call_to_ask_about() {
        let call = |id: &str, status| ToolCall::new(id, "x", "", status);
        let mut items = vec![HistoryItem::reply(), HistoryItem::new(User, "x")];
        assert!(current_tool_call(&History::from(items.clone())).is_none());
        items[0].tool_calls = vec![call("a", ToolStatus::Generated), call("b", ToolStatus::Calling), call("c", ToolStatus::Done)];
        assert_eq!(current_tool_call(&History::from(items.clone())).unwrap().id, "b");
        items[0].tool_calls[..2].iter_mut().for_each(|call| call.status = ToolStatus::Done);
        assert_eq!(current_tool_call(&History::from(items)).unwrap().id, "c");
    }

    #[test]
    fn thoughts() {
        let mut item = HistoryItem { thinking: Some("hm".into()), thinking_active: true, thinking_start_at: Some(1000), ..HistoryItem::reply() };
        assert!(!is_thinking_collapsed(&item));
        assert_eq!(thinking_time(&item, 3500).as_deref(), Some("2.5s"));
        item.content = "answer".into();
        assert!(is_thinking_collapsed(&item));
        item.thinking_collapsed = Some(false);
        assert!(!is_thinking_collapsed(&item));
        let chat = ChatState { is_streaming: true, ..ChatState::default() };
        let empty = HistoryItem::reply();
        assert!(
            shows_thinking_placeholder(&chat, &empty, true)
                && !shows_thinking_placeholder(&chat, &empty, false)
                && !shows_thinking_placeholder(&chat, &item, true)
        );
    }

    #[test]
    fn following_the_reply() {
        for (is_following, scrolled, distance, expected) in [
            (true, -1., 5., false),
            (true, 0., 500., true),
            (false, 0., 0., false),
            (false, 10., 20., true),
            (false, 10., 100., false),
            (true, 10., 100., true),
        ] {
            assert_eq!(follows(is_following, scrolled, distance), expected, "{is_following} {scrolled} {distance}");
        }
    }

    #[test]
    fn long_chats() {
        assert_eq!(cap_output("hello"), "hello");
        let long = format!("{}\n{}", "a".repeat(10), "b".repeat(MAX_OUTPUT + 50));
        assert_eq!(cap_output(&long), "b".repeat(MAX_OUTPUT));
        assert!(!is_large(&history(&[(Assistant, &"x".repeat(100))])) && is_large(&history(&[(Assistant, &"x".repeat(8_000_000))])));
    }
}
