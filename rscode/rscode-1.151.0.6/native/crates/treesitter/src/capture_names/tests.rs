use std::collections::HashSet;

use serde_json::Value;

use super::*;

const THEMES: &str = concat!(env!("VSCODE_SRC"), "/extensions/theme-defaults/themes");

const ONE_THEME_SYNTAX_KEYS: [&str; 46] = [
    "attribute",
    "boolean",
    "comment",
    "comment.doc",
    "constant",
    "constructor",
    "diff.minus",
    "diff.plus",
    "embedded",
    "emphasis",
    "emphasis.strong",
    "enum",
    "function",
    "hint",
    "keyword",
    "label",
    "link_text",
    "link_uri",
    "namespace",
    "number",
    "operator",
    "predictive",
    "preproc",
    "primary",
    "property",
    "punctuation",
    "punctuation.bracket",
    "punctuation.delimiter",
    "punctuation.list_marker",
    "punctuation.markup",
    "punctuation.special",
    "selector",
    "selector.pseudo",
    "string",
    "string.escape",
    "string.regex",
    "string.special",
    "string.special.symbol",
    "tag",
    "text.literal",
    "title",
    "type",
    "variable",
    "variable.parameter",
    "variable.special",
    "variant",
];

const COMMON_EXTRAS: [&str; 12] = [
    "constant.builtin",
    "function.builtin",
    "function.call",
    "function.method",
    "function.method.call",
    "keyword.control",
    "keyword.function",
    "keyword.import",
    "keyword.return",
    "type.builtin",
    "type.interface",
    "variable.member",
];

const UNCOLORED_SCOPES: [(&str, &str); 6] = [
    (
        "constant.other.symbol",
        "symbols take the foreground, as in VS Code's Ruby and Elixir grammars",
    ),
    (
        "punctuation",
        "VS Code's themes leave punctuation in the editor foreground",
    ),
    (
        "punctuation.definition.markdown",
        "markup punctuation takes the foreground, as in VS Code's own Markdown grammar",
    ),
    (
        "punctuation.section",
        "brackets take the foreground, or the bracket pair colors",
    ),
    ("punctuation.separator", "delimiters take the foreground"),
    (
        "source",
        "Zed's primary is the text's own color, the editor foreground",
    ),
];

fn strip_jsonc(source: &str) -> String {
    let without_comments = scan_json(source, |rest| {
        if rest.starts_with("//") {
            Some(rest.find('\n').unwrap_or(rest.len()))
        } else if rest.starts_with("/*") {
            Some(rest.find("*/").expect("closed comment") + 2)
        } else {
            None
        }
    });
    scan_json(&without_comments, |rest| {
        (rest.starts_with(',') && rest[1..].trim_start().starts_with(['}', ']'])).then_some(1)
    })
}

fn scan_json(source: &str, mut skip: impl FnMut(&str) -> Option<usize>) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.char_indices().peekable();
    let mut in_string = false;
    while let Some((index, char)) = chars.next() {
        if in_string {
            out.push(char);
            match char {
                '\\' => out.extend(chars.next().map(|(_, escaped)| escaped)),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        if let Some(length) = skip(&source[index..]) {
            while chars.peek().is_some_and(|(next, _)| *next < index + length) {
                chars.next();
            }
            continue;
        }
        in_string = char == '"';
        out.push(char);
    }
    out
}

fn theme_selectors(file: &str, selectors: &mut HashSet<String>) {
    let theme: Value = serde_json::from_str(&strip_jsonc(
        &std::fs::read_to_string(format!("{THEMES}/{file}")).expect("theme"),
    ))
    .expect("theme json");
    if let Some(include) = theme["include"].as_str() {
        theme_selectors(include.trim_start_matches("./"), selectors);
    }
    for rule in theme["tokenColors"].as_array().into_iter().flatten() {
        let settings = &rule["settings"];
        if settings["foreground"].is_null() && settings["fontStyle"].is_null() {
            continue;
        }
        let scopes: Vec<&str> = match &rule["scope"] {
            Value::String(scope) => scope.split(',').collect(),
            Value::Array(scopes) => scopes.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        selectors.extend(
            scopes
                .into_iter()
                .map(str::trim)
                .filter(|scope| !scope.contains(' '))
                .map(str::to_owned),
        );
    }
}

fn is_dotted_prefix(prefix: &str, scope: &str) -> bool {
    scope == prefix || (scope.starts_with(prefix) && scope.as_bytes()[prefix.len()] == b'.')
}

#[test]
fn every_scope_is_colored_by_the_default_themes() {
    for theme in ["dark_modern.json", "dark_plus.json", "light_modern.json"] {
        let mut selectors = HashSet::new();
        theme_selectors(theme, &mut selectors);
        let uncolored: Vec<&str> = CAPTURE_SCOPES
            .iter()
            .map(|(_, scope)| *scope)
            .filter(|scope| {
                !UNCOLORED_SCOPES
                    .iter()
                    .any(|(uncolored, _)| uncolored == scope)
            })
            .filter(|scope| {
                !selectors
                    .iter()
                    .any(|selector| is_dotted_prefix(selector, scope))
            })
            .collect();
        assert!(uncolored.is_empty(), "{theme} colors none of {uncolored:?}");
        for (scope, _) in UNCOLORED_SCOPES {
            assert!(
                !selectors
                    .iter()
                    .any(|selector| is_dotted_prefix(selector, scope)),
                "{theme} colors {scope}"
            );
        }
    }
}

#[test]
fn table_is_sorted_and_its_scopes_unique() {
    assert!(CAPTURE_SCOPES.windows(2).all(|pair| pair[0].0 < pair[1].0));
    let scopes: HashSet<&str> = CAPTURE_SCOPES.iter().map(|(_, scope)| *scope).collect();
    assert_eq!(scopes.len(), CAPTURE_SCOPES.len());
}

#[test]
fn every_zed_name_has_a_scope_or_a_color() {
    for name in ONE_THEME_SYNTAX_KEYS.iter().chain(&COMMON_EXTRAS) {
        assert!(
            textmate_scope(name).is_some() || UI_COLORS.iter().any(|(key, _)| key == name),
            "{name}"
        );
    }
}

#[test]
fn punctuation_names_keep_the_bracket_rule() {
    for (name, scope) in CAPTURE_SCOPES {
        if name.starts_with("punctuation") {
            assert!(scope.contains("punctuation"), "{name}");
        }
    }
}

#[test]
fn names_fall_back_to_their_dotted_prefix() {
    assert_eq!(
        textmate_scope("function.method.call"),
        Some("entity.name.function.member")
    );
    assert_eq!(textmate_scope("keyword.operator.new"), Some("keyword"));
    assert_eq!(textmate_scope("string.special.url"), Some("string.other"));
    assert_eq!(textmate_scope("unknown"), None);
    assert_eq!(textmate_scope("_hidden"), None);
}

#[test]
fn scopes_map_back_to_their_zed_key() {
    for (name, scope) in CAPTURE_SCOPES {
        let key = (name != EDITOR_FOREGROUND_KEY).then_some(name);
        assert_eq!(zed_syntax_key(scope), key, "{scope}");
    }
    assert_eq!(
        zed_syntax_key("source.python"),
        None,
        "plain text keeps the editor foreground"
    );
    assert_eq!(zed_syntax_key("entity.name.function.ts"), Some("function"));
    assert_eq!(
        zed_syntax_key("keyword.control.import.ts"),
        Some("keyword.import")
    );
    assert_eq!(zed_syntax_key("entity.name.functional"), None);
    assert_eq!(
        zed_syntax_key("support.type.property-name.json"),
        Some("property")
    );
}

const NO_ZED_KEY: [(&str, &str); 7] = [
    ("invalid", "Zed's themes have no key for invalid code"),
    (
        "markup.changed",
        "Zed's themes color changed lines, not changed text",
    ),
    (
        "markup.strikethrough",
        "Zed's themes have no strikethrough key",
    ),
    (
        "markup.underline",
        "Zed's themes underline links only, by link_uri",
    ),
    ("meta.diff.header", "Zed's themes have no diff header key"),
    (
        "meta.type",
        "a whole cast or new expression, whose parts take their own keys",
    ),
    (
        "source",
        "text no capture covers keeps the editor foreground in Zed",
    ),
];

#[test]
fn textmate_scope_keys_are_sorted_and_add_scopes() {
    assert!(
        TEXTMATE_SCOPE_KEYS
            .windows(2)
            .all(|pair| pair[0].0 < pair[1].0)
    );
    for (scope, key) in TEXTMATE_SCOPE_KEYS {
        assert!(
            CAPTURE_SCOPES
                .iter()
                .all(|(_, existing)| *existing != scope),
            "{scope}"
        );
        assert!(
            ONE_THEME_SYNTAX_KEYS.contains(&key) || COMMON_EXTRAS.contains(&key),
            "{scope}: {key}"
        );
    }
}

#[test]
fn textmate_families_take_a_zed_key() {
    for (scope, key) in [
        ("comment.line.double-slash.ts", "comment"),
        ("constant.character.entity.html", "string.escape"),
        ("constant.language.null.ts", "constant.builtin"),
        ("constant.numeric.decimal.ts", "number"),
        ("constant.other.color.rgb-value.css", "constant"),
        ("entity.name.class.ts", "type"),
        ("entity.name.function.ts", "function"),
        ("entity.name.tag.html", "tag"),
        ("entity.name.type.alias.ts", "type"),
        ("entity.other.attribute-name.html", "attribute"),
        ("entity.other.inherited-class.ts", "type"),
        ("keyword.control.flow.ts", "keyword.control"),
        ("keyword.operator.assignment.ts", "operator"),
        ("keyword.operator.new.ts", "keyword"),
        ("meta.object-literal.key.ts", "property"),
        ("punctuation.definition.string.begin.ts", "string"),
        (
            "punctuation.definition.tag.begin.html",
            "punctuation.bracket",
        ),
        (
            "punctuation.terminator.statement.ts",
            "punctuation.delimiter",
        ),
        ("storage", "keyword"),
        ("storage.modifier.ts", "keyword"),
        ("storage.type", "keyword"),
        ("storage.type.function.ts", "keyword.function"),
        ("storage.type.ts", "keyword"),
        ("string.quoted.double.ts", "string"),
        ("support.class.builtin.ts", "type"),
        ("support.function.console.ts", "function.builtin"),
        ("support.type.primitive.ts", "type.builtin"),
        ("variable.other.object.property.ts", "property"),
        ("variable.other.readwrite.ts", "variable"),
        ("variable.parameter.ts", "variable.parameter"),
    ] {
        assert_eq!(zed_syntax_key(scope), Some(key), "{scope}");
    }
}

#[test]
fn every_default_theme_scope_takes_a_zed_key() {
    for theme in [
        "dark_plus.json",
        "dark_vs.json",
        "light_plus.json",
        "light_vs.json",
    ] {
        let mut selectors = HashSet::new();
        theme_selectors(theme, &mut selectors);
        let missing: Vec<&String> = selectors
            .iter()
            .filter(|selector| zed_syntax_key(selector).is_none())
            .filter(|selector| {
                !NO_ZED_KEY
                    .iter()
                    .any(|(scope, _)| is_dotted_prefix(scope, selector))
            })
            .collect();
        assert!(missing.is_empty(), "{theme}: {missing:?}");
    }
}

#[test]
fn every_pair_is_a_token_rule() {
    let pairs: Vec<(&str, &str)> = scope_keys().collect();
    assert_eq!(
        pairs.len(),
        CAPTURE_SCOPES.len() - 1 + TEXTMATE_SCOPE_KEYS.len()
    );
    assert!(pairs.iter().all(|(scope, _)| *scope != "source"));
    for (scope, key) in pairs {
        assert_eq!(zed_syntax_key(scope), Some(key), "{scope}");
    }
}
