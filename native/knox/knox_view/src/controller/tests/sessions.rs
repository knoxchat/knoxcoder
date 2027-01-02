// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Sessions, tabs, the History view and what a window stores.

use knox_types::PermissionMode;
use knox_types::protocol::events::CheckpointRestored;

use super::*;
use crate::persist::keys;
use crate::state::{ChatMode, HistorySession, Overlay, SessionTab, Tabs};

/// A session as the core lists it.
fn listed(id: &str, title: &str) -> Value {
    json!({ "sessionId": id, "title": title, "dateCreated": "2026-11-01", "workspaceDirectory": "" })
}

fn session(id: &str, title: &str, messages: &[(&str, &str)]) -> Value {
    let history: Vec<_> = messages.iter().map(|(role, content)| json!({ "message": { "role": role, "content": content }, "contextItems": [] })).collect();
    json!({ "sessionId": id, "title": title, "workspaceDirectory": "", "history": history })
}

/// `history/load` answers with the session of the asked id and one message.
fn load_any(window: &Window) {
    window.reply_with("history/load", |_, request| {
        let id = request["id"].as_str().unwrap();
        Ok(session(id, id, &[("user", "hi")]))
    });
}

fn list(view: &Controller, ids: &[&str]) {
    let session = |id: &&str| HistorySession { id: id.to_string(), title: id.to_string(), ..HistorySession::default() };
    view.store.update(|state| state.sessions.list = ids.iter().map(session).collect());
}

fn ids(view: &Controller) -> Vec<String> {
    view.store.read(|state| state.sessions.list.iter().map(|session| session.id.clone()).collect())
}

fn session_id(view: &Controller) -> String {
    view.chat(|chat| chat.session_id.clone())
}

fn save_works(window: &Window) {
    for name in ["history/save", "history/delete"] {
        window.reply(name, Value::Null);
    }
}

#[tokio::test(start_paused = true)]
async fn the_history_view_lists_sessions_and_opens_them_in_the_chat() {
    let window = Window::new("file:///tmp/demo");
    *locked(&window.chat_session) = Some("chat-live".into());
    window.reply("history/list", json!([listed("sess-1", "Old chat")]));
    load_any(&window);
    let view = window.open(Some(Route::History)).await;
    assert_eq!((ids(&view), session_id(&view)), (vec!["sess-1".to_string()], "chat-live".to_string()));
    assert!(window.sent("history/load").is_empty() && window.sent("setActiveChatSession").is_empty());

    view.open_session("sess-1").await;
    settle().await;
    assert_eq!(window.commands(), ["workbench.action.knox.openChat"]);
    assert!(window.sent("history/load").is_empty(), "the chat loads it, and there is none");
    assert_eq!((session_id(&view), view.contents().len()), ("sess-1".into(), 0));
    window.send(&UiEvent::NewSession { prompt: None });
    view.store.update(|state| state.navigate("/", false));
    settle().await;
    assert_eq!(view.store.read(|state| state.route), Route::History);
}

#[tokio::test(start_paused = true)]
async fn an_open_history_view_shows_what_the_chat_saves() {
    let window = Window::new("file:///tmp/demo");
    window.reply("history/list", json!([listed("yesterday", "Use rust to create a snake game")]));
    save_works(&window);
    load_any(&window);
    window.reply_with("setActiveChatSession", |window, request| {
        let session_id = request["sessionId"].as_str().map(String::from);
        *locked(&window.chat_session) = session_id.clone();
        window.send(&UiEvent::ActiveSessionChanged { session_id });
        Ok(Value::Null)
    });
    let (chat, history) = (window.chat().await, window.open(Some(Route::History)).await);
    assert_eq!(ids(&history), ["yesterday"]);
    chat.show("howdy", "", vec![user("u", "howdy"), reply("a", "Howworldy!")]);
    chat.announce_session();
    chat.save_current_session(false).await;
    settle().await;
    let saved = history.store.read(|state| state.sessions.list.iter().find(|session| session.id == "howdy").cloned()).unwrap();
    assert_eq!((saved.title.as_str(), session_id(&history).as_str()), ("howdy", "howdy"));
}

#[tokio::test(start_paused = true)]
async fn renaming_and_deleting_in_the_history_view() {
    let window = Window::new("file:///tmp/demo");
    let (chat, history) = (window.chat().await, window.open(Some(Route::History)).await);
    save_works(&window);
    load_any(&window);
    chat.show("a", "Alpha", vec![user("u", "doomed")]);
    history.store.update(|state| state.chat.session_id = "a".into());
    list(&chat, &["a", "b"]);
    list(&history, &["a", "b"]);

    history.rename_session("b", "Beta notes").await;
    settle().await;
    assert_eq!(chat.store.read(|state| state.sessions.list[1].title.clone()), "Beta notes");
    assert_eq!(window.sent("history/save")[0]["session"]["title"], "Beta notes");

    window.forget_sent();
    history.delete_sessions(&["a".into()]).await;
    settle().await;
    assert_eq!((ids(&history), ids(&chat)), (vec!["b".to_string()], vec!["b".to_string()]));
    assert!(window.sent("history/save").is_empty(), "the deleted chat must not come back");
    assert!(session_id(&chat) != "a" && chat.contents().is_empty());
    assert_eq!((session_id(&history), window.sent("history/delete").len()), (String::new(), 1));
    assert_eq!((history.store.read(|state| state.route), window.sent("history/load").len()), (Route::History, 0));
    assert_eq!(window.commands(), ["workbench.action.knox.openChat"]);
}

/// S-09.
#[tokio::test(start_paused = true)]
async fn deleting_the_open_session() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    load_any(&window);
    view.show("a", "", vec![user("u", "doomed")]);
    list(&view, &["a", "b"]);
    view.delete_sessions(&["a".into()]).await;
    settle().await;
    assert_eq!((session_id(&view).as_str(), window.sent("history/save").len()), ("b", 0));

    // From the list, it stays open.
    window.forget_sent();
    view.show("a", "", vec![user("u", "doomed")]);
    list(&view, &["a", "b", "c"]);
    view.store.update(|state| (state.overlay, state.sessions.selection_mode) = (Some(Overlay::History), true));
    view.delete_sessions(&["a".into(), "c".into()]).await;
    settle().await;
    assert_eq!((view.store.read(|state| state.overlay), ids(&view)), (Some(Overlay::History), vec!["b".to_string()]));
    assert!(session_id(&view) != "a" && view.contents().is_empty());
    assert_eq!((window.sent("history/delete").len(), window.sent("history/load").len()), (2, 0));
}

#[tokio::test(start_paused = true)]
async fn views_share_pins_and_windows_keep_them() {
    let window = Window::new("file:///w");
    let (chat, history) = (window.chat().await, window.open(Some(Route::History)).await);
    let pinned = |view: &Controller| view.store.read(|state| state.sessions.pinned.clone());
    chat.toggle_pinned("sess-1");
    settle().await;
    assert_eq!((pinned(&history), pinned(&*window.chat().await)), (vec!["sess-1".to_string()], vec!["sess-1".to_string()]));
    history.toggle_pinned("sess-1");
    settle().await;
    assert_eq!(pinned(&chat), Vec::<String>::new());
}

#[tokio::test(start_paused = true)]
async fn the_history_lists_again_when_it_opens() {
    let window = Window::new("file:///w");
    window.reply("history/list", json!([listed("old", "Old")]));
    let view = window.chat().await;
    window.reply("history/list", json!([listed("new", "howdy"), listed("old", "Old")]));
    view.toggle_overlay(Some(Overlay::History));
    settle().await;
    assert_eq!((view.store.read(|state| state.overlay), ids(&view)), (Some(Overlay::History), vec!["new".to_string(), "old".to_string()]));
}

#[tokio::test(start_paused = true)]
async fn a_page_whose_tab_comes_back_loads_again() {
    let window = Window::new("file:///tmp/demo");
    window.reply("history/list", json!([listed("one", "One")]));
    load_any(&window);
    let view = window.open(Some(Route::History)).await;
    window.reply("history/list", json!([listed("one", "One"), listed("two", "Two")]));
    settle().await;
    assert_eq!(ids(&view), ["one"]);
    view.shown_again();
    settle().await;
    assert_eq!(ids(&view), ["one", "two"]);
}

#[tokio::test(start_paused = true)]
async fn other_views_keep_their_page() {
    for route in [Route::Memory, Route::Config, Route::CheckpointGraph, Route::Department] {
        let window = Window::new("file:///w");
        window.reply("history/list", json!([listed("sess-1", "Old chat")]));
        load_any(&window);
        *locked(&window.chat_session) = Some("chat-1".into());
        let view = window.open(Some(route)).await;
        window.send(&UiEvent::NewSession { prompt: None });
        view.store.update(|state| state.navigate("/", false));
        window.send(&UiEvent::ActiveSessionChanged { session_id: Some("other".into()) });
        settle().await;
        view.store.read(|state| {
            assert_eq!((state.route, state.locked_route, state.overlay), (route, Some(route), None));
            assert_eq!(state.chat.session_id, "", "{route:?} does not load the chat's session");
            let shown = if route == Route::CheckpointGraph { "other" } else { "" };
            assert_eq!(state.checkpoints.chat_session_id, shown);
        });
        for name in ["history/list", "history/load", "setActiveChatSession"] {
            assert!(window.sent(name).is_empty(), "{route:?}: {name}");
        }
    }
}

/// S-01, S-02.
#[tokio::test(start_paused = true)]
async fn a_window_opens_the_session_that_was_open_last() {
    let window = Window::new("file:///repo");
    window.reply("history/list", json!([listed("newest", "Newest"), listed("older", "Older")]));
    load_any(&window);
    save_works(&window);
    let first = window.chat().await;
    assert_eq!(window.sent("history/list")[0], json!({ "workspaceDirectory": "file:///repo" }));
    assert_eq!(session_id(&first), "newest");
    first.load_session("older", true).await;
    first.save_current_session(true).await;
    assert_eq!(window.sent("history/save").pop().unwrap()["session"]["workspaceDirectory"], "file:///repo");
    first.set_permission_mode(PermissionMode::AcceptEdits);
    first.close().await;

    window.forget_sent();
    let second = window.chat().await;
    let loaded: Vec<_> = window.sent("history/load").iter().map(|sent| sent["id"].clone()).collect();
    assert_eq!((loaded, second.chat(|chat| chat.permission_mode)), (vec![json!("older")], PermissionMode::AcceptEdits));

    second.new_session(true, true).await;
    settle().await;
    window.forget_sent();
    window.chat().await;
    assert!(window.sent("history/load").is_empty(), "an empty chat stays empty");
}

/// The app opens a view for every tab: one that is closed must not stay in memory.
#[tokio::test(start_paused = true)]
async fn a_closed_view_is_freed() {
    let window = Window::new("file:///repo");
    window.reply("history/list", json!([listed("newest", "Newest")]));
    load_any(&window);
    save_works(&window);
    for route in [None, Some(Route::History)] {
        let view = window.open(route).await;
        view.say("Hello").await;
        view.close().await;
        locked(&window.views).clear();
        settle().await;
        let view = Arc::downgrade(&{ view });
        settle().await;
        assert_eq!(view.strong_count(), 0, "{route:?}");
    }
}

/// NP-28.
#[tokio::test(start_paused = true)]
async fn the_draft_is_written_once_nothing_streams() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.show("persist-1", "", vec![user("u", "draft body")]);
    view.store.update(|state| state.chat.is_streaming = true);
    wait(2500).await;
    assert_eq!(window.stored(Scope::Workspace, keys::DRAFT_SESSION), None);
    view.store.update(|state| state.chat.is_streaming = false);
    wait(2500).await;
    assert!(window.stored(Scope::Workspace, keys::DRAFT_SESSION).unwrap().contains("draft body"));
}

#[tokio::test(start_paused = true)]
async fn tabs() {
    let window = Window::new("file:///w");
    let tabs = json!({
        "tabs": [
            { "id": "t1", "title": "Chat 1", "sessionId": "s1" },
            { "id": "t2", "title": "Chat 2", "sessionId": "s2" },
            { "id": "t3", "title": "Use rust", "sessionId": "s3" },
        ],
        "activeTabId": "t3",
    });
    window.store(Scope::Workspace, keys::TABS, Some(&tabs.to_string()));
    let view = window.chat().await;
    let open = |view: &Controller| view.store.read(|state| state.sessions.tabs.clone());
    assert_eq!((open(&view).tabs.len(), open(&view).active.as_str()), (1, "t3"), "tabs without a name go");

    let tab = |title: &str| Tabs { tabs: vec![SessionTab { id: "cur".into(), title: title.into(), session_id: Some("empty".into()) }], active: "cur".into() };
    view.show("empty", "", Vec::new());
    view.store.update(|state| state.sessions.tabs = tab("New Chat"));
    view.new_session(true, true).await;
    assert_eq!((open(&view).tabs.len(), session_id(&view).as_str()), (1, "empty"), "an empty chat is used again");

    view.show("empty", "hello", vec![user("u", "hello")]);
    view.store.update(|state| state.sessions.tabs = tab("hello"));
    view.new_session(true, true).await;
    let titles: Vec<_> = open(&view).tabs.into_iter().map(|tab| (tab.title, tab.session_id == Some(session_id(&view)))).collect();
    assert_eq!(titles, [("hello".to_string(), false), ("New Chat".to_string(), true)]);

    load_any(&window);
    view.activate_tab("cur").await;
    assert_eq!((session_id(&view).as_str(), open(&view).active.as_str()), ("empty", "cur"));
}

/// K-043.
#[tokio::test(start_paused = true)]
async fn searching_and_forking() {
    let window = Window::new("file:///w");
    window.reply("history/search", json!([{ "sessionId": "old", "snippet": "…the needle…" }]));
    save_works(&window);
    load_any(&window);
    let view = window.chat().await;
    view.search_sessions("n");
    wait(300).await;
    assert!(window.sent("history/search").is_empty(), "one character is too few");
    view.search_sessions("needle");
    wait(300).await;
    let hits = || view.store.read(|state| state.sessions.content_hits.clone());
    assert_eq!(hits().get("old").map(String::as_str), Some("…the needle…"));
    view.search_sessions("");
    assert!(hits().is_empty());

    view.show("src", "Chat", vec![user("u1", "q1"), reply("a1", "r1"), user("u2", "q2"), reply("a2", "r2")]);
    window.forget_sent();
    view.fork_session(2).await;
    let fork = window.sent("history/save").pop().unwrap()["session"].clone();
    assert_eq!((fork["history"].as_array().unwrap().len(), fork["title"].as_str()), (2, Some("Chat (fork)")));
    assert_eq!((json!(session_id(&view)), view.store.read(|state| state.composer.doc.to_text())), (fork["sessionId"].clone(), "q2".into()));
    assert_ne!(fork["sessionId"], "src");
}

/// 2.x left a file for a session without an id.
#[tokio::test(start_paused = true)]
async fn opening_sessions_from_the_list() {
    let window = Window::new("file:///w");
    window.reply("history/load", session("", "leftover", &[("user", "leftover transcript"), ("assistant", "Reply")]));
    let view = window.chat().await;
    view.show("", "", Vec::new());
    view.store.update(|state| state.overlay = Some(Overlay::History));
    view.open_session("").await;
    assert_eq!(
        (view.store.read(|state| (state.overlay, state.route)), view.contents()),
        ((None, Route::Chat), vec!["leftover transcript".into(), "Reply".into()])
    );
    assert_eq!(window.sent("history/load").pop().unwrap(), json!({ "id": "" }));

    view.show("s1", "", vec![user("u", "already")]);
    view.store.update(|state| state.overlay = Some(Overlay::History));
    window.forget_sent();
    view.open_session("s1").await;
    assert_eq!((view.store.read(|state| state.overlay), view.contents()), (None, vec!["already".into()]));
    assert!(window.sent("history/load").is_empty(), "it is open");
}

/// The history can be slow: what the user opened last counts.
#[tokio::test(start_paused = true)]
async fn the_newest_of_two_sessions_is_shown() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    load_any(&window);
    let first = view.load_session("a", true);
    let second = view.load_session("b", true);
    futures::future::join(first, second).await;
    assert_eq!(session_id(&view), "b");
}

#[tokio::test(start_paused = true)]
async fn focusing_the_open_session_leaves_its_turn_alone() {
    let window = Window::new("file:///w");
    window.reply("knox/runChatTurn", json!({ "stoppedReason": "completed", "steps": 1, "summary": "" }));
    load_any(&window);
    let view = window.chat().await;
    view.say("go").await;
    let id = session_id(&view);
    view.store.update(|state| state.navigate("/stats", false));
    window.send(&UiEvent::FocusSession { session_id: Some(id) });
    settle().await;
    assert_eq!((view.store.read(|state| state.route), view.chat(|chat| chat.is_streaming)), (Route::Chat, true));
    assert!(window.sent("knox/cancelChatTurn").is_empty() && window.sent("history/load").is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_restored_checkpoint_is_noted_for_the_model() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    load_any(&window);
    view.show("s1", "", vec![user("u", "before")]);
    let restored =
        CheckpointRestored { checkpoint_id: "cp-1".into(), restored_files: vec!["a.ts".into()], session_id: Some("s1".into()), ..Default::default() };
    window.send(&UiEvent::CheckpointRestored(restored));
    settle().await;
    let notice = view.chat(|chat| chat.restore_notice.clone()).unwrap();
    assert!(notice.session_id == "s1" && notice.content.contains("cp-1") && notice.content.contains("a.ts"));
    assert_eq!(view.contents(), ["hi"], "the chat is read again");
}

/// Loading another session replaces a turn: nothing of it may go into the new chat.
#[tokio::test(start_paused = true)]
async fn leaving_a_chat_stops_its_turn() {
    let window = Window::new("file:///w");
    window.reply("knox/runChatTurn", json!({ "stoppedReason": "completed", "steps": 1, "summary": "" }));
    save_works(&window);
    load_any(&window);
    let view = window.chat().await;
    view.say("go").await;
    let turn = window.sent("knox/runChatTurn").remove(0);
    view.load_session("other", true).await;
    let chunk = json!({ "role": "assistant", "content": "LEAKED" });
    let event = knox_types::protocol::events::ChatTurnEvent::Chunk(serde_json::from_value(chunk).unwrap());
    let run_id = turn["runId"].as_str().map(String::from);
    window.send(&UiEvent::ChatTurn { session_id: turn["sessionId"].as_str().unwrap().into(), run_id, event });
    wait(100).await;
    assert_eq!((view.contents(), view.chat(|chat| chat.is_streaming)), (vec!["hi".into()], false));
    assert_eq!(window.sent("knox/cancelChatTurn"), [json!({ "sessionId": turn["sessionId"] })]);
    assert_eq!(view.chat(|chat| chat.mode), ChatMode::Agent);
}

#[tokio::test(start_paused = true)]
async fn closing_tabs() {
    let window = Window::new("file:///w");
    save_works(&window);
    load_any(&window);
    let view = window.chat().await;
    view.show("s1", "One", vec![user("u", "one")]);
    let tab = |id: &str| SessionTab { id: format!("tab-{id}"), title: id.into(), session_id: Some(id.into()) };
    view.store.update(|state| state.sessions.tabs = Tabs { tabs: vec![tab("s1"), tab("s2")], active: "tab-s1".into() });
    view.close_tab("tab-s1").await;
    assert_eq!((session_id(&view).as_str(), view.store.read(|state| state.sessions.tabs.tabs.len())), ("s2", 1));
    view.close_tab("tab-s2").await;
    assert!(session_id(&view) != "s2" && view.contents().is_empty(), "the last one leaves a new chat");
}

#[tokio::test(start_paused = true)]
async fn an_export_is_a_file_of_the_workspace() {
    let folder = knox_util::testing::TempDir::new("export");
    let window = Window::new(&knox_util::uri::from_path(folder.path()));
    window.reply("history/load", session("old", "Old chat", &[("user", "from the disk")]));
    let view = window.chat().await;
    view.show("s1", "Ship it", vec![user("u", "hello"), reply("a", "hi")]);
    view.export_session("s1").await;
    view.export_session("old").await;
    let mut files: Vec<_> = std::fs::read_dir(folder.path()).unwrap().map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap()).collect();
    files.sort_by_key(|text| text.contains("from the disk"));
    assert_eq!(files.len(), 2);
    assert!(files[0].contains("Ship it") && files[0].contains("> hello") && files[1].contains("> from the disk"), "{files:?}");
}
