//! Presenting a frame that shows popups.
//!
//! Each popup's operations are copied out of the frame's scene, moved to
//! the popup's origin and handed to the platform; a popup drawn entirely
//! from last frame, with as many operations, is left as the platform shows
//! it. The window then draws the frame's own scene with the popups' tails
//! cut off its arrays ([`super::bands::split_tails`]), without copying it.

use std::{collections::BTreeMap, ops::Range};

use gpui_util::collections::FxHashMap;

use crate::{Bounds, Pixels, Point, ScaledPixels, Scene, Window, point, px, size, window::Frame};

use super::PopupFrame;

/// Room kept around what a popup draws, in points: a few frames of an
/// entrance animation fit without moving the popup's surface.
const MOTION_MARGIN: f32 = 16.;

/// A popup's frame, which only grows while it is shown, is cut back to what
/// its content needs once it is this many times that area.
const SHRINK_AREA_RATIO: f32 = 4.;

/// What the platform shows, by band.
#[derive(Default)]
pub(crate) struct Shown(FxHashMap<u32, ShownPopup>);

impl Shown {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

struct ShownPopup {
    id: u64,
    /// In device pixels, window coordinates.
    frame: Bounds<ScaledPixels>,
    operations: usize,
    scale: f32,
    /// The frame it shows what was drawn in.
    drawn_in: u64,
    /// How far its content was drawn from its layout, following where the
    /// platform placed it ([`super::Popup::shift`]).
    shift: Point<Pixels>,
}

/// Presents the rendered frame's popups and hides those it no longer draws.
/// Returns the operations the popups drew, which the window leaves out,
/// unless it draws none.
pub(crate) fn present_popups(window: &mut Window) -> Option<Vec<Range<usize>>> {
    if window
        .rendered_frame
        .scene
        .fast_popups
        .operations
        .is_empty()
        && window.fast_popups.shown.is_empty()
    {
        return None;
    }
    let scale = window.scale_factor();
    let scene = &window.rendered_frame.scene;
    let host = window.platform_window.popup_host()?;
    let mut drawn = BTreeMap::<u32, Vec<Range<usize>>>::new();
    for (band, range) in scene.fast_popups.operations.popup_ranges(scene.len()) {
        drawn.entry(band).or_default().push(range);
    }

    let popups = &mut window.fast_popups;
    popups.shown.0.retain(|band, shown| {
        let keep = drawn.contains_key(band)
            && popups
                .popups
                .get(*band as usize - 1)
                .and_then(Option::as_ref)
                .is_some_and(|popup| popup.id == shown.id);
        if !keep {
            host.hide_popup(shown.id);
        }
        keep
    });

    let places = host.places_popups();
    let mut stale_room = false;
    for (&band, ranges) in &drawn {
        let Some(&super::Popup {
            id,
            parent,
            at,
            room: popup_room,
            anchored,
            shift,
            ..
        }) = popups.popup(band)
        else {
            continue;
        };
        let room = if places {
            Some(super::UNCONSTRAINED)
        } else {
            host.popup_room(at)
        };
        stale_room |= room != Some(popup_room);
        let operations = ranges.iter().map(Range::len).sum();
        // The frame it shows, presented again, or one that drew it entirely
        // from that frame: left as it is.
        if let Some(shown) = popups.shown.0.get_mut(&band)
            && shown.scale == scale
            && (shown.drawn_in == popups.frames
                || shown.drawn_in + 1 == popups.frames
                    && shown.operations == operations
                    && scene.fast_popups.all_reused(ranges))
        {
            shown.drawn_in = popups.frames;
            continue;
        }
        let Some(painted) = painted_bounds(scene, ranges) else {
            if let Some(shown) = popups.shown.0.remove(&band) {
                host.hide_popup(shown.id);
            }
            continue;
        };
        // The frame it had, moved along with its content when the platform
        // placed it elsewhere since: it grows from there, not over both. It
        // stays on whole device pixels (a move need not be whole ones at a
        // fractional scale), or its content would be copied at a sub-pixel
        // offset.
        let previous = popups
            .shown
            .0
            .get(&band)
            .filter(|shown| shown.scale == scale)
            .map(|shown| {
                let moved = (shift - shown.shift).scale(scale);
                let moved = point(moved.x.round(), moved.y.round());
                Bounds::new(shown.frame.origin + moved, shown.frame.size)
            });
        let frame = frame(
            previous,
            painted,
            popup_room.scale(scale),
            ScaledPixels(MOTION_MARGIN * scale),
        );
        let mut moved = std::mem::take(&mut popups.scene);
        if let Err(error) = moved_copy(
            &mut moved,
            ranges,
            scene,
            point(-frame.origin.x, -frame.origin.y),
        ) {
            log::error!("beyond_window: copying a popup's operations: {error:#}");
        }
        let bounds = Bounds {
            origin: point(px(frame.origin.x.0 / scale), px(frame.origin.y.0 / scale)),
            size: size(
                px(frame.size.width.0 / scale),
                px(frame.size.height.0 / scale),
            ),
        };
        let parent = parent
            .and_then(|parent| popups.popup(parent))
            .map(|parent| parent.id);
        host.present_popup(
            &PopupFrame {
                id,
                parent,
                bounds,
                input_regions: input_regions(&window.rendered_frame, band, bounds),
                anchored: anchored.map(|anchored| super::AnchoredPlacement { shift, ..anchored }),
            },
            &moved,
        );
        popups.scene = moved;
        popups.shown.0.insert(
            band,
            ShownPopup {
                id,
                frame,
                operations,
                scale,
                drawn_in: popups.frames,
                shift,
            },
        );
    }
    // The window moved, or a screen changed, since the popups were fitted:
    // draw them again in the room there is now.
    if stale_room {
        window.refresh();
    }
    let mut ranges: Vec<_> = drawn.into_values().flatten().collect();
    ranges.sort_by_key(|range| range.start);
    (!ranges.is_empty()).then_some(ranges)
}

/// Puts in `target` the operations `ranges` of `source` drew, moved by
/// `delta`, finished: in one pass, with the layers and rounded clips open
/// where each range starts opened before it and closed after it.
fn moved_copy(
    target: &mut Scene,
    ranges: &[Range<usize>],
    source: &Scene,
    delta: Point<ScaledPixels>,
) -> anyhow::Result<()> {
    use crate::{PaintOperation, fast::rounded_clip};

    target.clear();
    let mut layers = Vec::new();
    let mut clips = Vec::new();
    let mut scanned = 0;
    for range in ranges {
        anyhow::ensure!(
            scanned <= range.start && range.end <= source.paint_operations.len(),
            "popup ranges out of order or past the scene"
        );
        // What is open where the range starts.
        for operation in &source.paint_operations[scanned..range.start] {
            match operation {
                PaintOperation::StartLayer(bounds) => layers.push(*bounds),
                PaintOperation::EndLayer => {
                    anyhow::ensure!(layers.pop().is_some(), "a layer closed that is not open")
                }
                PaintOperation::Primitive(_) => {}
                PaintOperation::FastRoundedClip(clip) => rounded_clip::track(*clip, &mut clips)?,
            }
        }
        scanned = range.end;
        crate::fast::layers::paint::replay_layers(target, range.clone(), source);
        for bounds in &layers {
            target.push_layer(Bounds {
                origin: bounds.origin + delta,
                size: bounds.size,
            });
        }
        for shape in &clips {
            rounded_clip::record(
                target,
                rounded_clip::ClipOperation::Begin(*shape).translated(delta),
            );
        }
        for operation in &source.paint_operations[range.clone()] {
            match operation {
                PaintOperation::Primitive(primitive) => target.insert_primitive(
                    crate::fast::layers::scene::translate_primitive(primitive, delta),
                ),
                PaintOperation::StartLayer(bounds) => {
                    layers.push(*bounds);
                    target.push_layer(Bounds {
                        origin: bounds.origin + delta,
                        size: bounds.size,
                    });
                }
                PaintOperation::EndLayer => {
                    anyhow::ensure!(layers.pop().is_some(), "a layer closed that is not open");
                    target.pop_layer();
                }
                PaintOperation::FastRoundedClip(clip) => {
                    rounded_clip::track(*clip, &mut clips)?;
                    rounded_clip::record(target, clip.translated(delta));
                }
            }
        }
        // The popup's scene opened what the source has open here: close it.
        for _ in 0..layers.len() {
            target.pop_layer();
        }
        for _ in 0..clips.len() {
            rounded_clip::record(target, rounded_clip::ClipOperation::End);
        }
    }
    target.finish();
    Ok(())
}

/// Leaves the operations `popups` (sorted) out of `layers`, a split of the
/// frame's scene the window draws.
pub(crate) fn leave_out(
    layers: &mut [crate::fast::composition::ComposedSceneLayer],
    popups: &[Range<usize>],
) {
    for layer in layers {
        let mut kept = Vec::with_capacity(layer.ranges.len());
        for range in &layer.ranges {
            let mut start = range.start;
            for popup in popups {
                if popup.end <= start || popup.start >= range.end {
                    continue;
                }
                if popup.start > start {
                    kept.push(start..popup.start);
                }
                start = start.max(popup.end);
            }
            if start < range.end {
                kept.push(start..range.end);
            }
        }
        layer.ranges = kept;
    }
}

/// What the operations `ranges` of `scene` draw, in device pixels.
fn painted_bounds(scene: &Scene, ranges: &[Range<usize>]) -> Option<Bounds<ScaledPixels>> {
    ranges
        .iter()
        .flat_map(|range| &scene.paint_operations[range.clone()])
        .filter_map(|operation| match operation {
            crate::scene::PaintOperation::Primitive(primitive) => {
                let bounds = primitive.clipped_bounds();
                (!bounds.is_empty()).then_some(bounds)
            }
            _ => None,
        })
        .reduce(|a, b| a.union(&b))
}

/// The frame of a popup drawing `painted`, in `room`, on whole device
/// pixels: `painted` with `margin` around it for motion, or, while that
/// fits, the frame it had, grown to fit.
fn frame(
    previous: Option<Bounds<ScaledPixels>>,
    painted: Bounds<ScaledPixels>,
    room: Bounds<ScaledPixels>,
    margin: ScaledPixels,
) -> Bounds<ScaledPixels> {
    let room = Bounds::from_corners(
        point(room.origin.x.ceil(), room.origin.y.ceil()),
        point(
            (room.origin.x + room.size.width).floor(),
            (room.origin.y + room.size.height).floor(),
        ),
    );
    let outward = |bounds: Bounds<ScaledPixels>| {
        Bounds::from_corners(
            point(bounds.origin.x.floor(), bounds.origin.y.floor()),
            point(
                (bounds.origin.x + bounds.size.width).ceil(),
                (bounds.origin.y + bounds.size.height).ceil(),
            ),
        )
        .intersect(&room)
    };
    let painted = outward(painted);
    let needed = outward(painted.dilate(margin));
    let area = |bounds: &Bounds<ScaledPixels>| bounds.size.width.0 * bounds.size.height.0;
    let limit = area(&needed) * SHRINK_AREA_RATIO;
    match previous {
        Some(previous) if contains(&previous, &painted) && area(&previous) <= limit => previous,
        Some(previous) => {
            let grown = previous.union(&needed).intersect(&room);
            if area(&grown) <= limit { grown } else { needed }
        }
        None => needed,
    }
}

fn contains(outer: &Bounds<ScaledPixels>, inner: &Bounds<ScaledPixels>) -> bool {
    outer.origin.x <= inner.origin.x
        && outer.origin.y <= inner.origin.y
        && outer.origin.x + outer.size.width >= inner.origin.x + inner.size.width
        && outer.origin.y + outer.size.height >= inner.origin.y + inner.size.height
}

/// What can be hit of popup `band` in `bounds`, window coordinates: the
/// hitboxes it inserted, each clipped to its content mask.
fn input_regions(frame: &Frame, band: u32, bounds: Bounds<Pixels>) -> Vec<Bounds<Pixels>> {
    frame
        .scene
        .fast_popups
        .hitboxes
        .popup_ranges(frame.hitboxes.len())
        .filter(|(hitboxes_band, _)| *hitboxes_band == band)
        .flat_map(|(_, range)| &frame.hitboxes[range])
        .map(|hitbox| hitbox.bounds.intersect(&hitbox.content_mask.bounds))
        .filter(|hitbox| !hitbox.is_empty() && hitbox.intersects(&bounds))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{frame, leave_out, moved_copy};
    use crate::{
        ContentMask, Corners, PaintOperation, Quad, Scene,
        fast::{
            composition::ComposedSceneLayer,
            rounded_clip::{self, ClipOperation, Shape},
        },
    };

    fn quad(bounds: Bounds<ScaledPixels>) -> Quad {
        Quad {
            bounds,
            content_mask: ContentMask {
                bounds: self::bounds(-10_000., -10_000., 20_000., 20_000.),
            },
            ..Default::default()
        }
    }

    #[test]
    fn a_popup_is_copied_moved_with_what_is_open_around_it() {
        let layer = bounds(0., 0., 1000., 1000.);
        let shape = Shape {
            bounds: bounds(100., 100., 200., 200.),
            radii: Corners::default(),
        };
        let mut source = Scene::default();
        source.push_layer(layer);
        source.insert_primitive(quad(bounds(0., 0., 10., 10.)));
        let first = source.len();
        rounded_clip::record(&mut source, ClipOperation::Begin(shape));
        source.insert_primitive(quad(bounds(110., 110., 20., 20.)));
        let first_end = source.len();
        source.insert_primitive(quad(bounds(500., 0., 10., 10.)));
        let second = source.len();
        source.insert_primitive(quad(bounds(120., 150., 20., 20.)));
        rounded_clip::record(&mut source, ClipOperation::End);
        let second_end = source.len();
        source.pop_layer();
        source.finish();

        let mut target = Scene::default();
        let delta = point(ScaledPixels(-100.), ScaledPixels(-50.));
        moved_copy(
            &mut target,
            &[first..first_end, second..second_end],
            &source,
            delta,
        )
        .unwrap();
        let quads = |scene: &Scene| -> Vec<_> {
            scene
                .paint_operations
                .iter()
                .filter_map(|operation| match operation {
                    PaintOperation::Primitive(crate::Primitive::Quad(quad)) => Some(quad.bounds),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            quads(&target),
            vec![bounds(10., 60., 20., 20.), bounds(20., 100., 20., 20.)]
        );
        // Each range opens the layer and the clip open around it, moved, and
        // closes them after it.
        let kinds: Vec<_> = target
            .paint_operations
            .iter()
            .map(|operation| match operation {
                PaintOperation::Primitive(_) => "primitive",
                PaintOperation::StartLayer(bounds) => {
                    assert_eq!(bounds.origin, layer.origin + delta);
                    "layer"
                }
                PaintOperation::EndLayer => "end layer",
                PaintOperation::FastRoundedClip(ClipOperation::Begin(clip)) => {
                    assert_eq!(clip.bounds.origin, shape.bounds.origin + delta);
                    "clip"
                }
                PaintOperation::FastRoundedClip(ClipOperation::End) => "end clip",
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "layer",
                "clip",
                "primitive",
                "end layer",
                "end clip",
                "layer",
                "clip",
                "primitive",
                "end clip",
                "end layer"
            ]
        );

        // The buffer is used again without what it held.
        moved_copy(&mut target, &[second..second_end], &source, delta).unwrap();
        assert_eq!(quads(&target), vec![bounds(20., 100., 20., 20.)]);
    }

    #[test]
    fn popup_operations_are_left_out_of_the_window_layers() {
        let surface = crate::CompositionSurfaceId::default();
        let mut layers = vec![ComposedSceneLayer {
            surface,
            ranges: vec![0..10, 12..20],
        }];
        leave_out(&mut layers, &[3..5, 9..13, 18..30]);
        assert_eq!(layers[0].ranges, vec![0..3, 5..9, 13..18]);
    }
    use crate::{Bounds, ScaledPixels, point, size};

    const M: ScaledPixels = ScaledPixels(32.);

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<ScaledPixels> {
        Bounds {
            origin: point(ScaledPixels(x), ScaledPixels(y)),
            size: size(ScaledPixels(width), ScaledPixels(height)),
        }
    }

    #[test]
    fn a_frame_grows_while_shown_and_shrinks_only_when_far_too_big() {
        let room = bounds(0., 0., 2000., 2000.);
        let first = frame(None, bounds(100., 100., 200., 300.), room, M);
        assert_eq!(first, bounds(68., 68., 264., 364.));
        // Moved a little, inside the frame: kept.
        assert_eq!(
            frame(Some(first), bounds(110., 100., 200., 300.), room, M),
            first
        );
        // Grown past it: the frame grows to fit, not to the new content alone.
        let grown = frame(Some(first), bounds(100., 100., 260., 300.), room, M);
        assert!(grown.size.width > first.size.width);
        assert_eq!(grown.origin, first.origin);
        // Content far smaller than the frame: cut back.
        let small = frame(Some(grown), bounds(100., 100., 20., 20.), room, M);
        assert_eq!(small, bounds(68., 68., 84., 84.));
    }

    #[test]
    fn a_frame_stays_in_the_room_on_whole_pixels() {
        let room = bounds(0.5, 0., 400., 300.);
        let frame = frame(None, bounds(10.25, 250., 100., 100.), room, M);
        assert_eq!(frame, bounds(1., 218., 142., 82.));
    }
}
