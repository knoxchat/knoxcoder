//! The list commands (listCommands.ts) on the Explorer tree: focus moves, expand and collapse, selection, and the
//! Explorer's own open commands on the focused row (fileCommands.ts, fileActions.ts).

use std::path::PathBuf;

use gpui::{Context, Pixels, Window, px};
use serde_json::json;

use super::Workbench;
use crate::commands::Outcome;

const ROW_HEIGHT: Pixels = px(22.);

/// The list commands the Explorer takes while it has focus; the Search view's results take the same ids.
pub(super) const EXPLORER_LIST_COMMANDS: [&str; 24] = [
    "list.focusDown",
    "list.focusUp",
    "list.focusAnyDown",
    "list.focusAnyUp",
    "list.focusPageDown",
    "list.focusPageUp",
    "list.focusFirst",
    "list.focusLast",
    "list.focusAnyFirst",
    "list.focusAnyLast",
    "list.expand",
    "list.collapse",
    "list.collapseAll",
    "list.toggleExpand",
    "list.select",
    "list.expandSelectionDown",
    "list.expandSelectionUp",
    "list.selectAll",
    "list.toggleSelection",
    "list.clear",
    "list.focusParent",
    "list.collapseAllToFocus",
    "list.selectAndPreserveFocus",
    "list.showHover",
];

impl Workbench {
    pub(super) fn register_explorer_keyboard_commands(&mut self) {
        // fileCommands.ts `explorer.openAndPassFocus`: the context opened pinned, with the focus.
        self.commands.register("explorer.openAndPassFocus", |workbench, _, window, cx| {
            for path in workbench.explorer_context_files() {
                workbench.open_explorer_file(path, true, window, cx);
            }
            Outcome::done()
        });
        // fileActions.ts `openFilePreserveFocusHandler`: the context's files opened as previews, the focus kept.
        self.commands.register("filesExplorer.openFilePreserveFocus", |workbench, _, window, cx| {
            for path in workbench.explorer_context_files() {
                workbench.open_explorer_file(path, false, window, cx);
            }
            Outcome::done()
        });
        // fileCommands.ts `explorer.openToSide`: the resource a context menu passes, else the Explorer's context,
        // opened pinned in the group beside the active one (`SIDE_GROUP`).
        self.commands.register("explorer.openToSide", |workbench, args, window, cx| {
            let resources = match args.first() {
                Some(resource @ serde_json::Value::Object(_)) => vec![resource.clone()],
                _ => workbench.explorer_context_files().iter().map(|path| crate::editor::uri_value("file", path)).collect(),
            };
            for resource in resources {
                drop(workbench.execute_command("_workbench.open", vec![resource, serde_json::json!([-2, { "pinned": true, "preserveFocus": false }])], window, cx));
            }
            Outcome::done()
        });
    }

    fn explorer_context_files(&self) -> Vec<PathBuf> {
        let Some(tree) = self.folder.as_ref() else { return Vec::new() };
        tree.context(true, false).into_iter().filter(|path| !path.is_dir()).collect()
    }

    /// Runs one of `EXPLORER_LIST_COMMANDS`; `navigate` then reveals the focused row at the nearest edge.
    pub(super) fn run_explorer_list_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = self.folder.as_mut() else { return };
        let rows = tree.rows();
        if rows.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = rows.iter().map(|row| row.path.clone()).collect();
        let focus = tree.focused.as_ref().and_then(|focused| paths.iter().position(|path| path == focused));
        let last = rows.len() - 1;
        match id {
            "list.focusDown" | "list.focusAnyDown" => tree.focus(Some(paths[focus.map_or(0, |index| (index + 1).min(last))].clone())),
            "list.focusUp" | "list.focusAnyUp" => tree.focus(Some(paths[focus.map_or(last, |index| index.saturating_sub(1))].clone())),
            "list.focusFirst" | "list.focusAnyFirst" => tree.focus(Some(paths[0].clone())),
            "list.focusLast" | "list.focusAnyLast" => tree.focus(Some(paths[last].clone())),
            "list.focusPageDown" => return self.focus_explorer_page(true, focus, &paths, cx),
            "list.focusPageUp" => return self.focus_explorer_page(false, focus, &paths, cx),
            "list.expand" => {
                let Some(index) = focus else { return };
                let row = &rows[index];
                // asyncDataTree.ts `expand` answers false for an expanded row, which then moves to its first child.
                if (row.is_dir || row.has_nests) && !row.expanded {
                    tree.set_expanded(&row.path, true);
                } else if rows.get(index + 1).is_some_and(|child| child.depth > row.depth) {
                    tree.focus(Some(paths[index + 1].clone()));
                }
            }
            "list.collapse" => {
                let Some(index) = focus else { return };
                let row = &rows[index];
                if (row.is_dir || row.has_nests) && row.expanded {
                    tree.set_expanded(&row.path, false);
                } else if let Some(parent) = rows[..index].iter().rposition(|parent| parent.depth < row.depth) {
                    tree.focus(Some(paths[parent].clone()));
                }
            }
            "list.collapseAll" => tree.collapse_all(),
            "list.toggleExpand" => {
                let Some(index) = focus else { return };
                if rows[index].is_dir || rows[index].has_nests {
                    tree.toggle(&paths[index]);
                } else {
                    return self.select_explorer_focus(true, window, cx);
                }
            }
            "list.select" => return self.select_explorer_focus(false, window, cx),
            "list.selectAndPreserveFocus" => return self.select_explorer_focus(true, window, cx),
            "list.focusParent" => {
                let Some(parent) = focus.and_then(|index| crate::list_tree::parent(&rows.iter().map(|row| row.depth).collect::<Vec<_>>(), index)) else { return };
                tree.focus(Some(paths[parent].clone()));
            }
            // abstractTree.ts `collapse(focus, true)`, then the focus becomes the selection and the anchor.
            "list.collapseAllToFocus" => {
                let Some(index) = focus else { return };
                tree.collapse_recursive(&paths[index]);
                tree.set_selection(&paths[index]);
            }
            "list.showHover" => return self.show_explorer_focus_hover(window, cx),
            "list.expandSelectionDown" | "list.expandSelectionUp" => {
                let next = match (focus, id == "list.expandSelectionDown") {
                    (None, down) => if down { 0 } else { last },
                    (Some(index), true) => (index + 1).min(last),
                    (Some(index), false) => index.saturating_sub(1),
                };
                if focus != Some(next) {
                    crate::list_tree::expand_multi_selection(&mut tree.selected, focus.map(|index| &paths[index]), &paths[next]);
                    tree.focused = Some(paths[next].clone());
                }
                self.reveal_explorer_focus(false);
                cx.notify();
                return;
            }
            "list.selectAll" => tree.select_all(),
            "list.toggleSelection" => {
                let Some(index) = focus else { return };
                match tree.selected.iter().position(|path| *path == paths[index]) {
                    Some(position) => drop(tree.selected.remove(position)),
                    None => tree.selected.push(paths[index].clone()),
                }
            }
            "list.clear" => {
                if tree.selected.len() <= 1 {
                    tree.focused = None;
                }
                tree.selected.clear();
                tree.clear_anchor();
            }
            _ => unreachable!("not an Explorer list command: {id}"),
        }
        self.reveal_explorer_focus(false);
        cx.notify();
    }

    /// listCommands.ts `selectElement`: a folder toggles, and the focused row becomes the selection; a file opens
    /// as the selection's keyboard event says (listService.ts `onSelectionFromKeyboard`): pinned with the focus, or
    /// as a preview keeping it.
    fn select_explorer_focus(&mut self, preserve_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = self.folder.as_mut() else { return };
        let Some(focused) = tree.focused.clone() else { return };
        let row = tree.rows().into_iter().find(|row| row.path == focused);
        let is_dir = row.as_ref().is_some_and(|row| row.is_dir);
        let collapsible = row.is_some_and(|row| row.is_dir || row.has_nests);
        if collapsible {
            tree.toggle(&focused);
        }
        tree.set_selection(&focused);
        cx.notify();
        if !is_dir {
            self.open_explorer_file(focused, !preserve_focus, window, cx);
        }
    }

    /// listService.ts `ResourceNavigator.onPointer` for a middle click (rscode#1208): the row is selected as a click
    /// selects it and a file opens pinned with the focus kept in the Explorer; a folder toggles as a click toggles it
    /// (abstractTree.ts `onViewPointer` takes the middle button too). With `workbench.list.openMode` `doubleClick`
    /// nothing opens.
    pub(super) fn explorer_row_middle_clicked(&mut self, path: &std::path::Path, is_dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self.list_click_mode();
        window.focus(&self.explorer.focus.clone(), cx);
        let Some(tree) = self.folder.as_mut() else { return };
        tree.click_select(path, false, false);
        cx.notify();
        match is_dir {
            true if mode.expand_on_double_click => {}
            true => tree.toggle(path),
            false if mode.open_on_double_click => {}
            false => {
                self.open_explorer_file(path.to_path_buf(), true, window, cx);
                // `preserveFocus: true`: the pinned editor opens without taking the focus.
                window.focus(&self.explorer.focus.clone(), cx);
            }
        }
    }

    /// `open_file` of an Explorer item: one under a root of another scheme opens by its URI, through its provider.
    pub(super) fn open_explorer_file(&mut self, path: PathBuf, pinned: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(resource) = self.folder.as_ref().and_then(|tree| tree.provider_resource(&path)) else { return self.open_file(path, pinned, window, cx) };
        let uri = json!({ "$mid": 1, "scheme": resource.scheme, "authority": resource.authority, "path": resource.path });
        drop(self.open_with_resolver(&uri, None, json!({ "pinned": pinned, "preserveFocus": !pinned }), window, cx));
    }

    /// listCommands.ts `list.showHover`: the focused row's path hover, placed by the row as it is drawn.
    fn show_explorer_focus_hover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = self.folder.as_ref() else { return };
        let rows = tree.rows();
        let Some(index) = tree.focused.as_ref().and_then(|focused| rows.iter().position(|row| row.path == *focused)) else { return };
        let path = rows[index].path.clone();
        let list = self.explorer.scroll.bounds();
        let padding = if self.explorer.find.is_open() { px(30.) } else { px(0.) };
        let inset = px(self.pane_row_inset());
        let origin = gpui::point(list.left() + inset, list.top() + padding + ROW_HEIGHT * index as f32 + self.explorer.scroll.offset().y);
        let bounds = gpui::Bounds::new(origin, gpui::size(list.size.width - inset * 2., ROW_HEIGHT));
        let content = super::hover::HoverContent::Text(crate::quick_input::path_label(&path, None));
        self.show_managed_hover(("explorer-hover", index), content, super::hover::HoverOptions::mouse(), bounds, window, cx);
    }

    /// listWidget.ts `focusNextPage` and `focusPreviousPage`: the last (first) row of the page, else one page on.
    fn focus_explorer_page(&mut self, down: bool, focus: Option<usize>, paths: &[PathBuf], cx: &mut Context<Self>) {
        let list = crate::list_tree::ListScroll { count: paths.len(), row_height: f32::from(ROW_HEIGHT), viewport: f32::from(self.explorer.scroll.bounds().size.height), scroll_top: -f32::from(self.explorer.scroll.offset().y) };
        let Some((target, scroll_top)) = crate::list_tree::page_focus(list, down, focus) else { return };
        self.explorer.scroll.set_offset(gpui::point(px(0.), px(-scroll_top)));
        let tree = self.folder.as_mut().expect("the Explorer has rows");
        tree.focus(Some(paths[target].clone()));
        self.reveal_explorer_focus(false);
        cx.notify();
    }
}
