//! The commands that move or copy the active editor and add editor groups: editorCommands.ts `moveActiveEditor` and
//! `copyActiveEditor` (`moveCopySelectedEditors`) with the editorActions.ts actions that run them (Move Editor
//! Left/Right in Group, Ctrl+Shift+PageUp/PageDown; Move Editor to Start/End; Split Editor into Left/Right/Above/
//! Below/First/Last Group), and `AbstractCreateEditorGroupAction` (New Editor Group to the Left/Right, Above, Below).
//! A group's selected editors are its active one: the port has no multi-selection of tabs.

use gpui::{Context, Window};
use serde_json::{Value, json};

use super::Workbench;
use crate::editor_grid::Direction;
use crate::commands::Outcome;

/// editorCommands.ts `MOVE_ACTIVE_EDITOR_COMMAND_ID` and `COPY_ACTIVE_EDITOR_COMMAND_ID`.
const MOVE_ACTIVE_EDITOR: &str = "moveActiveEditor";
const COPY_ACTIVE_EDITOR: &str = "copyActiveEditor";

/// The editorActions.ts `ExecuteCommandAction`s over `moveActiveEditor` and `copyActiveEditor`, with their arguments.
const MOVE_COPY_ACTIONS: [(&str, &str, &str, Option<&str>); 10] = [
    ("workbench.action.moveEditorLeftInGroup", MOVE_ACTIVE_EDITOR, "left", None),
    ("workbench.action.moveEditorRightInGroup", MOVE_ACTIVE_EDITOR, "right", None),
    ("workbench.action.moveEditorToStart", MOVE_ACTIVE_EDITOR, "first", None),
    ("workbench.action.moveEditorToEnd", MOVE_ACTIVE_EDITOR, "last", None),
    ("workbench.action.splitEditorToAboveGroup", COPY_ACTIVE_EDITOR, "up", Some("group")),
    ("workbench.action.splitEditorToBelowGroup", COPY_ACTIVE_EDITOR, "down", Some("group")),
    ("workbench.action.splitEditorToLeftGroup", COPY_ACTIVE_EDITOR, "left", Some("group")),
    ("workbench.action.splitEditorToRightGroup", COPY_ACTIVE_EDITOR, "right", Some("group")),
    ("workbench.action.splitEditorToFirstGroup", COPY_ACTIVE_EDITOR, "first", Some("group")),
    ("workbench.action.splitEditorToLastGroup", COPY_ACTIVE_EDITOR, "last", Some("group")),
];

/// editorActions.ts `NewEditorGroupLeftAction`, `...RightAction`, `...AboveAction`, `...BelowAction`.
const NEW_GROUPS: [(&str, Direction); 4] = [
    ("workbench.action.newGroupLeft", Direction::Left),
    ("workbench.action.newGroupRight", Direction::Right),
    ("workbench.action.newGroupAbove", Direction::Up),
    ("workbench.action.newGroupBelow", Direction::Down),
];

/// editorCommands.ts `SelectedEditorsMoveCopyArguments` with `moveCopySelectedEditors`'s defaults.
struct MoveCopy {
    to: String,
    by_group: bool,
    value: i64,
}

impl MoveCopy {
    /// `isSelectedEditorsMoveCopyArg`: no argument, or an object with a string `to` whose `by` and `value` are absent
    /// or of their type; `None` for an argument the constraint rejects.
    fn parse(args: &[Value]) -> Option<Self> {
        let Some(arg) = args.first() else { return Some(MoveCopy { to: "right".into(), by_group: false, value: 1 }) };
        let to = arg.as_object()?.get("to")?.as_str()?.to_string();
        let by = match arg.get("by") {
            None => None,
            Some(by) => Some(by.as_str()?),
        };
        let value = match arg.get("value") {
            None => None,
            Some(value) => Some(value.as_f64()? as i64),
        };
        // `moveCopySelectedEditors`: `args.to || 'right'`.
        let to = if to.is_empty() { "right".into() } else { to };
        Some(MoveCopy { to, by_group: by == Some("group"), value: value.unwrap_or(1) })
    }
}

impl Workbench {
    pub(super) fn register_editor_move_actions(&mut self) {
        for (id, is_move) in [(MOVE_ACTIVE_EDITOR, true), (COPY_ACTIVE_EDITOR, false)] {
            self.commands.register(id, move |workbench, args, window, cx| match MoveCopy::parse(&args) {
                Some(args) => {
                    workbench.leave_panel_group();
                    workbench.move_copy_active_editor(is_move, &args, window, cx);
                    Outcome::done()
                }
                None => Outcome::error("argument does not match one of these constraints: arg instanceof constraint, arg.constructor === constraint, nor constraint(arg) === true"),
            });
        }
        for (id, command, to, by) in MOVE_COPY_ACTIONS {
            self.commands.register(id, move |workbench, _, window, cx| {
                let args = match by {
                    Some(by) => json!({ "to": to, "by": by }),
                    None => json!({ "to": to }),
                };
                workbench.execute_command(command, vec![args], window, cx)
            });
        }
        for (id, direction) in NEW_GROUPS {
            self.commands.register(id, move |workbench, _, window, cx| {
                workbench.leave_panel_group();
                workbench.new_group_beside(direction, window, cx);
                Outcome::done()
            });
        }
    }

    /// `moveCopySelectedEditors`: by tab a move only, inside the group (`moveTabs`); by group a move or a copy
    /// (`moveCopyEditorsToGroup`).
    fn move_copy_active_editor(&mut self, is_move: bool, args: &MoveCopy, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.editors.active_index() else { return };
        if !args.by_group {
            if is_move {
                self.move_tab_in_group(index, args, cx);
            }
            return;
        }
        let Some(target) = self.move_copy_target(args) else { return };
        if is_move {
            // `moveEditors` then `targetGroup.focus()`; a move into the group itself moves nothing.
            match target == self.editors.id {
                true => self.focus_group(target, window, cx),
                false => self.move_active_editor_to(target, window, cx),
            }
        } else {
            self.copy_active_editor_to_group(target, window, cx);
        }
    }

    /// `moveTab`: the index the arguments name, clamped to the tabs; the editor moves there and is pinned.
    fn move_tab_in_group(&mut self, index: usize, args: &MoveCopy, cx: &mut Context<Self>) {
        let count = self.editors.editors.len() as i64;
        let to = match args.to.as_str() {
            "first" => 0,
            "last" => count - 1,
            "left" => index as i64 - args.value,
            "right" => index as i64 + args.value,
            "center" => ((count as f64) / 2.).round() as i64 - 1,
            "position" => args.value - 1,
            _ => index as i64,
        };
        let to = to.clamp(0, count - 1) as usize;
        if to != index {
            self.editors.move_editor(index, to);
            self.editors.activate(to);
            self.editors_changed(cx);
        }
    }

    /// The target group of `moveCopyEditorsToGroup`: by direction the neighbor, a new group there when there is
    /// none; first and last never add one; previous and next add one in the side by side direction (previous in the
    /// opposite one); center and position index the groups in grid order.
    fn move_copy_target(&mut self, args: &MoveCopy) -> Option<u32> {
        let direction = match args.to.as_str() {
            "left" => Some(Direction::Left),
            "right" => Some(Direction::Right),
            "up" => Some(Direction::Up),
            "down" => Some(Direction::Down),
            _ => None,
        };
        if let Some(direction) = direction {
            return Some(self.group_in_direction(direction).unwrap_or_else(|| self.add_group_beside(direction)));
        }
        let groups = self.groups_in_grid_order();
        let active = groups.iter().position(|group| *group == self.editors.id)?;
        match args.to.as_str() {
            "first" => groups.first().copied(),
            "last" => groups.last().copied(),
            "previous" => Some(match active.checked_sub(1) {
                Some(previous) => groups[previous],
                None => {
                    let opposite = match self.side_by_side_direction() {
                        Direction::Right => Direction::Left,
                        _ => Direction::Up,
                    };
                    self.add_group_beside(opposite)
                }
            }),
            "next" => Some(match groups.get(active + 1) {
                Some(next) => *next,
                None => self.add_group_beside(self.side_by_side_direction()),
            }),
            // `getGroups(GRID_APPEARANCE)[(count / 2) - 1]`: an odd count indexes a fraction, which finds no group.
            "center" => (groups.len() % 2 == 0).then_some(groups.len() / 2).and_then(|half| half.checked_sub(1)).map(|index| groups[index]),
            "position" => usize::try_from(args.value - 1).ok().and_then(|index| groups.get(index).copied()),
            _ => None,
        }
    }

    /// `sourceGroup.copyEditors(editors, targetGroup)` (nothing into the group itself) then `targetGroup.focus()`.
    /// A group that has the document already shows its editor of it. A webview or a search editor has no copy, as
    /// a split of it opens an empty group (`copies_into_split`).
    fn copy_active_editor_to_group(&mut self, target: u32, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.editors.id;
        let copyable = self.editors.active_tab().is_some_and(|tab| super::editor_groups::copies_into_split(&tab.document().scheme));
        if target != source && copyable {
            let source_tab = self.editors.active_tab().map(|tab| tab.model_id);
            if let (Some(source_tab), Some(copy)) = (source_tab, self.editors.copy_active()) {
                let copy_tab = copy.model_id;
                self.activate_group(target);
                self.insert_moved_editor(copy);
                if self.editors.editors.iter().any(|editor| editor.model_id == copy_tab) {
                    self.copy_custom_text_editor(source_tab, copy_tab, cx);
                }
            }
        }
        self.focus_group(target, window, cx);
        self.resolve_custom_editors(cx);
    }

    /// `AbstractCreateEditorGroupAction.run`: a new empty group beside the active one becomes active, focused when
    /// the focus was in the editor part.
    fn new_group_beside(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let focus_new_group = self.editor_focus.is_focused(window) || window.focused(cx).is_none();
        let group = self.add_group_beside(direction);
        if focus_new_group {
            self.focus_group(group, window, cx);
        } else {
            self.activate_group(group);
            self.editors_changed(cx);
        }
    }
}

#[cfg(test)]
mod tests;
