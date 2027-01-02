// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox's own views in the window.

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
use knox_gui::field::{FieldOptions, FieldStyle, TextField};
use knox_gui::shell::Highlighter;
use knox_gui::view::KnoxView;

use super::*;
use crate::workbench::knox::gui::{Tokens, language_id};

impl Fixture {
    fn view(&self, cx: &mut VisualTestContext, page: Option<Page>) -> Option<Entity<KnoxView>> {
        self.workbench.read_with(cx, |workbench, _| workbench.knox.drawn.get(page).cloned())
    }

    /// Puts a text field in the place of the chat, with the focus.
    fn field(&self, cx: &mut VisualTestContext) -> Entity<TextField> {
        let view = self.view(cx, None).unwrap();
        let color = gpui::rgb(0x808080);
        let style = FieldStyle { font: gpui::font(".SystemUIFont"), size: 13., line_height: 20., color, placeholder: color, caret: color, selection: color, chip: (color, color) };
        let field = cx.update(|window, cx| cx.new(|cx| TextField::new(FieldOptions::line("Ask"), style, window, cx)));
        let shown = field.clone();
        view.update(cx, |view, cx| {
            view.stand_in = Some(Rc::new(move |_, _, _| shown.clone().into_any_element()));
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
        cx.run_until_parked();
        field
    }
}

#[gpui::test]
fn a_page_has_a_view_for_as_long_as_its_tab(cx: &mut TestAppContext) {
    let (fixture, cx) = open("views", cx);
    assert!(fixture.view(cx, None).is_some() && fixture.view(cx, Some(Page::Memory)).is_none());
    assert!(cx.debug_bounds("knox-chat").is_some());
    fixture.run(cx, "workbench.action.knox.openMemory");
    fixture.settle(cx);
    let memory = fixture.view(cx, Some(Page::Memory)).unwrap();
    assert_eq!(memory.read_with(cx, |view, _| view.controller().store.read(|state| state.locked_route)), Some(Page::Memory.route()));
    assert!(cx.update(|window, cx| memory.focus_handle(cx).is_focused(window)));
    fixture.run(cx, "workbench.action.knox.openMemory");
    fixture.settle(cx);
    assert_eq!(fixture.view(cx, Some(Page::Memory)).unwrap(), memory, "it is one tab with one view");

    fixture.run(cx, "workbench.action.closeActiveEditor");
    assert!(fixture.comes_true(cx, |fixture, cx| fixture.view(cx, Some(Page::Memory)).is_none()));
    assert!(fixture.view(cx, None).is_some());
    let open = fixture.workbench.read_with(cx, |workbench, _| [None, Some(Page::Memory.route())].map(|route| workbench.knox.views.get(route).is_some()));
    assert_eq!(open, [true, false]);
}

#[gpui::test]
fn the_graph_opens_on_a_checkpoint(cx: &mut TestAppContext) {
    let (fixture, cx) = open("graph", cx);
    let args = vec![json!({ "checkpointId": "c-2" })];
    fixture.workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.knox.openCheckpointGraph", args, window, cx)));
    fixture.settle(cx);
    let graph = fixture.view(cx, Some(Page::CheckpointGraph)).unwrap();
    assert_eq!(graph.read_with(cx, |view, _| view.controller().store.read(|state| state.checkpoints.selected.clone())).as_deref(), Some("c-2"));
}

#[gpui::test]
fn what_is_typed_in_knox_stays_out_of_the_editor(cx: &mut TestAppContext) {
    let (fixture, cx) = open("typing", cx);
    let uri = fixture.file("a.txt", "text\n");
    let request = knox_host::editor::ShowDocument { uri: uri.clone(), preview: Some(false), ..Default::default() };
    fixture.ask(cx, |editor| async move { editor.show_document(request).await });
    fixture.workbench.update_in(cx, |workbench, window, cx| workbench.open_knox_chat(window, cx));
    let field = fixture.field(cx);
    let focus = |cx: &mut VisualTestContext| fixture.workbench.update_in(cx, |workbench, window, _| {
        let context = workbench.key_context(window);
        ["inputFocus", "textInputFocus"].map(|key| crate::contextkey::Context::value(&context, key) == Some(&json!(true)))
    });
    assert_eq!(focus(cx), [true, false]);
    cx.simulate_input("ask");
    cx.run_until_parked();
    let text = |cx: &mut VisualTestContext| field.read_with(cx, |field, _| field.text().to_owned());
    assert_eq!(text(cx), "ask");
    for (command, expected) in [("editor.action.selectAll", "ask"), ("editor.action.clipboardCutAction", ""), ("editor.action.clipboardPasteAction", "ask"), ("undo", ""), ("redo", "ask")] {
        fixture.run(cx, command);
        cx.run_until_parked();
        assert_eq!(text(cx), expected, "{command}");
    }
    let unchanged = fixture.ask(cx, |editor| async move { editor.document_text(&uri).await });
    assert_eq!(unchanged.as_deref(), Some("text\n"));
    fixture.run(cx, "workbench.action.focusActiveEditorGroup");
    cx.run_until_parked();
    assert_eq!(focus(cx), [true, true]);
}

/// Presses the keys as the user does, so the shortcuts of the window come first.
fn press(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(&keys.replace("main", if cfg!(target_os = "macos") { "cmd" } else { "ctrl" }));
    cx.run_until_parked();
}

#[gpui::test]
fn the_chat_has_its_keys_and_the_window_the_others(cx: &mut TestAppContext) {
    let (fixture, cx) = open("keys", cx);
    let keybindings = fixture.dir.join("keybindings.json");
    fixture.workbench.update(cx, |workbench, _| workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), keybindings));
    fixture.run(cx, FOCUS_INPUT);
    cx.run_until_parked();
    let chat = fixture.view(cx, None).unwrap();
    let state = |cx: &mut VisualTestContext, read: fn(&knox_view::State) -> bool| chat.read_with(cx, |chat, _| chat.controller().store.read(read));
    cx.simulate_input("first");
    press(cx, "shift-enter");
    cx.simulate_input("second");
    press(cx, "home");
    press(cx, "backspace");
    press(cx, "enter");
    assert!(state(cx, |state| state.chat.history.first().is_some_and(|item| serde_json::to_string(&item.content).unwrap().contains("firstsecond"))), "it is sent");
    press(cx, "main-f");
    assert!(state(cx, |state| state.chat.find.open), "it finds in the chat, not in the editor");
    press(cx, "escape");
    assert!(state(cx, |state| !state.chat.find.open));

    let context = |cx: &mut VisualTestContext| {
        fixture.workbench.update_in(cx, |workbench, window, cx| {
            let part = workbench.focused_part(window, cx);
            (part, workbench.key_context(window)["focusedView"].clone())
        })
    };
    assert_eq!(context(cx), (Some(crate::workbench::part_navigation::FocusPart::AuxiliaryBar), json!(KNOX_VIEW)));
    // A shortcut that means nothing in the chat.
    press(cx, "main-shift-p");
    assert!(fixture.workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_some()));
}

#[gpui::test]
fn the_command_opens_the_chat_and_finds_in_it(cx: &mut TestAppContext) {
    let (fixture, cx) = open("find", cx);
    fixture.run(cx, FIND_IN_CHAT);
    cx.run_until_parked();
    let chat = fixture.view(cx, None).unwrap();
    assert!(chat.read_with(cx, |chat, _| chat.controller().store.read(|state| state.chat.find.open)));
    cx.simulate_input("word");
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    assert_eq!(chat.read_with(cx, |chat, _| chat.controller().store.read(|state| state.chat.find.query.clone())), "word");
}

#[gpui::test]
fn the_commands_for_selected_files_take_those_of_the_page(cx: &mut TestAppContext) {
    let (fixture, cx) = open("batch", cx);
    fixture.run(cx, OPEN_CHAT);
    cx.run_until_parked();
    let controller = fixture.view(cx, None).unwrap().read_with(cx, |chat, _| chat.controller().clone());
    let files = |is_selected: bool| {
        let file = serde_json::from_value(json!({ "filepath": "file:///a.rs", "numDiffs": 1, "selected": is_selected })).unwrap();
        controller.store.update(|state| state.panels.pending_files = vec![file]);
    };
    files(false);
    fixture.run(cx, "knox.batch.rejectSelected");
    let is_busy = || controller.store.read(|state| state.panels.batch_busy);
    assert!(!is_busy(), "none is selected");
    files(true);
    fixture.run(cx, "knox.batch.rejectSelected");
    // The editor has no such edit, so the page is empty after it.
    fixture.wait(cx, "the answer", |_| !is_busy() && controller.store.read(|state| state.panels.pending_files.is_empty()));
}

#[gpui::test]
fn files_of_the_explorer_go_along_with_the_message(cx: &mut TestAppContext) {
    let (fixture, cx) = open("drop", cx);
    let file = fixture.dir.join("a b.rs");
    std::fs::write(&file, "fn a() {}").unwrap();
    fixture.workbench.update_in(cx, |workbench, window, cx| workbench.drop_on_knox_chat(&[file], window, cx));
    cx.run_until_parked();
    let chat = fixture.view(cx, None).unwrap();
    let draft = chat.read_with(cx, |chat, _| chat.controller().store.read(|state| state.composer.doc.to_text()));
    assert!(draft.contains("a b.rs"), "{draft}");
    cx.simulate_input("why?");
    cx.run_until_parked();
    let draft = chat.read_with(cx, |chat, _| chat.controller().store.read(|state| state.composer.doc.to_text()));
    assert!(draft.ends_with("why?"), "the keyboard is in the composer: {draft}");
}

#[gpui::test]
fn the_icon_counts_what_waits_in_the_department(cx: &mut TestAppContext) {
    let (fixture, cx) = open("inbox", cx);
    let chat = fixture.view(cx, None).unwrap();
    let badge = |cx: &mut VisualTestContext| fixture.workbench.read_with(cx, |workbench, _| workbench.knox_inbox_badge().map(|badge| (badge.number, badge.description)));
    assert_eq!(badge(cx), None);
    let item = |id: &str| json!({ "id": id, "kind": "decision", "title": "Which name?", "from": "manager", "blocking": [], "createdAt": 0 });
    let board: knox_types::protocol::org::OrgBoardSnapshot = serde_json::from_value(json!({ "enabled": true, "ok": true, "inbox": [item("DR-1"), item("DR-2"), item("DR-3")] })).unwrap();
    for _ in 0..500 {
        // Again until it is seen: the window still loads the board of its folder, which has none.
        chat.update(cx, |chat, _| chat.controller().store.update(|state| state.org.board = Some(Arc::new(board.clone().into()))));
        cx.run_until_parked();
        if badge(cx).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(badge(cx), Some((3, "3 Department items need you".to_owned())));
}

#[gpui::test]
fn the_views_follow_the_theme_and_the_language(cx: &mut TestAppContext) {
    let (fixture, cx) = open("look", cx);
    let looks = Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = looks.clone();
    let view = fixture.view(cx, None).unwrap();
    view.update(cx, |view, cx| {
        view.stand_in = Some(Rc::new(move |ui, _, _| {
            seen.borrow_mut().push((ui.kind, ui.language));
            div().into_any_element()
        }));
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(looks.borrow().last(), Some(&(knox_gui::look::Kind::Dark, Language::English)));
    fixture.workbench.update(cx, |workbench, _| {
        workbench.theme.kind = ThemeKind::Light;
        workbench.knox_look_changed();
    });
    fixture.settle(cx);
    assert_eq!(looks.borrow().last(), Some(&(knox_gui::look::Kind::Light, Language::English)));
    fixture.run(cx, TOGGLE_LANGUAGE);
    for _ in 0..500 {
        cx.run_until_parked();
        if looks.borrow().last() == Some(&(knox_gui::look::Kind::Light, Language::Chinese)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("{:?}", looks.borrow().last());
}

#[gpui::test]
fn the_globe_switches_the_editor_and_knox_at_once(cx: &mut TestAppContext) {
    let (fixture, cx) = open("globe", cx);
    let argv = fixture.dir.join("argv.json");
    fixture.workbench.update(cx, |workbench, cx| {
        workbench.output.argv_file = argv.clone();
        // The language is not only that of the chat.
        workbench.set_part_hidden(Part::AuxiliaryBar, true, cx);
    });
    fixture.settle(cx);
    let press = |cx: &mut VisualTestContext| {
        let globe = cx.debug_bounds(SWITCH_LANGUAGE).expect("the globe is in the title bar");
        cx.simulate_click(globe.center(), gpui::Modifiers::default());
        fixture.settle(cx);
    };
    // The title of a command, which the window keeps, and one that it asks for when it draws; the language of Knox and of the next start.
    let shown = |cx: &mut VisualTestContext| {
        fixture.workbench.update_in(cx, |workbench, window, _| {
            let save = workbench.quick_access.menu.iter().find(|item| item.id == "workbench.action.files.save").unwrap().title.clone();
            let menus: Vec<String> = workbench.menubar(window).menus.into_iter().map(|(title, _)| title).collect();
            (save, menus[0].clone(), workbench.knox_language(), crate::nls::user_locale(None, &workbench.output.argv_file))
        })
    };
    let starts = |cx: &mut VisualTestContext| fixture.workbench.read_with(cx, |workbench, _| workbench.extension_host_starts);

    let (save, file, ..) = shown(cx);
    let before = starts(cx);
    press(cx);
    let (chinese_save, chinese_file, language, locale) = shown(cx);
    assert_eq!((chinese_save.as_str(), language, locale.as_str()), ("保存", "zh", "zh-cn"));
    assert!(chinese_file.contains("文件"), "{chinese_file}");
    assert_eq!(starts(cx), before + 1, "the extensions follow");

    // A commit message that is begun would be lost with the extension host, which therefore asks.
    fixture.workbench.update(cx, |workbench, _| {
        let input = crate::scm::Input { value: "Fix the".into(), ..Default::default() };
        workbench.scm.model.providers.push(crate::scm::Provider { input, ..Default::default() });
    });
    press(cx);
    assert_eq!(shown(cx), (save, file, "en", "en".to_owned()));
    fixture.workbench.read_with(cx, |workbench, _| {
        let asked = workbench.notifications.model.items.iter().filter(|item| item.message.raw.starts_with("Extensions show")).count();
        assert_eq!((asked, workbench.dialogs.len()), (1, 0));
    });
    assert_eq!(starts(cx), before + 1);
    assert!(!cx.did_quit());
}

#[test]
fn code_is_coloured_as_in_the_editor_while_it_streams() {
    let app_root = Path::new(env!("VSCODE_SRC"));
    let extensions = ["theme-defaults", "javascript", "typescript-basics", "rust", "json"].map(|name| exthost::scan::scan_extension(&app_root.join("extensions").join(name), true).unwrap());
    let languages = crate::languages::Languages::new(&extensions);
    let id = |language: &str, path: Option<&str>| language_id(&languages, language, path);
    assert_eq!((id("rust", None), id("rs", None), id("Rust", None), id("TypeScript", None)), (Some("rust".into()), Some("rust".into()), Some("rust".into()), Some("typescript".into())));
    assert_eq!((id("", Some("src/a.rs")), id("nope", Some("b.ts")), id("", None), id("nope", None)), (Some("rust".into()), Some("typescript".into()), None, None));

    let theme = Rc::new(crate::theme::load_theme(&extensions, "Dark Modern").unwrap());
    let tokens = || Tokens::new(theme.clone(), languages.grammars.grammar("rust").unwrap());
    let lines = |text: &str| text.split('\n').map(str::to_owned).collect::<Vec<_>>();
    let all = |tokens: &mut Tokens, lines: &[String]| (0..lines.len()).map(|line| tokens.styles(lines, line)).collect::<Vec<_>>();
    let mut streamed = tokens();
    // The end of a comment and of a string changes the lines after it.
    let steps = [("/* a", 0), ("/* a\n\tlet", 1), ("/* a */\n\tlet b = \"x\";", 0), ("/* a */\n\tlet b = \"x\";\nfn c() {}\n", 2), ("/* a */\n\tlet b", 1)];
    for (text, first) in steps {
        let lines = lines(text);
        streamed.changed(&lines, first);
        let mut whole = tokens();
        whole.changed(&lines, 0);
        assert_eq!(all(&mut streamed, &lines), all(&mut whole, &lines), "{text}");
        assert!(all(&mut whole, &lines).iter().flatten().all(|(range, _)| range.end <= text.len()));
    }
    let lines = lines("\tlet b = 1;");
    let mut tokens = tokens();
    tokens.changed(&lines, 0);
    let styles = tokens.styles(&lines, 0);
    assert!(styles.iter().any(|(range, _)| lines[0][range.clone()].contains("let")), "{styles:?}");
}
