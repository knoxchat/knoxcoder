//! The workspace a window opens (platform/workspace/common/workspace.ts and platform/workspaces/common/workspaces.ts):
//! one folder, or the folders a `.code-workspace` file lists.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::json::{self, ParseOptions};
use crate::uri::Uri;

/// `WORKSPACE_EXTENSION`.
pub const WORKSPACE_EXTENSION: &str = "code-workspace";
/// `UNTITLED_WORKSPACE_NAME`: the file of an untitled workspace, in its own folder under `<user data>/Workspaces`.
pub const UNTITLED_WORKSPACE_NAME: &str = "workspace.json";

#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    /// The `.code-workspace` file; `None` for a single-folder window.
    pub file: Option<PathBuf>,
    pub folders: Vec<WorkspaceFolder>,
    /// The workspace file's `transient` key: the window does not reopen it.
    pub transient: bool,
}

/// workspace.ts `IWorkspaceFolder` (`WorkspaceFolder`): the folder's `uri` and its name. `fs_path` is `uri.fsPath`,
/// kept as `URI` keeps `_fsPath`; a `file` folder keeps the path it was opened with, so the disk is read at exactly
/// that path (no lossy UTF-8, drive letter or UNC rewrite).
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceFolder {
    uri: Uri,
    fs_path: PathBuf,
    pub name: String,
}

impl WorkspaceFolder {
    /// A folder of any scheme, its `fs_path` the `fsPath` of `uri`.
    pub fn new(uri: Uri, name: String) -> WorkspaceFolder {
        WorkspaceFolder { fs_path: PathBuf::from(uri.fs_path()), uri, name }
    }

    /// A `file` folder at `path`: `URI.file(path)`. A path `URI.file` rejects (four leading slashes) keeps its folder,
    /// as it opened before folders carried a URI, with the path as given for its `uri`.
    pub fn file(path: PathBuf, name: String) -> WorkspaceFolder {
        WorkspaceFolder { uri: Uri::file_or_given(&path.to_string_lossy()), fs_path: path, name }
    }

    pub fn uri(&self) -> &Uri {
        &self.uri
    }

    /// `uri.fsPath`: the folder's path, also for a folder of another scheme (labels, comparisons, the host's data).
    pub fn fs_path(&self) -> &Path {
        &self.fs_path
    }

    /// The folder on the local disk: `fs_path` of a `file` folder, `None` for another scheme, whose folder only its
    /// file system provider reads (`FileService.withProvider`).
    pub fn local_path(&self) -> Option<&Path> {
        (self.uri.scheme == "file").then_some(self.fs_path.as_path())
    }

    /// `extUri.isEqualOrParent(URI.file(path), folder.uri)`, as `isInsideWorkspace` and `getWorkspaceFolder` compare a
    /// local path: only a `file` folder holds it, by path components (case-sensitive, as the Linux disk provider).
    pub fn holds_file(&self, path: &Path) -> bool {
        self.local_path().is_some_and(|folder| path.starts_with(folder))
    }
}

impl Workspace {
    /// A folder, or a workspace file when the path has the `.code-workspace` extension (`hasWorkspaceFileExtension`)
    /// or is an untitled workspace's file.
    pub fn open(path: PathBuf) -> Workspace {
        let workspace = Workspace::unread(path);
        match workspace.file {
            Some(file) if file.is_dir() => Workspace::folder(file),
            Some(file) => Workspace::from_file(file),
            None => workspace,
        }
    }

    /// `open` without reading a workspace file, for a window that reads it when it opens (windowImpl.ts `reload`
    /// resolves `config.workspace` after the vetoes).
    pub fn unread(path: PathBuf) -> Workspace {
        match path.extension().is_some_and(|extension| extension == WORKSPACE_EXTENSION) || is_untitled_workspace(&path) {
            true => Workspace { file: Some(path), folders: Vec::new(), transient: false },
            false => Workspace::folder(path),
        }
    }

    /// windowsMainService.ts `resolveOpenable` of a folder URI: a `file` one as `open` takes its path, a folder of
    /// another scheme as it is (`doResolveRemoteOpenable`: no disk check), named by `basenameOrAuthority`
    /// (workspace.ts `toWorkspaceFolder`).
    pub fn open_uri(uri: Uri) -> Workspace {
        if uri.scheme == "file" {
            return Workspace::open(PathBuf::from(uri.fs_path()));
        }
        let name = uri.basename_or_authority().to_owned();
        Workspace { file: None, folders: vec![WorkspaceFolder::new(uri, name)], transient: false }
    }

    pub fn folder(path: PathBuf) -> Workspace {
        let name = path.file_name().map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy()).into_owned();
        Workspace { file: None, folders: vec![WorkspaceFolder::file(path, name)], transient: false }
    }

    /// A folder by its URI (`--folder-uri`, `vscode.openFolder`): a `file` one as `folder`.
    pub fn folder_uri(uri: Uri) -> Workspace {
        if uri.scheme == "file" {
            return Workspace::folder(PathBuf::from(uri.fs_path()));
        }
        let name = uri.basename_or_authority().to_owned();
        Workspace { file: None, folders: vec![WorkspaceFolder::new(uri, name)], transient: false }
    }

    /// A workspace file that cannot be read or parsed has no folders, as `WorkspaceConfigurationModelParser` leaves them.
    pub fn from_file(file: PathBuf) -> Workspace {
        let content = std::fs::read_to_string(&file).unwrap_or_default();
        let raw = json::parse(&content, &mut Vec::new(), ParseOptions { allow_trailing_comma: true, allow_empty_content: true, ..ParseOptions::default() });
        let raw = raw.unwrap_or_default();
        let configured = raw["folders"].as_array().cloned().unwrap_or_default();
        let folders = to_workspace_folders(&configured, &file);
        Workspace { transient: raw["transient"] == true, file: Some(file), folders }
    }

    /// `Workspace.getFolder`: the folder closest to `resource`, compared as `local_folder_key` (case kept on Linux).
    pub fn folder_of(&self, resource: &Path) -> Option<&WorkspaceFolder> {
        let resource = local_folder_key(resource);
        self.folders
            .iter()
            .filter(|folder| resource.starts_with(&local_folder_key(folder.fs_path())))
            .max_by_key(|folder| folder.fs_path().components().count())
    }

    /// `Workspace.getFolder` of a resource of `scheme` at `path`: the closest folder of that scheme, as
    /// `TernarySearchTree.forUris` keys by scheme before the path; a `file` folder compared as `folder_of`, another
    /// scheme's by path components, case kept.
    pub fn folder_of_resource(&self, scheme: &str, path: &Path) -> Option<&WorkspaceFolder> {
        let key = local_folder_key(path);
        self.folders
            .iter()
            .filter(|folder| folder.uri().scheme == scheme)
            .filter(|folder| match folder.local_path() {
                Some(folder) => key.starts_with(&local_folder_key(folder)),
                None => path.starts_with(folder.fs_path()),
            })
            .max_by_key(|folder| folder.fs_path().components().count())
    }

    /// virtualWorkspace.ts `getVirtualWorkspaceLocation`: the first folder's URI when every folder is virtual. The
    /// workspace file is always on the disk here.
    pub fn virtual_location(&self) -> Option<&Uri> {
        let first = self.folders.first()?;
        self.folders.iter().all(|folder| is_virtual_resource(folder.uri())).then_some(first.uri())
    }

    /// `isVirtualWorkspace`.
    pub fn is_virtual(&self) -> bool {
        self.virtual_location().is_some()
    }

    /// `hasVirtualWorkspaceContent`: any folder is virtual.
    pub fn has_virtual_content(&self) -> bool {
        self.folders.iter().any(|folder| is_virtual_resource(folder.uri()))
    }

    /// `ILabelService.getWorkspaceLabel` (medium verbosity): the folder name, or the file name without the
    /// extension and " (Workspace)".
    pub fn label(&self) -> String {
        match &self.file {
            Some(file) if is_untitled_workspace(file) => "Untitled (Workspace)".to_owned(),
            Some(file) => {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                let name = name.strip_suffix(&format!(".{WORKSPACE_EXTENSION}")).unwrap_or(&name);
                format!("{name} (Workspace)")
            }
            None => self.folders.first().map(|folder| folder.name.clone()).unwrap_or_default(),
        }
    }
}

/// virtualWorkspace.ts `isVirtualResource`.
pub fn is_virtual_resource(uri: &Uri) -> bool {
    uri.scheme != "file" && uri.scheme != "vscode-remote"
}

/// `isUntitledWorkspace`: `<user data>/Workspaces/<id>/workspace.json`. Read from the path's shape, as the
/// config crate does not know the user data folder.
pub fn is_untitled_workspace(file: &Path) -> bool {
    let home = file.parent().and_then(Path::parent);
    file.file_name().is_some_and(|name| name == UNTITLED_WORKSPACE_NAME) && home.and_then(Path::file_name).is_some_and(|name| name == "Workspaces")
}

/// `toWorkspaceFolders`: `path` entries resolved against the workspace file's folder, `uri` entries of any scheme,
/// duplicates dropped.
pub fn to_workspace_folders(configured: &[Value], workspace_file: &Path) -> Vec<WorkspaceFolder> {
    stored_folders(configured, workspace_file).into_iter().map(|(folder, _)| folder).collect()
}

/// A `file` folder at `path`, named `name` or after its last segment.
fn local_folder(path: PathBuf, name: Option<&str>) -> WorkspaceFolder {
    let name = name.map(str::to_owned).unwrap_or_else(|| path.file_name().map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy()).into_owned());
    WorkspaceFolder::file(path, name)
}

/// `extUri.getComparisonKey` of a folder: a `file` folder's path as `local_folder_key` keys it; another scheme's URI as
/// `toString` writes it (authority and a drive letter lowercased, fragment kept), path case kept, as no file system
/// provider here says its paths ignore case. The two never equal each other: a path does not start with `<scheme>:`.
pub fn folder_key(folder: &WorkspaceFolder) -> String {
    match folder.local_path() {
        Some(path) => local_folder_key(path),
        None => folder.uri().to_string(false),
    }
}

/// `extUri.getComparisonKey` of a `file` path: its case kept on Linux, where the disk provider is `PathCaseSensitive`,
/// else as `comparison_key` folds it.
pub fn local_folder_key(path: &Path) -> String {
    if cfg!(target_os = "linux") { format!("{}/", path.to_string_lossy().trim_end_matches('/')) } else { comparison_key(path) }
}

/// `toWorkspaceFolders` keeping each folder's entry (`IWorkspaceFolder.raw`).
fn stored_folders(configured: &[Value], workspace_file: &Path) -> Vec<(WorkspaceFolder, Value)> {
    let relative_to = workspace_file.parent().unwrap_or(Path::new("/"));
    let mut folders: Vec<(WorkspaceFolder, Value)> = Vec::new();
    for configured in configured {
        let name = configured["name"].as_str().filter(|name| !name.is_empty());
        let folder = match (configured["path"].as_str(), configured["uri"].as_str()) {
            (Some(""), _) => None,
            (Some(path), _) => Some(local_folder(resolve(relative_to, path), name)),
            (None, Some(uri)) if uri.starts_with("file://") && cfg!(windows) => Uri::parse(uri).ok().map(|uri| local_folder(PathBuf::from(uri.fs_path()), name)),
            (None, Some(uri)) if uri.starts_with("file://") => uri.strip_prefix("file://").map(|rest| local_folder(PathBuf::from(percent_decode(&rest[rest.find('/').unwrap_or(rest.len())..])), name)),
            // `URI.parse`, its path made absolute.
            (None, Some(uri)) => Uri::parse(uri).and_then(|uri| match uri.path.starts_with('/') {
                true => Ok(uri),
                false => uri.with(|uri| uri.path = format!("/{}", uri.path)),
            }).ok().map(|uri| {
                let name = name.map(str::to_owned).unwrap_or_else(|| uri.basename_or_authority().to_owned());
                WorkspaceFolder::new(uri, name)
            }),
            (None, None) => None,
        };
        let Some(folder) = folder else { continue };
        if folders.iter().any(|(other, _)| folder_key(other) == folder_key(&folder)) {
            continue;
        }
        folders.push((folder, configured.clone()));
    }
    folders
}

/// configurationService.ts `doUpdateFolders` on the workspace file's `folders`: the entries of the folders left
/// after `to_remove`, then `to_add` (folder and name) at `index` or the end, skipping folders already there and
/// paths that are not folders. `None` when nothing changed.
pub fn updated_folders(configured: &[Value], workspace_file: &Path, to_add: &[(WorkspaceFolder, Option<String>)], to_remove: &[WorkspaceFolder], index: Option<usize>) -> Option<Vec<Value>> {
    let current = stored_folders(configured, workspace_file);
    let removed = |folder: &WorkspaceFolder| to_remove.iter().any(|remove| folder_key(remove) == folder_key(folder));
    let mut entries: Vec<Value> = current.iter().filter(|(folder, _)| !removed(folder)).map(|(_, entry)| entry.clone()).collect();
    let mut changed = entries.len() != current.len();
    let config_folder = workspace_file.parent().unwrap_or(Path::new("/"));
    let kept = to_workspace_folders(&entries, workspace_file);
    let mut added = Vec::new();
    for (folder, name) in to_add {
        if kept.iter().any(|kept| folder_key(kept) == folder_key(folder)) {
            continue;
        }
        match folder.local_path() {
            None => added.push(stored_uri_folder(folder.uri(), name.as_deref())),
            // A path that cannot be read is added, as the `stat` error is ignored.
            Some(path) if path.metadata().is_ok_and(|metadata| !metadata.is_dir()) => {}
            Some(path) => added.push(stored_folder(path, false, name.as_deref(), config_folder)),
        }
    }
    if !added.is_empty() {
        changed = true;
        let at = index.filter(|index| *index < entries.len()).unwrap_or(entries.len());
        entries.splice(at..at, added);
    }
    changed.then_some(entries)
}

/// `getStoredWorkspaceFolder` for a `file` folder: a path relative to the workspace file's folder unless
/// `force_absolute`, and the name when given.
pub fn stored_folder(folder: &Path, force_absolute: bool, name: Option<&str>, config_folder: &Path) -> Value {
    let path = match force_absolute {
        true => folder.to_string_lossy().into_owned(),
        false => match relative_path(config_folder, folder) {
            relative if relative.is_empty() => ".".to_owned(),
            relative => relative,
        },
    };
    let mut entry = serde_json::Map::new();
    if let Some(name) = name {
        entry.insert("name".into(), Value::String(name.to_owned()));
    }
    entry.insert("path".into(), Value::String(path));
    Value::Object(entry)
}

/// `getStoredWorkspaceFolder` for a folder of another scheme: its URI, unencoded, after the name when given.
pub fn stored_uri_folder(uri: &Uri, name: Option<&str>) -> Value {
    let mut entry = serde_json::Map::new();
    if let Some(name) = name {
        entry.insert("name".into(), Value::String(name.to_owned()));
    }
    entry.insert("uri".into(), Value::String(uri.to_string(true)));
    Value::Object(entry)
}

/// `rewriteWorkspaceFileForNewLocation`: the workspace file's text with its folders stored for `target`, relative
/// where possible when it was untitled, else absolute as they were; the rest of the text kept.
pub fn rewrite_for_new_location(content: &str, source: &Path, target: &Path) -> String {
    let raw = json::parse(content, &mut Vec::new(), ParseOptions { allow_trailing_comma: true, allow_empty_content: true, ..ParseOptions::default() }).unwrap_or_default();
    let configured: Vec<Value> = raw["folders"].as_array().cloned().unwrap_or_default();
    let from_untitled = is_untitled_workspace(source);
    let target_folder = target.parent().unwrap_or(Path::new("/"));
    let mut rewritten = Vec::new();
    for entry in &configured {
        let Some((folder, _)) = stored_folders(std::slice::from_ref(entry), source).into_iter().next() else { continue };
        if folder.local_path().is_none() {
            rewritten.push(entry.clone());
            continue;
        }
        let absolute = !from_untitled && entry["path"].as_str().is_none_or(|path| Path::new(path).has_root());
        rewritten.push(stored_folder(folder.fs_path(), absolute, entry["name"].as_str(), target_folder));
    }
    let options = crate::json_edit::FormattingOptions { insert_spaces: false, tab_size: 4, eol: "\n".into() };
    let edits = crate::json_edit::set_property(content, &[json::Segment::Key("folders".into())], Some(&Value::Array(rewritten)), &options);
    crate::json_edit::apply_edits(content, &edits)
}

/// Node's `path.relative(from, to)` for absolute paths.
fn relative_path(from: &Path, to: &Path) -> String {
    let from: Vec<Component> = from.components().collect();
    let to: Vec<Component> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<String> = vec!["..".to_owned(); from.len() - common];
    parts.extend(to[common..].iter().map(|component| component.as_os_str().to_string_lossy().into_owned()));
    parts.join("/")
}

/// Node's `path.resolve(base, path)`: lexical, `..` and `.` removed, symbolic links kept.
fn resolve(base: &Path, path: &str) -> PathBuf {
    let mut resolved = PathBuf::new();
    // workspaces.ts `toWorkspaceFolders` takes an absolute path as `URI.file`: `/One` keeps no drive on Windows.
    let joined = if Path::new(path).has_root() { PathBuf::from(path) } else { base.join(path) };
    for component in joined.components() {
        match component {
            Component::ParentDir => _ = resolved.pop(),
            Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    resolved
}

/// `extUriBiasedIgnorePathCase.getComparisonKey` on macOS: the lowercase path with a trailing separator, so
/// `starts_with` checks whole segments.
fn comparison_key(path: &Path) -> String {
    let mut key = path.to_string_lossy().to_lowercase();
    if cfg!(windows) {
        key = key.replace('\\', "/");
    }
    if !key.ends_with('/') {
        key.push('/');
    }
    key
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = bytes.get(index + 1..index + 3).and_then(|hex| std::str::from_utf8(hex).ok()).and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (bytes[index], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                index += 3;
            }
            (byte, _) => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The `toWorkspaceFolders` and `getFolder` cases of platform/workspace/test/common/workspace.test.ts.
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn folders(configured: Value) -> Vec<(String, String)> {
        let configured = configured.as_array().unwrap().clone();
        to_workspace_folders(&configured, Path::new("/src/test.code-workspace")).into_iter().map(|folder| (folder.fs_path().to_string_lossy().into_owned(), folder.name)).collect()
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected.iter().map(|(path, name)| (Uri::file(path).fs_path(), name.to_string())).collect()
    }

    #[test]
    fn resolves_folders_like_to_workspace_folders() {
        assert_eq!(folders(json!([{ "path": "/src/test" }])), pairs(&[("/src/test", "test")]));
        assert_eq!(folders(json!([{ "path": "./test" }])), pairs(&[("/src/test", "test")]));
        assert_eq!(folders(json!([{ "path": "/src/test", "name": "hello" }])), pairs(&[("/src/test", "hello")]));
        assert_eq!(
            folders(json!([{ "path": "/src/test2" }, { "path": "/src/test3" }, { "path": "/src/test1" }])),
            pairs(&[("/src/test2", "test2"), ("/src/test3", "test3"), ("/src/test1", "test1")])
        );
        assert_eq!(
            folders(json!([{ "path": "/src/test2" }, { "path": "/src/test3", "name": "noName" }, { "path": "/src/test1" }])),
            pairs(&[("/src/test2", "test2"), ("/src/test3", "noName"), ("/src/test1", "test1")])
        );
        assert_eq!(
            folders(json!([{ "path": "/src/test2" }, { "path": "/abc/test3", "name": "noName" }, { "path": "./test1" }])),
            pairs(&[("/src/test2", "test2"), ("/abc/test3", "noName"), ("/src/test1", "test1")])
        );
        assert_eq!(folders(json!([{ "path": "/src/test2" }, { "path": "/src/test2", "name": "noName" }, { "path": "/src/test1" }])), pairs(&[("/src/test2", "test2"), ("/src/test1", "test1")]));
        assert_eq!(
            folders(json!([{ "path": "/src/test2" }, { "path": "/src/test3", "name": "noName" }, { "path": "./test3" }, { "path": "/abc/test1" }])),
            pairs(&[("/src/test2", "test2"), ("/src/test3", "noName"), ("/abc/test1", "test1")])
        );
        assert_eq!(
            folders(json!([{ "path": "/src/test2" }, { "path": "", "name": "noName" }, { "path": "./test3" }, { "path": "/abc/test1" }])),
            pairs(&[("/src/test2", "test2"), ("/src/test3", "test3"), ("/abc/test1", "test1")])
        );
        assert_eq!(folders(json!([{ "path": "../other/./x" }, { "uri": "file:///a%20b/c" }])), pairs(&[("/other/x", "x"), ("/a b/c", "c")]));
    }

    #[test]
    fn get_folder_returns_the_closest_folder() {
        let folder = |path: &str| WorkspaceFolder::file(PathBuf::from(path), String::new());
        let workspace = Workspace { file: None, folders: vec![folder("/src/main"), folder("/src/code"), folder("/src/test")], transient: false };
        assert_eq!(workspace.folder_of(Path::new("/src/test")).unwrap().fs_path(), Path::new("/src/test"));
        assert_eq!(workspace.folder_of(Path::new("/src/test/a")).unwrap().fs_path(), Path::new("/src/test"));
        assert_eq!(workspace.folder_of(Path::new("/src/main/a")).unwrap().fs_path(), Path::new("/src/main"));
        assert!(workspace.folder_of(Path::new("/src/mainly/a")).is_none());
        let nested = Workspace { file: None, folders: vec![folder("/src"), folder("/src/test")], transient: false };
        assert_eq!(nested.folder_of(Path::new("/src/test/a")).unwrap().fs_path(), Path::new("/src/test"));
    }

    /// `getFolder` keys by scheme: a local path is in the closest `file` folder even under a nearer folder of another
    /// scheme at its path, and a resource of that scheme in its folder.
    #[test]
    fn a_local_path_is_in_the_folder_of_its_scheme() {
        let local = |path: &str| WorkspaceFolder::file(PathBuf::from(path), String::new());
        let memfs = |path: &str| WorkspaceFolder::new(Uri::new("memfs", "", path, "", "").unwrap(), String::new());
        let found = |workspace: &Workspace, scheme: &str, path: &str| workspace.folder_of_resource(scheme, Path::new(path)).map(|folder| folder.uri().to_string(false));
        let workspace = Workspace { file: None, folders: vec![local("/w"), memfs("/w/sub")], transient: false };
        assert_eq!(found(&workspace, "file", "/w/sub/x"), Some("file:///w".to_owned()));
        assert_eq!(found(&workspace, "memfs", "/w/sub/x"), Some("memfs:/w/sub".to_owned()));
        assert_eq!(found(&workspace, "memfs", "/w/x"), None);
        let reverse = Workspace { file: None, folders: vec![memfs("/w"), local("/w/sub")], transient: false };
        assert_eq!(found(&reverse, "file", "/w/x"), None);
        let other_case = (!cfg!(target_os = "linux")).then(|| "file:///w/sub".to_owned());
        assert_eq!(found(&reverse, "file", "/W/SUB/x"), other_case, "a file folder's path case counts on Linux only");
        assert_eq!(found(&reverse, "memfs", "/w/sub/x"), Some("memfs:/w".to_owned()));
        assert_eq!(found(&reverse, "memfs", "/W/x"), None, "another scheme's path case kept");
        // Linux keeps `Folder` and `folder` as two folders (`folder_key`), so each takes its own resources.
        let two_case = Workspace { file: None, folders: vec![local("/x/Folder"), local("/x/folder")], transient: false };
        if cfg!(target_os = "linux") {
            assert_eq!(found(&two_case, "file", "/x/Folder/a"), Some("file:///x/Folder".to_owned()));
            assert_eq!(two_case.folder_of(Path::new("/x/Folder/a")).map(WorkspaceFolder::fs_path), Some(Path::new("/x/Folder")));
        }
    }

    /// `extUri.isEqualOrParent(URI.file(path), folder.uri)`: a `file` folder holds the paths below it and itself, a
    /// folder of another scheme none.
    #[test]
    fn only_a_file_folder_holds_a_local_path() {
        let path = PathBuf::from(Uri::file("/nonexistent/a").fs_path());
        let local = WorkspaceFolder::file(path.clone(), String::new());
        assert_eq!([local.holds_file(&path), local.holds_file(&path.join("b")), local.holds_file(path.parent().unwrap())], [true, true, false]);
        let vfs = WorkspaceFolder::new(Uri::new("vscode-vfs", "github", &Uri::file("/nonexistent/a").path, "", "").unwrap(), String::new());
        assert!(!vfs.holds_file(&path.join("b")));
    }

    /// workspaces.ts `toWorkspaceFolders`: duplicates dropped by `getComparisonKey`, which has the scheme in it, so a
    /// `uri` entry and a `path` entry at one path are two folders; the authority's case is ignored; a relative `uri`
    /// path is made absolute.
    #[test]
    fn a_uri_entry_and_a_path_at_one_path_are_two_folders() {
        let configured = json!([{ "uri": "vscode-vfs://github/p" }, { "path": "/p" }, { "uri": "vscode-vfs://GitHub/p" }, { "uri": "file:///p" }, { "uri": "memfs:sample" }]);
        let read = to_workspace_folders(configured.as_array().unwrap(), Path::new("/nonexistent/w.code-workspace"));
        let read: Vec<(String, &str)> = read.iter().map(|folder| (folder.uri().to_string(false), folder.name.as_str())).collect();
        assert_eq!(read, [("vscode-vfs://github/p".to_owned(), "p"), ("file:///p".to_owned(), "p"), ("memfs:/sample".to_owned(), "sample")]);
    }

    /// resources.ts `getComparisonKey` without a provider that ignores path case: the authority lowercased by
    /// `toString`, the path's case and the fragment kept; a `file` folder keeps its existing key, and a folder of
    /// another scheme never equals the local folder at its path.
    #[test]
    fn a_folder_key_compares_folders_of_another_scheme_by_uri() {
        let vfs = |uri: &str| folder_key(&WorkspaceFolder::new(Uri::parse(uri).unwrap(), String::new()));
        assert_eq!(vfs("vscode-vfs://GitHub/a"), vfs("vscode-vfs://github/a"));
        assert_ne!(vfs("vscode-vfs://github/a#x"), vfs("vscode-vfs://github/a"));
        assert_ne!(vfs("vscode-vfs://github/A"), vfs("vscode-vfs://github/a"));
        assert_ne!(vfs("vscode-vfs://github/a"), folder_key(&WorkspaceFolder::file(PathBuf::from("/a"), String::new())));
        let local = |path: &str| folder_key(&WorkspaceFolder::file(PathBuf::from(path), String::new()));
        assert_eq!(local("/A/b") == local("/a/b"), !cfg!(target_os = "linux"), "a file path's case counts on Linux only");
        assert_eq!(local("/a/b/"), local("/a/b"));
        let file = Path::new("/nonexistent/w.code-workspace");
        let configured = json!([{ "uri": "vscode-vfs://github/a" }, { "path": "/a" }]);
        let configured = configured.as_array().unwrap();
        let vfs_folder = |uri: &str| WorkspaceFolder::new(Uri::parse(uri).unwrap(), String::new());
        let removed = updated_folders(configured, file, &[], &[vfs_folder("vscode-vfs://GitHub/a")], None);
        assert_eq!(removed, Some(vec![json!({ "path": "/a" })]), "removing the vfs folder keeps the local one at its path");
        let removed = updated_folders(configured, file, &[], &[WorkspaceFolder::file(PathBuf::from("/a"), String::new())], None);
        assert_eq!(removed, Some(vec![json!({ "uri": "vscode-vfs://github/a" })]), "removing the local folder keeps the vfs one at its path");
        assert_eq!(updated_folders(&configured[..1], file, &[(vfs_folder("vscode-vfs://GitHub/a"), None)], &[], None), None, "the authority's case is ignored");
    }

    #[test]
    fn folders_carry_the_uri_of_their_path() {
        let folder = &Workspace::folder(PathBuf::from("/src/a b")).folders[0];
        assert_eq!((folder.uri().to_string(false), folder.fs_path()), ("file:///src/a%20b".to_owned(), Path::new("/src/a b")));
        let configured = json!([{ "path": "./test" }, { "uri": "file:///a%20b/c" }]);
        let uris: Vec<String> = to_workspace_folders(configured.as_array().unwrap(), Path::new("/src/test.code-workspace")).iter().map(|folder| folder.uri().to_string(false)).collect();
        assert_eq!(uris, ["file:///src/test", "file:///a%20b/c"]);
        // A `file` folder keeps the path it was opened with; `uri.fsPath` would lowercase the drive letter.
        assert_eq!(Workspace::folder(PathBuf::from("/C:/Work")).folders[0].fs_path(), Path::new("/C:/Work"));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let latin1 = PathBuf::from(std::ffi::OsStr::from_bytes(b"/src/caf\xe9"));
            assert_eq!(Workspace::folder(latin1.clone()).folders[0].fs_path(), latin1, "a non-UTF-8 name is kept, not made lossy");
        }
        // On Windows a `file` uri entry is read through URI.parse, which drops the one it rejects.
        #[cfg(unix)]
        {
            assert_eq!(folders(json!([{ "uri": "file://////tmp" }])), [("////tmp".to_owned(), "tmp".to_owned())], "a uri entry URI.parse rejects still opens as its path");
            let rejected = &Workspace::folder(PathBuf::from("////tmp")).folders[0];
            assert_eq!(rejected.fs_path(), Path::new("////tmp"), "a path URI.file rejects still opens");
            assert_eq!((rejected.uri().scheme.as_str(), rejected.uri().path.as_str(), rejected.local_path()), ("file", "////tmp", Some(Path::new("////tmp"))), "as a `file` folder of that path");
        }
        let vfs = WorkspaceFolder::new(Uri::parse("vscode-vfs://github/home/p").unwrap(), "p".into());
        assert_eq!((vfs.uri().scheme.as_str(), vfs.uri().authority.as_str(), vfs.fs_path()), ("vscode-vfs", "github", Path::new("/home/p")));
    }

    #[test]
    fn a_workspace_is_virtual_when_every_folder_is_of_another_scheme() {
        let vfs = WorkspaceFolder::new(Uri::parse("vscode-vfs://github/home/p").unwrap(), "p".into());
        let remote = WorkspaceFolder::new(Uri::parse("vscode-remote://ssh/home/p").unwrap(), "p".into());
        let local = WorkspaceFolder::file(PathBuf::from("/src"), "src".into());
        let workspace = |folders: Vec<WorkspaceFolder>| Workspace { file: None, folders, transient: false };
        assert_eq!(workspace(vec![vfs.clone()]).virtual_location().map(|uri| uri.authority.as_str()), Some("github"));
        assert!(!workspace(vec![vfs.clone(), local.clone()]).is_virtual(), "a local folder beside it");
        assert!(workspace(vec![vfs.clone(), local.clone()]).has_virtual_content());
        assert!(!workspace(vec![remote]).is_virtual(), "vscode-remote is not virtual");
        assert!(!workspace(vec![local]).is_virtual());
        assert!(!workspace(Vec::new()).is_virtual());
    }

    #[test]
    fn a_uri_folder_of_another_scheme_opens_as_its_uri() {
        let configured = json!([{ "uri": "memfs:/sample-folder" }, { "uri": "memfs:/sample-folder" }, { "uri": "vscode-vfs://github/", "name": "Repo" }]);
        let folders = to_workspace_folders(configured.as_array().unwrap(), Path::new("/src/test.code-workspace"));
        let found: Vec<(String, &str)> = folders.iter().map(|folder| (folder.uri().to_string(false), folder.name.as_str())).collect();
        assert_eq!(found, [("memfs:/sample-folder".to_owned(), "sample-folder"), ("vscode-vfs://github/".to_owned(), "Repo")]);
        assert!(folders.iter().all(|folder| folder.local_path().is_none()));
        let opened = Workspace::folder_uri(Uri::parse("vscode-vfs://github/").unwrap());
        assert_eq!((opened.folders[0].name.as_str(), opened.is_virtual()), ("github", true));
        assert_eq!(Workspace::folder_uri(Uri::parse("file:///src").unwrap()), Workspace::folder(PathBuf::from("/src")));
        let rewritten = rewrite_for_new_location(r#"{ "folders": [{ "uri": "memfs:/a" }] }"#, Path::new("/src/a.code-workspace"), Path::new("/dst/b.code-workspace"));
        assert!(rewritten.contains(r#""uri": "memfs:/a""#), "{rewritten}");
    }

    #[test]
    fn labels_a_workspace_file_by_its_name() {
        assert_eq!(Workspace::from_file(PathBuf::from("/nonexistent/testworkspace.code-workspace")).label(), "testworkspace (Workspace)");
        assert_eq!(Workspace::folder(PathBuf::from("/src/test")).label(), "test");
        assert_eq!(Workspace::open(PathBuf::from("/data/Workspaces/1700000000000/workspace.json")).label(), "Untitled (Workspace)");
    }

    #[test]
    fn updates_folders_like_do_update_folders() {
        let file = Path::new("/nonexistent/src/test.code-workspace");
        let configured = json!([{ "path": "a" }, { "path": "/nonexistent/b", "name": "B" }, { "path": "a" }]);
        let configured = configured.as_array().unwrap();
        let add = |path: &str, name: Option<&str>| (WorkspaceFolder::file(PathBuf::from(path), String::new()), name.map(str::to_owned));
        assert_eq!(updated_folders(configured, file, &[], &[WorkspaceFolder::file(PathBuf::from("/nonexistent/b"), String::new())], None), Some(vec![json!({ "path": "a" })]), "removal drops duplicates");
        // `extUri.isEqual`: on Linux, whose disk provider is `PathCaseSensitive`, `Folder` and `folder` are two folders.
        let two_case = json!([{ "path": "/nonexistent/Folder" }, { "path": "/nonexistent/folder" }]);
        let two_case = two_case.as_array().unwrap();
        let (left, readded) = if cfg!(target_os = "linux") { (vec![two_case[1].clone()], Some(vec![two_case[0].clone(), json!({ "path": "../folder" })])) } else { (Vec::new(), None) };
        assert_eq!(updated_folders(two_case, file, &[], &[WorkspaceFolder::file(PathBuf::from("/nonexistent/Folder"), String::new())], None), Some(left), "only the folder in that case leaves");
        assert_eq!(updated_folders(&two_case[..1], file, &[add("/nonexistent/folder", None)], &[], None), readded, "and the other case is added");
        assert_eq!(
            updated_folders(configured, file, &[add("/nonexistent/c", Some("C")), add("/nonexistent/src/a", None)], &[], Some(1)),
            Some(vec![json!({ "path": "a" }), json!({ "name": "C", "path": "../c" }), json!({ "path": "/nonexistent/b", "name": "B" })])
        );
        assert_eq!(updated_folders(configured, file, &[add("/nonexistent/src", None)], &[], Some(9)).unwrap().last(), Some(&json!({ "path": "." })));
        assert_eq!(updated_folders(&configured[..2], file, &[add("/nonexistent/src/a", None)], &[], None), None, "a folder already there is not added");
        let memfs = (WorkspaceFolder::new(Uri::parse("memfs:/").unwrap(), String::new()), Some("MemFS".to_owned()));
        let added = updated_folders(&configured[..1], file, std::slice::from_ref(&memfs), &[], Some(0));
        assert_eq!(added, Some(vec![json!({ "name": "MemFS", "uri": "memfs:/" }), json!({ "path": "a" })]), "a folder of another scheme is stored by its URI");
        assert_eq!(updated_folders(added.as_deref().unwrap(), file, &[memfs], &[], None), None, "and found there again");
        let dir = std::env::temp_dir().join(format!("rscode-updated-folders-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        std::fs::write(dir.join("file.txt"), "").unwrap();
        let workspace_file = dir.join("w.code-workspace");
        let add_path = |path: &str| updated_folders(&[], &workspace_file, &[add(&dir.join(path).to_string_lossy(), None)], &[], None);
        assert_eq!((add_path("file.txt"), add_path("folder")), (None, Some(vec![json!({ "path": "folder" })])), "a file is not added, a folder is");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// windowsMainService.ts `resolveOpenable`: a `file` folder opens at its path, one of another scheme keeps its
    /// URI and takes `basenameOrAuthority` as its name.
    #[test]
    fn a_folder_uri_opens_as_its_scheme_resolves_it() {
        let path = PathBuf::from(Uri::file(&std::env::temp_dir().join("rscode-open-uri").to_string_lossy()).fs_path());
        let local = Uri::file(&path.to_string_lossy());
        assert_eq!(Workspace::open_uri(local), Workspace::folder(path.clone()));
        let vfs = Uri::new("vscode-vfs", "github", &Uri::file(&path.to_string_lossy()).path, "", "").unwrap();
        let opened = Workspace::open_uri(vfs.clone());
        assert_eq!((opened.file, opened.folders[0].uri(), opened.folders[0].name.as_str(), opened.folders[0].local_path()), (None, &vfs, "rscode-open-uri", None));
        assert_eq!(Workspace::open_uri(Uri::parse("vscode-vfs://github/").unwrap()).folders[0].name, "github", "no basename: the authority");
    }

    /// `unread` is `open` before the workspace file is read: the file without its folders, a folder as `open` has it.
    #[test]
    fn unread_leaves_the_workspace_file_to_read() {
        let dir = std::env::temp_dir().join(format!("rscode-unread-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.code-workspace");
        std::fs::write(&file, r#"{ "folders": [{ "path": "." }], "transient": true }"#).unwrap();
        let opened = Workspace::open(file.clone());
        assert_eq!((opened.folders.len(), opened.transient), (1, true));
        assert_eq!(Workspace::unread(file.clone()), Workspace { file: Some(file), folders: Vec::new(), transient: false });
        assert_eq!(Workspace::unread(dir.clone()), Workspace::open(dir.clone()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rewrites_an_untitled_workspace_for_its_new_location() {
        let untitled = Path::new("/data/Workspaces/1/workspace.json");
        let path = Value::String(Uri::file("/src/a").fs_path());
        let content = format!("{{\n\t\"folders\": [\n\t\t{{\n\t\t\t\"path\": {path}\n\t\t}}\n\t],\n\t\"settings\": {{}}\n}}");
        let rewritten = rewrite_for_new_location(&content, untitled, Path::new("/src/w.code-workspace"));
        assert_eq!(rewritten, "{\n\t\"folders\": [\n\t\t{\n\t\t\t\"path\": \"a\"\n\t\t}\n\t],\n\t\"settings\": {}\n}");
        let saved = rewrite_for_new_location(&content, Path::new("/src/w.code-workspace"), Path::new("/other/w.code-workspace"));
        assert!(saved.contains(&format!("\"path\": {path}")), "an absolute path of a saved workspace stays absolute: {saved}");
    }
}
