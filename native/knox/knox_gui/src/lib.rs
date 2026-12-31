// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Draws Knox's views. What they show and do is in `knox_view`; the window around them is the app's.
//!
//! [`view::KnoxView`] is a view: the chat, or one of the pages. Its parts get a [`ui::Ui`] with everything that they draw with. The rest
//! here is shared: [`widgets`], [`markdown`], [`code`], [`field`] and [`rich_text`].

mod attached;
mod checkpoints;
pub mod code;
mod composer;
#[cfg(test)]
mod cost;
mod department;
pub mod field;
pub mod icons;
pub mod images;
pub mod look;
pub mod markdown;
mod memory;
mod overlays;
mod pages;
mod panels;
mod recipe_card;
pub mod rich_text;
pub mod shell;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
pub mod text_lines;
mod transcript;
pub mod ui;
pub mod view;
pub mod widgets;
