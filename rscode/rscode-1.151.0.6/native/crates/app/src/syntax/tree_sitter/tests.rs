use std::path::{Path, PathBuf};

use config::service::Settings;
use serde_json::Value;
use treesitter::{TokenUpdate, tokens_with_metadata};

use super::*;
use crate::editor::{EditorGroup, OpenEditor, Position, TextDocument};
use crate::languages::Languages;
use crate::languages::grammars::tests::settings;
use crate::syntax::Tokenization;
use crate::theme::load_theme;

const PREFER_TREE_SITTER: &str = r#"{ "editor.experimental.preferTreeSitter.css": true, "editor.experimental.preferTreeSitter.ini": true, "editor.experimental.preferTreeSitter.regex": true, "editor.experimental.preferTreeSitter.typescript": true }"#;

fn extensions() -> Vec<exthost::scan::ScannedExtension> {
    exthost::scan::scan_builtin_extensions(&Path::new(env!("VSCODE_SRC")).join("extensions")).unwrap()
}

fn typescript(languages: &Languages, settings: &Settings, text: &str) -> TextDocument {
    TextDocument::from_text("file", Path::new("/file1.ts"), text, "utf8".into(), Some("typescript"), languages, settings)
}

/// The backend's loop run inline, each step's result taken as the main thread takes it.
fn run_jobs(document: &TextDocument) -> usize {
    let mut steps = 0;
    while let Some(job) = document.tokens.next_tree_sitter_job() {
        document.tokens.accept_tree_sitter_result(&document.lines, job.run());
        steps += 1;
    }
    steps
}

/// `getTokensInRange` from the model's start to `end` (row, column), up to the model's end offset.
fn tokens_in_range(document: &TextDocument, end: (usize, usize)) -> Vec<TokenUpdate> {
    let parsed = document.tokens.tree_sitter_tree().expect("the tree of the model's version");
    let text = LinesText::new(&document.lines);
    let range = TextRange::new(Point::new(0, 0), Point::new(end.0, end.1));
    let end = text.len();
    let tokens = parsed.tokenize(&text, range, 0, end).expect("tokens");
    range_tokens_as_updates(0, &tokens_with_metadata(&tokens, |_, _, _| 0), None)
}

/// `verifyTokens` and the token count and content size of each "File ..." test, the content size without the
/// `\r`s the model's mirror leaves out.
fn assert_tokens(content: &str, end: (usize, usize), expected: usize) {
    let languages = Languages::new(&extensions());
    let settings = settings("file", PREFER_TREE_SITTER);
    let document = typescript(&languages, &settings, content);
    assert!(document.tokens.is_tree_sitter());
    run_jobs(&document);
    let tokens = tokens_in_range(&document, end);
    for pair in tokens.windows(2) {
        assert_eq!(pair[0].start_offset_inclusive + pair[0].length, pair[1].start_offset_inclusive);
    }
    assert_eq!(tokens.len(), expected);
    let last = tokens.last().unwrap();
    assert_eq!(last.start_offset_inclusive + last.length, content.replace('\r', "").len());
}

/// The tokens of line `line` as the editor reads them: start, end, scopes, standard type and whether their brackets
/// pair.
fn scoped_tokens(document: &TextDocument, line: usize) -> Vec<(usize, usize, Vec<String>, StandardTokenType, bool)> {
    document.tokens.tokenize_to(&document.lines, line);
    let store = document.tokens.lines.borrow();
    store.tokens[line].iter().map(|token| (token.start, token.end, token.scopes.names().iter().map(|name| name.to_string()).collect(), token.token_type, token.balanced_brackets)).collect()
}

fn line_tokens(document: &TextDocument) -> Vec<Vec<(usize, usize, Vec<String>, StandardTokenType, bool)>> {
    (0..document.lines.len()).map(|line| scoped_tokens(document, line)).collect()
}

fn select(editor: &mut OpenEditor, start: Position, end: Position) {
    editor.move_to(start, false);
    editor.move_to(end, true);
}

/// treeSitterTokenizationFeature.test.ts "Three changes come back to back": the parse after three edits is of
/// version 4. Its one changed range is the blank lines between the classes, where 1.148 names the whole document
/// (port/notes.md "Tree-sitter core").
#[test]
fn three_changes_come_back_to_back() {
    let languages = Languages::new(&extensions());
    let settings = settings("three-changes", PREFER_TREE_SITTER);
    let mut group = EditorGroup::default();
    group.open(typescript(&languages, &settings, "/**\n**/\nclass x {\n}\n\n\n\n\nclass y {\n}"), false);
    let editor = group.active_mut().unwrap();
    run_jobs(&editor.document());
    for line in [6, 5, 4] {
        select(editor, Position::new(line, 0), Position::new(line + 1, 0));
        editor.delete_right().unwrap();
    }
    let job = editor.document().tokens.next_tree_sitter_job().expect("a parse");
    let result = job.run();
    let Outcome::Parsed { update: Some(update), .. } = &result.outcome else { panic!("a parse of the model's version") };
    assert_eq!(update.version_id, 4);
    assert_eq!(update.ranges.len(), 1);
    assert_eq!((update.ranges[0].new_range_start_offset, update.ranges[0].new_range_end_offset), (19, 21));
    assert_eq!((update.ranges[0].new_range.start.row + 1, update.ranges[0].new_range.end.row + 1), (4, 6));
}

#[test]
fn file_with_tabs_crlf() {
    assert_tokens("function x() {\r\n\treturn true;\r\n}\r\n\r\nclass Y {\r\n\tprivate z = false;\r\n}", (6, 0), 30);
}

#[test]
fn many_nested_scopes() {
    assert_tokens("y = new x(ttt({\n\tmessage: '{0} i\\n\\n [commandName]({1}).',\n\targs: ['Test', `command:${openSettingsCommand}?${encodeURIComponent('[\"SettingName\"]')}`],\n\t// To make sure the translators don't break the link\n\tcomment: [\"{Locked=']({'}\"]\n}));", (5, 4), 65);
}

/// Edits reach the tree and the offset store: after the loop the lines' tokens equal those of the text opened anew.
#[test]
fn edits_leave_the_tokens_of_a_fresh_parse() {
    let languages = Languages::new(&extensions());
    let settings = settings("edits", PREFER_TREE_SITTER);
    let mut group = EditorGroup::default();
    group.open(typescript(&languages, &settings, "class A {\n\tm() { return 'a'; }\n}\nlet b = 1;\n"), false);
    let editor = group.active_mut().unwrap();
    run_jobs(&editor.document());
    editor.move_to(Position::new(1, 0), false);
    editor.type_text("/* ").unwrap();
    select(editor, Position::new(3, 0), Position::new(3, 3));
    editor.type_text("const").unwrap();
    editor.move_to(Position::new(2, 1), false);
    editor.type_text(" */\n// done").unwrap();
    run_jobs(&editor.document());
    let text = editor.document().lines.join("\n");
    let fresh = typescript(&languages, &settings, &text);
    run_jobs(&fresh);
    assert_eq!(line_tokens(&editor.document()), line_tokens(&fresh));
    assert!(line_tokens(&fresh)[1][0].2.iter().any(|scope| scope.starts_with("comment")), "the inserted comment opener is a comment");
}

/// Edits after multi-byte characters reach the tree at their byte offsets: the tokens equal a fresh parse's.
#[test]
fn edits_after_multi_byte_characters_leave_the_tokens_of_a_fresh_parse() {
    let languages = Languages::new(&extensions());
    let settings = settings("multi-byte", PREFER_TREE_SITTER);
    let mut group = EditorGroup::default();
    group.open(typescript(&languages, &settings, "let é = 'ü';
let 😀 = 1;
"), false);
    let editor = group.active_mut().unwrap();
    run_jobs(&editor.document());
    editor.move_to(Position::new(0, 11), false);
    editor.type_text(" + 'x'").unwrap();
    editor.move_to(Position::new(1, 6), false);
    editor.type_text("é; // 😀").unwrap();
    run_jobs(&editor.document());
    let fresh = typescript(&languages, &settings, &editor.document().lines.join("\n"));
    run_jobs(&fresh);
    assert_eq!(line_tokens(&editor.document()), line_tokens(&fresh));
}

const VALUE_OF_FOO: Position = Position { line: 1, column: 12 };

/// A document whose `foo` takes `entity.name.function.ts` from the kind of its value, with no semicolon: no node
/// below the root strictly holds a change of the value.
fn a_constant_between_statements(languages: &Languages, settings: &Settings) -> EditorGroup {
    let mut group = EditorGroup::default();
    group.open(typescript(languages, settings, "let a = 0\nconst foo = 1\nlet b = 0\n"), false);
    run_jobs(&group.active_mut().unwrap().document());
    group
}

fn assert_tokens_of_a_fresh_parse(editor: &OpenEditor, languages: &Languages, settings: &Settings, step: &str) {
    run_jobs(&editor.document());
    let fresh = typescript(languages, settings, &editor.document().lines.join("\n"));
    run_jobs(&fresh);
    assert_eq!(line_tokens(&editor.document()), line_tokens(&fresh), "after {step}");
}

/// A capture that depends on a sibling: typing an arrow function as the value changes the scopes of the name.
#[test]
fn typing_an_arrow_function_value_retokenizes_its_name() {
    let languages = Languages::new(&extensions());
    let settings = settings("arrow-typed", PREFER_TREE_SITTER);
    let mut group = a_constant_between_statements(&languages, &settings);
    let editor = group.active_mut().unwrap();
    editor.move_to(VALUE_OF_FOO, false);
    for (typed, character) in ["x", " ", "=", ">", " "].into_iter().enumerate() {
        editor.type_text(character).unwrap();
        assert_tokens_of_a_fresh_parse(editor, &languages, &settings, &format!("{:?}", &"x => "[..=typed]));
    }
    assert!(scoped_tokens(&editor.document(), 1).iter().any(|token| token.2.iter().any(|scope| scope == "entity.name.function.ts")), "`foo` names a function");
}

#[test]
fn replacing_a_value_by_an_arrow_function_retokenizes_its_name() {
    let languages = Languages::new(&extensions());
    let settings = settings("arrow-replaced", PREFER_TREE_SITTER);
    let mut group = a_constant_between_statements(&languages, &settings);
    let editor = group.active_mut().unwrap();
    select(editor, VALUE_OF_FOO, Position::new(1, 13));
    editor.type_text("() => 1").unwrap();
    assert_tokens_of_a_fresh_parse(editor, &languages, &settings, "the replace");
}

#[test]
fn undoing_an_arrow_function_value_retokenizes_its_name() {
    let languages = Languages::new(&extensions());
    let settings = settings("arrow-undone", PREFER_TREE_SITTER);
    let mut group = a_constant_between_statements(&languages, &settings);
    let editor = group.active_mut().unwrap();
    select(editor, VALUE_OF_FOO, Position::new(1, 13));
    editor.type_text("() => 1").unwrap();
    // The undo starts from the tokens of a fresh parse, `foo` a function: a name the replace left stale would
    // hide one the undo leaves stale.
    {
        let mut document = editor.document_mut();
        let document = &mut *document;
        document.tokens.force_retokenize(&document.lines);
    }
    assert_tokens_of_a_fresh_parse(editor, &languages, &settings, "the forced tokenization");
    editor.undo().unwrap();
    assert_eq!(editor.document().lines[1], "const foo = 1");
    assert_tokens_of_a_fresh_parse(editor, &languages, &settings, "the undo");
}

/// A result made for a version the model has left is dropped; the next steps parse the current text.
#[test]
fn a_result_of_an_older_version_is_dropped() {
    let languages = Languages::new(&extensions());
    let settings = settings("stale", PREFER_TREE_SITTER);
    let mut group = EditorGroup::default();
    group.open(typescript(&languages, &settings, "let a = 'x';\nlet b = 2;\n"), false);
    let editor = group.active_mut().unwrap();
    let start = editor.document().tokens.next_tree_sitter_job().unwrap();
    editor.document().tokens.accept_tree_sitter_result(&editor.document().lines, start.run());
    let parse = editor.document().tokens.next_tree_sitter_job().unwrap();
    let result = parse.run();
    editor.move_to(Position::new(1, 0), false);
    editor.type_text("// ").unwrap();
    let accepted = editor.document().tokens.accept_tree_sitter_result(&editor.document().lines, result).unwrap();
    assert!(accepted.current && accepted.rows.is_empty(), "no line takes the tokens of the version before the edit");
    assert!(editor.document().tokens.tree_sitter_tree().is_none(), "the tree is of the version before the edit");
    run_jobs(&editor.document());
    let fresh = typescript(&languages, &settings, &editor.document().lines.join("\n"));
    run_jobs(&fresh);
    assert_eq!(line_tokens(&editor.document()), line_tokens(&fresh));
}

/// treeSitterTokenizationImpl.ts `hasTokens`: accurate while no edit came after the last accurate tokens, before the
/// first parse too; an edit makes its lines wait for the parse.
#[test]
fn lines_are_accurate_until_an_edit_waits_for_its_parse() {
    let languages = Languages::new(&extensions());
    let settings = settings("accurate", PREFER_TREE_SITTER);
    let mut group = EditorGroup::default();
    group.open(typescript(&languages, &settings, "let a = 1;\nlet b = 2;\n"), false);
    let editor = group.active_mut().unwrap();
    assert!(editor.document().tokens.has_accurate_tokens_for_line(&editor.document().lines, 0), "before the first parse");
    run_jobs(&editor.document());
    editor.move_to(Position::new(1, 0), false);
    editor.type_text("// ").unwrap();
    assert!(!editor.document().tokens.has_accurate_tokens_for_line(&editor.document().lines, 1), "the edited line waits");
    run_jobs(&editor.document());
    assert!(editor.document().tokens.has_accurate_tokens_for_line(&editor.document().lines, 1));
}

/// A backend that failed runs no step again, so nothing would drain an edit it queued: it queues none, and its
/// line starts and version follow the text.
#[test]
fn a_failed_backend_queues_no_edits() {
    let settings = settings("failed", PREFER_TREE_SITTER);
    let grammar = crate::languages::tree_sitter_grammar("typescript", &settings).unwrap();
    let mut lines = vec!["let a = 1;".to_string(), "let b = 2;".to_string()];
    let mut backend = TreeSitterBackend::new(grammar, &lines);
    let mut edit = |backend: &mut TreeSitterBackend| {
        lines[0].insert(0, 'x');
        backend.accept_edit(&lines, 0, 0, "", "x");
    };
    edit(&mut backend);
    assert_eq!((backend.pending.len(), backend.shifts.len()), (1, 1), "an edit waits for the first step");
    backend.accept(TreeSitterResult { id: backend.id, version: 1, outcome: Outcome::Failed("the grammar did not load".into()) });
    for _ in 0..100 {
        edit(&mut backend);
    }
    assert_eq!((backend.pending.len(), backend.shifts.len()), (0, 0));
    assert!(backend.next_job().is_none());
    assert_eq!((backend.version, backend.offsets.start(1), backend.text_length), (102, 112, 122));
}

/// A result of a backend swapped out ends its loop and changes nothing.
#[test]
fn a_result_of_a_swapped_out_backend_ends_its_loop() {
    let languages = Languages::new(&extensions());
    let settings = settings("swapped", PREFER_TREE_SITTER);
    let document = typescript(&languages, &settings, "let a = 1;\n");
    let job = document.tokens.next_tree_sitter_job().unwrap();
    let swapped = typescript(&languages, &settings, "let a = 1;\n");
    let accepted = swapped.tokens.accept_tree_sitter_result(&swapped.lines, job.run()).unwrap();
    assert!(!accepted.current && accepted.rows.is_empty());
    assert!(Tokenization::new(None).accept_tree_sitter_result(&swapped.lines, swapped.tokens.next_tree_sitter_job().unwrap().run()).is_none(), "a document no longer tokenized by tree-sitter takes nothing");
}

/// The lines in view are tokenized first, a chunk of at most 1000 lines per step.
#[test]
fn the_viewport_is_tokenized_first_in_chunks_of_1000_lines() {
    let languages = Languages::new(&extensions());
    let settings = settings("viewport", PREFER_TREE_SITTER);
    let text: String = (0..3500).map(|line| format!("let v{line} = '{line}';\n")).collect();
    let document = typescript(&languages, &settings, &text);
    document.tokens.tokenize_viewport(&document.lines, 2600, 2640);
    let start = document.tokens.accept_tree_sitter_result(&document.lines, document.tokens.next_tree_sitter_job().unwrap().run()).unwrap();
    assert_eq!(start.rows, [(2600, 2640)], "the guess covers the lines in view");
    let mut chunks = Vec::new();
    while let Some(job) = document.tokens.next_tree_sitter_job() {
        chunks.extend(document.tokens.accept_tree_sitter_result(&document.lines, job.run()).unwrap().rows);
    }
    assert!(chunks[0].0 <= 2600 && chunks[0].1 >= 2640, "the first chunk holds the viewport: {chunks:?}");
    assert!(chunks.len() >= 4 && chunks.iter().all(|(first, last)| last - first <= 1000), "{chunks:?}");
    assert!(document.tokens.has_accurate_tokens_for_line(&document.lines, 3499));
}

/// A theme change recolors from the stored scopes: no step of the loop runs again.
#[test]
fn a_theme_change_recolors_without_parsing_again() {
    let extensions = extensions();
    let languages = Languages::new(&extensions);
    let settings = settings("theme", PREFER_TREE_SITTER);
    let document = typescript(&languages, &settings, "class A {}\n");
    run_jobs(&document);
    let dark = load_theme(&extensions, "Dark Modern").unwrap();
    let light = load_theme(&extensions, "Light Modern").unwrap();
    let dark_runs = document.tokens.highlights(&dark, &languages, &document.lines, 0, 4, crate::syntax::BracketPairColorization::default());
    let light_runs = document.tokens.highlights(&light, &languages, &document.lines, 0, 4, crate::syntax::BracketPairColorization::default());
    assert_ne!(dark_runs, light_runs);
    assert!(document.tokens.next_tree_sitter_job().is_none());
    let keyword = &scoped_tokens(&document, 0)[0].2;
    assert_eq!(keyword.last().map(String::as_str), Some("storage.type.ts"), "the scopes of `class`");
    let keyword = textmate::ScopeStack::from_names(&keyword.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(dark.tokens.color_map()[dark.tokens.style(&keyword).foreground], "#569CD6");
}

/// The brackets the highlights query captures pair; those of a string do not.
#[test]
fn bracket_captures_pair_and_others_do_not() {
    let extensions = extensions();
    let languages = Languages::new(&extensions);
    let settings = settings("brackets", PREFER_TREE_SITTER);
    let document = typescript(&languages, &settings, "f((1), '(');\n");
    run_jobs(&document);
    let theme = load_theme(&extensions, "Dark Modern").unwrap();
    assert!(document.tokens.bracket_match(&theme, &languages, &document.lines, (0, 2)).is_some());
    let tokens = scoped_tokens(&document, 0);
    let opening = tokens.iter().find(|token| token.0 <= 2 && 2 < token.1).unwrap();
    assert!(opening.4, "the captured parenthesis pairs");
    let string = tokens.iter().find(|token| token.0 <= 8 && 8 < token.1).unwrap();
    assert!(!string.4 && string.3 == StandardTokenType::String, "the parenthesis in the string does not");
}

/// themes.test.contribution.ts `captureTreeSitterSyntaxTokens` over every colorize-tests fixture gives the
/// colorize-tree-sitter-results reference's tokens, captures and, in each default theme, colors.
#[test]
fn colorize_tree_sitter_fixtures_match_the_reference() {
    let extensions = extensions();
    let languages = Languages::new(&extensions);
    let settings = settings("colorize", PREFER_TREE_SITTER);
    let themes = crate::theme::default_themes(&extensions);
    let tests = Path::new(env!("VSCODE_SRC")).join("extensions/vscode-colorize-tests/test");
    let mut fixtures: Vec<PathBuf> = std::fs::read_dir(tests.join("colorize-fixtures")).unwrap().map(|entry| entry.unwrap().path()).collect();
    fixtures.sort();
    let mut failures = Vec::new();
    let mut compared = 0;
    for fixture in &fixtures {
        let name = fixture.file_name().unwrap().to_string_lossy();
        let results = tests.join("colorize-tree-sitter-results").join(format!("{}.json", name.replacen('.', "_", 1)));
        let Ok(results) = std::fs::read_to_string(&results) else { continue };
        let expected: Vec<Value> = serde_json::from_str(&results).unwrap();
        let content = std::fs::read_to_string(fixture).unwrap();
        let language = languages.language_of(fixture, content.split(['\r', '\n']).next().unwrap());
        let actual = capture_syntax_tokens(crate::languages::tree_sitter_grammar(language, &settings), &content, &themes).unwrap();
        compared += usize::from(!expected.is_empty());
        for index in 0..expected.len().max(actual.len()) {
            let (Some(want), Some(got)) = (expected.get(index), actual.get(index)) else {
                failures.push(format!("{name}: {} tokens, the reference has {}", actual.len(), expected.len()));
                break;
            };
            if want["c"] != got["c"] || want["t"] != got["t"] {
                failures.push(format!("{name}: token {index}: expected {} {}, got {} {}", want["c"], want["t"], got["c"], got["t"]));
                break;
            }
            for (theme, explanation) in want["r"].as_object().unwrap() {
                let Some(explanation) = explanation.as_str() else { continue };
                let color = |explanation: &str| explanation.rsplit(": ").next().unwrap().to_uppercase();
                let got_color = got["r"][theme].as_str().map(color);
                if got_color.as_deref() != Some(color(explanation).as_str()) {
                    failures.push(format!("{name}: token {index} {} in {theme}: expected {explanation}, got {:?}", want["c"], got["r"][theme]));
                }
            }
        }
    }
    assert!(compared >= 18, "{compared} fixtures with tokens");
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures.join("\n"));
}

/// A line longer than `editor.maxTokenizationLineLength` has its tokens: the limit is TextMate's, tree-sitter's
/// `getLineTokens` reads the store whatever the line's length.
#[test]
fn a_line_past_the_textmate_limit_has_its_tokens() {
    let languages = Languages::new(&extensions());
    let settings = settings("limit", PREFER_TREE_SITTER);
    let long = format!("let s = '{}';", "x".repeat(crate::syntax::MAX_TOKENIZATION_LINE_LENGTH));
    let document = typescript(&languages, &settings, &format!("let a = 1;\n{long}\n"));
    run_jobs(&document);
    let tokens = scoped_tokens(&document, 1);
    assert!(tokens.iter().any(|token| token.3 == StandardTokenType::String && token.1 - token.0 == crate::syntax::MAX_TOKENIZATION_LINE_LENGTH), "{:?}", tokens.iter().map(|token| (token.0, token.1, token.3)).collect::<Vec<_>>());
}

#[test]
fn the_tree_a_parse_replaces_is_freed_by_the_next_job() {
    let settings = settings("retired", PREFER_TREE_SITTER);
    let grammar = crate::languages::tree_sitter_grammar("typescript", &settings).unwrap();
    let mut lines = vec!["let a = 1;".to_string(), String::new()];
    let mut backend = TreeSitterBackend::new(grammar, &lines);
    while let Some(job) = backend.next_job() {
        let result = job.run();
        backend.accept(result);
    }
    let replaced = Arc::downgrade(&backend.parsed.as_ref().unwrap().1);
    let mut edit = |backend: &mut TreeSitterBackend| {
        lines[0].insert(0, 'x');
        backend.accept_edit(&lines, 0, 0, "", "x");
        backend.next_job().unwrap()
    };

    let result = edit(&mut backend).run();
    backend.accept(result);
    assert!(replaced.upgrade().is_some(), "taking the result freed the tree");
    edit(&mut backend).run();
    assert!(replaced.upgrade().is_none());
}

#[test]
fn outline_readers_follow_their_own_version_of_the_mirror() {
    use futures::FutureExt;
    let settings = settings("outline-mirror", PREFER_TREE_SITTER);
    let grammar = crate::languages::tree_sitter_grammar("typescript", &settings).unwrap();
    let mut backend = TreeSitterBackend::new(grammar, &["a".into()]);
    let read = |tree: &ParsedTree, mirror: &MirrorText| (tree.version_id(), mirror.text.text().to_owned());
    assert_eq!(backend.tree_text().read(read).now_or_never(), Some(Some((1, "a".into()))));
    backend.accept_edit(&["ab".into()], 0, 1, "", "b");
    let stale = backend.tree_text();
    backend.accept_edit(&["abc".into()], 0, 2, "", "c");
    assert_eq!(stale.read(read).now_or_never(), Some(None));
    let mut waiting = Box::pin(backend.tree_text().read(read));
    assert!(waiting.as_mut().now_or_never().is_none());
    while let Some(job) = backend.next_job() {
        backend.accept(job.run());
    }
    assert_eq!(waiting.now_or_never(), Some(Some((3, "abc".into()))));
}
