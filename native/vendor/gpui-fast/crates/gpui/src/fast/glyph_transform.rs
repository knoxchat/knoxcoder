//! Glyphs painted under a transformation: text set on a line and turned, such
//! as a chart's axis labels standing on end.
//!
//! Upstream paints every glyph untransformed, though the sprites it paints
//! carry a transformation that the renderers apply, content mask included, as
//! they do for an SVG's. [`ShapedLine::paint_transformed`] paints a line with
//! its glyphs transformed; it has the shape proposed upstream in zed#59413,
//! which was closed unmerged. Inside, [`Window::with_glyph_transformation`]
//! sets the transformation the glyphs painted inside it carry. A transformed glyph is
//! rendered without subpixel antialiasing, whose coverage is laid out along
//! the screen's rows, and is not culled before it is drawn: where it lands
//! depends on the transformation, so it is left to the scene, which tests a
//! sprite's transformed bounds against its content mask. Emoji (polychrome
//! sprites, which carry no transformation here), underlines and strikethroughs
//! are painted untransformed.

use crate::{
    App, FontId, Pixels, Point, Result, ShapedLine, TextAlign, TransformationMatrix, Window,
};

impl ShapedLine {
    /// Paints the line as [`ShapedLine::paint`] does, with every glyph
    /// transformed by `transformation` (for example a rotation), so the line
    /// turns as one piece.
    ///
    /// `transformation` maps the window's scaled pixels, as a sprite's does,
    /// so `rotate` and `scale` turn around the window's origin. To turn the
    /// line around a point, translate the point to the origin, rotate, and
    /// translate it back.
    ///
    /// Transformed glyphs are rendered without subpixel antialiasing and are
    /// still clipped to the content mask. Emoji, underlines and strikethroughs
    /// are painted untransformed.
    pub fn paint_transformed(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        align: TextAlign,
        align_width: Option<Pixels>,
        transformation: TransformationMatrix,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        window.with_glyph_transformation(transformation, |window| {
            self.paint(origin, line_height, align, align_width, window, cx)
        })
    }
}

/// The transformation of the glyphs being painted, the unit outside
/// [`Window::with_glyph_transformation`].
#[derive(Clone, Copy, Default)]
pub(crate) struct GlyphTransformation(Option<TransformationMatrix>);

impl Window {
    /// Paints the glyphs `f` paints — with [`ShapedLine::paint`] and the
    /// like — transformed by `transformation`, which maps the window's
    /// scaled pixels, as a sprite's does: to turn a line around a point,
    /// translate the point to the origin, rotate, and translate it back.
    /// Nested calls compose, the inner transformation applied first.
    ///
    /// Transformed glyphs are rendered without subpixel antialiasing and are
    /// still clipped to the content mask.
    pub(crate) fn with_glyph_transformation<R>(
        &mut self,
        transformation: TransformationMatrix,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let outer = self.fast_glyph_transformation;
        let composed = match outer.0 {
            Some(outer) => outer.compose(transformation),
            None => transformation,
        };
        self.fast_glyph_transformation =
            GlyphTransformation((composed != TransformationMatrix::unit()).then_some(composed));
        let result = f(self);
        self.fast_glyph_transformation = outer;
        result
    }
}

/// The transformation a glyph painted now carries.
pub(crate) fn current(window: &Window) -> TransformationMatrix {
    window
        .fast_glyph_transformation
        .0
        .unwrap_or_else(TransformationMatrix::unit)
}

/// Whether glyphs painted now are transformed.
pub(crate) fn is_transformed(window: &Window) -> bool {
    window.fast_glyph_transformation.0.is_some()
}

/// Whether a glyph in `font_id` at `font_size` painted now is rendered with
/// subpixel antialiasing: as upstream decides, and never when transformed.
pub(crate) fn subpixel(window: &Window, font_id: FontId, font_size: Pixels) -> bool {
    !is_transformed(window) && window.should_use_subpixel_rendering(font_id, font_size)
}
