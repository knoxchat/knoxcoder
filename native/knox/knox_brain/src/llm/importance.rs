// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How important a message is for later.

use super::{Ask, NoAnswer, reply};
use knox_util::js;
use serde_json::Value;

const NEEDS: usize = 300;
const MAX_TOKENS: u64 = 100;

/// The rule (`estimateImportance`): questions, long messages, code and words like "never" raise it.
pub fn estimate_importance(content: &str, role: &str) -> f64 {
    const TERMS: [&str; 10] = ["error", "fix", "decision", "important", "remember", "always", "never", "convention", "pattern", "rule"];
    let mut score: f64 = 0.5;
    if role == "user" {
        score += 0.1;
        if content.contains('?') {
            score += 0.05;
        }
        if js::len(content) > 200 {
            score += 0.1;
        }
    }
    if content.contains("```") {
        score += 0.1;
    }
    let lower = content.to_lowercase();
    TERMS.iter().filter(|term| lower.contains(**term)).fold(score, |score, _| score + 0.05).min(1.0)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Importance {
    /// From 0 to 1.
    pub score: f64,
    pub reason: String,
    pub llm_used: bool,
}

fn prompt(content: &str, role: Option<&str>, context: Option<&str>) -> String {
    let context = context.filter(|context| !context.is_empty()).map(|context| format!("Context: {}", js::truncate(context, 500))).unwrap_or_default();
    format!(
        r#"Rate the importance of the following message for long-term memory storage on a scale of 0.0 to 1.0.

Consider:
- Does it contain a decision, preference, or convention? (high importance)
- Does it describe an error fix or solution? (high importance)
- Does it mention project architecture or structure? (medium-high importance)
- Is it a routine greeting or acknowledgment? (low importance)
- Does it contain reusable code patterns? (medium importance)
- Does it state facts about the user or project? (medium-high importance)

Message role: {}
{context}

Message:
{}

Respond with ONLY a JSON object: {{"score": 0.X, "reason": "brief explanation"}}"#,
        role.unwrap_or("unknown"),
        js::truncate(content, 1500)
    )
}

/// Asks the model, unless `llm_importance_scoring_enabled` is off (`llmEvaluateImportance`).
pub async fn evaluate_importance(ask: &Ask<'_>, content: &str, role: Option<&str>, context: Option<&str>) -> Importance {
    let by_rule = |reason: &str| Importance { score: estimate_importance(content, role.unwrap_or("user")), reason: reason.into(), llm_used: false };
    if !ask.config().llm_importance_scoring_enabled {
        return by_rule("Heuristic scoring");
    }
    match ask.complete(&prompt(content, role, context), NEEDS, MAX_TOKENS).await {
        Ok(answer) => {
            let answer = reply::json(&answer).unwrap_or_default();
            let Some(score) = reply::share(&answer, "score") else { return by_rule("Heuristic scoring (LLM parse failed)") };
            let reason = answer.get("reason").and_then(Value::as_str).unwrap_or("LLM evaluation").into();
            Importance { score, reason, llm_used: true }
        }
        Err(NoAnswer::NoModel) => by_rule("Heuristic scoring"),
        Err(NoAnswer::Limited) => by_rule("Heuristic scoring (rate limited)"),
        Err(reason) => {
            reason.note("importance is estimated by rule");
            by_rule("Heuristic scoring (LLM error)")
        }
    }
}
