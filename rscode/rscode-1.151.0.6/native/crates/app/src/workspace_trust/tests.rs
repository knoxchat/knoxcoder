use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use config::workspace::{Workspace, WorkspaceFolder};
use serde_json::{Value, json};
use storage::Storage;

use super::{STORAGE_KEY, Startup, TrustUri, UNRESOLVED_SOURCE, WorkspaceTrust};
use crate::uri::Uri;

fn open(shared: Storage, workspace: Option<&Workspace>, workspace_storage: &mut Storage, empty_window_trusted: bool) -> WorkspaceTrust {
    WorkspaceTrust::new(Arc::new(Mutex::new(shared)), Startup { enabled: true, workspace, empty_window_trusted, workspace_storage, user_data: Path::new("") })
}

/// A window on a saved or untitled `workspace`, whose untitled workspaces home is under `user_data`.
fn open_under(shared: Storage, workspace: &Workspace, user_data: &Path) -> WorkspaceTrust {
    WorkspaceTrust::new(Arc::new(Mutex::new(shared)), Startup { enabled: true, workspace: Some(workspace), empty_window_trusted: false, workspace_storage: &mut Storage::in_memory(), user_data })
}

fn shared_with(paths: &[&str]) -> Storage {
    let mut shared = Storage::in_memory();
    let entries: Vec<Value> = paths.iter().map(|path| json!({ "uri": { "$mid": 1, "path": path, "scheme": "file" }, "trusted": true })).collect();
    shared.set(STORAGE_KEY, json!({ "uriTrustInfo": entries }).to_string());
    shared
}

#[test]
fn disabled_trust_trusts_every_window() {
    let workspace = Workspace::folder(PathBuf::from("/Folder"));
    let trust = WorkspaceTrust::new(Arc::new(Mutex::new(Storage::in_memory())), Startup { enabled: false, workspace: Some(&workspace), empty_window_trusted: false, workspace_storage: &mut Storage::in_memory(), user_data: Path::new("") });
    assert!(trust.is_trusted());
    assert_eq!(trust.file_trust_info(Path::new("/Other")), (true, PathBuf::from("/Other")));
    assert!(trust.is_uri_trusted(&other("vscode-vfs://github+7b7d/microsoft/vscode")));
}

#[test]
fn empty_workspace_follows_the_empty_window_setting_then_its_memento() {
    let mut workspace_storage = Storage::in_memory();
    assert!(open(Storage::in_memory(), None, &mut workspace_storage, true).is_trusted());
    // initializeWorkspaceTrust saved the first answer, so the setting no longer decides.
    assert!(open(Storage::in_memory(), None, &mut workspace_storage, false).is_trusted());
    assert!(!open(Storage::in_memory(), None, &mut Storage::in_memory(), false).is_trusted());
}

#[test]
fn a_folder_is_trusted_by_itself_or_a_parent() {
    let workspace = Workspace::folder(PathBuf::from("/Users/a/Projects/app"));
    assert!(!open(Storage::in_memory(), Some(&workspace), &mut Storage::in_memory(), true).is_trusted());
    let trust = open(shared_with(&["/users/a/projects", "/Users/a/Projects/app"]), Some(&workspace), &mut Storage::in_memory(), true);
    assert!(trust.is_trusted());
    // The longest trusted path wins.
    assert_eq!(trust.file_trust_info(Path::new("/Users/a/Projects/app/src")), (true, PathBuf::from("/Users/a/Projects/app")));
    assert!(!trust.file_trust_info(Path::new("/Users/a/Projects-old")).0);
}

#[test]
fn a_virtual_folder_is_trusted_by_its_scheme_not_by_a_local_path() {
    let folder = |uri: &str| Workspace::folder_uri(config::uri::Uri::parse(uri).unwrap());
    let shared = || shared_with(&["/project"]);
    let memfs = open(shared(), Some(&folder("memfs:/other")), &mut Storage::in_memory(), false);
    assert!(memfs.is_trusted(), "isTrustedVirtualResource");
    assert!(!memfs.is_empty());
    assert!(memfs.parent_folder().is_none());
    assert!(!open(shared(), Some(&folder("vscode-vfs://github/project")), &mut Storage::in_memory(), true).is_trusted(), "a repository folder does not share /project's trust");
    // virtualWorkspace.ts `isVirtualResource`: `vscode-remote` is not virtual, so it needs an entry.
    assert!(!open(shared(), Some(&folder("vscode-remote://host/project")), &mut Storage::in_memory(), true).is_trusted(), "vscode-remote");
    // network.ts `matchesSomeScheme` ignores case.
    assert!(!open(shared(), Some(&folder("HTTPS://example.com/project")), &mut Storage::in_memory(), true).is_trusted(), "HTTPS");
}

#[test]
fn untrusted_and_unparsable_entries_are_dropped_on_load() {
    let workspace = Workspace::folder(PathBuf::from("/Folder"));
    let mut shared = Storage::in_memory();
    shared.set(STORAGE_KEY, json!({ "uriTrustInfo": [{ "uri": { "$mid": 1, "path": "/Folder", "scheme": "file" }, "trusted": false }] }).to_string());
    assert!(!open(shared, Some(&workspace), &mut Storage::in_memory(), true).is_trusted());
    let mut shared = Storage::in_memory();
    shared.set(STORAGE_KEY, "{".into());
    assert!(!open(shared, Some(&workspace), &mut Storage::in_memory(), true).is_trusted());
}

#[test]
fn trusting_a_folder_stores_its_uri_and_untrusting_removes_it() {
    let workspace = Workspace::folder(PathBuf::from("/Folder a"));
    let mut workspace_storage = Storage::in_memory();
    let mut trust = open(Storage::in_memory(), Some(&workspace), &mut workspace_storage, true);
    assert_eq!(trust.set_workspace_trust(true, &mut workspace_storage, true), Ok(true));
    assert!(trust.is_trusted());
    // The bytes of an earlier port, which upstream reads back.
    assert_eq!(stored(&trust), r#"{"uriTrustInfo":[{"uri":{"$mid":1,"fsPath":"/Folder a","external":"file:///Folder%20a","path":"/Folder a","scheme":"file"},"trusted":true}]}"#);
    // Trusting again changes nothing.
    assert_eq!(trust.set_workspace_trust(true, &mut workspace_storage, true), Ok(false));
    assert_eq!(trust.set_workspace_trust(false, &mut workspace_storage, true), Ok(true));
    assert_eq!(trust.shared.lock().unwrap().get(STORAGE_KEY), Some(r#"{"uriTrustInfo":[]}"#));
}

#[test]
fn trusting_the_parent_folder_stores_the_parent() {
    let workspace = Workspace::folder(PathBuf::from("/Parent/Folder"));
    let mut workspace_storage = Storage::in_memory();
    let mut trust = open(Storage::in_memory(), Some(&workspace), &mut workspace_storage, true);
    assert_eq!(trust.parent_folder(), Some(Path::new("/Parent")));
    assert!(trust.set_parent_folder_trust(true, &mut workspace_storage, true));
    assert!(trust.is_trusted());
    assert_eq!(trust.trusted_paths().collect::<Vec<_>>(), vec![PathBuf::from("/Parent")]);
}

#[test]
fn a_workspace_file_needs_its_folders_and_itself_trusted() {
    let dir = std::env::temp_dir().join(format!("trust-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.code-workspace");
    std::fs::write(&file, r#"{ "folders": [{ "path": "/One" }, { "path": "/Two" }] }"#).unwrap();
    let workspace = Workspace::from_file(file);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(!open(shared_with(&["/One", "/Two"]), Some(&workspace), &mut Storage::in_memory(), true).is_trusted());
    let dir = dir.to_string_lossy();
    let trust = open(shared_with(&["/One", "/Two", &dir]), Some(&workspace), &mut Storage::in_memory(), true);
    assert!(trust.is_trusted());
    assert_eq!(trust.parent_folder(), None);
}

#[test]
fn an_empty_window_keeps_its_choice_in_the_memento() {
    let mut workspace_storage = Storage::in_memory();
    let mut trust = open(Storage::in_memory(), None, &mut workspace_storage, true);
    assert_eq!(trust.set_workspace_trust(false, &mut workspace_storage, true), Ok(true));
    let memento: Value = serde_json::from_str(workspace_storage.get("memento/workspaceTrust").unwrap()).unwrap();
    assert_eq!(memento, json!({ "acceptsOutOfWorkspaceFiles": false, "isEmptyWorkspaceTrusted": false }));
    assert!(!open(Storage::in_memory(), None, &mut workspace_storage, true).is_trusted());
}

/// workspaceTrust.ts `calculateWorkspaceTrust` returns a stored answer that is not `undefined` as is, and every caller
/// reads it with JavaScript truthiness; `initializeWorkspaceTrust` writes one only when it is `undefined`.
#[test]
fn a_stored_empty_window_answer_that_is_not_a_boolean_counts_as_javascript_reads_it() {
    for (answer, trusted) in [("null", false), ("0", false), (r#""""#, false), (r#""x""#, true)] {
        let mut workspace_storage = Storage::in_memory();
        let memento = format!(r#"{{"isEmptyWorkspaceTrusted":{answer}}}"#);
        workspace_storage.set("memento/workspaceTrust", memento.clone());
        assert_eq!(open(Storage::in_memory(), None, &mut workspace_storage, !trusted).is_trusted(), trusted, "{answer}");
        assert_eq!(workspace_storage.get("memento/workspaceTrust"), Some(memento.as_str()), "{answer} is kept");
    }
}

/// workspaceTrust.ts `isEmptyWorkspace`: only the empty window (or a `tmp` workspace without folders) follows
/// `security.workspace.trust.emptyWindow`; `acceptsOutOfWorkspaceFiles` does not make a folder window empty.
#[test]
fn a_folder_window_that_accepts_out_of_workspace_files_is_not_empty() {
    let workspace = Workspace::folder(PathBuf::from("/Folder"));
    let mut workspace_storage = Storage::in_memory();
    workspace_storage.set("memento/workspaceTrust", json!({ "acceptsOutOfWorkspaceFiles": true }).to_string());
    let mut trust = open(Storage::in_memory(), Some(&workspace), &mut workspace_storage, true);
    assert!(!trust.is_trusted());
    assert_eq!(trust.set_workspace_trust(true, &mut workspace_storage, true), Ok(true));
    assert_eq!(stored(&trust), r#"{"uriTrustInfo":[{"uri":{"$mid":1,"fsPath":"/Folder","external":"file:///Folder","path":"/Folder","scheme":"file"},"trusted":true}]}"#);
}

/// workspaceTrust.ts `loadTrustInfo` revives every entry with `URI.revive`, which makes a string the scheme (or
/// throws): a string entry never trusts a `file` folder.
#[test]
fn a_stored_string_entry_trusts_no_folder() {
    let workspace = Workspace::folder(PathBuf::from("/Folder"));
    let trust = open(shared_with_entries(json!([{ "uri": "file:///Folder", "trusted": true }, { "uri": "/Folder", "trusted": true }])), Some(&workspace), &mut Storage::in_memory(), true);
    assert!(!trust.is_trusted());
    assert_eq!(trust.trusted_paths().count(), 0);
}

#[test]
fn an_extension_under_development_is_never_disabled_by_trust() {
    let workspace = Workspace::folder(PathBuf::from("/Folder"));
    let extension = |description: Value| exthost::scan::ScannedExtension { id: "port.tests".into(), location: PathBuf::from("/Folder/tests"), description: description.into() };
    assert!(super::disabled_when_untrusted(&extension(json!({ "main": "./extension.js" })), Some(&workspace), &Value::Null));
    assert!(!super::disabled_when_untrusted(&extension(json!({ "main": "./extension.js", "isUnderDevelopment": true })), Some(&workspace), &Value::Null));
}

fn other(uri: &str) -> TrustUri {
    TrustUri::of(&Uri::parse(uri).unwrap())
}

fn stored(trust: &WorkspaceTrust) -> String {
    trust.shared.lock().unwrap().get(STORAGE_KEY).unwrap_or_default().to_owned()
}

/// A window on the folders of `uris`, each `Uri::parse`d.
fn window_on(uris: &[&str]) -> Workspace {
    let folders = uris.iter().map(|uri| WorkspaceFolder::new(Uri::parse(uri).unwrap(), "folder".into())).collect();
    Workspace { file: None, folders, transient: false }
}

fn shared_with_entries(entries: Value) -> Storage {
    let mut shared = Storage::in_memory();
    shared.set(STORAGE_KEY, json!({ "uriTrustInfo": entries }).to_string());
    shared
}

#[test]
fn a_stored_entry_of_another_scheme_trusts_that_folder_only() {
    // workspaceTrust.test.ts 'virtual repository source trust': the base is stored, a pull request of it is not.
    let base = json!({ "$mid": 1, "path": "/microsoft/project", "scheme": "vscode-vfs", "authority": "github" });
    let shared = || shared_with_entries(json!([{ "uri": base, "trusted": true }]));
    let trust = open(shared(), Some(&window_on(&["vscode-vfs://github/microsoft/project"])), &mut Storage::in_memory(), true);
    assert!(trust.is_trusted());
    assert!(trust.is_uri_trusted(&other("vscode-vfs://GitHub/microsoft/project/src?ref=main")));
    assert!(!trust.is_uri_trusted(&other("vscode-vfs://github/microsoft/project-old")));
    assert!(!trust.is_uri_trusted(&other("vscode-vfs://github/Microsoft/project")));
    assert!(!trust.is_uri_trusted(&TrustUri::File(PathBuf::from("/microsoft/project"))));

    let pull_request = "vscode-vfs://github+7b2276223a317d/microsoft/project";
    assert!(!trust.is_uri_trusted(&other(pull_request)));
    let mut workspace_storage = Storage::in_memory();
    let mut trust = open(shared(), Some(&window_on(&[pull_request])), &mut workspace_storage, true);
    assert!(!trust.is_trusted());
    let before = stored(&trust);
    assert_eq!(trust.set_workspace_trust(true, &mut workspace_storage, true), Err(UNRESOLVED_SOURCE));
    assert_eq!(trust.set_uris_trust(&[other(pull_request)], true, &mut workspace_storage, true), Err(UNRESOLVED_SOURCE));
    assert!(!trust.is_trusted());
    assert_eq!(stored(&trust), before);
    // Also when it is stored.
    let entry = |uri: &str| json!({ "uri": Uri::parse(uri).unwrap().to_json(), "trusted": true });
    let mut trust = open(shared_with_entries(json!([entry(pull_request)])), Some(&window_on(&[pull_request])), &mut workspace_storage, true);
    assert!(!trust.is_trusted());
    assert_eq!(trust.set_workspace_trust(true, &mut workspace_storage, true), Err(UNRESOLVED_SOURCE));
    assert!(!trust.is_trusted());
    // Restricted Mode can still be chosen for it.
    assert_eq!(trust.set_workspace_trust(false, &mut workspace_storage, true), Ok(false));
}

#[test]
fn trusting_a_window_of_another_scheme_stores_its_uri() {
    let mut workspace = window_on(&["vscode-vfs://github/microsoft/vscode"]);
    workspace.folders.push(WorkspaceFolder::file(PathBuf::from("/Folder"), "Folder".into()));
    let mut workspace_storage = Storage::in_memory();
    let mut trust = open(Storage::in_memory(), Some(&workspace), &mut workspace_storage, true);
    assert!(!trust.is_trusted());
    assert_eq!(trust.set_workspace_trust(true, &mut workspace_storage, true), Ok(true));
    assert!(trust.is_trusted());
    let both = r#"{"uriTrustInfo":[{"uri":{"$mid":1,"path":"/microsoft/vscode","scheme":"vscode-vfs","authority":"github"},"trusted":true},{"uri":{"$mid":1,"fsPath":"/Folder","external":"file:///Folder","path":"/Folder","scheme":"file"},"trusted":true}]}"#;
    assert_eq!(stored(&trust), both);
    assert_eq!(trust.set_workspace_trust(true, &mut workspace_storage, true), Ok(false));
    assert_eq!(stored(&trust), both);
    // Another window reads the entry back.
    let mut copy = Storage::in_memory();
    copy.set(STORAGE_KEY, stored(&trust));
    let reopened = open(copy, Some(&workspace), &mut Storage::in_memory(), true);
    assert!(reopened.is_trusted());

    let vscode = other("vscode-vfs://github/microsoft/vscode/");
    assert_eq!(trust.set_uris_trust(&[vscode], false, &mut workspace_storage, true), Ok(true));
    assert!(!trust.is_trusted());
    assert_eq!(stored(&trust), r#"{"uriTrustInfo":[{"uri":{"$mid":1,"fsPath":"/Folder","external":"file:///Folder","path":"/Folder","scheme":"file"},"trusted":true}]}"#);
}

#[test]
fn a_virtual_folder_is_trusted_without_an_entry() {
    // workspaceTrust.test.ts 'agent host folder is not auto-trusted as a virtual resource'.
    let mut workspace_storage = Storage::in_memory();
    let mut trust = open(Storage::in_memory(), Some(&window_on(&["vscode-test-virtual://authority/folder"])), &mut workspace_storage, true);
    assert!(trust.is_trusted());
    assert_eq!(trust.set_workspace_trust(true, &mut workspace_storage, true), Ok(false));
    assert_eq!(trust.shared.lock().unwrap().get(STORAGE_KEY), None);
    for uri in ["vscode-agent-host://my-server/Users/me/code?_ah=meta", "vscode-vfs://github/microsoft/vscode", "https://example.com/folder", "vscode-remote://host/folder"] {
        assert!(!trust.is_uri_trusted(&other(uri)), "{uri}");
    }
}

#[test]
fn a_remote_folder_does_not_inherit_trust_through_traversal() {
    // workspaceTrust.test.ts 'remote workspace does not inherit trust through backslash traversal'.
    let root = "vscode-remote://host/c:/lab/ws";
    let mut workspace_storage = Storage::in_memory();
    let mut trust = open(Storage::in_memory(), Some(&window_on(&[&format!("{root}/..%5Cevilfolder")])), &mut workspace_storage, true);
    assert_eq!(trust.set_uris_trust(&[other(root)], true, &mut workspace_storage, true), Ok(false));
    assert!(!trust.is_trusted());
    let trusted: Vec<bool> = [format!("{root}/..%5Cevilfolder"), format!("{root}/../evilfolder"), "vscode-remote://host/c:/lab/evilfolder".into(), format!("{root}/child")].iter().map(|uri| trust.is_uri_trusted(&other(uri))).collect();
    assert_eq!(trusted, [false, false, false, true]);
    // `normalizeTrustUri`: the stored drive letter is lowercased on both sides.
    assert!(trust.is_uri_trusted(&other("vscode-remote://host/C:/lab/ws/src")));
}

#[test]
fn a_remote_folder_is_trusted_by_an_entry_stored_with_either_drive_case() {
    // workspaceTrust.test.ts 'remote Windows workspace recognizes persisted trust with canonical drive C:/c:'; without
    // a canonical URI provider, `normalizeTrustUri` lowercases the drive on both sides.
    let folder = "vscode-remote://ssh-remote+windows-host/C:/repos/vscode";
    for saved in ["/c:/repos/vscode", "/C:/repos/vscode"] {
        let entry = json!({ "$mid": 1, "scheme": "vscode-remote", "authority": "ssh-remote+windows-host", "path": saved });
        let trust = open(shared_with_entries(json!([{ "uri": entry, "trusted": true }])), Some(&window_on(&[folder])), &mut Storage::in_memory(), true);
        let uris = [folder, "vscode-remote://ssh-remote+windows-host/c:/repos/vscode", "vscode-remote://ssh-remote+windows-host/c:/repos/vscode/src", "vscode-remote://ssh-remote+other-host/c:/repos/vscode", "vscode-remote://ssh-remote+windows-host/c:/repos/vscode-other", "vscode-remote://ssh-remote+windows-host/c:/repos/VSCode"];
        assert_eq!((trust.is_trusted(), uris.map(|uri| trust.is_uri_trusted(&other(uri)))), (true, [true, true, true, false, false, false]), "{saved}");
    }
}

#[test]
fn no_parent_folder_trust_for_a_workspace_file_without_folders() {
    let dir = std::env::temp_dir().join(format!("trust-parent-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("empty.code-workspace");
    std::fs::write(&file, r#"{ "folders": [] }"#).unwrap();
    let workspace = Workspace::from_file(file);
    std::fs::remove_dir_all(&dir).unwrap();
    let mut workspace_storage = Storage::in_memory();
    let mut trust = open(Storage::in_memory(), Some(&workspace), &mut workspace_storage, true);
    assert_eq!(trust.parent_folder(), None);
    assert!(!trust.set_parent_folder_trust(true, &mut workspace_storage, true));
}

#[test]
fn an_untrusted_folder_of_another_scheme_does_not_disable_a_local_extension_at_its_path() {
    let extension = exthost::scan::ScannedExtension { id: "port.tests".into(), location: PathBuf::from("/Folder/tests"), description: json!({ "main": "./extension.js", "capabilities": { "untrustedWorkspaces": { "supported": true } } }).into() };
    assert!(!super::disabled_when_untrusted(&extension, Some(&window_on(&["vscode-vfs://github/Folder"])), &Value::Null));
    assert!(super::disabled_when_untrusted(&extension, Some(&Workspace::folder(PathBuf::from("/Folder"))), &Value::Null));
}

#[test]
fn a_scheme_that_carries_workspace_configuration_is_not_trusted_in_any_case() {
    // network.ts `matchesSomeScheme` ignores case.
    let trust = open(Storage::in_memory(), None, &mut Storage::in_memory(), true);
    for uri in ["HTTPS://example.com/x", "VSCODE-VFS://github/microsoft/vscode", "Vscode-Agent-Host://my-server/code"] {
        assert!(!trust.is_uri_trusted(&other(uri)), "{uri}");
    }
    assert!(trust.is_uri_trusted(&other("vscode-test-virtual://authority/folder")));
}

#[test]
fn a_parent_segment_does_not_leave_a_trusted_folder() {
    // extpath.ts `isEqualOrParent` normalizes both paths when either has `..`.
    let trust = open(shared_with(&["/home/u/trusted"]), None, &mut Storage::in_memory(), true);
    let trusted = |path: &str| trust.file_trust_info(Path::new(path)).0;
    assert_eq!([trusted("/home/u/trusted/../../../etc"), trusted("/home/u/trusted/a/../b"), trusted("/home/u/other/../trusted/x"), trusted("/home/u/trusted/x")], [false, true, true, true]);
}

#[test]
fn path_case_is_ignored_where_the_disk_ignores_it() {
    // diskFileSystemProvider.ts: `PathCaseSensitive` on Linux only.
    let workspace = Workspace::folder(PathBuf::from("/Users/a/Projects/app"));
    let trust = open(shared_with(&["/users/a/projects"]), Some(&workspace), &mut Storage::in_memory(), true);
    assert_eq!(trust.is_trusted(), !cfg!(target_os = "linux"));
}

#[test]
fn a_stored_file_entry_with_an_authority_is_a_unc_path() {
    let mut shared = Storage::in_memory();
    shared.set(STORAGE_KEY, json!({ "uriTrustInfo": [{ "uri": { "$mid": 1, "scheme": "file", "authority": "evil", "path": "/home/u/trusted" }, "trusted": true }] }).to_string());
    let trust = open(shared, Some(&Workspace::folder(PathBuf::from("/home/u/trusted"))), &mut Storage::in_memory(), true);
    assert!(!trust.is_trusted());
}

#[test]
fn trusting_a_unc_folder_stores_its_host_as_the_authority() {
    // uri.ts `URI.file`: `//host/share` is authority `host`, path `/share`; `URI.revive` reads the entry back.
    let share = Uri::file("//host/share");
    let mut trust = open(Storage::in_memory(), None, &mut Storage::in_memory(), true);
    assert_eq!(trust.set_uris_trust(&[TrustUri::of(&share)], true, &mut Storage::in_memory(), true), Ok(false));
    let stored: Value = serde_json::from_str(&stored(&trust)).unwrap();
    let entry = &stored["uriTrustInfo"][0]["uri"];
    assert_eq!((&entry["authority"], &entry["path"], &entry["external"]), (&json!("host"), &json!("/share"), &json!("file://host/share")));
    let reopened = open(shared_with_entries(stored["uriTrustInfo"].clone()), None, &mut Storage::in_memory(), true);
    assert!(reopened.is_uri_trusted(&TrustUri::of(&Uri::file("//host/share/sub"))));
    assert!(!reopened.is_uri_trusted(&TrustUri::of(&Uri::file("//other/share/sub"))));
}

#[test]
fn an_untitled_workspace_file_is_not_a_workspace_uri() {
    // workspaceTrust.ts `getWorkspaceUris` adds the workspace file only when `isSavedWorkspace`.
    let user_data = std::env::temp_dir().join(format!("trust-untitled-{}", std::process::id()));
    let file = user_data.join("Workspaces").join("1700000000000").join("workspace.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, r#"{ "folders": [{ "path": "/One" }] }"#).unwrap();
    let workspace = Workspace::from_file(file);
    let trusted = |user_data: &Path| open_under(shared_with(&["/One"]), &workspace, user_data).is_trusted();
    assert_eq!([trusted(&user_data), trusted(Path::new("/elsewhere"))], [true, false]);
    std::fs::remove_dir_all(&user_data).unwrap();
}

#[test]
fn changing_the_folders_reports_whether_trust_changed() {
    let mut workspace_storage = Storage::in_memory();
    let mut trust = open(shared_with(&["/Trusted"]), Some(&Workspace::folder(PathBuf::from("/Other"))), &mut workspace_storage, true);
    let trusted = Workspace::folder(PathBuf::from("/Trusted"));
    assert_eq!([trust.set_workspace(&trusted, &mut workspace_storage, true), trust.set_workspace(&trusted, &mut workspace_storage, true)], [true, false]);
    assert!(trust.is_trusted());
}

#[test]
fn a_trusted_empty_window_that_opens_a_folder_follows_the_folder() {
    // workspaceTrust.ts `isEmptyWorkspace`: a window with a folder no longer reads the empty window memento.
    let mut workspace_storage = Storage::in_memory();
    let mut trust = open(Storage::in_memory(), None, &mut workspace_storage, true);
    assert!(trust.is_trusted(), "the empty window is trusted");
    assert!(trust.set_workspace(&Workspace::folder(PathBuf::from("/Untrusted")), &mut workspace_storage, true));
    assert!(!trust.is_trusted());
}

#[test]
fn any_workspace_file_under_the_untitled_workspaces_home_is_not_a_trust_uri() {
    // workspace.ts `isSavedWorkspace`: `isEqualOrParent(path, untitledWorkspacesHome)` with extUriBiasedIgnorePathCase.
    let user_data = PathBuf::from("/user-data");
    let window = |file: PathBuf| Workspace { file: Some(file), folders: vec![WorkspaceFolder::file(PathBuf::from("/Work/One"), "One".into())], transient: false };
    let trusted = |file: PathBuf| open_under(shared_with(&["/Work"]), &window(file), &user_data).is_trusted();
    assert!(trusted(user_data.join("Workspaces").join("1700000000000").join("w.code-workspace")), "any file there is untitled");
    assert!(!trusted(PathBuf::from("/elsewhere").join("Workspaces").join("1").join("workspace.json")), "a saved workspace file needs trust");
    let other_case = PathBuf::from("/USER-DATA").join("Workspaces").join("1").join("workspace.json");
    assert_eq!(trusted(other_case), !cfg!(target_os = "linux"), "case is ignored unless the disk is case-sensitive");
}

#[test]
fn only_a_vscode_vfs_uri_is_taken_as_its_stored_entry() {
    // workspaceTrust.ts `setUrisTrust`: `getStoredTrustUri` for `vscode-vfs` only; another scheme is compared as given.
    let remote = json!({ "$mid": 1, "path": "/p", "scheme": "vscode-remote", "authority": "host" });
    let mut workspace_storage = Storage::in_memory();
    let mut trust = open(shared_with_entries(json!([{ "uri": remote, "trusted": true }])), None, &mut workspace_storage, true);
    assert_eq!(trust.set_uris_trust(&[other("vscode-remote://host/p/")], false, &mut workspace_storage, true), Ok(false));
    assert!(trust.is_uri_trusted(&other("vscode-remote://host/p")));
}

#[test]
fn a_fragment_is_dropped_before_the_entries_are_compared() {
    // workspaceTrust.ts `getCanonicalUri`: `uri.with({ query: null, fragment: null })`.
    let base = json!({ "$mid": 1, "path": "/microsoft/project", "scheme": "vscode-vfs", "authority": "github" });
    let trust = open(shared_with_entries(json!([{ "uri": base, "trusted": true }])), None, &mut Storage::in_memory(), true);
    assert!(trust.is_uri_trusted(&other("vscode-vfs://github/microsoft/project/a.ts#L1")));
}

#[test]
fn an_untitled_workspace_with_one_folder_offers_no_parent_folder_trust() {
    // workspaceTrust.ts `canSetParentFolderTrust`: a single folder workspace identifier only.
    let user_data = PathBuf::from("/user-data");
    let file = user_data.join("Workspaces").join("1700000000000").join("workspace.json");
    let workspace = Workspace { file: Some(file), folders: vec![WorkspaceFolder::file(PathBuf::from("/Work/One"), "One".into())], transient: false };
    assert_eq!(open_under(Storage::in_memory(), &workspace, &user_data).parent_folder(), None);
}

#[test]
fn an_entry_of_another_scheme_authority_or_query_holds_nothing() {
    // resources.ts `isEqualOrParent`: the same scheme, then authority, then the path, query and fragment.
    let entry = |uri: Value| json!({ "uri": uri, "trusted": true });
    let entries = json!([
        entry(json!({ "$mid": 1, "path": "/a", "scheme": "vscode-remote", "authority": "github" })),
        entry(json!({ "$mid": 1, "path": "/b", "scheme": "vscode-vfs", "authority": "gitlab" })),
        entry(json!({ "$mid": 1, "path": "/c", "scheme": "vscode-vfs", "authority": "github", "query": "ref=x" })),
    ]);
    let trust = open(shared_with_entries(entries), None, &mut Storage::in_memory(), true);
    let trusted = |uri: &str| trust.is_uri_trusted(&other(uri));
    assert_eq!(["vscode-vfs://github/a/x", "vscode-vfs://github/b/x", "vscode-vfs://github/c/x", "vscode-vfs://gitlab/b/x"].map(trusted), [false, false, false, true]);
}

#[test]
fn the_root_keeps_its_separator_when_its_stored_entry_is_looked_up() {
    // resources.ts `hasTrailingPathSeparator`: a path of one `/` has none to remove.
    let root = json!({ "$mid": 1, "scheme": "vscode-vfs", "authority": "github" });
    let mut workspace_storage = Storage::in_memory();
    let mut trust = open(shared_with_entries(json!([{ "uri": root, "trusted": true }])), None, &mut workspace_storage, true);
    let before = stored(&trust);
    assert_eq!(trust.set_uris_trust(&[other("vscode-vfs://github/")], false, &mut workspace_storage, true), Ok(false));
    assert_eq!(stored(&trust), before);
    // extpath.ts `isEqualOrParent`: an empty path is no parent.
    assert!(!trust.is_uri_trusted(&other("vscode-vfs://github/x")));
    // Nor a drive root, whose `fsPath` is `c:/`.
    let drive = json!({ "$mid": 1, "path": "/c:", "scheme": "vscode-vfs", "authority": "github" });
    let mut trust = open(shared_with_entries(json!([{ "uri": drive, "trusted": true }])), None, &mut workspace_storage, true);
    let before = stored(&trust);
    let drive_root = TrustUri::Other(Uri::new("vscode-vfs", "github", "/c:/", "", "").unwrap());
    assert_eq!(trust.set_uris_trust(&[drive_root], false, &mut workspace_storage, true), Ok(false));
    assert_eq!(stored(&trust), before);
}

#[test]
fn a_path_is_normalized_only_when_it_has_a_parent_segment() {
    // extpath.ts `isEqualOrParent`; path.ts `normalize`: a `..` above the root stays there, a relative one is kept.
    let trust = |path: &str| open(shared_with(&[path]), None, &mut Storage::in_memory(), true);
    let trusted = |stored: &str, path: &str| trust(stored).file_trust_info(Path::new(path)).0;
    assert_eq!([trusted("/One//Two", "/One/Two"), trusted("/One/../..", "/Two"), trusted("x/../..", "/Two")], [false, true, false]);
}

/// A local path is stored as it is named, not as `URI.file` would normalize it (a leading `/`, slashes on Windows), so
/// the entry reads back as that path.
#[test]
fn trusting_a_local_path_stores_the_path_as_named() {
    let path = Path::new("relative").join("folder");
    let named = path.to_string_lossy().into_owned();
    let mut trust = open(Storage::in_memory(), None, &mut Storage::in_memory(), true);
    assert_eq!(trust.set_uris_trust(&[TrustUri::File(path.clone())], true, &mut Storage::in_memory(), true), Ok(false));
    let stored: Value = serde_json::from_str(&stored(&trust)).unwrap();
    let entry = json!({ "$mid": 1, "fsPath": named, "external": Uri::file(&named).to_string(false), "path": named, "scheme": "file" });
    assert_eq!(stored["uriTrustInfo"][0]["uri"], entry);
    let reopened = open(shared_with_entries(stored["uriTrustInfo"].clone()), None, &mut Storage::in_memory(), true);
    assert_eq!(reopened.trusted_paths().collect::<Vec<_>>(), [path]);
}
