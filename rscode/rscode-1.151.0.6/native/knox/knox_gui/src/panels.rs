// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the agent is doing, above the composer: the meter, jobs, the plan, changes to review, memories and more.

use gpui::{AnyElement, Context, Window};

use crate::ui::Ui;
use crate::view::KnoxView;

#[derive(Default)]
pub struct Panels;

impl Panels {
    /// The time and tokens of the turn. `None` when there is nothing to say.
    pub fn draw_meter(&mut self, _ui: &Ui, _window: &mut Window, _cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        None
    }

    /// The panels that have something to show, one below the other.
    pub fn draw(&mut self, _ui: &Ui, _window: &mut Window, _cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        None
    }
}
