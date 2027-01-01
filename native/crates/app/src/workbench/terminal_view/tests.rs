use super::super::Workbench;
use super::CURSOR_BLINK_INTERVAL;
use gpui::{FontWeight, px, size};
use std::path::Path;

#[test]
fn terminal_grid_skips_only_blanks_without_overlays_or_styling() {
    use super::grid::skip_blank;
    use ghostty_vt::{Cell, Color, Flags};

    let blank = Cell::default();
    assert!(skip_blank(&blank, false, false, false));
    assert!(!skip_blank(&blank, true, false, false), "selection");
    assert!(!skip_blank(&blank, false, true, false), "block cursor");
    assert!(!skip_blank(&blank, false, false, true), "find match");
    for cell in [
        Cell { c: 'Я', ..Cell::default() },
        Cell { zerowidth: vec!['\u{301}'], ..Cell::default() },
        Cell { bg: Color::Indexed(4), ..Cell::default() },
        Cell { flags: Flags::INVERSE, ..Cell::default() },
        Cell { flags: Flags::UNDERLINE, ..Cell::default() },
    ] {
        assert!(!skip_blank(&cell, false, false, false));
    }
}

#[test]
fn terminal_composition_view_shows_the_end_of_a_composition_wider_than_the_grid() {
    use super::grid::composition_extent;

    assert_eq!(composition_extent(px(14.), px(70.)), (px(14.), px(0.)), "as wide as its text");
    assert_eq!(composition_extent(px(70.), px(70.)), (px(70.), px(0.)));
    assert_eq!(composition_extent(px(100.), px(70.)), (px(70.), px(30.)), "maxWidth, the start pushed out");
}

#[test]
fn terminal_grid_tracks_original_match_indices_across_wrapped_rows() {
    use super::grid::match_at;
    use ghostty_vt::{Column, Line, Point};

    let at = |row, col| Point::new(Line(row), Column(col));
    let matches = [
        at(-4, 0)..=at(-4, 5),
        at(-2, 4)..=at(-1, 1),
        at(-1, 2)..=at(-1, 2),
        at(-1, 5)..=at(0, 3),
        at(0, 5)..=at(1, 0),
    ];
    let mut next = 0;
    for row in -1..=0 {
        // Skip a wide-character spacer as the painter does.
        for column in [0, 1, 2, 4, 5, 6] {
            let point = at(row, column);
            let expected = matches.iter().position(|found| found.contains(&point));
            assert_eq!(match_at(&matches, &mut next, point), expected, "{point:?}");
        }
    }
    assert_eq!(match_at(&matches, &mut next, at(2, 0)), None);
    assert_eq!(next, matches.len());
    assert_eq!(match_at(&[], &mut 0, at(0, 0)), None);
}

/// terminalTabsList.ts: a row 4px in from the pane's edges (modernUI padding.css) with 8px padding (tabs.css), and its label
/// one line of text, `┌ $(terminal) zsh`, so the icon follows the prefix's space.
#[gpui::test]
fn a_tab_row_is_inset_and_its_label_is_one_line_of_text(cx: &mut gpui::TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.simulate_resize(size(px(1024.), px(768.)));
    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx));
    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.terminal.split", Vec::new(), window, cx));
    cx.run_until_parked();
    let id = workbench.update(cx, |workbench, _| workbench.terminal_view.group_instances()[0][0]);
    let list = cx.debug_bounds("terminal-tabs").unwrap();
    let row = cx.debug_bounds(format!("terminal-tab-{id}").leak()).unwrap();
    let prefix = cx.debug_bounds("terminal-tab-prefix").unwrap();
    let icon = cx.debug_bounds("terminal-tab-icon").unwrap();
    assert_eq!(f32::from(list.right() - row.right()), 4.);
    assert_eq!(f32::from(prefix.origin.x - row.origin.x), 8.);
    assert_eq!(icon.origin.x, prefix.right());
}

/// The quiet-fail ui-pair: a 710px panel fits 97 columns in the reference, Menlo 12 at 2x taking 14 device pixels.
#[test]
fn columns_divide_by_the_rendered_cell_not_the_advance() {
    let metrics = super::grid::CellMetrics { family: "Menlo".into(), fallbacks: None, font_size: 12., bold_weight: FontWeight::BOLD, normal_weight: FontWeight::NORMAL, line_height: 1., letter_spacing: 0., cell_width: 7., dom_cell_width: 7.2, cell_height: 16., descent: 3.3, scale: 2. };
    assert_eq!(metrics.grid_size(710. - super::grid::GUTTER - super::grid::SCROLLBAR_WIDTH_MODERN, 196.), (97, 12));
}

/// The tab-list ui-pair: modernUI padding.css insets a pane's rows 4px, and the label is `$(icon) title`, a space
/// after the 16px icon where the row's 6px gap was.
#[gpui::test]
fn terminal_tabs_sit_inside_the_list_with_the_title_a_space_after_the_icon(cx: &mut gpui::TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.simulate_resize(size(px(1024.), px(768.)));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx);
        workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx);
    });
    cx.run_until_parked();
    let id = workbench.update(cx, |workbench, _| workbench.terminal_view.group_instances()[0][0]);
    let list = cx.debug_bounds("terminal-tabs").expect("two terminals show the tabs");
    let row = cx.debug_bounds(format!("terminal-tab-{id}").leak()).unwrap();
    let title = cx.debug_bounds(format!("terminal-tab-title-{id}").leak()).unwrap();
    assert_eq!(row.origin.x - list.origin.x, px(1. + 4.));
    // terminal.css 1.148: the list starts 4px below its container's top.
    assert_eq!(row.origin.y - list.origin.y, px(4.));
    assert_eq!(title.origin.x - row.origin.x, px(8. + 16.));
}

/// A 1024x768 workbench with `terminals` terminals in the panel.
fn workbench_with_terminals(terminals: usize, cx: &mut gpui::TestAppContext) -> (gpui::Entity<Workbench>, &mut gpui::VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.simulate_resize(size(px(1024.), px(768.)));
    workbench.update_in(cx, |workbench, window, cx| {
        for _ in 0..terminals {
            workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx);
        }
    });
    cx.run_until_parked();
    (workbench, cx)
}

/// terminalNotificationHandler.ts _sendOsc99Response: a child can query even when it never reads.
#[cfg(unix)]
#[gpui::test]
fn osc99_queries_share_the_reply_budget_and_leave_room_for_ctrl_c(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(0, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        let launch = crate::terminal::ShellLaunchConfig {
            executable: "/bin/sleep".into(), args: vec!["30".into()], cwd: std::env::temp_dir(), ..Default::default()
        };
        // The GPUI test pump drops its receiver immediately. Keep it alive here so that
        // cancellation cannot race the blocked-writer fixture.
        let id = workbench.terminal_view.reserve_id();
        let (mut instance, receiver) = crate::terminal::TerminalInstance::new(id, launch, 80, 24, workbench.terminal_config());
        let _receiver = receiver.expect("the process launched");
        let writer = instance.stall_pty_writer();
        let interactions = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = interactions.clone();
        instance.on_input = Some(Box::new(move || counter.set(counter.get() + 1)));
        instance.recording = Some(crate::terminal::Recording { events: Vec::new(), last_event: std::time::Instant::now() });
        instance.osc99_sequences.push("i=q:p=alive;".into());
        for _ in 0..64 {
            instance.osc99_sequences.extend(["i=q:p=?;".into(), "i=q:p=alive;".into()]);
        }
        workbench.terminal_view.instances.push(instance);
        workbench.terminal_osc99(id, window, cx);
        workbench.terminal_view.instance_mut(id).unwrap().input("\x03");
        let (first, cost) = writer.try_recv().unwrap();
        assert_eq!(first, b"\x1b]99;i=q:p=alive;\x1b\\");
        assert!(cost > 0);
        assert_eq!(writer.try_recv().unwrap(), (vec![3], 0));
        assert!(writer.try_recv().is_err());
        assert_eq!(interactions.get(), 2, "only the accepted reply and Ctrl+C reached the process");
        let recording = workbench.terminal_view.instance_mut(id).unwrap().recording.take().unwrap();
        assert_eq!(recording.events.len(), 2);
    });
}

#[gpui::test]
fn osc99_answers_reach_extension_ptys_as_sent_text(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(0, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        let id = workbench.terminal_view.create_detached(80, 24, Default::default());
        let instance = workbench.terminal_view.instance_mut(id).unwrap();
        let (sent, received) = std::sync::mpsc::channel();
        instance.process_input = Some(Box::new(move |data| sent.send(data.to_owned()).unwrap()));
        instance.recording = Some(crate::terminal::Recording { events: Vec::new(), last_event: std::time::Instant::now() });
        instance.osc99_sequences.push("i=q:p=alive;".into());
        workbench.terminal_osc99(id, window, cx);
        let reply = received.try_recv().unwrap();
        assert_eq!(reply, "\x1b]99;i=q:p=alive;\x1b\\");
        let recording = workbench.terminal_view.instance_mut(id).unwrap().recording.take().unwrap();
        assert_eq!(recording.events, [serde_json::json!({ "type": "sendText", "data": reply })]);
    });
}

#[gpui::test]
fn osc99_pending_notifications_do_not_follow_a_reused_terminal(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(0, cx);
    let launch = || crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
    let (id, current) = workbench.update_in(cx, |workbench, window, cx| {
        let id = workbench.add_terminal(launch(), None, window, cx);
        workbench.terminal_data(id, b"\x1b]99;i=old:w=100:c=1;First\x07", window, cx);
        let old = workbench.terminal_view.osc99_notifications[0].2;
        workbench.reuse_terminal(id, launch(), "", window, cx);
        assert!(workbench.notifications.model.item(old).is_none());
        assert!(workbench.terminal_view.osc99_notifications.is_empty());
        workbench.terminal_data(id, b"\x1b]99;i=new;Second\x07", window, cx);
        (id, workbench.terminal_view.osc99_notifications[0].2)
    });
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.terminal_view.osc99_notifications[0].0, id);
        assert_eq!(workbench.notifications.model.item(current).unwrap().message.raw, "Second");
    });
}

/// xterm.js SelectionService: in mouse mode Shift starts a fresh local selection on Windows and Linux.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn shift_drag_selects_instead_of_reporting_to_the_terminal(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton, point};
    let (workbench, cx) = workbench_with_terminals(0, cx);
    let reports: [_; 3] = std::array::from_fn(|_| std::rc::Rc::new(std::cell::Cell::new(0)));
    let ids: [_; 3] = workbench.update_in(cx, |w, window, cx| {
        w.output.register_channel(crate::output::OutputChannel::new("fixture".into(), "Fixture".into(), Default::default(), false));
        {
            let mut settings = w.settings.lock().unwrap();
            settings.configuration.local_user.set_value("terminal.integrated.copyOnSelection", true.into());
            settings.configuration.layers_changed();
        }
        let mut split_from = None;
        let ids = std::array::from_fn(|pane| {
            let id = w.add_terminal(crate::terminal::ShellLaunchConfig { extension_pty: true, ..Default::default() }, split_from.filter(|_| pane == 1), window, cx);
            split_from = Some(id);
            let reports = reports[pane].clone();
            w.terminal_view.instance_mut(id).unwrap().process_input = Some(Box::new(move |_| reports.set(reports.get() + 1)));
            w.terminal_data(id, b"abcdef\r\n123456\x1b[?1002h\x1b[?1006h", window, cx);
            id
        });
        w.terminal_view.set_active(ids[0]);
        w.show_terminal_tab(window, cx);
        ids
    });
    cx.run_until_parked();
    let grids = workbench.read_with(cx, |w, _| [ids[0], ids[1]].map(|id| (super::grid::grid_origin(w.terminal_view.pane_bounds[&id], w.terminal_view.instance(id).unwrap()), w.terminal_view.pane_metrics(id).unwrap())));
    let cell = |pane: usize, col: f32, row: f32| {
        let (origin, metrics) = &grids[pane];
        *origin + point(px((col + 0.25) * metrics.cell_width), px(row * metrics.cell_height + 1.))
    };
    let plain = Modifiers::none();
    let shift = Modifiers::shift();
    for (pane, modifiers, col, row, release_in_other_pane, text, counts) in [
        (0, plain, 0., 0., false, None, [3, 0, 0]),
        (0, shift, 0., 0., true, Some("ab"), [0; 3]),
        (0, plain, 0., 0., false, None, [3, 0, 0]),
        (0, shift, 2., 0., false, Some("cd"), [0; 3]),
        (0, Modifiers { alt: true, ..shift }, 1., 1., false, Some("bc\n23"), [0; 3]),
        (1, plain, 0., 0., false, None, [0, 3, 0]),
    ] {
        let end = cell(pane, col + 2., row);
        cx.simulate_mouse_down(cell(pane, col, 0.), MouseButton::Left, modifiers);
        cx.simulate_mouse_move(end, MouseButton::Left, modifiers);
        let release = if release_in_other_pane { cell(1, 2., 0.) } else { end };
        if release_in_other_pane {
            cx.simulate_mouse_move(release, MouseButton::Left, modifiers);
        }
        cx.simulate_mouse_up(release, MouseButton::Left, modifiers);
        assert_eq!(workbench.read_with(cx, |w, _| w.terminal_view.instance(ids[pane]).unwrap().selection_text()).as_deref(), text);
        assert_eq!(reports.each_ref().map(|count| count.replace(0)), counts);
        if text.is_some() {
            assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), text);
        }
    }

    let run = |command, cx: &mut gpui::VisualTestContext| {
        let outcome = workbench.update_in(cx, |w, window, cx| w.execute_command(command, Vec::new(), window, cx));
        assert!(matches!(outcome, crate::commands::Outcome::Ready(Ok(_))), "fixture command {command} must execute synchronously");
        cx.run_until_parked();
    };
    let outside = point(px(512.), px(48.));
    let (from, to) = (cell(0, 0., 0.), cell(0, 2., 0.));
    for (hide, reopen) in [
        ("workbench.action.terminal.focusNext", "workbench.action.terminal.focusPrevious"),
        ("workbench.action.togglePanel", "workbench.action.terminal.focus"),
        ("workbench.action.output.toggleOutput", "workbench.action.terminal.focus"),
    ] {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("unchanged".into()));
        cx.simulate_mouse_down(from, MouseButton::Left, shift);
        cx.simulate_mouse_move(to, MouseButton::Left, shift);
        run(hide, cx);
        let release = workbench.read_with(cx, |w, _| {
            let switch = hide.ends_with("focusNext");
            assert_eq!((w.terminal_view_visible(), w.output_view_visible()), (switch, hide.ends_with("toggleOutput")), "visible views after {hide}");
            if !switch { return outside; }
            assert_eq!(w.terminal_view.group_active_instance_id(), Some(ids[2]));
            w.terminal_view.pane_bounds[&ids[2]].center()
        });
        cx.simulate_mouse_move(release, MouseButton::Left, shift);
        cx.simulate_mouse_up(release, MouseButton::Left, shift);
        assert!(workbench.read_with(cx, |w, _| w.terminal_view.selecting == super::SelectionDrag::Canceled), "{hide} ends the hidden owner's gesture");
        run(reopen, cx);
        cx.simulate_mouse_up(outside, MouseButton::Left, plain);
        assert_eq!(reports.each_ref().map(|count| count.get()), [0; 3], "no orphans after {hide}");
        assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("unchanged"), "no delayed copy after {hide}");
        cx.simulate_mouse_down(from, MouseButton::Left, plain);
        cx.simulate_mouse_move(to, MouseButton::Left, plain);
        cx.simulate_mouse_up(to, MouseButton::Left, plain);
        assert_eq!(reports.each_ref().map(|count| count.replace(0)), [3, 0, 0], "the first new real gesture after {hide} reaches the PTY");
    }

    run("workbench.action.focusFirstEditorGroup", cx);
    run("workbench.action.files.newUntitledFile", cx);
    let group = workbench.read_with(cx, |w, _| w.editors.id);
    assert_ne!(group, crate::editor::PANEL_GROUP);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("unchanged".into()));
    cx.simulate_mouse_down(from, MouseButton::Left, shift);
    cx.simulate_mouse_move(to, MouseButton::Left, shift);
    run("workbench.action.terminal.moveToEditor", cx);
    assert!(workbench.read_with(cx, |w, _| w.terminal_view.selecting == super::SelectionDrag::Canceled), "the original pane lost the gesture");
    let (from, to) = workbench.read_with(cx, |w, _| {
        let id = ids[0];
        assert_eq!((w.editors.id, w.active_terminal_editor()), (group, Some(id)));
        assert!(w.editors.editors.len() == 2 && w.editors.editors.iter().all(|editor| !editor.preview));
        let width = w.terminal_view.pane_metrics(id).unwrap().cell_width;
        let from = super::grid::grid_origin(w.terminal_view.pane_bounds[&id], w.terminal_view.instance(id).unwrap()) + point(px(width / 4.), px(1.));
        (from, from + point(px(width * 2.), px(0.)))
    });
    cx.simulate_mouse_up(to, MouseButton::Left, shift);
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("unchanged"), "moving the instance does not move the gesture");

    cx.simulate_mouse_down(from, MouseButton::Left, shift);
    cx.simulate_mouse_move(to, MouseButton::Left, shift);
    assert!(workbench.read_with(cx, |w, _| w.terminal_view.selecting == super::SelectionDrag::Active(ids[0])));
    run("workbench.action.openPreviousRecentlyUsedEditorInGroup", cx);
    assert!(workbench.read_with(cx, |w, _| w.editors.id == group && w.editors.active().is_some_and(|tab| tab.document().scheme == "untitled")));
    cx.simulate_mouse_up(outside, MouseButton::Left, shift);
    assert!(workbench.read_with(cx, |w, _| w.terminal_view.selecting == super::SelectionDrag::Canceled));
    run("workbench.action.openNextRecentlyUsedEditorInGroup", cx);
    run("workbench.action.showCommands", cx);
    cx.simulate_click(point(px(512.), px(24.)), plain); // Inside the occluding palette's input, not a command row.
    assert!(workbench.read_with(cx, |w, _| w.quick_inputs.current().is_some() && w.editors.id == group && w.active_terminal_editor() == Some(ids[0])));
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("unchanged"), "a click in the occluding palette cannot copy an old drag");
    run("workbench.action.closeQuickOpen", cx);
    cx.simulate_mouse_down(from, MouseButton::Left, plain);
    cx.simulate_mouse_move(to, MouseButton::Left, plain);
    cx.simulate_mouse_up(to, MouseButton::Left, plain);
    assert_eq!(reports.each_ref().map(|count| count.get()), [3, 0, 0]);
}

/// Presses at `from`, drags to the middle of the editor area above the panel and releases there. gpui starts a drag
/// after the pointer moves a few pixels with the button down, and the drop takes the group the drag-move handlers
/// marked, so a drop without them moves nothing.
fn drag_to_the_editor_area(from: gpui::Point<gpui::Pixels>, cx: &mut gpui::VisualTestContext) {
    use gpui::{Modifiers, MouseButton, point};
    let group = point(px(500.), px(200.));
    cx.simulate_mouse_move(from, None, Modifiers::none());
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    for step in [from + point(px(-10.), px(-10.)), from + point(px(-20.), px(-60.)), group - point(px(5.), px(5.)), group] {
        cx.simulate_mouse_move(step, MouseButton::Left, Modifiers::none());
    }
    cx.simulate_mouse_up(group, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
}

/// terminalTabsList.ts `TerminalTabsDragAndDrop`: a tab row pressed, dragged over the editor group and released there
/// moves the terminal from the panel into the group, through the row's drag and the group's drop handlers.
#[gpui::test]
fn dragging_a_terminal_tab_over_an_editor_group_moves_it_into_the_group(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(2, cx);
    let (first, second) = workbench.update(cx, |workbench, _| {
        let ids = workbench.terminal_view.group_instances();
        (ids[0][0], ids[1][0])
    });
    let row = cx.debug_bounds(format!("terminal-tab-title-{first}").leak()).expect("two terminals show the tabs").center();
    drag_to_the_editor_area(row, cx);
    workbench.update(cx, |workbench, _| {
        assert_eq!(workbench.terminal_view.group_instances(), vec![vec![second]], "the dragged terminal left the panel's groups");
        assert_eq!(workbench.active_terminal_editor(), Some(first), "and opened in the group the drop was over");
    });
}

/// terminalView.ts: with one terminal the tabs list hides, and the view title's single tab drags the active terminal.
#[gpui::test]
fn dragging_the_single_terminal_tab_over_an_editor_group_moves_it_into_the_group(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(1, cx);
    let id = workbench.update(cx, |workbench, _| workbench.terminal_view.group_instances()[0][0]);
    assert!(cx.debug_bounds(format!("terminal-tab-title-{id}").leak()).is_none(), "one terminal hides the tabs list");
    let tab = cx.debug_bounds("terminal-single-tab").expect("the view title shows the single tab").center();
    drag_to_the_editor_area(tab, cx);
    workbench.update(cx, |workbench, _| {
        assert!(workbench.terminal_view.group_instances().is_empty(), "the dragged terminal left the panel");
        assert_eq!(workbench.active_terminal_editor(), Some(id), "and opened in the group the drop was over");
    });
}

/// terminalInstance.ts `TerminalInstanceDragAndDropController.onDrop`: files dropped from the file manager focus the
/// terminal under the pointer and type the first one's path, quoted for its shell (`sendPath(path, false)`), unexecuted.
#[gpui::test]
fn a_file_dropped_from_finder_types_its_quoted_path_at_the_prompt(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(1, cx);
    cx.update(|window, _| window.activate_window());
    let (id, center) = workbench.update_in(cx, |workbench, window, cx| {
        let id = workbench.terminal_view.group_instances()[0][0];
        workbench.terminal_view.instance_mut(id).unwrap().recording = Some(crate::terminal::Recording { events: Vec::new(), last_event: std::time::Instant::now() });
        window.blur(cx);
        (id, workbench.terminal_view.pane_bounds[&id].center())
    });
    cx.run_until_parked();
    let paths = gpui::ExternalPaths(["/tmp/a folder/it's.txt", "/tmp/second.txt"].into_iter().map(std::path::PathBuf::from).collect());
    cx.simulate_event(gpui::FileDropEvent::Entered { position: center, paths });
    cx.simulate_event(gpui::FileDropEvent::Pending { position: center });
    cx.simulate_event(gpui::FileDropEvent::Submit { position: center });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, _| {
        assert!(workbench.terminal_view.focus.is_focused(window), "the drop focuses the terminal");
        let instance = workbench.terminal_view.instance_mut(id).unwrap();
        let quoted = instance.prepare_path_for_shell("/tmp/a folder/it's.txt");
        assert_ne!(quoted, "/tmp/a folder/it's.txt", "the shell reads the path back quoted");
        let events = instance.recording.take().unwrap().events;
        assert_eq!(events, vec![serde_json::json!({ "type": "sendText", "data": quoted })], "only the first path, without a carriage return");
    });
}

/// editorDropTarget.ts: a terminal editor registers no drop target, so the group's overlay covers it and takes a file
/// from the file manager, opening it, rather than the terminal typing its path.
#[gpui::test]
fn a_file_dropped_on_a_terminal_editor_opens_in_its_group(cx: &mut gpui::TestAppContext) {
    let file = std::env::temp_dir().join(format!("code-gpui-terminal-editor-drop-{}.txt", std::process::id()));
    std::fs::write(&file, "dropped\n").unwrap();
    let (workbench, cx) = workbench_with_terminals(0, cx);
    cx.update(|window, _| window.activate_window());
    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.createTerminalEditor", Vec::new(), window, cx));
    cx.run_until_parked();
    let (id, center) = workbench.update_in(cx, |workbench, _, _| {
        let id = workbench.active_terminal_editor().expect("a terminal editor");
        workbench.terminal_view.instance_mut(id).unwrap().recording = Some(crate::terminal::Recording { events: Vec::new(), last_event: std::time::Instant::now() });
        (id, workbench.terminal_view.pane_bounds[&id].center())
    });
    cx.simulate_event(gpui::FileDropEvent::Entered { position: center, paths: gpui::ExternalPaths([file.clone()].into_iter().collect()) });
    cx.simulate_event(gpui::FileDropEvent::Pending { position: center });
    cx.simulate_event(gpui::FileDropEvent::Submit { position: center });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, _, _| {
        assert_eq!(workbench.terminal_view.instance_mut(id).unwrap().recording.take().unwrap().events, Vec::<serde_json::Value>::new(), "the terminal types nothing");
        assert_eq!(workbench.editors.active().map(|editor| editor.document().path.clone()), Some(file.clone()), "the file opens in the group");
    });
    std::fs::remove_file(&file).unwrap();
}

/// terminalResizeDimensionsOverlay.ts hides `cols x rows` on a 500ms timeout, not on the next frame that happens to paint.
#[gpui::test]
fn the_resize_overlay_hides_half_a_second_after_the_resize(cx: &mut gpui::TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.simulate_resize(size(px(1024.), px(768.)));
    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx));
    cx.run_until_parked();
    workbench.update(cx, |workbench, cx| {
        let instance = &mut workbench.terminal_view.instances[0];
        instance.started -= std::time::Duration::from_secs(2);
        let id = instance.id;
        workbench.show_resize_overlay(id, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("terminal-resize-overlay").is_some());
    cx.executor().advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();
    assert!(cx.debug_bounds("terminal-resize-overlay").is_some());
    cx.executor().advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    assert!(cx.debug_bounds("terminal-resize-overlay").is_none());
}

/// xterm.js `CursorBlinkStateManager` pauses on blur, and its `isFocused` is false in a window that is not active.
#[gpui::test]
fn the_cursor_blinks_only_with_the_focus(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(1, cx);
    cx.update(|window, _| window.activate_window());
    let focus_terminal = |cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| {
            let id = workbench.terminal_view.active_instance_id().unwrap();
            // As a program asks for a blinking bar.
            workbench.terminal_view.instance_mut(id).unwrap().term.advance(b"\x1b[5 q");
            window.focus(&workbench.terminal_view.focus, cx);
            cx.notify();
        });
        cx.run_until_parked();
    };
    // Whether the cursor is hidden after each toggle; `None` is one that did not draw the terminal again.
    let toggles = |cx: &mut gpui::VisualTestContext| {
        // The toggle that finds out.
        cx.executor().advance_clock(CURSOR_BLINK_INTERVAL);
        cx.run_until_parked();
        [(); 3].map(|()| {
            cx.executor().advance_clock(CURSOR_BLINK_INTERVAL);
            cx.run_until_parked();
            workbench.read_with(cx, |workbench, _| workbench.terminal_view.cursor_blinking.then_some(workbench.terminal_view.cursor_blink_off))
        })
    };
    let blinks = |toggles: [Option<bool>; 3]| toggles == [Some(true), Some(false), Some(true)] || toggles == [Some(false), Some(true), Some(false)];
    focus_terminal(cx);
    assert!(blinks(toggles(cx)));
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.explorer.focus.clone(), cx));
    assert_eq!(toggles(cx), [None; 3], "another view has the focus");

    focus_terminal(cx);
    assert!(blinks(toggles(cx)));
    cx.deactivate_window();
    assert_eq!(toggles(cx), [None; 3], "another window is active");
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert!(blinks(toggles(cx)));

    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.togglePanel", vec![], window, cx)));
    assert_eq!(toggles(cx), [None; 3], "the terminal is hidden");
}

/// terminalInstance.ts `attachCustomKeyEventHandler`: with Tab Focus Mode on, Tab is not passed to the terminal and
/// moves the focus; with it off the terminal keeps the focus and takes the key.
#[gpui::test]
fn in_tab_focus_mode_tab_leaves_the_terminal(cx: &mut gpui::TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.update(|window, _| window.activate_window());
    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx));
    cx.run_until_parked();
    let terminal_focused = |cx: &mut gpui::VisualTestContext| workbench.update_in(cx, |workbench, window, _| workbench.terminal_view.focus.is_focused(window));
    assert!(terminal_focused(cx));
    cx.simulate_keystrokes("tab");
    assert!(terminal_focused(cx));

    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("editor.action.toggleTabFocusMode", Vec::new(), window, cx));
    cx.simulate_keystrokes("tab");
    assert!(!terminal_focused(cx));
}

/// rscode#87, #125: hovering a tab row (with a second terminal open) panicked with "must call prepaint before paint"
/// when gpui's `group_hover` turned the row's hidden actions to flex between prepaint and paint.
#[gpui::test]
fn hovering_the_tab_rows_shows_only_the_hovered_rows_actions(cx: &mut gpui::TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.simulate_resize(size(px(1024.), px(768.)));
    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx));
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx));
    cx.run_until_parked();
    let ids: Vec<u32> = workbench.update(cx, |workbench, _| workbench.terminal_view.group_instances().into_iter().flatten().collect());
    assert_eq!(ids.len(), 2);
    let rows: Vec<_> = ids.iter().map(|id| cx.debug_bounds(format!("terminal-tab-{id}").leak()).unwrap()).collect();
    let actions_shown = |cx: &mut gpui::VisualTestContext| ids.iter().map(|id| cx.debug_bounds(format!("terminal-tab-actions-{id}").leak()).is_some_and(|bounds| bounds.size.width > px(0.))).collect::<Vec<_>>();
    assert_eq!(actions_shown(cx), [false, false]);
    let off = rows[0].origin - gpui::point(px(40.), px(0.));
    let path = [rows[0].center(), rows[0].center() + gpui::point(px(10.), px(0.)), rows[1].center(), rows[1].center() - gpui::point(px(10.), px(0.)), rows[0].center(), off];
    let shown = [[true, false], [true, false], [false, true], [false, true], [true, false], [false, false]];
    for (position, shown) in path.into_iter().zip(shown) {
        cx.simulate_mouse_move(position, None, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(actions_shown(cx), shown, "pointer at {position:?}");
    }
}

/// A tabs list unmounted under the pointer (a kill leaving one terminal, the panel closed) gets no mouse move to end its
/// row's hover: gpui-fast's `hover_freeze::release_unhovered` tells the row `false` after the next frame, so the list
/// shown again with the pointer elsewhere shows no row's actions.
#[gpui::test]
fn a_row_hovered_when_the_tabs_list_goes_shows_no_actions_when_it_comes_back(cx: &mut gpui::TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.simulate_resize(size(px(1024.), px(768.)));
    let new_terminal = |cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx));
        cx.run_until_parked();
    };
    let ids = |cx: &mut gpui::VisualTestContext| workbench.update(cx, |workbench, _| workbench.terminal_view.group_instances().into_iter().flatten().collect::<Vec<u32>>());
    let actions_shown = |cx: &mut gpui::VisualTestContext| ids(cx).into_iter().map(|id| cx.debug_bounds(format!("terminal-tab-actions-{id}").leak()).is_some_and(|bounds| bounds.size.width > px(0.))).collect::<Vec<_>>();
    let hover_first_row = |cx: &mut gpui::VisualTestContext| {
        let first = ids(cx)[0];
        let row = cx.debug_bounds(format!("terminal-tab-{first}").leak()).unwrap();
        cx.simulate_mouse_move(row.center(), None, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(actions_shown(cx), [true, false]);
        row.origin - gpui::point(px(40.), px(0.))
    };
    new_terminal(cx);
    new_terminal(cx);
    let off = hover_first_row(cx);
    let second = ids(cx)[1];
    workbench.update_in(cx, |workbench, window, cx| workbench.kill_terminal(second, window, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("terminal-tabs").is_none());
    cx.simulate_mouse_move(off, None, gpui::Modifiers::none());
    new_terminal(cx);
    assert_eq!(actions_shown(cx), [false, false], "after a kill left one terminal");
    let off = hover_first_row(cx);
    workbench.update(cx, |workbench, cx| workbench.close_terminal_view(cx));
    cx.run_until_parked();
    cx.simulate_mouse_move(off, None, gpui::Modifiers::none());
    workbench.update_in(cx, |workbench, window, cx| workbench.open_terminal_view(window, cx));
    cx.run_until_parked();
    assert_eq!(actions_shown(cx), [false, false], "after the panel closed");
}

fn tabs_width(cx: &mut gpui::VisualTestContext) -> f32 {
    f32::from(cx.debug_bounds("terminal-tabs").expect("two terminals show the tabs").size.width)
}

fn drag_tabs_sash(by: f32, cx: &mut gpui::VisualTestContext) {
    let from = cx.debug_bounds("terminal-tabs-sash").unwrap().center();
    let to = from + gpui::point(px(by), px(0.));
    cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
}

/// terminalMenus.ts `ViewTitle`: narrowing the list exposes Split and Kill next to the active panel terminal.
fn click_panel_title_action_with_editor_active(action: &'static str, workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> (u32, u32, u32) {
    drag_tabs_sash(100., cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.createTerminalEditor", Vec::new(), window, cx));
    cx.run_until_parked();
    assert_eq!(tabs_width(cx), 46.);
    assert!(cx.debug_bounds("terminal-single-tab").is_some());
    let ids = workbench.read_with(cx, |workbench, _| {
        let view = &workbench.terminal_view;
        let groups = view.group_instances();
        let editor = workbench.active_terminal_editor().unwrap();
        assert_eq!(view.active_instance_id(), Some(editor));
        assert_eq!(view.group_active_instance_id(), Some(groups[1][0]));
        (groups[0][0], groups[1][0], editor)
    });
    let button = cx.debug_bounds(action).unwrap().center();
    cx.simulate_click(button, gpui::Modifiers::none());
    cx.run_until_parked();
    ids
}

/// terminalView.ts `panelOnlySplitAction` splits the panel's active pane even when an editor has focus.
#[gpui::test]
fn panel_title_split_adds_a_pane_to_the_active_panel_group(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(2, cx);
    let (first, second, editor) = click_panel_title_action_with_editor_active("terminal-split", &workbench, cx);
    workbench.read_with(cx, |workbench, _| {
        let view = &workbench.terminal_view;
        let new = view.active_instance_id().unwrap();
        assert_eq!(view.group_instances(), vec![vec![first], vec![second, new]]);
        assert_eq!(view.editor_instances, [editor]);
    });
}

/// terminalActions.ts `Kill` uses the group service, while `KillViewOrEditor` follows the active terminal.
#[gpui::test]
fn panel_title_kill_removes_only_the_active_panel_terminal(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(2, cx);
    let (first, second, editor) = click_panel_title_action_with_editor_active("terminal-kill", &workbench, cx);
    workbench.read_with(cx, |workbench, _| {
        let view = &workbench.terminal_view;
        assert_eq!(view.group_instances(), vec![vec![first]]);
        assert!(view.instance(second).is_none());
        assert_eq!(view.editor_instances, [editor]);
        assert!(view.instance(editor).is_some());
    });
}

fn stored_tabs_width(key: &str, workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> Option<String> {
    workbench.read_with(cx, |workbench, _| workbench.profile_storage.lock().unwrap().get(key).map(str::to_owned))
}

/// terminalTabbedView.ts `_handleOnDidSashChange`: the sash sizes the list within 46..500, the terminals take the rest,
/// and the width snaps to icons only or to one that fits text.
#[gpui::test]
fn dragging_the_tabs_sash_resizes_the_list_and_stores_its_width(cx: &mut gpui::TestAppContext) {
    use super::tabs_sash::WIDTH_HORIZONTAL_KEY;
    let (workbench, cx) = workbench_with_terminals(2, cx);
    cx.simulate_resize(size(px(1800.), px(768.)));
    cx.run_until_parked();
    let id = workbench.update(cx, |workbench, _| workbench.terminal_view.active_instance_id().unwrap());
    let pane_width = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| f32::from(workbench.terminal_view.pane_bounds[&id].size.width));
    let pane = pane_width(cx);
    assert_eq!(tabs_width(cx), 120.);

    let editor_renders = |cx: &mut gpui::VisualTestContext| {
        use crate::workbench::{layout::Part, part_view::CachedPart};
        workbench.read_with(cx, |workbench, cx| workbench.part_view_entity(CachedPart::Grid(Part::Editor)).unwrap().read(cx).renders)
    };
    let from = cx.debug_bounds("terminal-tabs-sash").unwrap().center();
    let to = from - gpui::point(px(100.), px(0.));
    cx.simulate_mouse_move(from, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    let before = editor_renders(cx);
    cx.simulate_mouse_move(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(tabs_width(cx), 220.);
    assert_eq!(editor_renders(cx), before, "dragging the sash reuses the editor");
    assert_eq!(stored_tabs_width(WIDTH_HORIZONTAL_KEY, &workbench, cx), None, "only release writes to storage");
    cx.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(tabs_width(cx), 220.);
    assert_eq!(pane_width(cx), pane - 100., "the terminal gives the list its width");
    assert_eq!(stored_tabs_width(WIDTH_HORIZONTAL_KEY, &workbench, cx).as_deref(), Some("220"));

    drag_tabs_sash(-900., cx);
    assert_eq!(tabs_width(cx), 500.);
    // SplitView resizes continuously, then onDidSashChange snaps and saves on release.
    let from = cx.debug_bounds("terminal-tabs-sash").unwrap().center();
    let to = from + gpui::point(px(430.), px(0.));
    cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(tabs_width(cx), 70., "the sash follows the pointer until release");
    assert_eq!(stored_tabs_width(WIDTH_HORIZONTAL_KEY, &workbench, cx).as_deref(), Some("500"));
    cx.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(tabs_width(cx), 80., "70px is too narrow for text");
    assert!(cx.debug_bounds(format!("terminal-tab-title-{id}").leak()).is_some());
    drag_tabs_sash(30., cx);
    assert_eq!(tabs_width(cx), 46.);
    assert!(cx.debug_bounds(format!("terminal-tab-title-{id}").leak()).is_none(), "a narrow list shows icons only");
    assert!(cx.debug_bounds("terminal-single-tab").is_some(), "the view title names the active terminal (`singleTerminalOrNarrow`)");
    assert_eq!(stored_tabs_width(WIDTH_HORIZONTAL_KEY, &workbench, cx).as_deref(), Some("46"));
}

#[gpui::test]
fn a_quick_tabs_sash_click_does_not_capture_later_pointer_moves(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

    let (workbench, cx) = workbench_with_terminals(2, cx);
    let position = cx.debug_bounds("terminal-tabs-sash").unwrap().center();
    let button = MouseButton::Left;
    let modifiers = Modifiers::none();
    cx.simulate_mouse_move(position, None, modifiers);
    // No new frame and hence no new mouse listeners between the press and release.
    cx.update(|window, cx| {
        window.dispatch_event(PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false }), cx);
        window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 }), cx);
    });
    cx.run_until_parked();
    cx.simulate_mouse_move(position - gpui::point(px(100.), px(0.)), None, modifiers);
    cx.run_until_parked();
    assert_eq!(tabs_width(cx), 120.);
    assert_eq!(stored_tabs_width(super::tabs_sash::WIDTH_HORIZONTAL_KEY, &workbench, cx), None);
}

#[gpui::test]
fn a_tabs_sash_release_over_a_mouse_reporting_terminal_is_not_terminal_input(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton};

    let (workbench, cx) = workbench_with_terminals(1, cx);
    cx.simulate_resize(size(px(1800.), px(768.)));
    let received = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let sink = received.clone();
    let id = workbench.update_in(cx, |workbench, window, cx| {
        let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
        let id = workbench.add_terminal(launch, None, window, cx);
        let instance = workbench.terminal_view.instance_mut(id).unwrap();
        instance.term.advance(b"\x1b[?1000h\x1b[?1006h");
        instance.process_input = Some(Box::new(move |text| sink.borrow_mut().push_str(text)));
        workbench.show_terminal_tab(window, cx);
        id
    });
    cx.run_until_parked();
    let from = cx.debug_bounds("terminal-tabs-sash").unwrap().center();
    let to = from - gpui::point(px(600.), px(0.));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(tabs_width(cx), 500.);
    assert!(workbench.read_with(cx, |workbench, _| workbench.terminal_view.pane_bounds[&id].contains(&to)));
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(received.borrow().is_empty(), "the sash owns the release");

    // A redraw between the second press and release must not expose the pane to that release.
    let position = cx.debug_bounds("terminal-tabs-sash").unwrap().center();
    let button = MouseButton::Left;
    let modifiers = Modifiers::none();
    cx.simulate_event(gpui::MouseDownEvent { button, position, modifiers, click_count: 2, first_mouse: false });
    cx.run_until_parked();
    assert_eq!(tabs_width(cx), 500., "double click resets on release");
    cx.simulate_event(gpui::MouseUpEvent { button, position, modifiers, click_count: 2 });
    cx.run_until_parked();
    assert!(tabs_width(cx) < 500.);
    assert!(received.borrow().is_empty(), "the sash owns both clicks");

    cx.simulate_mouse_down(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    assert!(received.borrow().ends_with('m'), "a normal terminal click reports the release");
}

#[gpui::test]
fn the_tabs_sash_is_at_the_right_of_a_list_at_the_left(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(2, cx);
    workbench.update(cx, |workbench, cx| {
        let mut user = config::model::ConfigurationModel::default();
        user.set_value("terminal.integrated.tabs.location", serde_json::json!("left"));
        workbench.settings.lock().unwrap().configuration.compare_and_update_local_user(user);
        cx.notify();
    });
    cx.run_until_parked();
    let (list, sash) = (cx.debug_bounds("terminal-tabs").unwrap(), cx.debug_bounds("terminal-tabs-sash").unwrap());
    assert_eq!(sash.center().x, list.right());
    drag_tabs_sash(40., cx);
    assert_eq!(tabs_width(cx), 160.);
    drag_tabs_sash(-97., cx);
    assert_eq!(tabs_width(cx), 80., "63px snaps up");
    drag_tabs_sash(-18., cx);
    assert_eq!(tabs_width(cx), 46., "62px snaps down");
}

/// terminalTabbedView.ts `_handleOnDidSashReset`.
#[gpui::test]
fn a_double_click_on_the_tabs_sash_fits_the_labels_then_collapses_the_list(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(2, cx);
    cx.simulate_resize(size(px(1800.), px(768.)));
    workbench.update(cx, |workbench, cx| {
        let mut user = config::model::ConfigurationModel::default();
        user.set_value("terminal.integrated.tabs.description", serde_json::json!(""));
        workbench.settings.lock().unwrap().configuration.compare_and_update_local_user(user);
        for instance in &mut workbench.terminal_view.instances {
            instance.user_title = Some("a name longer than the list".into());
        }
        cx.notify();
    });
    cx.run_until_parked();
    let double_click = |cx: &mut gpui::VisualTestContext| {
        let position = cx.debug_bounds("terminal-tabs-sash").unwrap().center();
        cx.simulate_event(gpui::MouseDownEvent { button: gpui::MouseButton::Left, position, modifiers: gpui::Modifiers::none(), click_count: 2, first_mouse: false });
        cx.simulate_event(gpui::MouseUpEvent { button: gpui::MouseButton::Left, position, modifiers: gpui::Modifiers::none(), click_count: 2 });
        cx.run_until_parked();
        tabs_width(cx)
    };
    let ideal = double_click(cx);
    assert!(ideal > 120., "{ideal}px fits the labels");
    assert_eq!(double_click(cx), 46.);
    assert_eq!(double_click(cx), ideal);
}

/// terminalTabbedView.ts `_getLastListWidth`: a panel beside the editors starts with a narrow list and keeps its own width.
#[gpui::test]
fn each_panel_orientation_keeps_its_own_tabs_width(cx: &mut gpui::TestAppContext) {
    use super::tabs_sash::{WIDTH_HORIZONTAL_KEY, WIDTH_VERTICAL_KEY};
    let (workbench, cx) = workbench_with_terminals(2, cx);
    cx.simulate_resize(size(px(1800.), px(768.)));
    let run = |command: &str, cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command(command, Vec::new(), window, cx));
        cx.run_until_parked();
    };
    run("workbench.action.positionPanelRight", cx);
    assert_eq!(tabs_width(cx), 46.);
    drag_tabs_sash(-100., cx);
    assert_eq!(tabs_width(cx), 146.);
    assert_eq!(stored_tabs_width(WIDTH_VERTICAL_KEY, &workbench, cx).as_deref(), Some("146"));
    assert_eq!(stored_tabs_width(WIDTH_HORIZONTAL_KEY, &workbench, cx), None);
    run("workbench.action.positionPanelBottom", cx);
    assert_eq!(tabs_width(cx), 120.);
    drag_tabs_sash(-80., cx);
    run("workbench.action.positionPanelRight", cx);
    assert_eq!(tabs_width(cx), 146.);
    run("workbench.action.positionPanelBottom", cx);
    assert_eq!(tabs_width(cx), 200.);

    workbench.update(cx, |workbench, cx| workbench.drop_view_on_location(super::TERMINAL_VIEW_ID, crate::workbench::layout::Part::SideBar, None, cx));
    cx.run_until_parked();
    assert_eq!(tabs_width(cx), 146., "the moved view uses the vertical width even with the panel below");
}

/// terminalTabbedView.ts `layout` restores the profile width subject to the terminal's 120px minimum.
#[gpui::test]
fn a_narrow_panel_clamps_the_saved_tabs_width_without_overwriting_it(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(2, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.profile_storage.lock().unwrap().set("tabs-list-width-vertical", "500".into());
        workbench.execute_command("workbench.action.positionPanelRight", Vec::new(), window, cx);
    });
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        let view = &workbench.terminal_view;
        assert_eq!(view.pane_bounds[&view.active_instance_id().unwrap()].size.width, px(120.));
        assert_eq!(workbench.profile_storage.lock().unwrap().get("tabs-list-width-vertical"), Some("500"));
    });
}

fn cwd_pair(folder: &str, cwd: Option<&str>) -> super::WorkspaceFolderCwdPair {
    let path = Path::new("/some-root").join(folder);
    let cwd = cwd.map_or_else(|| path.clone(), |cwd| Path::new("/some-root").join(cwd));
    let is_overridden = cwd != path;
    super::WorkspaceFolderCwdPair { folder: config::workspace::WorkspaceFolder::file(path, folder.into()), cwd, is_absolute: false, is_overridden }
}

/// terminalActions.test.ts `shrinkWorkspaceFolderCwdPairs`.
#[test]
fn shrink_workspace_folder_cwd_pairs_keeps_one_pair_per_cwd() {
    use super::shrink_workspace_folder_cwd_pairs as shrink;
    let (a, b, c) = (cwd_pair("a", None), cwd_pair("b", None), cwd_pair("c", None));
    assert_eq!(shrink(vec![]), vec![]);
    assert_eq!(shrink(vec![a.clone()]), [a.clone()]);
    assert_eq!(shrink(vec![a.clone(), b.clone(), c.clone()]), [a.clone(), b, c.clone()]);
    let (b_in_a, c_in_a, d_in_c) = (cwd_pair("b", Some("a")), cwd_pair("c", Some("a")), cwd_pair("d", Some("c")));
    assert_eq!(shrink(vec![a.clone(), b_in_a.clone(), c_in_a]), [a.clone()], "all repeated");
    assert_eq!(shrink(vec![a.clone(), b_in_a.clone(), c.clone()]), [a.clone(), c.clone()], "two repeated + one different");
    assert_eq!(shrink(vec![a.clone(), b_in_a.clone(), c.clone(), d_in_c.clone()]), [a.clone(), c.clone()], "two repeated + two repeated");
    assert_eq!(shrink(vec![b_in_a, a.clone(), d_in_c, c.clone()]), [a, c], "two repeated + two repeated (reverse order)");
}

/// terminalActions.test.ts `createNewTerminal` 'should not fail with expired ServicesAccessor in multi-folder
/// workspaces': the cwd is picked from the folders, and a canceled pick creates no terminal.
#[gpui::test]
fn a_new_terminal_in_a_multi_folder_workspace_starts_in_the_picked_folder(cx: &mut gpui::TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-terminal-pick-cwd-{}", std::process::id()));
    let (a, b) = (dir.join("a"), dir.join("b"));
    let mut workspace = config::workspace::Workspace::folder(a);
    workspace.folders.push(config::workspace::WorkspaceFolder::file(b.clone(), "b".into()));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
    let run = |command: &str, cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command(command, Vec::new(), window, cx));
        cx.run_until_parked();
    };
    run("workbench.action.terminal.new", cx);
    let (placeholder, labels) = workbench.read_with(cx, |workbench, _| {
        let input = workbench.quick_inputs.current().expect("the cwd pick");
        let labels: Vec<_> = input
            .items()
            .iter()
            .filter_map(|entry| match entry {
                crate::quick_input::Entry::Item(item) => Some(item.label.clone()),
                _ => None,
            })
            .collect();
        (input.placeholder.clone(), labels)
    });
    assert_eq!(placeholder.as_deref(), Some("Select current working directory for new terminal"));
    assert_eq!(labels, ["a", "b"]);
    run("quickInput.next", cx);
    run("workbench.action.acceptSelectedQuickOpenItem", cx);
    let cwds = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.terminal_view.group_instances().concat().into_iter().map(|id| workbench.terminal_view.instance(id).unwrap().launch.cwd.clone()).collect::<Vec<_>>());
    assert_eq!(cwds(cx), [b]);

    run("workbench.action.terminal.new", cx);
    run("workbench.action.closeQuickOpen", cx);
    assert_eq!(cwds(cx).len(), 1, "a canceled pick creates no terminal");
}

/// terminalActions.ts `createNewTerminal` with `terminal.integrated.defaultLocation: "editor"`: the new terminal is an
/// editor, in the folder picked as in the panel.
#[gpui::test]
fn a_new_terminal_opens_in_the_editor_area_when_that_is_its_default_location(cx: &mut gpui::TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-terminal-default-location-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("User/settings.json"), r#"{ "terminal.integrated.defaultLocation": "editor" }"#).unwrap();
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
    let (a, b) = (dir.join("a"), dir.join("b"));
    let mut workspace = config::workspace::Workspace::folder(a);
    workspace.folders.push(config::workspace::WorkspaceFolder::file(b.clone(), "b".into()));
    let settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
    let run = |command: &str, cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command(command, Vec::new(), window, cx));
        cx.run_until_parked();
    };
    run("workbench.action.terminal.new", cx);
    run("quickInput.next", cx);
    run("workbench.action.acceptSelectedQuickOpenItem", cx);
    workbench.read_with(cx, |workbench, _| {
        let view = &workbench.terminal_view;
        assert!(view.group_instances().is_empty(), "no terminal in the panel");
        let [editor] = view.editor_instances.as_slice() else { panic!("one editor terminal: {:?}", view.editor_instances) };
        assert_eq!(view.instance(*editor).unwrap().launch.cwd, b);
    });
    let _ = std::fs::remove_dir_all(dir);
}

/// A terminal in a panel at the window's right edge, 200 lines written and scrolled to the top.
fn terminal_with_output_at_the_right_edge(cx: &mut gpui::TestAppContext) -> (gpui::Entity<Workbench>, u32, &mut gpui::VisualTestContext) {
    let (workbench, cx) = workbench_with_terminals(1, cx);
    let id = workbench.update_in(cx, |workbench, window, cx| {
        workbench.execute_command("workbench.action.positionPanelRight", Vec::new(), window, cx);
        let id = workbench.terminal_view.group_instances()[0][0];
        let output: String = (0..200).map(|line| format!("Line {line}\r\n")).collect();
        workbench.terminal_data(id, output.as_bytes(), window, cx);
        workbench.terminal_view.instance_mut(id).unwrap().scroll(ghostty_vt::Scroll::Top);
        cx.notify();
        id
    });
    cx.run_until_parked();
    (workbench, id, cx)
}

/// xterm's `buffer.active.viewportY`: the first row shown, counted from the first scrollback line.
fn viewport_y(workbench: &gpui::Entity<Workbench>, id: u32, cx: &mut gpui::VisualTestContext) -> usize {
    workbench.read_with(cx, |workbench, _| {
        let term = &workbench.terminal_view.instance(id).unwrap().term;
        term.history_size() - term.display_offset()
    })
}

/// The terminal's track and slider as they painted.
fn scrollbar_bounds(workbench: &gpui::Entity<Workbench>, id: u32, cx: &mut gpui::VisualTestContext) -> (gpui::Bounds<gpui::Pixels>, gpui::Bounds<gpui::Pixels>) {
    workbench.read_with(cx, |workbench, _| {
        let (track, bar) = workbench.terminal_scrollbar_at(id, workbench.terminal_view.pane_bounds[&id]).unwrap();
        (track, super::grid::slider_bounds(track, bar))
    })
}

/// xtermTerminal.test.ts `supports dragging and track clicks from the outer gutter` (edgeScrollbar.ts): the window's
/// edge beside the panel reveals the terminal's scrollbar, a press there on the slider grabs it without a jump and
/// the drag scrolls, and a press there on the track below the slider scrolls down.
#[gpui::test]
fn the_window_edge_drags_and_presses_the_terminal_scrollbar(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton, point};
    let (workbench, id, cx) = terminal_with_output_at_the_right_edge(cx);
    let gutter = cx.debug_bounds("edge-scrollbar-gutter").expect("the panel's card meets the window's right edge");
    let (track, slider) = scrollbar_bounds(&workbench, id, cx);
    let x = gutter.right() - px(1.);
    cx.simulate_mouse_move(point(x, track.top() + px(10.)), None, Modifiers::none());
    let revealed = workbench.read_with(cx, |workbench, _| workbench.terminal_view.scrollbar_edge_hovered == Some(id));

    let thumb_y = slider.bottom() - px(1.);
    let before_grab = viewport_y(&workbench, id, cx);
    cx.simulate_mouse_down(point(x, thumb_y), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let after_grab = viewport_y(&workbench, id, cx);
    cx.simulate_mouse_move(point(x, thumb_y + px(5.)), Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(point(x, thumb_y + px(5.)), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let after_drag = viewport_y(&workbench, id, cx);

    let track_y = track.bottom() - px(1.);
    cx.simulate_mouse_down(point(x, track_y), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let paged = viewport_y(&workbench, id, cx) > after_drag;
    cx.simulate_mouse_up(point(x, track_y), MouseButton::Left, Modifiers::none());

    assert_eq!((revealed, after_grab != before_grab, after_drag > after_grab, paged), (true, false, true, true), "revealed, jumped, scrolled, paged");
}

/// xterm's scrollbar in the terminal itself: shown while the pointer is over the terminal, the slider dragged, a press
/// on the track centers the slider on the pointer (abstractScrollbar.ts `getDesiredScrollPositionFromOffset`) and
/// takes no selection.
#[gpui::test]
fn the_terminal_scrollbar_drags_and_takes_track_presses(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton, point};
    let (workbench, id, cx) = terminal_with_output_at_the_right_edge(cx);
    let (track, slider) = scrollbar_bounds(&workbench, id, cx);
    let x = track.center().x;
    cx.simulate_mouse_move(point(x, slider.center().y), None, Modifiers::none());
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.terminal_view.hovered), Some(id), "the pointer over the track is over the terminal");

    cx.simulate_mouse_down(point(x, slider.center().y), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(viewport_y(&workbench, id, cx), 0, "a press on the slider does not jump");
    cx.simulate_mouse_move(point(x, slider.center().y + px(40.)), Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(point(x, slider.center().y + px(40.)), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(viewport_y(&workbench, id, cx) > 0, "the drag scrolls down");

    cx.simulate_mouse_down(point(x, track.bottom() - px(1.)), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(point(x, track.bottom() - px(1.)), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let (offset, selected) = workbench.read_with(cx, |workbench, _| {
        let term = &workbench.terminal_view.instance(id).unwrap().term;
        (term.display_offset(), term.selection_range().is_some())
    });
    assert_eq!((offset, selected), (0, false), "a press at the track's end reaches the bottom and selects nothing");
    cx.simulate_mouse_move(point(x, track.center().y), None, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(viewport_y(&workbench, id, cx), workbench.read_with(cx, |workbench, _| workbench.terminal_view.instance(id).unwrap().term.history_size()), "the release ended the drag");
}

/// GPUI on Linux names a dead key composition after the composed keysym ("aacute"), a name with no key code, which the
/// dispatch took for a lone modifier and dropped. xterm.js types its character from the keypress, as it does any
/// printable key.
#[gpui::test]
fn a_key_without_a_key_code_types_its_character(cx: &mut gpui::TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.update(|window, _| window.activate_window());
    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx));
    cx.run_until_parked();
    let typed = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.terminal_view.initial_hint_dismissed.contains(&workbench.terminal_view.instances[0].id));
    assert!(!typed(cx));
    let keystroke = gpui::Keystroke { modifiers: gpui::Modifiers::default(), key: "aacute".into(), key_char: Some("á".into()) };
    cx.update(|window, cx| window.dispatch_keystroke(keystroke, cx));
    cx.run_until_parked();
    assert!(typed(cx), "aacute reached the terminal");
}

#[gpui::test]
fn localized_terminal_actions_keep_the_terminal_title(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(1, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        let _pack = crate::nls::test_pack::set(serde_json::json!({
            "vs/workbench/contrib/terminal/browser/terminalActions": {
                "workbench.action.terminal.rename.prompt": "Podaj nazwę terminala"
            }
        }));
        let terminal = workbench.terminal_view.active_instance_id().unwrap();
        let title = workbench.terminal_view.instance(terminal).unwrap().title();
        workbench.execute_command("workbench.action.terminal.rename", Vec::new(), window, cx);
        let id = workbench.quick_inputs.find_id(|owner| matches!(owner, super::Owner::Terminal(super::TerminalInput::Rename(_)))).unwrap();
        let input = workbench.quick_inputs.get(id).unwrap();
        assert_eq!(input.prompt.as_deref(), Some("Podaj nazwę terminala"));
        assert_eq!(input.input_box.value, title);
    });
}

fn shell_profile(name: &str) -> super::ProfilePick {
    super::ProfilePick::Shell(crate::terminal::profiles::Profile {
        name: name.into(),
        path: name.into(),
        args: Vec::new(),
        env: Default::default(),
        icon: None,
        color: None,
        override_name: false,
        auto_detected: false,
        is_from_path: false,
    })
}

fn contributed_profile(extension_id: &str, title: &str) -> super::ProfilePick {
    super::ProfilePick::Contributed(super::ContributedProfile { extension_id: extension_id.into(), id: title.into(), title: title.into(), icon: None, color: None })
}

fn dropdown_items(actions: &[crate::menus::MenuAction]) -> Vec<String> {
    actions
        .iter()
        .map(|action| match action {
            crate::menus::MenuAction::Command { id, title, .. } => format!("{id} {title}"),
            crate::menus::MenuAction::Separator => "-".into(),
            crate::menus::MenuAction::Submenu { title, .. } => title.clone(),
        })
        .collect()
}

/// terminalMenus.ts `getTerminalActionBarArgs`: a create item and a split item per profile, the default one marked.
#[test]
fn the_new_terminal_dropdown_lists_each_profile_to_create_and_split() {
    let picks = [shell_profile("bash"), shell_profile("zsh\t"), contributed_profile("ms-python.python", "Python")];
    let (create, split) = super::profile_dropdown_actions(&picks, "bash");
    assert_eq!(dropdown_items(&create), ["workbench.action.terminal.newWithProfile/0 bash (Default)", "workbench.action.terminal.newWithProfile/1 zsh", "workbench.action.terminal.newWithProfile/2 Python"]);
    assert_eq!(dropdown_items(&split), ["workbench.action.terminal.split/0 bash (Default)", "workbench.action.terminal.split/1 zsh", "workbench.action.terminal.split/2 Python"]);
}

/// `splitProfiles` and `splitContributedProfiles`: the AI profiles come first, a separator after them only in the
/// create items.
#[test]
fn the_new_terminal_dropdown_puts_ai_profiles_first() {
    let picks = [shell_profile("bash"), shell_profile("Copilot CLI"), contributed_profile("anthropic.claude-code", "Agent"), contributed_profile("ms-python.python", "Python")];
    let (create, split) = super::profile_dropdown_actions(&picks, "");
    assert_eq!(dropdown_items(&create), ["workbench.action.terminal.newWithProfile/1 Copilot CLI", "workbench.action.terminal.newWithProfile/2 Agent", "-", "workbench.action.terminal.newWithProfile/0 bash", "workbench.action.terminal.newWithProfile/3 Python"]);
    assert_eq!(dropdown_items(&split), ["workbench.action.terminal.split/1 Copilot CLI", "workbench.action.terminal.split/2 Agent", "workbench.action.terminal.split/0 bash", "workbench.action.terminal.split/3 Python"]);
}

/// DEC mode 2026 synchronized output holds the previous viewport across partial chunks, skips redundant
/// terminal repaints while held, paints immediately when `?2026l` arrives (or when back-to-back frames
/// complete in one chunk), and falls back to releasing the hold after 1 second if `?2026l` never arrives.
#[gpui::test]
fn synchronized_output_holds_repaints_and_releases_on_end_or_timeout(cx: &mut gpui::TestAppContext) {
    use super::super::layout::Part;
    use super::super::part_view::CachedPart;

    let (workbench, cx) = workbench_with_terminals(0, cx);
    let launch = || crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
    let id = workbench.update_in(cx, |workbench, window, cx| {
        let id = workbench.add_terminal(launch(), None, window, cx);
        workbench.show_terminal_tab(window, cx);
        id
    });
    cx.run_until_parked();
    let panel = workbench.read_with(cx, |workbench, _| workbench.part_views[&CachedPart::Grid(Part::Panel)].clone());
    let panel_renders = |cx: &mut gpui::VisualTestContext| panel.read_with(cx, |part, _| part.renders);
    let row0 = |cx: &mut gpui::VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            workbench.terminal_view.instance(id).unwrap().term.viewport_rows()[0].iter().map(|cell| cell.c).collect::<String>().trim_end().to_owned()
        })
    };
    let held_and_timer = |cx: &mut gpui::VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            (workbench.terminal_view.instance(id).unwrap().term.is_render_held(), workbench.terminal_view.sync_output_timers.contains_key(&id))
        })
    };

    workbench.update_in(cx, |workbench, window, cx| workbench.terminal_data(id, b"frame1", window, cx));
    cx.run_until_parked();
    assert_eq!(row0(cx), "frame1");
    assert_eq!(held_and_timer(cx), (false, false));

    // Mid-frame chunks hold the previous frame, arm one watchdog timer, and suppress redundant repaints.
    let renders = panel_renders(cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.terminal_data(id, b"\x1b[?2026h\x1b[2J\x1b[Hpartial", window, cx));
    cx.run_until_parked();
    assert_eq!(held_and_timer(cx), (true, true));
    assert_eq!(row0(cx), "frame1");
    assert_eq!(panel_renders(cx), renders, "starting a sync hold suppresses mid-frame repaint");

    workbench.update_in(cx, |workbench, window, cx| workbench.terminal_data(id, b" more", window, cx));
    cx.run_until_parked();
    assert_eq!(held_and_timer(cx), (true, true));
    assert_eq!(row0(cx), "frame1");
    assert_eq!(panel_renders(cx), renders, "subsequent mid-frame chunks suppress repaints");

    // Closing `?2026l` cancels the watchdog and reveals the complete frame in one repaint.
    workbench.update_in(cx, |workbench, window, cx| workbench.terminal_data(id, b"!\x1b[?2026l", window, cx));
    cx.run_until_parked();
    assert_eq!(held_and_timer(cx), (false, false));
    assert_eq!(row0(cx), "partial more!");
    assert_eq!(panel_renders(cx), renders + 1, "ending a sync hold triggers one atomic repaint");

    // A missing `?2026l` is released after the 1-second safety timeout, and later mid-frame chunks do not slide the deadline.
    let renders = panel_renders(cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.terminal_data(id, b"\x1b[?2026h\x1b[2J\x1b[Hstuck", window, cx));
    cx.run_until_parked();
    assert_eq!(held_and_timer(cx), (true, true));
    assert_eq!(row0(cx), "partial more!");
    assert_eq!(panel_renders(cx), renders);
    cx.executor().advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    let before_mid_chunk = panel_renders(cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.terminal_data(id, b"!", window, cx));
    cx.run_until_parked();
    assert_eq!(panel_renders(cx), before_mid_chunk, "mid-frame chunk after 500ms still suppresses repaint");
    cx.executor().advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();
    assert_eq!(held_and_timer(cx), (true, true));
    assert_eq!(row0(cx), "partial more!");
    let before_timeout = panel_renders(cx);
    cx.executor().advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(held_and_timer(cx), (false, false));
    assert_eq!(row0(cx), "stuck!");
    assert!(panel_renders(cx) > before_timeout, "watchdog timeout releases the hold and repaints");

    // Back-to-back frames in one chunk latch the finished frame, arm a fresh watchdog, and paint once without starvation.
    let renders = panel_renders(cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.terminal_data(id, b"\x1b[?2026h\x1b[2J\x1b[HframeA\x1b[?2026l\x1b[?2026h\x1b[2J\x1b[HpartialB", window, cx));
    cx.run_until_parked();
    assert_eq!(held_and_timer(cx), (true, true));
    assert_eq!(row0(cx), "frameA");
    assert_eq!(panel_renders(cx), renders + 1, "back-to-back frames paint the completed latched frame");

    workbench.update_in(cx, |workbench, window, cx| workbench.reuse_terminal(id, launch(), "", window, cx));
    assert_eq!(held_and_timer(cx), (false, false));
}

/// macOS: the input method gets every key that only types text (Vietnamese Telex, OpenKey, Korean), as xterm.js's
/// textarea does; an unbound Option dead key can start an accent when Option is not Meta.
#[cfg(target_os = "macos")]
#[gpui::test]
fn macos_printable_keys_are_left_to_the_ime(cx: &mut gpui::TestAppContext) {
    use gpui::{KeyDownEvent, Keystroke, Modifiers, PlatformInput};

    let (workbench, cx) = workbench_with_terminals(1, cx);
    cx.update(|window, _| window.activate_window());
    let key_down = |cx: &mut gpui::VisualTestContext, key: &str, text: Option<&str>, modifiers: Modifiers| {
        let keystroke = Keystroke { key: key.into(), key_char: text.map(Into::into), modifiers };
        let event = KeyDownEvent { keystroke, is_held: false, prefer_character_input: false };
        cx.update(|window, cx| window.dispatch_event(PlatformInput::KeyDown(event), cx).propagate)
    };
    for (key, text, modifiers) in [("a", Some("a"), Modifiers::none()), ("a", Some("A"), Modifiers::shift()), ("space", Some(" "), Modifiers::none()), ("aacute", Some("á"), Modifiers::none()), ("e", Some("´"), Modifiers::alt())] {
        assert!(key_down(cx, key, text, modifiers), "{key} goes on to the input method");
    }
    for (key, text, modifiers) in [("c", Some("c"), Modifiers::control()), ("enter", None, Modifiers::none()), ("backspace", None, Modifiers::none()), ("up", None, Modifiers::none()), ("escape", None, Modifiers::none()), ("space", Some(" "), Modifiers::alt())] {
        assert!(!key_down(cx, key, text, modifiers), "the terminal keeps {key}");
    }
    let option_e = Keystroke { key: "e".into(), key_char: Some("´".into()), modifiers: Modifiers::alt() };
    assert!(!super::ime::leaves_to_ime(&option_e, true));
    assert_eq!(crate::terminal::keys::evaluate(&option_e, false, true), crate::terminal::keys::KeyResult::Send("\x1be".into()));
    // A plain key bound to a command the shell does not skip is typed, as before, not left to the input method.
    let received = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let sink = received.clone();
    workbench.update_in(cx, |workbench, window, cx| {
        let bound = crate::keybindings::Item::new(crate::keybindings::parse_keybinding("shift+a"), "x", None, None, false);
        workbench.set_user_keybindings(vec![bound]);
        let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
        let id = workbench.add_terminal(launch, None, window, cx);
        workbench.terminal_view.instance_mut(id).unwrap().process_input = Some(Box::new(move |text| sink.borrow_mut().push_str(text)));
        workbench.show_terminal_tab(window, cx);
    });
    cx.run_until_parked();
    assert!(!key_down(cx, "a", Some("A"), Modifiers::shift()));
    assert_eq!(*received.borrow(), "A", "the terminal types a bound plain key");
    cx.simulate_keystrokes("x");
    assert_eq!(*received.borrow(), "Ax", "an unbound plain key reaches the input handler once");
    workbench.update(cx, |workbench, _| workbench.terminal_view.active_instance_mut().unwrap().waiting_on_exit = true);
    assert!(!key_down(cx, "a", Some("a"), Modifiers::none()), "any key closes a task terminal that waits on exit");
}

/// rscode#1580, keyboardService.ts: a program that asked for the kitty keyboard protocol tells Shift+Enter from Enter
/// and gets releases once it wants event types; `enableKittyKeyboardProtocol` off keeps the xterm sequences.
#[gpui::test]
fn a_program_gets_the_kitty_keyboard_protocol_it_asked_for(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(1, cx);
    cx.update(|window, _| window.activate_window());
    let received = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let sink = received.clone();
    let id = workbench.update_in(cx, |workbench, window, cx| {
        let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
        let id = workbench.add_terminal(launch, None, window, cx);
        workbench.terminal_view.instance_mut(id).unwrap().process_input = Some(Box::new(move |text| sink.borrow_mut().push_str(text)));
        workbench.show_terminal_tab(window, cx);
        id
    });
    cx.run_until_parked();
    let output = |data: &[u8], cx: &mut gpui::VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.terminal_data(id, data, window, cx));
    let press = |key: &str, cx: &mut gpui::VisualTestContext| {
        received.borrow_mut().clear();
        cx.simulate_keystrokes(key);
        received.borrow().clone()
    };
    let release = |key: &str, cx: &mut gpui::VisualTestContext| {
        received.borrow_mut().clear();
        cx.simulate_event(gpui::KeyUpEvent { keystroke: crate::parse_keystroke(key).unwrap() });
        received.borrow().clone()
    };

    assert_eq!(press("shift-enter", cx), "\r");
    output(b"\x1b[>1u", cx);
    assert_eq!(press("shift-enter", cx), "\x1b[13;2u");
    assert_eq!(press("enter", cx), "\r");
    assert_eq!(press("escape", cx), "\x1b[27u");
    assert_eq!(press("x", cx), "x", "text goes on as text");
    // Ctrl+Shift+- on Linux and Windows, where GPUI's keystroke has no Shift.
    cx.simulate_modifiers_change(gpui::Modifiers { control: true, shift: true, ..Default::default() });
    assert_eq!(press("ctrl-_", cx), "\x1b[95;6u");
    cx.simulate_modifiers_change(gpui::Modifiers::none());
    assert_eq!(release("up", cx), "", "no releases without event types");
    output(b"\x1b[=3u", cx);
    assert_eq!(release("up", cx), "\x1b[1;1:3A");
    assert_eq!(release("enter", cx), "");
    // macOS: the app menu's keys are not the terminal's.
    #[cfg(target_os = "macos")]
    assert_eq!(press("cmd-h", cx), "");

    let user_data = std::env::temp_dir().join(format!("rscode-kitty-keyboard-{}", std::process::id()));
    workbench.update(cx, |workbench, cx| {
        let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user_data.clone(), None);
        workbench.settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
        workbench.update_configuration(&serde_json::json!({ "target": 2, "key": "terminal.integrated.enableKittyKeyboardProtocol", "value": false }), cx).unwrap();
        assert_eq!(workbench.terminal_view.instance(id).unwrap().term.kitty_keyboard_flags(), 0, "the setting reaches a terminal before it is drawn again");
    });
    std::fs::remove_dir_all(&user_data).unwrap();
    assert_eq!(press("shift-enter", cx), "\r");
    assert_eq!(release("up", cx), "");
}

/// Each test has its own in-memory user settings layer.
fn enable_smooth_scrolling(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) {
    workbench.read_with(cx, |workbench, _| {
        let mut user = config::model::ConfigurationModel::default();
        user.set_value("terminal.integrated.smoothScrolling", true.into());
        workbench.settings.lock().unwrap().configuration.compare_and_update_local_user(user);
    });
}

fn terminal_with_smooth_scrolling(cx: &mut gpui::TestAppContext) -> (gpui::Entity<Workbench>, u32, &mut gpui::VisualTestContext) {
    let (workbench, id, cx) = terminal_with_output_at_the_right_edge(cx);
    enable_smooth_scrolling(&workbench, cx);
    (workbench, id, cx)
}

fn wheel(workbench: &gpui::Entity<Workbench>, id: u32, lines: f32, cx: &mut gpui::VisualTestContext) {
    let position = workbench.read_with(cx, |workbench, _| workbench.terminal_view.pane_bounds[&id].center());
    cx.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Lines(gpui::point(0., lines)), ..Default::default() });
    cx.run_until_parked();
}

fn advance_scroll(ms: u64, cx: &mut gpui::VisualTestContext) {
    cx.executor().advance_clock(std::time::Duration::from_millis(ms));
    cx.run_until_parked();
}

/// rscode#99, xtermTerminal.ts `_updateSmoothScrolling` and `RenderConstants.SmoothScrollDuration`.
#[gpui::test]
fn a_physical_mouse_wheel_scrolls_the_terminal_smoothly_with_smooth_scrolling(cx: &mut gpui::TestAppContext) {
    let (workbench, id, cx) = terminal_with_smooth_scrolling(cx);
    let start = viewport_y(&workbench, id, cx);
    wheel(&workbench, id, -3., cx);
    advance_scroll(40, cx);
    let middle = viewport_y(&workbench, id, cx);
    advance_scroll(88, cx);
    let end = viewport_y(&workbench, id, cx);
    assert!(start < middle && middle < end, "viewport_y {middle} strictly between {start} and {end} at 40 ms");
    assert!(workbench.read_with(cx, |workbench, _| workbench.terminal_view.smooth_scrolling.is_empty()));
    advance_scroll(300, cx);
    assert_eq!(viewport_y(&workbench, id, cx), end);
}

#[gpui::test]
fn a_physical_mouse_wheel_scrolls_the_terminal_at_once_without_smooth_scrolling(cx: &mut gpui::TestAppContext) {
    let (workbench, id, cx) = terminal_with_output_at_the_right_edge(cx);
    wheel(&workbench, id, -3., cx);
    let landed = viewport_y(&workbench, id, cx);
    assert!(landed > 0);
    advance_scroll(300, cx);
    assert_eq!(viewport_y(&workbench, id, cx), landed);
}

#[gpui::test]
fn a_trackpad_scroll_scrolls_the_terminal_at_once_with_smooth_scrolling(cx: &mut gpui::TestAppContext) {
    let (workbench, id, cx) = terminal_with_smooth_scrolling(cx);
    wheel(&workbench, id, -3., cx);
    let position = workbench.read_with(cx, |workbench, _| workbench.terminal_view.pane_bounds[&id].center());
    cx.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-800.))), ..Default::default() });
    cx.run_until_parked();
    let landed = viewport_y(&workbench, id, cx);
    assert!(landed > 0);
    assert!(workbench.read_with(cx, |workbench, _| workbench.terminal_view.smooth_scrolling.is_empty()));
    advance_scroll(300, cx);
    assert_eq!(viewport_y(&workbench, id, cx), landed);
}

/// scrollable.ts `combine` restarts from the displayed row even when the target is the original starting row.
#[gpui::test]
fn a_second_physical_notch_mid_animation_restarts_from_the_current_position(cx: &mut gpui::TestAppContext) {
    let (workbench, id, cx) = terminal_with_smooth_scrolling(cx);
    wheel(&workbench, id, -3., cx);
    advance_scroll(40, cx);
    let middle = viewport_y(&workbench, id, cx);
    assert!(middle > 0);
    wheel(&workbench, id, 3., cx);
    assert_eq!(viewport_y(&workbench, id, cx), middle);
    advance_scroll(128, cx);
    assert_eq!(viewport_y(&workbench, id, cx), 0);
    assert!(workbench.read_with(cx, |workbench, _| workbench.terminal_view.smooth_scrolling.is_empty()));
}

#[gpui::test]
fn a_late_notch_extends_the_terminal_scroll_past_the_first_deadline(cx: &mut gpui::TestAppContext) {
    let (workbench, id, cx) = terminal_with_smooth_scrolling(cx);
    wheel(&workbench, id, -3., cx);
    advance_scroll(112, cx);
    let first = viewport_y(&workbench, id, cx);
    wheel(&workbench, id, -3., cx);
    advance_scroll(16, cx);
    let middle = viewport_y(&workbench, id, cx);
    advance_scroll(112, cx);
    let end = viewport_y(&workbench, id, cx);
    assert!(first < middle && middle < end, "the second notch jumped at the first deadline: {first}, {middle}, {end}");
}

#[gpui::test]
fn smooth_scrolling_preserves_alternate_screen_arrows_and_mouse_reports(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(0, cx);
    enable_smooth_scrolling(&workbench, cx);
    let input = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let id = workbench.update_in(cx, |workbench, window, cx| {
        let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
        let id = workbench.add_terminal(launch, None, window, cx);
        workbench.show_terminal_tab(window, cx);
        let sink = input.clone();
        workbench.terminal_view.instance_mut(id).unwrap().process_input = Some(Box::new(move |data| sink.borrow_mut().push_str(data)));
        workbench.terminal_data(id, b"\x1b[?1049h\x1b[?1007h", window, cx);
        id
    });
    cx.run_until_parked();
    wheel(&workbench, id, -3., cx);
    assert!(input.take().starts_with("\x1b[B"));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.terminal_data(id, b"\x1b[?1000h\x1b[?1006h", window, cx);
    });
    wheel(&workbench, id, 3., cx);
    assert!(input.take().starts_with("\x1b[<64;"));
    assert!(workbench.read_with(cx, |workbench, _| workbench.terminal_view.smooth_scrolling.is_empty()));
}

#[gpui::test]
fn a_trackpad_delta_is_added_to_the_pending_wheel_destination(cx: &mut gpui::TestAppContext) {
    let (workbench, id, cx) = terminal_with_smooth_scrolling(cx);
    let (position, cell) = workbench.read_with(cx, |workbench, _| {
        let view = &workbench.terminal_view;
        (view.pane_bounds[&id].center(), view.metrics.as_ref().unwrap().cell_height)
    });
    // Start exactly 10 rows of motion. At a 20 px cell this is Lines(-4) followed by Pixels(-47).
    wheel(&workbench, id, -10. * cell / super::SCROLL_WHEEL_SENSITIVITY, cx);
    let delta = -2.9375 * cell * 40. / super::SCROLL_WHEEL_SENSITIVITY;
    cx.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(delta))), ..Default::default() });
    cx.run_until_parked();
    assert_eq!(viewport_y(&workbench, id, cx), 13);
    advance_scroll(128, cx);
    assert_eq!(viewport_y(&workbench, id, cx), 13);
}

#[gpui::test]
fn an_outward_trackpad_delta_keeps_the_pending_wheel_animation_at_the_boundary(cx: &mut gpui::TestAppContext) {
    let (workbench, id, cx) = terminal_with_smooth_scrolling(cx);
    wheel(&workbench, id, -1000., cx);
    let (position, bottom) = workbench.read_with(cx, |workbench, _| {
        let view = &workbench.terminal_view;
        (view.pane_bounds[&id].center(), view.instance(id).unwrap().term.history_size())
    });
    cx.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-81.))), ..Default::default() });
    cx.run_until_parked();
    assert_eq!(viewport_y(&workbench, id, cx), 0);
    advance_scroll(40, cx);
    let middle = viewport_y(&workbench, id, cx);
    assert!(0 < middle && middle < bottom);
    advance_scroll(88, cx);
    assert_eq!(viewport_y(&workbench, id, cx), bottom);
}

#[gpui::test]
fn disabling_smooth_scrolling_keeps_the_current_wheel_animation(cx: &mut gpui::TestAppContext) {
    let (workbench, id, cx) = terminal_with_smooth_scrolling(cx);
    wheel(&workbench, id, -3., cx);
    let target = workbench.read_with(cx, |workbench, _| {
        let mut user = config::model::ConfigurationModel::default();
        user.set_value("terminal.integrated.smoothScrolling", false.into());
        workbench.settings.lock().unwrap().configuration.compare_and_update_local_user(user);
        workbench.terminal_view.smooth_scrolling[&id].animation.to.0 as usize
    });
    advance_scroll(40, cx);
    let middle = viewport_y(&workbench, id, cx);
    assert!(0 < middle && middle < target);
    advance_scroll(88, cx);
    assert_eq!(viewport_y(&workbench, id, cx), target);
    wheel(&workbench, id, -3., cx);
    assert!(viewport_y(&workbench, id, cx) > target);
    assert!(workbench.read_with(cx, |workbench, _| workbench.terminal_view.smooth_scrolling.is_empty()));
}

/// scrollable.ts setScrollPositionNow cancels a pending animation even at the same row.
#[gpui::test]
fn pressing_the_terminal_slider_before_the_first_frame_stops_smooth_scrolling(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton};
    let (workbench, id, cx) = terminal_with_smooth_scrolling(cx);
    let (_, slider) = scrollbar_bounds(&workbench, id, cx);
    let press = slider.center();
    cx.simulate_mouse_move(press, None, Modifiers::none());
    wheel(&workbench, id, -3., cx);
    assert!(workbench.read_with(cx, |workbench, _| workbench.terminal_view.smooth_scrolling.contains_key(&id)));
    cx.simulate_mouse_move(press, None, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let above = press - gpui::point(px(0.), px(20.));
    cx.simulate_mouse_move(above, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(above, MouseButton::Left, Modifiers::none());
    advance_scroll(128, cx);
    assert_eq!(viewport_y(&workbench, id, cx), 0);
}

#[gpui::test]
fn immediate_scroll_and_input_supersede_the_first_smooth_scrolling_frame(cx: &mut gpui::TestAppContext) {
    let (workbench, id, cx) = terminal_with_smooth_scrolling(cx);
    let run = |command: &str, cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| workbench.execute_command(command, Vec::new(), window, cx));
        cx.run_until_parked();
    };
    wheel(&workbench, id, -3., cx);
    run("workbench.action.terminal.scrollToTop", cx);
    advance_scroll(128, cx);
    assert_eq!(viewport_y(&workbench, id, cx), 0);
    run("workbench.action.terminal.scrollToBottom", cx);
    let bottom = viewport_y(&workbench, id, cx);
    wheel(&workbench, id, 3., cx);
    workbench.update(cx, |workbench, _| workbench.terminal_view.instance_mut(id).unwrap().input("x"));
    advance_scroll(128, cx);
    assert_eq!(viewport_y(&workbench, id, cx), bottom);
}

#[gpui::test]
fn reusing_a_terminal_retires_its_smooth_scrolling_task(cx: &mut gpui::TestAppContext) {
    let (workbench, id, cx) = terminal_with_smooth_scrolling(cx);
    wheel(&workbench, id, -3., cx);
    workbench.update_in(cx, |workbench, window, cx| {
        assert!(workbench.terminal_view.smooth_scrolling.contains_key(&id));
        let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
        workbench.reuse_terminal(id, launch, "", window, cx);
        assert!(workbench.terminal_view.smooth_scrolling.is_empty());
    });
}

/// terminalInstance.ts `_setShellIntegrationContextKey` and `setShellType`: `terminalShellIntegrationEnabled` holds
/// while the focused terminal's shell integration is VS Code's, not out of focus; `terminalShellType` is the active
/// terminal's detected shell, unset while unknown.
#[gpui::test]
fn the_focused_terminal_tells_its_shell_integration_and_shell_type(cx: &mut gpui::TestAppContext) {
    let (workbench, cx) = workbench_with_terminals(1, cx);
    // The state is set beside the read: the test's real shell reports its own process title and sequences meanwhile.
    let keys = |vscode: bool, shell_type: Option<&'static str>, cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, _| {
            let id = workbench.terminal_view.group_instances()[0][0];
            let instance = workbench.terminal_view.instance_mut(id).unwrap();
            instance.shell_integration.vscode = vscode;
            instance.shell_type = shell_type;
            let context = workbench.key_context(window);
            (context.get("terminalShellIntegrationEnabled").cloned(), context.get("terminalShellType").cloned())
        })
    };
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.terminal_view.focus, cx));
    cx.run_until_parked();
    assert_eq!(keys(false, None, cx), (Some(serde_json::json!(false)), None));
    assert_eq!(keys(true, Some("bash"), cx), (Some(serde_json::json!(true)), Some(serde_json::json!("bash"))));
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.editor_focus, cx));
    cx.run_until_parked();
    assert_eq!(keys(true, Some("zsh"), cx), (Some(serde_json::json!(false)), Some(serde_json::json!("zsh"))));
}
