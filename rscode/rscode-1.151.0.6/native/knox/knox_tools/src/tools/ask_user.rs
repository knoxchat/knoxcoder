// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_ask_user` (`implementations/askUser.ts`): the app shows the questions and calls the tool again with the answers.

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec};
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use knox_util::i18n::t_with;
use knox_util::js;
use serde::Serialize;
use serde_json::{Map, Value, json};

pub struct AskUser;

#[async_trait]
impl BuiltinTool for AskUser {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::ASK_USER,
            titles: ["askUser", "wouldLikeToAskUser", "isAskingUser", "hasAskedUser"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Ask the user a clarifying question when a choice would change the edits (library, approach, scope). Prefer multiple-choice options. Never auto-approved. Always pass a non-empty questions array; options may be strings or {id,label}. Not for progress updates.
Example: {"questions":[{"id":"runtime","prompt":"How should this run?","options":["Terminal","Desktop GUI"]}]}"#.into(),
            parameters: json!({
                "type": "object",
                "required": ["questions"],
                "properties": {
                    "title": {"type": "string", "description": "Optional short heading shown above the questions."},
                    "questions": {
                        "type": "array",
                        "description": "One or more questions to present. Must not be empty.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string", "description": "Stable id for this question."},
                                "prompt": {"type": "string", "description": "The question text."},
                                "question": {"type": "string", "description": "Alias for prompt."},
                                "header": {"type": "string", "description": "Short heading used when prompt is omitted."},
                                "options": {
                                    "type": "array",
                                    "items": {"type": "string"},
                                    "description": "Multiple-choice options as plain strings (use \"Label — description\" for detail). Omit for free-form.",
                                },
                                "allow_multiple": {"type": "boolean", "description": "If true, the user may pick more than one option."},
                                "allow_freeform": {"type": "boolean", "description": "If true, the user may type an answer even when options exist."},
                            },
                        },
                    },
                },
            }),
        }
    }

    /// Models have many shapes for questions; [`questions`] reads them.
    fn accepts_loose_types(&self) -> bool {
        true
    }

    async fn run(&self, args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let answers = args.get("answers").and_then(Value::as_object).cloned();
        let questions = questions(&Value::Object(args))?;
        let Some(answers) = answers else {
            let prompts: Vec<String> = questions.iter().map(|question| format!("- {}", question.prompt)).collect();
            let content = format!("No answers were provided. Present these questions in the UI and wait for the user.\n\n{}", prompts.join("\n"));
            return Ok(vec![ContextItem::new("questions", "Waiting for user answers", content)]);
        };
        let count = questions.len();
        let description = format!("Answered {count} question{}", if count == 1 { "" } else { "s" });
        Ok(vec![ContextItem::new("answers", description, with_answers(&questions, &answers))])
    }
}

/// `AskUserQuestion`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Question {
    pub id: String,
    pub prompt: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    pub allow_multiple: bool,
    pub allow_freeform: bool,
}

const PROMPT_KEYS: &[&str] = &["prompt", "question", "header", "title", "text", "label", "message", "query"];
const OPTION_KEYS: &[&str] = &["options", "choices"];

fn string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(js::trim(text)).filter(|text| !text.is_empty()).map(Into::into),
        Value::Number(number) => number.as_f64().map(js::number_to_string),
        _ => None,
    }
}

fn first(record: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| string(record.get(*key)))
}

/// JSON that the model put in a string.
fn embedded(text: &str) -> Option<Value> {
    let text = js::trim(text);
    text.starts_with(['{', '[', '"']).then(|| serde_json::from_str(text).ok())?
}

fn option(value: &Value) -> Option<String> {
    let Value::Object(record) = value else { return string(Some(value)) };
    let label = first(record, &["label", "name", "text", "value", "prompt", "id"])?;
    Some(match first(record, &["description", "desc", "detail"]) {
        Some(description) if description != label => format!("{label} — {description}"),
        _ => label,
    })
}

fn options(record: &Map<String, Value>) -> Vec<String> {
    let lists = OPTION_KEYS.iter().filter_map(|key| record.get(*key)?.as_array());
    lists.map(|list| list.iter().filter_map(option).collect::<Vec<_>>()).find(|options| !options.is_empty()).unwrap_or_default()
}

fn is_question(record: &Map<String, Value>) -> bool {
    first(record, PROMPT_KEYS).is_some() || OPTION_KEYS.iter().any(|key| record.get(*key).is_some_and(Value::is_array))
}

/// `parseOneQuestion`; `title` is the prompt when there is no other.
fn question(item: &Value, index: usize, title: Option<&str>) -> Option<Question> {
    let id = format!("q{}", index + 1);
    let record = match item {
        Value::String(text) => {
            if let Some(value) = embedded(text) {
                return question(&value, index, title);
            }
            let prompt = Some(js::trim(text)).filter(|prompt| !prompt.is_empty()).or(title)?;
            return Some(Question { id, prompt: prompt.into(), ..Question::default() });
        }
        Value::Number(_) => return Some(Question { id, prompt: string(Some(item))?, ..Question::default() }),
        Value::Object(record) => record,
        _ => return None,
    };
    let options = options(record);
    let without_prompt = || title.map(Into::into).or_else(|| (!options.is_empty()).then(|| "Choose an option".to_string()));
    let prompt = first(record, PROMPT_KEYS).or_else(without_prompt)?;
    let is_set = |keys: &[&str]| keys.iter().any(|key| record.get(*key) == Some(&Value::Bool(true)));
    let has_input = record.get("input").is_some_and(|input| !matches!(input, Value::Null | Value::Bool(false)) && input != "" && input != 0);
    Some(Question {
        id: first(record, &["id", "name", "key"]).unwrap_or(id),
        prompt,
        options,
        allow_multiple: is_set(&["allow_multiple", "allowMultiple", "multiSelect", "multi_select", "multiple"]),
        allow_freeform: is_set(&["allow_freeform", "allowFreeform", "freeform", "allow_other"]) || has_input,
    })
}

/// `collectQuestionItems`: what may be a question, wherever the model put it.
fn items(raw: &Value, title: Option<&str>) -> Vec<Value> {
    let record = match raw {
        Value::String(text) => {
            return match embedded(text) {
                Some(value) => items(&value, title),
                None => Some(js::trim(text)).filter(|text| !text.is_empty()).map(Into::into).into_iter().collect(),
            };
        }
        Value::Array(items) => return items.clone(),
        Value::Object(record) => record,
        _ => return Vec::new(),
    };
    let own_title = first(record, &["title", "header"]);
    let title = title.or(own_title.as_deref());
    let nested = ["questions", "asks", "queries"].iter().filter_map(|key| record.get(*key));
    let nested = nested.chain(record.get("question").filter(|question| question.is_object() || question.is_array()));
    if let Some(found) = nested.map(|value| items(value, title)).find(|items| !items.is_empty()) {
        return found;
    }
    if let Some(Value::Array(items)) = record.get("value")
        && !items.is_empty()
    {
        return items.clone();
    }
    if is_question(record) {
        return vec![raw.clone()];
    }
    if !record.is_empty() && record.values().all(|value| value.as_object().is_some_and(is_question)) {
        return record.values().cloned().collect();
    }
    title.map(|title| json!({"prompt": title})).into_iter().collect()
}

/// `parseAskUserQuestions`. The app shows the same questions (`knox_view::tools::ask_user`), and the ids are what connects the answers, so
/// both have to agree.
pub fn questions(raw: &Value) -> Result<Vec<Question>> {
    let title = raw.as_object().and_then(|record| first(record, &["title", "header"]));
    let mut questions: Vec<Question> = Vec::new();
    for (index, item) in items(raw, title.as_deref()).iter().enumerate() {
        let Some(mut question) = question(item, index, title.as_deref()) else { continue };
        if questions.iter().any(|other| other.id == question.id) {
            question.id = format!("{}_{}", question.id, index + 1);
        }
        questions.push(question);
    }
    if questions.is_empty() {
        bail!(t_with("missingRequiredParam", &[("param", &"questions")]));
    }
    Ok(questions)
}

/// `formatAskUserAnswers`.
fn with_answers(questions: &[Question], answers: &Map<String, Value>) -> String {
    fn answer(value: &Value) -> String {
        match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.as_f64().map(js::number_to_string).unwrap_or_default(),
            value => value.to_string(),
        }
    }
    let answer = |question: &Question| match answers.get(&question.id) {
        None | Some(Value::Null) => "(no answer)".to_string(),
        Some(Value::String(text)) if text.is_empty() => "(no answer)".into(),
        Some(Value::Array(values)) => values.iter().map(answer).collect::<Vec<_>>().join(", "),
        Some(value) => answer(value),
    };
    questions.iter().map(|question| format!("Q: {}\nA: {}", question.prompt, answer(question))).collect::<Vec<_>>().join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemoryIde, context, run};

    #[tokio::test]
    async fn answers_stand_below_their_questions() {
        let cx = context(MemoryIde::with([]));
        let asked = json!([{"prompt": "Which library?", "options": ["zod", "joi"]}, {"id": "scope", "prompt": "Scope?"}, "More?", "Sure?"]);
        let answers = json!({"q1": ["zod", 3], "scope": "auth only", "q3": "", "q4": true});
        let item = run(&AskUser, json!({"questions": asked, "answers": answers}), &cx).await.unwrap().remove(0);
        assert_eq!((item.name.as_str(), item.description.as_str()), ("answers", "Answered 4 questions"));
        assert_eq!(item.content, "Q: Which library?\nA: zod, 3\n\nQ: Scope?\nA: auth only\n\nQ: More?\nA: (no answer)\n\nQ: Sure?\nA: true");
        let item = run(&AskUser, json!({"questions": [{"prompt": "Go ahead?"}]}), &cx).await.unwrap().remove(0);
        assert_eq!(item.name, "questions");
        assert_eq!(item.content, "No answers were provided. Present these questions in the UI and wait for the user.\n\n- Go ahead?");
    }

    /// Made with `parseAskUserQuestions` of 2.x.
    #[test]
    fn questions_have_many_shapes() {
        let fixture: Vec<(Value, Value)> = serde_json::from_str(include_str!("../../fixtures/questions.json")).unwrap();
        for (raw, expected) in fixture {
            let found = questions(&raw).map_or_else(|error| json!(error.to_string()), |questions| json!(questions));
            assert_eq!(found, expected, "{raw}");
        }
    }
}
