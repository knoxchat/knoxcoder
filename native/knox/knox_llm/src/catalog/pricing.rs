// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a request costs (`core/llm/tokenTracking.ts`). Prices come from the KnoxChat list, then the one of OpenRouter,
//! then the bundled table. An unknown price stays unknown, because 0 would be misleading.

use super::Catalogs;
use indexmap::IndexMap;
use knox_types::protocol::core::{TokensPerModel, TokensPerModelWithCost};
use knox_util::js;
use serde::Deserialize;
use std::sync::LazyLock;

/// USD for a thousand tokens; `image` and `web_search` for one of them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ModelPricing {
    pub prompt_per_1k: f64,
    pub completion_per_1k: f64,
    pub image: Option<f64>,
    pub cache_read_per_1k: Option<f64>,
    pub cache_write_per_1k: Option<f64>,
    pub web_search: Option<f64>,
}

/// A row of the bundled table, USD for a million tokens.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    input: f64,
    output: f64,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
}

#[derive(Deserialize)]
struct Table {
    models: IndexMap<String, Row>,
}

#[expect(clippy::expect_used, reason = "the file is part of the program and a test reads it")]
static TABLE: LazyLock<Table> = LazyLock::new(|| serde_json::from_str(include_str!("../../data/model_pricing.json")).expect("valid pricing table"));

/// `anthropic/Claude-Sonnet-4.5` → `claude-sonnet-4-5`.
fn table_id(model: &str) -> String {
    let id = js::trim(model).to_lowercase();
    id.rsplit('/').next().unwrap_or_default().replace('.', "-")
}

/// The row with the longest key that `model` starts with, up to a `-`, `:` or `@`.
fn from_table(model: &str) -> Option<ModelPricing> {
    let id = table_id(model);
    let fits = |key: &str| id.strip_prefix(key).is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', ':', '@']));
    let (_, row) = TABLE.models.iter().filter(|(key, _)| fits(key)).max_by_key(|(key, _)| key.len())?;
    Some(ModelPricing {
        prompt_per_1k: row.input / 1000.0,
        completion_per_1k: row.output / 1000.0,
        cache_read_per_1k: row.cache_read.map(|price| price / 1000.0),
        cache_write_per_1k: row.cache_write.map(|price| price / 1000.0),
        ..Default::default()
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Tokens of the prompt that were not in the cache.
    pub prompt_tokens: u64,
    pub generated_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cost {
    pub prompt: f64,
    pub completion: f64,
}

impl Cost {
    pub fn total(self) -> f64 {
        self.prompt + self.completion
    }
}

impl ModelPricing {
    /// Tokens of the cache cost the normal rate where the model has none for them.
    pub fn cost(&self, usage: Usage) -> Cost {
        let tokens = |count: u64, price: f64| count as f64 / 1000.0 * price;
        Cost {
            prompt: tokens(usage.prompt_tokens, self.prompt_per_1k)
                + tokens(usage.cache_read_tokens, self.cache_read_per_1k.unwrap_or(self.prompt_per_1k))
                + tokens(usage.cache_write_tokens, self.cache_write_per_1k.unwrap_or(self.prompt_per_1k)),
            completion: tokens(usage.generated_tokens, self.completion_per_1k),
        }
    }
}

/// A price without useless zeros, with four digits below a dollar because rates like 0.2475 exist.
fn format_usd(price: f64) -> String {
    if (price - js::round(price)).abs() < 1e-9 {
        return js::number_to_string(js::round(price));
    }
    let text = js::to_fixed(price, if price.abs() >= 1.0 { 2 } else { 4 });
    text.trim_end_matches('0').trim_end_matches('.').into()
}

impl ModelPricing {
    /// Prompt and completion for a million tokens: `$10/50` as a badge, `$10 / $50 per 1M tokens` as its tooltip
    /// (`formatModelPricingPerMillion`).
    pub fn per_million(&self) -> (String, String) {
        let (prompt, completion) = (format_usd(self.prompt_per_1k * 1000.0), format_usd(self.completion_per_1k * 1000.0));
        (format!("${prompt}/{completion}"), format!("${prompt} / ${completion} per 1M tokens"))
    }
}

impl Catalogs {
    pub fn pricing(&self, model: &str) -> Option<ModelPricing> {
        let listed = |catalog: &super::Catalog| catalog.find(model).and_then(|entry| entry.pricing());
        listed(&self.knox)
            .or_else(|| listed(&self.openrouter))
            // The free variants of OpenRouter.
            .or_else(|| model.to_lowercase().ends_with(":free").then(ModelPricing::default))
            .or_else(|| from_table(model))
    }

    /// `calculateCost`: `None` when the price of the model is unknown.
    pub fn cost(&self, model: &str, usage: Usage) -> Option<Cost> {
        Some(self.pricing(model)?.cost(usage))
    }

    /// `enrichWithCost`.
    pub fn with_cost(&self, rows: Vec<TokensPerModel>) -> Vec<TokensPerModelWithCost> {
        rows.into_iter()
            .map(|row| {
                let usage = Usage { prompt_tokens: row.prompt_tokens, generated_tokens: row.generated_tokens, ..Default::default() };
                let cost = self.cost(&row.model, usage);
                TokensPerModelWithCost {
                    model: row.model,
                    prompt_tokens: row.prompt_tokens,
                    generated_tokens: row.generated_tokens,
                    prompt_cost: cost.map(|cost| cost.prompt),
                    completion_cost: cost.map(|cost| cost.completion),
                    total_cost: cost.map(Cost::total),
                    pricing_known: cost.is_some(),
                }
            })
            .collect()
    }
}

/// `$0.0012`, `$1.23`, or `unknown`.
pub fn format_cost(cost: Option<f64>) -> String {
    match cost.filter(|cost| cost.is_finite()) {
        None => "unknown".into(),
        Some(0.0) => "$0.00".into(),
        Some(cost) => format!("${}", js::to_fixed(cost, if cost < 0.01 { 4 } else { 2 })),
    }
}

#[cfg(test)]
mod tests {
    use super::super::ModelMetadata;
    use super::*;
    use knox_util::testing::GlobalDir;
    use serde_json::json;

    fn per_million(catalogs: &Catalogs, model: &str) -> Option<(f64, f64)> {
        catalogs.pricing(model).map(|price| ((price.prompt_per_1k * 1e6).round() / 1e3, (price.completion_per_1k * 1e6).round() / 1e3))
    }

    #[test]
    fn prices_of_the_table_by_the_longest_id() {
        let _dir = GlobalDir::new();
        let catalogs = Catalogs::default();
        for (model, price) in [
            ("claude-sonnet-5-5-20260928", Some((2.0, 10.0))),
            ("anthropic/claude-sonnet-5.5", Some((2.0, 10.0))),
            ("claude-opus-5-5", Some((4.0, 20.0))),
            ("anthropic/claude-haiku-5.5", Some((0.1, 0.5))),
            ("claude-haiku-5-5-20261007", Some((0.1, 0.5))),
            ("claude-opus-5-6", Some((4.0, 20.0))),
            ("gpt-6-luna", Some((0.1, 0.5))),
            ("gpt-6-luna-pro", Some((0.1, 0.5))),
            ("openai/gpt-6.1-sol", Some((2.0, 10.0))),
            ("gpt-6-sol-2026-09-22", Some((2.0, 10.0))),
            ("meta/some-model:free", Some((0.0, 0.0))),
            // Only whole parts of an id count.
            ("gpt-6-solx", None),
            ("gpt-6-lunar", None),
            ("totally-unknown-model", None),
        ] {
            assert_eq!(per_million(&catalogs, model), price, "{model}");
        }
        assert_eq!(table_id("anthropic/Claude-Sonnet-4.5"), "claude-sonnet-4-5");
    }

    #[test]
    fn a_live_list_wins_over_the_table() {
        let _dir = GlobalDir::new();
        let catalogs = Catalogs::default();
        catalogs.openrouter.seed(vec![
            ModelMetadata(json!({"id": "acme/new", "pricing": {"prompt": "0.000001", "completion": "0.000004", "input_cache_read": "0.0000001"}})),
            ModelMetadata(json!({"id": "anthropic/claude-sonnet-5.5", "pricing": {"prompt": "0.000009", "completion": "0.000045"}})),
        ]);
        assert_eq!(per_million(&catalogs, "acme/new"), Some((1.0, 4.0)));
        assert!((catalogs.pricing("acme/new").unwrap().cache_read_per_1k.unwrap() - 0.0001).abs() < 1e-12);
        assert_eq!(per_million(&catalogs, "anthropic/claude-sonnet-5.5"), Some((9.0, 45.0)));
        catalogs.knox.seed(vec![ModelMetadata(json!({"id": "acme/new", "pricing": {"prompt": "0.000002", "completion": "0.000004"}}))]);
        assert_eq!(per_million(&catalogs, "acme/new"), Some((2.0, 4.0)));
    }

    #[test]
    fn costs_count_the_cache_apart() {
        let _dir = GlobalDir::new();
        let catalogs = Catalogs::default();
        let million = 1_000_000;
        let cost = catalogs.cost("claude-sonnet-5-5", Usage { prompt_tokens: million, generated_tokens: million, ..Default::default() }).unwrap();
        assert!((cost.prompt - 2.0).abs() < 1e-9 && (cost.completion - 10.0).abs() < 1e-9 && (cost.total() - 12.0).abs() < 1e-9);
        let cached = Usage { cache_read_tokens: million, cache_write_tokens: million, ..Default::default() };
        assert!((catalogs.cost("claude-sonnet-5-5", cached).unwrap().total() - 2.6).abs() < 1e-9);
        let no_cache_rate = ModelPricing { prompt_per_1k: 0.01, completion_per_1k: 0.02, ..Default::default() };
        assert!((no_cache_rate.cost(Usage { cache_read_tokens: million, ..Default::default() }).total() - 10.0).abs() < 1e-9);
        let rows = vec![TokensPerModel { model: "unknown".into(), prompt_tokens: 1, generated_tokens: 1 }];
        let row = catalogs.with_cost(rows).remove(0);
        assert_eq!((row.total_cost, row.pricing_known), (None, false));
    }

    #[test]
    fn prices_as_text() {
        let badge = |prompt, completion| ModelPricing { prompt_per_1k: prompt, completion_per_1k: completion, ..Default::default() }.per_million();
        assert_eq!(badge(0.01, 0.05), ("$10/50".into(), "$10 / $50 per 1M tokens".into()));
        assert_eq!(badge(0.00002, 0.000_247_5).0, "$0.02/0.2475");
        assert_eq!(badge(0.0025, 0.0125).0, "$2.5/12.5");
    }

    #[test]
    fn costs_as_text() {
        for (cost, text) in [(Some(0.0), "$0.00"), (Some(0.0012), "$0.0012"), (Some(1.234), "$1.23"), (None, "unknown"), (Some(f64::NAN), "unknown")] {
            assert_eq!(format_cost(cost), text);
        }
    }
}
