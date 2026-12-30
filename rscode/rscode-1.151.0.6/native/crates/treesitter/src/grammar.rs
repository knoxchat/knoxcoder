//! A language as the highlighter runs it: the tree-sitter language with its highlights query, whose capture names
//! are the scopes tokens get, and the base scope of its text.

use std::sync::Arc;

use tree_sitter::{
    Language, Node, Query, QueryCursor, QueryPredicateArg, StreamingIterator, TextProvider, Tree,
};

use crate::engine::Error;
use crate::text::TextSource;
use crate::tokens::{QueryCapture, TextRange, base_scope, bracket_indices};

pub struct GrammarOptions<'a> {
    pub language_id: &'a str,
    /// The app's id for the language in token metadata (`ILanguageIdCodec.encodeLanguageId`).
    pub encoded_language_id: u32,
    pub language: Language,
    pub highlights: &'a str,
}

pub struct Grammar {
    language_id: String,
    encoded_language_id: u32,
    base_scope: Arc<str>,
    language: Language,
    highlights: Query,
    /// The scope each capture gives a token, by capture index: its name, as VS Code's queries write scopes.
    capture_scopes: Vec<Option<Arc<str>>>,
    zed: bool,
}

impl Grammar {
    pub fn new(options: GrammarOptions) -> Result<Self, Error> {
        Self::compile(options, None)
    }

    /// Zed queries use short capture names and private captures for predicates.
    pub fn zed(options: GrammarOptions, scope: &str) -> Result<Self, Error> {
        Self::compile(options, Some(scope))
    }

    fn compile(options: GrammarOptions, scope: Option<&str>) -> Result<Self, Error> {
        let highlights = Query::new(&options.language, options.highlights)?;
        let capture_scopes = highlights
            .capture_names()
            .iter()
            .map(|&name| match scope {
                Some(_) if name.starts_with('_') => None,
                Some(_) => Some(Arc::from(crate::textmate_scope(name).unwrap_or(name))),
                None => Some(Arc::from(name)),
            })
            .collect();
        Ok(Grammar {
            language_id: options.language_id.to_owned(),
            encoded_language_id: options.encoded_language_id,
            base_scope: Arc::from(scope.unwrap_or_else(|| base_scope(options.language_id))),
            zed: scope.is_some(),
            language: options.language,
            highlights,
            capture_scopes,
        })
    }

    pub fn language_id(&self) -> &str {
        &self.language_id
    }

    pub fn encoded_language_id(&self) -> u32 {
        self.encoded_language_id
    }

    pub fn base_scope(&self) -> &Arc<str> {
        &self.base_scope
    }

    pub fn language(&self) -> &Language {
        &self.language
    }

    /// `captureAtRange`: the highlight captures of the tree that overlap the range, in query order.
    pub fn captures(
        &self,
        tree: &Tree,
        text: &dyn TextSource,
        range: TextRange,
    ) -> Vec<QueryCapture> {
        let mut cursor = QueryCursor::new();
        cursor.set_point_range(range.start..range.end);
        self.collect_captures(&mut cursor, tree.root_node(), text)
    }

    /// The highlight captures between two byte offsets.
    pub fn captures_in_bytes(
        &self,
        tree: &Tree,
        text: &dyn TextSource,
        start_offset: usize,
        end_offset: usize,
    ) -> Vec<QueryCapture> {
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(start_offset..end_offset);
        self.collect_captures(&mut cursor, tree.root_node(), text)
    }

    fn collect_captures(
        &self,
        cursor: &mut QueryCursor,
        root: Node,
        text: &dyn TextSource,
    ) -> Vec<QueryCapture> {
        let mut result = Vec::new();
        let mut captures = cursor.captures(&self.highlights, root, NodeText(text));
        while let Some((query_match, capture_index)) = captures.next() {
            let capture = query_match.captures()[*capture_index];
            let Some(name) = &self.capture_scopes[capture.index as usize] else {
                continue;
            };
            if self.zed
                && !satisfies_zed_predicates(
                    &self.highlights,
                    query_match.pattern_index,
                    query_match.captures(),
                )
            {
                continue;
            }
            let node = capture.node;
            // Skips the copy of the node's text for every capture that cannot hold a bracket.
            let brackets = if name.contains("punctuation") {
                bracket_indices(
                    name,
                    text.text_in_range(node.start_byte(), node.end_byte())
                        .as_bytes(),
                )
            } else {
                Vec::new()
            };
            result.push(QueryCapture {
                name: name.clone(),
                start_index: node.start_byte(),
                end_index: node.end_byte(),
                start_position: node.start_position(),
                end_position: node.end_position(),
                bracket_indices: brackets,
                encoded_language_id: self.encoded_language_id,
            });
        }
        result
    }
}

/// Zed's own predicates, `#has-parent?` and `#not-has-parent?` (`@capture "kind" ...`): whether the captured
/// node's parent is of one of the kinds. The query cursor checks the text predicates itself.
fn satisfies_zed_predicates(
    query: &Query,
    pattern_index: usize,
    captures: &[tree_sitter::QueryCapture],
) -> bool {
    query
        .general_predicates(pattern_index)
        .iter()
        .all(|predicate| {
            let expected = match &*predicate.operator {
                "has-parent?" => true,
                "not-has-parent?" => false,
                _ => return true,
            };
            let Some(QueryPredicateArg::Capture(capture_index)) = predicate.args.first() else {
                return true;
            };
            let kinds: Vec<&str> = predicate.args[1..]
                .iter()
                .filter_map(|arg| {
                    if let QueryPredicateArg::String(kind) = arg {
                        Some(&**kind)
                    } else {
                        None
                    }
                })
                .collect();
            captures
                .iter()
                .filter(|capture| capture.index == *capture_index)
                .all(|capture| {
                    capture
                        .node
                        .parent()
                        .is_some_and(|parent| kinds.contains(&parent.kind()))
                        == expected
                })
        })
}

/// The text of a node in chunks, for the query cursor's text predicates.
pub(crate) struct NodeText<'a>(pub &'a dyn TextSource);

impl<'a> TextProvider<&'a [u8]> for NodeText<'a> {
    type I = NodeChunks<'a>;

    fn text(&mut self, node: Node) -> NodeChunks<'a> {
        NodeChunks {
            text: self.0,
            offset: node.start_byte(),
            end: node.end_byte(),
        }
    }
}

pub(crate) struct NodeChunks<'a> {
    pub(crate) text: &'a dyn TextSource,
    pub(crate) offset: usize,
    pub(crate) end: usize,
}

impl<'a> Iterator for NodeChunks<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        if self.offset >= self.end {
            return None;
        }
        let chunk = self.text.chunk_at(self.offset);
        if chunk.is_empty() {
            return None;
        }
        let chunk = &chunk[..chunk.len().min(self.end - self.offset)];
        self.offset += chunk.len();
        Some(chunk)
    }
}
