// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The memories that the last prompt got.

use knox_types::protocol::core::InjectedMemory;
use knox_util::js;

use crate::State;
use crate::text::Text;

/// In the mode `selective`, memories with a lower score are folded away.
const LOW_SCORE: f64 = 0.7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryIcon {
    Goal,
    Pin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLine {
    pub icon: Option<MemoryIcon>,
    pub title: Text,
    /// `[fact]`.
    pub category: Option<String>,
    pub score: Option<String>,
    pub reason: Text,
    /// The words that matched.
    pub evidence: Vec<String>,
    /// The memory that Pin, Not relevant and Forget change. `None`: it has no such buttons.
    pub id: Option<i64>,
    pub is_pinned: bool,
    /// One of the buttons works.
    pub is_busy: bool,
}

impl MemoryLine {
    fn new(item: &InjectedMemory, busy: Option<i64>) -> Self {
        let is_timeout = item.kind == "timeout";
        let is_pinned = item.pinned == Some(true);
        let category = item.category.as_deref().filter(|category| !category.is_empty()).or_else(|| (item.kind == "goal").then_some("C_goal"));
        Self {
            icon: if item.kind == "goal" { Some(MemoryIcon::Goal) } else { is_pinned.then_some(MemoryIcon::Pin) },
            title: if is_timeout { Text::key("memoryInjectUnavailable") } else { Text::Plain(item.title.clone()) },
            category: category.map(|category| format!("[{category}]")),
            score: item.score.filter(|score| score.is_finite()).map(|score| js::to_fixed(score, 2)),
            reason: if is_timeout { Text::key("memoryContextTimeoutReason") } else { Text::Plain(item.reason.clone()) },
            evidence: item.evidence.clone().filter(|_| !is_timeout).unwrap_or_default(),
            id: actionable(item),
            is_pinned,
            is_busy: item.id.is_some() && item.id == busy,
        }
    }
}

fn actionable(item: &InjectedMemory) -> Option<i64> {
    item.id.filter(|_| item.kind == "semantic")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoriesPanel {
    pub is_open: bool,
    pub title: Text,
    pub lines: Vec<MemoryLine>,
    /// The button that shows or hides the memories with a low score.
    pub more: Option<Text>,
    /// `memoryInjectNoActions` shows below.
    pub has_no_actions: bool,
}

impl MemoriesPanel {
    pub fn new(state: &State) -> Option<Self> {
        let items = &state.chat.injected_memories;
        if items.is_empty() {
            return None;
        }
        let view = &state.panels.session;
        let is_timeout = matches!(items.as_slice(), [item] if item.kind == "timeout");
        let is_low = |item: &&InjectedMemory| {
            state.memory.mode == "selective" && !matches!(item.kind.as_str(), "timeout" | "goal") && item.score.is_some_and(|score| score < LOW_SCORE)
        };
        let (low, high): (Vec<_>, Vec<_>) = items.iter().partition(is_low);
        let hidden = low.len();
        let shown = high.into_iter().chain(low.into_iter().filter(|_| view.shows_low_scores));
        Some(Self {
            is_open: view.memories_open,
            title: if is_timeout { Text::key("memoryInjectUnavailable") } else { Text::with("memoryInjectedTitle", &[("count", &items.len())]) },
            lines: shown.map(|item| MemoryLine::new(item, view.busy_memory)).collect(),
            more: (hidden > 0)
                .then(|| if view.shows_low_scores { Text::key("memoryHideLowerScoring") } else { Text::with("memoryShowLowerScoring", &[("count", &hidden)]) }),
            has_no_actions: !is_timeout && items.iter().all(|item| actionable(item).is_none()),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::text::assert_translated;

    fn state(items: Value) -> State {
        let mut state = State::default();
        state.chat.injected_memories = serde_json::from_value(items).unwrap();
        state
    }

    #[test]
    fn low_scores_are_folded_away() {
        let mut state = state(json!([
            { "id": 1, "kind": "semantic", "title": "a", "reason": "lexical: jwt", "score": 0.9, "pinned": true, "category": "fact", "evidence": ["jwt"] },
            { "id": 2, "kind": "semantic", "title": "b", "reason": "graph", "score": 0.4 },
            { "id": null, "kind": "goal", "title": "ship", "reason": "goal", "score": 0.1 },
        ]));
        let ids = |state: &State| MemoriesPanel::new(state).unwrap().lines.iter().map(|line| line.id).collect::<Vec<_>>();
        state.memory.mode = "full".into();
        assert_eq!((ids(&state), MemoriesPanel::new(&state).unwrap().more), (vec![Some(1), Some(2), None], None));
        state.memory.mode = "selective".into();
        let panel = MemoriesPanel::new(&state).unwrap();
        assert_eq!((ids(&state), panel.more, panel.has_no_actions), (vec![Some(1), None], Some(Text::with("memoryShowLowerScoring", &[("count", &1)])), false));
        let line = &panel.lines[0];
        assert_eq!((line.icon, line.category.as_deref(), line.score.as_deref(), line.evidence.len()), (Some(MemoryIcon::Pin), Some("[fact]"), Some("0.90"), 1));
        assert_eq!((panel.lines[1].icon, panel.lines[1].category.as_deref()), (Some(MemoryIcon::Goal), Some("[C_goal]")));
        state.panels.session.shows_low_scores = true;
        state.panels.session.busy_memory = Some(2);
        assert_eq!(ids(&state), [Some(1), None, Some(2)]);
        assert!(MemoriesPanel::new(&state).unwrap().lines[2].is_busy);
    }

    #[test]
    fn the_context_came_too_late() {
        let panel = MemoriesPanel::new(&state(json!([{ "id": null, "kind": "timeout", "title": "x", "reason": "y" }]))).unwrap();
        assert_eq!((panel.title, panel.has_no_actions), (Text::key("memoryInjectUnavailable"), false));
        assert_eq!(panel.lines[0].reason, Text::key("memoryContextTimeoutReason"));
        let panel = MemoriesPanel::new(&state(json!([{ "id": 4, "kind": "episodic", "title": "x", "reason": "y" }]))).unwrap();
        assert!(panel.has_no_actions);
        assert_eq!(MemoriesPanel::new(&state(json!([]))), None);
        assert_translated([
            "memoryInjectUnavailable",
            "memoryContextTimeoutReason",
            "memoryInjectNoActions",
            "memoryHideLowerScoring",
            "memoryShowLowerScoring",
        ]);
    }
}
