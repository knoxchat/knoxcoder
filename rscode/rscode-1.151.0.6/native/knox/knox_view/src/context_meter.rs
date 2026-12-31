// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How full the model's context is (K-012), with the limits at which `knox_agent` compacts.

use knox_types::PromptLog;
use knox_util::js;

use crate::state::models::CatalogModel;

/// For a model that no catalog knows.
pub const FALLBACK_LIMIT: u64 = 128_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextUsage {
    pub session_id: String,
    pub used: u64,
    pub limit: u64,
    /// The provider did not say, so it is a guess from the length of the prompt.
    pub estimated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextLevel {
    Ok,
    Warn,
    High,
}

impl ContextUsage {
    pub fn from_log(log: &PromptLog, limit: u64, session_id: &str) -> Option<Self> {
        let reported = log.usage.as_ref().and_then(|usage| usage.prompt_tokens).filter(|tokens| *tokens > 0);
        // About four characters per token.
        let estimate = || Some(js::len(&log.prompt).div_ceil(4) as u64).filter(|tokens| *tokens > 0);
        Some(Self { session_id: session_id.into(), used: reported.or_else(estimate)?, limit, estimated: reported.is_none() })
    }

    /// 0 to 1.
    pub fn ratio(&self) -> f64 {
        if self.limit == 0 { 0. } else { (self.used as f64 / self.limit as f64).min(1.) }
    }

    pub fn level(&self) -> ContextLevel {
        match self.ratio() {
            0.9.. => ContextLevel::High,
            0.75.. => ContextLevel::Warn,
            _ => ContextLevel::Ok,
        }
    }
}

pub fn context_limit(model: Option<&str>, catalogs: &[&[CatalogModel]]) -> u64 {
    let known = model.and_then(|id| catalogs.iter().find_map(|catalog| catalog.iter().find(|it| it.model == id && it.context_length > 0)));
    known.map_or(FALLBACK_LIMIT, |model| model.context_length)
}

/// `12.3k`, `1M`.
pub fn format_tokens(count: u64) -> String {
    let short = |divisor: f64, unit| {
        let text = js::to_fixed(count as f64 / divisor, 1);
        format!("{}{unit}", text.strip_suffix(".0").unwrap_or(&text))
    };
    match count {
        1_000_000.. => short(1_000_000., "M"),
        1000.. => short(1000., "k"),
        _ => count.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use knox_types::PromptUsage;

    use super::*;

    #[test]
    fn reported_usage_wins_over_the_estimate() {
        let mut log = PromptLog { prompt: "x".repeat(400), ..PromptLog::default() };
        assert_eq!(ContextUsage::from_log(&log, 1000, "s"), Some(ContextUsage { session_id: "s".into(), used: 100, limit: 1000, estimated: true }));
        log.usage = Some(PromptUsage { prompt_tokens: Some(500), ..PromptUsage::default() });
        assert_eq!(ContextUsage::from_log(&log, 1000, "s"), Some(ContextUsage { session_id: "s".into(), used: 500, limit: 1000, estimated: false }));
        assert_eq!(ContextUsage::from_log(&PromptLog::default(), 1000, "s"), None);
    }

    #[test]
    fn the_limit_comes_from_a_catalog() {
        let catalog = [CatalogModel { model: "a/b".into(), context_length: 200_000, ..CatalogModel::default() }];
        assert_eq!(context_limit(Some("a/b"), &[&catalog]), 200_000);
        assert_eq!(context_limit(Some("missing"), &[&catalog, &[]]), 128_000);
        assert_eq!(context_limit(None, &[]), 128_000);
    }

    #[test]
    fn levels_and_formatting() {
        let usage = |used| ContextUsage { session_id: String::new(), used, limit: 1000, estimated: false };
        assert_eq!([500, 750, 950].map(|used| usage(used).level()), [ContextLevel::Ok, ContextLevel::Warn, ContextLevel::High]);
        assert_eq!(usage(2000).ratio(), 1.);
        assert_eq!([12_300, 1_000_000, 42].map(format_tokens), ["12.3k", "1M", "42"]);
    }
}
