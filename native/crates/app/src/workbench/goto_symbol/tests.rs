use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};

use super::*;
use crate::commands::Outcome;
use crate::host_sync::{HostMessage, HostSync};
use crate::languages::Languages;
use crate::theme::load_theme;

/// A folder with `a.txt` holding `text`, open with the cursor at the start, and one definition provider.
pub(in crate::workbench) fn open<'a>(cx: &'a mut TestAppContext, name: &str, text: &str) -> (gpui::Entity<Workbench>, &'a mut VisualTestContext, Receiver<HostMessage>, PathBuf) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-goto-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), text).unwrap();
    let workspace = config::workspace::Workspace::folder(dir.clone());
    // The user data lives outside the workspace, as the app's does: a setting written would otherwise add a folder
    // the explorer draws, which only a file watcher, absent here, would tell it about.
    let user = std::env::temp_dir().join(format!("code-gpui-goto-{name}-{}-data", std::process::id())).join("User");
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), user, Some(workspace.clone()))));
    let (sender, receiver) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(sender), cx);
        workbench.watch_editor_focus(window, cx);
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        window.focus(&workbench.editor_focus, cx);
        workbench.language_features.register(DEFINITION.register, vec![json!(7), json!("*")]);
        workbench.language_features.register(REFERENCES.register, vec![json!(8), json!("*")]);
        workbench
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (workbench, cx, receiver, dir)
}

/// Answers every `method` call sent since the last answer with `answer`.
pub(in crate::workbench) fn answer(receiver: &Receiver<HostMessage>, method: &str, answer: Value, cx: &mut VisualTestContext) {
    for message in receiver.try_iter() {
        if message.method == method {
            let _ = message.reply.expect("a call").send(Ok(answer.clone()));
        }
    }
    cx.run_until_parked();
}

pub(in crate::workbench) fn link(dir: &Path, line: usize, start: usize, end: usize) -> Value {
    json!({ "uri": exthost::scan::file_uri(&dir.join("a.txt")), "range": { "startLineNumber": line, "startColumn": start, "endLineNumber": line, "endColumn": end } })
}

pub(in crate::workbench) fn run(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, command: &str) {
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command(command, vec![], window, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn execute_definition_provider_sorts_and_drops_duplicates(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "execute", "foo\nbar foo\n");
    let uri = json!({ "scheme": "file", "path": dir.join("a.txt").to_string_lossy() });
    let outcome = workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("_executeDefinitionProvider", vec![uri, json!({ "lineNumber": 2, "column": 6 })], window, cx));
    cx.run_until_parked();
    answer(&receiver, "$provideDefinition", json!([link(&dir, 2, 5, 8), link(&dir, 1, 1, 4), link(&dir, 2, 5, 8)]), cx);
    let Outcome::Pending(mut result) = outcome else { panic!("the providers answer later") };
    let links = result.try_recv().unwrap().unwrap().unwrap();
    let lines: Vec<_> = links.as_array().unwrap().iter().map(|link| link["range"]["startLineNumber"].clone()).collect();
    assert_eq!(lines, [json!(1), json!(2)]);
}

#[gpui::test]
fn one_definition_moves_the_cursor_and_none_shows_a_message(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "reveal", "foo\nbar foo\n");
    run(&workbench, cx, "cursorDown");
    run(&workbench, cx, "editor.action.revealDefinition");
    answer(&receiver, "$provideDefinition", json!([link(&dir, 1, 1, 4)]), cx);
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.active().unwrap().selection().head, Position::new(0, 0));
        assert!(workbench.goto_symbol.highlight.is_some());
    });
    run(&workbench, cx, "editor.action.revealDefinition");
    answer(&receiver, "$provideDefinition", json!([]), cx);
    workbench.read_with(cx, |workbench, _| assert!(workbench.editor_message_visible()));
}

/// The cursor on `line`, moved by a key.
fn move_to_line(workbench: &gpui::Entity<Workbench>, line: usize, cx: &mut VisualTestContext) {
    use crate::workbench::model_events::Cursor;
    workbench.update(cx, |workbench, cx| {
        workbench.editors.active_mut().unwrap().move_to(Position::new(line, 0), false);
        workbench.cursor_position_changed(Cursor { moved: true, source: "keyboard", reveal: crate::editor::Reveal::Nothing }, cx);
    });
    cx.run_until_parked();
}

/// The active editor's file name and cursor line.
fn place(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> (String, usize) {
    workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        (editor.document().name(), editor.selection().head.line)
    })
}

/// rscode#1560: a definition in the same file is a jump (goToCommands.ts `_openReference`, `selectionSource`): Go Back
/// returns to the line it left, however near, and the host hears the new selection and visible lines.
#[gpui::test]
fn go_back_returns_from_a_definition_in_the_same_file(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "back-same-file", &"foo\n".repeat(200));
    let at = |line: usize| ("a.txt".to_string(), line);
    for definition in [150, 105] {
        move_to_line(&workbench, 99, cx);
        run(&workbench, cx, "editor.action.revealDefinition");
        answer(&receiver, "$provideDefinition", json!([link(&dir, definition, 1, 4)]), cx);
        assert_eq!(place(&workbench, cx), at(definition - 1));
        let sent: Vec<Value> = receiver.try_iter().filter(|message| message.method == "$acceptEditorPropertiesChanged").map(|message| message.args[1].clone()).collect();
        let selections: Vec<&Value> = sent.iter().map(|sent| &sent["selections"]).filter(|selections| !selections.is_null()).collect();
        let selection = json!({ "selectionStartLineNumber": definition, "selectionStartColumn": 1, "positionLineNumber": definition, "positionColumn": 1 });
        assert_eq!(selections, [&json!({ "selections": [selection], "source": "code.jump" })]);
        assert!(sent.iter().any(|sent| !sent["visibleRanges"].is_null()), "line {definition} is revealed");
        run(&workbench, cx, "workbench.action.navigateBack");
        assert_eq!(place(&workbench, cx), at(99), "back from line {definition}");
        run(&workbench, cx, "workbench.action.navigateForward");
        assert_eq!(place(&workbench, cx), at(definition - 1));
    }
}

/// historyService.ts `handleActiveEditorSelectionChange`: a jump to another file adds the line it left and its target to
/// the navigation locations. The host knows the editor before it hears its selection.
#[gpui::test]
fn a_definition_in_another_file_is_a_navigation_location(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "back-other-file", &"foo\n".repeat(200));
    std::fs::write(dir.join("b.txt"), "foo\n".repeat(200)).unwrap();
    move_to_line(&workbench, 99, cx);
    run(&workbench, cx, "editor.action.revealDefinition");
    let mut definition = link(&dir, 50, 1, 4);
    definition["uri"] = exthost::scan::file_uri(&dir.join("b.txt"));
    answer(&receiver, "$provideDefinition", json!([definition]), cx);
    assert_eq!(place(&workbench, cx), ("b.txt".to_string(), 49));
    let sent: Vec<&str> = receiver.try_iter().filter(|message| message.method == "$acceptDocumentsAndEditorsDelta" || message.args.get(1).is_some_and(|sent| !sent["selections"].is_null())).map(|message| message.method).collect();
    assert_eq!(sent.last(), Some(&"$acceptEditorPropertiesChanged"));
    assert!(sent.contains(&"$acceptDocumentsAndEditorsDelta"), "{sent:?}");
    run(&workbench, cx, "workbench.action.navigateBackInNavigationLocations");
    assert_eq!(place(&workbench, cx), ("a.txt".to_string(), 99));
    run(&workbench, cx, "workbench.action.navigateForwardInNavigationLocations");
    assert_eq!(place(&workbench, cx), ("b.txt".to_string(), 49));
}

/// The same with the cursor of the other file already on the definition.
#[gpui::test]
fn a_definition_at_the_cursor_of_another_file_is_a_navigation_location(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "back-same-cursor", &"foo\n".repeat(200));
    std::fs::write(dir.join("b.txt"), "foo\n".repeat(200)).unwrap();
    let mut show = |name: &str, line: usize| {
        workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join(name), true, window, cx));
        move_to_line(&workbench, line, cx);
    };
    show("b.txt", 49);
    show("a.txt", 99);
    run(&workbench, cx, "editor.action.revealDefinition");
    let mut definition = link(&dir, 50, 1, 4);
    definition["uri"] = exthost::scan::file_uri(&dir.join("b.txt"));
    answer(&receiver, "$provideDefinition", json!([definition]), cx);
    assert_eq!(place(&workbench, cx), ("b.txt".to_string(), 49));
    run(&workbench, cx, "workbench.action.navigateBackInNavigationLocations");
    assert_eq!(place(&workbench, cx), ("a.txt".to_string(), 99));
}

/// historyService.ts `recentlyUsedEditorsStack`: a jump to another file ends the walk through the recently used editors.
#[gpui::test]
fn a_definition_in_another_file_ends_the_recently_used_walk(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "recently-used", "foo\n");
    for name in ["b.txt", "c.txt"] {
        std::fs::write(dir.join(name), "foo\nfoo\n").unwrap();
        workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join(name), true, window, cx));
        cx.run_until_parked();
    }
    run(&workbench, cx, "workbench.action.openPreviousRecentlyUsedEditor");
    assert_eq!(place(&workbench, cx).0, "b.txt");
    run(&workbench, cx, "editor.action.revealDefinition");
    let mut definition = link(&dir, 2, 1, 4);
    definition["uri"] = exthost::scan::file_uri(&dir.join("c.txt"));
    answer(&receiver, "$provideDefinition", json!([definition]), cx);
    assert_eq!(place(&workbench, cx), ("c.txt".to_string(), 1));
    run(&workbench, cx, "workbench.action.openPreviousRecentlyUsedEditor");
    assert_eq!(place(&workbench, cx).0, "b.txt");
}

/// An extension's selection in another visible group does not: `with_host_editor` activates that group only meanwhile.
#[gpui::test]
fn a_host_selection_in_another_group_keeps_the_recently_used_walk(cx: &mut TestAppContext) {
    let (workbench, cx, _receiver, dir) = open(cx, "walk-other-group", "foo\nfoo\n");
    let beside = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    run(&workbench, cx, "workbench.action.splitEditor");
    for name in ["b.txt", "c.txt"] {
        std::fs::write(dir.join(name), "foo\n").unwrap();
        workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join(name), true, window, cx));
        cx.run_until_parked();
    }
    run(&workbench, cx, "workbench.action.openPreviousRecentlyUsedEditor");
    assert_eq!(place(&workbench, cx).0, "b.txt");
    let selection = json!([{ "selectionStartLineNumber": 2, "selectionStartColumn": 1, "positionLineNumber": 2, "positionColumn": 1 }]);
    workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", "$trySetSelections", &[json!(beside), selection], window, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(place(&workbench, cx).0, "b.txt");
    run(&workbench, cx, "workbench.action.openPreviousRecentlyUsedEditor");
    assert_eq!(place(&workbench, cx).0, "a.txt");
}

/// rscode#1150: a definition in a content provider's document (`jar:` of the Kotlin server) opens once the host gives
/// its text, as `ITextModelService.createModelReference` resolves it, at the definition.
#[gpui::test]
fn a_definition_in_a_content_provider_document_opens_with_its_text(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, _dir) = open(cx, "provider", "foo\nbar foo\n");
    let uri = json!({ "scheme": "jar", "path": "/libs/stdlib-sources.jar!/kotlin/io/Console.kt" });
    let target = json!({ "uri": uri, "range": { "startLineNumber": 2, "startColumn": 5, "endLineNumber": 2, "endColumn": 12 } });
    run(&workbench, cx, "editor.action.revealDefinition");
    answer(&receiver, "$provideDefinition", json!([target]), cx);
    let asked = receiver.try_iter().find(|message| message.method == "resolveTextContent").expect("asked the host for the text");
    assert_eq!(asked.args, [uri]);
    let _ = asked.reply.expect("a call").send(Ok(json!("package kotlin.io\nfun println() {}\n")));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        assert!(editor.document().is("jar", Path::new("/libs/stdlib-sources.jar!/kotlin/io/Console.kt")));
        assert_eq!(editor.document().lines[1], "fun println() {}");
        assert_eq!(editor.selection().head, Position::new(1, 4));
    });
}

/// goToCommands.ts `_openReference` with `openToSide`, and referencesController.ts `openReference` from the peek
/// (Cmd+Enter): both open the result in SIDE_GROUP, a new group beside the active one.
#[gpui::test]
fn open_to_the_side_opens_the_result_in_a_group_beside(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "aside", "foo\nbar foo\nfoo\n");
    run(&workbench, cx, "cursorDown");
    run(&workbench, cx, "editor.action.revealDefinitionAside");
    answer(&receiver, "$provideDefinition", json!([link(&dir, 1, 1, 4)]), cx);
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.groups_in_grid_order().len(), 2);
        assert_eq!(workbench.editors.id, workbench.groups_in_grid_order()[1]);
        assert_eq!(workbench.editors.active().unwrap().selection().head, Position::new(0, 0));
    });
    run(&workbench, cx, "workbench.action.focusFirstEditorGroup");
    run(&workbench, cx, "editor.action.peekDefinition");
    answer(&receiver, "$provideDefinition", json!([link(&dir, 3, 1, 4), link(&dir, 2, 5, 8)]), cx);
    run(&workbench, cx, "openReferenceToSide");
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.groups_in_grid_order().len(), 2, "the side group is reused");
        assert_eq!(workbench.editors.id, workbench.groups_in_grid_order()[1]);
    });
}

#[gpui::test]
fn several_definitions_open_the_peek_and_escape_closes_it(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "peek", "foo\nbar foo\nfoo\n");
    run(&workbench, cx, "editor.action.revealDefinition");
    answer(&receiver, "$provideDefinition", json!([link(&dir, 2, 5, 8), link(&dir, 3, 1, 4)]), cx);
    workbench.read_with(cx, |workbench, _| assert!(workbench.references_peek_visible()));
    run(&workbench, cx, "goToNextReference");
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.editors.active().unwrap().selection().head, Position::new(2, 0)));
    run(&workbench, cx, "closeReferenceSearch");
    workbench.read_with(cx, |workbench, _| assert!(!workbench.references_peek_visible()));
}

#[gpui::test]
fn goto_preference_walks_the_results_with_f12(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "walk", "foo\nbar foo\nfoo\n");
    workbench.update(cx, |workbench, _| {
        let value = json!("goto");
        workbench.settings.lock().unwrap().update_value("editor.gotoLocation.multipleDefinitions", Some(&value), config::service::Target::User, None, &[]).unwrap();
    });
    run(&workbench, cx, "editor.action.revealDefinition");
    answer(&receiver, "$provideDefinition", json!([link(&dir, 2, 5, 8), link(&dir, 3, 1, 4)]), cx);
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.editors.active().unwrap().selection().head, Position::new(1, 4)));
    run(&workbench, cx, "editor.gotoNextSymbolFromResult");
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.active().unwrap().selection().head, Position::new(2, 0));
        assert!(workbench.goto_symbol.navigation.is_some());
    });
}

/// Cmd on macOS, Ctrl elsewhere.
fn cmd() -> gpui::Modifiers {
    crate::keybindings::ctrl_cmd_key()
}

/// #937: clickLinkGesture.ts `createOptions` on each OS. Off macOS, GPUI's `platform` is Super, which is no modifier of
/// the gesture.
#[test]
fn the_link_modifiers_follow_the_os() {
    use crate::keybindings::Os::{Linux, Macintosh, Windows};
    use crate::workbench::goto_definition_link::link_modifiers_on;
    let (ctrl, meta, alt) = (gpui::Modifiers::control(), gpui::Modifiers::command(), gpui::Modifiers::alt());
    let on = |os, multi_cursor_is_ctrl_cmd| [ctrl, meta, alt].map(|modifiers| link_modifiers_on(os, multi_cursor_is_ctrl_cmd, modifiers));
    let (trigger, side, none) = ((true, false), (false, true), (false, false));
    assert_eq!(on(Macintosh, false), [none, trigger, side]);
    assert_eq!(on(Macintosh, true), [none, side, trigger]);
    for os in [Linux, Windows] {
        assert_eq!(on(os, false), [trigger, none, side], "{os:?}");
        assert_eq!(on(os, true), [side, none, trigger], "{os:?}");
    }
}

/// goToDefinitionAtPosition.ts: Cmd over a word with one definition links it with a preview of the definition's
/// source; releasing Cmd removes the link, a Cmd+click goes to the definition.
#[gpui::test]
fn cmd_over_a_word_links_it_and_cmd_click_goes_to_the_definition(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "link", "function foo() {\n  return 1;\n}\nfoo();\n");
    workbench.update(cx, |workbench, cx| workbench.definition_link_mouse_moved(3, 1.2, cmd(), false, cx));
    cx.run_until_parked();
    let definition = json!({ "uri": { "scheme": "file", "path": dir.join("a.txt").to_string_lossy() }, "range": { "startLineNumber": 1, "startColumn": 1, "endLineNumber": 3, "endColumn": 2 } });
    answer(&receiver, "$provideDefinition", json!([definition]), cx);
    workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        assert_eq!(workbench.definition_link_styles(editor, 3, 4).iter().map(|(range, _)| range.clone()).collect::<Vec<_>>(), [0..3]);
        let anchor = super::super::content_hover::Anchor { model_id: editor.model_id, line: 3, start: 1, end: 2 };
        let parts = workbench.definition_link_hover_parts(editor, anchor);
        let super::super::content_hover::PartContent::Markdown(value) = &parts[0].content else { panic!("a markdown part") };
        assert_eq!(value[0]["value"], "\n```plaintext\nfunction foo() {\n  return 1;\n}\n```\n");
    });
    // The same word asks no provider again.
    workbench.update(cx, |workbench, cx| workbench.definition_link_mouse_moved(3, 2.4, cmd(), false, cx));
    assert!(receiver.try_iter().all(|message| message.method != "$provideDefinition"));
    workbench.update(cx, |workbench, cx| workbench.definition_link_modifiers_changed(gpui::Modifiers::default(), cx));
    workbench.read_with(cx, |workbench, _| assert!(workbench.definition_link_styles(workbench.editors.active().unwrap(), 3, 4).is_empty()));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.definition_link_mouse_down(3, cmd());
        workbench.definition_link_mouse_up(3, 1.2, cmd(), 1, window, cx);
    });
    cx.run_until_parked();
    answer(&receiver, "$provideDefinition", json!([definition]), cx);
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.editors.active().unwrap().selection().head, Position::new(0, 0)));
}

/// inlayHintsLocations.ts `goToDefinitionWithLocation` (sticky scroll's Cmd+click): the providers are asked at the
/// span's start, the cursor stays where it is when nothing is found, and the peek opens over the span
/// (zoneWidget.ts `show` selects it).
#[gpui::test]
fn go_to_definition_with_location_asks_at_the_span_and_keeps_the_cursor(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "with-location", "foo\nbar foo\nfoo\n");
    run(&workbench, cx, "cursorDown");
    let span = Position::new(0, 0)..Position::new(0, 3);
    workbench.update_in(cx, |workbench, window, cx| workbench.go_to_definition_with_location(span.clone(), false, window, cx));
    cx.run_until_parked();
    let asked: Vec<_> = receiver.try_iter().filter(|message| message.method == "$provideDefinition").collect();
    assert!(asked[0].args.contains(&json!({ "lineNumber": 1, "column": 1 })), "asked at {:?}", asked[0].args);
    for message in asked {
        let _ = message.reply.expect("a call").send(Ok(json!([])));
    }
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.active().unwrap().selection().head, Position::new(1, 0));
        assert!(!workbench.editor_message_visible(), "the gesture's action is muted");
    });
    workbench.update_in(cx, |workbench, window, cx| workbench.go_to_definition_with_location(span.clone(), false, window, cx));
    cx.run_until_parked();
    answer(&receiver, "$provideDefinition", json!([link(&dir, 2, 5, 8), link(&dir, 3, 1, 4)]), cx);
    workbench.read_with(cx, |workbench, _| {
        assert!(workbench.references_peek_visible());
        let selection = workbench.editors.active().unwrap().selection();
        assert_eq!((selection.anchor, selection.head), (span.start, span.end));
    });
}

/// Several definitions link the word with a count; without Cmd, or past the line's end, nothing is asked.
#[gpui::test]
fn several_definitions_link_the_word_with_a_count(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "link-count", "foo\nbar foo\n");
    workbench.update(cx, |workbench, cx| {
        workbench.definition_link_mouse_moved(1, 5.5, gpui::Modifiers::default(), false, cx);
        workbench.definition_link_mouse_moved(1, 7.5, cmd(), false, cx);
    });
    cx.run_until_parked();
    assert!(receiver.try_iter().all(|message| message.method != "$provideDefinition"));
    workbench.update(cx, |workbench, cx| workbench.definition_link_mouse_moved(1, 5.5, cmd(), false, cx));
    cx.run_until_parked();
    answer(&receiver, "$provideDefinition", json!([link(&dir, 1, 1, 4), link(&dir, 2, 5, 8)]), cx);
    workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        assert_eq!(workbench.definition_link_styles(editor, 1, 4).iter().map(|(range, _)| range.clone()).collect::<Vec<_>>(), [4..7]);
        let anchor = super::super::content_hover::Anchor { model_id: editor.model_id, line: 1, start: 5, end: 6 };
        let super::super::content_hover::PartContent::Markdown(value) = &workbench.definition_link_hover_parts(editor, anchor)[0].content else { panic!("a markdown part") };
        assert_eq!(value[0]["value"], "Click to show 2 definitions.");
    });
}

/// hoverActions.ts ShowDefinitionPreviewHoverAction: the hover at the cursor shows the definition's preview; a cursor
/// move removes the link.
#[gpui::test]
fn show_definition_preview_hover_shows_the_preview_at_the_cursor(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "preview-hover", "const foo = 1;\nfoo;\n");
    run(&workbench, cx, "cursorDown");
    run(&workbench, cx, "editor.action.showDefinitionPreviewHover");
    answer(&receiver, "$provideDefinition", json!([link(&dir, 1, 7, 10)]), cx);
    workbench.read_with(cx, |workbench, _| {
        let shown = workbench.content_hover.shown.as_ref().expect("the hover shows");
        let super::super::content_hover::PartContent::Markdown(value) = &shown.parts[0].content else { panic!("a markdown part") };
        assert_eq!(value[0]["value"], "\n```plaintext\nfoo\n```\n");
    });
    run(&workbench, cx, "cursorRight");
    workbench.read_with(cx, |workbench, _| assert!(workbench.definition_link_styles(workbench.editors.active().unwrap(), 1, 4).is_empty()));
}

/// goToCommands.ts `getPreviewValue` reads the target through `textModelResolverService.createModelReference`, the
/// open model whichever group shows it: a dirty target in another group previews its unsaved text, not the disk's.
#[gpui::test]
fn the_definition_preview_of_a_dirty_file_in_another_group_is_its_unsaved_text(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "preview-other-group", "const foo = 1;\n");
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("type", vec![json!({ "text": "x" })], window, cx)));
    crate::workbench::editor_groups::tests::move_active_editor_to_another_group(&workbench, cx);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("type", vec![json!({ "text": "foo" })], window, cx)));
    run(&workbench, cx, "cursorHome");
    run(&workbench, cx, "editor.action.showDefinitionPreviewHover");
    answer(&receiver, "$provideDefinition", json!([link(&dir, 1, 1, 5)]), cx);
    workbench.read_with(cx, |workbench, _| {
        let shown = workbench.content_hover.shown.as_ref().expect("the hover shows");
        let super::super::content_hover::PartContent::Markdown(value) = &shown.parts[0].content else { panic!("a markdown part") };
        assert_eq!(value[0]["value"], "\n```plaintext\nxcon\n```\n");
    });
    std::fs::remove_dir_all(dir).unwrap();
}
