//! The editor history of historyService.ts that Quick Open lists: editors most recently active first, at most
//! `MAX_HISTORY_ITEMS`. Its files are kept as `history.entries` in the workspace storage. Left out: updates on file
//! moves and deletes.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::uri::Uri;

const MAX_HISTORY_ITEMS: usize = 200;
pub const HISTORY_STORAGE_KEY: &str = "history.entries";

/// What `preferResourceEditorInput` makes of an editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recent {
    File(PathBuf),
    /// An editor that is no file on the disk, such as an untitled one or a terminal: an entry only while it is open.
    Editor { scheme: String, path: PathBuf },
}

#[derive(Default)]
pub struct EditorHistory {
    pub entries: Vec<Recent>,
}

impl EditorHistory {
    /// `loadHistory` from the stored entries; the port restores no editors before, so none are merged in.
    pub fn load(stored: Option<&str>, include: impl Fn(&Path) -> bool) -> EditorHistory {
        let mut history = EditorHistory::default();
        let stored: Vec<Value> = stored.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        for entry in stored {
            // A string from 1.67 on, `UriComponents` before.
            let resource = &entry["editor"]["resource"];
            let path = match resource.as_str() {
                Some(uri) => file_path(uri),
                None => (resource["scheme"] == "file" && resource["path"].is_string()).then(|| PathBuf::from(crate::uri::json_fs_path(resource))),
            };
            let Some(path) = path else { continue };
            if include(&path) && !history.files().any(|file| *file == path) {
                history.entries.push(Recent::File(path));
                history.entries.truncate(MAX_HISTORY_ITEMS);
            }
        }
        history
    }

    /// `handleActiveEditorChangeInHistory`: the active editor moves to the front.
    pub fn add(&mut self, entry: Recent) {
        self.remove(&entry);
        self.entries.insert(0, entry);
        self.entries.truncate(MAX_HISTORY_ITEMS);
    }

    pub fn remove(&mut self, removed: &Recent) -> bool {
        let count = self.entries.len();
        self.entries.retain(|entry| entry != removed);
        self.entries.len() != count
    }

    pub fn files(&self) -> impl Iterator<Item = &PathBuf> {
        self.entries.iter().filter_map(|entry| match entry {
            Recent::File(path) => Some(path),
            Recent::Editor { .. } => None,
        })
    }

    /// `saveState`: what `toUntyped` of a file editor gives, the resource as `URI.toString()`.
    pub fn serialize(&self) -> String {
        let entries: Vec<Value> = self.files().map(|path| json!({ "editor": { "resource": file_uri_string(path), "forceFile": true, "options": { "override": "default" } } })).collect();
        Value::Array(entries).to_string()
    }
}

/// `URI.file(path).toString()`.
pub fn file_uri_string(path: &Path) -> String {
    Uri::file(&path.to_string_lossy()).to_string(false)
}

/// The `fsPath` of a `file:` URI string; `None` for other schemes.
pub fn file_path(uri: &str) -> Option<PathBuf> {
    let uri = Uri::parse(uri).ok().filter(|uri| uri.scheme == "file")?;
    Some(PathBuf::from(uri.fs_path()))
}

/// `decodeURIComponent`; `None` when the decoded bytes are not UTF-8.
pub fn percent_decode(encoded: &str) -> Option<String> {
    let bytes = encoded.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = (bytes[index] == b'%').then(|| encoded.get(index + 1..index + 3)).flatten().and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match hex {
            Some(byte) => {
                decoded.push(byte);
                index += 3;
            }
            None => {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> Recent {
        Recent::File(path.into())
    }

    #[test]
    fn active_editors_move_to_the_front_and_the_history_keeps_200() {
        let mut history = EditorHistory::default();
        for index in 0..205 {
            history.add(file(&format!("/w/{index}.txt")));
        }
        assert_eq!(history.entries.len(), 200);
        assert_eq!(history.entries[0], file("/w/204.txt"));
        history.add(file("/w/100.txt"));
        assert_eq!(history.entries[..2], [file("/w/100.txt"), file("/w/204.txt")]);
        assert_eq!(history.entries.len(), 200);
        assert!(history.remove(&file("/w/100.txt")));
        assert!(!history.remove(&file("/w/100.txt")));
    }

    #[test]
    fn stored_entries_round_trip_without_excluded_ones() {
        let mut stored = EditorHistory::default();
        let untitled = Recent::Editor { scheme: "untitled".into(), path: "Untitled-1".into() };
        stored.entries = vec![untitled, file("/w/a b.txt"), file("/w/ü.ts"), file("/w/excluded/x.ts")];
        let raw = stored.serialize();
        assert!(raw.contains("\"file:///w/a%20b.txt\""));
        assert!(raw.contains("\"file:///w/%C3%BC.ts\""));
        let history = EditorHistory::load(Some(&raw), |path| !path.starts_with("/w/excluded"));
        assert_eq!(history.entries, [file("/w/a b.txt"), file("/w/ü.ts")]);
        let legacy = r#"[{"editor":{"resource":{"scheme":"file","path":"/w/old.ts"}}},{"editor":{}},{"editor":{"resource":"untitled:Untitled-1"}}]"#;
        assert_eq!(EditorHistory::load(Some(legacy), |_| true).entries, [file("/w/old.ts")]);
        assert!(EditorHistory::load(Some("not json"), |_| true).entries.is_empty());
    }
}
