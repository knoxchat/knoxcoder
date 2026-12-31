// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{ExternalPaths, FileDropEvent, PlatformInput, point};
use knox_view::state::sessions::{SessionTab, Tabs};

use super::*;
use crate::look::{Kind, Look};
use crate::testing::look;

fn tab(id: &str, title: &str, session: &str) -> SessionTab {
    SessionTab { id: id.into(), title: title.into(), session_id: Some(session.into()) }
}

#[gpui::test]
fn the_tabs_of_the_open_chats(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.update(|state| {
        state.settings.show_session_tabs = true;
        state.sessions.tabs = Tabs { tabs: vec![tab("a", "Auth", "s1"), tab("b", "Ship", "s2")], active: "a".into(), ..Tabs::default() };
        state.chat.session_id = "s1".into();
    });
    assert_eq!((stage.find("Auth").role.as_str(), stage.nodes().iter().filter(|node| node.role == "Tab").count()), ("Tab", 2));
    assert_eq!(stage.find("Auth").bounds.size.width, px(120.));
    let history = json!({ "sessionId": "s2", "title": "Ship", "workspaceDirectory": "", "history": [] });
    stage.host.reply("history/load", history);
    stage.click("Ship");
    assert_eq!(stage.state(|state| state.sessions.tabs.active.clone()), "b");
    stage.update(|state| state.settings.show_session_tabs = false);
    assert!(!stage.nodes().iter().any(|node| node.role == "Tab"));
}

#[gpui::test]
fn broken_settings_are_said_below_everything(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let error = json!([{ "fatal": true, "message": "no such model" }]);
    stage.update(|state| state.settings.errors = serde_json::from_value(error).expect("errors"));
    let banner = stage.nodes().into_iter().find(|node| node.role == "Alert").expect("a banner");
    assert!(banner.label.starts_with("Error!") && banner.bounds.bottom() == px(800.));
    stage.click_at(banner.bounds.center());
    assert_eq!(stage.state(|state| state.route), Route::ConfigError);
    assert!(!stage.nodes().iter().any(|node| node.label.starts_with("Error!")), "the page says it");
}

#[gpui::test]
fn the_keyboard_goes_through_the_controls(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.update(|state| state.chat.is_streaming = true);
    stage.press("tab");
    assert!(!has_focus(&mut stage, Target::Composer), "Tab leaves the text");
    stage.press("shift-tab");
    assert!(has_focus(&mut stage, Target::Composer), "and Shift+Tab comes back while it changes no mode");
    stage.click("Hide panel");
    let view = stage.view.clone();
    stage.cx.update(|window, cx| view.update(cx, |view, cx| view.show_composer(window, cx)));
    stage.settle();
    assert!(has_focus(&mut stage, Target::Composer) && stage.shows("Hide panel"));
}

/// Drags files over the view, and lets them go for `true`.
fn drag(stage: &mut Stage, files: &[PathBuf], drops: bool) {
    let position = point(px(200.), px(400.));
    let paths = ExternalPaths(files.iter().cloned().collect());
    let mut events = vec![FileDropEvent::Entered { position, paths }, FileDropEvent::Pending { position }];
    if drops {
        events.push(FileDropEvent::Submit { position });
    }
    for event in events {
        stage.cx.update(|window, cx| window.dispatch_event(PlatformInput::FileDrop(event), cx));
        stage.settle();
    }
}

#[gpui::test]
fn files_are_dropped_on_the_chat(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a folder");
    let (image, code) = (folder.path().join("shot.png"), folder.path().join("app.ts"));
    let png = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(RED.split_once(',').expect("data").1).expect("base64")
    };
    std::fs::write(&image, png).expect("a file");
    let mut stage = open(cx);
    let hint = "Drag and drop images to upload (Multiple supported)";
    drag(&mut stage, std::slice::from_ref(&image), false);
    assert!(!stage.shows(hint), "the model takes no images");
    drag(&mut stage, std::slice::from_ref(&image), true);
    assert!(stage.state(|state| state.composer.images.is_empty()));
    stage.update(|state| state.models.images_supported = true);
    drag(&mut stage, std::slice::from_ref(&image), false);
    assert!(stage.shows(hint));
    stage.cx.update(|window, cx| window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Exited), cx));
    stage.settle();
    assert!(!stage.shows(hint));
    drag(&mut stage, &[image, code], true);
    for _ in 0..20 {
        stage.settle();
    }
    assert!(!stage.shows(hint));
    assert_eq!(stage.state(|state| state.composer.images.len()), 1);
    assert!(draft(&stage).contains("app.ts"), "another file is mentioned: {}", draft(&stage));
}

#[gpui::test]
fn an_overlay_stays_while_it_fades(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let look = Look { reduces_motion: false, ..look(Kind::Dark) };
    stage.view.update(stage.cx, |view, cx| view.set_look(look, cx));
    let leaving = |stage: &mut Stage| {
        let view = stage.view.clone();
        stage.cx.update(|_, cx| view.read(cx).composer.fade.leaving)
    };
    stage.update(|state| state.overlay = Some(Overlay::Rules));
    stage.update(|state| state.overlay = Some(Overlay::Prompts));
    assert_eq!(leaving(&mut stage), None, "another one takes its place at once");
    stage.update(|state| state.overlay = None);
    assert_eq!(leaving(&mut stage), Some(Overlay::Prompts));
    stage.cx.executor().advance_clock(Duration::from_millis(350));
    assert_eq!(leaving(&mut stage), None);
}

#[gpui::test]
fn the_milestone_says_what_it_is_and_closes(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.update(|state| state.chat.milestone_open = true);
    let dialog = stage.nodes().into_iter().find(|node| node.role == "Dialog").expect("a dialog");
    assert!(!dialog.label.is_empty());
    stage.click("Close");
    assert!(!stage.state(|state| state.chat.milestone_open));
    assert!(stage.nodes().iter().all(|node| node.role != "Dialog"));
}

/// Every control has a name, also where the picture is all that shows.
#[gpui::test]
fn controls_have_names(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let unnamed = |stage: &mut Stage| {
        let controls = ["Button", "TextInput", "MultilineTextInput", "Link", "Tab", "ListBox", "ListBoxOption", "Region", "Main"];
        stage
            .nodes()
            .into_iter()
            .filter(|node| controls.contains(&node.role.as_str()) && node.label.is_empty())
            .map(|node| format!("{} {:?}", node.role, node.bounds))
            .collect::<Vec<_>>()
    };
    let nothing = Vec::<String>::new();
    assert_eq!(unnamed(&mut stage), nothing);
    let roles: Vec<_> = stage.nodes().into_iter().map(|node| node.role).collect();
    assert!(["Region", "Main", "MultilineTextInput"].iter().all(|role| roles.iter().any(|it| it == role)), "{roles:?}");
    stage.update(|state| {
        state.settings.show_session_tabs = true;
        state.sessions.tabs = Tabs { tabs: vec![tab("a", "One", "s1"), tab("b", "Two", "s2")], active: "a".into(), ..Tabs::default() };
        state.models.images_supported = true;
        state.models.web_search_supported = true;
        state.composer.images = vec![knox_view::state::Image { name: "a.png".into(), url: RED.into() }];
        state.composer.set_doc(
            Target::Composer,
            Doc(vec![code("/tmp/knox-fixture/a.ts", "one", None), Block::Paragraph { content: vec![file("b.ts")] }]),
            None,
        );
        state.chat.history.set(vec![user("u1", "run"), reply("a1", "done")]);
        state.chat.is_streaming = true;
        state.edit.code = serde_json::from_value(json!([{ "filepath": "file:///tmp/knox-fixture/a.ts", "contents": "" }])).expect("code");
    });
    assert_eq!(unnamed(&mut stage), nothing);
    stage.click("Add context");
    assert_eq!(unnamed(&mut stage), nothing);
}

#[gpui::test]
fn the_view_says_which_keys_are_its_own(cx: &mut TestAppContext) {
    let mut stage = super::open(cx);
    let takes = |stage: &mut Stage, keys: &'static str| {
        let view = stage.view.clone();
        let mut key = gpui::Keystroke::parse(keys.trim_start_matches("main-")).unwrap();
        if keys.starts_with("main-") {
            let modifiers = &mut key.modifiers;
            *(if cfg!(target_os = "macos") { &mut modifiers.platform } else { &mut modifiers.control }) = true;
        }
        stage.cx.update(|window, cx| view.read(cx).takes_key(&key, window, cx))
    };
    assert!(super::has_focus(&mut stage, Target::Composer));
    for keys in ["enter", "shift-enter", "main-enter", "escape", "tab", "shift-tab", "up", "main-backspace", "main-f", "main-.", "main-'"] {
        assert!(takes(&mut stage, keys), "{keys}");
    }
    // Those of the window, such as a new file, the palette, and accepting a diff that is not there.
    for keys in ["main-n", "main-shift-p", "main-shift-f", "main-shift-enter", "main-shift-backspace", "main-pagedown", "f1"] {
        assert!(!takes(&mut stage, keys), "{keys}");
    }
}

#[gpui::test]
fn without_a_turn_to_stop_the_key_deletes_a_word(cx: &mut TestAppContext) {
    let mut stage = super::open(cx);
    stage.cx.simulate_input("two words");
    stage.press(if cfg!(target_os = "macos") { "alt-backspace" } else { "ctrl-backspace" });
    assert_eq!(super::draft(&stage), "two ");
}
