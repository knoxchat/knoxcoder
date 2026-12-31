// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Pinned sessions, matches in their text, and forks (K-043).

use indexmap::IndexMap;
use knox_types::{ChatRole, ToolStatus};
use knox_util::js;
use serde_json::Value;

use crate::state::{HistoryItem, HistorySession};

pub const MAX_PINNED: usize = 50;

/// The newest pin comes first.
pub fn toggle_pinned(pinned: &mut Vec<String>, id: &str) {
    if id.is_empty() {
        return;
    }
    let before = pinned.len();
    pinned.retain(|pin| pin != id);
    if pinned.len() == before {
        pinned.insert(0, id.into());
        pinned.truncate(MAX_PINNED);
    }
}

pub fn pinned_from_storage(raw: Option<&str>) -> Vec<String> {
    let entries: Vec<Value> = raw.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
    entries.iter().filter_map(Value::as_str).filter(|id| !id.is_empty()).take(MAX_PINNED).map(Into::into).collect()
}

/// `matches`, then the sessions of `all` whose text matched but whose title did not.
pub fn with_content_hits<'a>(matches: &[&'a HistorySession], all: &'a [HistorySession], hits: &IndexMap<String, String>) -> Vec<&'a HistorySession> {
    let missed = all.iter().filter(|session| hits.contains_key(&session.id) && !matches.iter().any(|it| it.id == session.id));
    matches.iter().copied().chain(missed).collect()
}

pub fn is_settled(status: ToolStatus) -> bool {
    matches!(status, ToolStatus::Done | ToolStatus::Errored | ToolStatus::Canceled)
}

/// The messages of a new session that goes on from the one at `index`. A fork at a reply keeps it; a fork at a user's
/// message ends before it, so that they can ask something else. Tools that never finished are cancelled, for the fork has
/// none to wait for.
pub fn fork(history: &[impl AsRef<HistoryItem>], index: usize) -> Vec<HistoryItem> {
    let Some(at) = history.get(index) else { return Vec::new() };
    let end = if at.as_ref().role == ChatRole::User { index } else { index + 1 };
    let mut items: Vec<_> = history[..end].iter().map(|item| item.as_ref().clone()).collect();
    for call in items.iter_mut().flat_map(|item| &mut item.tool_calls).filter(|call| !is_settled(call.status)) {
        call.status = ToolStatus::Canceled;
    }
    items
}

/// `title` with one `suffix`.
pub fn fork_title(title: &str, suffix: &str) -> String {
    match js::trim(title) {
        "" => suffix.into(),
        title if title.ends_with(suffix) => title.into(),
        title => format!("{title} {suffix}"),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::state::ToolCall;

    fn item(id: &str, role: ChatRole, tool: Option<ToolStatus>) -> Arc<HistoryItem> {
        let tool_calls = tool.map(|status| ToolCall::new(format!("{id}-t"), "run_command", "{}", status)).into_iter().collect();
        Arc::new(HistoryItem { id: id.into(), tool_calls, ..HistoryItem::new(role, id) })
    }

    fn session(id: &str) -> HistorySession {
        HistorySession { id: id.into(), title: id.into(), date: "2026-01-01".into(), ..HistorySession::default() }
    }

    #[test]
    fn pins_toggle_and_survive_a_restart() {
        let mut pinned = Vec::new();
        toggle_pinned(&mut pinned, "a");
        toggle_pinned(&mut pinned, "b");
        toggle_pinned(&mut pinned, "");
        assert_eq!(pinned, ["b", "a"]);
        assert_eq!(pinned_from_storage(Some(&serde_json::to_string(&pinned).unwrap())), pinned);
        toggle_pinned(&mut pinned, "b");
        assert_eq!(pinned, ["a"]);
        assert!(pinned_from_storage(Some("{oops")).is_empty());
        assert_eq!(pinned_from_storage(Some(r#"[1,"x",""]"#)), ["x"]);
        let mut many: Vec<_> = (0..MAX_PINNED + 3).map(|i| format!("s{i}")).collect();
        toggle_pinned(&mut many, "new");
        assert_eq!((many.len(), many[0].as_str()), (MAX_PINNED, "new"));
    }

    #[test]
    fn matches_in_the_text_add_sessions_once() {
        let all = ["a", "b", "c"].map(session);
        let hits = IndexMap::from([("a".to_string(), "x".to_string()), ("c".into(), "y".into())]);
        let found = with_content_hits(&[&all[0]], &all, &hits);
        assert_eq!(found.iter().map(|session| session.id.as_str()).collect::<Vec<_>>(), ["a", "c"]);
    }

    #[test]
    fn a_fork_ends_at_a_reply_or_before_a_question() {
        use ChatRole::{Assistant, User};
        let history = [item("u1", User, None), item("a1", Assistant, None), item("u2", User, None), item("a2", Assistant, None)];
        let ids = |index| fork(&history, index).into_iter().map(|item| item.id).collect::<Vec<_>>();
        assert_eq!(ids(1), ["u1", "a1"]);
        assert_eq!(ids(2), ["u1", "a1"]);
        assert_eq!(ids(3), ["u1", "a1", "u2", "a2"]);
        assert!(ids(9).is_empty() && ids(0).is_empty());
    }

    #[test]
    fn a_fork_has_no_running_tool() {
        let history = [
            item("u1", ChatRole::User, None),
            item("a1", ChatRole::Assistant, Some(ToolStatus::Calling)),
            item("a2", ChatRole::Assistant, Some(ToolStatus::Done)),
        ];
        let forked = fork(&history, 2);
        assert_eq!((forked[1].tool_calls[0].status, forked[2].tool_calls[0].status), (ToolStatus::Canceled, ToolStatus::Done));
        assert_eq!(history[1].tool_calls[0].status, ToolStatus::Calling);
    }

    #[test]
    fn fork_titles_get_one_suffix() {
        assert_eq!(["Fix bug", "Fix bug (fork)", "  "].map(|title| fork_title(title, "(fork)")), ["Fix bug (fork)", "Fix bug (fork)", "(fork)"]);
    }
}
