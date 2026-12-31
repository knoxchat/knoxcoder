//! Focus as a dependency of retained subtrees: what moving the focus draws
//! again.
//!
//! Upstream GPUI refreshes the whole window when the focus moves
//! ([`crate::Window::focus`], [`crate::Window::blur`]), which here means that
//! no view is drawn from last frame: every focus change, a click into an
//! editor, a tab switch, opening a palette, builds and lays out the whole
//! window. Nothing else about the frame changed, so instead each subtree
//! records the focus it read while it was drawn, as it records the entities
//! and globals it read (see [`crate::fast::dependencies`]), and moving the
//! focus marks changed only what reads it:
//!
//! - whether a handle is focused ([`crate::FocusHandle::is_focused`], which
//!   [`crate::Window::handle_input`] and an element tracking focus ask too)
//!   changes for the handle focused before and the one focused now;
//! - whether a handle contains the focus
//!   ([`crate::FocusHandle::contains_focused`]) changes for the handles on
//!   either focus path;
//! - which handle is focused ([`crate::Window::focused`]) and whether a
//!   handle is within the focused one
//!   ([`crate::FocusHandle::within_focused`]) change on any move.
//!
//! Each of these is a [`StateVersion`] read into the recording that is open,
//! and bumped when the focus moves. A handle has versions only once a
//! subtree read it; those of handles dropped since are let go once there
//! are twice as many as last time, bumped first, so a subtree still holding
//! one is built again rather than kept forever.

use std::cell::RefCell;

use gpui_util::collections::FxHashMap;

use crate::{App, FocusHandle, FocusId, Window, fast::dependencies::StateVersion};

/// The versions of a handle's focus state that subtrees read.
#[derive(Default)]
struct HandleVersions {
    /// Whether the handle is focused.
    is: StateVersion,
    /// Whether the handle is focused or contains the focused handle.
    contains: StateVersion,
}

/// A window's focus versions. See the module documentation.
#[derive(Default)]
pub(crate) struct FocusReads {
    handles: RefCell<FxHashMap<FocusId, HandleVersions>>,
    /// Which handle is focused, for reads that depend on any move.
    any: StateVersion,
    /// How many handles had versions after the last sweep.
    swept_at: usize,
}

/// Notes, for any recording that is open, that whether `id` is focused was
/// read.
#[inline(always)]
pub(crate) fn read_is_focused(window: &Window, id: FocusId) {
    let ambient = &window.retained_state.ambient_reads;
    if ambient.recording() {
        let reads = &window.retained_state.focus_reads;
        ambient.note_state(&reads.handles.borrow_mut().entry(id).or_default().is);
    }
}

/// Notes, for any recording that is open, that whether `id` contains the
/// focus was read.
#[inline(always)]
pub(crate) fn read_contains_focused(window: &Window, id: FocusId) {
    let ambient = &window.retained_state.ambient_reads;
    if ambient.recording() {
        let reads = &window.retained_state.focus_reads;
        ambient.note_state(&reads.handles.borrow_mut().entry(id).or_default().contains);
    }
}

/// Notes, for any recording that is open, that something read which depends
/// on any move of the focus: which handle is focused.
#[inline(always)]
pub(crate) fn read_any(window: &Window) {
    let ambient = &window.retained_state.ambient_reads;
    if ambient.recording() {
        ambient.note_state(&window.retained_state.focus_reads.any);
    }
}

/// Marks changed what the focus moving from `previous` to the window's
/// current focus changes (see the module documentation), and asks for a
/// frame to draw it, unless one is being drawn: [`crate::Window::draw`]
/// asks for another itself when its focus listeners move the focus.
pub(crate) fn moved(window: &mut Window, previous: Option<FocusId>) {
    let reads = &window.retained_state.focus_reads;
    reads.any.bump();
    {
        let handles = reads.handles.borrow();
        if !handles.is_empty() {
            let tree = &window.rendered_frame.dispatch_tree;
            for id in [previous, window.focus].into_iter().flatten() {
                if let Some(versions) = handles.get(&id) {
                    versions.is.bump();
                    versions.contains.bump();
                }
                for ancestor in tree.focus_path(id) {
                    if ancestor != id
                        && let Some(versions) = handles.get(&ancestor)
                    {
                        versions.contains.bump();
                    }
                }
            }
        }
    }
    if window.invalidator.not_drawing() {
        window.invalidator.set_dirty(true);
    }
}

/// Lets go of the versions of handles dropped since, once there are twice
/// as many handles as after the last sweep. Called as a frame ends.
pub(crate) fn sweep(window: &mut Window, cx: &App) {
    let reads = &mut window.retained_state.focus_reads;
    let handles = reads.handles.get_mut();
    if handles.len() <= (2 * reads.swept_at).max(64) {
        return;
    }
    handles.retain(|id, versions| {
        let alive = FocusHandle::for_id(*id, &cx.focus_handles).is_some();
        if !alive {
            // A subtree that read it is drawn again rather than kept on a
            // version nothing bumps any more.
            versions.is.bump();
            versions.contains.bump();
        }
        alive
    });
    reads.swept_at = handles.len();
}
