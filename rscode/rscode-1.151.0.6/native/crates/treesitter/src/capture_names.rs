//! Zed's capture names and the TextMate scopes VS Code's themes color, both ways.

/// Zed capture name and the scope it gives a token, by name. Every scope is distinct, and every name that
/// marks punctuation maps to a scope containing `punctuation`, so brackets get their bracket metadata.
pub const CAPTURE_SCOPES: [(&str, &str); 56] = [
    ("attribute", "entity.other.attribute-name"),
    ("boolean", "constant.language.boolean"),
    ("comment", "comment"),
    ("comment.doc", "comment.block.documentation"),
    ("constant", "variable.other.constant"),
    ("constant.builtin", "constant.language"),
    ("constructor", "entity.name.type.constructor"),
    ("diff.minus", "markup.deleted"),
    ("diff.plus", "markup.inserted"),
    ("embedded", "meta.embedded"),
    ("emphasis", "markup.italic"),
    ("emphasis.strong", "markup.bold"),
    ("enum", "entity.name.type.enum"),
    ("function", "entity.name.function"),
    ("function.builtin", "support.function"),
    ("function.call", "entity.name.function.call"),
    ("function.method", "entity.name.function.member"),
    ("function.special", "entity.name.function.macro"),
    ("keyword", "keyword"),
    ("keyword.control", "keyword.control"),
    ("keyword.function", "storage.type.function"),
    ("keyword.import", "keyword.control.import"),
    ("keyword.return", "keyword.control.return"),
    ("label", "entity.name.label"),
    ("link_text", "string.other.link.title"),
    ("link_uri", "markup.underline.link"),
    ("namespace", "entity.name.namespace"),
    ("number", "constant.numeric"),
    ("operator", "keyword.operator"),
    ("preproc", "meta.preprocessor"),
    ("primary", "source"),
    ("property", "variable.other.property"),
    ("punctuation", "punctuation"),
    ("punctuation.bracket", "punctuation.section"),
    ("punctuation.delimiter", "punctuation.separator"),
    (
        "punctuation.list_marker",
        "punctuation.definition.list.begin.markdown",
    ),
    ("punctuation.markup", "punctuation.definition.markdown"),
    ("punctuation.special", "punctuation.section.embedded"),
    ("selector", "entity.other.attribute-name.class.css"),
    (
        "selector.pseudo",
        "entity.other.attribute-name.pseudo-class.css",
    ),
    ("string", "string"),
    ("string.escape", "constant.character.escape"),
    ("string.regex", "string.regexp"),
    ("string.special", "string.other"),
    ("string.special.symbol", "constant.other.symbol"),
    ("tag", "entity.name.tag"),
    ("text.literal", "markup.inline.raw"),
    ("title", "markup.heading"),
    ("type", "entity.name.type"),
    ("type.builtin", "support.type"),
    ("type.interface", "entity.name.type.interface"),
    ("variable", "variable"),
    ("variable.member", "variable.other.member"),
    ("variable.parameter", "variable.parameter"),
    ("variable.special", "variable.language"),
    ("variant", "variable.other.enummember"),
];

/// TextMate scopes VS Code's grammars give that no Zed name maps to, with the Zed key whose color they take in a
/// converted Zed theme: `storage.type` (`const`, `class`) is a keyword, `support.class` a type, a string's quotes
/// are the string. Sorted by scope; no scope is one of `CAPTURE_SCOPES`.
pub const TEXTMATE_SCOPE_KEYS: [(&str, &str); 55] = [
    ("constant", "constant"),
    ("constant.character", "string.escape"),
    ("constant.regexp", "string.regex"),
    ("emphasis", "emphasis"),
    ("entity.name.class", "type"),
    ("entity.name.function.preprocessor", "preproc"),
    ("entity.name.operator", "operator"),
    ("entity.name.scope-resolution", "namespace"),
    ("entity.name.selector", "selector"),
    ("entity.name.variable", "variable"),
    ("entity.other.attribute", "attribute"),
    ("entity.other.attribute-name.id.css", "selector"),
    (
        "entity.other.attribute-name.pseudo-element.css",
        "selector.pseudo",
    ),
    ("entity.other.inherited-class", "type"),
    ("header", "title"),
    ("keyword.operator.alignas", "keyword"),
    ("keyword.operator.alignof", "keyword"),
    ("keyword.operator.cast", "keyword"),
    ("keyword.operator.delete", "keyword"),
    ("keyword.operator.expression", "keyword"),
    ("keyword.operator.instanceof", "keyword"),
    ("keyword.operator.logical.python", "keyword"),
    ("keyword.operator.new", "keyword"),
    ("keyword.operator.sizeof", "keyword"),
    ("keyword.operator.typeid", "keyword"),
    ("keyword.operator.wordlike", "keyword"),
    ("keyword.other.unit", "number"),
    ("meta.brace", "punctuation.bracket"),
    ("meta.definition.variable.name", "variable"),
    ("meta.object-literal.key", "property"),
    ("meta.structure.dictionary.key.python", "property"),
    ("meta.template.expression", "embedded"),
    ("punctuation.accessor", "punctuation.delimiter"),
    ("punctuation.brackets", "punctuation.bracket"),
    ("punctuation.definition.block", "punctuation.bracket"),
    ("punctuation.definition.comment", "comment"),
    ("punctuation.definition.parameters", "punctuation.bracket"),
    (
        "punctuation.definition.quote.begin.markdown",
        "punctuation.markup",
    ),
    ("punctuation.definition.string", "string"),
    ("punctuation.definition.tag", "punctuation.bracket"),
    (
        "punctuation.definition.template-expression",
        "punctuation.special",
    ),
    ("punctuation.parenthesis", "punctuation.bracket"),
    ("punctuation.terminator", "punctuation.delimiter"),
    ("storage", "keyword"),
    ("storage.modifier", "keyword"),
    ("storage.type", "keyword"),
    ("storage.type.primitive", "type.builtin"),
    ("strong", "emphasis.strong"),
    ("support.class", "type"),
    ("support.constant", "constant.builtin"),
    ("support.other.parenthesis.regexp", "punctuation.bracket"),
    ("support.type.property-name", "property"),
    ("support.variable", "variable.special"),
    ("support.variable.property", "property"),
    ("variable.other.object.property", "property"),
];

/// Zed's keys that color editor surfaces rather than text, and the VS Code color id of each.
pub const UI_COLORS: [(&str, &str); 2] = [
    ("hint", "editorInlayHint.foreground"),
    ("predictive", "editorGhostText.foreground"),
];

/// The scope of a Zed capture name: its own entry, else that of the longest dotted prefix with one
/// (`function.method.call` takes `function.method`'s).
pub fn textmate_scope(capture_name: &str) -> Option<&'static str> {
    let mut name = capture_name;
    loop {
        if let Some((_, scope)) = CAPTURE_SCOPES.iter().find(|(key, _)| *key == name) {
            return Some(scope);
        }
        name = &name[..name.rfind('.')?];
    }
}

/// The Zed key whose text keeps the editor foreground in Zed, so no theme rule colors its scope: a rule for
/// `source` would color every grammar's root scope, the plain text of every document.
const EDITOR_FOREGROUND_KEY: &str = "primary";

/// Every TextMate scope a converted Zed theme colors, with its Zed key: `CAPTURE_SCOPES` the other way round
/// without `EDITOR_FOREGROUND_KEY`, then `TEXTMATE_SCOPE_KEYS`. A theme converter emits one token rule per pair,
/// its color that of the theme's `syntax` key the Zed key resolves to by Zed's dotted-prefix fallback
/// (`constant.builtin` takes `constant`'s).
pub fn scope_keys() -> impl Iterator<Item = (&'static str, &'static str)> {
    CAPTURE_SCOPES
        .iter()
        .filter(|(key, _)| *key != EDITOR_FOREGROUND_KEY)
        .map(|&(key, scope)| (scope, key))
        .chain(TEXTMATE_SCOPE_KEYS)
}

/// The Zed key of a TextMate scope: that of the longest dotted prefix of it among `scope_keys`
/// (`entity.name.function.ts` is `function`, `storage.modifier.ts` is `keyword`).
pub fn zed_syntax_key(scope: &str) -> Option<&'static str> {
    scope_keys()
        .filter(|(entry, _)| {
            scope == *entry
                || (scope.starts_with(entry) && scope.as_bytes().get(entry.len()) == Some(&b'.'))
        })
        .max_by_key(|(entry, _)| entry.len())
        .map(|(_, key)| key)
}

#[cfg(test)]
mod tests;
