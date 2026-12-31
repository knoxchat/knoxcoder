// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Chat sessions on disk, `~/.knoxcoder/sessions`: a file for each, and `sessions.json`, the list of them. Every window of every
//! version shares them.

mod search;
mod slim;
#[cfg(test)]
mod tests;
pub mod transcript;

pub use slim::for_ui;

use anyhow::{Context, Result, bail, ensure};
use knox_types::protocol::core::{HistoryList, HistorySearch, SessionSearchHit};
use knox_types::{ChatHistoryItem, Session, SessionMetadata};
use knox_util::i18n::{t, t_with};
use knox_util::lock::{self, with_file_lock_sync};
use knox_util::log::Logger;
use knox_util::schema::{SESSION_SCHEMA_VERSION, backup_once, session_version_of};
use knox_util::{clock, js, paths, private, uri};
use serde::Serialize;
use serde_json::{Map, Value};
use std::fs;
use std::path::PathBuf;

const LOG: Logger = Logger("Sessions");

/// What a file may take. A session that runs away is shrunk instead of growing forever (K-043).
pub const MAX_FILE_BYTES: usize = 20_000_000;

/// The title of a session that has none yet.
pub fn new_title() -> String {
    t("newChat")
}

/// The file of a session. An id is a name, never a path.
fn file_of(id: &str) -> Result<PathBuf> {
    ensure!(!id.is_empty() && !id.contains(['/', '\\', '\0']), "\"{id}\" is not a session id");
    Ok(paths::session_file(id))
}

/// The sessions of a workspace, or all, the newest first.
pub fn list(request: &HistoryList) -> Vec<SessionMetadata> {
    let entries = match fs::read_to_string(paths::sessions_list()).map_err(anyhow::Error::from).and_then(|text| Ok(serde_json::from_str::<Vec<Value>>(&text)?))
    {
        Ok(entries) => entries,
        Err(error) => {
            LOG.warn(format_args!("sessions.json cannot be read: {error}"));
            return Vec::new();
        }
    };
    let workspace = request.workspace_directory.as_deref().filter(|dir| !dir.is_empty()).map(uri::to_path);
    let mut sessions: Vec<SessionMetadata> = entries
        .into_iter()
        // A format from before 1.0 has `session_id`.
        .filter(|entry| !entry["session_id"].is_string())
        .filter_map(|entry| serde_json::from_value(entry).inspect_err(|error| LOG.warn(format_args!("an entry of sessions.json is left out: {error}"))).ok())
        .filter(|session: &SessionMetadata| {
            let dir = &session.workspace_directory;
            workspace.as_ref().is_none_or(|workspace| !dir.is_empty() && uri::to_path(dir) == *workspace)
        })
        .collect();
    sessions.sort_by_key(|session| std::cmp::Reverse(session.date_created.parse::<i64>().unwrap_or_default()));
    match request.limit {
        None | Some(0) => sessions,
        Some(limit) => sessions.into_iter().skip(request.offset.unwrap_or_default()).take(limit).collect(),
    }
}

/// Sessions that have a text, the newest first. It reads every file of the workspace, so call it on a thread for blocking work.
pub fn search(request: &HistorySearch) -> Vec<SessionSearchHit> {
    let sessions = list(&HistoryList { workspace_directory: request.workspace_directory.clone(), ..HistoryList::default() });
    search::search(sessions.into_iter().map(|session| session.session_id), &request.query, request.limit)
}

/// Deletes a session. Its plan is a file of `knox_tools`.
pub fn delete(id: &str) -> Result<()> {
    let file = file_of(id)?;
    if !file.exists() {
        bail!(t_with("sessionFileNotExist", &[("file", &file.display().to_string())]));
    }
    fs::remove_file(&file)?;
    edit_list(|sessions| sessions.retain(|session| session["sessionId"] != id))
}

/// A session. One that cannot be read is empty, and [`save`] keeps the file it replaces.
pub fn load(id: &str) -> Session {
    let read = || {
        let file = file_of(id)?;
        if !file.exists() {
            bail!(t_with("sessionFileNotExist", &[("file", &file.display().to_string())]));
        }
        let text = fs::read_to_string(&file)?;
        let mut session = parse(&text)?;
        let version = session.schema_version.map_or(0, u64::from);
        if version > SESSION_SCHEMA_VERSION {
            LOG.warn(format_args!("Session {id} was written by a newer Knox (schema {version}); loading best-effort."));
        }
        session.session_id = id.into();
        Ok(session)
    };
    read().unwrap_or_else(|error: anyhow::Error| {
        LOG.warn(t_with("errorLoadingSession", &[("error", &format!("{error:#}"))]));
        Session { session_id: id.into(), title: new_title(), ..Session::default() }
    })
}

/// Reads the text of a session file. Messages that this version does not understand are left out.
fn parse(text: &str) -> Result<Session> {
    if let Ok(session) = serde_json::from_str(text) {
        return Ok(session);
    }
    let Value::Object(mut session) = serde_json::from_str(text)? else { bail!("it is not an object") };
    let text = |value: Option<Value>| value.and_then(|value| value.as_str().map(str::to_string)).unwrap_or_default();
    let mut result = Session {
        session_id: text(session.shift_remove("sessionId")),
        title: text(session.shift_remove("title")),
        workspace_directory: text(session.shift_remove("workspaceDirectory")),
        schema_version: session.shift_remove("schemaVersion").and_then(|version| u32::try_from(version.as_u64()?).ok()),
        ..Session::default()
    };
    let history = session.shift_remove("history");
    for item in history.as_ref().and_then(Value::as_array).into_iter().flatten() {
        match serde_json::from_value::<ChatHistoryItem>(item.clone()) {
            Ok(item) => result.history.push(item),
            Err(error) => LOG.warn(format_args!("a message is left out: {error}")),
        }
    }
    result.extra = session;
    Ok(result)
}

/// A session file, with its keys in the order people like to read them.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Stored<'a, H> {
    schema_version: u64,
    session_id: &'a str,
    title: &'a str,
    workspace_directory: &'a str,
    history: H,
    #[serde(flatten)]
    extra: &'a Map<String, Value>,
}

pub fn save(session: &Session) -> Result<()> {
    let file = file_of(&session.session_id)?;
    if let Ok(existing) = fs::read_to_string(&file) {
        // Older, newer and damaged files are kept once, as they were.
        match serde_json::from_str::<Value>(&existing) {
            Ok(existing) => {
                let version = session_version_of(&existing);
                if version != SESSION_SCHEMA_VERSION {
                    backup_once(&file, version);
                }
            }
            Err(_) => drop(backup_once(&file, "unreadable")),
        }
    }
    private::write(&file, to_text(session, MAX_FILE_BYTES)?).with_context(|| format!("Could not write {}", file.display()))?;

    edit_list(|sessions| {
        if let Some(entry) = sessions.iter_mut().find(|entry| entry["sessionId"] == session.session_id.as_str()) {
            entry["title"] = session.title.as_str().into();
            entry["workspaceDirectory"] = session.workspace_directory.as_str().into();
        } else {
            let entry = SessionMetadata {
                session_id: session.session_id.clone(),
                title: session.title.clone(),
                date_created: clock::now_ms().to_string(),
                workspace_directory: session.workspace_directory.clone(),
                extra: Map::new(),
            };
            sessions.extend(serde_json::to_value(entry));
        }
    })
}

/// Changes `sessions.json`. Two windows do it one after the other, so neither loses what the other wrote.
fn edit_list(change: impl FnOnce(&mut Vec<Value>)) -> Result<()> {
    let file = paths::sessions_list();
    let mut lock = file.clone().into_os_string();
    lock.push(".lock");
    let path = file.display().to_string();
    let edit = || -> Result<()> {
        let text = fs::read_to_string(&file)?;
        let mut sessions = if js::trim(&text).is_empty() {
            Vec::new()
        } else {
            match serde_json::from_str(&text) {
                Ok(Value::Array(sessions)) => sessions,
                Ok(_) => bail!("it is not a list"),
                Err(_) => bail!(t_with("sessionsJsonFormatError", &[("path", &path)])),
            }
        };
        change(&mut sessions);
        Ok(private::write(&file, js::stringify_pretty(&sessions)?)?)
    };
    with_file_lock_sync(lock.as_ref(), lock::Options::default(), edit).flatten().map_err(|error| {
        let message = error.to_string();
        if message == t_with("sessionsJsonFormatError", &[("path", &path)]) {
            return error;
        }
        error.context(t_with("sessionsJsonValidationError", &[("path", &path), ("error", &message)]))
    })
}

/// The text of the file. When it is too long, the large strings of the oldest messages, which are output of tools and files, are
/// shortened until it fits. No message is removed, and recent ones stay whole.
fn to_text(session: &Session, max_bytes: usize) -> Result<String> {
    fn stored<H: Serialize>(session: &Session, history: H) -> Result<String> {
        let Session { session_id, title, workspace_directory, extra, .. } = session;
        Ok(js::stringify_pretty(&Stored { schema_version: SESSION_SCHEMA_VERSION, session_id, title, workspace_directory, history, extra })?)
    }
    let text = stored(session, &session.history)?;
    if text.len() <= max_bytes {
        return Ok(text);
    }
    let mut history: Vec<Value> = session.history.iter().map(serde_json::to_value).collect::<Result<_, _>>()?;
    let sizes = history.iter().map(|item| Ok(js::stringify(item)?.len())).collect::<Result<Vec<usize>>>()?;
    let mut total: usize = sizes.iter().sum();
    for (item, size) in history.iter_mut().zip(sizes) {
        if total <= max_bytes {
            break;
        }
        if size > LONG_STRING {
            shorten(item);
            total = total - size + js::stringify(item)?.len().min(size);
        }
    }
    stored(session, history)
}

/// Strings up to this length stay as they are.
const LONG_STRING: usize = 8_000;

fn shorten(value: &mut Value) {
    const KEPT: isize = 2_000;
    match value {
        Value::String(text) if js::len(text) > LONG_STRING => {
            *text = format!("{}\n[… truncated to keep the saved session small …]\n{}", js::slice(text, 0, Some(KEPT)), js::slice(text, -KEPT, None));
        }
        Value::Array(items) => items.iter_mut().for_each(shorten),
        Value::Object(object) => object.values_mut().for_each(shorten),
        _ => {}
    }
}
