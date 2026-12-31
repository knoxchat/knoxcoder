use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use config::workspace::Workspace;
use exthost::scan::scan_extension;
use gpui::{Modifiers, MouseButton, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px};

use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::workbench::Workbench;
use crate::workbench::layout::Part;
use crate::workbench::list_scroll::ListId;
use crate::workbench::part_view::CachedPart;

/// A folder of 200 files, expanded in the Explorer.
fn explorer<'a>(name: &str, cx: &'a mut TestAppContext) -> (PathBuf, gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-part-view-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    for index in 0..200 {
        std::fs::write(dir.join(format!("f{index:03}.txt")), "").unwrap();
    }
    let folder = dir.clone();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(Workspace::folder(folder.clone())), Languages::new(&[]), settings.clone(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.skip_dialogs = true;
        workbench
    });
    cx.run_until_parked();
    (dir, workbench, cx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn part_renders(workbench: &gpui::Entity<Workbench>, part: Part, cx: &mut VisualTestContext) -> usize {
    view_renders(workbench, CachedPart::Grid(part), cx)
}

fn view_renders(workbench: &gpui::Entity<Workbench>, part: CachedPart, cx: &mut VisualTestContext) -> usize {
    workbench.read_with(cx, |workbench, cx| workbench.part_view_entity(part).expect("the part draws").read(cx).renders)
}

/// GridView's LeafNode::layout skips a view whose bounds did not change during a sash drag.
#[gpui::test]
fn a_side_bar_sash_drag_draws_only_the_parts_that_resize(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("sash", cx);
    let side_bar = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.part_grid.grid.as_ref().unwrap().part_bounds(Part::SideBar).unwrap());
    let [x, _, width, _] = side_bar(cx);
    let sash = point(px(x + width + 2.), px(300.));
    cx.simulate_mouse_move(sash, None, Modifiers::none());
    cx.simulate_mouse_down(sash, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    draw(cx);

    let counts = |cx: &mut VisualTestContext| {
        [CachedPart::Grid(Part::SideBar), CachedPart::Grid(Part::Editor), CachedPart::Grid(Part::ActivityBar), CachedPart::TitleBar, CachedPart::StatusBar].map(|part| view_renders(&workbench, part, cx))
    };
    let before = counts(cx);
    let moved = sash + point(px(40.), px(0.));
    cx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(side_bar(cx)[2], width + 40.);
    let after = counts(cx);
    let [side_bar_draws, editor_draws, activity_bar, title_bar, status_bar] = std::array::from_fn(|i| after[i] - before[i]);
    assert!(side_bar_draws > 0 && editor_draws > 0, "both sides of the sash draw again");
    assert_eq!([activity_bar, title_bar, status_bar], [0; 3], "parts with unchanged bounds stay cached");

    let same_width = moved + point(px(0.), px(5.));
    cx.simulate_mouse_move(same_width, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(side_bar(cx)[2], width + 40., "moving along the sash keeps the same width");
    // The pointer can update the side bar's hover state independently of the split.
    assert_eq!(counts(cx)[1..], after[1..], "the pointer does not redraw the rest of the window");
    cx.simulate_mouse_up(same_width, MouseButton::Left, Modifiers::none());
    let _ = std::fs::remove_dir_all(dir);
}

/// A frame with nothing changed reuses the side bar; a change of the workbench draws it again; a scroll of the
/// Explorer draws the side bar again without notifying the workbench, so the other parts can stay cached.
#[gpui::test]
fn the_side_bar_draws_again_on_a_workbench_change_and_its_own_scroll_only(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("side-bar", cx);
    let notified = Rc::new(Cell::new(0));
    let _observer = {
        let notified = notified.clone();
        cx.update(|_, cx| cx.observe(&workbench, move |_, _| notified.set(notified.get() + 1)))
    };
    draw(cx);
    let renders = part_renders(&workbench, Part::SideBar, cx);
    draw(cx);
    assert_eq!(part_renders(&workbench, Part::SideBar, cx), renders, "an unchanged frame reuses the side bar");

    workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    draw(cx);
    assert!(part_renders(&workbench, Part::SideBar, cx) > renders, "a workbench change draws the side bar");
    // The pointer enters the pane first: the hover change notifies the workbench, as upstream's does a CSS repaint.
    let bounds = workbench.read_with(cx, |workbench, _| workbench.list_scroller(ListId::Explorer).bounds());
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();

    let (renders, notifications) = (part_renders(&workbench, Part::SideBar, cx), notified.get());
    cx.simulate_event(ScrollEvent { position: bounds.center(), delta: ScrollDelta::Lines(point(0., -1.)), modifiers: Modifiers::none(), ..Default::default() });
    cx.run_until_parked();
    draw(cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.list_scroller(ListId::Explorer).position().y), 50.);
    assert!(part_renders(&workbench, Part::SideBar, cx) > renders, "the scroll draws the side bar");
    assert_eq!(notified.get(), notifications, "the scroll leaves the workbench unnotified");
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// The panel, the secondary side bar, the status bar, the activity bar and the title bar are cached: a scroll of the
/// Explorer leaves them as drawn, a workbench change draws them again.
#[gpui::test]
fn the_other_parts_stay_cached_through_a_side_bar_scroll(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("panel", cx);
    workbench.update(cx, |workbench, cx| {
        workbench.set_part_hidden(Part::Panel, false, cx);
        workbench.set_part_hidden(Part::AuxiliaryBar, false, cx);
    });
    // The focused list's scroll position is a context key; a part that read it would draw again on each scroll.
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.explorer.focus.clone(), cx));
    cx.run_until_parked();
    let bounds = workbench.read_with(cx, |workbench, _| workbench.list_scroller(ListId::Explorer).bounds());
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();

    let (renders, status_bar, activity_bar) = (part_renders(&workbench, Part::Panel, cx), view_renders(&workbench, CachedPart::StatusBar, cx), part_renders(&workbench, Part::ActivityBar, cx));
    let (title_bar, auxiliary_bar) = (view_renders(&workbench, CachedPart::TitleBar, cx), part_renders(&workbench, Part::AuxiliaryBar, cx));
    cx.simulate_event(ScrollEvent { position: bounds.center(), delta: ScrollDelta::Lines(point(0., -1.)), modifiers: Modifiers::none(), ..Default::default() });
    cx.run_until_parked();
    draw(cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.list_scroller(ListId::Explorer).position().y), 50.);
    assert_eq!(part_renders(&workbench, Part::Panel, cx), renders, "the Explorer's scroll reuses the panel");
    assert_eq!(view_renders(&workbench, CachedPart::StatusBar, cx), status_bar, "the Explorer's scroll reuses the status bar");
    assert_eq!(part_renders(&workbench, Part::ActivityBar, cx), activity_bar, "the Explorer's scroll reuses the activity bar");
    assert_eq!(view_renders(&workbench, CachedPart::TitleBar, cx), title_bar, "the Explorer's scroll reuses the title bar");
    assert_eq!(part_renders(&workbench, Part::AuxiliaryBar, cx), auxiliary_bar, "the Explorer's scroll reuses the secondary side bar");

    workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    draw(cx);
    assert!(part_renders(&workbench, Part::Panel, cx) > renders, "a workbench change draws the panel");
    assert!(view_renders(&workbench, CachedPart::StatusBar, cx) > status_bar, "a workbench change draws the status bar");
    assert!(part_renders(&workbench, Part::ActivityBar, cx) > activity_bar, "a workbench change draws the activity bar");
    assert!(view_renders(&workbench, CachedPart::TitleBar, cx) > title_bar, "a workbench change draws the title bar");
    assert!(part_renders(&workbench, Part::AuxiliaryBar, cx) > auxiliary_bar, "a workbench change draws the secondary side bar");
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// The pointer moving over an editor's text, with no button or modifier held and before the hover delay ends, draws no
/// part and leaves the workbench unnotified: upstream's mouse move over `.view-lines` changes nothing on screen
/// (rscode#1225).
#[gpui::test]
fn a_mouse_move_over_the_editor_text_draws_nothing(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("mouse-move", cx);
    cx.update(|window, _| window.activate_window());
    let file = dir.join("long.txt");
    std::fs::write(&file, "line\n".repeat(500)).unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(file, true, window, cx));
    cx.run_until_parked();
    let notified = Rc::new(Cell::new(0));
    let _observer = {
        let notified = notified.clone();
        cx.update(|_, cx| cx.observe(&workbench, move |_, _| notified.set(notified.get() + 1)))
    };
    let viewport = cx.update(|window, _| window.viewport_size());
    let position = point(viewport.width * 0.7, viewport.height * 0.5);
    cx.simulate_mouse_move(position, None, Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();

    let counts = |cx: &mut VisualTestContext| {
        let parts = [CachedPart::Grid(Part::Editor), CachedPart::Grid(Part::SideBar), CachedPart::Grid(Part::ActivityBar), CachedPart::TitleBar, CachedPart::StatusBar];
        (parts.map(|part| view_renders(&workbench, part, cx)), notified.get())
    };
    let before = counts(cx);
    for step in 1..=10 {
        cx.simulate_mouse_move(position + point(px(step as f32 * 3.), px(0.)), None, Modifiers::none());
        cx.run_until_parked();
        draw(cx);
    }
    assert_eq!(counts(cx), before, "(editor, side bar, activity bar, title bar, status bar renders), notifications along a line");
    // Down over ten lines: the hovered line changes, which only the editor's rows read.
    for step in 1..=10 {
        cx.simulate_mouse_move(position + point(px(30.), px(step as f32 * 20.)), None, Modifiers::none());
        cx.run_until_parked();
        draw(cx);
    }
    let (renders, notifications) = counts(cx);
    assert_eq!((renders[1..].to_vec(), notifications), (before.0[1..].to_vec(), before.1), "(side bar, activity bar, title bar, status bar renders), notifications across lines");
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// paneview.css `.pane:hover`: the pointer over the Explorer list's scrollbar keeps the pane hovered, though the track
/// blocks the mouse for the pane under it, so the header actions stay.
#[gpui::test]
fn the_pointer_over_a_panes_scrollbar_keeps_the_pane_hovered(cx: &mut TestAppContext) {
    use crate::workbench::view_panes::{FILE_VIEW, PaneContainer};
    let (dir, workbench, cx) = explorer("pane-scrollbar", cx);
    let bounds = workbench.read_with(cx, |workbench, _| workbench.list_scroller(ListId::Explorer).bounds());
    let hovered = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.pane_hovered(PaneContainer::Explorer, FILE_VIEW));
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert!(hovered(cx), "over the list");
    cx.simulate_mouse_move(point(bounds.right() - px(4.), bounds.center().y), None, Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert!(hovered(cx), "over the list's scrollbar");
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// `.pane:hover` follows a layout change under a still pointer: collapsing the Explorer's file view moves the next pane
/// under the pointer, and the hover goes to it without a pointer move.
#[gpui::test]
fn a_pane_moving_under_a_still_pointer_takes_the_hover(cx: &mut TestAppContext) {
    use crate::workbench::view_panes::{FILE_VIEW, PaneContainer};
    let (dir, workbench, cx) = explorer("pane-layout", cx);
    let bounds = workbench.read_with(cx, |workbench, _| workbench.list_scroller(ListId::Explorer).bounds());
    let hovered = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let ids = workbench.panes(PaneContainer::Explorer).view.as_ref().map(|view| view.ids().to_vec()).unwrap_or_default();
            ids.into_iter().find(|id| workbench.pane_hovered(PaneContainer::Explorer, id))
        })
    };
    cx.simulate_mouse_move(point(bounds.left() + px(40.), bounds.top() + px(6.)), None, Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert_eq!(hovered(cx), Some(FILE_VIEW));
    let next = workbench.update(cx, |workbench, cx| {
        let ids = workbench.panes(PaneContainer::Explorer).view.as_ref().unwrap().ids().to_vec();
        let index = ids.iter().position(|id| *id == FILE_VIEW).unwrap();
        workbench.set_pane_expanded(PaneContainer::Explorer, index, false, cx);
        ids[index + 1]
    });
    for _ in 0..3 {
        cx.run_until_parked();
        draw(cx);
    }
    assert_eq!(hovered(cx), Some(next), "the pane under the pointer after the collapse");
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// A scroll of the main part's editor draws the editor part again and leaves the side bar and the workbench alone.
#[gpui::test]
fn an_editor_scroll_draws_the_editor_part_alone(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("editor", cx);
    let file = dir.join("long.txt");
    std::fs::write(&file, "line\n".repeat(500)).unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(file, true, window, cx));
    cx.run_until_parked();
    let notified = Rc::new(Cell::new(0));
    let _observer = {
        let notified = notified.clone();
        cx.update(|_, cx| cx.observe(&workbench, move |_, _| notified.set(notified.get() + 1)))
    };
    let viewport = cx.update(|window, _| window.viewport_size());
    let position = point(viewport.width * 0.7, viewport.height * 0.5);
    cx.simulate_mouse_move(position, None, Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();

    let (side_bar, editor, notifications) = (part_renders(&workbench, Part::SideBar, cx), part_renders(&workbench, Part::Editor, cx), notified.get());
    cx.simulate_event(ScrollEvent { position, delta: ScrollDelta::Lines(point(0., -1.)), modifiers: Modifiers::none(), ..Default::default() });
    cx.run_until_parked();
    draw(cx);
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().scroll.top) > 0.);
    assert!(part_renders(&workbench, Part::Editor, cx) > editor, "the scroll draws the editor part");
    assert_eq!(part_renders(&workbench, Part::SideBar, cx), side_bar, "the side bar stays cached");
    assert_eq!(notified.get(), notifications, "the scroll leaves the workbench unnotified");
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// viewCursors.ts's 500ms blink toggles the focused editor's cursors: the editor part draws again, the others stay.
#[gpui::test]
fn a_cursor_blink_draws_the_editor_part_alone(cx: &mut TestAppContext) {
    // GPUI_RETENTION_CHECK=1 draws every view again after the blink's frame, the side bar too.
    if std::env::var("GPUI_RETENTION_CHECK").is_ok_and(|value| value == "1") {
        return;
    }
    let (dir, workbench, cx) = explorer("blink", cx);
    // A test window starts inactive, and an inactive window's editor draws no cursor.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let file = dir.join("a.txt");
    std::fs::write(&file, "text\n").unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(file, true, window, cx));
    // The word highlight and the other delayed editor work settle in the first blinks.
    for _ in 0..4 {
        cx.executor().advance_clock(std::time::Duration::from_millis(500));
        cx.run_until_parked();
        draw(cx);
    }
    let notified = Rc::new(Cell::new(0));
    let _observer = {
        let notified = notified.clone();
        cx.update(|_, cx| cx.observe(&workbench, move |_, _| notified.set(notified.get() + 1)))
    };
    let hidden = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.cursor_blink.borrow().hidden);
    let (side_bar, editor, was_hidden) = (part_renders(&workbench, Part::SideBar, cx), part_renders(&workbench, Part::Editor, cx), hidden(cx));

    cx.executor().advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    draw(cx);
    assert_ne!(hidden(cx), was_hidden, "the cursors toggled");
    assert!(part_renders(&workbench, Part::Editor, cx) > editor, "the blink draws the editor part");
    assert_eq!(notified.get(), 0, "the blink leaves the workbench unnotified");
    assert_eq!(part_renders(&workbench, Part::SideBar, cx), side_bar, "the side bar stays cached");
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// viewCursors.ts `editor.cursorSmoothCaretAnimation`: "explicit" glides a cursor a cursor command moved, not one typing
/// moved; "on" glides both, for viewCursors.css's 80ms.
#[gpui::test]
fn a_cursor_glides_after_the_moves_its_smooth_caret_animation_names(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("glide", cx);
    // A test window starts inactive, and an inactive window's editor draws no cursor.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let file = dir.join("a.txt");
    std::fs::write(&file, "text\nmore\n").unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(file, true, window, cx));
    // "auto" follows the OS, and a machine that reduces motion (GitHub's macOS runners) would glide nothing.
    workbench.update(cx, |workbench, _| workbench.update_setting("workbench.reduceMotion", serde_json::json!("off")));
    workbench.update(cx, |workbench, _| workbench.update_setting("editor.cursorSmoothCaretAnimation", serde_json::json!("explicit")));
    cx.run_until_parked();
    draw(cx);
    let gliding = |cx: &mut VisualTestContext| {
        let now = cx.executor().now();
        workbench.read_with(cx, |workbench, _| workbench.cursor_glide.borrow().gliding(now))
    };
    let run = |command: &str, args: Vec<serde_json::Value>, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, args, window, cx)));
        cx.run_until_parked();
        draw(cx);
    };
    let placed = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.cursor_glide.borrow().placed_origin(0).expect("drawn"));
    let first_line = placed(cx);
    run("cursorDown", Vec::new(), cx);
    assert!(gliding(cx), "a cursor command glides");
    cx.executor().advance_clock(crate::workbench::editor_view::cursor_glide::DURATION);
    draw(cx);
    assert!(!gliding(cx), "for 80ms");
    let second_line = placed(cx);
    assert!(second_line.y > first_line.y && second_line.x == first_line.x, "{first_line:?} {second_line:?}");
    run("scrollLineDown", Vec::new(), cx);
    assert_eq!(placed(cx), second_line, "a scroll moves no cursor in content coordinates");
    assert!(!gliding(cx), "so it does not glide");
    run("type", vec![serde_json::json!({ "text": "x" })], cx);
    assert!(!gliding(cx), "typing does not in explicit");
    workbench.update(cx, |workbench, _| workbench.update_setting("editor.cursorSmoothCaretAnimation", serde_json::json!("on")));
    cx.run_until_parked();
    draw(cx);
    run("type", vec![serde_json::json!({ "text": "y" })], cx);
    assert!(gliding(cx), "on: typing glides too");
    // viewCursor.ts: a block cursor carries the char under it on its way.
    cx.executor().advance_clock(crate::workbench::editor_view::cursor_glide::DURATION);
    workbench.update(cx, |workbench, _| workbench.update_setting("editor.cursorStyle", serde_json::json!("block")));
    cx.run_until_parked();
    draw(cx);
    run("cursorHome", Vec::new(), cx);
    let now = cx.executor().now();
    let carried = workbench.read_with(cx, |workbench, _| workbench.cursor_glide.borrow().shown_text(0, now));
    assert_eq!(carried.as_deref(), Some("x"), "the char under the block at the line's start");
    // accessibility.md: animations check `is_motion_reduced`.
    cx.executor().advance_clock(crate::workbench::editor_view::cursor_glide::DURATION);
    workbench.update(cx, |workbench, _| workbench.update_setting("workbench.reduceMotion", serde_json::json!("on")));
    cx.run_until_parked();
    draw(cx);
    run("cursorEnd", Vec::new(), cx);
    assert!(!gliding(cx), "reduced motion moves the cursor at once");
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// viewCursor.ts `_prepareRender`: `editor.cursorStyle` underline draws a 2px bar one char wide at the line's bottom,
/// not the 2px line between the chars (rscode#1635).
#[gpui::test]
fn an_underline_cursor_style_draws_a_bar_under_the_char(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("underline-cursor", cx);
    // A test window starts inactive, and an inactive window's editor draws no cursor.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let file = dir.join("a.txt");
    std::fs::write(&file, "text\n").unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(file, true, window, cx));
    // The rows report the cursor's box to the glide overlay, which is on only with the smooth caret animation.
    workbench.update(cx, |workbench, _| workbench.update_setting("workbench.reduceMotion", serde_json::json!("off")));
    workbench.update(cx, |workbench, _| workbench.update_setting("editor.cursorSmoothCaretAnimation", serde_json::json!("on")));
    let placed = |style: &str, cx: &mut VisualTestContext| {
        // A settings file's change redraws the editor; `update_setting` alone does not.
        workbench.update(cx, |workbench, cx| {
            workbench.update_setting("editor.cursorStyle", serde_json::json!(style));
            workbench.notify_editor_view(cx);
        });
        cx.run_until_parked();
        draw(cx);
        let cursor = workbench.read_with(cx, |workbench, _| workbench.cursor_glide.borrow().placed_box(0).expect("drawn"));
        (cursor.bounds, cursor.outline)
    };
    let (line, _) = placed("line", cx);
    assert_eq!(line.size.width, px(2.));
    let (underline, _) = placed("underline", cx);
    assert_eq!(underline.size.height, px(2.), "{underline:?}");
    assert_eq!(underline.origin, point(line.origin.x, line.origin.y + line.size.height - px(2.)), "at the line's bottom");
    assert!(underline.size.width > px(2.), "one char wide: {underline:?}");
    let (thin, _) = placed("underline-thin", cx);
    assert_eq!((thin.size.height, thin.bottom()), (px(1.), line.bottom()));
    let (outline, is_outline) = placed("block-outline", cx);
    assert_eq!((outline.size, is_outline), (gpui::size(underline.size.width, line.size.height), true));
    let (line_thin, _) = placed("line-thin", cx);
    assert_eq!(line_thin.size, gpui::size(px(1.), line.size.height));
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// viewCursors.ts `onFocusChanged`: another app's window taking the focus blurs the editor's textarea, so the cursors
/// hide and the blink stops drawing the window; the focus coming back shows them again and restarts the blink
/// (rscode#362).
#[gpui::test]
fn a_deactivated_window_hides_the_cursors_and_stops_the_blink(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("blink-inactive", cx);
    // main.rs watches the editor focus and the window activation; a test window starts inactive.
    workbench.update_in(cx, |workbench, window, cx| workbench.watch_editor_focus(window, cx));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let file = dir.join("a.txt");
    std::fs::write(&file, "text\n").unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(file, true, window, cx));
    for _ in 0..4 {
        cx.executor().advance_clock(std::time::Duration::from_millis(500));
        cx.run_until_parked();
        draw(cx);
    }
    let blinking = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.cursor_blink.borrow().blinking());
    assert!(blinking(cx), "the focused editor blinks");

    let editor = part_renders(&workbench, Part::Editor, cx);
    cx.deactivate_window();
    draw(cx);
    assert!(part_renders(&workbench, Part::Editor, cx) > editor, "the deactivation draws the editor part without its cursors");
    assert!(!blinking(cx), "no blink interval while the window is inactive");
    let editor = part_renders(&workbench, Part::Editor, cx);
    for _ in 0..4 {
        cx.executor().advance_clock(std::time::Duration::from_millis(500));
        cx.run_until_parked();
        draw(cx);
    }
    assert_eq!(part_renders(&workbench, Part::Editor, cx), editor, "the inactive window draws nothing for the cursors");

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    draw(cx);
    assert!(part_renders(&workbench, Part::Editor, cx) > editor, "the activation draws the cursors again");
    assert!(blinking(cx), "the blink starts again");
    assert!(!workbench.read_with(cx, |workbench, _| workbench.cursor_blink.borrow().hidden), "the cursors show first");
    let _ = std::fs::remove_dir_all(dir);
}

/// The pointer onto the Explorer's scrollbar slider, and off it along the track, draws the slider's hover color in the
/// side bar alone: nothing notifies the workbench, and the other parts stay cached, as with a scroll.
#[gpui::test]
fn a_slider_hover_draws_again_only_the_part_it_is_in(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("slider-hover", cx);
    let notified = Rc::new(Cell::new(0));
    let _observer = {
        let notified = notified.clone();
        cx.update(|_, cx| cx.observe(&workbench, move |_, _| notified.set(notified.get() + 1)))
    };
    let bounds = workbench.read_with(cx, |workbench, _| workbench.list_scroller(ListId::Explorer).bounds());
    // Both on the vertical track, which blocks the rows under it: low on it, off the slider at the top, then on the
    // slider, so the rows' hover stays as it is.
    let x = bounds.right() - gpui::px(3.);
    let (track, slider) = (point(x, bounds.top() + bounds.size.height * 0.75), point(x, bounds.top() + gpui::px(4.)));
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(track, None, Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();
    for (to, what) in [(slider, "onto the slider"), (track, "off the slider")] {
        let notifications = notified.get();
        let (side_bar, title_bar, status_bar) = (part_renders(&workbench, Part::SideBar, cx), view_renders(&workbench, CachedPart::TitleBar, cx), view_renders(&workbench, CachedPart::StatusBar, cx));
        cx.simulate_mouse_move(to, None, Modifiers::none());
        cx.run_until_parked();
        draw(cx);
        assert_eq!(notified.get(), notifications, "{what}: the workbench is not notified");
        assert!(part_renders(&workbench, Part::SideBar, cx) > side_bar, "{what}: the side bar draws the slider's hover");
        assert_eq!(view_renders(&workbench, CachedPart::TitleBar, cx), title_bar, "{what}: the title bar is reused");
        assert_eq!(view_renders(&workbench, CachedPart::StatusBar, cx), status_bar, "{what}: the status bar is reused");
    }
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// activityaction.css `.action-item:focus .action-label`: a focused unchecked activity item draws in
/// activityBar.foreground; the focus change draws the cached activity bar again.
#[gpui::test]
fn a_focused_unchecked_activity_item_draws_in_the_activity_bar_foreground(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("activity-focus", cx);
    draw(cx);
    let renders = part_renders(&workbench, Part::ActivityBar, cx);
    let search = "workbench.view.search";
    let (inactive, foreground) = workbench.update_in(cx, |workbench, window, cx| {
        let inactive = workbench.activity_item_foreground("activity", search, window, cx);
        window.focus(&workbench.action_bar_focus("activity", search, cx), cx);
        (inactive, workbench.activity_item_foreground("activity", search, window, cx))
    });
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(inactive, workbench.color("activityBar.inactiveForeground"));
        assert_eq!(foreground, workbench.color("activityBar.foreground"));
    });
    draw(cx);
    assert!(part_renders(&workbench, Part::ActivityBar, cx) > renders, "the focus change draws the activity bar");
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// A file of `lines` lines open in the main part, its editor focused, the panel shown, every part drawn.
fn editing<'a>(name: &str, lines: usize, cx: &'a mut TestAppContext) -> (PathBuf, gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let (dir, workbench, cx) = explorer(name, cx);
    let file = dir.join("edited.txt");
    std::fs::write(&file, "line\n".repeat(lines)).unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.watch_editor_focus(window, cx);
        workbench.set_part_hidden(Part::Panel, false, cx);
        workbench.open_file(file, true, window, cx);
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.editor_focus, cx));
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();
    (dir, workbench, cx)
}

/// The first line of the active editor, with whether its editor has the focus and is read-only, for a key's check.
fn first_line(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> (String, bool, bool) {
    workbench.update_in(cx, |workbench, window, _| {
        (workbench.editors.active().unwrap().document().lines[0].clone(), workbench.editor_focus.is_focused(window), workbench.active_editor_readonly().is_some())
    })
}

fn command(workbench: &gpui::Entity<Workbench>, id: &str, args: Vec<serde_json::Value>, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(id, args, window, cx)));
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();
}

fn type_text(workbench: &gpui::Entity<Workbench>, text: &str, cx: &mut VisualTestContext) {
    command(workbench, "type", vec![serde_json::json!({ "text": text })], cx);
}

const PARTS: [CachedPart; 7] = [
    CachedPart::TitleBar,
    CachedPart::Grid(Part::ActivityBar),
    CachedPart::Grid(Part::SideBar),
    CachedPart::Grid(Part::Editor),
    CachedPart::Grid(Part::Panel),
    CachedPart::StatusBar,
    CachedPart::Grid(Part::AuxiliaryBar),
];

/// The parts that drew again while `change` ran, of those drawn before it.
fn parts_drawn_by(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, change: impl FnOnce(&mut VisualTestContext)) -> Vec<CachedPart> {
    let renders = |cx: &mut VisualTestContext| -> Vec<Option<usize>> {
        workbench.read_with(cx, |workbench, cx| PARTS.iter().map(|part| workbench.part_view_entity(*part).map(|view| view.read(cx).renders)).collect())
    };
    let before = renders(cx);
    change(cx);
    let after = renders(cx);
    PARTS.iter().zip(before.iter().zip(&after)).filter(|(_, (before, after))| before.is_some() && before != after).map(|(part, _)| *part).collect()
}

fn assert_retained(what: &str, cx: &mut VisualTestContext) {
    assert_eq!(cx.update(|window, cx| window.retained_frame_difference(cx)), None, "{what}: the parts drawn equal a full redraw");
}

/// GPUI_RETENTION_CHECK=1 draws every settled frame again from scratch to compare it, which renders every part view and
/// so changes the counts `parts_drawn_by` reads. The tests that count skip under it; each compares its own frame
/// with a full redraw in `assert_retained`.
fn under_the_retention_check() -> bool {
    std::env::var("GPUI_RETENTION_CHECK").is_ok_and(|value| value == "1")
}

/// editorStatus.ts follows `onDidChangeModelContent` and the code editor its own model: a key typed into an edited
/// file draws the editor part and the status bar again, and leaves the title bar, the activity bar, the side bar
/// and the panel as they drew.
#[gpui::test]
fn typing_draws_the_editor_part_and_the_status_bar_alone(cx: &mut TestAppContext) {
    if under_the_retention_check() {
        return;
    }
    let (dir, workbench, cx) = editing("typing", 20, cx);
    // The first key makes the file dirty, which the Explorer's badge and the title show.
    type_text(&workbench, "a", cx);
    let drawn = parts_drawn_by(&workbench, cx, |cx| type_text(&workbench, "b", cx));
    assert_eq!(first_line(&workbench, cx), ("abline".to_string(), true, false), "(first line, focused, read-only)");
    assert_eq!(drawn, vec![CachedPart::Grid(Part::Editor), CachedPart::StatusBar]);
    assert_retained("typing", cx);
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// codeEditorWidget.ts `onDidChangeCursorPosition`: a caret move draws the editor part and the status bar's
/// position again, nothing else.
#[gpui::test]
fn a_caret_move_draws_the_editor_part_and_the_status_bar_alone(cx: &mut TestAppContext) {
    if under_the_retention_check() {
        return;
    }
    let (dir, workbench, cx) = editing("caret", 20, cx);
    let drawn = parts_drawn_by(&workbench, cx, |cx| command(&workbench, "cursorRight", vec![], cx));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selection().head.column), 1);
    assert_eq!(drawn, vec![CachedPart::Grid(Part::Editor), CachedPart::StatusBar]);
    assert_retained("caret", cx);
    let _ = std::fs::remove_dir_all(dir);
}

/// dirtyFilesIndicator.ts: the key that makes a file dirty changes the Explorer's badge in the activity bar and
/// the file's row in Open Editors, so every part draws again.
#[gpui::test]
fn the_key_that_makes_a_file_dirty_draws_every_part(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = editing("dirty", 20, cx);
    let drawn = parts_drawn_by(&workbench, cx, |cx| type_text(&workbench, "a", cx));
    assert_eq!(first_line(&workbench, cx), ("aline".to_string(), true, false), "(first line, focused, read-only)");
    assert!(drawn.contains(&CachedPart::Grid(Part::ActivityBar)), "the badge draws: {drawn:?}");
    assert!(drawn.contains(&CachedPart::Grid(Part::SideBar)), "Open Editors draws: {drawn:?}");
    assert_retained("first key", cx);
    let _ = std::fs::remove_dir_all(dir);
}

/// untitledTextEditorModel.ts `onDidChangeName`: a key on an untitled editor's first line renames it, which the
/// window title in the title bar shows.
#[gpui::test]
fn a_key_that_renames_an_untitled_editor_draws_the_title_bar(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = editing("untitled", 1, cx);
    command(&workbench, "workbench.action.files.newUntitledFile", vec![], cx);
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.editor_focus, cx));
    type_text(&workbench, "a", cx);
    let title = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.window_title());
    let before = title(cx);
    let drawn = parts_drawn_by(&workbench, cx, |cx| type_text(&workbench, "b", cx));
    assert_ne!(title(cx), before, "the name follows the first line");
    assert!(drawn.contains(&CachedPart::TitleBar), "the title draws: {drawn:?}");
    assert_retained("untitled name", cx);
    let _ = std::fs::remove_dir_all(dir);
}

/// commandCenterControl.ts: the caret's jump that gives the history an entry to go back to enables Go Back in the
/// title bar's command center.
#[gpui::test]
fn a_caret_jump_that_enables_go_back_draws_the_title_bar(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = editing("go-back", 200, cx);
    let can_go_back = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.can_navigate(true));
    assert!(!can_go_back(cx));
    let drawn = parts_drawn_by(&workbench, cx, |cx| command(&workbench, "cursorBottom", vec![], cx));
    assert!(can_go_back(cx), "the jump leaves an entry to go back to");
    assert!(drawn.contains(&CachedPart::TitleBar), "Go Back draws: {drawn:?}");
    // The jump scrolled: the editor's scrollbars fade out before the frame settles (scrollableElement.ts).
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    draw(cx);
    workbench.read_with(cx, |workbench, cx| {
        let now = cx.background_executor().now();
        assert!(!workbench.minimap.in_transition(now));
        assert!(!workbench.scrollbars.in_transition(now));
    });
    assert_retained("go back", cx);
    let _ = std::fs::remove_dir_all(dir);
}

/// mainThreadEditor.ts: an extension's `setSelections`, `setDecorations`, `edit`, `insertSnippet` and `setOptions` of
/// the active editor (Claude Code follows its diffs with them, git its blame) change what the editor part and the
/// status bar show, as a key does, and leave the title bar, the activity bar, the side bar and the panel as they drew.
#[gpui::test]
fn an_extension_s_editor_calls_draw_the_editor_part_and_the_status_bar_alone(cx: &mut TestAppContext) {
    use serde_json::{Value, json};
    if under_the_retention_check() {
        return;
    }
    let (dir, workbench, cx) = editing("host-editor", 20, cx);
    // The first key makes the file dirty, which the Explorer's badge and the title show.
    type_text(&workbench, "a", cx);
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| {
        let answer = workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", method, &args, window, cx));
        assert!(answer.is_ok(), "{method}: {answer:?}");
        cx.run_until_parked();
        draw(cx);
        cx.run_until_parked();
    };
    request("$registerTextEditorDecorationType", vec![json!("ext"), json!("TextEditorDecorationType1"), json!({ "backgroundColor": "#ff000033" })], cx);
    // A caret, not a selection: a selection's shape shows in the other parts' toolbars (`EditorChrome`).
    let selections = json!([{ "selectionStartLineNumber": 2, "selectionStartColumn": 3, "positionLineNumber": 2, "positionColumn": 3 }]);
    let selected = parts_drawn_by(&workbench, cx, |cx| request("$trySetSelections", vec![json!(id), selections], cx));
    assert_retained("setSelections", cx);
    let decorated = parts_drawn_by(&workbench, cx, |cx| request("$trySetDecorationsFast", vec![json!(id), json!("TextEditorDecorationType1"), json!([3, 1, 3, 4])], cx));
    assert_retained("setDecorations", cx);
    let version = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().text_model().version_id);
    let edit = json!([{ "range": { "startLineNumber": 4, "startColumn": 1, "endLineNumber": 4, "endColumn": 1 }, "text": "x", "forceMoveMarkers": false }]);
    let options = json!({ "undoStopBefore": true, "undoStopAfter": true });
    let edited = parts_drawn_by(&workbench, cx, |cx| request("$tryApplyEdits", vec![json!(id), json!(version), edit, options], cx));
    assert_retained("edit", cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines[3].clone()), "xline", "the edit applied");
    let version = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().text_model().version_id);
    let range = json!([{ "startLineNumber": 5, "startColumn": 1, "endLineNumber": 5, "endColumn": 1 }]);
    let snippet = parts_drawn_by(&workbench, cx, |cx| request("$tryInsertSnippet", vec![json!(id), json!(version), json!("y"), range, json!({ "undoStopBefore": true, "undoStopAfter": true })], cx));
    assert_retained("insertSnippet", cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines[4].clone()), "yline", "the snippet inserted");
    // The status bar shows the indentation, the editor the line numbers.
    let options = parts_drawn_by(&workbench, cx, |cx| request("$trySetOptions", vec![json!(id), json!({ "tabSize": 7, "lineNumbers": 2 })], cx));
    assert_retained("setOptions", cx);

    let editor_parts = vec![CachedPart::Grid(Part::Editor), CachedPart::StatusBar];
    assert_eq!(
        [selected, decorated, edited, snippet, options],
        [editor_parts.clone(), editor_parts.clone(), editor_parts.clone(), editor_parts.clone(), editor_parts],
        "[setSelections, setDecorations, edit, insertSnippet, setOptions]"
    );
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(dir);
}

/// codeEditorWidget.ts lays a wider line out inside the editor: the line that grows past the editor's width moves
/// its horizontal scrollbar, which the editor part draws, and leaves the other parts as they drew.
#[gpui::test]
fn a_line_typed_past_the_editor_width_draws_the_editor_part_and_the_status_bar_alone(cx: &mut TestAppContext) {
    if under_the_retention_check() {
        return;
    }
    let (dir, workbench, cx) = editing("wide", 20, cx);
    type_text(&workbench, "a", cx);
    let wide = "w".repeat(400);
    let drawn = parts_drawn_by(&workbench, cx, |cx| type_text(&workbench, &wide, cx));
    assert_eq!(first_line(&workbench, cx).0.len(), 405, "the line grew");
    assert_eq!(drawn, vec![CachedPart::Grid(Part::Editor), CachedPart::StatusBar]);
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    draw(cx);
    assert_retained("wide line", cx);
    let _ = std::fs::remove_dir_all(dir);
}

/// terminalInstance.ts writes a shell's output into its own xterm: plain output draws the panel that shows the
/// terminal, nothing else.
#[gpui::test]
fn terminal_output_draws_the_panel_alone(cx: &mut TestAppContext) {
    if under_the_retention_check() {
        return;
    }
    let (dir, workbench, cx) = editing("terminal", 20, cx);
    let id = workbench.update_in(cx, |workbench, window, cx| {
        let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
        workbench.add_terminal(launch, None, window, cx)
    });
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();
    let output = |text: &'static str, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| _ = workbench.terminal_data(id, text.as_bytes(), window, cx));
        cx.run_until_parked();
        draw(cx);
        cx.run_until_parked();
    };
    output("first\r\n", cx);
    let drawn = parts_drawn_by(&workbench, cx, |cx| output("second\r\n", cx));
    assert_eq!(drawn, vec![CachedPart::Grid(Part::Panel)]);
    assert_retained("terminal output", cx);
    let _ = std::fs::remove_dir_all(dir);
}

/// commandDetectionCapability.ts `onCommandExecuted` and the execution's data events: the output of a running
/// command (after OSC 633;C) goes to the host as the execution's data and draws the panel alone; the command's start
/// and finish are what decorate the terminal and draw every part.
#[gpui::test]
fn a_running_command_s_output_draws_the_panel_alone(cx: &mut TestAppContext) {
    if under_the_retention_check() {
        return;
    }
    let (dir, workbench, cx) = editing("terminal-command", 20, cx);
    let id = workbench.update_in(cx, |workbench, window, cx| {
        let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
        workbench.add_terminal(launch, None, window, cx)
    });
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();
    let output = |text: &'static str, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| _ = workbench.terminal_data(id, text.as_bytes(), window, cx));
        cx.run_until_parked();
        draw(cx);
        cx.run_until_parked();
    };
    output("\x1b]633;A\x07$ \x1b]633;B\x07loop\r\n\x1b]633;E;loop\x07\x1b]633;C\x07first\r\n", cx);
    let drawn = parts_drawn_by(&workbench, cx, |cx| output("second\r\n", cx));
    assert_eq!(drawn, vec![CachedPart::Grid(Part::Panel)]);
    assert_retained("command output", cx);
    let _ = std::fs::remove_dir_all(dir);
}

/// The leading actions, navigation and overflow of the title bar share one context.
#[gpui::test]
fn a_workbench_render_builds_the_key_context_once_for_the_title_bar(cx: &mut TestAppContext) {
    use super::super::keyboard::KEY_CONTEXT_BUILDS;
    let (dir, workbench, cx) = explorer("key-context-builds", cx);
    workbench.update_in(cx, |workbench, window, cx| {
        KEY_CONTEXT_BUILDS.with(|builds| builds.set(0));
        drop(workbench.title_bar(1200., window, None, cx));
        assert_eq!(KEY_CONTEXT_BUILDS.with(Cell::get), 1);
    });
    let _ = std::fs::remove_dir_all(dir);
}
