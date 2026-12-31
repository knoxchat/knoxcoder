// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A column of many boxes in a part that scrolls. Only those near the view are drawn, so its length costs nothing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels, Size, Style, Window, point, px, size,
};

use crate::ui::Ui;
use crate::widgets::Scroll;

/// Above and below the view, so that Tab finds the next box.
const AROUND: f32 = 300.;

/// How high the boxes were when they were drawn last.
#[derive(Clone, Default)]
pub(super) struct Heights {
    known: Rc<RefCell<HashMap<u64, f32>>>,
    scroll: Scroll,
}

impl Heights {
    /// The same, for boxes in this part.
    pub(super) fn within(&self, scroll: &Scroll) -> Self {
        Self { known: self.known.clone(), scroll: scroll.clone() }
    }
}

/// What a box is known by as long as it is there.
pub(super) fn key(of: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    of.hash(&mut hasher);
    hasher.finish()
}

type Draw = Box<dyn Fn(usize, &Ui) -> AnyElement>;

pub(super) struct Stack {
    ui: Ui,
    keys: Rc<Vec<u64>>,
    heights: Heights,
    gap: f32,
    guess: f32,
    draw: Draw,
}

impl Stack {
    /// One box for each of `keys`. `guess` is the height of one that was not drawn yet.
    pub(super) fn new(ui: &Ui, heights: &Heights, keys: Vec<u64>, guess: f32, draw: impl Fn(usize, &Ui) -> AnyElement + 'static) -> Self {
        Self { ui: ui.clone(), keys: Rc::new(keys), heights: heights.clone(), gap: 0., guess, draw: Box::new(draw) }
    }

    /// `count` boxes that are known by their place in the part `name`.
    pub(super) fn numbered(ui: &Ui, heights: &Heights, name: &str, count: usize, guess: f32, draw: impl Fn(usize, &Ui) -> AnyElement + 'static) -> Self {
        let name = key(name);
        Self::new(ui, heights, (0..count as u64).map(|index| name.wrapping_add(index)).collect(), guess, draw)
    }

    pub(super) fn gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self
    }
}

impl Element for Stack {
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, _: &mut App) -> (LayoutId, ()) {
        let height = {
            let heights = self.heights.known.borrow();
            let boxes: f32 = self.keys.iter().map(|key| heights.get(key).copied().unwrap_or(self.guess)).sum();
            boxes + self.gap * self.keys.len().saturating_sub(1) as f32
        };
        let id = window.request_measured_layout(Style::default(), move |known: Size<Option<Pixels>>, available, _, _| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(width) => width,
                _ => px(0.),
            });
            size(width, px(height))
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let view = window.content_mask().bounds;
        let (from, to) = (view.top() - px(AROUND), view.bottom() + px(AROUND));
        let room = size(AvailableSpace::Definite(bounds.size.width), AvailableSpace::MinContent);
        let (gap, mut top, mut index, mut above) = (px(self.gap), bounds.top(), 0, Vec::new());
        while let Some(key) = self.keys.get(index) {
            let height = px(self.heights.known.borrow().get(key).copied().unwrap_or(self.guess));
            if top + height > view.top() {
                break;
            }
            if top + height > from {
                above.push(index);
            }
            top += height + gap;
            index += 1;
        }
        let measure = |index: usize, window: &mut Window, cx: &mut App| {
            let mut element = (self.draw)(index, &self.ui);
            let height = element.layout_as_root(room, window, cx).height;
            let before = self.heights.known.borrow_mut().insert(self.keys[index], height.into());
            (element, height, height - px(before.unwrap_or(self.guess)))
        };
        // Up from the first box in the view, which stays where it is.
        let (mut placed, mut bottom, mut grown) = (Vec::new(), top, px(0.));
        for index in above.into_iter().rev() {
            let (element, height, more) = measure(index, window, cx);
            bottom -= height + gap;
            grown += more;
            placed.push((element, bottom));
        }
        placed.reverse();
        let mut is_other = false;
        while index < self.keys.len() && top < to {
            let (element, height, more) = measure(index, window, cx);
            placed.push((element, top));
            is_other |= more != px(0.);
            top += height + gap;
            index += 1;
        }
        if grown != px(0.) {
            self.heights.scroll.grew(grown, window, cx);
        }
        if is_other {
            // What is below has its right place in the next frame.
            let view = window.current_view();
            window.defer(cx, move |_, cx| cx.notify(view));
        }
        // In their order, which is also that of Tab.
        let drawn = placed.into_iter().map(|(mut element, top)| {
            element.prepaint_at(point(bounds.left(), top), window, cx);
            element
        });
        drawn.collect()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        drawn: &mut Vec<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for element in drawn {
            element.paint(window, cx);
        }
    }
}
