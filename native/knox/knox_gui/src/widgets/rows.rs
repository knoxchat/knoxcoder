// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A long list that knows which rows it was laid out for.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Div, FocusHandle, InteractiveElement, ListAlignment, ListOffset, ListState, ParentElement, Pixels, Stateful, Styled, Window, div, list, px,
};

use super::scrollbar;
use crate::look::Look;

/// A long list that `knox_view` holds. Only those in view are drawn.
pub struct Rows {
    pub list: ListState,
    grabbed: Rc<Cell<Option<Pixels>>>,
    /// The rows that it was laid out for: where they are in memory. They are kept, so that nothing else gets their place.
    of: Option<Arc<dyn std::any::Any + Send + Sync>>,
}

impl Default for Rows {
    fn default() -> Self {
        Self { list: ListState::new(0, ListAlignment::Top, px(400.)), grabbed: Rc::default(), of: None }
    }
}

impl Rows {
    /// Rows that were not drawn yet are as high as this, as far as the scrollbar knows.
    pub fn of_height(height: f32) -> Self {
        Self { list: ListState::new(0, ListAlignment::Top, px(400.)).with_uniform_item_height(px(height)), ..Self::default() }
    }

    /// Before the list is drawn. Other rows keep the place of the list, unless `starts_over`. Returns whether the rows are others.
    pub fn set<T: Send + Sync + 'static>(&mut self, rows: &Arc<Vec<T>>, more: usize, starts_over: bool) -> bool {
        let rows_of: Arc<dyn std::any::Any + Send + Sync> = rows.clone();
        let is_same = self.of.as_ref().is_some_and(|of| Arc::ptr_eq(of, &rows_of)) && self.list.item_count() == rows.len() + more;
        if is_same && !starts_over {
            return false;
        }
        let top = self.list.logical_scroll_top();
        self.list.reset(rows.len() + more);
        if !starts_over && top.item_ix < rows.len() {
            self.list.scroll_to(ListOffset { item_ix: top.item_ix, offset_in_item: top.offset_in_item });
        }
        self.of = Some(rows_of);
        true
    }

    /// After [`Self::set`] returned `true`. This row has fields: it goes on to take keys while one of them has the keyboard and the user
    /// scrolls it out of view. `focus` is tracked by the row.
    pub fn keep(&self, row: usize, focus: &FocusHandle) {
        let top = self.list.logical_scroll_top();
        self.list.splice_focusable(row..row + 1, [Some(focus.clone())]);
        self.list.scroll_to(top);
    }

    /// For rows that all look alike, however often they are made anew.
    pub fn set_count(&mut self, count: usize, starts_over: bool) {
        if starts_over || self.list.item_count() != count {
            self.list.reset(count);
        }
    }

    /// Fills the room that is left in a column.
    pub fn draw(&self, look: &Look, id: &'static str, draw: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static) -> Stateful<Div> {
        div().id(id).relative().flex_1().min_h_0().w_full().child(list(self.list.clone(), draw).size_full()).child(scrollbar(look, &self.list, &self.grabbed))
    }
}
