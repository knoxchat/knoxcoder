//! Backdrop blur (CSS `backdrop-filter: blur()`), handed to the renderer as a
//! polychrome sprite whose texture index no atlas allocates, as layer tiles
//! and rounded clips are: the scene orders, replays and clips it like any
//! sprite. The tile carries the blur instead of a texture region: `tile_id`
//! the blur radius in device pixels as `f32` bits, `bounds` the tint's
//! `h, s, l, a` as `f32` bits (the Metal shader reads them back).

use crate::{
    AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, ContentMask, Corners, DevicePixels, Hsla,
    PolychromeSprite, ScaledPixels, TileId, point, size,
};

/// The texture index of a backdrop blur sprite, above every layer tile and
/// rounded clip index.
pub const BACKDROP_TEXTURE_INDEX: u32 = u32::MAX;

pub(crate) fn sprite(
    bounds: Bounds<ScaledPixels>,
    content_mask: ContentMask<ScaledPixels>,
    corner_radii: Corners<ScaledPixels>,
    blur_radius: ScaledPixels,
    tint: Hsla,
) -> PolychromeSprite {
    let bits = |value: f32| DevicePixels(value.to_bits() as i32);
    PolychromeSprite {
        order: 0,
        pad: 0,
        grayscale: false.into(),
        opacity: 1.,
        bounds,
        content_mask,
        corner_radii,
        tile: AtlasTile {
            texture_id: AtlasTextureId {
                index: BACKDROP_TEXTURE_INDEX,
                kind: AtlasTextureKind::Polychrome,
            },
            tile_id: TileId(blur_radius.0.to_bits()),
            padding: 0,
            bounds: Bounds {
                origin: point(bits(tint.h), bits(tint.s)),
                size: size(bits(tint.l), bits(tint.a)),
            },
        },
    }
}

/// The blur radius in device pixels of a backdrop blur sprite, `None` for
/// any other sprite.
pub fn backdrop_blur_radius(sprite: &PolychromeSprite) -> Option<f32> {
    (sprite.tile.texture_id.index == BACKDROP_TEXTURE_INDEX)
        .then(|| f32::from_bits(sprite.tile.tile_id.0))
}

/// The tint painted over a backdrop blur sprite's blurred backdrop.
pub fn backdrop_tint(sprite: &PolychromeSprite) -> Hsla {
    let value = |pixels: DevicePixels| f32::from_bits(pixels.0 as u32);
    let bounds = sprite.tile.bounds;
    Hsla {
        h: value(bounds.origin.x),
        s: value(bounds.origin.y),
        l: value(bounds.size.width),
        a: value(bounds.size.height),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{hsla, px};

    #[test]
    fn a_backdrop_sprite_carries_its_blur_radius_and_tint() {
        let bounds = Bounds::new(point(px(1.), px(2.)), size(px(30.), px(40.))).scale(2.);
        let tint = hsla(0.6, 0.5, 0.25, 0.75);
        let sprite = sprite(bounds, ContentMask { bounds }, Corners::all(px(8.)).scale(2.), ScaledPixels(24.), tint);
        assert_eq!(backdrop_blur_radius(&sprite), Some(24.));
        assert_eq!(backdrop_tint(&sprite), tint);
    }

    #[crate::test]
    fn inside_a_layer_a_backdrop_blur_is_its_tint_quad(cx: &mut crate::TestAppContext) {
        use crate::{IntoElement, Styled, Window, canvas};
        struct Layered;
        impl crate::Render for Layered {
            fn render(&mut self, _: &mut Window, _: &mut crate::Context<Self>) -> impl IntoElement {
                canvas(
                    |_, _, _| {},
                    |bounds, _, window, _| {
                        let glass = Bounds::new(bounds.origin, size(px(40.), px(30.)));
                        window.paint_backdrop_blur(glass, Corners::all(px(4.)), px(12.), hsla(0.6, 0.5, 0.5, 0.5));
                        window.paint_layer(bounds, |window| {
                            window.paint_backdrop_blur(glass, Corners::all(px(4.)), px(12.), hsla(0.3, 0.5, 0.5, 0.5));
                        });
                    },
                )
                .size_full()
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Layered);
        cx.run_until_parked();
        // Only Metal blurs (`Window::paint_backdrop_blur`): on the other platforms the blur outside the layer is its
        // tint quad too.
        let (outside, inside) = (hsla(0.6, 0.5, 0.5, 0.5), hsla(0.3, 0.5, 0.5, 0.5));
        let (blurs, tints) = if cfg!(target_os = "macos") {
            (vec![outside], vec![inside])
        } else {
            (vec![], vec![outside, inside])
        };
        cx.update(|window, _| {
            let scene = &window.rendered_frame.scene;
            let sprites: Vec<_> = scene.polychrome_sprites.iter().map(backdrop_tint).collect();
            assert_eq!(sprites, blurs);
            let quads: Vec<_> = scene.quads.iter().map(|quad| quad.background.solid).collect();
            assert!(
                tints.iter().all(|tint| quads.contains(tint))
                    && quads.iter().all(|color| tints.contains(color)),
                "{quads:?}"
            );
        });
    }
}
