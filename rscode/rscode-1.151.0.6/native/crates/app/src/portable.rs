//! bootstrap-node.ts `configurePortable`: a `data` folder beside the installation on Windows and Linux
//! (`<applicationName>-portable-data` beside the app bundle on macOS), or the folder `VSCODE_PORTABLE` names, holds
//! the user data, the extensions, argv.json and, port decision, the shared data; its `tmp` folder, when there is one,
//! the temp files. An installed build (product.json `target`, set by the user setup) is never portable.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::product;

static DATA: OnceLock<Option<PathBuf>> = OnceLock::new();

/// The portable data folder; `None` outside portable mode and before `configure`.
pub fn data() -> Option<&'static Path> {
    DATA.get().and_then(Option::as_deref)
}

/// environmentService.ts `extensionsPath` without `--extensions-dir`: `<portable>/extensions` in portable mode, else
/// `~/<dataFolderName>/extensions`, where KnoxCoder 2.x installs them. Another user data folder (`--user-data-dir`)
/// keeps its own, so a run beside the user's never changes the user's. The app and the CLI extension commands both
/// read it here.
pub fn extensions_folder(user_data: &Path) -> PathBuf {
    if let Some(portable) = data() {
        return portable.join("extensions");
    }
    match crate::home_dir() {
        Some(home) if crate::default_user_data(product::name_short()).is_ok_and(|default| default == user_data) => product::data_folder(&home).join("extensions"),
        _ => user_data.join("extensions"),
    }
}

/// Decides portable mode once, after `product::load` (`packaged`: a packaged app, not a checkout run):
/// `VSCODE_PORTABLE` is set to the data folder for the extension host and the processes it starts (and removed
/// otherwise), and `data/tmp` becomes the temp folder when it exists.
///
/// # Safety
/// Call only during single-threaded startup, before other threads can read the environment.
pub(super) unsafe fn configure(packaged: bool) -> Option<&'static Path> {
    let data = DATA.get_or_init(|| {
        let default = packaged.then(|| std::env::current_exe().ok().and_then(|exe| default_data(&exe, product::get("portable").as_str(), product::get("applicationName").as_str()))).flatten();
        portable_data(std::env::var_os("VSCODE_PORTABLE").filter(|path| !path.is_empty()).map(PathBuf::from), default, !product::get("target").is_null())
    });
    let temp = data.as_ref().map(|data| data.join("tmp")).filter(|temp| temp.exists());
    // SAFETY: called from main before launch::listen starts the launch thread: no other thread exists yet.
    unsafe {
        match data {
            Some(data) => std::env::set_var("VSCODE_PORTABLE", data),
            None => std::env::remove_var("VSCODE_PORTABLE"),
        }
        if let Some(temp) = temp {
            if cfg!(windows) {
                std::env::set_var("TMP", &temp);
                std::env::set_var("TEMP", &temp);
            } else {
                std::env::set_var("TMPDIR", &temp);
            }
        }
    }
    data.as_deref()
}

/// `getPortableDataPath` and `isPortable`: the folder `VSCODE_PORTABLE` names, else a packaged app's `default`;
/// portable when it exists and the product has no `target`.
fn portable_data(from_env: Option<PathBuf>, default: Option<PathBuf>, has_target: bool) -> Option<PathBuf> {
    if has_target {
        return None;
    }
    from_env.or(default).filter(|data| data.exists())
}

/// `getPortableDataPath` without `VSCODE_PORTABLE` for the binary at `exe`: `<installation>/data`, or on macOS
/// product.json `portable` (else `<applicationName>-portable-data`) beside the app bundle.
fn default_data(exe: &Path, portable_name: Option<&str>, application_name: Option<&str>) -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return Some(exe.parent()?.join("data"));
    }
    let bundle = exe.parent()?.parent()?.parent()?;
    let name = portable_name.map_or_else(|| format!("{}-portable-data", application_name.unwrap_or("knoxcoder")), str::to_string);
    Some(bundle.parent()?.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("rscode-portable-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn the_default_folder_sits_beside_the_installation() {
        if cfg!(target_os = "macos") {
            let exe = Path::new("/Apps/RSCode.app/Contents/MacOS/rscode");
            assert_eq!(default_data(exe, None, Some("rscode")), Some(PathBuf::from("/Apps/rscode-portable-data")));
            assert_eq!(default_data(exe, Some("custom-data"), Some("rscode")), Some(PathBuf::from("/Apps/custom-data")));
        } else {
            let exe = Path::new("/apps/RSCode/rscode.exe");
            assert_eq!(default_data(exe, None, Some("rscode")), Some(PathBuf::from("/apps/RSCode/data")));
        }
    }

    #[test]
    fn portable_only_when_the_folder_exists() {
        let root = temp_root("exists");
        let data = root.join("data");
        assert_eq!(portable_data(None, Some(data.clone()), false), None, "no data folder, not portable");
        std::fs::create_dir_all(&data).unwrap();
        assert_eq!(portable_data(None, Some(data.clone()), false), Some(data));
        assert_eq!(portable_data(None, None, false), None, "a checkout run has no default folder");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn vscode_portable_wins_over_the_default_folder() {
        let root = temp_root("env");
        let (data, elsewhere) = (root.join("data"), root.join("elsewhere"));
        std::fs::create_dir_all(&data).unwrap();
        assert_eq!(portable_data(Some(elsewhere.clone()), Some(data.clone()), false), None, "the named folder must exist");
        std::fs::create_dir_all(&elsewhere).unwrap();
        assert_eq!(portable_data(Some(elsewhere.clone()), Some(data), false), Some(elsewhere.clone()));
        assert_eq!(portable_data(Some(elsewhere.clone()), None, false), Some(elsewhere));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_installed_build_is_never_portable() {
        let root = temp_root("installed");
        std::fs::create_dir_all(root.join("data")).unwrap();
        assert_eq!(portable_data(None, Some(root.join("data")), true), None);
        assert_eq!(portable_data(Some(root.join("data")), None, true), None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
