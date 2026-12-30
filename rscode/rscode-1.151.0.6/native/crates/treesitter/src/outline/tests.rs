use super::*;
use crate::load_language;

const ZED_TOML: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../port/fixtures/zed-toml"
);

#[test]
fn the_items_of_an_outline_query_nest_by_containment() {
    let language = load_language(
        "toml",
        &std::fs::read(format!("{ZED_TOML}/toml.wasm")).unwrap(),
    )
    .unwrap();
    let outline = std::fs::read_to_string(format!("{ZED_TOML}/outline.scm")).unwrap();
    let query = OutlineQuery::new(&language, &outline)
        .unwrap()
        .expect("an @item and an @name");
    let text = "title = \"x\"\n[server]\nport = 1\n[[items]]\nname = \"a\"\n";
    let mut parser = crate::engine::take_parser(&language).unwrap();
    let tree = parser.parse(text, None).unwrap();
    let items = query.items(&tree, text);
    let found: Vec<(usize, &str, &str, (usize, usize))> = items
        .iter()
        .map(|item| {
            (
                item.depth,
                item.name.as_str(),
                item.kind.as_str(),
                (item.name_start.row, item.name_start.column),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (0, "title", "pair", (0, 0)),
            (0, "server", "table", (1, 1)),
            (1, "port", "pair", (2, 0)),
            (0, "items", "table_array_element", (3, 2)),
            (1, "name", "pair", (4, 0))
        ]
    );
    assert!(
        OutlineQuery::new(&language, "(pair) @item")
            .unwrap()
            .is_none(),
        "no @name"
    );
}

#[test]
fn zed_toml_highlights_and_outline_share_one_parse() {
    let language = load_language(
        "toml",
        &std::fs::read(format!("{ZED_TOML}/toml.wasm")).unwrap(),
    )
    .unwrap();
    let highlights = std::fs::read_to_string(format!("{ZED_TOML}/highlights.scm")).unwrap();
    let source = std::fs::read_to_string(format!("{ZED_TOML}/outline.scm")).unwrap();
    let query = OutlineQuery::new(&language, &source).unwrap().unwrap();
    let options = crate::GrammarOptions {
        language_id: "toml",
        encoded_language_id: 1,
        language,
        highlights: &highlights,
    };
    let grammar = std::sync::Arc::new(crate::Grammar::zed(options, "source.toml").unwrap());
    let tree = crate::TreeSitterTree::new(grammar.clone(), 1).unwrap();
    let text = crate::TextBuffer::new("port = 123");
    let parsed = tree.parse(&text, 1).unwrap().unwrap().tree;
    let captures = grammar.captures_in_bytes(parsed.tree(), &text, 0, text.text().len());
    assert_eq!(
        captures
            .iter()
            .map(|capture| capture.name.as_ref())
            .collect::<Vec<_>>(),
        [
            "variable.other.property",
            "keyword.operator",
            "constant.numeric"
        ]
    );
    assert_eq!(query.items(parsed.tree(), text.text())[0].name, "port");
}
