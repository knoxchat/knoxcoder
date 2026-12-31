//! navigationActions.ts `workbench.action.focusNextPart` and `focusPreviousPart` (F6 and Shift+F6), and
//! sidebarActions.ts `workbench.action.focusSideBar` (Ctrl+0).

use gpui::{App, Context, Window};

use super::Workbench;
use crate::commands::Outcome;
use super::layout::Part;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum FocusPart {
    Editor,
    Panel,
    AuxiliaryBar,
    StatusBar,
    ActivityBar,
    SideBar,
    /// The agent sessions' chat part, which the port has not: never visible.
    Chat,
}

impl Workbench {
    pub(super) fn register_part_navigation_commands(&mut self) {
        // sidebarActions.ts FocusSideBarAction reveals and focuses the active pane composite.
        self.commands.register("workbench.action.focusSideBar", |workbench, _, window, cx| {
            workbench.set_part_hidden(Part::SideBar, false, cx);
            workbench.focus_pane_composite(Part::SideBar, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.focusNextPart", |workbench, _, window, cx| {
            workbench.focus_next_or_previous_part(true, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.focusPreviousPart", |workbench, _, window, cx| {
            workbench.focus_next_or_previous_part(false, window, cx);
            Outcome::done()
        });
        // sidebarActions.ts `FocusSideBarAction` (Ctrl+0): a hidden side bar shows, then its active view container
        // takes the focus.
        self.commands.register("workbench.action.focusSideBar", |workbench, _, window, cx| {
            if !workbench.is_part_visible(Part::SideBar) {
                workbench.set_part_hidden(Part::SideBar, false, cx);
            }
            workbench.focus_pane_composite(Part::SideBar, window, cx);
            cx.notify();
            Outcome::done()
        });
    }

    fn focus_next_or_previous_part(&mut self, next: bool, window: &mut Window, cx: &mut Context<Self>) {
        let part = match self.focused_part(window, cx) {
            Some(part) => self.visible_neighbour(part, next, window),
            None => FocusPart::Editor,
        };
        self.focus_part(part, window, cx);
    }

    /// `getCurrentlyFocusedPart`: the part holding the focus, none when it is nowhere in the workbench.
    pub(super) fn focused_part(&self, window: &Window, cx: &App) -> Option<FocusPart> {
        self.note_knox_focus(window, cx);
        match self.focused_part_but_editor(self.focused_movable_view(window), window) {
            Some(part) => part,
            None => window.focused(cx).map(|_| FocusPart::Editor),
        }
    }

    /// `getCurrentlyFocusedPart` short of the editor: `Some` when an action bar, the status bar or a view has the
    /// focus, with its part (none for a view the port cannot place); `None` when the focus is elsewhere. `view` is
    /// `focused_movable_view`, which `key_context` reads anyway.
    pub(super) fn focused_part_but_editor(&self, view: Option<&'static str>, window: &Window) -> Option<Option<FocusPart>> {
        let bar = self.focused_action_bar(window);
        match bar {
            Some("activity" | "activity-menubar" | "global-activity") => return Some(Some(FocusPart::ActivityBar)),
            Some(super::side_bar::COMPACT_ACTIVITY_BAR) => return Some(Some(FocusPart::SideBar)),
            Some(bar) if super::panel::PANEL_TITLE_BARS.contains(&bar) => return Some(Some(FocusPart::Panel)),
            Some(bar) if super::panel::AUXILIARY_BAR_TITLE_BARS.contains(&bar) => return Some(Some(FocusPart::AuxiliaryBar)),
            _ => {}
        }
        if self.status_bar_focus.is_focused(window) {
            return Some(Some(FocusPart::StatusBar));
        }
        // The other bars are views' title actions, named by their view.
        let view = bar.or(view)?;
        if view == super::knox::KNOX_VIEW {
            return Some(Some(FocusPart::AuxiliaryBar));
        }
        Some(self.movable_view(view).map(|view| match self.container_location(self.view_container(&view)) {
            Part::SideBar => FocusPart::SideBar,
            Part::AuxiliaryBar => FocusPart::AuxiliaryBar,
            _ => FocusPart::Panel,
        }))
    }

    /// `layoutService.hasFocus(Parts.EDITOR_PART)` or the focus on the document's body: an editor group may take the
    /// focus, which no other part holds.
    pub(super) fn focus_is_in_editor_part_or_nowhere(&self, window: &Window, cx: &App) -> bool {
        matches!(self.focused_part(window, cx), None | Some(FocusPart::Editor))
    }

    /// navigationActions.ts `findVisibleNeighbour`: the part after `part` in F6's order, skipping the hidden ones; an
    /// auxiliary window has only its editor and status bar.
    fn visible_neighbour(&self, part: FocusPart, next: bool, window: &Window) -> FocusPart {
        use FocusPart::*;
        let neighbour = if self.auxiliary_part_of_window(window).is_some() {
            if part == Editor { StatusBar } else { Editor }
        } else {
            match (part, next) {
                (Editor, true) | (AuxiliaryBar, false) => Panel,
                (Editor, false) | (SideBar, true) => Chat,
                (Chat, true) | (Panel, false) => Editor,
                (Chat, false) | (ActivityBar, true) => SideBar,
                (Panel, true) | (StatusBar, false) => AuxiliaryBar,
                (AuxiliaryBar, true) | (ActivityBar, false) => StatusBar,
                (StatusBar, true) | (SideBar, false) => ActivityBar,
            }
        };
        if neighbour == Editor || self.is_focus_part_visible(neighbour, window) {
            return neighbour;
        }
        self.visible_neighbour(neighbour, next, window)
    }

    fn is_focus_part_visible(&self, part: FocusPart, window: &Window) -> bool {
        match part {
            FocusPart::Editor => true,
            FocusPart::Panel => self.is_part_visible(Part::Panel),
            FocusPart::AuxiliaryBar => self.is_part_visible(Part::AuxiliaryBar),
            FocusPart::SideBar => self.is_part_visible(Part::SideBar),
            FocusPart::ActivityBar => self.is_part_visible(Part::ActivityBar),
            // Compact mode hides an editor window's status bar (auxiliaryEditorPart.ts); focusing it there is a no-op upstream.
            FocusPart::StatusBar => self.is_status_bar_visible() && self.auxiliary_part_of_window(window).is_none_or(|part| !self.is_compact_part(part)),
            FocusPart::Chat => false,
        }
    }

    /// layout.ts `focusPart`.
    fn focus_part(&mut self, part: FocusPart, window: &mut Window, cx: &mut Context<Self>) {
        match part {
            FocusPart::Editor | FocusPart::Chat => self.focus_group(self.editors.id, window, cx),
            FocusPart::StatusBar => window.focus(&self.status_bar_focus, cx),
            FocusPart::ActivityBar => drop(self.focus_action_bar("activity", window, cx)),
            FocusPart::SideBar => self.focus_pane_composite(Part::SideBar, window, cx),
            FocusPart::Panel => self.focus_pane_composite(Part::Panel, window, cx),
            FocusPart::AuxiliaryBar => self.focus_pane_composite(Part::AuxiliaryBar, window, cx),
        }
        cx.notify();
    }

    /// viewPaneContainer.ts `focus`: the active container's first expanded view.
    pub(super) fn focus_pane_composite(&mut self, part: Part, window: &mut Window, cx: &mut Context<Self>) {
        let container = if part == Part::SideBar { self.side_bar_container() } else { self.active_container_in(part) };
        // The extensions viewlet is no view container in the port; its open command focuses its search box.
        let Some(container) = container else { return drop(self.execute_command("workbench.view.extensions", Vec::new(), window, cx)) };
        if container == super::extensions_view::VIEWLET_ID {
            return self.open_extensions_viewlet(window, cx);
        }
        let views = self.views_in(container);
        if let Some(view) = views.iter().find(|view| self.is_view_visible(view.id)).or(views.first()) {
            drop(self.execute_command(&format!("{}.focus", view.id), Vec::new(), window, cx));
        }
    }
}
