// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Checkpoint Graph.

use gpui::{AnyElement, Context, IntoElement, Styled, Window, div};

use crate::ui::Ui;
use crate::view::KnoxView;

#[derive(Default)]
pub struct Checkpoints;

impl Checkpoints {
    pub fn draw(&mut self, _ui: &Ui, _window: &mut Window, _cx: &mut Context<KnoxView>) -> AnyElement {
        div().size_full().into_any_element()
    }
}
