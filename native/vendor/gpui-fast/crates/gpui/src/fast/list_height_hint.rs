//! A list's item height hint, kept for the items it makes after the first.
//!
//! Upstream's `ListState::with_uniform_item_height` and
//! `reset_with_uniform_height` give the items the list holds then a height
//! hint, so the scrollbar is sized before they are measured. The items spliced
//! in later, and the items a change of width makes unmeasured, got none: they
//! counted for nothing until measured. A paged list asks for its next page when
//! it is within a viewport of its end; with the content ending where the
//! measured rows end, a page appended to it was worth nothing, and the list was
//! "near the end" again at once, whatever the position.
//!
//! Here the state keeps the hint it was given ([`set`]), and every item it
//! makes unmeasured from then on takes it ([`size_hint`]). A list that was
//! never given a hint is as it was.
//!
//! The list calls in here from hooks in `elements/list.rs`: [`set`] where it
//! applies a uniform height, and [`size_hint`] where it makes unmeasured items,
//! in `splice` and where a change of width forgets every height.

use crate::{Pixels, Size, StateInner, px};

/// The height (a hint, not a measurement) an item has until it is measured,
/// held by the list's state once it was given one.
#[derive(Default)]
pub(crate) struct ItemHeightHint(Option<Pixels>);

/// Makes `height` the hint of the items `state` makes from here on.
pub(crate) fn set(state: &mut StateInner, height: Pixels) {
    state.fast_item_height_hint.0 = Some(height);
}

/// What a new item, or one whose height is forgotten, is given as its size
/// until it is measured: the state's height hint, if it has one.
pub(crate) fn size_hint(state: &StateInner) -> Option<Size<Pixels>> {
    state.fast_item_height_hint.0.map(|height| Size {
        width: px(0.),
        height,
    })
}
