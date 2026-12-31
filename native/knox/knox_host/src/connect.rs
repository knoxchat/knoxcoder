// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Connects a window with the core of Knox (`host/extension/VsCodeExtension.ts`): the core gets the settings and the files of the
//! window, and the window answers what only an editor can.

use crate::agent::private_folder;
use crate::agent::shadow::components;
use crate::checkpoints::Learning;
use crate::editor::WindowEvent;
use crate::recipes::WindowRecipes;
use crate::{Editor, Shared, Window, memory, org, runtime};
use anyhow::{Context, Result};
use knox_checkpoints::model::ChangeType;
use knox_checkpoints::store::blobs;
use knox_core::features::{Features, Host};
use knox_core::memory::{MemoryParts, WindowMemory};
use knox_core::org::Department;
use knox_core::{Core, Parts, answer_for_missing_parts};
use knox_llm::Jev;
use knox_llm::model::PromptLogger;
use knox_org::jobs::SeatJobs;
use knox_types::Ide;
use knox_types::protocol::Request;
use knox_types::protocol::core::{ClipboardCacheAdd, FilesChanged, FilesCreated, FilesDeleted};
use knox_types::protocol::events::{UiEvent, UiSink};
use knox_types::protocol::host::{OpenGitChange, SetGuiLanguage, ShowStagedDiff};
use knox_types::protocol::org::OrgUpdate;
use knox_util::i18n::{Language, set_language};
use knox_util::log::Logger;
use knox_util::{paths, uri};
use serde_json::json;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, SystemTime};
use std::{fs, io};
use tempfile::TempDir;
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

#[cfg(test)]
mod tests;

const LOG: Logger = Logger("Window");

/// The output channel for what the models are asked, and what they answer.
pub const PROMPT_CHANNEL: &str = "Knox - LLM Prompt/Completion";
const FALLBACK_MODEL: &str = "knoxchat.fallbackModel";

/// `config.yaml` is outside of the workspace, where the editor watches no files.
const CONFIG_INTERVAL: Duration = Duration::from_secs(1);
/// Settings and files often change in numbers.
const SETTINGS_DELAY: Duration = Duration::from_millis(50);
const GIT_DELAY: Duration = Duration::from_millis(300);
const DEBUGGER_DELAY: Duration = Duration::from_millis(300);

/// The settings that [`Ide::ide_settings`] reads.
const SETTINGS: &[&str] = &[
    "knoxchat.agentProfile",
    "knoxchat.verifyCommand",
    "knoxchat.verifyMode",
    "knoxchat.verifyMaxIterations",
    "knoxchat.jev.enabled",
    "knoxchat.jev.model",
    "knoxchat.memoryBrain.maxBytes",
    "knoxchat.memoryBrain.enabled",
    "knoxchat.memoryBrain.workspaceEnabled",
    "knoxchat.networkMode",
    "knoxchat.networkAllowlist",
    "knoxchat.compatInstructions",
    "knoxchat.deferTools",
    "knoxchat.enableCompositeTools",
    "knoxchat.permissionDefault",
    "knoxchat.org.enabled",
    "knoxchat.org.preset",
    "knoxchat.org.gitHosted",
    "knoxchat.org.recipeReplay",
];

struct WindowHost(Arc<dyn Editor>);

impl Host for WindowHost {
    fn is_trusted(&self) -> bool {
        self.0.is_trusted()
    }

    fn fallback_model(&self) -> Option<String> {
        self.0.setting(FALLBACK_MODEL).as_str().map(Into::into)
    }
}

/// Work that starts once nobody has asked for it for a while.
#[derive(Default)]
pub(crate) struct Later(Mutex<Option<AbortHandle>>);

impl Later {
    pub(crate) fn start(&self, runtime: &Handle, delay: Duration, work: impl Future<Output = ()> + Send + 'static) {
        let waiting = runtime.spawn(async move {
            tokio::time::sleep(delay).await;
            // What has begun is not cut off by the next one.
            tokio::spawn(work);
        });
        if let Some(earlier) = self.0.lock().unwrap_or_else(PoisonError::into_inner).replace(waiting.abort_handle()) {
            earlier.abort();
        }
    }
}

/// The two sides of the staged edits that were shown, as files. They go with the window.
#[derive(Default)]
struct Staged(Mutex<Option<TempDir>>);

impl Staged {
    fn write(&self, name: &str, sides: [Option<String>; 2]) -> io::Result<(PathBuf, PathBuf)> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if all.is_none() {
            *all = Some(private_folder("knox-staged-")?);
        }
        let folder = tempfile::Builder::new().tempdir_in(all.as_ref().map_or(Path::new(""), TempDir::path))?.keep();
        let [before, after] = sides;
        let write = |side: &str, text: Option<String>| {
            let path = folder.join(side).join(name);
            fs::create_dir(folder.join(side))?;
            fs::write(&path, text.unwrap_or_default())?;
            io::Result::Ok(path)
        };
        Ok((write("before", before)?, write("after", after)?))
    }
}

/// The core of a window, and what waits to be told to it.
pub(crate) struct Connection {
    core: Arc<Core>,
    pub(crate) memory: Arc<WindowMemory>,
    pub(crate) recipes: Arc<WindowRecipes>,
    department: Arc<Department>,
    pub(crate) runtime: Handle,
    settings: Later,
    git: Later,
    debugger: Later,
    staged: Staged,
}

impl Connection {
    /// What learns from the checkpoints of the window.
    pub(crate) fn learning(&self) -> Learning {
        Learning { memory: self.memory.clone(), recipes: self.recipes.clone(), intents: self.core.intents.clone() }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.core.close();
    }
}

impl Window {
    /// Opens Knox in a window. There is no config before `config.reload_profiles()`. `ui` takes the events. `prompts` gets what the models are
    /// asked and answer, for [`PROMPT_CHANNEL`].
    pub fn open(shared: Arc<Shared>, editor: Arc<dyn Editor>, ui: Arc<dyn UiSink>, features: Features, prompts: Option<PromptLogger>) -> Arc<Self> {
        Self::open_on(runtime().handle().clone(), shared, editor, ui, features, prompts)
    }

    /// Asks for the lists of models now, so that the first chat does not have to wait for them.
    pub fn fetch_models(&self) {
        let catalogs = self.shared.models.catalogs.clone();
        runtime().spawn(async move { tokio::join!(catalogs.knox.models(), catalogs.openrouter.models()) });
    }

    /// [`Self::open`] on the threads of `runtime`.
    pub fn open_on(
        runtime: Handle,
        shared: Arc<Shared>,
        editor: Arc<dyn Editor>,
        ui: Arc<dyn UiSink>,
        mut features: Features,
        prompts: Option<PromptLogger>,
    ) -> Arc<Self> {
        let seats = SeatJobs::default();
        features.jobs.push(Box::new(seats.clone()));
        let mut models = shared.models.clone();
        models.prompt_log = prompts.map(with_rules);
        let (jev, grammars) = (Jev::new(models.keys.clone()), shared.grammars.clone());
        let host = Arc::new(WindowHost(editor.clone()));
        // The checkpoints are made after the memory, which asks them for the size of a blob.
        let of_window: Arc<OnceLock<Weak<Self>>> = Arc::default();
        let blobs_of = of_window.clone();
        let memory = WindowMemory::new(MemoryParts {
            runtime: runtime.clone(),
            ripgrep: features.ripgrep.clone(),
            catalogs: shared.models.catalogs.clone(),
            blob_size: Box::new(move |hash| blobs_of.get().and_then(Weak::upgrade).map_or(0, |window| window.blob_size(hash))),
            switches: memory::switches(&*editor),
        });
        let recipes = WindowRecipes::new(memory.clone(), editor.clone(), runtime.clone());
        let features = Features { recipes: recipes.clone(), ..memory.join(features) };
        let window = Self::with_config(shared, editor, ui, |ide, messenger| {
            let (ide, messenger, runtime) = (ide.clone(), messenger.clone(), runtime.clone());
            let core = Core::new(Parts { ide, messenger, models, jev, grammars, host, runtime: runtime.clone(), features });
            let department = Department::open(&core, seats, Some(memory.memory.clone()));
            let (settings, git, debugger, staged) = Default::default();
            (core.config.clone(), Some(Connection { core, memory, recipes, department, runtime, settings, git, debugger, staged }))
        });
        drop(of_window.set(Arc::downgrade(&window)));
        window.serve_editor();
        window.follow_editor();
        window.follow_settings();
        window.watch_config(paths::config_yaml(), CONFIG_INTERVAL);
        if let Some(Connection { core, memory, recipes, .. }) = &window.connection {
            window.show_judgments(core.jev.clone());
            memory.serve(core);
            memory::serve(&window, memory);
            recipes.serve(&window);
            org::serve(&window);
            // The last one, because it answers what nobody else does.
            answer_for_missing_parts(core);
        }
        window
    }

    /// `None` for a window without an agent.
    pub fn core(&self) -> Option<&Arc<Core>> {
        self.connection.as_ref().map(|connection| &connection.core)
    }

    /// The window closes: its turns, tools and processes end. Dropping the last reference does the same, but others may hold one.
    pub fn close(&self) {
        if let Some(core) = self.core() {
            core.close();
        }
    }

    /// [`Self::close`], and waits until the work that outlives the window is done: what the last turns taught is stored, a replay is done or
    /// taken back, and the seats of the Department have handed over. The app waits for it, for a few seconds, before it exits.
    pub async fn end(&self) {
        if let Some(core) = self.core() {
            core.end().await;
        }
    }

    fn blob_size(&self, hash: &str) -> u64 {
        let folders = self.checkpoints.manager.folders();
        folders.iter().map(|folder| blobs::size(&folder.engine.store, hash)).find(|size| *size > 0).unwrap_or(0)
    }

    fn serve_editor(self: &Arc<Self>) {
        self.on(|_, request: SetGuiLanguage| async move {
            if let Some(language) = Language::from_code(&request.language) {
                set_language(language);
            }
            Ok(())
        });
        self.on(|window, request: OpenGitChange| async move { window.editor.run_command("git.openChange", vec![components(&request.uri)]).await.map(drop) });
        self.on(|window, request: ShowStagedDiff| async move { window.show_staged_diff(request).await });
    }

    /// A staged edit beside the text that it changes (K-026).
    async fn show_staged_diff(&self, request: ShowStagedDiff) -> Result<()> {
        let connection = self.connection.as_ref().context("The window has no agent")?;
        let name = uri::basename(&request.file_uri);
        let (left, right) = connection.staged.write(&name, [request.before, request.after])?;
        let args = vec![components(&uri::editor_uri(&left)), components(&uri::editor_uri(&right)), json!(format!("{name} (staged)"))];
        self.editor.run_command("_workbench.diff", args).await.map(drop)
    }

    fn follow_settings(self: &Arc<Self>) {
        for key in SETTINGS {
            let window = Arc::downgrade(self);
            let changed = move || {
                if let Some(window) = window.upgrade() {
                    window.settings_changed(key);
                }
            };
            self.editor.on_did_change_setting(key, Arc::new(changed));
        }
    }

    fn settings_changed(self: &Arc<Self>, key: &str) {
        let Some(connection) = self.connection.as_ref() else { return };
        // ORG-170: what shows the Department reads it again when it is turned on, off or changed.
        if key.starts_with("knoxchat.org.") || key == "knoxchat.verifyCommand" {
            self.messenger.send(UiEvent::OrgUpdate(OrgUpdate::default()));
            let department = connection.department.clone();
            connection.runtime.spawn(async move { department.settings_changed().await });
        }
        let window = Arc::downgrade(self);
        connection.settings.start(&connection.runtime, SETTINGS_DELAY, async move {
            let Some(window) = window.upgrade() else { return };
            match window.ide.ide_settings().await {
                Ok(settings) => drop(window.config.set_ide_settings(settings).await),
                Err(error) => LOG.warn(format_args!("The settings were not read: {error:#}")),
            }
        });
    }

    /// Loads the config again when its file changes, whoever writes it.
    fn watch_config(self: &Arc<Self>, path: PathBuf, interval: Duration) {
        let Some(connection) = self.connection.as_ref() else { return };
        let window: Weak<Self> = Arc::downgrade(self);
        connection.runtime.spawn(async move {
            let mut before = state_of(&path).await;
            while window.strong_count() > 0 {
                tokio::time::sleep(interval).await;
                let now = state_of(&path).await;
                if now == before {
                    continue;
                }
                before = now;
                // A file that is gone or empty is about to be written.
                if let Some(window) = window.upgrade().filter(|_| now.is_some_and(|(_, size)| size > 0)) {
                    window.config.reload().await;
                }
            }
        });
    }

    fn follow_editor(self: &Arc<Self>) {
        let window = Arc::downgrade(self);
        self.editor.on_window_event(Arc::new(move |event| {
            let Some(window) = window.upgrade() else { return };
            match event {
                WindowEvent::Folders => window.folders_changed(),
                WindowEvent::Files(files) => window.files_changed(files),
                WindowEvent::Saved(uri) => window.document_saved(uri),
                // Only the marks of the checkpoints follow the text.
                WindowEvent::Edited(_) => {}
                WindowEvent::Debugger => window.threads_changed(),
            }
        }));
    }

    fn document_saved(self: &Arc<Self>, uri: &str) {
        self.tell_core(FilesChanged { uris: vec![uri.into()] });
        let Some(connection) = self.connection.as_ref() else { return };
        let (recipes, uri) = (connection.recipes.clone(), uri.to_owned());
        connection.runtime.spawn(async move {
            if let Err(error) = recipes.saved(&uri).await {
                LOG.warn(format_args!("The edit does not count for the recipes: {error:#}"));
            }
        });
    }

    /// Files of the workspace changed on the disk.
    fn files_changed(self: &Arc<Self>, files: &[(PathBuf, ChangeType)]) {
        let Some(connection) = self.connection.as_ref() else { return };
        let uris = |kind: ChangeType| -> Vec<String> {
            files.iter().filter(|(path, of)| *of == kind && !is_of_git(path)).map(|(path, _)| uri::editor_uri(path)).collect()
        };
        let (created, deleted) = (uris(ChangeType::Created), uris(ChangeType::Deleted));
        if !created.is_empty() {
            self.tell_core(FilesCreated { uris: created });
        }
        if !deleted.is_empty() {
            self.tell_core(FilesDeleted { uris: deleted });
        }
        if files.iter().any(|(path, _)| !is_noise_of_git(path)) {
            let messenger = self.messenger.clone();
            connection.git.start(&connection.runtime, GIT_DELAY, async move { messenger.send(UiEvent::GitStateChanged) });
        }
    }

    fn folders_changed(&self) {
        self.messenger.send(UiEvent::RefreshSubmenuItems { providers: Some(vec!["file".into(), "repo-map".into()]) });
    }

    /// The threads that `@debugger` lists are others now. Stepping through code stops and continues them all the time.
    fn threads_changed(&self) {
        let Some(connection) = self.connection.as_ref() else { return };
        let messenger = self.messenger.clone();
        connection.debugger.start(&connection.runtime, DEBUGGER_DELAY, async move {
            messenger.send(UiEvent::RefreshSubmenuItems { providers: Some(vec!["debugger".into()]) });
        });
    }

    /// The user copied this text in an editor, which `@clipboard` offers.
    pub fn text_copied(&self, text: String) {
        if !text.is_empty() {
            self.tell_core(ClipboardCacheAdd { content: text });
        }
    }

    fn tell_core<R: Request>(&self, request: R) {
        let Some(connection) = self.connection.as_ref() else { return };
        let messenger = self.messenger.clone();
        connection.runtime.spawn(async move {
            if let Err(error) = messenger.request(request).await {
                LOG.warn(format_args!("{}: {error:#}", R::NAME));
            }
        });
    }
}

/// When a file was written last, and its size; `None` when it is not there.
async fn state_of(path: &Path) -> Option<(SystemTime, u64)> {
    let found = tokio::fs::metadata(path).await.ok()?;
    Some((found.modified().ok()?, found.len()))
}

fn is_of_git(path: &Path) -> bool {
    path.components().any(|part| part == Component::Normal(".git".as_ref()))
}

/// Git writes objects and locks also when it only reads the state of the repository.
fn is_noise_of_git(path: &Path) -> bool {
    is_of_git(path)
        && (path.extension().is_some_and(|extension| extension == "lock") || path.components().any(|part| part == Component::Normal("objects".as_ref())))
}

/// Two lines before each entry, as in the output channel of 2.x.
fn with_rules(prompts: PromptLogger) -> PromptLogger {
    let rule = "=".repeat(74);
    Arc::new(move |entry| prompts(&format!("{rule}\n{rule}\n{entry}")))
}
