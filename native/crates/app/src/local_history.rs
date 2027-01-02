//! Local history of saved files: workingCopyHistoryService.ts `WorkingCopyHistoryModel` for the native service, which
//! keeps every entry in `User/History/<hash of the resource>/` with an `entries.json` listing.

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use config::configuration::Overrides;
use config::service::Settings;
use files::glob;
use icu_datetime::DateTimeFormatter;
use icu_datetime::fieldsets::YMDT;
use icu_datetime::input::{Date, DateTime, Time};
use icu_datetime::options::TimePrecision;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::editor::uri_string;
use crate::editor_history;

const ENTRIES_FILE: &str = "entries.json";

/// Saves run on the background executor; one writer at a time keeps a listing from being read while it is written.
static WRITING: Mutex<()> = Mutex::new(());

/// An entry of `entries.json` (`ISerializedWorkingCopyHistoryModelEntry`); `source` is left out for "File Saved".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_description: Option<String>,
    pub timestamp: i64,
}

#[derive(Serialize, Deserialize)]
struct Listing {
    version: u32,
    resource: String,
    entries: Vec<Entry>,
}

/// The settings `addEntry` reads for the resource.
pub struct Limits {
    /// `workbench.localHistory.mergeWindow`, in seconds.
    pub merge_window: f64,
    /// `workbench.localHistory.maxFileEntries`.
    pub max_entries: usize,
}

/// workingCopyHistoryTracker.ts `shouldTrackHistory` for a saved file: the limits to add its entry with, or None when
/// it is larger than `workbench.localHistory.maxFileSize` KB, history is off, or `workbench.localHistory.exclude`
/// matches it (ResourceGlobMatcher: relative to its workspace folder, and absolute when a pattern is absolute).
pub fn tracked(settings: &Settings, file: &Path, size: u64) -> Option<Limits> {
    let overrides = Overrides { resource: Some(file), ..Overrides::default() };
    let value = |key: &str| settings.get_value(Some(key), &overrides).unwrap_or(Value::Null);
    // Number settings come back as floats when they hold a fraction or were written with one.
    if size as f64 > 1024. * value("workbench.localHistory.maxFileSize").as_f64()? || value("workbench.localHistory.enabled") == Value::Bool(false) {
        return None;
    }
    if let Some(exclude) = value("workbench.localHistory.exclude").as_object().filter(|exclude| !exclude.is_empty()) {
        let expression = glob::parse_expression(exclude, glob::Options::default());
        let absolute = file.to_string_lossy();
        let folder = settings.workspace.as_ref().and_then(|workspace| workspace.folder_of_resource("file", file));
        let relative = folder.map(|folder| file.strip_prefix(folder.fs_path()).expect("folder_of contains the file").to_string_lossy());
        if relative.as_ref().is_some_and(|relative| expression.matches(relative, None, None).is_some()) {
            return None;
        }
        let has_absolute_path = exclude.keys().any(|key| key.starts_with('/') || Path::new(key).is_absolute());
        if has_absolute_path && relative.as_deref() != Some(&*absolute) && expression.matches(&absolute, None, None).is_some() {
            return None;
        }
    }
    limits(settings, file)
}

/// `workbench.localHistory.mergeWindow` and `maxFileEntries` for `file`.
pub fn limits(settings: &Settings, file: &Path) -> Option<Limits> {
    let overrides = Overrides { resource: Some(file), ..Overrides::default() };
    let value = |key: &str| settings.get_value(Some(key), &overrides).unwrap_or(Value::Null);
    Some(Limits { merge_window: value("workbench.localHistory.mergeWindow").as_f64()?, max_entries: value("workbench.localHistory.maxFileEntries").as_f64()? as usize })
}

/// `toHistoryEntriesFolder`: the folder of a resource's entries, named by the hash of its URI string.
pub fn entries_folder(history_home: &Path, resource: &str) -> PathBuf {
    history_home.join(hash_hex(resource))
}

/// `WorkingCopyHistoryModel.addEntry` followed by `store`: copies `file` into the history as a new entry, or over the
/// last one when it has the same source and is at most `merge_window` seconds older, then drops the oldest entries
/// past `max_entries` and writes `entries.json`.
pub fn add_entry(history_home: &Path, resource: &str, file: &Path, source: Option<&str>, source_description: Option<String>, timestamp: i64, limits: &Limits) -> io::Result<Entry> {
    let _writing = WRITING.lock().unwrap();
    let folder = entries_folder(history_home, resource);
    let mut entries = read_entries(&folder)?;
    let merges_last = entries.last().is_some_and(|last| last.source.as_deref() == source && (timestamp - last.timestamp) as f64 <= limits.merge_window * 1000.);
    let entry = match merges_last {
        true => {
            let last = entries.last_mut().expect("checked above");
            last.source_description = source_description;
            last.timestamp = timestamp;
            last.clone()
        }
        false => {
            let entry = Entry { id: format!("{}{}", random_name(4), extname(file)), source: source.map(str::to_string), source_description, timestamp };
            entries.push(entry.clone());
            entry
        }
    };
    std::fs::create_dir_all(&folder)?;
    std::fs::copy(file, folder.join(&entry.id))?;
    if entries.len() > limits.max_entries {
        for removed in entries.drain(..entries.len() - limits.max_entries) {
            // deleteEntry only traces a failed delete.
            let _ = std::fs::remove_file(folder.join(removed.id));
        }
    }
    write_listing(&folder, resource, entries)?;
    Ok(entry)
}

/// `WorkingCopyHistoryModel.updateEntry`: the entry `id` takes `source` as its name.
pub fn rename_entry(history_home: &Path, resource: &str, id: &str, source: &str) -> io::Result<()> {
    let _writing = WRITING.lock().unwrap();
    let folder = entries_folder(history_home, resource);
    let mut entries = read_entries(&folder)?;
    let Some(entry) = entries.iter_mut().find(|entry| entry.id == id) else { return Ok(()) };
    entry.source = Some(source.to_string());
    write_listing(&folder, resource, entries)
}

/// `WorkingCopyHistoryModel.removeEntry`: the entry's file and its line of the listing.
pub fn remove_entry(history_home: &Path, resource: &str, id: &str) -> io::Result<()> {
    let _writing = WRITING.lock().unwrap();
    let folder = entries_folder(history_home, resource);
    let mut entries = read_entries(&folder)?;
    entries.retain(|entry| entry.id != id);
    std::fs::remove_file(folder.join(id))?;
    write_listing(&folder, resource, entries)
}

/// `WorkingCopyHistoryService.removeAll`: the whole history folder.
pub fn remove_all(history_home: &Path) -> io::Result<()> {
    let _writing = WRITING.lock().unwrap();
    match std::fs::remove_dir_all(history_home) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// `WorkingCopyHistoryService.moveEntries` after `source` moved to `target`: the entries of `source` and of every
/// file under it move to the new resource's folder, merged with the entries already there, and get a "File Renamed"
/// (same parent) or "File Moved" entry of the moved file. Returns the moved files' new paths.
/// The service moves the entries of the models it has loaded; the port reads every listing in the history instead.
pub fn move_entries(history_home: &Path, source: &Path, target: &Path, timestamp: i64, limits: impl Fn(&Path) -> Option<Limits>) -> io::Result<Vec<PathBuf>> {
    let Ok(folders) = std::fs::read_dir(history_home) else { return Ok(Vec::new()) };
    let mut moved = Vec::new();
    for folder in folders {
        let folder = folder?.path();
        let Some(listing) = std::fs::read(folder.join(ENTRIES_FILE)).ok().and_then(|bytes| serde_json::from_slice::<Listing>(&bytes).ok()) else { continue };
        let Some(old_file) = editor_history::file_path(&listing.resource) else { continue };
        let Ok(rest) = old_file.strip_prefix(source) else { continue };
        let new_file = if rest.as_os_str().is_empty() { target.to_path_buf() } else { target.join(rest) };
        let Some(limits) = limits(&new_file) else { continue };
        move_model_entries(history_home, &folder, &old_file, &new_file, timestamp, &limits)?;
        moved.push(new_file);
    }
    Ok(moved)
}

/// `WorkingCopyHistoryModel.moveEntries` of one resource.
fn move_model_entries(history_home: &Path, source_folder: &Path, old_file: &Path, new_file: &Path, timestamp: i64, limits: &Limits) -> io::Result<()> {
    let new_resource = uri_string("file", new_file);
    {
        let _writing = WRITING.lock().unwrap();
        let mut entries = read_entries(source_folder)?;
        let target_folder = entries_folder(history_home, &new_resource);
        std::fs::create_dir_all(&target_folder)?;
        for entry in &entries {
            std::fs::rename(source_folder.join(&entry.id), target_folder.join(&entry.id))?;
        }
        std::fs::remove_dir_all(source_folder)?;
        for existing in read_entries(&target_folder)? {
            if !entries.iter().any(|entry| entry.id == existing.id) {
                entries.push(existing);
            }
        }
        entries.sort_by_key(|entry| entry.timestamp);
        write_listing(&target_folder, &new_resource, entries)?;
    }
    let source = match old_file.parent() == new_file.parent() {
        true => "renamed.source",
        false => "moved.source",
    };
    // labelService.getUriLabel of the old resource: the absolute path with the home folder as `~`.
    let description = crate::quick_input::path_label(old_file, None);
    add_entry(history_home, &new_resource, new_file, Some(source), Some(description), timestamp, limits)?;
    Ok(())
}

/// A working copy's resource as the history keys it: its scheme (`file` or `vscode-userdata`) and path.
pub type Resource = (String, PathBuf);

/// `URI.parse` of a listing's `resource`, for the schemes workingCopyHistoryTracker.ts tracks.
pub fn parse_resource(uri: &str) -> Option<Resource> {
    if let Some(path) = editor_history::file_path(uri) {
        return Some(("file".into(), path));
    }
    let encoded = uri.strip_prefix(files::user_data::SCHEME)?.strip_prefix(':')?;
    Some((files::user_data::SCHEME.into(), PathBuf::from(editor_history::percent_decode(encoded)?)))
}

/// `WorkingCopyHistoryService.getAll`: the resources whose listing in the history home has entries.
pub fn all_files(history_home: &Path) -> Vec<Resource> {
    let Ok(folders) = std::fs::read_dir(history_home) else { return Vec::new() };
    let mut files = Vec::new();
    for folder in folders.flatten() {
        // A missing or corrupt listing is skipped, as upstream ignores it.
        let Some(listing) = std::fs::read(folder.path().join(ENTRIES_FILE)).ok().and_then(|bytes| serde_json::from_slice::<Listing>(&bytes).ok()) else { continue };
        if let Some(resource) = parse_resource(&listing.resource).filter(|_| !listing.entries.is_empty()) {
            files.push(resource);
        }
    }
    files
}

/// localHistory.ts `getLocalHistoryDateFormatter`.
fn date_formatter(language: &str) -> Option<DateTimeFormatter<YMDT>> {
    let locale = language.parse::<icu_locale_core::Locale>().ok()?;
    DateTimeFormatter::try_new(locale.into(), YMDT::long().with_time_precision(TimePrecision::Minute)).ok()
}

pub fn format_date(timestamp: i64) -> String {
    // The formatter of the display language, which the user can change.
    thread_local!(static FORMATTER: RefCell<Option<(&'static str, Option<DateTimeFormatter<YMDT>>)>> = const { RefCell::new(None) });
    let language = crate::nls::language();
    FORMATTER.with_borrow_mut(|known| {
        if known.as_ref().is_none_or(|(known, _)| *known != language) {
            *known = Some((language, date_formatter(language)));
        }
        format_date_with(known.as_ref().and_then(|(_, formatter)| formatter.as_ref()), timestamp)
    })
}

fn format_date_with(formatter: Option<&DateTimeFormatter<YMDT>>, timestamp: i64) -> String {
    use chrono::{Datelike, TimeZone, Timelike};
    let Some(local) = chrono::Local.timestamp_millis_opt(timestamp).single() else {
        return String::new();
    };
    if let Some(formatter) = formatter
        && let Ok(date) = Date::try_new_iso(local.year(), local.month() as u8, local.day() as u8)
        && let Ok(time) = Time::try_new(local.hour() as u8, local.minute() as u8, 0, 0)
    {
        // V8's Intl.DateTimeFormat uses a regular space before the day period.
        let text = formatter.format(&DateTime { date, time }).to_string();
        return if text.contains('\u{202f}') { text.replace('\u{202f}', " ") } else { text };
    }
    local.format("%B %-d, %Y at %-I:%M %p").to_string()
}

/// localHistoryCommands.ts `toLocalHistoryEntryDateLabel`. Slashes break editor labels.
pub fn date_label(timestamp: i64) -> String {
    command_date_label(format_date(timestamp))
}

fn command_date_label(text: String) -> String {
    if text.contains('/') { text.replace('/', "-") } else { text }
}

fn write_listing(folder: &Path, resource: &str, entries: Vec<Entry>) -> io::Result<()> {
    let listing = Listing { version: 1, resource: resource.to_string(), entries };
    std::fs::write(folder.join(ENTRIES_FILE), serde_json::to_vec(&listing).expect("entries serialize"))
}

/// SaveSourceRegistry `getSourceLabel`: the label of a registered source, else the source itself.
pub fn source_label(source: Option<&str>) -> std::borrow::Cow<'_, str> {
    match source {
        None | Some("default.source") => crate::nls::localize_key(Some("vs/workbench/services/workingCopy/common/workingCopyHistoryService#default.source"), "File Saved"),
        Some("moved.source") => crate::nls::localize_key(Some("vs/workbench/services/workingCopy/common/workingCopyHistoryService#moved.source"), "File Moved"),
        Some("renamed.source") => crate::nls::localize_key(Some("vs/workbench/services/workingCopy/common/workingCopyHistoryService#renamed.source"), "File Renamed"),
        Some("localHistoryRestore.source") => crate::nls::localize_key(Some("vs/workbench/contrib/localHistory/browser/localHistoryCommands#localHistoryRestore.source"), "File Restored"),
        Some("undoRedo.source") => crate::nls::localize_key(Some("vs/workbench/services/workingCopy/common/workingCopyHistoryTracker#undoRedo.source"), "Undo / Redo"),
        Some(source) => std::borrow::Cow::Borrowed(source),
    }
}

/// `resolveEntriesFromDisk`: every entry file in the folder with its modification time, then the listing's timestamp
/// and source for the ids it has, oldest first.
pub fn read_entries(folder: &Path) -> io::Result<Vec<Entry>> {
    // `ENTRY_NAME_MATCHER`: 4 random characters and the extension the file had when the entry was made, which a
    // rename can change.
    static NAME_MATCHER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^[A-Za-z0-9]{4}(\.[^.]*)?$").unwrap());
    let Ok(children) = std::fs::read_dir(folder) else { return Ok(Vec::new()) };
    let mut entries = HashMap::new();
    for child in children {
        let child = child?;
        let name = child.file_name().to_string_lossy().into_owned();
        if name == ENTRIES_FILE || !NAME_MATCHER.is_match(&name) {
            continue;
        }
        let modified = child.metadata()?.modified()?;
        let timestamp = modified.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64);
        entries.insert(name.clone(), Entry { id: name, source: None, source_description: None, timestamp });
    }
    let listing = std::fs::read(folder.join(ENTRIES_FILE)).ok().and_then(|bytes| serde_json::from_slice::<Listing>(&bytes).ok());
    for listed in listing.map(|listing| listing.entries).unwrap_or_default() {
        if let Some(entry) = entries.get_mut(&listed.id) {
            entry.timestamp = listed.timestamp;
            entry.source = listed.source.or(entry.source.take());
            entry.source_description = listed.source_description.or(entry.source_description.take());
        }
    }
    let mut entries: Vec<Entry> = entries.into_values().collect();
    entries.sort_by_key(|entry| entry.timestamp);
    Ok(entries)
}

/// hash.ts `hash(string).toString(16)`: the int32 string hash, negative values with a minus sign.
fn hash_hex(value: &str) -> String {
    let mut hash: i32 = 0;
    for unit in std::iter::once(149417).chain(value.encode_utf16().map(i32::from)) {
        hash = hash.wrapping_shl(5).wrapping_sub(hash).wrapping_add(unit);
    }
    match hash < 0 {
        true => format!("-{:x}", -(hash as i64)),
        false => format!("{hash:x}"),
    }
}

/// extpath.ts `randomPath(undefined, undefined, length)`.
pub(crate) fn random_name(length: usize) -> String {
    const PATH_CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    (0..length)
        .map(|_| {
            let random = std::collections::hash_map::RandomState::new().build_hasher().finish();
            PATH_CHARS[(random % PATH_CHARS.len() as u64) as usize] as char
        })
        .collect()
}

/// resources.ts `extname`: the last `.` and what follows, empty for a name without one or starting with it.
fn extname(file: &Path) -> String {
    file.extension().map(|extension| format!(".{}", extension.to_string_lossy())).unwrap_or_default()
}
