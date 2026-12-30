use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tree_sitter::{Language, Point};

use super::*;
use crate::engine::load_language;
use crate::grammar::GrammarOptions;
use crate::token_store::TokenUpdate;
use crate::tokens::{range_tokens_as_updates, tokens_with_metadata};

const VSCODE_WASM: &str = concat!(
    env!("VSCODE_SRC"),
    "/node_modules/@vscode/tree-sitter-wasm/wasm"
);
const VSCODE_QUERIES: &str = concat!(env!("VSCODE_SRC"), "/src/vs/editor/common/languages");

fn read(path: String) -> Vec<u8> {
    std::fs::read(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

fn read_string(path: String) -> String {
    String::from_utf8(read(path)).expect("utf-8")
}

fn vscode_language(name: &str) -> Language {
    load_language(
        name,
        &read(format!("{VSCODE_WASM}/tree-sitter-{name}.wasm")),
    )
    .expect("grammar loads")
}

fn vscode_grammar(name: &str, encoded_language_id: u32) -> Arc<Grammar> {
    let highlights = read_string(format!("{VSCODE_QUERIES}/highlights/{name}.scm"));
    Arc::new(
        Grammar::new(GrammarOptions {
            language_id: name,
            encoded_language_id,
            language: vscode_language(name),
            highlights: &highlights,
        })
        .expect("queries compile"),
    )
}

fn typescript() -> Arc<Grammar> {
    static GRAMMAR: OnceLock<Arc<Grammar>> = OnceLock::new();
    GRAMMAR
        .get_or_init(|| vscode_grammar("typescript", 1))
        .clone()
}

fn ini() -> Arc<Grammar> {
    static GRAMMAR: OnceLock<Arc<Grammar>> = OnceLock::new();
    GRAMMAR.get_or_init(|| vscode_grammar("ini", 3)).clone()
}

fn parsed(grammar: Arc<Grammar>, text: &TextBuffer) -> TreeSitterTree {
    let tree = TreeSitterTree::new(grammar, 1).expect("parser");
    update(&tree, text, 1);
    tree
}

/// The update of a parse that no newer version stopped.
fn update(tree: &TreeSitterTree, text: &dyn TextSource, version_id: u64) -> TreeParseUpdate {
    tree.parse(text, version_id)
        .expect("the parse succeeds")
        .expect("no newer version")
}

fn sexp(tree: &TreeSitterTree) -> String {
    tree.parsed().expect("tree").tree().root_node().to_sexp()
}

fn whole(text: &TextBuffer) -> TextRange {
    TextRange::new(Point::new(0, 0), end_of(text))
}

fn end_of(text: &TextBuffer) -> Point {
    text.position_at(text.len())
}

fn get_tokens_in_range(
    tree: &TreeSitterTree,
    text: &TextBuffer,
    range: TextRange,
    start: usize,
    end: usize,
) -> Vec<TokenUpdate> {
    let tokens = tree
        .parsed()
        .expect("tree")
        .tokenize(text, range, start, end)
        .expect("tokens");
    range_tokens_as_updates(start, &tokens_with_metadata(&tokens, |_, _, _| 0), None)
}

fn verify_tokens(tokens: &[TokenUpdate]) {
    for pair in tokens.windows(2) {
        assert_eq!(
            pair[0].start_offset_inclusive + pair[0].length,
            pair[1].start_offset_inclusive
        );
    }
}

fn tokens_content_size(tokens: &[TokenUpdate]) -> usize {
    tokens
        .last()
        .map_or(0, |token| token.start_offset_inclusive + token.length)
}

fn assert_tokens(content: &str, end: (usize, usize), expected: usize) {
    let text = TextBuffer::new(content);
    let tree = parsed(typescript(), &text);
    let tokens = get_tokens_in_range(
        &tree,
        &text,
        TextRange::new(Point::new(0, 0), Point::new(end.0, end.1)),
        0,
        text.len(),
    );
    verify_tokens(&tokens);
    assert_eq!(tokens.len(), expected);
    assert_eq!(tokens_content_size(&tokens), content.len());
}

/// Line `row` with its line break removed.
fn delete_line(text: &TextBuffer, row: usize) -> (TextBuffer, ContentChange) {
    replace(text, text.offset_at(Point::new(row, 0)), text.line_length(row) + 1, "")
}

fn replace(
    text: &TextBuffer,
    range_offset: usize,
    range_length: usize,
    insert: &str,
) -> (TextBuffer, ContentChange) {
    let range = TextRange::new(
        text.position_at(range_offset),
        text.position_at(range_offset + range_length),
    );
    let mut content = text.text().to_owned();
    content.replace_range(range_offset..range_offset + range_length, insert);
    (
        TextBuffer::new(content),
        ContentChange {
            range,
            range_offset,
            range_length,
            text: insert.to_owned(),
        },
    )
}

#[test]
fn grammars_load() {
    for name in ["css", "ini", "regex", "typescript"] {
        let language = vscode_language(name);
        assert!(language.node_kind_count() > 0, "{name}");
        let mut parser = take_parser(&language).expect("parser");
        assert!(parser.parse("a", None).is_some(), "{name}");
        release_parser(parser);
    }
}

#[test]
fn language_outlives_the_store_that_loaded_it() {
    let language = vscode_language("ini");
    for _ in 0..2 {
        let mut parser = take_parser(&language).expect("parser");
        let tree = parser.parse("[section]\nkey=value\n", None).expect("tree");
        assert!(!tree.root_node().has_error());
        release_parser(parser);
    }
}

#[test]
fn tree_and_grammar_cross_threads() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<TreeSitterTree>();
    assert_send_sync::<Grammar>();
    let text = TextBuffer::new("let x = 1;");
    let tree = Arc::new(TreeSitterTree::new(typescript(), 1).expect("parser"));
    let parse = std::thread::spawn({
        let tree = tree.clone();
        move || update(&tree, &text, 1)
    });
    assert_eq!(parse.join().expect("thread").version_id, 1);
}

#[test]
fn three_changes_come_back_to_back() {
    let v1 = TextBuffer::new("/**\n**/\nclass x {\n}\n\n\n\n\nclass y {\n}");
    let tree = parsed(typescript(), &v1);
    let (v2, change2) = delete_line(&v1, 6);
    tree.handle_content_change(&[change2], 2);
    let (v3, change3) = delete_line(&v2, 5);
    tree.handle_content_change(&[change3], 3);
    let (v4, change4) = delete_line(&v3, 4);
    tree.handle_content_change(&[change4], 4);
    assert!(tree.parse(&v2, 2).expect("no failure").is_none());
    let change = update(&tree, &v4, 4);
    assert_eq!(change.version_id, 4);
    assert_eq!(change.ranges.len(), 1);
    // Upstream asserts 0 to 32, the whole document: the port keeps the gap between the two classes (port/notes.md,
    // "Changed ranges over the whole tree").
    assert_eq!(change.ranges[0].new_range_start_offset, 19);
    assert_eq!(change.ranges[0].new_range_end_offset, 21);
    assert_eq!(change.ranges[0].new_range.start.row, 3);
    assert_eq!(change.ranges[0].new_range.end.row, 5);
    assert_eq!(sexp(&tree), sexp(&parsed(typescript(), &v4)));
}

#[test]
fn a_parse_of_an_older_version_returns_nothing() {
    let v1 = TextBuffer::new("let a = 1;");
    let tree = parsed(typescript(), &v1);
    let (v2, change) = replace(&v1, 8, 1, "22");
    tree.handle_content_change(&[change], 2);
    assert!(tree.parse(&v1, 1).expect("no failure").is_none());
    assert_eq!(tree.parsed().expect("tree").version_id(), 1);
    assert_eq!(update(&tree, &v2, 2).version_id, 2);
    assert_eq!(sexp(&tree), sexp(&parsed(typescript(), &v2)));
}

#[test]
fn an_edit_changes_only_its_statement() {
    let v1 = TextBuffer::new("let a = 1;\nlet b = 2;\nlet c = 3;\n");
    let tree = parsed(typescript(), &v1);
    let (v2, change) = replace(&v1, 19, 1, "42");
    tree.handle_content_change(&[change], 2);
    let update = update(&tree, &v2, 2);
    assert!(
        update
            .ranges
            .iter()
            .all(|range| range.new_range.start.row == 1 && range.new_range.end.row == 1),
        "{:?}",
        update.ranges
    );
}

/// `(?<` then `=` under an error root: regex.scm's look-behind pattern spans the two, both children of the root.
#[test]
fn a_change_under_an_error_root_is_the_whole_document() {
    let v1 = TextBuffer::new("(?<");
    let tree = parsed(vscode_grammar("regex", 4), &v1);
    let (v2, change) = replace(&v1, 3, 0, "=");
    tree.handle_content_change(&[change], 2);
    let update = update(&tree, &v2, 2);
    let ranges: Vec<_> =
        update.ranges.iter().map(|range| (range.new_range_start_offset, range.new_range_end_offset)).collect();
    assert_eq!(ranges, [(0, 4)]);
}

#[test]
fn input_edit_ends_where_the_inserted_text_ends() {
    let change = ContentChange {
        range: TextRange::new(Point::new(2, 3), Point::new(4, 1)),
        range_offset: 20,
        range_length: 9,
        text: "ab\ncde".to_owned(),
    };
    let edit = input_edit(&change);
    assert_eq!(
        (edit.start_byte, edit.old_end_byte, edit.new_end_byte),
        (20, 29, 26)
    );
    assert_eq!(edit.new_end_position, Point::new(3, 3));
    assert_eq!(point_after(Point::new(1, 4), "xy"), Point::new(1, 6));
}

#[test]
fn file_single_line_file() {
    assert_tokens("console.log('x');", (0, 17), 9);
}

#[test]
fn file_with_new_lines_at_beginning_and_end() {
    assert_tokens("\nconsole.log('x');\n", (2, 0), 11);
}

#[test]
fn file_with_new_lines_at_beginning_and_end_crlf() {
    assert_tokens("\r\nconsole.log('x');\r\n", (2, 0), 11);
}

#[test]
fn file_with_empty_lines_in_the_middle() {
    assert_tokens("\nconsole.log('x');\n\nconsole.log('7');\n", (4, 0), 21);
}

#[test]
fn file_with_empty_lines_in_the_middle_crlf() {
    assert_tokens(
        "\r\nconsole.log('x');\r\n\r\nconsole.log('7');\r\n",
        (4, 0),
        21,
    );
}

#[test]
fn file_with_non_empty_lines_that_match_no_scopes() {
    assert_tokens("console.log('x');\n;\n{\n}\n", (4, 0), 16);
}

#[test]
fn file_with_non_empty_lines_that_match_no_scopes_crlf() {
    assert_tokens("console.log('x');\r\n;\r\n{\r\n}\r\n", (4, 0), 16);
}

#[test]
fn file_with_tree_sitter_token_that_spans_multiple_lines() {
    assert_tokens("/**\n**/\n\nconsole.log('x');\n\n", (5, 0), 12);
}

#[test]
fn file_with_tree_sitter_token_that_spans_multiple_lines_crlf() {
    assert_tokens("/**\r\n**/\r\n\r\nconsole.log('x');\r\n\r\n", (5, 0), 12);
}

#[test]
fn file_with_tabs() {
    assert_tokens(
        "function x() {\n\treturn true;\n}\n\nclass Y {\n\tprivate z = false;\n}",
        (6, 0),
        30,
    );
}

#[test]
fn file_with_tabs_crlf() {
    assert_tokens(
        "function x() {\r\n\treturn true;\r\n}\r\n\r\nclass Y {\r\n\tprivate z = false;\r\n}",
        (6, 0),
        30,
    );
}

#[test]
fn template_string() {
    assert_tokens("`t ${6}`", (0, 7), 6);
}

#[test]
fn many_nested_scopes() {
    let content = r#"y = new x(ttt({
	message: '{0} i\n\n [commandName]({1}).',
	args: ['Test', `command:${openSettingsCommand}?${encodeURIComponent('["SettingName"]')}`],
	// To make sure the translators don't break the link
	comment: ["{Locked=']({'}"]
}));"#;
    assert_eq!(content.len(), 238);
    assert_tokens(content, (5, 4), 65);
}

#[test]
fn viewport_guess_tokenizes_content_after_its_context() {
    let text = TextBuffer::new("class A {\n\tm() {\n\t\treturn 1;\n\t}\n}\n");
    let tree = TreeSitterTree::new(typescript(), 1).expect("parser");
    let guessed = tree
        .force_parse_and_tokenize_content(&text, 2, "\t\treturn 1;")
        .expect("tokens");
    assert_eq!(
        guessed.tokens.last().expect("token").end_offset,
        "\t\treturn 1;".len()
    );
    assert!(
        guessed.tokens.iter().any(|token| token
            .scopes
            .iter()
            .any(|scope| scope.starts_with("keyword.control"))),
        "{:?}",
        guessed.tokens
    );
}

struct LineChunks {
    text: TextBuffer,
    furthest_read: AtomicUsize,
    on_first_read: Mutex<Option<(Sender<()>, Receiver<()>)>>,
}

impl TextSource for LineChunks {
    fn len(&self) -> usize {
        self.text.len()
    }

    fn line_count(&self) -> usize {
        self.text.line_count()
    }

    fn line_length(&self, row: usize) -> usize {
        self.text.line_length(row)
    }

    fn line_content(&self, row: usize) -> &str {
        self.text.line_content(row)
    }

    fn offset_at(&self, position: Point) -> usize {
        self.text.offset_at(position)
    }

    fn position_at(&self, offset: usize) -> Point {
        self.text.position_at(offset)
    }

    fn chunk_at(&self, offset: usize) -> &[u8] {
        if let Some((started, edited)) = lock(&self.on_first_read).take() {
            started.send(()).expect("test waits");
            edited.recv().expect("test edits");
        }
        self.furthest_read.fetch_max(offset, Ordering::Relaxed);
        let rest = self.text.chunk_at(offset);
        let end = rest
            .iter()
            .position(|&byte| byte == b'\n')
            .map_or(rest.len(), |line_break| line_break + 1);
        &rest[..end]
    }

    fn eol(&self) -> &str {
        self.text.eol()
    }
}

#[test]
fn an_edit_stops_a_running_parse() {
    let text_model = read_string(format!(
        "{}/src/vs/editor/common/model/textModel.ts",
        env!("VSCODE_SRC")
    ));
    let v1 = TextBuffer::new(text_model.repeat(4));
    let (v2, change) = replace(&v1, 0, 0, "// edited\n");
    let tree = Arc::new(TreeSitterTree::new(typescript(), 1).expect("parser"));
    let (started_sender, started) = channel();
    let (edited, edited_receiver) = channel();
    let source = LineChunks {
        text: v1.clone(),
        furthest_read: AtomicUsize::new(0),
        on_first_read: Mutex::new(Some((started_sender, edited_receiver))),
    };
    let parse = std::thread::spawn({
        let tree = tree.clone();
        move || {
            let update = tree.parse(&source, 1).expect("no failure");
            (update, source.furthest_read.into_inner(), Instant::now())
        }
    });
    started.recv().expect("parse starts");
    tree.handle_content_change(&[change], 2);
    let edited_at = Instant::now();
    edited.send(()).expect("parse waits");
    let (stopped, furthest_read, returned_at) = parse.join().expect("thread");
    assert!(stopped.is_none());
    assert!(
        furthest_read < v1.len() / 64,
        "read up to {furthest_read} of {}",
        v1.len()
    );
    assert!(
        returned_at.duration_since(edited_at) < Duration::from_millis(250),
        "{:?}",
        returned_at.duration_since(edited_at)
    );
    assert!(tree.parsed().is_none());

    let update = update(&tree, &v2, 2);
    assert_eq!(update.version_id, 2);
    assert_eq!(update.tree.version_id(), 2);
    assert_eq!(update.ranges[0].new_range_end_offset, v2.len());
    assert!(!update.tree.tree().root_node().has_error());
}

#[test]
fn guesses_and_queries_never_wait_for_a_parse() {
    let text = TextBuffer::new("class A {\n\tm() {\n\t\treturn 1;\n\t}\n}\n");
    let tree = Arc::new(parsed(typescript(), &text));
    let running_parse = lock(&tree.state);
    let (done, finished) = channel();
    std::thread::spawn({
        let tree = tree.clone();
        let text = text.clone();
        move || {
            let guessed = tree.force_parse_and_tokenize_content(&text, 2, "\t\treturn 1;");
            let tokens = tree
                .parsed()
                .and_then(|parsed| parsed.tokenize(&text, whole(&text), 0, text.len()));
            done.send((guessed.is_some(), tokens.is_some()))
                .expect("test waits");
        }
    });
    assert_eq!(
        finished
            .recv_timeout(Duration::from_secs(30))
            .expect("no wait"),
        (true, true)
    );
    drop(running_parse);
}

/// An INI file of `sections` sections of 7 lines each, as flat as a large TOML file's tables.
fn ini_file(sections: usize) -> String {
    let mut text = String::new();
    for index in 0..sections {
        text.push_str(&format!(
            "[section{index}]\nname = crate{index}\nversion = 0.{index}.0\nsource = registry+https://github.com/rust-lang/crates.io-index\nchecksum = {index:064x}\ndependencies = libc, rand_core\n\n"
        ));
    }
    text
}

fn row_tokens(tree: &ParsedTree, text: &TextBuffer, row: usize) -> Vec<(usize, Vec<Arc<str>>)> {
    let start = text.offset_at(Point::new(row, 0));
    let end = start + text.line_length(row);
    let range = TextRange::new(Point::new(row, 0), Point::new(row, text.line_length(row)));
    tree.tokenize(text, range, start, end)
        .expect("tokens")
        .into_iter()
        .map(|token| (token.end_offset, token.scopes))
        .collect()
}

#[test]
fn keystrokes_at_a_line_start_in_a_large_ini_document_retokenize_only_their_section() {
    const SECTION_LINES: usize = 7;
    let mut text = TextBuffer::new(ini_file(2048));
    let tree = parsed(ini(), &text);
    let header = 1024 * SECTION_LINES;
    let mut version = 1;
    for row in [header, header + 1, header + 3, header + 5] {
        for keystroke in 0..4 {
            let offset = text.offset_at(Point::new(row, 0));
            let (next, change) = if keystroke % 2 == 0 {
                replace(&text, offset, 0, "x")
            } else {
                replace(&text, offset, 1, "")
            };
            let before = tree.parsed().expect("tree");
            let previous = std::mem::replace(&mut text, next);
            version += 1;
            tree.handle_content_change(&[change], version);
            let update = update(&tree, &text, version);
            assert!(
                update.ranges.iter().all(|range| {
                    range.new_range.start.row >= header - SECTION_LINES
                        && range.new_range.end.row <= header + SECTION_LINES
                }),
                "keystroke {keystroke} at row {row}: {:?}",
                update.ranges
            );
            let reported = |row: usize| {
                update
                    .ranges
                    .iter()
                    .any(|range| range.new_range.start.row <= row && range.new_range.end.row >= row)
            };
            for unreported in
                (row - 2 * SECTION_LINES..row + 2 * SECTION_LINES).filter(|&row| !reported(row))
            {
                assert_eq!(
                    row_tokens(&before, &previous, unreported),
                    row_tokens(&update.tree, &text, unreported),
                    "keystroke {keystroke} at row {row} changed the tokens of row {unreported}"
                );
            }
        }
    }
}
