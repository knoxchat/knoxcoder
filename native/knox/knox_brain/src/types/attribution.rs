// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The attribution log (MEM-17, MEM-18): which memories a turn was shown, which it cited, and whether that helped.

use super::text_enum;
use serde::{Deserialize, Serialize};

text_enum! {
    /// What an answer can cite as `[mem:type:id]`.
    CiteKind { Semantic = "semantic", Episodic = "episodic", Recipe = "recipe" } else Semantic
}

text_enum! {
    /// `turn` is a normal answer, `ablation` the same question asked again without the memory (MEM-59).
    AttributionSource { Turn = "turn", Ablation = "ablation" } else Turn
}

/// The parts of the score when the memory was shown, so MEM-62 can replay η_U and η_R.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AttributionFeatures {
    pub rel: f64,
    #[serde(rename = "U")]
    pub u: f64,
    #[serde(rename = "R")]
    pub r: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AttributionRow {
    pub id: i64,
    pub turn_id: Option<String>,
    pub session_id: Option<String>,
    pub mem_type: CiteKind,
    pub mem_id: String,
    pub injected: bool,
    pub cited: bool,
    /// `None` until the outcome of the turn is known.
    pub helpful: Option<bool>,
    pub channel: Option<String>,
    pub score: Option<f64>,
    pub source: AttributionSource,
    /// The chance that it was shown (MEM-60); `None` when it always is.
    pub propensity: Option<f64>,
    pub scope_key: Option<String>,
    pub features: Option<AttributionFeatures>,
    pub created_at: Option<String>,
}

impl AttributionRow {
    pub fn is_ablation(&self) -> bool {
        self.source == AttributionSource::Ablation
    }
}
