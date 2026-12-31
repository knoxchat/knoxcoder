// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Code with line numbers in the colours of the editor. What scrolls out of the view keeps its place and its colours.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, AnyElement, App, Bounds, HighlightStyle, IntoElement, ParentElement, Pixels, Rgba, SharedString, Styled, TextStyle, canvas, div,
    fill, linear_color_stop, linear_gradient, point, px, relative, size,
};
use knox_view::code_block::{COLLAPSED_LINES, visible_lines};
use knox_view::language;

use crate::look::{Look, fade};
use crate::rich_text::{Keys, RichText};
use crate::shell::Highlighter;
use crate::ui::Ui;
use crate::widgets::Scroll;

/// What to draw.
#[derive(Clone, Copy, Default)]
pub struct Code<'a> {
    /// Names the block in its view, for its scroll position and colours.
    pub key: &'a str,
    /// As the block says; empty when it does not.
    pub language: &'a str,
    pub path: Option<&'a str>,
    pub code: &'a str,
    /// The number of the first line, 0-based.
    pub first_line: usize,
    pub is_generating: bool,
    /// Starts at its end, as the output of a tool.
    pub shows_end: bool,
    /// All lines without their numbers, as in a text.
    pub is_plain: bool,
}

/// The blocks of a view.
#[derive(Clone, Default)]
pub struct CodeBlocks(Rc<RefCell<Blocks>>);

#[derive(Default)]
struct Blocks {
    clock: u64,
    states: HashMap<String, (u64, Rc<RefCell<State>>)>,
}

/// Blocks kept, of which the ones not drawn for the longest time go first.
const MAX_BLOCKS: usize = 300;

impl CodeBlocks {
    /// Forgets all: another session has other blocks, and another theme other colours.
    pub fn clear(&self) {
        self.0.borrow_mut().states.clear();
    }

    fn state(&self, key: &str) -> Rc<RefCell<State>> {
        let mut blocks = self.0.borrow_mut();
        blocks.clock += 1;
        let now = blocks.clock;
        if blocks.states.len() >= MAX_BLOCKS && !blocks.states.contains_key(key) {
            let mut times: Vec<u64> = blocks.states.values().map(|(time, _)| *time).collect();
            times.sort_unstable();
            let oldest = times[MAX_BLOCKS / 3];
            blocks.states.retain(|_, (time, _)| *time > oldest);
        }
        let (time, state) = blocks.states.entry(key.into()).or_default();
        *time = now;
        state.clone()
    }
}

/// Lines that are in one language, next to each other.
struct Part {
    rows: Range<usize>,
    /// The bytes before the code of each line: the `+` or `-` of a diff.
    skip: usize,
    /// What the language comes from.
    of: (String, Option<String>),
    lines: Vec<String>,
    highlighter: Option<Box<dyn Highlighter>>,
}

/// [`crate::shell::Shell::highlighter`].
type MakeHighlighter<'a> = &'a dyn Fn(&str, Option<&str>) -> Option<Box<dyn Highlighter>>;

type Styles = Vec<(Range<usize>, HighlightStyle)>;

/// What a drawn text was made of: its lines, whether each is a text of its own, and whether the cursor is at its end.
type Drawn = ((Range<usize>, bool, bool), Vec<Rc<RichText>>);

#[derive(Default)]
struct State {
    code: String,
    lines: Vec<String>,
    language: String,
    path: Option<String>,
    /// Guessed from the first lines, once, so that the colours do not change while it streams.
    sniffed: Option<&'static str>,
    parts: Vec<Part>,
    /// By line, for those that were drawn.
    styles: Vec<Option<Styles>>,
    drawn: Option<Drawn>,
    down: Scroll,
    across: Scroll,
    /// Lines below the ones that are shown.
    shift: usize,
    was_at_end: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Added,
    Removed,
}

fn change_of(line: &str) -> Option<Change> {
    match line.as_bytes() {
        [b'+', rest @ ..] if !rest.starts_with(b"++") => Some(Change::Added),
        [b'-', rest @ ..] if !rest.starts_with(b"--") => Some(Change::Removed),
        _ => None,
    }
}

/// The file that a line of a patch says the next lines are of.
fn patch_file(line: &str) -> Option<&str> {
    if let Some(rest) = ["*** Add File:", "*** Update File:", "*** Delete File:"].iter().find_map(|start| line.strip_prefix(start)) {
        return Some(rest.trim()).filter(|file| !file.is_empty());
    }
    let first_word = |rest: &'_ str| rest.find(char::is_whitespace).unwrap_or(rest.len());
    if let Some(rest) = line.strip_prefix("+++ ") {
        let rest = rest.strip_prefix("b/").unwrap_or(rest);
        return Some(&rest[..first_word(rest)]).filter(|file| !file.is_empty());
    }
    let (_, rest) = line.strip_prefix("diff --git a/")?.split_once(" b/")?;
    Some(&rest[..first_word(rest)]).filter(|file| !file.is_empty())
}

fn is_patch_header(line: &str) -> bool {
    ["***", "@@", "--- a/", "--- /dev/null", "index "].iter().any(|start| line.starts_with(start)) || !(line.is_empty() || line.starts_with(['+', '-', ' ']))
}

/// The parts of `lines` from `start` on, of which the first are of `file`.
fn split_parts(lines: &[String], start: usize, file: Option<String>) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    let mut file = file;
    for (row, line) in lines.iter().enumerate().skip(start) {
        let next = patch_file(line);
        let is_header = next.is_some() || is_patch_header(line);
        if let Some(next) = next {
            file = Some(next.into());
        }
        let (skip, of) = if is_header { (0, ("diff".into(), None)) } else { (1, (String::new(), file.clone())) };
        let text = if is_header || line.is_empty() { line.clone() } else { line[1..].to_owned() };
        match parts.last_mut().filter(|part| (part.skip, &part.of) == (skip, &of)) {
            Some(part) => {
                part.rows.end = row + 1;
                part.lines.push(text);
            }
            None => parts.push(Part { rows: row..row + 1, skip, of, lines: vec![text], highlighter: None }),
        }
    }
    parts
}

fn same_until(old: &[String], new: &[String]) -> usize {
    old.iter().zip(new).take_while(|(old, new)| old == new).count()
}

impl State {
    fn is_diff(&self) -> bool {
        language::of_fence(&self.language, None) == "diff"
    }

    fn update(&mut self, code: &Code, highlighter: MakeHighlighter) {
        if (self.language.as_str(), self.path.as_deref()) != (code.language, code.path) {
            *self = Self { language: code.language.into(), path: code.path.map(Into::into), down: self.down.clone(), ..Self::default() };
        } else if self.code == code.code && !self.lines.is_empty() {
            return;
        }
        let lines: Vec<String> = code.code.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned()).collect();
        let first = same_until(&self.lines, &lines);
        (self.code, self.lines, self.drawn) = (code.code.into(), lines, None);
        self.styles.truncate(first);
        self.styles.resize_with(self.lines.len(), || None);
        if self.is_diff() {
            self.update_patch(first, highlighter);
        } else {
            self.update_code(first, highlighter);
        }
    }

    fn update_code(&mut self, first: usize, make: MakeHighlighter) {
        if self.sniffed.is_none() && self.language.is_empty() && self.path.is_none() {
            self.sniffed = language::sniff(&self.code);
        }
        let of = (self.sniffed.map_or_else(|| self.language.clone(), Into::into), self.path.clone());
        let rows = 0..self.lines.len();
        let old = self.parts.pop().filter(|part| part.of == of);
        let mut part = old.unwrap_or_else(|| Part { rows: 0..0, skip: 0, highlighter: make(&of.0, of.1.as_deref()), of, lines: Vec::new() });
        let first = first.min(part.lines.len());
        part.lines.truncate(first);
        part.lines.extend_from_slice(&self.lines[first..]);
        part.rows = rows;
        if let Some(highlighter) = &mut part.highlighter {
            highlighter.changed(&part.lines, first);
        }
        if first == 0 {
            self.styles.fill_with(|| None);
        }
        self.parts = vec![part];
    }

    /// Only the last part and what comes after it can change while a patch streams.
    fn update_patch(&mut self, first: usize, make: MakeHighlighter) {
        let kept = self.parts.iter().take_while(|part| part.rows.end < first).count();
        let mut dropped = self.parts.split_off(kept).into_iter().next();
        let start = self.parts.last().map_or(0, |part| part.rows.end);
        // Of the code after a header the file is in the header, which is read again when the code is.
        let file = self.parts.iter().rev().find_map(|part| if part.skip == 0 { part.lines.iter().rev().find_map(|line| patch_file(line)) } else { None });
        let file = file.map(Into::into).or_else(|| self.path.clone());
        for mut part in split_parts(&self.lines, start, file) {
            let old = dropped.take().filter(|old| (old.rows.start, old.skip, &old.of) == (part.rows.start, part.skip, &part.of));
            let same = old.as_ref().map_or(0, |old| same_until(&old.lines, &part.lines));
            part.highlighter = match old {
                Some(old) => old.highlighter,
                None => make(&part.of.0, part.of.1.as_deref()),
            };
            if let Some(highlighter) = &mut part.highlighter {
                highlighter.changed(&part.lines, same);
            }
            self.parts.push(part);
        }
    }

    fn styles(&mut self, row: usize) -> Styles {
        if let Some(styles) = &self.styles[row] {
            return styles.clone();
        }
        let index = self.parts.partition_point(|part| part.rows.end <= row);
        let Some(Part { rows, skip, lines, highlighter: Some(highlighter), .. }) = self.parts.get_mut(index) else { return Styles::new() };
        let mut styles = highlighter.styles(lines, row - rows.start);
        for (range, _) in &mut styles {
            *range = range.start + *skip..range.end + *skip;
        }
        self.styles[row] = Some(styles.clone());
        styles
    }

    /// The lines as one text, or each as its own when long ones wrap: then the numbers are next to where each begins.
    fn texts(&mut self, look: &Look, rows: Range<usize>, wraps: bool, has_cursor: bool) -> Vec<Rc<RichText>> {
        let made_of = (rows.clone(), wraps, has_cursor);
        if let Some((_, texts)) = self.drawn.as_ref().filter(|(drawn, _)| *drawn == made_of) {
            return texts.clone();
        }
        let (font_size, row_height) = measures(look);
        let base = code_style(look);
        let new_text = || if wraps { RichText::new(font_size, row_height) } else { RichText::new(font_size, row_height).without_wrapping() };
        let (mut texts, mut text) = (Vec::new(), new_text());
        for row in rows.clone() {
            let styles = self.styles(row);
            let line = &self.lines[row];
            let mut at = 0;
            for (range, style) in styles {
                let end = range.end.min(line.len());
                let Some((before, part)) = line.get(at..range.start.max(at)).zip(line.get(range.start.max(at)..end)) else { continue };
                text.push_run(before, base.to_run(0));
                text.push_run(part, base.clone().highlight(style).to_run(0));
                at = end;
            }
            text.push_run(line.get(at..).unwrap_or_default(), base.to_run(0));
            if row + 1 == rows.end && has_cursor {
                text = text.with_cursor(look.primary());
            }
            if wraps {
                texts.push(Rc::new(std::mem::replace(&mut text, new_text())));
            } else if row + 1 < rows.end {
                text.push_run("\n", base.to_run(0));
            }
        }
        if !wraps {
            texts.push(Rc::new(text));
        }
        self.drawn = Some((made_of, texts.clone()));
        texts
    }

    /// The first and last shown line, which move by some when the user scrolls to an edge.
    fn window(&mut self, code: &Code, row_height: f32) -> Range<usize> {
        let count = self.lines.len();
        let shown = visible_lines(count, !code.is_generating, code.is_generating || code.shows_end);
        if code.is_generating || !code.shows_end {
            (self.shift, self.was_at_end) = (0, false);
            return shown;
        }
        if !self.was_at_end {
            self.was_at_end = true;
            self.down.scroll_to_bottom();
            return shown;
        }
        let most = count - shown.len();
        self.shift = self.shift.min(most);
        let (top, range) = (-f32::from(self.down.offset().y), f32::from(self.down.max_offset().y));
        const STEP: usize = COLLAPSED_LINES * 4;
        let next = if range <= 0. {
            self.shift
        } else if top < 8. {
            most.min(self.shift + STEP)
        } else if range - top < 8. {
            self.shift.saturating_sub(STEP)
        } else {
            self.shift
        };
        if next != self.shift {
            // The lines that the user sees stay where they are.
            let by = (next as f32 - self.shift as f32) * row_height;
            self.down.set_offset(point(self.down.offset().x, px(-(top + by).clamp(0., range))));
            self.shift = next;
        }
        count - self.shift - shown.len()..count - self.shift
    }
}

/// The size of the text and the height of a row.
pub fn measures(look: &Look) -> (f32, f32) {
    (look.code_size, (look.code_size * 1.4).round().max(19.))
}

pub(crate) fn code_style(look: &Look) -> TextStyle {
    TextStyle {
        color: look.first(&["editor.foreground", "foreground"], 0xcccccc).into(),
        font_family: look.code_font.family.clone(),
        font_features: look.code_font.features.clone(),
        font_fallbacks: look.code_font.fallbacks.clone(),
        font_weight: look.code_font.weight,
        font_style: look.code_font.style,
        ..TextStyle::default()
    }
}

/// Behind a changed line, behind its text, and the mark at its start.
fn change_colors(look: &Look, change: Change) -> [Rgba; 3] {
    let (line, text, solid) = match change {
        Change::Added => ("diffEditor.insertedLineBackground", "diffEditor.insertedTextBackground", gpui::rgb(0x10b981)),
        Change::Removed => ("diffEditor.removedLineBackground", "diffEditor.removedTextBackground", gpui::rgb(0xef4444)),
    };
    let of = |id: &str, amount: f32| (look.theme)(id).unwrap_or_else(|| fade(solid, amount));
    [of(line, 0.16), fade(of(text, 0.28), 0.8), of(text, 1.)]
}

/// Behind a line that was added or removed.
pub(crate) fn changed_line(look: &Look, is_added: bool) -> Rgba {
    change_colors(look, if is_added { Change::Added } else { Change::Removed })[0]
}

/// Moves over the top of what is being written.
pub fn generating_bar(look: &Look) -> AnyElement {
    let (teal, none) = (look.primary(), fade(look.primary(), 0.));
    let bar = || div().absolute().top_0().h(px(2.)).w(relative(0.5));
    let bar = bar().bg(linear_gradient(90., linear_color_stop(none, 0.), linear_color_stop(teal, 1.)));
    let track = div().absolute().top_0().left_0().right_0().h(px(2.)).overflow_hidden();
    if look.reduces_motion {
        return track.bg(fade(teal, 0.5)).into_any_element();
    }
    let moving = bar.with_animation("generating", Animation::new(Duration::from_millis(1500)).repeat(), |bar, at| bar.left(relative(at * 1.5 - 0.5)));
    track.child(moving).into_any_element()
}

/// The rows behind the text that were added or removed, `rows` from the top.
fn paint_changes(rows: Vec<(usize, Rgba)>, row_height: f32) -> impl IntoElement {
    let paint = move |bounds: Bounds<Pixels>, (), window: &mut gpui::Window, _: &mut App| {
        for (row, color) in &rows {
            let origin = bounds.origin + point(px(0.), px(*row as f32 * row_height));
            window.paint_quad(fill(Bounds::new(origin, size(bounds.size.width, px(row_height))), *color));
        }
    };
    canvas(|_, _, _| (), paint).absolute().inset_0()
}

/// Draws `code` in a box that scrolls when it has more than twelve lines.
pub fn draw_code(ui: &Ui, keys: &mut Keys, code: &Code, cx: &App) -> AnyElement {
    let state = ui.codes.state(code.key);
    let mut state = state.borrow_mut();
    state.update(code, &|language, path| ui.shell.highlighter(language, path, cx));
    let (font_size, row_height) = measures(ui);
    let shown = state.window(code, row_height);
    let wraps = ui.state.settings.code_wrap;
    let texts = state.texts(ui, shown.clone(), wraps, code.is_generating);
    let is_diff = state.is_diff();
    let changes = |part: usize| -> Vec<(usize, Rgba)> {
        let rows = shown.clone().enumerate().filter(|_| is_diff);
        rows.filter_map(|(at, row)| Some((at, change_colors(ui, change_of(&state.lines[row])?)[part]))).collect()
    };
    let number_color = ui.first(&["editorLineNumber.foreground"], 0x6e6e77);
    let digits = (code.first_line + state.lines.len()).to_string().len().max(2) as f32;
    let numbers_width = px((digits + 0.5) * font_size * 0.62 + 8.);
    let numbers = |text: String| {
        div().flex_none().w(numbers_width).pr(px(8.)).text_right().whitespace_nowrap().text_color(fade(number_color, 0.6)).child(SharedString::from(text))
    };
    let background = ui.color("editor.background");
    let body = if wraps {
        let line = |(at, text): (usize, &Rc<RichText>)| {
            let row = shown.start + at;
            let change = change_of(&state.lines[row]).filter(|_| is_diff).map(|change| change_colors(ui, change));
            div()
                .flex()
                .items_start()
                .min_h(px(row_height))
                .when_some(change, |line, [background, _, mark]| line.bg(background).child(div().absolute().left_0().w(px(3.)).h_full().bg(mark)))
                .relative()
                .when(!code.is_plain, |line| line.child(numbers((code.first_line + row + 1).to_string())))
                .child(div().flex_1().min_w_0().pl(px(8.)).child(text.draw(keys.next(), &ui.selection)))
        };
        div().flex().flex_col().w_full().children(texts.iter().enumerate().map(line).collect::<Vec<_>>())
    } else {
        let list = shown.clone().map(|row| (code.first_line + row + 1).to_string()).collect::<Vec<_>>().join("\n");
        let marks = changes(2).into_iter().map(|(at, color)| div().absolute().left_0().top(px(at as f32 * row_height)).w(px(3.)).h(px(row_height)).bg(color));
        let content = div().relative().pl(px(8.)).pr(px(8.)).child(paint_changes(changes(1), row_height));
        let line = fade(number_color, 0.3);
        div()
            .relative()
            .flex()
            .w_full()
            .child(paint_changes(changes(0), row_height))
            .when(!code.is_plain, |body| body.child(div().relative().flex_none().border_r_1().border_color(line).children(marks).child(numbers(list))))
            .child(
                state
                    .across
                    .area(ui, "across")
                    .sideways()
                    .stays_in_view()
                    .flex_1()
                    .min_w_0()
                    // Else the bar would cover the last line. It is known from the frame before.
                    .when(state.across.max_offset().x > px(0.), |area| area.pb(px(6.)))
                    .wide(content.children(texts.iter().map(|text| text.draw(keys.next(), &ui.selection)))),
            )
    };
    div()
        .relative()
        .w_full()
        .overflow_hidden()
        .bg(background)
        .text_size(px(font_size))
        .line_height(px(row_height))
        .font(ui.code_font.clone())
        .child(
            state
                .down
                .area(ui, SharedString::from(code.key.to_owned()))
                .w_full()
                .when(!code.is_plain, |block| block.max_h(px(COLLAPSED_LINES as f32 * row_height)))
                .child(body),
        )
        .when(code.is_generating, |block| block.child(generating_bar(ui)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Colours the digits, and says what it was told.
    struct Digits(Rc<RefCell<Vec<usize>>>);

    impl Highlighter for Digits {
        fn changed(&mut self, _: &[String], first: usize) {
            self.0.borrow_mut().push(first);
        }

        fn styles(&mut self, lines: &[String], line: usize) -> Styles {
            let digits = lines[line].match_indices(|c: char| c.is_ascii_digit());
            digits.map(|(at, text)| (at..at + text.len(), HighlightStyle::default())).collect()
        }
    }

    #[derive(Default)]
    struct Made {
        asked: RefCell<Vec<(String, Option<String>)>>,
        changed: Rc<RefCell<Vec<usize>>>,
    }

    impl Made {
        fn make(&self, language: &str, path: Option<&str>) -> Option<Box<dyn Highlighter>> {
            self.asked.borrow_mut().push((language.into(), path.map(Into::into)));
            Some(Box::new(Digits(self.changed.clone())))
        }
    }

    fn ranges(state: &mut State, row: usize) -> Vec<Range<usize>> {
        state.styles(row).into_iter().map(|(range, _)| range).collect()
    }

    #[test]
    fn streamed_code_is_coloured_from_the_line_that_changed() {
        let (made, mut state) = (Made::default(), State::default());
        let code = |code: &'static str| Code { key: "a", language: "rust", code, ..Code::default() };
        state.update(&code("let a = 1;\nlet b"), &|language, path| made.make(language, path));
        state.update(&code("let a = 1;\nlet b"), &|language, path| made.make(language, path));
        state.update(&code("let a = 1;\nlet b = 23;\n"), &|language, path| made.make(language, path));
        assert_eq!(*made.changed.borrow(), [0, 1], "the same code again costs nothing");
        assert_eq!((ranges(&mut state, 0), ranges(&mut state, 1), ranges(&mut state, 2)), (vec![8..9], vec![8..9, 9..10], vec![]));
        assert_eq!(*made.asked.borrow(), [("rust".into(), None)]);
        // Another language is another block.
        state.update(&Code { language: "python", ..code("a1") }, &|language, path| made.make(language, path));
        assert_eq!((state.lines.len(), ranges(&mut state, 0)), (1, vec![1..2]));
    }

    #[test]
    fn a_patch_has_the_colours_of_its_files() {
        let (made, mut state) = (Made::default(), State::default());
        let mut code = "*** Begin Patch\n*** Update File: a.rs\n@@\n one1\n-two2\n".to_string();
        let whole = format!("{code}+two3\n*** Add File: b.py\n+x = 1");
        while code.len() < whole.len() {
            state.update(&Code { key: "a", language: "diff", code: &code, ..Code::default() }, &|language, path| made.make(language, path));
            code = whole[..code.len() + 1].into();
        }
        state.update(&Code { key: "a", language: "diff", code: &whole, ..Code::default() }, &|language, path| made.make(language, path));
        let parts: Vec<_> = state.parts.iter().map(|part| (part.rows.clone(), part.skip, part.of.1.as_deref())).collect();
        assert_eq!(parts, [(0..3, 0, None), (3..6, 1, Some("a.rs")), (6..7, 0, None), (7..8, 1, Some("b.py"))]);
        // The digit is one byte later, because of the mark before the code.
        assert_eq!((ranges(&mut state, 3), ranges(&mut state, 4), ranges(&mut state, 7)), (vec![4..5], vec![4..5], vec![5..6]));
        let of_a = made.asked.borrow().iter().filter(|(_, path)| path.as_deref() == Some("a.rs")).count();
        assert_eq!(of_a, 1, "the highlighter of a hunk is kept while it grows");
        assert_eq!(["+a", "-a", "+++ b", "--- a", " a", ""].map(change_of), [Some(Change::Added), Some(Change::Removed), None, None, None, None]);
        assert_eq!((patch_file("+++ b/src/a.rs\t2024"), patch_file("diff --git a/x b/y z")), (Some("src/a.rs"), Some("y")));
    }

    #[test]
    fn old_blocks_are_forgotten() {
        let blocks = CodeBlocks::default();
        blocks.state("kept").borrow_mut().shift = 7;
        for index in 0..MAX_BLOCKS * 2 {
            blocks.state(&index.to_string());
            blocks.state("kept");
        }
        assert!(blocks.0.borrow().states.len() <= MAX_BLOCKS);
        assert_eq!(blocks.state("kept").borrow().shift, 7);
    }

    /// A bar shows only where the part knows that its content is wider.
    #[gpui::test]
    fn a_long_line_can_be_scrolled_to_its_end(cx: &mut gpui::TestAppContext) {
        let mut stage = crate::testing::Stage::open(cx, Some(knox_view::state::Route::Stats));
        stage.resize(300., 400.);
        let (long, blocks) = ("let long = 1; ".repeat(20), Rc::new(RefCell::new(None)));
        let kept = blocks.clone();
        stage.show(move |ui, _, cx| {
            *kept.borrow_mut() = Some(ui.codes.clone());
            let block = |key, code| draw_code(ui, &mut Keys::of_row(0), &Code { key, code, ..Code::default() }, cx);
            div().w_full().child(block("long", &long)).child(block("short", "let a = 1;")).into_any_element()
        });
        let blocks = blocks.borrow().clone().unwrap();
        let most = |key: &str| f32::from(blocks.state(key).borrow().across.max_offset().x);
        assert!(most("long") > 1000., "{}", most("long"));
        assert_eq!(most("short"), 0.);
    }
}
