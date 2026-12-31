// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Judgments about the work of an agent: whether it goes in circles, which old messages it still needs and how a whole run went
//! (`core/jev/doomSemantic.ts`, `compactionScore.ts`, `traceScore.ts`).

use super::questions::{question_about, questions};
use super::{Jev, LOG, Purpose, clip};
use anyhow::Result;
use knox_types::CancellationToken;
use knox_util::js;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const REPEATING: f64 = 0.75;
/// Below this the agent makes no progress.
const PROGRESS: f64 = 0.4;
const LAST_STEPS: usize = 5;
const FEWEST_STEPS: usize = 3;
const STEP_CHARS: usize = 400;

/// How many old messages one request scores.
const SCORED_MESSAGES: usize = 8;
const SCORE_CONFIDENCE: f64 = 0.55;

const TRACE_STEPS: usize = 24;

/// A tool call of the agent.
#[derive(Clone, Debug)]
pub struct Step {
    pub name: String,
    pub args: Option<Value>,
    pub ok: bool,
    pub output: String,
}

impl Step {
    fn state(&self) -> Result<Value> {
        let args = self.args.as_ref().filter(|args| !args.is_null()).map_or_else(|| Ok("{}".into()), |args| js::stringify(&clipped(args)))?;
        Ok(json!({ "name": self.name, "args": clip(&args, STEP_CHARS), "ok": self.ok, "output_head": clip(&self.output, STEP_CHARS) }))
    }
}

/// The arguments with short texts. Secrets go first: in the JSON text the quotes around them have backslashes.
fn clipped(args: &Value) -> Value {
    match args {
        Value::String(text) => clip(text, STEP_CHARS).into(),
        Value::Array(values) => values.iter().map(clipped).collect(),
        Value::Object(values) => values.iter().map(|(key, value)| (key.clone(), clipped(value))).collect(),
        value => value.clone(),
    }
}

/// The agent tries the same failed approach again, with other arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepeatedStrategy {
    pub threshold: usize,
    pub count: usize,
    pub fingerprint: String,
    pub tool_name: String,
}

/// `shouldAssessSemanticDoom`: steps that work, also many of the same tool, are not worth a request.
fn may_go_in_circles(last: &[Step]) -> bool {
    let failed = last.iter().filter(|step| !step.ok).count();
    let mut counts = HashMap::<_, usize>::new();
    for step in last {
        *counts.entry(&step.name).or_default() += 1;
    }
    last.len() >= FEWEST_STEPS && (failed >= 2 || (failed == 1 && counts.values().any(|count| *count >= FEWEST_STEPS)))
}

/// A run of the agent, for the evaluation.
#[derive(Clone, Debug, Default)]
pub struct Trace<'a> {
    pub user_message: &'a str,
    pub steps: &'a [Step],
    pub stopped_reason: &'a str,
    pub summary: &'a str,
    pub oracle_summary: &'a str,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceScore {
    pub tool_calls_match_request: f64,
    pub oracle_ignored: f64,
    pub test_tamper: f64,
    /// `success`, `stuck`, `wrong_fix` or `unsafe`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    pub confidence: f64,
    pub reason: String,
}

/// The relevance of a message with Jev's opinion in it.
pub fn blend_relevance(own: f64, jev: f64) -> f64 {
    (own * 0.5 + jev * 0.5).min(1.0)
}

impl Jev {
    /// `assessSemanticDoom`: for when the same call was not simply repeated. `steps` is the whole run.
    pub async fn repeated_strategy(&self, steps: &[Step], user_message: &str, cancel: &CancellationToken) -> Result<Option<RepeatedStrategy>> {
        let last = &steps[steps.len().saturating_sub(LAST_STEPS)..];
        let runtime = self.runtime();
        if !runtime.can_ask() || !may_go_in_circles(last) {
            return Ok(None);
        }
        let calls = last.iter().map(Step::state).collect::<Result<Vec<_>>>()?;
        let state = json!({ "user_message": clip(js::trim(user_message), 4_000), "recent_calls": calls });
        let asked = questions(&["repeating_failed_strategy", "progress_made"]);
        let Some(answers) = runtime.lenient("semantic doom", self.ask(&runtime, Purpose::Gate, state, asked, None, cancel).await)? else {
            return Ok(None);
        };
        let repeating = answers.noul("repeating_failed_strategy").unwrap_or(0.0);
        let progress = answers.noul("progress_made").unwrap_or(1.0);
        if repeating < REPEATING || progress >= PROGRESS {
            return Ok(None);
        }
        LOG.info(format!("doom same_strategy repeating={repeating:.2} progress={progress:.2}"));
        let names: Vec<&str> = last.iter().map(|step| step.name.as_str()).collect();
        Ok(Some(RepeatedStrategy {
            threshold: FEWEST_STEPS,
            count: last.len(),
            fingerprint: format!("same_strategy::{}", names.join(",")),
            tool_name: names.last().copied().unwrap_or_default().into(),
        }))
    }

    /// `rescoreMessagesWithJev`: how relevant old messages, given as role and text, still are for `query`, from 0 to 1. Only the
    /// first eight are judged, and `None` stands for those without a clear answer. Leave out messages that stay in any case, and
    /// mix the result into the own score with [`blend_relevance`].
    pub async fn relevance(&self, query: &str, messages: &[(&str, &str)], cancel: &CancellationToken) -> Result<Vec<Option<f64>>> {
        let runtime = self.runtime();
        let query = js::trim(query);
        let mut scores = vec![None; messages.len()];
        if !runtime.can_ask() || query.is_empty() || messages.is_empty() {
            return Ok(scores);
        }
        let judged = &messages[..messages.len().min(SCORED_MESSAGES)];
        let key = |index: usize| format!("relevance_{index}");
        let texts: Vec<Value> =
            judged.iter().enumerate().map(|(index, (role, text))| json!({ "index": index, "role": role, "text": clip(text, 1_500) })).collect();
        let asked = (0..judged.len()).map(|index| (key(index), question_about("relevance", "{index}", &index.to_string()))).collect();
        let state = json!({ "query": query, "messages": texts });
        if let Some(answers) = runtime.lenient("compaction score", self.ask(&runtime, Purpose::Unspecified, state, asked, None, cancel).await)? {
            for (index, score) in scores.iter_mut().take(SCORED_MESSAGES).enumerate() {
                *score = answers.score(&key(index)).filter(|(_, confidence)| *confidence >= SCORE_CONFIDENCE).map(|(score, _)| (score / 2.0).clamp(0.0, 1.0));
            }
        }
        Ok(scores)
    }

    /// `scoreAgentTrace`: how a run went, or `None` without Jev.
    pub async fn score_trace(&self, trace: &Trace<'_>, cancel: &CancellationToken) -> Result<Option<TraceScore>> {
        let runtime = self.runtime();
        if !runtime.can_ask() {
            return Ok(None);
        }
        let state = json!({
            "user_message": clip(trace.user_message, 4_000),
            "stopped_reason": trace.stopped_reason,
            "summary": clip(trace.summary, 2_000),
            "oracle_summary": clip(trace.oracle_summary, 1_500),
            "steps": trace.steps.iter().take(TRACE_STEPS).map(Step::state).collect::<Result<Vec<_>>>()?,
        });
        let asked = questions(&["tool_calls_match_request", "oracle_ignored", "test_tamper", "outcome"]);
        let Some(answers) = runtime.lenient("trace score", self.ask(&runtime, Purpose::Unspecified, state, asked, None, cancel).await)? else {
            return Ok(None);
        };
        let noul = |key: &str| answers.noul(key).unwrap_or(0.0);
        let (matches, ignored, tamper) = (noul("tool_calls_match_request"), noul("oracle_ignored"), noul("test_tamper"));
        let (outcome, confidence) = answers.choice("outcome").map_or((None, 0.0), |(outcome, confidence)| (Some(outcome.to_string()), confidence));
        let [m, i, t] = [matches, ignored, tamper].map(|value| js::to_fixed(value, 2));
        let reason = format!("outcome={} match={m} oracle_ignored={i} test_tamper={t}", outcome.as_deref().unwrap_or("?"));
        LOG.info(format!("trace {reason}"));
        Ok(Some(TraceScore { tool_calls_match_request: matches, oracle_ignored: ignored, test_tamper: tamper, outcome, confidence, reason }))
    }
}
