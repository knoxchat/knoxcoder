// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MEM-67: what one search cost in each channel. The limits are in the channels; this is what a search returns beside its
//! hits. (2.x kept the report of the last search in a global, which two sessions overwrote for each other.)

use crate::types::{MemoryRef, text_enum};
use knox_util::clock;
use serde::Serialize;

text_enum! {
    Channel { Lexical = "lexical", Ripgrep = "ripgrep", Graph = "graph", Tree = "tree" } else Lexical
}

text_enum! {
    /// NEW-11: the class of a question, which scales the weights of the channels.
    QueryClass { Exact = "exact", Conceptual = "conceptual", General = "general" } else General
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ChannelCost {
    pub channel: Channel,
    pub latency_ms: i64,
    /// Rows looked at.
    pub visited: usize,
    pub timed_out: bool,
    pub truncated: bool,
}

/// A memory that the coverage floor removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BelowFloor {
    #[serde(flatten)]
    pub memory: MemoryRef,
    pub title: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SearchReport {
    pub channels: Vec<ChannelCost>,
    pub as_of: Option<String>,
    pub reserved_tree_kept: usize,
    pub hops: usize,
    pub gw_over_beam: bool,
    /// FIX-24: these reached the candidates, so a right one among them was lost by the selection (ε_S), not by a channel.
    pub below_floor: Vec<BelowFloor>,
    pub query_class: Option<QueryClass>,
}

impl ChannelCost {
    pub const fn empty(channel: Channel) -> Self {
        Self { channel, latency_ms: 0, visited: 0, timed_out: false, truncated: false }
    }

    /// Runs `search` and takes its time; `visited` counts its rows.
    pub fn timed<T>(channel: Channel, search: impl FnOnce() -> T, visited: impl FnOnce(&T) -> usize) -> (T, Self) {
        let started = clock::now_ms();
        let found = search();
        let cost = Self { latency_ms: (clock::now_ms() - started).max(0), visited: visited(&found), ..Self::empty(channel) };
        (found, cost)
    }
}
