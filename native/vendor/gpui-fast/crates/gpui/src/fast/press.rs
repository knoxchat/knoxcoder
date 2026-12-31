//! Presses and releases without redrawing the whole window.
//!
//! Upstream calls `window.refresh()` when an element with click listeners is
//! pressed or released, and when the pressed state of any element with an id
//! changes. A refreshed frame bypasses every retained view, so each click
//! anywhere in the window built every view in it again.
//!
//! Nothing painted reads an element's pending press, so the press and the
//! release redraw nothing. The two things a frame drawn after them did tell
//! are told here instead:
//!
//! - The hover listener is told on release whether the pointer is still over
//!   its element ([`resync_hover_on_release`]). While a press is held, mouse
//!   moves report the element as not hovered, and the refreshed frame's paint
//!   used to report it hovered again.
//! - The pressed state shows only through an `active` or `group_active`
//!   style, so a change of it redraws the view of an element that has one,
//!   and the retained subtrees around it ([`ActiveRedraw`]), as a hover style
//!   does. Other elements redraw nothing.

use std::{cell::RefCell, rc::Rc};

use smallvec::SmallVec;

use crate::{
    App, DispatchPhase, EntityId, GlobalElementId, Hitbox, HoverListenerMode, Interactivity,
    MouseDownEvent, MouseUpEvent, Window,
};

/// What a change of an element's pressed state redraws: its view and the
/// retained subtrees around it, or nothing for an element without an active
/// style, whose look does not depend on it.
#[derive(Clone)]
pub(crate) struct ActiveRedraw(Option<Rc<(EntityId, SmallVec<[GlobalElementId; 2]>)>>);

impl ActiveRedraw {
    /// What a change of the pressed state of the element being painted redraws.
    pub(crate) fn new(interactivity: &Interactivity, window: &Window) -> Self {
        let styled =
            interactivity.active_style.is_some() || interactivity.group_active_style.is_some();
        Self(styled.then(|| {
            Rc::new((
                window.current_view(),
                crate::fast::retained::enclosing_retained_subtrees(window),
            ))
        }))
    }

    /// Redraws the element's view and the retained subtrees around it, if its
    /// look depends on its pressed state.
    pub(crate) fn redraw(this: &Self, window: &mut Window, cx: &mut App) {
        if let Some(target) = this.0.as_ref() {
            let (view, subtrees) = &**target;
            crate::fast::retained::invalidate_retained_subtrees(window, subtrees);
            cx.notify(*view);
        }
    }
}

/// Tells a hover listener on release whether the pointer is over its element.
///
/// Must be registered after the element's click listeners, whose capture
/// handler clears the pending press first. Like the mouse-move listener, it
/// says nothing while a wheel holds hover still; the freeze tells the
/// listeners when it ends.
pub(crate) fn resync_hover_on_release(
    window: &mut Window,
    pending_mouse_down: &Rc<RefCell<Option<MouseDownEvent>>>,
    hitbox: &Hitbox,
    mode: HoverListenerMode,
    update_hover: impl Fn(bool, &mut Window, &mut App) + 'static,
) {
    let pending_mouse_down = pending_mouse_down.clone();
    let hitbox = hitbox.clone();
    window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture
            && pending_mouse_down.borrow().is_none()
            && !crate::fast::layers::hover_freeze::frozen(window)
        {
            let is_hovered = !cx.has_active_drag() && mode.is_hovered(&hitbox, window);
            update_hover(is_hovered, window, cx);
        }
    });
}
