//! fontInfo.ts `BareFontInfo._create` and fontInfoFromSettings.ts: the code editor's font family, size and line
//! height from `editor.fontFamily`, `editor.fontSize` and `editor.lineHeight`, scaled by the editor zoom, its
//! weight from `editor.fontWeight` and its OpenType features from `editor.fontLigatures`.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use gpui::{FontFallbacks, FontFeatureTag, FontFeatures, FontWeight, Styled, Window, font};

use super::EDITOR_FONT;
use crate::editor::OpenEditor;
use crate::workbench::Workbench;
use crate::workbench::editor_options::{FONT_FAMILY, FONT_SIZE, FONT_WEIGHT, LINE_HEIGHT};

/// fontInfo.ts `GOLDEN_LINE_HEIGHT_RATIO`.
const GOLDEN_LINE_HEIGHT_RATIO: f32 = if cfg!(target_os = "macos") { 1.5 } else { 1.35 };
/// fontInfo.ts `MINIMUM_LINE_HEIGHT`.
const MINIMUM_LINE_HEIGHT: f32 = 8.;

/// The font a code editor draws its text with, the zoom applied.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(in crate::workbench) struct EditorFont {
    pub(in crate::workbench) family: &'static str,
    /// The rest of `editor.fontFamily`'s installed families, tried glyph by glyph after `family`. Only the fonts
    /// `editor_font` and `global_editor_font` resolve carry them; `bare_font_info` leaves `None`.
    pub(in crate::workbench) fallbacks: EditorFallbacks,
    pub(in crate::workbench) weight: FontWeight,
    pub(in crate::workbench) size: f32,
    pub(in crate::workbench) line_height: f32,
}

/// The installed families of `editor.fontFamily` after the first, interned like the family names so that
/// `EditorFont` and `EditorMetrics` stay `Copy`.
pub(in crate::workbench) type EditorFallbacks = Option<&'static FontFallbacks>;

/// Styles `fontFallbacks` on an element: `Styled` has `font_family` but no setter for the fallbacks.
pub(in crate::workbench) trait EditorFontStyled: Styled + Sized {
    fn font_fallbacks(mut self, fallbacks: EditorFallbacks) -> Self {
        self.text_style().font_fallbacks = fallbacks.cloned();
        self
    }
}

impl<T: Styled> EditorFontStyled for T {}

impl Workbench {
    /// fontInfoFromSettings.ts `createBareFontInfoFromValidatedSettings` of `editor`'s options, with the editor zoom.
    pub(in crate::workbench) fn editor_font(&self, editor: &OpenEditor, window: &Window) -> EditorFont {
        let list = self.editor_option(editor, &FONT_FAMILY);
        let family = resolve_family(&list, window);
        let fallbacks = resolve_editor_fallbacks(&list, window);
        EditorFont { fallbacks, ..bare_font_info(family, self.editor_option(editor, &FONT_WEIGHT), self.editor_option(editor, &FONT_SIZE), self.editor_option(editor, &LINE_HEIGHT), self.editor_zoom.multiplier()) }
    }

    /// `editor_font` outside a code editor: no language override.
    pub(in crate::workbench) fn global_editor_font(&self, window: &Window) -> EditorFont {
        let list = self.global_editor_option(&FONT_FAMILY);
        let family = resolve_family(&list, window);
        let fallbacks = resolve_editor_fallbacks(&list, window);
        EditorFont { fallbacks, ..bare_font_info(family, self.global_editor_option(&FONT_WEIGHT), self.global_editor_option(&FONT_SIZE), self.global_editor_option(&LINE_HEIGHT), self.editor_zoom.multiplier()) }
    }

    /// `editor_font_info`'s size without its family lookup (a lock and the option's `String`): the em of the
    /// decorations, read once per inlay hint, color box or code lens.
    pub(in crate::workbench) fn editor_font_size(&self, editor: &OpenEditor) -> f32 {
        self.editor_option(editor, &FONT_SIZE) * self.editor_zoom.multiplier()
    }

    /// `editor_font_size` of the active code editor, else the configuration's.
    pub(in crate::workbench) fn active_editor_font_size(&self) -> f32 {
        self.active_editor_option(&FONT_SIZE) * self.editor_zoom.multiplier()
    }

    /// `editor_font`'s family where the editor's text resolved it, for the parts drawn inside it.
    pub(in crate::workbench) fn editor_font_family(&self, editor: &OpenEditor) -> &'static str {
        RESOLVED.lock().unwrap().get(&self.editor_option(editor, &FONT_FAMILY)).copied().unwrap_or(EDITOR_FONT)
    }

    /// `editor_font` as the editor's text resolved it: the font info of the widgets drawn over a code editor.
    pub(in crate::workbench) fn editor_font_info(&self, editor: &OpenEditor) -> EditorFont {
        bare_font_info(self.editor_font_family(editor), self.editor_option(editor, &FONT_WEIGHT), self.editor_option(editor, &FONT_SIZE), self.editor_option(editor, &LINE_HEIGHT), self.editor_zoom.multiplier())
    }

    /// `editor_font_info` of the active code editor, else `global_editor_font_info`.
    pub(in crate::workbench) fn active_editor_font_info(&self) -> EditorFont {
        match self.editors.active() {
            Some(editor) => self.editor_font_info(editor),
            None => self.global_editor_font_info(),
        }
    }

    /// `global_editor_font` as an editor resolved it, else in the port's editor font: the font info of the views
    /// that read the `editor` configuration (`createBareFontInfoFromRawSettings`).
    pub(in crate::workbench) fn global_editor_font_info(&self) -> EditorFont {
        let family = RESOLVED.lock().unwrap().get(&self.global_editor_option(&FONT_FAMILY)).copied().unwrap_or(EDITOR_FONT);
        bare_font_info(family, self.global_editor_option(&FONT_WEIGHT), self.global_editor_option(&FONT_SIZE), self.global_editor_option(&LINE_HEIGHT), self.editor_zoom.multiplier())
    }
}

#[cfg(test)]
impl Workbench {
    /// For tests that measure in the editor's font: macOS's default Menlo 12px with 18px lines, on every platform
    /// (elsewhere upstream's default is 14px at a 1.35 ratio). `editor.lineHeight` 1.5 is a multiple of the size, so
    /// a test that changes `editor.fontSize` gets the same line height everywhere.
    pub(in crate::workbench) fn pin_editor_font(&mut self) {
        // `default_settings` has no user folder to write to: settings of a folder of the test's own.
        if !self.settings.lock().unwrap().user_home().exists() {
            let home = std::env::temp_dir().join(format!("code-gpui-{}-{}", crate::test_name(), std::process::id()));
            std::fs::create_dir_all(&home).unwrap();
            *self.settings.lock().unwrap() = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), home, None);
        }
        self.update_setting("editor.fontFamily", serde_json::json!(EDITOR_FONT));
        self.update_setting("editor.fontSize", serde_json::json!(12));
        self.update_setting("editor.lineHeight", serde_json::json!(1.5));
        assert_eq!(self.global_editor_option(&LINE_HEIGHT), 1.5, "the settings take the pinned font");
    }
}

pub(in crate::workbench) fn bare_font_info(family: &'static str, weight: FontWeight, font_size: f32, line_height: f32, zoom: f32) -> EditorFont {
    let line_height = match line_height {
        0. => GOLDEN_LINE_HEIGHT_RATIO * font_size,
        height if height < MINIMUM_LINE_HEIGHT => height * font_size,
        height => height,
    };
    let line_height = line_height.round().max(MINIMUM_LINE_HEIGHT);
    EditorFont { family, fallbacks: None, weight, size: font_size * zoom, line_height: (line_height * zoom).trunc() }
}

/// A generic `monospace`, first installed wins: the Linux and Windows text systems match only installed family
/// names (rscode#269). Chromium's own: fontconfig's `monospace` on Linux, Consolas on Windows.
const MONOSPACE_FAMILIES: &[&str] = if cfg!(target_os = "linux") {
    LINUX_MONOSPACE_FAMILIES
} else if cfg!(target_os = "windows") {
    &["Consolas", "Courier New"]
} else {
    &[EDITOR_FONT]
};
const LINUX_MONOSPACE_FAMILIES: &[&str] = &["DejaVu Sans Mono", "Liberation Mono", "Noto Sans Mono", "Ubuntu Mono", "Droid Sans Mono"];

#[cfg(target_os = "linux")]
struct LinuxFonts {
    monospace: Vec<&'static str>,
    families: Vec<String>,
}

#[cfg(target_os = "linux")]
static LINUX_FONTS: std::sync::OnceLock<LinuxFonts> = std::sync::OnceLock::new();

/// Enumerating GPUI's font database is independent of fc-match. Publish both results even on
/// systems without fontconfig's CLI, so icon-only fallback families are still available.
#[cfg(target_os = "linux")]
pub(crate) fn warm_linux_monospace(cx: &mut gpui::App) {
    let text_system = cx.text_system().clone();
    cx.spawn(async move |cx| {
        let fonts = cx.background_executor().spawn(async move {
            let alias = probe_fontconfig_monospace();
            let monospace = alias.as_deref().map(intern).into_iter().chain(LINUX_MONOSPACE_FAMILIES.iter().copied()).collect();
            LinuxFonts { monospace, families: text_system.all_font_names() }
        }).await;
        cx.update(|cx| {
            if LINUX_FONTS.set(fonts).is_ok() {
                let mut editors = RESOLVED.lock().unwrap();
                let mut terminals = RESOLVED_WITH_FALLBACKS.lock().unwrap();
                let mut fallbacks = RESOLVED_FALLBACKS.lock().unwrap();
                if !editors.is_empty() || !terminals.is_empty() || !fallbacks.is_empty() {
                    editors.clear();
                    terminals.clear();
                    fallbacks.clear();
                    drop(fallbacks);
                    drop(terminals);
                    drop(editors);
                    cx.refresh_windows();
                }
            }
        });
    })
    .detach();
}

/// Startup can inherit the project's working directory from the CLI before trust is established.
#[cfg(any(target_os = "linux", test))]
fn fontconfig_candidates(path: &std::ffi::OsStr) -> impl Iterator<Item = std::path::PathBuf> + '_ {
    std::env::split_paths(path).filter(|dir| dir.is_absolute()).map(|dir| dir.join("fc-match"))
}

#[cfg(target_os = "linux")]
fn probe_fontconfig_monospace() -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let executable = fontconfig_candidates(&std::env::var_os("PATH")?).find(|path| path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))?;
    let output = std::process::Command::new(executable).args(["-f", "%{family}\n", "monospace"]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_fc_match_family(&String::from_utf8_lossy(&output.stdout))
}

/// A font can list comma-separated localized family names.
#[cfg(any(target_os = "linux", test))]
fn parse_fc_match_family(output: &str) -> Option<String> {
    output.lines().next()?.split(',').map(str::trim).find(|name| !name.is_empty()).map(str::to_owned)
}

fn monospace_families() -> &'static [&'static str] {
    #[cfg(target_os = "linux")]
    if let Some(fonts) = LINUX_FONTS.get() {
        return &fonts.monospace;
    }
    MONOSPACE_FAMILIES
}

/// terminalConfigurationService.ts getFont appends monospace. A generic name contributes only its
/// first installed face, once, at its first position. Editors stop after the first hit.
fn installed_families<'a>(list: &'a str, monospace: &'a [&'a str], installed: impl Fn(&str) -> Option<String> + 'a) -> impl Iterator<Item = String> + 'a {
    let mut tried_monospace = false;
    list.split(',').chain(["monospace"]).filter_map(move |name| {
        let name = name.trim().trim_matches(['"', '\'']).trim();
        if name.eq_ignore_ascii_case("monospace") {
            if tried_monospace {
                return None;
            }
            tried_monospace = true;
            monospace.iter().copied().find_map(&installed)
        } else if name.is_empty() {
            None
        } else {
            installed(name)
        }
    })
}

static RESOLVED: LazyLock<Mutex<HashMap<String, &'static str>>> = LazyLock::new(Default::default);
static RESOLVED_FALLBACKS: LazyLock<Mutex<HashMap<String, EditorFallbacks>>> = LazyLock::new(Default::default);
type TerminalFamily = (&'static str, Option<FontFallbacks>);
static RESOLVED_WITH_FALLBACKS: LazyLock<Mutex<HashMap<String, TerminalFamily>>> = LazyLock::new(Default::default);

fn linux_font_names() -> &'static [String] {
    #[cfg(target_os = "linux")]
    if let Some(fonts) = LINUX_FONTS.get() {
        return &fonts.families;
    }
    &[]
}

fn canonical_name<'a>(name: &str, families: &'a [String]) -> Option<&'a str> {
    families.iter().find(|family| family.eq_ignore_ascii_case(name)).map(String::as_str)
}

/// CosmicTextSystem::load_family matches exact names. Retry a miss with the installed spelling.
#[cfg(any(target_os = "linux", test))]
fn linux_family(name: &str, lookup: impl Fn(&str) -> Option<String>, names: &[String]) -> Option<String> {
    lookup(name).or_else(|| {
        let canonical = canonical_name(name, names)?;
        if canonical == name { None } else { lookup(canonical) }
    })
}

fn installed_family(window: &Window, name: &str) -> Option<String> {
    // Every macOS ships Menlo. Elsewhere it is probed like any other family.
    if cfg!(target_os = "macos") && name.eq_ignore_ascii_case(EDITOR_FONT) {
        return Some(EDITOR_FONT.to_owned());
    }
    let text_system = window.text_system();
    let lookup = |name: &str| {
        let font_id = text_system.resolve_font(&font(name.to_owned()));
        let resolved = text_system.get_font_for_id(font_id)?;
        resolved.family.eq_ignore_ascii_case(name).then(|| resolved.family.to_string())
    };
    #[cfg(target_os = "linux")]
    {
        linux_family(name, lookup, linux_font_names())
    }
    #[cfg(not(target_os = "linux"))]
    lookup(name)
}

fn first_installed(families: &mut impl Iterator<Item = String>) -> &'static str {
    families.next().as_deref().map_or(EDITOR_FONT, intern)
}

pub(in crate::workbench) fn resolve_family(list: &str, window: &Window) -> &'static str {
    if let Some(family) = RESOLVED.lock().unwrap().get(list) {
        return family;
    }
    let family = first_installed(&mut installed_families(list, monospace_families(), |name| installed_family(window, name)));
    RESOLVED.lock().unwrap().insert(list.to_string(), family);
    family
}

/// `resolve_family`'s list as the editor draws it: the fallbacks the terminal passes to GPUI, leaked once per distinct
/// `editor.fontFamily` value like `intern` does the family names (rscode#1422).
pub(in crate::workbench) fn resolve_editor_fallbacks(list: &str, window: &Window) -> EditorFallbacks {
    if let Some(fallbacks) = RESOLVED_FALLBACKS.lock().unwrap().get(list) {
        return *fallbacks;
    }
    let fallbacks = resolve_family_with_fallbacks(list, window).1.map(intern_fallbacks);
    RESOLVED_FALLBACKS.lock().unwrap().insert(list.to_owned(), fallbacks);
    fallbacks
}

pub(in crate::workbench) fn resolve_family_with_fallbacks(list: &str, window: &Window) -> TerminalFamily {
    if let Some(resolved) = RESOLVED_WITH_FALLBACKS.lock().unwrap().get(list) {
        return resolved.clone();
    }
    let resolved = resolve_families(list, monospace_families(), |name| installed_family(window, name), linux_font_names());
    RESOLVED_WITH_FALLBACKS.lock().unwrap().insert(list.to_owned(), resolved.clone());
    resolved
}

fn resolve_families(list: &str, monospace: &[&str], installed: impl Fn(&str) -> Option<String>, names: &[String]) -> TerminalFamily {
    let mut families = installed_families(list, monospace, &installed);
    let primary = first_installed(&mut families);
    // CosmicTextSystem::font_id requires the primary face to contain 'm'. Its load_family
    // accepts icon-only fallbacks, including ones listed before the first usable text face.
    let fallback = |name: &str| canonical_name(name, names).map(str::to_owned).or_else(|| installed(name));
    let mut fallbacks: Vec<String> = Vec::new();
    let add = |family: String| {
        if !family.eq_ignore_ascii_case(primary) && !fallbacks.iter().any(|existing| existing.eq_ignore_ascii_case(&family)) {
            fallbacks.push(family);
        }
    };
    if names.is_empty() {
        families.for_each(add);
    } else {
        installed_families(list, monospace, fallback).for_each(add);
    }
    (primary, (!fallbacks.is_empty()).then(|| FontFallbacks::from_fonts(fallbacks)))
}

/// `intern` for a fallback list: an equal list is leaked once, however many `editor.fontFamily` values or cache clears produce it.
fn intern_fallbacks(fallbacks: FontFallbacks) -> &'static FontFallbacks {
    static LISTS: LazyLock<Mutex<Vec<&'static FontFallbacks>>> = LazyLock::new(Default::default);
    let mut lists = LISTS.lock().unwrap();
    if let Some(interned) = lists.iter().find(|interned| interned.fallback_list() == fallbacks.fallback_list()) {
        return interned;
    }
    let interned: &'static FontFallbacks = Box::leak(Box::new(fallbacks));
    lists.push(interned);
    interned
}

fn intern(family: &str) -> &'static str {
    static FAMILIES: LazyLock<Mutex<Vec<&'static str>>> = LazyLock::new(Default::default);
    let mut families = FAMILIES.lock().unwrap();
    if let Some(interned) = families.iter().find(|interned| **interned == family) {
        return interned;
    }
    let interned: &'static str = Box::leak(family.to_owned().into_boxed_str());
    families.push(interned);
    interned
}

/// editorOptions.ts `EditorFontLigatures.OFF`: `editor.fontLigatures` unset, `false` or empty.
pub(in crate::workbench) const FONT_LIGATURES_OFF: &str = r#""liga" off, "calt" off"#;
/// editorOptions.ts `EditorFontLigatures.ON`: `editor.fontLigatures` `true`.
pub(in crate::workbench) const FONT_LIGATURES_ON: &str = r#""liga" on, "calt" on"#;

/// The custom `editor.fontLigatures` strings `font_feature_settings` has parsed, at most `PARSED_CAPACITY`.
static PARSED: LazyLock<Mutex<HashMap<String, FontFeatures>>> = LazyLock::new(Mutex::default);
const PARSED_CAPACITY: usize = 32;

/// `editor.fontLigatures` as fontInfo.ts `fontFeatureSettings` takes it, the CSS `font-feature-settings` of the
/// editor's text (`normal | [<string> [<integer [0,∞]> | on | off]?]#`), as the OpenType features GPUI shapes with: a
/// tag is 4 printable ASCII characters (one that is not 4 ASCII letters or digits names no feature and is skipped), its
/// value 1 when left out, and of a tag given twice the last counts; a comment outside a quoted tag is a token boundary, whitespace is CSS's only, and a quoted tag's CSS escapes (`\\6c iga`) are decoded first.
/// `normal`, and a value the property rejects, leave the font's own features (CSS drops the declaration). Parsed once per value;
/// `EditorFontLigatures.OFF` and `ON`, the value of every editor that leaves the setting a boolean, without a lock or a
/// hash, as the text area reads it on each frame (docs/performance.md, rule 3).
pub(in crate::workbench) fn font_feature_settings(settings: &str) -> FontFeatures {
    static OFF: LazyLock<FontFeatures> = LazyLock::new(|| FontFeatures::new(parse_font_feature_settings(FONT_LIGATURES_OFF).unwrap_or_default()));
    static ON: LazyLock<FontFeatures> = LazyLock::new(|| FontFeatures::new(parse_font_feature_settings(FONT_LIGATURES_ON).unwrap_or_default()));
    match settings {
        FONT_LIGATURES_OFF => return OFF.clone(),
        FONT_LIGATURES_ON => return ON.clone(),
        _ => {}
    }
    let mut parsed = PARSED.lock().unwrap();
    if let Some(features) = parsed.get(settings) {
        return features.clone();
    }
    let features = FontFeatures::new(parse_font_feature_settings(settings).unwrap_or_default());
    // Every string the setting has held, the rejected ones too: bounded, as a settings file edited live passes through
    // many. Only the insert pays for it; a cleared value is parsed again on its next read.
    if parsed.len() >= PARSED_CAPACITY {
        parsed.clear();
    }
    parsed.insert(settings.to_owned(), features.clone());
    features
}

fn parse_font_feature_settings(settings: &str) -> Option<Vec<(FontFeatureTag, u32)>> {
    let mut features: Vec<(FontFeatureTag, u32)> = Vec::new();
    let mut rest = skip_space_and_comments(settings);
    let (word, after) = css_token(rest);
    if word.eq_ignore_ascii_case("normal") && skip_space_and_comments(after).is_empty() {
        return Some(features);
    }
    loop {
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (tag, after_tag) = css_string(&rest[1..], quote)?;
        if tag.len() != 4 || !tag.bytes().all(|byte| (0x20..=0x7e).contains(&byte)) {
            return None;
        }
        let (value, after) = css_token(skip_space_and_comments(after_tag));
        let value = match value {
            "" => 1,
            value if value.eq_ignore_ascii_case("on") => 1,
            value if value.eq_ignore_ascii_case("off") => 0,
            value => value.parse().ok()?,
        };
        // CSS accepts any 4 printable characters; a tag that is not 4 ASCII letters or digits names no OpenType
        // feature, so it shapes nothing while the rest of the declaration still counts.
        if let Ok(tag) = tag.parse::<FontFeatureTag>() {
            features.retain(|(other, _)| *other != tag);
            features.push((tag, value));
        }
        rest = skip_space_and_comments(after);
        match rest.strip_prefix(',') {
            Some(next) => rest = skip_space_and_comments(next),
            None if rest.is_empty() => return Some(features),
            None => return None,
        }
    }
}

/// CSS Syntax 4.3.2: a comment is a token boundary, skipped with the whitespace around it; one left open runs to the
/// end. Only outside a quoted tag, whose contents are a CSS string.
fn skip_space_and_comments(mut rest: &str) -> &str {
    loop {
        rest = rest.trim_start_matches(is_css_whitespace);
        match rest.strip_prefix("/*") {
            Some(comment) => rest = comment.find("*/").map_or("", |end| &comment[end + 2..]),
            None => return rest,
        }
    }
}

/// CSS Syntax 4.2 whitespace: space, tab, line feed, form feed and carriage return, not Unicode's (U+00A0 is not).
fn is_css_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0c' | '\r')
}

/// CSS Syntax 4.3.5 consume a string token: the decoded contents of the string that follows its opening `quote`, and what
/// follows its closing one. `\` escapes: 1 to 6 hex digits are a code point and one whitespace after them ends the escape
/// and is consumed (`\r\n` counts as one), a backslash before a newline continues the line, and `\x` is `x`; a code
/// point that is 0, a surrogate or above U+10FFFF is U+FFFD. `None` for a string left open or broken by a bare newline
/// (CSS's bad-string), where the caller rejects the declaration. A comment marker inside is text.
fn css_string(rest: &str, quote: char) -> Option<(String, &str)> {
    let mut decoded = String::new();
    let mut chars = rest.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            c if c == quote => return Some((decoded, &rest[at + c.len_utf8()..])),
            '\n' | '\r' | '\x0c' => return None,
            '\\' => match chars.next() {
                None => return None,
                Some((_, '\n' | '\x0c')) => {}
                Some((_, '\r')) => {
                    chars.next_if(|&(_, next)| next == '\n');
                }
                Some((_, first)) if first.is_ascii_hexdigit() => {
                    let mut code = first.to_digit(16)?;
                    for _ in 1..6 {
                        match chars.next_if(|&(_, next)| next.is_ascii_hexdigit()) {
                            Some((_, digit)) => code = code * 16 + digit.to_digit(16)?,
                            None => break,
                        }
                    }
                    if let Some((_, terminator)) = chars.next_if(|&(_, next)| is_css_whitespace(next)) {
                        if terminator == '\r' {
                            chars.next_if(|&(_, next)| next == '\n');
                        }
                    }
                    decoded.push(char::from_u32(code).filter(|&c| c != '\0').unwrap_or('\u{fffd}'));
                }
                Some((_, escaped)) => decoded.push(escaped),
            },
            c => decoded.push(c),
        }
    }
    None
}

/// The ident or number at the start of `rest`, up to whitespace, a comma or a comment, and what follows it.
fn css_token(rest: &str) -> (&str, &str) {
    rest.split_at(rest.find(|c: char| is_css_whitespace(c) || matches!(c, ',' | '/')).unwrap_or(rest.len()))
}

#[cfg(test)]
mod tests;
