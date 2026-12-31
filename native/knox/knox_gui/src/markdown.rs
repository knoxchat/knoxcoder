// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Draws Markdown. HTML in it is shown as text, and a picture as a link, because a reply must not make the editor load anything.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::rc::Rc;
use std::sync::{Arc, Weak};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Div, Font, FontStyle, FontWeight, IntoElement, ParentElement, Rgba, SharedString, StrikethroughStyle, Styled, TextRun, UnderlineStyle,
    div, px,
};
use knox_view::input::OpenAction;
use knox_view::links::{CodeLink, ContextTarget, KnownCode};
use knox_view::markdown::{Block, Fence, blocks, heal, paragraphs};
use knox_view::state::State;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd, TextMergeStream};

use crate::code::{Code, draw_code};
use crate::icons::Icon;
use crate::look::fade;
use crate::rich_text::{Keys, RichText, plain};
use crate::ui::Ui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Paragraph,
    Heading(u8),
}

enum Node {
    Text(Kind, Rc<RichText>),
    List {
        first: Option<u64>,
        items: Vec<Item>,
    },
    Quote(Vec<Node>),
    /// The first row is the head.
    Table {
        columns: Vec<(Alignment, f32)>,
        rows: Vec<Vec<Rc<RichText>>>,
    },
    Code {
        language: String,
        code: String,
    },
    Rule,
}

#[derive(Default)]
struct Item {
    /// Of a task: whether it is done.
    is_checked: Option<bool>,
    nodes: Vec<Node>,
}

/// A part of a reply that does not change while the rest streams.
enum Piece {
    Text(String),
    Fence(Fence),
}

/// What to draw.
#[derive(Clone, Copy)]
pub struct Markdown<'a> {
    /// Names it in its view, for the code in it.
    pub key: &'a str,
    pub source: &'a str,
    /// Of the text.
    pub size: f32,
    /// `None`: that of the window's text.
    pub color: Option<Rgba>,
    pub is_streaming: bool,
    /// Code with these names links to them.
    pub known: Option<&'a Rc<KnownCode>>,
}

impl<'a> Markdown<'a> {
    pub fn new(key: &'a str, source: &'a str, size: f32) -> Self {
        Self { key, source, size, color: None, is_streaming: false, known: None }
    }
}

struct Parsed {
    nodes: Rc<Vec<Node>>,
    known: Option<Rc<KnownCode>>,
    time: u64,
}

#[derive(Default)]
struct Cache {
    hasher: RandomState,
    clock: u64,
    parsed: HashMap<u64, Parsed>,
    pieces: HashMap<u64, (u64, Rc<Vec<Piece>>)>,
}

/// The Markdown that a view has drawn, so that a frame does not parse it again.
#[derive(Clone, Default)]
pub struct MarkdownCache(Rc<RefCell<Cache>>);

const MAX_PARSED: usize = 2000;

impl MarkdownCache {
    /// The texts have the colours and fonts of the look that they were made with.
    pub fn clear(&self) {
        *self.0.borrow_mut() = Cache::default();
    }

    fn pieces(&self, markdown: &Markdown) -> Rc<Vec<Piece>> {
        if markdown.is_streaming {
            return Rc::new(split(markdown.source));
        }
        let mut cache = self.0.borrow_mut();
        cache.clock += 1;
        let (now, key) = (cache.clock, cache.hasher.hash_one(markdown.source));
        if cache.pieces.len() > MAX_PARSED / 4 {
            cache.pieces.retain(|_, (time, _)| now - *time < 200);
        }
        let (time, pieces) = cache.pieces.entry(key).or_insert_with(|| (now, Rc::new(split(markdown.source))));
        *time = now;
        pieces.clone()
    }

    fn nodes(&self, ui: &Ui, markdown: &Markdown, source: &str, is_streaming: bool) -> Rc<Vec<Node>> {
        if is_streaming {
            // The next frame has another text.
            return Rc::new(parse(ui, markdown, &heal(source)));
        }
        let mut cache = self.0.borrow_mut();
        cache.clock += 1;
        let now = cache.clock;
        let mut hasher = cache.hasher.build_hasher();
        let color = markdown.color.map(|color| [color.r, color.g, color.b, color.a].map(f32::to_bits));
        (source, markdown.size.to_bits(), color).hash(&mut hasher);
        let key = hasher.finish();
        if let Some(parsed) = cache.parsed.get_mut(&key).filter(|parsed| parsed.known.as_ref() == markdown.known) {
            parsed.time = now;
            return parsed.nodes.clone();
        }
        let nodes = Rc::new(parse(ui, markdown, source));
        if cache.parsed.len() > MAX_PARSED {
            cache.parsed.retain(|_, parsed| now - parsed.time < MAX_PARSED as u64 / 2);
        }
        cache.parsed.insert(key, Parsed { nodes: nodes.clone(), known: markdown.known.cloned(), time: now });
        nodes
    }
}

fn split(source: &str) -> Vec<Piece> {
    let pieces = blocks(source).into_iter().flat_map(|block| match block {
        Block::Text(text) => paragraphs(&text).into_iter().map(Piece::Text).collect(),
        Block::Fence(fence) => vec![Piece::Fence(fence)],
    });
    pieces.collect()
}

#[derive(Clone, Default)]
struct Inline {
    strong: usize,
    emphasis: usize,
    strike: usize,
    /// Where the link began, and what it opens.
    link: Option<(usize, String)>,
}

/// Turns the parser's events into nodes.
struct Builder<'a> {
    ui: &'a Ui,
    markdown: &'a Markdown<'a>,
    color: Rgba,
    size: f32,
    inline: Inline,
    /// The text that is being written.
    text: Option<RichText>,
    /// The containers that are open, the innermost last.
    open: Vec<Vec<Node>>,
}

fn heading_size(level: u8) -> f32 {
    [1.5, 1.3, 1.15, 1.05, 0.95, 0.9][usize::from(level.clamp(1, 6)) - 1]
}

/// A web address in a text that is not written as a link.
fn addresses(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`')).filter_map(|word| {
        let start = ["https://", "http://", "www."].iter().filter_map(|scheme| word.find(scheme)).min()?;
        // Not in the middle of a word, like `xhttp://`.
        if word[..start].chars().next_back().is_some_and(char::is_alphanumeric) {
            return None;
        }
        let mut address = word[start..].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '*', '_', '~']);
        while address.ends_with(')') && address.matches(')').count() > address.matches('(').count() {
            address = address[..address.len() - 1].trim_end_matches(['.', ',']);
        }
        let host = address.split_once("://").map_or(address, |(_, host)| host);
        (host.trim_start_matches("www.").len() > 1).then_some(address)
    })
}

impl Builder<'_> {
    fn font(&self) -> Font {
        let mut font = gpui::font(self.ui.font.clone());
        if self.inline.strong > 0 {
            font.weight = FontWeight::SEMIBOLD;
        }
        if self.inline.emphasis > 0 {
            font.style = FontStyle::Italic;
        }
        font
    }

    fn run(&self) -> TextRun {
        let color = if self.inline.link.is_some() { self.ui.accent() } else { self.color };
        let strikethrough = (self.inline.strike > 0).then(|| StrikethroughStyle { thickness: px(1.), color: None });
        TextRun { strikethrough, ..plain(self.font(), color) }
    }

    fn text(&mut self) -> &mut RichText {
        let (size, line) = (self.size, if self.size == self.markdown.size { 1.6 } else { 1.3 });
        self.text.get_or_insert_with(|| RichText::new(size, (size * line).round()))
    }

    fn push(&mut self, text: &str) {
        if self.inline.link.is_some() {
            return self.push_plain(text);
        }
        let mut rest = text;
        for address in addresses(text).collect::<Vec<_>>() {
            // They are parts of `text`, in their order.
            let Some(at) = rest.find(address) else { continue };
            self.push_plain(&rest[..at]);
            let target = if address.starts_with("www.") { format!("http://{address}") } else { address.into() };
            self.open_link(target);
            self.push_plain(address);
            self.close_link();
            rest = &rest[at + address.len()..];
        }
        self.push_plain(rest);
    }

    fn push_plain(&mut self, text: &str) {
        if !text.is_empty() {
            let run = self.run();
            self.text().push_run(text, run);
        }
    }

    fn open_link(&mut self, target: String) {
        let start = self.text().text().len();
        self.inline.link = Some((start, target));
    }

    fn close_link(&mut self) {
        let Some((start, target)) = self.inline.link.take() else { return };
        let (shell, tooltip) = (self.ui.shell.clone(), target.clone());
        self.text().link_from(start, tooltip.into(), Rc::new(move |window, cx| shell.open_link(&target, window, cx)));
    }

    fn push_code(&mut self, code: &str) {
        let (font, accent) = (Font { weight: FontWeight::MEDIUM, ..self.ui.code_font.clone() }, self.ui.accent());
        let found = self.markdown.known.filter(|_| self.inline.link.is_none()).and_then(|known| known.find(code));
        let controller = self.ui.controller.clone();
        match found {
            None => self.text().push(code, font, accent),
            Some(CodeLink::Symbol(symbol)) => {
                let start = self.text().text().len();
                let color = self.ui.first(&["textLink.foreground"], 0x159994);
                self.text().push(code, font, color);
                let target = ContextTarget::Open(OpenAction::Lines { uri: symbol.filepath.clone(), start: symbol.start_line, end: symbol.end_line });
                self.text().link_from(start, symbol.tooltip().into(), Rc::new(move |_, _| controller.open(target.clone())));
            }
            Some(CodeLink::File(file)) => {
                let workspace = controller.workspace();
                let name = file.uri.rsplit('/').next().unwrap_or(&file.uri).to_owned();
                let folder = workspace.trim_end_matches('/');
                let relative = file.uri.strip_prefix(folder).filter(|rest| !folder.is_empty() && rest.starts_with('/'));
                let tooltip = relative.map_or_else(|| format!("/{name}"), Into::into);
                let start = self.text().text().len();
                let (shell, path) = (self.ui.shell.clone(), file.uri.clone());
                let picture = move |size: f32, cx: &App| shell.file_icon(&path, size.min(20.), cx).unwrap_or_else(|| div().into_any_element());
                let color = self.ui.first(&["textLink.foreground"], 0x159994);
                self.text().push_picture(plain(font.clone(), color), Rc::new(picture));
                let underline = Some(UnderlineStyle { thickness: px(1.), color: None, wavy: false });
                self.text().push_run(&name, TextRun { underline, ..plain(font, color) });
                let lines = Some((file.range.start + 1, file.range.end + 1));
                self.text().link_from(start, tooltip.into(), Rc::new(move |_, _| controller.show_file(&file.uri, lines)));
            }
        }
    }

    /// Ends the text that is being written.
    fn finish(&mut self, kind: Kind) {
        if let Some(text) = self.text.take().filter(|text| !text.is_empty()) {
            self.add(Node::Text(kind, Rc::new(text)));
        }
    }

    fn add(&mut self, node: Node) {
        if let Some(nodes) = self.open.last_mut() {
            nodes.push(node);
        }
    }

    fn run_events(&mut self, source: &str) {
        let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
        let mut lists: Vec<(Option<u64>, Vec<Item>)> = Vec::new();
        let mut table: Option<(Vec<Alignment>, Vec<Vec<Rc<RichText>>>)> = None;
        let mut code: Option<(String, String)> = None;
        for event in TextMergeStream::new(Parser::new_ext(source, options)) {
            match event {
                Event::Text(text) => match &mut code {
                    Some((_, code)) => code.push_str(&text),
                    None => self.push(&text),
                },
                Event::Code(code) => self.push_code(&code),
                Event::SoftBreak | Event::HardBreak => self.push_plain("\n"),
                Event::Html(html) | Event::InlineHtml(html) => self.push_plain(&html),
                Event::TaskListMarker(is_checked) => {
                    if let Some(item) = lists.last_mut().and_then(|(_, items)| items.last_mut()) {
                        item.is_checked = Some(is_checked);
                    }
                }
                Event::Rule => self.add(Node::Rule),
                // Options for these are off.
                Event::FootnoteReference(_) | Event::InlineMath(_) | Event::DisplayMath(_) => {}

                Event::Start(tag) => match tag {
                    Tag::Heading { level, .. } => {
                        self.size = (self.markdown.size * heading_size(level as u8)).round();
                        self.inline.strong += 1;
                        self.color = if level as u8 == 6 { fade(self.ui.primary(), 0.9) } else { self.ui.accent() };
                    }
                    Tag::Strong => self.inline.strong += 1,
                    Tag::Emphasis => self.inline.emphasis += 1,
                    Tag::Strikethrough => self.inline.strike += 1,
                    Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } if self.inline.link.is_none() => {
                        self.open_link(dest_url.into_string());
                    }
                    Tag::BlockQuote(_) => {
                        self.finish(Kind::Paragraph);
                        self.open.push(Vec::new());
                    }
                    Tag::List(first) => {
                        // Of a list in an item whose text has no paragraph of its own.
                        self.finish(Kind::Paragraph);
                        lists.push((first, Vec::new()));
                    }
                    Tag::Item => {
                        if let Some((_, items)) = lists.last_mut() {
                            items.push(Item::default());
                        }
                        self.open.push(Vec::new());
                    }
                    Tag::Table(alignments) => table = Some((alignments, Vec::new())),
                    Tag::TableHead | Tag::TableRow => {
                        if let Some((_, rows)) = &mut table {
                            self.inline.strong += usize::from(rows.is_empty());
                            self.color = if rows.is_empty() { self.ui.primary() } else { self.markdown_color() };
                            rows.push(Vec::new());
                        }
                    }
                    Tag::CodeBlock(kind) => {
                        self.finish(Kind::Paragraph);
                        let language =
                            if let CodeBlockKind::Fenced(meta) = kind { meta.split_whitespace().next().unwrap_or_default().into() } else { String::new() };
                        code = Some((language, String::new()));
                    }
                    _ => {}
                },
                Event::End(tag) => match tag {
                    TagEnd::Paragraph | TagEnd::HtmlBlock => self.finish(Kind::Paragraph),
                    TagEnd::Heading(level) => {
                        self.finish(Kind::Heading(level as u8));
                        self.inline.strong -= 1;
                        (self.size, self.color) = (self.markdown.size, self.markdown_color());
                    }
                    TagEnd::Strong => self.inline.strong -= 1,
                    TagEnd::Emphasis => self.inline.emphasis -= 1,
                    TagEnd::Strikethrough => self.inline.strike -= 1,
                    TagEnd::Image => {
                        // Without a text for it there is nothing else to show.
                        if let Some((start, target)) = self.inline.link.clone()
                            && self.text().text().len() == start
                        {
                            self.push_plain(&target);
                        }
                        self.close_link();
                    }
                    TagEnd::Link => self.close_link(),
                    TagEnd::BlockQuote(_) => {
                        self.finish(Kind::Paragraph);
                        let nodes = self.open.pop().unwrap_or_default();
                        self.add(Node::Quote(nodes));
                    }
                    TagEnd::Item => {
                        self.finish(Kind::Paragraph);
                        let nodes = self.open.pop().unwrap_or_default();
                        if let Some(item) = lists.last_mut().and_then(|(_, items)| items.last_mut()) {
                            item.nodes = nodes;
                        }
                    }
                    TagEnd::List(_) => {
                        if let Some((first, items)) = lists.pop() {
                            self.add(Node::List { first, items });
                        }
                    }
                    TagEnd::TableCell => {
                        let size = self.size;
                        let cell = self.text.take().unwrap_or_else(|| RichText::new(size, (size * 1.6).round()));
                        if let Some(row) = table.as_mut().and_then(|(_, rows)| rows.last_mut()) {
                            row.push(Rc::new(cell));
                        }
                    }
                    TagEnd::TableHead => {
                        self.inline.strong -= 1;
                        self.color = self.markdown_color();
                    }
                    TagEnd::Table => {
                        if let Some((alignments, rows)) = table.take() {
                            self.add(Node::Table { columns: columns(&alignments, &rows), rows });
                        }
                    }
                    TagEnd::CodeBlock => {
                        if let Some((language, code)) = code.take() {
                            self.add(Node::Code { language, code: code.strip_suffix('\n').map(Into::into).unwrap_or(code) });
                        }
                    }
                    _ => {}
                },
            }
        }
        self.finish(Kind::Paragraph);
    }

    fn markdown_color(&self) -> Rgba {
        self.markdown.color.unwrap_or_else(|| self.ui.foreground())
    }
}

/// Beside its padding, each column gets a part of the width by its longest text, but a long one does not take everything.
fn columns(alignments: &[Alignment], rows: &[Vec<Rc<RichText>>]) -> Vec<(Alignment, f32)> {
    // Chinese letters are twice as wide as Latin ones.
    let width = |text: &str| text.chars().map(|letter| if letter >= '\u{2e80}' { 2 } else { 1 }).sum::<usize>();
    let longest = |column: usize| rows.iter().filter_map(|row| row.get(column)).map(|cell| width(cell.text())).max().unwrap_or(0);
    // One more, because a short text can be of wide letters only.
    alignments.iter().copied().enumerate().map(|(column, alignment)| (alignment, (longest(column) + 1).clamp(5, 40) as f32)).collect()
}

fn parse(ui: &Ui, markdown: &Markdown, source: &str) -> Vec<Node> {
    let color = markdown.color.unwrap_or_else(|| ui.foreground());
    let mut builder = Builder { ui, markdown, color, size: markdown.size, inline: Inline::default(), text: None, open: vec![Vec::new()] };
    builder.run_events(source);
    builder.open.pop().unwrap_or_default()
}

/// The space above and below, of which the greater one counts between two nodes. In `em`.
fn margins(node: &Node) -> (f32, f32) {
    match node {
        Node::Text(Kind::Paragraph, _) => (0.5, 1.),
        Node::Text(Kind::Heading(1), _) => (0.8, 0.5),
        Node::Text(Kind::Heading(_), _) => (1.5, 0.5),
        Node::List { .. } => (0.5, 0.5),
        Node::Quote(_) | Node::Table { .. } => (1., 1.),
        Node::Rule => (1.5, 1.5),
        Node::Code { .. } => CODE_MARGINS,
    }
}

const CODE_MARGINS: (f32, f32) = (0.75, 0.75);

struct Drawing<'a, 'b> {
    ui: &'a Ui,
    markdown: &'a Markdown<'a>,
    keys: &'b mut Keys,
    /// The code blocks so far.
    codes: usize,
    cx: &'a App,
}

impl Drawing<'_, '_> {
    /// `before`: the space that the element above asks for.
    fn nodes(&mut self, into: Div, nodes: &[Node], depth: usize, before: &mut Option<f32>) -> Div {
        nodes.iter().fold(into, |into, node| {
            let (above, below) = margins(node);
            let space = before.map_or(0., |before| above.max(before));
            *before = Some(below);
            let node = self.node(node, depth);
            into.child(div().w_full().min_w_0().mt(px(space * self.markdown.size)).child(node))
        })
    }

    fn block(&mut self, nodes: &[Node], depth: usize) -> Div {
        self.nodes(div().flex().flex_col().flex_1().min_w_0(), nodes, depth, &mut None)
    }

    fn node(&mut self, node: &Node, depth: usize) -> AnyElement {
        let (ui, size) = (self.ui, self.markdown.size);
        match node {
            Node::Text(kind, text) => {
                let line = |amount: f32| Some(fade(ui.primary(), amount));
                let (line, space) = match kind {
                    Kind::Heading(1) => (line(0.3), 0.45),
                    Kind::Heading(2) => (line(0.2), 0.26),
                    _ => (None, 0.),
                };
                let text = div().min_w_0().child(text.draw(self.keys.next(), &ui.selection));
                text.when_some(line, |text, line| text.pb(px(space * size)).border_b_1().border_color(line)).into_any_element()
            }
            Node::List { first, items } => {
                let list = div().flex().flex_col().gap(px(0.3 * size));
                let row = |(index, item): (usize, &Item)| {
                    let line_height = (size * 1.6).round();
                    let marker = match (item.is_checked, first) {
                        (Some(is_checked), _) => {
                            let icon = if is_checked { Icon::SquareCheckBig } else { Icon::Square };
                            icon.draw(size, ui.accent()).into_any_element()
                        }
                        (None, Some(first)) => SharedString::from(format!("{}.", first + index as u64)).into_any_element(),
                        (None, None) => ["•", "◦", "▪"][depth.min(2)].into_any_element(),
                    };
                    let marker = div().flex().flex_none().items_center().justify_end().h(px(line_height)).min_w(px(1.4 * size)).child(marker);
                    div()
                        .flex()
                        .items_start()
                        .gap(px(0.4 * size))
                        .child(marker.text_color(ui.accent()).text_size(px(size)))
                        .child(self.block(&item.nodes, depth + 1))
                };
                list.children(items.iter().enumerate().map(row).collect::<Vec<_>>()).into_any_element()
            }
            Node::Quote(nodes) => self.block(nodes, depth).py(px(0.25 * size)).pl(px(size)).border_l_3().border_color(ui.primary()).into_any_element(),
            Node::Table { columns, rows } => {
                let border = ui.first(&["panel.border"], 0x808080);
                let stripe = ui.first(&["list.hoverBackground"], 0x2a2d2e);
                let table = div().flex().flex_col().w_full().rounded(px(4.)).border_1().border_color(border).overflow_hidden();
                let row = |(index, cells): (usize, &Vec<Rc<RichText>>)| {
                    let cell = |(column, (alignment, width)): (usize, &(Alignment, f32))| {
                        let text = cells.get(column).map(|cell| cell.draw(self.keys.next(), &ui.selection));
                        div()
                            .flex()
                            .flex_basis(px(size + 1.))
                            .flex_grow(*width)
                            .flex_shrink_0()
                            .p(px(0.5 * size))
                            .when(*alignment == Alignment::Center, |cell| cell.justify_center())
                            .when(*alignment == Alignment::Right, |cell| cell.justify_end())
                            .when(column > 0, |cell| cell.border_l_1().border_color(border))
                            .children(text)
                    };
                    div()
                        .flex()
                        .w_full()
                        .when(index > 0, |row| row.border_t_1().border_color(border))
                        // The second row of the body, and every second one after it.
                        .when(index > 0 && index % 2 == 0, |row| row.bg(stripe))
                        .children(columns.iter().enumerate().map(cell).collect::<Vec<_>>())
                };
                table.children(rows.iter().enumerate().map(row).collect::<Vec<_>>()).into_any_element()
            }
            Node::Code { language, code } => self.code(language, code),
            Node::Rule => div().h(px(1.)).w_full().bg(fade(ui.primary(), 0.3)).into_any_element(),
        }
    }

    /// Code without the buttons that a reply in the chat has.
    fn code(&mut self, language: &str, code: &str) -> AnyElement {
        let key = format!("{}:code:{}", self.markdown.key, self.codes);
        self.codes += 1;
        let code = Code { key: &key, language, code, is_plain: true, ..Code::default() };
        div().w_full().rounded(px(6.)).overflow_hidden().child(draw_code(self.ui, self.keys, &code, self.cx)).into_any_element()
    }
}

/// Draws a text such as a memory or a description, with its code blocks as they are.
pub fn draw_markdown(ui: &Ui, keys: &mut Keys, markdown: &Markdown, cx: &App) -> Div {
    draw_reply(ui, keys, markdown, None, cx)
}

/// Draws the code block with this number in its reply. The rest of the reply has the space between.
pub type DrawFence<'a> = &'a mut dyn FnMut(usize, &Fence, &mut Keys) -> AnyElement;

/// Draws a reply. `fence` draws its code blocks, which have buttons in the chat.
pub fn draw_reply(ui: &Ui, keys: &mut Keys, markdown: &Markdown, mut fence: Option<DrawFence>, cx: &App) -> Div {
    let pieces = ui.markdown.pieces(markdown);
    let mut drawing = Drawing { ui, markdown, keys, codes: 0, cx };
    let mut drawn = div().flex().flex_col().w_full().min_w_0().text_size(px(markdown.size));
    let (mut before, mut fences) = (None, 0);
    for (index, piece) in pieces.iter().enumerate() {
        match piece {
            Piece::Text(source) => {
                let nodes = ui.markdown.nodes(ui, markdown, source, markdown.is_streaming && index + 1 == pieces.len());
                drawn = drawing.nodes(drawn, &nodes, 0, &mut before);
            }
            Piece::Fence(code) => {
                let space = before.replace(CODE_MARGINS.1).map_or(0., |before: f32| before.max(CODE_MARGINS.0));
                let block = match &mut fence {
                    Some(draw) => draw(fences, code, drawing.keys),
                    None => drawing.code(&code.language, &code.code),
                };
                fences += 1;
                drawn = drawn.child(div().w_full().min_w_0().mt(px(space * markdown.size)).child(block));
            }
        }
    }
    drawn
}

/// The code that replies until this message can name, kept while the messages stay the same.
#[derive(Clone, Default)]
pub struct KnownCodes(Rc<RefCell<KnownByMessage>>);

#[derive(Default)]
struct KnownByMessage {
    /// Every reply in view asks in every frame, and the answer takes a look through the whole chat.
    state: Weak<State>,
    /// Of the messages with context, and the symbols: what the answers depend on.
    made_of: u64,
    known: HashMap<usize, Rc<KnownCode>>,
}

impl KnownCodes {
    pub fn until(&self, state: &Arc<State>, index: usize) -> Rc<KnownCode> {
        let chat = &state.chat;
        let mut own = self.0.borrow_mut();
        if !std::ptr::eq(own.state.as_ptr(), Arc::as_ptr(state)) {
            own.state = Arc::downgrade(state);
            own.see(state);
        }
        own.known.entry(index).or_insert_with(|| Rc::new(KnownCode::until(&chat.history, index, &chat.file_symbols))).clone()
    }
}

impl KnownByMessage {
    fn see(&mut self, state: &State) {
        let chat = &state.chat;
        let mut hasher = std::hash::DefaultHasher::new();
        for (index, item) in chat.history.iter().enumerate().filter(|(_, item)| !item.context_items.is_empty() || item.input_doc.is_some()) {
            (index, &item.id, item.context_items.len()).hash(&mut hasher);
        }
        for (uri, symbols) in &chat.file_symbols {
            (uri, symbols.len()).hash(&mut hasher);
        }
        let made_of = hasher.finish();
        if std::mem::replace(&mut self.made_of, made_of) != made_of {
            self.known.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use knox_view::state::{HistoryItem, Route};

    use super::*;
    use crate::testing::{Stage, user};

    fn open(cx: &mut TestAppContext, source: &'static str, is_streaming: bool) -> Stage {
        let mut stage = Stage::open(cx, Some(Route::Stats));
        stage.show(move |ui, _, cx| {
            let known = ui.known.until(&ui.state, usize::MAX - 1);
            let markdown = Markdown { is_streaming, known: Some(&known), ..Markdown::new("a", source, 10.) };
            draw_markdown(ui, &mut Keys::of_row(0), &markdown, cx).into_any_element()
        });
        stage
    }

    /// The texts in the order in which they are read.
    fn texts(stage: &mut Stage) -> Vec<String> {
        stage.nodes().into_iter().filter(|node| node.role == "Label" && !node.value.is_empty()).map(|node| node.value).collect()
    }

    #[gpui::test]
    fn all_of_markdown_is_drawn(cx: &mut TestAppContext) {
        let source = "# Title\n\nSome **bold** and `code`,\nnext <b>line</b>\n\n1. one\n   - deep\n2. two\n\n- [x] done\n- [ ] open\n\n> quoted\n>\n> - in it\n\n| a | b |\n|---|--:|\n| 1 | 2 |\n\n```rust\nfn main() {}\n```\n\n---\n\nEnd ![a picture](https://example.com/a.png)";
        let mut stage = open(cx, source, false);
        let expected = [
            "Title",
            "Some bold and code,\nnext <b>line</b>",
            "one",
            "deep",
            "two",
            "done",
            "open",
            "quoted",
            "in it",
            "a",
            "b",
            "1",
            "2",
            "fn main() {}",
            "End a picture",
        ];
        assert_eq!(texts(&mut stage), expected);
        // Below each other, with nothing on top of something else.
        let nodes = stage.nodes();
        let tops: Vec<_> =
            nodes.iter().filter(|node| ["Title", "one", "quoted", "End a picture"].contains(&node.value.as_str())).map(|node| node.bounds.origin.y).collect();
        assert!(tops.is_sorted() && tops.len() == 4, "{tops:?}");
    }

    #[gpui::test]
    fn links_open(cx: &mut TestAppContext) {
        let mut stage = open(cx, "[docs](https://example.com/docs) or https://example.com/a_(b), www.example.com.", false);
        assert_eq!(texts(&mut stage), ["docs or https://example.com/a_(b), www.example.com."]);
        for link in ["docs", "https://example.com/a_(b)", "www.example.com"] {
            stage.click(link);
        }
        assert_eq!(*stage.shell.links.borrow(), ["https://example.com/docs", "https://example.com/a_(b)", "http://www.example.com"]);
    }

    #[gpui::test]
    fn half_a_reply_shows_no_marks(cx: &mut TestAppContext) {
        let mut stage = open(cx, "All **bold** and **more", true);
        assert_eq!(texts(&mut stage), ["All bold and more"]);
    }

    #[gpui::test]
    fn code_that_names_a_file_links_to_it(cx: &mut TestAppContext) {
        let mut stage = open(cx, "See `stream.ts` and `other.ts`.", false);
        assert!(!stage.nodes().iter().any(|node| node.role == "Link"));
        stage.update(|state| {
            let attached =
                serde_json::from_value(serde_json::json!({ "name": "stream.ts (3-8)", "description": "", "content": "", "uri": "file:///w/src/stream.ts" }));
            state.chat.history.set(vec![HistoryItem { context_items: vec![attached.unwrap()], ..user("u", "look") }]);
        });
        let links: Vec<_> = stage.nodes().into_iter().filter(|node| node.role == "Link").map(|node| node.label).collect();
        assert_eq!(links, ["stream.ts"]);
    }

    #[gpui::test]
    fn the_icon_of_a_file_is_beside_its_name(cx: &mut TestAppContext) {
        let source = "# See `a.ts`\n\nIn `a.ts` and `a.ts`\n\n- `a.ts`\n\n看 `a.ts` 吧\n\n| Step | Result |\n|---|---|\n| Read `a.ts` | 读取 `a.ts` |";
        let mut stage = open(cx, source, false);
        stage.update(|state| {
            let attached = serde_json::json!({ "name": "a.ts (3-8)", "description": "", "content": "", "uri": "file:///w/src/a.ts" });
            state.chat.history.set(vec![HistoryItem { context_items: vec![serde_json::from_value(attached).unwrap()], ..user("u", "look") }]);
        });
        stage.shell.icons.borrow_mut().clear();
        stage.draw();
        let links: Vec<_> = stage.nodes().into_iter().filter(|node| node.role == "Link").collect();
        let icons = std::mem::take(&mut *stage.shell.icons.borrow_mut());
        assert_eq!((links.len(), icons.len()), (7, 7));
        for (link, icon) in links.iter().zip(&icons) {
            // All letters are as wide, and the icon has the room of two.
            let name = link.bounds.right() - link.bounds.size.width / 6. * 4.;
            assert!(icon.right() < name && icon.right() > name - px(4.), "{icon:?} is not just before {name:?}, in {:?}", link.bounds);
            assert!((icon.left() - link.bounds.left()).abs() < px(0.1), "no gap before it");
            assert!((icon.center().y - link.bounds.center().y).abs() < px(0.1) && icon.size.height > px(8.), "{icon:?}");
        }
    }

    /// The texts of a cell stay inside its padding, also in Chinese, whose letters are twice as wide.
    #[gpui::test]
    fn a_short_column_has_room_for_its_text(cx: &mut TestAppContext) {
        let mut stage =
            open(cx, "| Tool | Asks | Time |\n|---|:-:|--:|\n| run_terminal_command | yes | 12 ms |\n| 运行一个终端里的命令 | 每一次 | 十二毫秒 |", false);
        stage.resize(400., 600.);
        let nodes = stage.nodes();
        let of = |text: &str| nodes.iter().find(|node| node.value == text).unwrap_or_else(|| panic!("no {text}")).bounds;
        for row in [["Tool", "Asks", "Time"], ["run_terminal_command", "yes", "12 ms"], ["运行一个终端里的命令", "每一次", "十二毫秒"]] {
            let [first, second, third] = row.map(of);
            assert!(second.left() - first.right() >= px(14.) && third.left() - second.right() >= px(14.), "{row:?}: {first:?} {second:?} {third:?}");
            assert!([first, second, third].iter().all(|cell| cell.size.height == first.size.height), "one line: {row:?}");
        }
    }

    #[gpui::test]
    fn tab_goes_from_link_to_link(cx: &mut TestAppContext) {
        let mut stage = open(
            cx,
            "[one](https://example.com/1), [two and more words that go on to the next line of the page](https://example.com/2)\n\n[three](https://example.com/3)",
            false,
        );
        let walked = stage.walk();
        assert_eq!(walked.iter().filter(|label| label.starts_with("Link")).count(), 3, "{walked:?}");
        stage.tab_to(|node| node.label.starts_with("two"));
        stage.press("enter");
        assert_eq!(*stage.shell.links.borrow(), ["https://example.com/2"]);
    }
}
