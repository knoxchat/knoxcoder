// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Approaches that worked before, for a goal like this one (`LearningEngine`): learned patterns that succeeded at least three
//! times, ranked by the words they share with the goal, their confidence and their age, with a small bonus for those that
//! were tried less.

use crate::store::{Db, learning};
use crate::time;
use crate::types::{LearnPatternInput, LearningPattern};
use anyhow::Result;
use knox_util::{clock, js};
use std::collections::HashSet;

const SUCCESSES_MIN: i64 = 3;
const CONFIDENCE_MIN: f64 = 0.5;
/// Patterns that are compared, the most trusted first.
const SCAN: i64 = 100;
const AGE_DECAY: f64 = 0.95;
const AGE_DAYS_MAX: f64 = 90.0;

/// `PatternSuggestion`.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub pattern: LearningPattern,
    pub relevance: f64,
    pub reason: String,
}

/// Records how an approach went: a known one is counted, a new one is added. Its id.
pub fn learn(db: &Db, new: &LearnPatternInput) -> Result<i64> {
    let Some(known) = learning::find_pattern(db, &new.goal_type, &new.pattern_signature)? else { return learning::add_pattern(db, new) };
    learning::count_pattern(db, known.id, new.success, new.tokens_used.unwrap_or_default())?;
    Ok(known.id)
}

/// The approaches for a goal, best first (`suggestApproach`).
pub fn suggest(db: &Db, query: &str, goal_type: Option<&str>, limit: usize) -> Result<Vec<Suggestion>> {
    let wanted = tokens(query);
    let now = clock::now_ms();
    let mut found: Vec<Suggestion> = learning::patterns(db, goal_type, SCAN)?
        .into_iter()
        .filter(|pattern| pattern.success_count >= SUCCESSES_MIN && pattern.confidence >= CONFIDENCE_MIN)
        .map(|pattern| {
            let similarity = jaccard(&wanted, &tokens(&format!("{} {}", pattern.pattern_signature, pattern.description)));
            let uses = (pattern.success_count + pattern.failure_count) as f64 + 1.0;
            let less_tried = (uses.ln() / uses).sqrt() * 0.1;
            let days = pattern.last_used_at.as_deref().and_then(time::parse).map_or(AGE_DAYS_MAX, |at| (now - at) as f64 / time::DAY_MS);
            let relevance = similarity * 0.5 + pattern.confidence * 0.3 + AGE_DECAY.powf(days.min(AGE_DAYS_MAX)) * 0.1 + less_tried;
            Suggestion { reason: reason(&pattern, similarity), pattern, relevance }
        })
        .collect();
    found.sort_by(|a, b| b.relevance.total_cmp(&a.relevance));
    found.truncate(limit);
    Ok(found)
}

fn tokens(text: &str) -> HashSet<String> {
    let is_kept = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-';
    text.to_lowercase().split(|c| !is_kept(c)).filter(|word| word.len() > 2).map(str::to_owned).collect()
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    let shared = a.intersection(b).count();
    if shared == 0 { 0.0 } else { shared as f64 / (a.len() + b.len() - shared) as f64 }
}

fn percent(share: f64) -> String {
    js::to_fixed(share * 100.0, 0)
}

fn reason(pattern: &LearningPattern, similarity: f64) -> String {
    let mut parts = Vec::new();
    if similarity > 0.5 {
        parts.push("High similarity to your goal.".to_owned());
    } else if similarity > 0.2 {
        parts.push("Moderate similarity to your goal.".to_owned());
    }
    if pattern.confidence > 0.8 {
        parts.push(format!("Very reliable pattern ({}% confidence).", percent(pattern.confidence)));
    }
    let uses = pattern.success_count + pattern.failure_count;
    parts.push(format!("Win rate: {}% across {uses} uses.", percent(pattern.success_count as f64 / uses.max(1) as f64)));
    if pattern.avg_tokens_used > 0.0 {
        parts.push(format!("Avg cost: ~{} tokens.", js::to_fixed(pattern.avg_tokens_used, 0)));
    }
    parts.join(" ")
}

// ── What the memory tool answers ──────────────────────────────────────────

pub fn format_patterns(patterns: &[LearningPattern]) -> String {
    if patterns.is_empty() {
        return "No learning patterns recorded yet.".into();
    }
    let mut lines = vec![format!("Learning Patterns ({}):", patterns.len())];
    for pattern in patterns {
        let uses = pattern.success_count + pattern.failure_count;
        let win_rate = if uses > 0 { percent(pattern.success_count as f64 / uses as f64) } else { "N/A".into() };
        lines.push(format!("  [#{}] [{}] {}", pattern.id, pattern.goal_type, pattern.pattern_signature));
        lines.push(format!("    {}", pattern.description));
        lines.push(format!(
            "    Success: {} | Failures: {} | Win rate: {win_rate}% | Confidence: {}",
            pattern.success_count,
            pattern.failure_count,
            js::to_fixed(pattern.confidence, 2)
        ));
        lines.push(format!("    Avg tokens: {} | Last used: {}", js::to_fixed(pattern.avg_tokens_used, 0), pattern.last_used_at.as_deref().unwrap_or("never")));
    }
    lines.join("\n")
}

pub fn format_suggestions(suggestions: &[Suggestion]) -> String {
    if suggestions.is_empty() {
        return "No pattern suggestions available. Build more experience by using learn_pattern to record successful approaches.".into();
    }
    let mut lines = vec![format!("Approach Suggestions ({}):", suggestions.len())];
    for (index, Suggestion { pattern, relevance, reason }) in suggestions.iter().enumerate() {
        lines.push(format!("  {}. [{}] {} (relevance: {})", index + 1, pattern.goal_type, pattern.pattern_signature, js::to_fixed(*relevance, 2)));
        lines.push(format!("     {}", pattern.description));
        lines.push(format!("     {reason}"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestBrain;

    fn approach(signature: &str, description: &str, success: bool) -> LearnPatternInput {
        LearnPatternInput {
            goal_type: "refactor".into(),
            pattern_signature: signature.into(),
            description: description.into(),
            success,
            tokens_used: Some(1200.0),
            ..LearnPatternInput::default()
        }
    }

    #[test]
    fn an_approach_is_suggested_once_it_has_worked_three_times() {
        let test = TestBrain::new();
        let db = test.db();
        let split = approach("split-module", "Split the module along its tests", true);
        let id = learn(&db, &split).unwrap();
        assert_eq!(learn(&db, &split).unwrap(), id);
        assert!(suggest(&db, "split the module", None, 5).unwrap().is_empty());
        learn(&db, &split).unwrap();
        for _ in 0..4 {
            learn(&db, &approach("rename-symbols", "Rename symbols with the language server", true)).unwrap();
        }
        let found = suggest(&db, "split the parser module", Some("refactor"), 5).unwrap();
        assert_eq!(found.iter().map(|it| it.pattern.pattern_signature.as_str()).collect::<Vec<_>>(), ["split-module", "rename-symbols"]);
        assert!(found[0].relevance > found[1].relevance && found[0].reason.contains("Win rate: 100% across 3 uses."), "{found:?}");
        assert_eq!(suggest(&db, "split", Some("refactor"), 1).unwrap().len(), 1);
        assert!(suggest(&db, "split", Some("deploy"), 5).unwrap().is_empty());
        assert!(format_suggestions(&found).starts_with("Approach Suggestions (2):\n  1. [refactor] split-module (relevance: "));
        assert!(format_patterns(&[found[0].pattern.clone()]).contains("Success: 3 | Failures: 0 | Win rate: 100% | Confidence: "));
        assert_eq!(format_patterns(&[]), "No learning patterns recorded yet.");
    }
}
