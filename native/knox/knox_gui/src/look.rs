// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Colours and fonts of the window, which the app hands over whenever the theme or a font setting changes.

use std::rc::Rc;

use gpui::{
    AnyView, App, AppContext, Context, Font, Global, InteractiveElement, IntoElement, ParentElement, Render, Rgba, SharedString, Styled, Window, div, px, rgb,
};
use knox_util::i18n::Language;
use knox_view::text::Text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dark,
    Light,
    HighContrastDark,
    HighContrastLight,
}

impl Kind {
    pub fn is_light(self) -> bool {
        matches!(self, Self::Light | Self::HighContrastLight)
    }

    pub fn is_high_contrast(self) -> bool {
        matches!(self, Self::HighContrastDark | Self::HighContrastLight)
    }
}

#[derive(Clone)]
pub struct Look {
    pub kind: Kind,
    /// The colour of the theme for an id such as `input.background`.
    pub theme: Rc<dyn Fn(&str) -> Option<Rgba>>,
    pub font: SharedString,
    pub code_font: Font,
    /// `editor.fontSize`.
    pub code_size: f32,
    /// Of Knox's texts. The user chooses it in the title bar, apart from the editor's.
    pub language: Language,
    /// The user asked the system for less motion.
    pub reduces_motion: bool,
}

/// `color-mix(in srgb, over amount%, under)`.
pub fn mix(over: Rgba, under: Rgba, amount: f32) -> Rgba {
    // Premultiplied, as CSS mixes.
    let alpha = over.a * amount + under.a * (1. - amount);
    let channel = |over_channel: f32, under_channel: f32| {
        if alpha == 0. { 0. } else { (over_channel * over.a * amount + under_channel * under.a * (1. - amount)) / alpha }
    };
    Rgba { r: channel(over.r, under.r), g: channel(over.g, under.g), b: channel(over.b, under.b), a: alpha }
}

/// `color-mix(in srgb, color amount%, transparent)`.
pub fn fade(color: Rgba, amount: f32) -> Rgba {
    Rgba { a: color.a * amount, ..color }
}

impl Look {
    /// `var(--vscode-…)`. A colour that the theme does not have draws nothing.
    pub fn color(&self, id: &str) -> Rgba {
        (self.theme)(id).unwrap_or(Rgba { r: 0., g: 0., b: 0., a: 0. })
    }

    /// `var(--vscode-a, var(--vscode-b, …))`: the first that the theme has, else `fallback`, a `0xRRGGBB`.
    pub fn first(&self, ids: &[&str], fallback: u32) -> Rgba {
        ids.iter().find_map(|id| (self.theme)(id)).unwrap_or_else(|| rgb(fallback))
    }

    /// Knox's teal, for icons and labels.
    pub fn primary(&self) -> Rgba {
        rgb(0x159994)
    }

    /// The teal of links, focus rings and marks. Darker in a light theme, to keep the contrast.
    pub fn accent(&self) -> Rgba {
        if self.kind.is_light() { rgb(0x0f7a76) } else { self.primary() }
    }

    /// Behind the text of a filled button.
    pub fn fill(&self) -> Rgba {
        self.accent()
    }

    pub fn on_fill(&self) -> Rgba {
        rgb(0xffffff)
    }

    pub fn foreground(&self) -> Rgba {
        self.first(&["foreground"], if self.kind.is_light() { 0x3b3b3b } else { 0xcccccc })
    }

    /// Of descriptions and other secondary text.
    pub fn muted(&self) -> Rgba {
        self.first(&["descriptionForeground", "foreground"], 0x9d9d9d)
    }

    pub fn error(&self) -> Rgba {
        self.first(&["errorForeground"], 0xf85149)
    }

    pub fn warning(&self) -> Rgba {
        self.first(&["editorWarning.foreground"], 0xcca700)
    }

    pub fn border(&self) -> Rgba {
        self.first(&["widget.border", "panel.border", "input.border"], 0x454545)
    }

    /// Around what a high contrast theme sets apart with a line.
    pub fn contrast_border(&self) -> Option<Rgba> {
        self.kind.is_high_contrast().then(|| self.first(&["contrastBorder"], 0x6fc3df))
    }

    pub fn text(&self, key: &str) -> SharedString {
        self.text_with(key, &[])
    }

    pub fn text_with(&self, key: &str, args: &[(&str, &dyn std::fmt::Display)]) -> SharedString {
        knox_view::TEXTS.translate(self.language, key, args).into()
    }
}

struct Tooltip(SharedString);

/// The look of the window that draws now. A tooltip is a view of its own, which nobody hands one.
#[derive(Default)]
struct TooltipLook(Option<Look>);

impl Global for TooltipLook {}

impl Look {
    /// The tooltips of the window look like this from now on.
    pub fn set_for_tooltips(&self, cx: &mut App) {
        cx.set_global(TooltipLook(Some(self.clone())));
    }
}

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.try_global::<TooltipLook>().and_then(|look| look.0.clone());
        let color = |id: &str, fallback: u32| look.as_ref().map_or(rgb(fallback), |look| look.first(&[id], fallback));
        div()
            .debug_selector(|| "knox-tooltip".into())
            .max_w(px(480.))
            .px(px(8.))
            .py(px(3.))
            .rounded(px(6.))
            .border_1()
            .bg(color("editorHoverWidget.background", 0x202020))
            .border_color(color("editorHoverWidget.border", 0x454545))
            .text_color(color("editorHoverWidget.foreground", 0xcccccc))
            .text_size(px(12.))
            .line_height(px(17.))
            .child(self.0.clone())
    }
}

/// What `knox_view` says, in the user's language.
pub(crate) fn show(look: &Look, text: &Text) -> SharedString {
    text.show(look.language).into()
}

/// The edge of a card on a page, and the lines between the parts of one.
pub(crate) fn edge(look: &Look) -> Rgba {
    look.contrast_border().unwrap_or_else(|| look.first(&["panel.border", "widget.border"], 0x454545))
}

/// For `.tooltip(…)` of an element with an id.
pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tooltip(text.clone())).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_mix_as_in_css() {
        let (red, clear) = (rgb(0xff0000), Rgba { r: 0., g: 0., b: 0., a: 0. });
        assert_eq!(mix(red, clear, 0.25), Rgba { r: 1., g: 0., b: 0., a: 0.25 });
        assert_eq!(mix(red, rgb(0x0000ff), 0.5), Rgba { r: 0.5, g: 0., b: 0.5, a: 1. });
        assert_eq!(fade(red, 0.4).a, 0.4);
    }
}
