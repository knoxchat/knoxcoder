//! The editor part's groups (editorPart.ts, editorGroupView.ts, editorCommands.ts, editorActions.ts): split,
//! focus, move and close groups, join them, the editor layouts, the grid's sashes and its state per group.
//! The active group draws as the editor always did; another group draws through the same code while it is
//! swapped in as the active one (`with_group`), with its focus, widgets and pointer input left out.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, CursorStyle, DispatchPhase, Div, DragMoveEvent, ExternalPaths, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, ScrollEvent,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Task, Window, canvas, div, prelude::*, px,
};
use serde_json::{Value, json};

use super::Workbench;
use crate::editor::minimap::MinimapLayoutInfo;
use super::extension_editor::EXTENSION_EDITOR_SCHEME;
use super::search_editor_view::SEARCH_EDITOR_SCHEME;
use super::webview_panels::WEBVIEW_PANEL_SCHEME;
use crate::commands::Outcome;
use crate::editor::{MODAL_GROUP, is_panel_group};
use crate::editor_grid::{Direction, EditorGrid, GridSash, GroupLayout, Orientation, SashId, SerializedNode, SplitSizing, orthogonal};
use crate::split_view::SashState;
use super::transition::{Transition, ease_out, next_frame};

/// What the code editor of a group that is not the active one keeps between frames; swapped with the
/// workbench's fields when the group becomes active.
#[derive(Default)]
struct GroupView {
    text_area_left: Rc<Cell<f32>>,
    text_area_bounds: Rc<Cell<Bounds<f32>>>,
    minimap_info: Option<(MinimapLayoutInfo, f64)>,
}

/// A tab being dragged (`DraggedEditorIdentifier`): its workbench, group and index, its file, the pointer's offset in
/// it, and its label for the drag image.
#[derive(Clone)]
pub(super) struct DraggedTab {
    workbench: gpui::EntityId,
    pub(super) group: u32,
    pub(super) index: usize,
    resource: Option<PathBuf>,
    pub(super) offset: gpui::Point<Pixels>,
    label: SharedString,
    foreground: gpui::Rgba,
    background: gpui::Rgba,
}

impl DraggedTab {
    pub(super) fn is_from(&self, workbench: gpui::EntityId) -> bool {
        self.workbench == workbench
    }
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().h(px(32.)).px(px(10.)).flex().items_center().text_size(px(13.)).text_color(self.foreground).bg(self.background).opacity(0.8).child(self.label.clone())
    }
}

/// multiRowEditorTabsControl.ts: the tab bar a tab is in. With `workbench.editor.pinnedTabsOnSeparateRow` the pinned
/// tabs have a bar of their own (`stickyEditorTabsControl`) above the others' (`unstickyEditorTabsControl`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum TabBar {
    All,
    Pinned,
    Unpinned,
}

/// A terminal being dragged out of the panel (terminalTabsList.ts `TerminalTabsDragAndDrop.onDragStart`, which puts the
/// instance in `TerminalDataTransfers.Terminals`): its workbench and instance id.
#[derive(Clone, Copy)]
pub(super) struct DraggedTerminal {
    workbench: gpui::EntityId,
    pub(super) id: u32,
}

impl DraggedTerminal {
    pub(super) fn is_from(&self, workbench: gpui::EntityId) -> bool {
        self.workbench == workbench
    }
}

/// A dragged terminal's image: its title (terminalTabsList.ts `getDragLabel`) drawn as a dragged tab's, made when the
/// drag starts rather than for each row in each frame.
#[derive(Default)]
struct TerminalDragImage {
    label: SharedString,
    foreground: gpui::Rgba,
    background: gpui::Rgba,
}

impl Render for TerminalDragImage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().h(px(32.)).px(px(10.)).flex().items_center().text_size(px(13.)).text_color(self.foreground).bg(self.background).opacity(0.8).child(self.label.clone())
    }
}

/// The main editor part's id; auxiliary parts count up from 1 (auxiliaryEditorPart.ts `COUNTER`).
pub(super) const MAIN_PART: u32 = 0;

/// What `EditorGroups` keeps of each editor part: the part of the active group has it in the fields, the others here.
#[derive(Default)]
pub(super) struct PartLayout {
    pub(super) grid: Option<EditorGrid>,
    part_bounds: Rc<Cell<Bounds<f32>>>,
    hovered_sash: Option<SashId>,
    sash_hover: Option<(SashId, Task<()>)>,
}

impl PartLayout {
    /// An auxiliary part: always a grid, also of one group, which tells the part's groups.
    pub(super) fn auxiliary(group: u32, width: f32, height: f32) -> Self {
        PartLayout { grid: Some(EditorGrid::new(group, width, height)), ..PartLayout::default() }
    }
}

#[derive(Default)]
pub(super) struct EditorGroups {
    /// The part whose layout the next four fields hold: the part of the active group.
    pub(super) part: u32,
    /// The other parts' layouts by part id.
    pub(super) parked: Vec<(u32, PartLayout)>,
    /// Made at the first split, with the part's size the last frame measured.
    grid: Option<EditorGrid>,
    /// The editor part's content box, measured each frame.
    part_bounds: Rc<Cell<Bounds<f32>>>,
    hovered_sash: Option<SashId>,
    sash_hover: Option<(SashId, Task<()>)>,
    views: HashMap<u32, GroupView>,
    /// Set while another group draws through the active group's code.
    pub(super) drawing_inactive: bool,
    /// Set while a group of a split draws: the part's top left, top right, bottom right and bottom left corners its
    /// tab strip or content does not reach.
    pub(super) drawing_inner_corners: [bool; 4],
    /// The active group while groups draw swapped in: a side by side editor's secondary group, active, draws inside
    /// its owner's swapped body.
    really_active: Option<u32>,
    /// editorDropTarget.ts: the group a dragged tab is over and the side it would split, `None` to move into it.
    drop_target: Option<(u32, Option<Direction>)>,
    /// The drop overlay shown, editor group's or view pane's, and its rect's move.
    drop_overlay: std::cell::RefCell<Option<(gpui::ElementId, Transition<4>)>>,
    /// The tab being dragged, from the drag's start to its release (auxiliary_windows.rs `cross_window_drag`).
    pub(super) dragged_tab: Option<DraggedTab>,
    /// multiEditorTabsControl.ts `updateDropFeedback`: the group, tab bar and index a dragged tab drops at.
    tab_drop: Option<(u32, TabBar, usize)>,
    /// The tab bar the dragged tab is over, by group and bar, and its bounds.
    tab_bar_over: Option<(u32, TabBar, Bounds<Pixels>)>,
    /// Each group's tab bars' scrolling, by group and `upper` bar; read while drawing.
    pub(super) tab_scrolls: std::cell::RefCell<HashMap<(u32, bool), super::editor_view::tab_scroll::TabScroll>>,
    /// Each group's tab widths as laid out, for wrapping its tabs.
    pub(super) tab_wraps: std::cell::RefCell<HashMap<u32, super::editor_view::tab_wrap::TabWrap>>,
    /// Each group's tab descriptions by model id, with the hash of the tabs and settings they were computed from.
    pub(super) tab_descriptions: std::cell::RefCell<HashMap<u32, (u64, HashMap<u32, String>)>>,
    /// multiEditorTabsControl.ts `lastMouseWheelEventTime`.
    pub(super) last_tab_wheel: Cell<Option<std::time::Instant>>,
    /// The group whose title `...` opened the context menu: its button keeps `.monaco-dropdown.active` while it shows.
    pub(super) title_menu_group: Option<u32>,
    /// modalEditorPart.ts `previousMainWindowActiveElement`: the focus before the modal part opened, back when it closes.
    pub(super) modal_previous_focus: Option<gpui::FocusHandle>,
}

impl EditorGroups {
    /// Makes `part`'s layout the one in the fields, parking the current part's.
    pub(super) fn switch_part(&mut self, part: u32) {
        if part == self.part {
            return;
        }
        let index = self.parked.iter().position(|(id, _)| *id == part).expect("an open part");
        let (_, layout) = self.parked.remove(index);
        let leaving = PartLayout {
            grid: std::mem::replace(&mut self.grid, layout.grid),
            part_bounds: std::mem::replace(&mut self.part_bounds, layout.part_bounds),
            hovered_sash: std::mem::replace(&mut self.hovered_sash, layout.hovered_sash),
            sash_hover: std::mem::replace(&mut self.sash_hover, layout.sash_hover),
        };
        self.parked.push((self.part, leaving));
        self.part = part;
    }

    pub(super) fn part_grid(&self, part: u32) -> Option<&EditorGrid> {
        if part == self.part {
            return self.grid.as_ref();
        }
        self.parked.iter().find(|(id, _)| *id == part).and_then(|(_, layout)| layout.grid.as_ref())
    }

    /// The auxiliary part whose grid holds `group`.
    fn auxiliary_part_of(&self, group: u32) -> Option<u32> {
        let current = std::iter::once((self.part, self.grid.as_ref()));
        let parked = self.parked.iter().map(|(id, layout)| (*id, layout.grid.as_ref()));
        current.chain(parked).find(|(id, grid)| *id != MAIN_PART && grid.is_some_and(|grid| grid.groups().contains(&group))).map(|(id, _)| id)
    }

    /// The part of the active group.
    pub(super) fn active_part(&self) -> u32 {
        self.part
    }
}

/// Editors that cannot be copied into a new group (`EditorInputCapabilities.Singleton` or not serializable):
/// a split of one of them makes an empty group.
pub(super) fn copies_into_split(scheme: &str) -> bool {
    !matches!(scheme, WEBVIEW_PANEL_SCHEME | SEARCH_EDITOR_SCHEME)
}

impl Workbench {
    pub(super) fn register_editor_group_actions(&mut self) {
        self.register_locked_group_commands();
        self.commands.register("workbench.action.closeEditorsInOtherGroups", |workbench, _, window, cx| {
            workbench.leave_panel_group();
            let keep = workbench.editors.id;
            let others = workbench.editors.group_ids_mru().into_iter().filter(|group| *group != keep && !is_panel_group(*group)).collect();
            workbench.close_editors_in_groups(others, keep, window, cx)
        });
        let splits = [
            ("workbench.action.splitEditor", None),
            ("workbench.action.splitEditorRight", Some(Direction::Right)),
            ("workbench.action.splitEditorLeft", Some(Direction::Left)),
            ("workbench.action.splitEditorUp", Some(Direction::Up)),
            ("workbench.action.splitEditorDown", Some(Direction::Down)),
        ];
        for (id, direction) in splits {
            self.commands.register(id, move |workbench, args, window, cx| {
                workbench.leave_panel_group();
                // `resolveCommandsContext`: the tab menu's editor is the one split.
                if let Some(index) = workbench.context_editor(&args) {
                    workbench.editors.activate(index);
                }
                let direction = direction.unwrap_or_else(|| workbench.side_by_side_direction());
                workbench.split_editor(direction, window, cx);
                Outcome::done()
            });
        }
        self.commands.register("workbench.action.splitEditorOrthogonal", |workbench, _, window, cx| {
            workbench.leave_panel_group();
            let direction = match workbench.side_by_side_direction() {
                Direction::Right => Direction::Down,
                _ => Direction::Right,
            };
            workbench.split_editor(direction, window, cx);
            Outcome::done()
        });
        let ordinals = ["First", "Second", "Third", "Fourth", "Fifth", "Sixth", "Seventh", "Eighth"];
        for (index, ordinal) in ordinals.into_iter().enumerate() {
            self.commands.register(format!("workbench.action.focus{ordinal}EditorGroup"), move |workbench, _, window, cx| {
                workbench.leave_panel_group();
                workbench.focus_group_at(index, window, cx);
                Outcome::done()
            });
        }
        self.commands.register("workbench.action.focusActiveEditorGroup", |workbench, _, window, cx| {
            workbench.leave_panel_group();
            workbench.focus_group(workbench.editors.id, window, cx);
            Outcome::done()
        });
        for (id, next) in [("workbench.action.focusNextGroup", true), ("workbench.action.focusPreviousGroup", false)] {
            self.commands.register(id, move |workbench, _, window, cx| {
                workbench.leave_panel_group();
                if let Some(target) = workbench.group_by_location(next, true) {
                    workbench.focus_group(target, window, cx);
                }
                Outcome::done()
            });
        }
        let directions = [("Left", Direction::Left), ("Right", Direction::Right), ("Above", Direction::Up), ("Below", Direction::Down)];
        for (name, direction) in directions {
            self.commands.register(format!("workbench.action.focus{name}Group"), move |workbench, _, window, cx| {
                workbench.leave_panel_group();
                if let Some(target) = workbench.group_in_direction(direction) {
                    workbench.focus_group(target, window, cx);
                }
                Outcome::done()
            });
            self.commands.register(format!("workbench.action.moveEditorTo{name}Group"), move |workbench, _, window, cx| {
                workbench.leave_panel_group();
                let target = workbench.group_in_direction(direction).unwrap_or_else(|| workbench.add_group_beside(direction));
                workbench.move_active_editor_to(target, window, cx);
                Outcome::done()
            });
            // editorActions.ts `AbstractCreateEditorGroupAction`: an empty group beside the active one, activated. It
            // takes the focus from the editor part or from nowhere; a focused list or tree keeps it, to pick what
            // opens in the new group.
            self.commands.register(format!("workbench.action.newGroup{name}"), move |workbench, _, window, cx| {
                workbench.leave_panel_group();
                let focus_new_group = workbench.focus_is_in_editor_part_or_nowhere(window, cx);
                let group = workbench.add_group_beside(direction);
                if focus_new_group {
                    workbench.focus_group(group, window, cx);
                } else {
                    workbench.activate_group(group);
                    workbench.editors_changed(cx);
                }
                Outcome::done()
            });
        }
        for (name, direction) in [("Left", Direction::Left), ("Right", Direction::Right), ("Up", Direction::Up), ("Down", Direction::Down)] {
            self.commands.register(format!("workbench.action.moveActiveEditorGroup{name}"), move |workbench, _, _, cx| {
                workbench.leave_panel_group();
                workbench.move_active_group(direction, cx);
                Outcome::done()
            });
        }
        for (id, next) in [("workbench.action.moveEditorToNextGroup", true), ("workbench.action.moveEditorToPreviousGroup", false)] {
            self.commands.register(id, move |workbench, _, window, cx| {
                workbench.leave_panel_group();
                let target = match workbench.group_by_location(next, false) {
                    Some(target) => target,
                    None if next => workbench.add_group_beside(workbench.side_by_side_direction()),
                    None => workbench.add_group_beside(opposite(workbench.side_by_side_direction())),
                };
                workbench.move_active_editor_to(target, window, cx);
                Outcome::done()
            });
        }
        for (id, last) in [("workbench.action.moveEditorToFirstGroup", false), ("workbench.action.moveEditorToLastGroup", true)] {
            self.commands.register(id, move |workbench, _, window, cx| {
                workbench.leave_panel_group();
                let groups = workbench.groups_in_grid_order();
                let target = if last { groups[groups.len() - 1] } else { groups[0] };
                workbench.move_active_editor_to(target, window, cx);
                Outcome::done()
            });
        }
        // editorCommands.ts `moveCopyEditorsToGroup` by group: the tab menu's editor (else the active one) moves to the
        // group in that direction, a new group there when there is none.
        let moves = [
            ("workbench.action.moveEditorToAboveGroup", Direction::Up),
            ("workbench.action.moveEditorToBelowGroup", Direction::Down),
            ("workbench.action.moveEditorToLeftGroup", Direction::Left),
            ("workbench.action.moveEditorToRightGroup", Direction::Right),
        ];
        for (id, direction) in moves {
            self.commands.register(id, move |workbench, args, window, cx| {
                workbench.leave_panel_group();
                let Some(index) = workbench.context_editor(&args) else { return Outcome::done() };
                workbench.editors.activate(index);
                let target = workbench.group_in_direction(direction).unwrap_or_else(|| workbench.add_group_beside(direction));
                workbench.move_active_editor_to(target, window, cx);
                Outcome::done()
            });
        }
        self.commands.register("workbench.action.closeAllGroups", |workbench, _, window, cx| workbench.close_all_groups(window, cx));
        self.commands.register("workbench.action.closeGroup", |workbench, _, window, cx| {
            workbench.leave_panel_group();
            workbench.close_group(workbench.editors.id, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.joinTwoGroups", |workbench, _, window, cx| {
            workbench.leave_panel_group();
            let source = workbench.editors.id;
            let target = [Direction::Right, Direction::Down, Direction::Left, Direction::Up].into_iter().find_map(|direction| workbench.group_in_direction(direction));
            if let Some(target) = target {
                workbench.merge_group(source, target, window, cx);
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.joinAllGroups", |workbench, _, window, cx| {
            workbench.leave_panel_group();
            let target = workbench.editors.id;
            for source in workbench.groups_in_grid_order().into_iter().filter(|group| *group != target) {
                workbench.merge_group(source, target, window, cx);
            }
            Outcome::done()
        });
        let layouts: [(&str, Orientation, Vec<GroupLayout>); 8] = [
            ("Single", Orientation::Horizontal, leaves(1)),
            ("TwoColumns", Orientation::Horizontal, leaves(2)),
            ("ThreeColumns", Orientation::Horizontal, leaves(3)),
            ("TwoRows", Orientation::Vertical, leaves(2)),
            ("ThreeRows", Orientation::Vertical, leaves(3)),
            ("TwoByTwoGrid", Orientation::Horizontal, vec![GroupLayout { size: None, groups: leaves(2) }, GroupLayout { size: None, groups: leaves(2) }]),
            ("TwoColumnsBottom", Orientation::Vertical, vec![GroupLayout { size: None, groups: Vec::new() }, GroupLayout { size: None, groups: leaves(2) }]),
            ("TwoRowsRight", Orientation::Horizontal, vec![GroupLayout { size: None, groups: Vec::new() }, GroupLayout { size: None, groups: leaves(2) }]),
        ];
        for (name, orientation, groups) in layouts {
            self.commands.register(format!("workbench.action.editorLayout{name}"), move |workbench, _, window, cx| {
                workbench.leave_panel_group();
                workbench.apply_editor_layout(orientation, &groups, window, cx);
                Outcome::done()
            });
        }
        // editorCommands.ts `registerEditorGroupsLayoutCommands`.
        for id in ["layoutEditorGroups", "vscode.setEditorLayout"] {
            self.commands.register(id, |workbench, args, window, cx| workbench.apply_editor_layout_argument(args.first(), window, cx));
        }
        self.commands.register("vscode.getEditorLayout", |workbench, _, _, _| Outcome::Ready(Ok(workbench.editor_layout())));
        self.commands.register("workbench.action.toggleEditorGroupLayout", |workbench, _, _, cx| {
            workbench.leave_panel_group();
            if let Some(grid) = workbench.editor_groups.grid.as_mut() {
                let flipped = match grid.orientation() {
                    Orientation::Horizontal => Orientation::Vertical,
                    Orientation::Vertical => Orientation::Horizontal,
                };
                grid.set_orientation(flipped);
                cx.notify();
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.evenEditorWidths", |workbench, _, _, cx| {
            workbench.leave_panel_group();
            if let Some(grid) = workbench.editor_groups.grid.as_mut() {
                grid.distribute();
                cx.notify();
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.toggleEditorWidths", |workbench, _, _, cx| {
            workbench.leave_panel_group();
            let active = workbench.editors.id;
            if let Some(grid) = workbench.editor_groups.grid.as_mut() {
                match grid.is_expanded(active) {
                    true => grid.distribute(),
                    false => grid.expand(active),
                }
                cx.notify();
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.toggleMaximizeEditorGroup", |workbench, _, _, cx| {
            workbench.leave_panel_group();
            let active = workbench.editors.id;
            if let Some(grid) = workbench.editor_groups.grid.as_mut() {
                let restored = grid.is_maximized();
                match restored {
                    true => grid.restore(),
                    false => grid.maximize(active),
                }
                if restored && workbench.editor_groups.part == MAIN_PART {
                    workbench.named_layout_group_restored();
                }
                cx.notify();
            }
            Outcome::done()
        });
    }

    /// The editor part's context keys (editorPart.ts `handleContextKeys`, editorGroupView.ts).
    pub(super) fn editor_groups_context(&self, context: &mut crate::contextkey::KeyContext) {
        let groups = self.part_groups(self.editor_groups.part);
        // The modal group is in no grid: its keys follow the part's group active before it.
        let active = self.editors.group_ids_mru().into_iter().find(|group| groups.contains(group)).expect("the part has a group");
        let index = groups.iter().position(|group| *group == active).expect("found in the grid above");
        let maximized = self.editor_groups.grid.as_ref().is_some_and(EditorGrid::is_maximized);
        context.insert("multipleEditorGroups".into(), json!(self.groups_in_grid_order().len() > 1));
        context.insert("editorPartMultipleEditorGroups".into(), json!(groups.len() > 1));
        context.insert("editorPartMaximizedEditorGroup".into(), json!(maximized));
        context.insert("activeEditorGroupEmpty".into(), json!(self.editors.group_tabs(self.editor_group_id()).0.is_empty()));
        context.insert("activeEditorGroupIndex".into(), json!(index + 1));
        context.insert("activeEditorGroupLast".into(), json!(index + 1 == groups.len()));
        context.insert("activeEditorGroupLocked".into(), json!(self.editors.locked.contains(&self.editor_group_id())));
        context.insert("groupEditorsCount".into(), json!(self.editors.group_tabs(self.editor_group_id()).0.len()));
    }

    /// editorParts.ts `getGroups(GroupsOrder.GRID_APPEARANCE)`: the main part's groups, then each auxiliary part's in
    /// the order the parts opened.
    pub(super) fn groups_in_grid_order(&self) -> Vec<u32> {
        let mut groups = self.part_groups(MAIN_PART);
        for part in self.auxiliary_windows.part_ids() {
            groups.extend(self.part_groups(part));
        }
        groups
    }

    /// editorParts.ts `getGroups(GRID_APPEARANCE)` includes the modal part for editor lookups and host columns.
    /// Keep it out of the grid used for splits and layout.
    pub(super) fn groups_including_modal(&self) -> impl Iterator<Item = u32> {
        self.groups_in_grid_order().into_iter().chain(self.modal_group_open().then_some(MODAL_GROUP))
    }

    /// A part's groups in grid order.
    pub(super) fn part_groups(&self, part: u32) -> Vec<u32> {
        match self.editor_groups.part_grid(part) {
            Some(grid) => grid.groups(),
            None => self.editors.group_ids_mru().into_iter().filter(|group| self.part_of_group(*group) == Some(part)).take(1).collect(),
        }
    }

    /// The part `group` is in; `None` for a group in no part's grid: the modal and panel groups and a side by side
    /// editor's secondary side.
    pub(super) fn part_of_group(&self, group: u32) -> Option<u32> {
        if group == MODAL_GROUP || is_panel_group(group) || self.editors.is_side_group(group) {
            return None;
        }
        Some(self.editor_groups.auxiliary_part_of(group).unwrap_or(MAIN_PART))
    }

    /// Runs `run` with `part`'s layout in the fields, then brings the active part's back.
    pub(super) fn in_part<R>(&mut self, part: u32, run: impl FnOnce(&mut Self) -> R) -> R {
        let active = self.editor_groups.part;
        self.editor_groups.switch_part(part);
        let result = run(self);
        self.editor_groups.switch_part(active);
        result
    }

    /// The active editor group: the active group, or while the panel's editor has focus the group active before it.
    pub(super) fn editor_group_id(&self) -> u32 {
        self.editors.group_ids_mru()[0]
    }

    /// Editor group commands act on the editor groups: focus in the panel's editor gives way to the last group first.
    pub(super) fn leave_panel_group(&mut self) {
        if is_panel_group(self.editors.id) {
            let group = self.editor_group_id();
            self.activate_group(group);
        }
        self.leave_side_group();
    }

    /// `preferredSideBySideGroupDirection`: `workbench.editor.openSideBySideDirection`.
    pub(super) fn side_by_side_direction(&self) -> Direction {
        match self.setting("workbench.editor.openSideBySideDirection").as_str() {
            Some("down") => Direction::Down,
            _ => Direction::Right,
        }
    }

    /// editorPart.ts `getSplitSizingStyle`.
    fn split_sizing(&self) -> SplitSizing {
        match self.setting("workbench.editor.splitSizing").as_str() {
            Some("distribute") => SplitSizing::Distribute,
            Some("split") => SplitSizing::Split,
            _ => SplitSizing::Auto,
        }
    }

    /// editorCommands.ts `splitEditor`: a new group beside the active one with a copy of its active editor, focused.
    pub(super) fn split_editor(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let copy = self.editors.active_tab().is_some_and(|tab| {
            let scheme = &tab.document().scheme;
            // ExtensionsInput is a Singleton for Split Editor, not the explicit copy-to-group command.
            scheme != EXTENSION_EDITOR_SCHEME && copies_into_split(scheme)
        });
        let source = self.editors.id;
        let source_tab = self.editors.active_tab().map(|tab| tab.model_id);
        let group = self.editors.add_group(copy);
        if let (Some(source_tab), Some(copy_tab)) = (source_tab, self.editors.group_tabs(group).0.first().map(|tab| tab.model_id)) {
            self.copy_custom_text_editor(source_tab, copy_tab, cx);
        }
        self.add_to_grid(source, direction, group);
        self.focus_group(group, window, cx);
        self.resolve_custom_editors(cx);
    }

    /// editorActions.ts `CloseEditorsInOtherGroupsAction`: each group closes all its editors in turn (a save prompt
    /// waits), then `keep` has the focus again.
    pub(super) fn close_editors_in_groups(&mut self, groups: Vec<u32>, keep: u32, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        self.close_all_in_groups(groups, keep, true, window, cx)
    }

    /// Each group's `closeAllEditors({ excludeSticky })` in turn (a save prompt waits), from the last of `groups`;
    /// then `keep` has the focus again.
    fn close_all_in_groups(&mut self, mut groups: Vec<u32>, keep: u32, exclude_sticky: bool, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let Some(group) = groups.pop() else {
            // An emptied group may have closed (`workbench.editor.closeEmptyGroups`).
            if self.groups_in_grid_order().contains(&keep) {
                self.focus_group(keep, window, cx);
            }
            return Outcome::done();
        };
        if !self.groups_including_modal().any(|open| open == group) {
            return self.close_all_in_groups(groups, keep, exclude_sticky, window, cx);
        }
        self.focus_group(group, window, cx);
        let first = if exclude_sticky { self.editors.sticky_count() } else { 0 };
        match self.close_editors((first..self.editors.editors.len()).collect(), window, cx) {
            Outcome::Ready(_) => self.close_all_in_groups(groups, keep, exclude_sticky, window, cx),
            Outcome::Pending(closing) => {
                let (sender, receiver) = futures::channel::oneshot::channel();
                cx.spawn_in(window, async move |workbench, cx| {
                    let _ = closing.await;
                    let next = workbench.update_in(cx, |workbench, window, cx| workbench.close_all_in_groups(groups, keep, exclude_sticky, window, cx));
                    if let Ok(Outcome::Pending(next)) = next {
                        let _ = next.await;
                    }
                    let _ = sender.send(Ok(Value::Null));
                })
                .detach();
                Outcome::Pending(receiver)
            }
        }
    }

    /// editorActions.ts `CloseAllEditorGroupsAction`: every group closes all its editors, sticky ones included, from
    /// the last in grid order so the first group stays; then each group left empty is removed (the main part keeps
    /// one).
    fn close_all_groups(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        self.leave_panel_group();
        let groups = self.groups_in_grid_order();
        let keep = groups[0];
        match self.close_all_in_groups(groups, keep, false, window, cx) {
            Outcome::Ready(_) => {
                self.remove_empty_groups(window, cx);
                Outcome::done()
            }
            Outcome::Pending(closing) => {
                let (sender, receiver) = futures::channel::oneshot::channel();
                cx.spawn_in(window, async move |workbench, cx| {
                    let _ = closing.await;
                    let _ = workbench.update_in(cx, |workbench, window, cx| workbench.remove_empty_groups(window, cx));
                    let _ = sender.send(Ok(Value::Null));
                })
                .detach();
                Outcome::Pending(receiver)
            }
        }
    }

    /// `removeGroup` of every empty group; the main part keeps its last one.
    fn remove_empty_groups(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for group in self.groups_in_grid_order() {
            let empty = self.editors.group_tabs(group).0.is_empty();
            let removable = match self.part_of_group(group) {
                Some(MAIN_PART) => self.part_groups(MAIN_PART).len() > 1,
                _ => true,
            };
            if empty && removable {
                self.remove_group(group);
            }
        }
        self.focus_group(self.editors.id, window, cx);
    }

    /// `addGroup` without an editor, beside the active group; answers the new group.
    pub(super) fn add_group_beside(&mut self, direction: Direction) -> u32 {
        let source = self.editors.id;
        let group = self.editors.add_group(false);
        self.add_to_grid(source, direction, group);
        group
    }

    /// editorGroupColumn.ts `columnToEditorGroup`: ACTIVE (-1) keeps the active group; column `n` is the nth group in
    /// grid order, adding groups in the side-by-side direction up to it below 9; else SIDE (-2), the group beside
    /// the active one, created when there is none or it is locked without `opening` open (editorGroupFinder.ts).
    pub(super) fn activate_column(&mut self, column: &Value, opening: Option<(&str, &std::path::Path)>) {
        self.leave_panel_group();
        let Some(column) = column.as_i64().filter(|column| *column >= 0 || *column == -2) else { return };
        let direction = self.side_by_side_direction();
        if (0..9).contains(&column) {
            while self.groups_in_grid_order().len() <= column as usize {
                let last = *self.groups_in_grid_order().last().expect("one group at least");
                self.activate_group(last);
                self.add_group_beside(direction);
            }
        }
        let target = match self.groups_in_grid_order().get(column as usize) {
            Some(&group) if column >= 0 => group,
            _ => {
                let has_opening = |workbench: &Self, group: u32| opening.is_some_and(|(scheme, path)| workbench.editors.group_tabs(group).0.iter().any(|editor| editor.document().matches_tab_resource(scheme, path)));
                let side = self.group_in_direction(direction).filter(|group| !self.editors.locked.contains(group) || has_opening(self, *group));
                side.unwrap_or_else(|| self.add_group_beside(direction))
            }
        };
        self.activate_group(target);
    }

    /// editorGroupFinder.ts `doFindGroup` for an open without a group or `options.index`: the most recently active group
    /// with the editor active for `revealIfVisible`, else, for `revealIfOpened` or `workbench.editor.revealIfOpen`, one
    /// that has it open, a group with it active first. The modal group counts only with `useModal: all`
    /// (`handleModalEditorPart` sends any other open from it to the main part).
    pub(super) fn reveal_group(&self, options: &Value, is_editor: impl Fn(&crate::editor::OpenEditor) -> bool) -> Option<u32> {
        if explicit_group(&options["position"]) || options["index"].is_number() {
            return None;
        }
        let modal_counts = self.setting("workbench.editor.useModal") == json!("all");
        let groups: Vec<u32> = self.editors.group_ids_mru().into_iter().filter(|group| *group != MODAL_GROUP || modal_counts).collect();
        let active_in = |group: &u32| {
            let (editors, active) = self.editors.group_tabs(*group);
            active.is_some_and(|index| is_editor(&editors[index]))
        };
        if options["revealIfVisible"] == json!(true) && let Some(group) = groups.iter().find(|group| active_in(group)) {
            return Some(*group);
        }
        if options["revealIfOpened"] != json!(true) && self.setting("workbench.editor.revealIfOpen") != json!(true) {
            return None;
        }
        let opened_in = |group: &u32| self.editors.group_tabs(*group).0.iter().any(&is_editor);
        groups.iter().find(|group| active_in(group)).or_else(|| groups.iter().find(|group| opened_in(group))).copied()
    }
}

/// editorGroupFinder.ts `doFindGroup`: a column (`>= 0`) or SIDE (-2) names the group; ACTIVE (-1) or none leaves it
/// to the finder.
pub(super) fn explicit_group(column: &Value) -> bool {
    column.as_i64().is_some_and(|column| column >= 0 || column == -2)
}

impl Workbench {
    fn add_to_grid(&mut self, reference: u32, direction: Direction, group: u32) {
        // auxiliaryEditorPart.ts `getAddGroupLocation`: a compact editor window adds groups to the main part.
        if self.part_of_group(reference).is_some_and(|part| self.is_compact_part(part)) {
            let main = self.part_active_group(MAIN_PART).expect("the main part has a group");
            return self.in_part(MAIN_PART, |workbench| workbench.add_to_grid(main, direction, group));
        }
        let sizing = self.split_sizing();
        let bounds = self.editor_groups.part_bounds.get();
        let grid = self.editor_groups.grid.get_or_insert_with(|| EditorGrid::new(reference, bounds.size.width, bounds.size.height));
        grid.add_group(reference, direction, group, sizing);
    }

    /// `activateGroup` and the focus of its editor (`IEditorGroup.focus`).
    pub(crate) fn focus_group(&mut self, group: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.activate_group(group);
        self.editors_changed(cx);
        // editorGroupView.ts `focus` focuses the active pane: a webview editor focuses its webview.
        // A media diff's active editor is its hidden text editor, which no preview shows over.
        let webview = self.editors.active().and_then(|editor| self.webview_panels.panels.iter().find(|panel| panel.shows(editor))).or_else(|| self.active_media_panel());
        match webview.map(|panel| panel.handle.clone()) {
            Some(handle) => self.focus_webview_panel(&handle, window, cx),
            None => self.focus_editor_in_its_window(window, cx),
        }
    }

    /// Focuses the active group's editor in the window that shows the group, which comes to the front when it is
    /// not `window`.
    pub(super) fn focus_editor_in_its_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.group_window(self.editors.id).filter(|target| *target != window.window_handle()) else {
            return window.focus(&self.editor_focus, cx);
        };
        let focus = self.editor_focus.clone();
        cx.defer(move |cx| {
            let _ = target.update(cx, |_, window, cx| {
                window.activate_window();
                window.focus(&focus, cx);
            });
        });
    }

    /// Makes `group` the active one: its code editor state comes back from `views`, the leaving one goes there.
    pub(super) fn activate_group(&mut self, group: u32) {
        let previous = self.editors.id;
        if group == previous {
            return;
        }
        let view = self.editor_groups.views.remove(&group).unwrap_or_default();
        let leaving = GroupView {
            text_area_left: std::mem::replace(&mut self.text_area_left, view.text_area_left),
            text_area_bounds: std::mem::replace(&mut self.text_area_bounds, view.text_area_bounds),
            minimap_info: std::mem::replace(&mut self.minimap.info, view.minimap_info),
        };
        self.editor_groups.views.insert(previous, leaving);
        self.editors.activate_group(group);
        if let Some(part) = self.part_of_group(group) {
            self.editor_groups.switch_part(part);
        }
        self.find_editor_changed();
    }

    /// Runs `run` with `group` as the active group, then brings the active group and part back.
    pub(super) fn with_group<R>(&mut self, group: u32, run: impl FnOnce(&mut Self) -> R) -> R {
        let (active, part) = (self.editors.id, self.editor_groups.part);
        self.activate_group(group);
        let result = run(self);
        self.activate_group(active);
        self.editor_groups.switch_part(part);
        result
    }

    /// editorCommands.ts `focusGroup` by index: the next index past the last group adds one beside it.
    fn focus_group_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let groups = self.groups_in_grid_order();
        let group = match groups.get(index) {
            Some(group) => *group,
            None if index == groups.len() => {
                let last = groups[groups.len() - 1];
                let direction = self.side_by_side_direction();
                let group = self.editors.add_group(false);
                self.add_to_grid(last, direction, group);
                group
            }
            None => return,
        };
        self.focus_group(group, window, cx);
    }

    /// `findGroup({ location: NEXT | PREVIOUS }, active, wrap)`.
    fn group_by_location(&self, next: bool, wrap: bool) -> Option<u32> {
        let groups = self.groups_in_grid_order();
        let index = groups.iter().position(|group| *group == self.editors.id)?;
        match next {
            true if index + 1 < groups.len() => Some(groups[index + 1]),
            false if index > 0 => Some(groups[index - 1]),
            true => wrap.then(|| groups[0]).filter(|group| *group != self.editors.id),
            false => wrap.then(|| groups[groups.len() - 1]).filter(|group| *group != self.editors.id),
        }
    }

    /// `findGroup({ direction }, active)`.
    pub(super) fn group_in_direction(&self, direction: Direction) -> Option<u32> {
        self.editor_groups.grid.as_ref()?.neighbor(self.editors.id, direction)
    }

    /// editorCommands.ts `moveActiveEditorToGroup`: the editor leaves its group, the target shows and focuses it,
    /// and the source closes once empty when `workbench.editor.closeEmptyGroups` is on.
    pub(super) fn move_active_editor_to(&mut self, target: u32, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.editors.id;
        let Some(index) = self.editors.active_index().filter(|_| target != source) else { return };
        let editor = self.editors.take_editor(index);
        self.activate_group(target);
        self.insert_moved_editor(editor);
        self.close_group_if_empty(source);
        self.focus_group(target, window, cx);
    }

    /// `mergeGroup`: every editor of `source` moves to the end of `target`, then `source` closes.
    pub(super) fn merge_group(&mut self, source: u32, target: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.with_group(source, |workbench| {
            let moved: Vec<_> = (0..workbench.editors.editors.len()).map(|_| workbench.editors.take_editor(0)).collect();
            workbench.with_group(target, |workbench| {
                let active = workbench.editors.active_index();
                for editor in moved {
                    workbench.insert_moved_editor(editor);
                }
                if let Some(active) = active {
                    workbench.editors.activate(active);
                }
            });
        });
        self.remove_group(source);
        self.focus_group(target, window, cx);
    }

    /// `workbench.action.closeGroup` (`removeGroup`): a group with editors merges into the part's most recent other
    /// group; an editor window's last group closes the window (auxiliaryEditorPart.ts `removeGroup`).
    fn close_group(&mut self, group: u32, window: &mut Window, cx: &mut Context<Self>) {
        let part = self.part_of_group(group);
        let mru = self.editors.group_ids_mru();
        let Some(&next) = mru.iter().find(|other| **other != group && self.part_of_group(**other) == part) else {
            if let Some(part) = part.filter(|part| *part != MAIN_PART) {
                self.close_auxiliary_window(part, cx);
            }
            return;
        };
        let has_editors = if group == self.editors.id { !self.editors.editors.is_empty() } else { self.editors.group(group).is_some_and(|state| !state.editors.is_empty()) };
        if has_editors {
            return self.merge_group(group, next, window, cx);
        }
        self.remove_group(group);
        self.focus_group(self.editors.id, window, cx);
    }

    /// editorGroupView.ts `doCloseEditor`: the last editor of a group closed with `workbench.editor.closeEmptyGroups`.
    pub(super) fn close_group_if_empty(&mut self, group: u32) {
        let empty = if group == self.editors.id { self.editors.editors.is_empty() } else { self.editors.group(group).is_some_and(|state| state.editors.is_empty()) };
        // The main part keeps its last group; an auxiliary part's last group goes with its window
        // (auxiliaryEditorPart.ts `removeGroup`).
        let removable = match self.part_of_group(group) {
            Some(MAIN_PART) => self.part_groups(MAIN_PART).len() > 1,
            Some(_) => true,
            None => !is_panel_group(group),
        };
        // The modal part enforces `closeEmptyGroups`: its group goes with its last editor.
        if empty && (group == MODAL_GROUP || removable && self.setting("workbench.editor.closeEmptyGroups") != json!(false)) {
            self.remove_group(group);
        }
    }

    /// `removeGroup`: the group's editors close; the most recent other group becomes active when it was.
    pub(super) fn remove_group(&mut self, group: u32) {
        let part = self.part_of_group(group);
        if group == self.editors.id {
            let next = self.editors.group_ids_mru()[1];
            self.activate_group(next);
        }
        self.editors.remove_group(group);
        self.editor_groups.views.remove(&group);
        self.remove_from_navigation(|entry| entry.group == group);
        let sizing = self.split_sizing();
        let Some(part) = part else { return };
        let emptied = self.in_part(part, |workbench| {
            // `applyLayout` takes the groups it drops out of the grid before their editors merge.
            let grid = workbench.editor_groups.grid.as_mut().filter(|grid| grid.groups().contains(&group));
            // An editor window's last group: the part goes with it.
            if grid.as_ref().is_some_and(|grid| grid.groups().len() == 1) {
                return true;
            }
            if let Some(grid) = grid {
                grid.remove_group(group, sizing);
            }
            if part == MAIN_PART && workbench.editor_groups.grid.as_ref().is_some_and(|grid| grid.groups().len() < 2) {
                workbench.editor_groups.grid = None;
            }
            false
        });
        if emptied {
            self.close_auxiliary_part(part);
        }
    }

    /// `moveGroup`: the active group goes to the other side of its neighbor in `direction`.
    fn move_active_group(&mut self, direction: Direction, cx: &mut Context<Self>) {
        let group = self.editors.id;
        let Some(target) = self.group_in_direction(direction) else { return };
        let sizing = self.split_sizing();
        let grid = self.editor_groups.grid.as_mut().expect("a neighbor is in the grid");
        grid.remove_group(group, sizing);
        grid.add_group(target, direction, group, sizing);
        // The columns change: the host hears the new view columns and tab model.
        self.editors_changed(cx);
    }

    /// editorPart.ts `applyLayout`: the groups take the new layout in grid order; the editors of groups left
    /// without a place move to the last group.
    pub(super) fn apply_editor_layout(&mut self, orientation: Orientation, groups: &[GroupLayout], window: &mut Window, cx: &mut Context<Self>) {
        // `shouldRestoreFocus`: the active group has the focus again when the editor part had it or nothing did.
        let restore_focus = self.focus_is_in_editor_part_or_nowhere(window, cx);
        let bounds = self.editor_groups.part_bounds.get();
        let active = self.editors.id;
        let mut grid = self.editor_groups.grid.take().unwrap_or_else(|| EditorGrid::new(active, bounds.size.width, bounds.size.height));
        let mut added = Vec::new();
        let editors = &mut self.editors;
        let dropped = grid.apply_layout(orientation, groups, &mut || {
            let group = editors.add_group(false);
            added.push(group);
            group
        });
        let order = grid.groups();
        self.editor_groups.grid = Some(grid);
        let last = order[order.len() - 1];
        for group in dropped {
            self.merge_group(group, last, window, cx);
        }
        if order.len() == 1 && self.editor_groups.part == MAIN_PART {
            self.editor_groups.grid = None;
        }
        let focus = if order.contains(&active) { active } else { last };
        if restore_focus {
            self.focus_group(focus, window, cx);
        } else {
            self.activate_group(focus);
            self.editors_changed(cx);
        }
    }

    /// editorCommands.ts `applyEditorLayout`, the `EditorGroupLayout` an extension or a keybinding passes: anything
    /// but an object is ignored. editorPart.ts `toGridViewOrientation`: 0 is a row of groups and any other number a
    /// column; without a number a grid in two dimensions keeps its orientation and a row or a column turns into the
    /// other (microsoft/vscode#52975).
    fn apply_editor_layout_argument(&mut self, layout: Option<&Value>, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let Some(layout) = layout.filter(|layout| layout.is_object()) else { return Outcome::done() };
        // `countGroups` walks `layout.groups`.
        let Some(groups) = layout["groups"].as_array() else { return Outcome::error("groups is not iterable") };
        self.leave_panel_group();
        let orientation = match layout["orientation"].as_f64() {
            Some(orientation) if orientation == 0. => Orientation::Horizontal,
            Some(_) => Orientation::Vertical,
            None => self.with_editor_grid(|grid| if grid.is_two_dimensional() { grid.orientation() } else { orthogonal(grid.orientation()) }),
        };
        self.apply_editor_layout(orientation, &super::named_layouts::group_layouts(groups), window, cx);
        Outcome::done()
    }

    /// editorPart.ts `getLayout`: the grid of the active part as an `EditorGroupLayout`, each `size` the group's or
    /// the branch's along its row or column (`ISerializedNode.size`).
    fn editor_layout(&self) -> Value {
        let (SerializedNode::Branch { children, .. }, orientation, ..) = self.with_editor_grid(EditorGrid::serialize) else { unreachable!("the root is a branch") };
        let orientation = if orientation == Orientation::Vertical { 1 } else { 0 };
        json!({ "orientation": orientation, "groups": children.iter().map(group_layout_argument).collect::<Vec<_>>() })
    }

    /// The grid of the active part. A group alone has none: it reads as the grid it would start.
    fn with_editor_grid<R>(&self, read: impl FnOnce(&EditorGrid) -> R) -> R {
        match self.editor_groups.grid.as_ref() {
            Some(grid) => read(grid),
            None => {
                let bounds = self.editor_groups.part_bounds.get();
                read(&EditorGrid::new(self.editor_group_id(), bounds.size.width, bounds.size.height))
            }
        }
    }

    /// layout.ts `hasMoreThanOneColumn` unless a group is maximized.
    pub(super) fn editor_groups_have_several_columns(&self) -> bool {
        let Some(grid) = self.editor_groups.grid.as_ref().filter(|grid| !grid.is_maximized()) else { return false };
        let bounds = grid.bounds();
        bounds.iter().any(|(_, rect)| rect.x != bounds[0].1.x)
    }

    /// The window y of the active group's `.split-view-view`, its editors' `offsetParent`.
    pub(super) fn active_group_top(&self) -> f32 {
        let part_top = self.editor_groups.part_bounds.get().origin.y;
        let Some(grid) = self.editor_groups.grid.as_ref() else { return part_top };
        let rect_top = grid.bounds().into_iter().find(|(group, _)| *group == self.editors.id).map_or(0., |(_, rect)| rect.y);
        part_top + rect_top
    }

    /// The editor part: one card holding every group at its place in the grid, the separators and sashes between them.
    pub(super) fn editor_groups_part(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let part_bounds = self.editor_groups.part_bounds.clone();
        // The centered layout's margins beside the groups (centeredViewLayout.ts), measured out of the groups' room.
        let margins = self.centered_margins();
        let (left, right) = margins.unwrap_or_default();
        // The grid and the watermark's shortcuts are laid out from the size measured on the frame before.
        let measure = canvas(
            move |bounds, window, cx| {
                let bounds = bounds.map(f32::from);
                if part_bounds.replace(bounds) != bounds {
                    super::part_view::redraw_after_frame(window, cx);
                }
            },
            |_, _, _, _| (),
        )
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(left))
        .right(px(right));
        let centered_chrome = self.centered_layout_chrome(margins, cx);
        // floatingPanels.css floats the main window's parts; an editor window's part fills it.
        let floating = self.editor_groups.part == MAIN_PART;
        let card = div()
            .flex_1()
            // A long breadcrumbs path must not widen the part past the window.
            .min_w_0()
            .min_h_0()
            .relative()
            .bg(self.color("editor.background"))
            .when(floating, |card| match self.compact_density() {
                // editorBorder.css: a compact editor has no left border unless it meets the window's left edge.
                true => card.border_t_1().border_r_1().border_b_1().when(self.part_at_left_edge(super::layout::Part::Editor), |card| card.border_l_1()).border_color(gpui::transparent_black()),
                false => card.border_1().rounded(px(super::editor_view::EDITOR_CARD_RADIUS)).border_color(self.editor_part_border()),
            })
            .pl(px(left))
            .pr(px(right))
            .child(measure)
            .children(centered_chrome)
            .children(self.centered_sash_drag(cx));
        let sash_size = self.sash_size();
        let Some(grid) = self.editor_groups.grid.as_mut() else {
            // The modal part's group draws in the modal; the part shows the group active before it.
            let group = self.part_groups(self.editor_groups.part)[0];
            if self.editors.group_tabs(group).0.is_empty() {
                let strokes = self.compact_density().then(|| self.part_top_border());
                // editorDropTarget.ts: the empty part takes drops too.
                // A locked lone group's toolbar pushes the full-height watermark box down by its height.
                // editorgroupview.css: .watermark-container is min(272px, 100% - 48px) wide, the letterpress 24px
                // above the shortcuts, which a group 478px tall or less hides with their gap.
                let toolbar = self.empty_group_toolbar(group, cx);
                let shortcuts = (self.editor_groups.part_bounds.get().size.height > 478.).then(|| self.watermark_shortcuts(group, window, cx).unwrap_or_else(div));
                let container = div().w_full().max_w(px(272.)).flex().flex_col().items_center().gap(px(24.)).child(self.watermark(256.)).children(shortcuts);
                let watermark = div().absolute().left_0().right_0().h_full().top(px(if toolbar.is_some() { 35. } else { 0. })).px(px(24.)).flex().flex_col().items_center().justify_center().child(container);
                let empty = div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .overflow_hidden()
                    .child(watermark)
                    .children(toolbar)
                    .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| workbench.show_empty_group_context_menu(group, event.position, window, cx)));
                return card.flex().flex_col().child(self.group_drop_area(group, empty, cx)).children(strokes);
            }
            let body = if group == self.editors.id { self.editor_group_body(window, cx) } else { self.inactive_group_body(group, window, cx) };
            let area = self.group_drop_area(group, div().flex_1().min_h_0().relative().flex().flex_col().child(body), cx);
            return card.flex().flex_col().child(area).when(floating, |card| card.child(self.part_top_border()));
        };
        let size = self.editor_groups.part_bounds.get().size;
        grid.layout(size.width, size.height);
        let places = grid.bounds();
        let sashes = self.editor_groups.grid.as_ref().expect("checked above").sashes(sash_size);
        let separator = self.theme.color("editorGroup.border").or(self.theme.color("contrastBorder")).unwrap_or(gpui::transparent_black().into());
        let active = self.editors.id;
        let mut groups: Vec<Stateful<Div>> = Vec::new();
        for (group, rect) in places {
            let (inner_left, inner_right, inner_bottom) = (rect.x > 0., rect.x + rect.width < size.width - 0.5, rect.y + rect.height < size.height - 0.5);
            self.editor_groups.drawing_inner_corners = [inner_left || rect.y > 0., inner_right || rect.y > 0., inner_right || inner_bottom, inner_left || inner_bottom];
            let body = match group == active {
                true => self.editor_group_body(window, cx),
                false => self.inactive_group_body(group, window, cx),
            };
            self.editor_groups.drawing_inner_corners = [false; 4];
            // editorgroupview.css: an empty group is dimmed unless it is the part's active one.
            let dimmed = group != active && self.editors.group_tabs(group).0.is_empty();
            let area = div().absolute().left(px(rect.x)).top(px(rect.y)).w(px(rect.width)).h(px(rect.height)).overflow_hidden().flex().flex_col().when(dimmed, |area| area.opacity(0.5)).child(body);
            groups.push(self.group_drop_area(group, area, cx));
        }
        // splitview.css: the separator is the 1px `::before` at the start of the view after the sash.
        let separators = sashes.iter().map(|sash| {
            let line = div().absolute().bg(separator);
            match sash.orientation {
                Orientation::Horizontal => line.left(px(sash.rect.x + sash.rect.width / 2.)).top(px(sash.rect.y)).w(px(1.)).h(px(sash.rect.height)),
                Orientation::Vertical => line.top(px(sash.rect.y + sash.rect.height / 2.)).left(px(sash.rect.x)).h(px(1.)).w(px(sash.rect.width)),
            }
        });
        let separators: Vec<Div> = separators.collect();
        let sash_elements: Vec<AnyElement> = sashes.into_iter().map(|sash| self.group_sash(sash, cx)).collect();
        let dragging = self.editor_groups.grid.as_ref().is_some_and(|grid| grid.dragged_sash().is_some());
        let part = self.editor_groups.part;
        let scrolled = self.refresh_focus_scroll(part);
        let groups_area = div()
            .absolute()
            .top(px(-scrolled))
            .bottom(px(scrolled))
            .left(px(left))
            .right(px(right))
            .children(groups)
            .children(separators)
            .children(sash_elements)
            .when(scrolled > 0., |area| area.on_mouse_down(MouseButton::Left, cx.listener(move |workbench, _: &MouseDownEvent, _, cx| {
                workbench.end_focus_scroll(part);
                cx.notify();
            })));
        card.when(scrolled > 0., |card| card.overflow_hidden()).child(groups_area).when(dragging, |card| card.child(self.group_sash_drag(cx))).when(floating, |card| card.child(self.part_top_border()))
    }

    /// A group's tabs and editor, or the watermark of an empty group (editorgroupview.css: at most 200px in a part of
    /// several groups, without the shortcuts).
    fn editor_group_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        match self.editors.active() {
            Some(_) => {
                let secondary = self.side_by_side_secondary(window, cx);
                self.draw_unfocused_code_editors(window, cx);
                let preferences = self.editors.active().map(|editor| editor.document()).filter(|document| document.scheme == super::modal_editor_group::PREFERENCES_EDITOR_SCHEME).map(|document| document.path.clone());
                let preferences = preferences.map(|path| self.preferences_group_body(&path, window, cx));
                let part = self.text_editor_part(secondary, preferences, window, cx);
                self.unfocused_code_editors_placed();
                part
            }
            // editorgroupview.css: the watermark box is 70px shorter than the group, below the toolbar, so it stays centered.
            None => {
                let group = self.editors.id;
                div()
                    .size_full()
                    .relative()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(self.watermark(200.))
                    .children(self.empty_group_toolbar(group, cx))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| workbench.show_empty_group_context_menu(group, event.position, window, cx)))
            }
        }
    }

    fn inactive_group_body(&mut self, group: u32, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.swapped_group_body(group, |workbench, window, cx| workbench.editor_group_body(window, cx), window, cx)
    }

    /// Another group drawn by `draw` while swapped in. A press in it activates it before the press reaches its
    /// editor; moves and the wheel over it go to it alone (editorGroupView.ts focuses the group on mousedown).
    pub(super) fn swapped_group_body(&mut self, group: u32, draw: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> Div, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let outermost = self.editor_groups.really_active.is_none();
        let really_active = *self.editor_groups.really_active.get_or_insert(self.editors.id);
        let was_inactive = self.editor_groups.drawing_inactive;
        let body = self.with_group(group, |workbench| {
            workbench.editor_groups.drawing_inactive = group != really_active;
            let body = draw(workbench, window, cx);
            workbench.editor_groups.drawing_inactive = was_inactive;
            body
        });
        if outermost {
            self.editor_groups.really_active = None;
        }
        let workbench = cx.entity();
        let guard = canvas(
            // A hitbox, not the bounds: the modal part's overlay over the group takes the mouse and the wheel.
            |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let moved_hitbox = hitbox.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.pressed_button.is_none() && moved_hitbox.is_hovered(window) {
                        cx.stop_propagation();
                    }
                });
                let scrolled = workbench.clone();
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && hitbox.should_handle_scroll(window) {
                        cx.stop_propagation();
                        scrolled.update(cx, |workbench, cx| workbench.with_group(group, |workbench| workbench.editor_wheel(event, window, cx)));
                    }
                });
            },
        );
        // Capture listeners run in paint order: the body's, painted before its editors', activates the group before
        // a frame editor's press takes the focus in it (a guard painted last ran after and dropped that focus).
        body.capture_any_mouse_down(cx.listener(move |workbench, _: &MouseDownEvent, window, cx| workbench.focus_group(group, window, cx))).child(guard.absolute().inset_0())
    }

    /// The text area of a group that is not active got its size (see `editor_laid_out`).
    pub(super) fn group_laid_out(&mut self, group: u32, laid_out: impl FnOnce(&mut Self)) {
        match group == self.editors.id {
            true => laid_out(self),
            false if self.editors.group(group).is_some() => self.with_group(group, laid_out),
            false => {}
        }
    }

    /// multieditortabscontrol.ts: a tab drags to another place in its group, another group's tabs, or a group's
    /// drop area; over a tab the `tab.dragAndDropBorder` line marks where it goes.
    /// A tab of `group` in its tab bar `bar`: dragged, and the drop before it, or after it on its right half.
    pub(super) fn tab_drag_and_drop(&self, tab: Stateful<Div>, group: u32, bar: TabBar, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let dragged = self.dragged_tab(group, index, cx);
        let workbench = cx.entity().downgrade();
        let border = self.tab_drop_border();
        let drop_before = self.tab_drop_at(group, bar, cx) == Some(index);
        tab.on_drag(dragged, move |dragged, offset, _, cx| {
            let dragged = DraggedTab { offset, ..dragged.clone() };
            let _ = workbench.update(cx, |workbench, _| {
                workbench.editor_groups.dragged_tab = Some(dragged.clone());
                workbench.editor_groups.tab_drop = None;
            });
            cx.new(|_| dragged)
        })
            .when(drop_before, |tab| tab.border_l_2().border_color(border))
            // `getTabDragOverLocation`: the right half of a tab drops after it; past the last tab in its bar
            // (`isDropAfterLastTabTarget`) the drop goes after the last tab.
            .on_drag_move::<DraggedTab>(cx.listener(move |workbench, event: &DragMoveEvent<DraggedTab>, _, cx| {
                let (bounds, position) = (event.bounds, event.event.position);
                let in_bar = || workbench.editor_groups.tab_bar_over.is_some_and(|(over, over_bar, bar_bounds)| (over, over_bar) == (group, bar) && bar_bounds.contains(&position));
                let past_last = || position.x > bounds.right() && position.y >= bounds.top() && position.y <= bounds.bottom() && in_bar() && index + 1 == workbench.tab_bar_end(group, bar);
                if !bounds.contains(&position) && !past_last() {
                    return;
                }
                let at = if position.x > bounds.left() + bounds.size.width / 2. { index + 1 } else { index };
                workbench.set_tab_drop(Some((group, bar, at)), cx);
            }))
            .on_drop(cx.listener(move |workbench, dragged: &DraggedTab, window, cx| {
                let at = workbench.tab_drop_slot(group, bar).unwrap_or(index);
                workbench.drop_tab_in_bar(dragged, group, bar, at, window, cx);
            }))
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_l_2().border_color(border))
            .on_drop(cx.listener(move |workbench, paths: &ExternalPaths, window, cx| {
                workbench.editor_groups.drop_target = None;
                workbench.drop_external_paths_on_tabs(paths.paths().to_vec(), group, index, window, cx);
            }))
    }

    /// multiEditorTabsControl.ts's tabs container: a tab dropped on a tab bar's empty space goes after its last tab,
    /// and the bar forgets the drop feedback when the drag leaves it.
    pub(super) fn tab_bar_drop(&self, element: Div, group: u32, bar: TabBar, cx: &mut Context<Self>) -> Div {
        element
            .on_drag_move::<DraggedTab>(cx.listener(move |workbench, event: &DragMoveEvent<DraggedTab>, _, cx| {
                let state = &mut workbench.editor_groups;
                if event.bounds.contains(&event.event.position) {
                    state.tab_bar_over = Some((group, bar, event.bounds));
                } else if state.tab_bar_over.is_some_and(|(over, over_bar, _)| (over, over_bar) == (group, bar)) {
                    state.tab_bar_over = None;
                    if state.tab_drop.is_some_and(|(over, over_bar, _)| (over, over_bar) == (group, bar)) {
                        workbench.set_tab_drop(None, cx);
                    }
                }
            }))
            .on_drop(cx.listener(move |workbench, dragged: &DraggedTab, window, cx| workbench.drop_tab_at_end(dragged, group, bar, window, cx)))
    }

    /// The index after the last tab of `group`'s bar `bar`: its sticky count in the pinned tabs' bar.
    fn tab_bar_end(&self, group: u32, bar: TabBar) -> usize {
        let tabs = self.editors.group_tabs(group).0;
        match bar {
            TabBar::Pinned => tabs.iter().take_while(|editor| editor.sticky).count(),
            TabBar::All | TabBar::Unpinned => tabs.len(),
        }
    }

    /// Where a tab dragged over `group`'s tab bar `bar` drops; read while the drag lasts.
    fn tab_drop_at(&self, group: u32, bar: TabBar, cx: &Context<Self>) -> Option<usize> {
        self.tab_drop_slot(group, bar).filter(|_| cx.has_active_drag())
    }

    /// The drop's index in `group`'s tab bar `bar`, also in a drop handler, which runs after gpui ends the drag.
    fn tab_drop_slot(&self, group: u32, bar: TabBar) -> Option<usize> {
        self.editor_groups.tab_drop.filter(|(over, over_bar, _)| (*over, *over_bar) == (group, bar)).map(|(_, _, at)| at)
    }

    fn tab_drop_border(&self) -> gpui::Rgba {
        self.theme.color("tab.dragAndDropBorder").unwrap_or(self.foreground_or("tab.activeForeground"))
    }

    /// multieditortabscontrol.css `.tab.drop-target-left::after`: the drop line after the last tab, 2px past its end,
    /// with `z-index: 11` above the tabs, so it goes after everything the tab draws, the active tab's shoulders too.
    pub(super) fn tab_drop_end_line(&self, group: u32, bar: TabBar, index: usize, cx: &Context<Self>) -> Option<Div> {
        if self.tab_drop_at(group, bar, cx) != Some(index + 1) || index + 1 != self.tab_bar_end(group, bar) {
            return None;
        }
        Some(div().debug_selector(|| "tab-drop-end-line".into()).absolute().top_0().h_full().w(px(2.)).right(px(-2.)).bg(self.tab_drop_border()))
    }

    fn set_tab_drop(&mut self, drop: Option<(u32, TabBar, usize)>, cx: &mut Context<Self>) {
        if self.editor_groups.tab_drop != drop {
            self.editor_groups.tab_drop = drop;
            cx.notify();
        }
    }

    /// multiEditorTabsControl.ts: a tab dropped on a tab bar's empty space or its add tab button goes after its last
    /// tab, where the drop line shows if it does.
    pub(super) fn drop_tab_at_end(&mut self, dragged: &DraggedTab, group: u32, bar: TabBar, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.tab_drop_slot(group, bar).unwrap_or_else(|| self.tab_bar_end(group, bar));
        self.drop_tab_in_bar(dragged, group, bar, at, window, cx);
    }

    /// multiEditorTabsControl.ts `onDrop` in `group`'s tab bar `bar`: the tab goes to `at`, pinned in the pinned tabs'
    /// bar (`sticky: true` at its end) and unpinned in the others' (multiRowEditorTabsControl.ts `unstickEditor`).
    fn drop_tab_in_bar(&mut self, dragged: &DraggedTab, group: u32, bar: TabBar, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.editor_groups.drop_target = None;
        self.editor_groups.tab_drop = None;
        let moved = (bar != TabBar::All && dragged.is_from(cx.entity_id())).then(|| self.editors.group_tabs(dragged.group).0.get(dragged.index).map(|editor| editor.model_id)).flatten();
        self.move_dragged_tab(dragged, group, Some(at), window, cx);
        let Some(moved) = moved else { return };
        self.with_group(group, |workbench| {
            let Some(index) = workbench.editors.editors.iter().position(|editor| editor.model_id == moved) else { return };
            let _ = if bar == TabBar::Pinned { workbench.editors.stick(index) } else { workbench.editors.unstick(index) };
        });
        self.editors_changed(cx);
    }

    pub(super) fn dragged_tab(&self, group: u32, index: usize, cx: &Context<Self>) -> DraggedTab {
        let tab = &self.editors.group_tabs(group).0[index];
        DraggedTab {
            workbench: cx.entity_id(),
            group,
            index,
            resource: Some(tab.document()).filter(|document| document.scheme == "file").map(|document| document.path.clone()),
            offset: gpui::Point::default(),
            label: self.editor_name(&self.editors.group_tabs(group).0[index]).into(),
            foreground: self.foreground_or("tab.activeForeground"),
            background: self.color("tab.activeBackground"),
        }
    }

    /// A terminal tab's drag (terminalTabsList.ts `onDragStart`, terminalView.ts `DRAG_START`).
    pub(super) fn terminal_drag(&self, element: Stateful<Div>, id: u32, cx: &Context<Self>) -> Stateful<Div> {
        let workbench = cx.entity().downgrade();
        element.on_drag(DraggedTerminal { workbench: cx.entity_id(), id }, move |dragged, _, _, cx| {
            let image = workbench.read_with(&*cx, |workbench, _| TerminalDragImage {
                label: workbench.terminal_view.instance(dragged.id).map(|instance| instance.title().into()).unwrap_or_default(),
                foreground: workbench.foreground_or("tab.activeForeground"),
                background: workbench.color("tab.activeBackground"),
            });
            cx.new(|_| image.unwrap_or_default())
        })
    }

    /// The drop area of a group (below its tabs): the half it would split into, or the whole of it.
    fn group_drop_area(&self, group: u32, body: Div, cx: &mut Context<Self>) -> Stateful<Div> {
        // editorDropTarget.ts `getDropAreaOffsetHeight`: below the tabs of a group with editors.
        let title_height = match self.editors.group_tabs(group).0.is_empty() {
            true => 0.,
            false => self.wrapped_title_height(group).unwrap_or(32.),
        };
        let target = self.editor_groups.drop_target.filter(|(over, _)| *over == group && cx.has_active_drag());
        let prefer_vertical = self.side_by_side_direction() == Direction::Right;
        let rect = target.map(|(_, direction)| match direction {
            None => [0., 0., 1., 1.],
            Some(Direction::Up) => [0., 0., 1., 0.5],
            Some(Direction::Down) => [0., 0.5, 1., 0.5],
            Some(Direction::Left) => [0., 0., 0.5, 1.],
            Some(Direction::Right) => [0.5, 0., 0.5, 1.],
        });
        let fill = div().bg(self.color("editorGroup.dropBackground"));
        let fill = match self.theme.color("activeContrastBorder") {
            Some(border) => fill.border_2().border_dashed().border_color(border),
            None => fill,
        };
        let fill = match target.is_some_and(|(_, direction)| direction.is_none()) && self.drops_into_editor(group) {
            true => fill.flex().items_center().justify_center().child(self.drop_into_prompt()),
            false => fill,
        };
        // editorDropTarget.ts `DropOverlay.registerListeners`: the overlay over the editor takes the drop, so a child
        // that blocks the mouse under it (the minimap, a scrollbar) cannot keep the drop from the group it shows.
        // Files from outside stay with the body: the text takes them with Shift.
        let overlay = self.drop_overlay(("group-drop-overlay", group as usize).into(), rect, fill).map(|overlay| {
            let area = div().id(("group-drop-overlay-area", group as usize)).absolute().left_0().right_0().bottom_0().top(px(title_height)).child(overlay);
            Self::on_group_drop(area, group, cx)
        });
        let body = body.id(("group-drop", group as usize));
        Self::on_group_drop(body, group, cx)
            .on_drag_move::<DraggedTab>(cx.listener(move |workbench, event: &DragMoveEvent<DraggedTab>, _, cx| {
                workbench.drag_over_group(group, event.bounds, event.event.position, title_height, prefer_vertical, cx);
            }))
            // editorDropTarget.ts: files from outside the window take the same drop overlay as a tab.
            .on_drag_move::<ExternalPaths>(cx.listener(move |workbench, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                workbench.drag_over_group(group, event.bounds, event.event.position, title_height, prefer_vertical, cx);
            }))
            // terminal.contribution.ts registers `TerminalDataTransfers.Terminals` with the `DragAndDropContributionRegistry`.
            .on_drag_move::<DraggedTerminal>(cx.listener(move |workbench, event: &DragMoveEvent<DraggedTerminal>, _, cx| {
                if event.drag(cx).is_from(cx.entity_id()) {
                    workbench.drag_over_group(group, event.bounds, event.event.position, title_height, prefer_vertical, cx);
                }
            }))
            .on_drop(cx.listener(move |workbench, paths: &ExternalPaths, window, cx| {
                workbench.drop_external_paths(paths.paths().to_vec(), group, window, cx);
            }))
            .children(overlay)
    }

    /// A tab or a terminal dropped on `group`'s drop area or on its overlay: it goes where the overlay showed.
    fn on_group_drop(element: Stateful<Div>, group: u32, cx: &mut Context<Self>) -> Stateful<Div> {
        element
            .on_drop(cx.listener(move |workbench, dragged: &DraggedTab, window, cx| {
                let Some(target) = workbench.drop_target_group(group) else { return };
                workbench.move_dragged_tab(dragged, target, None, window, cx);
            }))
            .on_drop(cx.listener(move |workbench, dragged: &DraggedTerminal, window, cx| workbench.drop_terminal(*dragged, group, window, cx)))
    }

    /// editorDropTarget.ts `enableDropIntoEditor`: `editor.dropIntoEditor.enabled` and a code editor active in the group.
    fn drops_into_editor(&self, group: u32) -> bool {
        self.editors.group_active(group).is_some_and(|(editor, _)| self.editor_setting_value(editor, "editor.dropIntoEditor.enabled") != serde_json::json!(false))
    }

    /// editorDropTarget.ts `dropIntoPromptElement` over the whole group's overlay, as 1.148's dnd.css
    /// `.drop-overlay-label`: body1 type, 4px by 8px padding, the small radius and the `dropIntoPrompt` colors.
    fn drop_into_prompt(&self) -> Div {
        let key = if matches!(crate::keybindings::OS, crate::keybindings::Os::Macintosh) { "⇧" } else { "Shift" };
        let prompt = crate::nls::localize_key(Some("vs/workbench/browser/parts/editor/editorDropTarget#dropIntoEditorPrompt"), "Hold __{0}__ to drop into editor");
        let (before, after) = prompt.split_once("__{0}__").unwrap_or(("Hold ", " to drop into editor"));
        // dnd.css `.drop-overlay-label i`: the key as a keybinding.
        let key = div().px(px(8.)).mx(px(1.)).border_1().border_color(gpui::hsla(0., 0., 0.8, 0.4)).rounded(px(5.)).bg(gpui::rgba(0xffffff0d)).child(key);
        div()
            .debug_selector(|| "drop-into-prompt".into())
            .flex()
            .items_center()
            .whitespace_nowrap()
            .overflow_hidden()
            .text_size(px(13.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(4.))
            .border_1()
            .border_color(gpui::transparent_black())
            .when_some(self.theme.color("editorGroup.dropIntoPromptBorder"), |prompt, border| prompt.border_color(border))
            .bg(self.color("editorGroup.dropIntoPromptBackground"))
            .text_color(self.color("editorGroup.dropIntoPromptForeground"))
            .child(before.to_owned())
            .child(key)
            .child(after.to_owned())
    }

    /// editordroptarget.css, paneview.css: drop overlay `key` with `fill` at `rect` (left, top, width and height as
    /// fractions of its area) fades in over 150ms, and moves to a new rect over 70ms, both ease-out; `None` hides it.
    pub(super) fn drop_overlay(&self, key: gpui::ElementId, rect: Option<[f32; 4]>, fill: Div) -> Option<gpui::AnyElement> {
        let mut shown = self.editor_groups.drop_overlay.borrow_mut();
        let Some(rect) = rect else {
            // The render that takes an overlay away forgets it, so the next one starts where it shows.
            if shown.as_ref().is_some_and(|(shown_key, _)| *shown_key == key) {
                *shown = None;
            }
            return None;
        };
        let now = std::time::Instant::now();
        let animate = !self.is_motion_reduced();
        let mut transition = match shown.take() {
            Some((shown_key, transition)) if shown_key == key => transition,
            _ => Transition::new(rect, std::time::Duration::from_millis(70), ease_out, now),
        };
        transition.set(rect, now, animate);
        *shown = Some((key.clone(), transition));
        let [left, top, width, height] = transition.value(now);
        let relative = gpui::relative;
        let overlay = fill.absolute().left(relative(left)).top(relative(top)).w(relative(width)).h(relative(height)).when(transition.moving(now), |overlay| overlay.child(next_frame()));
        if !animate {
            return Some(overlay.into_any_element());
        }
        let fade = gpui::Animation::new(std::time::Duration::from_millis(150)).with_easing(ease_out);
        Some(gpui::AnimationExt::with_animation(overlay, key, fade, |overlay, delta| overlay.opacity(delta)).into_any_element())
    }

    /// `getSplitDirection` for the pointer over a group's drop area (below its tabs).
    fn drag_over_group(&mut self, group: u32, bounds: Bounds<Pixels>, position: gpui::Point<Pixels>, title_height: f32, prefer_vertical: bool, cx: &mut Context<Self>) {
        let (x, y) = (f32::from(position.x - bounds.origin.x), f32::from(position.y - bounds.origin.y) - title_height);
        let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height) - title_height);
        let inside = x >= 0. && y >= 0. && x <= width && y <= height;
        let target = inside.then(|| (group, split_direction(x, y, width, height, prefer_vertical)));
        let over_this = self.editor_groups.drop_target.is_some_and(|(over, _)| over == group);
        if (target.is_some() || over_this) && self.editor_groups.drop_target != target {
            self.editor_groups.drop_target = target;
            cx.notify();
        }
    }

    /// The group a drop on `group` goes to: `group`, or a new group on the side its overlay showed.
    fn drop_target_group(&mut self, group: u32) -> Option<u32> {
        let (_, direction) = self.editor_groups.drop_target.take().filter(|(over, _)| *over == group)?;
        Some(match direction {
            Some(direction) => {
                self.activate_group(group);
                self.add_group_beside(direction)
            }
            None => group,
        })
    }

    /// dnd.ts `handleWorkspaceDrop` runs before editorDropTarget.ts `ensureTargetGroup`: only files need a split.
    pub(super) fn drop_external_paths(&mut self, paths: Vec<PathBuf>, group: u32, window: &mut Window, cx: &mut Context<Self>) {
        use super::workspace_actions::Openable;

        let mut workspaces = Vec::new();
        let mut has_workspace_file = false;
        for path in &paths {
            if path.extension().is_some_and(|extension| extension == "code-workspace") {
                has_workspace_file = true;
            } else if !path.is_dir() {
                continue;
            }
            workspaces.push(path.clone());
        }
        if !workspaces.is_empty() {
            self.editor_groups.drop_target = None;
            if has_workspace_file || workspaces.len() == 1 {
                self.open_window(workspaces.into_iter().map(Openable::Workspace).collect(), None, false, window, cx);
            } else {
                let folders = workspaces.into_iter().map(|path| super::workspace_editing::file_folder_to_add(path, None)).collect();
                self.create_and_enter_workspace(folders, None, window, cx);
            }
            return;
        }
        let target = self.drop_target_group(group).unwrap_or(group);
        self.open_dropped_files(paths, target, None, window, cx);
    }

    /// multiEditorTabsControl.ts `onDrop` for files from outside the window: its `ResourcesDropHandler` has
    /// `allowWorkspaceOpen: false`, so a workspace file opens as a file, and the files open pinned at `index` in `group`.
    pub(super) fn drop_external_paths_on_tabs(&mut self, paths: Vec<PathBuf>, group: u32, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dropped_files(paths, group, Some(index), window, cx);
    }

    /// dnd.ts `ResourcesDropHandler.handleDrop` past the workspace check: the files join the recently opened list and
    /// open pinned in `target`, from `index` on when given (editorGroupView.ts `openEditors`).
    fn open_dropped_files(&mut self, paths: Vec<PathBuf>, target: u32, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let files: Vec<PathBuf> = paths.into_iter().filter(|path| path.is_file()).collect();
        if files.is_empty() {
            return;
        }
        let entries = files.iter().map(|path| crate::recently_opened::entry(crate::recently_opened::Kind::File, path, None)).collect();
        crate::recently_opened::add(&mut self.shared_storage.lock().unwrap(), entries);
        self.recently_opened_changed(window, cx);
        self.activate_group(target);
        // The drop picked the group: a locked one takes the files too.
        for (offset, path) in files.into_iter().enumerate() {
            self.open_file_in_active_group("file", path.clone(), true, window, cx);
            // A custom editor opens later (`open_with_resolver`): it is not in the group yet and stays where it opens.
            if let (Some(index), Some(from)) = (index, self.editors.find("file", &path)) {
                self.editors.move_editor(from, index + offset);
            }
        }
        if index.is_some() {
            self.editors_changed(cx);
        }
        window.focus(&self.editor_focus.clone(), cx);
        cx.notify();
    }

    /// editorDropTarget.ts `handleDrop` for `TerminalDataTransfers.Terminals` on `group`: the terminal's editor input
    /// opens in the group the overlay showed (terminalService.ts `moveToEditor`), which leaves the panel's groups. The
    /// drop picked the group, so `SameGroup` keeps a locked one from handing it on. A terminal of another window's
    /// workbench stays there: upstream detaches it from that window, which the port does not.
    pub(super) fn drop_terminal(&mut self, dragged: DraggedTerminal, group: u32, window: &mut Window, cx: &mut Context<Self>) {
        // A terminal whose process exited during the drag is gone (`dispose_terminal`): no group, no editor for it.
        if !dragged.is_from(cx.entity_id()) || self.terminal_view.instance(dragged.id).is_none() {
            return;
        }
        let Some(target) = self.drop_target_group(group) else { return };
        self.activate_group(target);
        self.move_terminal_to_editor(dragged.id, super::terminal_editor::EditorTarget::SameGroup, window, cx);
    }

    /// `moveEditor` / `doMoveEditorAcrossGroups` of a dropped tab, to `index` or after the target's active editor.
    /// The tab was dropped on something that takes its file and leaves the tab where it is.
    pub(super) fn file_of_dropped_tab(&mut self, dragged: &DraggedTab) -> Option<PathBuf> {
        self.editor_groups.dragged_tab = None;
        dragged.resource.clone()
    }

    pub(super) fn move_dragged_tab(&mut self, dragged: &DraggedTab, target: u32, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.editor_groups.dragged_tab = None;
        // A tab of another window's workbench is a resource drop there (dnd.ts `ResourcesDropHandler`): its file opens.
        if !dragged.is_from(cx.entity_id()) {
            return self.drop_external_paths(dragged.resource.iter().cloned().collect(), target, window, cx);
        }
        if dragged.group == target {
            // multiEditorTabsControl.ts `onDrop`: a tab moved later in its group leaves its own place first.
            let to = index.map_or(usize::MAX, |index| if dragged.index < index { index - 1 } else { index });
            self.with_group(target, |workbench| workbench.editors.move_editor(dragged.index, to));
        } else {
            let mut editor = self.with_group(dragged.group, |workbench| workbench.editors.take_editor(dragged.index));
            // multiEditorTabsControl.ts `onDrop` opens with `sticky: false`: only a drop into the sticky range sticks it.
            if index.is_some() {
                editor.sticky = false;
            }
            self.with_group(target, |workbench| {
                workbench.insert_moved_editor(editor);
                if let (Some(index), Some(from)) = (index, workbench.editors.active_index()) {
                    workbench.editors.move_editor(from, index);
                }
            });
            self.close_group_if_empty(dragged.group);
        }
        self.focus_group(target, window, cx);
    }

    /// `.monaco-sash` between groups: the grid's sash size, the hover border after the hover delay, double click
    /// resets the sizes of that branch (grid.ts `onDidSashReset`).
    fn group_sash(&self, sash: GridSash, cx: &mut Context<Self>) -> AnyElement {
        if sash.state == SashState::Disabled {
            return div().into_any_element();
        }
        let vertical = sash.orientation == Orientation::Horizontal;
        let grid = self.editor_groups.grid.as_ref().expect("sashes are drawn with the grid");
        let active = self.editor_groups.hovered_sash.as_ref() == Some(&sash.id) || grid.dragged_sash().is_some_and(|(dragged, _)| dragged == sash.id);
        let cursor = match (vertical, sash.state) {
            (true, SashState::AtMinimum) => CursorStyle::ResizeRight,
            (true, SashState::AtMaximum) => CursorStyle::ResizeLeft,
            (true, _) => CursorStyle::ResizeColumn,
            (false, SashState::AtMinimum) => CursorStyle::ResizeDown,
            (false, SashState::AtMaximum) => CursorStyle::ResizeUp,
            (false, _) => CursorStyle::ResizeRow,
        };
        let (hovered, pressed) = (sash.id.clone(), sash.id.clone());
        let id = gpui::ElementId::Name(format!("group-sash-{:?}", sash.id).into());
        // `--vscode-sash-hover-size`, centered in the sash.
        let (size, hover) = (self.sash_size(), self.sash_hover_size());
        // modernUI roundedCorners.css: the highlight's ends are rounded by half its size.
        let highlight = div().absolute().rounded(px(hover / 2.));
        let highlight = match vertical {
            true => highlight.top_0().bottom_0().left(px((size - hover) / 2.)).w(px(hover)),
            false => highlight.left_0().right_0().top(px((size - hover) / 2.)).h(px(hover)),
        };
        div()
            .id(id.clone())
            .absolute()
            .left(px(sash.rect.x))
            .top(px(sash.rect.y))
            .w(px(sash.rect.width))
            .h(px(sash.rect.height))
            .cursor(cursor)
            .children(self.sash_highlight(id, active, highlight))
            .on_hover(cx.listener(move |workbench, over: &bool, window, cx| {
                let sashes = &mut workbench.editor_groups;
                if !*over {
                    if sashes.hovered_sash.as_ref() == Some(&hovered) {
                        sashes.hovered_sash = None;
                    }
                    if sashes.sash_hover.as_ref().is_some_and(|(pending, _)| *pending == hovered) {
                        sashes.sash_hover = None;
                    }
                    cx.notify();
                    return;
                }
                let delay = workbench.sash_hover_delay();
                let id = hovered.clone();
                workbench.editor_groups.sash_hover = Some((
                    hovered.clone(),
                    cx.spawn_in(window, async move |workbench, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = workbench.update(cx, |workbench, cx| {
                            workbench.editor_groups.hovered_sash = Some(id);
                            cx.notify();
                        });
                    }),
                ));
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |workbench, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let grid = workbench.editor_groups.grid.as_mut().expect("sashes are drawn with the grid");
                    if event.click_count == 2 {
                        grid.reset_sash(&pressed);
                    } else {
                        let position = if vertical { event.position.x } else { event.position.y };
                        grid.start_sash_drag(&pressed, f32::from(position), event.modifiers.alt);
                    }
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// Follows the pointer anywhere in the window while a group sash drags.
    fn group_sash_drag(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let workbench = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let moved = workbench.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    moved.update(cx, |workbench, cx| {
                        let grid = workbench.editor_groups.grid.as_mut().expect("a sash drags in the grid");
                        let Some((_, orientation)) = grid.dragged_sash() else { return };
                        let position = if orientation == Orientation::Horizontal { event.position.x } else { event.position.y };
                        if grid.drag_sash(f32::from(position), event.modifiers.alt) {
                            workbench.notify_editor_view(cx);
                        }
                    });
                });
                let released = workbench.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    released.update(cx, |workbench, cx| {
                        workbench.editor_groups.grid.as_mut().expect("a sash drags in the grid").end_sash_drag();
                        cx.notify();
                    });
                });
            },
        )
        .size_0()
    }
}

/// editorDropTarget.ts `getSplitDirection` for an editor drag: 10% edges split, then the preferred direction's
/// thirds decide the side; the center moves into the group.
fn split_direction(x: f32, y: f32, width: f32, height: f32, prefer_vertical: bool) -> Option<Direction> {
    let (edge_width, edge_height) = (width * 0.1, height * 0.1);
    if x > edge_width && x < width - edge_width && y > edge_height && y < height - edge_height {
        return None;
    }
    let (split_width, split_height) = (width / 3., height / 3.);
    Some(match prefer_vertical {
        true if x < split_width => Direction::Left,
        true if x > split_width * 2. => Direction::Right,
        true if y < height / 2. => Direction::Up,
        true => Direction::Down,
        false if y < split_height => Direction::Up,
        false if y > split_height * 2. => Direction::Down,
        false if x < width / 2. => Direction::Left,
        false => Direction::Right,
    })
}

fn leaves(count: usize) -> Vec<GroupLayout> {
    (0..count).map(|_| GroupLayout { size: None, groups: Vec::new() }).collect()
}

/// editorPart.ts `serializedNodeToGroupLayoutArgument`.
fn group_layout_argument(node: &SerializedNode) -> Value {
    match node {
        SerializedNode::Leaf { size, .. } => json!({ "size": size }),
        SerializedNode::Branch { children, size } => json!({ "size": size, "groups": children.iter().map(group_layout_argument).collect::<Vec<_>>() }),
    }
}

fn opposite(direction: Direction) -> Direction {
    match direction {
        Direction::Up => Direction::Down,
        Direction::Down => Direction::Up,
        Direction::Left => Direction::Right,
        Direction::Right => Direction::Left,
    }
}

mod editor_limit;
mod locked_groups;
mod part_state;

#[cfg(test)]
pub(super) mod tests;
