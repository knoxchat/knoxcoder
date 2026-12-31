// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The composer, its queue and Edit mode.

use knox_types::RangeInFileWithContents;
use knox_types::protocol::events::{ApplyState, EditStatus};

use super::*;
use crate::input::commands::{with_builtin_commands, with_default_providers};
use crate::input::{Block, Caret, Doc, ItemKind};
use crate::persist::keys;
use crate::state::{ChatMode, CodeToEdit, PickerKind, Target};

fn code(start: u32, end: u32) -> RangeInFileWithContents {
    let range = json!({ "start": { "line": start, "character": 0 }, "end": { "line": end, "character": 12 } });
    serde_json::from_value(json!({ "filepath": "file:///src/a.ts", "contents": "const x = 1;", "range": range })).unwrap()
}

fn mode(view: &Controller) -> ChatMode {
    view.chat(|chat| chat.mode)
}

fn session_reply() -> Value {
    let history = json!([{ "message": { "role": "user", "content": "hi" }, "contextItems": [] }]);
    json!({ "sessionId": "last", "title": "Last", "workspaceDirectory": "", "history": history })
}

fn typed(view: &Controller) -> String {
    view.store.read(|state| state.composer.doc.to_text())
}

/// KN-346.
#[tokio::test(start_paused = true)]
async fn edit_mode() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.show("prev", "", vec![user("u1", "hello")]);
    window.send(&UiEvent::FocusEdit { clear: true });
    settle().await;
    view.store.read(|state| {
        assert_eq!((state.chat.mode, state.edit.status), (ChatMode::Edit, EditStatus::NotStarted));
        assert!(state.composer.focused && state.chat.history.is_empty() && state.chat.session_id != "prev");
    });
    assert_eq!(window.sent("history/save")[0]["session"]["sessionId"], "prev");
    for _ in 0..2 {
        window.send(&UiEvent::EditCode(code(0, 0)));
    }
    assert_eq!(view.store.read(|state| state.edit.code.iter().map(|code| code.filepath.clone()).collect::<Vec<_>>()), ["file:///src/a.ts"]);

    window.forget_sent();
    window.send(&UiEvent::ExitEdit);
    settle().await;
    assert_eq!((mode(&view), view.store.read(|state| state.edit.code.len())), (ChatMode::Agent, 0));
    assert_eq!((window.sent("edit/exit").len(), window.sent("rejectDiff").len()), (1, 1));
}

/// NP-02.
#[tokio::test(start_paused = true)]
async fn a_new_session_leaves_edit_mode() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    window.reply("history/list", json!([{ "sessionId": "last", "title": "Last", "dateCreated": "1", "workspaceDirectory": "" }]));
    window.reply("history/load", session_reply());
    window.send(&UiEvent::FocusEdit { clear: true });
    window.send(&UiEvent::EditCode(code(0, 0)));
    window.forget_sent();
    window.send(&UiEvent::NewSession { prompt: None });
    settle().await;
    assert_eq!((mode(&view), view.store.read(|state| state.edit.code.len())), (ChatMode::Agent, 0));
    assert_eq!((window.sent("edit/exit").len(), window.sent("rejectDiff").len()), (1, 1));
    assert!(view.contents().is_empty() && view.chat(|chat| chat.session_id != "last"), "the last session stays closed");
}

/// I-08.
#[tokio::test(start_paused = true)]
async fn leaving_edit_mode_opens_the_newest_session() {
    let window = Window::new("file:///repo");
    let view = window.chat().await;
    let edit = async |view: &Arc<Controller>| {
        view.show("edit-session", "", vec![user("e", "edit this")]);
        view.store.update(|state| state.chat.mode = ChatMode::Edit);
        view.exit_edit_mode(true).await;
        (mode(view), view.chat(|chat| chat.session_id.clone()), view.contents().len())
    };
    let (mode, id, count) = edit(&view).await;
    assert!(mode == ChatMode::Agent && id != "edit-session" && count == 0, "there is none");
    window.reply("history/list", json!([{ "sessionId": "last", "title": "Last", "dateCreated": "1", "workspaceDirectory": "" }]));
    window.reply("history/load", session_reply());
    assert_eq!(edit(&view).await, (ChatMode::Agent, "last".into(), 1));
}

#[tokio::test(start_paused = true)]
async fn an_edit_of_one_range_goes_to_the_editor() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    window.send(&UiEvent::EditCode(code(0, 0)));
    view.store.update(|state| state.models.selected = Some("GPT-4o".into()));
    view.say("rename x to y").await;
    let sent = window.sent("edit/sendPrompt").remove(0);
    assert_eq!((&sent["prompt"], &sent["range"]["filepath"]), (&json!("rename x to y"), &json!("file:///src/a.ts")));
    assert_eq!(sent["selectedModelTitle"], "GPT-4o");
    assert_eq!(view.store.read(|state| state.edit.status), EditStatus::Streaming);
    for name in ["llm/streamChat", "knox/runChatTurn", "context/getAutoContext"] {
        assert!(window.sent(name).is_empty(), "{name}");
    }
    assert_eq!((typed(&view), view.contents().len()), (String::new(), 0));
}

/// KN-350, A-26.
#[tokio::test(start_paused = true)]
async fn switching_modes() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let agent = |window: &Window| window.sent("setAgentMode").iter().map(|sent| sent["active"] == true).collect::<Vec<_>>();
    view.store.update(|state| state.chat.is_streaming = true);
    view.set_mode(ChatMode::Edit).await;
    assert_eq!(mode(&view), ChatMode::Agent, "not while a reply streams");

    view.show("old", "", vec![user("u", "hi")]);
    view.store.update(|state| state.chat.is_streaming = false);
    window.forget_sent();
    view.set_mode(ChatMode::Edit).await;
    settle().await;
    assert!(mode(&view) == ChatMode::Edit && view.contents().is_empty() && view.chat(|chat| chat.session_id != "old"));
    assert_eq!(window.sent("history/save")[0]["session"]["sessionId"], "old");
    assert!(window.sent("chatDescriber/describe").is_empty());
    assert_eq!(agent(&window).last(), Some(&false));

    // The host turns Agent on, never off.
    window.send(&UiEvent::AgentModeChanged { active: false });
    settle().await;
    assert_eq!(mode(&view), ChatMode::Edit);
    window.forget_sent();
    view.exit_edit_mode(false).await;
    settle().await;
    assert_eq!((mode(&view), agent(&window)), (ChatMode::Agent, vec![true]));
    window.forget_sent();
    view.set_mode(ChatMode::Agent).await;
    settle().await;
    assert!(agent(&window).is_empty());
}

/// NP-22.
#[tokio::test(start_paused = true)]
async fn an_editor_keeps_the_focus_for_two_seconds() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    window.send(&UiEvent::FocusEdit { clear: false });
    settle().await;
    assert_eq!(view.store.read(|state| (state.chat.mode, state.composer.focused)), (ChatMode::Edit, false));
    wait(2100).await;
    assert!(view.store.read(|state| state.composer.focused));
}

/// NP-06.
#[tokio::test(start_paused = true)]
async fn selected_code() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    for (start, end) in [(0, 2), (5, 8), (5, 8)] {
        window.send(&UiEvent::HighlightedCode { range: code(start, end), prompt: None, should_run: false });
    }
    let names: Vec<_> = view.store.read(|state| {
        let name = |block: &Block| if let Block::CodeBlock(block) = block { block.item_name.clone() } else { None };
        state.composer.doc.iter().filter_map(name).collect()
    });
    assert_eq!(names, ["a.ts (1-3)", "a.ts (6-9)"]);
}

/// KN-354.
#[tokio::test(start_paused = true)]
async fn images_from_the_host() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.store.update(|state| state.composer.focused = false);
    for name in ["screenshot.png", "image"] {
        window.send(&UiEvent::AddImage { image_url: "data:image/png;base64,QQ==".into(), name: name.into() });
    }
    view.store.read(|state| {
        let names: Vec<_> = state.composer.images.iter().map(|image| image.name.as_str()).collect();
        assert_eq!((names, state.composer.focused), (vec!["screenshot.png", "image"], true));
    });
}

/// K-042.
#[tokio::test(start_paused = true)]
async fn a_message_waits_while_a_turn_runs() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.show("q-1", "", vec![user("u", "first")]);
    view.store.update(|state| state.chat.is_streaming = true);
    for text in ["and then fix the tests", "   "] {
        view.say(text).await;
    }
    let queue = |view: &Controller| view.chat(|chat| chat.queue.iter().map(|message| (message.session_id.clone(), message.text.clone())).collect::<Vec<_>>());
    assert_eq!((queue(&view), view.contents()), (vec![("q-1".into(), "and then fix the tests".into())], vec!["first".into()]));
    assert!(window.stored(Scope::Workspace, keys::QUEUE).unwrap().contains("fix the tests"));

    let again = window.chat().await;
    assert_eq!((queue(&again).len(), again.chat(|chat| chat.is_streaming)), (1, false), "it is not sent by itself");
    let id = again.chat(|chat| chat.queue[0].id.clone());
    again.remove_queued(&id);
    settle().await;
    assert_eq!(window.stored(Scope::Workspace, keys::QUEUE), None);
}

/// I-01.
#[tokio::test(start_paused = true)]
async fn inputs_come_back_in_a_new_window() {
    let window = Window::new("file:///w");
    window.chat().await.say("remember me").await;
    let view = window.chat().await;
    view.recall_input(true);
    assert_eq!(typed(&view), "remember me");
    view.store.update(|state| (state.composer.doc, state.chat.mode) = (Doc::default(), ChatMode::Edit));
    view.recall_input(true);
    assert_eq!(typed(&view), "", "Edit mode has its own");
}

async fn type_in(view: &Arc<Controller>, text: &str) -> Vec<(Option<ItemKind>, String)> {
    let doc = Doc::from_text(text);
    let caret = doc.end();
    view.on_input(Target::Composer, doc, Some(caret));
    settle().await;
    view.store.read(|state| state.composer.picker.iter().flat_map(|picker| &picker.items).map(|item| (item.kind.clone(), item.id.clone())).collect())
}

/// KN-374.
#[tokio::test(start_paused = true)]
async fn mentions_and_commands_are_offered() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let providers = |items: Vec<(Option<ItemKind>, String)>| {
        items.into_iter().filter(|(kind, _)| *kind == Some(ItemKind::ContextProvider)).map(|(_, id)| id).collect::<Vec<_>>()
    };
    let names: Vec<_> = with_default_providers(&[]).into_iter().map(|provider| provider.title).collect();
    assert_eq!(providers(type_in(&view, "@").await), names);
    assert_eq!(view.store.read(|state| state.composer.picker.as_ref().map(|picker| picker.kind)), Some(PickerKind::Mention));
    view.close_picker();
    view.store.update(|state| state.chat.mode = ChatMode::Edit);
    let edit = providers(type_in(&view, "@").await);
    assert!(["file", "problems", "terminal", "memory"].iter().all(|name| edit.contains(&name.to_string())), "{edit:?}");
    assert!(!edit.contains(&"diff".into()) && !edit.contains(&"repo-map".into()));
    view.close_picker();
    view.store.update(|state| state.chat.mode = ChatMode::Agent);

    let commands = |items: Vec<(Option<ItemKind>, String)>| {
        items.into_iter().filter(|(kind, _)| *kind == Some(ItemKind::SlashCommand)).map(|(_, id)| id).collect::<Vec<_>>()
    };
    let builtin: Vec<_> = with_builtin_commands(&[]).iter().map(|command| format!("/{}", command.name)).collect();
    assert_eq!(commands(type_in(&view, "/").await), builtin);
    view.close_picker();
    view.use_config(json!({ "slashCommands": [{ "name": "ship", "description": "Ship it", "prompt": "Ship {{{ input }}}" }] }));
    let all = commands(type_in(&view, "/").await);
    assert!(all.contains(&"/ship".into()) && all.contains(&"/commit".into()));
    view.close_picker();
    assert!(commands(type_in(&view, "/shi").await).contains(&"/ship".into()));
}

#[tokio::test(start_paused = true)]
async fn providers_of_the_configuration_come_after_the_defaults() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.use_config(json!({
        "contextProviders": [{ "title": "clipboard", "displayTitle": "Clipboard", "description": "", "type": "normal" }],
        "slashCommands": [{ "name": "ship", "description": "Ship", "prompt": "go" }],
    }));
    view.store.read(|state| {
        let titles: Vec<_> = state.settings.context_providers.iter().map(|provider| provider.title.as_str()).collect();
        assert_eq!(titles, ["file", "diff", "problems", "repo-map", "terminal", "memory", "recipe", "clipboard"]);
        assert!(["ship", "autonomous"].iter().all(|name| state.settings.slash_commands.iter().any(|command| command.name == *name)));
    });
    view.mention_file("/tmp/app.ts");
    view.mention_file("file:///tmp/a%20b.ts");
    let text = typed(&view);
    assert!(text.contains("@app.ts") && text.contains("@a b.ts"), "{text}");
}

/// KN-377.
#[tokio::test(start_paused = true)]
async fn finding_text_and_accepting_all() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let mut answer = reply("a1", "ok");
    answer.context_items = vec![crate::state::AttachedContext { name: "auth.ts".into(), content: "httpOnly cookie".into(), ..Default::default() }];
    view.show("s1", "", vec![user("u1", "ship auth"), answer]);
    let find = || view.chat(|chat| (chat.find.open, chat.find.matches.clone(), chat.find.current));
    view.update_find(|find| find.open = true);
    view.update_find(|find| find.query = "httpOnly".into());
    view.step_find(true);
    assert_eq!(find(), (true, vec![1], 0));
    view.update_find(|find| find.open = false);
    assert!(!find().0);

    let error = json!({ "fatal": true, "message": "bad yaml" });
    window.send(&UiEvent::ConfigUpdate(Box::new(serde_json::from_value(profile(json!({}), json!([error]))).unwrap())));
    assert!(view.store.read(|state| state.settings.is_fatal()));

    let apply = |id: &str, file: &str, status: &str| ApplyState {
        stream_id: id.into(),
        filepath: Some(file.into()),
        status: Some(status.into()),
        ..Default::default()
    };
    view.store.update(|state| {
        state.chat.mode = ChatMode::Edit;
        state.edit.code = vec![CodeToEdit::from(code(0, 1))];
        state.chat.apply_states = vec![apply("diff-1", "src/a.ts", "done"), apply("diff-2", "src/b.ts", "streaming")];
    });
    view.accept_all();
    settle().await;
    let accepted: Vec<_> = window.sent("acceptDiff").iter().map(|sent| sent["streamId"].clone()).collect();
    assert_eq!((accepted, mode(&view), window.sent("edit/exit").len()), (vec![json!("diff-1")], ChatMode::Agent, 1));
}

fn row(id: &str, title: &str) -> Value {
    json!({ "id": id, "title": title, "description": "", "icon": "file" })
}

fn rows(view: &Controller) -> Vec<crate::input::mentions::SuggestItem> {
    view.store.read(|state| state.composer.picker.as_ref().map(|picker| picker.items.clone()).unwrap_or_default())
}

fn choose(view: &Arc<Controller>, id: &str) {
    let item = rows(view).into_iter().find(|item| item.id == id).unwrap_or_else(|| panic!("no row {id}"));
    view.choose(&item);
}

/// Every kind of row: a file, a provider that opens, one that asks, a command, and a file to edit.
#[tokio::test(start_paused = true)]
async fn choosing_rows_of_the_picker() {
    let window = Window::new("file:///w");
    window.reply_with("context/loadSubmenuItems", |_, request| match request["title"].as_str() {
        Some("file") => Ok(json!([row("file:///w/src/app.ts", "app.ts"), row("file:///w/src/lib.ts", "lib.ts")])),
        Some("recipe") => Ok(json!([row("r1", "Add lint script")])),
        _ => anyhow::bail!("nothing"),
    });
    window.reply("context/searchFiles", json!([row("file:///w/src/app.ts", "app.ts")]));
    window.reply("context/getContextItems", json!([{ "name": "lib.ts", "description": "", "content": "export {}" }]));
    let view = window.chat().await;
    let is_open = || view.store.read(|state| state.composer.picker.is_some());

    type_in(&view, "look at @app").await;
    choose(&view, "file:///w/src/app.ts");
    assert!(typed(&view).starts_with("look at @app.ts") && !is_open(), "{}", typed(&view));

    type_in(&view, "@").await;
    choose(&view, "recipe");
    settle().await;
    let submenu = |view: &Controller| view.store.read(|state| state.composer.picker.as_ref()?.submenu.as_ref().map(|menu| menu.provider.clone()));
    assert_eq!((submenu(&view).as_deref(), rows(&view).len()), (Some("recipe"), 1));
    view.close_submenu();
    settle().await;
    assert!(submenu(&view).is_none() && rows(&view).len() > 1);
    choose(&view, "memory");
    let asks = |view: &Controller| view.store.read(|state| state.composer.picker.as_ref().is_some_and(|picker| picker.query_item.is_some()));
    assert!(asks(&view));
    view.cancel_query();
    assert!(!asks(&view) && is_open());
    choose(&view, "memory");
    view.submit_query("auth flow");
    assert!(typed(&view).contains("Project Memory: auth flow") && !is_open(), "{}", typed(&view));

    type_in(&view, "/comm").await;
    choose(&view, "/commit");
    assert!(typed(&view).starts_with("/commit") && !is_open());
    assert_eq!(view.store.read(|state| state.settings.recent_commands.clone()), ["commit"]);

    view.store.update(|state| state.chat.mode = ChatMode::Edit);
    type_in(&view, "#").await;
    choose(&view, "file:///w/src/lib.ts");
    settle().await;
    let files = || view.store.read(|state| state.edit.code.iter().map(|code| (code.filepath.clone(), code.contents.clone())).collect::<Vec<_>>());
    assert_eq!((typed(&view).as_str(), files()), ("", vec![("file:///w/src/lib.ts".into(), Some("export {}".into()))]));
    window.reply("context/searchFiles", json!([row("file:///w/src/app.ts", "app.ts"), row("file:///w/src/lib.ts", "lib.ts")]));
    let left: Vec<_> = view.search_files_to_edit("ts").await.into_iter().map(|item| item.id).collect();
    assert_eq!(left, ["file:///w/src/app.ts"], "the other one is added already");
}

#[tokio::test(start_paused = true)]
async fn a_button_opens_the_files_of_the_picker() {
    let window = Window::new("file:///w");
    window.reply("context/loadSubmenuItems", json!([row("file:///w/a.ts", "a.ts")]));
    let view = window.chat().await;
    view.insert_context(Some("file"));
    settle().await;
    assert_eq!((typed(&view).as_str(), rows(&view).len()), ("@", 1));
    choose(&view, "file:///w/a.ts");
    assert!(typed(&view).starts_with("@a.ts"));
}

#[tokio::test(start_paused = true)]
async fn only_rows_of_the_newest_query_are_shown() {
    let window = Window::new("file:///w");
    window.reply_with("context/searchFiles", |_, request| {
        let query = request["query"].as_str().unwrap();
        Ok(json!([row(&format!("file:///w/{query}.ts"), &format!("{query}.ts"))]))
    });
    let view = window.chat().await;
    for text in ["@old", "@new"] {
        let doc = Doc::from_text(text);
        let caret = doc.end();
        view.on_input(Target::Composer, doc, Some(caret));
    }
    settle().await;
    let files: Vec<_> = rows(&view).into_iter().filter(|item| item.is_path()).map(|item| item.label).collect();
    assert_eq!(files, ["new.ts"]);
}

#[tokio::test(start_paused = true)]
async fn a_prompt_is_saved_as_a_command() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let draft =
        crate::state::settings::PromptDraft { name: "ship".into(), description: " Ship it ".into(), content: "Ship {{{ input }}}\n".into(), editing: None };
    view.store.update(|state| state.settings.prompt_draft = Some(draft));
    view.save_prompt();
    settle().await;
    assert_eq!(window.sent("config/addPrompt"), [json!({ "name": "/ship", "description": "Ship it", "prompt": "Ship {{{ input }}}" })]);
    assert!(view.store.read(|state| state.settings.prompt_draft.is_none()));
}

#[tokio::test(start_paused = true)]
async fn the_caret_after_recalling_is_where_the_next_key_goes_on() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    for text in ["first", "second"] {
        view.say(text).await;
    }
    let caret = || view.store.read(|state| state.composer.caret);
    view.recall_input(true);
    view.recall_input(true);
    assert_eq!((typed(&view).as_str(), caret()), ("first", Some(Caret::default())));
    view.recall_input(false);
    assert_eq!((typed(&view).as_str(), caret()), ("second", Some(Caret { block: 0, offset: 6 })));

    // A message that is edited goes through them on its own.
    view.show("s", "", vec![user("u1", "sent before")]);
    view.begin_edit(0);
    let edited = || view.store.read(|state| state.composer.edited_doc.to_text());
    view.recall_edited_input(true);
    assert_eq!((edited().as_str(), typed(&view).as_str()), ("second", "second"));
    view.recall_edited_input(true);
    assert_eq!((edited().as_str(), typed(&view).as_str()), ("first", "second"));
    view.recall_edited_input(false);
    view.recall_edited_input(false);
    assert_eq!(edited(), "sent before");
}

#[tokio::test(start_paused = true)]
async fn files_to_edit_are_found_for_what_was_typed_last() {
    let window = Window::new("file:///w");
    window.reply_with("context/searchFiles", |_, request| {
        let name = request["query"].as_str().unwrap_or_default();
        Ok(json!([row(&format!("file:///w/{name}.ts"), name)]))
    });
    let view = window.chat().await;
    view.find_files_to_edit("a");
    view.find_files_to_edit("ab");
    settle().await;
    let hits = || view.store.read(|state| state.composer.add_file_hits.iter().map(|hit| hit.id.clone()).collect::<Vec<_>>());
    assert_eq!(hits(), ["file:///w/ab.ts"]);
    view.find_files_to_edit("abc");
    assert!(view.close_add_file() && !view.close_add_file());
    settle().await;
    assert!(hits().is_empty(), "an answer that comes late opens nothing");
}

#[tokio::test(start_paused = true)]
async fn the_file_of_the_models_opens() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.store.update(|state| state.settings.profile_id = Some("local".into()));
    view.open_profile();
    settle().await;
    assert_eq!(window.sent("config/openProfile"), [json!({ "profileId": "local" })]);
}
