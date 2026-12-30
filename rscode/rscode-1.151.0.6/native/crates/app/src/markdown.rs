//! markdownRenderer.ts `renderMarkdown` up to the DOM: an `IMarkdownString` parsed (pulldown-cmark in place of
//! marked) into the blocks and styled text the views draw.

use std::ops::Range;
use std::sync::Arc;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use serde_json::Value;

#[cfg(test)]
mod tests;

#[derive(Debug, PartialEq)]
pub enum Block {
    Paragraph(Inline),
    Heading(u8, Inline),
    /// A fenced or indented code block: its language alias and text without the last newline.
    Code { language: String, text: String },
    List { start: Option<u64>, items: Vec<Vec<Block>> },
    Quote(Vec<Block>),
    Rule,
}

/// The text of a paragraph or heading with its styled ranges and, with `supportThemeIcons`, its `$(icon)`s.
#[derive(Debug, Default, PartialEq)]
pub struct Inline {
    pub text: String,
    pub spans: Vec<Span>,
    /// The byte offset in `text` each icon sits at, and its codicon id.
    pub icons: Vec<(usize, String)>,
    /// The icons inside a link: the index in `icons` and the link as a span with an empty range, as an icon has no text.
    pub icon_links: Vec<(usize, Span)>,
    /// The paragraph is a `history-item-hover-references` section's (scmHistory.ts `toHistoryItemHoverContent`): its
    /// labels as flex items 4px apart, their codicons at scm.css' sizes. The hover sets it, the parse never does.
    pub labels: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub range: Range<usize>,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    /// The link target, kept only where `isLinkAllowed` lets it through. The spans and icons of a link share it.
    pub link: Option<Arc<str>>,
    /// Which `<a>` of the markdown the span belongs to, counted from 1; 0 outside links.
    pub link_index: usize,
    /// The link has the keyboard focus (`a:focus`); the workbench hover sets it, parsing never does.
    pub focused: bool,
    /// The style of the `<span style>`s around the text that the renderer keeps.
    pub html: HtmlStyle,
    /// The `<span>` whose background the text is in, numbered from 1 in the order the spans open; 0 without one. A
    /// view draws the text of one such span as one box.
    pub html_box: usize,
}

/// The declarations of a `<span style>` that `allowedMarkdownHtmlAttributes` keeps, colors as written (`#hex` or
/// `var(--vscode-…)`): `color` and `background-color` of the innermost span that sets them, `display:inline-block` and
/// `border-radius` of the innermost span.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HtmlStyle {
    pub color: Option<String>,
    pub background_color: Option<String>,
    pub inline_block: bool,
    /// In pixels.
    pub border_radius: Option<f32>,
}

/// `IMarkdownString` with the fields the renderer reads.
pub struct MarkdownString<'a> {
    pub value: &'a str,
    pub is_trusted: &'a Value,
    pub support_theme_icons: bool,
    pub support_html: bool,
}

impl<'a> MarkdownString<'a> {
    pub fn from_value(value: &'a Value) -> Self {
        MarkdownString { value: value["value"].as_str().unwrap_or_default(), is_trusted: &value["isTrusted"], support_theme_icons: value["supportThemeIcons"] == true, support_html: value["supportHtml"] == true }
    }

    /// `isTrusted` as the renderer tests it: `true` or any `{ enabledCommands }`.
    fn is_trusted(&self) -> bool {
        matches!(self.is_trusted, Value::Bool(true) | Value::Object(_))
    }

    /// `isTrusted`: `true`, or `{ enabledCommands }` naming the command.
    pub fn allows_command(&self, command: &str) -> bool {
        match self.is_trusted {
            Value::Bool(trusted) => *trusted,
            Value::Object(trust) => trust["enabledCommands"].as_array().is_some_and(|commands| commands.iter().any(|enabled| enabled == command)),
            _ => false,
        }
    }
}

/// `isEmptyMarkdownString`.
pub fn is_empty(markdown: &Value) -> bool {
    match markdown {
        Value::Array(strings) => strings.iter().all(is_empty),
        Value::String(text) => text.is_empty(),
        Value::Object(_) => markdown["value"].as_str().is_none_or(str::is_empty),
        _ => true,
    }
}

/// The rendered text as `innerText` reads it, runs of spaces and tabs collapsed (markdownHoverParticipant.ts
/// `getAccessibleContent`).
pub fn plain_text(blocks: &[Block]) -> String {
    let mut lines = Vec::new();
    for block in blocks {
        match block {
            Block::Paragraph(inline) | Block::Heading(_, inline) => lines.push(inline.text.clone()),
            Block::Code { text, .. } => lines.push(text.clone()),
            Block::List { items, .. } => lines.extend(items.iter().map(|item| plain_text(item))),
            Block::Quote(blocks) => lines.push(plain_text(blocks)),
            Block::Rule => {}
        }
    }
    let text = lines.join("\n");
    let mut collapsed = String::new();
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            collapsed.push('\n');
        }
        collapsed.push_str(&line.split([' ', '\t']).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" "));
    }
    collapsed
}

/// `renderMarkdown`'s parse with marked's GFM defaults. Of inline HTML only `<span>` tags count, with `supportHtml` or,
/// without it, in a trusted string (its `renderer.html` override keeps those and drops the rest); their text stays in
/// either case, and other tags render nothing.
pub fn parse(markdown: &MarkdownString) -> Vec<Block> {
    parse_blocks(markdown, false)
}

/// `parse` with each image as the text commentsTreeViewer.ts `getRenderedComment` puts in its place: "Image: {alt}",
/// or "Image" without alt text.
pub fn parse_labeling_images(markdown: &MarkdownString) -> Vec<Block> {
    parse_blocks(markdown, true)
}

fn parse_blocks(markdown: &MarkdownString, label_images: bool) -> Vec<Block> {
    // preprocessMarkdownString: values that are too long would freeze the UI.
    let value = match markdown.value.char_indices().nth(100_000) {
        Some((end, _)) => format!("{}…", &markdown.value[..end]),
        None => markdown.value.to_owned(),
    };
    let mut builder = Builder { markdown, stack: vec![Container::Root(Vec::new())], styles: Vec::new(), html_spans: Vec::new(), html_span_count: 0, links: 0, image_alt: None, label_images };
    for event in Parser::new_ext(&value, Options::ENABLE_STRIKETHROUGH) {
        builder.event(event);
    }
    match builder.stack.pop() {
        Some(Container::Root(blocks)) => blocks,
        _ => unreachable!("every container closes before the root"),
    }
}

enum Container {
    Root(Vec<Block>),
    Paragraph(Inline),
    Heading(u8, Inline),
    Code { language: String, text: String },
    List { start: Option<u64>, items: Vec<Vec<Block>> },
    Item(Vec<Block>),
    Quote(Vec<Block>),
}

#[derive(Clone)]
enum Style {
    Bold,
    Italic,
    Strike,
    Link(Option<Arc<str>>, usize),
}

struct Builder<'a, 'b> {
    markdown: &'a MarkdownString<'b>,
    stack: Vec<Container>,
    styles: Vec<Style>,
    /// The `<span>`s open in the current paragraph, each with its number and the style the sanitizer keeps (none when
    /// it drops it).
    html_spans: Vec<(usize, HtmlStyle)>,
    /// The `<span>`s opened so far.
    html_span_count: usize,
    links: usize,
    /// The alt text of the image being parsed, while `label_images` replaces it.
    image_alt: Option<String>,
    label_images: bool,
}

impl Builder<'_, '_> {
    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.text(&text, false),
            Event::Code(text) => self.text(&text, true),
            Event::SoftBreak => self.text(" ", false),
            Event::HardBreak => self.text("\n", false),
            Event::Rule => self.push_block(Block::Rule),
            Event::InlineHtml(html) => self.inline_html(&html),
            Event::Html(_) | Event::FootnoteReference(_) | Event::TaskListMarker(_) => {}
            Event::InlineMath(text) | Event::DisplayMath(text) => self.text(&text, false),
        }
    }

    fn start(&mut self, tag: Tag) {
        let container = match tag {
            Tag::Paragraph => Container::Paragraph(Inline::default()),
            Tag::Heading { level, .. } => Container::Heading(level as u8, Inline::default()),
            Tag::CodeBlock(kind) => {
                let language = match kind {
                    CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or_default().to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                Container::Code { language, text: String::new() }
            }
            Tag::List(start) => Container::List { start, items: Vec::new() },
            Tag::Item => Container::Item(Vec::new()),
            Tag::BlockQuote(_) => Container::Quote(Vec::new()),
            Tag::Strong => return self.styles.push(Style::Bold),
            Tag::Emphasis => return self.styles.push(Style::Italic),
            Tag::Strikethrough => return self.styles.push(Style::Strike),
            Tag::Image { .. } if self.label_images => return self.image_alt = Some(String::new()),
            Tag::Link { dest_url, .. } => {
                self.links += 1;
                return self.styles.push(Style::Link(self.allowed_link(&dest_url), self.links));
            }
            _ => return,
        };
        self.stack.push(container);
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link => drop(self.styles.pop()),
            TagEnd::Image => {
                if let Some(alt) = self.image_alt.take() {
                    let label = if alt.is_empty() {
                        crate::nls::localize_key(Some("vs/workbench/contrib/comments/browser/commentsTreeViewer#image"), "Image").into_owned()
                    } else {
                        crate::nls::localize_args("vs/workbench/contrib/comments/browser/commentsTreeViewer#imageWithLabel", "Image: {0}", &[&alt])
                    };
                    self.text(&label, false);
                }
            }
            TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::CodeBlock | TagEnd::List(_) | TagEnd::Item | TagEnd::BlockQuote(_) => {
                // The browser closes the spans a block leaves open at its end.
                self.html_spans.clear();
                let block = match self.stack.pop().expect("an open container") {
                    Container::Paragraph(inline) => Block::Paragraph(inline),
                    Container::Heading(level, inline) => Block::Heading(level, inline),
                    Container::Code { language, mut text } => {
                        if text.ends_with('\n') {
                            text.pop();
                        }
                        Block::Code { language, text }
                    }
                    Container::List { start, items } => Block::List { start, items },
                    Container::Quote(blocks) => Block::Quote(blocks),
                    Container::Item(blocks) => {
                        if let Some(Container::List { items, .. }) = self.stack.last_mut() {
                            items.push(blocks);
                        }
                        return;
                    }
                    Container::Root(_) => unreachable!("the root never closes"),
                };
                self.push_block(block);
            }
            _ => {}
        }
    }

    fn push_block(&mut self, block: Block) {
        match self.stack.last_mut().expect("the root") {
            Container::Root(blocks) | Container::Item(blocks) | Container::Quote(blocks) => blocks.push(block),
            _ => {}
        }
    }

    /// Text of a tight list item has no paragraph around it, so it opens one.
    fn text(&mut self, text: &str, code: bool) {
        if let Some(alt) = &mut self.image_alt {
            return alt.push_str(text);
        }
        if let Some(Container::Code { text: code_text, .. }) = self.stack.last_mut() {
            return code_text.push_str(text);
        }
        if matches!(self.stack.last(), Some(Container::Item(_) | Container::Quote(_) | Container::Root(_))) {
            self.stack.push(Container::Paragraph(Inline::default()));
            self.append(text, code);
            let Some(Container::Paragraph(inline)) = self.stack.pop() else { unreachable!("pushed above") };
            return self.push_or_merge(inline);
        }
        self.append(text, code);
    }

    /// Consecutive loose texts of a tight item join one paragraph.
    fn push_or_merge(&mut self, inline: Inline) {
        let blocks = match self.stack.last_mut() {
            Some(Container::Item(blocks) | Container::Quote(blocks) | Container::Root(blocks)) => blocks,
            _ => return,
        };
        if let Some(Block::Paragraph(last)) = blocks.last_mut() {
            let offset = last.text.len();
            last.text.push_str(&inline.text);
            last.spans.extend(inline.spans.into_iter().map(|span| Span { range: span.range.start + offset..span.range.end + offset, ..span }));
            let icons = last.icons.len();
            last.icon_links.extend(inline.icon_links.into_iter().map(|(icon, span)| (icon + icons, Span { range: span.range.start + offset..span.range.end + offset, ..span })));
            last.icons.extend(inline.icons.into_iter().map(|(at, icon)| (at + offset, icon)));
            return;
        }
        blocks.push(Block::Paragraph(inline));
    }

    fn append(&mut self, text: &str, code: bool) {
        let mut span = Span { code, ..Span::default() };
        for style in &self.styles {
            match style {
                Style::Bold => span.bold = true,
                Style::Italic => span.italic = true,
                Style::Strike => span.strike = true,
                Style::Link(link, index) => (span.link, span.link_index) = (link.clone(), *index),
            }
        }
        for (number, html) in &self.html_spans {
            if html.color.is_some() {
                span.html.color.clone_from(&html.color);
            }
            if html.background_color.is_some() {
                span.html.background_color.clone_from(&html.background_color);
                span.html_box = *number;
            }
        }
        if let Some((_, innermost)) = self.html_spans.last() {
            (span.html.inline_block, span.html.border_radius) = (innermost.inline_block, innermost.border_radius);
        }
        let support_icons = self.markdown.support_theme_icons && !code;
        let Some(Container::Paragraph(inline) | Container::Heading(_, inline)) = self.stack.last_mut() else { return };
        let mut rest = text;
        while !rest.is_empty() {
            let (before, icon, after) = match support_icons.then(|| split_icon(rest)).flatten() {
                Some((before, icon, after)) => (before, Some(icon), after),
                None => (rest, None, ""),
            };
            if !before.is_empty() {
                let start = inline.text.len();
                inline.text.push_str(before);
                inline.spans.push(Span { range: start..inline.text.len(), ..span.clone() });
            }
            if let Some(icon) = icon {
                if span.link.is_some() {
                    let at = inline.text.len();
                    inline.icon_links.push((inline.icons.len(), Span { range: at..at, link: span.link.clone(), link_index: span.link_index, ..Span::default() }));
                }
                inline.icons.push((inline.text.len(), icon.to_owned()));
            }
            rest = after;
        }
    }

    /// An inline HTML tag: a `<span>` opens or closes a style when `renderer.html` keeps it (`supportHtml`, or a
    /// trusted string and its `^(<span[^>]+>)|(<\/\s*span>)$`), any other tag renders nothing.
    fn inline_html(&mut self, html: &str) {
        let span_only = || (html.starts_with("<span") && !html.starts_with("<span>")) || html == "</span>";
        let kept = self.markdown.support_html || (self.markdown.is_trusted() && span_only());
        match kept.then(|| html_span_tag(html)).flatten() {
            Some(HtmlTag::Open(style)) => {
                self.html_span_count += 1;
                self.html_spans.push((self.html_span_count, style));
            }
            Some(HtmlTag::Close) => drop(self.html_spans.pop()),
            None => {}
        }
    }

    /// The link checks of `renderMarkdown`: `data:` and `javascript:` links, and `command:` links the string does not
    /// trust, drop to their text.
    fn allowed_link(&self, href: &str) -> Option<Arc<str>> {
        let lower = href.to_ascii_lowercase();
        if href.is_empty() || lower.starts_with("data:") || lower.contains("javascript:") {
            return None;
        }
        if let Some(command) = lower.strip_prefix("command:") {
            let id = href["command:".len()..].trim_start_matches("///");
            let id = id.split('?').next().unwrap_or_default();
            if command.trim_start_matches("///").starts_with("_workbench.downloadresource") || !self.markdown.allows_command(id) {
                return None;
            }
        }
        Some(href.into())
    }
}

/// The first `$(name)` or `$(name~modifier)` of `text`: the text before it, the codicon id, the rest.
pub(crate) fn split_icon(text: &str) -> Option<(&str, &str, &str)> {
    let mut search = 0;
    while let Some(found) = text[search..].find("$(") {
        let start = search + found;
        let body_start = start + 2;
        if let Some(close) = text[body_start..].find(')') {
            let body = &text[body_start..body_start + close];
            let name = body.split('~').next().unwrap_or_default();
            if !name.is_empty() && name.chars().all(|char| char.is_ascii_alphanumeric() || char == '-') {
                return Some((&text[..start], name, &text[body_start + close + 1..]));
            }
        }
        search = body_start;
    }
    None
}

enum HtmlTag {
    Open(HtmlStyle),
    Close,
}

/// `html` as the DOM reads it if it is a `<span>` start or end tag: a start tag with the style that
/// markdownRenderer.ts `allowedMarkdownHtmlAttributes` keeps, none when it drops the attribute.
fn html_span_tag(html: &str) -> Option<HtmlTag> {
    let tag = html.strip_prefix('<')?.strip_suffix('>')?;
    if let Some(name) = tag.strip_prefix('/') {
        return name.trim_end().eq_ignore_ascii_case("span").then_some(HtmlTag::Close);
    }
    let name_end = tag.find(|char: char| char.is_ascii_whitespace() || char == '/').unwrap_or(tag.len());
    if !tag[..name_end].eq_ignore_ascii_case("span") {
        return None;
    }
    let style = html_attribute(&tag[name_end..], "style").and_then(span_style).unwrap_or_default();
    Some(HtmlTag::Open(style))
}

/// The value of the first attribute named `name` among `attributes`, as the HTML tokenizer reads them.
fn html_attribute<'a>(attributes: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = attributes;
    loop {
        rest = rest.trim_start_matches(|char: char| char.is_ascii_whitespace() || char == '/');
        if rest.is_empty() {
            return None;
        }
        let name_end = rest.find(|char: char| char.is_ascii_whitespace() || char == '=' || char == '/').unwrap_or(rest.len());
        let attribute = &rest[..name_end.max(1)];
        rest = rest[name_end.max(1)..].trim_start_matches(|char: char| char.is_ascii_whitespace());
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start_matches(|char: char| char.is_ascii_whitespace());
            let (found, next) = match after.chars().next() {
                Some(quote @ ('"' | '\'')) => match after[1..].find(quote) {
                    Some(end) => (&after[1..1 + end], &after[2 + end..]),
                    None => (&after[1..], ""),
                },
                _ => {
                    let end = after.find(|char: char| char.is_ascii_whitespace()).unwrap_or(after.len());
                    (&after[..end], &after[end..])
                }
            };
            (value, rest) = (found, next);
        }
        if attribute.eq_ignore_ascii_case(name) {
            return Some(value);
        }
    }
}

/// The `style` of a span when it matches `allowedMarkdownHtmlAttributes`' `^(color:(#hex|var(--vscode-…));)?
/// (background-color:…;)?(display:inline-block;)?(border-radius:[0-9]+px;)?$`, the whole attribute dropped otherwise.
fn span_style(value: &str) -> Option<HtmlStyle> {
    let mut style = HtmlStyle::default();
    let mut rest = value;
    if let Some(after) = rest.strip_prefix("color:") {
        let (color, after) = css_color_declaration(after)?;
        (style.color, rest) = (Some(color.to_owned()), after);
    }
    if let Some(after) = rest.strip_prefix("background-color:") {
        let (color, after) = css_color_declaration(after)?;
        (style.background_color, rest) = (Some(color.to_owned()), after);
    }
    if let Some(after) = rest.strip_prefix("display:inline-block;") {
        (style.inline_block, rest) = (true, after);
    }
    if let Some(after) = rest.strip_prefix("border-radius:") {
        let digits = after.find(|char: char| !char.is_ascii_digit()).unwrap_or(after.len());
        rest = after[digits..].strip_prefix("px;").filter(|_| digits > 0)?;
        style.border_radius = after[..digits].parse().ok();
    }
    rest.is_empty().then_some(style)
}

/// `(#[0-9a-fA-F]+|var\(--vscode(-[a-zA-Z0-9]+)+\));`: the color and the text after its `;`.
fn css_color_declaration(text: &str) -> Option<(&str, &str)> {
    let end = text.find(';')?;
    let color = &text[..end];
    let valid = match color.strip_prefix('#') {
        Some(hex) => !hex.is_empty() && hex.chars().all(|char| char.is_ascii_hexdigit()),
        None => color
            .strip_prefix("var(--vscode-")
            .and_then(|name| name.strip_suffix(')'))
            .is_some_and(|name| name.split('-').all(|part| !part.is_empty() && part.chars().all(|char| char.is_ascii_alphanumeric()))),
    };
    valid.then(|| (color, &text[end + 1..]))
}
