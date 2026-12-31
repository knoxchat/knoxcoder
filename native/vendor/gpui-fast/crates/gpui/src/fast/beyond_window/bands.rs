//! Which part of a frame each popup drew: its band.
//!
//! Every popup a frame shows has a band, a small number held by the popup
//! for as long as it is drawn. The frame records where it switched band in
//! the sequences it builds — its scene's paint operations and its mouse
//! listeners — and a primitive painted in band `b` gets a draw order of
//! `b << BAND_SHIFT` plus the order the bounds tree gives it. So once the
//! scene is sorted, each popup's primitives are the tail of every primitive
//! array, above the window's and below the next band's: presenting draws the
//! window from the same scene with the tails cut off for the while
//! ([`split_tails`]), and copies out only each popup's own operations.
//!
//! A view drawn again from last frame carries the switches it made along
//! with its operations and listeners ([`reuse_paint`]), so a popup inside
//! it keeps its band without being prepainted.

use std::ops::Range;

use crate::{
    Bounds, DrawOrder, MonochromeSprite, PaintSurface, PaintedPath, PolychromeSprite, Quad,
    ScaledPixels, Scene, Shadow, SubpixelSprite, Underline, Window,
    window::{DrawPhase, PaintIndex, PrepaintStateIndex},
};

/// How far a band's draw orders are shifted: the window's own orders stay
/// below `1 << BAND_SHIFT`, far above the depth any frame stacks to.
pub(crate) const BAND_SHIFT: u32 = 24;

/// The most popups a window shows at once: bands `1..=MAX_BANDS`.
pub(crate) const MAX_BANDS: u32 = (u32::MAX >> BAND_SHIFT) - 1;

/// Where a sequence the frame builds switched band, as `(index, band)`
/// pairs in increasing index order; band 0, the window, before the first.
#[derive(Clone, Debug, Default)]
pub(crate) struct Starts(Vec<(usize, u32)>);

impl Starts {
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The band the next item goes in.
    pub(crate) fn current(&self) -> u32 {
        self.0.last().map_or(0, |(_, band)| *band)
    }

    /// Puts the items from `index` on in `band`.
    pub(crate) fn switch_to(&mut self, index: usize, band: u32) {
        if self.current() == band {
            return;
        }
        match self.0.last_mut() {
            // Nothing was added in the band switched to last.
            Some(last) if last.0 == index => {
                last.1 = band;
                if self.0.len() >= 2 && self.0[self.0.len() - 2].1 == band {
                    self.0.pop();
                }
            }
            _ => self.0.push((index, band)),
        }
        if self.0.first().is_some_and(|(_, band)| *band == 0) {
            self.0.remove(0);
        }
    }

    /// The band of the item at `index`.
    #[inline]
    pub(crate) fn band_at(&self, index: usize) -> u32 {
        if self.0.is_empty() {
            return 0;
        }
        match self.0.partition_point(|(start, _)| *start <= index) {
            0 => 0,
            after => self.0[after - 1].1,
        }
    }

    /// Each stretch of the first `len` items that a popup's band holds, as
    /// `(band, range)` in order.
    pub(crate) fn popup_ranges(
        &self,
        len: usize,
    ) -> impl Iterator<Item = (u32, Range<usize>)> + '_ {
        self.0
            .iter()
            .enumerate()
            .filter_map(move |(index, (start, band))| {
                let end = self
                    .0
                    .get(index + 1)
                    .map_or(len, |(next, _)| *next)
                    .min(len);
                (*band != 0 && *start < end).then_some((*band, *start..end))
            })
    }

    /// Takes in the switches `previous` made within `range`, which the frame
    /// draws again from `offset` on, and goes back to the current band after
    /// them.
    fn reuse(&mut self, previous: &Starts, range: Range<usize>, offset: usize) {
        if previous.0.is_empty() || range.is_empty() {
            return;
        }
        let first = previous
            .0
            .partition_point(|(start, _)| *start < range.start);
        let last = previous.0.partition_point(|(start, _)| *start < range.end);
        if first == last {
            return;
        }
        let current = self.current();
        for &(start, band) in &previous.0[first..last] {
            self.switch_to(start - range.start + offset, band);
        }
        self.switch_to(offset + range.len(), current);
    }
}

/// The [`Scene`] field: what the frame's popups drew.
#[derive(Default)]
pub(crate) struct ScenePopups {
    /// The band of each paint operation.
    pub(crate) operations: Starts,
    /// The band of each mouse listener of the frame.
    pub(crate) listeners: Starts,
    /// The band of each hitbox of the frame.
    pub(crate) hitboxes: Starts,
    /// The operations drawn again from last frame, while any popup is drawn.
    pub(crate) reused: Vec<Range<usize>>,
    /// The band every operation goes in, whatever `operations` says, while
    /// [`crate::fast::rounded_clip_scene::compile`] inserts again what the
    /// scene painted.
    pub(crate) forced: Option<u32>,
}

impl ScenePopups {
    pub(crate) fn clear(&mut self) {
        self.operations.clear();
        self.listeners.clear();
        self.hitboxes.clear();
        self.reused.clear();
        self.forced = None;
    }

    /// Whether every operation in `ranges` was drawn again from last frame.
    pub(crate) fn all_reused(&self, ranges: &[Range<usize>]) -> bool {
        ranges.iter().all(|range| {
            self.reused
                .iter()
                .any(|reused| reused.start <= range.start && range.end <= reused.end)
        })
    }
}

/// The draw order of what the scene paints at operation `index`, over
/// `bounds`: the bounds tree's, in the band the operation is in.
#[inline]
pub(crate) fn order(scene: &mut Scene, bounds: Bounds<ScaledPixels>, index: usize) -> DrawOrder {
    let order = scene.primitive_bounds.insert(bounds);
    debug_assert!(
        order < 1 << BAND_SHIFT,
        "a draw order reaches the popup bands"
    );
    let popups = &scene.fast_popups;
    let band = match popups.forced {
        Some(band) => band,
        None => popups.operations.band_at(index),
    };
    order + (band << BAND_SHIFT)
}

/// Starts drawing `band`, painting what follows into it.
pub(crate) fn switch_to(window: &mut Window, band: u32) {
    let operations = window.next_frame.scene.len();
    let listeners = window.next_frame.mouse_listeners.len();
    let popups = &mut window.next_frame.scene.fast_popups;
    popups.operations.switch_to(operations, band);
    popups.listeners.switch_to(listeners, band);
}

/// The band painting goes in now.
pub(crate) fn current(window: &Window) -> u32 {
    window.next_frame.scene.fast_popups.operations.current()
}

/// Forwarded to as the frame draws `range` of last frame again: the band
/// switches in it come along.
pub(crate) fn reuse_paint(window: &mut Window, range: &Range<PaintIndex>) {
    let previous = &window.rendered_frame.scene.fast_popups;
    if previous.operations.is_empty() && window.next_frame.scene.fast_popups.operations.is_empty() {
        return;
    }
    let operations = range.start.scene_index..range.end.scene_index;
    let listeners = range.start.mouse_listeners_index..range.end.mouse_listeners_index;
    let operations_offset = window.next_frame.scene.len();
    let listeners_offset = window.next_frame.mouse_listeners.len();
    let popups = &mut window.next_frame.scene.fast_popups;
    popups
        .operations
        .reuse(&previous.operations, operations.clone(), operations_offset);
    popups
        .listeners
        .reuse(&previous.listeners, listeners, listeners_offset);
    popups
        .reused
        .push(operations_offset..operations_offset + operations.len());
}

/// Forwarded to as the frame prepaints `range` of last frame again: the
/// band switches of its hitboxes come along.
pub(crate) fn reuse_prepaint(window: &mut Window, range: &Range<PrepaintStateIndex>) {
    let previous = &window.rendered_frame.scene.fast_popups.hitboxes;
    if previous.is_empty() && window.next_frame.scene.fast_popups.hitboxes.is_empty() {
        return;
    }
    let offset = window.next_frame.hitboxes.len();
    window.next_frame.scene.fast_popups.hitboxes.reuse(
        previous,
        range.start.hitboxes_index..range.end.hitboxes_index,
        offset,
    );
}

/// Prepaints what follows into `band`, returning the band it was in.
pub(crate) fn switch_prepaint_to(window: &mut Window, band: u32) -> u32 {
    let hitboxes = window.next_frame.hitboxes.len();
    let starts = &mut window.next_frame.scene.fast_popups.hitboxes;
    let previous = starts.current();
    starts.switch_to(hitboxes, band);
    previous
}

/// The band what is prepainted now goes in.
pub(crate) fn prepaint_band(window: &Window) -> u32 {
    window.next_frame.scene.fast_popups.hitboxes.current()
}

/// What [`enter_gap`] puts back.
pub(crate) enum GapBand {
    Kept,
    Paint(u32),
    Prepaint {
        band: u32,
        previous: u32,
        deferred: usize,
    },
}

/// A view nested in one drawn again from last frame is built again where it
/// was, which was in popup `band`: what it draws goes there, and while it
/// prepaints, it is inside that popup.
pub(crate) fn enter_gap(window: &mut Window, band: u32) -> GapBand {
    let phase = window.invalidator.inner.borrow().draw_phase;
    match phase {
        DrawPhase::Paint if current(window) != band => {
            let previous = current(window);
            switch_to(window, band);
            GapBand::Paint(previous)
        }
        DrawPhase::Prepaint if band != 0 || prepaint_band(window) != 0 => {
            let previous = switch_prepaint_to(window, band);
            GapBand::Prepaint {
                band,
                previous,
                deferred: window.next_frame.deferred_draws.len(),
            }
        }
        _ => GapBand::Kept,
    }
}

/// Puts back what [`enter_gap`] changed.
pub(crate) fn leave_gap(window: &mut Window, gap: GapBand) {
    match gap {
        GapBand::Kept => {}
        GapBand::Paint(previous) => switch_to(window, previous),
        GapBand::Prepaint {
            band,
            previous,
            deferred,
        } => {
            switch_prepaint_to(window, previous);
            if band != 0 {
                super::note_deferred(window, deferred, band);
            }
        }
    }
}

/// The primitives of every popup band, cut off a finished scene's arrays.
#[derive(Default)]
pub(crate) struct Tails {
    shadows: Vec<Shadow>,
    quads: Vec<Quad>,
    paths: Vec<PaintedPath>,
    underlines: Vec<Underline>,
    monochrome_sprites: Vec<MonochromeSprite>,
    subpixel_sprites: Vec<SubpixelSprite>,
    polychrome_sprites: Vec<PolychromeSprite>,
    surfaces: Vec<PaintSurface>,
}

/// Cuts the primitives of every popup band off `scene`'s arrays, leaving the
/// window's, which the arrays, sorted by draw order, start with.
pub(crate) fn split_tails(scene: &mut Scene) -> Tails {
    fn split<T>(items: &mut Vec<T>, order: impl Fn(&T) -> DrawOrder) -> Vec<T> {
        let at = items.partition_point(|item| order(item) < 1 << BAND_SHIFT);
        items.split_off(at)
    }
    Tails {
        shadows: split(&mut scene.shadows, |shadow| shadow.order),
        quads: split(&mut scene.quads, |quad| quad.order),
        paths: split(&mut scene.paths, |path| path.order),
        underlines: split(&mut scene.underlines, |underline| underline.order),
        monochrome_sprites: split(&mut scene.monochrome_sprites, |sprite| sprite.order),
        subpixel_sprites: split(&mut scene.subpixel_sprites, |sprite| sprite.order),
        polychrome_sprites: split(&mut scene.polychrome_sprites, |sprite| sprite.order),
        surfaces: split(&mut scene.surfaces, |surface| surface.order),
    }
}

/// Puts back what [`split_tails`] cut off.
pub(crate) fn restore_tails(scene: &mut Scene, mut tails: Tails) {
    scene.shadows.append(&mut tails.shadows);
    scene.quads.append(&mut tails.quads);
    scene.paths.append(&mut tails.paths);
    scene.underlines.append(&mut tails.underlines);
    scene
        .monochrome_sprites
        .append(&mut tails.monochrome_sprites);
    scene.subpixel_sprites.append(&mut tails.subpixel_sprites);
    scene
        .polychrome_sprites
        .append(&mut tails.polychrome_sprites);
    scene.surfaces.append(&mut tails.surfaces);
}

#[cfg(test)]
mod tests {
    use super::Starts;

    #[test]
    fn starts_record_switches_and_collapse_empty_bands() {
        let mut starts = Starts::default();
        starts.switch_to(0, 0);
        assert!(starts.is_empty());
        starts.switch_to(3, 1);
        starts.switch_to(3, 2);
        starts.switch_to(5, 0);
        assert_eq!(starts.0, vec![(3, 2), (5, 0)]);
        starts.switch_to(7, 1);
        starts.switch_to(7, 0);
        assert_eq!(starts.0, vec![(3, 2), (5, 0)]);
        assert_eq!(starts.band_at(2), 0);
        assert_eq!(starts.band_at(3), 2);
        assert_eq!(starts.band_at(4), 2);
        assert_eq!(starts.band_at(5), 0);
        assert_eq!(starts.popup_ranges(9).collect::<Vec<_>>(), vec![(2, 3..5)]);
    }

    #[test]
    fn reuse_copies_switches_inside_the_range_and_restores_the_band() {
        let mut previous = Starts::default();
        previous.switch_to(2, 1);
        previous.switch_to(6, 0);
        previous.switch_to(8, 2);
        let mut starts = Starts::default();
        // The range 1..7 of last frame, drawn again from 10 on.
        starts.reuse(&previous, 1..7, 10);
        assert_eq!(starts.0, vec![(11, 1), (15, 0)]);
        // A range inside band 2, while band 2 is current: nothing to copy.
        let mut starts = Starts::default();
        starts.switch_to(4, 2);
        starts.reuse(&previous, 9..12, 4);
        assert_eq!(starts.0, vec![(4, 2)]);
    }
}
