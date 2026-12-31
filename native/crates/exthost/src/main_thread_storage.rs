//! mainThreadStorage.ts with the ExtensionStorageService calls it makes: each extension's `globalState` is one
//! JSON string under its id in the global `state.vscdb`, its `workspaceState` the same in the workspace's.
//! Left out: `$acceptValue` for shared keys another window changed (the port has one window) and the
//! storage migration between extension ids.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use serde_json::{Value, json};
use storage::Storage;
use storage::state::FileStorage;

use crate::rpc::{Arg, Reply};
use crate::session::{SessionPaths, workspace_id};
use crate::utc::utc_string;

pub struct MainThreadStorage {
    /// StorageScope.PROFILE, which is the application storage in the default profile; the workbench keeps its
    /// own keys (the command history, the quick input position) in it too.
    pub profile: Arc<Mutex<Storage>>,
    /// StorageScope.WORKSPACE; the workbench keeps the editor history (`history.entries`) in it too.
    pub workspace: Arc<Mutex<Storage>>,
}

impl MainThreadStorage {
    /// Opens `state.vscdb` in the profile's `global` storage folder (`User/globalStorage` in the default profile)
    /// and `User/workspaceStorage/<id>/state.vscdb`, creating the folders. A window without a folder takes the id of
    /// its empty workspace, `empty_window` (workspace.ts `toWorkspaceIdentifier`: its backup folder's name, else
    /// `ext-dev` while developing an extension); without one it keeps its workspace state in memory.
    pub fn open(paths: &SessionPaths, global: &Path, empty_window: Option<&str>) -> std::io::Result<Self> {
        std::fs::create_dir_all(global)?;
        let workspace = match (paths.workspace, empty_window) {
            (Some(workspace), _) => Storage::open(&workspace_storage(paths.user_data, &workspace_id(workspace))?),
            (None, Some(id)) => Storage::open(&workspace_storage(paths.user_data, id)?),
            (None, None) => Storage::in_memory(),
        };
        let workspace = Arc::new(Mutex::new(workspace));
        Ok(MainThreadStorage { profile: Arc::new(Mutex::new(Storage::open(&global.join("state.vscdb")))), workspace })
    }

    pub fn in_memory() -> Self {
        MainThreadStorage { profile: Arc::new(Mutex::new(Storage::in_memory())), workspace: Arc::new(Mutex::new(Storage::in_memory())) }
    }

    /// `telemetryInfo` as the desktop workbench gets it: the machine and device ids main keeps in `storage.json`
    /// (app.ts `resolveMachineId`, `resolveDevDeviceId`), the first session date in application storage, a new
    /// session id per window. The port sends no telemetry; extensions read these through `vscode.env`.
    pub fn telemetry_info(&mut self, state: &mut FileStorage) -> Value {
        let mut state_item = |key: &str| match state.get_item(key).and_then(Value::as_str) {
            Some(id) => id.to_owned(),
            None => {
                let id = generate_uuid();
                state.set_item(key, Some(Value::String(id.clone())));
                id
            }
        };
        let machine_id = state_item("telemetry.machineId");
        let dev_device_id = state_item("telemetry.devDeviceId");
        let first_session_date = self.get_or_store("telemetry.firstSessionDate", || utc_string(SystemTime::now()));
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).expect("the clock is after 1970").as_millis();
        json!({
            "sessionId": format!("{}{now}", generate_uuid()),
            "machineId": machine_id,
            "sqmId": "",
            "devDeviceId": dev_device_id,
            "firstSessionDate": first_session_date,
        })
    }

    fn get_or_store(&mut self, key: &str, create: impl FnOnce() -> String) -> String {
        let mut profile = self.profile.lock().unwrap();
        if let Some(value) = profile.get(key) {
            return value.to_owned();
        }
        let value = create();
        profile.set(key, value.clone());
        value
    }

    pub fn serve(&mut self, method: &str, args: &[Arg]) -> Reply {
        let arg = |index: usize| match args.get(index) {
            Some(Arg::Json(value)) => value,
            _ => &Value::Null,
        };
        let shared = arg(0).as_bool() == Some(true);
        let mut profile = self.profile.lock().unwrap();
        let mut workspace = self.workspace.lock().unwrap();
        let storage = if shared { &mut *profile } else { &mut *workspace };
        match method {
            "$initializeExtensionStorage" => {
                let Some(extension_id) = arg(1).as_str() else { return Reply::Empty };
                storage.get(extension_id).map_or(Reply::Empty, |raw| Reply::Json(Value::String(raw.to_owned())))
            }
            "$setValue" => {
                let Some(extension_id) = arg(1).as_str() else { return Reply::Empty };
                match arg(2) {
                    Value::Null => storage.delete(extension_id),
                    state => storage.set(extension_id, state.to_string()),
                }
                Reply::Empty
            }
            "$registerExtensionStorageKeysToSync" => {
                let extension = arg(0);
                let Some(id) = extension["id"].as_str() else { return Reply::Empty };
                let id = id.to_lowercase();
                let key = format!("extensionKeys/{id}@{}", extension["version"].as_str().unwrap_or_default());
                profile.set(&key, arg(1).to_string());
                Reply::Empty
            }
            _ => Reply::Empty,
        }
    }
}

/// `generateUuid()`: a version 4 UUID.
pub fn generate_uuid() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the OS random source is readable");
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// Upstream also writes `workspace.json` next to the database for its cleanup of stale workspace storage,
/// which the port does not have.
fn workspace_storage(user_data: &Path, id: &str) -> std::io::Result<std::path::PathBuf> {
    let dir = user_data.join("User/workspaceStorage").join(id);
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join("state.vscdb"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// rscode#240: workspace.ts `toWorkspaceIdentifier` names an empty window's workspace after its backup folder, so
    /// its workspace state (the editor part's memento, the view states, the layout) is in
    /// `User/workspaceStorage/<backup folder>/state.vscdb` and comes back when the window is restored with it.
    #[test]
    fn an_empty_window_keeps_its_workspace_state_under_its_backup_folder() {
        let user_data = std::env::temp_dir().join(format!("exthost-empty-window-storage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&user_data);
        let paths = SessionPaths { app_root: Path::new("/app"), user_data: &user_data, workspace: None };
        let global = user_data.join("User/globalStorage");
        let key = "memento/workbench.parts.editor";
        let storage = MainThreadStorage::open(&paths, &global, Some("1791315756173")).unwrap();
        storage.workspace.lock().unwrap().set(key, "{}".into());
        drop(storage);
        assert!(user_data.join("User/workspaceStorage/1791315756173/state.vscdb").is_file());

        let restored = MainThreadStorage::open(&paths, &global, Some("1791315756173")).unwrap();
        assert_eq!(restored.workspace.lock().unwrap().get(key), Some("{}"), "the restored window reads it back");
        let other = MainThreadStorage::open(&paths, &global, Some("1791315756174")).unwrap();
        assert_eq!(other.workspace.lock().unwrap().get(key), None, "another empty window has its own");
        let unknown = MainThreadStorage::open(&paths, &global, None).unwrap();
        assert_eq!(unknown.workspace.lock().unwrap().path(), None, "no id: in memory");
        let _ = std::fs::remove_dir_all(&user_data);
    }
}
