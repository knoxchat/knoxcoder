// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Ghost text from a Knox model while typing (KN-363). Off by default, so that the chat stays the main way to use Knox:
//! the provider is registered only while `knoxchat.enableInlineCompletions` is on.

use crate::Editor;
use crate::editor::Provider;
use crate::language::text_of_uri;
use anyhow::Result;
use futures::FutureExt;
use futures::future::BoxFuture;
use knox_types::{CancellationToken, CompletionOptions, Llm, ModelDescription, ModelRole, UiKnoxConfig};
use knox_util::js;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const ENABLED_SETTING: &str = "knoxchat.enableInlineCompletions";
/// The title of a small, fast model for this (K-051).
pub const MODEL_SETTING: &str = "knoxchat.inlineCompletionModel";
pub const ACCEPTED_COMMAND: &str = "knoxchat.inlineCompletionAccepted";

const PREFIX_LINES: u32 = 40;
const SUFFIX_LINES: u32 = 12;
const MAX_CHARS: usize = 800;
const MAX_FILE_CHARS: usize = 200_000;
const EXCLUDED_SCHEMES: [&str; 6] = ["output", "comment", "git", "knox", "debug", "vscode"];
/// `InlineCompletionTriggerKind.Automatic` of the protocol.
const AUTOMATIC: u64 = 0;
const MAX_SAMPLES: usize = 500;

/// The model for the next completion.
pub type PickModel = Arc<dyn Fn() -> BoxFuture<'static, Option<Arc<dyn Llm>>> + Send + Sync>;

#[derive(Default)]
pub struct InlineCompletions {
    stats: Mutex<Stats>,
    /// Stops the request before.
    running: Mutex<CancellationToken>,
}

impl InlineCompletions {
    pub fn provider(self: &Arc<Self>, editor: Arc<dyn Editor>, model: PickModel) -> Provider {
        let this = self.clone();
        let schemes: Vec<Value> = ["file", "untitled", "vscode-notebook-cell"].iter().map(|scheme| json!({ "$serialized": true, "scheme": scheme })).collect();
        let args =
            vec![json!(schemes), json!(false), json!("vscode.knox"), json!(""), Value::Null, json!([]), Value::Null, Value::Null, json!([]), json!(false)];
        let answer = move |_, args: Vec<Value>| {
            let (this, editor, model) = (this.clone(), editor.clone(), model.clone());
            async move { Ok(this.complete(&*editor, &model, &args).await?.map_or(Value::Null, |text| list(&args[2], &text))) }.boxed()
        };
        Provider { method: "$registerInlineCompletionsSupport", args, follows_problems: false, answer: Arc::new(answer) }
    }

    async fn complete(&self, editor: &dyn Editor, model: &PickModel, args: &[Value]) -> Result<Option<String>> {
        if EXCLUDED_SCHEMES.iter().any(|scheme| args[1]["scheme"] == *scheme) {
            return Ok(None);
        }
        let (line, column) = (args[2]["lineNumber"].as_u64().unwrap_or(1) as u32 - 1, args[2]["column"].as_u64().unwrap_or(1) as usize - 1);
        let first = line.saturating_sub(PREFIX_LINES);
        let Some(excerpt) = editor.excerpt(&text_of_uri(&args[1]), first..line + SUFFIX_LINES + 1, MAX_FILE_CHARS).await? else { return Ok(None) };
        let at = (line - first) as usize;
        let Some(current) = excerpt.lines.get(at) else { return Ok(None) };
        if args[3]["triggerKind"] == AUTOMATIC && column == 0 && !current.starts_with(is_word) {
            return Ok(None);
        }
        let Some(model) = model().await else { return Ok(None) };
        let before = js::truncate(current, column);
        let prefix = [&excerpt.lines[..at], &[before.to_owned()]].concat().join("\n");
        let suffix = [&[current[before.len()..].to_owned()], &excerpt.lines[at + 1..]].concat().join("\n");

        let cancel = CancellationToken::new();
        std::mem::replace(&mut *self.running.lock().unwrap(), cancel.clone()).cancel();
        let mut request = Request { stats: &self.stats, outcome: Outcome::Cancelled };
        self.stats.lock().unwrap().requests += 1;
        let started = Instant::now();
        let options = CompletionOptions { max_tokens: Some(128), temperature: Some(0.1), ..Default::default() };
        let answer = model.complete(fill_in_prompt(&excerpt.language, &prefix, &suffix), cancel.clone(), options).await;
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let Ok(answer) = answer else {
            request.outcome = Outcome::Failed;
            return Ok(None);
        };
        self.stats.lock().unwrap().took(started.elapsed().as_millis() as u64);
        let text = clean(&answer, &prefix);
        request.outcome = if text.is_empty() { Outcome::Empty } else { Outcome::Shown };
        Ok(Some(text).filter(|text| !text.is_empty()))
    }

    /// The user took one (`knoxchat.inlineCompletionAccepted`).
    pub fn accepted(&self) {
        self.stats.lock().unwrap().accepted += 1;
    }

    /// What `knoxchat.showInlineCompletionStats` shows. The numbers are kept nowhere and sent nowhere.
    pub fn stats(&self) -> String {
        self.stats.lock().unwrap().to_string()
    }
}

/// `IdentifiableInlineCompletions`.
fn list(position: &Value, text: &str) -> Value {
    let range = json!({
        "startLineNumber": position["lineNumber"],
        "startColumn": position["column"],
        "endLineNumber": position["lineNumber"],
        "endColumn": position["column"],
    });
    let command = json!({ "id": ACCEPTED_COMMAND, "title": "Knox inline completion accepted" });
    json!({ "pid": 0, "items": [{ "idx": 0, "insertText": text, "range": range, "command": command }] })
}

/// The editor's default word characters.
fn is_word(c: char) -> bool {
    !js::is_space(c) && !"`~!@#%^&*()-=+[{]}\\|;:'\",.<>/?".contains(c)
}

fn fill_in_prompt(language: &str, prefix: &str, suffix: &str) -> String {
    format!(
        "You are a code completion engine. Continue the code at the cursor.\n\
         Return only the completion text — no markdown, no fences, no explanation.\n\
         Language: {language}\n<<<PREFIX>>>\n{prefix}\n<<<SUFFIX>>>\n{suffix}\n<<<COMPLETION>>>"
    )
}

/// The code of an answer, without a fence and without what is before the cursor already.
fn clean(answer: &str, prefix: &str) -> String {
    let answer = answer.replace("\r\n", "\n");
    let mut text = answer.trim_end_matches(js::is_space);
    let fenced = js::trim(text);
    if let Some(rest) = fenced.strip_prefix("```") {
        let body = rest.split_once('\n').map_or("", |(_, body)| body);
        text = js::trim(body.strip_suffix("```").unwrap_or(body));
    }
    let line = prefix.rsplit('\n').next().unwrap_or_default();
    let repeated = line.char_indices().map(|(at, _)| &line[at..]).find(|end| text.starts_with(end)).unwrap_or_default();
    js::truncate(&text[repeated.len()..], MAX_CHARS).to_owned()
}

/// The setting's model by its title, else the one for edits, the chat's, or the first.
pub fn pick_model<'a>(preferred: &str, config: &'a UiKnoxConfig) -> Option<&'a ModelDescription> {
    let preferred = js::trim(preferred);
    let named = config.models.iter().find(|model| !preferred.is_empty() && model.title == preferred);
    let selected = |role| config.selected_model_by_role.get(&role).and_then(Option::as_ref);
    named.or_else(|| selected(ModelRole::Edit)).or_else(|| selected(ModelRole::Chat)).or(config.models.first())
}

enum Outcome {
    Shown,
    Empty,
    Failed,
    Cancelled,
}

/// Counts how a request ended, also when the editor drops it.
struct Request<'a> {
    stats: &'a Mutex<Stats>,
    outcome: Outcome,
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        let mut stats = self.stats.lock().unwrap();
        *match self.outcome {
            Outcome::Shown => &mut stats.shown,
            Outcome::Empty => &mut stats.empty,
            Outcome::Failed => &mut stats.failed,
            Outcome::Cancelled => &mut stats.cancelled,
        } += 1;
    }
}

#[derive(Default)]
struct Stats {
    requests: u32,
    shown: u32,
    accepted: u32,
    empty: u32,
    failed: u32,
    cancelled: u32,
    /// Milliseconds of the last answers.
    latencies: VecDeque<u64>,
}

impl Stats {
    fn took(&mut self, ms: u64) {
        self.latencies.push_back(ms);
        if self.latencies.len() > MAX_SAMPLES {
            self.latencies.pop_front();
        }
    }
}

impl fmt::Display for Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut sorted: Vec<u64> = self.latencies.iter().copied().collect();
        sorted.sort_unstable();
        let percentile = |percent: usize| sorted.get((sorted.len() * percent / 100).min(sorted.len().saturating_sub(1))).unwrap_or(&0);
        let rate = if self.shown == 0 { 0.0 } else { f64::from(self.accepted) / f64::from(self.shown) * 100.0 };
        writeln!(f, "requests {}, shown {}, accepted {} ({rate:.1}%)", self.requests, self.shown, self.accepted)?;
        writeln!(f, "empty {}, failed {}, cancelled {}", self.empty, self.failed, self.cancelled)?;
        write!(f, "latency p50 {} ms, p95 {} ms", percentile(50), percentile(95))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeEditor, FakeModel};

    fn request(line: u32, column: u32, kind: u64) -> Vec<Value> {
        let document = json!({ "scheme": "file", "authority": "", "path": "/w/a.rs" });
        vec![json!(1), document, json!({ "lineNumber": line, "column": column }), json!({ "triggerKind": kind })]
    }

    fn editor(text: &str) -> Arc<FakeEditor> {
        Arc::new(FakeEditor { documents: Mutex::new([("file:///w/a.rs".to_owned(), text.to_owned())].into()), ..Default::default() })
    }

    async fn ask(completions: &Arc<InlineCompletions>, text: &str, model: &Arc<FakeModel>, args: Vec<Value>) -> Value {
        let model: Arc<dyn Llm> = model.clone();
        let provider = completions.provider(editor(text), Arc::new(move || futures::future::ready(Some(model.clone())).boxed()));
        (provider.answer)("$provideInlineCompletions", args).await.unwrap()
    }

    #[tokio::test]
    async fn the_text_around_the_cursor_goes_to_the_model_and_its_answer_shows() {
        let completions = Arc::new(InlineCompletions::default());
        let model = Arc::new(FakeModel::answering("```rust\nlet x = 1;\n```"));
        let lines: Vec<String> = (0..60).map(|line| format!("line{line}")).collect();
        let answer = ask(&completions, &format!("{}\nlet x tail\nafter", lines.join("\n")), &model, request(61, 6, 0)).await;
        assert_eq!(answer["items"][0]["insertText"], " = 1;");
        assert_eq!((&answer["items"][0]["range"]["startColumn"], &answer["items"][0]["command"]["id"]), (&json!(6), &json!(ACCEPTED_COMMAND)));
        let prompt = model.prompts.lock().unwrap()[0].clone();
        assert!(
            prompt.contains("Language: rust\n<<<PREFIX>>>\nline20\n") && prompt.contains("line59\nlet x\n<<<SUFFIX>>>\n tail\nafter\n<<<COMPLETION>>>"),
            "{prompt}"
        );
        completions.accepted();
        assert!(completions.stats().starts_with("requests 1, shown 1, accepted 1 (100.0%)\nempty 0, failed 0, cancelled 0\n"));
    }

    #[tokio::test]
    async fn nothing_is_asked_where_it_would_not_help() {
        let completions = Arc::new(InlineCompletions::default());
        let model = Arc::new(FakeModel::answering("x"));
        assert_eq!(ask(&completions, "\nword", &model, request(1, 1, 0)).await, Value::Null, "an empty line while typing");
        let mut git = request(2, 1, 0);
        git[1]["scheme"] = json!("git");
        assert_eq!(ask(&completions, "\nword", &model, git).await, Value::Null);
        assert_eq!(ask(&completions, &"x".repeat(MAX_FILE_CHARS + 1), &model, request(1, 2, 1)).await, Value::Null);
        assert!(model.prompts.lock().unwrap().is_empty());
        assert_ne!(ask(&completions, "\nword", &model, request(1, 1, 1)).await, Value::Null, "asked for by hand");
        assert_ne!(ask(&completions, "\nword", &model, request(2, 1, 0)).await, Value::Null, "before a word");
    }

    #[tokio::test]
    async fn a_failure_and_a_dropped_request_show_nothing_and_are_counted() {
        let completions = Arc::new(InlineCompletions::default());
        assert_eq!(ask(&completions, "a", &Arc::new(FakeModel::failing()), request(1, 2, 0)).await, Value::Null);
        let slow = Arc::new(FakeModel::hanging());
        assert!(tokio::time::timeout(std::time::Duration::from_millis(5), ask(&completions, "a", &slow, request(1, 2, 0))).await.is_err());
        assert_eq!(ask(&completions, "a", &Arc::new(FakeModel::answering(" \n")), request(1, 2, 0)).await, Value::Null);
        assert!(completions.stats().contains("empty 1, failed 1, cancelled 1"), "{}", completions.stats());
    }

    #[test]
    fn an_answer_does_not_repeat_the_line() {
        assert_eq!(clean("const x = 1", "const x"), " = 1");
        assert_eq!(clean("x.map()", "foo\nlet y = x"), ".map()");
        assert_eq!(clean("  return 1;  \r\n", "f() {"), "  return 1;");
        assert_eq!(clean("```\nfoo\n```  ", ""), "foo");
        assert_eq!(clean("```ts", ""), "");
        assert_eq!(js::len(&clean(&"ä".repeat(900), "")), MAX_CHARS);
    }

    #[test]
    fn the_model_of_the_setting_comes_first() {
        let model = |title: &str| ModelDescription { title: title.into(), ..Default::default() };
        let mut config = UiKnoxConfig { models: vec![model("first"), model("fast")], ..Default::default() };
        let title = |preferred, config: &UiKnoxConfig| pick_model(preferred, config).map(|model| model.title.clone());
        assert_eq!(title("", &config).as_deref(), Some("first"));
        config.selected_model_by_role.insert(ModelRole::Chat, Some(model("chat")));
        assert_eq!(title("", &config).as_deref(), Some("chat"));
        config.selected_model_by_role.insert(ModelRole::Edit, Some(model("edit")));
        assert_eq!(title("gone", &config).as_deref(), Some("edit"));
        assert_eq!(title(" fast ", &config).as_deref(), Some("fast"));
        assert_eq!(title("", &UiKnoxConfig::default()), None);
    }
}
