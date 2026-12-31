// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A column of many boxes in a part that scrolls. Only those near the view are drawn, so its length costs nothing.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels, Size, Style, Window, point, px, size,
};

use crate::ui::Ui;
use crate::widgets::Scroll;

/// Above and below the view, so that Tab finds the next box.
const AROUND: Pixels = px(300.);

/// How high the boxes of a page were when they were drawn last.
#[derive(Clone, Default)]
pub(super) struct Heights {
    known: Rc<RefCell<HashMap<u64, Pixels>>>,
    stacks: Rc<RefCell<HashMap<u64, Rc<RefCell<Places>>>>>,
    scroll: Scroll,
}

impl Heights {
    /// The same, for boxes in this part.
    pub(super) fn within(&self, scroll: &Scroll) -> Self {
        Self { scroll: scroll.clone(), ..self.clone() }
    }
}

/// What a box is known by as long as it is there.
pub(super) fn key(of: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    of.hash(&mut hasher);
    hasher.finish()
}

/// Many lengths one after another (a Fenwick tree). It takes few steps to change one, or to find what is at a place.
#[derive(Default)]
struct Sums(Vec<f64>);

impl Sums {
    fn new(lengths: impl Iterator<Item = Pixels>) -> Self {
        let mut sums: Vec<f64> = std::iter::once(0.).chain(lengths.map(|length| f64::from(f32::from(length)))).collect();
        for index in 1..sums.len() {
            let above = index + lowest_bit(index);
            if above < sums.len() {
                sums[above] += sums[index];
            }
        }
        Self(sums)
    }

    fn change(&mut self, index: usize, by: Pixels) {
        let mut index = index + 1;
        while index < self.0.len() {
            self.0[index] += f64::from(f32::from(by));
            index += lowest_bit(index);
        }
    }

    /// Of the first `count`.
    fn of(&self, count: usize) -> Pixels {
        let (mut index, mut sum) = (count, 0.);
        while index > 0 {
            sum += self.0[index];
            index -= lowest_bit(index);
        }
        px(sum as f32)
    }

    /// The one that `place` is in, or how many there are.
    fn at(&self, place: Pixels) -> usize {
        let (mut index, mut left) = (0, f64::from(f32::from(place)));
        let mut step = self.0.len().next_power_of_two();
        while step > 0 {
            if let Some(sum) = self.0.get(index + step).filter(|sum| **sum <= left) {
                (index, left) = (index + step, left - sum);
            }
            step /= 2;
        }
        index
    }
}

fn lowest_bit(index: usize) -> usize {
    index & index.wrapping_neg()
}

/// Where the boxes of a stack are.
#[derive(Default)]
struct Places {
    /// What the boxes were made of. It is kept, so that nothing else gets its place in memory.
    of: Option<Arc<dyn Any + Send + Sync>>,
    keys: Vec<u64>,
    /// With the gap below each.
    heights: Vec<Pixels>,
    sums: Sums,
    /// The box that had the keyboard in the last frame.
    keyboard: Option<usize>,
}

type Draw = Box<dyn Fn(usize, &Ui) -> AnyElement>;

pub(super) struct Stack {
    ui: Ui,
    heights: Heights,
    places: Rc<RefCell<Places>>,
    gap: Pixels,
    draw: Draw,
}

impl Stack {
    /// `count` boxes that are known by their place in the stack `name`. `guess` is the height of one that was not drawn yet.
    pub(super) fn new(ui: &Ui, heights: &Heights, name: impl Hash, count: usize, guess: f32, draw: impl Fn(usize, &Ui) -> AnyElement + 'static) -> Self {
        let name = key(name);
        let stack = Self::empty(ui, heights, name, 0., draw);
        if stack.places.borrow().keys.len() != count {
            stack.place(None, (0..count as u64).map(|index| name.wrapping_add(index)).collect(), guess);
        }
        stack
    }

    /// One box for each of the `keys` of `of`, which are asked for only when it is another one.
    pub(super) fn keyed<T: Send + Sync + 'static>(
        ui: &Ui,
        heights: &Heights,
        name: impl Hash,
        (of, keys): (&Arc<T>, impl FnOnce(&T) -> Vec<u64>),
        (guess, gap): (f32, f32),
        draw: impl Fn(usize, &Ui) -> AnyElement + 'static,
    ) -> Self {
        let stack = Self::empty(ui, heights, key(name), gap, draw);
        let is_same = stack.places.borrow().of.as_ref().is_some_and(|known| std::ptr::addr_eq(Arc::as_ptr(known), Arc::as_ptr(of)));
        if !is_same {
            stack.place(Some(of.clone()), keys(of), guess);
        }
        stack
    }

    fn empty(ui: &Ui, heights: &Heights, name: u64, gap: f32, draw: impl Fn(usize, &Ui) -> AnyElement + 'static) -> Self {
        let places = heights.stacks.borrow_mut().entry(name).or_default().clone();
        Self { ui: ui.clone(), heights: heights.clone(), places, gap: px(gap), draw: Box::new(draw) }
    }

    fn place(&self, of: Option<Arc<dyn Any + Send + Sync>>, keys: Vec<u64>, guess: f32) {
        let known = self.heights.known.borrow();
        let heights: Vec<Pixels> = keys.iter().map(|key| known.get(key).copied().unwrap_or(px(guess)) + self.gap).collect();
        let mut places = self.places.borrow_mut();
        let keyboard = places.keyboard.and_then(|index| places.keys.get(index)).and_then(|key| keys.iter().position(|other| other == key));
        *places = Places { of, keys, sums: Sums::new(heights.iter().copied()), heights, keyboard };
    }

    /// Draws a box, and returns how much higher it is than it was thought to be.
    fn measure(&self, index: usize, width: Pixels, window: &mut Window, cx: &mut App) -> (AnyElement, Pixels) {
        let mut element = (self.draw)(index, &self.ui);
        let height = element.layout_as_root(size(AvailableSpace::Definite(width), AvailableSpace::MinContent), window, cx).height;
        let mut places = self.places.borrow_mut();
        let more = height + self.gap - places.heights[index];
        if more != px(0.) {
            places.heights[index] += more;
            places.sums.change(index, more);
            self.heights.known.borrow_mut().insert(places.keys[index], height);
        }
        (element, more)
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
            let places = self.places.borrow();
            (places.sums.of(places.keys.len()) - self.gap).max(px(0.))
        };
        let id = window.request_measured_layout(Style::default(), move |known: Size<Option<Pixels>>, available, _, _| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(width) => width,
                _ => px(0.),
            });
            size(width, height)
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
        let count = self.places.borrow().keys.len();
        let Some(last) = count.checked_sub(1) else { return Vec::new() };
        let view = window.content_mask().bounds;
        let (first_seen, top, wanted) = {
            let places = self.places.borrow();
            let at = |y: Pixels| places.sums.at((y - bounds.top()).max(px(0.)));
            let first_seen = at(view.top());
            let near = at(view.top() - AROUND)..first_seen;
            // So that Tab comes from outside to the first one, or back to the last one.
            let ends = [0, last];
            // What has the keyboard keeps it out of view, and so does what Tab went to beside it.
            let beside = places.keyboard.map(|index| {
                let top = bounds.top() + places.sums.of(index);
                at(top - AROUND).min(index.saturating_sub(1))..(at(top + AROUND) + 1).max(index + 2).min(count)
            });
            let wanted: Vec<usize> = near.chain(ends).chain(beside.into_iter().flatten()).collect();
            (first_seen, bounds.top() + places.sums.of(first_seen), wanted)
        };
        // In their order, which is also that of Tab.
        let mut drawn = BTreeMap::new();
        let (mut grown, mut is_other) = (px(0.), false);
        let mut draw = |index: usize, window: &mut Window, cx: &mut App| {
            drawn.entry(index).or_insert_with(|| {
                let (element, more) = self.measure(index, bounds.size.width, window, cx);
                if index < first_seen {
                    grown += more
                } else {
                    is_other |= more != px(0.)
                }
                element
            });
        };
        wanted.into_iter().for_each(|index| draw(index, window, cx));
        let (mut index, mut bottom) = (first_seen, top);
        while index < count && bottom < view.bottom() + AROUND {
            draw(index, window, cx);
            bottom += self.places.borrow().heights[index];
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
        // The first box in the view stays where it is.
        let above = self.places.borrow().sums.of(first_seen);
        self.places.borrow_mut().keyboard = None;
        let place = |(index, mut element): (usize, AnyElement)| {
            let top = top + self.places.borrow().sums.of(index) - above;
            if element.prepaint_at(point(bounds.left(), top), window, cx).is_some() {
                self.places.borrow_mut().keyboard = Some(index);
            }
            element
        };
        drawn.into_iter().map(place).collect()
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

#[cfg(test)]
#[test]
fn sums_find_what_is_at_a_place() {
    let lengths: Vec<f32> = (0..100).map(|index| (index % 7) as f32 + 1.).collect();
    let mut sums = Sums::new(lengths.iter().copied().map(px));
    sums.change(40, px(10.));
    let mut top = 0.;
    for (index, length) in lengths.iter().enumerate() {
        let length = length + if index == 40 { 10. } else { 0. };
        assert_eq!(sums.of(index), px(top));
        assert_eq!((sums.at(px(top)), sums.at(px(top + length - 0.5))), (index, index));
        top += length;
    }
    assert_eq!((sums.at(px(top)), sums.at(px(-1.)), Sums::default().at(px(1.))), (100, 0, 0));
}
