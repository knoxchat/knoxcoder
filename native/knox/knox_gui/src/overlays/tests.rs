// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use gpui::{Modifiers, TestAppContext, px, size};
use knox_types::{ToolSetting, ToolStatus};
use knox_util::clock::now_ms;
use knox_util::i18n::Language;
use knox_view::state::settings::{JevModel, Rule, SettingsTab};
use knox_view::state::{ChatMode, HistorySession, Overlay, Route, State};
use knox_view::testing::{calling, reply, user};
use serde_json::json;

use crate::testing::{Node, Stage};

macro_rules! parse {
    ($($json:tt)*) => { serde_json::from_value(json!($($json)*)).expect("a fixture") };
}

fn sessions(titles: &[&str]) -> Vec<HistorySession> {
    let session = |(index, title): (usize, &&str)| HistorySession {
        id: format!("id-{title}"),
        title: (*title).into(),
        date: (now_ms() - 60_000 * index as i64).to_string(),
        workspace_directory: "file:///tmp/knox-fixture/website".into(),
    };
    titles.iter().enumerate().map(session).collect()
}

fn rows(stage: &mut Stage) -> Vec<Node> {
    stage.nodes().into_iter().filter(|node| node.role == "ListBoxOption").collect()
}

fn row(stage: &mut Stage, title: &str) -> Node {
    let start = format!("{title}, ");
    rows(stage).into_iter().find(|row| row.label.starts_with(&start)).unwrap_or_else(|| panic!("no {title}"))
}

fn titles(stage: &mut Stage) -> Vec<String> {
    rows(stage).iter().map(|row| row.label.split(',').next().unwrap_or_default().to_owned()).collect()
}

fn selected(stage: &Stage) -> Vec<String> {
    let mut ids: Vec<_> = stage.state(|state| state.sessions.selected.iter().cloned().collect());
    ids.sort();
    ids
}

fn button(stage: &mut Stage, start: &str) -> Node {
    let found = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.starts_with(start));
    found.unwrap_or_else(|| panic!("no button {start}"))
}

fn history(cx: &mut TestAppContext, names: &[&str]) -> Stage {
    let mut stage = Stage::open(cx, None);
    let list = sessions(names);
    stage.update(|state| {
        state.sessions.list = list;
        state.overlay = Some(Overlay::History);
    });
    stage.wait(400);
    stage.draw();
    stage
}

#[gpui::test]
fn a_click_on_a_session_opens_it(cx: &mut TestAppContext) {
    let mut stage = history(cx, &["alpha", "beta"]);
    let messages = json!([{ "message": { "role": "user", "content": "hello from history" }, "contextItems": [] }]);
    stage.host.reply("history/load", json!({ "sessionId": "id-beta", "title": "beta", "workspaceDirectory": "", "history": messages }));
    let place = row(&mut stage, "beta").bounds.center();
    stage.click_at(place);
    assert_eq!(stage.state(|state| (state.overlay, state.chat.session_id.clone())), (None, "id-beta".into()));
    assert!(stage.shows("hello from history"));
}

#[gpui::test]
fn sessions_are_searched_selected_and_deleted(cx: &mut TestAppContext) {
    let mut stage = history(cx, &["demo one", "demo two", "other"]);
    assert!(stage.shows("3 conversations"));
    stage.click("Search conversations...");
    stage.cx.simulate_input("demo");
    stage.settle();
    assert_eq!((titles(&mut stage), stage.state(|state| state.sessions.query.clone())), (vec!["demo one".into(), "demo two".into()], "demo".into()));
    // Escape clears the search first, and only then does it close the panel.
    stage.press("escape");
    assert_eq!((rows(&mut stage).len(), stage.state(|state| state.overlay)), (3, Some(Overlay::History)));

    stage.click("Select");
    assert!(stage.state(|state| state.sessions.selection_mode));
    let place = row(&mut stage, "demo one").bounds.center();
    stage.click_at(place);
    let place = row(&mut stage, "other").bounds.center();
    stage.cx.simulate_click(place, Modifiers::shift());
    stage.draw();
    assert_eq!(selected(&stage), ["id-demo one", "id-demo two", "id-other"], "Shift takes what is between, too");
    assert!(stage.shows("3 selected"));
    stage.click("Clear");
    assert!(selected(&stage).is_empty());
    stage.press("escape");
    assert!(!stage.state(|state| state.sessions.selection_mode));

    stage.press(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
    assert_eq!(selected(&stage).len(), 3);
    let delete = button(&mut stage, "Delete").label;
    stage.click(&delete);
    let dialog = stage.nodes().into_iter().find(|node| node.role.contains("Dialog")).expect("a question");
    assert_eq!(dialog.label, "Delete Conversations");
    assert!(stage.shows("delete 3 conversations") && stage.shows("cannot be undone"));
    stage.click("Cancel");
    assert_eq!((stage.host.sent("history/delete").len(), selected(&stage).len()), (0, 3));
    let delete = button(&mut stage, "Delete").label;
    stage.click(&delete);
    let nodes = stage.nodes();
    let confirm = nodes.iter().rfind(|node| node.role == "Button" && node.label == "Delete").expect("Delete").bounds.center();
    stage.host.reply("history/delete", json!(null));
    stage.host.reply("history/list", json!([]));
    stage.click_at(confirm);
    assert_eq!(stage.host.sent("history/delete").len(), 3);
    assert_eq!(stage.state(|state| (state.overlay, state.sessions.list.len())), (Some(Overlay::History), 0));
}

#[gpui::test]
fn the_history_works_without_the_mouse(cx: &mut TestAppContext) {
    let mut stage = history(cx, &["alpha", "beta", "gamma"]);
    stage.view.update_in(stage.cx, |view, window, cx| window.focus(&gpui::Focusable::focus_handle(view, cx), cx));
    stage.press("down");
    let at = |stage: &mut Stage| stage.focused().map(|node| node.label.split(',').next().unwrap_or_default().to_owned());
    assert_eq!(at(&mut stage), Some("alpha".into()));
    stage.press("down");
    assert_eq!(at(&mut stage), Some("beta".into()));
    // What a row offers to the mouse has a name with the row's title.
    assert!(stage.shows("beta") && stage.nodes().iter().any(|node| node.role == "Button" && node.label.contains("beta")));
    stage.press("space");
    assert_eq!(selected(&stage), ["id-beta"]);
    stage.press("escape");
    stage.press("/");
    assert_eq!(stage.focused().map(|node| node.role), Some("TextInput".into()));
}

#[gpui::test]
fn a_session_gets_another_name(cx: &mut TestAppContext) {
    let mut stage = history(cx, &["alpha", "beta"]);
    let edit = |stage: &mut Stage, title: &str| {
        let place = row(stage, title).bounds.center();
        stage.cx.simulate_mouse_move(place, None, Modifiers::default());
        stage.draw();
        let button =
            stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.starts_with("Edit") && node.label.contains(title)).expect("Edit");
        stage.click_at(button.bounds.center());
    };
    edit(&mut stage, "beta");
    assert_eq!(stage.focused().map(|node| node.value), Some("beta".into()));
    // All of it is selected.
    stage.cx.simulate_input("other name");
    stage.settle();
    stage.press("escape");
    assert_eq!(titles(&mut stage), ["alpha", "beta"], "Escape leaves the name");
    assert_eq!(stage.state(|state| state.overlay), Some(Overlay::History));
    edit(&mut stage, "beta");
    stage.cx.simulate_input("other name");
    stage.settle();
    stage.press("enter");
    assert_eq!(titles(&mut stage), ["alpha", "other name"]);
}

#[gpui::test]
fn the_history_page_draws_only_what_shows(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, Some(Route::History));
    let names: Vec<_> = (0..5000).map(|index| format!("session {index}")).collect();
    let list = sessions(&names.iter().map(String::as_str).collect::<Vec<_>>());
    stage.update(|state| state.sessions.list = list);
    let drawn = rows(&mut stage).len();
    assert!((5..60).contains(&drawn), "{drawn}");
    assert!(stage.shows("5000 conversations"));
    assert!(!stage.nodes().iter().any(|node| node.label.starts_with("Send message")), "no composer on this page");

    // What is saved meanwhile appears, and the search stays.
    stage.click("Search conversations...");
    stage.cx.simulate_input("how");
    stage.settle();
    assert_eq!(rows(&mut stage).len(), 0);
    let mut more = sessions(&["howdy"]);
    stage.update(|state| {
        state.sessions.list.append(&mut more);
        state.chat.session_id = "id-howdy".into();
    });
    assert_eq!((titles(&mut stage), stage.shows("1 conversation")), (vec!["howdy".into()], true));
    assert_eq!(stage.focused().map(|node| node.value), Some("how".into()));
}

#[gpui::test]
fn a_rule_opens_in_full(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    let body = (1..40).map(|line| format!("line {line}\n")).collect::<String>();
    stage.update(|state| {
        state.settings.rules = vec![Rule { title: "Rust".into(), body }];
        state.overlay = Some(Overlay::Rules);
    });
    stage.wait(400);
    let expand = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.ends_with(": Rust")).expect("a button").label;
    stage.click(&expand);
    assert!(stage.shows("line 39"));
    stage.press("escape");
    assert!(!stage.shows("line 39"));
    assert_eq!(stage.state(|state| state.overlay), Some(Overlay::Rules), "Escape closes the dialog alone");
}

#[gpui::test]
fn a_prompt_is_written_and_saved(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.update(|state| {
        state.settings.slash_commands = parse!([{ "name": "commit", "description": "Write a message", "prompt": "Write it." }]);
        state.overlay = Some(Overlay::Prompts);
    });
    stage.wait(400);
    assert!(stage.shows("commit") && !stage.shows("/commit"));
    stage.click("Add Prompt");
    assert_eq!(stage.focused().map(|node| node.label), Some("Command Name".into()));
    assert!(stage.nodes().iter().any(|node| node.role == "Button" && node.label == "Add" && node.is_disabled), "nothing is written");
    stage.cx.simulate_input("review");
    stage.settle();
    stage.press("tab");
    stage.cx.simulate_input("Look");
    stage.settle();
    stage.press("tab");
    stage.cx.simulate_input("Review the code.");
    stage.settle();
    stage.host.reply("config/addPrompt", json!(null));
    let nodes = stage.nodes();
    let add = nodes.iter().rfind(|node| node.role == "Button" && node.label == "Add").expect("Add").bounds.center();
    stage.click_at(add);
    let sent = stage.host.sent("config/addPrompt");
    assert_eq!((sent.len(), sent[0]["prompt"].as_str()), (1, Some("Review the code.")));
    assert!(sent[0]["name"].as_str().is_some_and(|name| name.contains("review")));
    assert!(stage.state(|state| state.settings.prompt_draft.is_none()));

    stage.click("Add Prompt");
    stage.cx.simulate_input("half");
    stage.settle();
    stage.press("escape");
    assert_eq!(stage.state(|state| (state.settings.prompt_draft.clone(), state.overlay)), (None, Some(Overlay::Prompts)));
}

fn with_tools(state: &mut State) {
    let tool = |name: &str, title: &str, group: &str| json!({ "type": "function", "function": { "name": name }, "displayTitle": title, "readonly": false, "group": group });
    state.tools.tools = parse!([
        tool("builtin_edit_file", "Edit File", "Built-In"),
        tool("builtin_run_terminal_command", "Run Terminal Command", "Built-In"),
        tool("fixture_close", "Close Issue", "Issues")
    ]);
    state.overlay = Some(Overlay::Tools);
}

#[gpui::test]
fn tools_change_what_they_may_do(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.cx.simulate_resize(size(px(400.), px(1600.)));
    stage.update(with_tools);
    stage.wait(400);
    let tool = |stage: &mut Stage| stage.nodes().into_iter().find(|node| node.label.contains("Edit File, ")).expect("the tool");
    let before = tool(&mut stage);
    assert_eq!(before.role, "Button");
    stage.click(&before.label);
    assert_ne!(tool(&mut stage).label, before.label, "a click gives it the next setting");
    stage.click("YOLO");
    let settings = stage.state(|state| state.tools.settings.values().copied().collect::<Vec<_>>());
    assert!(!settings.is_empty() && settings.iter().all(|setting| *setting == ToolSetting::AllowedWithoutPermission));
    let group = stage.nodes().into_iter().find(|node| node.label == "Built-In" && node.is_on.is_some()).expect("a switch");
    assert_eq!(group.is_on, Some(true));
    stage.click_at(group.bounds.center());
    assert_eq!(stage.state(|state| state.tools.excluded_groups.clone()), ["Built-In"]);
    assert!(tool(&mut stage).role != "Button" && stage.shows("Group disabled"));
}

/// I-22.
#[gpui::test]
fn the_tool_that_waits_shows_the_answers(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.cx.simulate_resize(size(px(400.), px(1600.)));
    let mut asks = calling(&[("c1", "edit_file", "{}")]);
    asks.tool_calls[0].status = ToolStatus::Generated;
    asks.tool_calls[0].name = "builtin_edit_file".into();
    stage.update(|state| {
        with_tools(state);
        state.chat.history.set(vec![user("u", "go"), asks]);
        state.tools.session_allowlist = vec!["builtin_edit_file".into()];
    });
    stage.wait(400);
    let approve = |stage: &mut Stage| stage.nodes().iter().filter(|node| node.role == "Button" && node.label.starts_with("Approve")).count();
    let row = stage.nodes().into_iter().find(|node| node.label.contains("Edit File, ")).expect("the tool");
    assert_eq!((row.role.as_str(), approve(&mut stage)), ("Label", 0), "it runs without a question, and its setting waits");
    stage.update(|state| {
        state.tools.session_allowlist.clear();
        state.tools.settings.insert("builtin_edit_file".into(), ToolSetting::AllowedWithPermission);
    });
    let shown = approve(&mut stage);
    stage.update(|state| state.overlay = None);
    stage.wait(400);
    stage.draw();
    assert_eq!(shown, approve(&mut stage) + 1, "above the composer, and with the tool");
}

#[gpui::test]
fn the_policy_is_saved_when_it_changed(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.cx.simulate_resize(size(px(400.), px(1600.)));
    stage.update(with_tools);
    stage.wait(400);
    stage.host.forget_sent();
    let field = stage.nodes().into_iter().find(|node| node.role.contains("TextInput") && node.label.contains("Paths")).expect("a field");
    stage.click_at(field.bounds.center());
    stage.press("tab");
    assert!(stage.host.sent("config/updateSharedConfig").is_empty(), "leaving the field changes nothing");
    stage.click_at(field.bounds.center());
    stage.cx.simulate_input("deny a/**");
    stage.settle();
    stage.press("tab");
    assert_eq!(stage.host.sent("config/updateSharedConfig").len(), 1);
    assert!(stage.state(|state| state.settings.policy.paths.contains("deny a/**")));
    let shown = |stage: &mut Stage| stage.nodes().into_iter().find(|node| node.label == "Paths" && node.role.contains("TextInput")).map(|node| node.value);
    assert!(shown(&mut stage).is_some_and(|text| text.contains("deny a/**")));
    stage.update(|state| state.settings.policy.paths = "deny b/**".into());
    assert_eq!(shown(&mut stage), Some("deny b/**".into()), "the configuration changed elsewhere");
}

#[gpui::test]
fn settings_apply_at_once_and_are_saved(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.cx.simulate_resize(size(px(400.), px(2400.)));
    stage.update(|state| state.overlay = Some(Overlay::Settings));
    stage.wait(400);
    let saved = |stage: &Stage| stage.host.sent("config/updateSharedConfig").last().map(|sent| sent["values"].clone());
    stage.click("Markdown Formatting");
    assert_eq!((stage.state(|state| state.settings.render_markdown), saved(&stage)), (false, Some(json!({ "displayRawMarkdown": true }))));
    let size = stage.nodes().into_iter().find(|node| node.role.contains("TextInput") && node.label == "Font Size").expect("a number");
    assert_eq!(size.value, "14");
    stage.click_at(size.bounds.center());
    stage.press("up");
    assert_eq!((stage.state(|state| state.settings.font_size), saved(&stage)), (15., Some(json!({ "fontSize": 15 }))));
    stage.press("down");
    assert_eq!(stage.state(|state| state.settings.font_size), 14.);

    assert!(!stage.shows("Gemini"), "the model shows when it is used");
    let judge = stage.nodes().into_iter().find(|node| node.is_on == Some(false) && node.label.contains("arness")).expect("a switch");
    stage.click_at(judge.bounds.center());
    assert_eq!(saved(&stage), Some(json!({ "jevEnabled": true })));
    stage.click("Decisions model");
    let gemini = stage.nodes().into_iter().find(|node| node.role != "Label" && node.label.contains("Gemini")).expect("a choice");
    stage.click_at(gemini.bounds.center());
    assert_eq!((stage.state(|state| state.settings.jev_model), saved(&stage)), (JevModel::Gemini, Some(json!({ "jevModel": "google/gemini-decision-1" }))));
}

#[gpui::test]
fn the_settings_page_has_tabs(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, Some(Route::Config));
    let current = |stage: &mut Stage| stage.nodes().into_iter().find(|node| node.role == "TabPanel").map(|node| node.label);
    assert_eq!(current(&mut stage), Some("General".into()));
    assert!(stage.shows("Appearance") && !stage.nodes().iter().any(|node| node.label.starts_with("Send message")));
    stage.click("Rules");
    assert_eq!((current(&mut stage), stage.state(|state| state.settings.tab)), (Some("Rules".into()), SettingsTab::Rules));
    assert!(!stage.shows("Appearance") && stage.shows("Add Rules"));
    for width in [320., 900.] {
        stage.cx.simulate_resize(size(px(width), px(700.)));
        stage.draw();
        stage.draw();
        let tabs: Vec<_> = stage.nodes().into_iter().filter(|node| node.role == "Tab").collect();
        assert_eq!(tabs.len(), 6);
        assert!(tabs.iter().all(|tab| tab.bounds.right() <= px(width)), "every tab is in the view");
    }
    // The arrows go to the next one, wherever the keyboard is among them.
    stage.tab_to(|node| node.role == "Tab");
    stage.press("up");
    assert_eq!(stage.state(|state| state.settings.tab), SettingsTab::Prompts);
    // Nothing that the chat does takes the page away.
    stage.update(|state| state.navigate("/", false));
    assert_eq!(stage.state(|state| state.route), Route::Config);
    stage.controller.set_language(Language::Chinese);
    stage.draw();
    assert!(stage.shows("工具"));
}

#[gpui::test]
fn an_overlay_stays_where_it_was_scrolled(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.cx.simulate_resize(size(px(400.), px(500.)));
    stage.update(|state| state.overlay = Some(Overlay::Settings));
    stage.wait(400);
    let top = |stage: &mut Stage| stage.find("Appearance").bounds.top();
    let before = top(&mut stage);
    let place = stage.find("Language").bounds.center();
    stage.cx.simulate_event(gpui::ScrollEvent { position: place, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-120.))), ..Default::default() });
    stage.draw();
    let after = top(&mut stage);
    assert!(after < before);
    stage.update(|state| state.chat.title = "other".into());
    assert_eq!(top(&mut stage), after);
}

#[gpui::test]
fn the_models_and_the_context(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.update(|state| state.overlay = Some(Overlay::Models));
    stage.wait(400);
    stage.host.forget_sent();
    let open = button(&mut stage, "Open Config File").label;
    stage.click(&open);
    assert_eq!(stage.host.sent("config/openProfile").len(), 1);
    stage.update(|state| {
        state.chat.mode = ChatMode::Agent;
        state.chat.history.set(vec![user("u", "hi"), reply("a", "hello")]);
        state.settings.context_providers = parse!([{ "title": "diff", "displayTitle": "Git Diff", "description": "The current diff", "type": "normal" }]);
        state.overlay = Some(Overlay::Context);
    });
    stage.wait(400);
    let diff = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.contains("Git Diff")).expect("a provider");
    stage.click_at(diff.bounds.center());
    let place =
        stage.state(|state| (state.overlay, state.composer.picker.as_ref().and_then(|picker| picker.submenu.as_ref()).map(|menu| menu.provider.clone())));
    assert_eq!(place, (None, Some("diff".into())), "the picker goes on from there");
}

#[gpui::test]
fn a_long_history_fills_its_place_above_the_composer(cx: &mut TestAppContext) {
    let names: Vec<_> = (0..40).map(|index| format!("session {index}")).collect();
    let mut stage = history(cx, &names.iter().map(String::as_str).collect::<Vec<_>>());
    let list = stage.nodes().into_iter().find(|node| node.role == "ListBox").expect("the list").bounds;
    let last = rows(&mut stage).last().expect("a row").bounds;
    assert!(last.bottom() >= list.bottom() - px(1.), "no empty place below the rows: {last:?} in {list:?}");
    assert!(list.size.height > px(200.) && list.bottom() < px(800.));
}
