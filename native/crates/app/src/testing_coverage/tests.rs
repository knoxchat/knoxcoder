//! testCoverage.test.ts and codeCoverageDecorations.test.ts.

use serde_json::json;

use super::*;

fn count(covered: u64, total: u64) -> CoverageCount {
    CoverageCount { covered, total }
}

fn file(path: &str, statement: CoverageCount, branch: Option<CoverageCount>, declaration: Option<CoverageCount>) -> SerializedFileCoverage {
    SerializedFileCoverage { id: "1".into(), uri: CoverageUri::file(path), test_ids: None, statement, branch, declaration }
}

fn add_tests(coverage: &mut TestCoverage) -> (SerializedFileCoverage, SerializedFileCoverage) {
    let raw1 = file("/path/to/file", count(10, 20), Some(count(5, 10)), Some(count(2, 5)));
    coverage.append(&raw1);
    let raw2 = file("/path/to/file2", count(5, 10), Some(count(1, 5)), None);
    coverage.append(&raw2);
    (raw1, raw2)
}

#[test]
fn looks_up_file_coverage() {
    let mut coverage = TestCoverage::default();
    let (raw1, _) = add_tests(&mut coverage);
    let file = coverage.file(&raw1.uri).expect("the file's coverage");
    assert_eq!((file.id.as_str(), file.statement, file.branch, file.declaration), ("1", raw1.statement, raw1.branch, raw1.declaration));
    assert_eq!(coverage.computed_for_uri(&raw1.uri), Some(file));
    assert_eq!(coverage.computed_for_uri(&CoverageUri::file("/path/to/x")), None);
    assert_eq!(coverage.file(&CoverageUri::file("/path/to/x")), None);
}

#[test]
fn computes_coverage_for_directories() {
    let mut coverage = TestCoverage::default();
    let (raw1, _) = add_tests(&mut coverage);
    let folder = coverage.computed_for_uri(&CoverageUri::file("/path/to")).expect("the folder's coverage");
    assert_eq!((folder.kind, folder.statement, folder.branch, folder.declaration), (CoverageKind::Computed, count(15, 30), Some(count(6, 15)), raw1.declaration));
    assert_eq!(coverage.file(&CoverageUri::file("/path/to")), None, "a folder is not a reported file");
}

#[test]
fn incrementally_diffs_updates_to_existing_files() {
    let mut coverage = TestCoverage::default();
    add_tests(&mut coverage);
    let raw3 = file("/path/to/file", count(12, 24), Some(count(7, 10)), Some(count(2, 5)));
    coverage.append(&raw3);
    let file = coverage.file(&raw3.uri).expect("the file's coverage");
    assert_eq!((file.statement, file.branch, file.declaration), (raw3.statement, raw3.branch, raw3.declaration));
    let folder = coverage.computed_for_uri(&CoverageUri::file("/path/to")).expect("the folder's coverage");
    assert_eq!((folder.statement, folder.branch, folder.declaration), (count(17, 34), Some(count(8, 15)), raw3.declaration));
}

#[test]
fn folder_uris_are_the_canonical_path_prefixes() {
    let mut coverage = TestCoverage::default();
    add_tests(&mut coverage);
    let mut uris: Vec<String> = coverage.tree.values().iter().map(|value| value.uri.to_uri_string()).collect();
    uris.sort();
    assert_eq!(uris, ["file://", "file://", "file://", "file:///path", "file:///path/to", "file:///path/to/file", "file:///path/to/file2"]);
}

#[test]
fn per_test_ids_and_the_tree_filtered_to_a_test() {
    let mut coverage = TestCoverage::default();
    let mut a = file("/src/a.js", count(1, 2), None, None);
    a.test_ids = Some(vec!["ctrl\0one".into()]);
    let mut b = file("/src/lib/b.js", count(1, 1), None, None);
    b.test_ids = Some(vec!["ctrl\0two".into(), "ctrl\0one".into()]);
    coverage.append(&a);
    coverage.append(&b);
    assert_eq!(coverage.all_per_test_ids(), ["ctrl\0one", "ctrl\0two"]);
    let filtered = coverage.filter_tree_for_test("ctrl\0two");
    let paths: Vec<String> = filtered.values().iter().filter(|value| value.kind == CoverageKind::Bypassed).map(|value| value.uri.path.clone()).filter(|path| path.ends_with(".js")).collect();
    assert_eq!(paths, ["/src/lib/b.js"], "only the files the test ran code in");
}

fn range(start: (u32, u32), end: (u32, u32)) -> Value {
    json!({ "startLineNumber": start.0, "startColumn": start.1, "endLineNumber": end.0, "endColumn": end.1 })
}

fn statement(location: Value, count: u64) -> Value {
    json!({ "type": 1, "location": location, "count": count })
}

/// The snapshot of `assertRanges`: each range and its count.
fn ranges(details: Vec<Value>) -> Vec<String> {
    let details: Vec<CoverageDetail> = details.iter().map(|detail| CoverageDetail::from_value(detail).expect("a detail")).collect();
    detail_ranges(&details)
        .iter()
        .map(|piece| {
            let detail = &details[piece.detail];
            let count = match piece.branch {
                Some(branch) => detail.branches[branch].count,
                None => detail.count,
            };
            let HitCount::Times(count) = count else { panic!("a numeric count") };
            format!("[{},{} -> {},{}] {count}", piece.range.start.line, piece.range.start.column, piece.range.end.line, piece.range.end.column)
        })
        .collect()
}

#[test]
fn coverage_details_model_1() {
    let mut branchy = statement(range((4, 0), (6, 0)), 4);
    branchy["branches"] = json!([{ "location": range((3, 0), (7, 0)), "count": 3 }]);
    let details = vec![statement(range((1, 0), (5, 0)), 1), statement(range((2, 0), (3, 0)), 2), branchy];
    assert_eq!(ranges(details), ["[1,0 -> 2,0] 1", "[2,0 -> 3,0] 2", "[3,0 -> 4,0] 3", "[4,0 -> 6,0] 4", "[6,0 -> 7,0] 3", "[7,0 -> 7,0] 2", "[5,0 -> 7,0] 1"]);
}

#[test]
fn coverage_details_model_2() {
    let details = vec![statement(range((1, 0), (5, 0)), 1), statement(range((2, 0), (4, 0)), 2), statement(range((3, 0), (3, 5)), 3)];
    assert_eq!(ranges(details), ["[1,0 -> 2,0] 1", "[2,0 -> 3,0] 2", "[3,0 -> 3,5] 3", "[3,5 -> 4,0] 2", "[4,0 -> 5,0] 1"]);
}

#[test]
fn coverage_details_model_3() {
    let details = vec![statement(range((1, 0), (5, 0)), 1), statement(range((2, 0), (3, 0)), 2), statement(range((4, 0), (5, 0)), 3)];
    assert_eq!(ranges(details), ["[1,0 -> 2,0] 1", "[2,0 -> 3,0] 2", "[3,0 -> 4,0] 1", "[4,0 -> 5,0] 3"]);
}

#[test]
fn coverage_details_model_4() {
    let position = |line: u32, column: u32| json!({ "lineNumber": line, "column": column });
    let details = vec![statement(range((1, 0), (5, 0)), 1), statement(position(2, 0), 2), statement(range((4, 0), (5, 0)), 3), statement(position(4, 3), 4)];
    assert_eq!(ranges(details), ["[1,0 -> 2,0] 1", "[2,0 -> 2,2147483647] 2", "[2,2147483647 -> 4,0] 1", "[4,0 -> 4,3] 3", "[4,3 -> 4,2147483647] 4", "[4,2147483647 -> 5,0] 3"]);
}

#[test]
fn display_percent_keeps_a_rounded_up_whole_percent_below_100() {
    assert_eq!(display_percent(0.5, 2), "50.00%");
    // Upstream compares the display with "100", so only precision 0 is kept below it.
    assert_eq!(display_percent(0.99999, 2), "100.00%");
    assert_eq!(display_percent(0.996, 0), "99%");
    assert_eq!(display_percent(1., 0), "100%");
}

#[test]
fn coverage_color_takes_the_closest_threshold_below() {
    let thresholds = json!({ "red": 0, "yellow": 60, "green": 90 });
    assert_eq!(coverage_color(0.3, &thresholds), "charts.red");
    assert_eq!(coverage_color(0.6, &thresholds), "charts.yellow");
    assert_eq!(coverage_color(0.95, &thresholds), "charts.green");
}

#[test]
fn inline_coverage_badges_primary_counts_and_marks_missed_empty_branches() {
    let lines: Vec<String> = ["if (a) {", "  b();", "}"].map(str::to_owned).into();
    let mut branchy = statement(range((1, 1), (3, 2)), 150);
    branchy["branches"] = json!([{ "location": range((2, 3), (2, 7)), "count": 3 }, { "location": range((3, 2), (3, 2)), "count": 0, "label": "else" }]);
    let details: Vec<CoverageDetail> = [branchy, statement(range((2, 3), (2, 7)), 0)].iter().map(|detail| CoverageDetail::from_value(detail).unwrap()).collect();
    let shown: Vec<_> = inline_coverage(&details, &lines).into_iter().map(|range| (range.start, range.end, range.hit, range.branch_miss, range.count)).collect();
    let count = |count: &str| Some(count.to_owned());
    assert_eq!(
        shown,
        [
            ((0, 0), (1, 2), true, false, count("99+x")),
            ((1, 2), (1, 2), false, false, None),
            ((1, 2), (1, 6), true, false, count("3x")),
            ((2, 1), (2, 1), false, true, None),
            ((1, 6), (2, 1), true, false, None),
        ]
    );
    assert_eq!(describe(&details, 0, Some(1), &lines), "Branch `else` in `if (a) {  b();}` was not covered.");
    assert_eq!(describe(&details, 0, None, &lines), "1 of 2 of branches in `if (a) {  b();}` were covered.");
    assert_eq!(describe(&details, 1, None, &lines), "``b();`` was not executed.");
    let _pack = crate::nls::test_pack::set(json!({"vs/workbench/contrib/testing/browser/codeCoverageDecorations": {
        "coverage.branchNotCovered": "W {1} nie wykonano gałęzi {0}."
    }}));
    assert_eq!(describe(&details, 0, Some(1), &lines), "W `if (a) {  b();}` nie wykonano gałęzi `else`.");
}
