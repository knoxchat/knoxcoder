use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use serde_json::json;

use super::{MARKDOWN_DOCUMENT_COMMAND, RECENT_ENTRY_KEY, UNTITLED_FILE_COMMAND};
use crate::workbench::Workbench;
use crate::workbench::editor_groups::tests::workbench_with;

fn turn_on_new_tab_button(dir: &std::path::Path, workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) {
    workbench.update(cx, |workbench, cx| {
        let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
        workbench.settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
        std::fs::create_dir_all(dir.join("User")).unwrap();
        std::fs::write(dir.join("User/settings.json"), r#"{ "workbench.editor.newTabButton": true }"#).unwrap();
        workbench.reload_changed_settings_files(cx);
    });
    cx.run_until_parked();
}

fn titles(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
    workbench.read_with(cx, |workbench, _| workbench.editors.editors.iter().map(|editor| editor.document().path.display().to_string()).collect())
}

/// newTabButton.ts: the button shows only with `workbench.editor.newTabButton`; an entry opens a pinned editor after
/// the group's last tab, not after the active one.
#[gpui::test]
fn the_add_tab_button_opens_a_pinned_untitled_editor_after_the_last_tab(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("add-tab-open", &["a.txt", "b.txt"], cx);
    assert!(cx.debug_bounds("add-tab").is_none(), "off by default");
    turn_on_new_tab_button(&dir, &workbench, cx);
    assert!(cx.debug_bounds("add-tab").is_some());
    let group = workbench.update(cx, |workbench, cx| {
        workbench.editors.activate(0);
        workbench.editors_changed(cx);
        workbench.editors.id
    });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(UNTITLED_FILE_COMMAND, vec![json!({ "groupId": group })], window, cx)));
    cx.run_until_parked();
    let names = titles(&workbench, cx);
    assert_eq!(names.last().map(String::as_str), Some("Untitled-1"), "{names:?}");
    workbench.read_with(cx, |workbench, _| {
        let active = workbench.editors.active_index().unwrap();
        assert_eq!(active, workbench.editors.editors.len() - 1);
        assert!(!workbench.editors.editors[active].preview);
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// editorAddTabControl.ts with `recentFirst` and `defaultEntry`: the menu shows below the button with its first entry
/// focused; a second press on the button picks it, the entry picked comes first next time as "recently used".
#[gpui::test]
fn a_second_press_on_the_add_tab_button_picks_the_first_entry_and_the_picked_one_comes_first(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("add-tab-menu", &["a.txt"], cx);
    turn_on_new_tab_button(&dir, &workbench, cx);
    let button = cx.debug_bounds("add-tab").expect("the add tab button");
    let entries = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let menu = workbench.context_menu.as_ref()?;
            let ids = menu.levels[0].actions.iter().map(|action| match action {
                crate::menus::MenuAction::Command { id, .. } => id.clone(),
                _ => String::new(),
            });
            Some((ids.collect::<Vec<_>>(), menu.levels[0].focused, menu.first_description))
        })
    };
    cx.simulate_mouse_down(button.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(button.center(), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(entries(cx), Some((vec![UNTITLED_FILE_COMMAND.into(), MARKDOWN_DOCUMENT_COMMAND.into()], Some(0), None)));
    cx.simulate_mouse_down(button.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(button.center(), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(entries(cx), None, "the second press hides the menu");
    assert_eq!(titles(&workbench, cx).last().map(String::as_str), Some("Untitled-1"));
    let recent = workbench.read_with(cx, |workbench, _| workbench.profile_storage.lock().unwrap().get(RECENT_ENTRY_KEY).map(str::to_string));
    assert_eq!(recent.as_deref(), Some(UNTITLED_FILE_COMMAND));

    workbench.update(cx, |workbench, _| workbench.profile_storage.lock().unwrap().set(RECENT_ENTRY_KEY, MARKDOWN_DOCUMENT_COMMAND.to_string()));
    let button = cx.debug_bounds("add-tab").expect("the add tab button");
    cx.simulate_mouse_down(button.center(), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(button.center(), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(entries(cx), Some((vec![MARKDOWN_DOCUMENT_COMMAND.into(), UNTITLED_FILE_COMMAND.into()], Some(0), Some("recently used"))));
    std::fs::remove_dir_all(dir).unwrap();
}

/// multiEditorTabsControl.test.ts "Pill tabs keep the revealed Close action clear of the sticky Add Tab" (1.150.0): in
/// an overflowing bar of pills the revealed last tab's Close action ends before the `+`. The port's tabs scroll in a
/// box that ends where the button starts, so no tab scrolls beneath it to be clipped.
#[gpui::test]
fn pill_tabs_keep_the_revealed_close_action_clear_of_the_add_tab_button(cx: &mut TestAppContext) {
    let files = ["first.ts", "second.ts", "third.ts", "fourth.ts", "fifth.ts", "sixth.ts", "last.ts"];
    let (dir, workbench, cx) = workbench_with("add-tab-pill", &files, cx);
    workbench.update(cx, |workbench, cx| {
        let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
        workbench.settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
        std::fs::create_dir_all(dir.join("User")).unwrap();
        let pills = r#"{ "workbench.editor.newTabButton": true, "workbench.experimental.modernUIEditorTabStyle": "pill", "workbench.editor.wrapTabs": false }"#;
        std::fs::write(dir.join("User/settings.json"), pills).unwrap();
        workbench.reload_changed_settings_files(cx);
    });
    cx.simulate_resize(gpui::size(gpui::px(700.), gpui::px(600.)));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    let last = files.len() - 1;
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active_index()), Some(last));
    let close = cx.debug_bounds(format!("tab-action-{last}").leak()).expect("the active tab's Close action");
    let add = cx.debug_bounds("add-tab").expect("the add tab button");
    let first = cx.debug_bounds("tab-name-0").expect("the first tab");
    assert!(first.left() < cx.debug_bounds("editor-tab-strip").unwrap().left(), "the tabs overflow and scroll");
    assert!(close.right() <= add.left(), "{close:?} ends before {add:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// multiEditorTabsControl.ts: a tab dropped on the add tab button goes after the group's last tab.
#[gpui::test]
fn a_tab_dropped_on_the_add_tab_button_goes_last(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("add-tab-drop", &["a.txt", "b.txt", "c.txt"], cx);
    turn_on_new_tab_button(&dir, &workbench, cx);
    let tab = cx.debug_bounds("tab-name-0").expect("the first tab").center();
    let button = cx.debug_bounds("add-tab").expect("the add tab button").center();
    cx.simulate_mouse_down(tab, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(tab + gpui::point(gpui::px(20.), gpui::px(0.)), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(button, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(button, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let names: Vec<String> = titles(&workbench, cx).iter().map(|path| path.rsplit(['/', std::path::MAIN_SEPARATOR]).next().unwrap().to_string()).collect();
    assert_eq!(names, ["b.txt", "c.txt", "a.txt"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Each group's button asks `MenuId.EditorTabsBarAddTab` with that group's keys (`with_group` makes it the active one
/// while its tab bar is drawn), not with the focused group's: an entry shown only beside one file puts the button in
/// that file's group while the other group has the focus. A key context shared or cached across the groups of a
/// frame would hide it there.
#[gpui::test]
fn each_group_asks_the_add_tab_menu_with_its_own_active_editor(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("add-tab-groups", &["a.txt", "b.txt"], cx);
    let run = |command: &str, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, vec![], window, cx)));
        cx.run_until_parked();
    };
    run("workbench.action.moveEditorToNextGroup", cx);
    let only_beside = |file: &str, cx: &mut VisualTestContext| {
        workbench.update(cx, |workbench, cx| {
            workbench.menus.retain(|item| item.title != "Only beside");
            let entry = crate::menus::Entry::Command { id: UNTITLED_FILE_COMMAND.into(), precondition: None, toggled: None, alt: None };
            let when = crate::contextkey::Expr::deserialize(&format!("resourceFilename == '{file}'"));
            workbench.menus.push(crate::menus::MenuItem { menu: crate::menus::MenuId::EditorTabsBarAddTab, entry, title: "Only beside".into(), group: "navigation".into(), order: 9., when });
            cx.notify();
        });
        cx.run_until_parked();
    };
    let middle = cx.update(|window, _| f32::from(window.viewport_size().width) / 2.);
    let in_second_group = |cx: &mut VisualTestContext| cx.debug_bounds("add-tab").map(|bounds| f32::from(bounds.left()) > middle);
    run("workbench.action.focusFirstEditorGroup", cx);
    only_beside("b.txt", cx);
    assert_eq!(in_second_group(cx), Some(true), "a's group has the focus; the button shows in b's group");
    run("workbench.action.focusSecondEditorGroup", cx);
    only_beside("a.txt", cx);
    assert_eq!(in_second_group(cx), Some(false), "b's group has the focus; the button shows in a's group");
    std::fs::remove_dir_all(dir).unwrap();
}
