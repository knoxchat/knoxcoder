// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How the composer folds away and comes back, and how an overlay above it appears and goes.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Animation, AnimationExt, AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, Styled, Window, canvas, div, ease_in_out, px};
use knox_view::chrome::{OVERLAY_FADE_MS, shows_overlay};
use knox_view::state::{Overlay, Target};

use super::Composer;
use crate::overlays::Overlays;
use crate::ui::Ui;
use crate::view::KnoxView;

const FOLDING: Duration = Duration::from_millis(360);

#[derive(Default)]
pub struct Fold {
    /// Of the part that folds, when it was drawn in full last.
    height: Rc<Cell<f32>>,
    is_moving: bool,
    /// Counts the times, so that the end of one does not end the next.
    count: usize,
}

impl Fold {
    pub fn is_folded(&self, is_collapsed: bool) -> bool {
        is_collapsed && !self.is_moving
    }

    pub fn draw(&self, section: Div, is_collapsed: bool) -> AnyElement {
        if !self.is_moving {
            let height = self.height.clone();
            let measure = canvas(move |bounds, _, _| height.set(f32::from(bounds.size.height)), |_, (), _, _| ()).absolute().inset_0();
            return section.relative().child(measure).into_any_element();
        }
        let height = self.height.get();
        let animation = Animation::new(FOLDING).with_easing(ease_in_out);
        let fold = move |section: Div, at: f32| {
            let shown = if is_collapsed { 1. - at } else { at };
            // A height that was never measured cannot be moved.
            let section = if height > 0. { section.h(px(height * shown)) } else { section };
            section.opacity(shown)
        };
        div().flex_none().w_full().overflow_hidden().child(section.flex_none()).with_animation(("fold", self.count), animation, fold).into_any_element()
    }
}

#[derive(Default)]
pub struct Fade {
    shown: Option<Overlay>,
    pub(super) leaving: Option<Overlay>,
    count: usize,
}

impl Fade {
    pub fn draw(&mut self, ui: &Ui, overlays: &mut Overlays, window: &mut Window, cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        let wanted = ui.state.overlay.filter(|_| shows_overlay(&ui.state));
        let duration = Duration::from_millis(OVERLAY_FADE_MS);
        if wanted != self.shown {
            self.count += 1;
            let before = std::mem::replace(&mut self.shown, wanted);
            self.leaving = before.filter(|_| wanted.is_none() && !ui.reduces_motion);
            if self.leaving.is_some() {
                let count = self.count;
                later(duration, cx, move |composer| {
                    if composer.fade.count == count {
                        composer.fade.leaving = None;
                    }
                });
            }
        }
        let overlay = overlays.draw(ui, self.shown.or(self.leaving)?, window, cx);
        if ui.reduces_motion {
            return Some(overlay);
        }
        let is_leaving = self.leaving.is_some();
        // What goes takes no more clicks.
        let cover = is_leaving.then(|| div().absolute().inset_0().occlude());
        let overlay = div().relative().w_full().flex().flex_col().min_h_0().child(overlay).children(cover);
        let fade = move |overlay: Div, at: f32| overlay.opacity(if is_leaving { 1. - at } else { at });
        Some(overlay.with_animation(("overlay", self.count), Animation::new(duration), fade).into_any_element())
    }
}

/// Changes the composer after this time, and draws again.
fn later(time: Duration, cx: &mut Context<KnoxView>, change: impl FnOnce(&mut Composer) + 'static) {
    cx.spawn(async move |view, cx| {
        cx.background_executor().timer(time).await;
        // An error means that the view has closed.
        _ = view.update(cx, |view, cx| {
            change(&mut view.composer);
            cx.notify();
        });
    })
    .detach();
}

impl KnoxView {
    /// Hides or shows everything but the bars around the composer. The draft and the caret stay as they are.
    pub(super) fn fold_composer(&mut self, folds: bool, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller().clone();
        if controller.store.read(|state| state.panels.composer_collapsed) == folds {
            return;
        }
        controller.set_composer_collapsed(folds);
        // It gets the keyboard, but not when it shows for the sake of an overlay.
        let takes_focus = controller.store.update(|state| {
            state.composer.focused = !folds && state.overlay.is_none();
            state.composer.focused
        });
        if takes_focus {
            self.focus_editor_of(Target::Composer, window, cx);
        } else if self.composer.editor(Target::Composer).is_some_and(|editor| editor.has_focus(window, cx)) {
            // The keys of the view still work.
            window.focus(&self.focus, cx);
        }
        if !self.ui(cx).reduces_motion {
            let fold = &mut self.composer.fold;
            (fold.is_moving, fold.count) = (true, fold.count + 1);
            let count = fold.count;
            later(FOLDING, cx, move |composer| composer.fold.is_moving &= composer.fold.count != count);
        }
        cx.notify();
    }
}
