//! workspaceTrust.ts `WorkspaceTrustManagementService`: the trusted folders in the shared storage
//! (`content.trust.model.key`), the trust of the window's folders (by their URI) and workspace file, and the
//! `workspaceTrust` memento of an empty window.

#[cfg(test)]
mod tests;

use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use config::workspace::{Workspace, is_virtual_resource};
use futures::channel::oneshot;
use exthost::scan::ScannedExtension;
use serde_json::{Value, json};
use storage::Storage;

use crate::uri::Uri;
use crate::workbench::command_line::normalize_path;

pub const STORAGE_KEY: &str = "content.trust.model.key";
const MEMENTO_KEY: &str = "memento/workspaceTrust";
/// workspaceTrust.ts `unresolvedWorkspaceTrustSource`.
pub const UNRESOLVED_SOURCE: &str = "The source of this workspace could not be determined. Continue in Restricted Mode until its source can be verified.";
/// workspace.contribution.ts `STARTUP_PROMPT_SHOWN_KEY` and `BANNER_RESTRICTED_MODE_DISMISSED_KEY`.
pub const STARTUP_PROMPT_SHOWN_KEY: &str = "workspace.trust.startupPrompt.shown";
pub const BANNER_DISMISSED_KEY: &str = "workbench.banner.restrictedMode.dismissed";

pub struct WorkspaceTrust {
    /// `isWorkspaceTrustEnabled`: the setting and `--disable-workspace-trust`.
    pub enabled: bool,
    /// The APPLICATION_SHARED storage, `sharedStorage/state.vscdb` of the shared data folder.
    shared: Arc<Mutex<Storage>>,
    /// `uriTrustInfo` as stored, trusted entries only; entries of other schemes are kept as they are.
    entries: Vec<Value>,
    /// `getWorkspaceUris`: the folders, then the workspace file.
    workspace_uris: Vec<TrustUri>,
    /// `isSingleFolderWorkspaceIdentifier(toWorkspaceIdentifier(workspace))`: one folder and no workspace file.
    single_folder: bool,
    /// `WorkbenchState.EMPTY`: the window has no workspace.
    empty_window: bool,
    /// The user data folder, whose `Workspaces` hold the untitled workspaces (`untitledWorkspacesHome`).
    user_data: PathBuf,
    /// Shared with Knox's threads.
    trusted: Arc<AtomicBool>,
    /// WorkspaceTrustRequestService's pending `requestWorkspaceTrust` promise, shared by every caller.
    pub requests: Vec<oneshot::Sender<Result<Value, Value>>>,
    /// The startup prompt is open: the banner waits for its answer, as `updateWorkbenchIndicators` does.
    pub startup_prompt_open: bool,
}

/// What `calculateWorkspaceTrust` reads besides the trusted folders.
pub struct Startup<'a> {
    pub enabled: bool,
    pub workspace: Option<&'a Workspace>,
    /// `security.workspace.trust.emptyWindow`.
    pub empty_window_trusted: bool,
    /// The window's workspace storage, for the memento.
    pub workspace_storage: &'a mut Storage,
    /// The user data folder: an untitled workspace's file is not among the workspace URIs (`isSavedWorkspace`).
    pub user_data: &'a Path,
}

/// A window whose trust is never asked for, until main hands the workbench the real one.
impl Default for WorkspaceTrust {
    fn default() -> WorkspaceTrust {
        WorkspaceTrust { enabled: false, shared: Arc::new(Mutex::new(Storage::in_memory())), entries: Vec::new(), workspace_uris: Vec::new(), single_folder: false, empty_window: true, user_data: PathBuf::new(), trusted: Arc::new(AtomicBool::new(true)), requests: Vec::new(), startup_prompt_open: false }
    }
}

impl WorkspaceTrust {
    pub fn new(shared: Arc<Mutex<Storage>>, startup: Startup) -> WorkspaceTrust {
        let entries = load_entries(&shared.lock().unwrap());
        let user_data = startup.user_data.to_path_buf();
        let (workspace_uris, single_folder) = workspace_uris(startup.workspace, &user_data);
        let empty_window = startup.workspace.is_none();
        let trust = WorkspaceTrust { enabled: startup.enabled, shared, entries, workspace_uris, single_folder, empty_window, user_data, trusted: Arc::default(), requests: Vec::new(), startup_prompt_open: false };
        let trusted = trust.calculate(startup.workspace_storage, startup.empty_window_trusted);
        trust.trusted.store(trusted, Ordering::Relaxed);
        // workspaceTrust.ts `initializeWorkspaceTrust`: written only when `=== undefined`, so a stored `null` stays.
        if trust.enabled && trust.is_empty() && memento(startup.workspace_storage).get("isEmptyWorkspaceTrusted").is_none() {
            write_memento(startup.workspace_storage, "isEmptyWorkspaceTrusted", trusted);
        }
        trust
    }

    pub fn user_data(&self) -> &Path {
        &self.user_data
    }

    pub fn is_trusted(&self) -> bool {
        self.trusted.load(Ordering::Relaxed)
    }

    /// [`Self::is_trusted`] for other threads, as it changes.
    pub fn trust_flag(&self) -> Arc<AtomicBool> {
        self.trusted.clone()
    }

    /// `isEmptyWorkspace`: the empty window. A workspace whose configuration has the `tmp` scheme
    /// (`isTemporaryWorkspace`) never opens in the port, and `acceptsOutOfWorkspaceFiles` only answers
    /// `requestOpenFilesTrust`.
    fn is_empty(&self) -> bool {
        self.empty_window
    }

    /// `doGetUriTrustInfo(uri).trusted`. A folder of another scheme never takes the trust of a `file` entry; the
    /// port has no canonical URI provider, so a `vscode-vfs` source is never resolved (`_unresolvedVirtualUris`), and
    /// it trusts no remote authority (`isTrustedByRemote`).
    pub fn is_uri_trusted(&self, uri: &TrustUri) -> bool {
        let uri = match uri {
            _ if !self.enabled => return true,
            TrustUri::File(path) => return self.file_trust_info(path).0,
            TrustUri::Other(uri) => uri,
        };
        if is_unresolved_virtual(uri) {
            return false;
        }
        if is_trusted_virtual_resource(uri) {
            return true;
        }
        self.entries.iter().filter_map(entry_uri).any(|trusted| is_equal_or_parent(uri, &trusted))
    }

    /// `doGetUriTrustInfo` of a `file` URI: the longest trusted folder that contains `path` (extpath.ts
    /// `isEqualOrParent`: both normalized when either has `..`, case ignored where the disk ignores it).
    pub fn file_trust_info(&self, path: &Path) -> (bool, PathBuf) {
        if !self.enabled {
            return (true, path.to_owned());
        }
        self.trusted_paths()
            .filter(|trusted| is_equal_or_parent_path(path, trusted))
            .max_by_key(|trusted| trusted.as_os_str().len())
            .map_or((false, path.to_owned()), |trusted| (true, trusted))
    }

    /// The trusted `file` folders, as the Workspace Trust editor lists them.
    pub fn trusted_paths(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.entries.iter().filter_map(entry_path)
    }

    /// `canSetParentFolderTrust`: a single folder window whose `file` folder has a parent. A `vscode-remote` folder's
    /// parent trust is not ported (port/notes.md "Workspace trust is decided per URI").
    pub fn parent_folder(&self) -> Option<&Path> {
        let [TrustUri::File(folder)] = self.workspace_uris.as_slice() else { return None };
        self.single_folder.then(|| folder.parent()).flatten()
    }

    /// `setWorkspaceTrust`: the empty window's memento, else the trust of every workspace URI. True when the
    /// window's trust changed; trusting a window whose source is unresolved is refused, as it throws upstream.
    pub fn set_workspace_trust(&mut self, trusted: bool, workspace_storage: &mut Storage, empty_window_trusted: bool) -> Result<bool, &'static str> {
        if trusted && self.enabled && self.workspace_uris.iter().any(|uri| matches!(uri, TrustUri::Other(uri) if is_unresolved_virtual(uri))) {
            return Err(UNRESOLVED_SOURCE);
        }
        if self.is_empty() {
            return Ok(self.update(Some(trusted), workspace_storage, empty_window_trusted));
        }
        let uris = self.workspace_uris.clone();
        self.set_uris_trust(&uris, trusted, workspace_storage, empty_window_trusted)
    }

    /// `onDidChangeWorkspaceFolders`: `updateWorkspaceTrust` for the window's new folders and workspace file. True
    /// when the window's trust changed.
    pub fn set_workspace(&mut self, workspace: &Workspace, workspace_storage: &mut Storage, empty_window_trusted: bool) -> bool {
        self.entries = load_entries(&self.shared.lock().unwrap());
        (self.workspace_uris, self.single_folder) = workspace_uris(Some(workspace), &self.user_data);
        self.empty_window = false;
        self.update(None, workspace_storage, empty_window_trusted)
    }

    /// `setParentFolderTrust`.
    pub fn set_parent_folder_trust(&mut self, trusted: bool, workspace_storage: &mut Storage, empty_window_trusted: bool) -> bool {
        let Some(parent) = self.parent_folder().map(Path::to_owned) else { return false };
        self.set_uris_trust(&[TrustUri::File(parent)], trusted, workspace_storage, empty_window_trusted).unwrap_or(false)
    }

    /// `setUrisTrust`, `doSetUrisTrust`, then `saveTrustInfo` when an entry was added or removed. True when the
    /// window's trust changed. Trusting an unresolved `vscode-vfs` source changes nothing and is an error.
    pub fn set_uris_trust(&mut self, uris: &[TrustUri], trusted: bool, workspace_storage: &mut Storage, empty_window_trusted: bool) -> Result<bool, &'static str> {
        // `setUrisTrust`: a `vscode-vfs` URI already stored is taken as stored; another is canonical, and trusting
        // one whose source is unresolved throws before anything changes.
        let canonical = uris.iter().map(|uri| match uri {
            TrustUri::Other(uri) if uri.scheme == "vscode-vfs" => match self.stored_trust_uri(uri) {
                Some(stored) => Ok(TrustUri::Other(stored)),
                None if trusted && is_unresolved_virtual(uri) => Err(UNRESOLVED_SOURCE),
                None => Ok(TrustUri::Other(uri.clone())),
            },
            uri => Ok(uri.clone()),
        });
        let canonical: Vec<TrustUri> = canonical.collect::<Result<_, _>>()?;
        let mut changed = false;
        for uri in &canonical {
            let same = |entry: &Value| match uri {
                TrustUri::File(path) => entry_path(entry).is_some_and(|stored| comparison_key(&stored) == comparison_key(path)),
                TrustUri::Other(uri) => entry_uri(entry).is_some_and(|stored| is_equal(&stored, uri)),
            };
            // `doSetUrisTrust` does not store a URI that is trusted anyway.
            let trusted_anyway = matches!(uri, TrustUri::Other(uri) if is_trusted_virtual_resource(uri));
            if trusted && !trusted_anyway && !self.entries.iter().any(same) {
                self.entries.push(json!({ "uri": uri.to_json(), "trusted": true }));
                changed = true;
            } else if !trusted {
                let before = self.entries.len();
                self.entries.retain(|entry| !same(entry));
                changed |= before != self.entries.len();
            }
        }
        if !changed {
            return Ok(false);
        }
        self.shared.lock().unwrap().set(STORAGE_KEY, json!({ "uriTrustInfo": self.entries }).to_string());
        Ok(self.update(None, workspace_storage, empty_window_trusted))
    }

    /// `getStoredTrustUri`: the stored entry equal to `uri`, or to `uri` without its trailing separator.
    fn stored_trust_uri(&self, uri: &Uri) -> Option<Uri> {
        let trimmed = uri.with(|uri| uri.path = remove_trailing_separator(&uri.path).to_owned()).ok();
        [Some(uri.clone()), trimmed].into_iter().flatten().find_map(|candidate| self.entries.iter().filter_map(entry_uri).find(|stored| is_equal(stored, &candidate)))
    }

    /// `updateWorkspaceTrust`: recalculates (or takes) the trust; the `isTrusted` setter writes the memento.
    fn update(&mut self, trusted: Option<bool>, workspace_storage: &mut Storage, empty_window_trusted: bool) -> bool {
        if !self.enabled {
            return false;
        }
        let trusted = trusted.unwrap_or_else(|| self.calculate(workspace_storage, empty_window_trusted));
        if trusted == self.is_trusted() {
            return false;
        }
        self.trusted.store(trusted, Ordering::Relaxed);
        if !trusted {
            write_memento(workspace_storage, "acceptsOutOfWorkspaceFiles", false);
        }
        if self.is_empty() {
            write_memento(workspace_storage, "isEmptyWorkspaceTrusted", trusted);
        }
        true
    }

    /// `calculateWorkspaceTrust` without remote authorities and startup files.
    fn calculate(&self, workspace_storage: &Storage, empty_window_trusted: bool) -> bool {
        if !self.enabled {
            return true;
        }
        if self.is_empty() {
            // `!== undefined`: the stored value as it is, read with JavaScript truthiness by every caller.
            return match memento(workspace_storage).get("isEmptyWorkspaceTrusted") {
                Some(stored) => crate::contextkey::truthy(Some(stored)),
                None => empty_window_trusted,
            };
        }
        self.workspace_uris.iter().all(|uri| self.is_uri_trusted(uri))
    }
}

/// A URI trust is decided for. A `file` URI keeps the exact path it names (a folder's `fs_path`), so its answers and
/// stored bytes are those of the path; another scheme is canonical as `getCanonicalUri` returns it, so build one with
/// `TrustUri::of`.
#[derive(Clone, Debug, PartialEq)]
pub enum TrustUri {
    File(PathBuf),
    Other(Uri),
}

impl TrustUri {
    /// `getCanonicalUri` without a provider: query and fragment dropped, then `normalizeTrustUri`.
    pub fn of(uri: &Uri) -> TrustUri {
        if uri.scheme == "file" {
            return TrustUri::File(PathBuf::from(uri.fs_path()));
        }
        let bare = Uri { query: String::new(), fragment: String::new(), ..uri.clone() };
        TrustUri::Other(normalize_trust_uri(bare))
    }

    /// The stored `uri`: `URI.toJSON` of the path's `file` URI, or of the URI.
    fn to_json(&self) -> Value {
        match self {
            TrustUri::File(path) => uri_json(path),
            TrustUri::Other(uri) => uri.to_upstream_json_cached(None, None),
        }
    }
}

/// `getWorkspaceUris`: the folders, then the workspace file; and whether the window is a single folder.
fn workspace_uris(workspace: Option<&Workspace>, user_data: &Path) -> (Vec<TrustUri>, bool) {
    let Some(workspace) = workspace else { return (Vec::new(), false) };
    let folder = |folder: &config::workspace::WorkspaceFolder| match folder.local_path() {
        Some(path) => TrustUri::File(path.to_path_buf()),
        None => TrustUri::of(folder.uri()),
    };
    let mut uris: Vec<TrustUri> = workspace.folders.iter().map(folder).collect();
    // workspace.ts `isSavedWorkspace`: not under `untitledWorkspacesHome` (extUriBiasedIgnorePathCase).
    let saved = |file: &PathBuf| !is_equal_or_parent_path(file, &user_data.join("Workspaces"));
    uris.extend(workspace.file.clone().filter(saved).map(TrustUri::File));
    (uris, workspace.file.is_none() && workspace.folders.len() == 1)
}

/// The `vscode-vfs` sources `getCanonicalUri` leaves in `_unresolvedVirtualUris`: a `+` authority (a ref of another
/// repository) needs the canonical URI provider, which the port does not have.
fn is_unresolved_virtual(uri: &Uri) -> bool {
    uri.scheme == "vscode-vfs" && uri.authority.contains('+')
}

/// `isTrustedVirtualResource`: virtualWorkspace.ts `isVirtualResource` (not `file`, not `vscode-remote`) except the
/// network, repository and agent host schemes, which can carry executable workspace configuration.
fn is_trusted_virtual_resource(uri: &Uri) -> bool {
    // `isVirtualResource` compares exactly, network.ts `matchesSomeScheme` ignoring case.
    is_virtual_resource(uri) && !["http", "https", "vscode-vfs", "vscode-agent-host"].iter().any(|scheme| uri.scheme.eq_ignore_ascii_case(scheme))
}

/// `normalizeTrustUri`: a remote or agent host URI as `URI.parse(uri.toString())`, which lowercases the drive letter.
fn normalize_trust_uri(uri: Uri) -> Uri {
    match uri.scheme.as_str() {
        "vscode-remote" | "vscode-agent-host" => Uri::parse(&uri.to_string(false)).unwrap_or(uri),
        _ => uri,
    }
}

/// extUri `isEqual` with case-sensitive paths (provider capabilities are not forwarded, so no provider ignores case):
/// `getComparisonKey`, the `toString()`.
fn is_equal(a: &Uri, b: &Uri) -> bool {
    a.to_string(false) == b.to_string(false)
}

/// extUri `isEqualOrParent` for another scheme than `file`: same scheme, authority ignoring case, `parent`'s path a
/// prefix of `uri`'s ending on a `/`, the same query and fragment. Upstream normalizes a path with `..` or `\`
/// (posix, then win32) before comparing; such a path counts here only when equal, so it never trusts more.
fn is_equal_or_parent(uri: &Uri, parent: &Uri) -> bool {
    if uri.scheme != parent.scheme || !uri.authority.eq_ignore_ascii_case(&parent.authority) || uri.query != parent.query || uri.fragment != parent.fragment {
        return false;
    }
    let (path, parent) = (uri.path.as_str(), parent.path.as_str());
    if path == parent {
        return true;
    }
    if [path, parent].iter().any(|path| path.contains("..") || path.contains('\\')) || parent.is_empty() {
        return false;
    }
    path.strip_prefix(parent).is_some_and(|rest| parent.ends_with('/') || rest.starts_with('/'))
}

/// resources.ts `removeTrailingPathSeparator` of a non-`file` path: not the root, nor a drive root (`hasTrailingPathSeparator`
/// tests `fsPath` against `^[a-zA-Z]:(\/$|\\$)`, and the `fsPath` of `/c:/` is `c:/`).
fn remove_trailing_separator(path: &str) -> &str {
    let drive_root = matches!(path.as_bytes(), [b'/', drive, b':', b'/'] if drive.is_ascii_alphabetic());
    match path.len() > 1 && !drive_root {
        true => path.strip_suffix('/').unwrap_or(path),
        false => path,
    }
}

/// extensionEnablementService.ts `_isDisabledByWorkspaceTrust` in an untrusted window: an extension inside the
/// workspace, or one whose `getExtensionUntrustedWorkspaceSupportType` is `false`. `configured` is the
/// `extensions.supportUntrustedWorkspaces` setting; the product overrides none. `filterEnabledExtensions` never
/// disables an extension under development.
pub fn disabled_when_untrusted(extension: &ScannedExtension, workspace: Option<&Workspace>, configured: &Value) -> bool {
    if extension.description["isUnderDevelopment"] == true {
        return false;
    }
    // `isInsideWorkspace(extension.location)` compares URIs: a local extension is inside `file` folders only.
    if workspace.is_some_and(|workspace| workspace.folders.iter().any(|folder| folder.holds_file(&extension.location))) {
        return true;
    }
    let manifest = &extension.description;
    // Knox is a part of the editor, and its extension has no program of its own.
    if manifest["main"].is_null() && manifest["browser"].is_null() && !crate::workbench::knox::is_extension(&extension.id) {
        return false;
    }
    let configured = configured.as_object().into_iter().flatten().find(|(id, _)| id.eq_ignore_ascii_case(&extension.id)).map(|(_, value)| value);
    if let Some(configured) = configured.filter(|configured| configured["version"].is_null() || configured["version"] == manifest["version"]) {
        return configured["supported"] == false;
    }
    let supported = &manifest["capabilities"]["untrustedWorkspaces"]["supported"];
    supported.is_null() || *supported == false
}

/// `loadTrustInfo`: unparsable storage counts as no entries; untrusted entries are dropped.
fn load_entries(shared: &Storage) -> Vec<Value> {
    let stored: Value = shared.get(STORAGE_KEY).and_then(|value| serde_json::from_str(value).ok()).unwrap_or_default();
    let entries = stored["uriTrustInfo"].as_array().cloned().unwrap_or_default();
    entries.into_iter().filter(|entry| entry["trusted"] == true).collect()
}

/// A stored entry, `URI.revive`d (the components only) and `normalizeTrustUri`d. Only a `TrustUri::Other` is compared
/// with it, and both comparisons start with the scheme, so a `file` entry never matches.
fn entry_uri(entry: &Value) -> Option<Uri> {
    Uri::from_json(&entry["uri"]).ok().map(normalize_trust_uri)
}

/// A stored `file` entry as `URI.revive(..).fsPath`: an authority is a UNC host. `URI.revive` of a string makes the
/// string the scheme (or throws), so a string entry is never a `file` folder.
fn entry_path(entry: &Value) -> Option<PathBuf> {
    let uri = &entry["uri"];
    match uri["scheme"] == "file" {
        true => uri["path"].as_str().map(|_| PathBuf::from(crate::uri::json_fs_path(uri))),
        false => None,
    }
}

/// `JSON.stringify` of a `file` URI: `URI.toJSON` (uri.ts `URI.file`: a `//host/share` path is the UNC host and its path).
fn uri_json(path: &Path) -> Value {
    let path_string = path.to_string_lossy();
    let uri = Uri::file(&path_string);
    let external = uri.to_string(false);
    // A local path is stored as it is, as an older port reads it back; a UNC path as its host and path.
    let parts = match uri.authority.is_empty() {
        true => Uri { path: path_string.to_string(), ..uri },
        false => uri,
    };
    parts.to_upstream_json_cached(Some(&path_string), Some(&external))
}

fn memento(workspace_storage: &Storage) -> Value {
    workspace_storage.get(MEMENTO_KEY).and_then(|value| serde_json::from_str(value).ok()).unwrap_or_else(|| json!({}))
}

fn write_memento(workspace_storage: &mut Storage, key: &str, value: bool) {
    let mut memento = memento(workspace_storage);
    memento[key] = json!(value);
    workspace_storage.set(MEMENTO_KEY, memento.to_string());
}

/// extUri `isEqualOrParent` of `file` paths as a prefix that ends with a separator, ignoring case unless the disk
/// is case-sensitive (diskFileSystemProvider.ts: `PathCaseSensitive` on Linux only).
fn comparison_key(path: &Path) -> String {
    let path = path.to_string_lossy();
    let mut key = match cfg!(target_os = "linux") {
        true => path.into_owned(),
        false => path.to_lowercase(),
    };
    // A path from a `/`-separated name and one from an `fsPath` name one folder on Windows.
    if cfg!(windows) {
        key = key.replace('/', "\\");
    }
    if !key.ends_with(['/', MAIN_SEPARATOR]) {
        key.push(MAIN_SEPARATOR);
    }
    key
}

/// extpath.ts `isEqualOrParent` of `file` paths: both normalized when either has `..`.
pub(crate) fn is_equal_or_parent_path(path: &Path, parent: &Path) -> bool {
    match [path, parent].iter().any(|path| path.to_string_lossy().contains("..")) {
        true => comparison_key(&normalize_path(path)).starts_with(&comparison_key(&normalize_path(parent))),
        false => comparison_key(path).starts_with(&comparison_key(parent)),
    }
}
