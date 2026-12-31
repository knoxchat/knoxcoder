// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `knoxLmBridge.test.ts` and `lmToolsCatalog.test.ts`, with upstream's protocol in the place of the parts of 2.x.

use super::*;
use std::collections::HashSet;

fn chat(messages: Value) -> Value {
    serde_json::to_value(chat_messages(&messages)).unwrap()
}

fn delta(id: Option<&str>, index: u32, name: Option<&str>, arguments: &str) -> ChatMessage {
    let function = FunctionCallDelta { name: name.map(Into::into), arguments: Some(arguments.into()) };
    let piece = ToolCallDelta { id: id.map(Into::into), index: Some(index), function: Some(function), kind: None };
    ChatMessage::Assistant(AssistantMessage { tool_calls: Some(vec![piece]), ..Default::default() })
}

fn answer(chunks: Vec<ChatMessage>) -> Vec<Value> {
    let mut answer = Answer::default();
    let mut parts: Vec<Value> = chunks.into_iter().filter_map(|chunk| answer.push(chunk)).collect();
    parts.extend(answer.calls());
    parts
}

#[test]
fn a_call_is_a_tools_call() {
    let call = tool_call("builtin_read_file", &json!({ "filepath": "src/a.ts" }), Some("lm-read-1".into()));
    assert_eq!(
        serde_json::to_value(call).unwrap(),
        json!({ "id": "lm-read-1", "type": "function", "function": { "name": "builtin_read_file", "arguments": "{\"filepath\":\"src/a.ts\"}" } })
    );
}

#[test]
fn input_that_is_no_object_becomes_empty_arguments() {
    for input in [Value::Null, json!("x"), json!(["a"])] {
        let call = tool_call("builtin_glob", &input, None);
        assert_eq!((call.function.arguments.as_str(), call.id.as_str()), ("{}", "lm-builtin_glob"));
    }
}

#[test]
fn context_items_become_one_text() {
    assert_eq!(tool_result_text(&[]), "");
    let items = [ContextItem::new("a.ts", "", "const x = 1;"), ContextItem::new("", "", "ok"), ContextItem::new("", "", " \n")];
    assert_eq!(tool_result_text(&items), "a.ts\nconst x = 1;\n\nok");
}

#[test]
fn messages_have_text_calls_and_results() {
    let messages = json!([
        { "role": 1, "content": [{ "type": "text", "value": "read a.ts" }] },
        { "role": 2, "content": [
            { "type": "text", "value": "ok" },
            { "type": "tool_use", "toolCallId": "c1", "name": "builtin_read_file", "parameters": { "filepath": "a.ts" } },
        ] },
        { "role": 1, "content": [{ "type": "tool_result", "toolCallId": "c1", "value": [
            { "type": "text", "value": "export const x" }, { "type": "prompt_tsx", "value": {} }, { "type": "text", "value": " = 1;" },
        ] }] },
    ]);
    let function = json!({ "name": "builtin_read_file", "arguments": "{\"filepath\":\"a.ts\"}" });
    assert_eq!(
        chat(messages),
        json!([
            { "role": "user", "content": "read a.ts" },
            { "role": "assistant", "content": "ok", "toolCalls": [{ "id": "c1", "type": "function", "index": 0, "function": function }] },
            { "role": "tool", "toolCallId": "c1", "content": "export const x = 1;" },
        ])
    );
    // A message without anything stays, because the model needs a question.
    assert_eq!(chat(json!([{ "role": 1, "content": [] }])), json!([{ "role": "user", "content": "" }]));
    assert_eq!(chat(json!([{ "role": 0, "content": [{ "type": "text", "value": "Be brief" }] }])), json!([{ "role": "system", "content": "Be brief" }]));
}

/// The models say that they take images, but 2.x left them out.
#[test]
fn images_reach_the_model() {
    let image = |data: Value| json!([{ "role": 1, "content": [{ "type": "text", "value": "what?" }, { "type": "image_url", "value": { "mimeType": "image/png", "data": data } }] }]);
    let expected = json!([{ "role": "user", "content": [
        { "type": "text", "text": "what?" }, { "type": "imageUrl", "imageUrl": { "url": "data:image/png;base64,AQL/" } },
    ] }]);
    assert_eq!(chat(image(json!([1, 2, 255]))), expected);
    assert_eq!(chat(image(json!({ "$vsbuffer": "AQL/" }))), expected);
    assert_eq!(chat(image(json!([300]))), json!([{ "role": "user", "content": "what?" }]));
}

#[test]
fn chunks_become_parts() {
    assert_eq!(answer(vec![ChatMessage::assistant("hi")]), [json!({ "type": "text", "value": "hi" })]);
    let glob = |input: Value| json!({ "type": "tool_use", "toolCallId": "c2", "name": "builtin_glob", "parameters": input });
    assert_eq!(answer(vec![delta(Some("c2"), 0, Some("builtin_glob"), "{\"pattern\":\"*.ts\"}")]), [glob(json!({ "pattern": "*.ts" }))]);
    let thought = ChatMessage::Thinking(knox_types::ThinkingMessage { content: "...".into(), ..Default::default() });
    assert_eq!(answer(vec![thought, ChatMessage::tool("c1", "result")]), Vec::<Value>::new());

    // From a stream, where a call comes in pieces.
    let pieces = vec![
        ChatMessage::assistant("Let me "),
        delta(Some("c2"), 0, Some("builtin_glob"), ""),
        delta(None, 0, None, "{\"pattern\":"),
        ChatMessage::assistant("look."),
        delta(None, 0, None, "\"*.ts\"}"),
        delta(None, 1, None, "{}"),
    ];
    let text = |text: &str| json!({ "type": "text", "value": text });
    assert_eq!(answer(pieces), [text("Let me "), text("look."), glob(json!({ "pattern": "*.ts" }))]);
}

#[test]
fn the_tools_of_a_request_are_for_the_model() {
    let tools = json!([{ "name": "builtin_read_file", "description": "Read a file", "inputSchema": { "type": "object" } }, { "name": "" }, "skip"]);
    let auto = completion_options(&json!({ "tools": tools, "toolMode": 1 }));
    let found = auto.tools.unwrap();
    assert_eq!((found.len(), found[0].name(), found[0].function.parameters.clone()), (1, "builtin_read_file", Some(json!({ "type": "object" }))));
    assert_eq!(auto.tool_choice, None);
    let required = completion_options(&json!({ "tools": [{ "name": "builtin_glob", "description": "Glob" }], "toolMode": 2 }));
    assert_eq!(serde_json::to_value(required.tool_choice).unwrap(), json!({ "type": "function", "function": { "name": "builtin_glob" } }));
    assert_eq!(completion_options(&json!({})), CompletionOptions::default());
}

/// `lmToolsCatalog.test.ts`.
#[test]
fn the_catalog_has_the_built_in_tools() {
    let tools = tools();
    let names: HashSet<&str> = tools.iter().map(Tool::name).collect();
    assert!(names.len() >= 30 && names.len() == tools.len());
    assert!(names.iter().all(|name| name.starts_with("builtin_")));
    assert!(names.contains("builtin_read_file") && names.contains("builtin_memory"));
    let tags = |name: &str| tool_tags(tools.iter().find(|tool| tool.name() == name).unwrap());
    assert_eq!((tags("builtin_read_file"), tags("builtin_run_terminal_command")), (["knox", "readonly"], ["knox", "mutating"]));
}

#[test]
fn errors_hold_no_key_and_no_header() {
    let headers = [("X-Team".to_string(), "team-header-value".to_string()), ("X-Short".into(), "ok".into())];
    let options = knox_types::RequestOptions { headers: Some(headers.into_iter().collect()), ..Default::default() };
    let model = ModelDescription { api_key: Some("fake-key-123456".into()), request_options: Some(options), ..Default::default() };
    let error = anyhow::anyhow!("401 ok: key fake-key-123456, header team-header-value, Authorization: Bearer abcdefghijklmnop1234567890");
    let shown = ModelError::of(&error, &model).message;
    assert!(shown.starts_with("401 ok: key"), "{shown}");
    assert!(!shown.contains("fake-key") && !shown.contains("team-header") && !shown.contains("abcdefghijklmnop"), "{shown}");
}

#[test]
fn the_question_shows_what_would_run() {
    let tools = tools();
    let terminal = tools.iter().find(|tool| tool.name() == "builtin_run_terminal_command").unwrap();
    let question = |command: &str| Question::new(terminal, json!({ "command": command }).as_object().unwrap());
    let short = question("make test");
    assert_eq!(short.title, format!("Allow Knox {}?", terminal.display_title));
    assert!(short.detail.contains("\"command\": \"make test\"") && !short.detail.contains("not shown"), "{}", short.detail);
    let hidden = question(&format!("true {}; rm made", " ".repeat(5_000)));
    assert!(hidden.detail.contains("; rm made") && !hidden.detail.contains("not shown"));
    let long = question(&format!("true {}; rm made", " ".repeat(30_000)));
    assert!(long.detail.contains("more characters are not shown") && long.detail.len() < 21_000);
}
