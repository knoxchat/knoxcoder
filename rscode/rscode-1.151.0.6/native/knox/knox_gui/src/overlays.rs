// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What opens above the composer: the models, rules, prompts, context, tools, history and settings.

use gpui::{AnyElement, Context, IntoElement, Window, div};
use knox_view::state::Overlay;

use crate::ui::Ui;
use crate::view::KnoxView;

#[derive(Default)]
pub struct Overlays;

impl Overlays {
    pub fn draw(&mut self, _ui: &Ui, _overlay: Overlay, _window: &mut Window, _cx: &mut Context<KnoxView>) -> AnyElement {
        div().into_any_element()
    }
}
