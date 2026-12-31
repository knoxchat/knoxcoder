//! Tests of resolving a font when neither it nor any fallback loads. See
//! [`crate::fast::text`].

use std::{borrow::Cow, sync::Arc};

use anyhow::anyhow;

use crate::{
    Bounds, DevicePixels, Font, FontId, FontMetrics, FontRun, FontStyle, GlyphId, LineLayout,
    NoopTextSystem, Pixels, PlatformTextSystem, RenderGlyphParams, Result, Size, TextRenderingMode,
    TextSystem, font,
};

/// The UI font, regular.
const UI: FontId = FontId(400);

/// A system whose fonts all fail to load but one family's, as on a Mac whose
/// fonts on disk all have traits CoreText can't read. The id of a face is its
/// weight, and one more when it is italic.
struct Only(&'static str);

impl PlatformTextSystem for Only {
    fn add_fonts(&self, _: Vec<Cow<'static, [u8]>>) -> Result<()> {
        Ok(())
    }

    fn all_font_names(&self) -> Vec<String> {
        Vec::new()
    }

    fn font_id(&self, font: &Font) -> Result<FontId> {
        if font.family.as_ref() == self.0 {
            Ok(FontId(
                font.weight.0 as usize + usize::from(font.style == FontStyle::Italic),
            ))
        } else {
            Err(anyhow!("no font found"))
        }
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        NoopTextSystem.font_metrics(font_id)
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>> {
        NoopTextSystem.typographic_bounds(font_id, glyph_id)
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        NoopTextSystem.advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        NoopTextSystem.glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        NoopTextSystem.glyph_raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        NoopTextSystem.rasterize_glyph(params, raster_bounds)
    }

    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        NoopTextSystem.layout_line(text, font_size, runs)
    }

    fn recommended_rendering_mode(&self, _: FontId, _: Pixels) -> TextRenderingMode {
        TextRenderingMode::Grayscale
    }
}

#[test]
fn a_font_with_no_fallback_that_loads_takes_a_font_that_resolved() {
    let text_system = TextSystem::new(Arc::new(Only("UI")));
    assert_eq!(text_system.resolve_font(&font("UI")), UI);

    let mut menlo = font("Menlo");
    menlo.features = crate::FontFeatures::disable_ligatures();
    assert_eq!(text_system.resolve_font(&menlo), UI);
    assert_eq!(text_system.resolve_font(&menlo), UI, "and keeps it");
}

/// GNOME without the font that is `.SystemUIFont` on Linux: its own font
/// stands in, and bold text is still bold.
#[test]
fn a_fallback_has_the_weight_and_the_style_asked_for() {
    let text_system = TextSystem::new(Arc::new(Only("Cantarell")));
    let resolve = |font: Font| text_system.resolve_font(&font);
    assert_eq!(resolve(font(".SystemUIFont")), FontId(400));
    assert_eq!(resolve(font(".SystemUIFont").bold()), FontId(700));
    assert_eq!(resolve(font(".SystemUIFont").italic()), FontId(401));
    assert_eq!(
        text_system.resolve_font_uncached(&font("Missing").bold().italic()),
        FontId(701)
    );
}

/// The port's monospace font of the interface where there is no Menlo.
#[test]
fn menlo_is_replaced_by_a_monospace_font() {
    let system = |family| TextSystem::new(Arc::new(Only(family)));
    assert_eq!(
        system("Liberation Mono").resolve_font(&font("Menlo").bold()),
        FontId(700)
    );
    assert_eq!(
        system("Cantarell").resolve_font(&font("Menlo")),
        FontId(400)
    );
    let families = system("")
        .fallbacks_of(&font("Menlo"))
        .map(|font| font.family)
        .collect::<Vec<_>>();
    assert_eq!(
        (families[0].as_ref(), families[8].as_ref()),
        ("Consolas", "Lilex")
    );
    assert_eq!(
        system("")
            .fallbacks_of(&font("Inter"))
            .next()
            .unwrap()
            .family,
        "Lilex"
    );
}

#[test]
#[should_panic(expected = "failed to resolve font 'Menlo'")]
fn a_font_with_nothing_resolved_before_it_still_panics() {
    let text_system = TextSystem::new(Arc::new(Only("UI")));
    text_system.resolve_font(&font("Menlo"));
}
