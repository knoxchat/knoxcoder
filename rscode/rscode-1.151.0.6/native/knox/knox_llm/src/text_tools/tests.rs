// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use serde_json::json;

/// Ids count up over the whole process, so tests compare them without the number.
fn without_sequence(value: impl serde::Serialize) -> Value {
    let text = serde_json::to_string(&value).unwrap();
    serde_json::from_str(&re!(r"call_text_\d+_").replace_all(&text, "call_text_#_")).unwrap()
}

fn as_json(extracted: Extracted) -> Value {
    json!({"content": extracted.content, "toolCalls": extracted.tool_calls, "rest": extracted.rest})
}

/// All inputs of the TypeScript tests, more dialects, and variants cut and spliced at random, with what the TypeScript
/// version made of them.
#[test]
fn markup_is_read_as_by_the_typescript_version() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../fixtures/text_tools.json")).unwrap();
    for case in cases {
        let text = case["text"].as_str().unwrap();
        assert_eq!(looks_like_tool_call(text), case["looks"].as_bool().unwrap(), "{text}");
        assert_eq!(without_sequence(as_json(extract(text, false))), case["strict"], "{text}");
        assert_eq!(without_sequence(as_json(extract(text, true))), case["loose"], "{text}");
        assert_eq!(strip_markup(text), case["stripped"], "{text}");
        let (content, tool_calls) = hydrate(text, Vec::new());
        assert_eq!(without_sequence(json!({"content": content, "toolCalls": tool_calls})), case["hydrated"], "{text}");
        assert_eq!(hold_back(text).1, case["hold"], "{text}");
        let mut parser = TextToolParser::default();
        let chunks = case["chunks"].as_array().unwrap().iter();
        let mut stream: Vec<ChatMessage> = chunks.flat_map(|chunk| parser.push(ChatMessage::assistant(chunk.as_str().unwrap()))).collect();
        stream.extend(parser.end());
        assert_eq!(without_sequence(stream), case["stream"], "{text}");
    }
}

fn arguments(call: &ToolCallDelta) -> Value {
    serde_json::from_str(call.function.as_ref().unwrap().arguments.as_deref().unwrap()).unwrap()
}

#[test]
fn a_leaked_edit_keeps_its_parameters_apart() {
    let text = "< | DSML |  calls>\n< | DSML |  invoke name=\"builtin_edit_file\">\n\
        < | DSML |  parameter name=\"old_string\" string=\"true\"> let mut a;< | DSML |  parameter name=\"new_string\" string=\"true\"> let a;\n</ | DSML |  calls>";
    let extracted = extract(text, true);
    assert_eq!((extracted.content.as_str(), extracted.rest.as_str(), extracted.tool_calls.len()), ("", "", 1));
    assert_eq!(arguments(&extracted.tool_calls[0]), json!({"old_string": " let mut a;", "new_string": " let a;\n"}));
}

#[test]
fn calls_of_the_stream_win_over_those_in_the_text() {
    let call = ToolCallDelta { id: Some("n1".into()), ..new_call("builtin_glob", 0, "{}".into()) };
    let nameless = ToolCallDelta::default();
    let text = "x <function=ls></function>";
    assert_eq!(hydrate(text, vec![nameless.clone(), call.clone()]), ("x".into(), vec![call]));
    assert_eq!(hydrate(text, vec![nameless]).1.len(), 1);
}

#[test]
fn a_stream_keeps_what_is_not_text() {
    let mut parser = TextToolParser::default();
    let reasoning = |content: &str| ChatMessage::Assistant(AssistantMessage { content: content.into(), reasoning: Some("why".into()), ..Default::default() });
    assert_eq!(parser.push(reasoning("")), [reasoning("")]);
    assert_eq!(parser.push(reasoning("text")), [reasoning(""), ChatMessage::assistant("text")]);
    assert_eq!(parser.push(ChatMessage::assistant("")), []);
    // A held-back start is shown when something else follows, unless it is markup.
    assert_eq!(parser.push(ChatMessage::assistant("a <tool")), [ChatMessage::assistant("a ")]);
    let thinking = ChatMessage::Thinking(knox_types::ThinkingMessage::default());
    assert_eq!(parser.push(thinking.clone()), [ChatMessage::assistant("<tool"), thinking]);
    let native = with_calls(vec![new_call("builtin_glob", 0, "{}".into())]);
    parser.push(ChatMessage::assistant("b <tool_call>"));
    assert_eq!(parser.push(native.clone()), [native]);
    assert_eq!(parser.end(), []);
}
