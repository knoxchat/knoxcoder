// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Coloured text: what terminals print, and the trees Knox draws like one.

use std::ops::Range;

/// The colours that programs and trees name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Foreground,
    /// 0 to 7: black, red, green, yellow, blue, magenta, cyan, white. 8 to 15: the bright ones.
    Ansi(u8),
    Rgb(u8, u8, u8),
}

impl Color {
    pub const RED: Self = Self::Ansi(1);
    pub const GREEN: Self = Self::Ansi(2);
    pub const YELLOW: Self = Self::Ansi(3);
    pub const BLUE: Self = Self::Ansi(4);
    pub const MAGENTA: Self = Self::Ansi(5);
    pub const CYAN: Self = Self::Ansi(6);
    pub const GRAY: Self = Self::Ansi(8);
}

pub struct Palette {
    pub foreground: u32,
    pub ansi: [u32; 16],
}

pub const DARK: Palette = Palette {
    foreground: 0xabb2bf,
    ansi: [
        0x282c34, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf, 0x5c6370, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2,
        0xffffff,
    ],
};

pub const LIGHT: Palette = Palette {
    foreground: 0x383a42,
    ansi: [
        0x383a42, 0xe45649, 0x50a14f, 0xc18401, 0x4078f2, 0xa626a4, 0x0184bc, 0xa0a1a7, 0x696c77, 0xe45649, 0x50a14f, 0xc18401, 0x4078f2, 0xa626a4, 0x0184bc,
        0x383a42,
    ],
};

impl Palette {
    /// `0xRRGGBB`.
    pub fn rgb(&self, color: Color) -> u32 {
        match color {
            Color::Foreground => self.foreground,
            Color::Ansi(index) => self.ansi[usize::from(index) % 16],
            Color::Rgb(r, g, b) => u32::from_be_bytes([0, r, g, b]),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub color: Option<Color>,
    pub bold: bool,
    pub dim: bool,
}

impl From<Color> for Style {
    fn from(color: Color) -> Self {
        Self { color: Some(color), ..Self::default() }
    }
}

/// Text and the styles of its parts, by byte range. The rest has the default style.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Painted {
    pub text: String,
    pub styles: Vec<(Range<usize>, Style)>,
}

impl Painted {
    pub fn push(&mut self, text: &str, style: impl Into<Style>) {
        let (start, style) = (self.text.len(), style.into());
        self.text.push_str(text);
        if style != Style::default() && !text.is_empty() {
            self.styles.push((start..self.text.len(), style));
        }
    }
}

/// The text without colours and cursor movement, so that none shows as a box.
pub fn strip(text: &str) -> String {
    let text = re!(r"\x1B\[[0-9;?]*[ -/]*[@-~]").replace_all(text, "");
    let text = re!(r"\x1B\][^\x07\x1B]*(?:\x07|\x1B\\)").replace_all(&text, "");
    let text = re!(r"\x1B[@-Z\\-_]").replace_all(&text, "");
    re!(r"\u009B[0-9;]*[ -/]*[@-~]").replace_all(&text, "").into_owned()
}

/// Reads the colours of a program's output.
pub fn parse(text: &str) -> Painted {
    let mut painted = Painted::default();
    let (mut style, mut end) = (Style::default(), 0);
    for found in re!(r"\x1b\[([0-9;]*)m").captures_iter(text) {
        let Some(whole) = found.get(0) else { continue };
        painted.push(&strip(&text[end..whole.start()]), style);
        end = whole.end();
        apply(&mut style, &found[1]);
    }
    painted.push(&strip(&text[end..]), style);
    painted
}

fn apply(style: &mut Style, codes: &str) {
    let mut codes = codes.split(';').map(|code| code.parse::<u8>().unwrap_or(0));
    while let Some(code) = codes.next() {
        match code {
            0 => *style = Style::default(),
            1 => style.bold = true,
            2 => style.dim = true,
            22 => (style.bold, style.dim) = (false, false),
            30..=37 => style.color = Some(Color::Ansi(code - 30)),
            90..=97 => style.color = Some(Color::Ansi(code - 82)),
            38 | 48 => {
                let color = match codes.next() {
                    Some(2) => codes.next().zip(codes.next()).zip(codes.next()).map(|((r, g), b)| Color::Rgb(r, g, b)),
                    Some(5) => codes.next().map(indexed),
                    _ => None,
                };
                if code == 38 && color.is_some() {
                    style.color = color;
                }
            }
            39 => style.color = None,
            _ => {}
        }
    }
}

/// xterm's 256 colours: 16 named ones, a 6×6×6 cube and 24 grays.
fn indexed(index: u8) -> Color {
    let level = |step: u8| if step == 0 { 0 } else { 55 + step * 40 };
    match index {
        0..=15 => Color::Ansi(index),
        16..=231 => Color::Rgb(level((index - 16) / 36), level((index - 16) / 6 % 6), level((index - 16) % 6)),
        232.. => Color::Rgb(8 + (index - 232) * 10, 8 + (index - 232) * 10, 8 + (index - 232) * 10),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_of_a_program() {
        assert_eq!(strip("\x1b[31mfoo\x1b[0m\x1b]0;title\x07"), "foo");
        let bold = Style { bold: true, ..Color::RED.into() };
        for (text, plain, styles) in [
            ("plain", "plain", vec![]),
            ("a\x1b[31mb\x1b[1mc\x1b[0md", "abcd", vec![(1..2, Color::RED.into()), (2..3, bold)]),
            ("\x1b[38;2;1;2;3mx\x1b[39my", "xy", vec![(0..1, Color::Rgb(1, 2, 3).into())]),
            ("\x1b[38;5;196mx\x1b[48;5;31my", "xy", vec![(0..1, Color::Rgb(255, 0, 0).into()), (1..2, Color::Rgb(255, 0, 0).into())]),
            ("\x1b[2K\x1b[92mok", "ok", vec![(0..2, Color::Ansi(10).into())]),
        ] {
            assert_eq!(parse(text), Painted { text: plain.into(), styles }, "{text:?}");
        }
        assert_eq!((DARK.rgb(Color::CYAN), LIGHT.rgb(Color::Rgb(1, 2, 3))), (0x56b6c2, 0x010203));
    }
}
