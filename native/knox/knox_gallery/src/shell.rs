// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The little of an editor that the views need: the colours of a theme, simple icons, and highlighting that is good enough to look at.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

use anyhow::{Context as _, Result};
use gpui::{AnyElement, App, HighlightStyle, IntoElement, ParentElement, Rgba, SharedString, Styled, Window, div, px, rgb};
use knox_gui::shell::{Highlighter, Shell};
use serde_json::Value;

/// `hc_light` only has what differs from the defaults of the workbench.
const HC_LIGHT: [(&str, u32); 10] = [
    ("editor.background", 0xffffff),
    ("sideBar.background", 0xffffff),
    ("editor.foreground", 0x292929),
    ("foreground", 0x292929),
    ("descriptionForeground", 0x292929),
    ("input.background", 0xffffff),
    ("contrastBorder", 0x0f4a85),
    ("focusBorder", 0x006bbd),
    ("errorForeground", 0xb5200d),
    ("button.background", 0x0f4a85),
];

/// Defaults of the workbench that the themes leave out: dark and light.
const DEFAULTS: [(&str, u32, u32); 6] = [
    ("inputValidation.infoBackground", 0x063b49, 0xd6ecf2),
    ("inputValidation.infoBorder", 0x007acc, 0x007acc),
    ("inputValidation.warningBackground", 0x352a05, 0xf6f5d2),
    ("inputValidation.warningBorder", 0xb89500, 0xb89500),
    ("inputValidation.errorBackground", 0x5a1d1d, 0xf2dede),
    ("inputValidation.errorBorder", 0xbe1100, 0xbe1100),
];

/// The colours of a theme and of those that it includes. The files are JSON with comments.
pub fn load_theme(sources: &Path, name: &str) -> Result<HashMap<String, Rgba>> {
    let path = sources.join(format!("extensions/theme-defaults/themes/{name}.json"));
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    let theme: Value = serde_json::from_str(&without_comments(&text)).with_context(|| path.display().to_string())?;
    let mut colors = match theme["include"].as_str() {
        Some(included) => load_theme(sources, included.trim_start_matches("./").trim_end_matches(".json"))?,
        None if name == "hc_light" => HC_LIGHT.map(|(id, color)| (id.to_owned(), rgb(color))).into(),
        None if name.starts_with("hc") => HashMap::new(),
        None => DEFAULTS.map(|(id, dark, light)| (id.to_owned(), rgb(if name.starts_with("light") { light } else { dark }))).into(),
    };
    for (id, color) in theme["colors"].as_object().into_iter().flatten() {
        colors.extend(color.as_str().and_then(|color| Rgba::try_from(color).ok()).map(|color| (id.clone(), color)));
    }
    Ok(colors)
}

/// Without comments and without commas before a closing bracket.
fn without_comments(text: &str) -> String {
    let lines = text.lines().map(|line| line.find("//").filter(|at| !line[..*at].contains("\": \"")).map_or(line, |at| &line[..at]));
    let mut json = String::new();
    for c in lines.collect::<Vec<_>>().join("\n").chars() {
        if matches!(c, '}' | ']') && json.trim_end().ends_with(',') {
            json.truncate(json.trim_end().len() - 1);
        }
        json.push(c);
    }
    json
}

pub struct GalleryShell;

fn letter(name: &str, size: f32, color: Rgba) -> AnyElement {
    let letter = name.chars().next().unwrap_or('?').to_string();
    div().flex().flex_none().items_center().justify_center().size(px(size)).text_size(px(size * 0.7)).text_color(color).child(letter).into_any_element()
}

impl Shell for GalleryShell {
    fn codicon(&self, name: &str, size: f32, color: Rgba, _: &App) -> AnyElement {
        letter(name, size, color)
    }

    fn file_icon(&self, path: &str, size: f32, _: &App) -> Option<AnyElement> {
        Some(letter(&path.rsplit('.').next().unwrap_or(path).to_uppercase(), size, rgb(0x519aba)))
    }

    fn folder_icon(&self, _: &str, _: bool, size: f32, _: &App) -> Option<AnyElement> {
        Some(letter("▸", size, rgb(0xc09553)))
    }

    fn highlighter(&self, language: &str, path: Option<&str>, _: &App) -> Option<Box<dyn Highlighter>> {
        (!language.is_empty() || path.is_some()).then(|| Box::new(Words) as Box<dyn Highlighter>)
    }

    fn keys_of(&self, _: &str, _: &App) -> Option<SharedString> {
        Some("Ctrl+L".into())
    }

    fn open_link(&self, link: &str, _: &mut Window, _: &mut App) {
        println!("open {link}");
    }
}

struct Words;

impl Highlighter for Words {
    fn changed(&mut self, _: &[String], _: usize) {}

    fn styles(&mut self, lines: &[String], line: usize) -> Vec<(Range<usize>, HighlightStyle)> {
        const KEYWORDS: [&str; 16] =
            ["fn", "let", "mut", "pub", "use", "impl", "struct", "return", "if", "else", "for", "const", "function", "import", "export", "async"];
        let (text, mut styles, mut at) = (&lines[line], Vec::new(), 0);
        let mut add = |range: Range<usize>, color: u32| styles.push((range, HighlightStyle { color: Some(rgb(color).into()), ..HighlightStyle::default() }));
        while let Some(c) = text[at..].chars().next() {
            let rest = &text[at..];
            let length = if rest.starts_with("//") {
                rest.len()
            } else if c == '"' {
                rest[1..].find('"').map_or(rest.len(), |end| end + 2)
            } else {
                rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len()).max(c.len_utf8())
            };
            let word = &rest[..length];
            if word.starts_with("//") {
                add(at..at + length, 0x6a9955);
            } else if c == '"' {
                add(at..at + length, 0xce9178);
            } else if c.is_ascii_digit() {
                add(at..at + length, 0xb5cea8);
            } else if KEYWORDS.contains(&word) {
                add(at..at + length, 0x569cd6);
            }
            at += length;
        }
        styles
    }
}
