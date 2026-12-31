//! markdownRenderer.ts and editorMarkdownCodeBlockRenderer.ts from the parsed blocks: paragraphs, headings and
//! lists in the UI font, code blocks tokenized in the editor font, links that open or run their command.

use std::ops::Range;

use gpui::{prelude::FluentBuilder as _, AnyElement, BorderStyle, ClickEvent, Context, Div, FontStyle, FontWeight, InteractiveElement, InteractiveText, IntoElement, MouseButton, ParentElement, Rgba, StatefulInteractiveElement, StrikethroughStyle, Styled, StyledText, TextRun, Window, canvas, div, px};
use serde_json::Value;

use super::Workbench;
use super::editor_view::font_info::EditorFont;
use super::text_selection::{TextSurface, text_rows};
use crate::markdown::{Block, HtmlStyle, Inline};

const UI_FONT: &str = ".SystemUIFont";
const EDITOR_FONT: &str = "Menlo";
const EDITOR_FONT_SIZE: f32 = 12.;

/// The fonts and colors one rendering of markdown uses: the hover's contents, or another widget's.
#[derive(Clone, Copy)]
pub(super) struct MarkdownStyle {
    pub font_size: f32,
    pub line_height: f32,
    pub foreground: Rgba,
    pub link_foreground: Rgba,
    /// `MarkdownRenderOptions.actionHandler`: what a link click does in place of `open_markdown_link`.
    pub action_handler: Option<fn(&mut Workbench, &str, &mut Window, &mut Context<Workbench>)>,
    /// A `code` span's color, the text's when none.
    pub code_foreground: Option<Rgba>,
    /// A `code` span's background: `textCodeBlock.background` only in hovers, suggest details and parameter hints
    /// (hover.css, suggest.css, parameterHints.css).
    pub code_background: Option<Rgba>,
    /// `userSelect: text`: the text takes part in the window's one `TextSelection`.
    pub selectable: bool,
    /// editorMarkdownCodeBlockRenderer.ts `getFontInfo`: the font of a code block, the code editor's under an editor
    /// widget; none draws it in the port's editor font at 12px.
    pub code_font: Option<EditorFont>,
}

/// The selectable markdown's texts in the window's `TextSelection`.
pub(super) const MARKDOWN_TEXTS: TextSurface = TextSurface::TestResults;
impl Workbench {
    /// The blocks stacked with `p, .code, ul` 8px apart (hoverWidget.css `margin: 8px 0`, none at the ends); a code
    /// block without a language takes `model_language` (`editor.getModel().getLanguageId()`).
    pub(super) fn markdown_blocks(&self, id: &str, blocks: &[Block], style: MarkdownStyle, model_language: &str, cx: &mut Context<Self>) -> Div {
        let mut column = div().flex().flex_col().gap(px(8.));
        for (index, block) in blocks.iter().enumerate() {
            column = column.child(self.markdown_block(&format!("{id}-{index}"), block, style, model_language, cx));
        }
        column
    }

    /// `markdown_blocks` where paragraphs and rules have their own `margin`, as scm.css gives a history item's hover:
    /// two blocks are the larger of their margins apart, and a paragraph at either end keeps one.
    pub(super) fn markdown_blocks_with_margin(&self, id: &str, blocks: &[Block], style: MarkdownStyle, margin: f32, cx: &mut Context<Self>) -> Div {
        let margin_of = |block: &Block| match block {
            Block::Paragraph(_) | Block::Rule => margin,
            _ => 8.,
        };
        let mut column = div().flex().flex_col();
        let mut above: Option<f32> = None;
        for (index, block) in blocks.iter().enumerate() {
            let gap = match above {
                Some(above) => above.max(margin_of(block)),
                None if matches!(block, Block::Paragraph(_)) => margin,
                None => 0.,
            };
            let mut element = self.markdown_block(&format!("{id}-{index}"), block, style, "", cx).mt(px(gap));
            // scm.css `hr { margin-bottom: 4px }` replaces hoverWidget.css's -4px: the next block's gap carries the 4px.
            if matches!(block, Block::Rule) {
                element = element.mb(px(0.));
            }
            column = column.child(element);
            above = Some(margin_of(block));
        }
        // scm.css: `.rendered-markdown:last-child p { margin-bottom: 2px }`.
        column.when(matches!(blocks.last(), Some(Block::Paragraph(_))), |column| column.pb(px(2.)))
    }

    fn markdown_block(&self, id: &str, block: &Block, style: MarkdownStyle, model_language: &str, cx: &mut Context<Self>) -> Div {
        match block {
            Block::Paragraph(inline) => div().line_height(px(style.line_height)).child(self.markdown_inline(id, inline, style, cx)),
            // hoverWidget.css: headings at line-height 1.1, the browser's h1-h6 sizes.
            Block::Heading(level, inline) => {
                let scale = [2., 1.5, 1.17, 1., 0.83, 0.67][(*level as usize).clamp(1, 6) - 1];
                let size = style.font_size * scale;
                div().text_size(px(size)).line_height(px(size * 1.1)).font_weight(FontWeight::BOLD).child(self.markdown_inline(id, inline, MarkdownStyle { font_size: size, line_height: size * 1.1, ..style }, cx))
            }
            Block::Code { language, text } => self.markdown_code(language, text, model_language, style),
            Block::List { start, items } => {
                let mut list = div().flex().flex_col().pl(px(20.));
                for (index, item) in items.iter().enumerate() {
                    let marker = match start {
                        Some(first) => format!("{}.", first + index as u64),
                        None => "\u{2022}".to_owned(),
                    };
                    let item = self.markdown_blocks(&format!("{id}-{index}"), item, style, model_language, cx).flex_1().min_w_0().gap(px(0.));
                    list = list.child(div().flex().child(div().absolute().ml(px(-20.)).w(px(16.)).flex().justify_end().child(marker)).child(item));
                }
                list
            }
            Block::Quote(blocks) => self.markdown_blocks(id, blocks, style, model_language, cx).pl(px(10.)).border_l(px(5.)),
            // hoverWidget.css `hr`: 1px at half the hover border's alpha across the padding; its 4px top margin
            // collapses into the block margin above, its -4px bottom one leaves 4px below.
            Block::Rule => {
                let mut color = self.color("editorHoverWidget.border");
                color.a *= 0.5;
                div().mb(px(-4.)).mx(px(-8.)).h(px(1.)).bg(color)
            }
        }
    }

    /// `tokenizeToString` of the code in the language its alias names, else the model's, in the editor's font
    /// (`applyFontInfo`).
    fn markdown_code(&self, language: &str, text: &str, model_language: &str, style: MarkdownStyle) -> Div {
        let language = match language {
            "" => model_language.to_owned(),
            alias => self.language_by_name(alias).unwrap_or_else(|| "plaintext".to_owned()),
        };
        let tokens = crate::syntax::Tokenization::new(self.languages.grammars.grammar(&language));
        let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        let font = style.code_font.unwrap_or(EditorFont { family: EDITOR_FONT, fallbacks: None, weight: gpui::FontWeight::NORMAL, size: EDITOR_FONT_SIZE, line_height: crate::editor::LINE_HEIGHT });
        let line_height = font.line_height;
        let mut code = div().flex().flex_col().font_family(font.family).font_weight(font.weight).text_size(px(font.size)).line_height(px(line_height));
        for index in 0..lines.len() {
            let separator = if index == 0 { "\n\n" } else { "\n" };
            let runs = tokens.token_styles(&self.theme, &lines, index, 4);
            let content = crate::editor::expand_tabs(&lines[index], 4);
            let line = StyledText::new(content.clone()).with_highlights(runs);
            let selection = style.selectable.then(|| self.selectable_text(MARKDOWN_TEXTS, line.layout(), content.clone().into(), separator));
            code = code.child(div().relative().min_h(px(line_height)).children(selection).child(line));
        }
        div().child(code)
    }

    /// `getLanguageIdByLanguageName`: an id or a language name, ignoring case.
    fn language_by_name(&self, alias: &str) -> Option<String> {
        let alias = alias.to_lowercase();
        if self.languages.is_registered(&alias) {
            return Some(alias);
        }
        self.languages.sorted_names().into_iter().find(|(name, _)| name.to_lowercase() == alias).map(|(_, id)| id.to_owned())
    }

    /// A paragraph's text with its `$(icon)`s (`supportThemeIcons`) drawn as 16px codicons and the text of each
    /// `<span>` with a background as one box (`markdown_box`); the rest goes word by word so the row wraps between words
    /// as the browser's inline flow does. A references paragraph sets its items 4px apart (scm.css
    /// `.history-item-hover-references > p`: `display: flex; flex-wrap: wrap; gap: 4px`).
    pub(super) fn markdown_inline(&self, id: &str, inline: &Inline, style: MarkdownStyle, cx: &mut Context<Self>) -> gpui::AnyElement {
        let boxes = html_boxes(inline);
        if inline.icons.is_empty() && boxes.is_empty() {
            return self.markdown_text(id, inline, style, false, cx).into_any_element();
        }
        let mut row = div().flex().flex_wrap().items_center().when(inline.labels, |row| row.gap(px(4.)));
        let mut start = 0;
        for (index, (range, html)) in boxes.into_iter().enumerate() {
            row = self.markdown_flow(row, id, inline, start..range.start, style, cx);
            let selector = format!("{id}-box-{index}");
            row = row.child(self.markdown_box(id, inline, range.clone(), html, style, cx).debug_selector(move || selector.clone()));
            start = range.end;
        }
        self.markdown_flow(row, id, inline, start..inline.text.len(), style, cx).into_any_element()
    }

    /// The text of `range` word by word, with the icons that sit in it (and those at the end of the paragraph when it
    /// ends there).
    fn markdown_flow(&self, mut row: Div, id: &str, inline: &Inline, range: Range<usize>, style: MarkdownStyle, cx: &mut Context<Self>) -> Div {
        let end = inline.text.len();
        let mut icons = inline.icons.iter().enumerate().filter(|(_, (at, _))| range.contains(at) || (*at == end && range.end == end)).peekable();
        let text = |workbench: &Self, range: Range<usize>, cx: &mut Context<Self>| {
            workbench.markdown_text(&format!("{id}-{}", range.start), &inline_slice(inline, range.clone()), style, range.start > 0, cx)
        };
        let mut start = range.start;
        for (index, char) in inline.text[range.clone()].char_indices().map(|(index, char)| (range.start + index, char)) {
            let icon_here = icons.peek().is_some_and(|(_, (at, _))| *at == index);
            if icon_here && index > start {
                row = row.child(text(self, start..index, cx));
                start = index;
            }
            while let Some((icon, _)) = icons.next_if(|(_, (at, _))| *at == index) {
                row = row.child(self.markdown_icon(id, inline, icon, 16., style.foreground, style, cx));
            }
            if char == ' ' {
                row = row.child(text(self, start..index + 1, cx));
                start = index + 1;
            }
        }
        if range.end > start {
            row = row.child(text(self, start..range.end, cx));
        }
        for (icon, _) in icons {
            row = row.child(self.markdown_icon(id, inline, icon, 16., style.foreground, style, cx));
        }
        row
    }

    /// The icon `inline.icons[index]` in `foreground`. In a link it is part of the `<a>`: it takes the link's color
    /// (hoverWidget.css `.codicon { color: inherit }`), opens the link on a click and shows its focus outline.
    fn markdown_icon(&self, id: &str, inline: &Inline, index: usize, size: f32, foreground: Rgba, style: MarkdownStyle, cx: &mut Context<Self>) -> AnyElement {
        let name = &inline.icons[index].1;
        // `icon_links` is in the order of `icons`.
        let link = inline.icon_links.binary_search_by_key(&index, |(icon, _)| *icon).ok().and_then(|at| {
            let span = &inline.icon_links[at].1;
            Some((span.link.clone()?, span.focused))
        });
        let Some((target, focused)) = link else { return self.icon(name, size, size, foreground).into_any_element() };
        let handler = style.action_handler;
        let open = move |workbench: &mut Workbench, middle: bool, window: &mut Window, cx: &mut Context<Self>| match handler {
            Some(open) => open(workbench, &target, window, cx),
            None => workbench.open_markdown_link_with(&target, middle, window, cx),
        };
        let open_aux = open.clone();
        self.icon(name, size, size, style.link_foreground)
            .id(gpui::SharedString::from(format!("{id}-icon-{index}")))
            .relative()
            .cursor_pointer()
            .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| open(workbench, false, window, cx)))
            // markdownRenderer.ts `clickCb`: `auxclick` opens it too, for the middle button alone.
            .on_aux_click(cx.listener(move |workbench, event: &ClickEvent, window, cx| {
                if event.is_middle_click() {
                    open_aux(workbench, true, window, cx);
                }
            }))
            .when(focused, |icon| icon.child(div().absolute().inset_0().border_1().border_color(self.color("focusBorder"))))
            .into_any_element()
    }

    /// A `<span>` with a background (scmHistory.ts' reference labels) as one box, as scm.css makes the labels flex
    /// items: the background with the span's border radius behind its text and icons, one line at most the row's width,
    /// the text after the last icon cut with an ellipsis (`max-width: 100%; overflow: hidden; text-overflow: ellipsis;
    /// white-space: nowrap`). Its icons take the span's color (hoverWidget.css `.codicon { color: inherit }`); in a
    /// references paragraph at scm.css' sizes, 12px `git-branch` and 14px `tag`, `target` and `cloud`.
    /// shortcut: the span's `title` (the full name of a cut label) shows no tooltip.
    fn markdown_box(&self, id: &str, inline: &Inline, range: Range<usize>, html: &HtmlStyle, style: MarkdownStyle, cx: &mut Context<Self>) -> Div {
        let resolve = |color: &Option<String>| color.as_deref().and_then(|color| self.css_value_color(color));
        let foreground = resolve(&html.color).unwrap_or(style.foreground);
        let icon_size = |icon: &str| match icon {
            "git-branch" if inline.labels => 12.,
            "tag" | "target" | "cloud" if inline.labels => 14.,
            _ => 16.,
        };
        let mut label = div()
            .flex()
            .items_center()
            .max_w_full()
            .min_w_0()
            .h(px(style.line_height))
            .overflow_hidden()
            .whitespace_nowrap()
            .rounded(px(html.border_radius.unwrap_or(0.)))
            .when_some(resolve(&html.background_color), |label, background| label.bg(background));
        let icons = inline.icons.iter().enumerate().filter(|(_, (at, _))| range.contains(at));
        let mut start = range.start;
        for (index, (at, icon)) in icons {
            if *at > start {
                label = label.child(div().flex_none().child(self.markdown_text(&format!("{id}-{start}"), &inline_slice(inline, start..*at), style, start > 0, cx)));
                start = *at;
            }
            let size = icon_size(icon);
            label = label.child(self.markdown_icon(id, inline, index, size, foreground, style, cx));
        }
        if range.end > start {
            let text = self.markdown_text(&format!("{id}-{start}"), &inline_slice(inline, start..range.end), style, start > 0, cx);
            label = label.child(div().min_w_0().overflow_hidden().text_ellipsis().child(text));
        }
        label
    }

    /// A paragraph's runs: bold, italic, strikethrough, the color of a `<span style>`, `code` in the editor font with the
    /// style's code colors, links in the style's link color that open on click, a focused one in a 1px `focusBorder`
    /// outline.
    /// `joined`: the text goes on in the row of the one before it.
    fn markdown_text(&self, id: &str, inline: &Inline, style: MarkdownStyle, joined: bool, cx: &mut Context<Self>) -> AnyElement {
        let link_color = style.link_foreground;
        let mut runs = Vec::new();
        let mut links = Vec::new();
        let mut offset = 0;
        let run = |len: usize, span: Option<&crate::markdown::Span>| {
            let mut font = gpui::font(UI_FONT);
            let mut run = TextRun { len, font: font.clone(), color: style.foreground.into(), background_color: None, underline: None, strikethrough: None };
            let Some(span) = span else { return run };
            // A kept `<span style="color:…">`; a value the browser cannot parse leaves the inherited color.
            if let Some(color) = span.html.color.as_deref().and_then(|color| self.css_value_color(color)) {
                run.color = color.into();
            }
            if span.code {
                font = gpui::font(EDITOR_FONT);
                if let Some(color) = style.code_foreground {
                    run.color = color.into();
                }
                run.background_color = style.code_background.map(Into::into);
            }
            if span.bold {
                font.weight = FontWeight::BOLD;
            }
            if span.italic {
                font.style = FontStyle::Italic;
            }
            if span.strike {
                run.strikethrough = Some(StrikethroughStyle { thickness: px(1.), color: None });
            }
            if span.link.is_some() {
                run.color = link_color.into();
            }
            run.font = font;
            run
        };
        for span in &inline.spans {
            if span.range.start > offset {
                runs.push(run(span.range.start - offset, None));
            }
            runs.push(run(span.range.len(), Some(span)));
            if let Some(link) = &span.link {
                links.push((span.range.clone(), link.clone()));
            }
            offset = span.range.end;
        }
        if inline.text.len() > offset {
            runs.push(run(inline.text.len() - offset, None));
        }
        let ranges: Vec<_> = links.iter().map(|(range, _)| range.clone()).collect();
        let targets: Vec<_> = links.into_iter().map(|(_, target)| target).collect();
        let text = StyledText::new(inline.text.clone()).with_runs(runs);
        let layout = text.layout().clone();
        let selection = style.selectable.then(|| self.selectable_text(MARKDOWN_TEXTS, &layout, inline.text.clone().into(), if joined { "" } else { "\n\n" }));
        let workbench = cx.entity().downgrade();
        let handler = style.action_handler;
        // markdownRenderer.ts opens a link on `auxclick` too: the button of the press decides how
        // (`getMarkdownLinkOpenOptions`), and InteractiveText answers every button, so the press records it in the
        // workbench's cell, which outlives the frame the press redraws.
        let pressed = (!targets.is_empty()).then(|| self.markdown_link_button.clone());
        let button = self.markdown_link_button.clone();
        let text = InteractiveText::new(id.to_owned(), text).on_click(ranges, move |index, window, cx| {
            let target = targets[index].clone();
            let middle = button.get() == MouseButton::Middle;
            let _ = workbench.update(cx, |workbench, cx| match handler {
                Some(open) => open(workbench, &target, window, cx),
                None => workbench.open_markdown_link_with(&target, middle, window, cx),
            });
        });
        let text = match pressed {
            Some(pressed) => div().on_any_mouse_down(move |event, _, _| pressed.set(event.button)).child(text).into_any_element(),
            None => text.into_any_element(),
        };
        let focused: Vec<_> = inline.spans.iter().filter(|span| span.focused).map(|span| span.range.clone()).collect();
        if focused.is_empty() && selection.is_none() {
            return text;
        }
        // `.monaco-hover a:focus`: the outline goes around each row the link wraps to, inside its box.
        let focus_border = self.color("focusBorder");
        let outline = (!focused.is_empty()).then(|| canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                for range in &focused {
                    for bounds in text_rows(&layout, range.clone()) {
                        window.paint_quad(gpui::outline(bounds, focus_border, BorderStyle::Solid));
                    }
                }
            },
        )
        .absolute()
        .inset_0());
        div().relative().children(selection).child(text).children(outline).into_any_element()
    }

    /// `blocks` with `userSelect: text` (testResultsOutput.ts `MarkdownTestMessagePeek`).
    pub(super) fn selectable_markdown_blocks(&mut self, id: &str, blocks: &[Block], style: MarkdownStyle, cx: &mut Context<Self>) -> Div {
        self.text_selection.begin(MARKDOWN_TEXTS);
        let root = self.markdown_blocks(id, blocks, MarkdownStyle { selectable: true, ..style }, "", cx);
        let selector = id.to_owned();
        let root = root.debug_selector(move || selector.clone()).on_mouse_down(MouseButton::Left, |_, window, cx| {
            // A press on text that cannot be focused takes the focus from the editor, so Copy copies the text.
            window.blur(cx);
        });
        self.text_selection_root(MARKDOWN_TEXTS, root, cx)
    }

    /// `openerService.open` of a rendered link: `command:` runs the command with the JSON arguments of its query,
    /// `file:` opens the file at the position of its fragment, anything else goes to the system.
    pub(super) fn open_markdown_link(&mut self, target: &str, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.open_markdown_link_with(target, false, window, cx);
    }

    /// `open_markdown_link` of a press with the `middle` button: markdownRenderer.ts `getMarkdownLinkOpenOptions`
    /// opens a file in the modal editor when `workbench.editor.openLinksInModalOnMiddleClick` is on, else Alt opens
    /// it to the side.
    pub(super) fn open_markdown_link_with(&mut self, target: &str, middle: bool, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if let Some(command) = target.strip_prefix("command:") {
            let (id, query) = command.split_once('?').unwrap_or((command, ""));
            let args = match crate::editor_history::percent_decode(query).and_then(|json| serde_json::from_str::<Value>(&json).ok()) {
                Some(Value::Array(args)) => args,
                Some(arg) => vec![arg],
                None => Vec::new(),
            };
            self.execute_command(id, args, window, cx);
            return;
        }
        let open_in_modal = middle && self.setting("workbench.editor.openLinksInModalOnMiddleClick") == true;
        let open_to_side = !open_in_modal && window.modifiers().alt;
        if open_in_modal || open_to_side {
            use super::opener::{ContributedOpeners, OpenOptions, Target};
            let options = OpenOptions { open_in_modal, open_to_side, contributed_openers: ContributedOpeners::Any, ..OpenOptions::default() };
            drop(self.open_link(Target::Text(target.to_owned()), options, window, cx));
            return;
        }
        // `Uri::parse` gives a target without a scheme (`#heading`) the `file` one.
        if target.starts_with("file:")
            && let Ok(uri) = config::uri::Uri::parse(target)
        {
            let (selection, uri) = super::opener::extract_selection(uri);
            let path = std::path::PathBuf::from(uri.fs_path());
            self.open_file(path.clone(), true, window, cx);
            // The open file can have another casing. A search or custom editor has no lines to select.
            let shown = self.editors.active().map(|editor| editor.document()).filter(|document| document.is_on_disk("file", &path)).map(|document| document.path.clone());
            if let (Some(selection), Some(shown)) = (selection, shown) {
                let number = |key: &str| selection[key].as_u64().unwrap_or(1) as usize;
                let range = crate::anything_quick_access::TextRange { start_line_number: number("startLineNumber"), start_column: number("startColumn"), end_line_number: number("endLineNumber"), end_column: number("endColumn") };
                self.select_range(&shown, range, cx);
            }
            return;
        }
        cx.open_url(target);
    }
}

/// The ranges of `inline` in a `<span>` with a background, one per span (`Span::html_box`), with the style of its first
/// text (whose radius is the innermost span's there: a span nested at the start of a label would lend it its own).
fn html_boxes(inline: &Inline) -> Vec<(Range<usize>, &HtmlStyle)> {
    let mut boxes: Vec<(usize, Range<usize>, &HtmlStyle)> = Vec::new();
    for span in inline.spans.iter().filter(|span| span.html_box > 0) {
        match boxes.last_mut().filter(|(number, ..)| *number == span.html_box) {
            Some((_, range, _)) => range.end = span.range.end,
            None => boxes.push((span.html_box, span.range.clone(), &span.html)),
        }
    }
    boxes.into_iter().map(|(_, range, html)| (range, html)).collect()
}

/// The text and spans of `inline` within `range`, shifted to start at 0.
fn inline_slice(inline: &Inline, range: Range<usize>) -> Inline {
    let mut spans = Vec::new();
    for span in &inline.spans {
        let start = span.range.start.max(range.start);
        let end = span.range.end.min(range.end);
        if start < end {
            spans.push(crate::markdown::Span { range: start - range.start..end - range.start, ..span.clone() });
        }
    }
    Inline { text: inline.text[range].to_owned(), spans, icons: Vec::new(), icon_links: Vec::new(), labels: inline.labels }
}
