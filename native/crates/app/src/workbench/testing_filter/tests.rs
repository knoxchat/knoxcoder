use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use super::{CURRENT_DOC, FAILED, FilterState};
use crate::workbench::Workbench;

fn add(id: &str, label: &str, uri: Value) -> Value {
    json!({ "op": 0, "item": { "expand": 0, "item": { "extId": id, "label": label, "tags": [], "uri": uri } } })
}

fn workbench(cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, &mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (sender, _host) = std::sync::mpsc::channel();
    cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx);
        let file = json!({ "scheme": "file", "path": "/math.test.js" });
        workbench.testing.collection.apply(&[
            add("c", "c", Value::Null),
            add("c\0math", "Math", file.clone()),
            add("c\0math\0basic", "Basic", file.clone()),
            add("c\0math\0basic\0add", "adds numbers", file.clone()),
            add("c\0math\0basic\0sub", "subtracts", file),
            add("c\0other", "Other", Value::Null),
        ]);
        workbench
    })
}

fn type_filter(workbench: &gpui::Entity<Workbench>, text: &str, cx: &mut VisualTestContext) {
    let text = text.to_owned();
    workbench.update_in(cx, |workbench, window, cx| workbench.edit_testing_filter(|input| input.set_value(text), window, cx));
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
}

fn visible(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Option<HashSet<String>> {
    workbench.read_with(cx, |workbench, _| workbench.testing_filtered_tests().map(|(visible, _)| visible))
}

fn ids(ids: &[&str]) -> Option<HashSet<String>> {
    Some(ids.iter().map(|id| id.to_string()).collect())
}

/// testExplorerFilterState.ts `setText`: terms and `@ctrlId:tagId` tags leave the text, other `@` text is a glob,
/// and the rest splits on commas outside braces, `!` excluding.
#[test]
fn filter_text_parses_into_terms_tags_and_globs() {
    let mut state = FilterState::default();
    state.set_text(r#"@failed Add, !sub{a,b}, @smoke @ctrl:"slow \"one\"" !@ctrl:fast"#);
    assert!(state.is_filtering_for(FAILED));
    assert_eq!(state.include_tags, HashSet::from(["ctrl\0slow \"one\"".to_owned()]));
    assert_eq!(state.exclude_tags, HashSet::from(["ctrl\0fast".to_owned()]));
    assert_eq!(state.globs, [(true, "add".to_owned()), (false, "sub{a,b}".to_owned()), (true, "@smoke".to_owned())]);
    assert_eq!(state.toggled_text(FAILED), r#"Add, !sub{a,b}, @smoke @ctrl:"slow \"one\"" !@ctrl:fast"#);
    assert_eq!(state.toggled_text(CURRENT_DOC), format!("{} @doc", state.text));
}

/// testingExplorerView.ts `TestsFilter`: 400 ms after typing, a test shows when its label or a parent's matches
/// (its parents for its sake), others hide, and the tree expands to each match. The text and history are stored.
#[gpui::test]
fn the_filter_box_shows_the_matching_tests_and_expands_to_them(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(cx);
    assert_eq!(visible(&workbench, cx), None);

    type_filter(&workbench, "add", cx);
    assert_eq!(visible(&workbench, cx), ids(&["c\0math", "c\0math\0basic", "c\0math\0basic\0add"]));
    let (expanded, stored) = workbench.read_with(cx, |workbench, _| (workbench.testing_view.expanded.clone(), workbench.workspace_storage.lock().unwrap().get(super::HISTORY_KEY).map(str::to_owned)));
    assert!(expanded.contains("c\0math\0basic"), "the tree expands to the match: {expanded:?}");
    assert_eq!(stored.as_deref(), Some(r#"{"lastValue":"add","values":["add"]}"#));

    type_filter(&workbench, "basic, !sub", cx);
    assert_eq!(visible(&workbench, cx), ids(&["c\0math", "c\0math\0basic", "c\0math\0basic\0add"]), "a child inherits its parent's match unless excluded");

    type_filter(&workbench, "", cx);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("testing.filters.toggle@failed", Vec::new(), window, cx)));
    cx.run_until_parked();
    let (text, input) = workbench.read_with(cx, |workbench, _| (workbench.testing_view.filter.state.text.clone(), workbench.testing_view.filter.input.value.clone()));
    assert_eq!((text.as_str(), input.as_str()), ("@failed", "@failed"));
    assert_eq!(visible(&workbench, cx), ids(&[]), "no test has failed");
}
