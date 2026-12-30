use std::path::{Path, PathBuf};

use exthost::scan::scan_extension;
use gpui::{MouseButton, TestAppContext, VisualTestContext, point, px};
use serde_json::json;

use crate::editor::{Position, Selection};
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::menus::MenuAction;
use crate::theme::load_theme;
use crate::workbench::Workbench;
use crate::workbench::editor_view::MouseDown;

fn workbench_with<'a>(name: &str, files: &[&str], cx: &'a mut TestAppContext) -> (PathBuf, gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let paths: Vec<PathBuf> = files.iter().map(|file| dir.join(file)).collect();
    for path in &paths {
        std::fs::write(path, "hello world\nsecond line").unwrap();
    }
    let keybindings = dir.join("keybindings.json");
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.skip_dialogs = true;
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), keybindings);
        for path in &paths {
            workbench.open_file(path.clone(), true, window, cx);
        }
        workbench
    });
    cx.run_until_parked();
    (dir, workbench, cx)
}

fn menu_titles(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
    workbench.read_with(cx, |workbench, _| {
        let menu = workbench.context_menu.as_ref().expect("a context menu shows");
        menu.levels[0].actions
            .iter()
            .map(|action| match action {
                MenuAction::Command { title, enabled: true, .. } => title.clone(),
                MenuAction::Command { title, .. } => format!("({title})"),
                MenuAction::Submenu { title, .. } => format!("{title} >"),
                _ => "---".into(),
            })
            .collect()
    })
}

fn open_names(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
    workbench.read_with(cx, |workbench, _| workbench.editors.editors.iter().map(|editor| editor.document().name()).collect())
}

#[gpui::test]
fn the_editor_menu_moves_the_cursor_to_the_pointer_unless_a_selection_holds_it(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("editor-menu", &["a.txt"], cx);
    let pointer = point(px(400.), px(200.));
    workbench.update_in(cx, |workbench, window, cx| workbench.show_editor_context_menu(1, 3.2, pointer, window, cx));
    assert_eq!(menu_titles(&workbench, cx), ["(Go to Definition)", "(Go to Declaration)", "(Go to Type Definition)", "(Go to Implementations)", "(Go to References)", "Peek >", "---", "Change All Occurrences", "Refactor...", "Toggle Block Comment Around Lines", "---", "Cut", "Copy", "Paste", "---", "Command Palette..."]);
    let selections = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selections.clone());
    assert_eq!(selections(cx), [Selection::caret(Position::new(1, 3))]);
    cx.simulate_keystrokes("escape");

    let selected = Selection { anchor: Position::new(0, 0), head: Position::new(0, 5) };
    workbench.update(cx, |workbench, _| workbench.editors.active_mut().unwrap().selections = vec![selected]);
    workbench.update_in(cx, |workbench, window, cx| workbench.show_editor_context_menu(0, 5.0, pointer, window, cx));
    assert_eq!(selections(cx), [selected]);
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.context_menu.is_some() && !workbench.editor_focus.is_focused(window)));
    cx.simulate_keystrokes("escape");
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.context_menu.is_none() && workbench.editor_focus.is_focused(window)));
}

#[gpui::test]
fn a_right_click_on_injected_text_shows_no_menu_and_keeps_the_selection(cx: &mut TestAppContext) {
    use crate::editor::injected_text::{InjectedText, InjectionOwner, WrapWidth};
    let (_dir, workbench, cx) = workbench_with("editor-menu-injected", &["a.txt"], cx);
    let hint = InjectedText { position: Position::new(0, 5), columns: 4., content: "hint".into(), wrap: WrapWidth::Chars, owner: InjectionOwner::DecorationContent, id: 1, at_range_start: false };
    workbench.update(cx, |workbench, _| workbench.editors.active_mut().unwrap().injected_text = vec![hint]);
    let selections = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selections.clone());
    let pointer = point(px(400.), px(200.));
    let char_width = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().line_layout(0).x(1));

    workbench.update_in(cx, |workbench, window, cx| workbench.show_text_context_menu(0, char_width * 6.5, pointer, window, cx));
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_none()));
    assert_eq!(selections(cx), [Selection::caret(Position::new(0, 0))]);

    workbench.update_in(cx, |workbench, window, cx| workbench.show_text_context_menu(0, char_width * 10.2, pointer, window, cx));
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_some()));
    assert_eq!(selections(cx), [Selection::caret(Position::new(0, 6))]);
}

#[gpui::test]
fn the_tab_menu_closes_around_the_right_clicked_editor(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("tab-menu", &["a.txt", "b.txt", "c.txt", "d.txt"], cx);
    let pointer = super::point_anchor(point(px(200.), px(50.)));
    workbench.update_in(cx, |workbench, window, cx| workbench.show_tab_context_menu(1, pointer, window, cx));
    assert_eq!(menu_titles(&workbench, cx), ["Close", "Close Others", "Close to the Right", "Close Saved", "Close All", "---", "Copy Path", "Copy Relative Path", "---", "Reopen Editor With...", "---", "Reveal in Finder", "Reveal in Explorer View", "---", "(Keep Open)", "Pin", "---", "Split Right", "Split & Move >", "---", "Move into New Window", "Copy into New Window"]);
    cx.simulate_keystrokes("escape");
    workbench.update_in(cx, |workbench, window, cx| workbench.show_tab_context_menu(3, pointer, window, cx));
    assert_eq!(menu_titles(&workbench, cx)[2], "(Close to the Right)");
    cx.simulate_keystrokes("escape");

    let run = |command: &str, editor_index: usize, cx: &mut VisualTestContext| {
        let args = vec![json!({ "scheme": "file", "path": "" }), json!({ "groupId": 0, "editorIndex": editor_index })];
        workbench.update_in(cx, |workbench, window, cx| workbench.execute_command(command, args, window, cx));
        cx.run_until_parked();
    };
    run("workbench.action.closeEditorsToTheRight", 2, cx);
    assert_eq!(open_names(&workbench, cx), ["a.txt", "b.txt", "c.txt"]);
    run("workbench.action.closeActiveEditor", 0, cx);
    assert_eq!(open_names(&workbench, cx), ["b.txt", "c.txt"]);
    run("workbench.action.closeOtherEditors", 1, cx);
    assert_eq!(open_names(&workbench, cx), ["c.txt"]);

    // Close Saved leaves a dirty editor; Close All asks for it (Don't Save while dialogs are skipped).
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        window.focus(&workbench.editor_focus, cx);
    });
    cx.simulate_input("x");
    run("workbench.action.closeUnmodifiedEditors", 0, cx);
    assert_eq!(open_names(&workbench, cx), ["a.txt"]);
    run("workbench.action.closeEditorsInGroup", 0, cx);
    assert!(open_names(&workbench, cx).is_empty());
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "hello world\nsecond line");
}

/// editor.contribution.ts: the editor title's `...` and the empty group's context menu.
#[gpui::test]
fn the_title_more_menu_and_the_empty_group_menu_show_their_items(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("title-more", &["a.txt"], cx);
    let anchor = gpui::Bounds::new(point(px(900.), px(40.)), gpui::size(px(22.), px(22.)));
    workbench.update_in(cx, |workbench, window, cx| workbench.show_editor_title_menu(anchor, false, window, cx));
    assert_eq!(menu_titles(&workbench, cx), ["Show Opened Editors", "---", "Close All", "Close Saved", "---", "Enable Preview Editors", "---", "Lock Group", "---", "Configure Editors"]);
    let group = workbench.read_with(cx, |workbench, _| workbench.editor_group_id());
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editor_groups.title_menu_group), Some(group));
    cx.simulate_keystrokes("escape");

    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.closeEditorsInGroup", vec![], window, cx)));
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| workbench.show_empty_group_context_menu(group, point(px(400.), px(300.)), window, cx));
    assert_eq!(menu_titles(&workbench, cx), ["New Text File", "Open File...", "---", "New Terminal", "---", "Split Up", "Split Down", "Split Left", "Split Right", "---", "New Window", "---", "Lock Group"]);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editor_groups.title_menu_group), None);
}

/// multiEditorTabsControl.ts and editor.contribution.ts: a right press in the tab bar off a tab shows
/// `MenuId.EditorTabsBarContext`; its Tab Bar submenu checks the `workbench.editor.showTabs` value.
#[gpui::test]
fn the_tab_bar_menu_switches_the_tabs_mode(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("tabs-bar-menu", &["a.txt"], cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let strip = cx.debug_bounds("editor-tab-strip").expect("the tab strip");
    let tab_close = cx.debug_bounds("tab-action-0").expect("the tab's close action");
    cx.simulate_mouse_down(point(tab_close.right() + px(40.), strip.center().y), gpui::MouseButton::Right, gpui::Modifiers::none());
    assert_eq!(menu_titles(&workbench, cx), ["New Text File", "Open File...", "---", "New Terminal", "---", "Split Up", "Split Down", "Split Left", "Split Right", "---", "Move into New Window", "Copy into New Window", "---", "Tab Bar >", "Editor Actions Position >", "---", "Configure Tabs"]);
    let tab_bar = workbench.read_with(cx, |workbench, _| match &workbench.context_menu.as_ref().unwrap().levels[0].actions[13] {
        MenuAction::Submenu { actions, .. } => actions.clone(),
        other => panic!("Tab Bar is a submenu: {other:?}"),
    });
    let checked: Vec<_> = tab_bar.iter().map(|action| match action {
        MenuAction::Command { id, title, checked, .. } => (id.as_str(), title.as_str(), *checked),
        other => panic!("{other:?}"),
    }).collect();
    assert_eq!(checked, [("workbench.action.showMultipleEditorTabs", "Multiple Tabs", true), ("workbench.action.showEditorTab", "Single Tab", false), ("workbench.action.hideEditorTabs", "Hidden", false)]);
}

fn double_click(position: gpui::Point<gpui::Pixels>, cx: &mut VisualTestContext) {
    for click_count in [1, 2] {
        cx.simulate_event(gpui::MouseDownEvent { position, modifiers: gpui::Modifiers::none(), button: MouseButton::Left, click_count, first_mouse: false });
        cx.simulate_event(gpui::MouseUpEvent { position, modifiers: gpui::Modifiers::none(), button: MouseButton::Left, click_count });
    }
    cx.run_until_parked();
}

/// multiEditorTabsControl.ts: a double click on the tabs container itself opens a pinned untitled editor after the last
/// tab (rscode#908); one on a tab only pins it.
#[gpui::test]
fn a_double_click_on_the_tab_bar_opens_an_untitled_editor_at_its_end(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("tab-bar-double-click", &["a.txt", "b.txt"], cx);
    let active = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| (editor.document().name(), editor.preview)).unwrap());
    // The first tab active: the new editor goes at the end, not right of it.
    workbench.update(cx, |workbench, cx| {
        workbench.editors.activate(0);
        workbench.editors_changed(cx);
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    double_click(cx.debug_bounds("editor-tab-0").expect("the first tab").center(), cx);
    assert_eq!(open_names(&workbench, cx), ["a.txt", "b.txt"], "a double click on a tab opens nothing");
    let strip = cx.debug_bounds("editor-tab-strip").expect("the tab strip");
    let empty = point(cx.debug_bounds("tab-action-1").expect("the last tab's close action").right() + px(40.), strip.center().y);
    double_click(empty, cx);
    assert_eq!(open_names(&workbench, cx), ["a.txt", "b.txt", "Untitled-1"]);
    assert_eq!(active(cx), ("Untitled-1".to_string(), false), "the new editor is active and pinned");
    std::fs::remove_dir_all(dir).unwrap();
}

/// multiEditorTabsControl.ts: with `workbench.editor.wrapTabs` a double click on the last row after its last tab opens
/// the untitled editor too (rscode#908), and one on the editor actions (actionViewItems.ts stops it) does not.
#[gpui::test]
fn a_double_click_on_the_wrapped_tab_bar_opens_an_untitled_editor(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..12).map(|index| format!("file-with-a-long-name-{index}.txt")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let (dir, workbench, cx) = workbench_with("wrapped-tab-bar-double-click", &names, cx);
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
    assert!(workbench.read_with(cx, |workbench, _| workbench.wrapped_title_height(workbench.editors.id).is_some()), "the tabs wrap");
    let toolbar = cx.debug_bounds("editor-tab-toolbar").expect("the editor actions");
    double_click(point(toolbar.left() + px(2.), toolbar.center().y), cx);
    assert_eq!(open_names(&workbench, cx).len(), 12, "a double click on the editor actions opens nothing");
    let last_close = cx.debug_bounds("tab-action-11").expect("the last tab's close action");
    assert!(last_close.right() + px(8.) < toolbar.left(), "the last row has room after its last tab");
    double_click(point((last_close.right() + toolbar.left()) / 2., last_close.center().y), cx);
    let open = open_names(&workbench, cx);
    assert_eq!((open.len(), open.last().map(String::as_str)), (13, Some("Untitled-1")));
    std::fs::remove_dir_all(dir).unwrap();
}

/// editorCommands.ts: Pin Editor sticks the editor (Cmd+K Shift+Enter toggles it), the group's mass closes leave it,
/// Cmd+W opens the next non-sticky editor instead (`preventPinnedEditorClose`), Close Pinned Editor closes it.
#[gpui::test]
fn pinned_editors_go_first_and_survive_the_mass_closes(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("pinned-tabs", &["a.txt", "b.txt", "c.txt"], cx);
    let sticky = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.editors.iter().map(|editor| editor.sticky).collect::<Vec<_>>());
    let active = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().name());
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.editor_focus, cx));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k shift-enter"));
    assert_eq!(open_names(&workbench, cx), ["c.txt", "a.txt", "b.txt"]);
    assert_eq!(sticky(cx), [true, false, false]);
    workbench.update_in(cx, |workbench, window, cx| workbench.show_tab_context_menu(0, super::point_anchor(point(px(200.), px(50.))), window, cx));
    assert!(menu_titles(&workbench, cx).contains(&"Unpin".to_string()));
    cx.simulate_keystrokes("escape");

    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-w"));
    assert_eq!(open_names(&workbench, cx).len(), 3, "the keyboard does not close a sticky editor");
    assert_eq!(active(cx), "b.txt", "the most recent non-sticky editor opens instead");
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.closeEditorsInGroup", vec![], window, cx)));
    cx.run_until_parked();
    assert_eq!(open_names(&workbench, cx), ["c.txt"]);
    workbench.update_in(cx, |workbench, window, cx| {
        window.focus(&workbench.editor_focus, cx);
        drop(workbench.execute_command("workbench.action.closeAllEditors", vec![], window, cx));
    });
    cx.run_until_parked();
    assert_eq!(open_names(&workbench, cx), ["c.txt"]);
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.editor_focus, cx));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k shift-enter"));
    assert_eq!(sticky(cx), [false], "the chord unpins a pinned editor");
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.pinEditor", vec![], window, cx)));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.closeActivePinnedEditor", vec![], window, cx)));
    cx.run_until_parked();
    assert!(open_names(&workbench, cx).is_empty());
}

#[gpui::test]
fn the_host_moves_and_closes_tabs_by_their_ids(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("editor-tabs", &["a.txt", "b.txt", "c.txt"], cx);
    let request = |method: &str, args: Vec<serde_json::Value>, cx: &mut VisualTestContext| {
        let request = exthost::session::ForwardedRequest { req: 1, proxy: "MainThreadEditorTabs", method: method.into(), args };
        let outcome = workbench.update_in(cx, |workbench, window, cx| workbench.handle_host_request(request, window, cx));
        let crate::commands::Outcome::Ready(result) = outcome else { panic!("{method} waits") };
        result
    };
    let id = |name: &str, cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| crate::host_sync::tab_id(0, workbench.editors.editors.iter().find(|editor| editor.document().name() == name).unwrap()))
    };
    let a = id("a.txt", cx);
    // An index past the tabs moves the tab last, and the move pins it.
    assert_eq!(request("$moveTab", vec![json!(a), json!(7), json!(0)], cx), Ok(json!(null)));
    assert_eq!(open_names(&workbench, cx), ["b.txt", "c.txt", "a.txt"]);
    assert!(workbench.read_with(cx, |workbench, _| !workbench.editors.editors[2].preview));
    assert!(request("$moveTab", vec![json!("missing"), json!(0), json!(0)], cx).is_err());
    // A view column past the last group adds a group beside it (`columnToEditorGroup`), and the tab moves there.
    let group_names = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let groups = workbench.groups_in_grid_order();
            groups.iter().map(|group| workbench.editors.group_tabs(*group).0.iter().map(|editor| editor.document().name()).collect::<Vec<_>>()).collect::<Vec<_>>()
        })
    };
    let c = id("c.txt", cx);
    assert_eq!(request("$moveTab", vec![json!(c), json!(0), json!(1)], cx), Ok(json!(null)));
    assert_eq!(group_names(cx), [vec!["b.txt", "a.txt"], vec!["c.txt"]]);
    let (second, c) = workbench.read_with(cx, |workbench, _| {
        let second = workbench.groups_in_grid_order()[1];
        (second, crate::host_sync::tab_id(second, &workbench.editors.group_tabs(second).0[0]))
    });
    assert_ne!(second, 0);
    // Back into the first group at index 1: the host's index, not after the active tab; the emptied group closes.
    assert_eq!(request("$moveTab", vec![json!(c), json!(1), json!(0)], cx), Ok(json!(null)));
    assert_eq!(group_names(cx), [vec!["b.txt", "c.txt", "a.txt"]]);

    let b = id("b.txt", cx);
    assert_eq!(request("$closeTab", vec![json!([b, a])], cx), Ok(json!(true)));
    assert_eq!(open_names(&workbench, cx), ["c.txt"]);
    assert_eq!(request("$closeGroup", vec![json!([0])], cx), Ok(json!(true)));
    assert!(open_names(&workbench, cx).is_empty());
}

/// mainThreadEditorTabs.ts `$closeTab` and `$closeGroup` close in every group they name, not only the first.
#[gpui::test]
fn the_host_closes_tabs_and_groups_in_every_named_group(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("editor-tabs-groups", &["a.txt", "b.txt", "c.txt", "d.txt"], cx);
    let request = |method: &str, args: Vec<serde_json::Value>, cx: &mut VisualTestContext| {
        let request = exthost::session::ForwardedRequest { req: 1, proxy: "MainThreadEditorTabs", method: method.into(), args };
        let outcome = workbench.update_in(cx, |workbench, window, cx| workbench.handle_host_request(request, window, cx));
        let crate::commands::Outcome::Ready(result) = outcome else { panic!("{method} waits") };
        result
    };
    let id = |name: &str, cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let group = workbench.groups_in_grid_order().into_iter().find(|group| workbench.editors.group_tabs(*group).0.iter().any(|editor| editor.document().name() == name)).unwrap();
            crate::host_sync::tab_id(group, workbench.editors.group_tabs(group).0.iter().find(|editor| editor.document().name() == name).unwrap())
        })
    };
    let group_names = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let groups = workbench.groups_in_grid_order();
            groups.iter().map(|group| workbench.editors.group_tabs(*group).0.iter().map(|editor| editor.document().name()).collect::<Vec<_>>()).collect::<Vec<_>>()
        })
    };
    for name in ["c.txt", "d.txt"] {
        let tab = id(name, cx);
        assert_eq!(request("$moveTab", vec![json!(tab), json!(9), json!(1)], cx), Ok(json!(null)));
    }
    assert_eq!(group_names(cx), [vec!["a.txt", "b.txt"], vec!["c.txt", "d.txt"]]);
    let (a, c) = (id("a.txt", cx), id("c.txt", cx));
    assert_eq!(request("$closeTab", vec![json!([a, c])], cx), Ok(json!(true)));
    assert_eq!(group_names(cx), [vec!["b.txt"], vec!["d.txt"]]);
    let groups = workbench.read_with(cx, |workbench, _| workbench.groups_in_grid_order());
    assert_eq!(request("$closeGroup", vec![json!(groups)], cx), Ok(json!(true)));
    assert!(open_names(&workbench, cx).is_empty());
}

#[gpui::test]
fn shift_f10_shows_the_editor_menu_below_the_cursor_without_moving_it(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("show-context-menu", &["a.txt"], cx);
    let cursor = Selection::caret(Position::new(1, 3));
    workbench.update(cx, |workbench, _| workbench.editors.active_mut().unwrap().set_selections(vec![cursor]));
    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("editor.action.showContextMenu", vec![], window, cx));
    assert_eq!(menu_titles(&workbench, cx), ["(Go to Definition)", "(Go to Declaration)", "(Go to Type Definition)", "(Go to Implementations)", "(Go to References)", "Peek >", "---", "Change All Occurrences", "Refactor...", "Toggle Block Comment Around Lines", "---", "Cut", "Copy", "Paste", "---", "Command Palette..."]);
    let (origin, anchor, selections) = workbench.update_in(cx, |workbench, window, _| (workbench.context_menu.as_ref().unwrap().levels[0].origin, workbench.cursor_anchor(window).unwrap(), workbench.editors.active().unwrap().selections.clone()));
    assert_eq!(selections, [cursor]);
    assert!(origin.x >= anchor.x - px(1.) && origin.y >= anchor.y - px(1.), "{origin:?} at {anchor:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn the_line_number_menu_selects_the_line_and_shows_contributed_items(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("line-number-menu", &["a.txt"], cx);
    let extension = exthost::scan::ScannedExtension {
        id: "test.lines".into(),
        location: dir.clone(),
        description: json!({ "contributes": {
            "commands": [{ "command": "lines.copy", "title": "Copy Line Link" }, { "command": "lines.other", "title": "Other Line" }],
            "menus": { "editor/lineNumber/context": [{ "command": "lines.copy", "when": "editorLineNumber == 2" }, { "command": "lines.other", "when": "editorLineNumber == 1" }] }
        } }).into(),
    };
    workbench.update(cx, |workbench, _| workbench.menus.extend(crate::menus::extension_menus(&[extension])));
    let pointer = point(px(30.), px(100.));
    workbench.update_in(cx, |workbench, window, cx| workbench.show_line_number_context_menu(1, pointer, true, window, cx));
    assert_eq!(menu_titles(&workbench, cx), ["Copy Line Link"]);
    let selections = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selections.clone());
    assert_eq!(selections, [Selection { anchor: Position::new(1, 0), head: Position::new(1, 11) }]);
    cx.simulate_keystrokes("escape");
    std::fs::remove_dir_all(dir).unwrap();
}

/// floatingMenu.ts: the floating toolbar shows the `editor/content` items whose `when` holds, from an extension with
/// the `contribEditorContentMenu` proposal.
#[gpui::test]
fn the_floating_menu_shows_contributed_editor_content_items(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("floating-menu", &["a.txt"], cx);
    let extension = exthost::scan::ScannedExtension {
        id: "test.content".into(),
        location: dir.clone(),
        description: json!({ "enabledApiProposals": ["contribEditorContentMenu"], "contributes": {
            "commands": [{ "command": "content.txt", "title": "Text Action" }, { "command": "content.md", "title": "Markdown Action" }],
            "menus": { "editor/content": [{ "command": "content.txt", "when": "resourceExtname == .txt" }, { "command": "content.md", "when": "resourceExtname == .md" }] }
        } }).into(),
    };
    workbench.update(cx, |workbench, _| workbench.menus.extend(crate::menus::extension_menus(&[extension])));
    let commands = workbench.update_in(cx, |workbench, window, _| {
        workbench.floating_menu_actions(workbench.editors.active().unwrap(), window).into_iter().map(|action| action.command).collect::<Vec<_>>()
    });
    assert_eq!(commands, ["content.txt"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn a_press_below_the_last_line_puts_the_cursor_at_its_end(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("press-below", &["a.txt"], cx);
    let lines = cx.debug_bounds("editor-view-lines").expect("the text area shows");
    let line_height = workbench.read_with(cx, |workbench, _| workbench.editors.viewport.line_height);
    let selections = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selections.clone());
    cx.simulate_click(point(lines.origin.x + px(16.), lines.origin.y + px(line_height / 2.)), gpui::Modifiers::none());
    assert_eq!(selections(cx), [Selection::caret(Position::new(0, 2))], "a press on a line stays on it");
    cx.simulate_click(point(lines.origin.x + px(16.), lines.origin.y + px(line_height * 5.)), gpui::Modifiers::none());
    assert_eq!(selections(cx), [Selection::caret(Position::new(1, 11))]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// 1.148 mouseTarget.ts `_hitTestMargin` and folding.css: a press in the line decorations lane off a decoration puts
/// the caret at the line's start, and only the folding chevron toggles its region.
#[gpui::test]
fn a_press_in_the_empty_decorations_lane_places_the_caret_and_only_the_chevron_folds(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("decorations-lane", &["a.txt"], cx);
    workbench.update(cx, |workbench, cx| {
        let edit = (Position::new(0, 0), Position::new(1, 11), "one\n  two\n  three\n\nfour".to_string(), false);
        workbench.editors.active_mut().unwrap().execute_edits(vec![edit], None, crate::editor::EditReason::Unknown("test"));
        cx.notify();
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    let lines = cx.debug_bounds("editor-view-lines").expect("the text area shows");
    let line_height = workbench.read_with(cx, |workbench, _| workbench.editors.viewport.line_height);
    let selections = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selections.clone());
    let collapsed = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().folding.has_hidden());
    let lane = |line: f32| point(lines.origin.x - px(3.), lines.origin.y + px(line_height * (line + 0.5)));

    cx.simulate_click(lane(4.), gpui::Modifiers::none());
    assert_eq!(selections(cx), [Selection::caret(Position::new(4, 0))], "the empty lane places the caret");
    cx.simulate_click(point(lines.origin.x + px(200.), lane(3.).y), gpui::Modifiers::none());
    assert_eq!(selections(cx), [Selection::caret(Position::new(3, 0))], "right of an empty line: its first column");
    cx.simulate_click(lane(0.), gpui::Modifiers::none());
    assert_eq!((selections(cx), collapsed(cx)), (vec![Selection::caret(Position::new(0, 0))], false), "beside the chevron: no fold");
    let chevron = cx.debug_bounds("fold-chevron-0").expect("line 0 starts a region");
    cx.simulate_click(chevron.center(), gpui::Modifiers::none());
    assert!(collapsed(cx), "the chevron folds");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn gutter_presses_select_whole_lines_and_drags_extend_them(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("gutter-select", &["a.txt"], cx);
    workbench.update(cx, |workbench, _| {
        let edit = (Position::new(0, 0), Position::new(1, 11), "one\ntwo\nthree\nfour".to_string(), false);
        workbench.editors.active_mut().unwrap().execute_edits(vec![edit], None, crate::editor::EditReason::Unknown("test"));
    });
    let selections = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selections.clone());
    let none = gpui::Modifiers::none();
    workbench.update(cx, |workbench, cx| workbench.gutter_line_select(1, none, false, true, cx));
    assert_eq!(selections(cx), [Selection { anchor: Position::new(1, 0), head: Position::new(2, 0) }]);
    workbench.update(cx, |workbench, cx| workbench.gutter_line_select(3, none, true, true, cx));
    assert_eq!(selections(cx), [Selection { anchor: Position::new(1, 0), head: Position::new(3, 4) }], "the last line ends at its end");
    workbench.update(cx, |workbench, cx| workbench.gutter_line_select(0, none, true, true, cx));
    assert_eq!(selections(cx), [Selection { anchor: Position::new(2, 0), head: Position::new(0, 0) }], "above, from the entering line's end");
    let alt = gpui::Modifiers { alt: true, ..none };
    workbench.update(cx, |workbench, cx| workbench.gutter_line_select(3, alt, false, true, cx));
    assert_eq!(selections(cx).len(), 2, "Alt adds a cursor selecting the line");
    let shift = gpui::Modifiers { shift: true, ..none };
    workbench.update(cx, |workbench, cx| {
        workbench.editors.active_mut().unwrap().set_selections(vec![Selection::caret(Position::new(0, 2))]);
        workbench.gutter_line_select(2, shift, true, true, cx);
    });
    assert_eq!(selections(cx), [Selection { anchor: Position::new(0, 2), head: Position::new(3, 0) }], "Shift extends from the cursor");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn text_clicks_select_words_lines_and_everything_and_drags_go_on_by_them(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("text-click-select", &["a.txt"], cx);
    let selections = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selections.clone());
    let press = |line: usize, visible: f32, count: usize, cx: &mut VisualTestContext| {
        workbench.update(cx, |workbench, cx| {
            workbench.selecting_text = Some(MouseDown { count, on_gutter: false });
            workbench.click_text(line, visible, gpui::Modifiers::none(), false, count, cx);
        });
    };
    let drag = |line: usize, visible: f32, cx: &mut VisualTestContext| workbench.update(cx, |workbench, cx| workbench.drag_select(line, visible, gpui::Modifiers::none(), cx));
    press(0, 2., 4, cx);
    assert_eq!(selections(cx), [Selection { anchor: Position::new(0, 0), head: Position::new(1, 11) }], "four clicks select everything");
    press(0, 7., 2, cx);
    assert_eq!(selections(cx), [Selection { anchor: Position::new(0, 6), head: Position::new(0, 11) }]);
    drag(1, 1., cx);
    assert_eq!(selections(cx), [Selection { anchor: Position::new(0, 6), head: Position::new(1, 6) }], "a double click's drag goes by words");
    press(1, 2., 3, cx);
    drag(0, 2., cx);
    assert_eq!(selections(cx), [Selection { anchor: Position::new(1, 11), head: Position::new(0, 0) }], "a triple click's drag goes by lines");
    std::fs::remove_dir_all(dir).unwrap();
}

/// mouseHandler.ts `mouseColumn`: a middle-button drag to the right of every line's end keeps the pointer's
/// column past the line ends, so each line gets a cursor at its end instead of a selection from clamped columns.
#[gpui::test]
fn a_middle_button_drag_past_every_line_end_adds_a_cursor_at_each_end(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("middle-column-past-end", &["a.txt"], cx);
    let text = "return response()->json([\n    'message' => 'Role deleted successfully',\n    'success' => true,\n]);";
    workbench.update(cx, |workbench, _| {
        let edit = (Position::new(0, 0), Position::new(1, 11), text.to_string(), false);
        workbench.editors.active_mut().unwrap().execute_edits(vec![edit], None, crate::editor::EditReason::Unknown("test"));
    });
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let lines = cx.debug_bounds("editor-view-lines").expect("the text area shows");
    let line_height = workbench.read_with(cx, |workbench, _| workbench.editors.viewport.line_height);
    let char_width = workbench.read_with(cx, |workbench, _| workbench.editors.viewport.char_width);
    let longest = text.lines().map(|line| line.chars().count()).max().unwrap();
    let x = lines.origin.x + px(char_width * (longest + 8) as f32);
    let y = |line: f32| lines.origin.y + px(line_height * (line + 0.5));
    let selections = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selections.clone());
    cx.simulate_mouse_down(point(x, y(0.)), MouseButton::Middle, gpui::Modifiers::none());
    cx.simulate_mouse_move(point(x, y(3.)), Some(MouseButton::Middle), gpui::Modifiers::none());
    let expected: Vec<Selection> = text.lines().enumerate().map(|(line, text)| Selection::caret(Position::new(line, text.chars().count()))).collect();
    assert_eq!(selections(cx), expected);
    cx.simulate_mouse_up(point(x, y(3.)), MouseButton::Middle, gpui::Modifiers::none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// mouseTarget.ts `_getMouseColumn`: pointer columns over injected text map back to model columns, so a
/// middle click on a hint places the caret at its model column instead of clamping to the line's end.
#[gpui::test]
fn a_middle_click_on_injected_text_uses_its_model_column(cx: &mut TestAppContext) {
    use crate::editor::injected_text::{InjectedText, InjectionOwner, WrapWidth};
    let (dir, workbench, cx) = workbench_with("middle-column-injected", &["a.txt"], cx);
    workbench.update(cx, |workbench, _| {
        let edit = (Position::new(0, 0), Position::new(1, 11), "abcd".to_string(), false);
        workbench.editors.active_mut().unwrap().execute_edits(vec![edit], None, crate::editor::EditReason::Unknown("test"));
        let hint = InjectedText { position: Position::new(0, 2), columns: 3., content: "xyz".into(), wrap: WrapWidth::Chars, owner: InjectionOwner::InlayHint, id: 1, at_range_start: false };
        workbench.editors.active_mut().unwrap().injected_text = vec![hint];
    });
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let lines = cx.debug_bounds("editor-view-lines").expect("the text area shows");
    let line_height = workbench.read_with(cx, |workbench, _| workbench.editors.viewport.line_height);
    let char_width = workbench.read_with(cx, |workbench, _| workbench.editors.viewport.char_width);
    let x = lines.origin.x + px(char_width * 6.);
    let y = lines.origin.y + px(line_height * 0.5);
    cx.simulate_mouse_down(point(x, y), MouseButton::Middle, gpui::Modifiers::none());
    let selections = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selections.clone());
    assert_eq!(selections, [Selection::caret(Position::new(0, 3))]);
    cx.simulate_mouse_up(point(x, y), MouseButton::Middle, gpui::Modifiers::none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// mouseHandler.ts `mouseColumn`: a column-selection drag over injected text maps the pointer back to the
/// model column on every line instead of using the injected layout column.
#[gpui::test]
fn a_column_selection_drag_over_injected_text_uses_its_model_column(cx: &mut TestAppContext) {
    use crate::editor::injected_text::{InjectedText, InjectionOwner, WrapWidth};
    let (dir, workbench, cx) = workbench_with("column-drag-injected", &["a.txt"], cx);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("User/settings.json"), r#"{ "editor.columnSelection": true }"#).unwrap();
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
    workbench.update(cx, |workbench, _| {
        *workbench.settings.lock().unwrap() = settings;
        let edit = (Position::new(0, 0), Position::new(1, 11), "abcd\nabcd".to_string(), false);
        workbench.editors.active_mut().unwrap().execute_edits(vec![edit], None, crate::editor::EditReason::Unknown("test"));
        let hint = |line: usize| InjectedText { position: Position::new(line, 2), columns: 3., content: "xyz".into(), wrap: WrapWidth::Chars, owner: InjectionOwner::InlayHint, id: line + 1, at_range_start: false };
        workbench.editors.active_mut().unwrap().injected_text = vec![hint(0), hint(1)];
    });
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let lines = cx.debug_bounds("editor-view-lines").expect("the text area shows");
    let line_height = workbench.read_with(cx, |workbench, _| workbench.editors.viewport.line_height);
    let char_width = workbench.read_with(cx, |workbench, _| workbench.editors.viewport.char_width);
    let x = lines.origin.x + px(char_width * 6.);
    let y = |line: f32| lines.origin.y + px(line_height * (line + 0.5));
    cx.simulate_mouse_down(point(x, y(0.)), MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(point(x, y(1.)), Some(MouseButton::Left), gpui::Modifiers::none());
    let selections = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selections.clone());
    assert_eq!(selections, [Selection::caret(Position::new(0, 3)), Selection::caret(Position::new(1, 3))]);
    cx.simulate_mouse_up(point(x, y(1.)), MouseButton::Left, gpui::Modifiers::none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// mouseHandler.ts `mouseColumn`: a pointer right of a width-4 tab's midpoint lands after the tab, snapping
/// once to the tab boundary instead of rounding the layout x first.
#[gpui::test]
fn a_middle_click_right_of_a_tabs_midpoint_lands_after_the_tab(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("middle-column-tab", &["a.txt"], cx);
    workbench.update(cx, |workbench, _| {
        let edit = (Position::new(0, 0), Position::new(1, 11), "\tab".to_string(), false);
        workbench.editors.active_mut().unwrap().execute_edits(vec![edit], None, crate::editor::EditReason::Unknown("test"));
    });
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let lines = cx.debug_bounds("editor-view-lines").expect("the text area shows");
    let line_height = workbench.read_with(cx, |workbench, _| workbench.editors.viewport.line_height);
    let char_width = workbench.read_with(cx, |workbench, _| workbench.editors.viewport.char_width);
    let x = lines.origin.x + px(char_width * 2.2);
    let y = lines.origin.y + px(line_height * 0.5);
    cx.simulate_mouse_down(point(x, y), MouseButton::Middle, gpui::Modifiers::none());
    let selections = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selections.clone());
    assert_eq!(selections, [Selection::caret(Position::new(0, 1))]);
    cx.simulate_mouse_up(point(x, y), MouseButton::Middle, gpui::Modifiers::none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn a_selecting_drag_below_the_editor_scrolls_and_selects_to_the_bottom_line(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("drag-scroll", &["a.txt"], cx);
    workbench.update(cx, |workbench, _| {
        let text = (0..300).map(|line| format!("line {line}")).collect::<Vec<_>>().join("\n");
        let edit = (Position::new(0, 0), Position::new(1, 11), text, false);
        workbench.editors.active_mut().unwrap().execute_edits(vec![edit], None, crate::editor::EditReason::Unknown("test"));
    });
    cx.run_until_parked();
    let viewport = workbench.read_with(cx, |workbench, _| workbench.editors.viewport);
    assert!(viewport.height > 0., "the editor laid out");
    workbench.update(cx, |workbench, cx| {
        workbench.selecting_text = Some(MouseDown { count: 1, on_gutter: false });
        workbench.click_text(0, 0., gpui::Modifiers::none(), false, 1, cx);
        let below = point(px(3. * viewport.char_width), px(viewport.height + 50.));
        workbench.drag_select_moved(point(px(0.), px(0.)), viewport.height, (0., viewport.width), below, gpui::Modifiers::none(), cx);
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(workbench.update(cx, |workbench, cx| workbench.drag_scroll_frame(cx)));
    workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        let bottom = editor.visible_lines(viewport).end - 1;
        assert!(editor.scroll.top > 0., "the drag scrolls down");
        // The bottom line takes the pointer's column only when it shows above the horizontal scrollbar.
        let shown = editor.view_line_at(editor.scroll.top + viewport.height - viewport.horizontal_scrollbar_height - 0.1, viewport) == bottom;
        let column = if shown { 3 } else { format!("line {bottom}").len() };
        assert_eq!(editor.selections, [Selection { anchor: Position::new(0, 0), head: Position::new(bottom, column) }], "to the bottom line");
    });
    workbench.update(cx, |workbench, cx| {
        workbench.selecting_text = None;
        assert!(!workbench.drag_scroll_frame(cx), "a release ends the scrolling");
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn a_drag_into_the_vertical_scrollbar_without_the_minimap_scrolls_right(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("drag-scroll-right", &["a.txt"], cx);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
    workbench.update(cx, |workbench, _| {
        *workbench.settings.lock().unwrap() = settings;
        workbench.update_setting("editor.minimap.enabled", json!(false));
        let edit = (Position::new(0, 0), Position::new(1, 11), "x".repeat(2000), false);
        workbench.editors.active_mut().unwrap().execute_edits(vec![edit], None, crate::editor::EditReason::Unknown("test"));
    });
    cx.run_until_parked();
    workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let bounds = workbench.read_with(cx, |workbench, _| workbench.text_area_bounds.get());
    let y = px(bounds.top() + 5.);
    cx.simulate_mouse_down(point(px(bounds.left() + 100.), y), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    // mouseHandler.ts `_getPositionOutsideEditor`: past `width - verticalScrollbarWidth` is 'right' when the minimap is hidden.
    cx.simulate_mouse_move(point(px(bounds.right() - 5.), y), Some(MouseButton::Left), gpui::Modifiers::none());
    assert!(workbench.read_with(cx, |workbench, _| workbench.drag_scrolling.is_some()), "the first move into the scrollbar starts the drag scrolling");
    std::thread::sleep(std::time::Duration::from_millis(50));
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().scroll.left) > 0., "it scrolls right");
    cx.simulate_mouse_up(point(px(bounds.right() - 5.), y), MouseButton::Left, gpui::Modifiers::none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn a_drag_below_a_comment_reply_editor_scrolls_it(cx: &mut TestAppContext) {
    let text: String = (1..=60).map(|line| format!("line {line}\n")).collect();
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "drag-scroll-embedded", &text);
    let resource = exthost::scan::file_uri(&dir.join("a.txt"));
    let request = |method: &str, args: Vec<serde_json::Value>, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_comments_request(method, &args, window, cx)));
    };
    request("$registerCommentController", vec![json!(1), json!("review"), json!("Review"), json!("test.ext")], cx);
    let range = json!({ "startLineNumber": 20, "startColumn": 1, "endLineNumber": 20, "endColumn": 8 });
    request("$createCommentThread", vec![json!(1), json!(7), json!("t"), resource.clone(), range, json!([]), json!({ "value": "test.ext" }), json!(false)], cx);
    let comment = json!({ "uniqueIdInThread": 1, "body": "Looks good", "userName": "Ann" });
    request("$updateCommentThread", vec![json!(1), json!(7), json!("t"), resource, json!({ "comments": [comment], "collapseState": 1 })], cx);
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| workbench.expand_comment_reply(1, 7, window, cx));
    cx.run_until_parked();
    let reply = (1..=30).map(|line| format!("reply {line}")).collect::<Vec<_>>().join("\n");
    let reply_id = workbench.update(cx, |workbench, cx| {
        let editor = workbench.editors.active_mut().unwrap();
        assert_eq!(editor.document().scheme, crate::workbench::comments::INPUT_SCHEME, "the reply editor has the focus");
        editor.execute_edits(vec![(Position::new(0, 0), Position::new(0, 0), reply, false)], None, crate::editor::EditReason::Unknown("test"));
        editor.selections = vec![Selection::caret(Position::new(0, 0))];
        editor.scroll.top = 0.;
        cx.notify();
        editor.model_id
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds(Box::leak(format!("text-area-{reply_id}").into_boxed_str())).expect("the reply editor is drawn");
    let x = bounds.left() + px(60.);
    cx.simulate_mouse_down(point(x, bounds.top() + px(5.)), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    // The move passes over the text editor's line 38, past the reply's 30 lines: its rows leave the gesture alone.
    cx.simulate_mouse_move(point(x, bounds.bottom() + px(40.)), Some(MouseButton::Left), gpui::Modifiers::none());
    assert!(workbench.read_with(cx, |workbench, _| workbench.drag_scrolling.is_some()), "mouseHandler.ts runs in every code editor");
    std::thread::sleep(std::time::Duration::from_millis(50));
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().scroll.top) > 0., "the reply editor scrolls");
    cx.simulate_mouse_up(point(x, bounds.bottom() + px(40.)), MouseButton::Left, gpui::Modifiers::none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn the_bottom_edge_hit_test_leaves_out_the_horizontal_scrollbar(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("drag-scroll-edge", &["a.txt"], cx);
    workbench.update(cx, |workbench, _| {
        let text = (0..300).map(|line| format!("line {line}")).collect::<Vec<_>>().join("\n");
        let edit = (Position::new(0, 0), Position::new(1, 11), text, false);
        workbench.editors.active_mut().unwrap().execute_edits(vec![edit], None, crate::editor::EditReason::Unknown("test"));
    });
    cx.run_until_parked();
    workbench.update(cx, |workbench, _| {
        let viewport = workbench.editors.viewport;
        // The bottom line shows 5px, under the 12px of the horizontal scrollbar.
        let top = 10. * viewport.line_height + (5. - viewport.height).rem_euclid(viewport.line_height);
        let editor = workbench.editors.active_mut().unwrap();
        editor.set_scroll(top, 0., viewport);
        let bottom = editor.visible_lines(viewport).end - 1;
        // dragScrolling.ts hit tests `editorPos.height - horizontalScrollbarHeight - 0.1`, the line above the bottom one.
        assert_eq!(workbench.vertical_drag_edge(false, 3.), (Position::new(bottom, format!("line {bottom}").len()), 3.));
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn the_scrollbar_menu_writes_the_minimap_settings(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("scrollbar-menu", &["a.txt"], cx);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
    workbench.update(cx, |workbench, _| *workbench.settings.lock().unwrap() = settings);
    let pointer = point(px(700.), px(100.));
    let checked = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let menu = workbench.context_menu.as_ref().expect("a context menu shows");
            menu.levels[0].actions.iter().filter_map(|action| if let MenuAction::Command { title, checked: true, .. } = action { Some(title.clone()) } else { None }).collect::<Vec<_>>()
        })
    };
    workbench.update_in(cx, |workbench, window, cx| workbench.show_scrollbar_context_menu(pointer, window, cx));
    assert_eq!(menu_titles(&workbench, cx), ["Minimap", "---", "Render Characters", "Vertical size >", "Slider >", "Side >"]);
    assert_eq!(checked(cx), ["Minimap", "Render Characters"]);
    let submenus = workbench.read_with(cx, |workbench, _| {
        let menu = workbench.context_menu.as_ref().unwrap();
        let submenus = menu.levels[0].actions.iter().filter_map(|action| if let MenuAction::Submenu { actions, .. } = action { Some(actions.clone()) } else { None });
        submenus.collect::<Vec<_>>()
    });
    let item = |action: &MenuAction| if let MenuAction::Command { id, title, checked, .. } = action { (id.clone(), title.clone(), *checked) } else { unreachable!() };
    let items: Vec<Vec<(String, String, bool)>> = submenus.iter().map(|actions| actions.iter().map(item).collect()).collect();
    let shown: Vec<Vec<(&str, bool)>> = items.iter().map(|actions| actions.iter().map(|(_, title, checked)| (title.as_str(), *checked)).collect()).collect();
    assert_eq!(shown, [vec![("Proportional", true), ("Fill", false), ("Fit", false)], vec![("Mouse Over", true), ("Always", false)], vec![("Right", true), ("Left", false)]]);
    let id = items[0][1].0.clone();
    cx.simulate_keystrokes("escape");
    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command(&id, vec![], window, cx));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.setting("editor.minimap.size")), json!("fill"));

    workbench.update(cx, |workbench, _| workbench.update_setting("editor.minimap.enabled", json!(false)));
    workbench.update_in(cx, |workbench, window, cx| workbench.show_scrollbar_context_menu(pointer, window, cx));
    assert_eq!(menu_titles(&workbench, cx), ["Minimap", "---", "(Render Characters)", "(Vertical size)", "(Slider)", "(Side)"]);
    assert_eq!(checked(cx), ["Render Characters"], "disabled, still checked as upstream");
    cx.simulate_keystrokes("escape");
    std::fs::remove_dir_all(dir).unwrap();
}

/// editorScrollbar.ts `listenOnDomNode: viewDomNode`: the minimap and the scrollbar track are the editor too, the
/// scrollbars stay shown over them and hide once the pointer leaves the editor.
#[gpui::test]
fn the_scrollbars_stay_shown_over_the_minimap_and_the_track(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("scrollbars-minimap", &["a.txt"], cx);
    workbench.update(cx, |workbench, _| {
        let text: String = (1..=300).map(|line| format!("line {line}\n")).collect();
        let edit = (Position::new(0, 0), Position::new(1, 11), text, false);
        workbench.editors.active_mut().unwrap().execute_edits(vec![edit], None, crate::editor::EditReason::Unknown("test"));
    });
    cx.run_until_parked();
    workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let (bounds, minimap_width) = workbench.read_with(cx, |workbench, _| (workbench.text_area_bounds.get(), workbench.minimap.info.as_ref().unwrap().0.width as f32));
    let y = px(bounds.top() + 100.);
    let shown = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.scrollbars.shown);
    cx.simulate_mouse_move(point(px(bounds.left() + 100.), y), None, gpui::Modifiers::none());
    assert!(shown(cx), "over the text");
    cx.simulate_mouse_move(point(px(bounds.right() - crate::editor::VERTICAL_SCROLLBAR_WIDTH - minimap_width / 2.), y), None, gpui::Modifiers::none());
    assert!(shown(cx), "over the minimap");
    cx.simulate_mouse_move(point(px(bounds.right() - 5.), y), None, gpui::Modifiers::none());
    assert!(shown(cx), "over the vertical scrollbar");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    assert!(shown(cx), "no timeout hides them while the pointer is over the editor");
    cx.simulate_mouse_move(point(px(bounds.left() - 20.), y), None, gpui::Modifiers::none());
    assert!(!shown(cx), "leaving the editor hides them");
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.showCommands", Vec::new(), window, cx)));
    cx.run_until_parked();
    let palette = workbench.read_with(cx, |workbench, _| workbench.list_scroller(crate::workbench::list_scroll::ListId::QuickInput).bounds());
    assert!(bounds.contains(&palette.center().map(f32::from)), "the palette covers the editor: {palette:?}");
    cx.simulate_mouse_move(palette.center(), None, gpui::Modifiers::none());
    assert!(!shown(cx), "the palette over the editor hides them");
    std::fs::remove_dir_all(dir).unwrap();
}

/// edgeScrollbar.test.ts (1.150.0, #351424): the floating editor card's margin at the window's right edge reveals the
/// editor's vertical scrollbar and a press there acts on its track, here jumping toward the end.
#[gpui::test]
fn the_window_edge_beside_the_editor_reveals_and_presses_its_vertical_scrollbar(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("edge-scrollbar", &["a.txt"], cx);
    workbench.update(cx, |workbench, _| {
        let text: String = (1..=300).map(|line| format!("line {line}\n")).collect();
        let edit = (Position::new(0, 0), Position::new(1, 11), text, false);
        workbench.editors.active_mut().unwrap().execute_edits(vec![edit], None, crate::editor::EditReason::Unknown("test"));
    });
    cx.run_until_parked();
    workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let gutter = cx.debug_bounds("edge-scrollbar-gutter").expect("the editor card meets the window's right edge");
    let bounds = workbench.read_with(cx, |workbench, _| workbench.text_area_bounds.get());
    let shown = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.scrollbars.shown);
    let edge = point(gutter.right() - px(1.), px(bounds.bottom() - 20.));
    cx.simulate_mouse_move(point(px(bounds.left() - 20.), px(bounds.top() + 100.)), None, gpui::Modifiers::none());
    assert!(!shown(cx), "away from the editor they hide");
    cx.simulate_mouse_move(edge, None, gpui::Modifiers::none());
    assert!(shown(cx), "the edge beside the track reveals them");
    cx.simulate_mouse_down(edge, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().scroll.top) > 0., "a press beside the track scrolls toward it");
    cx.simulate_mouse_up(edge, MouseButton::Left, gpui::Modifiers::none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// edgeScrollbar.test.ts `drags from the compact card border with no left border`: in compact density the card meets
/// the window's edge, and its 1px right border hands a press to the editor's vertical scrollbar.
#[gpui::test]
fn the_compact_card_border_at_the_window_edge_presses_the_editor_scrollbar(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("edge-scrollbar-compact", &["a.txt"], cx);
    workbench.update(cx, |workbench, _| {
        let mut settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
        settings.update_value_derived("window.density.layout", Some(&json!("compact"))).unwrap();
        workbench.settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
    });
    long_text(&workbench, cx);
    let gutter = cx.debug_bounds("edge-scrollbar-gutter").expect("the compact editor card's border meets the window's right edge");
    let bounds = workbench.read_with(cx, |workbench, _| workbench.text_area_bounds.get());
    assert_eq!(gutter.size.width, px(1.), "only the card's border, no margin");
    let edge = point(gutter.right() - px(0.5), px(bounds.bottom() - 20.));
    cx.simulate_mouse_move(edge, None, gpui::Modifiers::none());
    assert!(workbench.read_with(cx, |workbench, _| workbench.scrollbars.shown), "the border reveals the scrollbar");
    cx.simulate_mouse_down(edge, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().scroll.top) > 0., "a press on the border scrolls toward it");
    cx.simulate_mouse_up(edge, MouseButton::Left, gpui::Modifiers::none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A buffer of 300 lines in `a.txt`, drawn.
fn long_text(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) {
    workbench.update(cx, |workbench, _| {
        let text: String = (1..=300).map(|line| format!("line {line}\n")).collect();
        let edit = (Position::new(0, 0), Position::new(1, 11), text, false);
        workbench.editors.active_mut().unwrap().execute_edits(vec![edit], None, crate::editor::EditReason::Unknown("test"));
    });
    cx.run_until_parked();
    workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
}

/// edgeScrollbar.ts (1.150.0, #351424) queries every `.floating-editor-outer-right` card: the edge beside the right
/// group's editor acts on its track while the left group has the focus, and the press activates that group.
#[gpui::test]
fn the_window_edge_presses_the_scrollbar_of_the_group_that_is_not_active(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("edge-scrollbar-group", &["a.txt"], cx);
    long_text(&workbench, cx);
    let run = |command: &str, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx)));
        cx.run_until_parked();
    };
    run("workbench.action.splitEditorRight", cx);
    let right = workbench.read_with(cx, |workbench, _| workbench.editors.id);
    run("workbench.action.focusFirstEditorGroup", cx);
    workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_ne!(workbench.read_with(cx, |workbench, _| workbench.editors.id), right);
    let gutter = cx.debug_bounds("edge-scrollbar-gutter").expect("the right group's card meets the window's right edge");
    let edge = point(gutter.right() - px(1.), gutter.bottom() - px(40.));
    cx.simulate_mouse_move(edge, None, gpui::Modifiers::none());
    cx.simulate_mouse_down(edge, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    let (group, top) = workbench.read_with(cx, |workbench, _| (workbench.editors.id, workbench.editors.active().unwrap().scroll.top));
    assert_eq!(group, right, "the press activates the group beside the edge");
    assert!(top > 0., "and scrolls its editor toward the press");
    cx.simulate_mouse_up(edge, MouseButton::Left, gpui::Modifiers::none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// edgeScrollbar.test.ts `drags the modified scrollbar through the diff overview at the edge`: a diff editor's
/// overview ruler meets the window's edge and hands the press to the modified editor's vertical scrollbar.
#[gpui::test]
fn the_window_edge_presses_the_modified_scrollbar_through_the_diff_overview(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("edge-scrollbar-diff", &["a.txt"], cx);
    let text: String = (1..=300).map(|line| format!("line {line}\n")).collect();
    std::fs::write(dir.join("original.txt"), &text).unwrap();
    std::fs::write(dir.join("modified.txt"), text.replace("line 150\n", "line 150 changed\n")).unwrap();
    let uri = |name: &str| exthost::scan::file_uri(&dir.join(name));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![uri("original.txt"), uri("modified.txt")], window, cx)));
    cx.run_until_parked();
    workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let gutter = cx.debug_bounds("edge-scrollbar-gutter").expect("the editor card meets the window's right edge");
    let overview = cx.debug_bounds("diff-overview").expect("the diff draws its overview ruler");
    assert!(gutter.left() - overview.right() <= px(1.5), "the ruler ends at the card's content edge: {overview:?} {gutter:?}");
    let edge = point(gutter.right() - px(1.), overview.bottom() - px(40.));
    cx.simulate_mouse_move(edge, None, gpui::Modifiers::none());
    assert!(workbench.read_with(cx, |workbench, _| workbench.scrollbars.shown), "the edge reveals the modified editor's scrollbar");
    cx.simulate_mouse_down(edge, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().scroll.top) > 0., "the press scrolls the modified editor");
    cx.simulate_mouse_up(edge, MouseButton::Left, gpui::Modifiers::none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// editorOptions.ts `EditorLayoutInfoComputer`: `editor.scrollbar.verticalScrollbarSize` and `horizontalScrollbarSize`
/// are the code editor's `verticalScrollbarWidth` and `horizontalScrollbarHeight`; the overview ruler is as wide.
#[gpui::test]
fn the_code_editor_reads_the_scrollbar_sizes(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("scrollbar-sizes", &["a.txt"], cx);
    workbench.update(cx, |workbench, cx| {
        let mut settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
        settings.update_value_derived("editor.scrollbar.verticalScrollbarSize", Some(&json!(30))).unwrap();
        settings.update_value_derived("editor.scrollbar.horizontalScrollbarSize", Some(&json!(20))).unwrap();
        workbench.settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
        cx.notify();
    });
    cx.run_until_parked();
    let (viewport, bounds, track) = workbench.read_with(cx, |workbench, _| {
        let viewport = workbench.editors.viewport;
        (viewport, workbench.text_area_bounds.get(), workbench.editors.active().unwrap().horizontal_scrollbar(viewport).track)
    });
    assert_eq!((viewport.vertical_scrollbar_width, viewport.horizontal_scrollbar_height), (30., 20.));
    assert_eq!(track, (viewport.width - 30.).round(), "the horizontal track ends at the vertical scrollbar");
    let lines = cx.debug_bounds("editor-view-lines").expect("the text area draws its lines");
    assert_eq!(f32::from(lines.right()), bounds.right() - 30., "the lines end at the overview ruler");
    std::fs::remove_dir_all(dir).unwrap();
}

/// contextmenu.ts `_onContextMenu` shows no menu for a target it cannot resolve to a position, and mouseTarget.ts
/// resolves against the live view model: a right press from a row the model lost shows nothing instead of aborting.
#[gpui::test]
fn a_right_click_on_a_line_the_model_lost_shows_no_menu(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("editor-menu-stale-line", &["a.txt"], cx);
    let pointer = point(px(400.), px(200.));
    workbench.update(cx, |workbench, _| {
        let editor = workbench.editors.active_mut().unwrap();
        editor.select_all();
        let _ = editor.type_text("hello world");
    });
    let lines = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines.len());
    assert_eq!(lines, 1, "replacing the whole text leaves the model with one line");

    workbench.update_in(cx, |workbench, window, cx| workbench.show_text_context_menu(1, 0., pointer, window, cx));
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_none()), "the text area shows no menu for a line that is gone");

    workbench.update_in(cx, |workbench, window, cx| workbench.show_editor_context_menu(1, 3.2, pointer, window, cx));
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_none()), "the editor menu shows nothing for a line that is gone");

    let selections = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selections.clone());
    let caret = Selection::caret(Position::new(0, 11));
    assert_eq!(selections(cx), [caret], "the caret sits at the end of the typed line");
    workbench.update_in(cx, |workbench, window, cx| workbench.show_line_number_context_menu(1, pointer, true, window, cx));
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_none()), "the gutter shows no menu for a line that is gone");
    assert_eq!(selections(cx), [caret], "the gutter selects no line that is gone");

    // The fixture contributes no `editor/lineNumber/context` item, so no menu opens for a live line either; what the
    // live path does do is select the line, which a line that is gone must not.
    workbench.update_in(cx, |workbench, window, cx| workbench.show_line_number_context_menu(0, pointer, true, window, cx));
    assert_eq!(selections(cx), [Selection { anchor: Position::new(0, 0), head: Position::new(0, 11) }], "the line the model has is still selected");
}
