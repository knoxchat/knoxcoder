use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use crate::host_sync::{HostMessage, HostSync};
use crate::editor::Position;
use crate::languages::Languages;
use crate::merge_editor::Input;
use crate::theme::load_theme;
use crate::workbench::Workbench;

fn workbench_in<'a>(name: &str, cx: &'a mut TestAppContext) -> (PathBuf, gpui::Entity<Workbench>, Receiver<HostMessage>, &'a mut VisualTestContext) {
    workbench_with_folder(name, false, cx)
}

/// `workbench_in`, with the files' folder open as the workspace when `folder` is set.
fn workbench_with_folder<'a>(name: &str, folder: bool, cx: &'a mut TestAppContext) -> (PathBuf, gpui::Entity<Workbench>, Receiver<HostMessage>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("base.txt"), "one\ntwo\nthree").unwrap();
    std::fs::write(dir.join("incoming.txt"), "one\nTWO incoming\nthree").unwrap();
    std::fs::write(dir.join("current.txt"), "one\nTWO current\nthree").unwrap();
    std::fs::write(dir.join("result.txt"), "one\n<<<<<<< HEAD\nTWO current\n=======\nTWO incoming\n>>>>>>> theirs\nthree").unwrap();
    let (sender, receiver) = channel();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let workspace = folder.then(|| config::workspace::Workspace::folder(dir.clone()));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), workspace, Languages::new(&[]), settings, HostSync::new(sender), cx));
    (dir, workbench, receiver, cx)
}

fn file_uri(path: &Path) -> Value {
    crate::editor::uri_value("file", path)
}

fn run(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, command: &str, args: Vec<Value>) {
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, args, window, cx)));
    cx.run_until_parked();
}

#[gpui::test]
fn merge_diff_algorithm_applies_to_inputs_and_result(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("merge-algorithm", cx);
    std::fs::write(dir.join("base.txt"), "").unwrap();
    for file in ["incoming.txt", "current.txt", "result.txt"] {
        std::fs::write(dir.join(file), "added\n").unwrap();
    }
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.diffAlgorithm", Some(&json!("advanced"))).unwrap());
    run(&workbench, cx, "_open.mergeEditor", vec![json!({
        "base": file_uri(&dir.join("base.txt")),
        "input1": { "uri": file_uri(&dir.join("incoming.txt")) },
        "input2": { "uri": file_uri(&dir.join("current.txt")) },
        "output": file_uri(&dir.join("result.txt")),
    })]);
    workbench.update(cx, |workbench, _| {
        for (algorithm, insertion) in [(None, true), (Some("advanced"), false), (Some("advanced-wasm"), true)] {
            if let Some(value) = algorithm {
                workbench.settings.lock().unwrap().update_value_derived("mergeEditor.diffAlgorithm", Some(&json!(value))).unwrap();
            }
            assert!(workbench.sync_merge());
            let model = workbench.editors.active_merge().unwrap().model.as_ref().unwrap();
            assert_eq!(model.ranges[0].base.is_empty(), insertion);
            assert_eq!(model.result_diffs[0].original.is_empty(), insertion);
        }
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn open_merge_editor_resets_the_conflict_and_accepts_incoming(cx: &mut TestAppContext) {
    let (dir, workbench, receiver, cx) = workbench_in("merge-open", cx);
    let args = json!({
        "base": file_uri(&dir.join("base.txt")),
        "input1": { "uri": file_uri(&dir.join("incoming.txt")), "title": "Incoming", "description": "theirs" },
        "input2": { "uri": file_uri(&dir.join("current.txt")), "title": "Current", "detail": "HEAD" },
        "output": file_uri(&dir.join("result.txt")),
    });
    run(&workbench, cx, "_open.mergeEditor", vec![args]);

    let (name, result, unhandled, cursor) = workbench.read_with(cx, |workbench, _| {
        let name = workbench.editor_name(&workbench.editors.editors[0]);
        let result = workbench.merge_result().unwrap();
        let unhandled = workbench.editors.active_merge().unwrap().model.as_ref().unwrap().unhandled_count();
        (name, result.document().lines.join("\n"), unhandled, result.selection().head)
    });
    assert_eq!(name, "Merging: result.txt");
    {
        let _pack = crate::nls::test_pack::set(json!({
            "vs/workbench/contrib/mergeEditor/browser/mergeEditorInput": {"name": "Scalanie: {0}"},
            "vs/workbench/contrib/mergeEditor/browser/view/conflictActions": {"accept": "Akceptuj {0}"}
        }));
        workbench.read_with(cx, |workbench, _| {
            let merge = workbench.editors.active_merge().unwrap();
            assert_eq!(merge.name(), "Scalanie: result.txt");
            let actions = super::input_actions(merge, merge.model.as_ref().unwrap(), Input::One, 0, true);
            assert_eq!(actions[0].0, "Akceptuj Incoming");
        });
    }
    assert_eq!(cursor, Position::new(0, 0), "the reset leaves the result's cursor at Ln 1, Col 1");
    assert!(cx.debug_bounds("editor-status-workbench.action.editor.changeEOL").is_some(), "the result's status entries show");
    assert!(cx.debug_bounds("editor-status-workbench.action.editor.changeEncoding").is_none(), "`toEditorWithEncodingSupport` of a merge editor is null");
    // mergeEditorInputModel.ts: conflict markers reset the result to base with the conflict unhandled.
    assert_eq!(result, "one\ntwo\nthree");
    assert_eq!(unhandled, 1);

    let opened = receiver.try_iter().filter(|message| message.method == "$acceptTabOperation").map(|message| message.args[0].clone()).filter(|operation| operation["kind"] == 0).last().unwrap();
    assert_eq!(opened["tabDto"]["input"]["kind"], 3);
    assert_eq!(opened["tabDto"]["input"]["result"]["path"], file_uri(&dir.join("result.txt"))["path"]);

    run(&workbench, cx, "merge.goToNextUnhandledConflict", Vec::new());
    run(&workbench, cx, "merge.toggleActiveConflictInput1", Vec::new());
    let (result, unhandled) = workbench.read_with(cx, |workbench, _| {
        let result = workbench.editors.active().unwrap().document().lines.join("\n");
        (result, workbench.editors.active_merge().unwrap().model.as_ref().unwrap().unhandled_count())
    });
    assert_eq!(result, "one\nTWO incoming\nthree");
    assert_eq!(unhandled, 0);

    run(&workbench, cx, "merge.acceptAllInput2", Vec::new());
    let result = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines.join("\n"));
    assert_eq!(result, "one\nTWO incoming\nTWO current\nthree");

    // `mergeEditor/result/title`: contributed `primary` commands sort with Reset by title and run; other groups go behind "...".
    let ran = std::sync::Arc::new(std::sync::Mutex::new(0));
    workbench.update_in(cx, |workbench, _, cx| {
        let count = ran.clone();
        workbench.commands.register("test.result", move |_, _, _, _| {
            *count.lock().unwrap() += 1;
            crate::commands::Outcome::done()
        });
        for (id, group) in [("test.result", "primary"), ("apply.first", "primary"), ("test.secondary", "other")] {
            let entry = crate::menus::Entry::Command { id: id.into(), precondition: None, toggled: None, alt: None };
            workbench.menus.push(crate::menus::MenuItem { menu: crate::menus::MenuId::MergeInputResultToolbar, entry, title: id.into(), group: group.into(), order: 0., when: None });
        }
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("merge-result-action-test.secondary").is_none());
    let x = |cx: &mut VisualTestContext, selector: &'static str| cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn")).origin.x;
    let order = [x(cx, "merge-result-action-apply.first"), x(cx, "merge-result-action-mergeEditor.resetResultToBaseAndAutoMerge"), x(cx, "merge-result-action-test.result"), x(cx, "merge-result-more")];
    assert!(order.is_sorted(), "Apply, Reset, test.result, then More Actions: {order:?}");
    let more = cx.debug_bounds("merge-result-more").unwrap().center();
    cx.simulate_click(more, gpui::Modifiers::none());
    let titles = workbench.read_with(cx, |workbench, _| workbench.context_menu.as_ref().expect("More Actions opens its menu").levels[0].actions.iter().map(|action| format!("{action:?}")).collect::<Vec<_>>().join(" "));
    assert!(titles.contains("test.secondary"), "{titles}");
    // style.css `.action-item.active`: "..." draws `toolbar.activeBackground` while its menu is open.
    let open = workbench.read_with(cx, |workbench, _| workbench.editors.active_merge().unwrap().more_menu == Some(workbench.context_menus_shown));
    assert!(open, "the merge result's More Actions is active while its menu shows");
    workbench.update_in(cx, |workbench, window, cx| workbench.hide_context_menu(window, cx));
    cx.run_until_parked();
    let action = cx.debug_bounds("merge-result-action-test.result").expect("the result title shows the contributed command").center();
    cx.simulate_click(action, gpui::Modifiers::none());
    assert_eq!(*ran.lock().unwrap(), 1);

    run(&workbench, cx, "mergeEditor.resetResultToBaseAndAutoMerge", Vec::new());
    let result = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines.join("\n"));
    assert_eq!(result, "one\ntwo\nthree");

    // viewModel.ts `AttachedHistory`: undoing an accept makes its conflict unhandled again.
    run(&workbench, cx, "merge.goToNextUnhandledConflict", Vec::new());
    run(&workbench, cx, "merge.toggleActiveConflictInput2", Vec::new());
    assert_eq!(unhandled_after_frame(&workbench, cx), 0);
    run(&workbench, cx, "undo", Vec::new());
    assert_eq!(unhandled_after_frame(&workbench, cx), 1);
    run(&workbench, cx, "redo", Vec::new());
    assert_eq!(unhandled_after_frame(&workbench, cx), 0);

    run(&workbench, cx, "merge.columnLayout", Vec::new());
    run(&workbench, cx, "merge.showBase", Vec::new());
    let context = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!((&context["isMergeEditor"], &context["mergeEditorLayout"], &context["mergeEditorShowBase"]), (&json!(true), &json!("columns"), &json!(true)));

    // Complete Merge without unhandled conflicts saves the result and closes the editor.
    let outcome = workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("mergeEditor.acceptMerge", Vec::new(), window, cx));
    cx.run_until_parked();
    let crate::commands::Outcome::Pending(mut receiver) = outcome else { panic!("Complete Merge waits for the save") };
    // git's `git.acceptMerge` stages the result only on `successful`.
    assert_eq!(receiver.try_recv().unwrap(), Some(Ok(json!({ "successful": true }))));
    assert_eq!(std::fs::read_to_string(dir.join("result.txt")).unwrap(), "one\nTWO current\nthree");
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.editors.is_empty()));
}

/// conflictActions.ts Ignore: mergeEditorModel.ts `setInputHandled` pushes an element on the result's undo stack.
#[gpui::test]
fn ignore_is_undone_and_redone_on_the_results_stack(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("merge-ignore", cx);
    let args = json!({ "base": file_uri(&dir.join("base.txt")), "input1": { "uri": file_uri(&dir.join("incoming.txt")) }, "input2": { "uri": file_uri(&dir.join("current.txt")) }, "output": file_uri(&dir.join("result.txt")) });
    run(&workbench, cx, "_open.mergeEditor", vec![args]);
    workbench.update(cx, |workbench, _| assert!(workbench.sync_merge()));
    let handled = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active_merge().unwrap().model.as_ref().unwrap().handled[0]);
    workbench.update(cx, |workbench, cx| workbench.run_merge_action(super::MergeAction::Ignore(0, crate::merge_editor::Input::One), cx));
    assert_eq!(handled(cx), (true, false));
    run(&workbench, cx, "undo", Vec::new());
    assert_eq!(handled(cx), (false, false));
    run(&workbench, cx, "redo", Vec::new());
    assert_eq!(handled(cx), (true, false));
    std::fs::remove_dir_all(dir).unwrap();
}

/// devCommands.ts `MergeEditorOpenContentsFromJSON`: the JSON in an input box with the clipboard's text, the result
/// or initial result from a quick pick, the files named with the language's extension.
#[gpui::test]
fn open_contents_json_asks_for_the_json_and_the_result(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("merge-contents-json", cx);
    workbench.update(cx, |workbench, _| workbench.languages = Languages::new(&[scan_extension(&Path::new(env!("VSCODE_SRC")).join("extensions/typescript-basics"), true).unwrap()]));
    let data = json!({ "base": "a\n", "input1": "b\n", "input2": "c\n", "result": "a\n", "initialResult": "initial\n", "languageId": "typescript" });
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(data.to_string()));
    run(&workbench, cx, "merge.dev.openContentsJson", Vec::new());
    let accept = |handle: Option<i64>, cx: &mut VisualTestContext| {
        let shown = workbench.update_in(cx, |workbench, window, cx| {
            let id = workbench.quick_inputs.current().expect("a quick input shows").id;
            let input = workbench.quick_inputs.get_mut(id).unwrap();
            let shown = (input.prompt.clone(), input.input_box.value.clone(), input.items().len());
            if let Some(handle) = handle {
                input.set_active_items(&[handle]);
            }
            input.accept_from_ui();
            workbench.flush_quick_input_events(window, cx);
            shown
        });
        cx.run_until_parked();
        shown
    };
    assert_eq!(accept(None, cx), (Some("Enter JSON".to_string()), data.to_string(), 0));
    assert_eq!(accept(Some(1), cx), (None, String::new(), 2));
    let (name, result) = workbench.read_with(cx, |workbench, _| (workbench.editor_name(&workbench.editors.editors[0]), workbench.editors.active().unwrap().document().lines.join("\n")));
    assert_eq!((name.as_str(), result.as_str()), ("Merging: result.ts", "initial\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// commands.ts `ToggleBetweenInputs`: input 1 takes the focus unless it has it, else input 2; typing then edits
/// neither the read-only input nor the result, and the result's `isMergeResultEditor` goes with its focus.
#[gpui::test]
fn toggle_between_inputs_moves_the_keyboard_focus(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("merge-toggle-inputs", cx);
    open_with_keybindings(&workbench, &dir, cx);
    cx.update(|window, _| window.activate_window());
    let focus = |cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, _| (workbench.editors.active_merge().unwrap().focused_input, workbench.key_context(window)["isMergeResultEditor"].clone()));
    assert_eq!(focus(cx), (None, json!(true)));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("shift-secondary-t"));
    assert_eq!(focus(cx), (Some(Input::One), json!(false)));
    cx.simulate_keystrokes("x");
    let texts = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| {
        let merge = workbench.editors.active_merge().unwrap();
        let text = |side: &crate::diff_editor::Side| workbench.editors.model(&side.scheme, &side.path).unwrap().document().lines.join("\n");
        (text(&merge.input1.side), text(&merge.result))
    });
    let before = texts(cx);
    assert_eq!(before, ("one\nTWO incoming\nthree".to_string(), "one\ntwo\nthree".to_string()), "a focused input takes no typing");
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("shift-secondary-t"));
    assert_eq!(focus(cx), (Some(Input::Two), json!(false)));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("shift-secondary-t"));
    assert_eq!(focus(cx), (Some(Input::One), json!(false)));
    let file = dir.join("result.txt");
    let bytes = std::fs::read(&file).unwrap();
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/contrib/mergeEditor/browser/mergeEditorAccessibilityHelp": { "msg5": "Basculer les sources{0}." }
    }));
    run(&workbench, cx, "actions.find", Vec::new());
    let binding = workbench.update_in(cx, |workbench, window, _| {
        let context = workbench.key_context(window);
        assert_eq!(context["findInputFocussed"], true);
        let item = workbench.keybindings.resolver.lookup_primary_keybinding("mergeEditor.toggleBetweenInputs", &context).unwrap();
        crate::keybindings::aria_label(&item.keybinding)
    });
    workbench.update(cx, |workbench, _| workbench.commands.register("mergeEditor.acceptMerge", |_, _, _, _| panic!("merge help is read-only")));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("alt-f1 secondary-enter secondary-a secondary-c escape"));
    let help = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
    assert!(help.contains(&format!("Basculer les sources ({binding}).")), "{help}");
    assert_eq!(focus(cx), (None, json!(true)), "Escape focuses the result editor");
    let help_provider = |cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, _| workbench.key_context(window).get("accessibleViewCurrentProviderId").cloned().unwrap_or_default());
    for (command, provider) in [("breadcrumbs.focusAndSelect", "editor"), ("breadcrumbs.focus", "mergeEditor")] {
        run(&workbench, cx, command, Vec::new());
        workbench.update_in(cx, |workbench, window, _| assert_eq!(workbench.breadcrumbs.picker.as_ref().is_some_and(|picker| picker.focus.is_focused(window)), provider == "editor"));
        cx.simulate_keystrokes("alt-f1");
        assert_eq!(help_provider(cx), provider);
        cx.simulate_keystrokes("escape");
    }

    // The same result code model can serve two different merge tabs.
    let ids = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| (workbench.editors.active_tab().unwrap().model_id, workbench.active_text_editor_control().unwrap().model_id));
    let (origin, result) = ids(cx);
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.editor_tab_focus, cx));
    cx.simulate_keystrokes("alt-f1");
    assert_eq!(help_provider(cx), "mergeEditor");
    run(&workbench, cx, "workbench.action.focusSecondEditorGroup", Vec::new());
    open_with_keybindings(&workbench, &dir, cx);
    let (other, shared) = ids(cx);
    assert_ne!(origin, other);
    assert_eq!(result, shared);
    run(&workbench, cx, "mergeEditor.toggleBetweenInputs", Vec::new());
    assert_eq!(help_provider(cx), "mergeEditor");
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.accessibility.view.focus, cx));
    cx.simulate_keystrokes("escape");
    assert!(help_provider(cx).is_null());
    workbench.update_in(cx, |workbench, window, _| assert!(workbench.editor_focus.is_focused(window)));
    assert_eq!(focus(cx).0, Some(Input::One), "closing stale help focuses the other merge tab without switching its pane");
    assert_eq!(texts(cx), before);
    assert_eq!(std::fs::read(file).unwrap(), bytes);
    std::fs::remove_dir_all(dir).unwrap();
}

/// inputCodeEditorView.ts: an input is a read-only code editor; its cursor keys move its cursor and extend its
/// selection, and the active range follows its cursor, not the result's.
#[gpui::test]
fn the_cursor_keys_move_and_select_in_a_focused_input(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("merge-input-keys", cx);
    std::fs::write(dir.join("base.txt"), "a\nb\nc\nd\ne").unwrap();
    std::fs::write(dir.join("incoming.txt"), "a\nB1\nc\nD1\ne").unwrap();
    std::fs::write(dir.join("current.txt"), "a\nB2\nc\nD2\ne").unwrap();
    std::fs::write(dir.join("result.txt"), "a\nb\nc\nd\ne").unwrap();
    open_with_keybindings(&workbench, &dir, cx);
    let input1 = workbench.update_in(cx, |workbench, window, cx| {
        let input1 = workbench.editors.active_merge().unwrap().input_editors[0].as_ref().unwrap().model_id;
        workbench.editors.active_mut().unwrap().set_selections(vec![crate::editor::Selection::caret(Position::new(1, 0))]);
        workbench.focus_code_editor(input1, window, cx);
        input1
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down down down shift-right");
    let state = workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        (editor.model_id, editor.selection().anchor, editor.selection().head, workbench.active_merge_range(), workbench.active_editor_readonly().is_some())
    });
    assert_eq!(state, (input1, Position::new(3, 0), Position::new(3, 1), Some(1), true));
    // viewCursors.ts `_getCursorBlinking`: a read-only editor's cursor stays solid.
    cx.executor().advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    assert!(!workbench.read_with(cx, |workbench, _| workbench.cursor_blink.borrow().hidden), "the input's cursor does not blink");
    std::fs::remove_dir_all(dir).unwrap();
}

/// scrollSynchronizer.ts in the mixed layout: the result scrolls each input to the line beside its first line, and an
/// input scrolls the other input to its own scroll top and the result to the line beside its first line.
#[gpui::test]
fn the_result_and_the_inputs_scroll_together(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("merge-scroll-sync", cx);
    let base: Vec<String> = (0..300).map(|line| format!("line {line}")).collect();
    let mut incoming = base.clone();
    incoming.splice(5..5, (0..10).map(|line| format!("new {line}")));
    std::fs::write(dir.join("base.txt"), base.join("\n")).unwrap();
    std::fs::write(dir.join("incoming.txt"), incoming.join("\n")).unwrap();
    std::fs::write(dir.join("current.txt"), base.join("\n")).unwrap();
    std::fs::write(dir.join("result.txt"), base.join("\n")).unwrap();
    open_with_keybindings(&workbench, &dir, cx);
    let first_lines = |cx: &mut VisualTestContext| {
        workbench.update(cx, |workbench, cx| {
            workbench.update_merge_editor(cx);
            let viewport = workbench.editors.viewport;
            let first_line = |editor: &crate::editor::OpenEditor| editor.model_line(editor.view_line_at(editor.scroll.top, viewport));
            let merge = workbench.editors.active_merge().unwrap();
            let [input1, input2] = merge.input_editors.each_ref().map(|editor| first_line(editor.as_ref().unwrap()));
            [input1, input2, first_line(workbench.merge_result().unwrap())]
        })
    };
    workbench.update(cx, |workbench, _| {
        let viewport = workbench.editors.viewport;
        let result = workbench.editors.active_mut().unwrap();
        let top = result.line_top(result.view_line(100), viewport);
        result.set_scroll(top, 0., viewport);
    });
    assert_eq!(first_lines(cx), [110, 100, 100]);
    workbench.update(cx, |workbench, _| {
        let viewport = workbench.editors.viewport;
        let input2 = workbench.editors.active_merge_mut().unwrap().input_editors[1].as_mut().unwrap();
        let top = input2.line_top(input2.view_line(200), viewport);
        input2.set_scroll(top, 0., viewport);
    });
    // Input 2 has a 10 line spacer where input 1 has its inserted lines: the inputs keep one scroll top.
    assert_eq!(first_lines(cx), [210, 200, 200], "the inputs scroll together, the result to input 2's line");
    std::fs::remove_dir_all(dir).unwrap();
}

/// extensions/git/package.json `editor/content`: Complete Merge is git's floating button over the result, shown only
/// while git lists the result in `git.mergeChanges`.
#[gpui::test]
fn complete_merge_is_gits_floating_button_over_a_conflicted_result(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("merge-complete", cx);
    open_with_keybindings(&workbench, &dir, cx);
    let git = exthost::scan::ScannedExtension {
        id: "vscode.git".into(),
        location: dir.clone(),
        description: json!({ "enabledApiProposals": ["contribEditorContentMenu"], "contributes": {
            "commands": [{ "command": "git.acceptMerge", "title": "Complete Merge" }],
            "menus": { "editor/content": [{ "command": "git.acceptMerge", "when": "isMergeResultEditor && mergeEditorBaseUri =~ /^(git|file):/ && mergeEditorResultUri in git.mergeChanges" }] }
        } }).into(),
    };
    workbench.update(cx, |workbench, _| workbench.menus.extend(crate::menus::extension_menus(&[git])));
    let actions = |cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, _| workbench.floating_menu_actions(workbench.merge_result().unwrap(), window).into_iter().map(|action| action.command).collect::<Vec<_>>())
    };
    assert!(actions(cx).is_empty(), "no Complete Merge outside a git merge");
    assert!(cx.debug_bounds("merge-complete").is_none(), "the result title has no Complete Merge of its own");
    // git passes `Uri[]`, which reach the workbench marshalled.
    let mut result = workbench.read_with(cx, |workbench, _| workbench.merge_result().unwrap().document().uri());
    result["$mid"] = json!(1);
    run(&workbench, cx, "_setContext", vec![json!("git.mergeChanges"), json!([result])]);
    assert_eq!(actions(cx), ["git.acceptMerge"]);
    assert!(cx.debug_bounds("floating-menu").is_some(), "the button draws over the focused result");
    std::fs::remove_dir_all(dir).unwrap();
}

/// resultCodeEditorView.ts and baseCodeEditorView.ts `decorations`: the result marks its base-to-result diff of the
/// conflicting range; base marks what the last focused input changes and names it in "Comparing with".
#[gpui::test]
fn the_result_and_base_mark_their_diffs(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("merge-result-diff", cx);
    open_with_keybindings(&workbench, &dir, cx);
    let marked = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let merge = workbench.editors.active_merge().unwrap();
            let result = workbench.merge_result().unwrap();
            let base = workbench.editors.model(&merge.base.scheme, &merge.base.path).unwrap();
            let result_lines: Vec<usize> = (0..7).filter(|&index| !workbench.merge_line_decorations(result, index, 7., 0.).is_empty()).collect();
            let base_lines: Vec<usize> = (0..3).filter(|&index| !workbench.merge_base_decorations(base, index, 7.).is_empty()).collect();
            (result_lines, base_lines)
        })
    };
    assert_eq!(marked(cx), (vec![], vec![]), "the result starts as base, base compares with no input");
    run(&workbench, cx, "merge.goToNextUnhandledConflict", Vec::new());
    run(&workbench, cx, "merge.toggleActiveConflictInput1", Vec::new());
    workbench.update(cx, |workbench, cx| workbench.update_merge_editor(cx));
    assert_eq!(marked(cx).0, vec![1], "the accepted line of the conflict differs from base");
    workbench.update_in(cx, |workbench, window, cx| {
        let input1 = workbench.editors.active_merge().unwrap().input_editors[0].as_ref().unwrap().model_id;
        workbench.focus_code_editor(input1, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(marked(cx).1, vec![1], "base marks the line input 1 changes");
    // mergeEditor.ts `getControl` is the result's editor; textFileEditorTracker.ts sees the dirty result as opened.
    let (control, result) = workbench.read_with(cx, |workbench, _| (workbench.active_text_editor_control().unwrap().model_id, workbench.merge_result().unwrap().model_id));
    assert_eq!(control, result, "the breadcrumbs and the status bar follow the result while input 1 has the focus");
    cx.executor().advance_clock(std::time::Duration::from_millis(1000));
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.editors.len()), 1, "the dirty result opens no tab of its own");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The action rows and range blocks are part of their code editor: under its sticky scroll, cut at its edges and, as
/// blockDecorations.ts lays them out, short of its vertical scrollbar.
#[gpui::test]
fn the_overlays_stay_inside_their_code_editor(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("merge-overlays", cx);
    let base: Vec<String> = std::iter::once("top".to_string()).chain((1..200).map(|line| format!("    line {line}"))).chain(["end".to_string()]).collect();
    for (file, changed) in [("base.txt", None), ("incoming.txt", Some("    incoming")), ("current.txt", Some("    current")), ("result.txt", None)] {
        let mut lines = base.clone();
        if let Some(changed) = changed {
            lines[60] = changed.to_string();
        }
        std::fs::write(dir.join(file), lines.join("\n")).unwrap();
    }
    open_with_keybindings(&workbench, &dir, cx);
    // The focused editor folds, and its folding regions are what sticks.
    workbench.update_in(cx, |workbench, window, cx| {
        let input1 = workbench.editors.active_merge().unwrap().input_editors[0].as_ref().unwrap().model_id;
        workbench.focus_code_editor(input1, window, cx);
    });
    cx.executor().advance_clock(std::time::Duration::from_millis(1000));
    cx.run_until_parked();
    let click_link_at = |cx: &mut VisualTestContext, y: gpui::Pixels| {
        let row = cx.debug_bounds("merge-input1-action-row-0").unwrap();
        workbench.update(cx, |workbench, cx| {
            let viewport = workbench.editors.viewport;
            let input = workbench.editors.active_merge_mut().unwrap().input_editors[0].as_mut().unwrap();
            input.set_scroll(input.scroll.top + f32::from(row.origin.y - y), 0., viewport);
            cx.notify();
        });
        cx.run_until_parked();
        let row = cx.debug_bounds("merge-input1-action-row-0").unwrap();
        let stuck = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().sticky_scroll_state(workbench.editors.viewport).start_line_numbers);
        assert_eq!(stuck, [1], "the line above the conflict sticks");
        cx.simulate_click(gpui::point(row.origin.x + gpui::px(10.), row.center().y), gpui::Modifiers::default());
        cx.run_until_parked();
        unhandled_after_frame(&workbench, cx)
    };

    let block = cx.debug_bounds("merge-result-action-block-0").unwrap();
    let model_id = workbench.read_with(cx, |workbench, _| workbench.merge_result().unwrap().model_id);
    let ruler = cx.debug_bounds(format!("overview-ruler-{model_id}").leak()).unwrap();
    assert!(block.right() <= ruler.left(), "the block ends before the scrollbar: {block:?} {ruler:?}");

    let pane = cx.debug_bounds("merge-input1-gutter").unwrap();
    assert_eq!(click_link_at(cx, pane.bottom() + gpui::px(4.)), 1, "a row below its editor takes no click");
    assert_eq!(click_link_at(cx, pane.top()), 1, "a row under the sticky scroll takes no click");
    assert_eq!(click_link_at(cx, pane.top() + gpui::px(100.)), 0, "a row in view accepts its input");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Every pane draws the conflict at the last focused editor's cursor as the focused one.
#[gpui::test]
fn each_pane_draws_the_last_focused_editors_conflict(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("merge-active-range", cx);
    for (file, changed) in [("base.txt", "base"), ("incoming.txt", "incoming"), ("current.txt", "current"), ("result.txt", "base")] {
        std::fs::write(dir.join(file), format!("{changed}\nsame\nsame\nsame\n{changed}")).unwrap();
    }
    open_with_keybindings(&workbench, &dir, cx);
    let ids = workbench.update_in(cx, |workbench, window, cx| {
        let [input1, input2] = workbench.editors.active_merge().unwrap().input_editors.each_ref().map(|editor| editor.as_ref().unwrap().model_id);
        let result = workbench.merge_result().unwrap().model_id;
        workbench.focus_code_editor(input1, window, cx);
        [input1, input2, result]
    });
    cx.run_until_parked();
    run(&workbench, cx, "cursorBottom", Vec::new());
    let ranges = workbench.update(cx, |workbench, _| ids.map(|id| workbench.with_code_editor(id, |workbench| workbench.active_merge_range())));
    assert_eq!(ranges, [Some(1); 3]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Opens the merge editor of the files in `dir` with the default keybindings and the result focused.
fn open_with_keybindings(workbench: &gpui::Entity<Workbench>, dir: &Path, cx: &mut VisualTestContext) {
    let args = json!({ "base": file_uri(&dir.join("base.txt")), "input1": { "uri": file_uri(&dir.join("incoming.txt")) }, "input2": { "uri": file_uri(&dir.join("current.txt")) }, "output": file_uri(&dir.join("result.txt")) });
    run(workbench, cx, "_open.mergeEditor", vec![args]);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("keybindings.json"));
        window.focus(&workbench.editor_focus, cx);
    });
    cx.run_until_parked();
}

/// The unhandled conflicts after the next frame's `update_merge_editor`.
fn unhandled_after_frame(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> usize {
    workbench.update(cx, |workbench, cx| workbench.update_merge_editor(cx));
    workbench.read_with(cx, |workbench, _| workbench.editors.active_merge().unwrap().model.as_ref().unwrap().unhandled_count())
}
