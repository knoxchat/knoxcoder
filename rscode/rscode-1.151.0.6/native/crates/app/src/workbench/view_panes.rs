//! The views of the Explorer and Source Control containers as collapsible panes (paneview.ts `PaneView`,
//! viewPaneContainer.ts `ViewPaneContainer`, viewContainerModel.ts state): headers that expand and collapse with the
//! mouse and keys, sashes between them, headers dragged onto another pane to reorder, a single view merged into the
//! container (`mergeViewWithContainerWhenSingleView`), and the state in the container's `storageId`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, AppContext, Bounds, Context, Div, DragMoveEvent, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, Rgba,
    Stateful, StatefulInteractiveElement, Styled, Task, Window, canvas, div, prelude::FluentBuilder, px, svg,
};
use serde_json::{Value, json};

use super::Workbench;
use super::extensions_view::VIEWLET_ID as EXTENSIONS_CONTAINER;
use super::debug_view::{BREAKPOINTS_VIEW, CALL_STACK_VIEW, DEBUG_CONTAINER, LOADED_SCRIPTS_VIEW, VARIABLES_VIEW, WATCH_VIEW};
use super::notebook_variables::NOTEBOOK_VARIABLES_VIEW;
use super::testing_view::TESTING_VIEW;
use super::view_locations::{EXPLORER_CONTAINER, SCM_CONTAINER, SEARCH_CONTAINER, SEARCH_VIEW, TESTING_CONTAINER};
use super::view_visibility::container_storage_id;
use crate::split_view::{SashState, SplitView, View};

/// `--vscode-workbench-paneHeaderHeight` of the modern layout.
pub const HEADER_SIZE: f32 = 28.;
/// paneview.ts: a vertical pane's default `minimumBodySize`.
pub(super) const MINIMUM_BODY_SIZE: f32 = 120.;
/// viewPaneContainer.ts `layout`: the modern layout's gap below the last pane of a panel, `FLOATING_PANEL_MARGIN`
/// and the part's 1px border; compact density has no margin.
const BOTTOM_GAP: f32 = 5.;
const COMPACT_BOTTOM_GAP: f32 = 1.;
pub const FILE_VIEW: &str = "workbench.explorer.fileView";
pub const EMPTY_VIEW: &str = "workbench.explorer.emptyView";
pub(super) const OUTLINE_VIEW: &str = "outline";
pub(super) const TIMELINE_VIEW: &str = "timeline";
pub(super) const OPEN_EDITORS_VIEW: &str = "workbench.explorer.openEditorsView";
/// scm.contribution.ts `REPOSITORIES_VIEW_PANE_ID`, `VIEW_PANE_ID` and `HISTORY_VIEW_PANE_ID`.
pub(super) const SCM_REPOSITORIES_VIEW: &str = "workbench.scm.repositories";
pub(super) const SCM_CHANGES_VIEW: &str = "workbench.scm";
pub(super) const SCM_HISTORY_VIEW: &str = "workbench.scm.history";

/// A view container drawn as a `ViewPaneContainer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PaneContainer {
    Explorer,
    Scm,
    Search,
    Debug,
    /// extensionsViewlet.ts `ExtensionsViewPaneContainer`: the panes under its search box.
    Extensions,
    /// A container generated for moved views (view_locations.rs), by its id.
    Generated(&'static str),
    /// Testing or an extension's `viewsContainers.activitybar` container, by its `workbench.view.extension.<key>` id.
    Contributed(&'static str),
}

impl PaneContainer {
    /// The view container key of `contributes.views` and view_visibility.rs.
    pub(super) fn key(self) -> &'static str {
        match self {
            PaneContainer::Explorer => "explorer",
            PaneContainer::Scm => "scm",
            PaneContainer::Search => "search",
            PaneContainer::Debug => "debug",
            PaneContainer::Extensions => EXTENSIONS_CONTAINER,
            PaneContainer::Generated(id) => id,
            PaneContainer::Contributed(id) => id.strip_prefix("workbench.view.extension.").expect("an extension container id"),
        }
    }

    pub(super) fn container_id(self) -> &'static str {
        match self {
            PaneContainer::Explorer => EXPLORER_CONTAINER,
            PaneContainer::Scm => SCM_CONTAINER,
            PaneContainer::Search => SEARCH_CONTAINER,
            PaneContainer::Debug => DEBUG_CONTAINER,
            PaneContainer::Extensions => EXTENSIONS_CONTAINER,
            PaneContainer::Generated(id) | PaneContainer::Contributed(id) => id,
        }
    }
}

/// The panes of a `PaneView` in a split view: a collapsed pane is its header, an expanded one at least the header
/// and `MINIMUM_BODY_SIZE`.
pub struct PaneView {
    ids: Vec<&'static str>,
    expanded: Vec<bool>,
    /// `Pane.expandedSize`: the size an expanded pane last laid out at, which it comes back at.
    expanded_sizes: Vec<Option<f32>>,
    /// `minimumBodySize` and `maximumBodySize` per pane.
    body_limits: Vec<(f32, f32)>,
    split: SplitView,
    /// `Orientation.HORIZONTAL`: the panes side by side, sized by width.
    horizontal: bool,
}

/// The descriptors' `weight`, 20 where they set none.
fn view_weight(id: &str) -> f32 {
    match id {
        // extensionsViewlet.ts `registerViews`.
        "workbench.views.extensions.installed" => 100.,
        "workbench.views.extensions.popular" => 60.,
        VARIABLES_VIEW | SCM_CHANGES_VIEW | SCM_HISTORY_VIEW | "extensions.recommendedList" => 40.,
        TESTING_VIEW | super::testing_coverage_view::TEST_COVERAGE_VIEW => 80.,
        OUTLINE_VIEW | TIMELINE_VIEW | CALL_STACK_VIEW => 30.,
        WATCH_VIEW => 10.,
        LOADED_SCRIPTS_VIEW | NOTEBOOK_VARIABLES_VIEW => 5.,
        _ => 20.,
    }
}

/// paneview.ts `minimumBodySize` (200 side by side, 120 stacked) and `maximumBodySize`.
fn default_body_limits(horizontal: bool) -> (f32, f32) {
    (if horizontal { 200. } else { MINIMUM_BODY_SIZE }, f32::INFINITY)
}

/// paneview.ts `minimumSize` and `maximumSize`: the header and, while expanded, the body's limits.
fn size_limits(expanded: bool, (minimum, maximum): (f32, f32)) -> (f32, f32) {
    match expanded {
        true => (HEADER_SIZE + minimum, HEADER_SIZE + maximum),
        false => (HEADER_SIZE, HEADER_SIZE),
    }
}

impl PaneView {
    /// `addPanes` at their minimum sizes, the first layout, then `restoreViewSizes` (`restore_sizes`). The pane view's
    /// height and its bottom gap are the container's.
    pub fn new(height: f32, bottom_gap: f32, panes: &[(&'static str, bool, Option<f32>)], horizontal: bool) -> Self {
        let views = panes.iter().map(|&(_, expanded, _)| {
            let (minimum, maximum) = size_limits(expanded, default_body_limits(horizontal));
            View::new(minimum, minimum, maximum)
        });
        let mut split = SplitView::new(height, views.collect());
        split.layout(height);
        let mut pane_view = PaneView {
            ids: panes.iter().map(|&(id, _, _)| id).collect(),
            expanded: panes.iter().map(|&(_, expanded, _)| expanded).collect(),
            expanded_sizes: vec![None; panes.len()],
            body_limits: vec![default_body_limits(horizontal); panes.len()],
            split,
            horizontal,
        };
        let sizes: Vec<_> = panes.iter().map(|&(_, _, size)| size).collect();
        pane_view.restore_sizes(height + bottom_gap, &sizes);
        pane_view
    }

    /// viewPaneContainer.ts `restoreViewSizes`: each pane at its stored size, else its weight's share
    /// (`computeInitialSizes`) of the container's height.
    pub fn restore_sizes(&mut self, container_height: f32, stored: &[Option<f32>]) {
        let total_weight: f32 = self.ids.iter().map(|&id| view_weight(id)).sum();
        for (index, &id) in self.ids.iter().enumerate() {
            self.split.resize_view(index, stored[index].unwrap_or(container_height * view_weight(id) / total_weight));
        }
        self.remember_expanded_sizes();
    }

    pub fn ids(&self) -> &[&'static str] {
        &self.ids
    }

    pub fn is_horizontal(&self) -> bool {
        self.horizontal
    }

    pub fn is_expanded(&self, index: usize) -> bool {
        self.expanded[index]
    }

    pub fn sizes(&self) -> Vec<f32> {
        self.split.sizes()
    }

    pub fn height(&self) -> f32 {
        self.split.size()
    }

    pub fn layout(&mut self, height: f32) {
        if height != self.split.size() {
            self.split.layout(height);
            self.remember_expanded_sizes();
        }
    }

    /// `Pane.setExpanded` and the split view's `onViewChange`: new bounds, then the expanded size or the current
    /// one clamped to them. Returns whether the state changed.
    pub fn set_expanded(&mut self, index: usize, expanded: bool) -> bool {
        if self.expanded[index] == expanded {
            return false;
        }
        self.expanded[index] = expanded;
        let (minimum, maximum) = size_limits(expanded, self.body_limits[index]);
        self.split.set_limits(index, minimum, maximum);
        let current = self.split.sizes()[index];
        let size = if expanded { self.expanded_sizes[index].unwrap_or(current) } else { current };
        self.split.resize_view(index, size);
        self.remember_expanded_sizes();
        true
    }

    /// `movePane`: the pane keeps its size at its new index.
    pub fn move_pane(&mut self, from: usize, to: usize) {
        let id = self.ids.remove(from);
        self.ids.insert(to, id);
        let expanded = self.expanded.remove(from);
        self.expanded.insert(to, expanded);
        let size = self.expanded_sizes.remove(from);
        self.expanded_sizes.insert(to, size);
        let limits = self.body_limits.remove(from);
        self.body_limits.insert(to, limits);
        self.split.move_view(from, to);
    }

    /// The `minimumBodySize` and `maximumBodySize` setters: `onDidChange`, then the split view's `onViewChange`
    /// clamps the pane's size to its new bounds.
    pub fn set_body_limits(&mut self, index: usize, minimum: f32, maximum: f32) {
        if self.body_limits[index] == (minimum, maximum) {
            return;
        }
        self.body_limits[index] = (minimum, maximum);
        let (pane_minimum, pane_maximum) = size_limits(self.expanded[index], (minimum, maximum));
        self.split.set_limits(index, pane_minimum, pane_maximum);
        self.split.resize_view(index, self.split.sizes()[index]);
        self.remember_expanded_sizes();
    }

    pub fn sash_states(&self) -> Vec<SashState> {
        self.split.sash_states()
    }

    pub fn start_sash_drag(&mut self, index: usize, position: f32, alt: bool) {
        self.split.start_sash_drag(index, position, alt);
    }

    pub fn drag_sash(&mut self, position: f32, alt: bool) {
        self.split.drag_sash(position, alt);
        self.remember_expanded_sizes();
    }

    pub fn end_sash_drag(&mut self) {
        self.split.end_sash_drag();
    }

    pub fn dragged_sash(&self) -> Option<usize> {
        self.split.dragged_sash()
    }

    fn remember_expanded_sizes(&mut self) {
        let sizes = self.split.sizes();
        for (index, size) in sizes.into_iter().enumerate() {
            if self.expanded[index] {
                self.expanded_sizes[index] = Some(size);
            }
        }
    }
}

/// `ViewPaneDropOverlay.positionOverlay`: dropping on a pane's lower half puts the dragged pane after it.
fn drop_index(from: usize, to: usize, below: bool, count: usize) -> Option<usize> {
    let to = match below {
        true if from > to => to + 1,
        false if from < to => to - 1,
        _ => to,
    };
    (to < count && to != from).then_some(to)
}

#[derive(Default)]
pub(super) struct ContainerPanes {
    pub(super) view: Option<PaneView>,
    focus: HashMap<&'static str, FocusHandle>,
    /// Sizes stored after a sash drag (`setSizes`); panes without one take an equal share when laid out.
    stored_sizes: HashMap<String, f32>,
    hovered_sash: Option<usize>,
    sash_hover: Option<(usize, Task<()>)>,
    /// The pane a header is dragged over, and whether over its lower half.
    pub(super) drop: Option<(&'static str, bool)>,
    /// The header a pointer focused: paneHeaders.css `:focus:not(:focus-visible)` draws no outline until a key.
    pointer_focused: Option<&'static str>,
    /// Each pane's bounds in the last frame.
    bounds: Rc<RefCell<HashMap<&'static str, Bounds<Pixels>>>>,
    /// `.pane:hover`: the pane the pointer last moved over. Only a pointer move changes it: GPUI's `is_hovered` turns
    /// false after a key, a browser's `:hover` does not (the header actions under an open quick pick). Reading the
    /// pointer while drawing would draw the part again on every move over the window.
    hovered: std::cell::Cell<Option<&'static str>>,
}

/// A view's body in the pane view: a header title and its content.
pub(super) struct ViewPane {
    pub id: &'static str,
    pub title: String,
    /// `ViewPane.titleDescription`, after the title.
    pub description: Option<String>,
    /// The `view/title` actions, shown while the expanded pane is hovered (paneview.css).
    pub actions: Option<AnyElement>,
    /// Whether `actions` end with the view's own "..." (its secondary actions), which takes the Views submenu while
    /// the view is merged with its container.
    pub draws_more: bool,
    /// Whether the expanded pane's actions show without a hover: focus in its body (paneview.css `:focus-within`) or
    /// `ViewPaneShowActions.WhenExpanded`.
    pub show_actions: bool,
    pub body: AnyElement,
}

/// The header a pane drag carries, drawn as the drag image (`setDragImage(header)`).
#[derive(Clone)]
pub(super) struct DraggedPane {
    container: PaneContainer,
    pub(super) id: &'static str,
    title: String,
    chevron: String,
    width: f32,
    background: Rgba,
    foreground: Rgba,
}

impl Render for DraggedPane {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(self.width))
            .h(px(HEADER_SIZE))
            .pl(px(4.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .bg(self.background)
            .text_color(self.foreground)
            .child(div().size(px(16.)).mx(px(2.)).flex().items_center().justify_center().child(svg().external_path(self.chevron.clone()).size(px(16.)).text_color(self.foreground)))
            .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child(self.title.clone()))
    }
}

impl Workbench {
    pub(super) fn panes(&self, container: PaneContainer) -> &ContainerPanes {
        match container {
            PaneContainer::Explorer => &self.explorer_panes,
            PaneContainer::Scm => &self.scm_panes,
            other => self.generated_panes.get(other.container_id()).expect("a container is laid out before use"),
        }
    }

    pub(super) fn panes_laid_out(&self, container: PaneContainer) -> bool {
        matches!(container, PaneContainer::Explorer | PaneContainer::Scm) || self.generated_panes.contains_key(container.container_id())
    }

    pub(super) fn panes_mut(&mut self, container: PaneContainer) -> &mut ContainerPanes {
        match container {
            PaneContainer::Explorer => &mut self.explorer_panes,
            PaneContainer::Scm => &mut self.scm_panes,
            other => self.generated_panes.entry(other.container_id()).or_default(),
        }
    }

    /// viewPaneContainer.ts `layout`: only a panel keeps a gap below its last pane; side bars use their full height.
    fn pane_view_bottom_gap(&self, container: PaneContainer) -> f32 {
        match self.container_location(container.container_id()) {
            super::layout::Part::Panel if self.compact_density() => COMPACT_BOTTOM_GAP,
            super::layout::Part::Panel => BOTTOM_GAP,
            _ => 0.,
        }
    }

    /// The containers' pane views at the side bar's height less the card's borders, the composite title and the
    /// compact activity bar.
    pub(super) fn layout_view_panes(&mut self, side_bar_height: f32, cx: &mut Context<Self>) {
        let compact = if self.compact_activity_bar_location().is_some() { 32. } else { 0. };
        let height = side_bar_height - 2. - 32. - compact;
        self.layout_container_panes(height, cx);
    }

    /// The containers' pane views at the pane view's `height`, with the views shown now.
    pub(super) fn layout_container_panes(&mut self, height: f32, cx: &mut Context<Self>) {
        let first = if self.workspace().is_some_and(|workspace| !workspace.folders.is_empty()) { FILE_VIEW } else { EMPTY_VIEW };
        let built_in = [OPEN_EDITORS_VIEW, first, OUTLINE_VIEW, TIMELINE_VIEW].into_iter().filter(|&id| id == FILE_VIEW || !self.view_hidden("explorer", id));
        // viewsExtensionPoint.ts `showCollapsed`: an extension's view in the Explorer or Source Control starts collapsed.
        let explorer: Vec<_> = built_in.map(|id| (id, id != first && id != OPEN_EDITORS_VIEW)).chain(self.shown_tree_views().into_iter().map(|id| (id, true))).collect();
        self.layout_container(PaneContainer::Explorer, height, explorer, cx);
        self.limit_open_editors_pane();
        if let Some(container) = self.side_bar_container().filter(|container| matches!(super::view_locations::pane_container(container), PaneContainer::Generated(_))) {
            // A panel container moved to the side bar draws its own views as the views moved into it.
            let when_context = self.view_when_context();
            let own = self.views_in(container).into_iter().filter(|view| view.default_container == container && self.movable_view_shown(view, &when_context)).map(|view| (view.id, false)).collect();
            self.layout_container(PaneContainer::Generated(container), height, own, cx);
        }
        let mut scm = Vec::new();
        // scm.contribution.ts: Repositories shows while `scm.providerCount` is not 0.
        if !self.scm.model.providers.is_empty() && !self.view_hidden("scm", SCM_REPOSITORIES_VIEW) {
            scm.push((SCM_REPOSITORIES_VIEW, false));
        }
        if !self.view_hidden("scm", SCM_CHANGES_VIEW) {
            scm.push((SCM_CHANGES_VIEW, false));
        }
        // scm.contribution.ts: Graph shows while `scm.historyProviderCount` is not 0; the port draws the active repository's.
        if self.active_scm_provider().is_some_and(|provider| provider.has_history_provider) && !self.view_hidden("scm", SCM_HISTORY_VIEW) {
            scm.push((SCM_HISTORY_VIEW, false));
        }
        scm.extend(self.shown_views_of("scm").into_iter().map(|id| (id, true)));
        self.layout_container(PaneContainer::Scm, height, scm, cx);
        self.limit_scm_repositories_pane();
        self.layout_container(PaneContainer::Search, height, vec![(SEARCH_VIEW, false)], cx);
        let mut debug = self.debug_views();
        debug.extend(self.shown_views_of("debug").into_iter().map(|id| (id, true)));
        let created = self.layout_container(PaneContainer::Debug, height, debug, cx);
        self.limit_breakpoints_pane();
        // breakpointsView.ts `layoutBody` sets the pane's limits in the first layout, before `restoreViewSizes`.
        if created {
            let bottom_gap = self.pane_view_bottom_gap(PaneContainer::Debug);
            let panes = self.panes_mut(PaneContainer::Debug);
            let view = panes.view.as_mut().expect("created above");
            let stored: Vec<_> = view.ids().iter().map(|&id| panes.stored_sizes.get(id).copied()).collect();
            view.restore_sizes(height + bottom_gap, &stored);
        }
        self.layout_extensions_panes(height, cx);
        // testing.contribution.ts: the Test Explorer's `when` is `testing.providerCount > 0`.
        let mut testing = if self.testing.controllers.is_empty() { Vec::new() } else { vec![(TESTING_VIEW, false)] };
        // The Test Coverage view's `when` is `testing.isTestCoverageOpen`, ordered after the Test Explorer.
        if self.selected_coverage().is_some() {
            testing.push((super::testing_coverage_view::TEST_COVERAGE_VIEW, false));
        }
        testing.extend(self.contributed_panes("test"));
        self.layout_container(PaneContainer::Contributed(TESTING_CONTAINER), height, testing, cx);
        // The contributed containers in the side bar now, not those declared for it: one declared for the panel or the
        // secondary side bar and moved here (`viewContainerLocations`) draws in the side bar too
        // (viewDescriptorService.ts `getViewContainerLocation`).
        let side_bar = self.tree_views.containers.iter().filter(|container| self.container_location(container.id) == super::layout::Part::SideBar);
        let containers: Vec<_> = side_bar.map(|container| (container.id, self.contributed_panes(&container.key))).collect();
        for (container, own) in containers {
            self.layout_container(PaneContainer::Contributed(container), height, own, cx);
        }
    }

    /// The container's own views still in it, then the views moved into it; whether it made a new pane view.
    fn layout_container(&mut self, container: PaneContainer, height: f32, own: Vec<(&'static str, bool)>, cx: &mut Context<Self>) -> bool {
        let id = container.container_id();
        // A container moved to a panel is laid out there (panel.rs `panel_container_content`).
        if self.container_location(id) != super::layout::Part::SideBar {
            return false;
        }
        let mut views: Vec<_> = own.into_iter().filter(|(view, _)| self.stays_in(view, id)).collect();
        views.extend(self.moved_views_in(id));
        self.layout_panes(container, height, views, false, cx)
    }

    /// The shown views moved into the container from their own, each with its descriptor's `collapsed`
    /// (viewContainerModel.ts `add` without a stored state: a workspace that has not seen the move).
    pub(super) fn moved_views_in(&self, container: &str) -> Vec<(&'static str, bool)> {
        let when_context = self.view_when_context();
        let views = self.views_in(container).into_iter().filter(|view| view.default_container != container && self.movable_view_shown(view, &when_context));
        views.map(|view| (view.id, self.view_collapsed_by_default(view.id))).collect()
    }

    /// The view descriptor's `collapsed`: Outline and Timeline (outline.contribution.ts, timeline.contribution.ts) and a
    /// contributed `"visibility": "collapsed"` view.
    pub(super) fn view_collapsed_by_default(&self, id: &str) -> bool {
        [OUTLINE_VIEW, TIMELINE_VIEW].contains(&id) || self.contributed_view_collapsed(id)
    }

    /// The container's views by id with whether each starts collapsed: viewContainerModel.ts order (stored, else
    /// declared) and collapsed state (stored, else the descriptor's `collapsed`); whether it made a new pane view.
    pub(super) fn layout_panes(&mut self, container: PaneContainer, height: f32, mut descriptors: Vec<(&'static str, bool)>, horizontal: bool, cx: &mut Context<Self>) -> bool {
        let panes = self.panes_mut(container);
        for &(id, _) in &descriptors {
            panes.focus.entry(id).or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
        let laid_out = panes.view.as_ref().is_some_and(|view| view.horizontal == horizontal && view.ids().len() == descriptors.len() && descriptors.iter().all(|(id, _)| view.ids().contains(id)));
        if laid_out {
            panes.view.as_mut().expect("checked above").layout(height);
            return false;
        }
        let storage_id = container_storage_id(container.key());
        let workspace_state = self.workspace_storage.lock().unwrap().get(&storage_id).and_then(|raw| serde_json::from_str::<Value>(raw).ok()).unwrap_or_default();
        let global_state = self.views_visibility_state(container.key());
        let order = |id: &str| global_state.iter().find(|view| view["id"] == id).and_then(|view| view["order"].as_f64());
        descriptors.sort_by(|a, b| order(a.0).unwrap_or(f64::MAX).total_cmp(&order(b.0).unwrap_or(f64::MAX)));
        let bottom_gap = self.pane_view_bottom_gap(container);
        let panes = self.panes_mut(container);
        panes.stored_sizes.clear();
        let mut pane_states = Vec::new();
        for (id, collapsed_by_default) in descriptors {
            let state = &workspace_state[id];
            let size = state["size"].as_f64().map(|size| size as f32);
            if let Some(size) = size {
                panes.stored_sizes.insert(id.to_string(), size);
            }
            pane_states.push((id, !state["collapsed"].as_bool().unwrap_or(collapsed_by_default), size));
        }
        panes.view = Some(PaneView::new(height, bottom_gap, &pane_states, horizontal));
        true
    }

    /// viewContainerModel.ts `updateState`: collapsed and size per view in the workspace, order in the profile.
    fn store_panes(&self, container: PaneContainer) {
        let panes = self.panes(container);
        let view = panes.view.as_ref().expect("stored after a layout");
        let mut workspace = serde_json::Map::new();
        // The hidden views keep their entries: `isHidden` is what keeps them out of the pane view.
        let mut global: Vec<Value> = self.views_visibility_state(container.key()).into_iter().filter(|entry| !view.ids().iter().any(|&id| entry["id"] == id)).collect();
        for (index, &id) in view.ids().iter().enumerate() {
            let mut state = json!({ "collapsed": !view.is_expanded(index), "isHidden": false });
            if let Some(size) = panes.stored_sizes.get(id) {
                state["size"] = json!(size);
            }
            workspace.insert(id.to_string(), state);
            global.push(json!({ "id": id, "isHidden": false, "order": index }));
        }
        let storage_id = container_storage_id(container.key());
        self.workspace_storage.lock().unwrap().set(&storage_id, Value::Object(workspace).to_string());
        self.profile_storage.lock().unwrap().set(&format!("{storage_id}.hidden"), Value::Array(global).to_string());
    }

    /// Whether the view's body shows: expanded, or merged into its container as its only view.
    pub(super) fn view_pane_expanded(&self, container: PaneContainer, id: &str) -> bool {
        if !self.panes_laid_out(container) {
            return false;
        }
        let Some(view) = self.panes(container).view.as_ref() else { return false };
        view.ids().iter().position(|&pane| pane == id).is_some_and(|index| view.ids().len() == 1 || view.is_expanded(index))
    }

    /// `viewsService.openView`: expands the view's pane once it is laid out.
    pub(super) fn expand_pane(&mut self, container: PaneContainer, id: &str, cx: &mut Context<Self>) {
        if !self.panes_laid_out(container) {
            return;
        }
        let index = self.panes(container).view.as_ref().and_then(|view| view.ids().iter().position(|&pane| pane == id));
        if let Some(index) = index {
            self.set_pane_expanded(container, index, true, cx);
        }
    }

    pub(super) fn set_pane_expanded(&mut self, container: PaneContainer, index: usize, expanded: bool, cx: &mut Context<Self>) {
        let view = self.panes_mut(container).view.as_mut().expect("panes are laid out before they draw");
        if view.set_expanded(index, expanded) {
            self.store_panes(container);
            self.sync_tree_views(cx);
            cx.notify();
        }
    }

    fn drop_pane(&mut self, container: PaneContainer, dragged: &'static str, target: &'static str, below: bool, cx: &mut Context<Self>) {
        let panes = self.panes_mut(container);
        panes.drop = None;
        let view = panes.view.as_mut().expect("panes are laid out before they draw");
        let (Some(from), Some(to)) = (view.ids().iter().position(|&id| id == dragged), view.ids().iter().position(|&id| id == target)) else { return };
        if let Some(to) = drop_index(from, to, below, view.ids().len()) {
            view.move_pane(from, to);
            self.store_panes(container);
        }
        cx.notify();
    }

    /// viewPaneContainer.ts `onDrop` of another container's view: only views the port can move.
    pub(super) fn can_move_view(&self, view: &str) -> bool {
        self.movable_views().iter().any(|movable| movable.id == view)
    }

    /// `moveViewsToContainer` at the drop position: the moved view takes the target's place in the stored order,
    /// before it or after it by the half it was dropped on.
    pub(super) fn drop_pane_from_container(&mut self, dragged: &'static str, container: PaneContainer, target: &'static str, below: bool, cx: &mut Context<Self>) {
        self.panes_mut(container).drop = None;
        // A panel container with one view draws it merged, without a pane view.
        let mut ids = self.panes(container).view.as_ref().map_or(vec![target], |view| view.ids().to_vec());
        let index = ids.iter().position(|&id| id == target).expect("the target is a pane") + usize::from(below);
        ids.insert(index, dragged);
        let key = format!("{}.hidden", container_storage_id(container.key()));
        let mut global: Vec<Value> = self.views_visibility_state(container.key()).into_iter().filter(|entry| !ids.iter().any(|&id| entry["id"] == id)).collect();
        global.extend(ids.iter().enumerate().map(|(order, id)| json!({ "id": id, "isHidden": false, "order": order })));
        self.profile_storage.lock().unwrap().set(&key, Value::Array(global).to_string());
        self.move_view_to_container(dragged, container.container_id(), cx);
    }

    /// viewPaneContainer.ts `onDrop` of a `composite` on a pane: the container's views move into `container`, its
    /// first active one (`allViewDescriptors[0]`) beside `target` when it has a pane, the hidden Repositories none.
    pub(super) fn merge_container_into(&mut self, dragged: &'static str, container: PaneContainer, target: Option<(&'static str, bool)>, cx: &mut Context<Self>) {
        if !self.can_merge_container(dragged, container.container_id()) {
            return;
        }
        let views = self.views_in(dragged);
        let when_context = self.view_when_context();
        let active = |view: &super::view_locations::MovableView| match view.id {
            SCM_REPOSITORIES_VIEW => !self.scm.model.providers.is_empty(),
            OPEN_EDITORS_VIEW | OUTLINE_VIEW | TIMELINE_VIEW => true,
            _ => self.movable_view_shown(view, &when_context),
        };
        let anchor = views.iter().find(|view| active(view)).filter(|view| self.movable_view_shown(view, &when_context)).map(|view| view.id);
        for view in &views {
            match target {
                Some((target, below)) if Some(view.id) == anchor => self.drop_pane_from_container(view.id, container, target, below, cx),
                _ => self.move_view_to_container(view.id, container.container_id(), cx),
            }
        }
    }

    /// Whether `dragged`'s views can all move into `container`; the port cannot move the Testing views, and the
    /// Extensions container takes none (`rejectAddedViews`).
    pub(super) fn can_merge_container(&self, dragged: &str, container: &str) -> bool {
        dragged != container && container != EXTENSIONS_CONTAINER && dragged != TESTING_CONTAINER && !self.views_in(dragged).is_empty()
    }

    /// A `ViewPaneContainer` in the side bar, laid out by `layout_view_panes`: the composite title, then the panes
    /// in their stored order; `panes` are the container's own views, a contributed one is a tree view. A single view
    /// merges into the container: no header, its title in the composite title (`getTitle`) beside its actions. The
    /// caller ends it with the pane view's 5px.
    pub(super) fn view_pane_container(&self, container: PaneContainer, title: &str, panes: Vec<ViewPane>, window: &Window, cx: &mut Context<Self>) -> Div {
        let ids = self.panes(container).view.as_ref().expect("panes are laid out before they draw").ids().to_vec();
        let mut ordered = self.ordered_panes(&ids, panes, window, cx);
        let frame = self.side_bar_frame().text_color(self.foreground_or("sideBar.foreground"));
        if let [id] = ids[..] {
            let pane = ordered.remove(0);
            let container_title = crate::nls::localize_in(container.container_id(), title);
            let title = match crate::nls::localize_in(id, &pane.title) {
                _ if id == SCM_CHANGES_VIEW => crate::nls::localize_in(id, "Source Control").into_owned(),
                _ if id == SCM_HISTORY_VIEW => crate::nls::localize_in(id, "Source Control Graph").into_owned(),
                _ if id == SCM_REPOSITORIES_VIEW => crate::nls::localize_in(id, "Source Control Repositories").into_owned(),
                // The reference titles Testing with a single view "Testing" (ui-pair contributed-panes.json).
                _ if container == PaneContainer::Contributed(TESTING_CONTAINER) => container_title.into_owned(),
                pane_title if pane_title.is_empty() => container_title.into_owned(),
                pane_title if pane_title == container_title => pane_title.into_owned(),
                pane_title => format!("{container_title}: {pane_title}"),
            };
            let more = (!pane.draws_more && self.has_view_toggle(container.key())).then(|| self.container_title_more(container, id, cx));
            // paneviewlet.css: a merged view's progress bar sits 2px above its pane, over the title's bottom.
            // explorerView.ts `PRESERVE_MERGED_WORKSPACE_NAME_CASE_CLASS`: the folder's name keeps its case.
            let title = self.side_bar_title_shared(self.view_header_text(&title, id == FILE_VIEW), false).children(self.scoped_progress_bar(id).map(|bar| bar.bottom_0())).when(id == FILE_VIEW, |title| title.child(self.explorer_title_actions(true, cx))).children(pane.actions.map(|actions| self.action_bar(id, false, div().flex().flex_none().child(actions), cx))).children(more);
            let body = div().id(id).relative().flex_1().min_h_0().flex().flex_col().child(pane.body);
            return frame.child(title).child(self.with_pane_drop(body, container, id, false, cx));
        }
        let bar = container.key();
        let title = self.side_bar_title_text(crate::nls::localize_in(container.container_id(), title).into_owned()).child(self.container_title_more(container, bar, cx));
        // viewPaneContainer.ts `showContextMenu` leaves a right click that lands inside a pane to that pane.
        let drawn = ids;
        frame.child(title).child(self.pane_view_element(container, ordered, window, cx)).on_mouse_down(
            MouseButton::Right,
            cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                // Only the panes of this frame: `bounds` keeps the last rectangle of a pane that has since been hidden
                // or moved away, and the empty space it left is space outside every pane.
                if !workbench.panes_laid_out(container) {
                    return;
                }
                let panes = workbench.panes(container).bounds.borrow();
                let in_pane = drawn.iter().any(|id| panes.get(id).is_some_and(|bounds| bounds.contains(&event.position)));
                drop(panes);
                if in_pane {
                    return;
                }
                cx.stop_propagation();
                workbench.show_view_container_context_menu(container, event.position, window, cx);
            }),
        )
    }

    /// The container title's "..." as the one item of the title's action bar `bar`.
    fn container_title_more(&self, container: PaneContainer, bar: &'static str, cx: &mut Context<Self>) -> Div {
        let more = self.view_container_more_actions(container.key(), cx);
        self.action_bar(bar, false, div().flex().flex_none().child(self.action_bar_item(bar, "more", more, cx)), cx)
    }

    /// The panes in the pane view's order: the given ones, the moved views' (`prepare_moved_view_panes`), else a
    /// contributed tree view's.
    pub(super) fn ordered_panes(&self, ids: &[&'static str], mut panes: Vec<ViewPane>, window: &Window, cx: &mut Context<Self>) -> Vec<ViewPane> {
        let mut moved = self.moved_view_panes.borrow_mut();
        let mut ordered = Vec::new();
        for &id in ids {
            ordered.push(match (panes.iter().position(|pane| pane.id == id), moved.iter().position(|pane| pane.id == id)) {
                (Some(position), _) => panes.remove(position),
                (None, Some(position)) => moved.remove(position),
                (None, None) => self.tree_view_pane(id, window, cx),
            });
        }
        ordered
    }

    /// The panes with their headers and the sashes between them.
    pub(super) fn pane_view_element(&self, container: PaneContainer, ordered: Vec<ViewPane>, window: &Window, cx: &mut Context<Self>) -> Div {
        let view = self.panes(container).view.as_ref().expect("panes are laid out before they draw");
        let (ids, sizes, sash_states) = (view.ids().to_vec(), view.sizes(), view.sash_states());
        let expanded: Vec<bool> = (0..ids.len()).map(|index| view.is_expanded(index)).collect();
        let dragging_sash = view.dragged_sash().is_some();
        let horizontal = view.is_horizontal();
        let mut elements = Vec::new();
        for (index, (&id, pane)) in ids.iter().zip(ordered).enumerate() {
            let header = self.pane_header(container, index, id, &pane.title, pane.description, pane.actions.filter(|_| expanded[index]), pane.show_actions, expanded[index], ids.len(), window, cx);
            elements.push(self.pane(container, id, sizes[index], header, expanded[index].then_some(pane.body), horizontal, cx));
        }
        let mut boundary = 0.;
        let mut sashes = Vec::new();
        for (index, state) in sash_states.into_iter().enumerate() {
            boundary += sizes[index];
            sashes.push(self.pane_sash(container, index, state, boundary, horizontal, cx));
        }
        let size = px(sizes.iter().sum());
        div()
            .relative()
            .when(horizontal, |view| view.w(size).h_full().flex_row())
            .when(!horizontal, |view| view.h(size).flex_col())
            .flex_none()
            .flex()
            .children(elements)
            .children(sashes)
            .when(dragging_sash, |view| view.child(self.pane_sash_drag(container, cx)))
    }

    /// `.pane` with its body under the header while expanded, and the drop overlay of a dragged header.
    /// Side by side (`horizontal`), a pane after the first has the section border on its left, and a collapsed one is
    /// its header turned into a column (paneview.css `.pane.horizontal:not(.expanded)`).
    fn pane(&self, container: PaneContainer, id: &'static str, size: f32, header: Div, body: Option<AnyElement>, horizontal: bool, cx: &mut Context<Self>) -> AnyElement {
        let tracked = self.panes(container).bounds.clone();
        let first = self.panes(container).view.as_ref().is_some_and(|view| view.ids().first() == Some(&id));
        let left_border = self.theme.color("panelSection.border").filter(|_| horizontal && !first);
        let collapsed_column = horizontal && body.is_none();
        let pane = div()
            .id(id)
            .relative()
            .when(horizontal, |pane| pane.w(px(size)).h_full())
            .when(!horizontal, |pane| pane.h(px(size)))
            .when_some(left_border, |pane, border| pane.border_l_1().border_color(border))
            .flex_none()
            .flex()
            .when(collapsed_column, |pane| pane.flex_row())
            .when(!collapsed_column, |pane| pane.flex_col())
            .overflow_hidden()
            .child(header)
            .when_some(body, |pane, body| pane.child(div().flex_1().min_h_0().flex().flex_col().child(body)))
            .child(self.pane_hover_probe(container, id, tracked, cx));
        self.with_pane_drop(pane, container, id, horizontal, cx).into_any_element()
    }

    /// `.pane:hover` from a probe over the pane's children that blocks nothing: a child that blocks the mouse (a list's
    /// scrollbar track) keeps the pane hovered, an overlay over the pane (a menu) does not. Its `on_hover` also follows a
    /// layout change under a still pointer (a key that collapses a pane) and holds still while a wheel scrolls, and a
    /// key press leaves the hover as it is, as a browser's `:hover`. The Workbench draws again only when the hovered
    /// pane changes.
    fn pane_hover_probe(&self, container: PaneContainer, id: &'static str, tracked: Rc<RefCell<HashMap<&'static str, Bounds<Pixels>>>>, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("pane-hover")
            .absolute()
            .inset_0()
            .child(canvas(move |bounds, _, _| _ = tracked.borrow_mut().insert(id, bounds), |_, _, _, _| ()).absolute().inset_0())
            .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
            .on_hover(cx.listener(move |workbench, hovered: &bool, _, cx| workbench.set_pane_hover(container, id, *hovered, cx)))
    }

    /// The pointer is over pane `id` or not: the hovered pane of `container` follows, and a change draws again.
    pub(super) fn set_pane_hover(&mut self, container: PaneContainer, id: &'static str, over: bool, cx: &mut Context<Self>) {
        // The last frame's probe can report a container whose last view has moved away since.
        if !self.panes_laid_out(container) {
            return;
        }
        let pane = &self.panes(container).hovered;
        let hovered = if over { Some(id) } else { pane.get().filter(|hovered| *hovered != id) };
        if pane.replace(hovered) != hovered {
            cx.notify();
        }
    }

    /// viewPaneContainer.ts `registerTarget` on a pane's `dropTargetElement` with its `ViewPaneDropOverlay`: a view
    /// header or a container's composite dropped on the first or second half of pane `id` moves there.
    pub(super) fn with_pane_drop(&self, pane: Stateful<Div>, container: PaneContainer, id: &'static str, horizontal: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let drop = self.panes_laid_out(container).then(|| self.panes(container).drop).flatten();
        let drop = drop.filter(|(target, _)| *target == id && cx.has_active_drag()).map(|(_, below)| below);
        let panel = self.container_location(container.container_id()) == super::layout::Part::Panel;
        let overlay = self.color(if panel { "panelSection.dropBackground" } else { "sideBar.dropBackground" });
        let outline = self.theme.color("contrastActiveBorder");
        let below_pointer = move |event_bounds: Bounds<Pixels>, position: gpui::Point<Pixels>| match horizontal {
            true => position.x >= event_bounds.center().x,
            false => position.y >= event_bounds.center().y,
        };
        pane.on_drag_move(cx.listener(move |workbench, event: &DragMoveEvent<DraggedPane>, _, cx| {
            if !event.bounds.contains(&event.event.position) {
                workbench.leave_pane_drop(container, id, cx);
                return;
            }
            let dragged = event.drag(cx);
            let accepts = dragged.container == container || workbench.can_move_view(dragged.id);
            workbench.set_pane_drop(container, (accepts && dragged.id != id).then_some((id, below_pointer(event.bounds, event.event.position))), cx);
        }))
        .on_drag_move(cx.listener(move |workbench, event: &DragMoveEvent<super::panel::DraggedComposite>, _, cx| {
            if !event.bounds.contains(&event.event.position) {
                workbench.leave_pane_drop(container, id, cx);
                return;
            }
            let accepts = workbench.can_merge_container(event.drag(cx).id, container.container_id());
            workbench.set_pane_drop(container, accepts.then_some((id, below_pointer(event.bounds, event.event.position))), cx);
        }))
        .on_drop(cx.listener(move |workbench, dragged: &DraggedPane, _, cx| {
            cx.stop_propagation();
            let below = workbench.panes_mut(container).drop.filter(|(target, _)| *target == id).map(|(_, below)| below);
            match below {
                Some(below) if dragged.container != container => workbench.drop_pane_from_container(dragged.id, container, id, below, cx),
                Some(below) => workbench.drop_pane(container, dragged.id, id, below, cx),
                None => workbench.panes_mut(container).drop = None,
            }
        }))
        .on_drop(cx.listener(move |workbench, dragged: &super::panel::DraggedComposite, _, cx| {
            cx.stop_propagation();
            workbench.panel.drop_target = None;
            let below = workbench.panes_mut(container).drop.filter(|(target, _)| *target == id).map(|(_, below)| below);
            workbench.panes_mut(container).drop = None;
            if let Some(below) = below {
                workbench.merge_container_into(dragged.id, container, Some((id, below)), cx);
            }
        }))
        .children({
            let rect = drop.map(|below| match (horizontal, below) {
                (true, true) => [0.5, 0., 0.5, 1.],
                (true, false) => [0., 0., 0.5, 1.],
                (false, true) => [0., 0.5, 1., 0.5],
                (false, false) => [0., 0., 1., 0.5],
            });
            let fill = div().bg(overlay).when_some(outline, |half, color| half.border_2().border_dashed().border_color(color));
            self.drop_overlay(gpui::ElementId::Name(format!("pane-drop-overlay-{id}").into()), rect, fill)
        })
    }

    /// `onDragLeave` disposes the overlay of pane `id`.
    fn leave_pane_drop(&mut self, container: PaneContainer, id: &'static str, cx: &mut Context<Self>) {
        // A generated container's panes go when it moves away, while its last frame's handlers still run.
        if self.panes_laid_out(container) && self.panes(container).drop.is_some_and(|(target, _)| target == id) {
            self.set_pane_drop(container, None, cx);
        }
    }

    fn set_pane_drop(&mut self, container: PaneContainer, drop: Option<(&'static str, bool)>, cx: &mut Context<Self>) {
        let panes = self.panes_mut(container);
        if panes.drop != drop {
            panes.drop = drop;
            cx.notify();
        }
    }

    pub(super) fn pane_header_focused(&self, id: &'static str, window: &Window) -> bool {
        self.explorer_panes.focus.get(id).is_some_and(|focus| focus.is_focused(window))
    }

    /// The movable view whose pane header has focus (viewPane.ts sets `focusedView` for the whole pane).
    pub(super) fn focused_pane_header(&self, window: &Window) -> Option<&'static str> {
        let containers = [&self.explorer_panes, &self.scm_panes].into_iter().chain(self.generated_panes.values());
        let focused = containers.flat_map(|panes| panes.focus.iter()).find(|(_, focus)| focus.is_focused(window)).map(|(id, _)| *id);
        focused.filter(|id| self.can_move_view(id))
    }

    /// A pane header focused by the keyboard, so it draws its focus outline.
    #[cfg(test)]
    pub(super) fn focus_pane_header(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.explorer_panes.pointer_focused = None;
        window.focus(&self.explorer_panes.focus[id].clone(), cx);
    }

    /// `.pane:hover`. The hover changes only on a mouse move, where a browser drops `:hover` once `.context-view-block`
    /// covers the pointer: the pane counts as not hovered while a context menu is open.
    pub(super) fn pane_hovered(&self, container: PaneContainer, id: &'static str) -> bool {
        self.context_menu.is_none() && self.panes(container).hovered.get() == Some(id)
    }

    /// `.pane-header`: a click, Enter or Space toggles, Left collapses, Right expands, Up and Down move to the
    /// neighbouring header; dragged onto another pane it moves this one.
    fn pane_header(&self, container: PaneContainer, index: usize, id: &'static str, title: &str, description: Option<String>, actions: Option<AnyElement>, show_actions: bool, expanded: bool, count: usize, window: &Window, cx: &mut Context<Self>) -> Div {
        let title = self.moved_view_title(id, crate::nls::localize_in(id, title).into_owned());
        let focus = &self.panes(container).focus[id];
        let focused = focus.is_focused(window);
        // paneview.css: the actions show on `.pane:focus-within` and with `workbench.view.alwaysShowHeaderActions`.
        let show_actions = show_actions
            || focused
            || self.focused_action_bar(window) == Some(id)
            || (id == TIMELINE_VIEW && self.timeline_focus_within(window))
            || (id == OUTLINE_VIEW && self.outline_pane.focus.is_focused(window))
            || (id == super::testing_view::TESTING_VIEW && (self.testing_view.tree_focus.is_focused(window) || self.testing_view.filter.focus.is_focused(window)))
            || self.setting("workbench.view.alwaysShowHeaderActions") == json!(true);
        // paneview.css: the actions are `display: none` until shown, so they take no room from the title.
        let actions = actions.filter(|_| expanded && (show_actions || self.pane_hovered(container, id)));
        let has_actions = actions.is_some();
        let foreground = self.foreground_or("sideBarSectionHeader.foreground");
        // modernUI paneHeaders.css: in the panel the header takes the panel's background and separator colors.
        let in_panel = self.container_location(container.container_id()) == super::layout::Part::Panel;
        // paneHeaders.css: a side bar's headers keep the theme's sideBar.background under a modernSideBar.background.
        let background = self.theme.color(if in_panel { "panel.background" } else { "sideBar.background" }).unwrap_or(gpui::transparent_black().into());
        let horizontal = self.panes(container).view.as_ref().is_some_and(PaneView::is_horizontal);
        // paneview.ts `style`: side by side the border is the pane's left one, not the header's top one.
        let border = match in_panel {
            true => self.theme.color("panelSectionHeader.border").or(self.theme.color("panel.border")),
            false => self.theme.color("sideBarSectionHeader.border"),
        };
        let border = border.or(self.theme.color("surface.border")).filter(|_| index > 0 && !horizontal);
        let column = horizontal && !expanded;
        let chevron = if expanded { "chevron-down" } else { "chevron-right" };
        let dragged = DraggedPane {
            container,
            id,
            title: title.to_string(),
            chevron: self.app_root.join("node_modules/@vscode/codicons/src/icons").join(format!("{chevron}.svg")).to_string_lossy().into_owned(),
            // The side bar part less the card's borders and the header's margins.
            width: self.part_grid.grid.as_ref().map_or(0., |grid| grid.size(super::layout::Part::SideBar)) - 10.,
            background,
            foreground,
        };
        // paneview.css: a strip narrower than the header and its margins shrinks the header, as a flex item.
        div().flex_none().when(column, |header| header.h_full().flex().flex_shrink(1.).min_w_0()).child(
            div()
                .id(("pane-header", index))
                .debug_selector(move || format!("pane-header-{id}"))
                .track_focus(focus)
                .relative()
                .h(px(HEADER_SIZE))
                .when(column, |header| header.h_full().w(px(HEADER_SIZE)).min_w_0().flex_col().pt(px(2.)))
                // paneview.css: .pane-header is cursor: pointer.
                .cursor_pointer()
                .mx(px(4.))
                .pl(px(4.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .bg(background)
                .hover(|header| header.bg(self.color("list.hoverBackground")))
                .text_color(foreground)
                .when_some(border, |header, border| header.child(div().absolute().top_0().left(px(4.)).right(px(4.)).h(px(1.)).bg(border)))
                // paneviewlet.css: the view's progress bar 20px into its pane, over the header's bottom.
                .children(self.scoped_progress_bar(id).map(|bar| bar.bottom_0()))
                .child(self.icon(chevron, 16., 16., foreground).mx(px(2.)).when(column, |chevron| chevron.flex_none().mb(px(2.))))
                // paneviewlet.css `.pane.horizontal:not(.expanded)`: the view's `containerIcon` under the chevron, no title.
                .when(column, |header| header.child(self.icon(self.view_container_icon(id), 16., 16., foreground).flex_none().mt(px(4.)).debug_selector(move || format!("pane-icon-{id}"))))
                // paneviewlet.css: the title ellipsizes to make room for the actions ("Gr..." beside Graph's).
                .when(!column, |header| header.child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child(self.view_header_text(&title, id == FILE_VIEW))))
                // paneviewlet.css `.pane-header .description`: 10px after the title, normal weight, only while expanded.
                .when(id == OPEN_EDITORS_VIEW, |header| header.children(self.open_editors_dirty_badge(cx)))
                .when(id == BREAKPOINTS_VIEW, |header| header.children(self.breakpoints_hint()))
                .children(description.filter(|_| expanded).map(|description| {
                    div().ml(px(10.)).text_size(px(12.)).text_color(self.color("panelTitle.inactiveForeground")).overflow_hidden().whitespace_nowrap().child(description)
                }))
                .when(id == SCM_HISTORY_VIEW, |header| header.children(self.scm_graph_outdated_badge()))
                .children(actions.map(|actions| {
                    let bar = div().flex_none().ml_auto().mr(px(4.)).debug_selector(move || format!("pane-actions-{id}")).child(actions);
                    self.action_bar(id, false, bar, cx)
                }))
                // extensionsViews.ts `renderHeader`: the count badge after the actions, at the right end.
                .when(container == PaneContainer::Extensions, |header| header.children(self.extensions_view_badge(id).map(|badge| badge.when(!has_actions, |badge| badge.ml_auto()))))
                .when(id == FILE_VIEW, |header| header.child(self.explorer_title_actions(self.explorer_title_actions_shown(window) || self.pane_hovered(container, id), cx)))
                .when(focused && self.panes(container).pointer_focused != Some(id), |header| header.child(div().absolute().inset(px(1.)).rounded(px(3.)).border_1().border_color(self.color("focusBorder"))))
                .on_click(cx.listener(move |workbench, event: &gpui::ClickEvent, window, cx| {
                    let panes = workbench.panes_mut(container);
                    panes.pointer_focused = (!event.is_keyboard()).then_some(id);
                    let focus = panes.focus[id].clone();
                    window.focus(&focus, cx);
                    workbench.set_pane_expanded(container, index, !expanded, cx);
                }))
                .on_key_down(cx.listener(move |workbench, event: &KeyDownEvent, window, cx| {
                    if workbench.panes_mut(container).pointer_focused.take().is_some() {
                        cx.notify();
                    }
                    // Keys bubbling up from the header's toolbar.
                    if !workbench.panes(container).focus[id].is_focused(window) {
                        return;
                    }
                    let neighbour = match event.keystroke.key.as_str() {
                        // Enter and Space reach `on_click`: gpui clicks a focused element on its activation keys.
                        "left" => return workbench.set_pane_expanded(container, index, false, cx),
                        "right" => return workbench.set_pane_expanded(container, index, true, cx),
                        "up" if index > 0 => index - 1,
                        "down" if index + 1 < count => index + 1,
                        _ => return,
                    };
                    let panes = workbench.panes(container);
                    let ids = panes.view.as_ref().expect("panes are laid out before they draw").ids();
                    let focus = panes.focus.get(ids[neighbour]).cloned();
                    if let Some(focus) = focus {
                        window.focus(&focus, cx);
                        cx.notify();
                    }
                }))
                .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
                // viewPaneContainer.ts `onDidAddViewDescriptors`: a `contextmenu` on the header stops there and opens
                // the pane's own menu.
                .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    workbench.show_view_title_context_menu(container, id, event.position, window, cx);
                })),
        )
    }

    /// The `.monaco-sash` between two panes (sash.css): 4px centered on the boundary, vertical side by side.
    fn pane_sash(&self, container: PaneContainer, index: usize, state: SashState, boundary: f32, horizontal: bool, cx: &mut Context<Self>) -> AnyElement {
        if state == SashState::Disabled {
            return div().into_any_element();
        }
        let panes = self.panes(container);
        let dragged = panes.view.as_ref().and_then(PaneView::dragged_sash);
        let active = panes.hovered_sash == Some(index) || dragged == Some(index);
        let cursor = match (state, horizontal) {
            (SashState::AtMinimum, false) => gpui::CursorStyle::ResizeDown,
            (SashState::AtMaximum, false) => gpui::CursorStyle::ResizeUp,
            (_, false) => gpui::CursorStyle::ResizeRow,
            (SashState::AtMinimum, true) => gpui::CursorStyle::ResizeRight,
            (SashState::AtMaximum, true) => gpui::CursorStyle::ResizeLeft,
            (_, true) => gpui::CursorStyle::ResizeColumn,
        };
        div()
            .id(("pane-sash", index))
            .absolute()
            .when(horizontal, |sash| sash.top_0().bottom_0().left(px(boundary - 2.)).w(px(4.)))
            .when(!horizontal, |sash| sash.left_0().right_0().top(px(boundary - 2.)).h(px(4.)))
            .cursor(cursor)
            .children(self.sash_highlight(("pane-sash", index), active, div().absolute().inset_0()))
            .on_hover(cx.listener(move |workbench, hovered: &bool, window, cx| {
                let delay = workbench.sash_hover_delay();
                let panes = workbench.panes_mut(container);
                if !*hovered {
                    if panes.hovered_sash == Some(index) {
                        panes.hovered_sash = None;
                    }
                    if panes.sash_hover.as_ref().is_some_and(|(pending, _)| *pending == index) {
                        panes.sash_hover = None;
                    }
                    cx.notify();
                    return;
                }
                panes.hovered_sash = None;
                panes.sash_hover = Some((index, cx.spawn_in(window, async move |workbench, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = workbench.update(cx, |workbench, cx| {
                        workbench.panes_mut(container).hovered_sash = Some(index);
                        cx.notify();
                    });
                })));
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |workbench, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let view = workbench.panes_mut(container).view.as_mut().expect("sashes are drawn with the panes");
                    let position = if horizontal { event.position.x } else { event.position.y };
                    view.start_sash_drag(index, f32::from(position), event.modifiers.alt);
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// Follows the pointer anywhere in the window while a pane sash drags; the sizes are stored when it ends.
    fn pane_sash_drag(&self, container: PaneContainer, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let workbench = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let moved = workbench.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, _, _, cx| {
                    moved.update(cx, |workbench, cx| {
                        let view = workbench.panes_mut(container).view.as_mut().expect("a sash drags in the panes");
                        let position = if view.is_horizontal() { event.position.x } else { event.position.y };
                        view.drag_sash(f32::from(position), event.modifiers.alt);
                        cx.notify();
                    });
                });
                let released = workbench.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                    released.update(cx, |workbench, cx| {
                        let panes = workbench.panes_mut(container);
                        let view = panes.view.as_mut().expect("a sash drags in the panes");
                        view.end_sash_drag();
                        let sizes: Vec<(String, f32)> = view.ids().iter().map(|id| id.to_string()).zip(view.sizes()).collect();
                        panes.stored_sizes = sizes.into_iter().collect();
                        workbench.store_panes(container);
                        cx.notify();
                    });
                });
            },
        )
        .size_0()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPLORER: [(&str, bool, Option<f32>); 3] = [(FILE_VIEW, true, None), (OUTLINE_VIEW, false, None), (TIMELINE_VIEW, false, None)];

    #[test]
    fn body_limits_clamp_the_pane_and_the_others_take_the_change() {
        let mut view = PaneView::new(600., BOTTOM_GAP, &[(OPEN_EDITORS_VIEW, true, None), (FILE_VIEW, true, None)], false);
        view.set_body_limits(0, 44., 66.);
        assert_eq!(view.sizes(), [HEADER_SIZE + 66., 600. - HEADER_SIZE - 66.]);
        view.set_body_limits(0, 0., 0.);
        assert_eq!(view.sizes(), [HEADER_SIZE, 600. - HEADER_SIZE]);
        view.set_expanded(0, false);
        view.set_expanded(0, true);
        assert_eq!(view.sizes(), [HEADER_SIZE, 600. - HEADER_SIZE]);
    }

    #[test]
    fn collapsed_panes_are_their_headers_and_the_folder_takes_the_rest() {
        let view = PaneView::new(662., BOTTOM_GAP, &EXPLORER, false);
        assert_eq!(view.sizes(), vec![606., 28., 28.]);
    }

    #[test]
    fn expanding_outline_and_timeline_gives_each_its_header_and_minimum_body_as_the_reference_does() {
        let mut view = PaneView::new(662., BOTTOM_GAP, &EXPLORER, false);
        assert!(view.set_expanded(1, true));
        assert!(view.set_expanded(2, true));
        assert_eq!(view.sizes(), vec![366., 148., 148.]);
        assert!(!view.set_expanded(2, true));
    }

    #[test]
    fn a_collapsed_pane_comes_back_at_its_expanded_size() {
        let mut view = PaneView::new(662., BOTTOM_GAP, &EXPLORER, false);
        view.set_expanded(1, true);
        view.start_sash_drag(0, 486., false);
        view.drag_sash(406., false);
        view.end_sash_drag();
        assert_eq!(view.sizes(), vec![406., 228., 28.]);
        view.set_expanded(1, false);
        assert_eq!(view.sizes().iter().sum::<f32>(), 662.);
        assert_eq!(view.sizes()[1], 28.);
        view.set_expanded(1, true);
        assert_eq!(view.sizes()[1], 228.);
    }

    #[test]
    fn stored_sizes_restore_and_moved_panes_keep_their_sizes() {
        let mut view = PaneView::new(662., BOTTOM_GAP, &[(FILE_VIEW, true, Some(300.)), (OUTLINE_VIEW, true, Some(334.)), (TIMELINE_VIEW, false, Some(28.))], false);
        assert_eq!(view.sizes(), vec![300., 334., 28.]);
        view.move_pane(2, 0);
        assert_eq!(view.ids(), [TIMELINE_VIEW, FILE_VIEW, OUTLINE_VIEW]);
        assert_eq!(view.sizes(), vec![28., 300., 334.]);
        assert!(!view.is_expanded(0));
    }

    // The reference's Graph header sits 3px above the middle: the share counts the container's 5px bottom gap.
    #[test]
    fn equal_shares_are_of_the_container_with_its_bottom_gap() {
        let view = PaneView::new(662., BOTTOM_GAP, &[(SCM_CHANGES_VIEW, true, None), (SCM_HISTORY_VIEW, true, None)], false);
        assert_eq!(view.sizes(), vec![328., 334.]);
    }

    // The reference's stopped debug-node fixture: three breakpoint rows, Loaded Scripts collapsed.
    #[test]
    fn the_breakpoints_limit_before_the_weights_leaves_variables_the_larger_share() {
        let panes = [(VARIABLES_VIEW, true, None), (WATCH_VIEW, true, None), (CALL_STACK_VIEW, true, None), (LOADED_SCRIPTS_VIEW, false, None), (super::super::debug_view::BREAKPOINTS_VIEW, true, None)];
        let mut view = PaneView::new(662., BOTTOM_GAP, &panes, false);
        view.set_body_limits(4, 66., 66.);
        view.restore_sizes(662. + BOTTOM_GAP, &[None; 5]);
        assert_eq!(view.sizes(), vec![201., 148., 191., 28., 94.]);
    }

    #[test]
    fn a_drop_on_the_lower_half_puts_the_pane_after_the_target() {
        assert_eq!(drop_index(2, 0, true, 3), Some(1));
        assert_eq!(drop_index(2, 0, false, 3), Some(0));
        assert_eq!(drop_index(0, 2, true, 3), Some(2));
        assert_eq!(drop_index(0, 2, false, 3), Some(1));
        assert_eq!(drop_index(0, 1, false, 3), None);
        assert_eq!(drop_index(1, 0, true, 3), None);
    }
}
