//! Language packs (platform/languagePacks/node/languagePacks.ts) and the display language
//! (base/node/nls.ts `resolveNLSConfiguration`). `languagepacks.json` in the user data folder maps each language
//! to the installed extensions contributing `localizations` and their translation files by id.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, RwLock};

use md5::Digest;
use serde_json::{Map, Value, json};

use crate::scan::ScannedExtension;

/// `INLSConfiguration` fields the port reads: the language the window shows and its translation files by id.
#[derive(Clone, Debug, PartialEq)]
pub struct Nls {
    pub user_locale: String,
    /// `resolvedLanguage`: the language pack's language, else "en".
    pub language: String,
    /// The language pack's `translations` (id to file path); empty for "en".
    pub translations: Map<String, Value>,
}

impl Nls {
    pub fn english(user_locale: &str) -> Nls {
        Nls { user_locale: user_locale.into(), language: "en".into(), translations: Map::new() }
    }
}

static ENGLISH: LazyLock<Nls> = LazyLock::new(|| Nls::english("en"));
static NLS: RwLock<Option<&'static Nls>> = RwLock::new(None);

/// The display language, at startup and when the user chooses another one. A scan reads the manifests in this language, and an
/// extension host starts with it.
pub fn set_nls(nls: Nls) {
    // Whoever reads the language keeps it for as long as they like. Each one is a few kilobytes and stays once.
    static SEEN: Mutex<Vec<&'static Nls>> = Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap();
    let nls = match seen.iter().find(|known| ***known == nls) {
        Some(known) => *known,
        None => {
            let nls: &'static Nls = Box::leak(Box::new(nls));
            seen.push(nls);
            nls
        }
    };
    *NLS.write().unwrap() = Some(nls);
}

/// `MainThreadLocalization`: `$fetchBuiltInBundleUri` answers the translation file's URI or undefined,
/// `$fetchBundleContents` the file's text, rejecting as `fileService.readFile` does when it cannot be read.
pub fn serve_localization(method: &str, args: &[Value]) -> Result<Value, Value> {
    match method {
        "$fetchBuiltInBundleUri" => {
            let (Some(id), Some(language)) = (args.first().and_then(Value::as_str), args.get(1).and_then(Value::as_str)) else { return Ok(Value::Null) };
            let path = built_in_bundle_path(nls(), id, language);
            Ok(path.map_or(Value::Null, |path| crate::scan::file_uri(&path)))
        }
        "$fetchBundleContents" => {
            let path = args.first().map(config::uri::json_fs_path).unwrap_or_default();
            std::fs::read_to_string(&path).map(Value::String).map_err(|error| crate::main_thread::serialized_error(&format!("Unable to read file '{path}' ({error})")))
        }
        _ => Ok(Value::Null),
    }
}

/// `platform.language` and the NLS configuration of this process.
pub fn nls() -> &'static Nls {
    NLS.read().unwrap().unwrap_or(&ENGLISH)
}

/// `LanguagePacksCache.languagePacksFilePath`.
pub fn language_packs_file(user_data: &Path) -> PathBuf {
    user_data.join("languagepacks.json")
}

/// The cached language packs, `{}` when the file is missing or broken (`withLanguagePacks`).
pub fn read_language_packs(user_data: &Path) -> Map<String, Value> {
    let text = std::fs::read_to_string(language_packs_file(user_data)).unwrap_or_default();
    serde_json::from_str::<Map<String, Value>>(&text).unwrap_or_default()
}

/// `LanguagePacksCache.update`: the packs rebuilt from the installed extensions, written back.
pub fn update_language_packs(user_data: &Path, installed: &[ScannedExtension]) -> anyhow::Result<Map<String, Value>> {
    let packs = language_packs_from(installed);
    std::fs::write(language_packs_file(user_data), serde_json::to_string(&packs)?)?;
    Ok(packs)
}

/// The packs that the app brings (`<extensions>/language-pack-*`), read from the app itself and never from languagepacks.json:
/// the folder of the app can be another one at each start, as that of an AppImage. Their manifests are read as they are,
/// because `scan_extension` needs the display language that this is for.
pub fn built_in_language_packs(extensions: &Path) -> Map<String, Value> {
    let read = |entry: std::io::Result<std::fs::DirEntry>| {
        let entry = entry.ok()?;
        let name = entry.file_name().into_string().ok().filter(|name| name.starts_with("language-pack-"))?;
        let manifest: Value = serde_json::from_slice(&std::fs::read(entry.path().join("package.json")).ok()?).ok()?;
        Some(ScannedExtension { id: name, location: entry.path(), description: manifest.into() })
    };
    let packs: Vec<_> = std::fs::read_dir(extensions).into_iter().flatten().filter_map(read).collect();
    language_packs_from(&packs)
}

/// Whether installing or uninstalling `extension` changes the language packs (`postInstallExtension`, `postUninstallExtension`).
pub fn contributes_localizations(extension: &ScannedExtension) -> bool {
    extension.description["contributes"]["localizations"].as_array().is_some_and(|localizations| !localizations.is_empty())
}

/// `createLanguagePacksFromExtensions`.
pub fn language_packs_from(installed: &[ScannedExtension]) -> Map<String, Value> {
    let mut packs = Map::new();
    for extension in installed.iter().filter(|extension| contributes_localizations(extension)) {
        let manifest = &extension.description;
        let identifier = json!({ "id": extension.id, "uuid": manifest["uuid"].as_str().or(manifest["__metadata"]["id"].as_str()) });
        let version = manifest["version"].clone();
        for localization in manifest["contributes"]["localizations"].as_array().into_iter().flatten().filter(|localization| is_valid_localization(localization)) {
            let language = localization["languageId"].as_str().expect("validated");
            let pack = packs.entry(language).or_insert_with(|| {
                let label = localization["localizedLanguageName"].as_str().or(localization["languageName"].as_str());
                json!({ "hash": "", "extensions": [], "translations": {}, "label": label })
            });
            let extensions = pack["extensions"].as_array_mut().expect("created with an array");
            match extensions.iter_mut().find(|entry| entry["extensionIdentifier"]["id"].as_str().is_some_and(|id| id.eq_ignore_ascii_case(&extension.id))) {
                Some(entry) => entry["version"] = version.clone(),
                None => extensions.push(json!({ "extensionIdentifier": identifier, "version": version })),
            }
            for translation in localization["translations"].as_array().into_iter().flatten() {
                let path = extension.location.join(translation["path"].as_str().expect("validated"));
                pack["translations"][translation["id"].as_str().expect("validated")] = json!(path.to_string_lossy());
            }
        }
    }
    for pack in packs.values_mut() {
        let mut md5 = md5::Md5::new();
        for extension in pack["extensions"].as_array().into_iter().flatten() {
            let identifier = &extension["extensionIdentifier"];
            md5.update(identifier["uuid"].as_str().or(identifier["id"].as_str()).unwrap_or_default());
            md5.update(extension["version"].as_str().unwrap_or_default());
        }
        pack["hash"] = json!(md5.finalize().iter().map(|byte| format!("{byte:02x}")).collect::<String>());
    }
    packs
}

fn is_valid_localization(localization: &Value) -> bool {
    let translations = localization["translations"].as_array();
    localization["languageId"].is_string()
        && translations.is_some_and(|translations| !translations.is_empty() && translations.iter().all(|translation| translation["id"].is_string() && translation["path"].is_string()))
        && (localization["languageName"].is_null() || localization["languageName"].is_string())
        && (localization["localizedLanguageName"].is_null() || localization["localizedLanguageName"].is_string())
}

/// `resolveNLSConfiguration` for a product build: `en*` and `pseudo` stay English, else the pack of the locale or of its
/// shorter prefix (`zh-cn` then `zh`) whose `vscode` translation file exists. A pack that the user installed goes before the
/// one that is `built_in`, which only another language than English reads.
pub fn resolve_nls(user_data: &Path, user_locale: &str, built_in: impl FnOnce() -> Map<String, Value>) -> Nls {
    if user_locale == "pseudo" || user_locale.starts_with("en") {
        return Nls::english(user_locale);
    }
    let main_exists = |pack: &Value| pack["translations"]["vscode"].as_str().is_some_and(|path| Path::new(path).is_file());
    let packs: Map<String, Value> = built_in().into_iter().chain(read_language_packs(user_data)).filter(|(_, pack)| main_exists(pack)).collect();
    let Some(language) = resolve_language(&packs, user_locale) else { return Nls::english(user_locale) };
    let translations = packs[&language]["translations"].as_object().cloned().unwrap_or_default();
    Nls { user_locale: user_locale.into(), language, translations }
}

/// `resolveLanguagePackLanguage`.
pub fn resolve_language(packs: &Map<String, Value>, locale: &str) -> Option<String> {
    let mut locale = locale;
    loop {
        if packs.contains_key(locale) {
            return Some(locale.to_owned());
        }
        let index = locale.rfind('-').filter(|index| *index > 0)?;
        locale = &locale[..index];
    }
}

/// The messages `%key%` placeholders take: those of the display language, else the ones of package.nls.json.
pub struct Messages {
    pub defaults: Map<String, Value>,
    pub localized: Map<String, Value>,
}

impl Messages {
    pub fn get(&self, key: &str) -> Option<&str> {
        message(&self.localized, key).or_else(|| message(&self.defaults, key))
    }

    /// The message with its original, for one that the display language says in other words.
    pub fn translated(&self, key: &str) -> Option<(&str, &str)> {
        let both = (message(&self.localized, key)?, message(&self.defaults, key)?);
        (both.0 != both.1).then_some(both)
    }
}

/// A message is a string or `{ message, comment }`; an empty one counts as missing.
fn message<'a>(messages: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    let entry = messages.get(key)?;
    entry.as_str().or_else(|| entry["message"].as_str()).filter(|message| !message.is_empty())
}

/// `getLocalizedMessages`: the defaults of package.nls.json, and the language pack's `contents.package` for this id, else
/// `package.nls.<locale>.json` (trying shorter locales).
pub fn localized_messages(folder: &Path, id: &str, nls: &Nls) -> Option<Messages> {
    let read = |path: &Path| std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice::<Map<String, Value>>(&bytes).ok());
    let defaults = read(&folder.join("package.nls.json"));
    if let Some(translation) = nls.translations.get(id).and_then(Value::as_str) {
        let mut bundle = read(Path::new(translation)).unwrap_or_default();
        let localized = bundle.get_mut("contents").and_then(|contents| contents.get_mut("package")).and_then(Value::as_object_mut).map(std::mem::take).unwrap_or_default();
        return Some(Messages { defaults: defaults.unwrap_or_default(), localized });
    }
    let defaults = defaults?;
    let mut locale = nls.language.as_str();
    loop {
        if let Some(localized) = read(&folder.join(format!("package.nls.{locale}.json"))) {
            return Some(Messages { defaults, localized });
        }
        let Some(index) = locale.rfind('-') else { return Some(Messages { defaults, localized: Map::new() }) };
        locale = &locale[..index];
    }
}

/// `MainThreadLocalization.$fetchBuiltInBundleUri`: the active pack's translation file of a built-in extension.
fn built_in_bundle_path(nls: &Nls, id: &str, language: &str) -> Option<PathBuf> {
    nls.translations.get(id).filter(|_| nls.language == language)?.as_str().map(PathBuf::from)
}

#[cfg(test)]
mod tests;
