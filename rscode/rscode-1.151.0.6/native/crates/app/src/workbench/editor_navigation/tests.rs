use gpui::{TestAppContext, VisualTestContext};
use serde_json::json;

use crate::keybindings::{OS, Os};
use crate::workbench::Workbench;
use crate::workbench::editor_groups::tests::workbench_with;

/// The active group's index in grid order and the name of its active editor.
fn active(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> (usize, String) {
    workbench.read_with(cx, |workbench, _| {
        let group = workbench.groups_in_grid_order().iter().position(|group| *group == workbench.editors.id).unwrap();
        (group, workbench.editors.active().unwrap().document().name())
    })
}

fn keys(cx: &mut VisualTestContext, linux: &str, mac: &str) {
    cx.simulate_keystrokes(if OS == Os::Macintosh { mac } else { linux });
    cx.run_until_parked();
}

/// editorActions.ts `OpenNextEditor` / `OpenPreviousEditor` (Ctrl+PageDown / Ctrl+PageUp): the next tab of the
/// active group, past its last the first tab of the next group with editors, around the groups to the first one.
#[gpui::test]
fn ctrl_page_down_and_up_open_the_next_and_previous_editor_across_the_groups(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("navigate-across", &["a.txt", "b.txt", "c.txt"], cx);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.moveEditorToNextGroup", vec![], window, cx)));
    cx.run_until_parked();
    assert_eq!(active(&workbench, cx), (1, "c.txt".into()), "c.txt alone in the second group");
    let (next, previous) = ("ctrl-pagedown", "ctrl-pageup");
    let (next_mac, previous_mac) = ("cmd-alt-right", "cmd-alt-left");
    keys(cx, previous, previous_mac);
    assert_eq!(active(&workbench, cx), (0, "b.txt".into()), "before the group's first tab: the previous group's last");
    keys(cx, previous, previous_mac);
    assert_eq!(active(&workbench, cx), (0, "a.txt".into()));
    keys(cx, previous, previous_mac);
    assert_eq!(active(&workbench, cx), (1, "c.txt".into()), "before the first group: around to the last");
    keys(cx, next, next_mac);
    assert_eq!(active(&workbench, cx), (0, "a.txt".into()), "after the last group: around to the first");
    keys(cx, next, next_mac);
    assert_eq!(active(&workbench, cx), (0, "b.txt".into()));
    let focused = workbench.update_in(cx, |workbench, window, _| workbench.editor_focus.is_focused(window));
    assert!(focused, "the opened editor has the focus");
}

/// One group: Ctrl+PageDown on the last tab comes around to the first (`findGroup(NEXT, active, true)` finds the
/// active group itself).
#[gpui::test]
fn ctrl_page_down_on_the_last_tab_of_the_only_group_opens_its_first(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("navigate-one-group", &["a.txt", "b.txt"], cx);
    assert_eq!(active(&workbench, cx), (0, "b.txt".into()));
    keys(cx, "ctrl-pagedown", "cmd-alt-right");
    assert_eq!(active(&workbench, cx), (0, "a.txt".into()));
    keys(cx, "ctrl-pageup", "cmd-alt-left");
    assert_eq!(active(&workbench, cx), (0, "b.txt".into()));
}

/// `OpenNextEditorInGroup` / `OpenPreviousEditorInGroup` (Ctrl+K Ctrl+PageDown / PageUp) stay in the group,
/// `OpenFirstEditorInGroup`, `OpenLastEditorInGroup` (Alt+0, Ctrl+9) and `openEditorAtIndex1..9` (Alt+1..9) pick by
/// place, and `openEditorAtIndex` takes the index as its argument.
#[gpui::test]
fn the_group_navigation_keys_stay_in_the_group(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("navigate-in-group", &["a.txt", "b.txt", "c.txt"], cx);
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("workbench.action.splitEditor", vec![], window, cx));
        drop(workbench.execute_command("workbench.action.focusFirstEditorGroup", vec![], window, cx));
    });
    cx.run_until_parked();
    assert_eq!(active(&workbench, cx), (0, "c.txt".into()));
    keys(cx, "ctrl-k ctrl-pagedown", "cmd-k cmd-alt-right");
    assert_eq!(active(&workbench, cx), (0, "a.txt".into()), "after the last tab: the group's first, not the next group");
    keys(cx, "ctrl-k ctrl-pageup", "cmd-k cmd-alt-left");
    assert_eq!(active(&workbench, cx), (0, "c.txt".into()), "before the first tab: the group's last");
    keys(cx, "alt-2", "ctrl-2");
    assert_eq!(active(&workbench, cx), (0, "b.txt".into()));
    keys(cx, "alt-1", "ctrl-1");
    assert_eq!(active(&workbench, cx), (0, "a.txt".into()));
    keys(cx, "alt-9", "ctrl-9");
    assert_eq!(active(&workbench, cx), (0, "a.txt".into()), "no ninth tab: nothing opens");
    keys(cx, "alt-0", "ctrl-0");
    assert_eq!(active(&workbench, cx), (0, "c.txt".into()));
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("workbench.action.firstEditorInGroup", vec![], window, cx));
    });
    assert_eq!(active(&workbench, cx), (0, "a.txt".into()));
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("workbench.action.openEditorAtIndex", vec![json!(1)], window, cx));
    });
    assert_eq!(active(&workbench, cx), (0, "b.txt".into()));
}

/// The focused pick of the visible quick input, whether its input box is hidden, and the picker's value.
fn picker(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Option<(String, bool, String)> {
    workbench.read_with(cx, |workbench, _| {
        let input = workbench.quick_inputs.current()?;
        let focused = input.focused.map(|row| input.rows[row].item.label.clone()).unwrap_or_default();
        Some((focused, input.hide_input, input.input_box.value.clone()))
    })
}

/// editorActions.ts `QuickAccessPreviousRecentlyUsedEditorInGroupAction` (Ctrl+Tab) and
/// `QuickAccessLeastRecentlyUsedEditorInGroupAction` (Ctrl+Shift+Tab): the group's editors by recency without an
/// input box, on the previous editor (the least recent one); Tab again moves on (`quickOpenNavigateNextInEditorPicker`),
/// and releasing Ctrl opens the focused editor.
#[gpui::test]
fn ctrl_tab_walks_the_group_by_recency_and_releasing_ctrl_opens_the_pick(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("navigate-ctrl-tab", &["a.txt", "b.txt", "c.txt"], cx);
    assert_eq!(active(&workbench, cx), (0, "c.txt".into()));
    cx.simulate_modifiers_change(gpui::Modifiers::control());
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    assert_eq!(picker(&workbench, cx), Some(("b.txt".into(), true, "edt active ".into())), "the previous editor, the input hidden");
    let context = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!(context["inEditorsPicker"], json!(true));
    cx.simulate_keystrokes("ctrl-tab");
    cx.run_until_parked();
    assert_eq!(picker(&workbench, cx).map(|(label, ..)| label), Some("a.txt".into()), "Tab again: the next one");
    cx.simulate_modifiers_change(gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(picker(&workbench, cx), None, "releasing Ctrl accepts");
    assert_eq!(active(&workbench, cx), (0, "a.txt".into()));

    cx.simulate_modifiers_change(gpui::Modifiers::control_shift());
    cx.simulate_keystrokes("ctrl-shift-tab");
    cx.run_until_parked();
    assert_eq!(picker(&workbench, cx).map(|(label, ..)| label), Some("b.txt".into()), "Ctrl+Shift+Tab: the least recent (a, c, b)");
    cx.simulate_keystrokes("ctrl-shift-tab");
    cx.run_until_parked();
    assert_eq!(picker(&workbench, cx).map(|(label, ..)| label), Some("c.txt".into()), "Shift+Tab again: back up the list");
    cx.simulate_modifiers_change(gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(active(&workbench, cx), (0, "c.txt".into()));
}

/// quickAccessActions.ts `workbench.action.quickOpenNavigateNextInFilePicker` (Ctrl+P with Quick Open showing) moves
/// on and turns quick navigation on with its keys: releasing Ctrl opens the pick (`navigate(next, { keybindings })`).
#[gpui::test]
fn ctrl_p_again_in_quick_open_navigates_and_releasing_ctrl_opens(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("navigate-ctrl-p", &["a.txt", "b.txt", "c.txt"], cx);
    let quick_open = crate::keybindings::primary_keys("secondary-p");
    cx.simulate_keystrokes(&quick_open);
    cx.run_until_parked();
    let (first, hidden, _) = picker(&workbench, cx).expect("Quick Open");
    assert!(!hidden, "Quick Open keeps its input");
    cx.simulate_modifiers_change(if OS == Os::Macintosh { gpui::Modifiers::command() } else { gpui::Modifiers::control() });
    cx.simulate_keystrokes(&quick_open);
    cx.run_until_parked();
    let (second, ..) = picker(&workbench, cx).expect("still showing");
    assert_ne!(first, second, "the list moved on");
    cx.simulate_modifiers_change(gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(picker(&workbench, cx), None, "releasing the modifier opened the pick");
}
