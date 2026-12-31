//! workbench/services/dialogs: abstractFileDialogService.ts default paths, fileDialogService.ts (electron-browser)
//! open and save dialogs, mainThreadDialogs.ts `$showOpenDialog` and `$showSaveDialog`.

use std::path::{Path, PathBuf};

use futures::channel::oneshot;
use gpui::Context;
use serde_json::Value;

use super::Workbench;
use crate::commands::Outcome;
use crate::file_dialog::{self, FileDialog};
use crate::languages::Languages;
use crate::uri::Uri;

/// dialogMainService.ts `WORKSPACE_FILTER`.
pub const WORKSPACE_FILTER: (&str, &str) = ("Code Workspace", "code-workspace");

impl Workbench {
    /// `defaultFilePath`: the last active file's folder, then the last active workspace root, then the preferred home.
    pub(super) fn default_file_path(&self) -> PathBuf {
        let last_active_folder = self.last_active_file().and_then(|file| file.parent().map(Path::to_path_buf));
        last_active_folder.or_else(|| self.last_active_root()).unwrap_or_else(|| self.preferred_home())
    }

    /// `defaultFolderPath`: the folder around the last active workspace root or file, else the preferred home.
    pub(super) fn default_folder_path(&self) -> PathBuf {
        let candidate = self.last_active_root().or_else(|| self.last_active_file());
        match candidate {
            Some(candidate) => candidate.parent().map_or(candidate.clone(), Path::to_path_buf),
            None => self.preferred_home(),
        }
    }

    /// `defaultWorkspacePath`: the saved workspace file's folder (`isSavedWorkspace`), else the default folder path.
    pub(super) fn default_workspace_path(&self) -> PathBuf {
        match self.workspace().and_then(|workspace| workspace.file.as_ref()).filter(|file| !config::workspace::is_untitled_workspace(file)) {
            Some(file) => file.parent().map_or(file.clone(), Path::to_path_buf),
            None => self.default_folder_path(),
        }
    }

    fn last_active_file(&self) -> Option<PathBuf> {
        self.quick_access.editor_history.entries.first().cloned()
    }

    /// historyService.ts `getLastActiveWorkspaceRoot(Schemas.file)`: the one folder, or the nearest folder
    /// (`getWorkspaceFolder`) of the most recent editor that is in one, else the first folder, of those on the local disk.
    pub(super) fn last_active_root(&self) -> Option<PathBuf> {
        let workspace = self.workspace()?;
        if let [folder] = workspace.folders.as_slice() {
            return folder.local_path().map(Path::to_path_buf);
        }
        let in_folder = self.quick_access.editor_history.entries.iter().find_map(|entry| workspace.folder_of_resource("file", entry)?.local_path());
        in_folder.or_else(|| workspace.folders.iter().find_map(|folder| folder.local_path())).map(Path::to_path_buf)
    }

    /// `preferredHome`: an absolute `files.dialog.defaultPath` that exists, else the user home.
    pub(super) fn preferred_home(&self) -> PathBuf {
        let configured = self.setting("files.dialog.defaultPath");
        if let Some(configured) = configured.as_str().map(PathBuf::from).filter(|path| path.is_absolute() && path.exists()) {
            return configured;
        }
        // `os.homedir()`: `USERPROFILE` on Windows, where `HOME` is often unset or a Git Bash path such as `/c/Users/me`
        // (rscode#1238).
        std::env::home_dir().unwrap_or_default()
    }

    /// `pickFileToSave`: the Save As dialog at `default`; a picked file goes into the recently opened list.
    pub(super) fn pick_file_to_save(&mut self, default: PathBuf, cx: &mut Context<Self>) -> oneshot::Receiver<Option<PathBuf>> {
        let filters = save_filters(&self.languages, &default);
        let dialog = FileDialog {
            title: Some(crate::nls::localize_key(Some("vs/workbench/services/dialogs/browser/abstractFileDialogService#saveAsTitle"), "Save As").into()),
            filters,
            default_path: Some(default),
            ..FileDialog::default()
        };
        let picked = self.show_save_panel(dialog, cx);
        let (sender, receiver) = oneshot::channel();
        cx.spawn(async move |workbench, cx| {
            let picked = picked.await.ok().flatten();
            if let Some(path) = &picked {
                let _ = workbench.update(cx, |workbench, _| {
                    let entry = crate::recently_opened::entry(crate::recently_opened::Kind::File, path, None);
                    crate::recently_opened::add(&mut workbench.shared_storage.lock().unwrap(), vec![entry]);
                });
            }
            let _ = sender.send(picked);
        })
        .detach();
        receiver
    }

    /// `pickFileFolderAndOpen`, `pickFileAndOpen`, `pickFolderAndOpen` and `pickWorkspaceAndOpen`: the native dialog
    /// of `doPick`, at the default path the kind of pick takes.
    pub(super) fn pick_to_open(&mut self, pick: Pick, cx: &mut Context<Self>) -> oneshot::Receiver<Vec<PathBuf>> {
        self.pick_to_open_with_style(pick, self.uses_simple_file_dialog(), cx)
    }

    fn pick_to_open_with_style(&mut self, pick: Pick, simple: bool, cx: &mut Context<Self>) -> oneshot::Receiver<Vec<PathBuf>> {
        let default_path = match pick {
            Pick::FileFolder | Pick::File => self.default_file_path(),
            Pick::Folder => self.default_folder_path(),
            Pick::Workspace => self.default_workspace_path(),
        };
        let title = if simple {
            // The `*Simplified` picks: one resource, their own titles and workspace filter name.
            match pick {
                Pick::FileFolder => crate::nls::localize_key(Some("vs/workbench/services/dialogs/browser/abstractFileDialogService#openFileOrFolder.title"), "Open File or Folder"),
                Pick::File => crate::nls::localize_key(Some("vs/workbench/services/dialogs/browser/abstractFileDialogService#openFile.title"), "Open File"),
                Pick::Folder => crate::nls::localize_key(Some("vs/workbench/services/dialogs/browser/abstractFileDialogService#openFolder.title"), "Open Folder"),
                Pick::Workspace => crate::nls::localize_key(Some("vs/workbench/services/dialogs/browser/abstractFileDialogService#openWorkspace.title"), "Open Workspace from File"),
            }
        } else {
            match pick {
                Pick::FileFolder => crate::nls::localize_key(Some("vs/platform/dialogs/electron-main/dialogMainService#open"), "Open"),
                Pick::File => crate::nls::localize_key(Some("vs/platform/dialogs/electron-main/dialogMainService#openFile"), "Open File"),
                Pick::Folder => crate::nls::localize_key(Some("vs/platform/dialogs/electron-main/dialogMainService#openFolder"), "Open Folder"),
                Pick::Workspace => crate::nls::localize_key(Some("vs/platform/dialogs/electron-main/dialogMainService#openWorkspaceTitle"), "Open Workspace from File"),
            }
        };
        let mut dialog = FileDialog {
            title: Some(title.into()),
            default_path: Some(default_path),
            multiple: !simple,
            packages_as_directories: true,
            files: pick != Pick::Folder,
            folders: matches!(pick, Pick::FileFolder | Pick::Folder),
            ..FileDialog::default()
        };
        if pick == Pick::Workspace {
            let filter = if simple {
                crate::nls::localize_key(Some("vs/workbench/services/dialogs/browser/abstractFileDialogService#filterName.workspace"), "Workspace")
            } else {
                dialog.button_label = Some(crate::nls::localize_key(Some("vs/platform/dialogs/electron-main/dialogMainService#openWorkspace"), "&&Open").into());
                crate::nls::localize_key(Some("vs/platform/workspace/common/workspace#codeWorkspace"), "Code Workspace")
            };
            dialog.filters = vec![(filter.into(), vec![WORKSPACE_FILTER.1.into()])];
        }
        if !simple {
            return self.native_open_dialog(dialog, Some(pick), cx);
        }
        self.simple_file_dialog(dialog, false, cx)
    }

    /// `$showOpenDialog`: the picked file URIs, `undefined` when nothing was picked.
    pub(crate) fn api_show_open_dialog(&mut self, options: &Value, cx: &mut Context<Self>) -> Outcome {
        let mut dialog = api_dialog(options, "openLabel");
        dialog.files = options["canSelectFiles"] == true || (options["canSelectFiles"] != true && options["canSelectFolders"] != true);
        dialog.folders = options["canSelectFolders"] == true;
        dialog.multiple = options["canSelectMany"] == true;
        let picked = self.show_open_dialog(dialog, cx);
        let to_value = |paths: Vec<PathBuf>| match paths.is_empty() {
            true => Value::Null,
            false => Value::Array(paths.iter().map(|path| file_uri(path)).collect()),
        };
        Outcome::Pending(answer(picked, to_value, cx))
    }

    /// fileDialogService.ts `showOpenDialog`: without a default path the panel opens at the default folder path for a
    /// folder pick, else at the default file path.
    pub(super) fn show_open_dialog(&mut self, mut dialog: FileDialog, cx: &mut Context<Self>) -> oneshot::Receiver<Vec<PathBuf>> {
        if dialog.default_path.is_none() {
            dialog.default_path = Some(match dialog.folders && !dialog.files {
                true => self.default_folder_path(),
                false => self.default_file_path(),
            });
        }
        match self.uses_simple_file_dialog() {
            true => self.simple_file_dialog(dialog, false, cx),
            false => self.native_open_dialog(dialog, None, cx),
        }
    }

    /// The native open dialog, see `portal_or_simple` for Linux.
    fn native_open_dialog(&mut self, dialog: FileDialog, pick: Option<Pick>, cx: &mut Context<Self>) -> oneshot::Receiver<Vec<PathBuf>> {
        #[cfg(not(target_os = "linux"))]
        let _ = pick;
        #[cfg(target_os = "linux")]
        if !cfg!(test) {
            let portal = file_dialog::try_show_open_dialog(dialog.clone(), cx);
            let simple = move |workbench: &mut Self, cx: &mut Context<Self>| match pick {
                Some(pick) => workbench.pick_to_open_with_style(pick, true, cx),
                None => workbench.simple_file_dialog(dialog, false, cx),
            };
            return Self::portal_or_simple(portal, simple, cx);
        }
        file_dialog::show_open_dialog(dialog, cx)
    }

    /// The portal's answer. One that cannot show a chooser (no xdg-desktop-portal backend runs) falls back to the simple
    /// dialog: its error alone would read as a cancel, and Open Folder and Save As would do nothing.
    #[cfg(target_os = "linux")]
    pub(super) fn portal_or_simple(
        portal: oneshot::Receiver<anyhow::Result<Vec<PathBuf>>>,
        simple: impl FnOnce(&mut Self, &mut Context<Self>) -> oneshot::Receiver<Vec<PathBuf>> + 'static,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<Vec<PathBuf>> {
        let (sender, receiver) = oneshot::channel();
        cx.spawn(async move |workbench, cx| {
            let paths = match portal.await {
                Ok(Ok(paths)) => paths,
                Ok(Err(error)) => {
                    eprintln!("[DialogMainService]: the file dialog failed, showing the simple dialog: {error:#}");
                    let Ok(picked) = workbench.update(cx, simple) else { return };
                    picked.await.unwrap_or_default()
                }
                Err(_) => Vec::new(),
            };
            let _ = sender.send(paths);
        })
        .detach();
        receiver
    }

    /// fileDialogService.ts `showSaveDialog`, at the default file path unless `dialog` names one. A name alone is put there, too.
    pub(super) fn show_save_dialog(&mut self, mut dialog: FileDialog, cx: &mut Context<Self>) -> oneshot::Receiver<Option<PathBuf>> {
        let folder = self.default_file_path();
        dialog.default_path = Some(match dialog.default_path {
            Some(path) => folder.join(path),
            None => folder,
        });
        self.show_save_panel(dialog, cx)
    }

    /// The native save panel, or the simple dialog when `shouldUseSimplified`.
    fn show_save_panel(&mut self, dialog: FileDialog, cx: &mut Context<Self>) -> oneshot::Receiver<Option<PathBuf>> {
        let picked = match self.uses_simple_file_dialog() {
            true => self.simple_file_dialog(dialog, true, cx),
            #[cfg(target_os = "linux")]
            false if !cfg!(test) => {
                let portal = file_dialog::try_show_save_dialog(dialog.clone(), cx);
                Self::portal_or_simple(portal, |workbench, cx| workbench.simple_file_dialog(dialog, true, cx), cx)
            }
            false => return file_dialog::show_save_dialog(dialog, cx),
        };
        let (sender, receiver) = oneshot::channel();
        cx.background_executor()
            .spawn(async move {
                let _ = sender.send(picked.await.ok().and_then(|paths| paths.into_iter().next()));
            })
            .detach();
        receiver
    }

    /// `$showSaveDialog`: the picked file URI, `undefined` when cancelled.
    pub(crate) fn api_show_save_dialog(&mut self, options: &Value, cx: &mut Context<Self>) -> Outcome {
        let dialog = api_dialog(options, "saveLabel");
        let picked = self.show_save_dialog(dialog, cx);
        Outcome::Pending(answer(picked, |path: Option<PathBuf>| path.as_deref().map_or(Value::Null, file_uri), cx))
    }
}

/// `_convertOpenOptions` and `_convertSaveOptions`: the label, title, default URI and the `{ name: extensions }` filters.
fn api_dialog(options: &Value, label_key: &str) -> FileDialog {
    let text = |key: &str| options[key].as_str().filter(|text| !text.is_empty()).map(str::to_owned);
    let default_path = Uri::from_json(&options["defaultUri"]).ok().filter(|_| options["defaultUri"].is_object()).map(|uri| PathBuf::from(uri.fs_path()));
    let mut filters = Vec::new();
    for (name, extensions) in options["filters"].as_object().into_iter().flatten() {
        let extensions = extensions.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        filters.push((name.clone(), extensions));
    }
    FileDialog { title: text("title"), button_label: text(label_key), filters, default_path, ..FileDialog::default() }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Pick {
    FileFolder,
    File,
    Folder,
    Workspace,
}

/// `getPickFileToSaveDialogOptions` filters: All Files, the language of the name's extension, every other language
/// with extensions (10 at most), No Extension.
fn save_filters(languages: &Languages, default: &Path) -> Vec<(String, Vec<String>)> {
    let extension = default.extension().map(|extension| format!(".{}", extension.to_string_lossy()));
    let extension_or_plaintext = extension.clone().unwrap_or_else(|| ".txt".into());
    let mut matching = None;
    let mut language_filters = Vec::new();
    for (name, id) in languages.sorted_names() {
        let extensions = languages.extensions(id);
        if extensions.is_empty() {
            continue;
        }
        let mut trimmed: Vec<String> = extensions.iter().take(10).map(|extension| extension.trim_matches('.').to_owned()).collect();
        if matching.is_none() && extensions.contains(&extension_or_plaintext.as_str()) {
            let selected = extension_or_plaintext.trim_matches('.').to_owned();
            if !trimmed.contains(&selected) {
                trimmed.insert(0, selected);
            }
            matching = Some((name.to_owned(), trimmed));
            continue;
        }
        language_filters.push((name.to_owned(), trimmed));
    }
    if matching.is_none() {
        matching = extension.map(|extension| {
            let extension = extension.trim_matches('.').to_owned();
            (extension.to_uppercase(), vec![extension])
        });
    }
    let mut filters = vec![(crate::nls::localize_key(Some("vs/workbench/services/dialogs/browser/abstractFileDialogService#allFiles"), "All Files").into_owned(), vec!["*".to_owned()])];
    filters.extend(matching);
    filters.extend(language_filters);
    filters.push((crate::nls::localize_key(Some("vs/workbench/services/dialogs/browser/abstractFileDialogService#noExt"), "No Extension").into(), vec![String::new()]));
    filters
}

fn file_uri(path: &Path) -> Value {
    crate::uri::Uri::file(&path.to_string_lossy()).to_json()
}

fn answer<T: Send + 'static>(picked: oneshot::Receiver<T>, to_value: impl FnOnce(T) -> Value + Send + 'static, cx: &mut Context<Workbench>) -> oneshot::Receiver<Result<Value, Value>> {
    let (sender, receiver) = oneshot::channel();
    cx.background_executor()
        .spawn(async move {
            let value = picked.await.map_or(Value::Null, to_value);
            let _ = sender.send(Ok(value));
        })
        .detach();
    receiver
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn api_options_become_the_panel_options() {
        let options = json!({ "openLabel": "Pick", "title": "", "defaultUri": { "scheme": "file", "path": "/tmp/a.txt" }, "filters": { "Images": ["png", "jpg"], "All": ["*"] } });
        let dialog = api_dialog(&options, "openLabel");
        assert_eq!(dialog.button_label.as_deref(), Some("Pick"));
        assert_eq!(dialog.title, None);
        assert_eq!(dialog.default_path, Some(PathBuf::from("/tmp/a.txt")));
        assert_eq!(dialog.filters, vec![("Images".to_owned(), vec!["png".to_owned(), "jpg".to_owned()]), ("All".to_owned(), vec!["*".to_owned()])]);
        assert_eq!(api_dialog(&json!({}), "saveLabel"), FileDialog::default());
    }

    #[test]
    fn localized_save_filters_leave_extension_supplied_labels_and_patterns_alone() {
        let _pack = crate::nls::test_pack::set(json!({
            "vs/workbench/services/dialogs/browser/abstractFileDialogService": { "allFiles": "Wszystkie pliki", "noExt": "Bez rozszerzenia" }
        }));
        let filters = save_filters(&Languages::new(&[]), Path::new("/x/a.txt"));
        assert_eq!(filters[0], ("Wszystkie pliki".into(), vec!["*".into()]));
        assert_eq!(filters.last().unwrap().0, "Bez rozszerzenia");
        let dialog = api_dialog(&json!({ "filters": { "All Files": ["*"] } }), "saveLabel");
        assert_eq!(dialog.filters[0].0, "All Files");
    }

    #[test]
    fn save_filters_put_the_matching_language_after_all_files() {
        let languages = Languages::new(&[]);
        let filters = save_filters(&languages, Path::new("/x/a.txt"));
        assert_eq!(filters[0], ("All Files".to_owned(), vec!["*".to_owned()]));
        assert_eq!(filters[1].0, "Plain Text");
        assert_eq!(filters[1].1[0], "txt");
        assert_eq!(filters.last().unwrap(), &("No Extension".to_owned(), vec![String::new()]));
        assert_eq!(save_filters(&languages, Path::new("/x/a.zzz"))[1], ("ZZZ".to_owned(), vec!["zzz".to_owned()]));
    }
}
