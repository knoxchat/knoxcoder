use crate::{Overflow, Pixels, Point, ScrollDelta, Size, point, px};

impl ScrollDelta {
    /// Converts this scroll delta into pixels for the target scroll viewport.
    /// Horizontal pages scale with the viewport width, and vertical pages with its height.
    pub fn pixel_delta_for_viewport(
        &self,
        line_height: Pixels,
        viewport: Size<Pixels>,
    ) -> Point<Pixels> {
        match self {
            Self::Pages(delta) => point(viewport.width * delta.x, viewport.height * delta.y),
            _ => self.pixel_delta(line_height),
        }
    }
}

pub(crate) fn is_precise(delta: ScrollDelta) -> bool {
    matches!(delta, ScrollDelta::Pixels(_))
}

pub(crate) fn pixel_step(delta: Point<f32>, line_height: Pixels) -> Point<Pixels> {
    point(line_height * delta.x, line_height * delta.y)
}

pub(crate) fn coalesce_steps(a: Point<f32>, b: Point<f32>) -> Point<f32> {
    let coalesce_axis = |a: f32, b: f32| if a.signum() == b.signum() { a + b } else { b };
    point(coalesce_axis(a.x, b.x), coalesce_axis(a.y, b.y))
}

pub(crate) fn div_delta(
    delta: ScrollDelta,
    line_height: Pixels,
    mut viewport: Size<Pixels>,
    overflow: Point<Overflow>,
    restrict_scroll_to_axis: bool,
) -> Point<Pixels> {
    if !restrict_scroll_to_axis && matches!(delta, ScrollDelta::Pages(_)) {
        // A wheel step redirected to the only scrollable axis uses that axis's page size.
        match (overflow.x, overflow.y) {
            (Overflow::Scroll, y) if y != Overflow::Scroll => viewport.height = viewport.width,
            (x, Overflow::Scroll) if x != Overflow::Scroll => viewport.width = viewport.height,
            _ => {}
        }
    }
    delta.pixel_delta_for_viewport(line_height, viewport)
}

pub(crate) fn div_offset(
    offset: Point<Pixels>,
    delta: ScrollDelta,
    pixels: Point<Pixels>,
    max: Point<Pixels>,
) -> Point<Pixels> {
    if matches!(delta, ScrollDelta::Pages(_)) {
        // Clamp page steps before repaint so an immediate reversal starts from the edge.
        let step = |offset: Pixels, delta: Pixels, max: Pixels| {
            if delta == Pixels::ZERO {
                offset
            } else {
                (offset.clamp(-max, Pixels::ZERO) + delta).clamp(-max, Pixels::ZERO)
            }
        };
        point(
            step(offset.x, pixels.x, max.x),
            step(offset.y, pixels.y, max.y),
        )
    } else {
        offset + pixels
    }
}

#[derive(Default)]
pub(crate) struct ListWheelScroll {
    delta: ScrollDelta,
    base: Option<Pixels>,
    top: Option<Pixels>,
}

impl ListWheelScroll {
    pub(crate) fn accumulate(&mut self, delta: ScrollDelta) {
        if matches!(delta, ScrollDelta::Pages(_)) || matches!(self.delta, ScrollDelta::Pages(_)) {
            // Page steps start from the actual, clamped offset. When another
            // input unit takes over, coalesce that run from the same offset.
            self.base = self.top;
            self.delta = delta;
        } else {
            self.delta = self.delta.coalesce(delta);
        }
    }

    pub(crate) fn pixel_delta(&self, viewport: Size<Pixels>) -> Pixels {
        self.delta.pixel_delta_for_viewport(px(20.), viewport).y
    }

    pub(crate) fn scroll_top(
        &mut self,
        delta_y: Pixels,
        scroll_max: Pixels,
        initial_top: impl FnOnce() -> Pixels,
    ) -> Pixels {
        let base = self.base.unwrap_or_else(initial_top);
        let top = (base - delta_y).clamp(Pixels::ZERO, scroll_max);
        self.top = Some(top);
        top
    }
}

pub(crate) fn inspector_depth_delta(delta: ScrollDelta) -> f32 {
    // This should be kept in sync with SCROLL_LINES in x11 platform.
    const SCROLL_LINES: f32 = 3.0;
    const SCROLL_PIXELS_PER_LAYER: f32 = 36.0;
    match delta {
        ScrollDelta::Pages(pages) => pages.y,
        delta => {
            f32::from(
                delta
                    .pixel_delta(px(SCROLL_PIXELS_PER_LAYER / SCROLL_LINES))
                    .y,
            ) / SCROLL_PIXELS_PER_LAYER
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        AppContext, Context, Element, InteractiveElement, IntoElement, ListAlignment, ListState,
        ParentElement, Render, ScrollDelta, ScrollEvent, ScrollHandle, StatefulInteractiveElement,
        Styled, TestAppContext, VisualTestContext, Window, div, list, point, px, size,
    };

    fn wheel(cx: &mut VisualTestContext, detents: f32) {
        cx.simulate_event(ScrollEvent {
            position: point(px(20.), px(20.)),
            delta: ScrollDelta::Pages(point(0., detents)),
            ..Default::default()
        });
    }

    #[crate::test]
    fn page_wheel_scrolls_div_by_its_small_viewport_and_fractional_detents(
        cx: &mut TestAppContext,
    ) {
        struct Scroller(ScrollHandle);

        impl Render for Scroller {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .id("scroller")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.0)
                    .child(div().h(px(256.)).flex_shrink_0())
            }
        }

        let cx = cx.add_empty_window();
        let handle = ScrollHandle::new();
        cx.draw(point(px(0.), px(0.)), size(px(100.), px(64.)), |_, cx| {
            cx.new(|_| Scroller(handle.clone())).into_any_element()
        });

        wheel(cx, -1.);
        assert_eq!(handle.offset().y, px(-64.));
        wheel(cx, -0.25);
        assert_eq!(handle.offset().y, px(-80.));
    }

    #[crate::test]
    fn page_wheel_scrolls_list_by_its_small_viewport_and_fractional_detents(
        cx: &mut TestAppContext,
    ) {
        struct Scroller(ListState);

        impl Render for Scroller {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                list(self.0.clone(), |_, _, _| div().h(px(20.)).into_any()).size_full()
            }
        }

        let cx = cx.add_empty_window();
        let state = ListState::new(20, ListAlignment::Top, px(400.));
        cx.draw(point(px(0.), px(0.)), size(px(100.), px(64.)), |_, cx| {
            cx.new(|_| Scroller(state.clone())).into_any_element()
        });

        wheel(cx, -1.);
        assert_eq!(state.scroll_px_offset_for_scrollbar().y, px(-64.));
        wheel(cx, -0.25);
        assert_eq!(state.scroll_px_offset_for_scrollbar().y, px(-80.));
    }
}
