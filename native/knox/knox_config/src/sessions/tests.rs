// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use knox_types::{ChatMessage, ChatRole, ContextItem, MessageContent, ToolStatus};
use knox_util::testing::GlobalDir;
use serde_json::json;
use std::path::Path;

/// `~/.knoxcoder` as version 2.0.0-beta left it.
fn from_beta() -> GlobalDir {
    let global = GlobalDir::new();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sessions");
    fs::create_dir_all(global.path().join("sessions")).unwrap();
    for file in ["sess-a.json", "sess-b.json", "sessions.json"] {
        fs::copy(fixtures.join(file), global.path().join("sessions").join(file)).unwrap();
    }
    global
}

fn ids(request: HistoryList) -> Vec<String> {
    list(&request).into_iter().map(|session| session.session_id).collect()
}

fn everything() -> HistoryList {
    HistoryList::default()
}

fn files(global: &GlobalDir, part: &str) -> Vec<String> {
    let entries = fs::read_dir(global.path().join("sessions")).unwrap();
    entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).filter(|name| name.contains(part)).collect()
}

#[test]
fn a_change_leaves_other_sessions_alone() {
    let global = from_beta();
    assert_eq!(ids(everything()), ["sess-b", "sess-a"]);
    for dir in ["/work/app", "/work/app/", "file:///work/app"] {
        assert_eq!(ids(HistoryList { workspace_directory: Some(dir.into()), ..everything() }), ["sess-a"], "{dir}");
    }
    assert_eq!(ids(HistoryList { limit: Some(1), offset: Some(1), ..everything() }), ["sess-a"]);

    let mut session = load("sess-a");
    assert_eq!((session.title.as_str(), session.history.len()), ("Fix login", 2));
    session.title = "Fix login (renamed)".into();
    save(&session).unwrap();
    save(&Session { session_id: "sess-new".into(), title: "New".into(), workspace_directory: "/work/app".into(), ..Session::default() }).unwrap();
    assert_eq!(ids(everything()), ["sess-new", "sess-b", "sess-a"]);
    assert_eq!(list(&everything())[2].title, "Fix login (renamed)");

    delete("sess-b").unwrap();
    assert_eq!(ids(everything()), ["sess-new", "sess-a"]);
    assert!(delete("sess-b").unwrap_err().to_string().contains("sess-b.json"));
    // An entry of a very old version stays in the file.
    let text = fs::read_to_string(paths::sessions_list()).unwrap();
    assert!(text.starts_with("[\n  {\n    \"sessionId\": \"sess-a\",\n") && text.contains("\"session_id\": \"ancient\""), "{text}");
    assert_eq!((files(&global, ".tmp"), files(&global, ".lock")), (vec![], vec![]));
}

/// `tests/fixtures/sessions/saved-by-2.x.json` is `sess-a.json` after 2.x loaded and saved it.
#[test]
fn a_file_is_written_as_before_and_the_old_one_is_kept_once() {
    let global = from_beta();
    let file = global.path().join("sessions/sess-a.json");
    let before = fs::read_to_string(&file).unwrap();
    save(&load("sess-a")).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), include_str!("../../tests/fixtures/sessions/saved-by-2.x.json"));
    assert_eq!(fs::read_to_string(global.path().join("sessions/sess-a.json.v0.bak")).unwrap(), before);
    save(&load("sess-a")).unwrap();
    assert_eq!(files(&global, "sess-a.json.v"), ["sess-a.json.v0.bak"]);
}

#[test]
fn a_newer_file_loads_and_keeps_what_it_has() {
    let global = from_beta();
    let file = global.path().join("sessions/sess-a.json");
    let mut data: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    data["schemaVersion"] = 99.into();
    data["future"] = true.into();
    data["history"][0]["later"] = json!({ "a": 1 });
    data["history"].as_array_mut().unwrap().push(json!({ "message": { "role": "robot" } }));
    fs::write(&file, data.to_string()).unwrap();
    let session = load("sess-a");
    assert_eq!((session.title.as_str(), session.history.len()), ("Fix login", 2));
    save(&session).unwrap();
    assert_eq!(fs::read_to_string(global.path().join("sessions/sess-a.json.v99.bak")).unwrap(), data.to_string());
    let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!((&saved["schemaVersion"], &saved["future"], &saved["history"][0]["later"]["a"]), (&json!(1), &json!(true), &json!(1)));
}

#[test]
fn damaged_files_are_not_lost() {
    let global = from_beta();
    fs::write(global.path().join("sessions/sess-a.json"), "{ half").unwrap();
    let session = load("sess-a");
    assert_eq!((session.title.as_str(), session.history.len()), (new_title().as_str(), 0));
    save(&session).unwrap();
    assert_eq!(fs::read_to_string(global.path().join("sessions/sess-a.json.vunreadable.bak")).unwrap(), "{ half");

    fs::write(paths::sessions_list(), "[{ half").unwrap();
    assert_eq!(ids(everything()), [""; 0]);
    assert!(save(&session).unwrap_err().to_string().contains("JSON formatting error"));
    assert!(delete("sess-b").is_err());
    assert_eq!(fs::read_to_string(paths::sessions_list()).unwrap(), "[{ half");
    fs::write(paths::sessions_list(), "{}").unwrap();
    assert!(save(&session).unwrap_err().to_string().contains("Error: it is not a list"));
    fs::write(paths::sessions_list(), " \n").unwrap();
    save(&session).unwrap();
    assert_eq!(ids(everything()), ["sess-a"]);
}

#[test]
fn an_id_is_not_a_path() {
    let global = from_beta();
    fs::write(global.path().join("config.json"), "{}").unwrap();
    assert!(delete("../config").is_err() && save(&Session { session_id: "a/b".into(), ..Session::default() }).is_err());
    assert_eq!(load("../config").history, []);
    assert!(global.path().join("config.json").exists());
}

fn messages(history: &[(&str, Value)]) -> search::Messages {
    let history: Vec<Value> = history.iter().map(|(role, content)| json!({ "message": { "role": role, "content": content }, "contextItems": [] })).collect();
    serde_json::from_value(json!({ "history": history })).unwrap()
}

#[test]
fn a_match_is_shown_with_what_is_around_it() {
    let long = format!("{}\nThe Needle is here\n{}", "a".repeat(100), "b".repeat(100));
    let found = messages(&[("user", json!("hello")), ("assistant", json!(long))]).find("needle").unwrap();
    assert_eq!(found, format!("…{} The Needle is here {}…", "a".repeat(43), "b".repeat(39)));
    let parts = json!([{ "type": "imageUrl" }, { "type": "text", "text": "find me" }]);
    assert_eq!(messages(&[("system", json!(null)), ("user", parts)]).find("find").as_deref(), Some("find me"));
    assert_eq!(messages(&[("tool", json!("secret dump"))]).find("secret"), None);
}

#[test]
fn sessions_are_searched_from_new_to_old() {
    let global = from_beta();
    fs::write(global.path().join("sessions/sess-b.json"), "damaged").unwrap();
    for id in ["one", "two", "three"] {
        save(&Session { session_id: id.into(), history: vec![ChatHistoryItem::new(ChatMessage::user("a Needle"))], ..Session::default() }).unwrap();
    }
    let find = |query: &str, limit| search(&HistorySearch { query: query.into(), limit, ..HistorySearch::default() });
    assert_eq!(find(" needle ", None).len(), 3);
    assert_eq!(find("needle", Some(2)).len(), 2);
    assert_eq!(find("n", None), []);
    assert_eq!(find("hello from", None), [SessionSearchHit { session_id: "sess-a".into(), snippet: "hello from sess-a".into() }]);
}

#[test]
fn a_huge_session_is_shortened_from_its_start() {
    let big = |c: &str| ChatHistoryItem::new(ChatMessage::tool("id", c.repeat(50_000)));
    let session = Session { session_id: "s".into(), history: vec![big("x"), big("y"), big("z")], ..Session::default() };
    let whole: Session = serde_json::from_str(&to_text(&session, 200_000).unwrap()).unwrap();
    assert_eq!(whole.history, session.history);
    let short: Session = serde_json::from_str(&to_text(&session, 110_000).unwrap()).unwrap();
    let ChatMessage::Tool(first) = &short.history[0].message else { panic!() };
    let expected = format!("{0}\n[… truncated to keep the saved session small …]\n{0}", "x".repeat(2000));
    assert_eq!(first.content, expected);
    assert_eq!(short.history[1..], session.history[1..]);
}

fn answered(id: &str, output: &str) -> ChatHistoryItem {
    let item = json!({
        "message": { "role": "tool", "content": output, "toolCallId": id },
        "contextItems": [{ "name": "Terminal", "description": "out", "content": output }],
        "promptLogs": [{ "modelTitle": "m", "completionOptions": {}, "prompt": "P", "completion": "C" }],
        "toolCallState": {
            "toolCallId": id,
            "toolCall": { "id": id, "type": "function", "function": { "name": "t", "arguments": "{}" } },
            "status": "done",
            "parsedArgs": {},
            "output": [{ "name": "Terminal", "description": "out", "content": output }]
        }
    });
    serde_json::from_value(item).unwrap()
}

#[test]
fn the_ui_gets_a_smaller_session() {
    let output = format!("first line\n{}\nlast", "z".repeat(31_990));
    let session = for_ui(Session { history: vec![answered("c1", &output)], ..Session::default() });
    let item = &session.history[0];
    assert_eq!((&item.prompt_logs, &item.tool_call_state.as_ref().unwrap().output), (&None, &None));
    assert_eq!(item.message, ChatMessage::tool("c1", output.as_str()));
    let shown = &item.context_items[0];
    assert_eq!((shown.content.as_str(), shown.description.as_str()), (&output[11..], "out (truncated 32006 chars)"));
    assert_eq!(session.gui_hydrate_slimmed, Some(true));

    // No message has the output of this call yet, so its state keeps the end of it.
    let mut open = answered("c2", &"y".repeat(40_000));
    open.message = ChatMessage::assistant("");
    open.context_items = vec![ContextItem::new("a", "b", "c")];
    let session = for_ui(Session { history: vec![open], ..Session::default() });
    let state = session.history[0].tool_call_state.as_ref().unwrap();
    assert_eq!((state.status, state.output.as_ref().unwrap()[0].content.len()), (ToolStatus::Done, 32_000));

    let small = Session { history: vec![ChatHistoryItem::new(ChatMessage::user("hi"))], ..Session::default() };
    assert_eq!(for_ui(small.clone()), small);
    let huge = Session { history: vec![ChatHistoryItem::new(ChatMessage::user("h".repeat(8_000_001)))], ..Session::default() };
    assert_eq!(for_ui(huge).gui_hydrate_slimmed, Some(true));
}

#[test]
fn transcripts() {
    let shared = "### [Knox](https://knoxos.com) Session Transcript\r\n Exported: 1/1/2026\n\n#### _User_\n\n> add a retry\n> to fetch\n\n#### _Assistant_\n\n> Done:\n> ```ts\n> #### _User_\n> ```";
    let parsed = transcript::parse(shared).unwrap();
    let expected = [(ChatRole::User, "add a retry\nto fetch".to_string()), (ChatRole::Assistant, "Done:\n```ts\n#### _User_\n```".to_string())];
    assert_eq!((parsed.messages.as_slice(), parsed.title.as_str(), parsed.is_cut), (&expected[..], "Imported: add a retry to fetch", false));
    let plain = transcript::parse("## User\nhi\n## AI:\n\n## Assistant\nhello").unwrap().into_session("/w");
    let texts: Vec<_> = plain.history.iter().map(|item| item.message.clone()).collect();
    assert_eq!((texts, plain.workspace_directory.as_str()), (vec![ChatMessage::user("hi"), ChatMessage::assistant("hello")], "/w"));

    assert_eq!(transcript::parse("just notes"), None);
    assert_eq!(transcript::parse(&"x".repeat(5 * 1024 * 1024 + 1)), None);
    let long = transcript::parse(&"## User\nhi\n".repeat(2001)).unwrap();
    assert_eq!((long.messages.len(), long.is_cut), (2000, true));

    let key = ["AKIA", "ABCDEFGHIJKLMNOP"].concat();
    let secret = transcript::parse(&format!("#### _User_\n\nmy key {key}")).unwrap().into_session("/w");
    let ChatMessage::User { content: MessageContent::Text(text) } = &secret.history[0].message else { panic!() };
    assert!(!text.contains(&key) && !secret.title.contains(&key), "{text}");
}
