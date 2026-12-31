// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the exports of `vscode.knox` do in a whole window (`knoxPublicApi.test.ts`, and what it left out).

use super::*;
use crate::editor::StartDiff;
use knox_types::protocol::core::{GetContextItems, LoadSubmenuItems};
use knox_types::{ContextItem, ContextItemUri, ContextItemUriType, ContextProviderDescription, DiffLine, DiffLineType, Position, Range, RangeInFile};

/// Every message of the page of 2.3.6 that was no function of the editor, and those that were.
const PAGE_MESSAGES: &str = include_str!("../../../../knox_types/src/requests-2.3.6.txt");
const EDITOR_MESSAGES: [&str; 52] = [
    "getIdeInfo",
    "getWorkspaceDirs",
    "writeFile",
    "showVirtualFile",
    "openFile",
    "openGitChange",
    "showStagedDiff",
    "runCommand",
    "getSearchResults",
    "subprocess",
    "saveFile",
    "fileExists",
    "readFile",
    "diffLine",
    "getProblems",
    "getOpenFiles",
    "getCurrentFile",
    "getPinnedFiles",
    "showLines",
    "readRangeInFile",
    "getDiff",
    "getGitChangedFiles",
    "getTerminalContents",
    "getDebugLocals",
    "getTopLevelCallStackSources",
    "getAvailableThreads",
    "debugControl",
    "recipeControl",
    "getUniqueId",
    "getTags",
    "readSecrets",
    "writeSecrets",
    "getIdeSettings",
    "getBranch",
    "getRepoName",
    "showToast",
    "getGitRootPath",
    "listDir",
    "getFileStats",
    "gotoDefinition",
    "findReferences",
    "getHover",
    "getDocumentSymbols",
    "getWorkspaceSymbols",
    "gotoImplementation",
    "prepareCallHierarchy",
    "getIncomingCalls",
    "getOutgoingCalls",
    "oauth/anything",
    "somethingElse",
    "",
    " showFile",
];
const TAKEN: [&str; 19] = [
    "showFile",
    "openFile",
    "showLines",
    "openUrl",
    "openGitChange",
    "showStagedDiff",
    "focusEditor",
    "insertAtCursor",
    "copyText",
    "acceptDiff",
    "rejectDiff",
    "batch/acceptAll",
    "batch/rejectAll",
    "batch/acceptSelected",
    "batch/rejectSelected",
    "batch/getPendingFiles",
    "edit/exit",
    "reloadWindow",
    "toggleDevTools",
];

fn told(world: &World) -> Vec<Value> {
    std::mem::take(&mut *world.editor.told_extensions.lock().unwrap())
}

/// Sends a message as an extension, and gives the `data` of the answer.
async fn send(world: &World, kind: &str, data: Value) -> Value {
    told(world);
    world.window.handle_gui_message(&json!({ "messageType": kind, "messageId": "m1", "data": data })).await.unwrap();
    let mut told = told(world);
    assert_eq!(told.len(), 1, "{kind}: {told:?}");
    assert_eq!((&told[0]["kind"], &told[0]["message"]["messageType"], &told[0]["message"]["messageId"]), (&json!("message"), &json!(kind), &json!("m1")));
    told[0]["message"]["data"].take()
}

fn done() -> Value {
    json!({ "done": true, "status": "success" })
}

/// Tools, config, models, accounts, sessions, memory, checkpoints, the Department and what files hold.
#[tokio::test]
async fn every_other_message_of_the_page_is_refused() {
    let world = World::new(Vec::new()).await;
    let config = fs::read_to_string(world.home.path().join("config.yaml")).unwrap();
    let all: BTreeSet<&str> = PAGE_MESSAGES.lines().chain(EDITOR_MESSAGES).collect();
    assert!(TAKEN.iter().all(|kind| all.contains(kind)));
    let refused: Vec<&str> = all.into_iter().filter(|kind| !TAKEN.contains(kind)).collect();
    for kind in ["tools/call", "config/addModel", "llm/streamChat", "knoxchat/oauth/start", "history/load", "brain/export", "restoreCheckpoint", "org/run"] {
        assert!(refused.contains(&kind), "{kind}");
    }
    let commands = world.editor.commands.lock().unwrap().len();
    told(&world);
    for kind in refused {
        let data = json!({ "toolCall": { "function": { "name": "builtin_run_terminal_command", "arguments": "{\"command\":\"touch made\"}" } }, "id": "1", "command": "touch made" });
        let error = world.window.handle_gui_message(&json!({ "messageType": kind, "messageId": "m1", "data": data })).await.unwrap_err();
        assert_eq!(error.to_string(), format!("Knox does not take the message \"{kind}\" from an extension"));
    }
    assert_eq!((told(&world), world.editor.commands.lock().unwrap().len()), (Vec::new(), commands));
    assert!(!world.dir.path().join("made").exists());
    assert_eq!(fs::read_to_string(world.home.path().join("config.yaml")).unwrap(), config);
}

/// As 2.x: nothing listens for them on this side.
#[tokio::test]
async fn messages_to_the_page_do_nothing() {
    let world = World::new(Vec::new()).await;
    told(&world);
    world.events.lock().unwrap().clear();
    for kind in ["userInput", "newSession", "focusKnoxInput", "focusKnoxInputWithoutClear"] {
        world.window.handle_gui_message(&json!({ "messageType": kind, "messageId": "m1", "data": { "input": "do it" } })).await.unwrap();
    }
    assert_eq!(
        (told(&world), world.count(|event| matches!(event, UiEvent::UserInput { .. } | UiEvent::NewSession { .. } | UiEvent::FocusInput { .. }))),
        (Vec::new(), 0)
    );
    for broken in [json!(null), json!("tools/call"), json!({ "messageType": "copyText", "data": { "text": "x" } }), json!({ "messageId": "m1" })] {
        world.window.handle_gui_message(&broken).await.unwrap_err();
    }
    assert_eq!(*world.editor.clipboard.lock().unwrap(), "");
}

#[tokio::test]
async fn messages_about_the_editor_are_done_and_answered() {
    let world = World::new(Vec::new()).await;
    let commands = || std::mem::take(&mut *world.editor.commands.lock().unwrap());
    assert_eq!(send(&world, "showFile", json!({ "filepath": "/w/a b.rs" })).await, done());
    assert_eq!(world.editor.shown.lock().unwrap().pop().unwrap().uri, "file:///w/a%20b.rs");
    assert_eq!(send(&world, "openFile", json!({ "path": "file:///w/c.rs" })).await, done());
    assert_eq!(world.editor.shown.lock().unwrap().pop().unwrap().uri, "file:///w/c.rs");
    assert_eq!(send(&world, "showLines", json!({ "filepath": "/w/c.rs", "startLine": 2, "endLine": 4 })).await, done());
    assert_eq!(world.editor.shown.lock().unwrap().pop().unwrap().selection.unwrap().end.line, 4);
    assert_eq!(send(&world, "openUrl", json!("https://example.test/")).await, done());
    assert_eq!(*world.editor.opened.lock().unwrap(), ["https://example.test/"]);
    assert_eq!(send(&world, "insertAtCursor", json!({ "text": "let x;" })).await, done());
    assert_eq!(*world.editor.inserted.lock().unwrap(), ["let x;"]);
    assert_eq!(send(&world, "copyText", json!({ "text": "copied" })).await, done());
    assert_eq!(*world.editor.clipboard.lock().unwrap(), "copied");

    commands();
    for (kind, data, command) in [
        ("focusEditor", Value::Null, "workbench.action.focusActiveEditorGroup"),
        ("reloadWindow", Value::Null, "workbench.action.reloadWindow"),
        ("toggleDevTools", Value::Null, "knoxchat.viewLogs"),
        ("openGitChange", json!({ "uri": "file:///w/c.rs" }), "git.openChange"),
        ("acceptDiff", json!({ "filepath": "/w/c.rs", "streamId": "s" }), "knoxchat.acceptDiff"),
        ("rejectDiff", json!({ "filepath": "/w/c.rs" }), "knoxchat.rejectDiff"),
        ("edit/exit", json!({ "shouldFocusEditor": true }), "workbench.action.focusActiveEditorGroup"),
    ] {
        assert_eq!(send(&world, kind, data).await, done(), "{kind}");
        assert_eq!(commands().iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), [command], "{kind}");
    }
    assert_eq!(send(&world, "showStagedDiff", json!({ "fileUri": "file:///w/c.rs", "before": "a", "after": "b" })).await, done());

    // What is missing or fails is told under the same id, as 2.x did.
    let failed = send(&world, "copyText", json!({})).await;
    assert_eq!(failed, json!({ "done": true, "status": "error", "error": "The message \"copyText\" has no \"text\"" }));
}

#[tokio::test]
async fn changes_in_the_text_are_settled_by_message() {
    let world = World::new(Vec::new()).await;
    for file in ["file:///w/a.rs", "file:///w/b.rs"] {
        world.editor.documents.lock().unwrap().insert(file.into(), "old\n".into());
        let id = world.editor.start_diff(StartDiff { uri: file.into(), ..Default::default() }).await.unwrap().unwrap().id;
        let line = |kind, line: &str| DiffLine { kind, line: line.into() };
        world.editor.push_diff_lines(id, vec![line(DiffLineType::Old, "old"), line(DiffLineType::New, "new")]).await.unwrap();
        world.editor.finish_diff(id).await.unwrap();
    }
    let pending = send(&world, "batch/getPendingFiles", Value::Null).await;
    assert_eq!(pending["content"].as_array().map(Vec::len), Some(2), "{pending}");
    let count = |answer: &Value| (answer["content"]["totalFiles"].clone(), answer["status"].clone());
    let one = send(&world, "batch/acceptSelected", json!({ "fileUris": ["file:///w/a.rs"] })).await;
    assert_eq!(count(&one), (json!(1), json!("success")), "{one}");
    let none = send(&world, "batch/rejectSelected", json!({})).await;
    assert_eq!(count(&none), (json!(0), json!("success")));
    let rest = send(&world, "batch/rejectAll", Value::Null).await;
    assert_eq!(count(&rest), (json!(1), json!("success")), "{rest}");
    assert_eq!(count(&send(&world, "batch/acceptAll", Value::Null).await), (json!(0), json!("success")));
}

/// "openChat without a prompt only focuses; prompt submits userInput" of knoxPublicApi.test.ts, and what extensions hear of it.
#[tokio::test]
async fn the_chat_opens_and_a_prompt_is_sent() {
    let world = World::new(Vec::new()).await;
    let heard = async |id: &str, args: Vec<Value>| {
        told(&world);
        world.window.run(id, args).await;
        told(&world)
            .iter()
            .map(|request| (request["message"]["messageType"].as_str().unwrap().to_owned(), request["message"]["data"].clone()))
            .collect::<Vec<_>>()
    };
    for options in [Value::Null, json!({}), json!({ "prompt": "   " })] {
        assert_eq!(heard("knox.openChat", vec![options]).await, [("focusKnoxInputWithoutClear".into(), Value::Null)]);
    }
    assert_eq!(heard("knox.openChat", vec![json!({ "prompt": " explain this " })]).await, [("userInput".into(), json!({ "input": "explain this" }))]);
    assert_eq!(heard("knox.newSession", Vec::new()).await, [("newSession".into(), Value::Null)]);
}

#[tokio::test]
async fn extensions_hear_of_the_agent_mode() {
    let world = World::new(Vec::new()).await;
    assert!(!world.window.agent_mode_is_on());
    told(&world);
    world.window.run("knox.toggleAgentMode", Vec::new()).await;
    assert!(world.window.agent_mode_is_on());
    assert_eq!(told(&world), [json!({ "kind": "agentMode", "active": true })]);
}

/// "custom context providers wrap into a host IContextProvider" of knoxPublicApi.test.ts, through the requests of the chat.
#[tokio::test]
async fn an_extension_adds_a_context_provider() {
    let world = World::new(Vec::new()).await;
    let answers = |kind, answer| drop(world.editor.extension_answers.lock().unwrap().insert(kind, answer));
    let offered = async || {
        let loaded = world.window.config.load().await;
        let providers = &loaded.config.as_ref().unwrap().settings.context_providers;
        providers.iter().map(|provider: &ContextProviderDescription| (provider.title.clone(), provider.display_title.clone())).collect::<Vec<_>>()
    };
    let before = offered().await;
    world.window.add_context_provider(&json!({ "provider": 0, "title": "tickets", "displayTitle": "Tickets" })).await.unwrap();
    world.window.add_context_provider(&json!({ "provider": 1, "title": "handbook" })).await.unwrap();
    let added = [("tickets".into(), "Tickets".into()), ("handbook".into(), "handbook".into())];
    assert_eq!(offered().await[before.len()..], added);
    for taken in [json!({ "provider": 2, "title": "tickets" }), json!({ "provider": 2, "title": "file" }), json!({ "provider": 2 }), json!({ "title": "x" })] {
        world.window.add_context_provider(&taken).await.unwrap_err();
    }

    let code = RangeInFile { filepath: "file:///w/a.rs".into(), range: Range { start: Position::default(), end: Position { line: 1, character: 0 } } };
    let ask = |name: &str| {
        let request = GetContextItems {
            name: name.into(),
            query: "login".into(),
            full_input: "fix @tickets".into(),
            selected_code: vec![code.clone()],
            selected_model_title: "fake".into(),
        };
        world.window.messenger.request(request)
    };
    answers("items", json!([{ "name": "T-1", "description": "login", "content": "fix login", "uri": { "type": "url", "value": "https://example.test/T-1" } }]));
    told(&world);
    let items = ask("tickets").await.unwrap();
    assert_eq!(items[0].id.as_ref().unwrap().provider_title, "tickets");
    let uri = Some(ContextItemUri { kind: ContextItemUriType::Url, value: "https://example.test/T-1".into() });
    assert_eq!([ContextItem { id: None, ..items[0].clone() }], [ContextItem { uri, ..ContextItem::new("T-1", "login", "fix login") }]);
    // No config, no model.
    let extras = json!({ "fullInput": "fix @tickets", "selectedCode": [code] });
    assert_eq!(told(&world), [json!({ "kind": "items", "provider": 0, "query": "login", "extras": extras })]);

    let submenu = |title: &str| world.window.messenger.request(LoadSubmenuItems { title: title.into() });
    answers("submenu", json!([{ "id": "open", "title": "Open tickets" }]));
    assert_eq!(submenu("tickets").await.unwrap()[0].title, "Open tickets");
    answers("submenu", Value::Null);
    assert_eq!(submenu("handbook").await.unwrap(), []);

    // A failure is the user's to know, and the message goes without the items.
    world.editor.extension_answers.lock().unwrap().clear();
    assert_eq!(ask("tickets").await.unwrap(), []);
    assert!(world.editor.toasts.lock().unwrap().iter().any(|(_, text, _)| text.contains("tickets") && text.contains("The provider failed")));

    world.window.drop_context_providers().await;
    assert_eq!(offered().await, before);
    told(&world);
    assert_eq!((ask("tickets").await.unwrap(), told(&world)), (Vec::new(), Vec::new()));
}
