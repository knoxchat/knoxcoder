use gpui::TestAppContext;
use serde_json::{Value, json};

use crate::commands::Outcome;
use crate::testing::{ResultState, TestResult};
use crate::workbench::Workbench;
use crate::workbench::testing_gutter::tests::workbench_with_tests;
use crate::workbench::testing_results::ResultsElement;

const TESTS: &[(&str, &str, u32)] = &[("c\0f", "math", 0), ("c\0f\0a", "adds", 1)];

fn request(method: &str, args: Vec<Value>) -> exthost::session::ForwardedRequest {
    exthost::session::ForwardedRequest { req: 1, proxy: "MainThreadTesting", method: method.into(), args }
}

fn file_coverage(id: &str, path: &str, covered: u64, total: u64) -> Value {
    json!({ "id": id, "uri": { "scheme": "file", "path": path }, "statement": { "covered": covered, "total": total } })
}

/// A completed result `r1` of one task `t1` in which `adds` passed.
fn add_result(workbench: &mut Workbench) {
    let mut result = TestResult::new("r1".into(), json!({ "group": 2, "targets": [{ "testIds": ["c\0f"] }] }));
    result.add_task(&json!({ "id": "t1", "name": "Task A", "ctrlId": "c", "running": false }));
    let chain = ["c", "c\0f", "c\0f\0a"].map(|id| workbench.testing.collection.items[id].item.clone());
    result.add_chain(&chain);
    result.update_state("c\0f\0a", "t1", ResultState::Passed, Some(1.));
    result.mark_complete(1);
    workbench.testing.results = vec![result];
}

/// mainThreadTesting.ts `$appendCoverage`: the task's first report makes its coverage, later ones add files, and the
/// serialized result says `hasCoverage`.
#[gpui::test]
fn appended_coverage_is_stored_on_its_task(cx: &mut TestAppContext) {
    let (workbench, cx, _host) = workbench_with_tests("coverage-append", TESTS, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        add_result(workbench);
        assert_eq!(workbench.testing.results[0].to_json()["tasks"][0]["hasCoverage"], false);
        drop(workbench.handle_testing_request(request("$appendCoverage", vec![json!("r1"), json!("t1"), file_coverage("f1", "/src/a.js", 1, 2)]), window, cx));
        drop(workbench.handle_testing_request(request("$appendCoverage", vec![json!("r1"), json!("t1"), file_coverage("f2", "/src/b.js", 2, 2)]), window, cx));
        let coverage = workbench.testing.results[0].tasks[0].coverage.as_ref().expect("the task's coverage");
        let folder = coverage.computed_for_uri(&crate::testing_coverage::CoverageUri::file("/src")).expect("the folder's coverage");
        assert_eq!((folder.statement.covered, folder.statement.total), (3, 4));
        assert_eq!(workbench.testing.results[0].to_json()["tasks"][0]["hasCoverage"], true);
    });
}

/// `$getCoverageDetails`: a reported file asks the extension host for its details by file id, any other answers `[]`.
#[gpui::test]
fn coverage_details_come_from_the_extension_host(cx: &mut TestAppContext) {
    let (workbench, cx, host) = workbench_with_tests("coverage-details", TESTS, cx);
    let (unknown, known) = workbench.update_in(cx, |workbench, window, cx| {
        add_result(workbench);
        drop(workbench.handle_testing_request(request("$appendCoverage", vec![json!("r1"), json!("t1"), file_coverage("f1", "/src/a.js", 1, 2)]), window, cx));
        let ask = |workbench: &mut Workbench, path: &str, window: &mut gpui::Window, cx: &mut gpui::Context<Workbench>| workbench.handle_testing_request(request("$getCoverageDetails", vec![json!("r1"), json!(0), json!({ "scheme": "file", "path": path })]), window, cx);
        (matches!(ask(workbench, "/src/x.js", window, cx), Outcome::Ready(Ok(Value::Array(ref details))) if details.is_empty()), matches!(ask(workbench, "/src/a.js", window, cx), Outcome::Pending(_)))
    });
    assert!(unknown && known);
    let sent: Vec<_> = host.try_iter().filter(|message| message.method == "$getCoverageDetails").map(|message| message.args).collect();
    assert_eq!(sent, vec![vec![json!("f1"), Value::Null]]);
}

/// testResultsTree.ts `CoverageElement`: the first child of a task with coverage, "View Test Coverage" opening it
/// with the Test Coverage view, "Close Test Coverage" closing it.
#[gpui::test]
fn the_coverage_row_opens_and_closes_coverage(cx: &mut TestAppContext) {
    let (workbench, cx, _host) = workbench_with_tests("coverage-results-row", TESTS, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        add_result(workbench);
        drop(workbench.handle_testing_request(request("$appendCoverage", vec![json!("r1"), json!("t1"), file_coverage("f1", "/src/a.js", 1, 2)]), window, cx));
        drop(workbench.execute_command("testing.coverage.close", Vec::new(), window, cx));
        let coverage = ResultsElement::Coverage { result: "r1".into(), task: 0 };
        let rows = workbench.results_rows();
        assert_eq!(rows.iter().map(|row| row.element.clone()).position(|element| element == coverage), Some(1), "after the task row");
        let label = |workbench: &Workbench| workbench.results_row_label(&workbench.results_rows()[1]).0;
        let open = |workbench: &Workbench, window: &gpui::Window| workbench.key_context(window)["testing.isTestCoverageOpen"] == true;
        assert_eq!((label(workbench), open(workbench, window)), ("View Test Coverage".to_owned(), false));
        workbench.open_coverage_element(&coverage, cx);
        assert_eq!((label(workbench), open(workbench, window)), ("Close Test Coverage".to_owned(), true));
        assert_eq!(workbench.side_bar_view, crate::workbench::view_locations::side_bar_view_of(crate::workbench::view_locations::TESTING_CONTAINER), "focus shows the Testing container");
    });
    cx.update(|window, cx| drop(window.draw(cx)));
    workbench.update_in(cx, |workbench, window, cx| {
        let coverage = ResultsElement::Coverage { result: "r1".into(), task: 0 };
        let label = |workbench: &Workbench| workbench.results_row_label(&workbench.results_rows()[1]).0;
        let open = |workbench: &Workbench, window: &gpui::Window| workbench.key_context(window)["testing.isTestCoverageOpen"] == true;
        workbench.open_coverage_element(&coverage, cx);
        assert_eq!((label(workbench), open(workbench, window)), ("View Test Coverage".to_owned(), false));
    });
}

/// testCoverageService.ts: a completed run opens its first task's coverage.
#[gpui::test]
fn a_completed_run_opens_its_coverage(cx: &mut TestAppContext) {
    let (workbench, cx, _host) = workbench_with_tests("coverage-completed", TESTS, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        add_result(workbench);
        drop(workbench.handle_testing_request(request("$appendCoverage", vec![json!("r1"), json!("t1"), file_coverage("f1", "/src/a.js", 1, 2)]), window, cx));
        workbench.coverage_result_completed("r1", cx);
        assert_eq!(workbench.testing.coverage.selected, Some(("r1".to_owned(), "t1".to_owned())));
    });
}

/// The `$runControllerTests` reply can complete the run before the queued `$appendCoverage` that preceded it reaches
/// the workbench; the reference's single channel keeps that order, so the coverage still opens.
#[gpui::test]
fn coverage_reported_just_before_the_run_completed_opens(cx: &mut TestAppContext) {
    let (workbench, cx, _host) = workbench_with_tests("coverage-late", TESTS, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        add_result(workbench);
        workbench.coverage_result_completed("r1", cx);
        assert_eq!(workbench.testing.coverage.selected, None);
        drop(workbench.handle_testing_request(request("$appendCoverage", vec![json!("r1"), json!("t1"), file_coverage("f1", "/src/a.js", 1, 2)]), window, cx));
        assert_eq!(workbench.testing.coverage.selected, Some(("r1".to_owned(), "t1".to_owned())));
    });
}

/// testCoverageView.ts `setInput`: from the root the first folder with several children, then its files by
/// location, each with its statement counts.
#[gpui::test]
fn the_coverage_view_lists_folders_and_files(cx: &mut TestAppContext) {
    let (workbench, cx, _host) = workbench_with_tests("coverage-view", TESTS, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        add_result(workbench);
        for (id, path, covered) in [("f2", "/w/src/b.js", 2), ("f1", "/w/src/a.js", 1)] {
            drop(workbench.handle_testing_request(request("$appendCoverage", vec![json!("r1"), json!("t1"), file_coverage(id, path, covered, 2)]), window, cx));
        }
        workbench.open_coverage("r1", 0, false, cx);
        let rows: Vec<_> = workbench.coverage_rows().into_iter().map(|row| {
            let file = row.file.expect("file rows");
            (row.label, row.depth, file.statement.covered)
        }).collect();
        assert_eq!(rows, vec![("src".to_owned(), 0, 3), ("a.js".to_owned(), 1, 1), ("b.js".to_owned(), 1, 2)]);
    });
}

/// codeCoverageDecorations.ts: a covered statement's lines are `coverage-deco-hit`, a missed one's
/// `coverage-deco-miss`, from the details the extension host answered, within the document's lines.
#[gpui::test]
fn the_gutter_marks_covered_and_missed_lines(cx: &mut TestAppContext) {
    let (workbench, cx, _host) = workbench_with_tests("coverage-gutter", TESTS, cx);
    let lines = workbench.update_in(cx, |workbench, window, cx| {
        add_result(workbench);
        let uri = workbench.editors.active().expect("the test file").document().uri();
        let coverage = json!({ "id": "f1", "uri": uri, "statement": { "covered": 1, "total": 2 } });
        drop(workbench.handle_testing_request(request("$appendCoverage", vec![json!("r1"), json!("t1"), coverage]), window, cx));
        workbench.open_coverage("r1", 0, false, cx);
        assert!(workbench.coverage_lines(&uri, 3, cx).is_empty(), "nothing before the details load");
        let range = |line: u32| json!({ "startLineNumber": line, "startColumn": 1, "endLineNumber": line, "endColumn": 10 });
        let outside = json!({ "startLineNumber": 3, "startColumn": 1, "endLineNumber": u32::MAX, "endColumn": 1 });
        let details = vec![json!({ "type": 1, "count": 1, "location": range(1) }), json!({ "type": 1, "count": 0, "location": outside })];
        let file = workbench.selected_coverage().expect("open").2.file(&crate::testing_coverage::CoverageUri::from_value(&uri)).expect("the file").clone();
        let task = &mut workbench.testing.results[0].tasks[0];
        let details = details.iter().filter_map(crate::testing_coverage::CoverageDetail::from_value).collect();
        task.coverage.as_mut().expect("coverage").details.insert((file.uri, None), Some(details));
        let mut lines: Vec<_> = workbench.coverage_lines(&uri, 3, cx).into_iter().map(|(line, marks)| (line, marks.hit, marks.miss)).collect();
        lines.sort();
        lines
    });
    assert_eq!(lines, vec![(0, true, false), (2, false, true)]);
}

/// codeCoverageDecorations.ts `apply`: with `testing.coverageMinimapEnabled` each covered or missed line also marks the
/// minimap's gutter, a line both hit and missed in the miss color.
#[gpui::test]
fn the_minimap_marks_covered_and_missed_lines_until_the_setting_turns_off(cx: &mut TestAppContext) {
    let (workbench, cx, _host) = workbench_with_tests("coverage-minimap", TESTS, cx);
    let user = std::env::temp_dir().join(format!("rscode-coverage-minimap-user-{}", std::process::id()));
    let (lines, off, colors) = workbench.update_in(cx, |workbench, window, cx| {
        workbench.settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user.clone(), None)));
        add_result(workbench);
        let uri = workbench.editors.active().expect("the test file").document().uri();
        let coverage = json!({ "id": "f1", "uri": uri, "statement": { "covered": 1, "total": 3 } });
        drop(workbench.handle_testing_request(request("$appendCoverage", vec![json!("r1"), json!("t1"), coverage]), window, cx));
        workbench.open_coverage("r1", 0, false, cx);
        let range = |line: u32| json!({ "startLineNumber": line, "startColumn": 1, "endLineNumber": line, "endColumn": 10 });
        let details = vec![json!({ "type": 1, "count": 1, "location": range(1) }), json!({ "type": 1, "count": 1, "location": range(3) }), json!({ "type": 1, "count": 0, "location": range(3) })];
        let file = workbench.selected_coverage().expect("open").2.file(&crate::testing_coverage::CoverageUri::from_value(&uri)).expect("the file").clone();
        let details = details.iter().filter_map(crate::testing_coverage::CoverageDetail::from_value).collect();
        workbench.testing.results[0].tasks[0].coverage.as_mut().expect("coverage").details.insert((file.uri, None), Some(details));
        let lines = workbench.coverage_minimap_lines(&uri, 3, cx);
        workbench.settings.lock().unwrap().update_value_derived("testing.coverageMinimapEnabled", Some(&json!(false))).unwrap();
        let off = workbench.coverage_minimap_lines(&uri, 3, cx);
        (lines, off, (workbench.color("testing.coveredMinimapBackground"), workbench.color("testing.uncoveredMinimapBackground")))
    });
    std::fs::remove_dir_all(user).unwrap();
    assert_eq!(lines, vec![(0, 0, colors.0), (2, 2, colors.1)]);
    assert!(off.is_empty(), "the setting turns the marks off");
}

/// codeCoverageDecorations.ts: the editor title's `...` of a file with coverage holds Show Test Coverage Toolbar,
/// unchecked by default, and Go to Next and Previous Uncovered Line, which move the cursor to the start of the
/// nearest missed statement range after or before its line, wrapping around (`navigateToMissedLine`).
#[gpui::test]
fn the_editor_title_goes_to_the_next_and_previous_uncovered_line(cx: &mut TestAppContext) {
    let (workbench, cx, _host) = workbench_with_tests("coverage-missed-lines", TESTS, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        add_result(workbench);
        let uri = workbench.editors.active().expect("the test file").document().uri();
        let coverage = json!({ "id": "f1", "uri": uri, "statement": { "covered": 1, "total": 3 } });
        drop(workbench.handle_testing_request(request("$appendCoverage", vec![json!("r1"), json!("t1"), coverage]), window, cx));
        workbench.open_coverage("r1", 0, false, cx);
        let range = |line: u32| json!({ "startLineNumber": line, "startColumn": 1, "endLineNumber": line, "endColumn": 10 });
        let empty = json!({ "startLineNumber": 2, "startColumn": 3, "endLineNumber": 2, "endColumn": 3 });
        let details = vec![json!({ "type": 1, "count": 0, "location": range(1) }), json!({ "type": 1, "count": 0, "location": empty }), json!({ "type": 0, "name": "f", "count": 0, "location": range(2) }), json!({ "type": 1, "count": 0, "location": range(3) })];
        let file = workbench.selected_coverage().expect("open").2.file(&crate::testing_coverage::CoverageUri::from_value(&uri)).expect("the file").clone();
        let details = details.iter().filter_map(crate::testing_coverage::CoverageDetail::from_value).collect();
        workbench.testing.results[0].tasks[0].coverage.as_mut().expect("coverage").details.insert((file.uri, None), Some(details));
        workbench.show_editor_title_menu(gpui::Bounds::default(), false, window, cx);
    });
    let titles = workbench.read_with(cx, |workbench, _| {
        let menu = workbench.context_menu.as_ref().expect("the title menu");
        let titles: Vec<_> = menu.levels[0].actions.iter().filter_map(|action| match action {
            crate::menus::MenuAction::Command { title, checked, .. } => Some((title.clone(), *checked)),
            _ => None,
        }).collect();
        titles
    });
    assert!(titles.ends_with(&[("Show Test Coverage Toolbar".into(), false), ("Go to Next Uncovered Line".into(), false), ("Go to Previous Uncovered Line".into(), false)]), "{titles:?}");
    cx.simulate_keystrokes("escape");
    let mut cursor_lines = Vec::new();
    for command in ["testing.coverage.goToNextMissedLine", "testing.coverage.goToNextMissedLine", "testing.coverage.goToPreviousMissedLine", "testing.coverage.goToPreviousMissedLine"] {
        let line = workbench.update_in(cx, |workbench, window, cx| {
            drop(workbench.execute_command(command, Vec::new(), window, cx));
            workbench.editors.active().expect("the test file").selections[0].head
        });
        cursor_lines.push((line.line, line.column));
    }
    assert_eq!(cursor_lines, vec![(2, 0), (0, 0), (2, 0), (0, 0)]);
}

/// Coverage open on the test file: line 1's statement hit twice, line 3's missed.
fn open_inline_details(workbench: &mut Workbench, window: &mut gpui::Window, cx: &mut gpui::Context<Workbench>) {
    workbench.command_icons = crate::menus::command_icons(&[]);
    add_result(workbench);
    let uri = workbench.editors.active().expect("the test file").document().uri();
    let coverage = json!({ "id": "f1", "uri": uri, "statement": { "covered": 1, "total": 2 } });
    drop(workbench.handle_testing_request(request("$appendCoverage", vec![json!("r1"), json!("t1"), coverage]), window, cx));
    workbench.open_coverage("r1", 0, false, cx);
    let range = |line: u32| json!({ "startLineNumber": line, "startColumn": 1, "endLineNumber": line, "endColumn": 10 });
    let details = vec![json!({ "type": 1, "count": 2, "location": range(1) }), json!({ "type": 1, "count": 0, "location": range(3) })];
    let file = workbench.selected_coverage().expect("open").2.file(&crate::testing_coverage::CoverageUri::from_value(&uri)).expect("the file").clone();
    let details = details.iter().filter_map(crate::testing_coverage::CoverageDetail::from_value).collect();
    workbench.testing.results[0].tasks[0].coverage.as_mut().expect("coverage").details.insert((file.uri, None), Some(details));
}

/// testCoverageView.ts `updateWithDetails`: an expanded file with declarations asks for its details and lists them,
/// each under the declaration holding it, collapsed, with the statements and branches inside it as its coverage and
/// sorted by the view's order.
#[gpui::test]
fn an_expanded_file_lists_its_declarations(cx: &mut TestAppContext) {
    use crate::workbench::testing_coverage_view::SortOrder;
    let (workbench, cx, host) = workbench_with_tests("coverage-declarations", TESTS, cx);
    let file_id = workbench.update_in(cx, |workbench, window, cx| {
        add_result(workbench);
        let coverage = json!({ "id": "f1", "uri": { "scheme": "file", "path": "/w/a.js" }, "statement": { "covered": 1, "total": 2 }, "declaration": { "covered": 1, "total": 3 } });
        drop(workbench.handle_testing_request(request("$appendCoverage", vec![json!("r1"), json!("t1"), coverage]), window, cx));
        workbench.open_coverage("r1", 0, false, cx);
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        workbench.open_testing_view(true, window, cx);
        let file = &workbench.coverage_rows()[0];
        assert_eq!((file.label.as_str(), file.collapsible, file.collapsed), ("a.js", true, true), "files start collapsed");
        file.id.clone()
    });
    cx.update(|window, cx| drop(window.draw(cx)));
    cx.run_until_parked();
    assert!(host.try_iter().all(|message| message.method != "$getCoverageDetails"), "a collapsed file loads nothing");
    workbench.update(cx, |workbench, cx| {
        workbench.toggle_coverage_row(&file_id);
        cx.notify();
    });
    cx.update(|window, cx| drop(window.draw(cx)));
    cx.run_until_parked();
    let sent: Vec<_> = host.try_iter().filter(|message| message.method == "$getCoverageDetails").map(|message| message.args).collect();
    assert_eq!(sent, vec![vec![json!("f1"), Value::Null]]);
    let rows = workbench.update(cx, |workbench, _| {
        let range = |start: u32, end: u32| json!({ "startLineNumber": start, "startColumn": 1, "endLineNumber": end, "endColumn": 1 });
        let details = [
            json!({ "type": 0, "name": "outer", "count": 1, "location": range(1, 10) }),
            json!({ "type": 1, "count": 1, "location": range(2, 2) }),
            json!({ "type": 1, "count": 0, "location": range(3, 3), "branches": [{ "count": 1 }] }),
            json!({ "type": 0, "name": "inner", "count": 0, "location": range(4, 6) }),
            json!({ "type": 0, "name": "alpha", "count": 0, "location": { "lineNumber": 12, "column": 1 } }),
        ];
        let details = details.iter().filter_map(crate::testing_coverage::CoverageDetail::from_value).collect();
        let uri = crate::testing_coverage::CoverageUri::file("/w/a.js");
        workbench.testing.results[0].tasks[0].coverage.as_mut().expect("coverage").details.insert((uri, None), Some(details));
        let rows = |workbench: &Workbench| -> Vec<_> {
            workbench.coverage_rows().into_iter().map(|row| {
                let tpc = row.declaration.as_ref().and_then(|declaration| declaration.attributable).map(|(statement, branch)| crate::testing_coverage::total_coverage_percent(statement, Some(branch), None));
                (row.label, row.depth, row.collapsible, row.collapsed, tpc)
            }).collect()
        };
        let by_location = rows(workbench);
        let outer = workbench.coverage_rows()[1].id.clone();
        workbench.toggle_coverage_row(&outer);
        let expanded = rows(workbench);
        workbench.testing.coverage.sort_order = SortOrder::Name;
        let by_name: Vec<_> = rows(workbench).into_iter().map(|row| row.0).collect();
        workbench.testing.coverage.sort_order = SortOrder::Coverage;
        let by_coverage: Vec<_> = rows(workbench).into_iter().map(|row| row.0).collect();
        (by_location, expanded, by_name, by_coverage)
    });
    let two_of_three = Some(2. / 3.);
    assert_eq!(rows.0, vec![("a.js".to_owned(), 0, true, false, None), ("outer".to_owned(), 1, true, true, two_of_three), ("alpha".to_owned(), 1, false, false, None)]);
    assert_eq!(rows.1[2], ("inner".to_owned(), 2, false, false, None), "an uncovered declaration has no attributable coverage");
    assert_eq!(rows.2, ["a.js", "alpha", "outer", "inner"]);
    assert_eq!(rows.3, ["a.js", "outer", "inner", "alpha"]);
}

/// codeCoverageDecorations.ts `CodeCoverageDecorations` and `CoverageToolbarWidget` are contributions of every code
/// editor: a file with coverage shown only in another group gets its inline ranges and its toolbar's zone.
#[gpui::test]
fn a_file_with_coverage_in_another_group_gets_its_inline_ranges_and_toolbar(cx: &mut TestAppContext) {
    let (workbench, cx, _host) = workbench_with_tests("coverage-other-group", TESTS, cx);
    let user = std::env::temp_dir().join(format!("rscode-coverage-other-group-user-{}", std::process::id()));
    let path = workbench.update_in(cx, |workbench, window, cx| {
        workbench.settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user.clone(), None)));
        open_inline_details(workbench, window, cx);
        workbench.editors.active().expect("the test file").document().path.clone()
    });
    crate::workbench::editor_groups::tests::move_active_editor_to_another_group(&workbench, cx);
    workbench.update(cx, |workbench, cx| {
        workbench.settings.lock().unwrap().update_value_derived("testing.coverageToolbarEnabled", Some(&json!(true))).unwrap();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    let (ranges, zone) = workbench.read_with(cx, |workbench, _| {
        let moved = workbench.editors.model("file", &path).expect("the moved editor").model_id;
        (workbench.testing.coverage.inline.get(&moved).map_or(0, Vec::len), workbench.testing.coverage.toolbar_zones.contains_key(&moved))
    });
    assert_eq!((ranges, zone), (2, true));
    std::fs::remove_dir_all(user).unwrap();
}
