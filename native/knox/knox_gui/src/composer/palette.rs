// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The colours of the part of the composer that folds, and of a sent message while it is edited. A dark theme gets Knox's own colours
//! there, a light one keeps its own.

use std::rc::Rc;

use gpui::{Rgba, rgb, rgba};

use crate::field::FieldStyle;
use crate::look::{Look, fade};

/// What stands in the place of the theme's colours, for everything that is drawn there.
const DARK: [(&str, u32); 7] = [
    ("input.background", 0x22262d),
    ("foreground", 0xabb2bf),
    ("editor.foreground", 0xc8ccd4),
    ("descriptionForeground", 0x7f848e),
    ("input.placeholderForeground", 0x636d83),
    ("focusBorder", 0x61afef),
    ("widget.border", 0x333843),
];

#[derive(Clone, Copy)]
pub struct Palette {
    pub background: Rgba,
    /// Around the text while it has the focus: its border and its background.
    pub focused: (Rgba, Rgba),
    /// Around all of it, and between the toolbar and the text.
    pub edge: Option<Rgba>,
    pub icon: Rgba,
    /// The model, Send, and what is chosen.
    pub main: Rgba,
    pub effort: Rgba,
    pub stop: Rgba,
    pub stop_fill: Rgba,
    /// The buttons that hide and show the composer.
    pub fold: Rgba,
    text: Rgba,
    placeholder: Rgba,
    caret: Rgba,
    chip: (Rgba, Rgba),
}

/// The look with [`DARK`] in a dark theme.
pub fn look_inside(look: &Rc<Look>) -> Rc<Look> {
    if look.kind.is_light() {
        return look.clone();
    }
    let theme = look.theme.clone();
    let theme = move |id: &str| DARK.iter().find(|(known, _)| *known == id).map(|(_, color)| rgb(*color)).or_else(|| theme(id));
    Rc::new(Look { theme: Rc::new(theme), ..(**look).clone() })
}

impl Palette {
    /// `look` is one of [`look_inside`].
    pub fn of(look: &Look) -> Self {
        let background = look.first(&["input.background"], 0x2d2d2d);
        let text = look.first(&["editor.foreground"], 0xffffff);
        if look.kind.is_light() {
            let accent = look.accent();
            let focused = look.first(&["list.activeSelectionBackground"], 0x1bbe84);
            return Self {
                background,
                focused: (focused, background),
                edge: None,
                icon: accent,
                main: accent,
                effort: accent,
                stop: rgb(0xb45309),
                stop_fill: rgba(0xfd7e1433),
                fold: rgb(0x0f766e),
                text,
                placeholder: rgba(0x00000059),
                caret: rgb(0x20c997),
                chip: (accent, fade(look.primary(), 0.15)),
            };
        }
        Self {
            background,
            focused: (look.contrast_border().unwrap_or(rgba(0x00000000)), rgb(0x262a32)),
            edge: Some(look.contrast_border().unwrap_or(rgb(0x333843))),
            icon: rgb(0x56b6c2),
            main: rgb(0x61afef),
            effort: rgb(0xc678dd),
            stop: rgb(0xe5c07b),
            stop_fill: rgba(0xe5c07b2e),
            fold: rgb(0x20c997),
            text,
            placeholder: rgb(0x636d83),
            caret: rgb(0x61afef),
            chip: (rgb(0x61afef), rgba(0x61afef26)),
        }
    }

    pub fn field(&self, look: &Look, size: f32) -> FieldStyle {
        FieldStyle {
            font: gpui::font(look.font.clone()),
            size,
            line_height: (size * 1.6).round(),
            color: self.text,
            placeholder: self.placeholder,
            caret: self.caret,
            selection: look.first(&["editor.selectionBackground"], 0x264f78),
            chip: self.chip,
        }
    }

    pub fn placeholder(&self) -> Rgba {
        self.placeholder
    }

    pub fn chip(&self) -> Rgba {
        self.chip.0
    }
}
