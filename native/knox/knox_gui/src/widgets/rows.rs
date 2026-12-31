// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Long lists, of which only the rows in view are drawn. Tab goes through all rows nevertheless, and a row that has the keyboard keeps it
//! when it is scrolled out of view.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::{Deref, Range};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, FocusHandle, Global, GlobalElementId, InspectorElementId, InteractiveElement, IntoElement,
    LayoutId, ListAlignment, ListOffset, ListSizingBehavior, ListState, ParentElement, Pixels, Styled, Window, div, list, px, size,
};

use super::scroll::{Asked, ScrollArea, scrolls_list};
use crate::look::Look;

/// A list that knows which row has the keyboard. The rows are changed through it.
#[derive(Clone)]
pub struct LongList {
    state: ListState,
    keys: Rc<Keys>,
}

/// Where the keyboard is in a list. Rows are known by their places.
#[derive(Default)]
struct Keys {
    /// The row with the control that has the keyboard.
    at: RefCell<Option<(usize, FocusHandle)>>,
    /// The one that the list draws also out of view.
    held: RefCell<Option<(usize, FocusHandle)>>,
    /// Each contains what is in a row. Of the rows that were drawn.
    rows: RefCell<HashMap<usize, FocusHandle>>,
    /// Before the first row, and after the last one.
    edges: RefCell<Option<[FocusHandle; 2]>>,
    goes: RefCell<Option<Goes>>,
    /// The row with the control that the list scrolls to, and where that is in the row.
    wanted: Cell<Option<(usize, Bounds<Pixels>)>>,
    asked: Asked,
    /// The rows in view, while the list has yet to measure some of them again.
    seen: RefCell<Option<Range<usize>>>,
}

/// Tab is on its way to a row that was not drawn.
#[derive(Clone)]
struct Goes {
    row: usize,
    is_back: bool,
    /// What has the keyboard until then.
    before: FocusHandle,
    /// Goes on from there, else from the edge of the row.
    is_from_before: bool,
    edge: FocusHandle,
}

/// The list that the keyboard is in.
struct KeyboardIn(LongList);

impl Global for KeyboardIn {}

/// Goes on to the next control, or to the one before, as Tab does in a browser.
pub(crate) fn tab(is_back: bool, window: &mut Window, cx: &mut App) {
    let list = cx.try_global::<KeyboardIn>().map(|list| list.0.clone());
    if !list.is_some_and(|list| list.tab(is_back, window, cx)) {
        step(is_back, window, cx);
    }
}

/// How high the list is that the keyboard is in.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn room_of_keyboard(window: &Window, cx: &App) -> Option<Pixels> {
    let list = &cx.try_global::<KeyboardIn>()?.0;
    let is_in = list.keys.at.borrow().as_ref().is_some_and(|(_, focus)| focus.is_focused(window));
    is_in.then(|| list.state.viewport_bounds().size.height)
}

fn step(is_back: bool, window: &mut Window, cx: &mut App) {
    if is_back { window.focus_prev(cx) } else { window.focus_next(cx) }
}

impl Deref for LongList {
    type Target = ListState;

    fn deref(&self) -> &ListState {
        &self.state
    }
}

impl LongList {
    pub fn new(state: ListState) -> Self {
        Self { state, keys: Rc::default() }
    }

    /// All rows are others. The one that has the keyboard is most likely at its place again.
    pub fn reset(&self, count: usize) {
        self.state.reset(count);
        self.keys.rows.borrow_mut().clear();
        self.held_is_at(|row| Some(row).filter(|row| *row < count));
        self.hold_anew(0..count);
    }

    /// `count` rows take the place of `rows`.
    pub fn splice(&self, rows: Range<usize>, count: usize) {
        self.state.splice(rows.clone(), count);
        self.keys.rows.borrow_mut().retain(|row, _| *row < rows.start);
        self.held_is_at(|row| if row >= rows.end { Some(row - rows.len() + count) } else { Some(row).filter(|row| *row < rows.start + count) });
        self.hold_anew(rows.start..rows.start + count);
    }

    fn held_is_at(&self, place: impl Fn(usize) -> Option<usize>) {
        self.keys.goes.take();
        self.keys.seen.take();
        let held = self.keys.held.take().and_then(|(row, focus)| Some((place(row)?, focus)));
        self.keys.at.borrow_mut().clone_from(&held);
        *self.keys.held.borrow_mut() = held;
    }

    /// The list forgot what it holds in these rows.
    fn hold_anew(&self, rows: Range<usize>) {
        if let Some((row, focus)) = self.keys.held.borrow().clone().filter(|(row, _)| rows.contains(row)) {
            self.replace(row, Some(focus));
        }
    }

    /// The same row, which the list draws while `focus` has the keyboard. The view stays where it is.
    fn replace(&self, row: usize, focus: Option<FocusHandle>) {
        let (top, follows) = (self.state.logical_scroll_top(), self.state.is_following_tail());
        self.state.splice_focusable(row..row + 1, [focus]);
        if top.item_ix == row && !follows {
            self.state.scroll_to(top);
        }
    }

    /// A row that is drawn has the keyboard, as `at` says.
    fn hold(&self, window: &mut Window) {
        let at = self.keys.at.borrow().clone();
        let before = std::mem::replace(&mut *self.keys.held.borrow_mut(), at.clone());
        if at == before {
            return;
        }
        let seen = self.seen();
        *self.keys.seen.borrow_mut() = Some(seen);
        window.refresh();
        let count = self.state.item_count();
        if let Some((row, _)) = before.filter(|(row, _)| *row < count) {
            self.replace(row, None);
        }
        if let Some((row, focus)) = at.filter(|(row, _)| *row < count) {
            self.replace(row, Some(focus));
        }
    }

    fn is(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.keys, &other.keys)
    }

    /// The rows in view.
    fn seen(&self) -> Range<usize> {
        if let Some(seen) = &*self.keys.seen.borrow() {
            return seen.clone();
        }
        let (view, from) = (self.state.viewport_bounds(), self.state.logical_scroll_top().item_ix);
        let is_seen = |row: &usize| self.state.bounds_for_item(*row).is_some_and(|row| row.top() < view.bottom());
        from..from + (from..self.state.item_count()).take_while(is_seen).count()
    }

    fn edges(&self, cx: &mut App) -> [FocusHandle; 2] {
        self.keys.edges.borrow_mut().get_or_insert_with(|| [cx.focus_handle(), cx.focus_handle()]).clone()
    }

    /// `false`: the keyboard is not in this list.
    fn tab(&self, is_back: bool, window: &mut Window, cx: &mut App) -> bool {
        let at = self.keys.at.borrow().clone();
        let Some((row, focus)) = at.filter(|(row, focus)| focus.is_focused(window) && *row < self.state.item_count()) else { return false };
        if !self.seen().contains(&row) {
            self.go(Goes { row, is_back, before: focus, is_from_before: true, edge: cx.focus_handle() }, window);
            return true;
        }
        // The last control that is drawn is the first one before the end.
        let edge = self.edges(cx)[usize::from(!is_back)].clone();
        window.focus(&edge, cx);
        step(!is_back, window, cx);
        let is_last = focus.is_focused(window);
        window.focus(&focus, cx);
        if !is_last {
            step(is_back, window, cx);
        } else if !self.go_past_seen(is_back, &focus, window, cx) {
            self.leave(is_back, window, cx);
        }
        true
    }

    /// The keyboard went to what is there. A list that follows its end went back to it, and does so no longer.
    fn stay_at(&self, place: Bounds<Pixels>, window: &mut Window) {
        let by = place.top() - self.state.viewport_bounds().top();
        if self.state.is_following_tail() && by < px(0.) {
            self.state.pause_following_tail();
            self.state.scroll_by(by);
            window.refresh();
        }
    }

    /// Goes on from the edge.
    fn leave(&self, is_back: bool, window: &mut Window, cx: &mut App) {
        window.focus(&self.edges(cx)[usize::from(!is_back)], cx);
        step(is_back, window, cx);
    }

    /// Tab came to an edge from outside: it goes on in the first row, or in the last one when it goes back.
    fn enter(&self, is_back: bool, window: &mut Window, cx: &mut App) {
        let edge = self.edges(cx)[usize::from(is_back)].clone();
        if !edge.is_focused(window) {
            return;
        }
        let goes = self.keys.goes.borrow().as_ref().filter(|goes| goes.before == edge).map(|goes| goes.edge.clone());
        if let Some(goes) = goes {
            // It arrives in this frame, unless there is no room for a row.
            let list = self.clone();
            return window.defer(cx, move |window, cx| {
                if list.keys.goes.borrow_mut().take_if(|still| still.edge == goes).is_some() {
                    list.leave(is_back, window, cx);
                }
            });
        }
        match self.state.item_count().checked_sub(1) {
            Some(last) => {
                let row = if is_back { last } else { 0 };
                self.go(Goes { row, is_back, before: edge, is_from_before: false, edge: cx.focus_handle() }, window);
            }
            None => step(is_back, window, cx),
        }
    }

    /// To the next row that is not drawn. `false`: there is none.
    fn go_past_seen(&self, is_back: bool, before: &FocusHandle, window: &mut Window, cx: &mut App) -> bool {
        let seen = self.seen();
        let next = if is_back { seen.start.checked_sub(1) } else { Some(seen.end).filter(|row| *row < self.state.item_count()) };
        let go = |row: usize| self.go(Goes { row, is_back, before: before.clone(), is_from_before: false, edge: cx.focus_handle() }, window);
        next.map(go).is_some()
    }

    fn go(&self, goes: Goes, window: &mut Window) {
        // Else it goes back to its end.
        self.state.pause_following_tail();
        self.state.scroll_to_reveal_item(goes.row);
        *self.keys.goes.borrow_mut() = Some(goes);
        window.refresh();
    }

    /// The row that Tab goes to is drawn.
    fn arrive(&self, window: &mut Window, cx: &mut App) {
        let goes = self.keys.goes.take().filter(|goes| goes.before.is_focused(window));
        let Some(Goes { row, is_back, before, is_from_before, edge }) = goes else { return };
        window.focus(if is_from_before { &before } else { &edge }, cx);
        step(is_back, window, cx);
        let found = self.keys.rows.borrow().iter().find(|(_, inside)| inside.contains_focused(window, cx)).map(|(found, _)| *found);
        if found.is_some_and(|found| if is_back { found <= row } else { found >= row }) {
            return;
        }
        // Nothing more in this row takes the keyboard.
        window.focus(&before, cx);
        if !self.go_past_seen(is_back, &before, window, cx) {
            self.leave(is_back, window, cx);
        }
    }

    /// The rows in a part with this id, which the caller gives a size.
    pub fn draw(&self, look: &Look, id: impl Into<ElementId>, draw: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static) -> ScrollArea {
        self.draw_sized(look, id, draw, |list| list.size_full())
    }

    /// As high as the rows are, and at most as high as this.
    pub fn draw_up_to(
        &self,
        look: &Look,
        id: impl Into<ElementId>,
        most: Pixels,
        draw: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> ScrollArea {
        self.draw_sized(look, id, draw, |list| list.with_sizing_behavior(ListSizingBehavior::Infer).w_full().max_h(most))
    }

    fn draw_sized(
        &self,
        look: &Look,
        id: impl Into<ElementId>,
        mut draw: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
        sized: impl FnOnce(gpui::List) -> gpui::List,
    ) -> ScrollArea {
        let rows = self.clone();
        let draw = move |index: usize, window: &mut Window, cx: &mut App| {
            RowOf { index, list: rows.clone(), row: draw(index, window, cx), edge: None }.into_any_element()
        };
        self.keys.wanted.set(None);
        self.keys.seen.take();
        let edge = |index: usize| ListEdge { list: self.clone(), index };
        scrolls_list(look, id, &self.state, &self.keys.asked).child(edge(0)).child(sized(list(self.state.clone(), draw))).child(edge(1))
    }
}

/// Nothing to see: where the rows begin or end in the order of Tab.
#[derive(gpui::IntoElement)]
struct ListEdge {
    list: LongList,
    index: usize,
}

impl gpui::RenderOnce for ListEdge {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { list, index } = self;
        let edge = list.edges(cx)[index].clone().tab_stop(true);
        if edge.is_focused(window) {
            window.defer(cx, move |window, cx| list.enter(index == 1, window, cx));
        }
        div().absolute().size_0().track_focus(&edge)
    }
}

/// Tells the list what is in this row.
struct RowOf {
    index: usize,
    list: LongList,
    row: AnyElement,
    /// Before the row, or after it, while Tab goes there.
    edge: Option<(AnyElement, bool)>,
}

impl Element for RowOf {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (self.row.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let (keys, index) = (self.list.keys.clone(), self.index);
        let inside = keys.rows.borrow_mut().entry(index).or_insert_with(|| cx.focus_handle()).clone();
        window.set_focus_handle(&inside, cx);
        let goes = keys.goes.borrow().clone().filter(|goes| goes.row == index);
        if let Some(goes) = goes {
            let mut edge = div().absolute().size_0().track_focus(&goes.edge).into_any_element();
            edge.prepaint_as_root(bounds.origin, size(AvailableSpace::MinContent, AvailableSpace::MinContent), window, cx);
            self.edge = Some((edge, goes.is_back));
            let list = self.list.clone();
            window.defer(cx, move |window, cx| list.arrive(window, cx));
        }
        let focus = self.row.prepaint(window, cx);
        if let Some(asked) = window.take_autoscroll() {
            keys.wanted.set(Some((index, asked - bounds.origin)));
            window.request_autoscroll(asked);
            let list = self.list.clone();
            window.defer(cx, move |window, _| list.stay_at(asked, window));
        }
        // The list takes it, scrolls, and draws the rows again. What is around the list scrolls to the same control.
        if let Some((_, wanted)) = keys.wanted.get().filter(|(row, _)| *row == index) {
            keys.asked.set(Some(wanted + bounds.origin));
        }
        if let Some(focus) = focus {
            let at = Some((index, focus));
            keys.at.borrow_mut().clone_from(&at);
            if !cx.try_global::<KeyboardIn>().is_some_and(|list| list.0.is(&self.list)) {
                cx.set_global(KeyboardIn(self.list.clone()));
            }
            if *keys.held.borrow() != at {
                // The list is busy until all rows are drawn.
                let list = self.list.clone();
                window.defer(cx, move |window, _| list.hold(window));
            }
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // Tab goes in the order in which things are painted.
        let (before, after) = match &mut self.edge {
            Some((edge, true)) => (None, Some(edge)),
            Some((edge, false)) => (Some(edge), None),
            None => (None, None),
        };
        before.into_iter().for_each(|edge| edge.paint(window, cx));
        self.row.paint(window, cx);
        after.into_iter().for_each(|edge| edge.paint(window, cx));
    }
}

/// A [`LongList`] of what `knox_view` holds, which knows which rows it was laid out for.
pub struct Rows {
    pub list: LongList,
    /// The rows that it was laid out for: where they are in memory. They are kept, so that nothing else gets their place.
    of: Option<Arc<dyn std::any::Any + Send + Sync>>,
}

impl Default for Rows {
    fn default() -> Self {
        Self { list: LongList::new(ListState::new(0, ListAlignment::Top, px(400.))), of: None }
    }
}

impl Rows {
    /// Rows that were not drawn yet are as high as this, as far as the scrollbar knows.
    pub fn of_height(height: f32) -> Self {
        Self { list: LongList::new(ListState::new(0, ListAlignment::Top, px(400.)).with_uniform_item_height(px(height))), of: None }
    }

    /// Before the list is drawn. Other rows keep the place of the list, unless `starts_over`.
    pub fn set<T: Send + Sync + 'static>(&mut self, rows: &Arc<Vec<T>>, more: usize, starts_over: bool) {
        let rows_of: Arc<dyn std::any::Any + Send + Sync> = rows.clone();
        let is_same = self.of.as_ref().is_some_and(|of| Arc::ptr_eq(of, &rows_of)) && self.list.item_count() == rows.len() + more;
        if is_same && !starts_over {
            return;
        }
        let top = self.list.logical_scroll_top();
        self.list.reset(rows.len() + more);
        if !starts_over && top.item_ix < rows.len() {
            self.list.scroll_to(ListOffset { item_ix: top.item_ix, offset_in_item: top.offset_in_item });
        }
        self.of = Some(rows_of);
    }

    /// For rows that all look alike, however often they are made anew.
    pub fn set_count(&mut self, count: usize, starts_over: bool) {
        if starts_over || self.list.item_count() != count {
            self.list.reset(count);
        }
    }

    /// Fills the room that is left in a column.
    pub fn draw(&self, look: &Look, id: &'static str, draw: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static) -> ScrollArea {
        self.list.draw(look, id, draw).flex_1().min_h_0().w_full()
    }
}
