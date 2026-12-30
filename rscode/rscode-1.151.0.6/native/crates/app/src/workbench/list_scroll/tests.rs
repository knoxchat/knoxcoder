use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use config::workspace::Workspace;
use exthost::scan::scan_extension;
use gpui::{Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px};
use serde_json::json;

use super::ListId;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::list_tree::StickyRow;
use crate::theme::load_theme;
use crate::workbench::Workbench;

/// A folder with `deep/` holding 200 files, expanded and focused in the Explorer.
fn explorer<'a>(name: &str, cx: &'a mut TestAppContext) -> (PathBuf, gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-list-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("deep")).unwrap();
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    for index in 0..200 {
        std::fs::write(dir.join(format!("deep/f{index:03}.txt")), "").unwrap();
    }
    let host = HostSync::new(std::sync::mpsc::channel().0);
    let folder = dir.clone();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(Workspace::folder(folder.clone())), Languages::new(&[]), settings.clone(), host, cx);
        workbench.skip_dialogs = true;
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), folder.join("keybindings.json"));
        let tree = workbench.folder.as_mut().unwrap();
        tree.set_expanded(&folder.join("deep"), true);
        tree.set_selection(&folder.join("deep/f001.txt"));
        window.focus(&workbench.explorer.focus.clone(), cx);
        workbench
    });
    cx.run_until_parked();
    (dir, workbench, cx)
}

fn run(workbench: &gpui::Entity<Workbench>, command: &str, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx)));
    cx.run_until_parked();
}

fn scroll_top(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> f32 {
    workbench.read_with(cx, |workbench, _| workbench.list_scroller(ListId::Explorer).position().y)
}

fn wheel(workbench: &gpui::Entity<Workbench>, lines: f32, modifiers: Modifiers, cx: &mut VisualTestContext) {
    let bounds = workbench.read_with(cx, |workbench, _| workbench.list_scroller(ListId::Explorer).bounds());
    cx.simulate_event(ScrollEvent { position: bounds.center(), delta: ScrollDelta::Lines(point(0., lines)), modifiers, ..Default::default() });
    cx.run_until_parked();
}

/// listCommands.ts `list.scrollDown` (10px) and scrollableElement.ts `_onMouseWheel`: 50px a notch times
/// `workbench.list.mouseWheelScrollSensitivity`, `fastScrollSensitivity` more with Alt; `listScrollAtBoundary`.
#[gpui::test]
fn the_wheel_and_the_scroll_commands_move_the_explorer(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("scroll", cx);
    let boundary = |cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, _| workbench.keybinding_context(window).get("listScrollAtBoundary").cloned());
    assert_eq!(boundary(cx), Some(json!("top")));
    run(&workbench, "list.scrollDown", cx);
    assert_eq!(scroll_top(&workbench, cx), 10.);
    assert_eq!(boundary(cx), Some(json!("none")));
    wheel(&workbench, -1., Modifiers::none(), cx);
    assert_eq!(scroll_top(&workbench, cx), 60.);
    wheel(&workbench, -1., Modifiers::alt(), cx);
    assert_eq!(scroll_top(&workbench, cx), 310.);
    workbench.update(cx, |workbench, _| workbench.update_setting("workbench.list.mouseWheelScrollSensitivity", json!(2)));
    wheel(&workbench, 1., Modifiers::none(), cx);
    assert_eq!(scroll_top(&workbench, cx), 210.);
    run(&workbench, "list.scrollUp", cx);
    assert_eq!(scroll_top(&workbench, cx), 200.);
    std::fs::remove_dir_all(dir).unwrap();
}

/// edgeScrollbar.test.ts (1.150.0) `uses the scrollbar track behavior outside the thumb`: with the side bar on the
/// right, its card is `.floating-part-outer-right`, the window's edge beside the Explorer's track reveals it, and a
/// press there acts as one on the track, a page with `workbench.list.scrollByPage`.
#[gpui::test]
fn the_window_edge_beside_the_side_bar_presses_the_explorer_scrollbar(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("edge", cx);
    run(&workbench, "workbench.action.moveSideBarRight", cx);
    workbench.update(cx, |workbench, _| {
        workbench.update_setting("workbench.activityBar.location", json!("top"));
        workbench.update_setting("workbench.list.scrollByPage", json!(true));
    });
    workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let gutter = cx.debug_bounds("edge-scrollbar-gutter").expect("the side bar's card meets the window's right edge");
    let list = workbench.read_with(cx, |workbench, _| workbench.list_scroller(ListId::Explorer).bounds());
    let edge = point(gutter.right() - px(1.), list.bottom() - px(20.));
    cx.simulate_mouse_move(edge, None, Modifiers::none());
    assert!(workbench.read_with(cx, |workbench, _| workbench.list_scrolls.lists[&ListId::Explorer].bars.shown), "the edge reveals the scrollbar");
    cx.simulate_mouse_down(edge, gpui::MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(edge, gpui::MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(scroll_top(&workbench, cx), f32::from(list.size.height), "a press below the slider scrolls a page");
    std::fs::remove_dir_all(dir).unwrap();
}

/// abstractTree.ts sticky scroll: the scrolled folder sticks at the top; a press on it scrolls it back under the
/// widget and selects it (`handleStickyScrollMouseEvent`); `tree.toggleStickyScroll` turns it off.
#[gpui::test]
fn the_scrolled_folder_sticks_and_a_press_goes_back_to_it(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("sticky", cx);
    let sticky = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.tree_sticky_rows(ListId::Explorer, &workbench.tree_depths(ListId::Explorer)));
    assert_eq!(sticky(cx), []);
    workbench.update(cx, |workbench, cx| workbench.set_list_scroll(ListId::Explorer, point(0., 300.), cx));
    cx.run_until_parked();
    // Rows: a.txt is after deep/ and its files, so deep/ is row 0.
    assert_eq!(sticky(cx), [StickyRow { index: 0, position: 0. }]);

    let bounds = workbench.read_with(cx, |workbench, _| workbench.list_scroller(ListId::Explorer).bounds());
    cx.simulate_click(bounds.origin + point(px(60.), px(11.)), Modifiers::none());
    assert_eq!(scroll_top(&workbench, cx), 0.);
    let (selected, expanded) = workbench.read_with(cx, |workbench, _| {
        let tree = workbench.folder.as_ref().unwrap();
        (tree.selected.clone(), tree.rows().len() > 2)
    });
    assert_eq!(selected, [dir.join("deep")]);
    assert!(expanded, "a press on a sticky folder does not collapse it");

    run(&workbench, "tree.toggleStickyScroll", cx);
    workbench.update(cx, |workbench, cx| workbench.set_list_scroll(ListId::Explorer, point(0., 300.), cx));
    assert_eq!(sticky(cx), []);
    std::fs::remove_dir_all(dir).unwrap();
}

/// listCommands.ts `list.focusParent`, `list.showHover` and `list.collapseAllToFocus` on the Explorer.
#[gpui::test]
fn the_tree_commands_move_to_the_parent_show_its_hover_and_collapse_it(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("tree-commands", cx);
    let focused = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().focused.clone());
    run(&workbench, "list.focusParent", cx);
    assert_eq!(focused(cx), Some(dir.join("deep")));
    run(&workbench, "list.showHover", cx);
    let hover = workbench.read_with(cx, |workbench, _| workbench.hovers.shown_text().map(str::to_string));
    assert_eq!(hover, Some(crate::quick_input::path_label(&dir.join("deep"), None)));
    run(&workbench, "list.collapseAllToFocus", cx);
    let (rows, selected) = workbench.read_with(cx, |workbench, _| {
        let tree = workbench.folder.as_ref().unwrap();
        (tree.rows().len(), tree.selected.clone())
    });
    // deep/, User/ and a.txt.
    assert_eq!((rows, selected), (3, vec![dir.join("deep")]));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The real ui-pair steps: a key press (GPUI's keyboard modality) and then the wheel, the pointer still.
#[gpui::test]
fn the_wheel_scrolls_after_a_key_press(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("scroll-after-key", cx);
    cx.simulate_keystrokes("down");
    wheel(&workbench, -1., Modifiers::none(), cx);
    assert_eq!(scroll_top(&workbench, cx), 50.);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A scroll moves the row out from under its hover: Chromium's mouse move after the scroll leaves the row.
#[gpui::test]
fn scrolling_hides_the_rows_hover(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("scroll-hover", cx);
    let hover = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.hovers.shown_text().map(str::to_string));
    run(&workbench, "list.focusParent", cx);
    run(&workbench, "list.showHover", cx);
    assert!(hover(cx).is_some());
    run(&workbench, "list.scrollDown", cx);
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(hover(cx), None);
    std::fs::remove_dir_all(dir).unwrap();
}

/// listView.ts renders the rows in the viewport only: 201 rows paint the first screen, and the last after a scroll.
#[gpui::test]
fn the_explorer_paints_only_the_rows_in_view(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("virtual", cx);
    let painted = |index: usize, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.painted_hover_bounds(&("explorer-hover", index).into()).is_some());
    assert!(painted(1, cx) && !painted(150, cx));
    workbench.update(cx, |workbench, cx| workbench.set_list_scroll(ListId::Explorer, point(0., 3300.), cx));
    cx.run_until_parked();
    assert!(painted(150, cx) && !painted(1, cx));
    std::fs::remove_dir_all(dir).unwrap();
}

/// markersView.ts puts the Problems tree in a ScrollableElement: the wheel scrolls it and the pointer over it
/// shows its scrollbar (`Workbench::scrollable`).
#[gpui::test]
fn the_problems_tree_scrolls_with_a_scrollbar(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("problems", cx);
    let problems = ListId::Scrollable("problems-tree");
    workbench.update_in(cx, |workbench, window, cx| {
        let markers: Vec<_> = (1..=100).map(|line| json!({ "severity": 8, "message": "bad", "startLineNumber": line, "startColumn": 1, "endLineNumber": line, "endColumn": 2 })).collect();
        workbench.diagnostics.service.change_one("test", "file:///w/a.ts", &markers, false);
        drop(workbench.execute_command("workbench.panel.markers.view.focus", Vec::new(), window, cx));
    });
    cx.run_until_parked();
    let bounds = workbench.read_with(cx, |workbench, _| workbench.list_scroller(problems).bounds());
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.list_hover(problems).map(|(over, _)| over)), Some(true));
    cx.simulate_event(ScrollEvent { position: bounds.center(), delta: ScrollDelta::Lines(point(0., -1.)), ..Default::default() });
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.list_scroller(problems).position().y), 50.);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Each panel whose upstream body sits in a ScrollableElement draws it through `Workbench::scrollable`.
#[gpui::test]
fn the_panels_draw_their_bodies_in_a_scrollable(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("panels", cx);
    let views = [
        ("workbench.panel.markers.view.focus", "problems-tree"),
        ("workbench.debug.action.toggleRepl", "repl-tree"),
        ("workbench.view.testing", "testing-tree"),
        ("notifications.showList", "notifications-center-list"),
    ];
    for (command, id) in views {
        run(&workbench, command, cx);
        let drawn = workbench.read_with(cx, |workbench, _| workbench.scrollable_drawn(id));
        assert!(drawn, "{command} draws {id} in a scrollable");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The side views and editor pages whose upstream bodies sit in a ScrollableElement or a DomScrollableElement draw
/// them through `Workbench::scrollable` or `Workbench::dom_scrollable`.
#[gpui::test]
fn the_views_and_pages_draw_their_bodies_in_a_scrollable(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("views", cx);
    let views = [
        ("workbench.files.action.focusOpenEditorsView", "open-editors"),
        ("workbench.view.extensions", "workbench.views.extensions.popular"),
        ("workbench.trust.manage", "workspace-trust-editor-body"),
        ("workbench.action.openProcessExplorer", "process-explorer"),
    ];
    for (command, id) in views {
        run(&workbench, command, cx);
        let drawn: Vec<_> = workbench.read_with(cx, |workbench, _| workbench.list_scrolls.handles.borrow().keys().copied().collect());
        assert!(drawn.contains(&id), "{command} draws {id} in a scrollable: {drawn:?}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A list's scroll layer is laid out from the list's bounds of the frame before: a list drawn for the first time, as
/// Quick Open's, draws again once measured, so its wheel hitbox covers it and no stale frame stays on screen.
#[gpui::test]
fn a_list_drawn_for_the_first_time_draws_again_once_measured(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("first-measure", cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("a.txt"), true, window, cx));
    cx.run_until_parked();
    for command in ["workbench.action.quickOpen", "workbench.action.showCommands", super::super::editor_status::CHANGE_INDENTATION] {
        run(&workbench, command, cx);
        assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_some()));
        assert_eq!(cx.update(|window, cx| window.retained_frame_difference(cx)), None, "{command}");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
    }
    std::fs::remove_dir_all(dir).unwrap();
}
