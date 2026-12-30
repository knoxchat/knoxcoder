//! Zed's outline query (`outline.scm`, zed: crates/language `Buffer::outline_items_containing`): each match with
//! an `@item` and an `@name` capture is an item of the document's outline, nested by containment. `@context`
//! captures are the words around the name (`pub fn`), `@context.extra` and `@annotation` are read but not kept.

use std::ops::Range;

use tree_sitter::{Language, Point, Query, QueryCursor, StreamingIterator, Tree};

use crate::Error;

pub struct OutlineQuery {
    query: Query,
    item: u32,
    name: u32,
    context: Option<u32>,
}

/// One item: its node, its name and context texts, how deep it nests.
#[derive(Clone, Debug, PartialEq)]
pub struct OutlineItem {
    pub depth: usize,
    /// The `@item` node's kind, as the grammar names it (`function_item`).
    pub kind: String,
    pub range: Range<usize>,
    pub start: Point,
    pub end: Point,
    /// The `@name` captures' texts, joined by a space.
    pub name: String,
    pub name_start: Point,
    pub name_end: Point,
    /// The `@context` captures' texts, in document order.
    pub context: Vec<String>,
}

impl OutlineQuery {
    /// `None` for a query with no `@item` or no `@name` capture, which Zed refuses too.
    pub fn new(language: &Language, source: &str) -> Result<Option<Self>, Error> {
        let query = Query::new(language, source).map_err(Error::Query)?;
        let index = |name: &str| query.capture_index_for_name(name);
        let (Some(item), Some(name)) = (index("item"), index("name")) else {
            return Ok(None);
        };
        let context = index("context");
        Ok(Some(OutlineQuery {
            query,
            item,
            name,
            context,
        }))
    }

    /// The items of `tree` over `text`, in document order (an outer item before the items inside it).
    pub fn items(&self, tree: &Tree, text: &str) -> Vec<OutlineItem> {
        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches(&self.query, tree.root_node(), text.as_bytes());
        let mut items = Vec::new();
        while let Some(found) = matches.next() {
            let Some(item) = found
                .captures()
                .iter()
                .find(|capture| capture.index == self.item)
                .map(|capture| capture.node)
            else {
                continue;
            };
            let mut names: Vec<tree_sitter::Node> = Vec::new();
            let mut context: Vec<(usize, String)> = Vec::new();
            for capture in found.captures() {
                if capture.index == self.name {
                    names.push(capture.node);
                } else if Some(capture.index) == self.context {
                    context.push((
                        capture.node.start_byte(),
                        text[capture.node.byte_range()].to_owned(),
                    ));
                }
            }
            names.sort_by_key(|node| node.start_byte());
            let (Some(first), Some(last)) = (names.first(), names.last()) else {
                continue;
            };
            context.sort_by_key(|(start, _)| *start);
            items.push(OutlineItem {
                depth: 0,
                kind: item.kind().to_owned(),
                range: item.byte_range(),
                start: item.start_position(),
                end: item.end_position(),
                name: names
                    .iter()
                    .map(|node| &text[node.byte_range()])
                    .collect::<Vec<_>>()
                    .join(" "),
                name_start: first.start_position(),
                name_end: last.end_position(),
                context: context.into_iter().map(|(_, text)| text).collect(),
            });
        }
        items.sort_by(|a, b| {
            a.range
                .start
                .cmp(&b.range.start)
                .then(b.range.end.cmp(&a.range.end))
        });
        items.dedup_by(|a, b| a.range == b.range && a.name == b.name);
        let mut open: Vec<Range<usize>> = Vec::new();
        for item in &mut items {
            while open
                .last()
                .is_some_and(|outer| outer.end <= item.range.start || outer.end < item.range.end)
            {
                open.pop();
            }
            item.depth = open.len();
            open.push(item.range.clone());
        }
        items
    }
}

#[cfg(test)]
mod tests;
