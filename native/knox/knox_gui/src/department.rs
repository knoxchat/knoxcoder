// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Department.

use gpui::{AnyElement, Context, IntoElement, Styled, Window, div};

use crate::ui::Ui;
use crate::view::KnoxView;

#[derive(Default)]
pub struct Department;

impl Department {
    pub fn draw(&mut self, _ui: &Ui, _window: &mut Window, _cx: &mut Context<KnoxView>) -> AnyElement {
        div().size_full().into_any_element()
    }

    /// Its page in the settings.
    pub fn draw_settings(&mut self, _ui: &Ui, _window: &mut Window, _cx: &mut Context<KnoxView>) -> AnyElement {
        div().into_any_element()
    }
}
