// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How much of a call memory may fill.
//!
//! W is the window of the model a call goes to, never the 10M ceiling of 2.x configs (MEM-27). Memory gets
//! min(`w_mem_tokens`, W − system − goal − recent turns − reserved output) (MEM-28), and never less than min(1K, W/8): when
//! the recent turns leave less, they are cut for this call (MEM-30), and when even that is not enough the caller takes
//! another model or fails; nothing is truncated silently (MEM-70).

use crate::config::{CONTEXT_TOKEN_CEILING, MemoryConfig};
use knox_types::Llm;
use knox_util::js;

/// For a model of which nothing is known.
const UNKNOWN_CONTEXT: u64 = 128_000;
const DEFAULT_MAX_TOKENS: u64 = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowSource {
    /// The model told it, or the catalogs that the caller asked.
    Model,
    Fallback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryWindow {
    /// Tokens the model sees in one call.
    pub w: u64,
    /// Tokens reserved for its answer.
    pub w_out: u64,
    pub model: String,
    pub source: WindowSource,
}

impl MemoryWindow {
    /// `context_length` comes from the model or from the caller's catalogs; this crate knows no model names.
    pub fn new(model: &str, context_length: Option<u64>, max_tokens: Option<u64>) -> Self {
        let known = context_length.filter(|tokens| *tokens > 0);
        let w = known.unwrap_or(UNKNOWN_CONTEXT);
        let w_out = max_tokens.filter(|tokens| *tokens > 0).unwrap_or(DEFAULT_MAX_TOKENS).min(w / 4);
        let source = if known.is_some() { WindowSource::Model } else { WindowSource::Fallback };
        Self { w, w_out, model: model.into(), source }
    }

    pub fn of(llm: &dyn Llm) -> Self {
        Self::new(llm.model(), Some(llm.context_length()), llm.completion_options().max_tokens)
    }
}

/// Counts a text for the budget: the tokenizer of the model, else a quarter of its characters, plus `tokenizer_margin`
/// because tokenizers drift (MEM-69).
pub fn count_tokens(text: &str, llm: Option<&dyn Llm>, margin: f64) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let counted = llm.map_or_else(|| js::len(text).div_ceil(4), |llm| llm.count_tokens(text));
    let margin = if margin.is_finite() && margin >= 0.0 { margin } else { 0.05 };
    (counted as f64 * (1.0 + margin)).ceil() as u64
}

/// A `max_tokens` of a caller is a tighter cap, not a window. The old ceiling means none.
pub fn sanitize_override(tokens: Option<u64>) -> Option<u64> {
    tokens.filter(|tokens| (1..CONTEXT_TOKEN_CEILING).contains(tokens))
}

/// W_mem^min, the least memory gets: min(`w_mem_floor_tokens`, W × `w_mem_floor_fraction`).
pub fn floor(w: u64, config: &MemoryConfig) -> u64 {
    let fraction = config.w_mem_floor_fraction;
    let fraction = if fraction.is_finite() && fraction > 0.0 { fraction } else { 0.125 };
    (config.w_mem_floor_tokens as u64).min((w as f64 * fraction) as u64)
}

/// What else the call carries, in tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Occupancy {
    pub system: u64,
    pub goal: u64,
    pub recent: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryBudget {
    pub w: u64,
    pub w_out: u64,
    pub occupancy: Occupancy,
    /// What the rest of the call leaves.
    pub remainder: u64,
    /// What memory may fill.
    pub w_mem: u64,
    pub w_mem_min: u64,
    /// The recent turns must be cut.
    pub below_floor: bool,
    /// The floor does not fit even without any recent turn.
    pub unsatisfiable: bool,
}

/// `computeWMem`.
pub fn budget(window: &MemoryWindow, occupancy: Occupancy, max_tokens: Option<u64>, config: &MemoryConfig) -> MemoryBudget {
    let (w, w_out) = (window.w, window.w_out.min(window.w));
    let usable = w.saturating_sub(occupancy.system + occupancy.goal + w_out);
    let remainder = usable.saturating_sub(occupancy.recent);
    let w_mem_min = floor(w, config);
    MemoryBudget {
        w,
        w_out,
        occupancy,
        remainder,
        w_mem: remainder.min(config.inject_cap()).min(sanitize_override(max_tokens).unwrap_or(u64::MAX)),
        w_mem_min,
        below_floor: remainder < w_mem_min,
        unsatisfiable: usable < w_mem_min,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecentShare {
    /// The window without system, goal and answer.
    pub usable: u64,
    /// What is left for recent turns after the cap of memory.
    pub share: u64,
    /// The recent turns of this call, cut to the share when they overflow.
    pub recent: u64,
    pub overflowed: bool,
    pub w_mem_min: u64,
    pub unsatisfiable: bool,
}

/// `planRecentShare`: how many tokens of recent turns the call keeps so that memory gets its floor.
pub fn plan_recent_share(window: &MemoryWindow, occupancy: Occupancy, w_mem_cap: Option<u64>, config: &MemoryConfig) -> RecentShare {
    let usable = window.w.saturating_sub(occupancy.system + occupancy.goal + window.w_out.min(window.w));
    let w_mem_min = floor(window.w, config);
    let share = usable.saturating_sub(w_mem_cap.unwrap_or_else(|| config.inject_cap()));
    let unsatisfiable = usable < w_mem_min;
    let overflowed = !unsatisfiable && occupancy.recent > 0 && usable.saturating_sub(occupancy.recent) < w_mem_min;
    RecentShare { usable, share, recent: if overflowed { share } else { occupancy.recent }, overflowed, w_mem_min, unsatisfiable }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(w: u64, w_out: u64) -> MemoryWindow {
        MemoryWindow { w, w_out, model: "m".into(), source: WindowSource::Model }
    }

    #[test]
    fn the_window_is_that_of_the_model() {
        let new = |context, max| {
            let window = MemoryWindow::new("m", context, max);
            (window.w, window.w_out, window.source)
        };
        assert_eq!(new(Some(128_000), Some(4096)), (128_000, 4096, WindowSource::Model));
        assert_eq!(new(Some(8000), Some(4096)), (8000, 2000, WindowSource::Model));
        assert_eq!(new(Some(8000), None), (8000, 2000, WindowSource::Model));
        assert_eq!(new(None, None), (128_000, 2048, WindowSource::Fallback));
        assert_eq!(new(Some(0), Some(0)), (128_000, 2048, WindowSource::Fallback));
        assert_eq!([None, Some(0), Some(900), Some(10_000_000)].map(sanitize_override), [None, None, Some(900), None]);
    }

    #[test]
    fn memory_gets_the_remainder_up_to_its_cap() {
        let config = MemoryConfig::default();
        let of = |w, w_out, [system, goal, recent]: [u64; 3], max| budget(&window(w, w_out), Occupancy { system, goal, recent }, max, &config);
        let wide = of(128_000, 2048, [1000, 200, 3000], None);
        assert_eq!((wide.remainder, wide.w_mem), (121_752, 4096));
        assert_eq!(of(128_000, 2048, [0; 3], Some(10_000_000)).w_mem, 4096);
        assert_eq!(of(128_000, 2048, [0; 3], Some(700)).w_mem, 700);
        let small = of(8000, 2000, [2500, 400, 1500], None);
        assert_eq!((small.remainder, small.w_mem, small.below_floor), (1600, 1600, false));
        let tight = of(8000, 2000, [2500, 400, 2500], None);
        assert_eq!((tight.w_mem, tight.w_mem_min, tight.below_floor, tight.unsatisfiable), (600, 1000, true, false));
        assert!(of(256, 64, [150, 50, 0], None).unsatisfiable);
        assert_eq!(of(100, 900, [0; 3], None).w_mem, 0);
    }

    #[test]
    fn the_floor() {
        let mut config = MemoryConfig::default();
        assert_eq!([8000, 128_000, 4000, 256, 0].map(|w| floor(w, &config)), [1000, 1024, 500, 32, 0]);
        config.w_mem_floor_fraction = -1.0;
        assert_eq!(floor(8000, &config), 1000);
        config.w_mem_floor_tokens = 0.0;
        assert_eq!(floor(8000, &config), 0);
    }

    #[test]
    fn recent_turns_give_way_to_the_floor() {
        let config = MemoryConfig::default();
        let plan = |w, w_out, [system, goal, recent]: [u64; 3]| plan_recent_share(&window(w, w_out), Occupancy { system, goal, recent }, Some(4096), &config);
        let full = plan(8000, 2000, [1500, 200, 3500]);
        assert_eq!((full.w_mem_min, full.recent, full.overflowed, full.unsatisfiable), (1000, 204, true, false));
        let fits = plan(8000, 2000, [1500, 200, 3300]);
        assert_eq!((fits.recent, fits.share, fits.overflowed), (3300, 204, false));
        let tiny = plan(256, 64, [150, 50, 0]);
        assert_eq!((tiny.w_mem_min, tiny.unsatisfiable, tiny.overflowed), (32, true, false));
    }

    #[test]
    fn counted_tokens_have_a_margin() {
        assert_eq!(count_tokens("", None, 0.05), 0);
        assert_eq!(count_tokens(&"x".repeat(400), None, 0.05), 105);
        assert_eq!(count_tokens("abcde", None, 0.0), 2);
        assert_eq!(count_tokens(&"x".repeat(400), None, f64::NAN), 105);
    }
}
