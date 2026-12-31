// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Heals incomplete calls of the plan tool (`planDraft.ts`): reads sloppy step lists, and when the model left out the steps, drafts them
//! from what the user asked for.

use knox_types::{CancellationToken, CompletionOptions, Llm};
use knox_util::js;
use knox_util::log::Logger;
use serde_json::Value;
use std::collections::HashSet;

const LOG: Logger = Logger("Plan");
const MAX_STEPS: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub title: Option<String>,
    pub steps: Vec<String>,
}

fn parse_json(text: &str) -> Option<Value> {
    let text = js::trim(text);
    text.starts_with(['{', '[']).then(|| serde_json::from_str(text).ok())?
}

fn strip_code_fences(text: &str) -> String {
    let text = js::trim(text);
    if let Some(fenced) = re!(r"^```(?:[\w+-]+)?\n([\s\S]*?)\n```$").captures(text) {
        return js::trim(&fenced[1]).into();
    }
    re!(r"\n```$").replace(&re!(r"^```(?:[\w+-]+)?\n").replace(text, ""), "").into_owned()
}

/// Without its number, bullet or `#`, and with single spaces.
fn clean_step(raw: &str) -> String {
    let text = re!(r"^\s*(?:#{1,6}\s+|(?:\d+[\).:-]|\*|-)\s+)").replace(raw, "");
    js::trim(&re!(r"\s+").replace_all(&text, " ")).into()
}

/// A plan never waits for the user.
fn waits_for_user(title: &str) -> bool {
    re!(
        r#"(?i)\b(ask(?:\s+the)?\s+user|wait for (?:the )?user|prompt the user|let the user (?:choose|pick|select|confirm)|confirm with the user|say "?go"?)\b"#
    )
    .is_match(title)
}

fn unique_steps<T: AsRef<str>>(titles: impl IntoIterator<Item = T>) -> Vec<String> {
    let mut seen = HashSet::new();
    let steps = titles.into_iter().map(|raw| clean_step(raw.as_ref())).filter(|title| !title.is_empty() && !waits_for_user(title));
    steps.filter(|title| seen.insert(title.to_lowercase())).take(MAX_STEPS).collect()
}

fn titles(value: &Value) -> Vec<String> {
    let text = |value: &Value| value.as_str().map(js::trim).filter(|text| !text.is_empty()).map(str::to_string);
    match value {
        Value::Array(items) => items.iter().flat_map(titles).collect(),
        Value::Object(step) => ["title", "step", "text", "name", "label"].iter().find_map(|key| text(step.get(*key)?)).into_iter().collect(),
        _ => text(value).into_iter().collect(),
    }
}

/// Splits a list of steps that came as one text: JSON, numbers, bullets or lines (`coercePlanSteps`).
pub fn coerce_steps(raw: &Value) -> Vec<Value> {
    let text = match raw {
        Value::Null => return Vec::new(),
        Value::Array(items) => {
            let expand = |item: &Value| Some(coerce_steps(item)).filter(|steps| !steps.is_empty()).unwrap_or_else(|| vec![item.clone()]);
            return items.iter().flat_map(expand).collect();
        }
        Value::String(text) => js::trim(text),
        other => return vec![other.clone()],
    };
    if text.is_empty() {
        return Vec::new();
    }
    if let Some(list @ Value::Array(_)) = parse_json(text) {
        return coerce_steps(&list);
    }
    let lines: Vec<String> = re!(r"\r?\n+").split(text).map(clean_step).filter(|line| !line.is_empty()).collect();
    if lines.len() > 1 {
        return lines.into_iter().map(Value::String).collect();
    }
    vec![text.into()]
}

/// One step that says what the user asked for (`fallbackPlanFromGoal`).
fn from_goal(goal: &str) -> Draft {
    let text = re!(r"\s+").replace_all(js::trim(goal), " ");
    let (title, step) = if text.is_empty() { ("Task plan", "Complete the user's request") } else { (js::truncate(&text, 80), js::truncate(&text, 200)) };
    Draft { title: Some(title.into()), steps: vec![step.into()] }
}

/// The plan in the answer of a model: JSON, or a list in Markdown.
fn parse(raw: &str) -> Option<Draft> {
    let text = strip_code_fences(raw);
    if let Some(json) = parse_json(text.find(['{', '[']).map_or(text.as_str(), |start| &text[start..])) {
        let title = json.get("title").filter(|title| title.is_string()).or_else(|| json.get("goal")).and_then(Value::as_str).map(js::trim);
        let list = ["steps", "items", "checklist"].iter().find_map(|key| json.get(*key).filter(|list| !list.is_null()));
        let steps = unique_steps(titles(list.unwrap_or(&json)));
        if !steps.is_empty() {
            return Some(Draft { title: title.filter(|title| !title.is_empty()).map(str::to_string), steps });
        }
    }
    let steps = unique_steps(text.split('\n').filter(|line| re!(r"^\s*(?:\d+[\).:-]|\*|-)\s+\S").is_match(line)));
    (!steps.is_empty()).then_some(Draft { title: None, steps })
}

fn prompt(goal: &str) -> String {
    format!(
        r#"Draft a short task execution plan for this coding request.
Return ONLY JSON: {{"title":"...","steps":["...","..."]}}
Rules:
- 3 to 8 concrete, executable steps (files, tests, verify).
- Pick toolchain and version defaults yourself. Never ask the user, wait for confirmation, or include a "say go" step.
- No questions, no markdown, no commentary.

Request:
{}"#,
        js::truncate(goal, 4000)
    )
}

/// Steps for `goal` from the model, or the goal itself as the only step: a plan can always be made.
pub async fn from_model(goal: &str, llm: &dyn Llm, cancel: &CancellationToken) -> Draft {
    let fallback = from_goal(goal);
    if js::trim(goal).is_empty() {
        return fallback;
    }
    let options = CompletionOptions { max_tokens: Some(400), temperature: Some(0.0), ..Default::default() };
    match llm.complete(prompt(goal), cancel.clone(), options).await {
        Ok(answer) => match parse(&answer) {
            Some(draft) => Draft { title: draft.title.or(fallback.title), ..draft },
            None => fallback,
        },
        Err(error) => {
            LOG.warn(format!("No draft from the model: {error:#}"));
            fallback
        }
    }
}

#[cfg(test)]
mod tests;
