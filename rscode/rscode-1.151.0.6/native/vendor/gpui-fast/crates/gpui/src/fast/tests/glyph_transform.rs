//! `fast/glyph_transform.rs`: glyphs painted by `ShapedLine::paint_transformed`
//! or inside `Window::with_glyph_transformation` carry its transformation, are not
//! culled by where they sit on their line, and glyphs painted outside it are
//! upstream's.

use std::sync::Arc;

use super::oracle::GlyphBoxTextSystem;
use crate::{
    App, AppContext as _, Bounds, ContentMask, Context, IntoElement, NoopTextSystem, Pixels, Point,
    Radians, Render, ScaledPixels, Styled as _, TestAppContext, TextAlign, TextRun,
    TransformationMatrix, Window, canvas, point, px, size,
};

/// Paints "AB" at `origin`, clipped to the window's top-left 100 px square,
/// under each transformation of `transformations` nested in turn.
struct Label {
    origin: Point<Pixels>,
    transformations: Vec<TransformationMatrix>,
}

impl Render for Label {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let origin = self.origin;
        let transformations = self.transformations.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                let mask = ContentMask {
                    bounds: Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.))),
                };
                window.with_content_mask(Some(mask), |window| {
                    paint_nested(window, cx, origin, &transformations);
                });
            },
        )
        .size_full()
    }
}

fn paint_nested(
    window: &mut Window,
    cx: &mut App,
    origin: Point<Pixels>,
    transformations: &[TransformationMatrix],
) {
    match transformations.split_first() {
        Some((first, rest)) if !rest.is_empty() => window
            .with_glyph_transformation(*first, |window| paint_nested(window, cx, origin, rest)),
        last => {
            let text = "AB";
            let run = TextRun {
                len: text.len(),
                font: window.text_style().font(),
                color: crate::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window
                .text_system()
                .shape_line(text.into(), px(8.), &[run], None);
            match last {
                // The innermost transformation goes through the public method.
                Some((transformation, _)) => line.paint_transformed(
                    origin,
                    px(10.),
                    TextAlign::Left,
                    None,
                    *transformation,
                    window,
                    cx,
                ),
                None => line.paint(origin, px(10.), TextAlign::Left, None, window, cx),
            }
            .expect("paint");
        }
    }
}

/// The transformation of every glyph sprite drawn, and the transformation
/// glyphs carry once the frame is painted.
fn drawn(
    origin: Point<Pixels>,
    transformations: Vec<TransformationMatrix>,
) -> (Vec<TransformationMatrix>, TransformationMatrix) {
    let mut cx = TestAppContext::with_text_system(Arc::new(GlyphBoxTextSystem(NoopTextSystem)));
    let window = cx.add_window(move |_, _| Label {
        origin,
        transformations,
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        let scene = &window.rendered_frame.scene;
        assert!(scene.subpixel_sprites.is_empty());
        (
            scene
                .monochrome_sprites
                .iter()
                .map(|sprite| sprite.transformation)
                .collect(),
            crate::fast::glyph_transform::current(window),
        )
    })
    .unwrap()
}

/// The test window's scale factor: transformations map scaled pixels.
const SCALE: f32 = 2.;

/// A quarter turn about `pivot` (in logical pixels).
fn turn_about(pivot: f32, angle: f32) -> TransformationMatrix {
    let pivot = ScaledPixels(pivot * SCALE);
    TransformationMatrix::unit()
        .translate(point(pivot, pivot))
        .rotate(Radians(angle))
        .translate(point(-pivot, -pivot))
}

fn translation(x: f32, y: f32) -> TransformationMatrix {
    TransformationMatrix::unit().translate(point(ScaledPixels(x), ScaledPixels(y)))
}

#[test]
fn glyphs_outside_carry_the_unit() {
    let (sprites, after) = drawn(point(px(10.), px(10.)), vec![]);
    assert_eq!(sprites.len(), 2);
    assert!(sprites.iter().all(|t| *t == TransformationMatrix::unit()));
    assert!(after == TransformationMatrix::unit());
}

#[test]
fn glyphs_inside_carry_the_transformation_and_it_ends_with_the_call() {
    let turn = turn_about(20., -std::f32::consts::FRAC_PI_2);
    let (sprites, after) = drawn(point(px(20.), px(20.)), vec![turn]);
    assert_eq!(sprites.len(), 2);
    assert!(sprites.iter().all(|t| *t == turn));
    assert!(after == TransformationMatrix::unit());
}

#[test]
fn nested_transformations_compose_inner_first() {
    let outer = translation(5., 0.);
    let inner = turn_about(20., std::f32::consts::FRAC_PI_2);
    let (sprites, _) = drawn(point(px(20.), px(20.)), vec![outer, inner]);
    assert_eq!(sprites.len(), 2);
    assert!(sprites.iter().all(|t| *t == outer.compose(inner)));
}

#[test]
fn a_line_off_its_mask_that_the_transformation_brings_in_is_drawn() {
    // Untransformed, the line is right of the mask and none of it is drawn.
    let (untransformed, _) = drawn(point(px(150.), px(20.)), vec![]);
    assert!(untransformed.is_empty());
    let (moved_in, _) = drawn(
        point(px(150.), px(20.)),
        vec![translation(-120. * SCALE, 0.)],
    );
    assert_eq!(moved_in.len(), 2);
}
