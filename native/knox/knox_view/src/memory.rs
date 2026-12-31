// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the Memory page shows, computed from what Memory Brain answers (`knoxGuiMemory.ts` and `gui/widget/memory`).
//!
//! - [`browse`]: the Memories tab: filters, groups, selection, the form, exports.
//! - [`overview`]: the cards of the Overview tab.
//! - [`sessions`], [`graph`], [`recipes`] and [`settings`]: the other tabs.
//! - [`format`]: numbers, dates and colours that they share.

pub mod browse;
pub mod format;
pub mod graph;
pub mod overview;
pub mod recipes;
pub mod sessions;
pub mod settings;

/// What retrieval keeps: a score of at least this much, and this many memories (KN-376, KN-311).
pub const RETRIEVAL_THRESHOLD: f64 = 0.35;
pub const RETRIEVAL_TOP_K: usize = 50;
