//! Where each movable view is (viewDescriptorService.ts): its default container, or the container `views.customizations`
//! moved it to, with the containers generated for views moved to a new entry (`workbench.views.service.<location>.<uuid>`),
//! and layoutActions.ts Move View, Move Focused View and Reset Focused View Location.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{ClickEvent, Context, Div, InteractiveElement, ParentElement, PromptLevel, Stateful, StatefulInteractiveElement, Styled, Window};
use serde_json::{Value, json};

use super::Workbench;
use super::keyboard::ViewWhenContext;
use super::hover::HoverOptions;
use super::layout::Part;
use super::search_view::SideBarView;
use super::tree_view::static_id;
use super::debug_view::{BREAKPOINTS_VIEW, CALL_STACK_VIEW, DEBUG_CONTAINER, DEBUG_WELCOME_VIEW, LOADED_SCRIPTS_VIEW, VARIABLES_VIEW, WATCH_VIEW};
use super::notebook_variables::NOTEBOOK_VARIABLES_VIEW;
use super::view_panes::{EMPTY_VIEW, FILE_VIEW, OPEN_EDITORS_VIEW, OUTLINE_VIEW, PaneContainer, SCM_CHANGES_VIEW, SCM_HISTORY_VIEW, SCM_REPOSITORIES_VIEW, TIMELINE_VIEW, ViewPane};
use crate::commands::Outcome;
use crate::quick_input::{Entry, Item, Kind, QuickInput};

#[cfg(test)]
mod tests;

/// The stored `views.customizations` text and what it parses to.
pub(super) type CustomizationsCache = RefCell<Option<(Option<String>, Rc<Value>)>>;
// How often the movable view list was built (tests): the cache must keep this at one build per input.
#[cfg(test)]
thread_local! {
    static MOVABLE_VIEWS_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// viewDescriptorService.ts `VIEWS_CUSTOMIZATIONS`, in profile storage.
pub(super) const VIEWS_CUSTOMIZATIONS_KEY: &str = "views.customizations";
pub(super) const EXPLORER_CONTAINER: &str = "workbench.view.explorer";
pub(super) const SCM_CONTAINER: &str = "workbench.view.scm";
/// search.ts `VIEWLET_ID` and `VIEW_ID`.
pub(super) const SEARCH_CONTAINER: &str = "workbench.view.search";
pub(super) const SEARCH_VIEW: &str = "workbench.view.search";
pub(super) const TESTING_CONTAINER: &str = "workbench.view.extension.test";
/// The built-in side bar containers views move between, as Move View lists them.
const SIDE_BAR_CONTAINERS: [&str; 4] = [EXPLORER_CONTAINER, SEARCH_CONTAINER, SCM_CONTAINER, DEBUG_CONTAINER];
/// sidebarPart.ts `activeViewletSettingsKey`, in workspace storage.
const ACTIVE_VIEWLET_KEY: &str = "workbench.sidebar.activeviewletid";
/// viewDescriptorService.ts `COMMON_CONTAINER_ID_PREFIX`.
const GENERATED_PREFIX: &str = "workbench.views.service";

/// `ViewContainerLocation` as stored.
pub(super) fn location_code(part: Part) -> u64 {
    match part {
        Part::Panel => 1,
        Part::AuxiliaryBar => 2,
        _ => 0,
    }
}

fn location_of_code(code: u64) -> Part {
    match code {
        1 => Part::Panel,
        2 => Part::AuxiliaryBar,
        _ => Part::SideBar,
    }
}

/// `ViewContainerLocationToString`.
pub(super) fn location_name(part: Part) -> &'static str {
    match part {
        Part::Panel => "panel",
        Part::AuxiliaryBar => "auxiliarybar",
        _ => "sidebar",
    }
}

pub(super) fn is_generated_container(id: &str) -> bool {
    id.starts_with(GENERATED_PREFIX)
}

/// A view that can move: its id, name, default container and `containerIcon`.
#[derive(Clone, Copy)]
pub(super) struct MovableView {
    pub id: &'static str,
    pub name: &'static str,
    pub default_container: &'static str,
    pub icon: &'static str,
}

/// What a Move View pick stands for.
#[derive(Clone, Copy)]
enum Destination {
    NewEntry(Part),
    Container(&'static str),
}

impl Workbench {
    /// `views.customizations` with its three maps, as `getStoredViewCustomizationsValue` parses it.
    // Parsed once per stored value: `key_context` asks for every movable view's container.
    pub(super) fn view_customizations(&self) -> Rc<Value> {
        let storage = self.profile_storage.lock().unwrap();
        let stored = storage.get(VIEWS_CUSTOMIZATIONS_KEY);
        let mut cache = self.view_customizations_cache.borrow_mut();
        if let Some((text, customizations)) = cache.as_ref()
            && text.as_deref() == stored
        {
            return customizations.clone();
        }
        let stored = stored.map(str::to_owned);
        drop(storage);
        let parsed: Option<Value> = stored.as_deref().and_then(|stored| serde_json::from_str(stored).ok());
        let mut customizations = parsed.filter(Value::is_object).unwrap_or_else(|| json!({}));
        for key in ["viewContainerLocations", "viewLocations", "viewContainerBadgeEnablementStates"] {
            if !customizations[key].is_object() {
                customizations[key] = json!({});
            }
        }
        let customizations = Rc::new(customizations);
        *cache = Some((stored, customizations.clone()));
        customizations
    }

    pub(super) fn save_view_customizations(&self, customizations: &Value) {
        self.profile_storage.lock().unwrap().set(VIEWS_CUSTOMIZATIONS_KEY, customizations.to_string());
    }

    /// The views with `canMoveView`, in their containers' order: the side bar's, the panel's, then the extensions'
    /// tree views.
    pub(super) fn movable_views(&self) -> Rc<[MovableView]> {
        if let Some(views) = self.movable_views_cache.borrow().as_ref() {
            return views.clone();
        }
        let views: Rc<[MovableView]> = self.build_movable_views().into();
        *self.movable_views_cache.borrow_mut() = Some(views.clone());
        views
    }

    /// Where `movable_views` counts its builds in tests, so a test can tell a rebuild from a cached list.
    #[cfg(test)]
    pub(super) fn movable_views_builds(&self) -> usize {
        MOVABLE_VIEWS_BUILDS.with(|builds| builds.get())
    }

    fn build_movable_views(&self) -> Vec<MovableView> {
        #[cfg(test)]
        MOVABLE_VIEWS_BUILDS.with(|builds| builds.set(builds.get() + 1));
        let view = |id, name, default_container, icon| MovableView { id, name: super::activity_bar_menu::composite_label(id, name), default_container, icon };
        let mut views = vec![
            view(OPEN_EDITORS_VIEW, "Open Editors", EXPLORER_CONTAINER, "book"),
            view(EMPTY_VIEW, "No Folder Opened", EXPLORER_CONTAINER, "files"),
            view(FILE_VIEW, "Folders", EXPLORER_CONTAINER, "files"),
            view(OUTLINE_VIEW, "Outline", EXPLORER_CONTAINER, "symbol-class"),
            view(TIMELINE_VIEW, "Timeline", EXPLORER_CONTAINER, "history"),
            view(SEARCH_VIEW, "Search", SEARCH_CONTAINER, "search-large"),
            view(SCM_REPOSITORIES_VIEW, "Repositories", SCM_CONTAINER, "source-control"),
            view(SCM_CHANGES_VIEW, "Changes", SCM_CONTAINER, "source-control"),
            view(SCM_HISTORY_VIEW, "Graph", SCM_CONTAINER, "source-control"),
            view(VARIABLES_VIEW, "Variables", DEBUG_CONTAINER, "debug-alt"),
            view(WATCH_VIEW, "Watch", DEBUG_CONTAINER, "debug-alt"),
            view(CALL_STACK_VIEW, "Call Stack", DEBUG_CONTAINER, "debug-alt"),
            view(LOADED_SCRIPTS_VIEW, "Loaded Scripts", DEBUG_CONTAINER, "debug-alt"),
            view(BREAKPOINTS_VIEW, "Breakpoints", DEBUG_CONTAINER, "debug-alt"),
            view(NOTEBOOK_VARIABLES_VIEW, "Notebook Variables", DEBUG_CONTAINER, "debug-alt"),
        ];
        views.extend(self.panel.views.iter().map(|panel_view| view(panel_view.view_id, panel_view.title, panel_view.id, panel_view_icon(panel_view.id))));
        for tree_view in &self.tree_views.views {
            let Some((container, icon)) = self.tree_view_default_container(&tree_view.container) else { continue };
            views.push(MovableView { id: tree_view.id, name: static_id(&tree_view.name), default_container: container, icon });
        }
        views
    }

    /// The container a `contributes.views` key names, with its codicon, which a contributed view takes as its
    /// `containerIcon`.
    // A view's own `icon` and a container's file icon draw as the window codicon (port/notes.md, milestone 11).
    pub(super) fn tree_view_default_container(&self, key: &str) -> Option<(&'static str, &'static str)> {
        match key {
            "explorer" => Some((EXPLORER_CONTAINER, "files")),
            "scm" => Some((SCM_CONTAINER, "source-control")),
            "debug" => Some((DEBUG_CONTAINER, "debug-alt")),
            "test" => Some((TESTING_CONTAINER, "beaker")),
            key => self.tree_views.containers.iter().find(|container| container.key == key).map(|container| {
                let icon = match &container.icon {
                    super::view_containers::ContainerIcon::Codicon(name) => static_id(name),
                    super::view_containers::ContainerIcon::File(_) | super::view_containers::ContainerIcon::Raster(..) => "window",
                };
                (container.id, icon)
            }),
        }
    }

    /// Whether the view is in `container`: a view that cannot move always is in its own.
    pub(super) fn stays_in(&self, view: &str, container: &str) -> bool {
        self.movable_view(view).is_none_or(|view| self.view_container(&view) == container)
    }

    pub(super) fn movable_view(&self, id: &str) -> Option<MovableView> {
        self.movable_views().iter().find(|view| view.id == id).copied()
    }

    /// viewPane.ts `getIcon`: the view's `containerIcon`, else views.ts `defaultViewIcon`.
    pub(super) fn view_container_icon(&self, id: &str) -> &'static str {
        match self.movable_view(id) {
            Some(view) => view.icon,
            // testing.contribution.ts `containerIcon: testingViewIcon`.
            None if id == super::testing_view::TESTING_VIEW || id == super::testing_coverage_view::TEST_COVERAGE_VIEW => "beaker",
            None => "window",
        }
    }

    /// `getViewContainerByViewId`: the stored container while it exists, else the default one.
    pub(super) fn view_container(&self, view: &MovableView) -> &'static str {
        let customizations = self.view_customizations();
        let Some(stored) = customizations["viewLocations"][view.id].as_str() else { return view.default_container };
        if self.knox.keeps_view(view.id, stored) {
            return view.default_container;
        }
        if is_generated_container(stored) {
            return match customizations["viewContainerLocations"][stored].is_u64() {
                true => static_id(stored),
                false => view.default_container,
            };
        }
        self.container_ids(Part::SideBar).find(|id| *id == stored).unwrap_or(view.default_container)
    }

    /// All containers, with those contributed to the requested part first and generated ones last.
    fn container_ids(&self, first: Part) -> impl Iterator<Item = &'static str> {
        let side = self.side_bar_container_ids();
        let panel = self.panel_container_ids();
        let built_in = self.panel.views.iter().filter(|view| view.location == Part::AuxiliaryBar).map(|view| view.id);
        let auxiliary = built_in.chain(self.tree_views.containers.iter().filter(|container| container.location == Part::AuxiliaryBar).map(|container| container.id)).collect();
        let ordered = match first {
            Part::SideBar => [side, panel, auxiliary],
            Part::AuxiliaryBar => [auxiliary, panel, side],
            _ => [panel, side, auxiliary],
        };
        ordered.into_iter().flatten().chain(self.generated_containers())
    }

    /// The panel's built-in containers and the extensions' `viewsContainers.panel`: the panel is their default location.
    fn panel_container_ids(&self) -> Vec<&'static str> {
        self.panel.views.iter().filter(|view| view.location == Part::Panel).map(|view| view.id).chain(self.contributed_panel_containers()).collect()
    }

    fn generated_containers(&self) -> Vec<&'static str> {
        let customizations = self.view_customizations();
        customizations["viewContainerLocations"].as_object().into_iter().flatten().map(|(id, _)| id.as_str()).filter(|id| is_generated_container(id)).map(static_id).collect()
    }

    /// The built-in side bar containers, Testing and the extensions' `viewsContainers.activitybar`, in the activity
    /// bar's order.
    fn side_bar_container_ids(&self) -> Vec<&'static str> {
        let mut ids = SIDE_BAR_CONTAINERS.to_vec();
        ids.push(TESTING_CONTAINER);
        ids.extend(self.tree_views.containers.iter().filter(|container| container.location == Part::SideBar).map(|container| container.id));
        ids
    }

    /// `getViewContainerLocation`: the stored location, else the default one.
    pub(super) fn container_location(&self, container: &str) -> Part {
        let location = match self.view_customizations()["viewContainerLocations"][container].as_u64() {
            Some(code) => location_of_code(code),
            None if is_generated_container(container) => Part::SideBar,
            None => self.default_container_location(container),
        };
        match self.knox.pinned {
            true if container == super::knox::KNOX_CONTAINER => Part::AuxiliaryBar,
            true if location == Part::AuxiliaryBar => match is_generated_container(container) {
                true => Part::SideBar,
                false => Some(self.default_container_location(container)).filter(|part| *part != Part::AuxiliaryBar).unwrap_or(Part::SideBar),
            },
            _ => location,
        }
    }

    /// `getDefaultViewContainerLocation`: a generated container's is where it was made.
    pub(super) fn default_container_location(&self, container: &str) -> Part {
        if is_generated_container(container) {
            return self.container_location(container);
        }
        if let Some(contributed) = self.tree_views.containers.iter().find(|item| item.id == container) {
            return contributed.location;
        }
        self.panel.views.iter().find(|view| view.id == container).map_or(Part::SideBar, |view| view.location)
    }

    /// The containers in `part` in its composite bar's order: those it is the default location of, those moved in,
    /// then the generated ones.
    pub(super) fn containers_in(&self, part: Part) -> Vec<&'static str> {
        self.container_ids(part).filter(|id| self.container_location(id) == part).collect()
    }

    /// The movable views in the container, in the movable views' order.
    // Upstream sorts a container's views by descriptor `order` (none last); the movable views' order matches it for
    // the Explorer's views moved beside a panel view (move-view.json), not in general (port/notes.md).
    pub(super) fn views_in(&self, container: &str) -> Vec<MovableView> {
        self.movable_views().iter().filter(|view| self.view_container(view) == container).copied().collect()
    }

    /// `hideIfEmpty`: the Explorer, Search and Source Control leave the activity bar while none of their views shows.
    pub(super) fn container_hidden_if_empty(&self, container: &str) -> bool {
        let when_context = self.view_when_context();
        [EXPLORER_CONTAINER, SEARCH_CONTAINER, SCM_CONTAINER].contains(&container) && !self.views_in(container).iter().any(|view| self.movable_view_shown(view, &when_context))
    }

    /// The containers in `part` that hold a view and draw as the views moved into them: the generated ones and the
    /// built-in ones moved from the side bar to a panel or back. An extension's moved container draws as its own.
    pub(super) fn generated_containers_in(&self, part: Part) -> Vec<&'static str> {
        let moved = |id: &str| (self.default_container_location(id) == Part::SideBar) != (part == Part::SideBar);
        let drawn_as_moved = |id: &'static str| is_generated_container(id) || (moved(id) && !matches!(pane_container(id), PaneContainer::Contributed(_)));
        self.containers_in(part).into_iter().filter(|id| drawn_as_moved(id) && !self.views_in(id).is_empty()).collect()
    }

    /// viewContainerModel.ts `updateContainerInfo`: a generated container takes its first view's name and icon.
    pub(super) fn generated_container_view(&self, container: &str) -> Option<MovableView> {
        self.views_in(container).into_iter().next()
    }

    /// `moveViewsToContainer` and `cleanUpGeneratedViewContainer`: the view's entry goes when it is back home, and a
    /// generated container left without views goes with its state.
    pub(super) fn move_view_to_container(&mut self, view: &str, container: &'static str, cx: &mut Context<Self>) {
        let Some(view) = self.movable_view(view) else { return };
        let from = self.view_container(&view);
        if from == container || self.knox.keeps_view(view.id, container) {
            return;
        }
        let mut customizations = Rc::unwrap_or_clone(self.view_customizations());
        let locations = customizations["viewLocations"].as_object_mut().expect("normalized above");
        match container == view.default_container {
            true => drop(locations.remove(view.id)),
            false => drop(locations.insert(view.id.to_owned(), json!(container))),
        }
        let still_used = locations.values().any(|stored| stored == from);
        if is_generated_container(from) && !still_used {
            customizations["viewContainerLocations"].as_object_mut().expect("normalized above").remove(from);
            self.profile_storage.lock().unwrap().delete(&format!("{from}.state.hidden"));
            self.generated_panes.remove(from);
            if self.side_bar_view == SideBarView::Generated(from) {
                self.side_bar_view = SideBarView::Explorer;
            }
        }
        self.save_view_customizations(&customizations);
        self.store_moved_view_expanded(view.id, container);
        cx.notify();
    }

    /// `moveViewsWithoutSaving` adds the view with `ViewVisibilityState.Expand`: it comes in expanded whatever its
    /// descriptor's `collapsed`, and the container model's `updateState` stores that in the workspace.
    fn store_moved_view_expanded(&self, view: &str, container: &'static str) {
        let storage_id = super::view_visibility::container_storage_id(pane_container(container).key());
        let mut storage = self.workspace_storage.lock().unwrap();
        let mut state = storage.get(&storage_id).and_then(|raw| serde_json::from_str::<Value>(raw).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
        state[view]["collapsed"] = json!(false);
        storage.set(&storage_id, state.to_string());
    }

    /// `moveViewToLocation`: a new generated container in the part, the view moved into it.
    pub(super) fn move_view_to_location(&mut self, view: &str, part: Part, cx: &mut Context<Self>) -> &'static str {
        let id = static_id(&format!("{GENERATED_PREFIX}.{}.{}", location_name(part), crate::debug::generate_uuid()));
        let mut customizations = Rc::unwrap_or_clone(self.view_customizations());
        customizations["viewContainerLocations"][id] = json!(location_code(part));
        self.save_view_customizations(&customizations);
        self.move_view_to_container(view, id, cx);
        id
    }

    /// compositeBar.ts `CompositeDragAndDrop.drop` of a `view` on `part`'s bar: the view moves to a new container
    /// there, which takes the drop position next to `target` (`moveComposite`) and opens.
    pub(super) fn drop_view_on_location(&mut self, view: &'static str, part: Part, target: Option<(&'static str, bool)>, cx: &mut Context<Self>) {
        if !self.can_move_view(view) {
            return;
        }
        let container = self.move_view_to_location(view, part, cx);
        if let Some((target, before)) = target {
            self.place_bar_item(part, container, target, before, cx);
        }
        self.open_view_container_of(container, view, cx);
    }

    /// The container the side bar shows.
    pub(super) fn side_bar_container(&self) -> Option<&'static str> {
        match self.side_bar_view {
            SideBarView::Explorer => Some(EXPLORER_CONTAINER),
            SideBarView::Search => Some(SEARCH_CONTAINER),
            SideBarView::Scm => Some(SCM_CONTAINER),
            SideBarView::Debug => Some(DEBUG_CONTAINER),
            SideBarView::Testing => Some(TESTING_CONTAINER),
            SideBarView::Contributed(id) | SideBarView::Generated(id) => Some(id),
            SideBarView::Extensions => None,
        }
    }

    /// A side bar whose container moved to a panel shows the first container left in it, as paneCompositePart.ts
    /// opens the default one when the active one is removed.
    pub(super) fn leave_moved_side_bar_container(&mut self) {
        let container = if self.side_bar_view == SideBarView::Extensions { Some(super::extensions_view::VIEWLET_ID) } else { self.side_bar_container() };
        if container.is_none_or(|container| self.container_location(container) == Part::SideBar) {
            return;
        }
        self.side_bar_view = self.containers_in(Part::SideBar).first().map_or(SideBarView::Extensions, |container| side_bar_view_of(container));
    }

    /// compositePart.ts `activeCompositeSettingsKey` of the side bar: the active container, removed when it is the
    /// default one. Upstream stores on each open; the port's caller runs it when the window closes or the app quits.
    pub(super) fn store_active_side_bar_container(&self) {
        let container = if self.side_bar_view == SideBarView::Extensions { Some(super::extensions_view::VIEWLET_ID) } else { self.side_bar_container() };
        let mut storage = self.workspace_storage.lock().unwrap();
        match container {
            Some(container) if container != EXPLORER_CONTAINER => storage.set(ACTIVE_VIEWLET_KEY, container.to_owned()),
            _ => storage.delete(ACTIVE_VIEWLET_KEY),
        }
    }

    /// layout.ts `restoreParts`: the side bar opens the stored container while it is still there.
    pub(super) fn restore_active_side_bar_container(&mut self) {
        let stored = self.workspace_storage.lock().unwrap().get(ACTIVE_VIEWLET_KEY).map(str::to_owned);
        let mut containers = self.containers_in(Part::SideBar);
        containers.push(super::extensions_view::VIEWLET_ID);
        if let Some(restored) = containers.into_iter().find(|id| Some(*id) == stored.as_deref() && self.container_location(id) == Part::SideBar) {
            self.side_bar_view = side_bar_view_of(restored);
        }
    }

    /// `viewsService.isViewVisible` of a movable view: its container shows and the view's pane is expanded.
    pub(super) fn is_view_visible(&self, id: &str) -> bool {
        let Some(view) = self.movable_view(id) else { return false };
        let container = self.view_container(&view);
        match self.container_location(container) {
            Part::SideBar => self.side_bar_visible_container() == Some(container) && self.view_pane_expanded(pane_container(container), id),
            part => self.is_part_visible(part) && self.active_container_in(part) == Some(container) && (self.views_in(container).len() == 1 || self.view_pane_expanded(pane_container(container), id)),
        }
    }

    pub(super) fn side_bar_visible_container(&self) -> Option<&'static str> {
        self.side_bar_container().filter(|_| self.is_part_visible(Part::SideBar))
    }

    /// `viewsService.openView(id)`: shows the view's container and expands its pane; `true` if the view moved, so the
    /// caller's own opening does not apply.
    pub(super) fn open_moved_view(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let Some(view) = self.movable_view(id) else { return false };
        let container = self.view_container(&view);
        if container == view.default_container {
            return false;
        }
        self.open_view_container_of(container, id, cx);
        true
    }

    pub(super) fn open_view_container_of(&mut self, container: &'static str, view: &str, cx: &mut Context<Self>) {
        match self.container_location(container) {
            Part::SideBar => {
                self.side_bar_view = side_bar_view_of(container);
                self.set_part_hidden(Part::SideBar, false, cx);
                self.expand_pane(pane_container(container), view, cx);
            }
            _ => {
                self.show_view_container(container, cx);
                if self.generated_panes.contains_key(container) {
                    self.expand_pane(PaneContainer::Generated(container), view, cx);
                }
            }
        }
        cx.notify();
    }

    /// The activity bar items of the generated side bar containers: their view's icon and name.
    pub(super) fn generated_activity_items(&self, hover: HoverOptions, window: &Window, cx: &mut Context<Self>) -> Vec<(&'static str, Stateful<Div>)> {
        let mut items = Vec::new();
        let unpinned = self.unpinned_containers(Part::SideBar);
        for id in self.generated_containers_in(Part::SideBar).into_iter().filter(|id| !unpinned.iter().any(|other| other == id)) {
            let view = self.generated_container_view(id).expect("a container with a view");
            let active = self.side_bar_view == SideBarView::Generated(id) && self.is_part_visible(Part::SideBar);
            let icon = if active { self.active_view_icon(view.icon) } else { self.inactive_view_icon(view.icon, self.activity_item_foreground("activity", id, window, cx)) };
            items.push((id, self.activity_composite_item(self.action_bar_item("activity", id, icon.id(id), cx), "activity", id, view.name, self.container_drag_icon(view.icon), active, cx).relative().cursor_pointer().child(self.action_hover(view.name, id, hover)).on_click(cx.listener(move |workbench, event: &ClickEvent, _, cx| workbench.generated_activity_item_clicked(active, id, event, cx)))));
        }
        items
    }

    /// `activity_item_clicked` for a generated container, which has no open command.
    pub(super) fn generated_activity_item_clicked(&mut self, active: bool, id: &'static str, event: &ClickEvent, cx: &mut Context<Self>) {
        if event.click_count() > 1 {
            return;
        }
        let toggles = active && self.setting("workbench.activityBar.iconClickBehavior") != "focus";
        match toggles {
            true => self.set_part_hidden(Part::SideBar, true, cx),
            false => {
                let view = self.generated_container_view(id).expect("a container with a view");
                self.open_view_container_of(id, view.id, cx);
            }
        }
    }

    /// The pane of a view drawn outside its own container's code.
    pub(super) fn movable_view_pane(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) -> ViewPane {
        match id {
            OPEN_EDITORS_VIEW => self.open_editors_pane(window, cx),
            FILE_VIEW | EMPTY_VIEW => self.folder_view_pane(window, cx),
            OUTLINE_VIEW => self.outline_view_pane(window, cx),
            TIMELINE_VIEW => self.timeline_pane(window, cx),
            SEARCH_VIEW => self.search_view_pane(window, cx),
            SCM_REPOSITORIES_VIEW => self.scm_repositories_pane(window, cx),
            super::testing_view::TESTING_VIEW => self.testing_view_pane(window, cx),
            super::testing_coverage_view::TEST_COVERAGE_VIEW => self.test_coverage_view_pane(cx),
            SCM_CHANGES_VIEW => self.scm_changes_pane(window, cx),
            SCM_HISTORY_VIEW => {
                let provider = self.active_scm_provider().expect("Graph shows with a history provider");
                self.scm_graph_pane(provider, window, cx)
            }
            VARIABLES_VIEW | WATCH_VIEW | CALL_STACK_VIEW | LOADED_SCRIPTS_VIEW | BREAKPOINTS_VIEW | DEBUG_WELCOME_VIEW | NOTEBOOK_VARIABLES_VIEW => self.debug_view_pane(id, window, cx),
            _ => match self.panel.views.iter().find(|view| view.view_id == id) {
                Some(view) => {
                    let (title, render, actions) = (view.title, view.render, view.actions);
                    // shortcut: a moved panel view counts as drawing its own "...", as Output's and Terminal's do; the others,
                    // merged into a container with hidden views, show no Views submenu. Upgrade with a flag on PanelView.
                    ViewPane { id, title: title.into(), description: None, actions: Some(actions(self, window, cx)), draws_more: true, show_actions: false, body: render(self, window, cx) }
                }
                None => self.tree_view_pane(id, window, cx),
            },
        }
    }

    /// The panes of the views moved into the side bar's container, built before the side bar draws them.
    pub(super) fn prepare_moved_view_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut panes = Vec::new();
        if let Some(container) = self.side_bar_container() {
            let draws_moved_views = matches!(pane_container(container), PaneContainer::Generated(_));
            let mut views = self.views_in(container);
            let when_context = self.view_when_context();
            views.retain(|view| (view.default_container != container || draws_moved_views) && self.movable_view_shown(view, &when_context));
            for view in views {
                panes.push(self.movable_view_pane(view.id, window, cx));
            }
        }
        *self.moved_view_panes.borrow_mut() = panes;
    }

    /// The view `focusedView` names: the focused movable view.
    pub(super) fn focused_movable_view(&self, window: &Window) -> Option<&'static str> {
        if self.outline_pane.focus.is_focused(window) {
            return Some(OUTLINE_VIEW);
        }
        if self.open_editors_focus.is_focused(window) {
            return Some(OPEN_EDITORS_VIEW);
        }
        if self.timeline_focus_within(window) {
            return Some(TIMELINE_VIEW);
        }
        if self.explorer.focus.is_focused(window) {
            return Some(FILE_VIEW);
        }
        if self.search.focus.is_focused(window) || super::search_view::SEARCH_FIELDS.iter().any(|&field| self.search.input(field).focus.is_focused(window)) {
            return Some(SEARCH_VIEW);
        }
        if self.scm.input_focus.is_focused(window) || self.scm.list_focus.is_focused(window) {
            return Some(SCM_CHANGES_VIEW);
        }
        if self.scm.repositories.focus.is_focused(window) {
            return Some(SCM_REPOSITORIES_VIEW);
        }
        if let Some((id, _)) = self.tree_views.focus.iter().find(|(_, focus)| focus.is_focused(window)) {
            return Some(static_id(id));
        }
        if let Some((&id, _)) = self.debug_view.list_focus.iter().find(|(_, focus)| focus.is_focused(window)) {
            return Some(id);
        }
        let focused_container = if self.problems_focus.is_focused(window) || self.problems.filter_focus.is_focused(window) {
            Some(super::problems_view::MARKERS_CONTAINER_ID)
        } else if self.comments.view.tree_focus.is_focused(window) || self.comments.view.filter_focus.is_focused(window) {
            Some(super::comments_view::COMMENTS_VIEW_ID)
        } else if self.output_focused(window) {
            Some(super::output_view::OUTPUT_VIEW_ID)
        } else if self.terminal_view.focus.is_focused(window) {
            Some(super::terminal_view::TERMINAL_VIEW_ID)
        } else if self.debug_console.focus.is_focused(window) || self.debug_console.input_focus.is_focused(window) {
            Some(super::debug_console::DEBUG_PANEL_ID)
        } else {
            None
        };
        let focused = focused_container.and_then(|id| self.panel.views.iter().find(|view| view.id == id)).map(|view| view.view_id);
        focused.or_else(|| self.focused_pane_header(window)).or_else(|| self.focused_webview_view()).or_else(|| self.knox_chat_has_focus(window).then_some(super::knox::KNOX_VIEW))
    }

    pub(super) fn register_move_view_actions(&mut self) {
        self.commands.register("workbench.action.moveView", |workbench, _, window, cx| {
            workbench.pick_view_to_move(window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.moveFocusedView", |workbench, args, window, cx| {
            let view = args.first().and_then(Value::as_str).map(static_id).or_else(|| workbench.focused_movable_view(window));
            workbench.move_focused_view(view, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.resetFocusedViewLocation", |workbench, _, window, cx| {
            let Some(view) = workbench.focused_movable_view(window).and_then(|id| workbench.movable_view(id)) else {
                drop(crate::dialog::show_message_box(window, crate::dialog::InTests::Refuse, PromptLevel::Critical, &crate::nls::localize_key(Some("vs/workbench/browser/actions/layoutActions#resetFocusedView.error.noFocusedView"), "There is no view currently focused."), None, &[&crate::menus::mnemonic_menu_label(&crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#okButton"), "&&OK"))], None, cx));
                return Outcome::done();
            };
            if workbench.view_container(&view) != view.default_container {
                workbench.move_view_to_container(view.id, view.default_container, cx);
                workbench.open_view_container_of(view.default_container, view.id, cx);
            }
            Outcome::done()
        });
    }

    /// The side bar, panel and secondary side bar containers with a view, in the order Move View lists them.
    pub(super) fn containers_by_location(&self) -> Vec<(Part, &'static str, String)> {
        let mut containers = Vec::new();
        for part in [Part::SideBar, Part::Panel, Part::AuxiliaryBar] {
            let generated = self.generated_containers_in(part);
            for id in self.containers_in(part).into_iter().filter(|id| !is_generated_container(id) || generated.contains(id)) {
                containers.push((part, id, self.container_title(id)));
            }
        }
        containers
    }

    /// `ViewContainerModel.title`.
    pub(super) fn container_title(&self, id: &str) -> String {
        if let Some(container) = self.tree_views.containers.iter().find(|container| container.id == id) {
            return container.title.clone();
        }
        match id {
            EXPLORER_CONTAINER => crate::nls::localize_in(id, "Explorer").into_owned(),
            SEARCH_CONTAINER => crate::nls::localize_in(id, "Search").into_owned(),
            SCM_CONTAINER => crate::nls::localize_in(id, "Source Control").into_owned(),
            DEBUG_CONTAINER => crate::nls::localize_in(id, "Run and Debug").into_owned(),
            TESTING_CONTAINER => crate::nls::localize_in(id, "Testing").into_owned(),
            _ if is_generated_container(id) => self.generated_container_view(id).map_or_else(String::new, |view| view.name.into()),
            _ => self.panel.views.iter().find(|view| view.id == id).map_or_else(String::new, |view| crate::nls::localize_in(id, view.title).into_owned()),
        }
    }

    /// viewPane.ts `calculateTitle`: a view away from its default container is titled after that container too.
    pub(super) fn moved_view_title(&self, id: &str, title: String) -> String {
        let Some(view) = self.movable_view(id) else {
            return title;
        };
        let current = self.view_container(&view);
        let container_title = self.container_title(view.default_container);
        if current == view.default_container || container_title == self.container_title(current) || title == container_title {
            return title;
        }
        format!("{container_title}: {title}")
    }

    /// MoveViewAction `getView`: the movable views grouped by container, the first one active (upstream selects the
    /// focused one, which a single-select pick does not show).
    fn pick_view_to_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut entries = Vec::new();
        let mut views = Vec::new();
        let when_context = self.view_when_context();
        for (part, container, title) in self.containers_by_location() {
            let shown: Vec<MovableView> = self.views_in(container).into_iter().filter(|view| self.movable_view_shown(view, &when_context)).collect();
            if shown.is_empty() {
                continue;
            }
            let location = match part {
                Part::SideBar => crate::nls::localize_args("vs/workbench/browser/actions/layoutActions#sidebarContainer", "Side Bar / {0}", &[&title]),
                Part::Panel => crate::nls::localize_args("vs/workbench/browser/actions/layoutActions#panelContainer", "Panel / {0}", &[&title]),
                _ => crate::nls::localize_args("vs/workbench/browser/actions/layoutActions#secondarySideBarContainer", "Secondary Side Bar / {0}", &[&title]),
            };
            entries.push(Entry::Separator(Some(location)));
            for view in shown {
                entries.push(Entry::Item(Item { handle: views.len() as i64, label: view.name.into(), ..Item::default() }));
                views.push(view.id);
            }
        }
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(crate::nls::localize_key(Some("vs/workbench/browser/actions/layoutActions#moveFocusedView.selectView"), "Select a View to Move").into_owned());
        input.set_items(entries);
        let picked = self.choose(input, window, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let Some(index) = picked.await.ok().and_then(Result::ok).and_then(|handle| handle.as_u64()) else { return };
            let view = views[index as usize];
            let _ = workbench.update_in(cx, |workbench, window, cx| workbench.move_focused_view(Some(view), window, cx));
        })
        .detach();
    }

    /// `visibleViewDescriptors`: a panel view whose `when` does not hold (Test Results without results) is left out. `when_context` is `view_when_context`, built once by the caller for all its views.
    pub(super) fn movable_view_shown(&self, view: &MovableView, when_context: &ViewWhenContext) -> bool {
        let has_folder = self.folder.as_ref().is_some_and(|tree| !tree.workspace.folders.is_empty());
        // viewContainerModel.ts: a view's hidden state is in the state of the container it is in now.
        let container = pane_container(self.view_container(view)).key();
        match view.id {
            FILE_VIEW => has_folder,
            EMPTY_VIEW => !has_folder,
            OPEN_EDITORS_VIEW | OUTLINE_VIEW | TIMELINE_VIEW => !self.view_hidden(container, view.id),
            SCM_HISTORY_VIEW => self.active_scm_provider().is_some_and(|provider| provider.has_history_provider),
            SCM_REPOSITORIES_VIEW => !self.scm.model.providers.is_empty() && !self.view_hidden(container, view.id),
            VARIABLES_VIEW | WATCH_VIEW | CALL_STACK_VIEW | LOADED_SCRIPTS_VIEW | BREAKPOINTS_VIEW | NOTEBOOK_VARIABLES_VIEW => self.debug_views().iter().any(|(id, _)| *id == view.id),
            id => match (self.panel.views.iter().find(|panel_view| panel_view.view_id == id), self.tree_views.views.iter().find(|tree_view| tree_view.id == id)) {
                (Some(panel_view), _) => (panel_view.visible)(self),
                (None, Some(tree_view)) => tree_view.when.as_ref().is_none_or(|when| when.evaluate(when_context)) && !self.view_hidden(container, id),
                (None, None) => true,
            },
        }
    }

    /// MoveFocusedViewAction: new entries in the locations the view is not alone in, then the other containers.
    fn move_focused_view(&mut self, view: Option<&'static str>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = view else {
            drop(crate::dialog::show_message_box(window, crate::dialog::InTests::Refuse, PromptLevel::Critical, &crate::nls::localize_key(Some("vs/workbench/browser/actions/layoutActions#moveFocusedView.error.noFocusedView"), "There is no view currently focused."), None, &[&crate::menus::mnemonic_menu_label(&crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#okButton"), "&&OK"))], None, cx));
            return;
        };
        let Some(view) = self.movable_view(view) else {
            drop(crate::dialog::show_message_box(window, crate::dialog::InTests::Refuse, PromptLevel::Critical, &crate::nls::localize_key(Some("vs/workbench/browser/actions/layoutActions#moveFocusedView.error.nonMovableView"), "The currently focused view is not movable."), None, &[&crate::menus::mnemonic_menu_label(&crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#okButton"), "&&OK"))], None, cx));
            return;
        };
        let current = self.view_container(&view);
        let destinations = self.move_destinations(&view, current);
        let mut entries = Vec::new();
        for (handle, (separator, label, _)) in destinations.iter().enumerate() {
            if let Some(separator) = separator {
                entries.push(Entry::Separator(Some(separator.to_string())));
            }
            entries.push(Entry::Item(Item { handle: handle as i64, label: label.clone(), ..Item::default() }));
        }
        let destinations: Vec<Destination> = destinations.into_iter().map(|(_, _, destination)| destination).collect();
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(crate::nls::localize_key(Some("vs/workbench/browser/actions/layoutActions#moveFocusedView.selectDestination"), "Select a Destination for the View").into_owned());
        input.title = Some(crate::nls::localize_args("vs/workbench/browser/actions/layoutActions#moveFocusedView.title", "View: Move {0}", &[view.name]));
        input.set_items(entries);
        let picked = self.choose(input, window, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let Some(index) = picked.await.ok().and_then(Result::ok).and_then(|handle| handle.as_u64()) else { return };
            let destination = destinations[index as usize];
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                match destination {
                    Destination::NewEntry(part) => _ = workbench.move_view_to_location(view.id, part, cx),
                    Destination::Container(container) => workbench.move_view_to_container(view.id, container, cx),
                }
                // layoutActions.ts: `viewsService.openView(focusedViewId, true)`.
                drop(workbench.execute_command(&format!("{}.focus", view.id), Vec::new(), window, cx));
            });
        })
        .detach();
    }

    /// The picks of MoveFocusedViewAction with the separator before each: "New Panel Entry" unless the view is alone
    /// in the panel (likewise the side bars), then each location's containers but the view's own. Extensions rejects
    /// added views; Testing and the extensions' containers draw only their own (port/notes.md).
    fn move_destinations(&self, view: &MovableView, current: &'static str) -> Vec<(Option<String>, String, Destination)> {
        let solo = self.views_in(current).len() == 1;
        let current_location = self.container_location(current);
        let mut picks = Vec::new();
        for (part, label) in [(Part::Panel, crate::nls::localize_key(Some("vs/workbench/browser/actions/layoutActions#moveFocusedView.newContainerInPanel"), "New Panel Entry")), (Part::SideBar, crate::nls::localize_key(Some("vs/workbench/browser/actions/layoutActions#moveFocusedView.newContainerInSidebar"), "New Side Bar Entry")), (Part::AuxiliaryBar, crate::nls::localize_key(Some("vs/workbench/browser/actions/layoutActions#moveFocusedView.newContainerInSidePanel"), "New Secondary Side Bar Entry"))] {
            // The secondary side bar is the chat's alone while it is pinned there (`exclusiveAtLocation`).
            if !(solo && current_location == part || part == Part::AuxiliaryBar && self.knox.pinned) {
                picks.push((None, label.into_owned(), Destination::NewEntry(part)));
            }
        }
        let containers = self.containers_by_location();
        for (part, separator) in [(Part::SideBar, crate::nls::localize_key(Some("vs/workbench/browser/actions/layoutActions#sidebar"), "Side Bar")), (Part::Panel, crate::nls::localize_key(Some("vs/workbench/browser/actions/layoutActions#panel"), "Panel")), (Part::AuxiliaryBar, crate::nls::localize_key(Some("vs/workbench/browser/actions/layoutActions#secondarySideBar"), "Secondary Side Bar"))] {
            let mut separator = Some(separator.into_owned());
            for (_, id, title) in containers.iter().filter(|(location, id, _)| *location == part && *id != current) {
                let draws_only_own_views = *id == TESTING_CONTAINER || self.tree_views.containers.iter().any(|container| container.id == *id);
                let accepts = !draws_only_own_views || *id == view.default_container;
                if accepts {
                    picks.push((separator.take(), title.clone(), Destination::Container(id)));
                }
            }
        }
        picks
    }
}

/// The `containerIcon` of a panel container's view.
fn panel_view_icon(container: &str) -> &'static str {
    match container {
        super::problems_view::MARKERS_CONTAINER_ID => "warning",
        super::output_view::OUTPUT_VIEW_ID => "output",
        super::terminal_view::TERMINAL_VIEW_ID => "terminal",
        super::debug_console::DEBUG_PANEL_ID => "debug-console",
        super::comments_view::COMMENTS_VIEW_ID => "comment-discussion",
        super::testing_view::TEST_RESULTS_VIEW_ID => "checklist",
        super::refactor_preview::REFACTOR_PREVIEW_ID => "lightbulb",
        super::knox::KNOX_CONTAINER => "comment-discussion-sparkle",
        _ => "window",
    }
}

/// The pane container drawing a side bar container.
pub(super) fn pane_container(container: &'static str) -> PaneContainer {
    match container {
        EXPLORER_CONTAINER => PaneContainer::Explorer,
        SCM_CONTAINER => PaneContainer::Scm,
        SEARCH_CONTAINER => PaneContainer::Search,
        DEBUG_CONTAINER => PaneContainer::Debug,
        super::extensions_view::VIEWLET_ID => PaneContainer::Extensions,
        other if other.starts_with("workbench.view.extension.") => PaneContainer::Contributed(other),
        other => PaneContainer::Generated(other),
    }
}

pub(super) fn side_bar_view_of(container: &'static str) -> SideBarView {
    match container {
        EXPLORER_CONTAINER => SideBarView::Explorer,
        SEARCH_CONTAINER => SideBarView::Search,
        SCM_CONTAINER => SideBarView::Scm,
        DEBUG_CONTAINER => SideBarView::Debug,
        TESTING_CONTAINER => SideBarView::Testing,
        super::extensions_view::VIEWLET_ID => SideBarView::Extensions,
        other => match pane_container(other) {
            PaneContainer::Contributed(id) => SideBarView::Contributed(id),
            _ => SideBarView::Generated(other),
        },
    }
}
