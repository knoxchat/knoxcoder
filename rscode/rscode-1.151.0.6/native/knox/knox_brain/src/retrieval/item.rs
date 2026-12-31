// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What was put into a prompt and why, for the UI, the citations and the attribution log.

use crate::channel_cost::Channel;
use crate::provenance::MemorySrc;
use crate::time;
use crate::types::{AttributionFeatures, SemanticMemory, text_enum};
use knox_util::js;
use serde::{Deserialize, Serialize};

/// A fact began before it was recorded when the two are at least this far apart.
const EARLIER_MS: i64 = time::DAY_MS as i64;

text_enum! {
    ItemKind {
        Semantic = "semantic", Episodic = "episodic", Entity = "entity", Procedure = "procedure", Pattern = "pattern", Working = "working",
        Goal = "goal", Recipe = "recipe",
    } else Semantic
}

/// One entry of the injected context. The scores are those of the search; `None` where it did not come from one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InjectedMemoryItem {
    pub id: Option<i64>,
    pub kind: ItemKind,
    /// The `[mem:type:id]` token beside the line (MEM-17).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cite: Option<String>,
    /// The id as text; for a recipe its hash.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_id: Option<String>,
    pub title: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    /// The channel that found it (MEM-18).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<Channel>,
    /// The chance that it was shown (MEM-60).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub propensity: Option<f64>,
    /// MEM-62: replayed to fit η_U and η_R.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub features: Option<AttributionFeatures>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// NEW-09: it is here whatever the question is.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub standing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fts5: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigram: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recency: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub importance: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gate_passed: Option<bool>,
    /// The words and names that it shares with the question.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Vec<String>>,
}

impl InjectedMemoryItem {
    pub fn new(kind: ItemKind, title: impl Into<String>, reason: impl Into<String>) -> Self {
        Self { kind, title: title.into(), reason: reason.into(), ..Self::default() }
    }
}

/// What the entry of a fact ends with (NEW-14, `itemHeader`): that the user said it, since when it is true if that was
/// before it was recorded, and its slot, as two facts of one slot are rivals and the later one holds. Most facts have none
/// of these. It changes only when the fact is edited, so the prompt prefix stays cacheable.
pub fn header(memory: &SemanticMemory) -> String {
    let mut parts = Vec::new();
    if memory.src == Some(MemorySrc::User) {
        parts.push("stated by the user".to_owned());
    }
    let from = memory.valid_from.as_deref().and_then(time::parse);
    let recorded = time::parse(memory.recorded_at.as_deref().unwrap_or(&memory.created_at));
    if let (Some(from), Some(recorded)) = (from, recorded)
        && recorded - from >= EARLIER_MS
    {
        parts.push(format!("since {}", js::truncate(&js::iso_string(from), 10)));
    }
    if let Some(slot) = memory.slot_key.as_deref().map(js::trim).filter(|slot| !slot.is_empty()) {
        parts.push(format!("about {slot}"));
    }
    if parts.is_empty() { String::new() } else { format!(" ({})", parts.join("; ")) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_header_says_what_is_not_usual() {
        let at = "2026-12-01 10:00:00";
        let header = |src: &str, valid_from: &str, recorded_at: &str, slot: Option<&str>| {
            let row = serde_json::json!({ "id": 1, "title": "", "content": "", "src": src, "valid_from": valid_from, "recorded_at": recorded_at, "created_at": at, "slot_key": slot });
            super::header(&serde_json::from_value(row).unwrap())
        };
        let march = "2026-03-01 00:00:00";
        assert_eq!(header("assistant", at, at, None), "");
        assert_eq!(header("user", at, at, None), " (stated by the user)");
        assert_eq!(header("assistant", march, at, None), " (since 2026-03-01)");
        assert_eq!(header("user", march, at, Some("project/package manager")), " (stated by the user; since 2026-03-01; about project/package manager)");
        assert_eq!(header("assistant", at, "2026-12-01 10:05:00", None), "", "a few minutes are no stated start");
    }
}
