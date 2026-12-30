//! Syntax highlighting with tree-sitter grammars compiled to wasm, as VS Code 1.148's tree-sitter backend does it
//! (docs/tree-sitter.md).
//!
//! A `TreeSitterTree` parses and queries on any thread; the `TreeSitterTokens` of a model and the theme lookup
//! that gives tokens their metadata stay on the thread that owns the model. Every offset is a UTF-8 byte offset
//! of the document, every position a tree-sitter `Point`.

#![forbid(unsafe_code)]

mod capture_names;
mod cursor_utils;
mod engine;
mod grammar;
mod outline;
mod text;
mod token_store;
mod tokens;
mod tree;

pub use capture_names::{
    CAPTURE_SCOPES, TEXTMATE_SCOPE_KEYS, UI_COLORS, scope_keys, textmate_scope, zed_syntax_key,
};
pub use engine::{Error, load_language, set_module_cache_directory};
pub use grammar::{Grammar, GrammarOptions};
pub use outline::{OutlineItem, OutlineQuery};
pub use text::{TextBuffer, TextSource};
pub use token_store::{OffsetRange, TokenQuality, TokenUpdate};
pub use tokens::{
    ContentChange, EndOffsetAndScopes, EndOffsetToken, RangeWithOffsets, TextRange, TokensUpdate,
    TreeSitterTokens, base_scope, chunk_range_changes, needs_refresh_changes,
    range_tokens_as_updates, tokens_with_metadata,
};
pub use tree::{ParseFailed, ParsedTree, TreeParseUpdate, TreeSitterTree, point_after};
pub use tree_sitter;
