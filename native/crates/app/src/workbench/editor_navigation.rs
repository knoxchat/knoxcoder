//! The keyboard's ways through the tabs: editorActions.ts `AbstractNavigateEditorAction` (Open Next/Previous Editor
//! across the groups, Ctrl+PageDown/PageUp; in the group, Ctrl+K Ctrl+PageDown/PageUp; the first and last in the
//! group, Alt+0) and editorCommands.ts `registerOpenEditorAtIndexCommands` (Alt+1..9).

use gpui::{Context, Window};
use serde_json::Value;

use super::Workbench;
use crate::commands::Outcome;

/// Which editor an `AbstractNavigateEditorAction` opens.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Navigate {
    /// `OpenNextEditor`: the next tab of the active group, else the first of the next group with editors.
    Next,
    /// `OpenPreviousEditor`: the previous tab, else the last of the previous group with editors.
    Previous,
    /// `OpenNextEditorInGroup`: the next tab, the first after the last.
    NextInGroup,
    /// `OpenPreviousEditorInGroup`: the previous tab, the last before the first.
    PreviousInGroup,
    First,
    Last,
}

const NAVIGATIONS: [(&str, Navigate); 6] = [
    ("workbench.action.nextEditor", Navigate::Next),
    ("workbench.action.previousEditor", Navigate::Previous),
    ("workbench.action.nextEditorInGroup", Navigate::NextInGroup),
    ("workbench.action.previousEditorInGroup", Navigate::PreviousInGroup),
    ("workbench.action.firstEditorInGroup", Navigate::First),
    ("workbench.action.lastEditorInGroup", Navigate::Last),
];

/// editorCommands.ts `OPEN_EDITOR_AT_INDEX_COMMAND_ID`; `openEditorAtIndex1` to `9` are its keybindings' commands.
const OPEN_EDITOR_AT_INDEX: &str = "workbench.action.openEditorAtIndex";

impl Workbench {
    pub(super) fn register_editor_navigation_actions(&mut self) {
        for (id, navigate) in NAVIGATIONS {
            self.commands.register(id, move |workbench, _, window, cx| {
                workbench.leave_panel_group();
                if let Some((group, index)) = workbench.navigation_target(navigate) {
                    workbench.open_editor_of_group(group, index, window, cx);
                }
                Outcome::done()
            });
        }
        // `openEditorAtIndex(accessor, editorIndex)`: a number argument, the active editor's group.
        self.commands.register(OPEN_EDITOR_AT_INDEX, |workbench, args, window, cx| {
            let index = args.first().and_then(Value::as_u64).map(|index| index as usize);
            workbench.open_editor_at_index(index, window, cx);
            Outcome::done()
        });
        for visible in 1..=9 {
            self.commands.register(format!("{OPEN_EDITOR_AT_INDEX}{visible}"), move |workbench, _, window, cx| {
                workbench.open_editor_at_index(Some(visible - 1), window, cx);
                Outcome::done()
            });
        }
    }

    /// `navigate(editorGroupService)`: the group and index of the editor to open, `None` when there is none.
    fn navigation_target(&self, navigate: Navigate) -> Option<(u32, usize)> {
        let group = self.editors.id;
        let (editors, active) = self.editors.group_tabs(group);
        let count = editors.len();
        match navigate {
            Navigate::Next => {
                let next = active.map_or(0, |active| active + 1);
                if next < count {
                    return Some((group, next));
                }
                self.next_group_with_editors(true).map(|other| (other, 0))
            }
            Navigate::Previous => {
                if let Some(previous) = active.and_then(|active| active.checked_sub(1)) {
                    return Some((group, previous));
                }
                self.next_group_with_editors(false).map(|other| (other, self.editors.group_tabs(other).0.len() - 1))
            }
            _ if count == 0 => None,
            Navigate::NextInGroup => Some((group, active.map_or(0, |active| active + 1) % count)),
            Navigate::PreviousInGroup => Some((group, active.and_then(|active| active.checked_sub(1)).unwrap_or(count - 1))),
            Navigate::First => Some((group, 0)),
            Navigate::Last => Some((group, count - 1)),
        }
    }

    /// The loop of `OpenNextEditor` / `OpenPreviousEditor` over `findGroup({ location: NEXT | PREVIOUS }, current,
    /// true)`: the groups after (before) the active one in grid order, wrapping around to the active group itself
    /// last, the first one that has editors.
    fn next_group_with_editors(&self, next: bool) -> Option<u32> {
        let groups = self.groups_in_grid_order();
        let start = groups.iter().position(|group| *group == self.editors.id)?;
        let count = groups.len();
        (1..=count).map(|step| if next { groups[(start + step) % count] } else { groups[(start + count - step % count) % count] }).find(|group| !self.editors.group_tabs(*group).0.is_empty())
    }

    /// `openEditorAtIndex`: the editor at `index` of the active group, when it has one.
    fn open_editor_at_index(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_panel_group();
        let group = self.editors.id;
        if let Some(index) = index.filter(|index| *index < self.editors.group_tabs(group).0.len()) {
            self.open_editor_of_group(group, index, window, cx);
        }
    }

    /// `group.openEditor(editor)`: the group turns active, the editor active in it, and its pane takes the focus.
    fn open_editor_of_group(&mut self, group: u32, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.activate_group(group);
        self.editors.activate(index);
        self.focus_group(group, window, cx);
    }
}

#[cfg(test)]
mod tests;
