// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Prompts for inline edits, and the raw Claude prompt (`core/llm/templates`, `renderPromptTemplate` of `core/llm/index.ts`).

use crate::messages::content::render;
use anyhow::{Context, Result};
use handlebars::Handlebars;
use knox_types::{ChatMessage, ChatRole, ModelDescription};
use knox_util::js;
use serde::Serialize;

/// An inline edit: the code to change between what comes before and after it.
#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditRequest<'a> {
    pub user_input: &'a str,
    pub prefix: &'a str,
    pub code_to_edit: &'a str,
    pub suffix: &'a str,
    pub language: &'a str,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Prompt {
    /// For `stream_complete` with `raw`.
    Text(String),
    Messages(Vec<ChatMessage>),
}

/// The prompt for an edit: `promptTemplates.edit` of the model, or the one that suits its family.
pub fn edit_prompt(model: &ModelDescription, request: &EditRequest) -> Result<Prompt> {
    if let Some(template) = configured(model, "edit") {
        return Ok(Prompt::Text(fill(template, request)?));
    }
    Ok(if uses_claude_prompt(model) { claude_edit(request) } else { Prompt::Text(gpt_edit(request)) })
}

/// The messages of `promptTemplates.apply`, when the model has that template.
pub fn apply_prompt(model: &ModelDescription, original_code: &str, new_code: &str) -> Result<Option<Vec<ChatMessage>>> {
    let Some(template) = configured(model, "apply") else { return Ok(None) };
    Ok(Some(vec![ChatMessage::user(fill(template, &serde_json::json!({"original_code": original_code, "new_code": new_code}))?)]))
}

fn configured<'a>(model: &'a ModelDescription, name: &str) -> Option<&'a str> {
    model.prompt_templates.as_ref()?.get(name).map(String::as_str)
}

fn fill(template: &str, data: &impl Serialize) -> Result<String> {
    Handlebars::new().render_template(template, data).context("Cannot use the prompt template of the model")
}

/// `autodetectPromptTemplates`: a template of the config, or a name of Anthropic's family.
fn uses_claude_prompt(model: &ModelDescription) -> bool {
    let name = model.model.to_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|part| name.contains(part));
    match model.template.as_deref() {
        Some(template) => template == "anthropic" || template == "none",
        None => !has(&["gpt", "command", "chat-bison", "pplx"]) && has(&["claude", "sonnet", "opus", "haiku"]),
    }
}

fn claude_edit(EditRequest { user_input, code_to_edit, language, .. }: &EditRequest) -> Prompt {
    Prompt::Messages(vec![
        ChatMessage::user(format!(
            "```{language}\n{code_to_edit}\n```\n\nYou are an expert programmer. You will rewrite the above code to do the following:\n\n{user_input}\n\nOutput only a code block with the rewritten code:\n"
        )),
        ChatMessage::assistant(format!("Sure! Here is the rewritten code:\n```{language}")),
    ])
}

fn gpt_edit(EditRequest { user_input, prefix, code_to_edit, suffix, language }: &EditRequest) -> String {
    let blank = |text: &str| js::trim(text).is_empty();
    if blank(code_to_edit) {
        return format!(
            "```{language}\n{prefix}[BLANK]{code_to_edit}{suffix}\n```\n\nAbove is the file of code that the user is currently editing in. Their cursor is located at the \"[BLANK]\". They have requested that you fill in the \"[BLANK]\" with code that satisfies the following request:\n\n\"{user_input}\"\n\nPlease generate this code. Your output will be only the code that should replace the \"[BLANK]\", without repeating any of the prefix or suffix, without any natural language explanation, and without messing up indentation. Here is the code that will replace the \"[BLANK]\":"
        );
    }
    if blank(prefix) && blank(suffix) {
        return format!(
            "```{language}\n{code_to_edit}\n```\n\nPlease rewrite the above file to address the following request:\n\n{user_input}\n\nYou should rewrite the entire file without any natural language explanation. DO NOT surround the code in a code block and DO NOT explain yourself."
        );
    }
    let mut paragraphs = vec!["The user has requested a section of code in a file to be rewritten.".to_string()];
    for (name, text) in [("prefix", prefix), ("suffix", suffix)] {
        if !blank(text) {
            paragraphs.push(format!("This is the {name} of the file:\n```{language}\n{text}\n```"));
        }
    }
    paragraphs.push(format!(
        "This is the code to rewrite:\n```{language}\n{code_to_edit}\n```\n\nThe user's request is: \"{user_input}\"\n\nHere is the rewritten code:"
    ));
    paragraphs.join("\n\n")
}

/// `anthropicTemplateMessages`: a chat as one raw prompt, for a model with `template: anthropic`.
pub(crate) fn anthropic_prompt(messages: &[ChatMessage]) -> String {
    const HUMAN: &str = "\n\nHuman:";
    const ASSISTANT: &str = "\n\nAssistant:";
    let from_human = |message: &ChatMessage| matches!(message.role(), ChatRole::User | ChatRole::System);
    // The prompt must start with a turn of the human.
    let mut prompt = if messages.first().is_some_and(|first| !from_human(first)) { format!("{HUMAN} Hello.") } else { String::new() };
    for message in messages {
        prompt.push_str(&format!("{} {} ", if from_human(message) { HUMAN } else { ASSISTANT }, render(message)));
    }
    prompt + ASSISTANT
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn model(name: &str, template: Option<&str>) -> ModelDescription {
        ModelDescription { model: name.into(), template: template.map(str::to_string), ..Default::default() }
    }

    #[test]
    fn the_family_decides_the_edit_prompt() {
        for (name, template, claude) in [
            ("claude-3-5-sonnet", None, true),
            ("anthropic/claude-opus-5.5", None, true),
            ("x", Some("anthropic"), true),
            ("x", Some("none"), true),
            ("gpt-4o", None, false),
            ("knox-router", None, false),
        ] {
            assert_eq!(matches!(edit_prompt(&model(name, template), &EditRequest::default()).unwrap(), Prompt::Messages(_)), claude, "{name}");
        }
    }

    #[test]
    fn prompts_are_those_of_the_typescript_version() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../fixtures/edit_prompts.json")).unwrap();
        for case in cases {
            let text = |name: &str| case["request"][name].as_str().unwrap();
            let request = EditRequest {
                user_input: text("userInput"),
                prefix: text("prefix"),
                code_to_edit: text("codeToEdit"),
                suffix: text("suffix"),
                language: text("language"),
            };
            assert_eq!(gpt_edit(&request), case["gpt"], "{case}");
            let Prompt::Messages(claude) = claude_edit(&request) else { panic!("messages") };
            assert_eq!(serde_json::to_value(claude).unwrap(), case["claude"]);
        }
    }

    #[test]
    fn lines_of_the_user_stay_as_they_are() {
        let request = EditRequest { user_input: "first\n  second", prefix: "a\n  b\n", code_to_edit: "", suffix: "\nc\n", language: "rust" };
        let prompt = gpt_edit(&request);
        assert!(prompt.starts_with("```rust\na\n  b\n[BLANK]\nc\n\n```\n\nAbove is") && prompt.contains("\n\n\"first\n  second\"\n\nPlease"));
    }

    #[test]
    fn a_template_of_the_config_wins() {
        let mut model = model("claude-opus-5.5", None);
        assert_eq!(apply_prompt(&model, "a", "b").unwrap(), None);
        let templates = [("edit", "{{{codeToEdit}}} -> {{userInput}}{{missing}}"), ("apply", "{{{original_code}}}|{{{new_code}}}")];
        model.prompt_templates = Some(templates.map(|(name, text)| (name.to_string(), text.to_string())).into_iter().collect());
        let request = EditRequest { code_to_edit: "a<b", user_input: "x<y", ..Default::default() };
        assert_eq!(edit_prompt(&model, &request).unwrap(), Prompt::Text("a<b -> x&lt;y".into()));
        assert_eq!(apply_prompt(&model, "a", "<b>").unwrap(), Some(vec![ChatMessage::user("a|<b>")]));
    }

    #[test]
    fn a_chat_as_a_raw_claude_prompt() {
        let messages = [ChatMessage::assistant("hi"), ChatMessage::system("rules"), ChatMessage::user("go")];
        assert_eq!(anthropic_prompt(&messages), "\n\nHuman: Hello.\n\nAssistant: hi \n\nHuman: rules \n\nHuman: go \n\nAssistant:");
    }
}
