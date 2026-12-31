// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::testing::{fixture, grammars};
use knox_util::fs_ide::FileSystemIde;
use knox_util::testing::TempDir;
use treesitter::tree_sitter::Query;

#[test]
fn parses_html() {
    let Some(grammars) = grammars() else { return };
    let tree = grammars.parse("file:///tmp/index.html", "<div id='a'>hello</div>").unwrap();
    assert_eq!(tree.root().kind(), "document");
}

#[test]
fn parses_a_javascript_function() {
    let Some(grammars) = grammars() else { return };
    let tree = grammars.parse("file:///tmp/app.js", "function hello() { return 1; }").unwrap();
    assert_eq!(tree.root().kind(), "program");
    assert!(tree.root().to_sexp().contains("function_declaration"));
}

#[derive(Deserialize)]
struct Fixture {
    symbols: Vec<SymbolCase>,
}

#[derive(Deserialize)]
struct SymbolCase {
    uri: String,
    text: String,
    /// What 2.x finds.
    symbols: Option<Vec<Symbol>>,
}

#[test]
fn finds_symbols_like_2x() {
    let Some(grammars) = grammars() else { return };
    for case in fixture::<Fixture>("repo_map.json").symbols {
        assert_eq!(symbols(&grammars, &case.uri, &case.text), case.symbols, "{}", case.uri);
    }
}

#[test]
fn has_a_grammar_for_each_language() {
    let Some(grammars) = grammars() else { return };
    for language in LANGUAGES {
        let grammar = grammars.load(language).unwrap_or_else(|error| panic!("{language}: {error:#}"));
        assert!(SyntaxTree::parse(grammar, "a").is_some(), "{language}");
    }
}

#[test]
fn a_missing_grammar_gives_no_tree() {
    let folder = TempDir::new("grammars");
    let grammars = Grammars::new(folder.path());
    assert!(grammars.parse("file:///a.rs", "fn a() {}").is_none());
    std::fs::write(folder.path().join("tree-sitter-go.wasm"), "not wasm").unwrap();
    assert!(grammars.parse("file:///a.go", "package a").is_none());
    assert_eq!(symbols(&grammars, "file:///a.rs", "fn a() {}"), None);
}

#[test]
fn tells_c_from_cpp_headers() {
    let Some(grammars) = grammars() else { return };
    let root = |contents: &str| grammars.parse("file:///a.h", contents).unwrap().root().to_sexp();
    assert!(root("class A { public: int b; };").contains("class_specifier"));
    assert!(!root("int class;").contains("class_specifier"));
}

#[test]
fn counts_columns_in_utf16() {
    let Some(grammars) = grammars() else { return };
    let tree = grammars.parse("file:///a.js", "a;\n/* é😀 */ foo;").unwrap();
    let foo = tree.root().find(|node| node.text() == "foo", |_| true).unwrap();
    assert_eq!((foo.start_position().column, foo.range().start), (13, Position { line: 1, character: 10 }));
}

#[tokio::test]
async fn lists_the_symbols_of_files() {
    let Some(grammars) = grammars() else { return };
    let folder = TempDir::new("symbols");
    std::fs::write(folder.path().join("a.rs"), "fn a() {}").unwrap();
    let uri = |name: &str| uri::from_path(&folder.path().join(name));
    let uris = [uri("missing.rs"), uri("a.rs")];
    let found = symbols_of_files(&FileSystemIde::new(uri("")), &grammars, &uris).await.unwrap();
    assert_eq!(found.keys().collect::<Vec<_>>(), uris.iter().collect::<Vec<_>>());
    assert_eq!(found.values().map(|symbols| symbols.iter().map(|symbol| symbol.name.as_str()).collect()).collect::<Vec<Vec<_>>>(), [vec![], vec!["a"]]);
}

#[test]
fn tag_queries_fit_the_grammars() {
    let Some(grammars) = grammars() else { return };
    let does_not_fit = |language: &&'static str| {
        let Some(query) = tags_query(language) else { return false };
        let tree = grammars.of_language(language).and_then(|grammar| SyntaxTree::parse(grammar, "")).unwrap();
        Query::new(&tree.parsed.tree().language(), query).is_err()
    };
    let old: Vec<&str> = LANGUAGES.into_iter().filter(does_not_fit).collect();
    assert_eq!(old, ["c_sharp", "elm", "javascript", "ocaml"], "correct the comment at `tags_query`");
}
