// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which model a task goes to (`TaskRouter.ts`, IMP-17, MEM-27): one of the three of `easy_model`, `medium_model` and `hard_model`, by a
//! score that only counts. W follows the model that is taken.

use crate::config::MemoryConfig;
use crate::window::MemoryWindow;
use knox_types::protocol::core::RoutedTask;
use knox_util::js;
use regex::Regex;
use std::sync::LazyLock;

const MEDIUM_MIN: f64 = 0.3;
const HARD_MIN: f64 = 0.7;

/// The window of a model by its id, as the catalogs of the app know it.
pub type Windows<'a> = &'a dyn Fn(&str) -> MemoryWindow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Difficulty {
    Easy,
    Medium,
    Hard,
}

impl Difficulty {
    pub fn of(score: f64) -> Self {
        if score >= HARD_MIN {
            Self::Hard
        } else if score >= MEDIUM_MIN {
            Self::Medium
        } else {
            Self::Easy
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Easy => "easy",
            Self::Medium => "medium",
            Self::Hard => "hard",
        }
    }

    /// Its model in the settings; empty when none is set.
    fn model(self, config: &MemoryConfig) -> &str {
        js::trim(match self {
            Self::Easy => &config.easy_model,
            Self::Medium => &config.medium_model,
            Self::Hard => &config.hard_model,
        })
    }
}

/// 0 to 1: the length of the request, its blocks of code and the tools that it needs (`scoreDifficulty`). `blocks` are counted when
/// the caller does not know them.
pub fn score(message: &str, blocks: Option<u32>, tools: u32) -> f64 {
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| js::regex(r"```[\s\S]*?```"));
    let share = |count: f64, full: f64| (count / full).min(1.0);
    let blocks = blocks.map_or_else(|| BLOCK.find_iter(message).count() as f64, f64::from);
    share(js::len(message) as f64, 8000.0) * 0.35 + share(blocks, 5.0) * 0.35 + share(f64::from(tools), 8.0) * 0.30
}

/// The model for a task; without one in the settings `current`, the model that is in use (`scoreAndRoute`).
pub fn route(config: &MemoryConfig, score: f64, current: Option<MemoryWindow>, windows: Windows<'_>) -> RoutedTask {
    let difficulty = Difficulty::of(score);
    let window = match (difficulty.model(config), current) {
        ("", Some(current)) => current,
        (model, Some(current)) if model == current.model => current,
        (model, _) => windows(model),
    };
    RoutedTask { difficulty: difficulty.as_str().into(), score, model_id: window.model, w: Some(window.w), w_out: Some(window.w_out) }
}

/// The smallest window of the configured models that holds `needed` and is larger than `current` (`rerouteForWindow`, MEM-70).
pub fn larger_window(config: &MemoryConfig, current: u64, needed: u64, windows: Windows<'_>) -> Option<MemoryWindow> {
    let models = [Difficulty::Hard, Difficulty::Medium, Difficulty::Easy].map(|difficulty| difficulty.model(config));
    let known = models.into_iter().filter(|model| !model.is_empty()).map(windows);
    known.filter(|window| window.w >= needed && window.w > current).min_by_key(|window| window.w)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows(model: &str) -> MemoryWindow {
        let w = match model {
            "small" => 8_000,
            "large" => 200_000,
            "wide" => 64_000,
            _ => return MemoryWindow::new(model, None, None),
        };
        MemoryWindow::new(model, Some(w), Some(1_000))
    }

    fn config(easy: &str, medium: &str, hard: &str) -> MemoryConfig {
        MemoryConfig { easy_model: easy.into(), medium_model: medium.into(), hard_model: hard.into(), ..MemoryConfig::default() }
    }

    #[test]
    fn the_cuts_are_at_three_and_seven_tenths() {
        for (score, difficulty) in [(0.0, "easy"), (0.299, "easy"), (0.3, "medium"), (0.699, "medium"), (0.7, "hard"), (1.0, "hard"), (f64::NAN, "easy")] {
            assert_eq!(Difficulty::of(score).as_str(), difficulty, "{score}");
        }
    }

    #[test]
    fn length_code_and_tools_make_a_task_hard() {
        assert!(score("hi", None, 0) < 0.001);
        let code = "```ts\nconst x = 1;\n```\n".repeat(5);
        assert!((score(&code, None, 0) - 0.35).abs() < 0.01);
        assert_eq!(score(&"x".repeat(9000), Some(9), 20), 1.0);
        assert_eq!(score(&"x".repeat(8000), Some(5), 0), 0.7);
    }

    #[test]
    fn a_task_goes_to_the_model_of_its_difficulty() {
        let current = MemoryWindow::new("current", Some(32_000), Some(500));
        let config = config("small", "", "large");
        let model = |score| {
            let routed = route(&config, score, Some(current.clone()), &windows);
            (routed.difficulty, routed.model_id, routed.w.unwrap(), routed.w_out.unwrap())
        };
        assert_eq!(model(0.1), ("easy".into(), "small".into(), 8_000, 1_000));
        assert_eq!(model(0.5), ("medium".into(), "current".into(), 32_000, 500));
        assert_eq!(model(0.9), ("hard".into(), "large".into(), 200_000, 1_000));
    }

    #[test]
    fn a_call_that_does_not_fit_takes_the_smallest_model_that_holds_it() {
        let config = config("small", "wide", "large");
        assert_eq!(larger_window(&config, 256, 2_000, &windows).unwrap().model, "small");
        assert_eq!(larger_window(&config, 8_000, 2_000, &windows).unwrap().model, "wide");
        assert_eq!(larger_window(&config, 256, 100_000, &windows).unwrap().model, "large");
        assert_eq!(larger_window(&config, 256, 300_000, &windows), None);
    }
}
