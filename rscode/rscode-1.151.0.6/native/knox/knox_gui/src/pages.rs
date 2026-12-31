// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The smaller pages: statistics, settings, models and the changes of a turn.

use gpui::{AnyElement, Context, IntoElement, Styled, Window, div};

use knox_view::state::Route;

use crate::ui::Ui;
use crate::view::KnoxView;

#[derive(Default)]
pub struct Pages;

impl Pages {
    pub fn draw(&mut self, _ui: &Ui, _route: Route, _window: &mut Window, _cx: &mut Context<KnoxView>) -> AnyElement {
        div().size_full().into_any_element()
    }
}
