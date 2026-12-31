//! Tests of drawing a view from last frame around the nested views built
//! again in it.

use crate::fast::splice::kept_keys;
use crate::prelude::FluentBuilder as _;
use crate::{
    AppContext as _, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, TestAppContext, Window, div, px,
};
use gpui_util::collections::FxHashSet;
use rand::{Rng as _, SeedableRng as _, rngs::StdRng};

/// What `kept_keys` has to give: every key that is no gap's, in order.
fn kept_keys_naively(keys: &[u64], gaps: &[Vec<u64>]) -> Vec<u64> {
    let gap_keys: FxHashSet<u64> = gaps.iter().flatten().copied().collect();
    keys.iter()
        .copied()
        .filter(|key| !gap_keys.contains(key))
        .collect()
}

#[test]
fn kept_keys_are_the_keys_of_no_gap() {
    let mut scratch = FxHashSet::default();
    for seed in 0..2000 {
        let mut rng = StdRng::seed_from_u64(seed);
        // A small key space, so that keys recorded twice come up.
        let space = rng.random_range(4..200u64);
        let len = rng.random_range(0..60);
        let keys: Vec<u64> = (0..len).map(|_| rng.random_range(0..space)).collect();
        let mut gaps = Vec::new();
        let mut cursor = 0;
        for _ in 0..rng.random_range(0..4) {
            let gap = match rng.random_range(0..4) {
                // A stretch of the view's keys, as a nested view's usually is.
                0 | 1 if cursor < keys.len() => {
                    let start = rng.random_range(cursor..keys.len());
                    let end = rng.random_range(start..=keys.len());
                    cursor = end;
                    keys[start..end].to_vec()
                }
                // Keys the view never had, or had elsewhere.
                2 => (0..rng.random_range(0..8))
                    .map(|_| rng.random_range(0..space * 2))
                    .collect(),
                _ => Vec::new(),
            };
            gaps.push(gap);
        }
        let kept = kept_keys(&keys, gaps.iter().map(Vec::as_slice), &mut scratch);
        assert_eq!(
            kept,
            kept_keys_naively(&keys, &gaps),
            "seed {seed}: {keys:?} without {gaps:?}"
        );
        assert!(scratch.is_empty());
    }
}

struct Outer {
    middle: Entity<Middle>,
    opacity: f32,
}

impl Render for Outer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .opacity(self.opacity)
            .child(self.middle.clone())
    }
}

struct Middle {
    inner: Entity<Nest>,
}

impl Render for Middle {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.inner.clone())
    }
}

struct Nest {
    inner: Entity<Inner>,
}

impl Render for Nest {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().child(self.inner.clone())
    }
}

struct Inner {
    leaf: bool,
}

impl Render for Inner {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // Sized by the leaf, so that removing it lays the view around out
        // differently, and that view is built after all.
        div().when(self.leaf, |this| this.child(div().id("leaf").size(px(10.))))
    }
}

/// A nested view built again in its gap keeps no state of an element it no
/// longer has, even where the views around it, laid out differently by it,
/// are built after all: the state is dropped at the end of the frame, as
/// upstream drops the state of every element a frame does not draw, and an
/// element with that id drawn later starts afresh.
#[test]
fn a_view_drawn_around_a_rebuilt_view_keeps_no_state_of_its_removed_elements() {
    let mut cx = TestAppContext::single();
    let window = cx.add_window(|_, cx| {
        let inner = cx.new(|_| Inner { leaf: true });
        let inner = cx.new(|_| Nest { inner });
        Outer {
            middle: cx.new(|_| Middle { inner }),
            opacity: 1.0,
        }
    });
    let inner = window
        .update(&mut cx, |outer, _, cx| {
            let nest = outer.middle.read(cx).inner.clone();
            nest.read(cx).inner.clone()
        })
        .unwrap();
    let leaf_states = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            window
                .rendered_frame
                .element_states
                .keys()
                .filter(|(id, _)| id.last() == Some(&ElementId::from("leaf")))
                .count()
        })
        .unwrap()
    };
    assert_ne!(leaf_states(&mut cx), 0, "the leaf keeps an element state");

    // Rebuild clean descendants during prepaint because their inherited
    // opacity changed, then splice around them on the following frame.
    window
        .update(&mut cx, |outer, _, cx| {
            outer.opacity = 0.5;
            cx.notify();
        })
        .unwrap();
    assert_ne!(leaf_states(&mut cx), 0);
    let live_nodes = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, _| {
            let stats = window.layout_stats();
            stats.nodes_created - stats.nodes_freed
        })
        .unwrap()
    };
    let before_removal = live_nodes(&mut cx);

    inner.update(&mut cx, |inner, cx| {
        inner.leaf = false;
        cx.notify();
    });
    assert_eq!(leaf_states(&mut cx), 0);
    assert_eq!(leaf_states(&mut cx), 0);
    assert_eq!(live_nodes(&mut cx), before_removal - 1);
}

mod ancestor_reuse {
    use crate::{
        AppContext as _, Context, Entity, Hsla, IntoElement, ParentElement as _, Render,
        Styled as _, TestAppContext, VisualTestContext, Window, div, px, rgb,
    };
    use std::{cell::Cell, rc::Rc};

    struct Child {
        value: usize,
        model: Entity<usize>,
    }
    impl Render for Child {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let value = self.value + *self.model.read(cx);
            div().size(px(24.)).bg(rgb(value as u32))
        }
    }
    struct Parent {
        child: Entity<Child>,
        renders: Rc<Cell<usize>>,
    }
    impl Render for Parent {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            div().size_full().child(self.child.clone())
        }
    }

    fn draw_child(cx: &mut VisualTestContext, value: usize) {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let quads = window.painted_quads();
            assert_eq!(quads.len(), 1);
            assert_eq!(
                quads[0].background.as_solid(),
                Some(Hsla::from(rgb(value as u32)))
            );
        });
    }

    #[crate::test]
    fn spliced_children_keep_ancestors_reusable(cx: &mut TestAppContext) {
        let renders = Rc::new(Cell::new(0));
        let model = cx.new(|_| 0usize);
        let (parent, cx) = cx.add_window_view(|_, cx| Parent {
            child: cx.new(|_| Child {
                value: 0,
                model: model.clone(),
            }),
            renders: renders.clone(),
        });
        let child = parent.read_with(cx, |parent, _| parent.child.clone());
        draw_child(cx, 0);
        let initial = renders.get();
        for value in 1..=4 {
            child.update(cx, |child, cx| {
                child.value = value;
                cx.notify();
            });
            // Include an idle frame: stale aggregate checkpoints used to rebuild
            // the ancestor after the successful partial update.
            for _ in 0..2 {
                draw_child(cx, value);
            }
            assert_eq!(renders.get(), initial);
        }

        // Advancing the aggregate must not hide a model written without notify.
        // The child's own checkpoint still makes it rebuild under a notified parent.
        model.update(cx, |model, _| *model = 10);
        parent.update(cx, |_, cx| cx.notify());
        draw_child(cx, 14);
        let after_parent = renders.get();
        model.update(cx, |model, cx| {
            *model = 20;
            cx.notify();
        });
        for _ in 0..2 {
            draw_child(cx, 24);
        }
        assert_eq!(renders.get(), after_parent);
    }
}

/// The views a view drawn from last frame copies beside the views built
/// again in it come out as they would if it were built again.
mod copied_beside_gaps {
    use crate::{
        AnyView, App, AppContext as _, Context, Entity, Hsla, IntoElement, ParentElement as _,
        Render, ScrollHandle, StyleRefinement, Styled as _, TestAppContext, VisualTestContext,
        Window, canvas, deferred, div, point, px, rgb,
    };

    /// A square of the colour `value`.
    struct Swatch {
        value: u32,
    }
    impl Render for Swatch {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size(px(24.)).bg(rgb(self.value))
        }
    }

    struct PopupSwatch {
        value: u32,
        scroll: Option<ScrollHandle>,
    }

    impl Render for PopupSwatch {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let value = match &self.scroll {
                Some(scroll) => self.value + (offset_color(scroll) - 0x100),
                None => self.value,
            };
            deferred(div().size(px(24.)).bg(rgb(value)))
        }
    }

    /// A square that asks, as it is painted, whether the pointer is over it.
    struct HoverProbe;
    impl Render for HoverProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, crate::HitboxBehavior::Normal),
                |bounds, hitbox, window, _| {
                    let color = if hitbox.is_hovered(window) {
                        rgb(0xff0000)
                    } else {
                        rgb(0x0000ff)
                    };
                    window.paint_quad(crate::fill(bounds, color));
                },
            )
            .size(px(24.))
        }
    }

    /// Scrolls `scroll` down by `value` as it renders.
    struct Setter {
        scroll: ScrollHandle,
        value: u32,
    }
    impl Render for Setter {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.scroll
                .set_offset(point(px(0.), -px(self.value as f32)));
            div().size(px(24.)).bg(rgb(0xffffff))
        }
    }

    /// A square of the colour 0x100 and how far `scroll` is scrolled down.
    struct Reader {
        scroll: ScrollHandle,
    }
    impl Render for Reader {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size(px(24.)).bg(rgb(offset_color(&self.scroll)))
        }
    }

    struct PaintReader(ScrollHandle);

    impl Render for PaintReader {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let scroll = self.0.clone();
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    window.paint_quad(crate::fill(bounds, rgb(offset_color(&scroll))));
                },
            )
            .size(px(24.))
        }
    }

    fn offset_color(scroll: &ScrollHandle) -> u32 {
        let scrolled = -f32::from(scroll.offset().y);
        0x100 + scrolled as u32
    }

    /// Views side by side, each drawn as a cached view if it is marked so.
    struct Row {
        views: Vec<(AnyView, bool)>,
    }
    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .children(self.views.iter().map(|(view, cached)| {
                    if *cached {
                        view.clone()
                            .cached(StyleRefinement::default().w(px(24.)).h(px(24.)))
                            .into_any_element()
                    } else {
                        view.clone().into_any_element()
                    }
                }))
        }
    }

    struct DeferredRow {
        reader: Entity<PaintReader>,
        setter: Entity<Setter>,
    }

    impl Render for DeferredRow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let style = StyleRefinement::default().size(px(24.));
            let setter = deferred(self.setter.clone().cached(style.clone())).with_priority(1);
            div()
                .flex()
                .child(deferred(self.reader.clone().cached(style)))
                .child(deferred(setter))
        }
    }

    /// A row drawn as a cached view.
    struct CachedRow<V: Render> {
        row: Entity<V>,
    }
    impl<V: Render> Render for CachedRow<V> {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                self.row
                    .clone()
                    .cached(StyleRefinement::default().w(px(200.)).h(px(24.))),
            )
        }
    }

    /// Opens a window of `views` in a row, drawn as a cached view inside the
    /// window's view if `cached_row`, and draws it twice.
    fn open(
        cx: &mut TestAppContext,
        cached_row: bool,
        views: Vec<(AnyView, bool)>,
    ) -> &mut VisualTestContext {
        let cx = if cached_row {
            cx.add_window_view(|_, cx| CachedRow {
                row: cx.new(|_| Row { views }),
            })
            .1
        } else {
            cx.add_window_view(|_, _| Row { views }).1
        };
        draw(cx);
        draw(cx);
        cx
    }

    /// Draws a frame, returning the colours it painted.
    fn draw(cx: &mut VisualTestContext) -> Vec<Option<Hsla>> {
        draw_after(cx, |_, _| {})
    }

    /// Makes `change` and draws the frame that follows it, before a test
    /// window draws itself as it does once the change is taken in, returning
    /// the colours it painted.
    fn draw_after(
        cx: &mut VisualTestContext,
        change: impl FnOnce(&mut Window, &mut App),
    ) -> Vec<Option<Hsla>> {
        cx.update(|window, cx| {
            change(window, cx);
            window.draw(cx).clear(cx);
            window
                .painted_quads()
                .iter()
                .map(|quad| quad.background.as_solid())
                .collect()
        })
    }

    /// Draws the window built again in full, returning the colours painted.
    fn redraw(cx: &mut VisualTestContext) -> Vec<Option<Hsla>> {
        draw_after(cx, |window, _| window.refresh())
    }

    fn painted(colors: &[Option<Hsla>], color: u32) -> bool {
        colors.contains(&Some(Hsla::from(rgb(color))))
    }

    fn assert_offset_paint_repaired(cx: &mut VisualTestContext, drawn: &[Option<Hsla>]) {
        assert!(painted(drawn, 0x100));
        let repaired = draw_after(cx, |window, cx| {
            assert!(
                window.simulate_next_frame(cx) > 0,
                "paint must request a repair frame"
            );
        });
        assert!(!painted(&repaired, 0x100));
        assert!(painted(&repaired, 0x107));
        assert_eq!(repaired, redraw(cx));
    }

    /// A view whose hover changed, though nothing notified it, beside a
    /// view that was notified, is built again with it.
    #[crate::test]
    fn a_view_whose_hover_changed_is_built_again(cx: &mut TestAppContext) {
        let swatch = cx.new(|_| Swatch { value: 1 });
        let probe = cx.new(|_| HoverProbe);
        let cx = open(
            cx,
            false,
            vec![(swatch.clone().into(), false), (probe.into(), false)],
        );
        assert!(painted(&draw(cx), 0x0000ff));

        let drawn = draw_after(cx, |window, cx| {
            window.simulate_mouse_move(point(px(36.), px(12.)), cx);
            swatch.update(cx, |swatch, cx| {
                swatch.value = 2;
                cx.notify();
            });
        });
        assert!(painted(&drawn, 0xff0000), "the pointer is over the probe");
        assert_eq!(drawn, redraw(cx));
    }

    /// A view inside a cached view that read an offset that moved is drawn
    /// with it, though a cached view beside it was notified and only an
    /// offset changed for it, which alone builds no view inside a cached
    /// view.
    #[crate::test]
    fn an_offset_reader_beside_a_notified_cached_view_is_built_again(cx: &mut TestAppContext) {
        let scroll = ScrollHandle::new();
        let swatch = cx.new(|_| Swatch { value: 1 });
        let reader = cx.new(|_| Reader {
            scroll: scroll.clone(),
        });
        let cx = open(
            cx,
            true,
            vec![(swatch.clone().into(), true), (reader.into(), false)],
        );
        assert!(painted(&draw(cx), 0x100));

        let drawn = draw_after(cx, |_, cx| {
            scroll.set_offset(point(px(0.), px(-5.)));
            swatch.update(cx, |swatch, cx| {
                swatch.value = 2;
                cx.notify();
            });
        });
        assert!(painted(&drawn, 2));
        assert!(painted(&drawn, 0x105), "the reader shows the offset");
        assert_eq!(drawn, redraw(cx));
    }

    /// A view that reads an offset a view before it, built again, set as it
    /// rendered shows the new offset on the same frame, as it would were
    /// the view around them built again.
    #[crate::test]
    fn an_offset_set_by_a_rebuilt_view_reaches_a_view_after_it(cx: &mut TestAppContext) {
        for cached in [false, true] {
            let scroll = ScrollHandle::new();
            let setter = cx.new(|_| Setter {
                scroll: scroll.clone(),
                value: 0,
            });
            let reader = cx.new(|_| Reader {
                scroll: scroll.clone(),
            });
            let cx = open(
                cx,
                cached,
                vec![(setter.clone().into(), cached), (reader.into(), cached)],
            );
            assert!(painted(&draw(cx), 0x100));

            let drawn = draw_after(cx, |_, cx| {
                setter.update(cx, |setter, cx| {
                    setter.value = 7;
                    cx.notify();
                });
            });
            assert!(
                painted(&drawn, 0x107),
                "the reader shows the offset set (cached: {cached})"
            );
        }
    }

    #[crate::test]
    fn an_offset_set_by_a_cached_descendant_reaches_a_later_cached_view(cx: &mut TestAppContext) {
        let scroll = ScrollHandle::new();
        let setter = cx.new(|_| Setter {
            scroll: scroll.clone(),
            value: 0,
        });
        let wrapper = cx.new(|_| Row {
            views: vec![(setter.clone().into(), true)],
        });
        let reader = cx.new(|_| Reader { scroll });
        let cx = open(
            cx,
            false,
            vec![(wrapper.into(), false), (reader.into(), true)],
        );
        assert!(painted(&draw(cx), 0x100));

        let drawn = draw_after(cx, |_, cx| {
            setter.update(cx, |setter, cx| {
                setter.value = 7;
                cx.notify();
            });
        });
        assert!(painted(&drawn, 0x107));
        assert_eq!(drawn, redraw(cx));
    }

    #[crate::test]
    fn a_paint_offset_reader_is_repaired_after_a_later_layout_write(cx: &mut TestAppContext) {
        let scroll = ScrollHandle::new();
        let setter = cx.new(|_| Setter {
            scroll: scroll.clone(),
            value: 0,
        });
        let reader = cx.new(|_| PaintReader(scroll));
        let cx = open(
            cx,
            false,
            vec![(reader.into(), false), (setter.clone().into(), false)],
        );
        assert!(painted(&draw(cx), 0x100));

        let drawn = draw_after(cx, |_, cx| {
            setter.update(cx, |setter, cx| {
                setter.value = 7;
                cx.notify();
            });
        });
        assert_offset_paint_repaired(cx, &drawn);
    }

    #[crate::test]
    fn a_paint_offset_reader_inside_an_earlier_view_is_repaired(cx: &mut TestAppContext) {
        let scroll = ScrollHandle::new();
        let reader = cx.new(|_| PaintReader(scroll.clone()));
        let wrapper = cx.new(|_| Row {
            views: vec![(reader.into(), false)],
        });
        let setter = cx.new(|_| Setter { scroll, value: 0 });
        let cx = open(
            cx,
            false,
            vec![
                (wrapper.clone().into(), false),
                (setter.clone().into(), false),
            ],
        );
        assert!(painted(&draw(cx), 0x100));

        let drawn = draw_after(cx, |_, cx| {
            wrapper.update(cx, |_, cx| cx.notify());
            setter.update(cx, |setter, cx| {
                setter.value = 7;
                cx.notify();
            });
        });
        assert_offset_paint_repaired(cx, &drawn);
    }

    #[crate::test]
    fn a_cached_paint_reader_is_repaired_after_a_later_cached_write(cx: &mut TestAppContext) {
        let scroll = ScrollHandle::new();
        let reader = cx.new(|_| PaintReader(scroll.clone()));
        let setter = cx.new(|_| Setter { scroll, value: 0 });
        let wrapper = cx.new(|_| Row {
            views: vec![(setter.clone().into(), true)],
        });
        let (root, cx) = cx.add_window_view(|_, cx| CachedRow {
            row: cx.new(|_| Row {
                views: vec![(reader.into(), true), (wrapper.into(), false)],
            }),
        });
        assert!(painted(&draw(cx), 0x100));
        assert!(painted(&draw(cx), 0x100));

        let drawn = draw_after(cx, |_, cx| {
            // A notified root skips the layout splice and lets the cached
            // row handle the splice attempt.
            root.update(cx, |_, cx| cx.notify());
            setter.update(cx, |setter, cx| {
                setter.value = 7;
                cx.notify();
            });
        });
        assert_offset_paint_repaired(cx, &drawn);
    }

    #[crate::test]
    fn a_deferred_paint_offset_reader_is_repaired_after_a_later_draw(cx: &mut TestAppContext) {
        let scroll = ScrollHandle::new();
        let reader = cx.new(|_| PaintReader(scroll.clone()));
        let setter = cx.new(|_| Setter { scroll, value: 0 });
        let (root, cx) = cx.add_window_view(|_, cx| CachedRow {
            row: cx.new(|_| DeferredRow {
                reader,
                setter: setter.clone(),
            }),
        });
        assert!(painted(&draw(cx), 0x100));
        assert!(painted(&draw(cx), 0x100));

        let drawn = draw_after(cx, |_, cx| {
            // Exercise the cached row's fallback without a layout splice at the root.
            root.update(cx, |_, cx| cx.notify());
            setter.update(cx, |setter, cx| {
                setter.value = 7;
                cx.notify();
            });
        });
        assert_offset_paint_repaired(cx, &drawn);
    }

    #[crate::test]
    fn an_unrelated_cached_popup_keeps_its_paint_during_offset_fallback(cx: &mut TestAppContext) {
        for scroll in [None, Some(ScrollHandle::new())] {
            let reader = cx.new(|_| Reader {
                scroll: ScrollHandle::new(),
            });
            let popup = cx.new(|_| PopupSwatch {
                value: 0x200,
                scroll: scroll.clone(),
            });
            let sibling = cx.new(|_| Swatch { value: 0x300 });
            let (root, cx) = cx.add_window_view(|_, cx| CachedRow {
                row: cx.new(|_| Row {
                    views: vec![
                        (reader.into(), true),
                        (popup.clone().into(), true),
                        (sibling.clone().into(), true),
                    ],
                }),
            });
            assert!(painted(&draw(cx), 0x200));
            assert!(painted(&draw(cx), 0x200));

            let drawn = draw_after(cx, |_, cx| {
                // Exercise the cached row's fallback without a layout splice at the root.
                root.update(cx, |_, cx| cx.notify());
                popup.update(cx, |popup, _| popup.value = 0x201);
                sibling.update(cx, |sibling, cx| {
                    sibling.value = 0x301;
                    cx.notify();
                });
            });
            assert!(painted(&drawn, 0x301));
            assert!(painted(&drawn, 0x200));
            assert!(!painted(&drawn, 0x201));
        }
    }

    #[crate::test]
    fn a_render_offset_reader_between_layout_gaps_sees_the_first_write(cx: &mut TestAppContext) {
        let scroll = ScrollHandle::new();
        let first = cx.new(|_| Setter {
            scroll: scroll.clone(),
            value: 0,
        });
        let last = cx.new(|_| Setter {
            scroll: scroll.clone(),
            value: 0,
        });
        let reader = cx.new(|_| Reader { scroll });
        let cx = open(
            cx,
            false,
            vec![
                (first.clone().into(), false),
                (reader.into(), false),
                (last.clone().into(), false),
            ],
        );
        assert!(painted(&draw(cx), 0x100));

        let drawn = draw_after(cx, |_, cx| {
            first.update(cx, |setter, cx| {
                setter.value = 7;
                cx.notify();
            });
            last.update(cx, |setter, cx| {
                setter.value = 11;
                cx.notify();
            });
        });
        assert!(painted(&drawn, 0x107));
        assert_eq!(drawn, redraw(cx));
    }
}

/// A view drawn from last frame around the views built again in it copies
/// the deferred draws beside them, which it made itself or which a view
/// nested in it made, unless a view one of them holds has to be built again
/// too.
mod deferred_beside_gaps {
    use crate::{
        AnyView, AppContext as _, Context, Entity, Hsla, IntoElement, ParentElement as _, Render,
        StyleRefinement, Styled as _, TestAppContext, VisualTestContext, Window, canvas, deferred,
        div, point, px, rgb,
    };
    use std::{cell::Cell, rc::Rc};

    /// A square of the colour `value`.
    struct Swatch {
        value: u32,
    }
    impl Render for Swatch {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size(px(24.)).bg(rgb(self.value))
        }
    }

    /// A square of the colour `model` holds.
    struct ModelSwatch {
        model: Entity<u32>,
    }
    impl Render for ModelSwatch {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size(px(24.)).bg(rgb(*self.model.read(cx)))
        }
    }

    /// A square that asks, as it is painted, whether the pointer is over it:
    /// 0xff0000 if it is, 0x0000ff if not.
    struct HoverProbe;
    impl Render for HoverProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, crate::HitboxBehavior::Normal),
                |bounds, hitbox, window, _| {
                    let color = if hitbox.is_hovered(window) {
                        rgb(0xff0000)
                    } else {
                        rgb(0x0000ff)
                    };
                    window.paint_quad(crate::fill(bounds, color));
                },
            )
            .size(px(24.))
        }
    }

    /// A square of the colour `value`, deferred, as a popup is.
    struct Popup {
        value: u32,
    }
    impl Render for Popup {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            deferred(div().size(px(24.)).bg(rgb(self.value)))
        }
    }

    /// `gap` in place, a square of the colour 0x400 and each of `held`
    /// deferred by the row itself, and `popup`, which defers its own square;
    /// the views drawn as cached views if `cached`. Each of `held` is laid out
    /// on its own and deferred as the row is prepainted, as a webview's
    /// surface is, so it is built, and reads what it shows, after the row's
    /// own reading.
    struct Row {
        gap: Entity<Swatch>,
        held: Vec<AnyView>,
        popup: Entity<Popup>,
        cached: bool,
        renders: Rc<Cell<usize>>,
    }
    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            let cached = self.cached;
            let view = move |view: AnyView| {
                if cached {
                    view.cached(StyleRefinement::default().size(px(24.)))
                        .into_any_element()
                } else {
                    view.into_any_element()
                }
            };
            div()
                .flex()
                .child(view(self.gap.clone().into()))
                .child(deferred(div().size(px(24.)).bg(rgb(0x400))))
                .children(self.held.iter().map(|held| {
                    let mut held = view(held.clone());
                    canvas(
                        move |bounds, window, cx| {
                            held.layout_as_root(bounds.size.into(), window, cx);
                            window.defer_draw(held, bounds.origin, 0, None);
                        },
                        |_, _, _, _| {},
                    )
                    .size(px(24.))
                }))
                .child(view(self.popup.clone().into()))
        }
    }

    /// `row` drawn as a cached view.
    struct CachedRow {
        row: Entity<Row>,
    }
    impl Render for CachedRow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                self.row
                    .clone()
                    .cached(StyleRefinement::default().w(px(200.)).h(px(24.))),
            )
        }
    }

    struct Views {
        gap: Entity<Swatch>,
        held: Entity<ModelSwatch>,
        model: Entity<u32>,
        renders: Rc<Cell<usize>>,
    }

    /// Opens a window of a row whose views are drawn as cached views, the
    /// row too, if `cached`, and draws it twice.
    fn open(cx: &mut TestAppContext, cached: bool) -> (Views, &mut VisualTestContext) {
        let renders = Rc::new(Cell::new(0));
        let gap = cx.new(|_| Swatch { value: 0x100 });
        let model = cx.new(|_| 0x200u32);
        let held = cx.new(|_| ModelSwatch {
            model: model.clone(),
        });
        let popup = cx.new(|_| Popup { value: 0x300 });
        let probe = cx.new(|_| HoverProbe);
        let new_row = {
            let (gap, renders) = (gap.clone(), renders.clone());
            let held = vec![held.clone().into(), probe.into()];
            move || Row {
                gap,
                held,
                popup,
                cached,
                renders,
            }
        };
        let cx = if cached {
            cx.add_window_view(|_, cx| CachedRow {
                row: cx.new(|_| new_row()),
            })
            .1
        } else {
            cx.add_window_view(|_, _| new_row()).1
        };
        draw(cx);
        draw(cx);
        (
            Views {
                gap,
                held,
                model,
                renders,
            },
            cx,
        )
    }

    /// Draws a frame, returning the colours it painted.
    fn draw(cx: &mut VisualTestContext) -> Vec<Option<Hsla>> {
        draw_after(cx, |_, _| {})
    }

    /// Makes `change` and draws the frame that follows it, before a test
    /// window draws itself as it does once the change is taken in, returning
    /// the colours it painted.
    fn draw_after(
        cx: &mut VisualTestContext,
        change: impl FnOnce(&mut Window, &mut crate::App),
    ) -> Vec<Option<Hsla>> {
        cx.update(|window, cx| {
            change(window, cx);
            window.draw(cx).clear(cx);
            window
                .painted_quads()
                .iter()
                .map(|quad| quad.background.as_solid())
                .collect()
        })
    }

    /// Draws the window built again in full, returning the colours painted.
    fn redraw(cx: &mut VisualTestContext) -> Vec<Option<Hsla>> {
        cx.update(|window, _| window.refresh());
        draw(cx)
    }

    fn painted(colors: &[Option<Hsla>], color: u32) -> bool {
        colors.contains(&Some(Hsla::from(rgb(color))))
    }

    fn set(swatch: &Entity<Swatch>, value: u32, cx: &mut VisualTestContext) {
        swatch.update(cx, |swatch, cx| {
            swatch.value = value;
            cx.notify();
        });
    }

    /// A view notified beside deferred draws none of whose views changed
    /// builds that view alone: the row is drawn from last frame around it,
    /// its deferred draws with it, and paints what it would built again.
    #[crate::test]
    fn deferred_draws_beside_a_rebuilt_view_are_copied(cx: &mut TestAppContext) {
        for cached in [false, true] {
            let (views, cx) = open(cx, cached);
            let renders = views.renders.get();

            set(&views.gap, 0x101, cx);
            let drawn = draw(cx);
            assert_eq!(
                views.renders.get(),
                renders,
                "the row is drawn around the view (cached: {cached})"
            );
            for color in [0x101, 0x400, 0x200, 0x300] {
                assert!(painted(&drawn, color), "{color:#x} (cached: {cached})");
            }
            assert_eq!(drawn, redraw(cx), "cached: {cached}");
        }
    }

    /// A view held by a deferred draw that the row made itself, notified
    /// with a view beside it, is built again too, though it is no view
    /// nested in the row's record to be built in a gap. What it shows comes
    /// from a model written without a notification, which leaves the row's
    /// own reads unchanged: only the held view's notification tells.
    #[crate::test]
    fn a_view_held_by_a_deferred_draw_beside_a_rebuilt_view_is_built_again(
        cx: &mut TestAppContext,
    ) {
        for cached in [false, true] {
            let (views, cx) = open(cx, cached);

            set(&views.gap, 0x101, cx);
            views.model.update(cx, |model, _| *model = 0x201);
            views.held.update(cx, |_, cx| cx.notify());
            let drawn = draw(cx);
            assert!(painted(&drawn, 0x101), "cached: {cached}");
            assert!(
                painted(&drawn, 0x201),
                "the held view shows its change (cached: {cached})"
            );
            assert!(!painted(&drawn, 0x200), "cached: {cached}");
            assert_eq!(drawn, redraw(cx), "cached: {cached}");
        }
    }

    /// A view held by a deferred draw that the row made itself, whose model
    /// was changed and notified, with a view beside it notified, is built
    /// again too, though only the model was notified, not the view.
    #[crate::test]
    fn a_held_view_whose_model_was_notified_is_built_again(cx: &mut TestAppContext) {
        for cached in [false, true] {
            let (views, cx) = open(cx, cached);

            set(&views.gap, 0x101, cx);
            views.model.update(cx, |model, cx| {
                *model = 0x201;
                cx.notify();
            });
            let drawn = draw(cx);
            assert!(painted(&drawn, 0x201), "cached: {cached}");
            assert!(!painted(&drawn, 0x200), "cached: {cached}");
            assert_eq!(drawn, redraw(cx), "cached: {cached}");
        }
    }

    /// A view held by a deferred draw that the row made itself, whose hover
    /// changed, though nothing notified it, beside a view that was notified,
    /// is built again with it.
    #[crate::test]
    fn a_held_view_whose_hover_changed_is_built_again(cx: &mut TestAppContext) {
        for cached in [false, true] {
            let (views, cx) = open(cx, cached);
            assert!(painted(&draw(cx), 0x0000ff), "cached: {cached}");

            let drawn = draw_after(cx, |window, cx| {
                window.simulate_mouse_move(point(px(84.), px(12.)), cx);
                views.gap.update(cx, |swatch, cx| {
                    swatch.value = 0x101;
                    cx.notify();
                });
            });
            assert!(painted(&drawn, 0x101), "cached: {cached}");
            assert!(
                painted(&drawn, 0xff0000),
                "the pointer is over the probe (cached: {cached})"
            );
            assert_eq!(drawn, redraw(cx), "cached: {cached}");
        }
    }
}
