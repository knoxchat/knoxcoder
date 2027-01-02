// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What every part of a view gets to draw with.

use std::cell::RefCell;
use std::fmt::Display;
use std::ops::Deref;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, FocusHandle, SharedString, WeakEntity, Window};
use knox_view::chrome::{running_jobs, turn_is_active};
use knox_view::controller::Controller;
use knox_view::input::submit::is_send_disabled;
use knox_view::state::State;

use crate::code::CodeBlocks;
use crate::look::Look;
use crate::markdown::{KnownCodes, MarkdownCache};
use crate::rich_text::Selection;
use crate::shell::Shell;
use crate::view::KnoxView;

/// What goes on. It takes a look through the whole chat to tell.
#[derive(Clone, Copy)]
pub(crate) struct Busy {
    pub is_active: bool,
    pub is_send_disabled: bool,
    pub running_jobs: usize,
}

/// Of the last state that was drawn.
pub(crate) type KeptBusy = Rc<RefCell<Option<(Arc<State>, Busy)>>>;

/// Cheap to clone, so that a listener or a row of a list has its own. It derefs to the [`Look`].
#[derive(Clone)]
pub struct Ui {
    /// The state of this frame. Listeners read the store instead, because by then it is another one.
    pub state: Arc<State>,
    pub controller: Arc<Controller>,
    pub look: Rc<Look>,
    pub shell: Rc<dyn Shell>,
    /// What the user has selected of the texts in the view.
    pub selection: Selection,
    pub codes: CodeBlocks,
    pub markdown: MarkdownCache,
    pub known: KnownCodes,
    pub(crate) busy: KeptBusy,
    pub view: WeakEntity<KnoxView>,
    /// The view as a whole. It contains the focus while the user works in the view.
    pub focus: FocusHandle,
}

impl Deref for Ui {
    type Target = Rc<Look>;

    fn deref(&self) -> &Rc<Look> {
        &self.look
    }
}

impl Ui {
    /// The base size of the texts, which the user sets in Knox's settings.
    pub fn size(&self) -> f32 {
        self.state.settings.font_size as f32
    }

    pub(crate) fn busy(&self) -> Busy {
        let state = &self.state;
        let mut kept = self.busy.borrow_mut();
        if let Some((_, busy)) = kept.as_ref().filter(|(of, _)| Arc::ptr_eq(of, state)) {
            return *busy;
        }
        let busy = Busy { is_active: turn_is_active(state), is_send_disabled: is_send_disabled(state), running_jobs: running_jobs(state) };
        *kept = Some((state.clone(), busy));
        busy
    }

    /// The text for one or for several: `key` or `key_plural`.
    pub fn count_text(&self, key: &str, count: usize) -> SharedString {
        let plural = format!("{key}_plural");
        self.text_with(if count == 1 { key } else { &plural }, &[("count", &count as &dyn Display)])
    }

    /// A listener that has the controller.
    pub fn act<E: ?Sized>(&self, act: impl Fn(&Arc<Controller>) + 'static) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let controller = self.controller.clone();
        move |_, _, cx| {
            cx.stop_propagation();
            act(&controller);
        }
    }

    /// A listener that changes the view, which draws again.
    pub fn change<E: ?Sized>(
        &self,
        change: impl Fn(&mut KnoxView, &mut Window, &mut gpui::Context<KnoxView>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let view = self.view.clone();
        move |_, window, cx| {
            cx.stop_propagation();
            // An error means that the view has closed.
            _ = view.update(cx, |view, cx| {
                change(view, window, cx);
                cx.notify();
            });
        }
    }
}
