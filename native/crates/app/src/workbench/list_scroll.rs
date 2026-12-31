//! The scrolling of the workbench lists (listView.ts over scrollableElement.ts): the wheel with
//! `workbench.list.mouseWheelScrollSensitivity`, `fastScrollSensitivity` and `smoothScrolling`, the scrollbars
//! that fade in on hover and scroll (with `workbench.list.scrollByPage` track presses), the top shadow, the
//! `list.scroll*` commands and the `listScrollAtBoundary` context key. The Explorer, the Search results and the
//! Keyboard Shortcuts table each keep their GPUI scroll state; this file drives it. A notebook editor's cell list
//! keeps its own scroll top (notebook_editor.rs).

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{
    App, Axis, Bounds, Context, DispatchPhase, EntityId, Hitbox, HitboxBehavior, IntoElement, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, Rgba, ScrollDelta, ScrollHandle, ScrollEvent, Styled, Task, Window, canvas, div, fill, point, prelude::*, px, size,
};
use serde_json::json;

use super::Workbench;
use super::editor_view::Scrollbars;
use crate::commands::Outcome;
use crate::editor::Scrollbar;
use crate::list_tree::{SMOOTH_SCROLL_DURATION, paged_scroll_position, smooth_scroll_position, wheel_scroll_delta};

#[cfg(test)]
mod tests;

/// listView.ts and the DomScrollableElements leave `verticalScrollbarSize` and `horizontalScrollbarSize` at
/// scrollableElement.ts's global default, which modernUI.contribution.ts sets to `MODERN_UI_SCROLLBAR_SIZE`.
pub(super) const SCROLLBAR_SIZE: f32 = 8.;
/// roundedCorners.css: cornerRadius.small on every `.scrollbar > .slider` under Modern UI.
pub(super) const SLIDER_RADIUS: f32 = 4.;
/// scrollableElement.ts `HIDE_TIMEOUT`.
const HIDE_TIMEOUT: Duration = Duration::from_millis(500);
/// listCommands.ts `list.scrollUp` and the others move by 10px.
const SCROLL_STEP: f32 = 10.;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ListId {
    Explorer,
    /// The Outline view's tree, a notebook's outline included.
    Outline,
    Search,
    KeybindingsTable,
    /// The settings editor's `.settings-tree-container`.
    SettingsTree,
    /// An editor group's tab bar (multiEditorTabsControl.ts `tabsScrollbar`); `upper` is the sticky tabs' own bar.
    EditorTabs { group: u32, upper: bool },
    /// The cell list of the notebook editor of this tab model id.
    Notebook(u32),
    /// The comments of a floating comment thread widget (commentThreadBody.ts `_commentsScrollable`, a DomScrollableElement).
    CommentThread { controller: u64, thread: u64 },
    /// The marker navigation widget's message (gotoErrorWidget.ts `MessageWidget._scrollable`).
    MarkerMessage,
    /// The parameter hints widget's signature and docs (parameterHintsWidget.ts `DomScrollableElement`).
    ParameterHints,
    /// The quick input's list (quickInputList.ts).
    QuickInput,
    /// The suggest widget's list (suggestWidget.ts `this._list`).
    Suggest,
    /// Any other list, tree or widget in a ScrollableElement, by its element id (`Workbench::scrollable`).
    Scrollable(&'static str),
    /// A page in a DomScrollableElement, by its element id (`Workbench::dom_scrollable`).
    Page(&'static str),
    /// The files of the multi diff editor of this model id (compressedVirtualizedScrollView.ts `_scrollableElement`).
    MultiDiff(u32),
}

/// The GPUI state a list scrolls with: a scrolled div or uniform list, a `list` of measured rows, or the scroll top
/// and its maximum, as they are now, of a list that places its rows itself (a notebook, a multi diff editor, the
/// suggest widget).
#[derive(Clone)]
pub enum ListScroller {
    Div(ScrollHandle),
    List(ListState),
    /// A tab bar's scrolled tabs, after `sticky_width` of sticky tabs that stay in place: the bar scrolls as one
    /// element, as multiEditorTabsControl.ts's tabs container does with its sticky tabs inside.
    Tabs { handle: ScrollHandle, sticky_width: f32 },
    Placed { bounds: Bounds<Pixels>, top: f32, max: f32 },
}

impl ListScroller {
    pub(super) fn bounds(&self) -> Bounds<Pixels> {
        match self {
            ListScroller::Div(handle) => handle.bounds(),
            ListScroller::Tabs { handle, sticky_width } => {
                let bounds = handle.bounds();
                Bounds::new(bounds.origin - point(px(*sticky_width), px(0.)), size(bounds.size.width + px(*sticky_width), bounds.size.height))
            }
            ListScroller::List(state) => state.viewport_bounds(),
            ListScroller::Placed { bounds, .. } => *bounds,
        }
    }

    /// (left, top), positive.
    pub(super) fn position(&self) -> Point<f32> {
        let offset = match self {
            ListScroller::Div(handle) | ListScroller::Tabs { handle, .. } => handle.offset(),
            ListScroller::List(state) => state.scroll_px_offset_for_scrollbar(),
            ListScroller::Placed { top, .. } => return point(0., *top),
        };
        point(-f32::from(offset.x), -f32::from(offset.y))
    }

    pub(super) fn max_position(&self) -> Point<f32> {
        let max = match self {
            ListScroller::Div(handle) | ListScroller::Tabs { handle, .. } => handle.max_offset(),
            ListScroller::List(state) => state.max_offset_for_scrollbar(),
            ListScroller::Placed { max, .. } => return point(0., max.max(0.)),
        };
        point(f32::from(max.x).max(0.), f32::from(max.y).max(0.))
    }

}

/// One list's scrollbars and the smooth scroll running on it.
#[derive(Default)]
pub struct ListScroll {
    bars: Scrollbars,
    hide_timer: Option<Task<()>>,
    drag: Option<SliderDrag>,
    smooth: Option<SmoothScroll>,
    animation: Option<Task<()>>,
    /// When the pointer last entered or left the list.
    hover_changed: Option<Instant>,
    /// The view the list was last painted in, which a scroll alone redraws (part_view.rs).
    view: Option<EntityId>,
}

#[derive(Clone, Copy)]
struct SliderDrag {
    axis: Axis,
    pointer: f32,
    state: Scrollbar,
}

struct SmoothScroll {
    from: Point<f32>,
    to: Point<f32>,
    start: Instant,
}

#[derive(Default)]
pub struct ListScrolls {
    lists: HashMap<ListId, ListScroll>,
    /// The scroll handles of `ListId::Scrollable` elements, made on first draw.
    handles: RefCell<HashMap<&'static str, ScrollHandle>>,
}

impl Workbench {
    pub(super) fn list_scroller(&self, list: ListId) -> ListScroller {
        match list {
            ListId::Explorer => ListScroller::Div(self.explorer.scroll.clone()),
            ListId::Outline => ListScroller::Div(self.outline_pane.scroll.clone()),
            ListId::Search => ListScroller::Div(self.search.scroll.0.borrow().base_handle.clone()),
            ListId::KeybindingsTable => ListScroller::List(self.keybindings_editor.list.clone()),
            ListId::SettingsTree => ListScroller::List(self.settings_editor.tree.clone()),
            ListId::EditorTabs { group, upper } => {
                let scroll = self.tab_scroll(group, upper);
                ListScroller::Tabs { sticky_width: scroll.sticky_width.get(), handle: scroll.handle }
            }
            ListId::Notebook(tab) => self.notebook_list_scroller(tab),
            ListId::CommentThread { controller, thread } => ListScroller::Div(self.floating_comments_scroll(controller, thread)),
            ListId::MarkerMessage => ListScroller::Div(self.marker_navigation.scroll.clone()),
            ListId::ParameterHints => ListScroller::Div(self.parameter_hints.body_scroll.clone()),
            ListId::QuickInput => ListScroller::List(self.quick_inputs.list.clone()),
            ListId::Suggest => self.suggest_list_scroller(),
            ListId::Scrollable(id) | ListId::Page(id) => ListScroller::Div(self.scrollable_handle(id)),
            ListId::MultiDiff(model) => self.multi_diff_list_scroller(model),
        }
    }

    /// scrollableElement.ts around `content`: it scrolls vertically in the handle kept under `id`, with the list's
    /// wheel, fading scrollbars and top shadow over it. The returned box takes `content`'s place in its parent; a view
    /// that reveals rows itself passes its own `handle`.
    pub(super) fn scrollable(&self, id: &'static str, handle: Option<&ScrollHandle>, content: gpui::Stateful<gpui::Div>, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        self.scroll_box(id, ListId::Scrollable(id), handle, content, cx)
    }

    /// A page's `DomScrollableElement` around `content`: as `scrollable`, with the element's default wheel and only the
    /// vertical scrollbar.
    pub(super) fn dom_scrollable(&self, id: &'static str, handle: Option<&ScrollHandle>, content: gpui::Stateful<gpui::Div>, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        self.scroll_box(id, ListId::Page(id), handle, content, cx)
    }

    /// The scroll layer of a list that scrolls itself in `handle`, as a uniform list does in its base handle; its
    /// relative parent lays it over the list.
    pub(super) fn scrollable_layer(&self, id: &'static str, handle: &ScrollHandle, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        self.list_scrolls.handles.borrow_mut().insert(id, handle.clone());
        self.list_scroll_layer(ListId::Scrollable(id), cx)
    }

    fn scroll_box(&self, id: &'static str, list: ListId, handle: Option<&ScrollHandle>, content: gpui::Stateful<gpui::Div>, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let handle = match handle {
            Some(handle) => {
                self.list_scrolls.handles.borrow_mut().insert(id, handle.clone());
                handle.clone()
            }
            None => self.scrollable_handle(id),
        };
        div()
            .id(id)
            .relative()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(content.flex_1().min_h_0().min_w_0().overflow_y_scroll().track_scroll(&handle))
            .child(self.list_scroll_layer(list, cx))
    }

    /// The scroll layer of a page that scrolls in `handle` but takes no wheel of its own (`overflow_hidden`), as a
    /// DomScrollableElement over an `overflow: hidden` element does.
    pub(super) fn page_scroll_layer(&self, id: &'static str, handle: &ScrollHandle, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        self.list_scrolls.handles.borrow_mut().insert(id, handle.clone());
        self.list_scroll_layer(ListId::Page(id), cx)
    }

    #[cfg(test)]
    pub(super) fn scrollable_drawn(&self, id: &str) -> bool {
        self.list_scrolls.handles.borrow().contains_key(id)
    }

    pub(super) fn scrollable_handle(&self, id: &'static str) -> ScrollHandle {
        self.list_scrolls.handles.borrow_mut().entry(id).or_default().clone()
    }

    /// The part of list `id`'s content to build rows for, listView.ts `render`'s range: the window's height bounds the
    /// view, and 110px (five 22px rows) above it make up for content above the rows in the same scrollable (the SCM input).
    pub(super) fn list_view_range(&self, id: &'static str, window: &Window) -> std::ops::Range<f32> {
        let scroll_top = -f32::from(self.scrollable_handle(id).offset().y);
        scroll_top - 110.0..scroll_top + f32::from(window.viewport_size().height)
    }

    /// `Scrollable.validateScrollPosition`: clamped to the content. Returns whether it moved.
    fn set_list_position(&mut self, list: ListId, position: Point<f32>) -> bool {
        let scroller = self.list_scroller(list);
        let max = scroller.max_position();
        let position = point(position.x.clamp(0., max.x).round(), position.y.clamp(0., max.y).round());
        if position == scroller.position() {
            return false;
        }
        match (scroller, list) {
            (ListScroller::Div(handle) | ListScroller::Tabs { handle, .. }, _) => handle.set_offset(point(px(-position.x), px(-position.y))),
            (ListScroller::List(state), _) => state.set_offset_from_scrollbar(point(px(0.), px(-position.y))),
            (ListScroller::Placed { .. }, ListId::Notebook(tab)) => self.set_notebook_scroll_top(tab, position.y),
            (ListScroller::Placed { .. }, ListId::MultiDiff(model)) => self.editors.multi_diffs.get_mut(&model).expect("scrolled while open").scroll_top = position.y,
            (ListScroller::Placed { .. }, ListId::Suggest) => self.set_suggest_scroll_top(position.y),
            (ListScroller::Placed { .. }, _) => unreachable!("only notebooks, multi diff editors and the suggest widget place their rows"),
        }
        true
    }

    fn drawn_list_scroller(&self, list: ListId) -> ListScroller {
        match list {
            ListId::Notebook(tab) => self.notebook_drawn_list_scroller(tab),
            _ => self.list_scroller(list),
        }
    }

    /// `IListService.lastFocusedList` for the scroll commands and context key.
    fn focused_list(&self, window: &Window) -> Option<ListId> {
        if self.keybindings_editor.table_focus.is_focused(window) {
            Some(ListId::KeybindingsTable)
        } else if self.search.focus.is_focused(window) {
            Some(ListId::Search)
        } else if self.explorer.focus.is_focused(window) {
            Some(ListId::Explorer)
        } else if self.outline_pane.focus.is_focused(window) {
            Some(ListId::Outline)
        } else if self.notebook_views.list_focus.is_focused(window) {
            self.active_notebook_tab().map(|(tab, _)| ListId::Notebook(tab))
        } else {
            None
        }
    }

    fn list_scroll(&mut self, list: ListId) -> &mut ListScroll {
        self.list_scrolls.lists.entry(list).or_default()
    }

    pub(super) fn horizontal_scrolling(&self, list: ListId) -> bool {
        // keybindingsEditor.ts creates its table with `horizontalScrolling: false`.
        match list {
            // The pages and the multi diff list lay their content out to their width and scroll it only down.
            ListId::KeybindingsTable | ListId::SettingsTree | ListId::CommentThread { .. } | ListId::ParameterHints | ListId::Page(_) | ListId::MultiDiff(_) => false,
            // multiDiffEditorFileList.ts creates its tree with `horizontalScrolling: false`.
            ListId::Scrollable("multi-diff-file-list") => false,
            ListId::EditorTabs { .. } | ListId::MarkerMessage => true,
            _ => self.setting("workbench.list.horizontalScrolling") == json!(true),
        }
    }

    /// The (vertical, horizontal) scrollbar sizes, 0 for a bar the list does not have.
    fn scrollbar_sizes(&self, list: ListId) -> (f32, f32) {
        match list {
            // multiEditorTabsControl.ts `createTabsScrollbar`: `vertical: Hidden`, `getTabsScrollbarSizing` 3 or 10.
            ListId::EditorTabs { .. } => (0., if self.setting("workbench.editor.titleScrollbarSizing") == json!("large") { 10. } else { 3. }),
            ListId::MarkerMessage => (6., 6.),
            _ => (SCROLLBAR_SIZE, if self.horizontal_scrolling(list) { SCROLLBAR_SIZE } else { 0. }),
        }
    }

    /// Sets the scroll position now, ending a smooth scroll, and reveals the scrollbars.
    pub(super) fn set_list_scroll(&mut self, list: ListId, position: Point<f32>, cx: &mut Context<Self>) {
        let scroll = self.list_scroll(list);
        scroll.smooth = None;
        scroll.animation = None;
        if self.set_list_position(list, position) {
            self.list_scrolled(list, cx);
        }
    }

    fn list_scrolled(&mut self, list: ListId, cx: &mut Context<Self>) {
        // Chromium's mouse move after a scroll leaves the row the content took from under the pointer; GPUI sends none.
        // A hover's own contents take no target from under it.
        if list != ListId::Scrollable(super::hover::HOVER_CONTENTS) {
            self.leave_hover_target(cx);
        }
        self.reveal_list_scrollbars(list, cx);
    }

    /// scrollableElement.ts `_reveal`: the scrollbars show, and fade after the timeout unless the pointer is on them.
    fn reveal_list_scrollbars(&mut self, list: ListId, cx: &mut Context<Self>) {
        let scroll = self.list_scroll(list);
        scroll.bars.set_shown(true, Instant::now());
        scroll.hide_timer = None;
        if !scroll.bars.mouse_over && !scroll.bars.edge_hover && scroll.drag.is_none() {
            scroll.hide_timer = Some(cx.spawn(async move |workbench, cx| {
                cx.background_executor().timer(HIDE_TIMEOUT).await;
                workbench.update(cx, |workbench, cx| workbench.hide_list_scrollbars(list, cx)).ok();
            }));
        }
        self.notify_list_view(list, cx);
    }

    fn hide_list_scrollbars(&mut self, list: ListId, cx: &mut Context<Self>) {
        let scroll = self.list_scroll(list);
        if !scroll.bars.mouse_over && !scroll.bars.edge_hover && scroll.drag.is_none() {
            scroll.bars.set_shown(false, Instant::now());
            self.notify_list_view(list, cx);
        }
    }

    fn notify_list_view(&mut self, list: ListId, cx: &mut Context<Self>) {
        match self.list_scroll(list).view {
            Some(view) => App::notify(cx, view),
            None => cx.notify(),
        }
    }

    /// scrollableElement.ts `_onMouseWheel`. A physical wheel (AppKit's line deltas) scrolls smoothly with
    /// `workbench.list.smoothScrolling`; a trackpad always scrolls at once.
    pub(super) fn list_wheel(&mut self, list: ListId, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (x, y) = match event.delta {
            ScrollDelta::Pixels(delta) => (f32::from(delta.x) / 40., f32::from(delta.y) / 40.),
            ScrollDelta::Lines(delta) | ScrollDelta::Pages(delta) => (delta.x, delta.y),
        };
        if let ListId::EditorTabs { group, .. } = list
            && self.switch_tab_by_wheel(group, event, window, cx)
        {
            return;
        }
        let tabs = matches!(list, ListId::EditorTabs { .. });
        let editor_widget = matches!(list, ListId::MarkerMessage | ListId::ParameterHints | ListId::Page(_) | ListId::MultiDiff(_));
        let number = |key: &str, default: f64| self.setting(key).as_f64().unwrap_or(default) as f32;
        // The ScrollableElements of the tabs, editor widgets, pages and multi diff list keep their default sensitivities
        // and scroll without animation.
        let (sensitivity, fast) = match tabs || editor_widget {
            true => (1., 5.),
            false => (number("workbench.list.mouseWheelScrollSensitivity", 1.), number("workbench.list.fastScrollSensitivity", 5.)),
        };
        let (mut delta_left, mut delta_top) = wheel_scroll_delta(x, y, event.modifiers.alt, sensitivity, fast);
        if !self.horizontal_scrolling(list) {
            delta_left = 0.;
        }
        // scrollableElement.ts `scrollYToX`.
        if tabs && delta_left == 0. {
            (delta_left, delta_top) = (delta_top, 0.);
        }
        let scroller = self.drawn_list_scroller(list);
        let smooth = !tabs && !editor_widget && matches!(event.delta, ScrollDelta::Lines(_)) && self.setting("workbench.list.smoothScrolling") == json!(true);
        // `getFutureScrollPosition`: a running smooth scroll continues from where it is going.
        let future = self.list_scroll(list).smooth.as_ref().map_or_else(|| scroller.position(), |smooth| smooth.to);
        let max = scroller.max_position();
        let desired = point((future.x + delta_left).clamp(0., max.x), (future.y + delta_top).clamp(0., max.y));
        if desired == future {
            return;
        }
        if !smooth {
            self.set_list_scroll(list, desired, cx);
            return;
        }
        // scrollable.ts `SmoothScrollingOperation.start`: 10ms longer and started 10ms ago, for a quicker response.
        let now = Instant::now();
        let scroll = self.list_scroll(list);
        scroll.smooth = Some(SmoothScroll { from: scroller.position(), to: desired, start: now - Duration::from_millis(10) });
        scroll.animation = Some(cx.spawn_in(window, async move |workbench, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(8)).await;
                let running = workbench.update(cx, |workbench, cx| workbench.tick_smooth_scroll(list, cx)).unwrap_or(false);
                if !running {
                    break;
                }
            }
        }));
    }

    /// Whether the wheel would move the list from where it is.
    pub(super) fn list_takes_wheel(&self, list: ListId, event: &ScrollEvent) -> bool {
        let (x, y) = match event.delta {
            ScrollDelta::Pixels(delta) => (f32::from(delta.x) / 40., f32::from(delta.y) / 40.),
            ScrollDelta::Lines(delta) | ScrollDelta::Pages(delta) => (delta.x, delta.y),
        };
        let (_, delta_top) = wheel_scroll_delta(x, y, event.modifiers.alt, 1., 5.);
        let scroller = self.drawn_list_scroller(list);
        let (position, max) = (scroller.position().y, scroller.max_position().y);
        (delta_top < 0. && position > 0.) || (delta_top > 0. && position < max)
    }

    fn tick_smooth_scroll(&mut self, list: ListId, cx: &mut Context<Self>) -> bool {
        let scroller = self.list_scroller(list);
        let size = scroller.bounds().size;
        let Some(smooth) = self.list_scroll(list).smooth.as_ref() else { return false };
        let completion = smooth.start.elapsed().as_secs_f32() * 1000. / (SMOOTH_SCROLL_DURATION + 10.);
        let position = point(
            smooth_scroll_position(smooth.from.x, smooth.to.x, f32::from(size.width), completion),
            smooth_scroll_position(smooth.from.y, smooth.to.y, f32::from(size.height), completion),
        );
        let done = completion >= 1.;
        if done {
            self.list_scroll(list).smooth = None;
        }
        if self.set_list_position(list, position) {
            self.list_scrolled(list, cx);
        }
        !done
    }

    /// listCommands.ts `list.scrollUp`, `scrollDown`, `scrollLeft`, `scrollRight` and `tree.toggleStickyScroll`.
    pub(super) fn register_list_scroll_commands(&mut self) {
        let moves: [(&str, f32, f32); 4] = [("list.scrollUp", 0., -SCROLL_STEP), ("list.scrollDown", 0., SCROLL_STEP), ("list.scrollLeft", -SCROLL_STEP, 0.), ("list.scrollRight", SCROLL_STEP, 0.)];
        for (id, left, top) in moves {
            self.commands.register(id, move |workbench, _, window, cx| {
                if let Some(list) = workbench.focused_list(window) {
                    let position = workbench.list_scroller(list).position();
                    workbench.set_list_scroll(list, point(position.x + left, position.y + top), cx);
                }
                Outcome::done()
            });
        }
        self.commands.register("tree.toggleStickyScroll", |workbench, _, _, cx| {
            let enabled = workbench.setting("workbench.tree.enableStickyScroll") != json!(false);
            workbench.update_setting("workbench.tree.enableStickyScroll", json!(!enabled));
            cx.notify();
            Outcome::done()
        });
    }

    /// listService.ts `createScrollObserver`: where the focused list's scroll position is.
    pub(super) fn list_scroll_context(&self, window: &Window, context: &mut crate::contextkey::KeyContext) {
        let Some(list) = self.focused_list(window) else { return };
        let scroller = self.drawn_list_scroller(list);
        let (position, max) = (scroller.position(), scroller.max_position());
        let at_top = position.y == 0.;
        // The reference's threshold of 1, since scrollHeight is rounded.
        let at_bottom = max.y - position.y < 1.;
        let boundary = match (at_top, at_bottom) {
            (true, true) => "both",
            (true, false) => "top",
            (false, true) => "bottom",
            (false, false) => "none",
        };
        context.insert("listScrollAtBoundary".into(), json!(boundary));
    }

    /// The list's scroll layer, laid over the list's own bounds by its relative parent: it takes the wheel before the
    /// list, draws the top shadow and the scrollbars, and moves the list from them.
    pub(super) fn list_scroll_layer(&self, list: ListId, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let scroller = self.drawn_list_scroller(list);
        let bounds = scroller.bounds();
        let (position, max) = (scroller.position(), scroller.max_position());
        let horizontal = self.horizontal_scrolling(list);
        let (vertical_size, horizontal_size) = self.scrollbar_sizes(list);
        let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let vertical_bar = (vertical_size > 0.).then(|| Scrollbar::new(horizontal_size, height, height + max.y, position.y));
        let horizontal_bar = horizontal.then(|| Scrollbar::new(vertical_size, width, width + max.x, position.x));
        let tabs = matches!(list, ListId::EditorTabs { .. });
        // review.css (#350780): a floating comment thread's scrollbar keeps 4px clear of the window's border.
        let bar_inset = if matches!(list, ListId::CommentThread { .. }) { 4. } else { 0. };
        let scroll_by_page = !tabs && self.setting("workbench.list.scrollByPage") == json!(true);
        // gotoErrorWidget.ts and compressedVirtualizedScrollView.ts create theirs with `useShadows: false`.
        let shadow = (position.y > 0. && !matches!(list, ListId::MarkerMessage | ListId::MultiDiff(_))).then(|| self.scroll_shadow());
        let now = Instant::now();
        let (mut opacity, mut shown, animating, drag, mouse_over) = match self.list_scrolls.lists.get(&list) {
            Some(scroll) => (scroll.bars.opacity(now), scroll.bars.shown, scroll.bars.in_transition(now), scroll.drag, scroll.bars.mouse_over),
            None => (0., false, false, None, false),
        };
        // multiEditorTabsControl.ts `getTabsScrollbarVisibility`: `visible` and `hidden` override the fade.
        match self.setting("workbench.editor.titleScrollbarVisibility").as_str().filter(|_| tabs) {
            Some("visible") => (opacity, shown) = (1., true),
            Some("hidden") => (opacity, shown) = (0., false),
            _ => {}
        }
        let faded = |key: &str| {
            let color = self.color(key);
            Rgba { a: color.a * opacity, ..color }
        };
        let colors = [faded("scrollbarSlider.background"), faded("scrollbarSlider.hoverBackground"), faded("scrollbarSlider.activeBackground")];
        let workbench = cx.entity();
        let layer = canvas(
            move |_, window, _| {
                let list_hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                let mut tracks: Vec<(Hitbox, Bounds<Pixels>, Axis, Scrollbar)> = Vec::new();
                let bars = [(Axis::Vertical, vertical_bar), (Axis::Horizontal, horizontal_bar)];
                for (axis, bar) in bars {
                    let Some(bar) = bar else { continue };
                    let track = match axis {
                        Axis::Vertical => Bounds::new(point(bounds.right() - px(vertical_size + bar_inset), bounds.top()), size(px(vertical_size), px(bar.track))),
                        // tabs.css: the Modern UI tabs' scrollbar sits on the strip's top edge.
                        Axis::Horizontal if tabs => Bounds::new(bounds.origin, size(px(bar.track), px(horizontal_size))),
                        Axis::Horizontal => Bounds::new(point(bounds.left(), bounds.bottom() - px(horizontal_size)), size(px(bar.track), px(horizontal_size))),
                    };
                    // An invisible scrollbar takes no pointer events (scrollbars.css `.invisible`).
                    if bar.needed && shown {
                        tracks.push((window.insert_hitbox(track, HitboxBehavior::BlockMouse), track, axis, bar));
                    }
                }
                // Over the tracks, blocking nothing: a slider's hover is read from its hitbox, so the view draws again
                // when that hover changes and not on every pointer move.
                let sliders: Vec<Hitbox> = tracks.iter().map(|(_, track, axis, bar)| window.insert_hitbox(slider_bounds(*track, *axis, bar), HitboxBehavior::Normal)).collect();
                // Above the tracks: the edge's probe of a vertical track at the window's right card margin.
                let edge = vertical_bar.map(|bar| (Bounds::new(point(bounds.right() - px(vertical_size + bar_inset), bounds.top()), size(px(vertical_size), px(bar.track))), bar));
                let edge = edge.filter(|(track, _)| super::edge_scrollbar::at_window_edge(*track, window)).map(|(track, bar)| (track, window.insert_hitbox(track, HitboxBehavior::Normal), bar));
                (list_hitbox, tracks, edge, sliders)
            },
            move |_, (list_hitbox, tracks, edge, slider_hitboxes), window, cx| {
                // The bars are laid out from the list's bounds of the frame before, and a list may prepaint after this
                // layer: one measured differently draws again.
                if scroller.bounds() != bounds || scroller.max_position() != max {
                    super::part_view::redraw_after_frame(window, cx);
                }
                let view = window.current_view();
                workbench.update(cx, |workbench, _| {
                    workbench.list_scroll(list).view = Some(view);
                    workbench.note_edge_track(super::edge_scrollbar::EdgeTarget::List(list), edge);
                });
                let mut sliders = Vec::new();
                for ((hitbox, track, axis, bar), slider_hitbox) in tracks.iter().zip(&slider_hitboxes) {
                    // multieditortabscontrol.css: the tabs' scrollbar is `cursor: default` in the pointer strip.
                    if tabs {
                        window.set_cursor_style(gpui::CursorStyle::Arrow, hitbox);
                    }
                    let slider = slider_bounds(*track, *axis, bar);
                    let color = match drag {
                        Some(drag) if drag.axis == *axis => colors[2],
                        _ if slider_hitbox.is_hovered(window) => colors[1],
                        _ => colors[0],
                    };
                    // tabs.css: the tabs' slider is `cornerRadius-circle`; roundedCorners.css rounds the others 4px.
                    let radius = if tabs { slider.size.height / 2. } else { px(SLIDER_RADIUS) };
                    window.paint_quad(fill(slider, color).corner_radii(radius));
                    sliders.push(slider);
                }
                if animating {
                    window.request_animation_frame();
                }
                let workbench_wheel = workbench.clone();
                let wheel_hitbox = list_hitbox.clone();
                // Capture phase: the list's own GPUI scrolling must not see the wheel.
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    // Not `is_hovered`: it is false after a key press until the pointer moves, and a wheel does not move it.
                    if phase == DispatchPhase::Capture && wheel_hitbox.should_handle_scroll(window) {
                        // ScrollableElement without `consumeMouseWheelIfScrollbarIsNeeded`: a wheel these cannot take goes
                        // on to what is under the pointer: the widget of the comments or the marker message, which
                        // scrolls the editor, or a code editor in a page or in the multi diff list (a sideways wheel).
                        if matches!(list, ListId::CommentThread { .. } | ListId::MarkerMessage | ListId::Page(_) | ListId::MultiDiff(_)) && !workbench_wheel.read(cx).list_takes_wheel(list, event) {
                            return;
                        }
                        cx.stop_propagation();
                        workbench_wheel.update(cx, |workbench, cx| workbench.list_wheel(list, event, window, cx));
                    }
                });
                let hovered_slider = move |window: &Window| slider_hitboxes.iter().any(|hitbox| hitbox.is_hovered(window));
                let painted_hover = hovered_slider(window);
                // The view this paints in draws the slider's hover again, not the whole window.
                let painted_in = window.current_view();
                let workbench_moved = workbench.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if let Some(drag) = drag {
                        let along = if drag.axis == Axis::Vertical { event.position.y } else { event.position.x };
                        workbench_moved.update(cx, |workbench, cx| workbench.drag_list_slider(list, drag, f32::from(along), cx));
                        return;
                    }
                    let over = list_hitbox.is_hovered(window) || bounds.contains(&event.position);
                    // Against the stored state: a list that opens under the pointer sees its first move as a mouseover.
                    if over != mouse_over {
                        workbench_moved.update(cx, |workbench, cx| workbench.list_mouse_over(list, over, cx));
                    } else if hovered_slider(window) != painted_hover {
                        cx.notify(painted_in);
                    }
                });
                let workbench_released = workbench.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left && drag.is_some() {
                        workbench_released.update(cx, |workbench, cx| {
                            workbench.list_scroll(list).drag = None;
                            workbench.hide_list_scrollbars(list, cx);
                        });
                    }
                });
                let workbench = workbench.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                        return;
                    }
                    let Some((_, track, axis, bar)) = tracks.iter().find(|(hitbox, ..)| hitbox.is_hovered(window)) else { return };
                    let (track, axis, bar) = (*track, *axis, *bar);
                    let along = |position: Point<Pixels>| f32::from(if axis == Axis::Vertical { position.y } else { position.x });
                    let start = if axis == Axis::Vertical { track.top() } else { track.left() };
                    let offset = along(event.position) - f32::from(start);
                    cx.stop_propagation();
                    workbench.update(cx, |workbench, cx| workbench.press_list_scrollbar(list, axis, bar, offset, along(event.position), scroll_by_page, cx));
                });
            },
        )
        .absolute()
        .inset_0();
        div()
            .absolute()
            .inset_0()
            .child(layer)
            // scrollbars.css `.shadow.top`: 3px from the left, 3px tall.
            .children(shadow.map(|shadow| div().absolute().top_0().left(px(3.)).right_0().h(px(3.)).overflow_hidden().child(shadow.size_full())))
    }

    /// Whether the pointer is over the list, and since when.
    pub(super) fn list_hover(&self, list: ListId) -> Option<(bool, Instant)> {
        let scroll = self.list_scrolls.lists.get(&list)?;
        Some((scroll.bars.mouse_over, scroll.hover_changed?))
    }

    /// scrollableElement.ts `setEdgeHover`: the window's edge beside the vertical track reveals the scrollbars and keeps
    /// them while the pointer stays there.
    pub(super) fn set_list_edge_hover(&mut self, list: ListId, hovered: bool, cx: &mut Context<Self>) {
        self.list_scroll(list).bars.edge_hover = hovered;
        match hovered {
            true => self.reveal_list_scrollbars(list, cx),
            false => self.hide_list_scrollbars(list, cx),
        }
    }

    fn list_mouse_over(&mut self, list: ListId, over: bool, cx: &mut Context<Self>) {
        let scroll = self.list_scroll(list);
        scroll.bars.mouse_over = over;
        scroll.hover_changed = Some(Instant::now());
        match over {
            true => self.reveal_list_scrollbars(list, cx),
            false => self.hide_list_scrollbars(list, cx),
        }
    }

    /// abstractScrollbar.ts `_onPointerDown`: off the slider the track jumps (a page with `scrollByPage`, else
    /// centering the slider on the pointer), then the slider follows the pointer.
    pub(super) fn press_list_scrollbar(&mut self, list: ListId, axis: Axis, bar: Scrollbar, offset: f32, pointer: f32, scroll_by_page: bool, cx: &mut Context<Self>) {
        let scroller = self.list_scroller(list);
        let position = scroller.position();
        let size = scroller.bounds().size;
        let (current, visible) = match axis {
            Axis::Vertical => (position.y, f32::from(size.height)),
            Axis::Horizontal => (position.x, f32::from(size.width)),
        };
        let on_slider = (bar.slider_position..bar.slider_position + bar.slider_size).contains(&offset);
        if !on_slider {
            let desired = match scroll_by_page {
                true => paged_scroll_position(offset, bar.slider_position, current, visible),
                false => bar.position_at(offset),
            };
            self.set_list_scroll(list, with_axis(position, axis, desired), cx);
        }
        let (position, max) = (scroller.position(), scroller.max_position());
        let state = match axis {
            Axis::Vertical => Scrollbar::new(self.scrollbar_sizes(list).1, visible, visible + max.y, position.y),
            Axis::Horizontal => Scrollbar::new(self.scrollbar_sizes(list).0, visible, visible + max.x, position.x),
        };
        self.list_scroll(list).drag = Some(SliderDrag { axis, pointer, state });
        self.list_scrolled(list, cx);
    }

    fn drag_list_slider(&mut self, list: ListId, drag: SliderDrag, pointer: f32, cx: &mut Context<Self>) {
        let position = self.list_scroller(list).position();
        let desired = drag.state.position_dragged(pointer - drag.pointer);
        self.set_list_scroll(list, with_axis(position, drag.axis, desired), cx);
    }
}

fn with_axis(position: Point<f32>, axis: Axis, value: f32) -> Point<f32> {
    match axis {
        Axis::Vertical => point(position.x, value),
        Axis::Horizontal => point(value, position.y),
    }
}

/// A slider's box on its track.
fn slider_bounds(track: Bounds<Pixels>, axis: Axis, bar: &Scrollbar) -> Bounds<Pixels> {
    match axis {
        Axis::Vertical => Bounds::new(track.origin + point(px(0.), px(bar.slider_position)), size(track.size.width, px(bar.slider_size))),
        Axis::Horizontal => Bounds::new(track.origin + point(px(bar.slider_position), px(0.)), size(px(bar.slider_size), track.size.height)),
    }
}
