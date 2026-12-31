use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext, px};
use serde_json::{Value, json};

use crate::host_sync::{HostMessage, HostSync};
use crate::languages::Languages;
use crate::diff_editor::ZoneSide;
use crate::editor::Position;
use crate::multi_diff_editor::{FileListRow, Row};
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
    std::fs::write(dir.join("c.txt"), "alpha\nbeta").unwrap();
    let (sender, receiver) = channel();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(sender), cx));
    (dir, workbench, receiver, cx)
}

fn file_uri(path: &Path) -> Value {
    crate::editor::uri_value("file", path)
}

/// A point in the left quarter of a row as wide as the file: its center is under the split sash.
fn off_the_sash(bounds: gpui::Bounds<gpui::Pixels>) -> gpui::Point<gpui::Pixels> {
    gpui::point(bounds.origin.x + bounds.size.width / 4., bounds.center().y)
}

#[gpui::test]
fn open_multi_diff_editor_shows_every_file_and_collapses_them(cx: &mut TestAppContext) {
    let (dir, workbench, receiver, cx) = workbench_in("multi-diff-open", cx);
    let (a, b, c) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")), file_uri(&dir.join("c.txt")));
    let options = json!({
        "multiDiffSourceUri": { "scheme": "scm-history-item", "path": "/repo/1..2" },
        "title": "Changes",
        "resources": [{ "originalUri": a, "modifiedUri": b }, { "modifiedUri": c }],
    });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options.clone()], window, cx)));
    cx.run_until_parked();

    let (names, rows, added) = workbench.read_with(cx, |workbench, _| {
        let names: Vec<String> = workbench.editors.editors.iter().map(|editor| workbench.editor_name(editor)).collect();
        let input = workbench.editors.active_multi_diff().unwrap();
        let rows = input.files[0].rows(&workbench.editors.model("file", &dir.join("a.txt")).unwrap().document().lines, 5, true, false, &[], &[]);
        (names, rows, input.files[1].status())
    });
    assert_eq!(names, ["Changes (2 files)"]);
    let line = |original, modified| Row::Line { original, modified };
    assert_eq!(rows, [line(Some(0), Some(0)), line(Some(1), Some(1)), line(Some(2), Some(2)), line(None, Some(3)), line(Some(3), Some(4))]);
    assert_eq!(added, Some("A"));

    // mainThreadEditorTabs.ts: a MultiDiffEditorInput tab lists the files with both sides.
    let opened = receiver.try_iter().filter(|message| message.method == "$acceptTabOperation").map(|message| message.args[0].clone()).filter(|operation| operation["kind"] == 0).last().unwrap();
    assert_eq!(opened["tabDto"]["input"]["kind"], 11);
    assert_eq!(opened["tabDto"]["input"]["diffEditors"].as_array().unwrap().len(), 1);
    assert_eq!(opened["tabDto"]["input"]["diffEditors"][0]["modified"]["path"], b["path"]);

    // The same source activates the open editor.
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.editors.len()), 1);

    let collapsed = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files.iter().map(|file| file.collapsed).collect::<Vec<_>>());
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.collapseAll", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert_eq!(collapsed(&workbench, cx), [true, true]);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.expandAll", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert_eq!(collapsed(&workbench, cx), [false, false]);

    // actions.ts: the editor title's items read these keys.
    let context = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!((&context["activeEditor"], &context["multiDiffEditorAllCollapsed"]), (&json!("multiDiffEditor"), &json!(false)));

    // Opening selected the first change ("Initialize first change"); Next Change walks on to b.txt's second change,
    // then the added file's, and wraps.
    let mut cursors = vec![workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().cursor)];
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().scroll_top), 0.);
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.editor_focus.is_focused(window)));
    for _ in 0..3 {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.goToNextChange", Vec::new(), window, cx)));
        cursors.push(workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().cursor));
    }
    assert_eq!(cursors, [Some((0, 2)), Some((0, 4)), Some((1, 1)), Some((0, 2))]);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.goToPreviousChange", Vec::new(), window, cx)));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().cursor), Some((1, 1)));

    // The models stay open while the editor shows them.
    workbench.update(cx, |workbench, _| workbench.editors.release_models(std::time::Instant::now() + std::time::Duration::from_secs(3600)));
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.model("file", &dir.join("c.txt")).is_some()));

    // Open File opens the modified file.
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.goToFile", vec![c], window, cx)));
    cx.run_until_parked();
    let active = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().name());
    assert_eq!(active, "c.txt");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn a_file_that_does_not_load_shows_the_binary_placeholder_and_reveal_scrolls_to_its_line(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-reveal", cx);
    let lines: Vec<String> = (1..=200).map(|line| format!("line {line}")).collect();
    std::fs::write(dir.join("long-a.txt"), lines.join("\n")).unwrap();
    let mut changed = lines.clone();
    changed[149] = "changed".into();
    std::fs::write(dir.join("long-b.txt"), changed.join("\n")).unwrap();
    // Named to sort before long-b.txt: the diffs follow the file list's path order.
    let missing = file_uri(&dir.join("a-missing.bin"));
    let long_b = file_uri(&dir.join("long-b.txt"));
    let options = json!({
        "title": "Commit",
        "resources": [{ "originalUri": missing, "modifiedUri": missing }, { "originalUri": file_uri(&dir.join("long-a.txt")), "modifiedUri": long_b }],
        "reveal": { "modifiedUri": long_b, "range": { "startLineNumber": 150, "startColumn": 1, "endLineNumber": 150, "endColumn": 1 } },
    });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    let (unloadable, cursor, scroll_top) = workbench.read_with(cx, |workbench, _| {
        let input = workbench.editors.active_multi_diff().unwrap();
        (input.files.iter().map(|file| file.unloadable).collect::<Vec<_>>(), input.cursor, input.scroll_top)
    });
    assert_eq!(unloadable, [true, false]);
    // multiDiffEditorWidgetImpl.ts `reveal` makes the file active and leaves its cursor.
    assert_eq!(cursor, Some((1, 1)));
    // Line 150 sits below the binary file (header 32, placeholder 100, padding 8), so the list scrolls past it.
    assert!(scroll_top > 140., "scrolled to {scroll_top}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Opens a.txt against b.txt and c.txt against d.txt as one source, revealing `range` of d.txt.
fn open_revealing_the_second_file(dir: &Path, workbench: &gpui::Entity<Workbench>, range: Value, cx: &mut VisualTestContext) {
    let uri = |name: &str| file_uri(&dir.join(name));
    let options = json!({
        "multiDiffSourceUri": { "scheme": "test", "path": "/source" },
        "title": "Changes",
        "resources": [{ "originalUri": uri("a.txt"), "modifiedUri": uri("b.txt") }, { "originalUri": uri("c.txt"), "modifiedUri": uri("d.txt") }],
        "reveal": { "modifiedUri": uri("d.txt"), "range": range },
    });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
}

fn line_2() -> Value {
    json!({ "startLineNumber": 2, "startColumn": 1, "endLineNumber": 2, "endColumn": 1 })
}

/// Lets the diff of file `index` take longer than the second the editor waits for its diffs, and that second pass.
fn hold_the_diff(workbench: &gpui::Entity<Workbench>, index: usize, cx: &mut VisualTestContext) -> (super::DiffOwner, diff::DiffOptions) {
    let pending = |workbench: &Workbench| workbench.editors.active_multi_diff().is_some_and(|input| input.files.iter().all(|file| file.pending_diff.is_some()));
    while !workbench.read_with(cx, |workbench, _| pending(workbench)) {
        assert!(cx.executor().tick(), "the diffs start at once");
    }
    let held = workbench.update(cx, |workbench, _| {
        let id = workbench.editors.active_tab().unwrap().model_id;
        let file = &mut workbench.active_multi_diff_mut().unwrap().files[index];
        let pending = file.pending_diff.as_mut().unwrap();
        pending._task = gpui::Task::ready(());
        (super::DiffOwner { id, key: pending.key.clone(), original: file.original.clone(), modified: file.modified.clone() }, pending.options)
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    held
}

/// multiDiffEditorWidgetImpl.ts `reveal` waits for a diff only to show a range.
#[gpui::test]
fn a_reveal_of_a_file_does_not_wait_for_its_diff(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-reveal-file", cx);
    std::fs::write(dir.join("d.txt"), "alpha\nBETA").unwrap();
    open_revealing_the_second_file(&dir, &workbench, Value::Null, cx);
    hold_the_diff(&workbench, 1, cx);
    workbench.read_with(cx, |workbench, _| {
        let input = workbench.editors.active_multi_diff().unwrap();
        assert!(input.files[1].pending_diff.is_some());
        assert_eq!(input.cursor.unwrap().0, 1);
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// A file without a diff has no height yet: a reveal below it waits for one, and a scroll meanwhile ends it.
#[gpui::test]
fn a_reveal_waits_for_the_diffs_above_unless_the_list_scrolls(cx: &mut TestAppContext) {
    for scrolls in [false, true] {
        let (dir, workbench, _receiver, cx) = workbench_in(&format!("multi-diff-reveal-below-{scrolls}"), cx);
        let text = numbered(200).join("\n");
        std::fs::write(dir.join("b.txt"), &text).unwrap();
        std::fs::write(dir.join("d.txt"), &text).unwrap();
        open_revealing_the_second_file(&dir, &workbench, Value::Null, cx);
        let (owner, options) = hold_the_diff(&workbench, 0, cx);
        if scrolls {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            let list = workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().view_bounds.get());
            cx.simulate_event(gpui::ScrollEvent { position: list.center(), delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-60.))), ..Default::default() });
        }
        let scrolled = workbench.update(cx, |workbench, cx| {
            let input = workbench.active_multi_diff_mut().unwrap();
            assert!(!input.opening.as_ref().unwrap().waiting && input.cursor.is_none(), "the list shows, the reveal waits");
            let scrolled = input.scroll_top;
            workbench.diff_computed(owner, crate::diff_editor::ComputedDiff::of("one\ntwo\nthree\nfour", &text, (1, 1), options), cx);
            scrolled
        });
        assert_eq!(scrolled > 0., scrolls);
        let (cursor, scroll_top) = workbench.read_with(cx, |workbench, _| {
            let input = workbench.editors.active_multi_diff().unwrap();
            (input.cursor, input.scroll_top)
        });
        match scrolls {
            true => assert_eq!((cursor, scroll_top), (None, scrolled)),
            false => assert!(cursor.unwrap().0 == 1 && scroll_top > 1000., "{cursor:?} at {scroll_top}"),
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// A list can name the same two files twice: each row gets its own diff.
#[gpui::test]
fn a_pair_listed_twice_gets_both_diffs(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-twice", cx);
    let pair = json!({ "originalUri": file_uri(&dir.join("a.txt")), "modifiedUri": file_uri(&dir.join("b.txt")) });
    let options = json!({ "title": "Changes", "resources": [pair, pair] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    let done = workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files.iter().map(|file| file.diff.is_some() && file.pending_diff.is_none()).collect::<Vec<_>>());
    assert_eq!(done, [true, true]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// multiDiffEditorWidgetImpl.ts `reveal` cancels the pending one: a file made active meanwhile stays the active one.
#[gpui::test]
fn a_late_diff_does_not_reveal_over_a_newer_navigation(cx: &mut TestAppContext) {
    for navigates in [false, true] {
        let (dir, workbench, _receiver, cx) = workbench_in(&format!("multi-diff-late-{navigates}"), cx);
        std::fs::write(dir.join("d.txt"), "alpha\nBETA").unwrap();
        open_revealing_the_second_file(&dir, &workbench, line_2(), cx);
        let (owner, options) = hold_the_diff(&workbench, 1, cx);
        workbench.update(cx, |workbench, cx| {
            let input = workbench.active_multi_diff_mut().unwrap();
            assert!(!input.opening.as_ref().unwrap().waiting && input.cursor.is_none(), "the list shows, the reveal waits");
            if navigates {
                input.focus(0, ZoneSide::Modified);
            }
            workbench.diff_computed(owner, crate::diff_editor::ComputedDiff::of("alpha\nbeta", "alpha\nBETA", (1, 1), options), cx);
        });
        let active = workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().cursor.unwrap().0);
        assert_eq!(active, usize::from(!navigates));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// multiDiffEditorWidgetImpl.ts `_revealRangeOnceDiffIsComputed` waits for `isDiffUpToDate`, not for any diff.
#[gpui::test]
fn a_reveal_in_an_open_editor_waits_for_the_diff_of_an_edited_file(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-reveal-edited", cx);
    std::fs::write(dir.join("d.txt"), "alpha\nBETA").unwrap();
    open_revealing_the_second_file(&dir, &workbench, line_2(), cx);
    cx.run_until_parked();
    let revealed = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().opening.is_none())
    };
    assert!(revealed(cx));
    workbench.update(cx, |workbench, cx| {
        workbench.active_multi_diff_mut().unwrap().files[1].modified_editor.as_mut().unwrap().type_text("zero\n");
        cx.notify();
    });
    open_revealing_the_second_file(&dir, &workbench, line_2(), cx);
    assert!(!revealed(cx));
    cx.executor().advance_clock(std::time::Duration::from_millis(200));
    assert!(revealed(cx));
    std::fs::remove_dir_all(dir).unwrap();
}

/// multiDiffEditorWidget.test.ts `showFileBelowAnother`: a.txt against b.txt above `long` (original, modified),
/// side by side or inline.
fn show_file_below_another<'a>(name: &str, long: (&[String], &[String]), side_by_side: bool, cx: &'a mut TestAppContext) -> (PathBuf, gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let (dir, workbench, _receiver, cx) = workbench_in(name, cx);
    std::fs::write(dir.join("long-a.txt"), long.0.join("\n")).unwrap();
    std::fs::write(dir.join("long-b.txt"), long.1.join("\n")).unwrap();
    let setting = if side_by_side { "diffEditor.useInlineViewWhenSpaceIsLimited" } else { "diffEditor.renderSideBySide" };
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived(setting, Some(&json!(false))).unwrap());
    let resources = json!([
        { "originalUri": file_uri(&dir.join("a.txt")), "modifiedUri": file_uri(&dir.join("b.txt")) },
        { "originalUri": file_uri(&dir.join("long-a.txt")), "modifiedUri": file_uri(&dir.join("long-b.txt")) },
    ]);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![json!({ "title": "Changes", "resources": resources })], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.diff_side_by_side()), side_by_side);
    (dir, workbench, cx)
}

/// Reveals `range` (1-based) in the second file.
fn reveal(workbench: &gpui::Entity<Workbench>, range: diff::Range, side: Option<ZoneSide>, highlight: bool, cx: &mut VisualTestContext) {
    workbench.update(cx, |workbench, cx| workbench.reveal_multi_diff_range(1, range, side, highlight, cx));
}

/// Whether the list shows the second file's row that `shows` picks.
fn list_shows(workbench: &gpui::Entity<Workbench>, shows: impl Fn(&Row) -> bool, cx: &mut VisualTestContext) -> bool {
    workbench.read_with(cx, |workbench, _| {
        let input = workbench.editors.active_multi_diff().unwrap();
        let (side_by_side, line_height, variant) = (workbench.diff_side_by_side(), workbench.multi_diff_line_height(), workbench.multi_diff_variant());
        let rows = workbench.multi_diff_rows(&input.files[1], side_by_side);
        let row = rows.iter().position(shows).expect("the file has the row");
        let top = workbench.multi_diff_file_height(&input.files[0], side_by_side, line_height) + variant.editor_top + super::rows_height(&rows[..row], line_height, variant.placeholder_height);
        input.scroll_top <= top && top + line_height <= input.scroll_top + input.view_height.get()
    })
}

fn highlight(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Option<(u32, Position, Position)> {
    workbench.read_with(cx, |workbench, _| workbench.goto_symbol.highlight.map(|(model, start, end, _)| (model, start, end)))
}

fn side_model(workbench: &gpui::Entity<Workbench>, side: ZoneSide, cx: &mut VisualTestContext) -> u32 {
    workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files[1].editor(side).unwrap().model_id)
}

fn numbered(count: usize) -> Vec<String> {
    (1..=count).map(|line| format!("line {line}")).collect()
}

/// multiDiffEditorWidget.test.ts: 'reveals a range far into a file by scrolling the list, so that later layouts keep
/// it visible', with `highlight` only when set.
#[gpui::test]
fn a_reveal_scrolls_the_list_to_a_range_far_into_a_file(cx: &mut TestAppContext) {
    let lines = numbered(400);
    let changed: Vec<String> = lines.iter().enumerate().map(|(index, line)| if index % 3 == 0 { format!("changed {}", index + 1) } else { line.clone() }).collect();
    let (dir, workbench, cx) = show_file_below_another("multi-diff-reveal-far", (&lines, &changed), true, cx);
    let line_301 = |row: &Row| matches!(row, Row::Line { modified: Some(300), .. });
    assert!(!list_shows(&workbench, line_301, cx));
    reveal(&workbench, diff::Range::new(301, 1, 301, 1), Some(ZoneSide::Modified), false, cx);
    assert!(list_shows(&workbench, line_301, cx));
    assert_eq!(highlight(&workbench, cx), None);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(list_shows(&workbench, line_301, cx), "a later layout keeps the range in view");
    let scroll = workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files[1].modified_editor.as_ref().unwrap().scroll.top);
    assert!(scroll > 0., "the file's editor shows the part of it the list scrolled to");

    reveal(&workbench, diff::Range::new(301, 1, 301, 5), Some(ZoneSide::Modified), true, cx);
    assert_eq!(highlight(&workbench, cx), Some((side_model(&workbench, ZoneSide::Modified, cx), Position::new(300, 0), Position::new(300, 4))));
    std::fs::remove_dir_all(dir).unwrap();
}

/// multiDiffEditorWidget.test.ts: 'reveals a range of the original document in the modified editor of an inline diff'
/// and 'reveals deleted text of an inline diff in the view zone that shows it'.
#[gpui::test]
fn an_inline_reveal_of_an_original_range_shows_its_modified_text_or_its_deleted_row(cx: &mut TestAppContext) {
    let lines = numbered(300);
    let mut modified: Vec<String> = (1..=200).map(|line| format!("inserted {line}")).collect();
    modified.extend(lines.iter().enumerate().map(|(index, line)| if index == 149 { "changed 150".to_string() } else { line.clone() }));
    modified.retain(|line| !matches!(line.as_str(), "line 260" | "line 261"));
    let (dir, workbench, cx) = show_file_below_another("multi-diff-reveal-inline", (&lines, &modified), false, cx);
    // Without a side, the range is of the original document, whose line 150 is line 350 of the modified one.
    reveal(&workbench, diff::Range::new(150, 1, 150, 9), None, true, cx);
    assert_eq!(highlight(&workbench, cx), Some((side_model(&workbench, ZoneSide::Modified, cx), Position::new(349, 0), Position::new(349, 11))));
    assert!(list_shows(&workbench, |row| matches!(row, Row::Line { modified: Some(349), .. }), cx));

    // The deleted line 260 has no modified text: its row shows, without a highlight.
    workbench.update(cx, |workbench, _| workbench.goto_symbol.highlight = None);
    reveal(&workbench, diff::Range::new(260, 3, 260, 3), None, true, cx);
    assert!(list_shows(&workbench, |row| matches!(row, Row::Line { original: Some(259), modified: None }), cx));
    assert_eq!(highlight(&workbench, cx), None);
    std::fs::remove_dir_all(dir).unwrap();
}

/// multiDiffEditorWidget.test.ts: 'expands a collapsed file to reveal a range in it'.
#[gpui::test]
fn a_reveal_expands_a_collapsed_file(cx: &mut TestAppContext) {
    let lines = numbered(400);
    let changed: Vec<String> = lines.iter().enumerate().map(|(index, line)| if index % 3 == 0 { format!("changed {}", index + 1) } else { line.clone() }).collect();
    let (dir, workbench, cx) = show_file_below_another("multi-diff-reveal-collapsed", (&lines, &changed), true, cx);
    workbench.update(cx, |workbench, _| workbench.active_multi_diff_mut().unwrap().files[1].collapsed = true);
    reveal(&workbench, diff::Range::new(301, 1, 301, 1), Some(ZoneSide::Modified), false, cx);
    assert!(!workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files[1].collapsed));
    assert!(list_shows(&workbench, |row| matches!(row, Row::Line { modified: Some(300), .. }), cx));
    std::fs::remove_dir_all(dir).unwrap();
}

/// multiDiffEditorWidget.test.ts: 'reveals a range beyond the right edge by scrolling all files horizontally, and
/// keeps the editor where the list scrolled it', for the file's own editor.
#[gpui::test]
fn a_reveal_beyond_the_right_edge_scrolls_the_editor_sideways_only(cx: &mut TestAppContext) {
    let lines = numbered(400);
    let mut original = lines.clone();
    original[300] = (0..100).map(|index| format!("word{index}")).collect::<Vec<_>>().join(" ");
    let changed: Vec<String> = lines.iter().enumerate().map(|(index, line)| if index % 3 == 0 { format!("changed {}", index + 1) } else { line.clone() }).collect();
    let (dir, workbench, cx) = show_file_below_another("multi-diff-reveal-sideways", (&original, &changed), true, cx);
    let end = original[300].len() + 1;
    let scroll = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files[1].original_editor.as_ref().unwrap().scroll);
    let before = scroll(cx);
    reveal(&workbench, diff::Range::new(301, end - 5, 301, end), None, false, cx);
    let after = scroll(cx);
    assert!(after.left > 0., "scrolled to {}", after.left);
    assert_eq!(after.top, before.top, "the list, not the editor, scrolls vertically");
    assert!(list_shows(&workbench, |row| matches!(row, Row::Line { original: Some(300), .. }), cx));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn a_history_item_source_lists_its_changes_and_the_file_list_toggles(cx: &mut TestAppContext) {
    let (dir, workbench, receiver, cx) = workbench_in("multi-diff-history", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    let query = json!({ "repositoryId": "scm3", "historyItemId": "abc", "historyItemParentId": "def" }).to_string();
    let options = json!({ "title": "abc - subject", "multiDiffSourceUri": { "scheme": "scm-history-item", "path": "/repo", "query": query } });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    // ScmHistoryItemResolver: the repository's history provider answers with the item's changes.
    let call = receiver.try_iter().find(|message| message.method == "$provideHistoryItemChanges").unwrap();
    assert_eq!(call.args, [json!(3), json!("abc"), json!("def")]);
    drop(call.reply.unwrap().send(Ok(json!([{ "uri": b, "originalUri": a, "modifiedUri": b }]))));
    cx.run_until_parked();
    let name = workbench.read_with(cx, |workbench, _| workbench.editor_name(&workbench.editors.editors[0]));
    assert_eq!(name, "abc - subject (1 file)");

    // The file list shows until Toggle Files hides it.
    let visible = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, _| workbench.key_context(window)["multiDiffEditorFileListEnabled"].clone());
    assert_eq!(visible(&workbench, cx), json!(true));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.toggleFileList", Vec::new(), window, cx)));
    assert_eq!(visible(&workbench, cx), json!(false));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.focusFileList", Vec::new(), window, cx)));
    assert_eq!(visible(&workbench, cx), json!(true));
    cx.run_until_parked();

    // Files View & Position moves the list to the left of the diffs and back.
    let positions = workbench.update_in(cx, |workbench, window, _| {
        let context = workbench.key_context(window);
        crate::menus::menu_actions(&workbench.menus, crate::menus::MenuId::MultiDiffEditorFilesViewAndPosition, &context)
    });
    assert!(format!("{positions:?}").contains("\"Left\"") && format!("{positions:?}").contains("\"Right\""), "{positions:?}");
    let list_left = |cx: &mut VisualTestContext| cx.debug_bounds("multi-diff-file-list").expect("the file list draws").left();
    let right = list_left(cx);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.positionFileListLeft", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert_eq!(workbench.update_in(cx, |workbench, window, _| workbench.key_context(window)["multiDiffEditorFileListPosition"].clone()), json!("left"));
    let left = list_left(cx);
    assert!(left < right, "the list moved from x {right:?} to {left:?}");
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.positionFileListRight", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert_eq!(list_left(cx), right);

    // The sash drags the list wider and stores the width; a double click gives back the default 260px.
    let list_width = |cx: &mut VisualTestContext| f32::from(cx.debug_bounds("multi-diff-file-list").unwrap().size.width);
    assert_eq!(list_width(cx), 260.);
    let sash = cx.debug_bounds("multi-diff-file-list-sash").expect("the sash draws").center();
    cx.simulate_mouse_down(sash, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(sash - gpui::point(px(40.), px(0.)), Some(gpui::MouseButton::Left), gpui::Modifiers::none());
    cx.simulate_mouse_up(sash - gpui::point(px(40.), px(0.)), gpui::MouseButton::Left, gpui::Modifiers::none());
    assert_eq!(list_width(cx), 300.);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.profile_storage.lock().unwrap().get("multiDiffEditor.fileListWidth").map(str::to_string)), Some("300".into()));
    let sash = cx.debug_bounds("multi-diff-file-list-sash").unwrap().center();
    cx.simulate_event(gpui::MouseDownEvent { button: gpui::MouseButton::Left, position: sash, modifiers: gpui::Modifiers::none(), click_count: 2, first_mouse: false });
    cx.simulate_mouse_up(sash, gpui::MouseButton::Left, gpui::Modifiers::none());
    assert_eq!(list_width(cx), 260.);

    // multiDiffEditorWithFileListWidget.ts 1.148.0: a window too narrow for 400px of diffs and 160px of list keeps the
    // list at its minimum width; the diffs give up theirs.
    let size = cx.update(|window, _| window.bounds().size);
    cx.simulate_resize(gpui::size(px(500.), size.height));
    // The frame after the resize measures the width; the next one lays the list out with it.
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert_eq!(list_width(cx), 160., "the list keeps its minimum width in a narrow editor");
    assert_eq!(visible(&workbench, cx), json!(true));
    cx.simulate_resize(size);
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert_eq!(list_width(cx), 260.);

    // actions.ts 1.148.0: Toggle Files is a split button, on `actionBar.toggledBackground` while the list shows, whose
    // dropdown lists the view modes and the sides but not Toggle Files.
    assert!(cx.debug_bounds("split-button-primary-multiDiffEditor.toggleFileList").is_some(), "Toggle Files is the primary");
    let (split, toggle) = (cx.debug_bounds("split-editor").unwrap(), cx.debug_bounds("split-button-MultiDiffEditorFileListToggle").unwrap());
    assert!(split.right() <= toggle.left(), "Split Editor (order 100000) comes before Toggle Files (100001): {split:?} {toggle:?}");
    let chevron = cx.debug_bounds("split-button-dropdown-MultiDiffEditorFileListToggle").unwrap().center();
    cx.simulate_click(chevron, gpui::Modifiers::none());
    cx.run_until_parked();
    let dropdown = workbench.read_with(cx, |workbench, _| {
        let menu = workbench.context_menu.as_ref().expect("the chevron opens the dropdown");
        menu.levels[0].actions.iter().map(|action| match action {
            crate::menus::MenuAction::Command { title, checked, .. } => format!("{title}{}", if *checked { " *" } else { "" }),
            _ => "-".into(),
        }).collect::<Vec<_>>()
    });
    assert_eq!(dropdown, ["View as List *", "View as Tree", "-", "Left", "Right *"]);
    cx.simulate_keystrokes("escape");
    let checked = workbench.update_in(cx, |workbench, window, _| {
        let context = workbench.key_context(window);
        crate::menus::menu_actions(&workbench.menus, crate::menus::MenuId::MultiDiffEditorFileListToggle, &context)[0].clone()
    });
    assert!(matches!(checked, crate::menus::MenuAction::Command { checked: true, .. }), "the primary is checked while the list shows: {checked:?}");

    // The layout debug state opens as a jsonl model in the side group, which then logs each change as a JSON patch.
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.openLayoutDebug", Vec::new(), window, cx)));
    let lines = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines.clone());
    let first: Value = serde_json::from_str(&lines(cx)[0]).unwrap();
    assert_eq!(first["set"]["items"][0]["collapsed"], false);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.groups_in_grid_order().len()), 2);
    workbench.update(cx, |workbench, _| {
        workbench.editors.multi_diffs.values_mut().next().unwrap().files[0].collapsed = true;
        workbench.append_multi_diff_layout_logs();
    });
    let written = lines(cx);
    let last: Value = serde_json::from_str(&written[written.len() - 2]).unwrap();
    assert!(last["patch"].as_array().unwrap().contains(&json!({ "op": "replace", "path": "/items/0/collapsed", "value": true })), "{written:?}");
    workbench.update(cx, |workbench, _| workbench.append_multi_diff_layout_logs());
    assert_eq!(lines(cx).len(), written.len(), "an unchanged state appends nothing");
    std::fs::remove_dir_all(dir).unwrap();
}

/// scmMultiDiffSourceResolver.ts `ScmResolvedMultiDiffSource` follows its group: a splice adds the new file, and a file
/// that stays keeps its state (multiDiffEditorInput.ts keys items by their URIs).
#[gpui::test]
fn an_scm_group_editor_follows_the_group_and_keeps_each_file_state(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-scm-group", cx);
    std::fs::write(dir.join("c.txt"), "c").unwrap();
    let root = dir.to_string_lossy().to_string();
    let raw = |handle: u64, name: &str| {
        let uri = file_uri(&dir.join(name));
        json!([handle, uri, [null, null], "Modified", false, false, "", null, null, uri])
    };
    let input = json!({ "scheme": "vscode-scm", "path": "git/scm0/input" });
    let request = |cx: &mut VisualTestContext, method: &str, args: Vec<Value>| workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_scm_request(method, &args, window, cx)));
    request(cx, "$registerSourceControl", vec![json!(0), Value::Null, json!("git"), json!("Git"), json!({ "scheme": "file", "path": root }), Value::Null, input]);
    request(cx, "$registerGroups", vec![json!(0), json!([[2, "workingTree", "Changes", {}, false]]), json!([[2, [[0, 0, [raw(1, "a.txt")]]]]])]);
    let options = json!({ "title": "Changes", "repositoryUri": { "scheme": "file", "path": root }, "resourceGroupId": "workingTree" });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openScmMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    workbench.update(cx, |workbench, _| workbench.active_multi_diff_mut().unwrap().files[0].collapsed = true);
    request(cx, "$spliceResourceStates", vec![json!(0), json!([[2, [[1, 0, [raw(2, "c.txt")]]]]])]);
    cx.run_until_parked();
    let files = workbench.read_with(cx, |workbench, _| {
        let input = workbench.editors.active_multi_diff().unwrap();
        input.files.iter().map(|file| (file.modified.as_ref().unwrap().path.file_name().unwrap().to_string_lossy().to_string(), file.collapsed)).collect::<Vec<_>>()
    });
    assert_eq!(files, [("a.txt".to_string(), true), ("c.txt".to_string(), false)]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// scmMultiDiffSourceResolver.ts `goToFileEditorTitle`: Open File names the editor of a history item's file
/// "{name} ({display id})" (fileEditorInput.ts `preferredName`), and its title puts the name before the path.
#[gpui::test]
fn open_file_of_a_history_item_names_the_editor_after_the_item(cx: &mut TestAppContext) {
    let (dir, workbench, receiver, cx) = workbench_in("multi-diff-history-title", cx);
    let path = dir.join("b.txt").to_string_lossy().to_string();
    let (original, modified) = (json!({ "scheme": "git", "path": path, "query": "def" }), json!({ "scheme": "git", "path": path, "query": "abc" }));
    let query = json!({ "repositoryId": "scm3", "historyItemId": "abc", "historyItemParentId": "def", "historyItemDisplayId": "abc1" }).to_string();
    let options = json!({ "title": "abc - subject", "multiDiffSourceUri": { "scheme": "scm-history-item", "path": "/repo", "query": query } });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    let call = receiver.try_iter().find(|message| message.method == "$provideHistoryItemChanges").unwrap();
    drop(call.reply.unwrap().send(Ok(json!([{ "uri": modified, "originalUri": original, "modifiedUri": modified }]))));
    cx.run_until_parked();
    for call in receiver.try_iter().filter(|message| message.method == "resolveTextContent") {
        drop(call.reply.unwrap().send(Ok(json!("one"))));
    }
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.goToFile", vec![modified.clone()], window, cx)));
    cx.run_until_parked();
    let (name, scheme) = workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        (workbench.editor_name(editor), editor.document().scheme.clone())
    });
    assert_eq!((name.as_str(), scheme.as_str()), ("b.txt (abc1)", "git"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// actions.ts `FocusFileListAction` moves the keyboard focus into the list; its keys move the list's focus and Enter
/// opens the focused file, which takes the focus (multiDiffEditorFileList.ts `_open`).
#[gpui::test]
fn focus_file_list_takes_the_keys_and_enter_opens_the_file(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-file-list-focus", cx);
    let (a, b, c) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")), file_uri(&dir.join("c.txt")));
    let options = json!({ "title": "Changes", "resources": [{ "originalUri": a, "modifiedUri": b }, { "modifiedUri": c }] });
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("keybindings.json"));
        drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx));
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.focusFileList", Vec::new(), window, cx)));
    cx.run_until_parked();
    let state = |cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, _| {
            let input = workbench.editors.active_multi_diff().unwrap();
            let context = workbench.key_context(window);
            (input.cursor.map(|cursor| cursor.0), input.file_list_focus.clone(), context.get("multiDiffEditorFileListFocus") == Some(&json!(true)), workbench.editor_focus.is_focused(window))
        })
    };
    assert_eq!(state(cx), (Some(0), None, true, false));
    cx.simulate_keystrokes("down");
    assert_eq!(state(cx), (Some(0), Some(FileListRow::File(1)), true, false), "the list's focus moves, the selection stays");
    cx.simulate_keystrokes("enter");
    assert_eq!(state(cx), (Some(1), None, false, true));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Each side of each file is a code editor with its own comments controller: every side's commenting ranges are
/// asked for, so the original side reserves its comment lane too.
#[gpui::test]
fn every_file_side_asks_for_its_commenting_ranges(cx: &mut TestAppContext) {
    let (dir, workbench, receiver, cx) = workbench_in("multi-diff-commenting", cx);
    let (a, b, c) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")), file_uri(&dir.join("c.txt")));
    let options = json!({ "title": "Changes", "resources": [{ "originalUri": a, "modifiedUri": b }, { "modifiedUri": c }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.handle_comments_request("$registerCommentController", &[json!(1), json!("review"), json!("Review"), json!("test.ext")], window, cx);
        workbench.handle_comments_request("$updateCommentingRanges", &[json!(1)], window, cx);
    });
    cx.run_until_parked();
    // fsPath: a model keyed by its URI string comes back with a lowercase drive letter on Windows.
    let asked: Vec<String> = receiver.try_iter().filter(|message| message.method == "$provideCommentingRanges").map(|message| crate::uri::json_fs_path(&message.args[1])).collect();
    for side in [a, b, c] {
        assert!(asked.contains(&crate::uri::json_fs_path(&side)), "{asked:?} has {side}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// diffEditorItemTemplate.ts gives each file a diff editor with its 35px gutter: Revert Block shows where the modified
/// side is writable and reverts that file's change in its model, with no editor open on it.
#[gpui::test]
fn revert_block_in_a_file_reverts_its_change(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-revert", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    let options = json!({ "title": "Changes", "resources": [{ "originalUri": a, "modifiedUri": b }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    let (width, context) = workbench.read_with(cx, |workbench, _| {
        let file = &workbench.editors.active_multi_diff().unwrap().files[0];
        let width = workbench.multi_diff_split(file, true).1;
        let computed = file.diff.as_ref().unwrap();
        (width, super::super::diff_gutter::hunk_context(workbench, file.original.as_ref(), file.modified.as_ref().unwrap(), &computed.diff.changes[0], computed.versions).unwrap())
    });
    assert_eq!(width, 35.);
    // Extensions pass the arguments: ranges past the model and resources no diff editor shows change nothing.
    let mut past_end = context.clone();
    past_end["mapping"]["modified"]["endLineNumberExclusive"] = json!(40);
    let mut not_shown = context.clone();
    not_shown["originalUri"] = file_uri(&dir.join("c.txt"));
    for args in [past_end, not_shown] {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("diffEditor.revert", vec![args], window, cx)));
    }
    let lines = workbench.read_with(cx, |workbench, _| workbench.editors.model("file", &dir.join("b.txt")).unwrap().document().lines.clone());
    assert_eq!(lines, ["one", "TWO", "three", "inserted", "four"]);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("diffEditor.revert", vec![context], window, cx)));
    cx.run_until_parked();
    let lines = workbench.read_with(cx, |workbench, _| workbench.editors.model("file", &dir.join("b.txt")).unwrap().document().lines.clone());
    assert_eq!(lines, ["one", "two", "three", "inserted", "four"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// multiDiffEditor.ts `MultiDiffEditorContentMenuOverlay`: the `multiDiffEditor/content` toolbar floats over the diffs
/// while the menu has actions.
#[gpui::test]
fn the_content_menu_floats_over_the_diffs(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-content-menu", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    let options = json!({ "title": "Changes", "resources": [{ "originalUri": a, "modifiedUri": b }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    let draw = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    };
    draw(cx);
    assert!(cx.debug_bounds("multi-diff-floating-menu").is_none(), "no actions, no toolbar");
    workbench.update(cx, |workbench, _| {
        let entry = crate::menus::Entry::Command { id: "port.keep".into(), precondition: None, toggled: None, alt: None };
        workbench.menus.push(crate::menus::MenuItem { menu: crate::menus::MenuId::MultiDiffEditorContent, entry, title: "Keep".into(), group: "navigation".into(), order: 0., when: None });
    });
    draw(cx);
    let menu = cx.debug_bounds("multi-diff-floating-menu").expect("the content menu floats over the diffs");
    let window = cx.update(|window, _| window.viewport_size());
    assert_eq!(f32::from(menu.size.height), 28.);
    assert!(f32::from(window.width - menu.right()) >= 28., "28px from the diffs' right edge");
    let bottom = menu.bottom();
    workbench.update(cx, |workbench, _| {
        let entry = crate::menus::Entry::Command { id: "port.undo".into(), precondition: None, toggled: None, alt: None };
        workbench.menus.push(crate::menus::MenuItem { menu: crate::menus::MenuId::MultiDiffEditorContent, entry, title: "Undo".into(), group: "navigation".into(), order: 1., when: None });
    });
    draw(cx);
    let menu = cx.debug_bounds("multi-diff-floating-menu").unwrap();
    // The reference's toolbar of two actions: 30px high, as far from the bottom as the single button.
    assert_eq!((f32::from(menu.size.height), menu.bottom()), (30., bottom));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn a_pinch_over_a_multi_diff_file_zooms_the_editor(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-pinch", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    let options = json!({ "title": "Changes", "resources": [{ "originalUri": a, "modifiedUri": b }] });
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_setting("editor.mouseWheelZoom", json!(true));
        drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx));
    });
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let modified = workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files[0].modified_editor.as_ref().unwrap().model_id);
    let position = cx.debug_bounds(format!("text-area-{modified}").leak()).unwrap().center();
    cx.simulate_event(gpui::PinchEvent { position, delta: 0.1, ..Default::default() });
    assert!(workbench.read_with(cx, |workbench, _| workbench.editor_zoom.level()) > 0.);
    std::fs::remove_dir_all(dir).unwrap();
}

/// diffEditorItemTemplate.ts: each file side is a code editor drawn where the list shows it. A press focuses that
/// side; the modified side takes typing and undo and its diff follows, the original stays read-only, and find opens
/// over the focused side.
#[gpui::test]
fn a_file_side_is_a_code_editor_that_takes_the_press_typing_and_find(cx: &mut TestAppContext) {
    use gpui::{Modifiers, point, px};
    let (dir, workbench, receiver, cx) = workbench_in("multi-diff-editing", cx);
    // A test window starts inactive, and an inactive window's editor draws no cursor.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.useInlineViewWhenSpaceIsLimited", Some(&json!(false))).unwrap());
    let options = json!({ "title": "Changes", "resources": [{ "originalUri": a, "modifiedUri": b }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (original, modified, line_height) = workbench.read_with(cx, |workbench, _| {
        let file = &workbench.editors.active_multi_diff().unwrap().files[0];
        (file.original_editor.as_ref().unwrap().model_id, file.modified_editor.as_ref().unwrap().model_id, workbench.multi_diff_line_height())
    });
    let selector = |id: u32| -> &'static str { format!("text-area-{id}").leak() };
    let line = |path: &str, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.model("file", &dir.join(path)).unwrap().document().lines[1].clone());
    let changes = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files[0].diff.as_ref().unwrap().diff.changes.len());
    assert_eq!(changes(cx), 2);

    let tab = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let index = workbench.editors.active_index().unwrap();
            (workbench.tab_shows_dirty(index), workbench.editors.editors[index].preview)
        })
    };
    assert_eq!(tab(cx), (false, true), "the multi diff editor opens as a preview");

    let area = cx.debug_bounds(selector(modified)).expect("the modified side draws as a code editor");
    let ruler = cx.debug_bounds(format!("overview-ruler-{modified}").leak()).expect("a file side keeps its decorations overview ruler");
    assert_eq!((ruler.right(), ruler.size.height), (area.right(), area.size.height), "the ruler runs along the side's right edge");
    cx.simulate_click(point(area.right() - px(40.), area.top() + px(line_height * 1.5)), Modifiers::none());
    cx.run_until_parked();
    let hidden = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.cursor_blink.borrow().hidden);
    assert!(!hidden(cx));
    cx.executor().advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    assert!(hidden(cx), "the focused file side's cursor blinks");
    assert!(cx.debug_bounds("editor-status-workbench.action.editor.changeLanguageMode").is_some(), "the focused side's status entries show");
    assert!(cx.debug_bounds("editor-status-workbench.action.editor.changeEncoding").is_none(), "`toEditorWithEncodingSupport` of a multi diff editor is null");
    cx.simulate_input("x");
    cx.run_until_parked();
    assert_eq!(line("b.txt", cx), "TWOx");
    let changed: Vec<String> = receiver.try_iter().filter(|message| message.method == "$acceptModelChanged").map(|message| crate::uri::json_fs_path(&message.args[0])).collect();
    assert_eq!(changed, [crate::uri::json_fs_path(&file_uri(&dir.join("b.txt")))], "the host sees the edit of the file, not of the multi diff tab");
    assert_eq!(tab(cx), (true, false), "the edit makes the tab dirty and pins it");
    let tabs = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.editors.iter().map(|tab| (tab.document().path.clone(), tab.preview)).collect::<Vec<_>>());
    assert_eq!(tabs(cx).len(), 1);
    cx.executor().advance_clock(std::time::Duration::from_millis(800));
    cx.run_until_parked();
    assert_eq!(tabs(cx)[1], (dir.join("b.txt"), false), "textFileEditorTracker opens the dirty file pinned");
    let opened: Vec<Value> = receiver.try_iter().filter(|message| message.method == "$acceptTabOperation" && message.args[0]["kind"] == 0).map(|message| message.args[0]["tabDto"]["input"]["uri"]["path"].clone()).collect();
    assert_eq!(opened, [file_uri(&dir.join("b.txt"))["path"].clone()], "the host sees the opened tab, so TypeScript validates the file");
    let active = workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().is_some());
    assert!(active, "the dirty file's editor opens inactive");
    let run = |command: &str, cx: &mut VisualTestContext| drop(workbench.update_in(cx, |workbench, window, cx| workbench.execute_command(command, vec![], window, cx)));
    run("undo", cx);
    cx.run_until_parked();
    assert_eq!(line("b.txt", cx), "TWO");
    assert_eq!(tab(cx), (false, false));
    run("cursorHomeSelect", cx);
    cx.simulate_input("two");
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!((line("b.txt", cx), changes(cx)), ("two".to_string(), 1), "the edit recomputes the file's diff");
    // The frame after an undo that drops a line lays out the floating widgets with the diff of the new line count.
    cx.simulate_keystrokes("enter");
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    run("undo", cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(line("b.txt", cx), "two");

    let area = cx.debug_bounds(selector(original)).expect("the original side draws as a code editor");
    cx.simulate_click(point(area.right() - px(40.), area.top() + px(line_height * 0.5)), Modifiers::none());
    let active = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().model_id);
    assert_eq!(active, original, "the press focused the original side");
    cx.simulate_input("y");
    cx.run_until_parked();
    assert_eq!(line("a.txt", cx), "two", "the original side is read-only");
    drop(workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("actions.find", vec![], window, cx)));
    cx.run_until_parked();
    let area = cx.debug_bounds(selector(original)).unwrap();
    let find = cx.debug_bounds("find-widget").expect("the find widget shows");
    assert!(find.left() >= area.left() && find.right() <= area.right(), "the find widget {find:?} is over the focused original side {area:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// commands.ts `SwitchSide` finds the focused file's diff editor (`findFocusedDiffEditor`).
#[gpui::test]
fn switch_side_moves_to_the_active_files_other_side(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-switch-side", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    let options = json!({ "title": "Changes", "resources": [{ "originalUri": a, "modifiedUri": b }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    let focused = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| (editor.document().name(), editor.selection().head)));
    let caret = |line| crate::editor::Selection::caret(crate::editor::Position::new(line, 1));
    workbench.update(cx, |workbench, _| workbench.editors.active_mut().unwrap().set_selections(vec![caret(4)]));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("diffEditor.switchSide", vec![], window, cx)));
    assert_eq!(focused(cx), Some(("a.txt".to_string(), crate::editor::Position::new(3, 1))), "\"four\" on the original side");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn a_press_on_the_inline_deleted_lines_leaves_the_cursor(cx: &mut TestAppContext) {
    use gpui::{Modifiers, point, px};
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-zone-press", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.renderSideBySide", Some(&json!(false))).unwrap());
    let options = json!({ "title": "Changes", "resources": [{ "originalUri": a, "modifiedUri": b }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (modified, line_height) = workbench.read_with(cx, |workbench, _| {
        (workbench.editors.active_multi_diff().unwrap().files[0].modified_editor.as_ref().unwrap().model_id, workbench.multi_diff_line_height())
    });
    let selection = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files[0].modified_editor.as_ref().unwrap().selection())
    };
    let before = selection(cx);
    let area = cx.debug_bounds(format!("text-area-{modified}").leak()).expect("the modified side draws as a code editor");
    // Inline, the deleted "two" is a view zone between "one" and "TWO".
    cx.simulate_click(point(area.right() - px(40.), area.top() + px(line_height * 1.5)), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(selection(cx), before, "a press on a view zone is not a press below the last line");
    let focused = workbench.update_in(cx, |workbench, window, _| workbench.editor_focus.is_focused(window));
    assert!(!focused, "the press blurs the editor");
    std::fs::remove_dir_all(dir).unwrap();
}

/// diffEditorViewZones.ts fills are `suppressMouseDown` zones: a press in the upper half takes the end of the line
/// above, in the lower half the start of the line below (mouseTarget.ts `_getZoneAtCoord`).
#[gpui::test]
fn a_press_on_a_side_by_side_fill_places_the_cursor_around_it(cx: &mut TestAppContext) {
    use gpui::{Modifiers, point, px};
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-fill-press", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.useInlineViewWhenSpaceIsLimited", Some(&json!(false))).unwrap());
    let options = json!({ "title": "Changes", "resources": [{ "originalUri": a, "modifiedUri": b }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (original, line_height) = workbench.read_with(cx, |workbench, _| (workbench.editors.active_multi_diff().unwrap().files[0].original_editor.as_ref().unwrap().model_id, workbench.multi_diff_line_height()));
    let area = cx.debug_bounds(format!("text-area-{original}").leak()).expect("the original side draws as a code editor");
    let mut press = |y: f32| {
        // The original's fill for the inserted line 4 sits below its line 3.
        let position = point(area.right() - px(40.), area.top() + px(line_height * y));
        cx.simulate_click(position, Modifiers::none());
        workbench.update_in(cx, |workbench, window, _| {
            let file = &workbench.editors.active_multi_diff().unwrap().files[0];
            (file.original_editor.as_ref().unwrap().selections[0].end(), workbench.editor_focus.is_focused(window))
        })
    };
    assert_eq!(press(3.25), (crate::editor::Position::new(2, 5), true));
    assert_eq!(press(3.75), (crate::editor::Position::new(3, 0), true));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn the_find_widget_space_of_a_file_side_moves_its_rows_down(cx: &mut TestAppContext) {
    use gpui::{Modifiers, point, px};
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-find-space", cx);
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.renderSideBySide", Some(&json!(false))).unwrap());
    let options = json!({ "title": "Changes", "resources": [{ "originalUri": a, "modifiedUri": b }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (modified, line_height) = workbench.read_with(cx, |workbench, _| {
        (workbench.editors.active_multi_diff().unwrap().files[0].modified_editor.as_ref().unwrap().model_id, workbench.multi_diff_line_height())
    });
    let rows = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let file = &workbench.editors.active_multi_diff().unwrap().files[0];
            (workbench.multi_diff_rows(file, false), workbench.multi_diff_file_height(file, false, line_height))
        })
    };
    let (before, height) = rows(cx);
    let area = cx.debug_bounds(format!("text-area-{modified}").leak()).unwrap();
    cx.simulate_click(point(area.right() - px(40.), area.top() + px(line_height * 0.5)), Modifiers::none());
    drop(workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("actions.find", vec![], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (after, grown) = rows(cx);
    // findWidget.ts `_showViewZone`: a view zone of the find input's height above line 1.
    assert_eq!(after[0], Row::Top { original: 0., modified: 33. });
    assert_eq!(&after[1..], &before[..]);
    assert_eq!(grown, height + 33.);
    // Inline the original editor never draws: it has no area of its own, and no find space either.
    let find_space = workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files[0].find_space);
    assert_eq!(find_space, (0., 33.));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn view_as_tree_orders_the_diffs_folders_first_and_collapses_a_folder(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-tree", cx);
    for path in ["src/deep/d.txt", "lib/e.txt"] {
        std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
        std::fs::write(dir.join(path), "x").unwrap();
    }
    workbench.update(cx, |workbench, _| {
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("keybindings.json"));
    });
    let resources: Vec<Value> = ["c.txt", "src/deep/d.txt", "a.txt", "lib/e.txt"].iter().map(|path| json!({ "modifiedUri": file_uri(&dir.join(path)) })).collect();
    let options = json!({ "multiDiffSourceUri": { "scheme": "scm-history-item", "path": "/repo/tree" }, "title": "Changes", "resources": resources });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    let order = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let input = workbench.editors.active_multi_diff().unwrap();
            input.files.iter().map(|file| file.label_side().unwrap().path.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>()
        })
    };
    // sortMultiDiffEditorFileListItems: by path as a list, a shallower path first.
    assert_eq!(order(cx), ["a.txt", "c.txt", "e.txt", "d.txt"]);

    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.viewFileListAsTree", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert_eq!(order(cx), ["e.txt", "d.txt", "a.txt", "c.txt"]);
    assert_eq!(workbench.update_in(cx, |workbench, window, _| workbench.key_context(window)["multiDiffEditorFileListViewMode"].clone()), json!("tree"));
    // The rows: lib, e.txt, src/deep (compressed), d.txt, a.txt, c.txt; collapsing lib hides e.txt.
    let deep: &'static str = format!("multi-diff-file-list-folder-{}", Path::new("src").join("deep").display()).leak();
    let deep_top = |cx: &mut VisualTestContext| cx.debug_bounds(deep).expect("the compressed folder draws").top();
    let lib = cx.debug_bounds("multi-diff-file-list-folder-lib").expect("the folder draws");
    assert_eq!(deep_top(cx) - lib.top(), px(44.));
    cx.simulate_click(lib.center(), gpui::Modifiers::none());
    assert_eq!(deep_top(cx), lib.top() + px(22.));

    // The keys move over the folders too: Right opens lib, then goes to its file; Left back to lib; Enter closes it.
    let focus = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().file_list_focus.clone());
    assert_eq!(focus(cx), Some(FileListRow::Folder("lib".into())));
    cx.simulate_keystrokes("right");
    assert_eq!(deep_top(cx) - lib.top(), px(44.));
    cx.simulate_keystrokes("right");
    assert_eq!(focus(cx), Some(FileListRow::File(0)));
    cx.simulate_keystrokes("down");
    assert_eq!(focus(cx), Some(FileListRow::Folder("src/deep".into())));
    cx.simulate_keystrokes("up left");
    assert_eq!(focus(cx), Some(FileListRow::Folder("lib".into())));
    cx.simulate_keystrokes("enter");
    assert_eq!(deep_top(cx), lib.top() + px(22.));

    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("multiDiffEditor.viewFileListAsList", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert_eq!(order(cx), ["a.txt", "c.txt", "e.txt", "d.txt"]);
    assert!(cx.debug_bounds("multi-diff-file-list-folder-lib").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// hideUnchangedRegionsFeature.ts: a file's bars follow a drag line by line, a press without movement shows
/// `revealLineCount` lines, lines shown at a region's bottom keep the line below it in place in the list, and the
/// breadcrumbs of the hidden range (diffEditorBreadcrumbs contribution) reveal their symbol.
#[gpui::test]
fn unchanged_bars_drag_and_the_breadcrumbs_reveal_their_symbol(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point};
    let (dir, workbench, receiver, cx) = workbench_in("multi-diff-unchanged-drag", cx);
    let lines: Vec<String> = (1..=300).map(|line| format!("line {line}")).collect();
    std::fs::write(dir.join("d.txt"), lines.join("\n")).unwrap();
    let mut changed = lines.clone();
    changed[149] = "changed".into();
    std::fs::write(dir.join("e.txt"), changed.join("\n")).unwrap();
    workbench.update(cx, |workbench, _| workbench.language_features.register(crate::workbench::document_symbols::REGISTER, vec![json!(11), json!("*"), json!("Test")]));
    let options = json!({ "title": "Changes", "resources": [{ "originalUri": file_uri(&dir.join("d.txt")), "modifiedUri": file_uri(&dir.join("e.txt")) }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    let line_height = workbench.read_with(cx, |workbench, _| workbench.multi_diff_line_height());
    let draw = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    };
    // The first region shows whole and the list scrolls to its end: the second region's placeholder is in view.
    workbench.update(cx, |workbench, _| workbench.active_multi_diff_mut().unwrap().files[0].unchanged[0].show_all());
    draw(cx);
    workbench.update(cx, |workbench, _| {
        let file = &workbench.editors.active_multi_diff().unwrap().files[0];
        let total = workbench.multi_diff_file_height(file, workbench.diff_side_by_side(), line_height);
        let input = workbench.active_multi_diff_mut().unwrap();
        input.scroll_top = total - input.view_height.get();
    });
    draw(cx);
    let state = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let input = workbench.editors.active_multi_diff().unwrap();
            let region = input.files[0].unchanged[1];
            (region.visible_top, region.visible_bottom, input.scroll_top)
        })
    };
    let (_, _, scroll) = state(cx);

    let bottom = off_the_sash(cx.debug_bounds("multi-diff-hidden-0-1-bottom").expect("the second region's bottom bar draws"));
    cx.simulate_mouse_down(bottom, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(point(bottom.x, bottom.y - px(line_height * 3.)), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(point(bottom.x, bottom.y - px(line_height * 3.)), MouseButton::Left, Modifiers::none());
    assert_eq!(state(cx), (0, 3, scroll + line_height * 3.), "a drag up shows a line per line height above the line below the region, which stays in place");
    draw(cx);
    let bottom = off_the_sash(cx.debug_bounds("multi-diff-hidden-0-1-bottom").unwrap());
    cx.simulate_mouse_down(bottom, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(bottom, MouseButton::Left, Modifiers::none());
    assert_eq!(state(cx), (0, 23, scroll + line_height * 23.), "a press shows revealLineCount more lines");
    draw(cx);
    let top = off_the_sash(cx.debug_bounds("multi-diff-hidden-0-1-top").unwrap());
    cx.simulate_mouse_down(top, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(point(top.x, top.y + px(line_height * 2.)), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(point(top.x, top.y + px(line_height * 2.)), MouseButton::Left, Modifiers::none());
    assert_eq!(state(cx).0, 2, "a drag down of the top bar shows lines below the change");

    let range = |start: usize, end: usize| json!({ "startLineNumber": start, "startColumn": 1, "endLineNumber": end, "endColumn": 5 });
    crate::workbench::goto_symbol::tests::answer(&receiver, "$provideDocumentSymbols", json!([{ "name": "outer", "detail": "", "kind": 11, "range": range(200, 300), "selectionRange": range(200, 200), "children": [
        { "name": "inner", "detail": "", "kind": 11, "range": range(210, 290), "selectionRange": range(210, 210), "children": [] },
    ] }]), cx);
    draw(cx);
    let hidden = workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files[0].unchanged[1].hidden_modified());
    assert!(hidden.contains(200) && !hidden.contains(300), "outer starts hidden and ends after the hidden range: {hidden:?}");
    let crumb = cx.debug_bounds("multi-diff-breadcrumb-0-1-0").expect("outer's breadcrumb draws").center();
    cx.simulate_mouse_down(crumb, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(crumb, MouseButton::Left, Modifiers::none());
    let hidden = workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files[0].unchanged[1].hidden_modified());
    assert!(!hidden.contains(200), "outer's line shows: {hidden:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// multiDiffEditorConfiguration.test.ts 'registers the experimental variant setting' (#351636): `cards` is the default.
/// Its `compact` diff editor (hideUnchangedRegionsFeature.ts `compactControl`) draws 40px disclosure placeholders whose
/// row shows the whole region and, once it shows whole, stays to collapse it, as a press on its bar does.
#[gpui::test]
fn the_cards_variant_is_the_default_and_its_disclosure_toggles_the_region(cx: &mut TestAppContext) {
    use crate::multi_diff_editor::Variant;
    use gpui::{Modifiers, MouseButton};
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-cards", cx);
    let lines: Vec<String> = (1..=100).map(|line| format!("line {line}")).collect();
    std::fs::write(dir.join("d.txt"), lines.join("\n")).unwrap();
    let mut changed = lines.clone();
    changed[49] = "changed".into();
    std::fs::write(dir.join("e.txt"), changed.join("\n")).unwrap();
    let options = json!({ "title": "Changes", "resources": [{ "originalUri": file_uri(&dir.join("d.txt")), "modifiedUri": file_uri(&dir.join("e.txt")) }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (variant, height, line_height) = workbench.read_with(cx, |workbench, _| {
        let line_height = workbench.multi_diff_line_height();
        let file = &workbench.editors.active_multi_diff().unwrap().files[0];
        (workbench.multi_diff_variant(), workbench.multi_diff_file_height(file, workbench.diff_side_by_side(), line_height), line_height)
    });
    assert_eq!(variant, Variant::CARDS);
    assert_eq!(height, 40. + 2. * 40. + 7. * line_height, "the 40px header, two 40px placeholders and the change with three lines of context");

    let region = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files[0].unchanged[0]);
    let click = |selector: &'static str, cx: &mut VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let at = off_the_sash(cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} draws")));
        cx.simulate_click(at, Modifiers::none());
    };
    click("multi-diff-hidden-0-0-toggle", cx);
    assert!(region(cx).is_fully_revealed(), "the row shows the whole region");
    click("multi-diff-hidden-0-0-toggle", cx);
    assert_eq!(region(cx).hidden_modified().len(), 46, "the row of a region shown whole collapses it");
    workbench.update(cx, |workbench, _| workbench.active_multi_diff_mut().unwrap().files[0].unchanged[0].show_all());
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let bar = off_the_sash(cx.debug_bounds("multi-diff-hidden-0-0-top").expect("the bar of a region shown whole draws"));
    cx.simulate_mouse_down(bar, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(bar, MouseButton::Left, Modifiers::none());
    assert_eq!(region(cx).hidden_modified().len(), 46, "a press on the bar of a region shown whole collapses it");
    std::fs::remove_dir_all(dir).unwrap();
}
/// multiDiffEditorWithFileList.test.ts 'sets whether it offers the file list whenever it becomes the active editor of
/// its group, and not while another editor of the group is' (#350080): the keys come from the active editor alone.
#[gpui::test]
fn the_file_list_context_keys_follow_the_active_editor(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-file-list-keys", cx);
    let options = json!({ "multiDiffSourceUri": { "scheme": "scm-history-item", "path": "/repo/1..2" }, "title": "Changes", "resources": [{ "originalUri": file_uri(&dir.join("a.txt")), "modifiedUri": file_uri(&dir.join("b.txt")) }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options.clone()], window, cx)));
    cx.run_until_parked();
    let read = |cx: &mut VisualTestContext| {
        let context = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
        ["multiDiffEditorFileListAvailable", "multiDiffEditorFileListEnabled"].map(|key| context.get(key) == Some(&json!(true)))
    };
    let shown = read(cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("c.txt"), true, window, cx));
    cx.run_until_parked();
    let other_editor_active = read(cx);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    assert_eq!((shown, other_editor_active, read(cx)), ([true, true], [false, false], [true, true]));
    std::fs::remove_dir_all(dir).unwrap();
}

/// multiDiffEditorWidget.test.ts 'resizes the split of all files together while it is synced' (#350118, #350132):
/// a file's sash moves its own split; while `multiDiffEditor.syncSplitView` is on every file takes the split chosen
/// last, and once it turns off each keeps it. A double click gives back the default.
#[gpui::test]
fn the_sash_resizes_a_files_split_and_every_files_while_synced(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point};
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-split-sash", cx);
    let mut resources = Vec::new();
    for index in 0..4 {
        std::fs::write(dir.join(format!("o{index}.txt")), "one\ntwo").unwrap();
        std::fs::write(dir.join(format!("m{index}.txt")), "one\nTWO").unwrap();
        resources.push(json!({ "originalUri": file_uri(&dir.join(format!("o{index}.txt"))), "modifiedUri": file_uri(&dir.join(format!("m{index}.txt"))) }));
    }
    let set_synced = |synced: bool, cx: &mut VisualTestContext| {
        workbench.update(cx, |workbench, cx| {
            workbench.settings.lock().unwrap().update_value_derived("multiDiffEditor.syncSplitView", Some(&json!(synced))).unwrap();
            cx.notify();
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    };
    set_synced(false, cx);
    let options = json!({ "title": "Changes", "resources": resources });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (side_by_side, width) = workbench.read_with(cx, |workbench, _| (workbench.diff_side_by_side(), workbench.multi_diff_width()));
    assert!(side_by_side);
    let ratios = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let input = workbench.editors.active_multi_diff().unwrap();
            input.files.iter().map(|file| input.split_ratio_of(file)).collect::<Vec<_>>()
        })
    };
    let drag = |index: usize, delta: f32, cx: &mut VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let sash = cx.debug_bounds(format!("multi-diff-split-sash-{index}").leak()).expect("the file's sash draws").center();
        let to = sash + point(px(delta), px(0.));
        cx.simulate_mouse_down(sash, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    };
    let sash_left = |ratio| crate::diff_editor::sash_left(ratio, width);
    let half = sash_left(None);
    let resize_all_checked = |cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, _| {
            let context = workbench.key_context(window);
            let actions = crate::menus::menu_actions(&workbench.menus, crate::menus::MenuId::EditorTitle, &context);
            actions.into_iter().find_map(|action| match action {
                crate::menus::MenuAction::Command { id, checked, .. } if id == "multiDiffEditor.toggleSyncSplitView" => Some(checked),
                _ => None,
            })
        })
    };
    assert_eq!(resize_all_checked(cx), Some(false), "Resize All Diffs Together is in the title's menu");
    let left = Some((half - 120.) / width);
    let right = Some((sash_left(left) + 180.) / width);
    let left_again = Some((sash_left(right) - 180.) / width);

    drag(0, -120., cx);
    assert_eq!(ratios(cx), [left, None, None, None], "not synced, the file alone");
    set_synced(true, cx);
    assert_eq!(ratios(cx), [left; 4], "synced to the last resize");
    assert_eq!(resize_all_checked(cx), Some(true));
    drag(1, 180., cx);
    assert_eq!(ratios(cx), [right; 4], "resized together");
    set_synced(false, cx);
    assert_eq!(ratios(cx), [right; 4], "each file keeps the synced split");
    drag(3, -180., cx);
    assert_eq!(ratios(cx), [right, right, right, left_again], "resized alone");
    set_synced(true, cx);
    set_synced(false, cx);
    assert_eq!(ratios(cx), [left_again; 4], "turned off after a resize alone: the split chosen last");

    let split = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.multi_diff_split(&workbench.editors.active_multi_diff().unwrap().files[2], true));
    let (original, gutter) = split(cx);
    assert_eq!(original + gutter, sash_left(left_again), "the original side ends at the sash");
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let sash = cx.debug_bounds("multi-diff-split-sash-2").unwrap().center();
    cx.simulate_event(gpui::MouseDownEvent { button: MouseButton::Left, position: sash, modifiers: Modifiers::none(), click_count: 2, first_mouse: false });
    cx.simulate_mouse_up(sash, MouseButton::Left, Modifiers::none());
    assert_eq!(ratios(cx), [left_again, left_again, None, left_again], "a double click resets the file's split");
    assert_eq!(split(cx).0 + gutter, half);
    std::fs::remove_dir_all(dir).unwrap();
}

/// viewZones.ts puts a zone's `domNode` in the lines content, which viewLines.ts moves by the scroll left
/// (`_linesContent.setLeft`): inline, a file's deleted lines scroll sideways with its modified editor's lines.
#[gpui::test]
fn the_inline_deleted_lines_scroll_sideways_with_the_modified_editor(cx: &mut TestAppContext) {
    let (dir, workbench, _receiver, cx) = workbench_in("multi-diff-deleted-scroll-left", cx);
    std::fs::write(dir.join("a.txt"), format!("one\n{}\nthree\n", "d".repeat(300))).unwrap();
    std::fs::write(dir.join("b.txt"), format!("one\nthree\n{}\n", "x".repeat(300))).unwrap();
    let (a, b) = (file_uri(&dir.join("a.txt")), file_uri(&dir.join("b.txt")));
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("diffEditor.renderSideBySide", Some(&json!(false))).unwrap());
    let options = json!({ "title": "Changes", "resources": [{ "originalUri": a, "modifiedUri": b }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let before = cx.debug_bounds("multi-diff-deleted-line-0-2").expect("the deleted line 2 of the first file is drawn");

    workbench.update(cx, |workbench, cx| {
        let modified = workbench.editors.active_multi_diff().unwrap().files[0].modified_editor.as_ref().unwrap().model_id;
        workbench.with_code_editor(modified, |workbench| {
            let viewport = workbench.editors.viewport;
            assert!(workbench.editors.active_mut().unwrap().set_scroll(0., 200., viewport), "the modified line is wider than the viewport");
            workbench.editor_scrolled(cx);
        });
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let after = cx.debug_bounds("multi-diff-deleted-line-0-2").expect("the deleted line 2 of the first file is drawn");
    assert_eq!(after.left(), before.left() - px(200.), "the deleted line moves left by the scroll left");
    std::fs::remove_dir_all(dir).unwrap();
}
