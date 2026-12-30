//! The editor options the workbench reads (editorOptions.ts `EditorOptions`): each option's key, default and
//! `validate`, read for a code editor with its language's `[lang]` block or, outside one, from the configuration.

use config::configuration::Overrides;
use config::service::Settings;
use serde_json::{Value, json};

use super::Workbench;
use super::editor_view::font_info::{FONT_LIGATURES_OFF, FONT_LIGATURES_ON};
use crate::editor::OpenEditor;

/// editorOptions.ts `IEditorOption`: the setting and its `validate`, which falls back to the option's default.
pub(crate) struct EditorOption<T> {
    pub(super) key: &'static str,
    validate: fn(&Value) -> T,
}

impl<T> EditorOption<T> {
    /// textEditor.ts / textResourceConfigurationService.ts: the option for a code editor's resource and language.
    pub(crate) fn read(&self, settings: &Settings, editor: &OpenEditor) -> T {
        let document = editor.document();
        let overrides = Overrides { resource: Some(&document.path), override_identifier: Some(&document.language_id) };
        let value = settings.get_value(Some(self.key), &overrides);
        (self.validate)(value.as_ref().unwrap_or(&Value::Null))
    }
}

impl Workbench {
    /// textEditor.ts `updateEditorConfiguration`: a code editor's option, read for its resource and language
    /// (textResourceConfigurationService.ts), so a `[lang]` block overrides it.
    pub(super) fn editor_option<T>(&self, editor: &OpenEditor, option: &EditorOption<T>) -> T {
        option.read(&self.settings.lock().unwrap(), editor)
    }

    /// `editor_option` of the active code editor, the one `with_group` and `with_code_editor` put under the mouse,
    /// the find widget and the scroll; without an editor, the configuration's value.
    pub(super) fn active_editor_option<T>(&self, option: &EditorOption<T>) -> T {
        match self.editors.active() {
            Some(editor) => self.editor_option(editor, option),
            None => self.global_editor_option(option),
        }
    }

    /// modelService.ts `_readModelOptions`: `editor.bracketPairColorization` of a code editor's model, read for its
    /// resource and language.
    pub(super) fn bracket_pair_colorization(&self, editor: &OpenEditor) -> crate::syntax::BracketPairColorization {
        let settings = self.settings.lock().unwrap();
        crate::syntax::BracketPairColorization {
            enabled: BRACKET_PAIR_COLORIZATION_ENABLED.read(&settings, editor),
            independent_color_pool_per_bracket_type: BRACKET_PAIR_COLORIZATION_INDEPENDENT_COLOR_POOL_PER_BRACKET_TYPE.read(&settings, editor),
        }
    }

    /// `configurationService.getValue` of an editor option outside a code editor: no language override.
    pub(super) fn global_editor_option<T>(&self, option: &EditorOption<T>) -> T {
        (option.validate)(&self.setting(option.key))
    }
}

/// editorOptions.ts `Constants.MAX_SAFE_SMALL_INTEGER`.
const MAX_SAFE_SMALL_INTEGER: usize = (1 << 30) - 1;
/// fontInfo.ts `EDITOR_FONT_DEFAULTS.fontSize`.
const DEFAULT_FONT_SIZE: f32 = if cfg!(target_os = "macos") { 12. } else { 14. };
/// fontInfo.ts `EDITOR_FONT_DEFAULTS.fontFamily`.
const DEFAULT_FONT_FAMILY: &str = if cfg!(target_os = "macos") {
    "Menlo, Monaco, 'Courier New', monospace"
} else if cfg!(windows) {
    "Consolas, 'Courier New', monospace"
} else {
    "'Droid Sans Mono', monospace"
};
const CURSOR_STYLES: &[&str] = &["line", "block", "underline", "line-thin", "block-outline", "underline-thin"];

pub(super) const ACCESSIBILITY_PAGE_SIZE: EditorOption<usize> = EditorOption { key: "editor.accessibilityPageSize", validate: |value| clamped_int(value, 500, 1, MAX_SAFE_SMALL_INTEGER) };
pub(super) const ACCESSIBILITY_SUPPORT: EditorOption<&str> = EditorOption { key: "editor.accessibilitySupport", validate: |value| string_set(value, "auto", &["auto", "off", "on"]) };
pub(super) const ARIA_LABEL: EditorOption<String> = EditorOption { key: "editor.ariaLabel", validate: |value| string(value, &crate::nls::localize_key(Some("vs/editor/common/config/editorOptions#editorViewAccessibleLabel"), "Editor content")) };
pub(super) const BRACKET_PAIR_COLORIZATION_ENABLED: EditorOption<bool> = EditorOption { key: "editor.bracketPairColorization.enabled", validate: |value| boolean(value, true) };
pub(super) const BRACKET_PAIR_COLORIZATION_INDEPENDENT_COLOR_POOL_PER_BRACKET_TYPE: EditorOption<bool> = EditorOption { key: "editor.bracketPairColorization.independentColorPoolPerBracketType", validate: |value| boolean(value, false) };
/// codeActionContributions.ts, not an editor option: the schema's default.
pub(super) const CODE_ACTIONS_TRIGGER_ON_FOCUS_CHANGE: EditorOption<bool> = EditorOption { key: "editor.codeActions.triggerOnFocusChange", validate: |value| boolean(value, false) };
pub(super) const COLUMN_SELECTION: EditorOption<bool> = EditorOption { key: "editor.columnSelection", validate: |value| boolean(value, false) };
pub(super) const CONTEXTMENU: EditorOption<bool> = EditorOption { key: "editor.contextmenu", validate: |value| boolean(value, true) };
pub(super) const CURSOR_BLINKING: EditorOption<&str> = EditorOption { key: "editor.cursorBlinking", validate: |value| string_set(value, "blink", &["blink", "smooth", "phase", "expand", "solid"]) };
pub(super) const CURSOR_SMOOTH_CARET_ANIMATION: EditorOption<&str> = EditorOption { key: "editor.cursorSmoothCaretAnimation", validate: |value| string_set(value, "off", &["off", "explicit", "on"]) };
pub(super) const CURSOR_STYLE: EditorOption<&str> = EditorOption { key: "editor.cursorStyle", validate: |value| string_set(value, "line", CURSOR_STYLES) };
pub(super) const DEFINITION_LINK_OPENS_IN_PEEK: EditorOption<bool> = EditorOption { key: "editor.definitionLinkOpensInPeek", validate: |value| boolean(value, false) };
pub(super) const DOUBLE_CLICK_SELECTS_BLOCK: EditorOption<bool> = EditorOption { key: "editor.doubleClickSelectsBlock", validate: |value| boolean(value, true) };
pub(super) const DRAG_AND_DROP: EditorOption<bool> = EditorOption { key: "editor.dragAndDrop", validate: |value| boolean(value, true) };
pub(super) const FIND_ADD_EXTRA_SPACE_ON_TOP: EditorOption<bool> = EditorOption { key: "editor.find.addExtraSpaceOnTop", validate: |value| boolean(value, true) };
/// `EditorFind.validate`: a boolean is `always` or `never`.
pub(super) const FIND_AUTO_FIND_IN_SELECTION: EditorOption<&str> = EditorOption { key: "editor.find.autoFindInSelection", validate: |value| find_string_set(value, "never", &["never", "always", "multiline"]) };
pub(super) const FIND_CURSOR_MOVE_ON_TYPE: EditorOption<bool> = EditorOption { key: "editor.find.cursorMoveOnType", validate: |value| boolean(value, true) };
pub(super) const FIND_FIND_ON_TYPE: EditorOption<bool> = EditorOption { key: "editor.find.findOnType", validate: |value| boolean(value, true) };
pub(super) const FIND_GLOBAL_FIND_CLIPBOARD: EditorOption<bool> = EditorOption { key: "editor.find.globalFindClipboard", validate: |value| boolean(value, false) };
pub(super) const FIND_LOOP: EditorOption<bool> = EditorOption { key: "editor.find.loop", validate: |value| boolean(value, true) };
pub(super) const FIND_SEED_SEARCH_STRING_FROM_SELECTION: EditorOption<&str> = EditorOption { key: "editor.find.seedSearchStringFromSelection", validate: |value| find_string_set(value, "always", &["never", "always", "selection"]) };
pub(super) const FOLDING: EditorOption<bool> = EditorOption { key: "editor.folding", validate: |value| boolean(value, true) };
pub(super) const FONT_FAMILY: EditorOption<String> = EditorOption { key: "editor.fontFamily", validate: |value| string(value, DEFAULT_FONT_FAMILY) };
/// `EditorFontLigatures.validate`: the CSS `font-feature-settings` of the editor's text, `liga` and `calt` off unless
/// a truthy value or `"true"` turns them on, any other string the property itself; as GPUI's font features.
pub(super) const FONT_LIGATURES: EditorOption<gpui::FontFeatures> = EditorOption { key: "editor.fontLigatures", validate: |value| super::editor_view::font_info::font_feature_settings(font_ligatures(value)) };
/// `EditorFontSize.validate`: 0 is the default, else clamped to 6 to 100.
pub(super) const FONT_SIZE: EditorOption<f32> = EditorOption { key: "editor.fontSize", validate: |value| match float(value, DEFAULT_FONT_SIZE as f64) { 0. => DEFAULT_FONT_SIZE, size => size.clamp(6., 100.) as f32 } };
/// `EditorFontWeight.validate`: "normal" (400), "bold" (700), else a number clamped to 1 to 1000; anything else is "normal".
pub(super) const FONT_WEIGHT: EditorOption<gpui::FontWeight> = EditorOption {
    key: "editor.fontWeight",
    validate: |value| match value.as_str() {
        Some("normal") => gpui::FontWeight::NORMAL,
        Some("bold") => gpui::FontWeight::BOLD,
        _ => gpui::FontWeight(clamped_int(value, 400, 1, 1000) as f32),
    },
};
pub(super) const GLYPH_MARGIN: EditorOption<bool> = EditorOption { key: "editor.glyphMargin", validate: |value| boolean(value, true) };
/// `GuideOptions.validate`: `true`, `false` or `active`.
pub(super) const GUIDES_BRACKET_PAIRS: EditorOption<Value> = EditorOption { key: "editor.guides.bracketPairs", validate: |value| primitive_set(value, json!(false), &[json!(true), json!(false), json!("active")]) };
pub(super) const GUIDES_BRACKET_PAIRS_HORIZONTAL: EditorOption<Value> = EditorOption { key: "editor.guides.bracketPairsHorizontal", validate: |value| primitive_set(value, json!("active"), &[json!(true), json!(false), json!("active")]) };
pub(super) const GUIDES_HIGHLIGHT_ACTIVE_BRACKET_PAIR: EditorOption<bool> = EditorOption { key: "editor.guides.highlightActiveBracketPair", validate: |value| boolean(value, true) };
pub(super) const GUIDES_HIGHLIGHT_ACTIVE_INDENTATION: EditorOption<Value> = EditorOption { key: "editor.guides.highlightActiveIndentation", validate: |value| primitive_set(value, json!(true), &[json!(true), json!(false), json!("always")]) };
pub(super) const GUIDES_INDENTATION: EditorOption<bool> = EditorOption { key: "editor.guides.indentation", validate: |value| boolean(value, true) };
/// editorConfigurationSchema.ts, a model option: the schema's default.
pub(super) const INSERT_SPACES: EditorOption<bool> = EditorOption { key: "editor.insertSpaces", validate: |value| boolean(value, true) };
/// `EditorLineHeight.validate`: clamped to 0 to 150; 0 is computed from the font size.
pub(super) const LINE_HEIGHT: EditorOption<f32> = EditorOption { key: "editor.lineHeight", validate: |value| float(value, 0.).clamp(0., 150.) as f32 };
pub(super) const MINIMAP_AUTOHIDE: EditorOption<&str> = EditorOption { key: "editor.minimap.autohide", validate: |value| string_set(value, "none", &["none", "mouseover", "scroll"]) };
pub(super) const MINIMAP_ENABLED: EditorOption<bool> = EditorOption { key: "editor.minimap.enabled", validate: |value| boolean(value, true) };
/// `EditorMinimap.validate`: a pattern that does not compile is the default.
pub(super) const MINIMAP_MARK_SECTION_HEADER_REGEX: EditorOption<String> = EditorOption {
    key: "editor.minimap.markSectionHeaderRegex",
    validate: |value| value.as_str().filter(|pattern| onig::Regex::new(pattern).is_ok()).unwrap_or(crate::editor::section_headers::MARK_SECTION_HEADER_REGEX).to_string(),
};
pub(super) const MINIMAP_MAX_COLUMN: EditorOption<usize> = EditorOption { key: "editor.minimap.maxColumn", validate: |value| clamped_int(value, 120, 1, 10000) };
pub(super) const MINIMAP_RENDER_CHARACTERS: EditorOption<bool> = EditorOption { key: "editor.minimap.renderCharacters", validate: |value| boolean(value, true) };
pub(super) const MINIMAP_SCALE: EditorOption<usize> = EditorOption { key: "editor.minimap.scale", validate: |value| clamped_int(value, 1, 1, 3) };
pub(super) const MINIMAP_SECTION_HEADER_FONT_SIZE: EditorOption<f64> = EditorOption { key: "editor.minimap.sectionHeaderFontSize", validate: |value| float(value, 9.).clamp(4., 32.) };
pub(super) const MINIMAP_SECTION_HEADER_LETTER_SPACING: EditorOption<f64> = EditorOption { key: "editor.minimap.sectionHeaderLetterSpacing", validate: |value| float(value, 1.).clamp(0., 5.) };
pub(super) const MINIMAP_SHOW_MARK_SECTION_HEADERS: EditorOption<bool> = EditorOption { key: "editor.minimap.showMarkSectionHeaders", validate: |value| boolean(value, true) };
pub(super) const MINIMAP_SHOW_REGION_SECTION_HEADERS: EditorOption<bool> = EditorOption { key: "editor.minimap.showRegionSectionHeaders", validate: |value| boolean(value, true) };
pub(super) const MINIMAP_SHOW_SLIDER: EditorOption<&str> = EditorOption { key: "editor.minimap.showSlider", validate: |value| string_set(value, "mouseover", &["always", "mouseover"]) };
pub(super) const MINIMAP_SIDE: EditorOption<&str> = EditorOption { key: "editor.minimap.side", validate: |value| string_set(value, "right", &["right", "left"]) };
pub(super) const MINIMAP_SIZE: EditorOption<&str> = EditorOption { key: "editor.minimap.size", validate: |value| string_set(value, "proportional", &["proportional", "fill", "fit"]) };
pub(super) const MOUSE_MIDDLE_CLICK_ACTION: EditorOption<&str> = EditorOption { key: "editor.mouseMiddleClickAction", validate: |value| string_set(value, "default", &["default", "openLink", "ctrlLeftClick"]) };
pub(super) const MOUSE_WHEEL_ZOOM: EditorOption<bool> = EditorOption { key: "editor.mouseWheelZoom", validate: |value| boolean(value, false) };
pub(super) const MULTI_CURSOR_MODIFIER: EditorOption<&str> = EditorOption { key: "editor.multiCursorModifier", validate: |value| string_set(value, "alt", &["ctrlCmd", "alt"]) };
pub(super) const OCCURRENCES_HIGHLIGHT_FROM_ALL_PROVIDERS: EditorOption<bool> = EditorOption { key: "editor.occurrencesHighlightFromAllProviders", validate: |value| boolean(value, false) };
pub(super) const OVERTYPE_CURSOR_STYLE: EditorOption<&str> = EditorOption { key: "editor.overtypeCursorStyle", validate: |value| string_set(value, "block", CURSOR_STYLES) };
/// rename.ts, not an editor option: the schema's default.
pub(super) const RENAME_ENABLE_PREVIEW: EditorOption<bool> = EditorOption { key: "editor.rename.enablePreview", validate: |value| boolean(value, true) };
pub(super) const RENDER_CONTROL_CHARACTERS: EditorOption<bool> = EditorOption { key: "editor.renderControlCharacters", validate: |value| boolean(value, true) };
pub(super) const RENDER_WHITESPACE: EditorOption<&str> = EditorOption { key: "editor.renderWhitespace", validate: |value| string_set(value, "selection", &["none", "boundary", "selection", "trailing", "all"]) };
pub(super) const ROUNDED_SELECTION: EditorOption<bool> = EditorOption { key: "editor.roundedSelection", validate: |value| boolean(value, true) };
pub(crate) const SCROLL_BEYOND_LAST_LINE: EditorOption<bool> = EditorOption { key: "editor.scrollBeyondLastLine", validate: |value| boolean(value, true) };
pub(super) const SCROLL_ON_MIDDLE_CLICK: EditorOption<bool> = EditorOption { key: "editor.scrollOnMiddleClick", validate: |value| boolean(value, false) };
/// `EditorScrollbar.validate`: clamped to 0 to 1000.
pub(super) const SCROLLBAR_HORIZONTAL_SCROLLBAR_SIZE: EditorOption<usize> = EditorOption { key: "editor.scrollbar.horizontalScrollbarSize", validate: |value| clamped_int(value, 12, 0, 1000) };
pub(super) const SCROLLBAR_VERTICAL_SCROLLBAR_SIZE: EditorOption<usize> = EditorOption { key: "editor.scrollbar.verticalScrollbarSize", validate: |value| clamped_int(value, 14, 0, 1000) };
pub(super) const SELECTED_TEXT_MATCH_MODE: EditorOption<&str> = EditorOption { key: "editor.selectedTextMatchMode", validate: |value| string_set(value, "findOptions", &["findOptions", "caseSensitive", "caseInsensitive"]) };
pub(super) const SELECTION_HIGHLIGHT: EditorOption<bool> = EditorOption { key: "editor.selectionHighlight", validate: |value| boolean(value, true) };
pub(super) const SELECTION_HIGHLIGHT_MAX_LENGTH: EditorOption<usize> = EditorOption { key: "editor.selectionHighlightMaxLength", validate: |value| clamped_int(value, 200, 0, MAX_SAFE_SMALL_INTEGER) };
pub(super) const SELECTION_HIGHLIGHT_MULTILINE: EditorOption<bool> = EditorOption { key: "editor.selectionHighlightMultiline", validate: |value| boolean(value, false) };
pub(super) const SHOW_DEPRECATED: EditorOption<bool> = EditorOption { key: "editor.showDeprecated", validate: |value| boolean(value, true) };
pub(super) const SHOW_UNUSED: EditorOption<bool> = EditorOption { key: "editor.showUnused", validate: |value| boolean(value, true) };
pub(super) const SMOOTH_SCROLLING: EditorOption<bool> = EditorOption { key: "editor.smoothScrolling", validate: |value| boolean(value, false) };
/// editorConfigurationSchema.ts, not an editor option: the schema's default.
pub(super) const STABLE_PEEK: EditorOption<bool> = EditorOption { key: "editor.stablePeek", validate: |value| boolean(value, false) };
pub(super) const STICKY_SCROLL_ENABLED: EditorOption<bool> = EditorOption { key: "editor.stickyScroll.enabled", validate: |value| boolean(value, true) };
pub(super) const STICKY_SCROLL_MAX_LINE_COUNT: EditorOption<usize> = EditorOption { key: "editor.stickyScroll.maxLineCount", validate: |value| clamped_int(value, 5, 1, 20) };
pub(super) const STICKY_SCROLL_SCROLL_WITH_EDITOR: EditorOption<bool> = EditorOption { key: "editor.stickyScroll.scrollWithEditor", validate: |value| boolean(value, true) };
/// 0 is `editor.fontSize`'s.
pub(super) const SUGGEST_FONT_SIZE: EditorOption<usize> = EditorOption { key: "editor.suggestFontSize", validate: |value| clamped_int(value, 0, 0, 1000) };
/// 0 is `editor.lineHeight`'s.
pub(super) const SUGGEST_LINE_HEIGHT: EditorOption<usize> = EditorOption { key: "editor.suggestLineHeight", validate: |value| clamped_int(value, 0, 0, 1000) };
pub(super) const TAB_FOCUS_MODE: EditorOption<bool> = EditorOption { key: "editor.tabFocusMode", validate: |value| boolean(value, false) };
/// editorConfigurationSchema.ts, a model option: the schema's default and minimum.
pub(super) const TAB_SIZE: EditorOption<usize> = EditorOption { key: "editor.tabSize", validate: |value| clamped_int(value, 4, 1, MAX_SAFE_SMALL_INTEGER) };
/// `UnicodeHighlight.validateBooleanMap`: the characters mapped to `true`.
pub(super) const UNICODE_HIGHLIGHT_ALLOWED_CHARACTERS: EditorOption<Value> = EditorOption {
    key: "editor.unicodeHighlight.allowedCharacters",
    validate: |value| match value {
        Value::Object(map) => Value::Object(map.iter().filter(|(_, allowed)| **allowed == json!(true)).map(|(character, _)| (character.clone(), json!(true))).collect()),
        _ => json!({}),
    },
};
pub(super) const WORD_SEPARATORS: EditorOption<String> = EditorOption { key: "editor.wordSeparators", validate: |value| string(value, crate::editor::word_operations::DEFAULT_WORD_SEPARATORS) };
pub(super) const WORD_WRAP_INDICATOR: EditorOption<bool> = EditorOption { key: "editor.wordWrapIndicator", validate: |value| boolean(value, false) };

/// `EditorFontLigatures.validate`: `EditorFontLigatures.OFF` when undefined, `"false"`, empty or falsy.
fn font_ligatures(value: &Value) -> &str {
    match value {
        Value::Null | Value::Bool(false) => FONT_LIGATURES_OFF,
        Value::String(text) if text.is_empty() || text == "false" => FONT_LIGATURES_OFF,
        Value::String(text) if text == "true" => FONT_LIGATURES_ON,
        Value::String(text) => text,
        Value::Number(number) if number.as_f64() == Some(0.) => FONT_LIGATURES_OFF,
        _ => FONT_LIGATURES_ON,
    }
}

/// editorOptions.ts `boolean`: the string `"false"` is false, any other value is JavaScript's `Boolean(value)`.
/// shortcut: an unset option and an explicit `null` are both the default, upstream makes `null` false.
fn boolean(value: &Value, default: bool) -> bool {
    match value {
        Value::Null => default,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64() != Some(0.),
        Value::String(text) => !text.is_empty() && text != "false",
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// editorOptions.ts `clampedInt`: a string is `parseInt`, a number is clamped then truncated.
fn clamped_int(value: &Value, default: usize, minimum: usize, maximum: usize) -> usize {
    let number = match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => parse_number(text, |character| character.is_ascii_digit()),
        _ => None,
    };
    number.map_or(default, |number| number.clamp(minimum as f64, maximum as f64) as usize)
}

/// `EditorFloatOption.float`: a string is `parseFloat`.
fn float(value: &Value, default: f64) -> f64 {
    let number = match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => parse_number(text, |character| character.is_ascii_digit() || matches!(character, '.' | 'e' | 'E' | '+' | '-')),
        _ => None,
    };
    number.unwrap_or(default)
}

/// `parseInt` and `parseFloat`: the longest number at the start, after white space.
fn parse_number(text: &str, part: fn(char) -> bool) -> Option<f64> {
    let text = text.trim_start();
    let sign = usize::from(text.starts_with(['+', '-']));
    let end = sign + text[sign..].find(|character| !part(character)).unwrap_or(text.len() - sign);
    (sign + 1..=end).rev().find_map(|end| text[..end].parse().ok())
}

/// `EditorStringOption.string`.
fn string(value: &Value, default: &str) -> String {
    value.as_str().unwrap_or(default).to_string()
}

/// editorOptions.ts `stringSet`, and `EditorEnumOption.validate` before its `convert`.
fn string_set(value: &Value, default: &'static str, allowed: &[&'static str]) -> &'static str {
    value.as_str().and_then(|value| allowed.iter().find(|allowed| **allowed == value)).copied().unwrap_or(default)
}

/// `EditorFind.validate` of `seedSearchStringFromSelection` and `autoFindInSelection`.
fn find_string_set(value: &Value, default: &'static str, allowed: &[&'static str]) -> &'static str {
    match value {
        Value::Bool(true) => "always",
        Value::Bool(false) => "never",
        _ => string_set(value, default, allowed),
    }
}

/// editorOptions.ts `primitiveSet`.
fn primitive_set(value: &Value, default: Value, allowed: &[Value]) -> Value {
    allowed.iter().find(|allowed| *allowed == value).cloned().unwrap_or(default)
}

#[cfg(test)]
mod tests;
