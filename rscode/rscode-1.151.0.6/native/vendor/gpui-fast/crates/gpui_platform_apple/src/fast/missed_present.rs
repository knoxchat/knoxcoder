//! Presents that got no drawable (longbridge/gpui-kit#4418).
//!
//! `CAMetalLayer::nextDrawable` returns nil when all of the layer's drawables
//! are still held by the compositor and none frees up within its timeout
//! (about a second), for example while the window is covered or the window
//! server is busy. Upstream logs the failure and returns, but the frame still
//! counts as presented: the display link pauses when nothing re-renders, and a
//! window whose content did not change stays on the stale frame until
//! something else asks for one.
//!
//! The renderer records the miss here. The macOS window then keeps its display
//! link ticking, and the next tick asks GPUI to present the latest frame again
//! (`RequestFrameOptions::require_presentation`) even if nothing re-rendered.

use std::cell::Cell;

use objc2_core_foundation::CGSize;
use objc2_quartz_core::CAMetalLayer;

use crate::metal_renderer::MetalRenderer;

/// Whether the renderer's last present got no drawable. Held by
/// `MetalRenderer::fast_missed_present`.
#[derive(Default)]
pub(crate) struct MissedPresent(Cell<bool>);

/// Records that `nextDrawable` returned nil for `layer`.
pub(crate) fn no_drawable(missed: &MissedPresent, layer: &CAMetalLayer) {
    note_no_drawable(missed, layer.drawableSize());
}

/// A layer without pixels (a zero-sized window) never gets a drawable, so
/// trying again would only fail again; that is not a miss.
fn note_no_drawable(missed: &MissedPresent, drawable_size: CGSize) {
    missed
        .0
        .set(drawable_size.width >= 1. && drawable_size.height >= 1.);
}

/// Records that the renderer got a drawable and is presenting this frame.
pub(crate) fn got_drawable(missed: &MissedPresent) {
    missed.0.set(false);
}

impl MetalRenderer {
    /// Whether the last present got no drawable, so the latest frame has yet
    /// to reach the screen. Stays set until a later present gets a drawable.
    pub fn fast_missed_present(&self) -> bool {
        self.fast_missed_present.0.get()
    }
}

#[cfg(test)]
mod tests {
    use objc2_core_foundation::CGSize;

    use super::{MissedPresent, got_drawable, note_no_drawable};

    #[test]
    fn a_miss_lasts_until_a_present_gets_a_drawable() {
        let missed = MissedPresent::default();
        assert!(!missed.0.get());

        note_no_drawable(&missed, CGSize::new(800., 600.));
        assert!(missed.0.get(), "a sized layer without a drawable missed");
        note_no_drawable(&missed, CGSize::new(800., 600.));
        assert!(missed.0.get(), "a second miss keeps it missed");

        got_drawable(&missed);
        assert!(!missed.0.get(), "a present with a drawable clears the miss");
    }

    #[test]
    fn a_layer_without_pixels_does_not_miss() {
        let missed = MissedPresent::default();
        note_no_drawable(&missed, CGSize::new(0., 600.));
        assert!(!missed.0.get());
        note_no_drawable(&missed, CGSize::new(800., 0.));
        assert!(!missed.0.get());
    }
}
