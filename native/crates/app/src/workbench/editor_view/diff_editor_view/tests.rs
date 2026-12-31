use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use crate::host_sync::{HostMessage, HostSync};
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::workbench::Workbench;

fn workbench_in<'a>(name: &str, cx: &'a mut TestAppContext) -> (PathBuf, gpui::Entity<Workbench>, Receiver<HostMessage>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\nfour").unwrap();
    std::fs::write(dir.join("b.txt"), "one\nTWO\nthree\ninserted\nfour").unwrap();
    let (sender, receiver) = channel();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(sender), cx));
    (dir, workbench, receiver, cx)
}

/// decorations.ts `shouldFillLineOnLineBreak`: a change going on past the line fills it to its end; the inline view's
/// deleted lines (viewLineRenderer.ts inline decorations) cover only the text, and nothing on an empty line.
#[test]
fn char_ranges_fill_the_line_break_only_for_model_decorations() {
    use super::char_ranges;
    use crate::diff_editor::ZoneSide;
    use diff::{LineRange, LineRangeMapping, Range, RangeMapping};
    let change = LineRangeMapping { original: LineRange::new(1, 3), modified: LineRange::new(1, 2), inner_changes: Some(vec![RangeMapping { original: Range::new(1, 1, 3, 1), modified: Range::new(1, 1, 2, 1) }]) };
    assert_eq!(char_ranges(&change, ZoneSide::Original, 1, "abc", 4, 7., true), [(0., f32::INFINITY)]);
    assert_eq!(char_ranges(&change, ZoneSide::Original, 1, "abc", 4, 7., false), [(0., 21.)]);
    assert_eq!(char_ranges(&change, ZoneSide::Original, 2, "", 4, 7., false), []);
}

fn file_uri(path: &Path) -> Value {
    crate::editor::uri_value("file", path)
}

fn tab_operations(receiver: &Receiver<HostMessage>) -> Vec<Value> {
    receiver.try_iter().filter(|message| message.method == "$acceptTabOperation").map(|message| message.args[0].clone()).collect()
}

#[gpui::test]
fn workbench_diff_opens_a_diff_editor_of_two_files(cx: &mut TestAppContext) {
    let (dir, workbench, receiver, cx) = workbench_in("diff-open", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a.clone(), b.clone(), json!("DIFF")], window, cx)));
    cx.run_until_parked();

    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.visible_editor_ids()), ["workbench.editors.textDiffEditor"]);
    let (names, active, changes) = workbench.read_with(cx, |workbench, _| {
        let names: Vec<String> = workbench.editors.editors.iter().map(|editor| workbench.editor_name(editor)).collect();
        let active = workbench.editors.active().unwrap().document().name();
        let diff = workbench.editors.active_diff().unwrap().diff.as_ref().unwrap();
        let changes: Vec<String> = diff.diff.changes.iter().map(|change| format!("{}->{}", change.original, change.modified)).collect();
        (names, active, changes)
    });
    assert_eq!(names, ["DIFF"]);
    // The code editor edits the modified side.
    assert_eq!(active, "b.txt");
    assert_eq!(changes, ["[2,3)->[2,3)", "[4,4)->[4,5)"]);

    // mainThreadEditorTabs.ts: a TextDiffInput tab, both resources in its id.
    let opened = tab_operations(&receiver).into_iter().rfind(|operation| operation["kind"] == 0).unwrap();
    let tab = &opened["tabDto"];
    assert_eq!(tab["input"]["kind"], 2);
    assert_eq!(tab["input"]["original"]["path"], a["path"]);
    assert_eq!(tab["input"]["modified"]["path"], b["path"]);
    assert_eq!(tab["label"], "DIFF");
    let (a_uri, b_uri) = (crate::editor::uri_string("file", &dir.join("a.txt")), crate::editor::uri_string("file", &dir.join("b.txt")));
    assert_eq!(tab["id"], format!("0~default-workbench.editors.diffEditorInput-{b_uri}-{a_uri} "));

    // The same sides activate the open diff editor; another label is not another editor.
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a.clone(), b.clone()], window, cx)));
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.editors.len()), 1);

    // Typing into the modified side recomputes the diff.
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.editors.active_mut().unwrap().move_to(crate::editor::Position::new(1, 0), false);
        window.focus(&workbench.editor_focus, cx);
    });
    cx.simulate_input("x");
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    let (dirty, changes) = workbench.read_with(cx, |workbench, _| {
        let diff = workbench.editors.active_diff().unwrap().diff.as_ref().unwrap();
        assert_eq!(diff.versions.1, workbench.editors.tab_model(0).text_model().version_id);
        (workbench.editors.tab_model(0).is_dirty(), diff.diff.changes.iter().map(|change| format!("{}->{}", change.original, change.modified)).collect::<Vec<_>>())
    });
    assert!(dirty);
    assert_eq!(changes, ["[2,3)->[2,3)", "[4,4)->[4,5)"]);
    let text = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines[1].clone());
    assert_eq!(text, "xTWO");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The shown changes of the active diff, and whether they are the diff of the models' text.
fn shown_changes(workbench: &Workbench) -> (Vec<String>, bool) {
    let input = workbench.editors.active_diff().unwrap();
    let computed = input.diff.as_ref().unwrap();
    let version = |side: &crate::diff_editor::Side| workbench.editors.model(&side.scheme, &side.path).unwrap().text_model().version_id;
    let changes = computed.diff.changes.iter().map(|change| format!("{}->{}", change.original, change.modified)).collect();
    (changes, computed.versions == (version(&input.original), version(&input.modified)))
}

fn type_at(workbench: &gpui::Entity<Workbench>, line: usize, text: &str, cx: &mut VisualTestContext) {
    workbench.update(cx, |workbench, cx| {
        let editor = workbench.editors.active_mut().unwrap();
        editor.set_selections(vec![crate::editor::Selection::caret(crate::editor::Position::new(line, 0))]);
        editor.type_text(text);
        cx.notify();
    });
}

/// diffEditorViewModel.ts `debouncer`: an edit is diffed 200 ms after the last one. Until then the shown changes move as
/// their decorations do.
#[gpui::test]
fn an_edit_moves_the_changes_until_the_diff_200_ms_after_the_last_one(cx: &mut TestAppContext) {
    let (dir, workbench, receiver, cx) = workbench_in("diff-delay", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    cx.run_until_parked();
    let shown = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        workbench.read_with(cx, |workbench, _| shown_changes(workbench))
    };
    let moved = |changes: [&str; 2], diffed: bool| (changes.map(str::to_owned).to_vec(), diffed);
    assert_eq!(shown(cx), moved(["[2,3)->[2,3)", "[4,4)->[4,5)"], true));
    let wait = |milliseconds: u64, cx: &mut VisualTestContext| cx.executor().advance_clock(std::time::Duration::from_millis(milliseconds));

    type_at(&workbench, 0, "zero\n", cx);
    assert_eq!(shown(cx), moved(["[2,3)->[3,4)", "[4,4)->[5,6)"], false));
    // The extension host gets the moved changes with the version they are for.
    workbench.update(cx, |workbench, cx| workbench.update_quick_diff(cx));
    let information = receiver.try_iter().filter(|message| message.method == "$acceptEditorDiffInformation").last().unwrap().args[1][0].clone();
    let version = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().text_model().version_id);
    assert_eq!((&information["documentVersion"], &information["changes"]), (&json!(version), &json!([[2, 3, 3, 4], [4, 4, 5, 6]])));
    wait(150, cx);
    type_at(&workbench, 0, "0", cx);
    assert_eq!(shown(cx), moved(["[2,3)->[3,4)", "[4,4)->[5,6)"], false));
    wait(150, cx);
    assert!(!shown(cx).1, "300 ms after the first edit, 150 ms after the last one");
    wait(50, cx);
    assert_eq!(shown(cx), (["[1,1)->[1,2)", "[2,3)->[3,4)", "[4,4)->[5,6)"].map(str::to_owned).to_vec(), true));
    std::fs::remove_dir_all(dir).unwrap();
}

/// diffEditorViewModel.ts `applyModifiedEdits` of a result: an edit made while the diff runs is in what it shows.
#[gpui::test]
fn an_edit_made_while_a_diff_runs_moves_its_result(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-while-running", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    run_until_diffing(&workbench, cx);
    type_at(&workbench, 0, "zero\n", cx);
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| shown_changes(workbench)), (vec!["[2,3)->[3,4)".into(), "[4,4)->[5,6)".into()], false));
    let cursor = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selection());
    assert_eq!(cursor, crate::editor::Selection::caret(crate::editor::Position::new(1, 0)), "the first change is not revealed under a cursor that moved");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Runs tasks until the first diff of the active diff editor computes.
fn run_until_diffing(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) {
    while !workbench.read_with(cx, |workbench, _| workbench.editors.active_diff().is_some_and(|input| input.pending_diff.as_ref().is_some_and(|pending| pending.running))) {
        assert!(cx.executor().tick(), "the first diff starts at once");
    }
}

/// diffEditorViewModel.ts `debouncer`: the 200 ms of an edit made while a diff runs start with the edit, not with the
/// end of that diff.
#[gpui::test]
fn the_delay_of_an_edit_made_while_a_diff_runs_starts_with_the_edit(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-delay-running", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    run_until_diffing(&workbench, cx);
    // A diff that takes as long as this test wants.
    let (id, options) = workbench.update(cx, |workbench, _| {
        let id = workbench.editors.active_tab().unwrap().model_id;
        let pending = workbench.editors.diffs.get_mut(&id).unwrap().pending_diff.as_mut().unwrap();
        pending._task = gpui::Task::ready(());
        (id, pending.options)
    });
    type_at(&workbench, 0, "zero\n", cx);
    let wait = |milliseconds: u64, cx: &mut VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_millis(milliseconds));
        cx.run_until_parked();
    };
    wait(150, cx);
    workbench.update(cx, |workbench, cx| {
        let input = &workbench.editors.diffs[&id];
        let owner = super::DiffOwner { id, key: input.pending_diff.as_ref().unwrap().key.clone(), original: Some(input.original.clone()), modified: Some(input.modified.clone()) };
        let computed = crate::diff_editor::ComputedDiff::of("one\ntwo\nthree\nfour", "one\nTWO\nthree\ninserted\nfour", (1, 1), options);
        workbench.diff_computed(owner, computed, cx);
    });
    wait(40, cx);
    assert!(!workbench.read_with(cx, |workbench, _| shown_changes(workbench)).1, "190 ms after the edit");
    wait(10, cx);
    assert!(workbench.read_with(cx, |workbench, _| shown_changes(workbench)).1, "200 ms after the edit");
    std::fs::remove_dir_all(dir).unwrap();
}

/// a.txt of 40 lines, and b.txt with line 30 changed and one more line below it.
fn write_a_far_change(dir: &Path) {
    let lines: Vec<String> = (1..=40).map(|line| format!("line {line}")).collect();
    std::fs::write(dir.join("a.txt"), lines.join("\n")).unwrap();
    let changed: Vec<String> = lines.into_iter().map(|line| if line == "line 30" { "changed\ninserted".into() } else { line }).collect();
    std::fs::write(dir.join("b.txt"), changed.join("\n")).unwrap();
}

/// The first line of the last selection the extension host got.
fn sent_selection(receiver: &Receiver<HostMessage>) -> Option<Value> {
    let sent = receiver.try_iter().filter(|message| message.method == "$acceptEditorPropertiesChanged").map(|message| message.args[1]["selections"]["selections"][0]["positionLineNumber"].clone());
    sent.filter(|line| !line.is_null()).last()
}

/// The first diff can end after another group became active: its zones, cursor and selection are its own group's.
#[gpui::test]
fn a_first_diff_shows_in_its_group_after_another_one_became_active(cx: &mut TestAppContext) {
    let (dir, workbench, receiver, cx) = workbench_in("diff-other-group", cx);
    write_a_far_change(&dir);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b, json!("DIFF"), json!([1, {}])], window, cx)));
    run_until_diffing(&workbench, cx);
    let (id, group) = workbench.read_with(cx, |workbench, _| (workbench.editors.active_tab().unwrap().model_id, workbench.editors.id));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.focusFirstEditorGroup", vec![], window, cx)));
    receiver.try_iter().for_each(drop);
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_ne!(workbench.editors.id, group, "the other group stays active");
        let input = &workbench.editors.diffs[&id];
        assert_eq!(input.zones.len(), 1, "the fill next to the inserted line");
        assert_eq!(input.modified_editor.as_ref().unwrap().selection(), crate::editor::Selection::caret(crate::editor::Position::new(29, 0)));
    });
    assert_eq!(sent_selection(&receiver), Some(json!(30)));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A first diff that ends before the group has a size: the first change is revealed at the layout of its own tab.
#[gpui::test]
fn a_first_change_found_before_the_layout_waits_for_the_layout_of_its_tab(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-no-size", cx);
    write_a_far_change(&dir);
    std::fs::copy(dir.join("a.txt"), dir.join("c.txt")).unwrap();
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    run_until_diffing(&workbench, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.editors.viewport = Default::default();
        let id = workbench.editors.active_tab().unwrap().model_id;
        let input = &workbench.editors.diffs[&id];
        let pending = input.pending_diff.as_ref().unwrap();
        let owner = super::DiffOwner { id, key: pending.key.clone(), original: Some(input.original.clone()), modified: Some(input.modified.clone()) };
        let text = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
        let computed = crate::diff_editor::ComputedDiff::of(&text("a.txt"), &text("b.txt"), pending.versions, pending.options);
        workbench.diff_computed(owner, computed, cx);

        let viewport = crate::editor::Viewport { width: 800., height: 100., char_width: 8., ..Default::default() };
        workbench.open_file(dir.join("c.txt"), true, window, cx);
        _ = workbench.editor_laid_out(viewport, None);
        assert_eq!(workbench.editors.active().unwrap().scroll.top, 0., "another tab keeps its place");
        let tab = workbench.editors.editors.iter().position(|editor| editor.model_id == id).unwrap();
        workbench.editors.activate(tab);
        _ = workbench.editor_laid_out(viewport, None);
        assert!(workbench.editors.active().unwrap().scroll.top > 0.);
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn an_inline_diff_editor_is_inline_while_its_first_diff_runs(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-inline-first", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.renderSideBySide", Some(&json!(false))).unwrap());
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    run_until_diffing(&workbench, cx);
    workbench.read_with(cx, |workbench, _| {
        let input = workbench.editors.active_diff().unwrap();
        assert!(input.diff.is_none() && input.inline_now);
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// diffEditorOptions.ts: changing the algorithm invalidates a cached diff even with unchanged models.
#[gpui::test]
fn diff_algorithm_switches_between_package_and_builtin(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-algorithm", cx);
    // Notebook files also reach the text diff path here (there is no notebook cell diff widget).
    std::fs::write(dir.join("a.ipynb"), "").unwrap();
    std::fs::write(dir.join("b.ipynb"), "{\"cells\":[],\"metadata\":{},\"nbformat\":4,\"nbformat_minor\":5}\n").unwrap();
    let (a, b) = (file_uri(&dir.join("a.ipynb")), file_uri(&dir.join("b.ipynb")));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a.clone(), b.clone()], window, cx)));
    cx.run_until_parked();
    let insertion = |workbench: &Workbench| workbench.editors.active_diff().unwrap().diff.as_ref().unwrap().diff.changes[0].original.is_empty();
    workbench.read_with(cx, |workbench, _| {
        assert!(insertion(workbench));
        // mainThreadDocumentDiff.ts explicitly requests advanced.
        assert_eq!(workbench.compute_document_diff(&a, &b, true, 0, false)["changes"][0]["originalRange"]["endLineNumber"], 2);
    });
    for (algorithm, package) in [("advanced", false), ("advanced-external", true), ("experimental", false), ("advanced-wasm", true), ("legacy", false), ("smart", false)] {
        workbench.update(cx, |workbench, cx| {
            workbench.settings.lock().unwrap().update_value_derived("diffEditor.diffAlgorithm", Some(&json!(algorithm))).unwrap();
            cx.notify();
        });
        // Without the delay of a diff after an edit.
        cx.run_until_parked();
        assert_eq!(workbench.read_with(cx, |workbench, _| insertion(workbench)), package, "{algorithm}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn compute_document_diff_answers_with_line_ranges_and_inner_changes(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-document", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    // Without models the editor worker has nothing to diff.
    let missing = workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadDocumentDiff", "$computeDocumentDiff", &[a.clone(), b.clone(), json!(false), json!(0), json!(false)], window, cx));
    assert_eq!(missing, Ok(Value::Null));
    for uri in [&a, &b] {
        workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadDocuments", "$tryOpenDocument", &[uri.clone()], window, cx)).unwrap();
    }
    let result = workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadDocumentDiff", "$computeDocumentDiff", &[a, b, json!(false), json!(0), json!(false)], window, cx)).unwrap();
    assert_eq!(result["identical"], false);
    assert_eq!(result["changes"][0]["originalRange"], json!({ "startLineNumber": 2, "startColumn": 1, "endLineNumber": 3, "endColumn": 1 }));
    assert_eq!(result["changes"][0]["innerChanges"][0]["modifiedRange"], json!({ "startLineNumber": 2, "startColumn": 1, "endLineNumber": 2, "endColumn": 4 }));
    assert_eq!(result["changes"][1]["modifiedRange"], json!({ "startLineNumber": 4, "startColumn": 1, "endLineNumber": 5, "endColumn": 1 }));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn first_diff_opened_keeps_a_visible_change_in_place(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-first-reveal", cx);
    let original = "1\n\n3\n4\n\n6\n\t7\n    8\n9\n";
    std::fs::write(dir.join("a.txt"), original).unwrap();
    std::fs::write(dir.join("b.txt"), format!("{original}changed line\n")).unwrap();
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.renderSideBySide", Some(&json!(false))).unwrap());
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    cx.run_until_parked();
    // textDiffEditor.ts `revealFirstDiff` centers the change only when it is outside the laid-out viewport.
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().scroll.top), 0.);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Inline the original line numbers follow the modified editor, so its find widget space is not aligned again.
#[gpui::test]
fn an_inline_diff_does_not_align_the_find_widget_space(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-inline-find", cx);
    std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(dir.join("b.txt"), "one\nthree\n").unwrap();
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.renderSideBySide", Some(&json!(false))).unwrap());
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("actions.find", vec![], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (find_space, top_zones) = workbench.read_with(cx, |workbench, _| (workbench.editors.viewport.top_whitespace, workbench.editors.active_diff().unwrap().zones.iter().filter(|zone| zone.after_line == 0).map(|zone| (zone.side, zone.height)).collect::<Vec<_>>()));
    assert!(find_space > 0., "the find widget is open");
    assert_eq!(top_zones, []);
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn swap_sides_shows_the_modified_file_as_the_original(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-swap", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.compareEditor.swapSides", Vec::new(), window, cx)));
    cx.run_until_parked();

    let (active, changes, zones) = workbench.read_with(cx, |workbench, _| {
        let diff = workbench.editors.active_diff().unwrap();
        let changes: Vec<String> = diff.diff.as_ref().unwrap().diff.changes.iter().map(|change| format!("{}->{}", change.original, change.modified)).collect();
        let zones = workbench.editors.model("file", &dir.join("b.txt")).unwrap().view_zones.len();
        (workbench.editors.active().unwrap().document().name(), changes, zones)
    });
    assert_eq!(active, "a.txt");
    assert_eq!(changes, ["[2,3)->[2,3)", "[4,5)->[4,4)"]);
    // The zones the diff placed in the former modified editor are gone.
    assert_eq!(zones, 0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn hide_unchanged_regions_collapses_both_sides(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-unchanged", cx);
    let lines: Vec<String> = (1..=100).map(|line| format!("line {line}")).collect();
    std::fs::write(dir.join("a.txt"), lines.join("\n")).unwrap();
    let mut changed = lines.clone();
    changed[49] = "changed".into();
    std::fs::write(dir.join("b.txt"), changed.join("\n")).unwrap();
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_setting("diffEditor.hideUnchangedRegions.enabled", json!(true));
        drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx));
    });
    cx.run_until_parked();
    let state = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let diff = workbench.editors.active_diff().unwrap();
            let hidden = workbench.editors.active().unwrap().folding.hidden().to_vec();
            (hidden, diff.placed_unchanged.len())
        })
    };
    // Line 50 changed: lines 1-46 and 54-100 hide, with 3 context lines each side and a placeholder above each.
    assert_eq!(state(&workbench, cx), (vec![0..46, 53..100], 2));

    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("diffEditor.showAllUnchangedRegions", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert_eq!(state(&workbench, cx), (vec![], 0));

    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("diffEditor.collapseAllUnchangedRegions", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert_eq!(state(&workbench, cx).1, 2);

    // A cursor moved onto a hidden line reveals it from the closer side.
    workbench.update_in(cx, |workbench, _, cx| {
        workbench.editors.active_mut().unwrap().move_to(crate::editor::Position::new(57, 0), false);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(state(&workbench, cx).0, vec![0..46, 58..100]);

    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("diffEditor.toggleCollapseUnchangedRegions", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert_eq!(state(&workbench, cx), (vec![], 0));
    std::fs::remove_dir_all(dir).unwrap();
}

/// rscode#1558: a reload from disk is one edit over all the lines between its first and last change, which collapses the
/// regions inside it. The diff shows the new text and hides its unchanged lines.
#[gpui::test]
fn a_reload_from_disk_keeps_the_unchanged_regions_apart(cx: &mut TestAppContext) {
    use files::watcher::{Change, ChangeType};
    let (dir, workbench, _receiver, cx) = workbench_in("diff-unchanged-reload", cx);
    let text = |changed: &[usize], deleted: usize| {
        let line = |line: usize| if changed.contains(&line) { format!("line {line} x\n") } else { format!("line {line}\n") };
        (1..=100).filter(|&number| number != deleted).map(line).collect::<String>()
    };
    let (left, file) = (dir.join("a.txt"), dir.join("b.txt"));
    std::fs::write(&left, text(&[], 0)).unwrap();
    std::fs::write(&file, text(&[46, 84, 94], 0)).unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_setting("diffEditor.hideUnchangedRegions.enabled", json!(true));
        drop(workbench.execute_command("_workbench.diff", vec![file_uri(&left), file_uri(&file)], window, cx));
    });
    cx.run_until_parked();
    let state = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let diff = workbench.editors.active_diff().unwrap().diff.as_ref().unwrap();
            let changes: Vec<String> = diff.diff.changes.iter().map(|change| format!("{}->{}", change.original, change.modified)).collect();
            (changes, workbench.editors.active().unwrap().folding.hidden().to_vec())
        })
    };
    assert_eq!(state(cx), (vec!["[46,47)->[46,47)".into(), "[84,85)->[84,85)".into(), "[94,95)->[94,95)".into()], vec![0..42, 49..80, 87..90, 97..101]));

    std::fs::write(&file, text(&[46, 84, 92, 94], 40)).unwrap();
    workbench.update(cx, |workbench, cx| workbench.files_changed(vec![Change { path: file.clone(), kind: ChangeType::Updated }], cx));
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    let changes = ["[40,41)->[40,40)", "[46,47)->[45,46)", "[84,85)->[83,84)", "[92,93)->[91,92)", "[94,95)->[93,94)"].map(String::from).to_vec();
    assert_eq!(state(cx), (changes, vec![0..36, 48..79, 96..100]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn workbench_diff_opens_in_the_given_column(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-column", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b, json!("DIFF"), json!([1, { "preview": false }])], window, cx)));
    cx.run_until_parked();
    let (columns, active, diff_shown) = workbench.read_with(cx, |workbench, _| (workbench.editors.column_ids(), workbench.editors.id, workbench.editors.active_diff().is_some()));
    assert_eq!((columns.len(), columns[1], diff_shown), (2, active, true), "ViewColumn.Two is the second group");
    std::fs::remove_dir_all(dir).unwrap();
}

/// diffEditorHelper.ts: the stopped-early prompt, whose Remove Limit sets `diffEditor.maxComputationTime` to 0.
#[gpui::test]
fn a_diff_stopped_early_offers_to_remove_the_limit(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-quit-early", cx);
    workbench.update(cx, |workbench, _| workbench.prompt_diff_quit_early(5000));
    let (message, action) = workbench.read_with(cx, |workbench, _| {
        let item = workbench.notifications.model.items.first().unwrap();
        (item.message.text(), item.primary[0].clone())
    });
    assert_eq!(message, "The diff algorithm was stopped early (after 5000 ms.)");
    assert_eq!(action.label, "Remove Limit");
    let crate::notifications::Run::Command(command, args) = action.run else { panic!("a command") };
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(&command, args, window, cx)));
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.setting("diffEditor.maxComputationTime"), json!(0)));
    std::fs::remove_dir_all(dir).unwrap();
}

/// diffEditorHelper.ts `hintWhitespace`: only a diff of trimmed whitespace shows the button.
#[gpui::test]
fn a_whitespace_only_diff_offers_to_show_whitespace(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-whitespace", cx);
    std::fs::write(dir.join("c.txt"), "one  \ntwo\nthree\nfour").unwrap();
    let hint_after = |other: &str, cx: &mut VisualTestContext| {
        let (a, other) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join(other)));
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, other], window, cx)));
        cx.run_until_parked();
        workbench.update(cx, |workbench, cx| {
            workbench.update_diff_editor(cx);
            workbench.whitespace_hint_widget(0., cx).is_some()
        })
    };
    assert!(!hint_after("b.txt", cx), "a diff with changes");
    assert!(hint_after("c.txt", cx), "trailing whitespace only");
    std::fs::remove_dir_all(dir).unwrap();
}

/// commentsController.ts runs in the original editor too: its model's commenting ranges are asked for, and a thread
/// zone there leaves the same room in the modified side (diffEditorViewZones.ts `handleAlignmentsOutsideOfDiffs`).
#[gpui::test]
fn a_thread_on_the_original_side_opens_room_in_the_modified_side(cx: &mut TestAppContext) {
    let (dir, workbench, receiver, cx) = workbench_in("diff-original-comment", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a.clone(), b.clone()], window, cx)));
    cx.run_until_parked();
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_comments_request(method, &args, window, cx)));
    };
    request("$registerCommentController", vec![json!(1), json!("review"), json!("Review"), json!("test.ext")], cx);
    request("$updateCommentingRanges", vec![json!(1)], cx);
    cx.run_until_parked();
    let asked: Vec<Value> = receiver.try_iter().filter(|message| message.method == "$provideCommentingRanges").map(|message| message.args[1]["path"].clone()).collect();
    assert_eq!(asked, [b["path"].clone(), a["path"].clone()]);

    let line1 = json!({ "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 4 });
    request("$createCommentThread", vec![json!(1), json!(9), json!("t"), a.clone(), line1, json!([]), json!({ "value": "test.ext" }), json!(false)], cx);
    request("$updateCommentThread", vec![json!(1), json!(9), json!("t"), a, json!({ "collapseState": 1 })], cx);
    let (comment, fills) = workbench.update(cx, |workbench, cx| {
        workbench.update_diff_editor(cx);
        let comment: Vec<(usize, f32)> = workbench.editors.model("file", &dir.join("a.txt")).unwrap().view_zones_after_lines().collect();
        let fills: Vec<(usize, f32)> = workbench.editors.active_diff().unwrap().zones.iter().filter(|zone| zone.side == crate::diff_editor::ZoneSide::Modified).map(|zone| (zone.after_line, zone.height)).collect();
        (comment, fills)
    });
    assert_eq!(comment.len(), 1);
    assert!(fills.contains(&comment[0]), "{fills:?} has the thread's {comment:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// diffEditorEditors.ts: the original side is a read-only code editor of its own; a press focuses it, and the
/// cursor, selection commands and find act in it (`getFocusedCodeEditor`) until the modified side takes the focus.
#[gpui::test]
fn the_original_side_takes_the_focus_selection_and_find(cx: &mut TestAppContext) {
    use gpui::{Modifiers, point, px};
    let (dir, workbench, _receiver, cx) = workbench_in("diff-original-focus", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.useInlineViewWhenSpaceIsLimited", Some(&json!(false))).unwrap());
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (original, line_height) = workbench.read_with(cx, |workbench, _| (workbench.editors.active_diff().unwrap().original_editor.as_ref().unwrap().model_id, workbench.editors.viewport.line_height));
    let area_selector: &'static str = format!("text-area-{original}").leak();
    let area = cx.debug_bounds(area_selector).expect("the original side draws as a code editor");
    cx.simulate_click(point(area.right() - px(40.), area.top() + px(line_height * 1.5)), Modifiers::none());
    let run = |command: &str, cx: &mut VisualTestContext| drop(workbench.update_in(cx, |workbench, window, cx| workbench.execute_command(command, vec![], window, cx)));
    run("editor.action.addSelectionToNextFindMatch", cx);
    let (active, selection) = workbench.read_with(cx, |workbench, _| {
        let active = workbench.editors.active().unwrap();
        (active.document().name(), (active.selections[0].start(), active.selections[0].end()))
    });
    assert_eq!(active, "a.txt", "the press focused the original editor");
    assert_eq!(selection, (crate::editor::Position::new(1, 0), crate::editor::Position::new(1, 3)), "the word at the original cursor is selected there");
    let status = workbench.read_with(cx, |workbench, _| workbench.active_text_editor_control().unwrap().document().name());
    assert_eq!(status, "b.txt", "the status bar and breadcrumbs follow `getCodeEditor(diffEditor)`, the modified side");
    assert!(cx.debug_bounds("status-bar-entry-status.editor.selection").is_some(), "the modified side's selection entry shows");
    let entry = cx.debug_bounds("status-bar-entry-status.editor.selection").unwrap().center();
    cx.simulate_mouse_down(entry, gpui::MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(entry, gpui::MouseButton::Right, Modifiers::none());
    run("workbench.statusBar.hideEntry.status.editor.selection", cx);
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.debug_bounds("status-bar-entry-status.editor.selection").is_none(), "a hidden entry stays hidden on a diff editor");
    run("workbench.statusBar.toggleEntry.status.editor.selection", cx);
    run("actions.find", cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.find.find_input.value.clone()), "two", "find seeds from the original editor's selection, not the modified's TWO");
    cx.run_until_parked();
    let area = cx.debug_bounds(area_selector).unwrap();
    let find = cx.debug_bounds("find-widget").expect("the find widget shows");
    assert!(find.left() >= area.left() && find.right() <= area.right(), "the find widget {find:?} is over the focused original side {area:?}");
    // The find widget's space above the original's line 1 is aligned by a fill on the modified side.
    let top_zone = workbench.read_with(cx, |workbench, _| workbench.editors.active_diff().unwrap().zones.iter().find(|zone| zone.after_line == 0).map(|zone| (zone.side, zone.height)));
    assert_eq!(top_zone, Some((crate::diff_editor::ZoneSide::Modified, 33.)));

    cx.simulate_input("x");
    cx.run_until_parked();
    let lines = workbench.read_with(cx, |workbench, _| [dir.join("a.txt"), dir.join("b.txt")].map(|path| workbench.editors.model("file", &path).unwrap().document().lines[1].clone()));
    assert_eq!(lines, ["two", "TWO"], "the original editor is read-only (`originalEditable` false)");

    workbench.update(cx, |workbench, _| workbench.editors.focus_diff_side(false));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().name()), "b.txt");
    let revealed = workbench.update(cx, |workbench, _| {
        workbench.find_editor_changed();
        workbench.find.controller.state.is_revealed
    });
    assert!(!revealed, "the modified side has its own find widget, closed");
    workbench.update(cx, |workbench, _| workbench.editors.focus_diff_side(true));
    let revealed = workbench.update(cx, |workbench, _| {
        workbench.find_editor_changed();
        workbench.find.controller.state.is_revealed
    });
    assert!(revealed, "the original side's widget stayed open");
    std::fs::remove_dir_all(dir).unwrap();
}

/// commands.ts `SwitchSide` and diffEditorCommandsService.ts `focusInDiffEditor`, `openActiveDiffSide`.
#[gpui::test]
fn switch_side_moves_the_focus_and_the_selection_to_the_other_side(cx: &mut TestAppContext) {
    use crate::editor::{Position, Selection};
    let (dir, workbench, _receiver, cx) = workbench_in("diff-switch-side", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.useInlineViewWhenSpaceIsLimited", Some(&json!(false))).unwrap());
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    cx.run_until_parked();
    let run = |command: &str, cx: &mut VisualTestContext| drop(workbench.update_in(cx, |workbench, window, cx| workbench.execute_command(command, vec![], window, cx)));
    let focused = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| {
        let active = workbench.editors.active().unwrap();
        (active.document().name(), active.selection())
    });
    let caret = |line, column| Selection::caret(Position::new(line, column));
    // "four" is line 4 of b.txt, after the inserted line, and line 3 of a.txt.
    workbench.update(cx, |workbench, _| workbench.editors.active_mut().unwrap().set_selections(vec![caret(4, 2)]));
    run("diffEditor.switchSide", cx);
    assert_eq!(focused(cx), ("a.txt".to_string(), caret(3, 2)));
    run("diffEditor.switchSide", cx);
    assert_eq!(focused(cx), ("b.txt".to_string(), caret(4, 2)));
    run("workbench.action.compareEditor.focusSecondarySide", cx);
    assert_eq!(focused(cx).0, "a.txt");
    run("workbench.action.compareEditor.focusOtherSide", cx);
    assert_eq!(focused(cx).0, "b.txt");
    run("workbench.action.compareEditor.focusOtherSide", cx);
    assert_eq!(focused(cx).0, "a.txt");
    run("workbench.action.compareEditor.focusPrimarySide", cx);
    assert_eq!(focused(cx).0, "b.txt");
    run("workbench.action.compareEditor.focusSecondarySide", cx);
    run("workbench.action.compareEditor.openSide", cx);
    cx.run_until_parked();
    let tab = workbench.read_with(cx, |workbench, _| (workbench.editors.active_diff().is_none(), workbench.editors.active().unwrap().document().name()));
    assert_eq!(tab, (true, "a.txt".to_string()), "Open Active Diff Side opens the focused original side");
    std::fs::remove_dir_all(dir).unwrap();
}

/// diffEditorEditors.ts `isInDiffLeftEditor` and `isInDiffRightEditor`: git 1.148.0 hides its stage, unstage and
/// revert selected-ranges title actions while the original side has the focus.
#[gpui::test]
fn the_diff_side_keys_hide_the_scm_selected_ranges_actions_on_the_original_side(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-side-keys", cx);
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(Path::new(env!("VSCODE_SRC")).join("extensions/git/package.json")).unwrap()).unwrap();
    let stage = manifest["contributes"]["menus"]["editor/title"].as_array().unwrap().iter().find(|item| item["command"] == "git.stageSelectedRanges" && item["when"].as_str().unwrap().contains("resourceScheme == file")).unwrap();
    let when = crate::contextkey::Expr::deserialize(stage["when"].as_str().unwrap()).unwrap();
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.useInlineViewWhenSpaceIsLimited", Some(&json!(false))).unwrap());
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    cx.run_until_parked();
    let keys = |command: &str, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| {
            match command {
                "blur" => window.blur(cx),
                _ => drop(workbench.execute_command(command, vec![], window, cx)),
            }
            let mut context = workbench.key_context(window);
            context.extend([("config.git.enabled".to_string(), json!(true)), ("gitOpenRepositoryCount".to_string(), json!(1)), ("resourceScheme".to_string(), json!("file")), ("isSessionsWindow".to_string(), json!(false))]);
            (context["isInDiffLeftEditor"].clone(), context["isInDiffRightEditor"].clone(), when.evaluate(&context))
        })
    };
    assert_eq!(keys("workbench.action.compareEditor.focusSecondarySide", cx), (json!(true), json!(false), false));
    assert_eq!(keys("workbench.action.compareEditor.focusPrimarySide", cx), (json!(false), json!(true), true));
    assert_eq!(keys("blur", cx), (json!(false), json!(false), true), "both keys clear on blur");
    std::fs::remove_dir_all(dir).unwrap();
}

/// diffEditorEditors.ts and diffEditorViewZones.ts: the original side is a code editor with its own removed line
/// decorations and alignment zones, and a wheel over it scrolls both sides.
#[gpui::test]
fn the_original_side_draws_its_removed_lines_and_scrolls_both_sides(cx: &mut TestAppContext) {
    use gpui::{ScrollDelta, ScrollEvent, point, px};
    let (dir, workbench, _receiver, cx) = workbench_in("diff-original-editor", cx);
    let lines = |changed: &str| (0..200).map(|line| if line == 1 { changed.to_string() } else { format!("line {line}") }).collect::<Vec<_>>().join("\n");
    std::fs::write(dir.join("a.txt"), lines("two")).unwrap();
    std::fs::write(dir.join("b.txt"), format!("inserted\n{}", lines("TWO"))).unwrap();
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.useInlineViewWhenSpaceIsLimited", Some(&json!(false))).unwrap());
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (original, decorated, zones) = workbench.read_with(cx, |workbench, _| {
        let diff = workbench.editors.active_diff().unwrap();
        let original = diff.original_editor.as_ref().unwrap();
        let decorated = [0, 1].map(|line| workbench.diff_line_decorations(original, line, 7., 0.).len());
        (original.model_id, decorated, original.view_zones_after_lines().collect::<Vec<_>>())
    });
    assert_eq!(decorated[0], 0, "an unchanged line has no decoration");
    assert!(decorated[1] > 0, "the removed line 2 has its line-delete decoration");
    assert_eq!(zones.len(), 1, "the fill for the inserted line 1 is a view zone of the original editor: {zones:?}");

    let selector: &'static str = format!("text-area-{original}").leak();
    let area = cx.debug_bounds(selector).expect("the original side draws as a code editor");
    cx.simulate_event(ScrollEvent { position: area.center(), delta: ScrollDelta::Pixels(point(px(0.), px(-200.))), ..Default::default() });
    cx.run_until_parked();
    let (original_top, modified_top) = workbench.read_with(cx, |workbench, _| {
        let diff = workbench.editors.active_diff().unwrap();
        (diff.original_editor.as_ref().unwrap().scroll.top, diff.modified_editor.as_ref().unwrap().scroll.top)
    });
    assert!(original_top > 0., "the wheel scrolled the original side");
    assert_eq!(modified_top, original_top, "the modified side follows");
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.editors.active().unwrap().document().name(), "b.txt", "the wheel leaves the focus"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// diffEditorEditors.ts `_adjustOptionsForSubEditor` keeps the `scrollbar` options: both sides read
/// `editor.scrollbar.verticalScrollbarSize` and `horizontalScrollbarSize`.
#[gpui::test]
fn both_diff_sides_read_the_scrollbar_sizes(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-scrollbar-sizes", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| {
        let mut settings = workbench.settings.lock().unwrap();
        settings.update_value_derived("diffEditor.useInlineViewWhenSpaceIsLimited", Some(&json!(false))).unwrap();
        settings.update_value_derived("editor.scrollbar.verticalScrollbarSize", Some(&json!(30))).unwrap();
        settings.update_value_derived("editor.scrollbar.horizontalScrollbarSize", Some(&json!(20))).unwrap();
    });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let sizes = workbench.read_with(cx, |workbench, _| {
        let diff = workbench.editors.active_diff().unwrap();
        let original = workbench.code_editor_viewport(diff.original_editor.as_ref().unwrap().model_id);
        let modified = workbench.editors.viewport;
        assert_eq!(workbench.editors.active().unwrap().model_id, diff.modified_editor.as_ref().unwrap().model_id, "the modified side has the focus");
        [original, modified].map(|viewport| (viewport.vertical_scrollbar_width, viewport.horizontal_scrollbar_height))
    });
    assert_eq!(sizes, [(30., 20.), (30., 20.)]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// textModelResolverService.ts keys models by the whole URI: git's index and HEAD of one file are two models.
#[gpui::test]
fn two_refs_of_one_file_diff_as_two_models(cx: &mut TestAppContext) {
    let (dir, workbench, receiver, cx) = workbench_in("diff-git-refs", cx);
    let git = |reference: &str| json!({ "scheme": "git", "path": "/repo/a.txt", "query": format!("{{\"ref\":\"{reference}\"}}") });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![git("HEAD"), git("~")], window, cx)));
    for text in ["one\ntwo", "one\nTWO"] {
        let asked = receiver.try_iter().find(|message| message.method == "resolveTextContent").expect("asked the host");
        let _ = asked.reply.expect("a call").send(Ok(json!(text.as_bytes().to_vec())));
    }
    cx.run_until_parked();
    let changes = workbench.read_with(cx, |workbench, _| {
        let diff = workbench.editors.active_diff().unwrap().diff.as_ref().unwrap();
        diff.diff.changes.iter().map(|change| format!("{}->{}", change.original, change.modified)).collect::<Vec<_>>()
    });
    assert_eq!(changes, ["[2,3)->[2,3)"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// diffEditorViewZones.ts fills are `suppressMouseDown` zones: mouseHandler.ts focuses the editor and presses the
/// position mouseTarget.ts `_getZoneAtCoord` picks, the end of the line above in the upper half, else the line below.
#[gpui::test]
fn a_press_on_a_fill_zone_places_the_cursor_around_it(cx: &mut TestAppContext) {
    use gpui::{Modifiers, point, px};
    let (dir, workbench, _receiver, cx) = workbench_in("diff-fill-press", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.useInlineViewWhenSpaceIsLimited", Some(&json!(false))).unwrap());
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (original, line_height) = workbench.read_with(cx, |workbench, _| (workbench.editors.active_diff().unwrap().original_editor.as_ref().unwrap().model_id, workbench.editors.viewport.line_height));
    let area = cx.debug_bounds(format!("text-area-{original}").leak()).expect("the original side draws as a code editor");
    let mut press = |y: f32| {
        // The fill for the inserted line 4 sits below the original's line 3.
        let position = point(area.left() + px(200.), area.top() + px(line_height * y));
        cx.simulate_mouse_down(position, gpui::MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(position, gpui::MouseButton::Left, Modifiers::none());
        workbench.update_in(cx, |workbench, window, _| {
            let active = workbench.editors.active().unwrap();
            (active.document().name(), active.selections[0].end(), workbench.editor_focus.is_focused(window))
        })
    };
    assert_eq!(press(3.25), ("a.txt".to_string(), crate::editor::Position::new(2, 5), true));
    assert_eq!(press(3.75), ("a.txt".to_string(), crate::editor::Position::new(3, 0), true));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn editor_localization_keeps_diff_navigation_and_shortcuts(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-localization", cx);
    let args = vec![file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt"))];
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", args, window, cx)));
    cx.run_until_parked();
    let navigate = |cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.editors.active_diff_modified_mut().unwrap().move_to(crate::editor::Position::new(0, 0), false);
            let mut steps = Vec::new();
            for id in ["workbench.action.compareEditor.nextChange", "workbench.action.compareEditor.nextChange", "workbench.action.compareEditor.previousChange"] {
                let shortcut = workbench.keybindings.resolver.append_keybinding("", id, &workbench.key_context(window));
                drop(workbench.execute_command(id, Vec::new(), window, cx));
                let editor = workbench.editors.active_diff_modified_mut().unwrap();
                steps.push((editor.selection().head.line, shortcut, editor.document().lines.join("\n")));
            }
            steps
        })
    };
    let english = navigate(cx);
    assert_eq!(english.iter().map(|step| step.0).collect::<Vec<_>>(), [1, 3, 1]);
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/browser/parts/editor/editor.contribution": {"navigate.next.label": "Następna zmiana", "navigate.prev.label": "Poprzednia zmiana"}
    }));
    assert_eq!(navigate(cx), english);
    std::fs::remove_dir_all(dir).unwrap();
}

/// overviewRulerFeature.ts: a pointer down on the diff overview is the modified editor's
/// `delegateVerticalScrollbarPointerDown`, so a press on the track jumps there and the viewport slider drags.
#[gpui::test]
fn the_diff_overview_track_and_slider_scroll_the_modified_editor(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    let (dir, workbench, _receiver, cx) = workbench_in("diff-overview-press", cx);
    let text: String = (1..=300).map(|line| format!("line {line}\n")).collect();
    std::fs::write(dir.join("a.txt"), &text).unwrap();
    // A change in view, so the first diff is not revealed.
    std::fs::write(dir.join("b.txt"), text.replace("line 2\n", "line 2 changed\n")).unwrap();
    let args = vec![file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt"))];
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", args, window, cx)));
    cx.run_until_parked();
    workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let overview = cx.debug_bounds("diff-overview").expect("the diff draws its overview ruler");
    let state = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let modified = workbench.editors.active_diff().unwrap().modified_editor.as_ref().unwrap();
            (modified.scroll.top, modified.vertical_scrollbar(workbench.editors.viewport))
        })
    };
    let (top, bar) = state(cx);
    assert_eq!(top, 0.);
    assert!(bar.needed, "300 lines overflow the editor");

    // A press on the track below the slider jumps there.
    let track = point(overview.center().x, overview.bottom() - px(20.));
    cx.simulate_mouse_down(track, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_up(track, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let (jumped, bar) = state(cx);
    assert!(jumped > 0., "a press on the track scrolls the modified editor");

    // A press on the slider keeps the position; dragging it up scrolls back.
    let slider = point(overview.center().x, overview.top() + px(bar.slider_position + bar.slider_size / 2.));
    cx.simulate_mouse_down(slider, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(state(cx).0, jumped, "a press on the slider does not jump");
    cx.simulate_mouse_move(slider - point(px(0.), px(40.)), Some(MouseButton::Left), Modifiers::none());
    cx.run_until_parked();
    let dragged = state(cx).0;
    assert!(dragged < jumped, "dragging the slider up scrolls up: {dragged} < {jumped}");
    cx.simulate_mouse_up(slider - point(px(0.), px(40.)), MouseButton::Left, Modifiers::none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Regression for #477: scrolling right on a longer modified line must not snap back when the shorter
/// original side clamps `scroll.left` to 0, and vertical scrolling on one side must keep the other's `left`.
#[gpui::test]
fn side_by_side_diff_horizontal_scroll_does_not_snap_back_on_shorter_original(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-scroll-snap-back", cx);
    let short_lines = (1..=60).map(|i| format!("short line {i}")).collect::<Vec<_>>().join("\n");
    let mut long_lines = vec!["x".repeat(300)];
    long_lines.extend((2..=60).map(|i| format!("short line {i}")));
    std::fs::write(dir.join("a.txt"), &short_lines).unwrap();
    std::fs::write(dir.join("b.txt"), long_lines.join("\n")).unwrap();
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| {
        workbench.settings.lock().unwrap().update_value_derived("diffEditor.useInlineViewWhenSpaceIsLimited", Some(&json!(false))).unwrap();
    });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    workbench.update(cx, |workbench, cx| {
        let viewport = workbench.editors.viewport;
        let modified = workbench.editors.active_mut().unwrap();
        assert!(modified.set_scroll(0., 200., viewport), "modified line is wider than its viewport");
        workbench.editor_scrolled(cx);
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    let (orig_scroll, mod_scroll) = workbench.read_with(cx, |workbench, _| {
        let diff = workbench.editors.active_diff().unwrap();
        (diff.original_editor.as_ref().unwrap().scroll, diff.modified_editor.as_ref().unwrap().scroll)
    });
    assert_eq!(orig_scroll.left, 0., "short original side stays clamped at 0");
    assert_eq!(mod_scroll.left, 200., "modified side must not snap back to 0");

    // Scrolling the unfocused original side inside `with_code_editor` (as wheel events do) must sync `top`
    // using each side's own viewport without clamping or resetting modified's `left`.
    workbench.update(cx, |workbench, cx| {
        let diff = workbench.editors.active_diff().unwrap();
        let orig_id = diff.original_editor.as_ref().unwrap().model_id;
        let mod_id = diff.modified_editor.as_ref().unwrap().model_id;
        let expected_mod_vp = workbench.code_editor_viewport(mod_id);
        let expected_orig_vp = workbench.code_editor_viewport(orig_id);
        workbench.with_code_editor(orig_id, |workbench| {
            assert_eq!(workbench.code_editor_viewport(orig_id), expected_orig_vp);
            assert_eq!(workbench.code_editor_viewport(mod_id), expected_mod_vp);
            let orig_vp = workbench.editors.viewport;
            let original = workbench.editors.active_mut().unwrap();
            assert!(original.set_scroll(100., original.scroll.left, orig_vp));
            workbench.editor_scrolled(cx);
        });
    });
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    let (orig_scroll, mod_scroll) = workbench.read_with(cx, |workbench, _| {
        let diff = workbench.editors.active_diff().unwrap();
        (diff.original_editor.as_ref().unwrap().scroll, diff.modified_editor.as_ref().unwrap().scroll)
    });
    assert_eq!((orig_scroll.top, mod_scroll.top), (100., 100.), "vertical scroll stays synced");
    assert_eq!((orig_scroll.left, mod_scroll.left), (0., 200.), "vertical scroll on original keeps modified's horizontal scroll");

    // Scrolling the modified side back left updates normally without snapping to 0.
    workbench.update(cx, |workbench, cx| {
        let viewport = workbench.editors.viewport;
        let modified = workbench.editors.active_mut().unwrap();
        assert!(modified.set_scroll(modified.scroll.top, 50., viewport));
        workbench.editor_scrolled(cx);
    });
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    let (orig_scroll, mod_scroll) = workbench.read_with(cx, |workbench, _| {
        let diff = workbench.editors.active_diff().unwrap();
        (diff.original_editor.as_ref().unwrap().scroll, diff.modified_editor.as_ref().unwrap().scroll)
    });
    assert_eq!((orig_scroll.left, mod_scroll.left), (0., 50.));

    std::fs::remove_dir_all(dir).unwrap();
}

/// diffEditorSash.ts `DiffEditorSash`: a drag moves the split, which stays 100px from either end, and a double click
/// gives back the default. The original side's 100px include the gutter, as in diffEditorWidget.ts. The split is the
/// group's diff widget's, so the group's next diff keeps it and another group's has its own. gutterFeature.ts puts a
/// second sash at the gutter's left edge.
#[gpui::test]
fn the_sash_resizes_the_sides_of_a_side_by_side_diff(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    let (dir, workbench, _receiver, cx) = workbench_in("diff-split-sash", cx);
    std::fs::write(dir.join("c.txt"), "one\nthree").unwrap();
    let set = |key: &str, value: Value, cx: &mut VisualTestContext| {
        workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived(key, Some(&value)).unwrap());
    };
    set("diffEditor.useInlineViewWhenSpaceIsLimited", json!(false), cx);
    let draw = |cx: &mut VisualTestContext| {
        for _ in 0..2 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
    };
    let compare = |modified: &str, cx: &mut VisualTestContext| {
        let args = vec![file_uri(&dir.join("a.txt")), file_uri(&dir.join(modified))];
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", args, window, cx)));
        draw(cx);
    };
    compare("b.txt", cx);
    let sash = |name: &str, group: u32, cx: &mut VisualTestContext| cx.debug_bounds(format!("{name}-{group}").leak()).unwrap_or_else(|| panic!("{name} of group {group} draws")).center();
    let near = |left: f32, right: f32| assert!((left - right).abs() <= 1., "{left} is not {right}");
    // The left edge of the modified side, in the diff editor's width without its overview ruler. The sides draw up to
    // the sashes.
    let split = |cx: &mut VisualTestContext| {
        let (split, group, original, modified) = workbench.read_with(cx, |workbench, _| {
            let input = workbench.editors.active_diff().unwrap();
            assert!(workbench.diff_gutter_width(input) > 0., "a writable modified side has the revert gutter");
            let modified = workbench.editors.diff_modified(input).unwrap().model_id;
            (workbench.diff_split(input), workbench.editors.id, input.original_editor.as_ref().unwrap().model_id, modified)
        });
        let area = |id, cx: &mut VisualTestContext| cx.debug_bounds(format!("text-area-{id}").leak()).expect("the side draws as a code editor");
        near(area(original, cx).right().into(), sash("diff-gutter-sash", group, cx).x.into());
        // The modified side's border is left of its code editor.
        near(area(modified, cx).left().into(), f32::from(sash("diff-split-sash", group, cx).x) + 1.);
        (split.left, split.width)
    };
    let drag = |name: &str, group: u32, delta: f32, cx: &mut VisualTestContext| {
        let from = sash(name, group, cx);
        let to = from + point(px(delta), px(0.));
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        draw(cx);
        // Released, the sash no longer follows the pointer.
        cx.simulate_mouse_move(from, None, Modifiers::none());
        draw(cx);
    };
    let group = workbench.read_with(cx, |workbench, _| workbench.editors.id);
    let (half, width) = split(cx);
    near(half, width / 2.);

    drag("diff-split-sash", group, -80., cx);
    near(split(cx).0, half - 80.);
    drag("diff-gutter-sash", group, 30., cx);
    near(split(cx).0, half - 50.);
    compare("c.txt", cx);
    near(split(cx).0, half - 50.);
    drag("diff-split-sash", group, -width, cx);
    near(split(cx).0, 100.);
    drag("diff-split-sash", group, width, cx);
    near(split(cx).0, width - 100.);

    for name in ["diff-split-sash", "diff-gutter-sash"] {
        drag("diff-split-sash", group, -40., cx);
        assert!((split(cx).0 - half).abs() > 1.);
        let position = sash(name, group, cx);
        for click_count in [1, 2] {
            cx.simulate_event(gpui::MouseDownEvent { button: MouseButton::Left, position, modifiers: Modifiers::none(), click_count, first_mouse: false });
            cx.simulate_event(gpui::MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::none(), click_count });
        }
        draw(cx);
        near(split(cx).0, half);
    }

    // The editor changes its width during the drag: the sash stays at the pointer.
    let (from, size) = (sash("diff-split-sash", group, cx), cx.update(|window, _| window.viewport_size()));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_resize(gpui::size(size.width - px(200.), size.height));
    draw(cx);
    let to = from + point(px(-60.), px(0.));
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    draw(cx);
    assert!(split(cx).1 < width);
    near(split(cx).0, half - 60.);
    cx.simulate_resize(size);
    draw(cx);

    // Each group's diff has a split of its own, also while the group is not the active one.
    drag("diff-split-sash", group, -60., cx);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.splitEditor", vec![], window, cx)));
    draw(cx);
    let other = workbench.read_with(cx, |workbench, _| workbench.editors.id);
    assert_ne!(other, group);
    let (other_split, other_width) = split(cx);
    near(other_split, crate::diff_editor::sash_left(None, other_width));
    let focus = |group: u32, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| workbench.focus_group(group, window, cx));
        draw(cx);
    };
    focus(group, cx);
    let group_split = split(cx).0;
    focus(other, cx);
    drag("diff-split-sash", group, 20., cx);
    focus(group, cx);
    near(split(cx).0, group_split + 20.);
    focus(other, cx);
    near(split(cx).0, other_split);

    // The sash goes away under the pointer. A release it does not see ends the drag too, at the next move without the
    // button or at the next press.
    let from = sash("diff-split-sash", other, cx);
    let to = from + point(px(30.), px(0.));
    for press in [false, true] {
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        set("diffEditor.renderSideBySide", json!(false), cx);
        draw(cx);
        assert!(cx.debug_bounds(format!("diff-split-sash-{other}").leak()).is_none(), "inline has no sash");
        cx.simulate_mouse_up(from, MouseButton::Left, Modifiers::none());
        set("diffEditor.renderSideBySide", json!(true), cx);
        draw(cx);
        if press {
            cx.simulate_mouse_down(to, MouseButton::Left, Modifiers::none());
        }
        cx.simulate_mouse_move(to + point(px(30.), px(0.)), press.then_some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        draw(cx);
        near(split(cx).0, other_split);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// viewZones.ts puts a zone's `domNode` in the lines content, which viewLines.ts moves by the scroll left
/// (`_linesContent.setLeft`): inline, the deleted lines scroll sideways with the modified editor's lines.
#[gpui::test]
fn the_inline_deleted_lines_scroll_sideways_with_the_modified_editor(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("diff-inline-deleted-scroll-left", cx);
    std::fs::write(dir.join("a.txt"), format!("one\n{}\nthree\n", "d".repeat(300))).unwrap();
    std::fs::write(dir.join("b.txt"), format!("one\nthree\n{}\n", "x".repeat(300))).unwrap();
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.renderSideBySide", Some(&json!(false))).unwrap());
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![a, b], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let before = cx.debug_bounds("diff-deleted-line-2").expect("the deleted line 2 is drawn in a view zone");

    workbench.update(cx, |workbench, cx| {
        let viewport = workbench.editors.viewport;
        assert!(workbench.editors.active_mut().unwrap().set_scroll(0., 200., viewport), "the modified line is wider than the viewport");
        workbench.editor_scrolled(cx);
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let after = cx.debug_bounds("diff-deleted-line-2").expect("the deleted line 2 is drawn in a view zone");
    assert_eq!(after.left(), before.left() - gpui::px(200.), "the deleted line moves left by the scroll left");
    std::fs::remove_dir_all(dir).unwrap();
}
