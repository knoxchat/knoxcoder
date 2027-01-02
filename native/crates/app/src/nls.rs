//! The display language (mainImpl.ts, base/node/nls.ts): the locale from `--locale`, argv.json `locale` or the OS,
//! the language pack it resolves to, and the workbench strings that pack translates. Upstream looks each message up by
//! module and key. Command Palette items carry the `module#key` of the reference's call (port/tools/reference/ref-commands), and
//! its `nlsKeys` give the keys of the menu bar's items and the views' titles; for a palette item without one, the index
//! of src/vs `localize` calls (build.rs) maps the English message to its module and key. The pack's `vscode`
//! translation file gives the text. Another language can take its place while the app runs (`load`, then `show`).

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
#[cfg(not(test))]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, OnceLock};

use config::json::{self, ParseOptions, Segment};
use config::json_edit::{FormattingOptions, apply_edits, set_property};
use exthost::language_packs::Nls;
use serde_json::Value;

const INDEX: &str = include_str!(concat!(env!("OUT_DIR"), "/nls_index.tsv"));

/// The texts of a language pack.
struct Pack {
    nls: Nls,
    /// By module and key.
    contents: Value,
    /// By the English message.
    translations: HashMap<String, String>,
}

/// The packs that the app has read. A text borrows from its pack for as long as it likes, so a pack stays, and the way back to
/// its language reads nothing. English needs none.
static PACKS: [OnceLock<Pack>; 32] = [const { OnceLock::new() }; 32];

/// The display language among `PACKS`, which has no place for `ENGLISH`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Texts(usize);

const ENGLISH: Texts = Texts(usize::MAX);

#[cfg(not(test))]
static SHOWN: AtomicUsize = AtomicUsize::new(ENGLISH.0);

/// What the editor shows now, for whoever keeps texts to see that they are of another language.
pub fn texts() -> Texts {
    #[cfg(not(test))]
    return Texts(SHOWN.load(Ordering::Acquire));
    #[cfg(test)]
    Texts(test_pack::SHOWN.get())
}

fn shown() -> Option<&'static Pack> {
    PACKS.get(texts().0)?.get()
}

/// The language that the editor shows, which is English without a pack for the user's locale.
pub fn language() -> &'static str {
    shown().map_or("en", |pack| &pack.nls.language)
}

/// Reads the main translation file of the pack, 3 MB of JSON for Chinese, through the index.
pub fn load(nls: &Nls) -> Texts {
    if let Some(at) = PACKS.iter().position(|pack| pack.get().is_some_and(|pack| pack.nls == *nls)) {
        return Texts(at);
    }
    let main = nls.translations.get("vscode").and_then(Value::as_str);
    let Some(text) = main.and_then(|path| std::fs::read_to_string(path).ok()) else { return ENGLISH };
    let Ok(mut file) = serde_json::from_str::<Value>(&with_own_name(&text)) else { return ENGLISH };
    let mut contents = file["contents"].take();
    put_own_texts(&mut contents, &nls.language);
    let mut pack = Pack { nls: nls.clone(), translations: translations_from(INDEX, &contents), contents };
    for (at, place) in PACKS.iter().enumerate() {
        match place.set(pack) {
            Ok(()) => return Texts(at),
            Err(back) => pack = back,
        }
    }
    eprintln!("[localization] no room for another language before a restart");
    ENGLISH
}

/// Whatever asks for a text from now on gets it in this language.
pub fn show(texts: Texts) {
    #[cfg(not(test))]
    SHOWN.store(texts.0, Ordering::Release);
    #[cfg(test)]
    test_pack::SHOWN.set(texts.0);
}

/// The packs of the extension gallery translate VS Code and name it; KnoxCoder says its own name.
fn with_own_name(text: &str) -> String {
    let name = crate::product::name_long();
    text.replace("Visual Studio Code", name).replace("VS Code", name)
}

/// KnoxCoder's texts that VS Code has not, or that say something else there, by language (each in Chinese). A pack made for VS Code
/// translates VS Code's sentence, which would be wrong here, as where the updates come from.
static OWN_TEXTS: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("nls/own-texts.json")).expect("own-texts.json is JSON"));

/// Puts `OWN_TEXTS` over the pack's `contents`. A language without them shows these texts in English.
fn put_own_texts(contents: &mut Value, language: &str) {
    let Value::Object(modules) = contents else { return };
    for id in OWN_TEXTS["zh-cn"].as_object().expect("the texts by module and key").keys() {
        let (module, key) = id.split_once('#').expect("a module#key");
        if let Some(text) = OWN_TEXTS[language].get(id) {
            modules.entry(module).or_insert_with(|| Value::Object(Default::default()))[key] = text.clone();
        } else if let Some(Value::Object(module)) = modules.get_mut(module) {
            module.remove(key);
        }
    }
}

/// English message to translation; the first module translating a message wins.
// shortcut: a message two modules translate differently gets the first module's text; surfaces whose strings carry
// the reference's key use `localize_key` or `localize_in`.
fn translations_from(index: &str, contents: &Value) -> HashMap<String, String> {
    let mut translations = HashMap::new();
    for line in index.lines() {
        let mut fields = line.splitn(3, '\t');
        let (Some(module), Some(key), Some(message)) = (fields.next(), fields.next(), fields.next()) else { continue };
        let Some(translated) = contents[module][key].as_str().filter(|translated| !translated.is_empty()) else { continue };
        translations.entry(unescape(message)).or_insert_with(|| translated.to_owned());
    }
    translations
}

/// A TypeScript string literal's body as text.
fn unescape(literal: &str) -> String {
    let mut text = String::with_capacity(literal.len());
    let mut chars = literal.chars();
    while let Some(char) = chars.next() {
        if char != '\\' {
            text.push(char);
            continue;
        }
        match chars.next() {
            Some('n') => text.push('\n'),
            Some('t') => text.push('\t'),
            Some('r') => text.push('\r'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                text.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
            }
            Some(other) => text.push(other),
            None => {}
        }
    }
    text
}

/// `localize` of the call `key` (`module#key`) names: the pack's text for it, else `english`; with no key, the
/// English message's text.
pub fn localize_key<'a>(key: Option<&str>, english: &'a str) -> Cow<'a, str> {
    #[cfg(test)]
    if let (Some(key), Some(contents)) = (key, test_pack::CONTENTS.with_borrow(Clone::clone)) {
        return Cow::Owned(keyed(&contents, key, english).into_owned());
    }
    match (key, shown()) {
        (None, _) => localize(english),
        (Some(key), Some(pack)) => keyed(&pack.contents, key, english),
        (Some(_), None) => Cow::Borrowed(english),
    }
}

/// `localize(key, message, ...args)` for a title the reference dumped already formatted ("Show References" of
/// "Show {0}"): the pack's text with the arguments the English title has at the message's `{n}`. A title that does
/// not fit its message stays English, so no `{n}` reaches the UI.
pub fn localize_formatted<'a>(key: Option<&str>, english: &'a str) -> Cow<'a, str> {
    let translated = localize_key(key, english);
    if !has_argument(&translated) {
        return translated;
    }
    let filled = key.and_then(|key| TEMPLATES.get(key)).and_then(|template| arguments(template, english)).map(|arguments| format(&translated, &arguments));
    match filled {
        Some(filled) if !has_argument(&filled) => Cow::Owned(filled),
        _ => Cow::Borrowed(english),
    }
}

/// The English messages of the index that take an argument, by `module#key`.
static TEMPLATES: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    let mut templates = HashMap::new();
    for line in INDEX.lines() {
        let mut fields = line.splitn(3, '\t');
        let (Some(module), Some(key), Some(message)) = (fields.next(), fields.next(), fields.next()) else { continue };
        if has_argument(message) {
            templates.entry(format!("{module}#{key}")).or_insert_with(|| unescape(message));
        }
    }
    templates
});

/// The `{n}` of `text` as (start, end, n).
fn placeholders(text: &str) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
    text.match_indices('{').filter_map(move |(open, _)| {
        let start = open + 1;
        let close = start + text[start..].bytes().take_while(u8::is_ascii_digit).count();
        if text.as_bytes().get(close) != Some(&b'}') {
            return None;
        }
        Some((open, close + 1, text[start..close].parse().ok()?))
    })
}

fn has_argument(text: &str) -> bool {
    placeholders(text).next().is_some()
}

/// The arguments `formatted` has at `template`'s `{n}`: each is the shortest text up to the literal after it, the
/// last one the rest. None when the literals do not line up or an `{n}` repeats with another text.
fn arguments(template: &str, formatted: &str) -> Option<Vec<String>> {
    let holes: Vec<_> = placeholders(template).collect();
    let mut arguments: Vec<Option<String>> = Vec::new();
    let mut rest = formatted.strip_prefix(&template[..holes.first()?.0])?;
    for (position, &(_, end, index)) in holes.iter().enumerate() {
        let literal = &template[end..holes.get(position + 1).map_or(template.len(), |next| next.0)];
        let length = if position + 1 == holes.len() { rest.strip_suffix(literal)?.len() } else { rest.find(literal).filter(|_| !literal.is_empty())? };
        let argument = &rest[..length];
        if arguments.len() <= index {
            arguments.resize(index + 1, None);
        }
        if arguments[index].as_deref().is_some_and(|earlier| earlier != argument) {
            return None;
        }
        arguments[index] = Some(argument.to_owned());
        rest = &rest[length + literal.len()..];
    }
    arguments.into_iter().collect()
}

/// src/vs/nls.ts `localize` and `_format`: substitute once after lookup. A path containing `{1}` stays literal.
pub fn localize_args(key: &str, english: &str, arguments: &[&str]) -> String {
    format(&localize_key(Some(key), english), arguments)
}

/// strings.ts `format`: each `{n}` of `message` replaced by argument n; one without an argument stays.
fn format(message: &str, arguments: &[impl AsRef<str>]) -> String {
    let mut text = String::with_capacity(message.len());
    let mut copied = 0;
    for (start, end, index) in placeholders(message) {
        text.push_str(&message[copied..start]);
        text.push_str(arguments.get(index).map_or(&message[start..end], AsRef::as_ref));
        copied = end;
    }
    text + &message[copied..]
}

/// `localize` of a menu bar item or a view title: the reference's key for `english` in `scope` (a menu bar menu, view
/// or view container id; port/tools/reference/ref-commands `nlsKeys`), else `english`: a title the reference has no call for,
/// such as a folder's name or an extension's view, stays as it is.
pub fn localize_in<'a>(scope: &str, english: &'a str) -> Cow<'a, str> {
    #[cfg(test)]
    if let Some(contents) = test_pack::CONTENTS.with_borrow(Clone::clone) {
        return Cow::Owned(scoped(&contents, scope, english).into_owned());
    }
    match shown() {
        Some(pack) => scoped(&pack.contents, scope, english),
        None => Cow::Borrowed(english),
    }
}

fn scoped<'a>(contents: &'a Value, scope: &str, english: &'a str) -> Cow<'a, str> {
    match crate::command_palette::REFERENCE["nlsKeys"][scope][english].as_str() {
        Some(key) => keyed(contents, key, english),
        None => Cow::Borrowed(english),
    }
}

fn keyed<'a>(contents: &'a Value, key: &str, english: &'a str) -> Cow<'a, str> {
    let (module, key) = key.split_once('#').expect("a module#key");
    match contents[module][key].as_str().filter(|translated| !translated.is_empty()) {
        Some(translated) => Cow::Borrowed(translated),
        None => Cow::Borrowed(english),
    }
}

/// `localize`: the active language pack's text for an English workbench message.
fn localize(english: &str) -> Cow<'_, str> {
    match shown().and_then(|pack| pack.translations.get(english)) {
        Some(translated) => Cow::Borrowed(translated),
        None => Cow::Borrowed(english),
    }
}

/// `getUserDefinedLocale` then `app.getLocale()`: `--locale`, argv.json `locale`, else the OS's first preferred
/// language, lowercased; Chinese becomes zh-cn or zh-tw (`processZhLocale`).
pub fn user_locale(locale_flag: Option<&str>, argv_file: &Path) -> String {
    let argv_locale = || {
        let content = std::fs::read_to_string(argv_file).ok()?;
        let argv = json::parse(&content, &mut Vec::new(), ParseOptions::default())?;
        argv["locale"].as_str().map(str::to_owned)
    };
    match locale_flag.map(str::to_owned).or_else(argv_locale) {
        Some(locale) => locale.to_lowercase(),
        None => normalized_os_locale(),
    }
}

fn normalized_os_locale() -> String {
    process_zh_locale(&os_locale().to_lowercase())
}

/// base/node/nls.ts keeps locale and availableLanguages for vscode-nls.
pub fn extension_host_env(nls: &Nls) -> (String, String) {
    let languages = if nls.language == "en" { serde_json::json!({}) } else { serde_json::json!({ "*": nls.language }) };
    let config = serde_json::json!({
        "userLocale": nls.user_locale,
        "osLocale": normalized_os_locale(),
        "resolvedLanguage": nls.language,
        "locale": nls.user_locale,
        "availableLanguages": languages,
    });
    ("VSCODE_NLS_CONFIG".into(), config.to_string())
}

#[cfg(target_os = "macos")]
fn os_locale() -> String {
    let languages = objc2_foundation::NSLocale::preferredLanguages();
    languages.firstObject().map_or_else(|| "en".to_owned(), |language| language.to_string())
}

/// Chromium's locale on Linux: the first of `LC_ALL`, `LC_MESSAGES` and `LANG` that is set, `C` and `POSIX` as en-US.
#[cfg(target_os = "linux")]
fn os_locale() -> String {
    let variable = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(|key| std::env::var(key).ok().filter(|value| !value.is_empty()));
    let locale = variable.as_deref().unwrap_or("C").split(['.', '@']).next().unwrap_or_default();
    match locale {
        "" | "C" | "POSIX" => "en-US".to_owned(),
        locale => locale.replace('_', "-"),
    }
}

/// Chromium's locale on Windows: the first of the user's preferred UI languages (`GetUserPreferredUILanguages`).
#[cfg(target_os = "windows")]
fn os_locale() -> String {
    use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    let (mut count, mut length) = (0, 0);
    // SAFETY: a null buffer asks for the length, written to `length`.
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, std::ptr::null_mut(), &mut length) } == 0 {
        return "en-US".to_owned();
    }
    let mut buffer = vec![0u16; length as usize];
    // SAFETY: `buffer` holds the `length` units the first call asked for.
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, buffer.as_mut_ptr(), &mut length) } == 0 {
        return "en-US".to_owned();
    }
    let first = buffer.split(|&unit| unit == 0).next().unwrap_or_default();
    if first.is_empty() { "en-US".to_owned() } else { String::from_utf16_lossy(first) }
}

pub fn process_zh_locale(locale: &str) -> String {
    if !locale.starts_with("zh") {
        return locale.to_owned();
    }
    match locale.split('-').nth(1) {
        Some("hans" | "cn" | "sg" | "my") => "zh-cn".into(),
        _ => "zh-tw".into(),
    }
}

/// localeService.ts `writeLocaleValue`: argv.json `locale` set, or removed for `None`.
pub fn write_argv_locale(argv_file: &Path, locale: Option<&str>, options: impl FnOnce(&str) -> FormattingOptions) -> std::io::Result<()> {
    let content = std::fs::read_to_string(argv_file).unwrap_or_default();
    let value = locale.map(Value::from);
    let edits = set_property(&content, &[Segment::Key("locale".into())], value.as_ref(), &options(&content));
    if let Some(folder) = argv_file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(argv_file, apply_edits(&content, &edits))
}

/// A language pack for tests, which run side by side in one process, so each has the display language of its thread.
#[cfg(test)]
pub mod test_pack {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use serde_json::Value;

    thread_local! {
        pub(crate) static CONTENTS: RefCell<Option<Rc<Value>>> = const { RefCell::new(None) };
        pub(super) static SHOWN: Cell<usize> = const { Cell::new(super::ENGLISH.0) };
    }

    /// Answers `localize_key` and `localize_in` from the pack's `contents` on this thread (gpui tests run on one)
    /// until the guard drops.
    pub fn set(contents: Value) -> impl Drop {
        CONTENTS.set(Some(Rc::new(contents)));
        Reset
    }

    struct Reset;

    impl Drop for Reset {
        fn drop(&mut self) {
            CONTENTS.set(None);
        }
    }
}

#[cfg(test)]
mod own_name_tests;
#[cfg(test)]
mod tests;
