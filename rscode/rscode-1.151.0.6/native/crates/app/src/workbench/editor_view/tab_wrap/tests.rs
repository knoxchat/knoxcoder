use gpui::TestAppContext;

use super::{wrap_rows, wrap_rows_with_add_tab};
use crate::workbench::editor_groups::tests::workbench_with;

/// `doLayoutTabsWrapping`: rows fill in order, the last tab wraps with the room it keeps for the editor actions, and
/// a tab wider than a row turns wrapping off.
#[test]
fn tabs_wrap_into_rows_that_keep_room_for_the_actions_after_the_last_tab() {
    assert_eq!(wrap_rows(&[100., 100., 100.], 400., 50.), Some(vec![0..3]));
    assert_eq!(wrap_rows(&[100., 100., 100.], 290., 50.), Some(vec![0..2, 2..3]));
    // The last tab fits its row only without the trailing room: it moves down alone.
    assert_eq!(wrap_rows(&[100., 100., 100.], 320., 50.), Some(vec![0..2, 2..3]));
    assert_eq!(wrap_rows(&[100., 100., 100.], 360., 50.), Some(vec![0..3]));
    assert_eq!(wrap_rows(&[100., 500.], 400., 0.), None);
    assert_eq!(wrap_rows(&[100., 380.], 400., 50.), None, "the last tab and the actions do not fit a row");
}

/// `layoutAddTabWithLastTab` and `updateWrappedAddTabAlignment`: the `+` follows the last tab where they fit a row,
/// else it wraps alone onto a row of its own; without the `+` such a last tab turns wrapping off.
#[test]
fn the_add_tab_button_wraps_alone_when_it_does_not_fit_beside_the_last_tab() {
    let rows = |widths: &[f32], available, add_tab, toolbar| wrap_rows_with_add_tab(widths, available, 4., add_tab, toolbar);
    assert_eq!(rows(&[100., 100., 100.], 290., 30., 50.), Some((vec![0..2, 2..3], vec![100., 100., 100.])));
    // The last tab is cut to the room its row leaves beside the `+` and the actions.
    assert_eq!(rows(&[100., 350.], 400., 30., 50.), Some((vec![0..1, 1..2], vec![100., 316.])));
    assert_eq!(rows(&[100., 500.], 400., 0., 50.), Some((vec![0..1, 1..2], vec![100., 346.])));
    // Not under 80px: the `+` takes a row of its own beside the actions.
    assert_eq!(rows(&[100., 350.], 150., 30., 50.), Some((vec![0..1, 1..2, 2..2], vec![100., 80.])));
    assert_eq!(rows(&[100., 350.], 120., 0., 50.), None, "the last tab and the actions do not fit a row");
    assert_eq!(rows(&[100., 350.], 150., 30., 130.), None, "the `+` and the actions do not fit a row");
}

/// multiEditorTabsControl.ts: with `workbench.editor.wrapTabs` the tabs of a narrow group wrap into rows of 28px, the
/// editor actions stay at the end of the last row, and the strip grows by the rows.
#[gpui::test]
fn tabs_wrap_over_rows_with_wrap_tabs(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..12).map(|index| format!("file-with-a-long-name-{index}.txt")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let (dir, workbench, cx) = workbench_with("wrap-tabs", &names, cx);
    let single = cx.debug_bounds("editor-tab-strip").expect("the tab strip");
    workbench.update(cx, |workbench, cx| {
        let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
        workbench.settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
        std::fs::create_dir_all(dir.join("User")).unwrap();
        std::fs::write(dir.join("User/settings.json"), r#"{ "workbench.editor.wrapTabs": true }"#).unwrap();
        workbench.reload_changed_settings_files(cx);
    });
    // The first frame measures the tabs, the next one wraps them.
    cx.run_until_parked();
    workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let rows = workbench.read_with(cx, |workbench, _| workbench.tab_wrap_rows().map(|(rows, _)| rows.len())).expect("the tabs wrap");
    assert!(rows > 1);
    let strip = cx.debug_bounds("editor-tab-strip").expect("the wrapped strip");
    assert_eq!(strip.size.height, gpui::px(rows as f32 * 28. + 3.));
    assert_eq!(strip.top(), single.top());
    // editorDropTarget.ts `getDropAreaOffsetHeight`: a tab dragged over the wrapped rows is not over the drop area.
    let title = workbench.read_with(cx, |workbench, _| workbench.wrapped_title_height(workbench.editors.id));
    assert_eq!(title, Some(rows as f32 * 28. + 3.));
    // Every tab shows: none scrolled out of a row.
    for index in 0..names.len() {
        let name = cx.debug_bounds(Box::leak(format!("tab-name-{index}").into_boxed_str())).expect("each tab's name");
        assert!(name.right() <= strip.right() && name.bottom() <= strip.bottom(), "tab {index} at {name:?} in {strip:?}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
