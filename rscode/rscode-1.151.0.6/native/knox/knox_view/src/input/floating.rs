// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Where the panel of a picker is placed (`knoxGuiInput/floating.ts`).

const OFFSET: f64 = 6.;
const PADDING: f64 = 8.;
const MAX_WIDTH: f64 = 420.;
const MAX_HEIGHT_RATIO: f64 = 0.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Above,
    Below,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelPosition {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub max_height: f64,
    pub side: Side,
}

/// Below the caret unless that is in the last third of the window; on the other side when the panel only fits there.
/// `anchor` is the left, top and bottom of the caret.
pub fn panel_position(anchor: (f64, f64, f64), viewport: (f64, f64), content_height: f64) -> PanelPosition {
    let (anchor_left, anchor_top, anchor_bottom) = anchor;
    let (viewport_width, viewport_height) = viewport;
    let width = (viewport_width - PADDING * 2.).min(MAX_WIDTH).max(0.);
    let above = (anchor_top - OFFSET - PADDING).max(0.);
    let below = (viewport_height - anchor_bottom - OFFSET - PADDING).max(0.);
    let cap = (viewport_height * MAX_HEIGHT_RATIO).max(0.);
    let wanted = content_height.min(cap);
    let prefers_above = viewport_height > 0. && viewport_height - anchor_bottom < viewport_height / 3.;
    let is_above = if prefers_above { wanted <= above || below <= above } else { wanted > below && above > below };
    let max_height = if is_above { above } else { below }.min(cap);
    PanelPosition {
        left: anchor_left.min(viewport_width - PADDING - width).max(PADDING),
        top: if is_above { anchor_top - OFFSET - content_height.min(max_height) } else { anchor_bottom + OFFSET },
        width,
        max_height,
        side: if is_above { Side::Above } else { Side::Below },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_takes_the_side_with_room() {
        let position = |top: f64, content| panel_position((500., top, top + 20.), (600., 600.), content);
        let below = position(100., 200.);
        assert_eq!((below.side, below.top, below.left, below.width, below.max_height), (Side::Below, 126., 172., 420., 240.));
        let above = position(500., 200.);
        assert_eq!((above.side, above.top, above.max_height), (Side::Above, 294., 240.));
        // Two thirds down there is more room above for a tall list.
        assert_eq!(position(370., 300.).side, Side::Above);
        assert_eq!(panel_position((0., 5., 20.), (100., 0.), 50.).side, Side::Below);
    }
}
