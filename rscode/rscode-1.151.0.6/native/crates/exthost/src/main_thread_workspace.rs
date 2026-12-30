//! MainThreadWorkspace search (workbench/api/browser/mainThreadWorkspace.ts `$startFileSearch`, `$startTextSearch`,
//! `$checkExists`): `workspace.findFiles`, `workspace.findTextInFiles` and glob `workspaceContains` activation events
//! over ripgrep, as the local search service runs them.
//! Each search runs on its own thread so the host keeps being served and a `Cancel` can stop it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

use config::configuration::Overrides;
use config::service::Settings;
use config::workspace::WorkspaceFolder;
use search::ripgrep::Cancellation;
use serde_json::{Value, json};

use crate::rpc::{Arg, Message, Reply};
use crate::{Waker, WakingSender};
use crate::scan::file_uri;

/// What a search thread hands back to the session thread, in the order the host must see it.
pub enum Outgoing {
    /// `ExtHostWorkspace.$handleTextSearchResult(fileMatch, requestId)`.
    TextSearchResult(Vec<Value>),
    Reply(Message),
}

pub struct MainThreadWorkspace {
    folders: Vec<WorkspaceFolder>,
    settings: Arc<Mutex<Settings>>,
    rg: PathBuf,
    /// Running searches by the request that started them.
    searches: HashMap<u32, Arc<Cancellation>>,
    sender: WakingSender<(u32, Outgoing)>,
    receiver: Receiver<(u32, Outgoing)>,
}

impl MainThreadWorkspace {
    pub fn new(folders: Vec<WorkspaceFolder>, settings: Arc<Mutex<Settings>>, app_root: &Path, waker: Waker) -> Self {
        let (sender, receiver) = channel();
        let sender = WakingSender::new(sender, waker);
        MainThreadWorkspace { folders, settings, rg: search::ripgrep::rg_path(app_root), searches: HashMap::new(), sender, receiver }
    }

    pub fn set_folders(&mut self, folders: Vec<WorkspaceFolder>) {
        self.folders = folders;
    }

    pub(crate) fn contains_file(&self, path: &Path) -> bool {
        self.folders.iter().filter_map(WorkspaceFolder::local_path).any(|folder| path.starts_with(folder))
    }

    /// The folders on disk, the ones ripgrep and `workspaceContains` look in: as `search_folders`, other schemes are
    /// skipped (no extension search or file system providers serve them here).
    pub fn file_folders(&self) -> Vec<PathBuf> {
        self.folders.iter().filter_map(|folder| folder.local_path()).map(Path::to_path_buf).collect()
    }

    /// workspaceContains.ts `checkGlobFileExists`, given up after `WORKSPACE_CONTAINS_TIMEOUT` (7 s).
    pub fn glob_file_exists(&self, includes: &[String]) -> bool {
        let query = search::query::file_query(&self.file_folders(), &json!({ "includePattern": includes, "exists": true }), &|folder, key| self.setting(folder, key));
        let cancellation = Arc::new(Cancellation::default());
        let timer = cancellation.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(7));
            timer.cancel();
        });
        let limit_hit = search::file_search::search(&query, &self.rg, &cancellation, &mut |_, _| {});
        !cancellation.is_cancelled() && limit_hit == Ok(true)
    }

    /// The methods this module answers; other MainThreadWorkspace calls keep their default reply.
    pub fn serves(method: &str) -> bool {
        matches!(method, "$startFileSearch" | "$startTextSearch" | "$checkExists" | "$requestResourceTrust")
    }

    /// Starts request `req`; its reply comes later from `take_outgoing`.
    pub fn start(&mut self, req: u32, method: &str, args: &[Arg]) {
        let json = |index: usize| match args.get(index) {
            Some(Arg::Json(value)) => value.clone(),
            _ => Value::Null,
        };
        // The port has no dialog for a resource's trust: git's openRepository registers no repository without a yes.
        if method == "$requestResourceTrust" {
            let _ = self.sender.send((req, Outgoing::Reply(Message::ReplyOk { req, value: Reply::Json(json!(true)) })));
            return;
        }
        let cancellation = Arc::new(Cancellation::default());
        self.searches.insert(req, cancellation.clone());
        let sender = self.sender.clone();
        let rg = self.rg.clone();
        if method == "$startFileSearch" {
            let query = search::query::file_query(&self.search_folders(&json(0)), &json(1), &|folder, key| self.setting(folder, key));
            std::thread::spawn(move || {
                let mut resources = Vec::new();
                let result = search::file_search::search(&query, &rg, &cancellation, &mut |folder, relative_path| resources.push(file_uri(&folder.join(relative_path))));
                let _ = sender.send((req, Outgoing::Reply(reply(req, &cancellation, result.map(|_| Value::Array(resources))))));
            });
            return;
        }
        if method == "$checkExists" {
            // workspaceContains.ts `checkGlobFileExists`; the host cancels it after `WORKSPACE_CONTAINS_TIMEOUT`.
            let folders = match json(0) {
                Value::Array(folders) => folders.iter().flat_map(|folder| self.search_folders(folder)).collect(),
                _ => self.file_folders(),
            };
            let query = search::query::file_query(&folders, &json!({ "includePattern": json(1), "exists": true }), &|folder, key| self.setting(folder, key));
            std::thread::spawn(move || {
                let result = search::file_search::search(&query, &rg, &cancellation, &mut |_, _| {});
                let _ = sender.send((req, Outgoing::Reply(reply(req, &cancellation, result.map(Value::Bool)))));
            });
            return;
        }
        let query = search::query::text_query(&json(0), &self.search_folders(&json(1)), &json(2), &|folder, key| self.setting(folder, key));
        let request_id = json(3);
        std::thread::spawn(move || {
            let result = search::text_search::search(&query, &rg, &cancellation, None, &mut |path, results| {
                let file_match = json!({ "resource": file_uri(path), "results": results });
                let _ = sender.send((req, Outgoing::TextSearchResult(vec![file_match, request_id.clone()])));
            });
            let _ = sender.send((req, Outgoing::Reply(reply(req, &cancellation, result.map(|complete| json!({ "limitHit": complete.limit_hit }))))));
        });
    }

    /// A `Cancel` from the host: ripgrep is killed and the request answers `null`.
    pub fn cancel(&self, req: u32) {
        if let Some(cancellation) = self.searches.get(&req) {
            cancellation.cancel();
        }
    }

    /// Results and replies the search threads produced since the last call.
    pub fn take_outgoing(&mut self) -> Vec<Outgoing> {
        let mut outgoing = Vec::new();
        for (req, message) in self.receiver.try_iter() {
            if matches!(message, Outgoing::Reply(_)) {
                self.searches.remove(&req);
            }
            outgoing.push(message);
        }
        outgoing
    }

    /// The folder the extension named, else every workspace folder.
    // Folders of other schemes are skipped: extension search providers are removed (ledger mainthread/MainThreadSearch).
    fn search_folders(&self, folder: &Value) -> Vec<PathBuf> {
        if folder.is_null() {
            return self.file_folders();
        }
        match folder["scheme"].as_str() {
            Some("file") => vec![PathBuf::from(config::uri::json_fs_path(folder))],
            _ => Vec::new(),
        }
    }

    fn setting(&self, folder: &Path, key: &str) -> Value {
        self.settings.lock().unwrap().get_value(Some(key), &Overrides { resource: Some(folder), ..Overrides::default() }).unwrap_or(Value::Null)
    }
}

/// A cancelled search answers `null`, as upstream maps a cancellation error.
fn reply(req: u32, cancellation: &Cancellation, result: Result<Value, String>) -> Message {
    match result {
        _ if cancellation.is_cancelled() => Message::ReplyOk { req, value: Reply::Json(Value::Null) },
        Ok(value) => Message::ReplyOk { req, value: Reply::Json(value) },
        Err(message) => Message::ReplyErr { req, error: Some(json!({ "$isError": true, "name": "Error", "message": message, "stack": format!("Error: {message}") })) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use config::registry::Registry;
    use config::uri::Uri;

    #[test]
    fn the_window_answers_what_it_trusts() {
        assert!(!MainThreadWorkspace::serves("$isResourceTrusted"));
        assert!(!MainThreadWorkspace::serves("$requestWorkspaceTrust"));
    }

    #[test]
    fn only_file_folders_are_searched() {
        let root = std::env::temp_dir();
        let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), root.join("User"), None)));
        // A `vscode-vfs` folder whose path also exists on this disk must not be searched here.
        let vfs = Uri::new("vscode-vfs", "github", &Uri::file(&root.to_string_lossy()).path, "", "").unwrap();
        let vfs = WorkspaceFolder::new(vfs, "vfs".into());
        let local = WorkspaceFolder::file(root.clone(), "local".into());
        let workspace = MainThreadWorkspace::new(vec![vfs, local], settings, Path::new("/app"), crate::Inbox::default().waker());
        assert_eq!(workspace.file_folders(), [root.clone()]);
        assert_eq!(workspace.search_folders(&Value::Null), [root.clone()]);
        // An extension names a folder as `UriComponents`; Windows searches it at its `fsPath`, not at `/c:/...`.
        let named = Uri::file(&root.to_string_lossy()).to_json();
        assert_eq!(workspace.search_folders(&named), [root]);
    }

    /// A workspace whose ripgrep is a script that logs the folder it runs in and lists `marker.json` when the folder
    /// has one, else exits 1 as ripgrep does on no match (the crate tests have no bundled ripgrep). A `vscode-vfs`
    /// folder and a `file` folder, each with a marker; returns the workspace, the log and the `file` folder.
    #[cfg(unix)]
    fn workspace_with_logging_rg(name: &str) -> (MainThreadWorkspace, PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (vfs_root, local_root) = (dir.join("vfs"), dir.join("local"));
        let app = dir.join("app");
        let log = dir.join("rg.log");
        for folder in [&vfs_root, &local_root] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("marker.json"), "{}").unwrap();
        }
        let rg = search::ripgrep::rg_path(&app);
        std::fs::create_dir_all(rg.parent().unwrap()).unwrap();
        std::fs::write(&rg, format!("#!/bin/sh\npwd >> '{}'\n[ -e marker.json ] || exit 1\necho marker.json\n", log.display())).unwrap();
        std::fs::set_permissions(&rg, std::fs::Permissions::from_mode(0o755)).unwrap();
        let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
        let vfs = Uri::new("vscode-vfs", "github", &Uri::file(&vfs_root.to_string_lossy()).path, "", "").unwrap();
        let folders = vec![WorkspaceFolder::new(vfs, "vfs".into()), WorkspaceFolder::file(local_root.clone(), "local".into())];
        (MainThreadWorkspace::new(folders, settings, &app, crate::Inbox::default().waker()), log, local_root)
    }

    /// The folders the stand-in ran in, canonical: `pwd` resolves a symlinked temp dir (macOS `/tmp`).
    #[cfg(unix)]
    fn searched_folders(log: &Path) -> Vec<PathBuf> {
        std::fs::read_to_string(log).unwrap_or_default().lines().map(|line| std::fs::canonicalize(line).unwrap()).collect()
    }

    #[cfg(unix)]
    fn reply_of(workspace: &mut MainThreadWorkspace, req: u32) -> Value {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            for outgoing in workspace.take_outgoing() {
                if let Outgoing::Reply(Message::ReplyOk { req: replied, value: Reply::Json(value) }) = outgoing {
                    assert_eq!(replied, req);
                    return value;
                }
            }
            assert!(std::time::Instant::now() < deadline, "no reply to the search");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// `$startFileSearch` with no folder named runs ripgrep in the `file` folders only.
    #[cfg(unix)]
    #[test]
    fn start_file_search_runs_in_file_folders_only() {
        let (mut workspace, log, local) = workspace_with_logging_rg("mtw-file-search");
        workspace.start(1, "$startFileSearch", &[Arg::Json(Value::Null), Arg::Json(json!({ "filePattern": "marker" }))]);
        let found = reply_of(&mut workspace, 1);
        assert_eq!(searched_folders(&log), [std::fs::canonicalize(&local).unwrap()], "the vscode-vfs folder's path is not searched on this disk");
        assert_eq!(found, json!([file_uri(&local.join("marker.json"))]));
        std::fs::remove_dir_all(log.parent().unwrap()).unwrap();
    }

    /// `$startTextSearch` with no folder named runs ripgrep in the `file` folders only.
    #[cfg(unix)]
    #[test]
    fn start_text_search_runs_in_file_folders_only() {
        let (mut workspace, log, local) = workspace_with_logging_rg("mtw-text-search");
        workspace.start(1, "$startTextSearch", &[Arg::Json(json!({ "pattern": "{}" })), Arg::Json(Value::Null), Arg::Json(json!({})), Arg::Json(json!(7))]);
        reply_of(&mut workspace, 1);
        assert_eq!(searched_folders(&log), [std::fs::canonicalize(&local).unwrap()], "the vscode-vfs folder's path is not searched on this disk");
        std::fs::remove_dir_all(log.parent().unwrap()).unwrap();
    }

    /// workspaceContains.ts `checkGlobFileExists` runs ripgrep in the `file` folders only.
    #[cfg(unix)]
    #[test]
    fn glob_file_exists_runs_in_file_folders_only() {
        let (workspace, log, local) = workspace_with_logging_rg("mtw-glob-exists");
        assert!(workspace.glob_file_exists(&["**/marker.json".to_string()]));
        assert_eq!(searched_folders(&log), [std::fs::canonicalize(&local).unwrap()], "the vscode-vfs folder's path is not searched on this disk");
        std::fs::remove_dir_all(log.parent().unwrap()).unwrap();
    }

    /// `$checkExists`, which the host calls at startup for a glob `workspaceContains` event, answers whether a file
    /// matches, searching the `file` folders it names.
    #[cfg(unix)]
    #[test]
    fn check_exists_answers_whether_a_glob_matches() {
        let (mut workspace, log, local) = workspace_with_logging_rg("mtw-check-exists");
        let folders = json!([Uri::file(&local.to_string_lossy()).to_json()]);
        workspace.start(1, "$checkExists", &[Arg::Json(folders.clone()), Arg::Json(json!(["**/marker.json"]))]);
        assert_eq!(reply_of(&mut workspace, 1), json!(true));
        assert_eq!(searched_folders(&log), [std::fs::canonicalize(&local).unwrap()]);
        std::fs::remove_file(local.join("marker.json")).unwrap();
        workspace.start(2, "$checkExists", &[Arg::Json(folders), Arg::Json(json!(["**/marker.json"]))]);
        assert_eq!(reply_of(&mut workspace, 2), json!(false));
        std::fs::remove_dir_all(log.parent().unwrap()).unwrap();
    }
}
