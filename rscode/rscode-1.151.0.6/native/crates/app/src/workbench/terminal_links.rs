//! terminalContrib/links: Cmd+click (Ctrl+click off macOS; the `editor.multiCursorModifier` opposite) on a URL or a file path in the
//! terminal opens it, URLs through terminalUriLinkDetector.ts and paths with their line and column suffix through
//! terminalLocalLinkDetector.ts. Links are read from the whole wrapped line; the hovered link is underlined while
//! the modifier is down and shows terminalLinkManager.ts's hover ("Follow link (cmd + click)"). Links of
//! `window.registerTerminalLinkProvider` come first: `_registerStandardLinkProviders` registers them before the
//! builtin detectors, and xterm takes the first provider's link at the pointer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use ghostty_vt::{Column, Flags, Line};
use gpui::{Bounds, Context, Modifiers, Window, point, px, size};
use serde_json::{Value, json};

use super::Workbench;
use super::hover::{HoverContent, HoverOptions};
use super::terminal_view::grid;
use super::model_events::Cursor;
use crate::editor::Reveal;
use crate::editor::marker_decorations::validate;
use crate::editor::{Selection, VerticalReveal};
use crate::keybindings::{OS, Os, ctrl_cmd};
use crate::link_computer::compute_links;
use crate::terminal::link_parsing::detect_links;
use crate::workbench::editor_options::MULTI_CURSOR_MODIFIER;

/// The element id name of a terminal link's hover.
pub(super) const TERMINAL_LINK_HOVER: &str = "terminal-link";

/// What a click in the terminal opens.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum TerminalLink {
    Url(String),
    File { path: PathBuf, line: Option<u32>, column: Option<u32> },
    /// mainThreadTerminalService.ts `ExtensionTerminalLinkProvider`: activating calls `$activateLink`.
    Extension { instance: u32, id: u64, text: String, label: Option<String> },
}

/// terminalExternalLinkDetector.ts `maxLinkLength`: longer lines are not sent to the extensions.
const MAX_EXTENSION_LINE_LENGTH: usize = 2000;

/// `$startLinkProvider` and the links the host answered `$provideLinks` with.
#[derive(Default)]
pub(super) struct ExtensionLinks {
    pub started: bool,
    /// Per instance, the last line asked about; its links once the host answered.
    lines: HashMap<u32, (String, Option<Vec<ProvidedLink>>)>,
    /// The cell under the pointer, hovered again when an answer arrives.
    pointer: Option<(u32, i32, usize)>,
}

/// `ITerminalLinkDto`: `start` and `length` count UTF-16 code units of the line.
#[derive(Clone, Debug, PartialEq)]
struct ProvidedLink {
    id: u64,
    start: usize,
    length: usize,
    label: Option<String>,
}

/// The link under the pointer: its instance and the cells it covers (grid line, column).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct HoveredLink {
    pub id: u32,
    pub cells: Vec<(i32, usize)>,
    link: TerminalLink,
}

impl Workbench {
    /// `TerminalLinkManager` activation: opens the link under `row` and `column`; false when there is none.
    pub(super) fn open_terminal_link(&mut self, id: u32, row: i32, column: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(hovered) = self.terminal_link_at(id, row, column) else { return false };
        self.activate_terminal_link(hovered.link, window, cx);
        true
    }

    pub(super) fn activate_terminal_link(&mut self, link: TerminalLink, window: &mut Window, cx: &mut Context<Self>) {
        match link {
            TerminalLink::Url(url) => cx.open_url(&url),
            TerminalLink::File { path, line, column } => self.open_terminal_file_link(path, line, column, window, cx),
            TerminalLink::Extension { instance, id, .. } => self.host.send("ExtHostTerminalService", "$activateLink", vec![json!(instance), json!(id)]),
        }
    }

    /// The link at a viewport row and column.
    fn terminal_link_at(&self, id: u32, row: i32, column: usize) -> Option<HoveredLink> {
        let instance = self.terminal_view.instance(id)?;
        if !(0..instance.term.screen_lines() as i32).contains(&row) {
            return None;
        }
        let line = row - instance.term.display_offset() as i32;
        let mut link_line = TerminalLinkLine::from_terminal(&instance.term, line);
        let pointer = BufferCellPosition { x: column + 1, y: line + 1 };
        match self.terminal_view.extension_links.lines.get(&id) {
            // xterm waits for the extension provider before it takes a builtin link.
            Some((asked, None)) if *asked == link_line.text => return None,
            Some((asked, Some(links))) if *asked == link_line.text => {
                if let Some((link, range)) = provided_link_at(id, &mut link_line, links, pointer) {
                    return Some(HoveredLink { id, cells: link_line.cells_in_range(range), link });
                }
            }
            _ => {}
        }
        let cwd = instance.shell_integration.cwd().map(PathBuf::from).unwrap_or_else(|| instance.launch.cwd.clone());
        let home = std::env::home_dir();
        let (link, range) = link_at(&mut link_line, pointer, &cwd, home.as_deref())?;
        Some(HoveredLink { id, cells: link_line.cells_in_range(range), link })
    }

    /// `TerminalLink` hover: the link under the pointer, its hover after the delay; the underline follows the
    /// link modifier (`_isLinkActivationModifierDown`).
    pub(super) fn terminal_link_hover(&mut self, id: u32, row: i32, column: usize, modifiers: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_view.link_modifier = self.terminal_link_modifier(modifiers);
        self.terminal_view.extension_links.pointer = Some((id, row, column));
        self.ask_extension_links(id, row, window, cx);
        self.show_terminal_link_hover(id, row, column, window, cx);
    }

    /// terminalExternalLinkDetector.ts `detect`: the wrapped line under `row` goes to `$provideLinks` once; the
    /// answer hovers the pointer's cell again.
    fn ask_extension_links(&mut self, id: u32, row: i32, window: &mut Window, cx: &mut Context<Self>) {
        if !self.terminal_view.extension_links.started {
            return;
        }
        let Some(instance) = self.terminal_view.instance(id) else { return };
        if !(0..instance.term.screen_lines() as i32).contains(&row) {
            return;
        }
        let line_text = TerminalLinkLine::from_terminal(&instance.term, row - instance.term.display_offset() as i32).text;
        if line_text.is_empty() || line_text.encode_utf16().count() > MAX_EXTENSION_LINE_LENGTH {
            return;
        }
        let lines = &mut self.terminal_view.extension_links.lines;
        if lines.get(&id).is_some_and(|(asked, _)| *asked == line_text) {
            return;
        }
        let answer = self.host.call("ExtHostTerminalService", "$provideLinks", vec![json!(id), json!(line_text)]);
        lines.insert(id, (line_text.clone(), None));
        cx.spawn_in(window, async move |workbench, cx| {
            let links = match answer.await {
                Ok(Ok(Value::Array(links))) => links.iter().filter_map(provided_link).collect(),
                _ => Vec::new(),
            };
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                let extension_links = &mut workbench.terminal_view.extension_links;
                let Some(entry) = extension_links.lines.get_mut(&id).filter(|(asked, _)| *asked == line_text) else { return };
                entry.1 = Some(links);
                if let Some((id, row, column)) = extension_links.pointer {
                    workbench.terminal_view.hovered_link = None;
                    workbench.show_terminal_link_hover(id, row, column, window, cx);
                }
            });
        })
        .detach();
    }

    fn show_terminal_link_hover(&mut self, id: u32, row: i32, column: usize, window: &mut Window, cx: &mut Context<Self>) {
        let hovered = self.terminal_link_at(id, row, column);
        if hovered.as_ref().map(|link| (&link.cells, link.id)) == self.terminal_view.hovered_link.as_ref().map(|link| (&link.cells, link.id)) {
            return;
        }
        self.terminal_view.hovered_link = hovered.clone();
        cx.notify();
        let Some(hovered) = hovered else {
            self.leave_hover_target(cx);
            return;
        };
        let (Some(pane), Some(metrics)) = (self.terminal_view.pane_bounds.get(&id).copied(), self.terminal_view.metrics.clone()) else { return };
        let (first, last) = (hovered.cells[0], *hovered.cells.last().expect("a link covers a cell"));
        let Some(instance) = self.terminal_view.instance(id) else { return };
        let origin = grid::grid_origin(pane, instance);
        let offset = instance.term.display_offset() as i32;
        let cell = |(line, column): (i32, usize)| point(origin.x + px(column as f32 * metrics.cell_width), origin.y + px((line + offset) as f32 * metrics.cell_height));
        let top_left = cell(if first.0 == last.0 { first } else { (first.0, 0) });
        let bottom_right = cell((last.0, last.1 + 1)) + point(px(0.), px(metrics.cell_height));
        let bounds = Bounds { origin: top_left, size: size(bottom_right.x - top_left.x, bottom_right.y - top_left.y) };
        let markdown = self.terminal_link_hover_text(&hovered);
        // Trusted as upstream: the hover's link handler activates `link_in_hover` and never opens the href.
        self.terminal_view.link_in_hover = Some(hovered.link);
        self.show_managed_hover((TERMINAL_LINK_HOVER, hovered.cells[0].0 as usize * 10_000 + hovered.cells[0].1), HoverContent::Markdown(serde_json::json!({ "value": markdown, "isTrusted": true })), HoverOptions::element(), bounds, window, cx);
    }

    /// `modifierDownCallback` and `modifierUpCallback`: the hovered link's underline follows the modifier.
    pub(super) fn terminal_link_modifiers_changed(&mut self, modifiers: Modifiers, cx: &mut Context<Self>) {
        let down = self.terminal_link_modifier(modifiers);
        if down != self.terminal_view.link_modifier {
            self.terminal_view.link_modifier = down;
            if self.terminal_view.hovered_link.is_some() {
                cx.notify();
            }
        }
    }

    pub(super) fn terminal_link_modifier(&self, modifiers: Modifiers) -> bool {
        // `editor.multiCursorModifier` alt (the default) makes Cmd the link modifier, Ctrl off macOS.
        if self.setting(MULTI_CURSOR_MODIFIER.key) == "ctrlCmd" { modifiers.alt } else { ctrl_cmd(OS, modifiers) }
    }

    /// `_getLinkHoverString`: "[Follow link](target) (cmd + click)", the click label after the modifier.
    fn terminal_link_hover_text(&self, hovered: &HoveredLink) -> String {
        let click = match (self.setting(MULTI_CURSOR_MODIFIER.key) == "ctrlCmd", OS == Os::Macintosh) {
            (true, true) => crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/links/browser/terminalLinkManager#terminalLinkHandler.followLinkAlt.mac"), "option + click"),
            (true, false) => crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/links/browser/terminalLinkManager#terminalLinkHandler.followLinkAlt"), "alt + click"),
            (false, true) => crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/links/browser/terminalLinkManager#terminalLinkHandler.followLinkCmd"), "cmd + click"),
            (false, false) => crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/links/browser/terminalLinkManager#terminalLinkHandler.followLinkCtrl"), "ctrl + click"),
        };
        // The hover's markdown only links schemes, so a path links through its file URI. Terminal output is
        // untrusted: characters that could end the link and start another are percent-encoded.
        let (target, label) = match &hovered.link {
            TerminalLink::Url(url) => (url.clone(), None),
            TerminalLink::File { path, .. } => (crate::editor_history::file_uri_string(path), None),
            TerminalLink::Extension { text, label, .. } => {
                let target = if text.chars().any(char::is_whitespace) { crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/links/browser/terminalLinkManager#followLinkUrl"), "Link").into_owned() } else { text.clone() };
                (target, label.as_deref().map(escape_markdown))
            }
        };
        let mut encoded = String::new();
        for character in target.chars() {
            match character {
                c if c.is_whitespace() || c.is_control() || "()[]<>\"'\\".contains(c) => {
                    let mut buffer = [0; 4];
                    for byte in c.encode_utf8(&mut buffer).bytes() {
                        encoded.push_str(&format!("%{byte:02X}"));
                    }
                }
                c => encoded.push(c),
            }
        }
        let label = label.unwrap_or_else(|| crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/links/browser/terminalLinkManager#followLink"), "Follow link").into_owned());
        format!("[{label}]({encoded}) ({click})")
    }

    /// The cells of the hovered link to underline in pane `id`, while the modifier is down.
    pub(super) fn terminal_link_underline(&self, id: u32) -> Option<&[(i32, usize)]> {
        self.terminal_view.hovered_link.as_ref().filter(|link| link.id == id && self.terminal_view.link_modifier).map(|link| link.cells.as_slice())
    }

    fn open_terminal_file_link(&mut self, path: PathBuf, line: Option<u32>, column: Option<u32>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_file(path, true, window, cx);
        let Some(line) = line else { return };
        let viewport = self.editors.viewport;
        let Some(editor) = self.editors.active_mut() else { return };
        let position = validate(&editor.document().lines, line as usize, column.unwrap_or(1) as usize);
        editor.set_selections(vec![Selection::caret(position)]);
        editor.reveal_range(position, position, VerticalReveal::CenterIfOutsideViewport, viewport);
        self.cursor_position_changed(Cursor { moved: true, source: "code.jump", reveal: Reveal::Nothing }, cx);
        self.editor_scrolled(cx);
    }
}

/// `IBufferCellPosition`: 1-based column (`x`) and line (`y`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BufferCellPosition {
    x: usize,
    y: i32,
}

/// `IBufferRange`: inclusive 1-based start and end buffer cell positions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BufferRange {
    start: BufferCellPosition,
    end: BufferCellPosition,
}

impl BufferRange {
    fn contains(&self, position: BufferCellPosition) -> bool {
        if position.y < self.start.y || position.y > self.end.y {
            return false;
        }
        if position.y == self.start.y && position.x < self.start.x {
            return false;
        }
        if position.y == self.end.y && position.x > self.end.x {
            return false;
        }
        true
    }
}

/// `IRange`: 1-based line and UTF-16 column range (`end_column` exclusive).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinkRange {
    start_line_number: i32,
    start_column: usize,
    end_line_number: i32,
    end_column: usize,
}

/// `terminalLinkHelpers.ts` `TerminalLinkLine`: the text searched by one detector request and its mapping from UTF-16
/// offsets to visible buffer cells.
struct TerminalLinkLine {
    lines: Vec<ghostty_vt::Row>,
    cols: usize,
    start_line: i32,
    text: String,
    utf16_len: usize,
    row_ends: Vec<usize>,
    row: Option<usize>,
    x: usize,
    column: usize,
}

impl TerminalLinkLine {
    fn new(lines: Vec<ghostty_vt::Row>, cols: usize, start_line: i32) -> Self {
        let mut text = String::new();
        let mut utf16_len = 0;
        let mut row_ends = Vec::new();
        let max_rows = lines.len().min(2048.max(cols * 2) + 1);
        for (row, line) in lines.iter().take(max_rows).enumerate() {
            let start = text.len();
            append_visible_line_text(&mut text, line, cols);
            utf16_len += text[start..].encode_utf16().count();
            if row + 1 < max_rows {
                row_ends.push(utf16_len);
            }
        }
        Self { lines, cols, start_line, text, utf16_len, row_ends, row: None, x: 0, column: 1 }
    }

    fn from_terminal(term: &ghostty_vt::Term, row: i32) -> Self {
        let cols = term.columns();
        let top = -(term.history_size() as i32);
        let bottom = term.screen_lines() as i32 - 1;
        let mut first = row;
        while first > top && term.wraps(Line(first - 1)) {
            first -= 1;
        }
        let mut last = row;
        while last < bottom && term.wraps(Line(last)) {
            last += 1;
        }
        let lines = (first..=last).map(|line| term.row(Line(line))).collect();
        Self::new(lines, cols, first)
    }

    fn get_buffer_range(&mut self, range: LinkRange) -> BufferRange {
        BufferRange {
            start: self.get_position(range.start_column, range.start_line_number, false),
            end: self.get_position(range.end_column.saturating_sub(1), range.end_line_number, true),
        }
    }

    fn get_position(&mut self, column: usize, line_number: i32, is_end: bool) -> BufferCellPosition {
        let row = self.row_ends.partition_point(|&end| end < column);
        // Ordered links can resume at the previous cell; overlaps and out-of-order links can rewind.
        if self.row != Some(row) || column < self.column {
            self.row = Some(row);
            self.x = 0;
            self.column = if row > 0 { self.row_ends[row - 1] } else { 0 } + 1;
        }
        let y = self.start_line + line_number + row as i32;
        if let Some(line) = self.lines.get(row) {
            let limit = self.cols.min(line.len());
            while column >= self.column && self.x < limit {
                let cell = &line[Column(self.x)];
                if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    self.x += 1;
                    continue;
                }
                let length = cell.c.len_utf16() + cell.zerowidth.iter().map(|ch| ch.len_utf16()).sum::<usize>();
                let width = if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
                if column < self.column + length {
                    let x = if is_end { (self.x + width).min(self.cols) } else { self.x + 1 };
                    return BufferCellPosition { x, y };
                }
                self.column += length;
                self.x += width;
            }
        }

        // Preserve the unadjusted remainder if the buffer no longer contains the requested cells.
        let offset = self.x + column.saturating_sub(self.column);
        let cols = self.cols.max(1);
        BufferCellPosition { x: offset % cols + 1, y: y + (offset / cols) as i32 }
    }

    /// The screen cells covered by `range`, including wide-character tail cells and skipping leading wrap spacers.
    fn cells_in_range(&self, range: BufferRange) -> Vec<(i32, usize)> {
        let mut cells = Vec::new();
        for y in range.start.y..=range.end.y {
            let grid_line = y - 1;
            let row_index = usize::try_from(grid_line - self.start_line).ok();
            let col_start = if y == range.start.y { range.start.x.saturating_sub(1) } else { 0 };
            let col_end = if y == range.end.y { range.end.x } else { self.cols }.min(self.cols);
            for col in col_start..col_end {
                if row_index.and_then(|index| self.lines.get(index)).is_some_and(|line| col < line.len() && line[Column(col)].flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)) {
                    continue;
                }
                cells.push((grid_line, col));
            }
        }
        cells
    }
}

/// `terminalLinkHelpers.ts` `getVisibleLineText`: the line's visible cells up to `cols`, skipping wide-character
/// spacers and trimming blank cells past the text on unwrapped rows.
fn append_visible_line_text(text: &mut String, line: &ghostty_vt::Row, cols: usize) {
    let limit = line.len().min(cols);
    let wraps = limit > 0 && line[Column(limit - 1)].flags.contains(Flags::WRAPLINE);
    let start = text.len();
    for column in 0..limit {
        let cell = &line[Column(column)];
        if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        text.push(cell.c);
        for &combining in &cell.zerowidth {
            text.push(combining);
        }
    }
    if !wraps {
        let trimmed = start + text[start..].trim_end_matches(' ').len();
        text.truncate(trimmed);
    }
}

/// Converts a 0-based char range in `text` to a 1-based UTF-16 `LinkRange`.
fn char_range_to_utf16(text: &str, range: std::ops::Range<usize>) -> LinkRange {
    let mut utf16 = 0;
    let mut start_utf16 = None;
    let mut end_utf16 = None;
    for (index, ch) in text.chars().enumerate() {
        if index == range.start {
            start_utf16 = Some(utf16);
        }
        if index == range.end {
            end_utf16 = Some(utf16);
            break;
        }
        utf16 += ch.len_utf16();
    }
    let start = start_utf16.unwrap_or(utf16);
    let end = end_utf16.unwrap_or(utf16);
    LinkRange { start_line_number: 1, start_column: start + 1, end_line_number: 1, end_column: end + 1 }
}

/// Extracts the substring of `text` for a 0-based UTF-16 code-unit range.
fn utf16_slice(text: &str, start: usize, length: usize) -> String {
    let end = start + length;
    let mut offset = 0;
    let mut result = String::new();
    for ch in text.chars() {
        let next = offset + ch.len_utf16();
        if next > start && offset < end {
            result.push(ch);
        }
        offset = next;
        if offset >= end {
            break;
        }
    }
    result
}

/// One `ITerminalLinkDto` of the `$provideLinks` answer.
fn provided_link(dto: &Value) -> Option<ProvidedLink> {
    Some(ProvidedLink { id: dto["id"].as_u64()?, start: dto["startIndex"].as_u64()? as usize, length: dto["length"].as_u64()? as usize, label: dto["label"].as_str().map(str::to_owned) })
}

/// The first provided link covering `pointer`, and its buffer range.
fn provided_link_at(instance: u32, link_line: &mut TerminalLinkLine, links: &[ProvidedLink], pointer: BufferCellPosition) -> Option<(TerminalLink, BufferRange)> {
    for link in links {
        if link.length == 0 || link.length > link_line.utf16_len.saturating_sub(link.start) {
            continue;
        }
        let buffer_range = link_line.get_buffer_range(LinkRange {
            start_line_number: 1,
            start_column: link.start + 1,
            end_line_number: 1,
            end_column: link.start + link.length + 1,
        });
        if buffer_range.contains(pointer) {
            let text = utf16_slice(&link_line.text, link.start, link.length);
            return Some((TerminalLink::Extension { instance, id: link.id, text, label: link.label.clone() }, buffer_range));
        }
    }
    None
}

/// `MarkdownString.appendText`: the label shows as plain text.
fn escape_markdown(text: &str) -> String {
    let mut escaped = String::new();
    for character in text.chars() {
        if "\\`*_{}[]()#+-!~".contains(character) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// The link covering `pointer` and its buffer range: a URL first (the URI detector runs before the local one), then
/// an existing file path resolved against the terminal's cwd and `~`.
fn link_at(link_line: &mut TerminalLinkLine, pointer: BufferCellPosition, cwd: &Path, home: Option<&Path>) -> Option<(TerminalLink, BufferRange)> {
    for link in compute_links(&[link_line.text.as_str()]) {
        let range = link.start_column - 1..link.end_column - 1;
        let buffer_range = link_line.get_buffer_range(char_range_to_utf16(&link_line.text, range));
        if buffer_range.contains(pointer) {
            return Some((TerminalLink::Url(link.url), buffer_range));
        }
    }
    for parsed in detect_links(&link_line.text) {
        let start = parsed.prefix.as_ref().map_or(parsed.path.index, |prefix| prefix.index);
        let end = parsed.suffix.as_ref().map_or(parsed.path.index + parsed.path.text.chars().count(), |suffix| suffix.suffix.index + suffix.suffix.text.chars().count());
        let buffer_range = link_line.get_buffer_range(char_range_to_utf16(&link_line.text, start..end));
        if !buffer_range.contains(pointer) {
            continue;
        }
        let raw = parsed.path.text.as_str();
        let path = match (raw.strip_prefix("~/"), home) {
            (Some(rest), Some(home)) => home.join(rest),
            _ => cwd.join(raw),
        };
        if !files::unc::is_unc_access_allowed(&path) || !path.is_file() {
            return None;
        }
        let (line, column) = parsed.suffix.map_or((None, None), |suffix| (suffix.row, suffix.col));
        return Some((TerminalLink::File { path, line, column }, buffer_range));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_colors() -> crate::terminal::colors::TerminalColors {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        crate::terminal::colors::TerminalColors::new(&crate::theme::load_theme(&[themes], "Dark Modern").unwrap())
    }

    fn link_line_for(text: &str, cols: u16) -> TerminalLinkLine {
        let mut term = ghostty_vt::Term::new(cols, 10, ghostty_vt::Config::default());
        term.advance(text.as_bytes());
        let last = term.cursor().point.line.0;
        let lines = (0..=last).map(|row| term.row(Line(row))).collect();
        TerminalLinkLine::new(lines, cols as usize, 0)
    }

    fn range(start_column: usize, end_column: usize) -> LinkRange {
        LinkRange { start_line_number: 1, start_column, end_line_number: 1, end_column }
    }

    fn buf_range(start: (usize, i32), end: (usize, i32)) -> BufferRange {
        BufferRange { start: BufferCellPosition { x: start.0, y: start.1 }, end: BufferCellPosition { x: end.0, y: end.1 } }
    }

    #[test]
    fn urls_and_existing_files_with_suffixes() {
        let dir = std::env::temp_dir().join(format!("terminal-links-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        let text = "see https://example.com/a and src/main.rs:12:5 or missing.rs:3";
        let mut line = link_line_for(text, 80);
        assert_eq!(link_at(&mut line, BufferCellPosition { x: 7, y: 1 }, &dir, None), Some((TerminalLink::Url("https://example.com/a".into()), buf_range((5, 1), (25, 1)))));
        assert_eq!(link_at(&mut line, BufferCellPosition { x: 33, y: 1 }, &dir, None), Some((TerminalLink::File { path: dir.join("src/main.rs"), line: Some(12), column: Some(5) }, buf_range((31, 1), (46, 1)))));
        assert_eq!(link_at(&mut line, BufferCellPosition { x: 53, y: 1 }, &dir, None), None);
        assert_eq!(link_at(&mut line, BufferCellPosition { x: 1, y: 1 }, &dir, None), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `//var/...` is `/var/...` on macOS and Linux, and a path on UNC host `var` to the check.
    #[cfg(unix)]
    #[test]
    fn a_file_on_a_refused_unc_host_is_not_probed() {
        let dir = std::env::temp_dir().join(format!("terminal-links-unc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rs"), "fn main() {}\n").unwrap();
        let text = format!("/{}", dir.join("main.rs").display());
        let host = dir.components().nth(1).unwrap().as_os_str().to_str().unwrap().to_owned();
        let mut line = link_line_for(&text, 200);
        files::unc::restrict_unc_access_on_this_thread(Some(&[]));
        assert_eq!(link_at(&mut line, BufferCellPosition { x: 4, y: 1 }, Path::new("/"), None), None);
        files::unc::restrict_unc_access_on_this_thread(Some(&[&host]));
        assert!(link_at(&mut line, BufferCellPosition { x: 4, y: 1 }, Path::new("/"), None).is_some());
        files::unc::restrict_unc_access_on_this_thread(None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_link_wrapped_over_two_rows_is_found_from_either_row() {
        let colors = test_colors();
        let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
        let (mut instance, _) = crate::terminal::TerminalInstance::new(1, launch, 20, 4, ghostty_vt::Config::default());
        instance.process(b"go https://example.com/abc/def ok", &colors);
        let mut line = TerminalLinkLine::from_terminal(&instance.term, 1);
        assert_eq!(line.text, "go https://example.com/abc/def ok");
        let (link, buffer_range) = link_at(&mut line, BufferCellPosition { x: 3, y: 2 }, Path::new("/"), None).unwrap();
        assert_eq!(link, TerminalLink::Url("https://example.com/abc/def".into()));
        assert_eq!(buffer_range, buf_range((4, 1), (10, 2)));
        let cells = line.cells_in_range(buffer_range);
        assert_eq!((cells[0], *cells.last().unwrap()), ((0, 3), (1, 9)));
    }

    /// terminalLinkHelpers.test.ts: wrapped Unicode 11 emoji includes both cells.
    #[test]
    fn wrapped_unicode_11_emoji_includes_both_cells() {
        let mut line = link_line_for("abcd🙂x", 5);
        assert_eq!(line.text, "abcd🙂x");
        assert_eq!(line.get_buffer_range(range(5, 7)), buf_range((1, 2), (2, 2)));
    }

    /// terminalLinkHelpers.test.ts: wide character clipped at the right edge in the alternate buffer clamps to `cols`.
    #[test]
    fn clipped_wide_character_in_alternate_buffer_stops_at_visible_edge() {
        let mut term = ghostty_vt::Term::new(7, 4, ghostty_vt::Config::default());
        term.advance("\x1b[?1049habcd文Z".as_bytes());
        term.resize(5, 4);
        let mut line = TerminalLinkLine::new(vec![term.row(Line(0))], term.columns(), 0);
        // If the backend cleared the clipped wide cell on resize, also check an explicitly truncated row with a
        // wide cell at column 4 of 5.
        if line.text == "abcd文" {
            assert_eq!(line.get_buffer_range(range(5, 6)), buf_range((5, 1), (5, 1)));
        } else {
            let mut full = ghostty_vt::Term::new(7, 4, ghostty_vt::Config::default());
            full.advance("\x1b[?1049habcd文Z".as_bytes());
            let mut clipped = TerminalLinkLine::new(vec![full.row(Line(0))], 5, 0);
            assert_eq!(clipped.text, "abcd文");
            assert_eq!(clipped.get_buffer_range(range(5, 6)), buf_range((5, 1), (5, 1)));
        }
    }

    #[test]
    fn extension_ranges_must_fit_the_visible_utf16_text() {
        let mut line = link_line_for("abc", 10);
        let pointer = BufferCellPosition { x: 1, y: 1 };
        for (start, length) in [(0, 4), (0, usize::MAX), (usize::MAX, 1)] {
            let links = [ProvidedLink { id: 1, start, length, label: None }];
            assert!(provided_link_at(1, &mut line, &links, pointer).is_none());
        }
    }

    /// terminalLinkHelpers.test.ts: overlapping and out-of-order ranges reuse the wrapped row boundaries.
    #[test]
    fn overlapping_and_out_of_order_wrapped_ranges() {
        let mut line = link_line_for("abcd文xyz", 5);
        let ranges: Vec<BufferRange> = [(7, 9), (6, 8), (4, 6)].into_iter().map(|(s, e)| line.get_buffer_range(range(s, e))).collect();
        assert_eq!(ranges, vec![buf_range((4, 2), (5, 2)), buf_range((3, 2), (4, 2)), buf_range((4, 1), (2, 2))]);
    }

    /// terminalLinkHelpers.test.ts: ASCII, wide, combining and multi-row ranges.
    #[test]
    fn terminal_link_helpers_cases() {
        // ascii
        let mut line = link_line_for("AA http://t.com/f/", 11);
        assert_eq!(line.get_buffer_range(range(4, 19)), buf_range((4, 1), (7, 2)));

        // wide before link
        let mut line = link_line_for("A文 http://t.com/f/", 11);
        assert_eq!(line.get_buffer_range(range(4, 19)), buf_range((5, 1), (8, 2)));

        // multi-character emoji (ghostty_vt uses Unicode 11 width 2 for 🙂, matching VS Code's Unicode11Addon)
        let mut line = link_line_for("A🙂 http://", 11);
        assert_eq!(line.get_buffer_range(range(1, 4)), buf_range((1, 1), (3, 1)));

        // combining characters before link
        let mut line = link_line_for("Ae\u{0301} http://t.com/f/", 11);
        assert_eq!(line.get_buffer_range(range(5, 20)), buf_range((4, 1), (7, 2)));

        // wide inside link
        let mut line = link_line_for("AA http://t.com/文/", 11);
        assert_eq!(line.get_buffer_range(range(4, 19)), buf_range((4, 1), (8, 2)));

        // wide before and inside link
        let mut line = link_line_for("A文 http://t.com/文/", 11);
        assert_eq!(line.get_buffer_range(range(4, 19)), buf_range((5, 1), (9, 2)));

        // emoji before and wide inside link (🙂 has width 2 in Unicode 11)
        let mut line = link_line_for("A🙂 http://t.com/文/", 11);
        assert_eq!(line.get_buffer_range(range(5, 20)), buf_range((5, 1), (9, 2)));

        // ascii, link starts on wrapped row
        let mut line = link_line_for("AAAAAAAAAAAAA http://t.com/f/", 11);
        assert_eq!(line.get_buffer_range(range(15, 30)), buf_range((4, 2), (7, 3)));

        // wide before link, link starts on wrapped row
        let mut line = link_line_for("AAAAAAAAAAAA文 http://t.com/f/", 11);
        assert_eq!(line.get_buffer_range(range(15, 30)), buf_range((5, 2), (8, 3)));

        // regression #147619
        let mut line = link_line_for("获取模板 25235168 的预览图失败", 30);
        assert_eq!(line.get_buffer_range(range(1, 5)), buf_range((1, 1), (8, 1)));
        assert_eq!(line.get_buffer_range(range(6, 14)), buf_range((10, 1), (17, 1)));
        assert_eq!(line.get_buffer_range(range(15, 21)), buf_range((19, 1), (30, 1)));

        // wide inside link, starts on wrapped row
        let mut line = link_line_for("AAAAAAAAAAAAA http://t.com/文/", 11);
        assert_eq!(line.get_buffer_range(range(15, 30)), buf_range((4, 2), (8, 3)));

        // wide before and inside link #2
        let mut line = link_line_for("AAAAAAAAAAAA文 http://t.com/文/", 11);
        assert_eq!(line.get_buffer_range(range(15, 30)), buf_range((5, 2), (9, 3)));

        // several wide before link
        let mut line = link_line_for("A文文AAAAAAAA文文 http://t.com/f/", 11);
        assert_eq!(line.get_buffer_range(range(15, 30)), buf_range((8, 2), (11, 3)));

        // several wide before and inside link
        let mut line = link_line_for("A文文AAAAAAAA文文 http://t.com/文文/", 11);
        assert_eq!(line.get_buffer_range(range(15, 31)), buf_range((8, 2), (3, 4)));
    }

    /// terminalLocalLinkDetector.test.ts: wrapped wide characters in a file path stay clickable through the last char.
    #[test]
    fn wrapped_wide_character_file_path_is_clickable_through_last_character() {
        let dir = std::env::temp_dir().join(format!("terminal-links-wide-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("文文文文")).unwrap();
        let file = dir.join("文文文文").join("𬹼文文文.txt");
        std::fs::write(&file, "ok\n").unwrap();
        let rel = "./文文文文/𬹼文文文.txt";
        let mut line = link_line_for(&format!("目录目录目录 {rel} (more)"), 8);
        assert_eq!(line.text, format!("目录目录目录 {rel} (more)"));
        // Leading wrap spacers on rows 1 and 3 must not split the path; clicking the final 't' at (6, 5) finds the file.
        let (link, buffer_range) = link_at(&mut line, BufferCellPosition { x: 6, y: 5 }, &dir, None).unwrap();
        assert_eq!(link, TerminalLink::File { path: dir.join(rel), line: None, column: None });
        assert_eq!(buffer_range, buf_range((6, 2), (6, 5)));
        // A wide character at the end of a link is clickable on its second cell and underlines both cells.
        let file_wide = dir.join("文文文文").join("文");
        std::fs::write(&file_wide, "ok\n").unwrap();
        let mut wide_end = link_line_for("目录 ./文文文文/文 end", 80);
        let (link, wide_range) = link_at(&mut wide_end, BufferCellPosition { x: 18, y: 1 }, &dir, None).unwrap();
        assert_eq!(link, TerminalLink::File { path: dir.join("./文文文文/文"), line: None, column: None });
        assert_eq!(wide_range, buf_range((6, 1), (18, 1)));
        assert_eq!(*wide_end.cells_in_range(wide_range).last().unwrap(), (0, 17));

        // Also match upstream's exact absolute path coordinates: `目录目录目录 /文文文文/𬹼文文文.txt (more)` -> [[6, 2], [4, 5]].
        let mut abs_line = link_line_for("目录目录目录 /文文文文/𬹼文文文.txt (more)", 8);
        let parsed = detect_links(&abs_line.text);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].path.text, "/文文文文/𬹼文文文.txt");
        let start = parsed[0].path.index;
        let end = start + parsed[0].path.text.chars().count();
        assert_eq!(abs_line.get_buffer_range(char_range_to_utf16(&abs_line.text, start..end)), buf_range((6, 2), (4, 5)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// terminalUriLinkDetector.test.ts: URLs preceded by wide characters have exact end columns.
    #[test]
    fn urls_after_wide_characters_have_exact_ranges() {
        let mut line = link_line_for("請參閱 http://go.microsoft.com/fwlink/?LinkId=761051。", 80);
        let (link, buffer_range) = link_at(&mut line, BufferCellPosition { x: 8, y: 1 }, Path::new("/"), None).unwrap();
        assert_eq!(link, TerminalLink::Url("http://go.microsoft.com/fwlink/?LinkId=761051".into()));
        assert_eq!(buffer_range, buf_range((8, 1), (52, 1)));

        let mut line = link_line_for("（請參閱 http://go.microsoft.com/fwlink/?LinkId=761051）", 80);
        let (link, buffer_range) = link_at(&mut line, BufferCellPosition { x: 10, y: 1 }, Path::new("/"), None).unwrap();
        assert_eq!(link, TerminalLink::Url("http://go.microsoft.com/fwlink/?LinkId=761051".into()));
        assert_eq!(buffer_range, buf_range((10, 1), (54, 1)));
    }

    /// window.test.ts `registerTerminalLinkProvider`: the hovered line goes to the host, the link it answers covers
    /// its UTF-16 range and a click activates it.
    #[gpui::test]
    fn extension_link_providers_answer_the_hovered_line(cx: &mut gpui::TestAppContext) {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let (sender, messages) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx));
        let id = workbench.update_in(cx, |workbench, window, cx| {
            let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
            let id = workbench.add_terminal(launch, None, window, cx);
            // The hover anchors on the painted pane.
            workbench.terminal_view.pane_bounds.insert(id, Bounds::new(point(px(0.), px(0.)), size(px(400.), px(200.))));
            let (bold_weight, normal_weight) = (gpui::FontWeight::BOLD, gpui::FontWeight::NORMAL);
            workbench.terminal_view.metrics = Some(grid::CellMetrics { family: "Menlo".into(), fallbacks: None, font_size: 12., bold_weight, normal_weight, line_height: 1., letter_spacing: 0., cell_width: 7., dom_cell_width: 7.2, cell_height: 16., descent: 3.3, scale: 2. });
            workbench.terminal_data(id, "go \u{1F980} run:task now".as_bytes(), window, cx);
            let start = exthost::session::ForwardedRequest { req: 1, proxy: "MainThreadTerminalService", method: "$startLinkProvider".into(), args: Vec::new() };
            drop(workbench.handle_terminal_request(start, window, cx));
            id
        });
        cx.run_until_parked();
        let _ = messages.try_iter().count();
        workbench.update_in(cx, |workbench, window, cx| workbench.terminal_link_hover(id, 0, 7, Modifiers::default(), window, cx));
        let asked = messages.try_iter().find(|message| message.method == "$provideLinks").expect("asked the host");
        assert_eq!(asked.args, [json!(id), json!("go \u{1F980} run:task now")]);
        // The crab is two UTF-16 code units: "run:task" starts at 6.
        let _ = asked.reply.expect("a call").send(Ok(json!([{ "id": 3, "startIndex": 6, "length": 8, "label": "Run task" }])));
        cx.run_until_parked();
        let hovered = workbench.read_with(cx, |workbench, _| workbench.terminal_view.hovered_link.clone()).expect("the extension link");
        assert_eq!(hovered.link, TerminalLink::Extension { instance: id, id: 3, text: "run:task".into(), label: Some("Run task".into()) });
        assert_eq!((hovered.cells[0], *hovered.cells.last().unwrap()), ((0, 6), (0, 13)));
        // terminalLinkManager.ts `_showHover`: the hover's link activates the link, its href is never opened.
        workbench.update_in(cx, |workbench, window, cx| workbench.open_hover_link("run:task", window, cx));
        let activated = messages.try_iter().find(|message| message.method == "$activateLink").expect("the hover link activated");
        assert_eq!(activated.args, [json!(id), json!(3)]);
        assert!(workbench.update_in(cx, |workbench, window, cx| workbench.open_terminal_link(id, 0, 7, window, cx)));
        let activated = messages.try_iter().find(|message| message.method == "$activateLink").expect("activated");
        assert_eq!(activated.args, [json!(id), json!(3)]);
    }
}
