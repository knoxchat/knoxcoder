// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Syntax trees of source files (`core/util/treeSitter.ts`, `core/util/ast.ts`).
//!
//! The grammars are the files `tree-sitter-<language>.wasm` in a folder that the caller names. Loading one compiles it, which
//! takes up to seconds without the module cache of [`treesitter::set_module_cache_directory`], so all of this belongs on a
//! thread that may block.

use crate::repo_map::looks_like_cpp;
use anyhow::Result;
use indexmap::IndexMap;
use knox_types::{Ide, Position, Range};
use knox_util::{js, log::Logger, uri};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use treesitter::tree_sitter::{Node, Point};
use treesitter::{Grammar, GrammarOptions, ParsedTree, TextBuffer, TreeSitterTree};

const LOG: Logger = Logger("Ast");

/// The languages of which the app ships a grammar.
pub const LANGUAGES: [&str; 25] = [
    "bash",
    "c",
    "c_sharp",
    "cpp",
    "css",
    "elisp",
    "elixir",
    "elm",
    "embedded_template",
    "go",
    "html",
    "java",
    "javascript",
    "json",
    "lua",
    "ocaml",
    "php",
    "python",
    "ruby",
    "rust",
    "solidity",
    "systemrdl",
    "toml",
    "tsx",
    "typescript",
];

/// The name of the grammar for a lowercase file extension (`supportedLanguages`).
pub fn language_of_extension(extension: &str) -> Option<&'static str> {
    Some(match extension {
        "cpp" | "hpp" | "cc" | "cxx" | "hxx" | "cp" | "hh" | "inc" => "cpp",
        "cs" => "c_sharp",
        // GNU assembler: the C grammar reads its preprocessor lines.
        "c" | "h" | "s" | "asm" => "c",
        "css" => "css",
        "php" | "phtml" | "php3" | "php4" | "php5" | "php7" | "phps" | "php-s" => "php",
        "bash" | "sh" => "bash",
        "json" => "json",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "elm" => "elm",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "py" | "pyw" | "pyi" => "python",
        "el" | "emacs" => "elisp",
        "ex" | "exs" => "elixir",
        "go" => "go",
        "eex" | "heex" | "leex" => "embedded_template",
        "html" | "htm" => "html",
        "java" => "java",
        "lua" | "luau" => "lua",
        "ocaml" | "ml" | "mli" => "ocaml",
        "rb" | "erb" => "ruby",
        "rs" => "rust",
        "rdl" => "systemrdl",
        "toml" => "toml",
        "sol" => "solidity",
        _ => return None,
    })
}

/// The query for the definitions and references of a language, as `ctags` lists them. 2.x ships these and uses none; those for C#,
/// Elm, JavaScript and OCaml are for older grammars and do not compile with the ones it ships.
pub fn tags_query(language: &str) -> Option<&'static str> {
    Some(match language {
        "c" => include_str!("../queries/c-tags.scm"),
        "c_sharp" => include_str!("../queries/c_sharp-tags.scm"),
        "cpp" => include_str!("../queries/cpp-tags.scm"),
        "elisp" => include_str!("../queries/elisp-tags.scm"),
        "elixir" => include_str!("../queries/elixir-tags.scm"),
        "elm" => include_str!("../queries/elm-tags.scm"),
        "go" => include_str!("../queries/go-tags.scm"),
        "java" => include_str!("../queries/java-tags.scm"),
        "javascript" => include_str!("../queries/javascript-tags.scm"),
        "ocaml" => include_str!("../queries/ocaml-tags.scm"),
        "php" => include_str!("../queries/php-tags.scm"),
        "python" => include_str!("../queries/python-tags.scm"),
        "ruby" => include_str!("../queries/ruby-tags.scm"),
        "rust" => include_str!("../queries/rust-tags.scm"),
        "typescript" => include_str!("../queries/typescript-tags.scm"),
        _ => return None,
    })
}

type Loaded = Arc<OnceLock<Option<Arc<Grammar>>>>;

/// The grammars of a folder, each loaded when a file first needs it. Share one value, as a loaded grammar takes memory.
pub struct Grammars {
    folder: PathBuf,
    loaded: Mutex<HashMap<&'static str, Loaded>>,
}

impl Grammars {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self { folder: folder.into(), loaded: Mutex::default() }
    }

    /// The grammar for a file. A `.h` file can be C or C++, which its contents tell. `None` for an unknown language and when
    /// the grammar cannot be loaded; that is logged once and not tried again.
    pub fn of_file(&self, uri: &str, contents: &str) -> Option<Arc<Grammar>> {
        let extension = uri::extension(uri);
        let is_cpp = extension == "h" && looks_like_cpp(contents);
        self.of_language(if is_cpp { "cpp" } else { language_of_extension(&extension)? })
    }

    pub fn of_language(&self, language: &'static str) -> Option<Arc<Grammar>> {
        // Another language can load at the same time.
        let loaded = self.loaded.lock().unwrap_or_else(PoisonError::into_inner).entry(language).or_default().clone();
        loaded.get_or_init(|| self.load(language).inspect_err(|error| LOG.warn(format_args!("No {language} grammar: {error:#}"))).ok()).clone()
    }

    fn load(&self, language: &str) -> Result<Arc<Grammar>> {
        let path = self.folder.join(format!("tree-sitter-{language}.wasm"));
        let wasm = std::fs::read(&path).map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))?;
        let language = treesitter::load_language(language, &wasm)?;
        // Only the tree is needed here, not the colours.
        Ok(Arc::new(Grammar::new(GrammarOptions { language_id: "", encoded_language_id: 0, language, highlights: "" })?))
    }

    /// The tree of a file (`getAst`).
    pub fn parse<'t>(&self, uri: &str, contents: &'t str) -> Option<SyntaxTree<'t>> {
        SyntaxTree::parse(self.of_file(uri, contents)?, contents)
    }
}

pub struct SyntaxTree<'t> {
    source: &'t str,
    parsed: Arc<ParsedTree>,
}

impl<'t> SyntaxTree<'t> {
    pub fn parse(grammar: Arc<Grammar>, source: &'t str) -> Option<Self> {
        // The way to the parsers that the editor keeps.
        let parsed = TreeSitterTree::new(grammar, 0).map_err(|error| error.to_string());
        let parsed = parsed.and_then(|tree| tree.parse(&TextBuffer::new(source), 0).map_err(|error| error.to_string()));
        let update = parsed.inspect_err(|error| LOG.warn(format_args!("Cannot parse: {error}"))).ok()??;
        Some(Self { source, parsed: update.tree })
    }

    pub fn root(&self) -> SyntaxNode<'_> {
        SyntaxNode { node: self.parsed.tree().root_node(), source: self.source }
    }
}

/// A node that knows its text. Offsets and columns of the [`Node`] itself are in UTF-8 bytes.
#[derive(Clone, Copy)]
pub struct SyntaxNode<'t> {
    node: Node<'t>,
    source: &'t str,
}

impl<'t> Deref for SyntaxNode<'t> {
    type Target = Node<'t>;

    fn deref(&self) -> &Self::Target {
        &self.node
    }
}

impl<'t> SyntaxNode<'t> {
    fn with(self, node: Node<'t>) -> Self {
        Self { node, ..self }
    }

    pub fn text(self) -> &'t str {
        self.source.get(self.node.byte_range()).unwrap_or_default()
    }

    pub fn child_nodes(self) -> Vec<Self> {
        self.node.children(&mut self.node.walk()).map(|node| self.with(node)).collect()
    }

    pub fn named_child_nodes(self) -> Vec<Self> {
        self.node.named_children(&mut self.node.walk()).map(|node| self.with(node)).collect()
    }

    pub fn field(self, name: &str) -> Option<Self> {
        self.node.child_by_field_name(name).map(|node| self.with(node))
    }

    /// The first node that `matches`, later siblings before earlier ones. It looks only into nodes that `enters` lets it.
    pub fn find(self, matches: impl Fn(Self) -> bool, enters: impl Fn(Self) -> bool) -> Option<Self> {
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            if matches(node) {
                return Some(node);
            }
            if enters(node) {
                stack.extend(node.child_nodes());
            }
        }
        None
    }

    /// Calls `visit` for this node and all below, a node before its children.
    pub fn visit(self, mut visit: impl FnMut(Self)) {
        let mut cursor = self.node.walk();
        loop {
            visit(self.with(cursor.node()));
            if cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return;
                }
            }
        }
    }

    /// The place of the node with columns in UTF-16 units, as the editor counts them.
    pub fn range(self) -> Range {
        let position = |offset: usize, point: Point| {
            let before = self.source.get(offset.saturating_sub(point.column)..offset).unwrap_or_default();
            Position { line: point.row as u32, character: js::len(before) as u32 }
        };
        Range { start: position(self.node.start_byte(), self.node.start_position()), end: position(self.node.end_byte(), self.node.end_position()) }
    }
}

/// A class or function of a file (`SymbolWithRange`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Symbol {
    pub filepath: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    /// Its end is one line and one column after the last character.
    pub range: Range,
    pub content: String,
}

const SYMBOL_KINDS: [&str; 7] = [
    "class_declaration",
    "class_definition",
    "function_item",
    "function_definition",
    "method_declaration",
    "method_definition",
    "generator_function_declaration",
];

/// The classes and functions of a file in the order of the file. `None` without a grammar for it.
pub fn symbols(grammars: &Grammars, uri: &str, contents: &str) -> Option<Vec<Symbol>> {
    let tree = grammars.parse(uri, contents)?;
    let mut symbols = Vec::new();
    tree.root().visit(|node| {
        if !SYMBOL_KINDS.contains(&node.kind()) {
            return;
        }
        // The last identifier is the name, as some languages have the return type before it.
        let name = node.child_nodes().into_iter().rfind(|child| matches!(child.kind(), "identifier" | "property_identifier")).map(SyntaxNode::text);
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            let mut range = node.range();
            range.end.line += 1;
            range.end.character += 1;
            symbols.push(Symbol { filepath: uri.to_owned(), kind: node.kind().to_owned(), name: name.to_owned(), range, content: node.text().to_owned() });
        }
    });
    Some(symbols)
}

/// The symbols of several files by their URI. A file that cannot be read or parsed has none (`getSymbolsForManyFiles`).
pub async fn symbols_of_files(ide: &dyn Ide, grammars: &Arc<Grammars>, uris: &[String]) -> Result<IndexMap<String, Vec<Symbol>>> {
    let mut contents = Vec::with_capacity(uris.len());
    for uri in uris {
        contents.push(ide.read_file(uri).await.inspect_err(|error| LOG.debug(format_args!("Cannot read {uri}: {error:#}"))).ok());
    }
    let (grammars, uris) = (grammars.clone(), uris.to_vec());
    let parse = move || {
        let files = uris.into_iter().zip(contents);
        files
            .map(|(uri, contents)| {
                let symbols = contents.and_then(|contents| symbols(&grammars, &uri, &contents)).unwrap_or_default();
                (uri, symbols)
            })
            .collect()
    };
    Ok(tokio::task::spawn_blocking(parse).await?)
}

#[cfg(test)]
mod tests;
