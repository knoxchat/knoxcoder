//! View visibility (viewContainerModel.ts `ViewDescriptorsState`, viewDescriptorService.ts
//! `registerViewsVisibilityActionsForContainer`): a view that `canToggleVisibility` is hidden while its container's
//! `<storage id>.hidden` profile state says so, else while it is `hideByDefault` (`"visibility": "hidden"` in
//! `contributes.views`). `<view id>.toggleVisibility` shows or hides it from the container's Views submenu, from the
//! `MenuId.ViewContainerTitleContext` menu of the container's title and of the space outside its panes, and from the
//! `MenuId.ViewTitleContext` menu of a pane header.
// Not ported yet: workspace-scoped visibility (`visibleWorkspace`).


use gpui::{Bounds, Context, Div, MouseButton, MouseDownEvent, Pixels, Point, Stateful, Window, prelude::*, px};
use serde_json::{Value, json};

use super::Workbench;
use super::view_panes::{FILE_VIEW, OPEN_EDITORS_VIEW, PaneContainer};
use crate::commands::Outcome;
use crate::menus::{MenuAction, MenuId};

#[cfg(test)]
mod tests;

/// A view of a container as its Views submenu lists it.
struct ViewEntry {
    id: &'static str,
    name: String,
    can_toggle: bool,
}

/// `viewContainer.storageId || `${viewContainer.id}.state``.
pub(super) fn container_storage_id(container: &str) -> String {
    match container {
        "explorer" => "workbench.explorer.views.state".into(),
        "scm" => "workbench.scm.views.state".into(),
        "debug" => "workbench.view.debug.state".into(),
        "search" => "workbench.view.search.state".into(),
        "test" => "workbench.view.extension.test.state".into(),
        super::extensions_view::VIEWLET_ID => format!("{}.state", super::extensions_view::VIEWLET_ID),
        generated if super::view_locations::is_generated_container(generated) => format!("{generated}.state"),
        // The panel containers' `storageId`s (markers.contribution.ts, output.contribution.ts, ...).
        super::problems_view::MARKERS_CONTAINER_ID | super::output_view::OUTPUT_VIEW_ID | super::terminal_view::TERMINAL_VIEW_ID | super::debug_console::DEBUG_PANEL_ID | super::refactor_preview::REFACTOR_PREVIEW_ID => container.into(),
        super::comments_view::COMMENTS_VIEW_ID => "Comments".into(),
        super::testing_view::TEST_RESULTS_VIEW_ID => format!("{}.state", super::testing_view::TEST_RESULTS_VIEW_ID),
        other => format!("workbench.view.extension.{other}.state"),
    }
}

impl Workbench {
    /// `isViewDescriptorVisible`: the stored `isHidden`, else `hideByDefault`.
    pub(super) fn view_hidden(&self, container: &str, id: &str) -> bool {
        let entries = self.views_visibility_state(container);
        match entries.iter().find(|entry| entry["id"] == id).and_then(|entry| entry["isHidden"].as_bool()) {
            Some(hidden) => hidden,
            None => id == OPEN_EDITORS_VIEW || id == super::view_panes::SCM_REPOSITORIES_VIEW || self.tree_views.views.iter().any(|view| view.id == id && view.hide_by_default),
        }
    }

    /// The container's `.hidden` profile state: `{ id, isHidden, order? }` per view it has seen.
    pub(super) fn views_visibility_state(&self, container: &str) -> Vec<Value> {
        let key = format!("{}.hidden", container_storage_id(container));
        let stored = self.profile_storage.lock().unwrap().get(&key).and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok());
        stored.unwrap_or_default()
    }

    /// `toggleViewVisibility`: the view's entry flips, the others stay.
    pub(super) fn toggle_view_visibility(&mut self, container: &str, id: &str, cx: &mut Context<Self>) {
        let hidden = !self.view_hidden(container, id);
        let mut entries = self.views_visibility_state(container);
        match entries.iter_mut().find(|entry| entry["id"] == id) {
            Some(entry) => entry["isHidden"] = json!(hidden),
            None => entries.push(json!({ "id": id, "isHidden": hidden })),
        }
        let key = format!("{}.hidden", container_storage_id(container));
        self.profile_storage.lock().unwrap().set(&key, Value::Array(entries).to_string());
        cx.notify();
    }

    /// The view container id of a pane container key.
    fn container_id<'a>(&'a self, container: &'a str) -> &'a str {
        match container {
            "explorer" => super::view_locations::EXPLORER_CONTAINER,
            "scm" => super::view_locations::SCM_CONTAINER,
            "search" => super::view_locations::SEARCH_CONTAINER,
            "debug" => super::debug_view::DEBUG_CONTAINER,
            "test" => super::view_locations::TESTING_CONTAINER,
            other => self.tree_views.containers.iter().find(|contributed| contributed.key == other).map_or(other, |contributed| contributed.id),
        }
    }

    /// viewMenuActions.ts `ViewContainerMenuActions`: the key context its `MenuId.ViewContainerTitle` is read with.
    pub(super) fn view_container_context(&self, container: &str, window: &Window) -> crate::contextkey::KeyContext {
        let container_id = self.container_id(container);
        let mut context = self.key_context(window);
        context.insert("viewContainerLocation".into(), json!(super::view_locations::location_name(self.container_location(container_id))));
        context.insert("viewContainer".into(), json!(container_id));
        context
    }

    /// The container's `MenuId.ViewContainerTitle` items outside `navigation`, as its `...` lists them.
    pub(super) fn view_container_secondary_menu(&self, context: &crate::contextkey::KeyContext) -> Vec<MenuAction> {
        crate::menus::menu_group_actions(&self.menus, MenuId::ViewContainerTitle, context, |group| group != "navigation")
    }

    /// `activeViewDescriptors` of the container in their order, hidden ones included.
    fn container_view_entries(&self, container: &str) -> Vec<ViewEntry> {
        let container_id = self.container_id(container);
        let mut entries = Vec::new();
        let when_context = self.view_when_context();
        for view in self.views_in(container_id) {
            // A view lists while its `when` holds, hidden or not.
            if self.view_when_holds(&view, &when_context) {
                // explorerViewlet.ts and search.contribution.ts: Folders and Search set `canToggleVisibility: false`.
                entries.push(ViewEntry { id: view.id, name: view.name.into(), can_toggle: view.id != FILE_VIEW && view.id != super::view_locations::SEARCH_VIEW });
            }
        }
        entries
    }

    /// The `ViewsSubMenu` toggles: a view's toggle is disabled while it is the container's last visible one.
    pub(super) fn views_submenu(&mut self, container: &'static str) -> Vec<MenuAction> {
        self.register_view_toggle_commands(container);
        self.view_toggles(container)
    }

    /// `registerViewsVisibilityActionsForContainer`: a `<view id>.toggleVisibility` command per active view descriptor.
    fn register_view_toggle_commands(&mut self, container: &'static str) {
        for entry in self.container_view_entries(container) {
            let command = format!("{}.toggleVisibility", entry.id);
            if self.commands.get(&command).is_none() {
                let id = entry.id;
                self.commands.register(command, move |workbench, _, _, cx| {
                    workbench.toggle_view_visibility(container, id, cx);
                    Outcome::done()
                });
            }
        }
    }

    /// The Views submenu's items, their `<view id>.toggleVisibility` commands registered by `views_submenu`.
    fn view_toggles(&self, container: &str) -> Vec<MenuAction> {
        let mut actions = Vec::new();
        // debugViewlet.ts: Debug Console in group `3_toggleRepl`, before the view toggles, which have no group and sort last.
        if self.container_id(container) == super::debug_view::DEBUG_CONTAINER {
            let checked = self.panel_view_visible(super::debug_console::DEBUG_PANEL_ID);
            actions.push(MenuAction::Command { id: "debug.toggleReplIgnoreFocus".into(), title: "Debug Console".into(), enabled: true, checked, alt: None });
            actions.push(MenuAction::Separator);
        }
        actions.extend(self.view_visibility_toggles(container));
        actions
    }

    /// `registerViewsVisibilityActionsForContainer`: the container's `<view id>.toggleVisibility` items in
    /// registration order, each checked while its view shows and disabled while the view cannot toggle or is the
    /// container's last visible one. The Views submenu adds Debug Console to these, the context menus do not.
    fn view_visibility_toggles(&self, container: &str) -> Vec<MenuAction> {
        let entries = self.container_view_entries(container);
        let shown: Vec<bool> = entries.iter().map(|entry| !entry.can_toggle || !self.view_hidden(container, entry.id)).collect();
        let visible_count = shown.iter().filter(|shown| **shown).count();
        entries
            .iter()
            .zip(&shown)
            .map(|(entry, &checked)| {
                let enabled = entry.can_toggle && (!checked || visible_count > 1);
                MenuAction::Command { id: format!("{}.toggleVisibility", entry.id), title: entry.name.clone(), enabled, checked, alt: None }
            })
            .collect()
    }

    /// Whether the Views submenu shows: `getSecondaryActions` drops it while none of its toggles is enabled.
    pub(super) fn has_view_toggle(&self, container: &str) -> bool {
        self.view_toggles(container).iter().any(|action| matches!(action, MenuAction::Command { enabled: true, .. }))
    }

    /// viewPaneContainer.ts `onContextMenu`, a right click on a pane's `draggableElement`: the pane's
    /// `MenuId.ViewTitleContext`, which viewDescriptorService.ts `registerViewsVisibilityActionsForContainer` and
    /// viewsService.ts `registerResetViewLocationAction` fill. Group `1_hide` is Hide '<name>' (order 1), then Reset
    /// Location (order 2) while the view left its default container; group `2_toggleVisibility` is the container's
    /// view toggles.
    pub(super) fn show_view_title_context_menu(&mut self, container: PaneContainer, view: &'static str, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let key = container.key();
        self.register_view_toggle_commands(key);
        let toggles = self.view_visibility_toggles(key);
        let toggle = format!("{view}.toggleVisibility");
        // `${viewDescriptor.id}.removeView` has the toggle's `precondition` and hides the view only while it shows.
        let own = toggles.iter().find_map(|action| match action {
            MenuAction::Command { id, title, enabled, checked, .. } if *id == toggle => Some((title.clone(), *enabled, *checked)),
            _ => None,
        });
        let mut actions = Vec::new();
        // The `when` of `removeView` needs `${viewDescriptor.id}.visible`, the toggle's own checked state.
        if let Some((name, enabled, true)) = own {
            self.register_remove_view_command(key, view);
            actions.push(MenuAction::Command { id: format!("{view}.removeView"), title: format!("Hide '{name}'"), enabled, checked: false, alt: None });
        }
        let movable = self.movable_view(view);
        if movable.is_some_and(|movable| self.view_container(&movable) != movable.default_container) {
            self.register_reset_view_location_command(view);
            actions.push(MenuAction::Command { id: format!("{view}.resetViewLocation"), title: "Reset Location".into(), enabled: true, checked: false, alt: None });
        }
        if !actions.is_empty() && !toggles.is_empty() {
            actions.push(MenuAction::Separator);
        }
        actions.extend(toggles);
        let mut context = self.view_container_context(key, window);
        context.insert("view".into(), json!(view));
        self.show_context_menu_actions(actions, &context, Bounds::new(position, Default::default()), Vec::new(), window, cx);
    }

    /// viewPaneContainer.ts `showContextMenu`, a right click outside every pane, and paneCompositePart.ts
    /// `onTitleAreaContextMenu`: the container's `MenuId.ViewContainerTitleContext`, which
    /// `registerViewsVisibilityActionsForContainer` fills with the view toggles (group `1_toggleVisibility`) and
    /// `registerResetViewContainerAction` with Reset Location (group `1_viewActions`, which sorts after it).
    pub(super) fn show_view_container_context_menu(&mut self, container: PaneContainer, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let key = container.key();
        self.register_view_toggle_commands(key);
        let mut actions = self.view_visibility_toggles(key);
        let id = container.container_id();
        if self.container_location(id) != self.default_container_location(id) {
            self.register_reset_view_container_location_command(id);
            if !actions.is_empty() {
                actions.push(MenuAction::Separator);
            }
            actions.push(MenuAction::Command { id: format!("{id}.resetViewContainerLocation"), title: "Reset Location".into(), enabled: true, checked: false, alt: None });
        }
        let context = self.view_container_context(key, window);
        self.show_context_menu_actions(actions, &context, Bounds::new(position, Default::default()), Vec::new(), window, cx);
    }

    /// `registerViewsVisibilityActionsForContainer`: `<view id>.removeView` hides the view while it shows.
    fn register_remove_view_command(&mut self, container: &'static str, view: &'static str) {
        let command = format!("{view}.removeView");
        if self.commands.get(&command).is_none() {
            self.commands.register(command, move |workbench, _, _, cx| {
                if !workbench.view_hidden(container, view) {
                    workbench.toggle_view_visibility(container, view, cx);
                }
                Outcome::done()
            });
        }
    }

    /// viewsService.ts `registerResetViewLocationAction`: the default container's own location is reset first while
    /// that container holds no visible view, so the view does not come back into a container that sits in the wrong
    /// part; then the view moves back to it and it opens.
    fn register_reset_view_location_command(&mut self, view: &'static str) {
        let command = format!("{view}.resetViewLocation");
        if self.commands.get(&command).is_none() {
            self.commands.register(command, move |workbench, _, window, cx| {
                let Some(movable) = workbench.movable_view(view) else { return Outcome::done() };
                let default_container = movable.default_container;
                // Upstream guards this step with `defaultContainer.hideIfEmpty`, which the port keeps per container
                // kind rather than as a flag. A container with no visible view left is the same case: every container
                // that holds a view which cannot be toggled (Explorer, Search) always has one.
                let emptied = workbench.container_view_entries(default_container).iter().all(|entry| entry.can_toggle && workbench.view_hidden(default_container, entry.id));
                let default_location = workbench.default_container_location(default_container);
                if emptied && workbench.container_location(default_container) != default_location {
                    workbench.move_view_container(default_container, default_location, window, cx);
                }
                workbench.move_view_to_container(view, default_container, cx);
                workbench.open_view_container_of(default_container, view, cx);
                Outcome::done()
            });
        }
    }

    /// `registerResetViewContainerAction`: the container moves back to its default location, where it opens.
    fn register_reset_view_container_location_command(&mut self, container: &'static str) {
        let command = format!("{container}.resetViewContainerLocation");
        if self.commands.get(&command).is_none() {
            self.commands.register(command, move |workbench, _, window, cx| {
                let default = workbench.default_container_location(container);
                if workbench.container_location(container) != default {
                    workbench.move_view_container(container, default, window, cx);
                }
                workbench.show_view_container(container, cx);
                Outcome::done()
            });
        }
    }

    /// The container title's "..." (`MenuId.ViewContainerTitle`): the Views submenu.
    pub(super) fn view_container_more_actions(&self, container: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        let tracked = self.container_more_bounds.clone();
        let open = self.context_menu.as_ref().is_some_and(|menu| self.container_more_menu == Some((container, menu.shown)));
        self.icon("ellipsis", 22., 16., self.foreground_or("icon.foreground"))
            .id(gpui::SharedString::from(format!("{container}-more")))
            .debug_selector(move || format!("{container}-more"))
            .relative()
            .rounded(px(4.))
            .when(open, |action| action.bg(self.color("toolbar.activeBackground")))
            .cursor_pointer()
            .hover(|action| action.bg(self.color("toolbar.hoverBackground")))
            .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, _: &MouseDownEvent, window: &mut Window, cx| {
                cx.stop_propagation();
                workbench.show_views_submenu(container, window, cx);
            }))
            // Enter and Space on the focused item: gpui's keyboard click.
            .on_click(cx.listener(move |workbench, event: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                if event.is_keyboard() {
                    workbench.show_views_submenu(container, window, cx);
                }
            }))
            .child(gpui::canvas(move |bounds, _, _| _ = tracked.borrow_mut().insert(container, bounds), |_, _, _, _| {}).absolute().size_full())
            .child(self.hover_target(gpui::SharedString::from(format!("{container}-more-hover")), super::hover::HoverContent::Text("Views and More Actions...".into()), super::hover::HoverOptions::action_item()))
    }

    /// panecomposite.ts `getSecondaryActions`: the Views submenu while one of its toggles is enabled, flat when the
    /// container's "..." has nothing else, else before a separator and the merged view's own actions.
    fn container_secondary_actions(&mut self, container: &'static str, mut menu_actions: Vec<MenuAction>, view_actions: Vec<MenuAction>) -> Vec<MenuAction> {
        let views = self.views_submenu(container);
        if views.iter().any(|action| matches!(action, MenuAction::Command { enabled: true, .. })) {
            if menu_actions.is_empty() && view_actions.is_empty() {
                return views;
            }
            menu_actions.insert(0, MenuAction::Submenu { title: "Views".into(), actions: views, checked: false });
        }
        if menu_actions.is_empty() {
            return view_actions;
        }
        if !view_actions.is_empty() {
            menu_actions.push(MenuAction::Separator);
            menu_actions.extend(view_actions);
        }
        menu_actions
    }

    /// The "..." actions of `view`'s title: with the Views submenu while the view is merged with its container
    /// (`isViewMergedWithContainer`, the container's one visible view).
    pub(super) fn view_secondary_actions(&mut self, view: &str, actions: Vec<MenuAction>) -> Vec<MenuAction> {
        let mut containers = vec![PaneContainer::Explorer, PaneContainer::Scm];
        containers.extend(self.generated_panes.keys().map(|&container| super::view_locations::pane_container(container)));
        let merged = containers.into_iter().find(|&container| self.panes(container).view.as_ref().is_some_and(|panes| panes.ids() == [view]));
        match merged {
            Some(container) => self.container_secondary_actions(container.key(), Vec::new(), actions),
            None => actions,
        }
    }

    /// Below the `...`: compositePart.ts `getTitleAreaDropDownAnchorAlignment` right aligns it, sidebarPart.ts left
    /// aligns it in a side bar on the left.
    fn show_views_submenu(&mut self, container: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let context = self.view_container_context(container, window);
        let menu_actions = self.view_container_secondary_menu(&context);
        let actions = self.container_secondary_actions(container, menu_actions, Vec::new());
        let anchor = self.container_more_bounds.borrow()[container];
        let left_side_bar = self.container_location(self.container_id(container)) == super::layout::Part::SideBar && self.arrangement().side_bar == super::layout::Position::Left;
        match left_side_bar {
            true => self.show_context_menu_actions(actions, &context, anchor, Vec::new(), window, cx),
            false => self.show_dropdown_menu_actions(actions, &context, anchor, Vec::new(), window, cx),
        }
        self.container_more_menu = Some((container, self.context_menus_shown));
    }
}

/// `convertInitialVisibility`: `(hideByDefault, collapsed)` of a `contributes.views` entry.
pub(super) fn initial_visibility(view: &Value) -> (bool, bool) {
    match view["visibility"].as_str() {
        Some("hidden") => (true, false),
        Some("collapsed") => (false, true),
        _ => (false, false),
    }
}
