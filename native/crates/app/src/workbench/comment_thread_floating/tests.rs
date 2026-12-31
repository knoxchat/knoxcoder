use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};
use serde_json::{Value, json};

use super::*;
use crate::editor::VERTICAL_SCROLLBAR_WIDTH;
use crate::workbench::goto_symbol::tests::open;

fn floating(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Option<(Option<Layout>, f32, f32, f32)> {
    floating_in(workbench, None, cx)
}

/// The first floating widget, of editor `model_id` when given.
fn floating_in(workbench: &gpui::Entity<Workbench>, model_id: Option<u32>, cx: &mut VisualTestContext) -> Option<(Option<Layout>, f32, f32, f32)> {
    workbench.read_with(cx, |workbench, _| {
        workbench.comments.widgets.iter().filter(|widget| model_id.is_none_or(|id| widget.model_id == id)).find_map(|widget| match &widget.place {
            Place::Floating(floating) => Some((floating.layout, floating.top, floating.width, floating.height)),
            Place::Zone(_) => None,
        })
    })
}

fn set_style(workbench: &gpui::Entity<Workbench>, style: &str, cx: &mut VisualTestContext) {
    workbench.update(cx, |workbench, _| {
        workbench.settings.lock().unwrap().update_value_derived("comments.thread.experimental.style", Some(&json!(style))).unwrap();
        workbench.sync_comment_widgets();
    });
}

/// With the floating style an expanded thread gets a widget instead of a zone, centered on its code at the right;
/// a title drag makes the place the user's, which the thread gets back after a collapse, and the inline style
/// brings the zone back.
#[gpui::test]
fn a_floating_thread_is_placed_by_its_code_and_keeps_where_the_user_moved_it(cx: &mut TestAppContext) {
    let text: String = (1..=60).map(|line| format!("line {line}\n")).collect();
    let (workbench, cx, _, dir) = open(cx, "comment-thread-floating", &text);
    let resource = exthost::scan::file_uri(&dir.join("a.txt"));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_comments_request(method, &args, window, cx)));
    };
    set_style(&workbench, "floating", cx);
    request("$registerCommentController", vec![json!(1), json!("review"), json!("Review"), json!("test.ext")], cx);
    let range = json!({ "startLineNumber": 20, "startColumn": 1, "endLineNumber": 20, "endColumn": 8 });
    request("$createCommentThread", vec![json!(1), json!(7), json!("t"), resource.clone(), range, json!([]), json!({ "value": "test.ext" }), json!(false)], cx);
    let comment = json!({ "uniqueIdInThread": 1, "body": "Looks good", "userName": "Ann" });
    request("$updateCommentThread", vec![json!(1), json!(7), json!("t"), resource.clone(), json!({ "comments": [comment], "collapseState": 1 })], cx);
    cx.run_until_parked();

    let zones = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().view_zones.len());
    assert_eq!(zones, 0);
    // The expanded thread's range is highlighted on its line only, once more while the pointer is over the widget.
    let highlights = |line: usize, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, _| workbench.comment_range_highlights(workbench.editors.active().unwrap(), line, 7., window).len());
    assert_eq!((highlights(18, cx), highlights(19, cx), highlights(20, cx)), (0, 1, 0));
    workbench.update(cx, |workbench, _| workbench.comments.hovered = Some((1, 7)));
    assert_eq!(highlights(19, cx), 2);
    workbench.update(cx, |workbench, _| workbench.comments.hovered = None);
    let (layout, top, width, height) = floating(&workbench, cx).expect("a floating widget");
    let layout = layout.expect("placed at the first render");
    let (line_height, viewport_width) = workbench.read_with(cx, |workbench, _| (workbench.editors.viewport.line_height, workbench.editors.viewport.width));
    // Line 20's code is short, so the widget is centered on it after the lines next to it, and sized to its content.
    assert!(!layout.is_chosen_by_user && layout.offset_top.is_none(), "{layout:?}");
    assert_eq!(top, centered_top(19. * line_height, 20. * line_height, height));
    assert!(width >= 240. && layout.left + width <= viewport_width - VERTICAL_SCROLLBAR_WIDTH, "{layout:?} {width}");

    let head = cx.debug_bounds("comment-thread-floating-head").expect("the title is drawn");
    let grab = head.center();
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(grab + point(px(-10.), px(20.)), MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(grab + point(px(-20.), px(40.)), MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(grab + point(px(-20.), px(40.)), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let (moved, moved_top, ..) = floating(&workbench, cx).unwrap();
    let moved = moved.unwrap();
    assert!(moved.is_chosen_by_user);
    assert_eq!((moved.left, moved_top), (layout.left - 20., top + 40.));

    workbench.update(cx, |workbench, cx| workbench.toggle_comment_thread(1, 7, cx));
    assert!(floating(&workbench, cx).is_none());
    workbench.update(cx, |workbench, cx| workbench.toggle_comment_thread(1, 7, cx));
    cx.run_until_parked();
    assert_eq!(floating(&workbench, cx).unwrap().0, Some(moved));

    // The widget grows down by as much as its reply's editor.
    workbench.update_in(cx, |workbench, window, cx| workbench.expand_comment_reply(1, 7, window, cx));
    cx.run_until_parked();
    let forms = workbench.read_with(cx, |workbench, _| workbench.comments.forms.len());
    let (_, replying_top, _, replying_height) = floating(&workbench, cx).unwrap();
    assert_eq!(forms, 1);
    assert!(replying_height > height && replying_top == moved_top, "{replying_height} {height}");

    // An empty reply goes back to its button when the focus leaves it, here for the text editor.
    workbench.update_in(cx, |workbench, window, cx| workbench.watch_comment_reply_blur(window, cx));
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        let text_editor = workbench.editors.pane_editor().unwrap().model_id;
        workbench.focus_code_editor(text_editor, window, cx);
    });
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.comments.forms.is_empty()));

    set_style(&workbench, "inline", cx);
    let zones = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().view_zones.len());
    assert_eq!((zones, floating(&workbench, cx).is_none()), (1, true));
}

/// Once the user resized a widget, the widgets placed after that start out at the width chosen (#350411); clicking an
/// edge without dragging it chooses nothing.
#[gpui::test]
fn a_thread_shown_after_a_resize_starts_out_at_the_size_the_user_chose(cx: &mut TestAppContext) {
    let text: String = (1..=60).map(|line| format!("line {line}\n")).collect();
    let (workbench, cx, _, dir) = open(cx, "comment-thread-floating-size", &text);
    let resource = exthost::scan::file_uri(&dir.join("a.txt"));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_comments_request(method, &args, window, cx)));
    };
    let width_of = |thread: u64, cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            workbench.comments.widgets.iter().filter(|widget| widget.thread == thread).find_map(|widget| match &widget.place {
                Place::Floating(floating) => Some(floating.width),
                Place::Zone(_) => None,
            })
        })
    };
    set_style(&workbench, "floating", cx);
    request("$registerCommentController", vec![json!(1), json!("review"), json!("Review"), json!("test.ext")], cx);
    for (thread, line, collapse_state) in [(7, 20, 1), (8, 40, 0)] {
        let range = json!({ "startLineNumber": line, "startColumn": 1, "endLineNumber": line, "endColumn": 8 });
        request("$createCommentThread", vec![json!(1), json!(thread), json!(format!("t{thread}")), resource.clone(), range, json!([]), json!({ "value": "test.ext" }), json!(false)], cx);
        // Wider than the widget: a short comment's widget stays as narrow as its content (`getDefaultWidth`).
        let comment = json!({ "uniqueIdInThread": 1, "body": "Looks good, though this line wants a longer name than it has. ".repeat(4), "userName": "Ann" });
        request("$updateCommentThread", vec![json!(1), json!(thread), json!(format!("t{thread}")), resource.clone(), json!({ "comments": [comment], "collapseState": collapse_state })], cx);
    }
    cx.run_until_parked();
    let width = width_of(7, cx).expect("thread 7 floats");

    // The west edge: the widget sits at the editor's right, where the east edge has no room to grow.
    let west = cx.debug_bounds("comment-thread-floating-sash-3").expect("the west sash is drawn").center();
    cx.simulate_mouse_down(west, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(west, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.comments.floating.chosen_size), ChosenSize::default(), "a click chooses no size");

    cx.simulate_mouse_down(west, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(west - point(px(60.), px(0.)), MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(west - point(px(60.), px(0.)), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(width_of(7, cx), Some(width + 60.));

    workbench.update(cx, |workbench, cx| workbench.toggle_comment_thread(1, 8, cx));
    cx.run_until_parked();
    assert_eq!(width_of(8, cx), Some(width + 60.));
}
/// commentsController.ts runs in a diff's original editor too: its floating widget is placed by its code there, as
/// the original side lays it out, and moved by its title.
#[gpui::test]
fn a_floating_thread_shows_on_a_diffs_original_side(cx: &mut TestAppContext) {
    let text: String = (1..=60).map(|line| format!("line {line}\n")).collect();
    let (workbench, cx, _, dir) = open(cx, "comment-thread-floating-original", &text);
    std::fs::write(dir.join("b.txt"), text.replace("line 20\n", "line twenty\n")).unwrap();
    let uri = |name: &str| exthost::scan::file_uri(&dir.join(name));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![uri("a.txt"), uri("b.txt")], window, cx)));
    cx.run_until_parked();
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_comments_request(method, &args, window, cx)));
    };
    set_style(&workbench, "floating", cx);
    request("$registerCommentController", vec![json!(1), json!("review"), json!("Review"), json!("test.ext")], cx);
    let range = json!({ "startLineNumber": 30, "startColumn": 1, "endLineNumber": 30, "endColumn": 8 });
    request("$createCommentThread", vec![json!(1), json!(7), json!("t"), uri("a.txt"), range, json!([]), json!({ "value": "test.ext" }), json!(false)], cx);
    let comment = json!({ "uniqueIdInThread": 1, "body": "Looks good", "userName": "Ann" });
    request("$updateCommentThread", vec![json!(1), json!(7), json!("t"), uri("a.txt"), json!({ "comments": [comment], "collapseState": 1 })], cx);
    cx.run_until_parked();

    let (original, line_height) = workbench.read_with(cx, |workbench, _| (workbench.editors.active_diff().unwrap().original_editor.as_ref().unwrap().model_id, workbench.editors.viewport.line_height));
    let (layout, top, _, height) = floating_in(&workbench, Some(original), cx).expect("a floating widget");
    let layout = layout.expect("placed at the first render");
    assert!(layout.offset_top.is_none(), "{layout:?}");
    assert_eq!(top, centered_top(29. * line_height, 30. * line_height, height));

    let grab = cx.debug_bounds("comment-thread-floating-head").expect("the title is drawn").center();
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(grab + point(px(-10.), px(30.)), MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(grab + point(px(-10.), px(30.)), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let (moved, moved_top, ..) = floating_in(&workbench, Some(original), cx).unwrap();
    let moved = moved.unwrap();
    assert!(moved.is_chosen_by_user);
    assert_eq!((moved.left, moved_top), (layout.left - 10., top + 30.));
    std::fs::remove_dir_all(dir).unwrap();
}

/// In the multi diff editor a file side's editor is as tall as its content: its floating widget is placed by its code
/// as the file lays it out, moved by its title, and the editor grows below its last line for the widget
/// (commentThreadFloatingWidgetRoom.ts) until the widget goes.
#[gpui::test]
fn a_multi_diff_file_makes_room_for_its_floating_thread(cx: &mut TestAppContext) {
    let text: String = (1..=60).map(|line| format!("line {line}\n")).collect();
    let (workbench, cx, _, dir) = open(cx, "comment-thread-floating-multi", &text);
    workbench.update(cx, |workbench, _| workbench.pin_editor_font());
    std::fs::write(dir.join("b.txt"), text.replace("line 20\n", "line twenty\n")).unwrap();
    let uri = |name: &str| exthost::scan::file_uri(&dir.join(name));
    let options = json!({ "multiDiffSourceUri": { "scheme": "scm-history-item", "path": "/repo/1..2" }, "title": "Changes", "resources": [{ "originalUri": uri("a.txt"), "modifiedUri": uri("b.txt") }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_comments_request(method, &args, window, cx)));
    };
    set_style(&workbench, "floating", cx);
    request("$registerCommentController", vec![json!(1), json!("review"), json!("Review"), json!("test.ext")], cx);
    let range = json!({ "startLineNumber": 22, "startColumn": 1, "endLineNumber": 22, "endColumn": 8 });
    request("$createCommentThread", vec![json!(1), json!(7), json!("t"), uri("b.txt"), range, json!([]), json!({ "value": "test.ext" }), json!(false)], cx);
    let comment = json!({ "uniqueIdInThread": 1, "body": "Looks good", "userName": "Ann" });
    request("$updateCommentThread", vec![json!(1), json!(7), json!("t"), uri("b.txt"), json!({ "comments": [comment], "collapseState": 1 })], cx);
    cx.run_until_parked();

    let modified = workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files[0].modified_editor.as_ref().unwrap().model_id);
    let line_height = crate::editor::LINE_HEIGHT;
    // Lines 1-16 and 24-60 hide behind the cards variant's 40px disclosure placeholders; line 22 is the sixth row.
    let placeholder = crate::multi_diff_editor::Variant::CARDS.placeholder_height;
    let (code_top, content_bottom) = (placeholder + 5. * line_height, placeholder + 7. * line_height);
    let (layout, top, _, height) = floating_in(&workbench, Some(modified), cx).expect("a floating widget");
    assert!(layout.expect("placed at the first render").offset_top.is_none());
    assert_eq!(top, centered_top(code_top, code_top + line_height, height));
    let room = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active_multi_diff().unwrap().files[0].room);
    let expected = (top + height + EDGE_MARGIN - content_bottom).ceil();
    assert!(expected > 0.);
    assert_eq!(room(cx), (0., expected));

    let grab = cx.debug_bounds("comment-thread-floating-head").expect("the title is drawn").center();
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(grab + point(px(-10.), px(30.)), MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(grab + point(px(-10.), px(30.)), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let (moved, moved_top, ..) = floating_in(&workbench, Some(modified), cx).unwrap();
    assert!(moved.unwrap().is_chosen_by_user);
    assert_eq!(moved_top, top + 30.);
    assert_eq!(room(cx), (0., expected + 30.));

    workbench.update(cx, |workbench, cx| workbench.toggle_comment_thread(1, 7, cx));
    cx.run_until_parked();
    assert_eq!(room(cx), (0., 0.));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The widget of a thread on line 20, expanded with one comment of `body`.
fn show_thread_on_line_20(workbench: &gpui::Entity<Workbench>, resource: &Value, body: &str, cx: &mut VisualTestContext) {
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_comments_request(method, &args, window, cx)));
    };
    set_style(workbench, "floating", cx);
    request("$registerCommentController", vec![json!(1), json!("review"), json!("Review"), json!("test.ext")], cx);
    let range = json!({ "startLineNumber": 20, "startColumn": 1, "endLineNumber": 20, "endColumn": 8 });
    request("$createCommentThread", vec![json!(1), json!(7), json!("t"), resource.clone(), range, json!([]), json!({ "value": "test.ext" }), json!(false)], cx);
    let comment = json!({ "uniqueIdInThread": 1, "body": body, "userName": "Ann" });
    request("$updateCommentThread", vec![json!(1), json!(7), json!("t"), resource.clone(), json!({ "comments": [comment], "collapseState": 1 })], cx);
    cx.run_until_parked();
}

fn docked(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> (bool, Option<u32>) {
    workbench.read_with(cx, |workbench, _| {
        workbench.comments.widgets.iter().find_map(|widget| match &widget.place {
            Place::Floating(floating) => Some((floating.docked, floating.dock_zone)),
            Place::Zone(_) => None,
        })
    }).expect("a floating widget")
}

/// commentThreadFloatingWidget.test.ts (#350534): a floating thread with comments and no label is titled
/// "Discussion", and its head has 4px above and below its row.
#[gpui::test]
fn a_floating_thread_without_a_label_is_titled_discussion(cx: &mut TestAppContext) {
    let text: String = (1..=60).map(|line| format!("line {line}\n")).collect();
    let (workbench, cx, _, dir) = open(cx, "comment-thread-floating-title", &text);
    show_thread_on_line_20(&workbench, &exthost::scan::file_uri(&dir.join("a.txt")), "Looks good", cx);

    let (floating_title, zone_title, line_height) = workbench.read_with(cx, |workbench, _| {
        let thread = workbench.comment_thread(1, 7).unwrap();
        (comment_thread_label(thread, true), comment_thread_label(thread, false), workbench.editors.viewport.line_height)
    });
    assert_eq!((floating_title.as_str(), zone_title.as_str()), ("Discussion", ""));
    let head = cx.debug_bounds("comment-thread-floating-head").unwrap();
    assert_eq!(head.size.height, px((line_height * 1.2).ceil() + 8.));

    // Grabbing the title focuses the thread's comments.
    cx.simulate_mouse_down(head.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(head.center(), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let focused = workbench.update_in(cx, |workbench, window, _| (workbench.comments.focused_thread, workbench.comments.thread_focus.is_focused(window)));
    assert_eq!(focused, (Some((1, 7, None)), true));
    std::fs::remove_dir_all(dir).unwrap();
}

/// commentThreadHeader.ts (#350534): a floating thread's title shows its whole text in a hover only while it is cut off.
#[gpui::test]
fn a_cut_off_floating_title_shows_its_whole_text_in_a_hover(cx: &mut TestAppContext) {
    let text: String = (1..=60).map(|line| format!("line {line}\n")).collect();
    let (workbench, cx, _, dir) = open(cx, "comment-thread-floating-title-hover", &text);
    let resource = exthost::scan::file_uri(&dir.join("a.txt"));
    show_thread_on_line_20(&workbench, &resource, "Looks good", cx);
    let hover = |label: &str, cx: &mut VisualTestContext| {
        let comment = json!({ "uniqueIdInThread": 1, "body": "Looks good", "userName": "Ann" });
        let args = vec![json!(1), json!(7), json!("t"), resource.clone(), json!({ "comments": [comment], "collapseState": 1, "label": label })];
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_comments_request("$updateCommentThread", &args, window, cx)));
        cx.run_until_parked();
        let title = cx.debug_bounds("comment-thread-title").expect("the floating head shows its title");
        cx.simulate_mouse_move(point(title.left() + px(4.), title.center().y), None, Modifiers::none());
        cx.executor().advance_clock(std::time::Duration::from_millis(1500));
        cx.run_until_parked();
        let shown = workbench.read_with(cx, |workbench, _| workbench.hovers.shown_text().map(str::to_owned));
        cx.simulate_mouse_move(point(px(0.), px(0.)), None, Modifiers::none());
        cx.executor().advance_clock(std::time::Duration::from_millis(1500));
        cx.run_until_parked();
        shown
    };
    let long = "A very long comment thread title that must not cover the actions of the thread at all, however wide it is";
    assert_eq!(hover(long, cx).as_deref(), Some(long));
    assert_eq!(hover("Review", cx), None);
    std::fs::remove_dir_all(dir).unwrap();
}

/// In an editor too narrow to leave 20 columns of code beside a widget, the widget docks right below its code, in a
/// view zone that moves the lines below it down, as wide as the code area; only its height changes, kept apart from
/// its floating size, and it floats again once the editor is wide enough (#349490).
#[gpui::test]
fn a_floating_thread_docks_below_its_code_in_a_narrow_editor(cx: &mut TestAppContext) {
    let text: String = (1..=60).map(|line| format!("line {line}\n")).collect();
    let (workbench, cx, _, dir) = open(cx, "comment-thread-floating-docked", &text);
    cx.simulate_resize(gpui::size(px(800.), px(800.)));
    show_thread_on_line_20(&workbench, &exthost::scan::file_uri(&dir.join("a.txt")), "Looks good", cx);

    let (is_docked, zone) = docked(&workbench, cx);
    let (layout, top, width, height) = floating(&workbench, cx).unwrap();
    let (viewport, zone_height, line_21_top) = workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        let viewport = workbench.pane_editor_viewport();
        (viewport, editor.view_zone(zone.unwrap()).unwrap().height, editor.line_top(20, viewport))
    });
    let line_height = viewport.line_height;
    assert!(is_docked && zone.is_some());
    assert!(!layout.unwrap().is_chosen_by_user);
    assert_eq!(top, 20. * line_height + EDGE_MARGIN);
    assert_eq!(width, viewport.width - VERTICAL_SCROLLBAR_WIDTH - 2. * EDGE_MARGIN);
    assert_eq!(zone_height, height.ceil() + 2. * EDGE_MARGIN);
    assert_eq!(line_21_top, 20. * line_height + zone_height);

    // The south edge resizes the space too, a whole line at a time while the edge is dragged.
    assert!(cx.debug_bounds("comment-thread-floating-sash-3").is_none(), "only the south sash");
    let south = cx.debug_bounds("comment-thread-floating-sash-2").expect("the south sash is drawn").center();
    cx.simulate_mouse_down(south, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(south - point(px(0.), px(10.)), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let dragged_zone = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().view_zone(zone.unwrap()).unwrap().height);
    assert_eq!(dragged_zone % line_height, 0., "{dragged_zone}");
    cx.simulate_mouse_up(south - point(px(0.), px(10.)), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let (resized, _, _, resized_height) = floating(&workbench, cx).unwrap();
    let resized = resized.unwrap();
    assert_eq!((resized.docked_height, resized.height, resized.is_chosen_by_user), (Some(height - 10.), None, false));
    assert_eq!(resized_height, height - 10.);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.comments.floating.chosen_size), ChosenSize { docked_height: Some(height - 10.), ..ChosenSize::default() });

    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    cx.run_until_parked();
    let (is_docked, zone) = docked(&workbench, cx);
    let zones = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().view_zones.len());
    let (layout, top, _, floating_height) = floating(&workbench, cx).unwrap();
    assert_eq!((is_docked, zone, zones), (false, None, 0));
    assert_eq!(layout.unwrap().docked_height, Some(height - 10.));
    assert_eq!(top, centered_top(19. * line_height, 20. * line_height, floating_height));
    std::fs::remove_dir_all(dir).unwrap();
}

/// FloatingWidgetDockZone: the space goes right below the code, before the other zones after it and after the zones of
/// the widgets docked there before; while resizing it changes a whole line at a time.
#[gpui::test]
fn a_dock_zone_goes_below_the_code_before_the_other_zones_there(cx: &mut TestAppContext) {
    let (workbench, cx, _, dir) = open(cx, "comment-thread-floating-dock-zone", "one\ntwo\nthree\nfour\n");
    workbench.update(cx, |workbench, _| {
        let viewport = workbench.editors.viewport;
        let l = viewport.line_height;
        let editor = workbench.editors.active_mut().unwrap();
        let after_two = Some(Position::new(1, 0));
        editor.add_view_zone(after_two, 30.);
        let mut zone = None;
        let mut states = Vec::new();
        for wanted in [Some((after_two, 50.)), Some((after_two, 80.)), None] {
            show_dock_zone(editor, &mut zone, wanted, false, l);
            states.push((zone.and_then(|id| editor.view_zone_top(id, viewport)), editor.line_top(2, viewport)));
        }
        assert_eq!(states, [(Some(2. * l), 2. * l + 80.), (Some(2. * l), 2. * l + 110.), (None, 2. * l + 30.)]);

        let (mut first, mut second) = (None, None);
        show_dock_zone(editor, &mut first, Some((after_two, 50.)), false, l);
        show_dock_zone(editor, &mut second, Some((after_two, 60.)), false, l);
        assert_eq!((editor.view_zone_top(first.unwrap(), viewport), editor.view_zone_top(second.unwrap(), viewport)), (Some(2. * l), Some(2. * l + 50.)));
        show_dock_zone(editor, &mut first, None, false, l);
        show_dock_zone(editor, &mut second, None, false, l);

        let mut zone = None;
        let mut changes = Vec::new();
        for (height, whole_lines) in [(2.5 * l, true), (2.75 * l, true), (3.05 * l, true), (2.75 * l, false)] {
            changes.push(show_dock_zone(editor, &mut zone, Some((after_two, height)), whole_lines, l));
        }
        assert_eq!(changes, [true, false, true, true]);
        assert_eq!(editor.view_zone(zone.unwrap()).unwrap().height, 2.75 * l);
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// commentNode.test.ts (#350780): a floating thread scrolls its comments, so a comment shows its body in full; one
/// taller than 20em gets a toggle that collapses it to its first 4 lines and expands it again, and a collapsed comment
/// that becomes short is expanded. A short comment has no toggle.
#[gpui::test]
fn a_long_floating_comment_shows_in_full_with_a_toggle_that_collapses_it(cx: &mut TestAppContext) {
    let text: String = (1..=60).map(|line| format!("line {line}\n")).collect();
    let (workbench, cx, _, dir) = open(cx, "comment-thread-floating-long", &text);
    let resource = exthost::scan::file_uri(&dir.join("a.txt"));
    cx.simulate_resize(gpui::size(px(1400.), px(1400.)));
    show_thread_on_line_20(&workbench, &resource, &"A line of a long comment\n".repeat(30), cx);
    let comments_height = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            workbench.comments.widgets.iter().find_map(|widget| match &widget.place {
                Place::Floating(floating) => Some((floating.comments_height, floating.long_bodies.clone())),
                Place::Zone(_) => None,
            })
        }).expect("a floating widget")
    };
    let collapsed = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.comments.floating.collapsed_bodies.contains(&(1, 7, 1)));

    let (full, long) = comments_height(cx);
    assert_eq!(long, vec![true]);
    // The comments list scrolls past the widget's height: the toggle's top edge is in view.
    let toggle = cx.debug_bounds("comment-body-toggle-0").expect("a long comment has its toggle").origin + point(px(4.), px(2.));
    cx.simulate_click(toggle, Modifiers::none());
    cx.run_until_parked();
    let (shortened, _) = comments_height(cx);
    assert!(collapsed(cx));
    assert!(shortened < full, "{shortened} {full}");
    let toggle = cx.debug_bounds("comment-body-toggle-0").expect("the toggle stays").center();
    cx.simulate_click(toggle, Modifiers::none());
    cx.run_until_parked();
    assert!(!collapsed(cx));

    workbench.update(cx, |workbench, _| assert!(workbench.comments.floating.collapsed_bodies.insert((1, 7, 1))));
    let comment = json!({ "uniqueIdInThread": 1, "body": "Now a short comment", "userName": "Ann" });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_comments_request("$updateCommentThread", &[json!(1), json!(7), json!("t"), resource.clone(), json!({ "comments": [comment] })], window, cx)));
    cx.run_until_parked();
    assert_eq!(comments_height(cx).1, vec![false]);
    assert!(!collapsed(cx), "a short comment is expanded");
    assert!(cx.debug_bounds("comment-body-toggle-0").is_none(), "a short comment has no toggle");
    std::fs::remove_dir_all(dir).unwrap();
}
