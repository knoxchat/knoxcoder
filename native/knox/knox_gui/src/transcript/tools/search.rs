// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a search found in the files, and which tools the model looked up.

use std::ops::Range;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, FontWeight, HighlightStyle, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, StyledText,
    div, px,
};
use knox_util::js;
use knox_view::state::ToolCall;
use knox_view::tools::search::{SearchFile, output, parse, query};
use knox_view::tools::tool_search;

use super::super::Drawing;
use super::super::code_block::path_button;
use super::file::is_running;
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::widgets::{Said, chevron, column, focus_ring, label, row, spinner};

const FILE_HEIGHT: f32 = 30.;
const MAX_HEIGHT: f32 = 400.;
/// Files of a search whose colours are kept, at most.
const MAX_FILES: usize = 100_000;

struct Found {
    query: String,
    files: Vec<SearchFile>,
    matches: usize,
}

/// A file, or a line of one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    File(usize),
    Match(usize, usize),
}

impl Found {
    fn new(call: &ToolCall) -> Self {
        let text = output(call);
        let files = parse(if text.is_empty() { call.output.as_deref().unwrap_or_default() } else { text });
        let matches = files.iter().flat_map(|file| &file.lines).filter(|line| line.is_match).count();
        Self { query: query(call), files, matches }
    }

    fn height(&self, line_height: f32) -> f32 {
        self.files.iter().map(|file| FILE_HEIGHT + file.lines.len() as f32 * line_height).sum()
    }

    /// The lines between two heights, and where the first one stands.
    fn between(&self, from: f32, to: f32, line_height: f32) -> (Vec<Line>, f32) {
        let (mut top, mut start) = (0., None);
        let mut lines = Vec::new();
        for (index, file) in self.files.iter().enumerate() {
            let height = FILE_HEIGHT + file.lines.len() as f32 * line_height;
            if top + height < from {
                top += height;
                continue;
            }
            if top > to {
                break;
            }
            if top + FILE_HEIGHT >= from {
                start.get_or_insert(top);
                lines.push(Line::File(index));
            }
            let row = |at: f32| ((at - top - FILE_HEIGHT).max(0.) / line_height) as usize;
            let own = row(from).min(file.lines.len())..(row(to) + 1).min(file.lines.len());
            if !own.is_empty() {
                start.get_or_insert(top + FILE_HEIGHT + own.start as f32 * line_height);
            }
            lines.extend(own.map(|line| Line::Match(index, line)));
            top += height;
        }
        (lines, start.unwrap_or(0.))
    }
}

/// The places of the query in a line, whatever the case.
fn hits(text: &str, query: &str) -> Vec<Range<usize>> {
    let query: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(start) = text.get(at..).filter(|rest| !rest.is_empty() && !query.is_empty()).map(|_| at) {
        let mut wanted = query.iter();
        let end = text[start..].char_indices().find_map(|(at, letter)| {
            let is_same = letter.to_lowercase().all(|letter| wanted.next().is_none_or(|wanted| *wanted == letter));
            (!is_same || wanted.as_slice().is_empty()).then_some((is_same, start + at + letter.len_utf8()))
        });
        match end {
            Some((true, end)) => {
                found.push(start..end);
                at = end;
            }
            _ => at += text[start..].chars().next().map_or(1, char::len_utf8),
        }
    }
    found
}

/// The colours of a line, and over them those of the matches.
fn styled(text: &str, colors: &[(Range<usize>, HighlightStyle)], hits: &[Range<usize>], hit: HighlightStyle) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut edges: Vec<usize> = colors.iter().map(|(range, _)| range).chain(hits).flat_map(|range| [range.start, range.end]).collect();
    edges.extend([0, text.len()]);
    edges.sort_unstable();
    edges.dedup();
    let part = |edge: &[usize]| {
        let (start, end) = (edge[0], edge[1]);
        let color = colors.iter().find(|(range, _)| range.contains(&start)).map(|(_, style)| *style);
        let style = if hits.iter().any(|range| range.contains(&start)) { Some(hit) } else { color };
        style.map(|style| (start..end, style))
    };
    edges.windows(2).filter_map(part).collect()
}

type Colors = Vec<Vec<(Range<usize>, HighlightStyle)>>;

impl Drawing<'_, '_> {
    pub(super) fn search(&mut self, call: &ToolCall, slot: usize) -> AnyElement {
        let ui = self.ui;
        let found = self.made.get(slot, "search", || Found::new(call));
        let is_running = is_running(call);
        let name = format!("card:{}", call.id);
        let is_open = self.chat.is_open(&name).unwrap_or(true);
        let line = self.box_color();
        let numbers = if is_running {
            ui.text("searching")
        } else if found.files.is_empty() {
            ui.text("noMatchesFound")
        } else {
            ui.text_with("matchesInFiles", &[("matches", &found.matches), ("files", &found.files.len())])
        };
        let query: SharedString = found.query.clone().into();
        let shown = label(query.clone())
            .said("query", query.clone())
            .tooltip(tooltip(query))
            .font(ui.code_font.clone())
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(ui.accent());
        let head = row(6.)
            .px(px(6.))
            .py(px(4.))
            .bg(ui.color("sideBar.background"))
            .text_size(px(12.))
            .when(is_open, |head| head.border_b_1().border_color(line))
            .child(chevron(ui, "fold", is_open).on_click(ui.change(move |view, _, _| view.transcript.set_open(name.clone(), !is_open))))
            .child(Icon::Search.draw(14., ui.accent()))
            .child(shown)
            .child(label(numbers.clone()).said("numbers", numbers).flex_none().max_w_full().text_size(px(11.)).text_color(ui.muted()));
        let empty = |picture: AnyElement, key: &str| {
            let text = ui.text(key);
            column(8.)
                .id("empty")
                .role(Role::Status)
                .aria_label(text.clone())
                .items_center()
                .px(px(8.))
                .py(px(24.))
                .text_color(ui.muted())
                .child(picture)
                .child(text)
        };
        let body = if !is_open {
            None
        } else if is_running {
            Some(empty(spinner(ui, "searching", 16.).into_any_element(), "searchingRepository").into_any_element())
        } else if found.files.is_empty() {
            Some(empty(Icon::Search.draw(28., ui.muted()).into_any_element(), "noMatchesFound").into_any_element())
        } else {
            Some(self.found(call, slot, &found))
        };
        let title = self.kind_title(Icon::Search, ui.foreground(), "exactSearch");
        let card = div().w_full().rounded(px(8.)).overflow_hidden().border_1().border_color(line).bg(ui.color("editor.background"));
        column(0.).child(title).child(card.child(head).children(body)).into_any_element()
    }

    /// The files with their lines, of which only those near what shows are drawn.
    fn found(&mut self, call: &ToolCall, slot: usize, found: &Found) -> AnyElement {
        let ui = self.ui;
        let line_height = (ui.code_size * 1.4).round().max(18.);
        let whole = found.height(line_height);
        let height = whole.clamp(60., MAX_HEIGHT);
        let scroll = self.scroll_of(format!("search:{}", call.id), false);
        let at = -f32::from(scroll.offset().y);
        let (shown, top) = found.between(at - MAX_HEIGHT, at + height + MAX_HEIGHT, line_height);
        let lines: Vec<_> = shown.into_iter().map(|line| self.found_line(slot, found, line, line_height)).collect();
        // Placed by hand, so that the height is right whatever is drawn.
        let content = div().relative().w_full().h(px(whole)).child(column(0.).absolute().top(px(top)).left_0().right_0().children(lines));
        div().id("found").w_full().h(px(height)).overflow_y_scroll().track_scroll(&scroll).child(content).into_any_element()
    }

    fn found_line(&self, slot: usize, found: &Found, line: Line, height: f32) -> AnyElement {
        let ui = self.ui;
        let border = ui.first(&["widget.border"], 0x454545);
        let (index, at) = match line {
            Line::File(index) => {
                let file = &found.files[index];
                return row(8.)
                    .id(("file", index))
                    .h(px(FILE_HEIGHT))
                    .px(px(10.))
                    .bg(ui.color("sideBar.background"))
                    .border_b_1()
                    .border_color(border)
                    .text_size(px(12.))
                    .child(path_button(ui, "path", &file.path, None, true, self.cx))
                    .child(div().flex_none().text_size(px(10.)).text_color(ui.muted()).child(file.language))
                    .into_any_element();
            }
            Line::Match(index, at) => (index, at),
        };
        let file = &found.files[index];
        let line = &file.lines[at];
        let colors = self.made.get(slot * MAX_FILES + index, "colors", || self.colors(file));
        let hit = HighlightStyle { color: Some(ui.accent().into()), font_weight: Some(FontWeight::BOLD), ..HighlightStyle::default() };
        let hits = if line.is_match && found.query != "..." { hits(&line.text, &found.query) } else { Vec::new() };
        let own = colors.get(at).map(Vec::as_slice).unwrap_or_default();
        let teal = ui.primary();
        let text = StyledText::new(line.text.clone()).with_highlights(styled(&line.text, own, &hits, hit));
        let open = {
            let (path, number) = (file.path.clone(), line.number);
            ui.act(move |controller| controller.show_file(&path, Some((number, number))))
        };
        let number_color = if line.is_match { "editorLineNumber.activeForeground" } else { "editorLineNumber.foreground" };
        let number = div()
            .flex_none()
            .min_w(px(45.))
            .h_full()
            .px(px(8.))
            .text_right()
            .bg(ui.color("sideBar.background"))
            .border_r_1()
            .border_color(border)
            .text_color(ui.first(&[number_color], 0x858585))
            .when(line.is_match, |number| number.font_weight(FontWeight::SEMIBOLD))
            .child(line.number.to_string());
        focus_ring(&ui.look, div().id(("line", index * MAX_FILES + at)))
            .role(Role::Button)
            .aria_label(format!("{}:{} {}", file.path, line.number, js::trim(&line.text)))
            .tab_index(0)
            .flex()
            .w_full()
            .h(px(height))
            .line_height(px(height - 2.))
            .font(ui.code_font.clone())
            .text_size(px(ui.code_size))
            .border_1()
            .border_color(fade(teal, 0.))
            .when(line.is_match, |row| row.bg(fade(teal, 0.1)))
            .cursor_pointer()
            .hover(|style| style.opacity(0.9))
            .on_click(open)
            .child(div().flex_none().w(px(3.)).h_full().when(line.is_match, |mark| mark.bg(teal)))
            .child(number)
            .child(div().flex_1().min_w_0().px(px(8.)).overflow_hidden().whitespace_nowrap().when(!line.is_match, |code| code.opacity(0.7)).child(text))
            .into_any_element()
    }

    fn colors(&self, file: &SearchFile) -> Colors {
        let Some(mut highlighter) = self.ui.shell.highlighter(file.language, Some(&file.path), self.cx) else { return Vec::new() };
        let lines: Vec<String> = file.lines.iter().map(|line| line.text.clone()).collect();
        highlighter.changed(&lines, 0);
        (0..lines.len()).map(|line| highlighter.styles(&lines, line)).collect()
    }

    pub(super) fn tool_search(&self, call: &ToolCall) -> Option<AnyElement> {
        let ui = self.ui;
        let found = tool_search::parse(call);
        let muted = |text: SharedString| div().text_color(ui.muted()).child(text.clone()).said(text.clone(), text);
        let chips = |key: &str, names: &[String]| {
            let chip = |name: &String| {
                let name = name.strip_prefix("builtin_").unwrap_or(name).to_owned();
                let chip =
                    div().px(px(8.)).rounded(px(10.)).bg(ui.first(&["badge.background"], 0x4d4d4d)).text_color(ui.first(&["badge.foreground"], 0xffffff));
                chip.font(ui.code_font.clone()).text_size(px(11.)).child(name.clone()).said(name.clone(), name)
            };
            (!names.is_empty()).then(|| row(6.).flex_wrap().child(muted(ui.text(key))).children(names.iter().map(chip)))
        };
        let asked = (!found.requested.is_empty()).then(|| muted(ui.text_with("toolSearchLooking", &[("query", &found.requested)])));
        let none = found.no_match.then(|| muted(ui.text("toolSearchNone")));
        let mut parts: Vec<AnyElement> = asked.into_iter().map(IntoElement::into_any_element).collect();
        parts.extend(
            [chips("toolSearchLoaded", &found.loaded), chips("toolSearchAlready", &found.already)].into_iter().flatten().map(IntoElement::into_any_element),
        );
        parts.extend(none.map(IntoElement::into_any_element));
        (!parts.is_empty()).then(|| column(4.).px(px(4.)).text_size(px(12.)).children(parts).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use knox_view::tools::search::SearchLine;

    use super::*;

    fn found(files: &[usize]) -> Found {
        let line = |number: usize| SearchLine { number: number as u32, text: format!("line {number}"), is_match: true };
        let file = |lines: &usize| SearchFile { path: "src/a.ts".into(), language: "typescript", lines: (0..*lines).map(line).collect() };
        Found { query: "line".into(), files: files.iter().map(file).collect(), matches: 0 }
    }

    #[test]
    fn only_the_lines_around_what_shows_are_drawn() {
        let few = found(&[2, 0, 1]);
        assert_eq!(few.height(20.), 150.);
        let all = [Line::File(0), Line::Match(0, 0), Line::Match(0, 1), Line::File(1), Line::File(2), Line::Match(2, 0)];
        assert_eq!(few.between(-400., 800., 20.), (all.to_vec(), 0.));
        let many = found(&[3000, 3000]);
        let (lines, top) = many.between(30_000., 30_400., 20.);
        assert_eq!((lines.len(), lines[0], top), (21, Line::Match(0, 1498), 29_990.));
        let (lines, top) = many.between(60_000., 60_100., 20.);
        assert_eq!((lines[0], top), (Line::Match(0, 2998), 59_990.));
        assert!(lines.contains(&Line::File(1)));
    }

    #[test]
    fn matches_are_marked_over_the_colours() {
        let hit = HighlightStyle { font_weight: Some(FontWeight::BOLD), ..HighlightStyle::default() };
        let color = HighlightStyle { fade_out: Some(0.5), ..HighlightStyle::default() };
        assert_eq!(hits("Ab ab", "AB"), [0..2, 3..5]);
        assert_eq!(hits("Größe größe", "GRÖSSE").len() + hits("", "a").len() + hits("a", "").len() + hits("ab", "abc").len(), 0);
        assert_eq!(hits("éa ÉA", "éA"), [0..3, 4..7]);
        assert_eq!(styled("let ab", &[(0..5, color)], &[4..6], hit), [(0..4, color), (4..5, hit), (5..6, hit)]);
    }
}
