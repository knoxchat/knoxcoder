//! The 'Auto Indent On Paste' suites and the Ruby, PHP, Go, CPP, HTML, Visual Basic, Latex and Lua 'Auto Indent
//! On Type' suites of indentation.test.ts, on the language configurations of
//! editor/test/common/modes/supports. Positions are upstream's 1-based (line, column).

use super::*;
use crate::syntax::Tokenization;

fn javascript_indentation_rules() -> Value {
    json!({
        "decreaseIndentPattern": r"^((?!.*?\/\*).*\*\/)?\s*[\}\]\)].*$",
        "increaseIndentPattern": r#"^((?!\/\/).)*(\{([^}"'`]*|(\t|[ ])*\/\/.*)|\([^)"'`]*|\[[^\]"'`]*)$"#,
        "unIndentedLinePattern": r"^(\t|[ ])*[ ]\*[^/]*\*\/\s*$|^(\t|[ ])*[ ]\*\/\s*$|^(\t|[ ])*[ ]\*([ ]([^\*]|\*(?!\/))*)?$",
        "indentNextLinePattern": r"^((.*=>\s*)|((.*[^\w]+|\s*)(if|while|for)\s*\(.*\)\s*))$",
    })
}

fn javascript_on_enter_rules() -> Value {
    json!([
        { "beforeText": r"^\s*\/\*\*(?!\/)([^\*]|\*(?!\/))*$", "afterText": r"^\s*\*\/$", "action": { "indent": "indentOutdent", "appendText": " * " } },
        { "beforeText": r"^\s*\/\*\*(?!\/)([^\*]|\*(?!\/))*$", "action": { "indent": "none", "appendText": " * " } },
        { "beforeText": r"^(\t|[ ])*[ ]\*([ ]([^\*]|\*(?!\/))*)?$", "previousLineText": r"(?=^(\s*(\/\*\*|\*)).*)(?=(?!(\s*\*\/)))", "action": { "indent": "none", "appendText": "* " } },
        { "beforeText": r"^(\t|[ ])*[ ]\*\/\s*$", "action": { "indent": "none", "removeText": 1 } },
        { "beforeText": r"^(\t|[ ])*[ ]\*[^/]*\*\/\s*$", "action": { "indent": "none", "removeText": 1 } },
        { "beforeText": r"^\s*(\bcase\s.+:|\bdefault:)$", "afterText": r"^(?!\s*(\bcase\b|\bdefault\b))", "action": { "indent": "indent" } },
        { "previousLineText": r"^\s*(((else ?)?if|for|while)\s*\(.*\)\s*|else\s*)$", "beforeText": r"^\s+([^{i\s]|i(?!f\b))", "action": { "indent": "outdent" } },
        { "beforeText": r"^.*\([^\)]*$", "afterText": r"^\s*\).*$", "action": { "indent": "indentOutdent", "appendText": "\t" } },
        { "beforeText": r"^.*\{[^\}]*$", "afterText": r"^\s*\}.*$", "action": { "indent": "indentOutdent", "appendText": "\t" } },
        { "beforeText": r"^.*\[[^\]]*$", "afterText": r"^\s*\].*$", "action": { "indent": "indentOutdent", "appendText": "\t" } },
    ])
}

fn standard_brackets() -> Value {
    json!([["{", "}"], ["[", "]"], ["(", ")"]])
}

fn typescript() -> Value {
    json!({
        "brackets": [["${", "}"], ["{", "}"], ["[", "]"], ["(", ")"]],
        "comments": { "lineComment": "//", "blockComment": ["/*", "*/"] },
        "autoClosingPairs": [
            { "open": "{", "close": "}" }, { "open": "[", "close": "]" }, { "open": "(", "close": ")" },
            { "open": "'", "close": "'", "notIn": ["string", "comment"] }, { "open": "\"", "close": "\"", "notIn": ["string"] },
            { "open": "`", "close": "`", "notIn": ["string", "comment"] }, { "open": "/**", "close": " */", "notIn": ["string"] },
        ],
        "indentationRules": javascript_indentation_rules(),
        "onEnterRules": javascript_on_enter_rules(),
    })
}

fn ruby() -> Value {
    json!({ "brackets": standard_brackets(), "indentationRules": {
        "decreaseIndentPattern": r"^\s*([}\]]([,)]?\s*(#|$)|\.[a-zA-Z_]\w*\b)|(end|rescue|ensure|else|elsif)\b|(in|when)\s)",
        "increaseIndentPattern": r#"^\s*((begin|class|(private|protected)\s+def|def|else|elsif|ensure|for|if|module|rescue|unless|until|when|in|while|case)|([^#]*\sdo\b)|([^#]*=\s*(case|if|unless)))\b([^#\{;]|(\"|'|\/).*\4)*(#.*)?$"#,
    } })
}

fn php() -> Value {
    json!({
        "brackets": standard_brackets(),
        "indentationRules": {
            "increaseIndentPattern": r"({(?!.*}).*|\(|\[|((else(\s)?)?if|else|for(each)?|while|switch|case).*:)\s*((\/[/*].*|)?$|\?>)",
            "decreaseIndentPattern": r"^(.*\*\/)?\s*((\})|(\)+[;,])|(\]\)*[;,])|\b(else:)|\b((end(if|for(each)?|while|switch));))",
        },
        "onEnterRules": [
            { "beforeText": r"^\s*\/\*\*(?!\/)([^\*]|\*(?!\/))*$", "afterText": r"^\s*\*\/$", "action": { "indent": "indentOutdent", "appendText": " * " } },
            { "beforeText": r"^\s*\/\*\*(?!\/)([^\*]|\*(?!\/))*$", "action": { "indent": "none", "appendText": " * " } },
            { "beforeText": r"^(\t|(\ \ ))*\ \*(\ ([^\*]|\*(?!\/))*)?$", "action": { "indent": "none", "appendText": "* " } },
            { "beforeText": r"^(\t|(\ \ ))*\ \*\/\s*$", "action": { "indent": "none", "removeText": 1 } },
            { "beforeText": r"^(\t|(\ \ ))*\ \*[^/]*\*\/\s*$", "action": { "indent": "none", "removeText": 1 } },
            { "beforeText": r"^\s+([^{i\s]|i(?!f\b))", "previousLineText": r"^\s*(((else ?)?if|for(each)?|while)\s*\(.*\)\s*|else\s*)$", "action": { "indent": "outdent" } },
        ],
    })
}

fn visual_basic() -> Value {
    json!({
        "brackets": standard_brackets(),
        "indentationRules": {
            "decreaseIndentPattern": { "pattern": r"^\s*((End\s+(If|Sub|Function|Class|Module|Enum|Structure|Interface|Namespace|With|Select|Try|While|For|Property|Get|Set|SyncLock|Using|AddHandler|RaiseEvent|RemoveHandler|Event|Operator))|Else|ElseIf|Case|Catch|Finally|Loop|Next|Wend|Until)\b", "flags": "i" },
            "increaseIndentPattern": { "pattern": r"^\s*((If|ElseIf).*Then(?!.*End\s+If)\s*(('|REM).*)?|(Else|While|For|Do|Select\s+Case|Case|Sub|Function|Class|Module|Enum|Structure|Interface|Namespace|With|Try|Catch|Finally|SyncLock|Using|Property|Get|Set|AddHandler|RaiseEvent|RemoveHandler|Event|Operator)\b(?!.*\bEnd\s+(If|Sub|Function|Class|Module|Enum|Structure|Interface|Namespace|With|Select|Try|While|For|Property|Get|Set|SyncLock|Using|AddHandler|RaiseEvent|RemoveHandler|Event|Operator)\b).*(('|REM).*)?)$", "flags": "i" },
        },
        "onEnterRules": [
            { "beforeText": { "pattern": r"^\s*((End\s+(If|Sub|Function|Class|Module|Enum|Structure|Interface|Namespace|With|Select|Try|While|For|Property|Get|Set|SyncLock|Using|AddHandler|RaiseEvent|RemoveHandler|Event|Operator))|Loop|Next|Wend|Until)\b.*$", "flags": "i" }, "action": { "indent": "none" } },
        ],
    })
}

impl Cursor {
    /// `registerTokenizationSupport`: comments and strings tokenized by tests/grammar.json.
    fn tokenized(mut self) -> Self {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/editor/auto_indent/tests");
        let package = json!({ "contributes": { "grammars": [{ "language": "testLanguage", "scopeName": "source.indentation-test", "path": "grammar.json" }] } });
        let registry = textmate::Registry::new([(folder.as_path(), &package)]);
        self.editor.document_mut().tokens = Tokenization::new(registry.grammar("testLanguage"));
        self
    }

    /// `viewModel.type(text)` without the 'keyboard' source: no interceptors.
    fn type_plain(&mut self, text: &str) {
        self.editor.type_text(text);
    }

    /// `viewModel.paste(text, true)`, then `AutoIndentOnPaste.trigger(range)`.
    fn paste(&mut self, text: &str, (start_line, start_column): (usize, usize), (end_line, end_column): (usize, usize)) {
        self.editor.paste(crate::editor::Pasted { text, paste_on_new_line: true, multicursor_text: None, is_block: false }, true, false);
        let auto = AutoIndent { languages: &self.languages, strategy: self.strategy, closing: Default::default() };
        self.editor.auto_indent_on_paste(Position::new(start_line - 1, start_column - 1), Position::new(end_line - 1, end_column - 1), auto, true);
    }
}

mod paste_typescript {
    use super::*;

    #[test]
    fn issue_119225_do_not_add_extra_leading_space_when_pasting_jsdoc() {
        let mut cursor = Cursor::new(typescript(), &[""]).tokenized();
        let text = "/**\n * JSDoc\n */\nfunction a() {}";
        cursor.paste(text, (1, 1), (4, 16));
        assert_eq!(cursor.value(), text);
    }

    #[test]
    fn issue_167299_blank_line_removes_indent() {
        let mut cursor = Cursor::new(typescript(), &[""]);
        let text = "\nexport type IncludeReference =\n\t| BaseReference\n\t| SelfReference\n\t| RelativeReference;\n\nexport const enum IncludeReferenceKind {\n\tBase,\n\tSelf,\n\tRelativeReference,\n}";
        cursor.paste(text, (1, 1), (11, 2));
        assert_eq!(cursor.value(), text);
    }

    #[test]
    fn issue_29803_do_not_indent_when_pasting_text_with_only_one_line() {
        let mut cursor = Cursor::new(typescript(), &["const linkHandler = new Class(a, b, c,", "    d)"]);
        cursor.move_to(2, 6);
        cursor.paste(", null", (2, 6), (2, 11));
        assert_eq!(cursor.value(), "const linkHandler = new Class(a, b, c,\n    d, null)");
    }

    #[test]
    fn issue_29753_incorrect_indentation_after_comment() {
        let mut cursor = Cursor::new(typescript(), &["class A {", "    /**", "     * used only for debug purposes.", "     */", "    private _codeInfo: KeyMapping[];", "}"]);
        cursor.select((5, 24), (5, 34));
        cursor.paste("IMacLinuxKeyMapping", (5, 24), (5, 43));
        assert_eq!(cursor.value(), "class A {\n    /**\n     * used only for debug purposes.\n     */\n    private _codeInfo: IMacLinuxKeyMapping[];\n}");
    }

    #[test]
    fn issue_29753_incorrect_indentation_of_header_comment() {
        let mut cursor = Cursor::new(typescript(), &[""]);
        let text = "/*----------------\n *  Copyright (c) \n *  Licensed under ...\n *-----------------*/";
        cursor.paste(text, (1, 1), (4, 22));
        assert_eq!(cursor.value(), text);
    }

    #[test]
    fn issue_209859_do_not_do_change_indentation_when_pasted_inside_of_a_string() {
        let text = "const foo = \"some text\n         which is strangely\n    indented\"";
        let mut cursor = Cursor::new(typescript(), &text.split('\n').collect::<Vec<_>>()).tokenized();
        cursor.select((2, 10), (2, 15));
        cursor.paste("which", (2, 1), (2, 28));
        assert_eq!(cursor.value(), text);
    }

    /// Not upstream: every upstream case above keeps the pasted indentation.
    #[test]
    fn pasted_lines_take_the_indentation_of_the_block() {
        let mut cursor = Cursor::new(typescript(), &["function f() {", "", "}"]);
        cursor.move_to(2, 1);
        cursor.paste("a();\n  b();", (2, 1), (3, 7));
        assert_eq!((cursor.value().as_str(), cursor.cursor()), ("function f() {\n    a();\n    b();\n}", (3, 9, 3, 9)));
    }
}

/// autoindent.test.ts reindent cases (1.150.0, #349906): `getReindentEditOperations` over lines `start..=end`
/// (1-based) of a model tokenized by tests/grammar.json.
fn reindented(config: Value, lines: &[&str], tabs: bool, (start, end): (usize, usize)) -> Vec<String> {
    let mut cursor = Cursor::new(config, lines);
    if tabs {
        cursor = cursor.tabs();
    }
    let mut cursor = cursor.tokenized();
    let edits = AutoIndent { languages: &cursor.languages, strategy: cursor.strategy, closing: Default::default() }.model(&cursor.editor.document()).reindent_edits(start - 1, end - 1);
    cursor.editor.reindent(edits, "editor.action.reindentlines");
    cursor.editor.document().lines.clone()
}

fn json_language() -> Value {
    let path = std::path::Path::new(env!("VSCODE_SRC")).join("extensions/json/language-configuration.json");
    serde_json::from_str(&crate::theme::strip_jsonc(&std::fs::read_to_string(path).unwrap())).unwrap()
}

#[test]
fn issue_255500_reindent_lines_beginning_with_string_literals() {
    let cases: [(&[&str], &[&str]); 3] = [
        (&["{", "    \"level1\": {", "\"level2\": \"foo\"", "    }", "}"], &["{", "    \"level1\": {", "        \"level2\": \"foo\"", "    }", "}"]),
        (
            &["{", "\"level1\": {", "\"level2\": \"{value}\"", "}", "    \"next\": [", "\"item\"", "]", "}"],
            &["{", "    \"level1\": {", "        \"level2\": \"{value}\"", "    }", "    \"next\": [", "        \"item\"", "    ]", "}"],
        ),
        (&["{", "    \"level1\": {", "            \"level2\": \"foo\"", "    }", "}"], &["{", "    \"level1\": {", "        \"level2\": \"foo\"", "    }", "}"]),
    ];
    for (lines, expected) in cases {
        assert_eq!(reindented(json_language(), lines, false, (1, lines.len())), expected);
    }
}

#[test]
fn reindent_selected_lines_with_tabs_and_string_literals() {
    let lines = ["{", "\t\"level1\": {", "\"level2\": {", "\"value\": \"foo\"", "}", "\t}", "}"];
    assert_eq!(reindented(json_language(), &lines, true, (2, 4)), ["{", "\t\"level1\": {", "\t\t\"level2\": {", "\t\t\t\"value\": \"foo\"", "}", "\t}", "}"]);
}

#[test]
fn reindent_empty_lines_without_tokenization_support() {
    let mut cursor = Cursor::new(typescript(), &["function f() {", "", "}"]);
    let edits = AutoIndent { languages: &cursor.languages, strategy: cursor.strategy, closing: Default::default() }.model(&cursor.editor.document()).reindent_edits(0, 2);
    cursor.editor.reindent(edits, "editor.action.reindentlines");
    assert_eq!(cursor.value(), "function f() {\n    \n}");
}
#[test]
fn ruby_issue_198350_in_or_when_incorrectly_match_non_keywords() {
    let mut cursor = Cursor::new(ruby(), &[""]);
    cursor.type_plain("def foo\n        i");
    cursor.type_text("n");
    assert_eq!(cursor.value(), "def foo\n        in");
    cursor.type_text(" ");
    assert_eq!(cursor.value(), "def foo\nin ");
    let mut cursor = Cursor::new(ruby(), &[""]);
    cursor.type_plain("  # in");
    cursor.type_text(" ");
    assert_eq!(cursor.value(), "  # in ");
}

#[test]
fn php_issue_199050_should_not_indent_after_brace_detected_in_a_string() {
    let mut cursor = Cursor::new(php(), &["preg_replace('{');"]).tokenized();
    // Upstream's (1, 54) clamps to the line end.
    cursor.move_to(1, 19);
    cursor.type_text("\n");
    assert_eq!(cursor.value(), "preg_replace('{');\n");
}

/// 'Auto Indent On Type - TypeScript/JavaScript' (1.150.0, #350985).
#[test]
fn closing_brace_after_braceless_if_followed_by_another_statement_keeps_block_indentation() {
    let lines = ["function outer() {", "    if (cond) {", "        if (a)", "            doSomething();", "        doMore();", "        "];
    let mut cursor = Cursor::new(typescript(), &lines);
    cursor.move_to(6, 9);
    cursor.type_text("}");
    assert_eq!(cursor.value(), "function outer() {\n    if (cond) {\n        if (a)\n            doSomething();\n        doMore();\n    }");
}

/// 'Auto Indent On Type - Visual Basic', issue #118932.
mod visual_basic {
    use super::*;

    /// Typing `ch` at (line, column) of `lines`.
    fn type_char(lines: &[&str], (line, column): (usize, usize), ch: &str, expected: &[&str]) {
        let mut cursor = Cursor::new(visual_basic(), lines);
        cursor.move_to(line, column);
        cursor.type_text(ch);
        assert_eq!(cursor.editor.document().lines, expected);
    }

    #[test]
    fn no_indentation_in_visual_basic_files() {
        type_char(&["If True Then", "    Some code", "    End I"], (3, 10), "f", &["If True Then", "    Some code", "End If"]);
    }

    #[test]
    fn full_program_indentation_flow() {
        let mut cursor = Cursor::new(visual_basic(), &[""]);
        let steps = [
            ("Module Test", "\n", "Module Test\n    "),
            ("Sub Main()", "\n", "Module Test\n    Sub Main()\n        "),
            ("Console.WriteLine(\"Hello, World!\")", "\n", "Module Test\n    Sub Main()\n        Console.WriteLine(\"Hello, World!\")\n        "),
            ("End Su", "b", "Module Test\n    Sub Main()\n        Console.WriteLine(\"Hello, World!\")\n    End Sub"),
            ("", "\n", "Module Test\n    Sub Main()\n        Console.WriteLine(\"Hello, World!\")\n    End Sub\n    "),
        ];
        for (text, key, expected) in steps {
            cursor.type_plain(text);
            cursor.type_text(key);
            assert_eq!(cursor.value(), expected, "after {text:?} {key:?}");
        }
    }
}
