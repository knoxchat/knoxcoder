// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::brain::DbGuard;
use crate::graph;
use crate::store::erasure::{Erase, FORGET, erase};
use crate::store::sessions;
use crate::testing::{TestBrain, assert_close, fixture, session, turn};
use crate::types::{AddEntityInput, GraphEntity};
use anyhow::bail;
use async_trait::async_trait;
use knox_types::{ChatMessage, ChatStream, CompletionOptions, Llm, ModelDescription, TextStream};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// A model that answers by a script: the first rule whose text the prompt contains.
#[derive(Default)]
pub(crate) struct Script {
    description: ModelDescription,
    rules: Mutex<Vec<(String, Result<String, String>)>>,
    /// Every question with its `max_tokens`.
    pub prompts: Mutex<Vec<(String, Option<u64>)>>,
    /// Runs while the model answers.
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Script {
    pub fn new<'a>(rules: impl IntoIterator<Item = (&'a str, Result<&'a str, &'a str>)>) -> Arc<Self> {
        let rules = rules.into_iter().map(|(has, reply)| (has.to_owned(), reply.map(str::to_owned).map_err(str::to_owned))).collect();
        Arc::new(Self { rules: Mutex::new(rules), ..Self::default() })
    }

    /// From the second time on, the answer to a question with `has`.
    pub fn then(&self, has: &str, reply: &str) {
        self.rules.lock().push((format!("then:{has}"), Ok(reply.to_owned())));
    }

    pub fn meanwhile(&self, work: impl FnOnce() + Send + 'static) {
        *self.meanwhile.lock() = Some(Box::new(work));
    }

    pub fn asked(&self) -> usize {
        self.prompts.lock().len()
    }
}

#[async_trait]
impl Llm for Script {
    fn description(&self) -> &ModelDescription {
        &self.description
    }

    fn unique_id(&self) -> &str {
        "script"
    }

    fn context_length(&self) -> u64 {
        8192
    }

    async fn stream_chat(&self, _: Vec<ChatMessage>, _: CancellationToken, _: CompletionOptions) -> Result<ChatStream> {
        bail!("memory only asks for completions")
    }

    async fn stream_complete(&self, _: String, _: CancellationToken, _: CompletionOptions) -> Result<TextStream> {
        bail!("memory only asks for completions")
    }

    async fn chat(&self, _: Vec<ChatMessage>, _: CancellationToken, _: CompletionOptions) -> Result<ChatMessage> {
        bail!("memory only asks for completions")
    }

    async fn complete(&self, prompt: String, _: CancellationToken, options: CompletionOptions) -> Result<String> {
        let again = self.prompts.lock().iter().any(|(asked, _)| *asked == prompt);
        self.prompts.lock().push((prompt.clone(), options.max_tokens));
        if let Some(work) = self.meanwhile.lock().take() {
            work();
        }
        let rules = self.rules.lock();
        let later = rules.iter().find(|(has, _)| again && has.strip_prefix("then:").is_some_and(|has| prompt.contains(has)));
        match later.or_else(|| rules.iter().find(|(has, _)| prompt.contains(has.as_str()))) {
            Some((_, Ok(reply))) => Ok(reply.clone()),
            Some((_, Err(error))) => bail!("{error}"),
            None => bail!("Not in the script"),
        }
    }

    async fn list_models(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn count_tokens(&self, text: &str) -> usize {
        text.len().div_ceil(4)
    }

    fn supports_images(&self) -> bool {
        false
    }

    fn supports_completions(&self) -> bool {
        true
    }

    fn supports_prefill(&self) -> bool {
        false
    }
}

/// A brain and its model.
pub(crate) struct Asking {
    pub test: TestBrain,
    pub model: MemoryModel,
    pub cancel: CancellationToken,
}

impl Asking {
    pub fn new(script: Option<&Arc<Script>>) -> Self {
        let model = MemoryModel::default();
        model.set(script.map(|script| script.clone() as Arc<dyn Llm>));
        Self { test: TestBrain::new(), model, cancel: CancellationToken::new() }
    }

    pub fn ask(&self) -> Ask<'_> {
        Ask { brain: &self.test.brain, model: &self.model, cancel: &self.cancel }
    }

    pub fn db(&self) -> DbGuard<'_> {
        self.test.db()
    }

    /// Lets another window work on the brain while the model answers the next question.
    pub fn meanwhile(&self, script: &Script, work: impl FnOnce(&Db) + Send + 'static) {
        let path = self.test.brain.path().to_owned();
        script.meanwhile(move || work(&Brain::new(path).db().unwrap()));
    }

    /// Lets it forget a memory.
    pub fn meanwhile_forget(&self, script: &Script, memory: MemoryRef) {
        self.meanwhile(script, move |db| forget(db, memory));
    }
}

pub(crate) fn forget(db: &Db, memory: MemoryRef) {
    assert_eq!(erase(db, memory.kind, &[memory.id], &Erase::new(FORGET, "forget")).unwrap(), 1);
}

#[test]
fn the_rules_equal_those_of_2x() {
    #[derive(Deserialize)]
    struct Case {
        text: String,
        definitions: Vec<HashMap<String, String>>,
        entities: Vec<(String, String, String, f64)>,
        keywords: String,
        /// By two functions of 2.x that do the same, for a user, an assistant and a tool.
        importance: [[f64; 2]; 3],
        words: String,
    }
    for case in fixture::<Vec<Case>>("text/entities.json") {
        let text = &case.text;
        let definitions: Vec<(&str, &str)> = case.definitions.iter().map(|found| (found["name"].as_str(), found["kind"].as_str())).collect();
        assert_eq!(graph::definitions(text), definitions, "{text}");
        let found = graph::extract(text);
        let entities: Vec<_> =
            found.iter().map(|new| (new.name.clone(), new.entity_type.clone(), new.description.clone().unwrap(), new.confidence.unwrap())).collect();
        assert_eq!(entities, case.entities, "{text}");
        let stored = |new: &AddEntityInput| -> GraphEntity {
            serde_json::from_value(json!({ "id": 1, "name": new.name, "entity_type": new.entity_type, "confidence": 1.0, "mention_count": 1 })).unwrap()
        };
        assert_eq!(graph::merge_keywords(" a, ,b ,a", "Title", text, &found.iter().map(stored).collect::<Vec<_>>()), case.keywords, "{text}");
        for (role, scores) in ["user", "assistant", "tool"].iter().zip(case.importance) {
            scores.iter().for_each(|score| assert_close(estimate_importance(text, role), *score, 1e-9));
        }
        assert_eq!(post_action::keywords(text), case.words, "{text}");
    }
}

#[test]
fn answers_are_read_like_2x() {
    #[derive(Deserialize)]
    struct Case {
        reply: String,
        notes: Vec<Value>,
        json: Value,
    }
    for case in fixture::<Vec<Case>>("text/replies.json") {
        let notes: Vec<Value> = reply::items(&case.reply).into_iter().filter(|item| item.is_object() || item.is_array()).collect();
        assert_eq!(notes, case.notes, "{}", case.reply);
        assert_eq!(reply::json(&case.reply).unwrap_or_default(), case.json, "{}", case.reply);
    }
}

/// The app runs all of this on tasks of a runtime with threads.
#[test]
fn the_work_can_move_between_threads() {
    fn sent<T: Send>(_: T) {}
    let asking = Asking::new(None);
    let ask = asking.ask();
    sent(summarize(&ask, "s", None));
    sent(extract_entities(&ask, "text", None));
    sent(evaluate_importance(&ask, "text", None, None));
    sent(remember(&ask, &Exchange::default()));
    sent(crate::sleep::run(&ask, &(), crate::sleep::Trigger::Manual, None));
    sent(crate::session_end::close_stale(&ask, &(), 24.0));
}

const SUMMARY: &str = "The team moved the release to Tuesday because the zephyrgate build was red.";

#[tokio::test]
async fn a_summary_is_not_written_about_a_turn_that_was_forgotten_meanwhile() {
    let script = Script::new([("Summarize the following", Ok(SUMMARY))]);
    let asking = Asking::new(Some(&script));
    let secret = {
        let db = asking.db();
        session(&db, "s");
        turn(&db, "s", "assistant", "The other turn stays.");
        turn(&db, "s", "user", "The zephyrgate build is red.")
    };
    asking.meanwhile_forget(&script, MemoryRef::episodic(secret));
    let summary = summarize(&asking.ask(), "s", None).await.unwrap();
    assert!(!summary.llm_used && !summary.summary.contains("zephyrgate"), "{summary:?}");
    let db = asking.db();
    assert_eq!(sessions::get(&db, "s").unwrap().unwrap().summary, None);
    assert_eq!(db.count("SELECT COUNT(*) FROM brain_semantic", []).unwrap(), 0);
}

/// 2.x built the next summary on the last one, which still told what the forgotten turn said.
#[tokio::test]
async fn a_summary_from_before_a_turn_was_forgotten_is_not_used_again() {
    let script = Script::new([("Summarize the following", Ok(SUMMARY)), ("existing summary", Ok("Built on the old one."))]);
    let asking = Asking::new(Some(&script));
    let secret = {
        let db = asking.db();
        session(&db, "s");
        turn(&db, "s", "assistant", "The other turn stays.");
        turn(&db, "s", "user", "The zephyrgate build is red.")
    };
    assert_eq!(summarize(&asking.ask(), "s", None).await.unwrap(), SessionSummary { summary: SUMMARY.into(), llm_used: true });
    assert_eq!(summarize(&asking.ask(), "s", None).await.unwrap().summary, "Built on the old one.");
    {
        let db = asking.db();
        forget(&db, MemoryRef::episodic(secret));
        assert_eq!(sessions::get(&db, "s").unwrap().unwrap().summary, None);
        assert_eq!(db.count("SELECT COUNT(*) FROM brain_semantic WHERE tombstoned_at IS NULL", []).unwrap(), 0);
        // As a brain of 2.x that kept it.
        db.run("UPDATE brain_sessions SET summary = ?", [SUMMARY]).unwrap();
    }
    script.prompts.lock().clear();
    summarize(&asking.ask(), "s", None).await.unwrap();
    let prompts = script.prompts.lock();
    assert!(prompts[0].0.starts_with("Summarize the following") && !prompts[0].0.contains("zephyrgate"), "{prompts:?}");
}

#[tokio::test]
async fn nothing_is_learned_from_a_memory_that_was_forgotten_meanwhile() {
    let answer = json!({
        "memories": [{ "category": "fact", "title": "Gate", "content": "The zephyrgate build is red." }],
        "entities": [{ "name": "Zephyrgate", "type": "project", "description": "a gate" }, { "name": "Redis", "type": "technology" }],
        "pattern": { "goal_type": "coding", "signature": "zephyrgate" },
    })
    .to_string();
    let script = Script::new([("", Ok(answer.as_str()))]);
    let asking = Asking::new(Some(&script));
    let source = MemoryRef::episodic({
        let db = asking.db();
        session(&db, "s");
        turn(&db, "s", "user", "The zephyrgate build is red.")
    });
    let exchange = Exchange { action: "The zephyrgate build is red.", session_id: Some("s"), derived_from: &[source], ..Exchange::default() };
    asking.meanwhile_forget(&script, source);
    assert_eq!(remember(&asking.ask(), &exchange).await, Remembered::default());
    assert!(extract_entities(&asking.ask(), "The zephyrgate build is red, says Redis.", Some(source)).await.unwrap().found.entities.is_empty());
    let db = asking.db();
    for table in ["brain_semantic", "brain_entities", "brain_graph_edges", "brain_learning_patterns"] {
        assert_eq!(db.count(&format!("SELECT COUNT(*) FROM {table}"), []).unwrap(), 0, "{table}");
    }
}

/// NEW-03.
#[tokio::test]
async fn what_the_user_said_is_kept_in_the_words_of_the_user() {
    let said = "By the way, we always deploy the billing service from the release branch. Can you fix the test?";
    let answer = json!({ "memories": [
        { "category": "workflow", "title": "Deploying billing", "content": "The billing service is always deployed from the release branch.", "importance": 0.8 },
        { "category": "fact", "title": "Test runner", "content": "The assistant found a flaky integration suite." },
    ] })
    .to_string();
    let asking = Asking::new(Some(&Script::new([("", Ok(answer.as_str()))])));
    let turns = {
        let db = asking.db();
        session(&db, "s");
        [turn(&db, "s", "user", said), turn(&db, "s", "assistant", "Fixed: the integration suite was flaky.")]
    };
    let exchange = Exchange { action: said, result: "Fixed.", session_id: Some("s"), derived_from: &turns.map(MemoryRef::episodic), trust_sources: &[] };
    assert_eq!(remember(&asking.ask(), &exchange).await, Remembered { memories: 2, llm_used: true, ..Remembered::default() });
    let db = asking.db();
    let of = |title: &str| {
        let (id, content, src): (i64, String, String) = db.row("SELECT id, content, src FROM brain_semantic WHERE title = ?", [title]).unwrap().unwrap();
        (content, src, db.values::<i64>("SELECT source_id FROM brain_memory_sources WHERE memory_id = ? ORDER BY source_id", [id]).unwrap())
    };
    let stated = "By the way, we always deploy the billing service from the release branch.";
    assert_eq!(of("Deploying billing"), (stated.into(), "user".into(), vec![turns[0]]));
    assert_eq!(of("Test runner"), ("The assistant found a flaky integration suite.".into(), "assistant".into(), turns.to_vec()));
}
