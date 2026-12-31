// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The questions of the ask-user tool, whatever shape the model gives them, and the answers as text.

use indexmap::IndexMap;
use knox_util::js;
use serde_json::{Map, Value};

use crate::json;
use crate::state::{AskQuestion, ToolCall, ToolOutputItem};

const PROMPT_KEYS: [&str; 8] = ["prompt", "question", "header", "title", "text", "label", "message", "query"];
const OPTION_KEYS: [&str; 2] = ["options", "choices"];

/// An option with its description apart: `Terminal — crossterm`.
pub fn split_option(option: &str) -> (&str, Option<&str>) {
    re!(r"^(.+?)\s+[—–-]\s+(.+)$").captures(option).map_or((option, None), |found| {
        let (_, [label, description]) = found.extract();
        (js::trim(label), Some(js::trim(description)))
    })
}

fn text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(js::trim(text)).filter(|text| !text.is_empty()).map(Into::into),
        Value::Number(number) => number.as_f64().map(js::number_to_string),
        _ => None,
    }
}

fn first_text(record: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| text(record.get(*key)))
}

/// JSON that the model put in a string.
fn embedded(raw: &str) -> Option<Value> {
    let raw = js::trim(raw);
    raw.starts_with(['{', '[', '"'])
        .then(|| serde_json::from_str(raw).ok().or_else(|| json::parse(raw).filter(|value| value.is_object() || value.is_array())))?
}

fn option_text(option: &Value) -> Option<String> {
    let Value::Object(record) = option else { return text(Some(option)) };
    let label = first_text(record, &["label", "name", "text", "value", "prompt", "id"])?;
    Some(match first_text(record, &["description", "desc", "detail"]) {
        Some(description) if description != label => format!("{label} — {description}"),
        _ => label,
    })
}

fn options(record: &Map<String, Value>) -> Vec<String> {
    let lists = OPTION_KEYS.iter().filter_map(|key| record.get(*key)?.as_array());
    lists.map(|list| list.iter().filter_map(option_text).collect::<Vec<_>>()).find(|options| !options.is_empty()).unwrap_or_default()
}

fn is_question(record: &Map<String, Value>) -> bool {
    first_text(record, &PROMPT_KEYS).is_some() || OPTION_KEYS.iter().any(|key| record.get(*key).is_some_and(Value::is_array))
}

fn question(item: &Value, index: usize, title: Option<&str>) -> Option<AskQuestion> {
    let id = format!("q{}", index + 1);
    let record = match item {
        Value::String(raw) => {
            if let Some(value) = embedded(raw) {
                return question(&value, index, title);
            }
            let prompt = Some(js::trim(raw)).filter(|prompt| !prompt.is_empty()).or(title)?;
            return Some(AskQuestion { id, prompt: prompt.into(), ..Default::default() });
        }
        Value::Number(_) => return Some(AskQuestion { id, prompt: text(Some(item))?, ..Default::default() }),
        Value::Object(record) => record,
        _ => return None,
    };
    let options = options(record);
    let prompt =
        first_text(record, &PROMPT_KEYS).or_else(|| title.map(Into::into)).or_else(|| (!options.is_empty()).then(|| "Choose an option".to_string()))?;
    let is_set = |keys: &[&str]| keys.iter().any(|key| record.get(*key) == Some(&Value::Bool(true)));
    let has_input = record.get("input").is_some_and(|input| !matches!(input, Value::Null | Value::Bool(false)) && input != "" && input != 0);
    Some(AskQuestion {
        id: first_text(record, &["id", "name", "key"]).unwrap_or(id),
        prompt,
        options,
        allow_multiple: is_set(&["allow_multiple", "allowMultiple", "multiSelect", "multi_select", "multiple"]),
        allow_freeform: is_set(&["allow_freeform", "allowFreeform", "freeform", "allow_other"]) || has_input,
    })
}

fn items(raw: &Value, title: Option<&str>) -> Vec<Value> {
    let record = match raw {
        Value::String(raw) => {
            return match embedded(raw) {
                Some(value) => items(&value, title),
                None => Some(js::trim(raw)).filter(|raw| !raw.is_empty()).map(Into::into).into_iter().collect(),
            };
        }
        Value::Array(items) => return items.clone(),
        Value::Object(record) => record,
        _ => return Vec::new(),
    };
    let own_title = first_text(record, &["title", "header"]);
    let title = title.or(own_title.as_deref());
    let nested = ["questions", "asks", "queries"].iter().filter_map(|key| record.get(*key));
    let nested = nested.chain(record.get("question").filter(|question| question.is_object() || question.is_array()));
    if let Some(found) = nested.map(|value| items(value, title)).find(|items| !items.is_empty()) {
        return found;
    }
    // `json::parse_args` puts a bare list under `value`.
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
    title.map(|title| Value::Object(Map::from_iter([("prompt".to_string(), title.into())]))).into_iter().collect()
}

/// The questions in the catalog's shape or one that models use instead: a single question, JSON in a string, options with
/// `id` and `label`, a `title` for the prompt, or a bare list. Questions without an id are `q1`, `q2`, … like the agent's.
pub fn parse(raw: &Value) -> Vec<AskQuestion> {
    let title = raw.as_object().and_then(|record| first_text(record, &["title", "header"]));
    let mut questions: Vec<AskQuestion> = Vec::new();
    for (index, item) in items(raw, title.as_deref()).iter().enumerate() {
        let Some(mut question) = question(item, index, title.as_deref()) else { continue };
        if questions.iter().any(|other| other.id == question.id) {
            question.id = format!("{}_{}", question.id, index + 1);
        }
        questions.push(question);
    }
    questions
}

pub fn parse_args(args: &Map<String, Value>) -> Vec<AskQuestion> {
    parse(&Value::Object(args.clone()))
}

/// The questions of a call, also of one that 2.x saved without them.
pub fn of_call(call: &ToolCall) -> Vec<AskQuestion> {
    if !call.questions.is_empty() {
        return call.questions.clone();
    }
    let questions = parse_args(&call.parsed_args);
    if questions.is_empty() { parse_args(&json::parse_args(&call.arguments)) } else { questions }
}

/// What the user chose and typed, before they send it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub choices: Vec<String>,
    pub freeform: String,
}

impl Draft {
    pub fn toggle(&mut self, option: &str, allow_multiple: bool) {
        if let Some(at) = self.choices.iter().position(|choice| choice == option) {
            self.choices.remove(at);
            return;
        }
        if !allow_multiple {
            self.choices.clear();
        }
        self.choices.push(option.into());
    }

    pub fn is_answered(&self) -> bool {
        !self.answer().is_empty()
    }

    /// The choices and the text, joined with `", "`.
    pub fn answer(&self) -> String {
        let parts = self.choices.iter().map(String::as_str).chain([self.freeform.as_str()]).map(js::trim);
        parts.filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
    }
}

/// What the model gets back.
pub fn output(questions: &[AskQuestion], answers: &IndexMap<String, String>) -> ToolOutputItem {
    let asked = questions.iter().map(|question| {
        let answer = answers.get(&question.id).filter(|answer| !answer.is_empty()).map_or("(no answer)", String::as_str);
        format!("Q: {}\nA: {answer}", question.prompt)
    });
    // A call without a usable question still gets a reply from the user.
    let is_asked = |id: &str| questions.iter().any(|question| question.id == id);
    let other = answers.iter().filter(|(id, answer)| !answer.is_empty() && !is_asked(id)).map(|(_, answer)| format!("The user replied: {answer}"));
    let lines: Vec<_> = asked.chain(other).collect();
    let plural = if questions.len() == 1 { "" } else { "s" };
    ToolOutputItem { name: Some("answers".into()), description: Some(format!("Answered {} question{plural}", questions.len())), content: lines.join("\n\n") }
}

pub fn invalid_output() -> ToolOutputItem {
    ToolOutputItem {
        name: Some("questions".into()),
        description: Some("Invalid ask_user arguments".into()),
        content: "No valid questions were provided. Call builtin_ask_user with questions: [{ id, prompt, options: [\"choice\"] or [{ id, label }] }]. \
                  A single question string or { question, options } also works. Then wait for the user to answer."
            .into(),
    }
}

#[cfg(test)]
mod tests {
    use knox_types::ToolStatus;
    use serde_json::json;

    use super::*;

    #[test]
    fn every_shape_of_a_question() {
        let long = json!({"title": "Which syscall to add?", "questions": [{"id": "syscall", "options": [
            {"id": "enosys", "label": "Implement an ENOSYS stub"}, {"id": "custom", "label": "Add a KnoxOS-specific syscall"}, {"id": "other", "label": "Something else"}]}]});
        let described = json!({"questions": [{"header": "Runtime", "question": "How should this run?", "multiSelect": false,
            "options": [{"label": "Terminal", "description": "crossterm"}, {"label": "GUI", "description": "a window"}]}]});
        for (raw, expected) in [
            (
                json!([{"prompt": "Pick one", "options": ["alpha", "beta"]}, {"id": "scope", "prompt": "Scope?", "options": ["auth"]}]),
                &[("q1", "Pick one", &["alpha", "beta"][..]), ("scope", "Scope?", &["auth"])][..],
            ),
            (long, &[("syscall", "Which syscall to add?", &["Implement an ENOSYS stub", "Add a KnoxOS-specific syscall", "Something else"])]),
            (described, &[("q1", "How should this run?", &["Terminal — crossterm", "GUI — a window"])]),
            (json!({"question": "Go ahead?", "options": ["yes", "no"]}), &[("q1", "Go ahead?", &["yes", "no"])]),
            (json!({"questions": "Ship it?"}), &[("q1", "Ship it?", &[])]),
            (json!(r#"[{"prompt":"Encoded?"}]"#), &[("q1", "Encoded?", &[])]),
            (json!({"filepath": "a.ts", "contents": "hi"}), &[]),
            (json!([{"id": "a", "prompt": "1"}, {"id": "a", "prompt": "2"}]), &[("a", "1", &[]), ("a_2", "2", &[])]),
        ] {
            let questions = parse(&raw);
            let found: Vec<_> = questions.iter().map(|question| (question.id.as_str(), question.prompt.as_str(), question.options.clone())).collect();
            assert_eq!(
                found,
                expected.iter().map(|(id, prompt, options)| (*id, *prompt, options.iter().map(ToString::to_string).collect())).collect::<Vec<_>>(),
                "{raw}"
            );
            assert!(questions.iter().all(|question| !question.allow_multiple && !question.allow_freeform));
        }
        let call = ToolCall::new("a", "x", r#"{"title":"Pick runtime","questions":[{"id":"q","options":[{"id":"t","label":"Terminal"}]}]}"#, ToolStatus::Done);
        assert_eq!(of_call(&call)[0].prompt, "Pick runtime");
        assert_eq!(split_option("Terminal — crossterm"), ("Terminal", Some("crossterm")));
        assert_eq!(split_option("re-run"), ("re-run", None));
    }

    #[test]
    fn answers() {
        let mut draft = Draft { choices: Vec::new(), freeform: " ".into() };
        assert!(!draft.is_answered());
        ["a", "x", "b", "x"].iter().for_each(|option| draft.toggle(option, true));
        draft.freeform = "other".into();
        assert_eq!(draft.answer(), "a, b, other");
        draft.toggle("c", false);
        assert_eq!(draft.choices, ["c"]);
        let question = |id: &str, prompt: &str| AskQuestion { id: id.into(), prompt: prompt.into(), ..Default::default() };
        let item = output(&[question("q1", "Pick?"), question("q2", "Why?")], &IndexMap::from([("q1".into(), "a, b".into())]));
        assert_eq!(item.content, "Q: Pick?\nA: a, b\n\nQ: Why?\nA: (no answer)");
        assert_eq!(item.description.as_deref(), Some("Answered 2 questions"));
        assert_eq!(output(&[], &IndexMap::from([("q1".into(), "Use SQLite".into())])).content, "The user replied: Use SQLite");
        assert!(invalid_output().content.contains("A single question string"));
    }
}
