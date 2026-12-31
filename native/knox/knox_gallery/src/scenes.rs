// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the gallery can show. Each area of the views has a file with its scenes.

mod chat;
mod composer;
mod controls;

use gpui::{AnyElement, Context, Window};
use knox_gui::ui::Ui;
use knox_gui::view::KnoxView;
use knox_view::State;
use knox_view::state::Route;

pub struct Scene {
    pub name: &'static str,
    /// `None`: the chat.
    pub route: Option<Route>,
    pub set: fn(&mut State),
    /// Drawn in the place of the page.
    pub draw: Option<fn(&Ui, &mut Window, &mut Context<KnoxView>) -> AnyElement>,
}

pub fn all() -> impl Iterator<Item = &'static Scene> {
    [chat::SCENES, composer::SCENES, controls::SCENES].into_iter().flatten()
}
