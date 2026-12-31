//! snippetsService.ts and the snippet completion support of suggest.ts: the snippet files of the extensions, the
//! user's snippets folder and the workspace folders' `.vscode`, read again when they change on disk, and their
//! snippets offered next to the providers' items.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use files::watcher::{Change, Watcher};
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::Context;
use serde_json::{Value, json};

use super::Workbench;
use crate::commands::Outcome;
use crate::editor::{OpenEditor, Position};
use crate::snippets::{MARK_SNIPPET_AS_USED, Snippet, SnippetFile, SnippetGetOptions, SnippetSource, add_extension_snippet_files, filter_and_sort_snippets, folder_snippet_file, resolve_snippet_completion, snippet_completions};

/// The handle the in-process snippet completion support answers to.
pub(super) const SNIPPET_PROVIDER: u64 = u64::MAX - 2;
const IGNORED_KEY: &str = "snippets.ignoredSnippets";
const USAGE_KEY: &str = "snippets.usageTimestamps";

/// The snippet files by path, with the modification time they were read at, and what they were read from.
#[derive(Default)]
pub(super) struct SnippetFiles {
    files: Vec<(PathBuf, Option<SystemTime>, SnippetFile)>,
    /// The sources of the last read; `None` until the first one and after a change in a watched snippet folder.
    read: Option<SnippetSources>,
    /// `watch` of `_initFolderSnippets`: with a watcher the folders are read again only when they change.
    watcher: Option<Watcher>,
    watched: HashMap<PathBuf, u64>,
    next_watch: u64,
    watch_failed: Arc<AtomicBool>,
    retry_after: Option<Instant>,
}

/// What the snippet files are read from, worked out without the disk: the extensions' files with their default
/// scopes, and the user's and the workspace folders' snippet folders.
#[derive(PartialEq)]
struct SnippetSources {
    extension_files: Vec<(PathBuf, Option<Vec<String>>)>,
    folders: Vec<(PathBuf, SnippetSource)>,
}

// The reads of the snippet folders on this thread, which a test counts per request.
#[cfg(test)]
thread_local! {
    pub(crate) static SNIPPET_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A snippets file to read: where, its source, its default scopes and its extension's label and folder.
struct FileSource {
    location: PathBuf,
    source: SnippetSource,
    default_scopes: Option<Vec<String>>,
    extension: Option<(String, PathBuf)>,
    /// `badVariableUse`, logged for an extension's file with bogus variables when developing extensions.
    bogus_warning: Option<String>,
}

impl Workbench {
    pub(super) fn register_snippet_completions(&mut self) {
        self.commands.register(MARK_SNIPPET_AS_USED, |workbench, args, _, _| {
            if let Some(id) = args.first().and_then(Value::as_str) {
                workbench.update_snippet_usage(id);
            }
            Outcome::done()
        });
    }

    /// `SnippetUsageTimestamps.updateUsageTimestamp`: the snippet moves to the end with the current time; the last
    /// 100 are kept.
    pub(super) fn update_snippet_usage(&mut self, id: &str) {
        let mut storage = self.profile_storage.lock().unwrap();
        let mut usages: Vec<(String, i64)> = storage.get(USAGE_KEY).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        usages.retain(|(other, _)| other != id);
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64);
        usages.push((id.to_string(), now));
        let start = usages.len().saturating_sub(100);
        storage.set(USAGE_KEY, json!(usages[start..]).to_string());
    }

    /// `SnippetsService.getSnippets`: the snippets of `language` (every language's with `None`) for the file at
    /// `path`, filtered and sorted as `_filterAndSortSnippets`.
    pub(super) fn get_snippets(&mut self, language: Option<&str>, path: Option<&str>, options: SnippetGetOptions) -> Vec<Snippet> {
        self.refresh_snippet_files();
        self.read_snippets(language, path, options)
    }

    /// `get_snippets` over the files as last read.
    pub(super) fn read_snippets(&self, language: Option<&str>, path: Option<&str>, options: SnippetGetOptions) -> Vec<Snippet> {
        let mut bucket: Vec<&Snippet> = Vec::new();
        for (_, _, file) in &self.snippet_files.files {
            match language {
                Some(language) if self.languages.is_registered(language) => file.select(language, &mut bucket),
                Some(_) => {}
                None => bucket.extend(&file.data),
            }
        }
        let storage = self.profile_storage.lock().unwrap();
        let ignored: HashSet<String> = storage.get(IGNORED_KEY).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        let usages: Vec<(String, i64)> = storage.get(USAGE_KEY).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        drop(storage);
        let usages: HashMap<String, i64> = usages.into_iter().collect();
        filter_and_sort_snippets(bucket, path, options, &ignored, &usages).into_iter().cloned().collect()
    }

    /// The snippet files `getSnippetFiles` answers.
    pub(super) fn snippet_files(&mut self) -> &[(PathBuf, Option<SystemTime>, SnippetFile)] {
        self.refresh_snippet_files();
        &self.snippet_files.files
    }

    /// `isEnabled`: not in `snippets.ignoredSnippets`.
    pub(super) fn snippet_enabled(&self, snippet: &Snippet) -> bool {
        let ignored: HashSet<String> = self.profile_storage.lock().unwrap().get(IGNORED_KEY).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        !ignored.contains(&snippet.snippet_identifier)
    }

    /// `updateEnablement`: the identifier leaves or joins `snippets.ignoredSnippets`.
    pub(super) fn set_snippet_enabled(&mut self, snippet: &Snippet, enabled: bool) {
        let mut storage = self.profile_storage.lock().unwrap();
        let mut ignored: Vec<String> = storage.get(IGNORED_KEY).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        ignored.retain(|id| *id != snippet.snippet_identifier);
        if !enabled {
            ignored.push(snippet.snippet_identifier.clone());
        }
        storage.set(IGNORED_KEY, json!(ignored).to_string());
    }

    /// The files `_initExtensionSnippets` tracks, and the collector's errors with their extension's id.
    fn extension_snippet_sources(&self) -> (Vec<FileSource>, Vec<(String, String)>) {
        let mut sources = Vec::new();
        let mut errors = Vec::new();
        for extension in &self.extensions {
            let contributions = extension.description["contributes"]["snippets"].as_array().map(Vec::as_slice).unwrap_or_default();
            if contributions.is_empty() {
                continue;
            }
            let description = &extension.description;
            let label = description["displayName"].as_str().filter(|name| !name.is_empty()).or(description["name"].as_str()).unwrap_or_default().to_string();
            let name = description["name"].as_str().unwrap_or_default();
            let mut locations = Vec::new();
            for error in add_extension_snippet_files(&mut locations, name, &extension.location, contributions, |language| self.languages.is_registered(language)) {
                errors.push((extension.id.clone(), error));
            }
            let bogus_warning = self.extension_development.then(|| format!("[{}]: One or more snippets from the extension '{name}' very likely confuse snippet-variables and snippet-placeholders (see https://code.visualstudio.com/docs/editor/userdefinedsnippets#_snippet-syntax for more details)", extension.id));
            sources.extend(locations.into_iter().map(|file| FileSource { location: file.location, source: SnippetSource::Extension, default_scopes: file.default_scopes, extension: Some((label.clone(), extension.location.clone())), bogus_warning: bogus_warning.clone() }));
        }
        (sources, errors)
    }

    /// The folders `_initUserSnippets` and `_initWorkspaceSnippets` read: the profile's `snippets` and each workspace
    /// folder's `.vscode`.
    fn snippet_folders(&self) -> Vec<(PathBuf, SnippetSource)> {
        let mut folders = vec![(self.settings.lock().unwrap().user_home().join("snippets"), SnippetSource::User)];
        folders.extend(self.search_folders().into_iter().map(|folder| (folder.join(".vscode"), SnippetSource::Workspace)));
        folders
    }

    /// The snippet files. With the watcher (`start_snippets_watcher`) they are read again only when the extensions,
    /// the profile or the workspace folders change, or the watcher reports a change in a snippet folder, as upstream's
    /// `_initFolderSnippets` and `SnippetFile.load` do, so a request touches no disk. Without a working watch every call lists the
    /// folders and reads the files whose modification time changed.
    pub(super) fn refresh_snippet_files(&mut self) {
        let (extension_sources, errors) = self.extension_snippet_sources();
        let folders = self.snippet_folders();
        let sources = SnippetSources { extension_files: extension_sources.iter().map(|source| (source.location.clone(), source.default_scopes.clone())).collect(), folders };
        if self.snippet_files.watcher.is_some() && self.snippet_files.read.as_ref() == Some(&sources) && !self.snippet_files.watch_failed.load(Ordering::Relaxed) {
            return;
        }
        #[cfg(test)]
        SNIPPET_READS.with(|reads| reads.set(reads.get() + 1));
        for (id, error) in errors {
            eprintln!("[{id}]: {error}");
            crate::perf::extension_point_message(&id, crate::notifications::Severity::Error, error);
        }
        // Watched before the read, so a change during it reads the folders again.
        self.sync_snippet_watches(&sources.folders);
        let mut file_sources = extension_sources;
        for (folder, source) in &sources.folders {
            file_sources.extend(folder_sources(folder, *source));
        }
        let mut files = Vec::new();
        for source in file_sources {
            let modified = std::fs::metadata(&source.location).and_then(|metadata| metadata.modified()).ok();
            let known = self.snippet_files.files.iter().position(|(path, time, file)| *path == source.location && *time == modified && file.default_scopes == source.default_scopes);
            if let Some(index) = known {
                files.push(self.snippet_files.files.swap_remove(index));
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&source.location) else { continue };
            let extension = source.extension.as_ref().map(|(label, root)| (label.as_str(), root.as_path()));
            let file = SnippetFile::parse(source.source, &source.location, source.default_scopes, extension, &text);
            if let Some(warning) = &source.bogus_warning
                && file.data.iter().any(Snippet::is_bogus)
            {
                eprintln!("{warning}");
            }
            files.push((source.location, modified, file));
        }
        self.snippet_files.files = files;
        self.snippet_files.read = Some(sources);
    }

    /// `_initFolderSnippets`'s `watch`: a change in the user's or a workspace folder's snippet folder reads the files
    /// again at once, off the requests. Apart from `Workbench::new`: the watcher's thread wakes the window from
    /// outside the test scheduler.
    pub fn start_snippets_watcher(&mut self, cx: &mut Context<Self>) {
        let (sender, mut receiver) = mpsc::unbounded::<Vec<Change>>();
        let watcher = match Watcher::new(move |changes| drop(sender.unbounded_send(changes))) {
            Ok(watcher) => watcher,
            Err(error) => return eprintln!("[Snippets] {error}"),
        };
        self.install_snippet_watcher(watcher);
        cx.spawn(async move |workbench, cx| {
            while let Some(changes) = receiver.next().await {
                if workbench.update(cx, |workbench, _| workbench.snippet_folders_changed(&changes)).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn install_snippet_watcher(&mut self, watcher: Watcher) {
        // Watcher::watch can return Ok for a suspended watch. An existing folder that hit
        // ENOSPC stays suspended until it disappears and returns, so retry it ourselves.
        let failed = self.snippet_files.watch_failed.clone();
        let report = self.watch_errors.clone();
        watcher.on_error(Arc::new(move |error| {
            failed.store(true, Ordering::Relaxed);
            report(error);
        }));
        self.snippet_files.watcher = Some(watcher);
        self.snippet_files.watched.clear();
        self.snippet_files.read = None;
    }

    /// `start_snippets_watcher` without its events, which come from outside the test scheduler: the test reports them.
    #[cfg(test)]
    pub(super) fn watch_snippet_folders_without_events(&mut self) {
        self.install_snippet_watcher(Watcher::new(|_| {}).unwrap());
    }

    #[cfg(test)]
    pub(super) fn report_snippet_watch_limit(&self, folder: &Path) {
        use files::watcher::{WatchError, WatchErrorKind};
        let report = self.snippet_files.watcher.as_ref().unwrap().error_handler().unwrap();
        report(&WatchError::new(WatchErrorKind::MaxFilesWatch).add_path(folder.into()));
    }

    /// Watches each snippet folder, or the folder above it while it is missing, so its creation is seen.
    fn sync_snippet_watches(&mut self, folders: &[(PathBuf, SnippetSource)]) {
        let state = &mut self.snippet_files;
        let Some(watcher) = state.watcher.as_mut() else { return };
        if state.retry_after.is_some_and(|deadline| Instant::now() < deadline) {
            return;
        }
        // Backend errors need not name a path. Rebuild the watches before trusting the cache again.
        if state.watch_failed.swap(false, Ordering::Relaxed) {
            for (_, id) in state.watched.drain() {
                watcher.unwatch(id);
            }
        }
        let mut targets: BTreeSet<PathBuf> = folders.iter().map(|(folder, _)| if folder.exists() { folder.clone() } else { folder.parent().unwrap_or(folder).to_path_buf() }).collect();
        state.watched.retain(|folder, id| {
            let keep = targets.remove(folder);
            if !keep {
                watcher.unwatch(*id);
            }
            keep
        });
        for folder in targets {
            state.next_watch += 1;
            if let Err(error) = watcher.watch(state.next_watch, &folder, false, &[]) {
                state.watch_failed.store(true, Ordering::Relaxed);
                eprintln!("[Snippets] {}: {error}", folder.display());
            }
            state.watched.insert(folder, state.next_watch);
        }
        // Avoid retrying registration and reporting the same error on every keystroke.
        state.retry_after = state.watch_failed.load(Ordering::Relaxed).then(|| Instant::now() + Duration::from_secs(5));
    }

    /// `onDidFilesChange` of `_initFolderSnippets`: a snippet folder, or a file directly in it, changed; the files are
    /// read again.
    pub(super) fn snippet_folders_changed(&mut self, changes: &[Change]) {
        let Some(read) = &self.snippet_files.read else { return };
        let in_folder = |path: &Path| read.folders.iter().any(|(folder, _)| path == folder || path.parent() == Some(folder.as_path()));
        if changes.iter().any(|change| in_folder(&change.path)) {
            self.snippet_files.read = None;
            self.refresh_snippet_files();
        }
    }

    /// `SnippetCompletionProvider.provideCompletionItems` in the model at `head`, each item resolved right away (its
    /// documentation is the code block `resolve` adds).
    pub(super) fn snippet_suggestions(&mut self, scheme: &str, path: &Path, head: Position, trigger_character: Option<&str>) -> Value {
        self.refresh_snippet_files();
        let editor = self.editors.model(scheme, path).expect("the caller's model");
        let language = snippet_language(editor, head.line, head.column, &self.languages);
        let storage = self.profile_storage.lock().unwrap();
        let ignored: HashSet<String> = storage.get(IGNORED_KEY).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        let usages: Vec<(String, i64)> = storage.get(USAGE_KEY).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        drop(storage);
        let usages: HashMap<String, i64> = usages.into_iter().collect();
        let mut bucket: Vec<&Snippet> = Vec::new();
        if self.languages.is_registered(&language) {
            for (_, _, file) in &self.snippet_files.files {
                file.select(&language, &mut bucket);
            }
        }
        let path = (editor.document().scheme == "file").then(|| editor.document().path.to_string_lossy().into_owned());
        let snippets = filter_and_sort_snippets(bucket, path.as_deref(), SnippetGetOptions::default(), &ignored, &usages);
        let pairs = self.languages.rules(&language).map(|rules| rules.auto_closing_pairs.clone()).unwrap_or_default();
        let mut list = snippet_completions(&editor.document(), &self.languages, head.line, head.column, trigger_character, &pairs, &snippets);
        for item in list["b"].as_array_mut().into_iter().flatten() {
            let index = item["x"].take().as_u64().unwrap_or(0) as usize;
            item["d"] = resolve_snippet_completion(snippets[index])["d"].take();
        }
        list
    }
}

/// `_initFolderSnippets`: the snippet files directly in `folder`.
fn folder_sources(folder: &Path, source: SnippetSource) -> Vec<FileSource> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = entries.filter_map(|entry| entry.ok()).map(|entry| entry.path()).collect();
    paths.sort();
    paths.iter().filter_map(|path| folder_snippet_file(path, source)).map(|file| FileSource { location: file.location, source, default_scopes: file.default_scopes, extension: None, bogus_warning: None }).collect()
}

/// `_getLanguageIdAtPosition`: the embedded language at the cursor when it is a known one, else the model's.
pub(super) fn snippet_language(editor: &OpenEditor, line: usize, column: usize, languages: &crate::languages::Languages) -> String {
    let document = editor.document();
    let text = &document.lines[line];
    let offset = text.char_indices().nth(column).map_or(text.len(), |(offset, _)| offset);
    let embedded = document.tokens.language_at(&document.lines, line, offset.saturating_sub(1));
    match embedded {
        Some(language) if languages.is_registered(&language) => language.to_string(),
        _ => editor.document().language_id.clone(),
    }
}
