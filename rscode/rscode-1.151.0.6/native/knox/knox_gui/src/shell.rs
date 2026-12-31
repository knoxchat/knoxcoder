// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Knox's views need of the window around them to draw.

use std::ops::Range;

use gpui::{AnyElement, App, HighlightStyle, Rgba, SharedString, Window};

/// The app has it, and calls come while a view draws.
pub trait Shell {
    /// An icon of the editor's own set, in a square box.
    fn codicon(&self, name: &str, size: f32, color: Rgba, cx: &App) -> AnyElement;

    /// The icon of a file in the user's icon theme, by its name. `None`: the theme has none.
    fn file_icon(&self, path: &str, size: f32, cx: &App) -> Option<AnyElement>;

    fn folder_icon(&self, path: &str, is_open: bool, size: f32, cx: &App) -> Option<AnyElement>;

    /// The language with this id, name, alias or file extension, or that of the file. `None`: the editor does not know it, or has no colours
    /// for it.
    fn highlighter(&self, language: &str, path: Option<&str>, cx: &App) -> Option<Box<dyn Highlighter>>;

    /// The keys of a command as the user has them now: `⌘L`.
    fn keys_of(&self, command: &str, cx: &App) -> Option<SharedString>;

    /// Opens a link that a text has in it. What is not a web address or a file asks first or does nothing.
    fn open_link(&self, link: &str, window: &mut Window, cx: &mut App);
}

/// Colours code line by line, in the colours of the theme at the time it was made.
pub trait Highlighter {
    /// The lines from `first` on are new or not the same any more.
    fn changed(&mut self, lines: &[String], first: usize);

    /// The styles of one line, by the bytes they are for. What is left out has the default colour.
    fn styles(&mut self, lines: &[String], line: usize) -> Vec<(Range<usize>, HighlightStyle)>;
}
