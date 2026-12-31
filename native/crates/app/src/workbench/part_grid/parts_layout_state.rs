//! layout.ts `getPartsLayoutState` and `applyPartsLayoutState` (layoutService.ts `IPartsLayoutState`): the arrangement
//! of the side bar, the panel and the secondary side bar, read and applied at once.

use gpui::{Context, Window};
use serde_json::{Value, json};

use super::super::Workbench;
use super::super::layout::{Alignment, Arrangement, Grid, Part, PartSizes, Position};
use super::super::part_navigation::FocusPart;
use super::{AUXILIARY_BAR_LAST_SIZE_KEY, AUXILIARY_BAR_LAST_VISIBILITY_KEY, AUXILIARY_BAR_WAS_LAST_MAXIMIZED_KEY, PANEL_LAST_HEIGHT_KEY, PANEL_LAST_WIDTH_KEY, PANEL_POSITION_KEY, PANEL_WAS_LAST_MAXIMIZED_KEY, STORAGE_PREFIX, hidden_key};

/// One part of `IPartsLayoutState`: its size is the one it has when it shows and is not maximized; its view container
/// the one it shows, or showed last while hidden. The side bar is never maximized.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::workbench) struct PartLayout {
    pub visible: bool,
    pub size: f32,
    pub maximized: bool,
    pub view_container: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::workbench) struct PartsLayoutState {
    pub side_bar: PartLayout,
    pub panel: PartLayout,
    pub panel_position: Position,
    pub auxiliary_bar: PartLayout,
}

impl PartsLayoutState {
    /// The parts as upstream stores them: `{ visible, size, viewContainerId? }`, the panel with `position` and
    /// `maximized`, the secondary side bar with `maximized`. Sizes are whole pixels.
    pub fn part_json(&self, part: Part) -> Value {
        let layout = match part {
            Part::SideBar => &self.side_bar,
            Part::Panel => &self.panel,
            _ => &self.auxiliary_bar,
        };
        let mut value = json!({ "visible": layout.visible, "size": layout.size.round() as i64 });
        if part == Part::Panel {
            value["position"] = json!(self.panel_position as i64);
        }
        if part != Part::SideBar {
            value["maximized"] = json!(layout.maximized);
        }
        if let Some(id) = &layout.view_container {
            value["viewContainerId"] = json!(id);
        }
        value
    }

    /// `part_json` read back: `None` unless it has what the part stores, with a finite size that is not negative.
    pub fn part_from_json(value: &Value, part: Part) -> Option<(PartLayout, Option<Position>)> {
        let visible = value["visible"].as_bool()?;
        let size = value["size"].as_f64().filter(|size| size.is_finite() && *size >= 0.)? as f32;
        let view_container = match &value["viewContainerId"] {
            Value::Null => None,
            id => Some(id.as_str()?.to_owned()),
        };
        let maximized = match part {
            Part::SideBar => false,
            _ => value["maximized"].as_bool()?,
        };
        let position = match part {
            Part::Panel => Some(value["position"].as_i64().and_then(Position::from_number)?),
            _ => None,
        };
        Some((PartLayout { visible, size, maximized, view_container }, position))
    }
}

impl Workbench {
    /// `getPartsLayoutState`: while the secondary side bar is maximized, the other parts as they show once it is
    /// restored. `None` until the grid is laid out, as the default sizes come from the window's.
    pub(in crate::workbench) fn parts_layout_state(&self) -> Option<PartsLayoutState> {
        let grid = self.part_grid.grid.as_ref()?;
        let restored: Option<Value> = match self.is_auxiliary_bar_maximized() {
            true => Some(self.workspace_storage.lock().unwrap().get(AUXILIARY_BAR_LAST_VISIBILITY_KEY).and_then(|state| serde_json::from_str(state).ok()).unwrap_or_default()),
            false => None,
        };
        let position = grid.arrangement().panel;
        let panel_maximized = match &restored {
            Some(restored) => restored["panelVisible"] == true && restored["editorVisible"] != true,
            None => self.is_panel_maximized(),
        };
        let side_bar = PartLayout {
            visible: restored.as_ref().map_or(self.is_part_visible(Part::SideBar), |restored| restored["sideBarVisible"] == true),
            size: grid.size(Part::SideBar),
            maximized: false,
            view_container: self.side_bar_active_container().map(str::to_owned),
        };
        let panel = PartLayout {
            visible: restored.as_ref().map_or(self.is_part_visible(Part::Panel), |restored| restored["panelVisible"] == true),
            size: if panel_maximized { self.stored_panel_size(position.is_horizontal()) } else { grid.size(Part::Panel) },
            maximized: panel_maximized,
            view_container: self.active_container_in(Part::Panel).map(str::to_owned),
        };
        let auxiliary_bar = PartLayout {
            visible: self.is_part_visible(Part::AuxiliaryBar),
            size: match restored {
                Some(_) => self.profile_storage.lock().unwrap().get(AUXILIARY_BAR_LAST_SIZE_KEY).and_then(|size| size.parse().ok()).unwrap_or(300.),
                None => grid.size(Part::AuxiliaryBar),
            },
            maximized: restored.is_some(),
            view_container: self.active_container_in(Part::AuxiliaryBar).map(str::to_owned),
        };
        Some(PartsLayoutState { side_bar, panel, panel_position: position, auxiliary_bar })
    }

    /// `applyPartsLayoutState`: the grid again from `state`, as the window starts with it, without passing through the
    /// arrangements between and without moving the focus unless its part hides. A part that shows opens the state's
    /// view container, without focus, when it is there. Does nothing before the grid is laid out.
    pub(in crate::workbench) fn apply_parts_layout_state(&mut self, state: &PartsLayoutState, window: &mut Window, cx: &mut Context<Self>) {
        let Some(grid) = self.part_grid.grid.as_ref() else { return };
        let [width, height] = grid.dimensions();
        let alignment = grid.arrangement().alignment;
        let activity_bar_visible = grid.is_visible(Part::ActivityBar);
        let focused = self.focused_part(window, cx);
        let panel_maximized = state.panel.visible && state.panel.maximized && (alignment == Alignment::Center || !state.panel_position.is_horizontal());
        let auxiliary_bar_maximized = state.auxiliary_bar.maximized;

        let mut workspace = self.workspace_storage.lock().unwrap();
        workspace.set(PANEL_POSITION_KEY, (state.panel_position as i64).to_string());
        workspace.set(PANEL_WAS_LAST_MAXIMIZED_KEY, state.panel.maximized.to_string());
        workspace.set(AUXILIARY_BAR_WAS_LAST_MAXIMIZED_KEY, auxiliary_bar_maximized.to_string());
        if auxiliary_bar_maximized {
            let visibility = json!({ "sideBarVisible": state.side_bar.visible, "editorVisible": !panel_maximized, "panelVisible": state.panel.visible, "auxiliaryBarVisible": true });
            workspace.set(AUXILIARY_BAR_LAST_VISIBILITY_KEY, visibility.to_string());
        }
        let hidden = [
            (Part::SideBar, auxiliary_bar_maximized || !state.side_bar.visible),
            (Part::Panel, auxiliary_bar_maximized || !state.panel.visible),
            (Part::AuxiliaryBar, !auxiliary_bar_maximized && !state.auxiliary_bar.visible),
            (Part::Editor, auxiliary_bar_maximized || panel_maximized),
        ];
        for (part, hidden) in hidden {
            workspace.set(&format!("{STORAGE_PREFIX}{}", hidden_key(part)), hidden.to_string());
        }
        drop(workspace);
        let mut profile = self.profile_storage.lock().unwrap();
        profile.set(if state.panel_position.is_horizontal() { PANEL_LAST_HEIGHT_KEY } else { PANEL_LAST_WIDTH_KEY }, (state.panel.size.round() as i64).to_string());
        if auxiliary_bar_maximized {
            profile.set(AUXILIARY_BAR_LAST_SIZE_KEY, (state.auxiliary_bar.size.round() as i64).to_string());
        }
        drop(profile);

        let sizes = PartSizes { side_bar: state.side_bar.size, panel: state.panel.size, auxiliary_bar: state.auxiliary_bar.size };
        let arrangement = Arrangement { panel: state.panel_position, ..self.arrangement() };
        let is_visible = |part: Part| part == Part::ActivityBar && activity_bar_visible || hidden.iter().any(|&(hidden_part, hidden)| hidden_part == part && !hidden);
        self.part_grid.grid = Some(Grid::new(width, height, sizes, arrangement, is_visible));
        self.part_grid.hovered = None;
        self.part_grid.hover = None;
        self.store_part_layout();

        for (part, id) in [(Part::SideBar, &state.side_bar.view_container), (Part::Panel, &state.panel.view_container), (Part::AuxiliaryBar, &state.auxiliary_bar.view_container)] {
            if let Some(id) = id.as_deref().filter(|id| self.is_part_visible(part) && self.part_shows_container(part, id)) {
                self.show_view_container(super::super::tree_view::static_id(id), cx);
            }
        }
        let focus_part = match focused {
            Some(FocusPart::SideBar) => Some(Part::SideBar),
            Some(FocusPart::Panel) => Some(Part::Panel),
            Some(FocusPart::AuxiliaryBar) => Some(Part::AuxiliaryBar),
            Some(FocusPart::Editor) => Some(Part::Editor),
            _ => None,
        };
        if focus_part.is_some_and(|part| !self.is_part_visible(part)) {
            self.focus_layout(window, cx);
        }
        cx.notify();
    }

    /// The container the side bar shows, or showed last: the Extensions viewlet is no container in the port.
    pub(in crate::workbench) fn side_bar_active_container(&self) -> Option<&'static str> {
        match self.side_bar_view {
            super::super::search_view::SideBarView::Extensions => Some(super::super::extensions_view::VIEWLET_ID),
            _ => self.side_bar_container(),
        }
    }

    /// layout.ts `canShowPaneComposite`: the container is registered in the part.
    pub(in crate::workbench) fn part_shows_container(&self, part: Part, id: &str) -> bool {
        match part {
            Part::SideBar => self.containers_in(Part::SideBar).contains(&id) || id == super::super::extensions_view::VIEWLET_ID && self.container_location(id) == Part::SideBar,
            _ => self.part_composites(part).iter().any(|tab| tab.id == id),
        }
    }

    /// layout.ts `focus`: the maximized panel or secondary side bar, else the editor.
    fn focus_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_panel_maximized() {
            return self.focus_pane_composite(Part::Panel, window, cx);
        }
        if self.is_auxiliary_bar_maximized() {
            return self.focus_pane_composite(Part::AuxiliaryBar, window, cx);
        }
        let group = self.editors.id;
        self.focus_group(group, window, cx);
    }
}

#[cfg(test)]
mod tests;
