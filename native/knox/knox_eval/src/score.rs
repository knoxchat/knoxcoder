// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Lets Jev judge a run of the agent (`eval/scoreTraceJob.ts`): one of [`crate::harness`], or a saved chat. Golden tasks do not use it,
//! because it asks a model.

use crate::harness::Outcome;
use anyhow::Result;
use knox_llm::Jev;
use knox_llm::jev::{Step, Trace, TraceScore};
use knox_types::CancellationToken;
use serde_json::Value;
use std::path::Path;

/// What Jev is asked about.
#[derive(Clone, Debug, Default)]
pub struct Work {
    pub user_message: String,
    pub steps: Vec<Step>,
    pub stopped_reason: String,
    pub summary: String,
    pub oracle_summary: String,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().into()
}

fn joined(parts: &Value, key: &str, between: &str) -> String {
    parts.as_array().into_iter().flatten().map(|part| part[key].as_str().unwrap_or_default()).collect::<Vec<_>>().join(between)
}

/// A step of a file. An answer without output has its error.
fn step(step: &Value) -> Step {
    let output = Some(text(&step["output"])).filter(|output| !output.is_empty()).unwrap_or_else(|| text(&step["error"]));
    Step { name: text(&step["name"]), args: step.get("args").cloned(), ok: step["ok"] == true, output }
}

impl Work {
    pub fn of(outcome: &Outcome, user_message: &str) -> Self {
        let steps = outcome.calls.iter().map(|call| Step {
            name: call.name.clone(),
            args: Some(call.args.clone().into()),
            ok: call.ok,
            output: if call.output.is_empty() { call.error.clone().unwrap_or_default() } else { call.output.clone() },
        });
        Self {
            user_message: user_message.into(),
            steps: steps.collect(),
            stopped_reason: outcome.stopped.as_str().into(),
            summary: outcome.summary.clone(),
            ..Self::default()
        }
    }

    /// Of a file: `{ toolTrace }` as 2.x saved its evaluation, a chat with its `history`, or `{ userMessage, steps }`. `None` for
    /// anything else.
    pub fn from_json(file: &Value) -> Option<Self> {
        let work = Self {
            stopped_reason: text(&file["stoppedReason"]),
            summary: text(&file["summary"]),
            oracle_summary: text(&file["oracleSummary"]),
            ..Self::default()
        };
        if let Some(trace) = file["toolTrace"].as_array() {
            let user_message = [&file["prompt"], &file["userMessage"]].map(text).into_iter().find(|text| !text.is_empty()).unwrap_or_default();
            return Some(Self { user_message, steps: trace.iter().map(step).collect(), oracle_summary: String::new(), ..work });
        }
        if let Some(history) = file["history"].as_array() {
            return Some(Self::of_chat(history, text(&file["title"])));
        }
        let (steps, user_message) = (file["steps"].as_array()?, file["userMessage"].as_str()?);
        Some(Self { user_message: user_message.into(), steps: steps.iter().map(step).collect(), ..work })
    }

    fn of_chat(history: &[Value], title: String) -> Self {
        let first = history.iter().map(|item| &item["message"]).find(|message| message["role"] == "user");
        let user_message = first.map(|message| match &message["content"] {
            Value::String(text) => text.clone(),
            parts => joined(parts, "text", " "),
        });
        let states = history.iter().flat_map(|item| match item["toolCallStates"].as_array() {
            Some(states) => states.iter().collect(),
            None => item.get("toolCallState").into_iter().collect::<Vec<_>>(),
        });
        let steps = states.map(|state| Step {
            name: text(&state["toolCall"]["function"]["name"]),
            args: state.get("parsedArgs").cloned(),
            ok: state["status"] == "done",
            output: joined(&state["output"], "content", "\n"),
        });
        Self { user_message: user_message.filter(|text| !text.is_empty()).unwrap_or(title), steps: steps.collect(), ..Self::default() }
    }

    /// `None` without Jev.
    pub async fn score(&self, jev: &Jev) -> Result<Option<TraceScore>> {
        let trace = Trace {
            user_message: &self.user_message,
            steps: &self.steps,
            stopped_reason: &self.stopped_reason,
            summary: &self.summary,
            oracle_summary: &self.oracle_summary,
        };
        jev.score_trace(&trace, &CancellationToken::new()).await
    }
}

/// Judges the run in a file; `None` when there is none in it, or no Jev.
pub async fn score_file(file: &Path, jev: &Jev) -> Result<Option<TraceScore>> {
    let Some(work) = std::fs::read(file).ok().and_then(|bytes| Work::from_json(&serde_json::from_slice(&bytes).ok()?)) else { return Ok(None) };
    work.score(jev).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_llm::oauth::session::SessionKeys;
    use knox_llm::testing::{Reply, Server};
    use knox_util::testing::TempDir;
    use serde_json::json;

    async fn jev() -> (Jev, Server) {
        let answers = json!({
            "tool_calls_match_request": { "type": "noul", "noul": 0.9 },
            "oracle_ignored": { "type": "noul", "noul": 0.05 },
            "test_tamper": { "type": "noul", "noul": 0.02 },
            "outcome": { "type": "choice", "choice": "success", "confidence": 0.88 },
        });
        let server = Server::start(move |_| Reply::json(json!({ "model": "jev-1.13.0", "answers": answers }))).await;
        let jev = Jev::with_origin(SessionKeys::default(), Some(server.url("")));
        jev.configure(Some(&serde_json::from_value(json!({ "enabled": true, "apiKey": "test-key" })).unwrap()), &[]);
        (jev, server)
    }

    fn trace() -> Value {
        json!([{ "name": "builtin_edit_file", "args": { "filepath": "src/lib.rs" }, "ok": true, "output": "ok" }])
    }

    #[tokio::test]
    async fn a_result_of_the_evaluation_is_judged() {
        let work = Work::from_json(&json!({ "stoppedReason": "completed", "summary": "fixed add()", "toolTrace": trace(), "prompt": "Fix add()" })).unwrap();
        assert_eq!((work.steps[0].name.as_str(), work.user_message.as_str()), ("builtin_edit_file", "Fix add()"));
        let (jev, server) = jev().await;
        assert_eq!(work.score(&jev).await.unwrap().unwrap().outcome.as_deref(), Some("success"));
        assert!(server.last().body.contains("Fix add()"));
    }

    #[tokio::test]
    async fn a_file_with_steps_is_judged_and_junk_is_not() {
        let (dir, (jev, _server)) = (TempDir::new("score"), jev().await);
        let file = dir.path().join("session.json");
        std::fs::write(&file, json!({ "userMessage": "Fix add()", "steps": trace(), "stoppedReason": "completed" }).to_string()).unwrap();
        assert_eq!(score_file(&file, &jev).await.unwrap().unwrap().outcome.as_deref(), Some("success"));
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(score_file(&file, &jev).await.unwrap(), None);
        assert!(Work::from_json(&json!({ "foo": 1 })).is_none());
    }

    #[test]
    fn a_saved_chat_has_its_first_message_and_its_calls() {
        let state = |name: &str, status: &str| json!({ "toolCall": { "function": { "name": name } }, "parsedArgs": { "a": 1 }, "status": status, "output": [{ "content": "x" }, { "content": "y" }] });
        let history = json!([
            { "message": { "role": "user", "content": [{ "type": "text", "text": "Fix" }, { "type": "text", "text": "it" }] } },
            { "message": { "role": "assistant", "content": "" }, "toolCallStates": [state("one", "done"), state("two", "errored")] },
            { "message": { "role": "assistant", "content": "" }, "toolCallState": state("three", "done") },
        ]);
        let work = Work::from_json(&json!({ "title": "Chat", "history": history })).unwrap();
        let steps: Vec<_> = work.steps.iter().map(|step| (step.name.as_str(), step.ok, step.output.as_str())).collect();
        assert_eq!((work.user_message.as_str(), steps), ("Fix it", vec![("one", true, "x\ny"), ("two", false, "x\ny"), ("three", true, "x\ny")]));
        assert_eq!(Work::from_json(&json!({ "title": "Chat", "history": [] })).unwrap().user_message, "Chat");
    }
}
