use gpui::{TestAppContext, VisualTestContext};
use serde_json::json;

use crate::keybindings::{OS, Os};
use crate::workbench::Workbench;
use crate::workbench::editor_groups::tests::workbench_with;

/// Each group's tab names in grid order, and the active group's index.
fn groups(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> (Vec<Vec<String>>, usize) {
    workbench.read_with(cx, |workbench, _| {
        let order = workbench.groups_in_grid_order();
        let tabs = order.iter().map(|group| workbench.editors.group_tabs(*group).0.iter().map(|editor| editor.document().name()).collect()).collect();
        (tabs, order.iter().position(|group| *group == workbench.editors.id).unwrap())
    })
}

fn active_name(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> String {
    workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().name())
}

fn run(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, command: &str, args: Vec<serde_json::Value>) {
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, args, window, cx)));
    cx.run_until_parked();
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// editorActions.ts `MoveEditorLeftInGroupAction` / `MoveEditorRightInGroupAction` (Ctrl+Shift+PageUp/PageDown, on
/// macOS Cmd+K Cmd+Shift+Left/Right): the active tab moves one place, stopping at the group's ends, and stays active.
#[gpui::test]
fn ctrl_shift_page_up_and_down_move_the_active_tab_in_its_group(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("moves-in-group", &["a.txt", "b.txt", "c.txt"], cx);
    let (left, right) = if OS == Os::Macintosh { ("cmd-k cmd-shift-left", "cmd-k cmd-shift-right") } else { ("ctrl-shift-pageup", "ctrl-shift-pagedown") };
    cx.simulate_keystrokes(left);
    cx.run_until_parked();
    assert_eq!(groups(&workbench, cx).0, vec![names(&["a.txt", "c.txt", "b.txt"])]);
    assert_eq!(active_name(&workbench, cx), "c.txt");
    cx.simulate_keystrokes(left);
    cx.simulate_keystrokes(left);
    cx.run_until_parked();
    assert_eq!(groups(&workbench, cx).0, vec![names(&["c.txt", "a.txt", "b.txt"])], "the first place is as far as it goes");
    cx.simulate_keystrokes(right);
    cx.run_until_parked();
    assert_eq!(groups(&workbench, cx).0, vec![names(&["a.txt", "c.txt", "b.txt"])]);
    run(&workbench, cx, "workbench.action.moveEditorToEnd", vec![]);
    assert_eq!(groups(&workbench, cx).0, vec![names(&["a.txt", "b.txt", "c.txt"])]);
    run(&workbench, cx, "workbench.action.moveEditorToStart", vec![]);
    assert_eq!(groups(&workbench, cx).0, vec![names(&["c.txt", "a.txt", "b.txt"])]);
    // `moveActiveEditor` with its arguments: to a position (1-based), by a value.
    run(&workbench, cx, "moveActiveEditor", vec![json!({ "to": "position", "value": 2 })]);
    assert_eq!(groups(&workbench, cx).0, vec![names(&["a.txt", "c.txt", "b.txt"])]);
    run(&workbench, cx, "moveActiveEditor", vec![json!({ "to": "right", "value": 5 })]);
    assert_eq!(groups(&workbench, cx).0, vec![names(&["a.txt", "b.txt", "c.txt"])]);
    assert_eq!(active_name(&workbench, cx), "c.txt");
}

/// `moveActiveEditor` by group moves the editor to the group the arguments name, adding one beside the active group
/// when there is none in that direction; an argument of the wrong shape fails (`isSelectedEditorsMoveCopyArg`).
#[gpui::test]
fn move_active_editor_by_group_moves_it_to_the_named_group(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("moves-by-group", &["a.txt", "b.txt"], cx);
    run(&workbench, cx, "moveActiveEditor", vec![json!({ "to": "right", "by": "group" })]);
    assert_eq!(groups(&workbench, cx), (vec![names(&["a.txt"]), names(&["b.txt"])], 1));
    run(&workbench, cx, "moveActiveEditor", vec![json!({ "to": "first", "by": "group" })]);
    assert_eq!(groups(&workbench, cx), (vec![names(&["a.txt", "b.txt"])], 0), "the emptied group closes");
    let failed = workbench.update_in(cx, |workbench, window, cx| match workbench.execute_command("moveActiveEditor", vec![json!("right")], window, cx) {
        crate::commands::Outcome::Ready(result) => result.is_err(),
        crate::commands::Outcome::Pending(_) => false,
    });
    assert!(failed, "a string argument is not a move argument");
}

/// editorActions.ts `SplitEditorToRightGroupAction` and the others (`copyActiveEditor` by group): a copy of the
/// active editor opens in the group in that direction, a new one when there is none, and that group has the focus;
/// a group that has the document already shows its own editor of it.
#[gpui::test]
fn split_editor_into_a_group_copies_the_editor_there(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("moves-split-into", &["a.txt", "b.txt"], cx);
    run(&workbench, cx, "workbench.action.splitEditorToRightGroup", vec![]);
    assert_eq!(groups(&workbench, cx), (vec![names(&["a.txt", "b.txt"]), names(&["b.txt"])], 1));
    let focused = workbench.update_in(cx, |workbench, window, _| workbench.editor_focus.is_focused(window));
    assert!(focused);
    run(&workbench, cx, "workbench.action.splitEditorToLeftGroup", vec![]);
    assert_eq!(groups(&workbench, cx), (vec![names(&["a.txt", "b.txt"]), names(&["b.txt"])], 0), "the left group shows its own b.txt");
    run(&workbench, cx, "workbench.action.firstEditorInGroup", vec![]);
    run(&workbench, cx, "workbench.action.splitEditorToLastGroup", vec![]);
    assert_eq!(groups(&workbench, cx), (vec![names(&["a.txt", "b.txt"]), names(&["b.txt", "a.txt"])], 1));
    run(&workbench, cx, "workbench.action.splitEditorToBelowGroup", vec![]);
    assert_eq!(groups(&workbench, cx), (vec![names(&["a.txt", "b.txt"]), names(&["b.txt", "a.txt"]), names(&["a.txt"])], 2));
}

/// editorActions.ts `NewEditorGroupRightAction` and the others: an empty group beside the active one, active and
/// focused when the editor had the focus.
#[gpui::test]
fn new_editor_group_adds_an_empty_group_beside_the_active_one(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("moves-new-group", &["a.txt"], cx);
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.editor_focus, cx));
    run(&workbench, cx, "workbench.action.newGroupLeft", vec![]);
    assert_eq!(groups(&workbench, cx), (vec![Vec::new(), names(&["a.txt"])], 0));
    run(&workbench, cx, "workbench.action.newGroupBelow", vec![]);
    assert_eq!(groups(&workbench, cx).0.len(), 3);
    assert_eq!(groups(&workbench, cx).1, 1, "below the first group, before the second in grid order");
}
