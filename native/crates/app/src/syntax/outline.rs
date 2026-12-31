//! A document's symbols from its tree-sitter grammar's outline query (Zed's `outline.scm`): the outline, the
//! breadcrumbs, sticky scroll and Go to Symbol in Editor take them as a document symbol provider's. An item's kind
//! comes from its context words (`fn`, `struct`), else from its node's kind, else it is a variable.

use treesitter::tree_sitter::{Point, Tree};
use treesitter::{OutlineItem, OutlineQuery};

use crate::outline_model::{DocumentSymbol, Range};

/// languages.ts `SymbolKind`.
const MODULE: u64 = 1;
const NAMESPACE: u64 = 2;
const PACKAGE: u64 = 3;
const CLASS: u64 = 4;
const METHOD: u64 = 5;
const PROPERTY: u64 = 6;
const FIELD: u64 = 7;
const CONSTRUCTOR: u64 = 8;
const ENUM: u64 = 9;
const INTERFACE: u64 = 10;
const FUNCTION: u64 = 11;
const VARIABLE: u64 = 12;
const CONSTANT: u64 = 13;
const STRING: u64 = 14;
const OBJECT: u64 = 18;
const ENUM_MEMBER: u64 = 21;
const STRUCT: u64 = 22;
const EVENT: u64 = 23;
const OPERATOR: u64 = 24;
const TYPE_PARAMETER: u64 = 25;

/// A context word's kind (docs/tree-sitter.md, "Zed grammars and outline").
const CONTEXT_KINDS: [(&str, u64); 37] = [
    ("case", ENUM_MEMBER),
    ("class", CLASS),
    ("const", CONSTANT),
    ("constructor", CONSTRUCTOR),
    ("def", FUNCTION),
    ("defmacro", FUNCTION),
    ("defmodule", MODULE),
    ("defp", FUNCTION),
    ("enum", ENUM),
    ("event", EVENT),
    ("extension", OBJECT),
    ("field", FIELD),
    ("fn", FUNCTION),
    ("fun", FUNCTION),
    ("func", FUNCTION),
    ("function", FUNCTION),
    ("impl", OBJECT),
    ("init", CONSTRUCTOR),
    ("interface", INTERFACE),
    ("let", VARIABLE),
    ("macro", FUNCTION),
    ("macro_rules!", FUNCTION),
    ("mod", MODULE),
    ("module", MODULE),
    ("namespace", NAMESPACE),
    ("object", CLASS),
    ("operator", OPERATOR),
    ("package", PACKAGE),
    ("proc", FUNCTION),
    ("property", PROPERTY),
    ("protocol", INTERFACE),
    ("static", CONSTANT),
    ("struct", STRUCT),
    ("trait", INTERFACE),
    ("type", TYPE_PARAMETER),
    ("val", VARIABLE),
    ("var", VARIABLE),
];

/// A part of the item node's kind and the symbol kind it gives, the first match winning.
const NODE_KINDS: [(&str, u64); 25] = [
    ("method", METHOD),
    ("constructor", CONSTRUCTOR),
    ("function", FUNCTION),
    ("lambda", FUNCTION),
    ("class", CLASS),
    ("struct", STRUCT),
    ("enum_variant", ENUM_MEMBER),
    ("enumerator", ENUM_MEMBER),
    ("variant", ENUM_MEMBER),
    ("enum", ENUM),
    ("interface", INTERFACE),
    ("trait", INTERFACE),
    ("protocol", INTERFACE),
    ("impl", OBJECT),
    ("module", MODULE),
    ("namespace", NAMESPACE),
    ("macro", FUNCTION),
    ("const", CONSTANT),
    ("field", FIELD),
    ("property", PROPERTY),
    ("pair", PROPERTY),
    ("table", OBJECT),
    ("heading", STRING),
    ("section", STRING),
    ("type", TYPE_PARAMETER),
];

/// The symbols of the outline query's items in `tree` over `text`, nested as the items contain each other.
pub fn document_symbols(query: &OutlineQuery, tree: &Tree, text: &str) -> Vec<DocumentSymbol> {
    let line_starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(index, _)| index + 1)).collect();
    let position = |point: Point| {
        let start = line_starts.get(point.row).copied().unwrap_or(text.len());
        let end = (start + point.column).min(text.len());
        (point.row + 1, text.get(start..end).map_or(point.column, |prefix| prefix.encode_utf16().count()) + 1)
    };
    let mut open: Vec<(usize, DocumentSymbol)> = Vec::new();
    let mut roots = Vec::new();
    for item in query.items(tree, text) {
        close_to(&mut open, &mut roots, item.depth);
        let parent_kind = open.last().map(|(_, parent)| parent.kind);
        let (start, end) = (position(item.start), position(item.end));
        let (name_start, name_end) = (position(item.name_start), position(item.name_end));
        let symbol = DocumentSymbol {
            name: item.name.clone(),
            detail: item.context.join(" "),
            kind: symbol_kind(&item, parent_kind),
            tags: Vec::new(),
            container_name: None,
            range: Range::new(start.0, start.1, end.0, end.1),
            selection_range: Range::new(name_start.0, name_start.1, name_end.0, name_end.1),
            children: Vec::new(),
        };
        open.push((item.depth, symbol));
    }
    close_to(&mut open, &mut roots, 0);
    roots
}

/// Closes the open symbols at `depth` and deeper, each into its parent.
fn close_to(open: &mut Vec<(usize, DocumentSymbol)>, roots: &mut Vec<DocumentSymbol>, depth: usize) {
    while open.last().is_some_and(|(open_depth, _)| *open_depth >= depth) {
        let (_, symbol) = open.pop().expect("an open symbol");
        match open.last_mut() {
            Some((_, parent)) => parent.children.push(symbol),
            None => roots.push(symbol),
        }
    }
}

/// The kind of the first context word that has one, else of the node's kind; a function inside a type is a method.
fn symbol_kind(item: &OutlineItem, parent: Option<u64>) -> u64 {
    let from_context = item.context.iter().flat_map(|context| context.split_whitespace()).find_map(|word| CONTEXT_KINDS.iter().find(|(known, _)| *known == word).map(|(_, kind)| *kind));
    let kind = from_context.or_else(|| NODE_KINDS.iter().find(|(part, _)| item.kind.contains(part)).map(|(_, kind)| *kind)).unwrap_or(VARIABLE);
    match (kind, parent) {
        (FUNCTION, Some(CLASS | ENUM | INTERFACE | OBJECT | STRUCT)) => METHOD,
        _ => kind,
    }
}

#[cfg(test)]
mod tests;
