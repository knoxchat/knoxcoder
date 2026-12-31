// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The code blocks of replies and tools: their bars, and how much of them is shown.

use std::ops::Range;

use knox_types::ChatRole;
use knox_types::protocol::events::ApplyState;
use knox_util::js;
use knox_util::tool_path::sanitize;

use crate::input::LineRange;
use crate::markdown::{Block, Fence, blocks};
use crate::state::History;
use crate::transcript::reply_text;

/// How long a block says Applied before it offers to apply again.
pub const APPLIED_MS: i64 = 5000;

/// What the Apply button of a block shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyButton {
    Apply,
    Streaming,
    /// Accept and Reject, for this many changes.
    Review {
        diffs: u32,
    },
    Applied,
}

/// `was_rejected`: the user pressed Reject, so nothing was applied.
pub fn apply_button(state: Option<&ApplyState>, was_rejected: bool) -> ApplyButton {
    let Some(state) = state else { return ApplyButton::Apply };
    let diffs = state.num_diffs.unwrap_or(0);
    match state.status.as_deref() {
        Some("streaming") => ApplyButton::Streaming,
        Some("done") => ApplyButton::Review { diffs },
        Some("closed") if !was_rejected && diffs == 0 => ApplyButton::Applied,
        _ => ApplyButton::Apply,
    }
}

/// The files whose changes wait for Accept or Reject.
pub fn pending(states: &[ApplyState]) -> impl Iterator<Item = &ApplyState> {
    states.iter().filter(|state| state.status.as_deref() == Some("done"))
}

/// Names the apply of a block of a message.
pub fn stream_id(message: &str, block: usize) -> String {
    format!("{message}:fence:{block}")
}

/// The next block of the newest reply for the shortcut that applies code: one step for each that was applied.
pub fn next_to_apply(history: &History, states: &[ApplyState]) -> Option<(String, Fence)> {
    let reply = history.iter().rev().find(|item| item.role == ChatRole::Assistant && !reply_text(item).is_empty())?;
    let fences: Vec<_> = blocks(&reply.content).into_iter().filter_map(|block| if let Block::Fence(fence) = block { Some(fence) } else { None }).collect();
    let done = (0..fences.len()).filter(|block| pending(states).any(|state| state.stream_id == stream_id(&reply.id, *block))).count();
    fences.into_iter().nth(done).map(|fence| (stream_id(&reply.id, done), fence))
}

/// `L10-20`, `10:20` or `L10` as 0-based lines.
pub fn parse_range(range: &str) -> Option<LineRange> {
    let found = re!(r"(?i)^L?(\d+)(?:\s*[-:]\s*L?(\d+))?$").captures(js::trim(range))?;
    let start: u32 = found[1].parse().ok().filter(|start| *start > 0)?;
    let end = found.get(2).and_then(|end| end.as_str().parse().ok()).filter(|end| *end >= start).unwrap_or(start);
    Some(LineRange { start: start - 1, end: end - 1 })
}

/// The folder with its `/`, and the name.
pub fn split_path(filepath: &str) -> (String, String) {
    let path = sanitize(filepath).replace('\\', "/");
    let (folder, name) = path.split_at(path.rfind('/').map_or(0, |at| at + 1));
    (folder.into(), name.into())
}

/// A block with a file name has the bar with Apply; others have Copy and Insert.
pub fn has_file(filepath: Option<&str>) -> bool {
    filepath.is_some_and(|path| re!(r"(?i)\.[0-9a-z]+$").is_match(path))
}

/// The command of a block, without a prompt before it.
pub fn terminal_command(code: &str) -> &str {
    code.strip_prefix("$ ").unwrap_or(code)
}

/// Whether a block is open: as the user left it, else when it has code.
pub fn is_open(code: &str, chosen: Option<bool>) -> bool {
    chosen.unwrap_or_else(|| !js::trim(code).is_empty())
}

pub const COLLAPSED_LINES: usize = 12;
const MAX_LINES: usize = 400;

/// The lines of a block that are shown. While it streams, and with `shows_end`, those are its last.
pub fn visible_lines(count: usize, is_expanded: bool, shows_end: bool) -> Range<usize> {
    let size = count.min(if is_expanded { MAX_LINES } else { COLLAPSED_LINES });
    if shows_end { count - size..count } else { 0..size }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::HistoryItem;

    fn state(id: &str, status: &str, num_diffs: u32) -> ApplyState {
        ApplyState { stream_id: id.into(), status: Some(status.into()), num_diffs: Some(num_diffs), filepath: None, file_content: None }
    }

    #[test]
    fn applying() {
        for (state, was_rejected, expected) in [
            (None, false, ApplyButton::Apply),
            (Some(state("a", "streaming", 0)), false, ApplyButton::Streaming),
            (Some(state("a", "done", 3)), false, ApplyButton::Review { diffs: 3 }),
            (Some(state("a", "closed", 0)), false, ApplyButton::Applied),
            (Some(state("a", "closed", 0)), true, ApplyButton::Apply),
            (Some(state("a", "closed", 2)), false, ApplyButton::Apply),
        ] {
            assert_eq!(apply_button(state.as_ref(), was_rejected), expected, "{state:?}");
        }
        assert_eq!(pending(&[state("1", "done", 1), state("2", "streaming", 0)]).count(), 1);
        let reply = HistoryItem { id: "m".into(), ..HistoryItem::new(ChatRole::Assistant, "```a\n1\n```\n```b\n2\n```") };
        let history = History::from(vec![reply, HistoryItem::reply()]);
        let next = |states: &[ApplyState]| next_to_apply(&history, states).map(|(id, fence)| (id, fence.code));
        assert_eq!(next(&[]), Some(("m:fence:0".into(), "1".into())));
        assert_eq!(next(&[state("m:fence:0", "done", 1)]), Some(("m:fence:1".into(), "2".into())));
        assert_eq!(next(&[state("m:fence:0", "done", 1), state("m:fence:1", "done", 1)]), None);
    }

    #[test]
    fn bars() {
        let range = |start, end| Some(LineRange { start, end });
        assert_eq!(["L10-20", "3", "5:2", "x", "L0"].map(parse_range), [range(9, 19), range(2, 2), range(4, 4), None, None]);
        let split = |path| split_path(path);
        assert_eq!(split("tetris/src/main.rs"), ("tetris/src/".into(), "main.rs".into()));
        assert_eq!(split(">tetris/src/main.rs"), ("tetris/src/".into(), "main.rs".into()));
        assert_eq!(split("main.rs"), (String::new(), "main.rs".into()));
        assert!(has_file(Some("app.ts")) && !has_file(Some("plain")) && !has_file(None));
        assert_eq!((terminal_command("$ npm test"), terminal_command("npm test")), ("npm test", "npm test"));
        assert!(is_open("code", None) && !is_open("  ", None) && !is_open("code", Some(false)));
    }

    #[test]
    fn lines() {
        for (count, is_expanded, shows_end, expected) in
            [(0, true, false, 0..0), (30, false, true, 18..30), (30, false, false, 0..12), (1000, true, false, 0..400), (1000, true, true, 600..1000)]
        {
            assert_eq!(visible_lines(count, is_expanded, shows_end), expected, "{count}");
        }
    }
}
