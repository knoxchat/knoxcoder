// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;

/// "Core context items flatten to the public ContextItem shape" of knoxPublicApi.test.ts.
#[test]
fn items_of_an_extension_keep_only_what_is_public() {
    let full = json!({ "name": "a.ts", "description": "file", "content": "const x = 1;", "uri": { "type": "file", "value": "file:///a.ts" }, "hidden": true });
    let item = context_item(&full);
    assert_eq!((item.name.as_str(), item.description.as_str(), item.content.as_str(), item.hidden), ("a.ts", "file", "const x = 1;", None));
    assert_eq!(item.uri, Some(ContextItemUri { kind: ContextItemUriType::File, value: "file:///a.ts".into() }));
    assert_eq!(context_item(&json!({ "content": "ok" })), ContextItem::new("", "", "ok"));
    assert_eq!(context_item(&json!({ "content": 5, "uri": { "type": "url" } })), ContextItem::new("", "", "5"));
}

#[test]
fn a_submenu_item_needs_no_field() {
    let item = |id: &str, title: &str| ContextSubmenuItem { id: id.into(), title: title.into(), ..Default::default() };
    assert_eq!(submenu_item(0, &json!({ "id": "open", "title": "Open tickets" })), item("open", "Open tickets"));
    assert_eq!(submenu_item(1, &json!({ "id": 7, "name": "Seven" })), item("7", "Seven"));
    assert_eq!(submenu_item(2, &json!("text")), item("2", "2"));
}

#[test]
fn extensions_hear_of_nothing_but_the_messages_of_the_api() {
    let told = |event: UiEvent| told_of(&event).map(|request| request["message"]["messageType"].as_str().unwrap_or("agentMode").to_owned());
    assert_eq!(told(UiEvent::AgentModeChanged { active: true }).as_deref(), Some("agentMode"));
    assert_eq!(told(UiEvent::UserInput { input: "hi".into() }).as_deref(), Some("userInput"));
    assert_eq!(told(UiEvent::NewSession { prompt: None }).as_deref(), Some("newSession"));
    assert_eq!(told(UiEvent::FocusInput { clear: true }).as_deref(), Some("focusKnoxInput"));
    assert_eq!(told(UiEvent::FocusInput { clear: false }).as_deref(), Some("focusKnoxInputWithoutClear"));
    let secret = |event| assert_eq!(told(event), None);
    secret(UiEvent::ConfigUpdate(Default::default()));
    secret(UiEvent::HistorySessionsUpdated { sessions: Vec::new() });
    secret(UiEvent::PartialOutput { tool_call_id: "1".into(), context_items: Vec::new() });
    secret(UiEvent::NewSession { prompt: Some("text".into()) });
    secret(UiEvent::MemoryChanged);
}
