//! notebookOutlineEntryFactory.ts with OutlineEntry.ts and notebookOutlineDataSource.ts: a notebook's cells as outline
//! entries (markdown headers, else each cell's first line), nested by level, and the entry of the focused cell.

use pulldown_cmark::{Event, Parser, Tag, TagEnd};

/// `NotebookOutlineConstants.NonHeaderOutlineLevel`.
pub const NON_HEADER_LEVEL: u8 = 7;

/// What the outline reads of one cell.
pub struct CellSource<'a> {
    pub markup: bool,
    pub text: &'a str,
    pub executing: bool,
}

#[derive(Debug, PartialEq)]
pub struct Entry {
    pub cell: usize,
    pub level: u8,
    pub label: String,
    /// `OutlineEntry.icon`.
    pub icon: &'static str,
    pub markup: bool,
    pub parent: Option<usize>,
}

/// `recomputeState`: the entries of every cell in order, each with its parent (the nearest entry above of a lower
/// level).
pub fn entries(cells: &[CellSource]) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    for (index, cell) in cells.iter().enumerate() {
        for (level, label) in cell_entries(cell) {
            let icon = match (cell.executing, cell.markup) {
                (true, _) => "sync",
                (false, true) => "markdown",
                (false, false) => "code",
            };
            entries.push(Entry { cell: index, level, label, icon, markup: cell.markup, parent: None });
        }
    }
    let mut stack: Vec<usize> = Vec::new();
    for index in 0..entries.len() {
        while stack.last().is_some_and(|parent| entries[*parent].level >= entries[index].level) {
            stack.pop();
        }
        entries[index].parent = stack.last().copied();
        stack.push(index);
    }
    entries
}

/// `getOutlineEntries` without cached symbols: a markup cell's headers, else the first non-empty line of the cell.
fn cell_entries(cell: &CellSource) -> Vec<(u8, String)> {
    if cell.markup {
        let content: String = cell.text.chars().take(10000).collect();
        let headers = markdown_headers(&content);
        if !headers.is_empty() {
            return headers;
        }
    }
    let line = first_non_empty_line(cell.text);
    let preview = match cell.markup {
        true => plaintext(&line),
        false => line,
    };
    let preview = preview.trim();
    vec![(NON_HEADER_LEVEL, if preview.is_empty() { crate::nls::localize_key(Some("vs/workbench/contrib/notebook/browser/viewModel/notebookOutlineEntryFactory#empty"), "empty cell").into_owned() } else { preview.to_owned() })]
}

/// `getMarkdownHeadersInCellFallbackToHtmlTags`: the top level headings, else the first `<hN>` tag.
fn markdown_headers(content: &str) -> Vec<(u8, String)> {
    let mut headers = markdown_headings(content);
    if headers.is_empty()
        && let Some(captures) = regex::Regex::new(r"(?i)<h([1-6]).*>(.*)</h([1-6])>").expect("a valid pattern").captures(content)
        && captures[1] == captures[3]
    {
        headers.push((captures[1].parse().expect("one digit"), captures[2].trim().to_owned()));
    }
    headers
}

/// foldingModel.ts `getMarkdownHeadersInCell`: the top level headings with their depth.
fn markdown_headings(content: &str) -> Vec<(u8, String)> {
    let mut headers = Vec::new();
    let mut depth = 0;
    let mut heading: Option<(u8, String)> = None;
    for event in Parser::new_ext(content, pulldown_cmark::Options::ENABLE_TABLES | pulldown_cmark::Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Start(Tag::Heading { level, .. }) if depth == 0 => heading = Some((level as u8, String::new())),
            Event::End(TagEnd::Heading(_)) if heading.is_some() && depth == 0 => {
                let (level, text) = heading.take().expect("checked above");
                headers.push((level, text.trim().to_owned()));
            }
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            Event::Text(text) | Event::Code(text) => {
                if let Some((_, label)) = &mut heading {
                    label.push_str(&text);
                }
            }
            _ => {}
        }
    }
    headers
}

pub fn heading_level(content: &str) -> Option<u8> {
    markdown_headings(content).iter().map(|(level, _)| *level).min()
}

/// foldingModel.ts `recompute`: one range per markdown cell with a heading, from it to the cell before the next one
/// whose top heading is as high or higher, else to the last cell; ranges of one cell are left out. Inclusive
/// `(start, end)` cell indices, outer ranges before the ranges they hold.
pub fn folding_ranges(levels: &[Option<u8>]) -> Vec<(usize, usize)> {
    let headers: Vec<(usize, u8)> = levels.iter().enumerate().filter_map(|(index, level)| level.map(|level| (index, level))).collect();
    let mut ranges = Vec::new();
    for (position, (start, level)) in headers.iter().enumerate() {
        let end = headers[position + 1..].iter().find(|(_, next)| next <= level).map_or(levels.len() - 1, |(next, _)| next - 1);
        if end != *start {
            ranges.push((*start, end));
        }
    }
    ranges
}

/// `getFoldingStartIndex` and `getFoldedLength`: the innermost range holding cell `index`.
pub fn section_of(ranges: &[(usize, usize)], index: usize) -> Option<(usize, usize)> {
    ranges.iter().rev().find(|(start, end)| (*start..=*end).contains(&index)).copied()
}

/// foldingController.ts `setFoldingStateUp` and `setFoldingStateDown`: the ranges a fold of cell `index` reaches,
/// `levels` deep: up, the innermost range holding it and its parents (`getAllRegionsAtLine`); down, that range and
/// the ranges nested in it less than `levels` deep (`getRegionsInside`).
pub fn fold_ranges(ranges: &[(usize, usize)], index: usize, up: bool, levels: usize) -> Vec<(usize, usize)> {
    let Some(innermost) = section_of(ranges, index) else { return Vec::new() };
    let contains = |outer: (usize, usize), inner: (usize, usize)| outer.0 <= inner.0 && inner.1 <= outer.1;
    let mut reached = vec![innermost];
    if up {
        for &range in ranges.iter().rev() {
            if reached.len() >= levels {
                break;
            }
            if range.0 < reached[reached.len() - 1].0 && contains(range, reached[reached.len() - 1]) {
                reached.push(range);
            }
        }
        return reached;
    }
    let mut parents: Vec<(usize, usize)> = Vec::new();
    for &range in ranges.iter().filter(|range| innermost.0 < range.0 && range.0 < innermost.1) {
        while parents.last().is_some_and(|&parent| !contains(parent, range)) {
            parents.pop();
        }
        parents.push(range);
        if parents.len() < levels {
            reached.push(range);
        }
    }
    reached
}

/// `getCellFirstNonEmptyLine`.
fn first_non_empty_line(text: &str) -> String {
    match text.lines().find(|line| !line.trim().is_empty()) {
        Some(line) => line.to_owned(),
        None => text.chars().take(100).collect(),
    }
}

/// `renderAsPlaintext` of one line of markdown.
fn plaintext(line: &str) -> String {
    let mut text = String::new();
    for event in Parser::new(line) {
        if let Event::Text(part) | Event::Code(part) = event {
            text.push_str(&part);
        }
    }
    text
}

/// `recomputeActive`: the first entry of the focused cell.
pub fn active(entries: &[Entry], focus: usize) -> Option<usize> {
    entries.iter().position(|entry| entry.cell == focus)
}

/// `NotebookBreadcrumbsProvider.getBreadcrumbElements`: the active entry and its parents, outermost first, code
/// cells only with `notebook.breadcrumbs.showCodeCells`.
pub fn breadcrumbs(entries: &[Entry], active: Option<usize>, show_code_cells: bool) -> Vec<&Entry> {
    let mut chain = Vec::new();
    let mut candidate = active;
    while let Some(index) = candidate {
        let entry = &entries[index];
        if show_code_cells || entry.markup {
            chain.insert(0, entry);
        }
        candidate = entry.parent;
    }
    chain
}

/// `filterEntry` with `notebook.outline.showMarkdownHeadersOnly` and `notebook.outline.showCodeCells`: whether the
/// Outline view leaves the entry out.
pub fn filtered(entry: &Entry, markdown_headers_only: bool, show_code_cells: bool) -> bool {
    (markdown_headers_only && entry.markup && entry.level == NON_HEADER_LEVEL) || (!show_code_cells && !entry.markup)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(markup: bool, text: &str) -> CellSource<'_> {
        CellSource { markup, text, executing: false }
    }

    fn levels(cells: &[CellSource]) -> Vec<Option<u8>> {
        cells.iter().map(|cell| if cell.markup { heading_level(cell.text) } else { None }).collect()
    }

    #[test]
    fn headers_nest_cells_below_them() {
        let cells = [cell(true, "# Sample notebook\nIntro"), cell(false, "\n  print('hi')\n"), cell(true, "## Part\n### Sub"), cell(false, ""), cell(true, "some **bold** text")];
        let entries = entries(&cells);
        let labels: Vec<(&str, u8, Option<usize>)> = entries.iter().map(|entry| (entry.label.as_str(), entry.level, entry.parent)).collect();
        assert_eq!(labels, [("Sample notebook", 1, None), ("print('hi')", 7, Some(0)), ("Part", 2, Some(0)), ("Sub", 3, Some(2)), ("empty cell", 7, Some(3)), ("some bold text", 7, Some(3))]);
        assert_eq!(entries[1].icon, "code");
        let crumbs: Vec<&str> = breadcrumbs(&entries, active(&entries, 3), true).iter().map(|entry| entry.label.as_str()).collect();
        assert_eq!(crumbs, ["Sample notebook", "Part", "Sub", "empty cell"]);
        let crumbs: Vec<&str> = breadcrumbs(&entries, active(&entries, 3), false).iter().map(|entry| entry.label.as_str()).collect();
        assert_eq!(crumbs, ["Sample notebook", "Part", "Sub"]);
    }

    #[test]
    fn html_headers_and_nested_headings() {
        assert_eq!(markdown_headers("<h2 class=\"x\">Title</h2>"), [(2, "Title".to_owned())]);
        assert_eq!(markdown_headers("> # quoted"), []);
        assert_eq!(markdown_headers("Title\n====="), [(1, "Title".to_owned())]);
    }

    #[test]
    fn headings_fold_the_cells_up_to_the_next_heading_as_high() {
        // # A, code, ## B, code, <h1> (HTML, no fold), # C, code, ## D (last: one cell, no range)
        let cells = [cell(true, "# A"), cell(false, "x"), cell(true, "## B"), cell(false, "y"), cell(true, "<h1>H</h1>"), cell(true, "# C"), cell(false, "z"), cell(true, "## D")];
        let ranges = folding_ranges(&levels(&cells));
        assert_eq!(ranges, [(0, 4), (2, 4), (5, 7)]);
        assert_eq!(section_of(&ranges, 3), Some((2, 4)));
        assert_eq!(section_of(&ranges, 1), Some((0, 4)));
        assert_eq!(section_of(&ranges, 7), Some((5, 7)));
        assert_eq!(folding_ranges(&levels(&[cell(true, "# only")])), []);
        assert_eq!(fold_ranges(&ranges, 3, false, 1), [(2, 4)]);
        assert_eq!(fold_ranges(&ranges, 3, true, 2), [(2, 4), (0, 4)]);
        assert_eq!(fold_ranges(&ranges, 0, false, 1), [(0, 4)]);
        assert_eq!(fold_ranges(&ranges, 0, false, 2), [(0, 4), (2, 4)]);
        assert_eq!(fold_ranges(&ranges, 7, true, 5), [(5, 7)]);
    }
}
