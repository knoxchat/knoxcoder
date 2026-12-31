use super::*;

const ZED_TOML: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../port/fixtures/zed-toml");

fn item(kind: &str, context: &[&str]) -> OutlineItem {
    OutlineItem { depth: 0, kind: kind.into(), range: 0..1, start: Point::default(), end: Point::default(), name: "x".into(), name_start: Point::default(), name_end: Point::default(), context: context.iter().map(|word| word.to_string()).collect() }
}

#[test]
fn an_outline_item_takes_its_kind_from_its_context_words_then_its_node() {
    assert_eq!(symbol_kind(&item("function_item", &["pub", "fn"]), None), FUNCTION);
    assert_eq!(symbol_kind(&item("function_item", &["pub fn"]), Some(OBJECT)), METHOD, "a function in an impl is a method");
    assert_eq!(symbol_kind(&item("struct_item", &["pub", "struct"]), None), STRUCT);
    assert_eq!(symbol_kind(&item("mod_item", &["mod"]), None), MODULE);
    assert_eq!(symbol_kind(&item("method_declaration", &[]), None), METHOD);
    assert_eq!(symbol_kind(&item("enum_variant", &[]), Some(ENUM)), ENUM_MEMBER);
    assert_eq!(symbol_kind(&item("atx_heading", &[]), None), STRING);
    assert_eq!(symbol_kind(&item("assignment", &[]), None), VARIABLE);
}

#[test]
fn the_outline_query_gives_nested_symbols_with_utf16_columns() {
    let language = treesitter::load_language("toml", &std::fs::read(format!("{ZED_TOML}/toml.wasm")).unwrap()).unwrap();
    let query = OutlineQuery::new(&language, &std::fs::read_to_string(format!("{ZED_TOML}/outline.scm")).unwrap()).unwrap().unwrap();
    let text = "[\"größe\"]\n\"ü\" = 1\n";
    let grammar = treesitter::Grammar::zed(treesitter::GrammarOptions { language_id: "toml", encoded_language_id: 1, language, highlights: "" }, "source.toml").unwrap();
    let tree = treesitter::TreeSitterTree::new(std::sync::Arc::new(grammar), 1).unwrap();
    let parsed = tree.parse(&treesitter::TextBuffer::new(text), 1).unwrap().unwrap().tree;
    let symbols = document_symbols(&query, parsed.tree(), text);
    assert_eq!(symbols.len(), 1);
    assert_eq!((symbols[0].name.as_str(), symbols[0].kind, symbols[0].selection_range), ("\"größe\"", OBJECT, Range::new(1, 2, 1, 9)));
    let child = &symbols[0].children[0];
    assert_eq!((child.name.as_str(), child.kind, child.range.start, child.selection_range), ("\"ü\"", PROPERTY, (2, 1), Range::new(2, 1, 2, 4)));
}

#[test]
fn a_symbol_s_detail_is_its_context_words() {
    let language = treesitter::load_language("toml", &std::fs::read(format!("{ZED_TOML}/toml.wasm")).unwrap()).unwrap();
    let query = OutlineQuery::new(&language, "(table \"[\" @context (_) @name \"]\" @context) @item\n(pair (_) @name \"=\") @item").unwrap().unwrap();
    let text = "[server]\nport = 1\n";
    let grammar = treesitter::Grammar::zed(treesitter::GrammarOptions { language_id: "toml", encoded_language_id: 1, language, highlights: "" }, "source.toml").unwrap();
    let tree = treesitter::TreeSitterTree::new(std::sync::Arc::new(grammar), 1).unwrap();
    let parsed = tree.parse(&treesitter::TextBuffer::new(text), 1).unwrap().unwrap().tree;
    let symbols = document_symbols(&query, parsed.tree(), text);
    assert_eq!((symbols[0].name.as_str(), symbols[0].detail.as_str()), ("server", "[ ]"));
    assert_eq!((symbols[0].children[0].name.as_str(), symbols[0].children[0].detail.as_str()), ("port", ""));
}
