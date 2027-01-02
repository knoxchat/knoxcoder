// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The checkpoints of a window (`knox_checkpoints`): what the engine hears of the window, the answers to the pages, and what
//! is shown in the text. The commands are in [`crate::commands`].

mod blame;
mod documents;
mod host;
mod inline_diff;
mod pages;
#[cfg(test)]
mod tests;

pub(crate) use documents::Against;
pub use documents::SCHEME;

use crate::editor::{ShowDocument, WindowEvent};
use crate::{Editor, Window};
use anyhow::Result;
use blame::Blame;
use host::EditorHost;
pub(crate) use host::Learning;
use inline_diff::InlineDiff;
use knox_brain::recipes::store::{BLOB_PINS, pinned_blobs, pinned_blobs_at};
use knox_checkpoints::engine::filter;
use knox_checkpoints::events::{Event, Subscription};
use knox_checkpoints::folder::Folder;
use knox_checkpoints::manager::CheckpointManager;
use knox_checkpoints::model::{ChangeType, Checkpoint};
use knox_types::protocol::events::UiEvent;
use knox_util::log::Logger;
use knox_util::messenger::Messenger;
use knox_util::uri;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use tokio::sync::{mpsc, watch};

const LOG: Logger = Logger("Checkpoints");
const SETTINGS: &str = "knox.checkpoints";

/// What the task of the checkpoints hears, in this order.
enum News {
    Window(WindowEvent),
    Settings,
    ActiveFile(String),
}

pub struct Checkpoints {
    pub manager: Arc<CheckpointManager>,
    host: Arc<EditorHost>,
    editor: Arc<dyn Editor>,
    pub(crate) blame: Blame,
    pub(crate) inline_diff: InlineDiff,
    /// Whether the stores are open.
    open: watch::Sender<bool>,
    _events: Subscription,
}

/// The button that calls a question off.
pub fn cancel_label() -> String {
    knox_checkpoints::TEXTS.t("checkpoint.cancel")
}

/// The path of a file on the disk that a URI names.
fn file_path(uri: &str) -> Option<PathBuf> {
    uri.starts_with("file:").then(|| uri::to_path(uri))
}

impl Checkpoints {
    /// `storage` is Knox's folder below `globalStorage`. Nothing is read before [`Window::open_checkpoints`].
    pub(crate) fn new(editor: Arc<dyn Editor>, messenger: Arc<Messenger>, storage: PathBuf, learning: Option<Learning>) -> Self {
        let brain = learning.as_ref().map(|learning| learning.memory.brain().clone());
        let host = Arc::new(EditorHost::new(editor.clone(), messenger.clone(), storage, learning));
        let manager = CheckpointManager::new(host.clone());
        if let Some(brain) = brain {
            // Before a store is opened, which deletes what nobody needs. Recipes keep their blobs also while memory is switched off.
            let pinned = move || if brain.is_open() { pinned_blobs(&*brain.db()?) } else { pinned_blobs_at(brain.path()) };
            manager.shared.pins.register_blobs(BLOB_PINS, Arc::new(pinned));
        }
        crate::org::keep_landings(&manager);
        let events = manager.shared.events.subscribe(move |event| match event {
            Event::HistoryChanged | Event::ActiveFolder(_) => messenger.send(UiEvent::CheckpointsChanged),
            Event::ChatSession(session) => messenger.send(UiEvent::ActiveSessionChanged { session_id: session.clone() }),
            // The manager says that the history changed as well.
            Event::Created { .. } | Event::File { .. } | Event::ToolHistory => {}
        });
        let (blame, inline_diff) = (Blame::default(), InlineDiff::default());
        Self { manager, host, editor, blame, inline_diff, open: watch::Sender::new(false), _events: events }
    }

    /// Waits until the stores are open.
    async fn opened(&self) {
        // The sender lives as long as `self`.
        drop(self.open.subscribe().wait_for(|open| *open).await);
    }

    /// The checkpoints of the active folder, the newest first.
    pub(crate) fn history(&self) -> Vec<Checkpoint> {
        let mut history = self.manager.active().map(|folder| folder.engine.history()).unwrap_or_default();
        history.sort_by_key(|checkpoint| std::cmp::Reverse(checkpoint.created));
        history
    }

    /// The folder of a file and the file's path in it; `None` for a file elsewhere.
    pub(crate) fn locate(&self, path: &Path) -> Option<(Arc<Folder>, String)> {
        let path = path.to_string_lossy();
        // The manager takes a file outside for one of the active folder.
        self.manager.locate(&path).filter(|(_, relative)| !relative.is_empty() && !filter::is_outside(relative))
    }

    /// The engine trusts the watcher only while that one sees every folder; without it each checkpoint walks the workspace.
    /// Saying it again makes the next checkpoint walk too, for what the watcher may have missed.
    fn watch(&self) {
        let folders = self.manager.folders();
        let watched = !folders.is_empty() && folders.iter().all(|folder| self.editor.is_watched(Path::new(&folder.engine.root)));
        self.manager.set_watched(watched);
    }

    async fn read_folders(&self) {
        if let Err(error) = self.host.refresh().await {
            LOG.warn(format!("Cannot read the folders of the window: {error:#}"));
        }
    }

    async fn files_changed(&self, files: Vec<(PathBuf, ChangeType)>) {
        let manager = self.manager.clone();
        let tell = move || files.iter().for_each(|(path, change)| manager.file_changed(&path.to_string_lossy(), *change));
        if let Err(error) = tokio::task::spawn_blocking(tell).await {
            LOG.error(format!("Cannot take over changed files: {error}"));
        }
    }
}

impl Window {
    /// Opens the stores of the folders. The app calls it once, when the window is there.
    pub async fn open_checkpoints(self: &Arc<Self>) {
        let checkpoints = &self.checkpoints;
        checkpoints.read_folders().await;
        checkpoints.manager.open().await;
        checkpoints.watch();
        checkpoints.open.send_replace(true);
        self.inline_diff_setting_changed().await;
    }

    /// Follows the window, answers the pages and gives the texts of [`SCHEME`], as long as the window is open.
    pub(crate) fn serve_checkpoints(self: &Arc<Self>) {
        pages::serve(self);
        let (news, mut heard) = mpsc::unbounded_channel();
        // The window is closed when nobody hears it any more.
        let tell = news.clone();
        self.editor.on_window_event(Arc::new(move |event| drop(tell.send(News::Window(event.clone())))));
        let tell = news.clone();
        self.editor.on_did_change_setting(SETTINGS, Arc::new(move || drop(tell.send(News::Settings))));
        self.editor.on_did_change_active_file(Arc::new(move |uri| drop(news.send(News::ActiveFile(uri)))));
        let window = Arc::downgrade(self);
        crate::runtime().spawn(async move {
            while let Some(news) = heard.recv().await {
                let Some(window) = window.upgrade() else { return };
                window.checkpoints_heard(news).await;
            }
        });
        let window: Weak<Window> = Arc::downgrade(self);
        let text = move |uri: String| {
            let window = window.upgrade();
            Box::pin(async move {
                Ok(match window {
                    Some(window) => window.checkpoints.text(&uri).await?,
                    None => String::new(),
                })
            }) as _
        };
        self.editor.add_text_provider(SCHEME, Arc::new(text));
    }

    /// Opens a file of the disk.
    pub(crate) async fn show_file(&self, path: &Path) -> Result<()> {
        self.editor.show_document(ShowDocument { uri: uri::editor_uri(path), ..ShowDocument::default() }).await
    }

    async fn checkpoints_heard(self: &Arc<Self>, news: News) {
        let checkpoints = &self.checkpoints;
        match news {
            News::Window(WindowEvent::Folders) => {
                checkpoints.read_folders().await;
                checkpoints.manager.folders_changed().await;
                checkpoints.watch();
            }
            News::Window(WindowEvent::Files(files)) if files.is_empty() => checkpoints.watch(),
            News::Window(WindowEvent::Files(files)) => checkpoints.files_changed(files).await,
            News::Window(WindowEvent::Saved(uri)) => {
                // The watcher tells of it later, and a checkpoint may be made before.
                if let Some(path) = file_path(&uri) {
                    checkpoints.files_changed(vec![(path, ChangeType::Modified)]).await;
                }
                self.follow_blame(&uri).await;
            }
            News::Window(WindowEvent::Edited(uri)) => self.inline_diff_later(uri),
            News::Window(WindowEvent::Closed(_) | WindowEvent::Debugger) => {}
            News::ActiveFile(uri) => {
                self.follow_blame(&uri).await;
                self.refresh_inline_diff(&uri).await;
            }
            News::Settings => {
                checkpoints.manager.settings_changed().await;
                self.blame_setting_changed().await;
                self.inline_diff_setting_changed().await;
            }
        }
    }
}
