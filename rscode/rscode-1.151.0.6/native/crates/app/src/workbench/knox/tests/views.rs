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
    cx.run_until_parked();
    let memory = fixture.view(cx, Some(Page::Memory)).unwrap();
    assert_eq!(memory.read_with(cx, |view, _| view.controller().store.read(|state| state.locked_route)), Some(Page::Memory.route()));
    assert!(cx.update(|window, cx| memory.focus_handle(cx).is_focused(window)));
    fixture.run(cx, "workbench.action.knox.openMemory");
    cx.run_until_parked();
    assert_eq!(fixture.view(cx, Some(Page::Memory)).unwrap(), memory, "it is one tab with one view");

    fixture.run(cx, "workbench.action.closeActiveEditor");
    cx.run_until_parked();
    assert!(fixture.view(cx, Some(Page::Memory)).is_none() && fixture.view(cx, None).is_some());
    let open = fixture.workbench.read_with(cx, |workbench, _| [None, Some(Page::Memory.route())].map(|route| workbench.knox.views.get(route).is_some()));
    assert_eq!(open, [true, false]);
}

#[gpui::test]
fn the_graph_opens_on_a_checkpoint(cx: &mut TestAppContext) {
    let (fixture, cx) = open("graph", cx);
    let args = vec![json!({ "checkpointId": "c-2" })];
    fixture.workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.knox.openCheckpointGraph", args, window, cx)));
    cx.run_until_parked();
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
    cx.run_until_parked();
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
