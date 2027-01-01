//! textFileService.ts with the text file and untitled model behavior the workbench runs: New Untitled Text File,
//! save with its conflict check and error message (textFileSaveErrorHandler.ts), Save As (`saveAs`,
//! `suggestSavePath`), Save without Formatting, revert, and models following their file on disk
//! (textFileEditorModelManager.ts and textFileEditorModel.ts `onDidFilesChange`, editorService.ts watchers).

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use config::configuration::Overrides;
use config::service::layout::LAYOUT_SETTINGS_SCHEME;
use exthost::main_thread_files::resource;
use files::encoding;
use files::user_data::FileUserDataProvider;
use files::watcher::{Change, ChangeType, Watcher};
use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use gpui::{Context, MouseUpEvent, PromptLevel, Window};
use serde_json::{Value, json};

use super::Workbench;
use super::actions::{CloseOrigin, when_saved};
use super::auto_save::SaveReason;
use super::host_requests::{saved_already, uri_parts};
use super::modal_editor_group::PREFERENCES_EDITOR_SCHEME;
use super::search_editor_view::SEARCH_EDITOR_SCHEME;
use super::text_input::SavePhase;
use crate::commands::Outcome;
use crate::editor::model_service::compute_edits;
use crate::editor::view_state::{self, ViewStates};
use crate::editor::{EditReason, OpenEditor, OpenError, TextDocument, on_disk, uri_string};
use crate::host_sync::FileJob;
use crate::languages::{BINARY_TEXT_FILE_MODE, PLAINTEXT};
use crate::notifications::{Action, Notification, Run, Severity};

#[cfg(test)]
pub(super) mod tests;
#[cfg(test)]
mod untitled_tests;

/// `ITextFileSaveOptions`: `force` writes a clean model too; `unlock` makes a write locked file writable first;
/// `elevated` writes as the superuser.
#[derive(Clone, Default)]
pub(super) struct SaveOptions {
    pub close: Option<Rc<CloseOrigin>>,
    pub destination: Option<Rc<CloseDestination>>,
    pub pending: Option<Rc<PathBuf>>,
    pub force: bool,
    pub skip_participants: bool,
    /// The code actions on save ran already.
    pub skip_code_actions: bool,
    pub ignore_modified_since: bool,
    pub unlock: bool,
    pub elevated: bool,
}

impl SaveOptions {
    pub(super) fn close_guard(&self) -> Option<&Rc<CloseOrigin>> {
        self.close.as_ref()
    }
}

#[derive(PartialEq)]
pub(super) struct CloseDestination {
    path: PathBuf,
    actual: Option<PathBuf>,
    stat: Option<Stat>,
}

/// Why a write failed: the `FileOperationResult` the save error message depends on, or another error's message.
#[derive(Debug)]
pub(super) enum SaveError {
    ModifiedSince,
    /// `FILE_WRITE_LOCKED`, after a write with `unlock` when it is true.
    WriteLocked { tried_unlock: bool },
    PermissionDenied,
    Other(String),
}

/// `IFileStat` of a model's file as last read or written: its modification time and size (the etag's parts).
pub(super) type Stat = (SystemTime, u64);

#[derive(Default)]
pub(super) struct TextFiles {
    pub(super) stats: HashMap<(String, PathBuf), Stat>,
    pending_files: Vec<Weak<PathBuf>>,
    closing_drafts: Vec<Weak<CloseOrigin>>,
    /// textFileEditorModel.ts `preferredLanguageId`: models whose language was picked, which `files.associations`
    /// leaves alone.
    pub preferred_languages: HashSet<(String, PathBuf)>,
    /// `TextFileEditorModelState.ORPHAN`: models whose file is gone.
    pub orphaned: HashSet<PathBuf>,
    /// textFileSaveErrorHandler.ts `messages`: the save error notification of each model by URI.
    save_errors: HashMap<String, u64>,
    /// `pendingResolveSaveConflictMessages`: the conflict editor's help messages.
    pub conflict_messages: Vec<u64>,
    pub(super) watcher: Option<Watcher>,
    /// workspaceWatcher.ts `watchedWorkspaces`: the folders with their excludes, by watch id.
    pub(super) watched_folders: HashMap<(PathBuf, Vec<String>), u64>,
    /// editorService.ts `activeOutOfWorkspaceWatchers`, by watch id.
    pub(super) watched_files: HashMap<PathBuf, u64>,
    next_watch: u64,
    /// Latest `reload_provider_model` generation per `(scheme, path)`, so an older in-flight
    /// `resolveTextContent` reply cannot overwrite a newer reload or a reopened model.
    provider_reload_generations: HashMap<(String, PathBuf), u64>,
    next_provider_reload: u64,
    /// The model the group's code editor showed at the last editors change (`onDidChangeModel`).
    shown_model: Option<u32>,
}

impl Workbench {
    pub(super) fn register_text_file_commands(&mut self) {
        // fileCommands.ts NEW_UNTITLED_FILE_COMMAND_ID.
        self.commands.register("workbench.action.files.newUntitledFile", |workbench, args, window, cx| {
            let language = args.first().and_then(|args| args["languageId"].as_str()).map(str::to_string);
            workbench.open_untitled(language, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.files.saveAs", |workbench, args, _, cx| {
            if let Some(key) = workbench.active_notebook_editor().map(|editor| editor.notebook.clone()) {
                let saved = workbench.save_notebook_as(&key, cx);
                return when_saved(vec![saved], |_| Value::Null, cx);
            }
            // The editor a tab menu passes, else the active one.
            let Some(editor) = workbench.context_editor(&args).map(|index| workbench.editors.tab_model(index)) else { return Outcome::done() };
            let (scheme, path) = (editor.document().scheme.clone(), editor.document().path.clone());
            let saved = workbench.save_as(scheme, path, SaveOptions { force: true, ..SaveOptions::default() }, cx);
            when_saved(vec![saved], |_| Value::Null, cx)
        });
        self.commands.register("workbench.action.files.saveWithoutFormatting", |workbench, _, _, cx| {
            let Some(editor) = workbench.editors.active() else { return Outcome::done() };
            let (scheme, path) = (editor.document().scheme.clone(), editor.document().path.clone());
            let saved = workbench.save_model_with(scheme, path, SaveReason::Explicit, SaveOptions { force: true, skip_participants: true, ..SaveOptions::default() }, cx);
            when_saved(vec![saved], |_| Value::Null, cx)
        });
        // The actions of the save error message, on the model of the URI they carry.
        self.commands.register("workbench.files.action.saveModel", |workbench, args, _, cx| {
            workbench.run_on_model(&args, cx, |workbench, scheme, path, cx| workbench.save_model_with(scheme, path, SaveReason::Explicit, SaveOptions { force: true, ..SaveOptions::default() }, cx))
        });
        self.commands.register("workbench.files.action.saveIgnoreModifiedSince", |workbench, args, _, cx| {
            let options = SaveOptions { force: true, ignore_modified_since: true, ..SaveOptions::default() };
            workbench.run_on_model(&args, cx, move |workbench, scheme, path, cx| workbench.save_model_with(scheme, path, SaveReason::Explicit, options, cx))
        });
        self.commands.register("workbench.files.action.unlock", |workbench, args, _, cx| {
            let options = SaveOptions { force: true, unlock: true, ..SaveOptions::default() };
            workbench.run_on_model(&args, cx, move |workbench, scheme, path, cx| workbench.save_model_with(scheme, path, SaveReason::Explicit, options, cx))
        });
        self.commands.register("workbench.files.action.saveModelElevated", |workbench, args, _, cx| {
            let options = SaveOptions { force: true, elevated: true, unlock: args.get(1) == Some(&json!(true)), ..SaveOptions::default() };
            workbench.run_on_model(&args, cx, move |workbench, scheme, path, cx| workbench.save_model_with(scheme, path, SaveReason::Explicit, options, cx))
        });
        self.commands.register("workbench.files.action.saveModelAs", |workbench, args, _, cx| {
            workbench.run_on_model(&args, cx, |workbench, scheme, path, cx| workbench.save_as(scheme, path, SaveOptions { force: true, ..SaveOptions::default() }, cx))
        });
        self.commands.register("workbench.files.action.revertModel", |workbench, args, _, cx| {
            let Some((scheme, path)) = args.first().and_then(|uri| uri_parts(uri).ok()).map(|(scheme, path)| (scheme.to_string(), path)) else { return Outcome::done() };
            if let Err(error) = workbench.revert_text_file(&scheme, &path, cx) {
                workbench.notify_error(error);
            }
            Outcome::done()
        });
    }

    fn run_on_model(&mut self, args: &[Value], cx: &mut Context<Self>, run: impl FnOnce(&mut Self, String, PathBuf, &mut Context<Self>) -> oneshot::Receiver<bool>) -> Outcome {
        let Some((scheme, path)) = args.first().and_then(|uri| uri_parts(uri).ok()).map(|(scheme, path)| (scheme.to_string(), path)) else { return Outcome::done() };
        if self.editors.model(&scheme, &path).is_none() {
            return Outcome::done();
        }
        let saved = run(self, scheme, path, cx);
        when_saved(vec![saved], |_| Value::Null, cx)
    }

    /// `editorService.openEditor({ resource: undefined, options: { pinned: true }, languageId })`: a new untitled model.
    pub(super) fn open_untitled(&mut self, language: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let document = self.untitled_document(language);
        self.leave_locked_group("untitled", &document.path);
        self.editors.open(document, false);
        window.focus(&self.editor_focus, cx);
        self.editors_changed(cx);
    }

    /// multiEditorTabsControl.ts: a double click on the tabs container itself, which the tabs and the editor actions
    /// stop, opens an untitled editor pinned at the end of `group`, the group given explicitly, so also a locked one.
    pub(super) fn double_click_tabs_container(&mut self, group: u32, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.click_count != 2 {
            return;
        }
        cx.stop_propagation();
        self.activate_group(group);
        let document = self.untitled_document(None);
        self.editors.open(document, false);
        let index = self.editors.active_index().expect("the untitled editor just opened");
        self.editors.move_editor(index, self.editors.editors.len() - 1);
        window.focus(&self.editor_focus, cx);
        self.editors_changed(cx);
    }

    /// An empty untitled model with the first free `Untitled-N` name.
    fn untitled_document(&self, language: Option<String>) -> TextDocument {
        let path = (1..).map(|n| PathBuf::from(format!("Untitled-{n}"))).find(|path| self.editors.model("untitled", path).is_none()).expect("a free name");
        let language = self.untitled_language(language);
        TextDocument::untitled(&path, "", language.as_deref(), &self.languages, &self.settings.lock().unwrap())
    }

    /// untitledTextEditorService.ts `massageOptions` for a model without an associated file: `language`, else
    /// `files.defaultLanguage` (`${activeEditorLanguage}` the active editor's language); unknown ids are plain text.
    pub(super) fn untitled_language(&self, language: Option<String>) -> Option<String> {
        let configured = || self.settings.lock().unwrap().get_value(Some("files.defaultLanguage"), &Overrides::default()).and_then(|value| value.as_str().map(str::to_string));
        let language = language.or_else(configured).filter(|language| !language.is_empty());
        let language = match language.as_deref() {
            Some("${activeEditorLanguage}") => self.editors.active().map(|editor| editor.document().language_id.clone()),
            _ => language,
        };
        language.filter(|id| self.languages.is_registered(id))
    }

    /// Record the stat of the version the editor sees, separately from
    /// subsequent reads by the extension host or the conflict editor.
    pub(super) fn read_layout_text(&mut self, path: &Path) -> Result<String, String> {
        let mut settings = self.settings.lock().unwrap();
        let file = settings.layout_file(&path.to_string_lossy()).ok_or_else(|| crate::nls::localize_key(Some("vs/workbench/contrib/namedLayouts/browser/layoutSettingsFileSystemProvider#layoutSettingsNotFound"), "The layout does not exist.").into_owned())?;
        self.text_files.stats.insert((LAYOUT_SETTINGS_SCHEME.into(), path.to_path_buf()), file.stat());
        Ok(file.content.clone())
    }

    /// A model of a disk provider's resource (`on_disk`), its stat kept for the save conflict check.
    pub(super) fn read_document(&mut self, scheme: &str, path: &Path) -> std::io::Result<TextDocument> {
        let bytes = self.read_bytes(scheme, path)?;
        Ok(TextDocument::from_bytes(scheme, path, &bytes, None, &self.languages, &self.settings.lock().unwrap()))
    }

    /// The file's bytes, with its stat kept for the save conflict check: a file resolved without a tab needs it too.
    pub(super) fn read_bytes(&mut self, scheme: &str, path: &Path) -> std::io::Result<Vec<u8>> {
        files::unc::check_unc_access(path)?;
        // Before the read: a write in between then fails the next save instead of being overwritten.
        let stat = stat(path);
        let bytes = std::fs::read(path)?;
        if let Some(stat) = stat {
            self.text_files.stats.insert((scheme.to_string(), path.to_path_buf()), stat);
        }
        Ok(bytes)
    }

    /// A file editor's model as `TextFileEditor.setInput` resolves it: a file over `workbench.editorLargeFileConfirmation`
    /// (unless `unlimited`, Open Anyway), one that seems binary (unless `as_text`) or one that does not read is an
    /// empty model with its `OpenError`, which the editor placeholder shows.
    pub(super) fn read_file_editor_document(&mut self, scheme: &str, path: &Path, unlimited: bool, as_text: bool) -> TextDocument {
        let settings = self.settings.clone();
        let settings = settings.lock().unwrap();
        let empty = |error| TextDocument { open_error: Some(error), ..TextDocument::from_text(scheme, path, "", "utf8".into(), None, &self.languages, &settings) };
        let overrides = Overrides { resource: Some(path), ..Overrides::default() };
        let limit_mb = settings.get_value(Some("workbench.editorLargeFileConfirmation"), &overrides).and_then(|value| value.as_f64()).unwrap_or(1024.);
        if files::unc::check_unc_access(path).is_err() {
            return empty(OpenError::Failed);
        }
        if let Ok(metadata) = std::fs::metadata(path)
            && !unlimited
            && metadata.len() as f64 > limit_mb * 1024. * 1024.
        {
            return empty(OpenError::TooLarge(metadata.len()));
        }
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return empty(OpenError::NotFound),
            Err(_) => return empty(OpenError::Failed),
        };
        if !as_text && encoding::detect(&bytes).seems_binary {
            return empty(OpenError::Binary(bytes.len() as u64));
        }
        if let Some(stat) = stat(path) {
            self.text_files.stats.insert((scheme.to_string(), path.to_path_buf()), stat);
        }
        let document = TextDocument::from_bytes(scheme, path, &bytes, None, &self.languages, &settings);
        match as_text {
            // binaryFileEditor.ts `setPreferredLanguageId(BINARY_TEXT_FILE_MODE)`.
            true => TextDocument::from_text(scheme, path, &encoding::decode(&bytes, &document.encoding), document.encoding, Some(BINARY_TEXT_FILE_MODE), &self.languages, &settings),
            false => document,
        }
    }

    /// `textFileService.save` of a model: an untitled one asks for a path (Save As), a read-only one is not saved, a
    /// clean one is written only with `force`; save participants run first unless skipped. The receiver answers
    /// whether the model was saved.
    pub(super) fn save_model_with(&mut self, scheme: String, path: PathBuf, reason: SaveReason, mut options: SaveOptions, cx: &mut Context<Self>) -> oneshot::Receiver<bool> {
        // preferencesEditorInput.ts `SettingsEditor2Input` and the other preferences editors are not working
        // copies: their placeholder model has no file system provider, so a save (Ctrl+S, force) is a no-op
        // instead of an ENOPRO write to `vscode-settings:/settingseditor` (#850).
        if scheme == PREFERENCES_EDITOR_SCHEME || scheme == super::knox::KNOX_SCHEME {
            let (sender, receiver) = oneshot::channel();
            let _ = sender.send(true);
            return receiver;
        }
        if scheme == SEARCH_EDITOR_SCHEME {
            return self.save_search_editor(path, cx);
        }
        if options.close_guard().is_some_and(|origin| !origin.is_current(self)) {
            return saved_already(false);
        }
        if scheme == "untitled" && options.destination.is_none() {
            return self.save_untitled(path, options, cx);
        }
        if scheme == super::url_actions::TRUSTED_DOMAINS_SCHEME {
            return self.save_trusted_domains(&path, cx);
        }
        if scheme == super::webview_panels::WEBVIEW_PANEL_SCHEME {
            return self.save_custom_document(&path, cx);
        }
        let (sender, receiver) = oneshot::channel();
        let Some(model) = self.editors.model_mut(&scheme, &path) else {
            let _ = sender.send(false);
            return receiver;
        };
        if !options.force && !model.is_dirty() {
            let _ = sender.send(true);
            return receiver;
        }
        // textFileEditorModel.ts `doSave`: the edits so far undo as one step back to the saved text.
        model.push_undo_stop();
        if self.readonly(&scheme, &path).is_some() {
            let _ = sender.send(false);
            return receiver;
        }
        if !options.skip_participants && !options.skip_code_actions
            && let Some(actions) = self.code_actions_on_save(&scheme, &path, reason, options.close_guard().cloned(), cx)
        {
            if on_disk(&scheme) && options.pending.is_none() { options.pending = Some(self.track_file_save(&path)); }
            return self.save_after_code_actions(scheme, path, reason, options, actions, cx);
        }
        if !options.skip_participants {
            if let Some(format) = self.format_on_save(&scheme, &path, reason, options.close_guard().cloned(), cx) {
                if on_disk(&scheme) && options.pending.is_none() { options.pending = Some(self.track_file_save(&path)); }
                return self.save_after_format(scheme, path, reason, options, format, cx);
            }
            self.run_save_participants(&scheme, &path, reason, SavePhase::All, cx);
            if let Some(origin) = options.close_guard() { origin.changed(self); }
        }
        if let Some(destination) = &options.destination {
            return saved_already(self.write_closing_draft(&path, destination, &options, cx));
        }
        let editor = self.editors.model(&scheme, &path).expect("participants keep the model");
        let version = editor.alternative_version_id();
        let bytes = editor.saved_bytes();
        if scheme == "file" && options.elevated {
            let pending = options.pending.clone().unwrap_or_else(|| self.track_file_save(&path));
            let write = cx.background_executor().spawn({
                let path = path.clone();
                async move { write_elevated(&path, &bytes, options.unlock) }
            });
            cx.spawn(async move |workbench, cx| {
                let written = write.await;
                drop(pending);
                let saved = workbench.update(cx, |workbench, cx| {
                    if let Some(stat) = written.is_ok().then(|| stat(&path)).flatten() {
                        workbench.text_files.stats.insert((scheme.clone(), path.clone()), stat);
                    }
                    let saved = workbench.finish_save(&scheme, &path, version, written, cx);
                    workbench.save_signal(saved, reason);
                    saved
                });
                let _ = sender.send(saved.unwrap_or(false));
            })
            .detach();
            return receiver;
        }
        if on_disk(&scheme) || scheme == LAYOUT_SETTINGS_SCHEME {
            let language_id = editor.document().language_id.clone();
            let written = self.write_text_file(&scheme, &path, &language_id, &bytes, &options);
            let saved = self.finish_save(&scheme, &path, version, written, cx);
            if saved && scheme == LAYOUT_SETTINGS_SCHEME {
                let before = self.model_creation_options();
                let change = self.settings.lock().unwrap().reload_layout_settings();
                if !change.is_empty() {
                    self.configuration_changed(&change, before, cx);
                }
            }
            self.save_signal(saved, reason);
            let _ = sender.send(saved);
            return receiver;
        }
        let write = self.host.run_files(FileJob::Write(resource(&editor.document().uri()), bytes));
        cx.spawn(async move |workbench, cx| {
            let written = match write.await {
                Ok(result) => result.map(drop).map_err(|error| SaveError::Other(error.to_string())),
                Err(_) => Err(SaveError::Other("Canceled".to_string())),
            };
            let saved = workbench.update(cx, |workbench, cx| {
                let saved = workbench.finish_save(&scheme, &path, version, written, cx);
                workbench.save_signal(saved, reason);
                saved
            });
            let _ = sender.send(saved.unwrap_or(false));
        })
        .detach();
        receiver
    }

    /// fileService.ts `validateWriteFile` with the model's last stat as `mtime` and `etag`, then the write: a file
    /// changed on disk since (newer, and of another size) fails with `FILE_MODIFIED_SINCE` unless
    /// `files.saveConflictResolution` is `overwriteFileOnDisk`.
    fn write_text_file(&mut self, scheme: &str, path: &Path, language_id: &str, bytes: &[u8], options: &SaveOptions) -> Result<(), SaveError> {
        let overrides = Overrides { resource: Some(path), override_identifier: Some(language_id) };
        let resolution = self.settings.lock().unwrap().get_value(Some("files.saveConflictResolution"), &overrides);
        let prevent_conflicts = resolution != Some(json!("overwriteFileOnDisk"));
        let current = if scheme == LAYOUT_SETTINGS_SCHEME {
            self.settings.lock().unwrap().layout_file(&path.to_string_lossy()).map(|file| file.stat())
        } else {
            stat(path)
        };
        if let (true, false, Some(&(mtime, size)), Some((disk_mtime, disk_size))) = (prevent_conflicts, options.ignore_modified_since, self.text_files.stats.get(&(scheme.to_string(), path.to_path_buf())), current)
            && mtime < disk_mtime
            && size != disk_size
        {
            return Err(SaveError::ModifiedSince);
        }
        if scheme == LAYOUT_SETTINGS_SCHEME {
            let mut settings = self.settings.lock().unwrap();
            let resource = path.to_string_lossy();
            settings.write_layout_file(&resource, &String::from_utf8_lossy(bytes)).map_err(SaveError::Other)?;
            if let Some(file) = settings.layout_file(&resource) {
                self.text_files.stats.insert((scheme.to_string(), path.to_path_buf()), file.stat());
            }
            return Ok(());
        }
        files::unc::check_unc_access(path).map_err(|error| SaveError::Other(files::unc::provider_message(&error)))?;
        if options.unlock {
            // diskFileSystemProvider.ts `open` with `unlock`: the owner's write bit, errors logged only.
            if let Err(error) = unlock(path) {
                eprintln!("unlocking {}: {error}", path.display());
            }
        }
        let user_data = scheme == files::user_data::SCHEME
            && FileUserDataProvider::new(self.settings.lock().unwrap().user_home()).enforce_atomic_write_file(&resource(&crate::editor::uri_value(scheme, path)));
        let written = match user_data {
            true => config::service::write_user_data_file(path, bytes),
            false => std::fs::write(path, bytes),
        };
        written.map_err(|error| write_error(path, error, options.unlock))?;
        if let Some(stat) = stat(path) {
            self.text_files.stats.insert((scheme.to_string(), path.to_path_buf()), stat);
        }
        Ok(())
    }

    /// The model is clean up to the version that was written, and the host hears it was saved; a failed save shows
    /// the save error message.
    pub(super) fn finish_save(&mut self, scheme: &str, path: &Path, version: u32, written: Result<(), SaveError>, cx: &mut Context<Self>) -> bool {
        let uri = uri_string(scheme, path);
        if let Err(error) = written {
            self.show_save_error(scheme, path, error);
            cx.notify();
            return false;
        }
        self.close_save_error(&uri, cx);
        self.text_files.orphaned.remove(path);
        // An editor closed while its model was written has nothing left to mark.
        let Some(model) = self.editors.model_mut(scheme, path) else { return true };
        let was_dirty = model.is_dirty();
        model.mark_saved_at(version);
        let became_clean = was_dirty && !model.is_dirty();
        let model = self.editors.model(scheme, path).expect("found above");
        self.host.send_saved(&self.editors, model, became_clean);
        self.knox_document_saved(scheme, path);
        // storedFileWorkingCopy.ts saves only a dirty model, and only those saves reach the history tracker.
        if on_disk(scheme) && was_dirty {
            self.add_local_history_entry(scheme, path, cx);
        }
        cx.notify();
        true
    }

    /// textFileSaveErrorHandler.ts `onSaveError`: one message per model, with the actions that resolve it.
    fn show_save_error(&mut self, scheme: &str, path: &Path, error: SaveError) {
        let uri = uri_string(scheme, path);
        let uri_value = match self.editors.model(scheme, path) {
            Some(model) => model.document().uri(),
            None => json!({ "$mid": 1, "scheme": scheme, "authority": "", "path": path, "query": "", "fragment": "" }),
        };
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
        let action = |id: &str, label: String| Action { id: id.into(), label, run: Run::Command(id.into(), vec![uri_value.clone()]) };
        let mut notification = match error {
            // A save from the opened conflict editor shows its help again (`activeConflictResolutionResource`).
            SaveError::ModifiedSince if self.active_conflict_resolution_path().is_some_and(|conflict| conflict == path) => {
                return self.show_conflict_editor_help(&uri, true);
            }
            SaveError::ModifiedSince => {
                let message = crate::nls::localize_args("vs/workbench/contrib/files/browser/editors/textFileSaveErrorHandler#staleSaveError", "Failed to save '{0}': The content of the file is newer. Please compare your version with the file contents or overwrite the content of the file with your changes.", &[&name]);
                let mut notification = Notification::new(Severity::Error, message);
                notification.primary = vec![action("workbench.files.action.resolveConflict", crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/editors/textFileSaveErrorHandler#compareChanges"), "Compare").into_owned()), action("workbench.files.action.saveIgnoreModifiedSince", crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/editors/textFileSaveErrorHandler#overwrite"), "Overwrite").into_owned())];
                let configure = Run::Command("workbench.action.openSettings".into(), vec![json!("files.saveConflictResolution")]);
                notification.secondary = vec![Action { id: "workbench.files.action.configureSaveConflict".into(), label: crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/editors/textFileSaveErrorHandler#configure"), "Configure").into_owned(), run: configure }];
                notification
            }
            error => {
                let elevated = |label: String, unlock: bool| Action {
                    id: "workbench.files.action.saveModelElevated".into(),
                    label,
                    run: Run::Command("workbench.files.action.saveModelElevated".into(), vec![uri_value.clone(), json!(unlock)]),
                };
                let (message, first) = match error {
                    SaveError::WriteLocked { tried_unlock: true } => {
                        (crate::nls::localize_args("vs/workbench/contrib/files/browser/editors/textFileSaveErrorHandler#readonlySaveErrorSudo", "Failed to save '{0}': File is read-only. Select 'Overwrite as Sudo' to retry as superuser.", &[&name]), elevated(crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/editors/textFileSaveErrorHandler#overwriteElevatedSudo"), "Overwrite as Sudo...").into_owned(), true))
                    }
                    SaveError::WriteLocked { tried_unlock: false } => {
                        (crate::nls::localize_args("vs/workbench/contrib/files/browser/editors/textFileSaveErrorHandler#readonlySaveError", "Failed to save '{0}': File is read-only. Select 'Overwrite' to attempt to make it writeable.", &[&name]), action("workbench.files.action.unlock", crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/editors/textFileSaveErrorHandler#overwrite"), "Overwrite").into_owned()))
                    }
                    SaveError::PermissionDenied => {
                        (crate::nls::localize_args("vs/workbench/contrib/files/browser/editors/textFileSaveErrorHandler#permissionDeniedSaveErrorSudo", "Failed to save '{0}': Insufficient permissions. Select 'Retry as Sudo' to retry as superuser.", &[&name]), elevated(crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/editors/textFileSaveErrorHandler#saveElevatedSudo"), "Retry as Sudo...").into_owned(), false))
                    }
                    SaveError::Other(message) => (crate::nls::localize_args("vs/workbench/contrib/files/browser/editors/textFileSaveErrorHandler#genericSaveError", "Failed to save '{0}': {1}", &[&name, &message]), action("workbench.files.action.saveModel", crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/editors/textFileSaveErrorHandler#retry"), "Retry").into_owned())),
                    SaveError::ModifiedSince => unreachable!("matched above"),
                };
                let mut notification = Notification::new(Severity::Error, message);
                notification.primary = vec![first, action("workbench.files.action.saveModelAs", crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileConstants#saveAs"), "Save As...").into_owned()), action("workbench.files.action.revertModel", crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/editors/textFileSaveErrorHandler#revert"), "Revert").into_owned())];
                notification
            }
        };
        // `id: hash(model.resource)`: a new error replaces the model's last message (#121539).
        notification.id = Some(uri.clone());
        if let Some(key) = self.notify(notification) {
            self.text_files.save_errors.insert(uri, key);
        }
    }

    /// `onFileSavedOrReverted`: the model's save error message closes.
    fn close_save_error(&mut self, uri: &str, cx: &mut Context<Self>) {
        let Some(key) = self.text_files.save_errors.remove(uri) else { return };
        self.in_window(cx, move |workbench, window, cx| workbench.close_notification(key, window, cx));
    }

    /// Runs `run` with the workbench's window, for work a caller without one must do there.
    pub(super) fn in_window(&self, cx: &mut Context<Self>, run: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static) {
        cx.spawn(async move |_, cx| {
            let window = cx.update(|cx| cx.windows().into_iter().find_map(|window| window.downcast::<Workbench>()));
            if let Some(window) = window {
                let _ = window.update(cx, |workbench, window, cx| run(workbench, window, cx));
            }
        })
        .detach();
    }

    /// `textFileService.save` of an untitled model: to its associated file, else to the path picked in the save dialog.
    fn save_untitled(&mut self, path: PathBuf, options: SaveOptions, cx: &mut Context<Self>) -> oneshot::Receiver<bool> {
        let associated_file = self.editors.model("untitled", &path).expect("saving an open model").text_model().associated_file;
        match associated_file {
            true => self.save_as_to("untitled".into(), path.clone(), path, options, cx),
            false => self.save_as("untitled".into(), path, options, cx),
        }
    }

    /// `saveAs` without a target: the save dialog at `suggestSavePath`, then the save to the picked path.
    pub(super) fn save_as(&mut self, scheme: String, path: PathBuf, options: SaveOptions, cx: &mut Context<Self>) -> oneshot::Receiver<bool> {
        if scheme == super::webview_panels::WEBVIEW_PANEL_SCHEME {
            return self.save_custom_document_as(&path, cx);
        }
        let (sender, receiver) = oneshot::channel();
        let suggested = self.suggest_save_path(&scheme, &path);
        let picked = self.pick_file_to_save(suggested, cx);
        cx.spawn(async move |workbench, cx| {
            let Ok(Some(target)) = picked.await else {
                let _ = sender.send(false);
                return;
            };
            let saved = workbench.update(cx, |workbench, cx| workbench.save_as_to(scheme, path, target, options, cx));
            let saved = match saved {
                Ok(saved) => saved.await.unwrap_or(false),
                Err(_) => false,
            };
            let _ = sender.send(saved);
        })
        .detach();
        receiver
    }

    /// `saveAs(source, target)`: a read-only target asks to save anyway, an untitled model's associated file that
    /// exists asks to be replaced (#67946); the source's own file saves in place.
    fn save_as_to(&mut self, scheme: String, path: PathBuf, target: PathBuf, options: SaveOptions, cx: &mut Context<Self>) -> oneshot::Receiver<bool> {
        if on_disk(&scheme) && path == target {
            return self.save_model_with(scheme, path, SaveReason::Explicit, SaveOptions { force: true, ..options }, cx);
        }
        let close_to = if options.close.is_some() {
            let Some(destination) = self.close_destination(&target) else {
                self.close_destination_unavailable(&target);
                return saved_already(false);
            };
            Some(Rc::new(destination))
        } else {
            None
        };
        let readonly = self.readonly("file", &target).is_some();
        let associated = scheme == "untitled" && self.editors.model(&scheme, &path).is_some_and(|model| model.text_model().associated_file);
        let replace = associated && target == path && close_to.as_ref().map_or_else(|| target.exists(), |destination| destination.stat.is_some());
        let name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let folder = target.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned();
        let (sender, receiver) = oneshot::channel();
        let skip_dialogs = self.skip_dialogs;
        let this = cx.entity().downgrade();
        self.in_window(cx, move |_, window, cx| {
            let readonly_message = (readonly && !skip_dialogs).then(|| (crate::nls::localize_args("vs/workbench/services/textfile/browser/textFileService#confirmMakeWriteable", "'{0}' is marked as read-only. Do you want to save anyway?", &[&name]), crate::nls::localize_key(Some("vs/workbench/services/textfile/browser/textFileService#confirmMakeWriteableDetail"), "Paths can be configured as read-only via settings.").into_owned(), crate::nls::localize_key(Some("vs/workbench/services/textfile/browser/textFileService#makeWriteableButtonLabel"), "&&Save Anyway")));
            let replace_message = (replace && !skip_dialogs).then(|| {
                let detail = crate::nls::localize_args("vs/workbench/services/textfile/browser/textFileService#overwriteIrreversible", "A file or folder with the name '{0}' already exists in the folder '{1}'. Replacing it will overwrite its current contents.", &[&name, &folder]);
                (crate::nls::localize_args("vs/workbench/services/textfile/browser/textFileService#confirmOverwrite", "'{0}' already exists. Do you want to replace it?", &[&name]), detail, crate::nls::localize_key(Some("vs/workbench/services/textfile/browser/textFileService#replaceButtonLabel"), "&&Replace"))
            });
            window
                .spawn(cx, async move |cx| {
                    // textFileService.ts `saveAs`: `confirmMakeWriteable` is answered before `confirmOverwrite` asks.
                    for (message, detail, primary) in [readonly_message, replace_message].into_iter().flatten() {
                        let answer = cx.update(|window, cx| crate::dialog::show_message_box(window, crate::dialog::InTests::Confirm, PromptLevel::Warning, &message, Some(&detail), &[&primary, &crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel")], None, cx));
                        let confirmed = match answer {
                            Ok(answer) => matches!(answer.await, Ok((0, _))),
                            Err(_) => false,
                        };
                        if !confirmed {
                            let _ = sender.send(false);
                            return;
                        }
                    }
                    let saved = this.update(cx, |workbench, cx| {
                        if let Some(destination) = &close_to
                            && workbench.close_destination(&target).as_ref() != Some(destination.as_ref())
                        {
                            workbench.close_destination_unavailable(&target);
                            return saved_already(false);
                        }
                        if options.close_guard().is_some_and(|origin| !origin.is_current(workbench)) {
                            return saved_already(false);
                        }
                        if readonly {
                            workbench.readonly_overrides.insert(("file".into(), target.clone()), false);
                        }
                        if close_to.is_some() {
                            return workbench.save_model_with(scheme, path, SaveReason::Explicit, SaveOptions { destination: close_to, ..options }, cx);
                        }
                        saved_already(workbench.do_save_as(&scheme, &path, target, options, cx))
                    });
                    let saved = match saved {
                        Ok(saved) => saved.await.unwrap_or(false),
                        Err(_) => false,
                    };
                    let _ = sender.send(saved);
                })
                .detach();
        });
        receiver
    }

    pub(super) fn reserve_draft_close(&mut self, origin: &Rc<CloseOrigin>) -> bool {
        self.text_files.closing_drafts.retain(|save| save.strong_count() > 0);
        if self.text_files.closing_drafts.iter().filter_map(Weak::upgrade).any(|save| save.path == origin.path && save.is_current(self)) {
            self.notify_error("This draft is already being saved.");
            return false;
        }
        self.text_files.closing_drafts.push(Rc::downgrade(origin));
        true
    }

    pub(super) fn track_file_save(&mut self, path: &Path) -> Rc<PathBuf> {
        self.text_files.pending_files.retain(|save| save.strong_count() > 0);
        let save = Rc::new(path.to_path_buf());
        self.text_files.pending_files.push(Rc::downgrade(&save));
        save
    }

    fn close_destination(&self, path: &Path) -> Option<CloseDestination> {
        files::unc::check_unc_access(path).ok()?;
        let real = OnceCell::new();
        let target_identity = OnceCell::new();
        let uri = crate::uri::Uri::file(&path.to_string_lossy());
        let same_uri = |other: &Path| other == path || uri.is_equal_biased_ignore_path_case(&crate::uri::Uri::file(&other.to_string_lossy()));
        let same_disk = |other: &Path| real.get_or_init(|| save_disk_path(path)).as_ref().is_some_and(|path| {
            if unc_save_path(other) && !unc_save_path(path) { return false }
            let Some(other) = save_disk_path(other) else { return false };
            other == *path || target_identity.get_or_init(|| hard_link_id(path)).as_ref()
                .is_some_and(|id| hard_link_id(&other).as_ref() == Some(id))
        });
        let mut compared = HashSet::new();
        let occupied = self.editors.all_editors().any(|editor| {
            let doc = editor.document();
            on_disk(&doc.scheme) && (same_uri(&doc.path)
                || (editor.is_dirty() || doc.scheme != "file") && compared.insert(Rc::as_ptr(&editor.model)) && same_disk(&doc.path))
        });
        let saving = self.text_files.pending_files.iter().filter_map(Weak::upgrade).any(|other| same_uri(&other) || same_disk(&other));
        if occupied || saving {
            return None;
        }
        Some(CloseDestination { path: path.to_owned(), actual: real.into_inner().unwrap_or_else(|| save_disk_path(path)), stat: stat(path) })
    }

    /// Write the prepared draft without putting its text in a live destination model.
    fn write_closing_draft(&mut self, path: &Path, destination: &CloseDestination, options: &SaveOptions, cx: &mut Context<Self>) -> bool {
        if options.close_guard().is_none_or(|origin| !origin.is_current(self)) {
            return false;
        }
        let Some(editor) = self.editors.model("untitled", path) else { return false };
        let (bytes, language) = (editor.saved_bytes(), editor.document().language_id.clone());
        let target = &destination.path;
        if self.readonly("file", target).is_some() || self.close_destination(target).as_ref() != Some(destination) {
            self.close_destination_unavailable(target);
            return false;
        }
        let saved = match self.write_text_file("file", target, &language, &bytes, options) {
            Ok(()) => self.finish_save("file", target, 0, Ok(()), cx),
            Err(error) => {
                let reason = match error {
                    SaveError::Other(text) => text,
                    SaveError::ModifiedSince => "The destination changed on disk.".to_string(),
                    _ => "The destination is not writable.".to_string(),
                };
                self.notify_error(format!("Could not save '{}'. {reason}", target.display()));
                false
            }
        };
        self.save_signal(saved, SaveReason::Explicit);
        saved
    }

    fn close_destination_unavailable(&mut self, path: &Path) {
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
        self.notify_error(format!("Cannot safely save '{name}' while closing. The destination is open, read-only, or has changed. Try Save As or choose a different destination."));
    }

    /// `doSaveAsTextFile` and `editorService.saveAs`: the target's model takes the source's text, encoding, more
    /// specific language, indentation and EOL and is saved; then the source reverts and the target's editor
    /// takes the source editor's place with its cursors and scroll.
    pub(super) fn do_save_as(&mut self, scheme: &str, path: &Path, target: PathBuf, options: SaveOptions, cx: &mut Context<Self>) -> bool {
        let Some(source) = self.editors.model(scheme, path) else { return false };
        let text = source.document().lines.join(source.document().eol);
        let (encoding, language, indentation, eol) = (source.document().encoding.clone(), source.document().language_id.clone(), source.document().indentation, source.document().eol);
        let (selections, scroll) = (source.selections.clone(), source.scroll);
        if self.editors.model("file", &target).is_none() {
            let document = match target.exists() {
                true => self.read_document("file", &target),
                false => Ok(TextDocument::from_text("file", &target, "", encoding.clone(), None, &self.languages, &self.settings.lock().unwrap())),
            };
            match document {
                Ok(document) => drop(self.editors.open_model(document)),
                Err(error) => {
                    self.show_save_error("file", &target, SaveError::Other(error.to_string()));
                    return false;
                }
            }
            self.editors_changed(cx);
        }
        self.update_model("file", &target, &text, false, cx);
        let target_model = self.editors.model_mut("file", &target).expect("opened above");
        target_model.document_mut().encoding = encoding;
        target_model.document_mut().eol = eol;
        target_model.set_indentation(indentation);
        let target_language = target_model.document().language_id.clone();
        if language != PLAINTEXT && target_language == PLAINTEXT {
            self.set_model_language("file", &target, &language, cx);
        }
        let saved = self.save_model_with("file".into(), target.clone(), SaveReason::Explicit, SaveOptions { force: true, ..options }, cx);
        if saved_now(saved) != Some(true) {
            return false;
        }
        let source_index = self.editors.editors.iter().position(|editor| editor.document().is(scheme, path));
        match scheme {
            "untitled" => {
                self.revert_untitled(path, cx);
                self.editors.models.retain(|model| !model.document().is("untitled", path));
            }
            _ => {
                if let Err(error) = self.revert_text_file(scheme, path, cx) {
                    eprintln!("reverting {}: {error}", path.display());
                }
            }
        }
        if let Some(source_index) = source_index {
            self.replace_editor_with_model(source_index, &target);
            let editor = self.editors.active_mut().expect("just shown");
            editor.set_selections(selections);
            editor.scroll = scroll;
        }
        self.editors_changed(cx);
        true
    }

    /// `replaceEditors`: the editor at `index` closes and `target`'s editor shows in its place, the one already open
    /// moved there.
    fn replace_editor_with_model(&mut self, index: usize, target: &Path) {
        let pinned_target = self.editors.editors.iter().position(|editor| editor.document().is("file", target));
        match pinned_target {
            Some(open) => {
                self.editors.activate(open);
                self.editors.pin(open);
                self.editors.close(index);
            }
            None => {
                self.editors.activate(index);
                let model = self.editors.models.iter().position(|model| model.document().is("file", target)).expect("opened by the save");
                self.editors.show_model(model, false);
                self.editors.close(index);
            }
        }
    }

    /// `suggestSavePath`: an untitled model's associated file; else its name, with the language's extension when
    /// it has none of its own (`suggestFilename`), in the dialog's default folder; a file's own path.
    fn suggest_save_path(&self, scheme: &str, path: &Path) -> PathBuf {
        let Some(model) = self.editors.model(scheme, path) else { return path.to_path_buf() };
        if on_disk(scheme) || model.text_model().associated_file {
            return path.to_path_buf();
        }
        let mut name = crate::untitled::name(model, self.untitled_names_from_content());
        if name.contains('/') || name.starts_with('.') && name.chars().all(|char| char == '.') {
            name = model.document().name();
        }
        let language = &model.document().language_id;
        let name = match language != PLAINTEXT {
            true => self.languages.suggest_file_name(language, &name),
            false => name,
        };
        self.default_file_path().join(name)
    }

    /// textFileEditorModel.ts `onDidChangeFilesAssociation`: a file model without a picked language takes the one
    /// its name and first line give now.
    pub(super) fn files_associations_changed(&mut self, cx: &mut Context<Self>) {
        let associations = self.settings.lock().unwrap().get_value(Some("files.associations"), &Overrides::default()).unwrap_or_default();
        let mut changed = Vec::new();
        for model in self.editors.all_editors().filter(|model| on_disk(&model.document().scheme)) {
            let document = &model.document();
            if self.text_files.preferred_languages.contains(&(document.scheme.clone(), document.path.clone())) {
                continue;
            }
            let configured = crate::languages::Languages::configured_language(&associations, &document.path);
            let language = configured.unwrap_or_else(|| self.languages.language_of(&document.path, &document.lines[0]).to_string());
            if language != document.language_id {
                changed.push((document.scheme.clone(), document.path.clone(), language));
            }
        }
        for (scheme, path, language) in changed {
            self.set_model_language(&scheme, &path, &language, cx);
        }
    }

    /// labels.ts: an untitled model named by its content has its resource path as its label's description.
    pub(super) fn untitled_description(&self, editor: &OpenEditor) -> Option<String> {
        if editor.document().scheme != "untitled" || editor.text_model().associated_file {
            return None;
        }
        let path = editor.document().path.to_string_lossy().into_owned();
        (crate::untitled::name(editor, self.untitled_names_from_content()) != path).then_some(path)
    }

    /// `workbench.editor.untitled.labelFormat` is `content`.
    pub(super) fn untitled_names_from_content(&self) -> bool {
        self.settings.lock().unwrap().get_value(Some("workbench.editor.untitled.labelFormat"), &Overrides::default()) != Some(json!("name"))
    }

    /// `textFileService.revert` of a file's model: read again in its encoding (`forceResolveFromFile`) and clean; a
    /// file that is gone leaves the text and only cleans the model.
    pub(super) fn revert_text_file(&mut self, scheme: &str, path: &Path, cx: &mut Context<Self>) -> Result<(), String> {
        if scheme == LAYOUT_SETTINGS_SCHEME && self.editors.model(scheme, path).is_some() {
            let text = self.read_layout_text(path)?;
            self.update_model(scheme, path, &text, true, cx);
            self.close_save_error(&uri_string(scheme, path), cx);
            return Ok(());
        }
        if !on_disk(scheme) {
            if let Some(model) = self.editors.model_mut(scheme, path) {
                model.mark_saved();
            }
            return Ok(());
        }
        let Some(model) = self.editors.model(scheme, path) else { return Ok(()) };
        let (was_dirty, encoding) = (model.is_dirty(), model.document().encoding.clone());
        let sent = match files::unc::check_unc_access(path).and_then(|()| std::fs::read(path)) {
            Ok(bytes) => {
                let sent = self.update_model(scheme, path, &encoding::decode(&bytes, &encoding), true, cx);
                if let Some(stat) = stat(path) {
                    self.text_files.stats.insert((scheme.to_string(), path.to_path_buf()), stat);
                }
                sent
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(crate::nls::localize_args("vs/platform/files/common/fileService#err.read", "Unable to read file '{0}' ({1})", &[&path.to_string_lossy(), &error.to_string()])),
        };
        let model = self.editors.model_mut(scheme, path).expect("found above");
        model.mark_saved();
        if was_dirty && !sent {
            let model = self.editors.model(scheme, path).expect("found above");
            self.host.send_dirty_state(&self.editors, model, false);
        }
        self.close_save_error(&uri_string(scheme, path), cx);
        cx.notify();
        Ok(())
    }

    /// untitledTextEditorModel.ts `revert`: the text is emptied and the model disposed, also for the extension host;
    /// the caller closes its editor.
    pub(super) fn revert_untitled(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.update_model("untitled", path, "", false, cx);
        let model = self.editors.model_mut("untitled", path).expect("still open");
        let dirty = model.is_dirty();
        model.text_model_mut().associated_file = false;
        model.text_model_mut().host_reference = None;
        if dirty {
            let model = self.editors.model("untitled", path).expect("found above");
            self.host.send_dirty_state(&self.editors, model, false);
        }
    }

    /// `modelService.updateModel`: between undo stops, the model takes the text's EOL and one edit over the lines
    /// that differ (`_computeEdits`); the same text changes nothing. With `clean` the model is clean after it, before
    /// the host hears the change (textFileEditorModel.ts `ignoreDirtyOnModelContentChange`). Answers whether the
    /// host heard a change.
    pub(super) fn update_model(&mut self, scheme: &str, path: &Path, text: &str, clean: bool, cx: &mut Context<Self>) -> bool {
        let model = self.editors.model_mut(scheme, path).expect("the caller found the model");
        let is_preview = model.preview;
        let (lines, eol) = crate::editor::split_lines(text);
        let new_eol = eol.unwrap_or(model.document().eol);
        let edit = compute_edits(&model.document().lines, &lines, new_eol);
        let differs = edit.is_some() || new_eol != model.document().eol;
        if differs {
            model.push_undo_stop();
        }
        let eol_change = eol.and_then(|eol| model.push_eol(if eol == "\r\n" { 1 } else { 0 }));
        let change = edit.and_then(|edit| model.execute_edits(vec![(edit.start, edit.end, edit.text, true)], None, EditReason::Unknown("updateModel")));
        if differs {
            model.push_undo_stop();
        }
        if clean {
            model.mark_saved();
            model.preview = is_preview;
        }
        let Some(change) = change.or(eol_change) else { return false };
        self.model_content_changed(Some(change), crate::workbench::model_events::Cursor::model_change(), cx);
        true
    }

    /// The text file part of `editors_changed`: the host's untitled tab names, the watched folders and visible files
    /// outside them, and the stats of models that are gone.
    pub(super) fn text_files_editors_changed(&mut self) {
        self.host.untitled_names_from_content = self.untitled_names_from_content();
        let models: HashSet<(String, PathBuf)> = self.editors.all_editors().map(|model| (model.document().scheme.clone(), model.document().path.clone())).collect();
        self.text_files.stats.retain(|key, _| models.contains(key));
        self.text_files.orphaned.retain(|path| models.iter().any(|(scheme, open)| on_disk(scheme) && open == path));
        self.text_files.preferred_languages.retain(|key| models.contains(key));
        self.text_files.provider_reload_generations.retain(|key, _| models.contains(key));
        self.watch_visible_file();
        let shown = self.editors.active().map(|editor| editor.model_id);
        if shown != std::mem::replace(&mut self.text_files.shown_model, shown) {
            self.warn_large_file();
        }
    }

    /// `WorkspaceWatcher.watchWorkspace`: the folders recursively, minus `files.watcherExclude`; the changes reach
    /// `files_changed`. Called again when the folders or the settings change, it keeps the watches
    /// whose path and excludes stay: a large folder takes seconds to watch again, and its changes are missed until then.
    pub fn start_file_watcher(&mut self, cx: &mut Context<Self>) {
        let folders = self.folder.as_ref().map(|tree| tree.workspace.folders.as_slice()).unwrap_or_default();
        let requests = crate::extension_host_start::workspace_watches(folders, &self.settings.lock().unwrap());
        // A folder that leaves waits for the queue, and the others behind it: without end in a mount that does not
        // answer. They get a new watcher.
        let leaves = self.text_files.watched_folders.keys().any(|request| !requests.contains(request));
        let is_held_back = leaves && self.text_files.watcher.as_ref().is_some_and(Watcher::is_busy);
        if self.text_files.watcher.is_none() || is_held_back {
            // Without one the next change tries again: the folders that leave are still in `watched_folders`.
            let Some(watcher) = self.new_file_watcher(cx) else { return };
            self.text_files.watcher = Some(watcher);
            self.text_files.watched_folders.clear();
            self.text_files.watched_files.clear();
        }
        let watcher = self.text_files.watcher.as_mut().expect("made above");
        // On the watcher's queue: a recursive watch walks every folder below its root before it returns, seconds in a
        // large tree and forever in a mount that does not answer (rscode#848, rscode#1079). Ended ones first, so the
        // old and the new watches of a tree do not count against inotify's limit together (rscode#1641).
        let ended = self.text_files.watched_folders.extract_if(|request, _| !requests.contains(request)).map(|(_, id)| id).collect();
        watcher.queue_unwatch_all(ended);
        for request in requests {
            if !self.text_files.watched_folders.contains_key(&request) {
                self.text_files.next_watch += 1;
                watcher.queue_watch(self.text_files.next_watch, request.0.clone(), true, request.1.clone());
                self.text_files.watched_folders.insert(request, self.text_files.next_watch);
            }
        }
        self.watch_visible_file();
    }

    fn new_file_watcher(&self, cx: &mut Context<Self>) -> Option<Watcher> {
        let (sender, mut receiver) = mpsc::unbounded::<Vec<Change>>();
        let file_changes = self.file_changes.clone();
        let watcher = Watcher::new(move |changes| {
            file_changes.publish(&changes);
            drop(sender.unbounded_send(changes));
        })
        .inspect_err(|error| eprintln!("[File Watcher] {error}"))
        .ok()?;
        watcher.on_error(self.watch_errors.clone());
        self.file_changes.set_workspace_watcher(&watcher);
        cx.spawn(async move |workbench, cx| {
            while let Some(changes) = receiver.next().await {
                if workbench.update(cx, |workbench, cx| workbench.files_changed(changes, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        Some(watcher)
    }

    /// editorService.ts `handleVisibleEditorsChange`: the visible file outside the folders is watched alone. A file is
    /// inside a folder by URI, so a folder of another scheme, which no disk watcher covers, holds none.
    fn watch_visible_file(&mut self) {
        if self.text_files.watcher.is_none() {
            return;
        }
        let inside = |path: &Path| self.workspace().is_some_and(|workspace| workspace.folders.iter().filter_map(|folder| folder.local_path()).any(|folder| path.starts_with(folder)));
        // A search editor's resource is its backing file (`SearchEditorInput.resource`).
        let visible = self.editors.active().and_then(|editor| match editor.document().scheme.as_str() {
            super::search_editor_view::SEARCH_EDITOR_SCHEME => self.search_editors.get(&editor.document().path).and_then(|search_editor| search_editor.backing_file.clone()),
            scheme if on_disk(scheme) => Some(editor.document().path.clone()),
            _ => None,
        });
        let visible = visible.filter(|path| !inside(path));
        let text_files = &mut self.text_files;
        let watcher = text_files.watcher.as_mut().expect("started above");
        text_files.watched_files.retain(|path, id| {
            let keep = Some(path) == visible.as_ref();
            if !keep {
                watcher.queue_unwatch(*id);
            }
            keep
        });
        if let Some(path) = visible.filter(|path| !text_files.watched_files.contains_key(path)) {
            // Queued behind the folders' watches, which hold the watcher until their walk ends.
            text_files.next_watch += 1;
            watcher.queue_watch(text_files.next_watch, path.clone(), false, Vec::new());
            text_files.watched_files.insert(path, text_files.next_watch);
        }
    }

    /// `onDidFilesChange`: a clean model whose file was updated or added reads it again; a deleted file orphans
    /// its model once it is still gone 100 ms later (#13665), or closes its clean editors with
    /// `workbench.editor.closeOnFileDelete`; a file added back ends the orphan state.
    pub(super) fn files_changed(&mut self, changes: Vec<Change>, cx: &mut Context<Self>) {
        self.search_editor_files_changed(&changes, cx);
        // explorerService.ts `onDidChangeFiles`: the tree reads the disk as it draws, so a file added to or deleted
        // from a folder it shows draws it again; so does a shown folder deleted or added itself, a workspace folder
        // above all, whose parent the tree does not show and whose deleted children `coalesce` drops.
        if let Some(tree) = self.folder.as_ref() {
            // A `.gitignore` edit or a folder's change lists the rows again for `key_context` too.
            tree.invalidate_rows();
            let shown = |folder: &Path| tree.is_expanded(folder) || tree.workspace.folders.iter().any(|root| root.fs_path() == folder);
            if changes.iter().any(|change| change.kind != ChangeType::Updated && (shown(&change.path) || change.path.parent().is_some_and(shown))) {
                cx.notify();
            }
        }
        // FileUserDataProvider.handleFileChanges: a disk change reaches the `vscode-userdata` model of the path too.
        // Read once: a branch switch changes thousands of files, few of them open.
        let open: HashSet<PathBuf> = self.editors.all_editors().map(|model| model.document().path.clone()).collect();
        let resources = changes.into_iter().filter(|change| open.contains(&change.path)).flat_map(|change| ["file", files::user_data::SCHEME].map(|scheme| (scheme, change.clone())));
        for (scheme, change) in resources {
            let Some(model) = self.editors.model(scheme, &change.path) else { continue };
            // editorPlaceholder.ts: a missing file's placeholder reopens once the file is there; other placeholders keep no model.
            let open_error = model.document().open_error.clone();
            if let Some(error) = open_error {
                if error == OpenError::NotFound && matches!(change.kind, ChangeType::Added | ChangeType::Updated) {
                    self.reopen_file_editor(scheme, &change.path, false, false, cx);
                }
                continue;
            }
            let dirty = model.is_dirty();
            match change.kind {
                ChangeType::Updated | ChangeType::Added => {
                    if self.text_files.orphaned.remove(&change.path) {
                        cx.notify();
                    }
                    if !dirty {
                        self.reload_model(scheme, &change.path, cx);
                    }
                    if self.editors.model(super::save_conflict::CONFLICT_RESOLUTION_SCHEME, &change.path).is_some() {
                        let _ = self.read_conflict_resolution_model(scheme, &change.path, cx);
                    }
                }
                ChangeType::Deleted if !self.text_files.orphaned.contains(&change.path) => {
                    let path = change.path;
                    cx.spawn(async move |workbench, cx| {
                        cx.background_executor().timer(Duration::from_millis(100)).await;
                        if !path.exists() {
                            let _ = workbench.update(cx, |workbench, cx| workbench.file_deleted(scheme, path, cx));
                        }
                    })
                    .detach();
                }
                ChangeType::Deleted => {}
            }
        }
    }

    fn file_deleted(&mut self, scheme: &str, path: PathBuf, cx: &mut Context<Self>) {
        self.file_deleted_from_history(&path);
        let Some(model) = self.editors.model(scheme, &path) else { return };
        let close = !model.is_dirty() && self.settings.lock().unwrap().get_value(Some("workbench.editor.closeOnFileDelete"), &Overrides::default()) == Some(json!(true));
        if close {
            let mut indices: Vec<usize> = (0..self.editors.editors.len()).filter(|index| self.editors.editors[*index].document().is(scheme, &path)).collect();
            indices.reverse();
            for index in indices {
                self.editors.close(index);
            }
            self.editors_changed(cx);
            return;
        }
        self.text_files.orphaned.insert(path);
        cx.notify();
    }

    /// `resolveFromFile` after a change on disk: a file with the stat the model last saw is not read again
    /// (`FILE_NOT_MODIFIED_SINCE`), else its text replaces the model's as `updateModel` does and the model is clean.
    fn reload_model(&mut self, scheme: &str, path: &Path, cx: &mut Context<Self>) {
        let Some(disk) = stat(path) else { return };
        let key = (scheme.to_string(), path.to_path_buf());
        if self.text_files.stats.get(&key) == Some(&disk) {
            return;
        }
        let Ok(bytes) = std::fs::read(path) else { return };
        let encoding = self.editors.model(scheme, path).expect("the caller found the model").document().encoding.clone();
        self.update_model(scheme, path, &encoding::decode(&bytes, &encoding), true, cx);
        self.text_files.stats.insert(key, disk);
        cx.notify();
    }

    /// `FileService.onDidFilesChange` for a non-disk scheme (for example `git:`): reloads a clean open model
    /// through its extension host provider (`resolveTextContent`) and applies the update via `update_model`.
    pub(crate) fn reload_provider_model(&mut self, uri: &Value, cx: &mut Context<Self>) {
        let Ok((scheme, path)) = super::host_requests::uri_parts(uri) else { return };
        if on_disk(scheme) || scheme == "untitled" {
            return;
        }
        let Some(model) = self.editors.model(scheme, &path) else { return };
        if model.is_dirty() {
            return;
        }
        let key = (scheme.to_owned(), path);
        self.text_files.next_provider_reload = self.text_files.next_provider_reload.wrapping_add(1);
        let generation = self.text_files.next_provider_reload;
        self.text_files.provider_reload_generations.insert(key.clone(), generation);
        let read = self.host.call("workbench", "resolveTextContent", vec![uri.clone()]);
        cx.spawn(async move |workbench, cx| {
            let Ok(Ok(content)) = read.await else { return };
            let _ = workbench.update(cx, |workbench, cx| {
                if workbench.text_files.provider_reload_generations.get(&key) != Some(&generation) {
                    return;
                }
                let Some(model) = workbench.editors.model(&key.0, &key.1) else { return };
                if model.is_dirty() {
                    return;
                }
                let text = match content {
                    Value::String(text) => text,
                    Value::Array(_) => {
                        let Ok(bytes) = serde_json::from_value::<Vec<u8>>(content) else { return };
                        encoding::decode(&bytes, &model.document().encoding)
                    }
                    _ => return,
                };
                workbench.update_model(&key.0, &key.1, &text, true, cx);
                cx.notify();
            });
        })
        .detach();
    }
}

/// diskFileSystemProvider.ts `toFileSystemProviderWriteError`: no permission on a file without the owner's write
/// bit is `FILE_WRITE_LOCKED`.
fn write_error(path: &Path, error: std::io::Error, tried_unlock: bool) -> SaveError {
    if error.kind() != std::io::ErrorKind::PermissionDenied {
        return SaveError::Other(error.to_string());
    }
    match std::fs::metadata(path) {
        Ok(metadata) if files::disk::write_locked(&metadata) => SaveError::WriteLocked { tried_unlock },
        _ => SaveError::PermissionDenied,
    }
}

#[cfg(unix)]
fn unlock(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(path)?.permissions();
    if permissions.mode() & 0o200 == 0 {
        permissions.set_mode(permissions.mode() | 0o200);
        std::fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

/// pfs.ts `unlock` on Windows: libuv's chmod clears the read-only attribute.
#[cfg(windows)]
fn unlock(path: &Path) -> std::io::Result<()> {
    let mut permissions = std::fs::metadata(path)?.permissions();
    if permissions.readonly() {
        #[expect(clippy::permissions_set_readonly_false, reason = "only the read-only attribute, as libuv's chmod")]
        permissions.set_readonly(false);
        std::fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

/// nativeHostMainService.ts `writeElevated`: the bytes go to a temporary file the superuser copies over the
/// target (with `unlock`, after giving the owner write permission), behind the system's administrator prompt;
/// sudo-prompt's macOS applet is the same prompt as AppleScript's `with administrator privileges`.
fn write_elevated(path: &Path, bytes: &[u8], unlock: bool) -> Result<(), SaveError> {
    let source = std::env::temp_dir().join(format!("code-elevated-{}-{}", std::process::id(), SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| since.as_nanos())));
    std::fs::write(&source, bytes).map_err(|error| SaveError::Other(error.to_string()))?;
    let command = match unlock {
        true => r#"do shell script "chmod u+w " & quoted form of item 2 of argv & "; cat " & quoted form of item 1 of argv & " > " & quoted form of item 2 of argv with administrator privileges"#,
        false => r#"do shell script "cat " & quoted form of item 1 of argv & " > " & quoted form of item 2 of argv with administrator privileges"#,
    };
    let output = std::process::Command::new("/usr/bin/osascript").args(["-e", "on run argv", "-e", command, "-e", "end run"]).arg(&source).arg(path).output();
    let _ = std::fs::remove_file(&source);
    let output = output.map_err(|error| SaveError::Other(error.to_string()))?;
    match output.status.success() {
        true => Ok(()),
        false => Err(SaveError::Other(String::from_utf8_lossy(&output.stderr).trim().to_string())),
    }
}

pub(super) fn stat(path: &Path) -> Option<Stat> {
    files::unc::check_unc_access(path).ok()?;
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// The answer of a save that finished without waiting, as a file save does.
fn unc_save_path(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
}

fn save_disk_path(path: &Path) -> Option<PathBuf> {
    files::unc::check_unc_access(path).ok()?;
    path.canonicalize().ok().or_else(|| Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?)))
}

// Hard links keep distinct canonical paths. On Unix metadata also works for write-only files.
#[cfg(unix)]
fn hard_link_id(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(path).ok()?;
    (metadata.nlink() > 1).then(|| (metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn hard_link_id(path: &Path) -> Option<same_file::Handle> {
    if unc_save_path(path) {
        files::unc::check_unc_access(path).ok()?;
    }
    same_file::Handle::from_path(path).ok()
}

pub(super) fn saved_now(mut saved: oneshot::Receiver<bool>) -> Option<bool> {
    saved.try_recv().ok().flatten()
}

impl Workbench {
    /// The text file editor's `EditorMemento` from workspace storage.
    pub(super) fn restore_editor_view_states(&mut self) {
        let stored = self.workspace_storage.lock().unwrap().get(view_state::STORAGE_KEY).map(str::to_owned);
        self.editors.view_states = stored.map(|raw| ViewStates::from_memento(&raw)).unwrap_or_default();
        self.load_notebook_view_states();
        self.load_playground_view_states();
    }

    /// `saveState` on shutdown: the open file editors' view states, then the memento.
    pub(super) fn store_editor_view_states(&mut self) {
        let editors = std::mem::take(&mut self.editors.editors);
        for editor in &editors {
            self.editors.save_view_state(editor);
        }
        self.editors.editors = editors;
        let memento = self.editors.view_states.to_memento();
        self.workspace_storage.lock().unwrap().set(view_state::STORAGE_KEY, memento);
        self.store_notebook_view_states();
        self.store_playground_view_states();
    }
}
