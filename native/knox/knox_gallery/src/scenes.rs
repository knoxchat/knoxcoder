// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the gallery can show. Each area of the views has a file with its scenes.

mod chat;
pub mod checkpoints;
mod composer;
mod controls;
pub mod department;
pub mod memory;
mod overlays;
mod pages;
mod panels;

use gpui::{AnyElement, Context, Window};
use knox_gui::ui::Ui;
use knox_gui::view::KnoxView;
use knox_view::State;
use knox_view::state::Route;

/// A value of the state from its JSON.
macro_rules! parse {
    ($($json:tt)*) => { serde_json::from_value(serde_json::json!($($json)*)).expect("a fixture") };
}
pub(crate) use parse;

pub struct Scene {
    pub name: &'static str,
    /// `None`: the chat.
    pub route: Option<Route>,
    pub set: fn(&mut State),
    /// Drawn in the place of the page.
    pub draw: Option<fn(&Ui, &mut Window, &mut Context<KnoxView>) -> AnyElement>,
}

pub fn all() -> impl Iterator<Item = &'static Scene> {
    let areas = [
        chat::SCENES,
        checkpoints::SCENES,
        composer::SCENES,
        controls::SCENES,
        department::SCENES,
        memory::SCENES,
        overlays::SCENES,
        pages::SCENES,
        panels::SCENES,
    ];
    areas.into_iter().flatten()
}
