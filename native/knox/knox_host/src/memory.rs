// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Memory Brain of a window (`host/extension/memoryBrainSettings.ts`, `host/memory`): its switches, what its page keeps, the text that
//! the user types, and the log of the hooks. The brain itself is [`WindowMemory`].

use crate::connect::Later;
use crate::editor::MIN_INSERTED_TEXT;
use crate::recipes::WindowRecipes;
use crate::{Editor, Window};
use anyhow::Result;
use knox_config::hooks::log::{self, Ran};
use knox_core::memory::{Switches, WindowMemory};
use knox_types::Ide;
use knox_types::protocol::host::{GetMemoryViewUiState, SaveMemoryViewUiState};
use knox_types::protocol::turn::{MemoryBrainSettings, MemoryBrainSettingsGet, MemoryBrainSettingsSet};
use knox_util::log::Logger;
use knox_util::redact::redact_secrets;
use knox_util::{js, paths, uri};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

const LOG: Logger = Logger("Memory");
const HOOKS: &str = "Knox Hooks";
const PAGE_STATE: &str = "memoryView";

const ENABLED: &str = "knoxchat.memoryBrain.enabled";
const WORKSPACE_ENABLED: &str = "knoxchat.memoryBrain.workspaceEnabled";
const MAX_BYTES: &str = "knoxchat.memoryBrain.maxBytes";
pub(crate) const RECIPES: &str = "knoxchat.recipes.enabled";
pub(crate) const SELF_IMPROVE: &str = "knoxchat.selfImprove.enabled";

/// Text is taken in once the user has paused for this long.
const TYPING_DELAY: Duration = Duration::from_millis(300);
/// Shorter edits say nothing, and of a longer one the beginning is enough.
const MIN_TYPED: usize = MIN_INSERTED_TEXT;
const MAX_TYPED: usize = 500;

pub(crate) fn switches(editor: &dyn Editor) -> Switches {
    Switches {
        enabled: editor.setting(ENABLED) != false,
        workspace_enabled: editor.setting(WORKSPACE_ENABLED) != false,
        max_bytes: editor.setting(MAX_BYTES).as_f64(),
        recipes: editor.setting(RECIPES) == true,
        self_improve: editor.setting(SELF_IMPROVE) == true,
    }
}

fn settings(editor: &dyn Editor) -> MemoryBrainSettings {
    let Switches { enabled, workspace_enabled, .. } = switches(editor);
    MemoryBrainSettings { enabled, workspace_enabled }
}

pub(crate) fn serve(window: &Arc<Window>, memory: &Arc<WindowMemory>) {
    window.on(|window, _: MemoryBrainSettingsGet| async move { Ok(settings(&*window.editor)) });
    window.on(|window, request: MemoryBrainSettingsSet| async move { window.change_memory_settings(&request).await });
    window.on(|window, _: GetMemoryViewUiState| async move {
        let state = window.editor.page_state(PAGE_STATE).await?;
        // What another version wrote is not worth an error.
        Ok(state.and_then(|state| serde_json::from_value(state).ok()))
    });
    window.on(|window, request: SaveMemoryViewUiState| async move { window.editor.set_page_state(PAGE_STATE, serde_json::to_value(&request.state)?).await });

    for key in [ENABLED, WORKSPACE_ENABLED, MAX_BYTES, RECIPES, SELF_IMPROVE] {
        let (editor, memory) = (Arc::downgrade(&window.editor), Arc::downgrade(memory));
        // At once: from now on nothing may be read or written that the user does not want any more.
        let changed = move || {
            if let (Some(editor), Some(memory)) = (editor.upgrade(), memory.upgrade()) {
                memory.change_switches(|now| *now = switches(&*editor));
            }
        };
        window.editor.on_did_change_setting(key, Arc::new(changed));
    }
    follow_typing(window, memory);
    follow_hooks(window);
}

impl Window {
    async fn change_memory_settings(&self, request: &MemoryBrainSettingsSet) -> Result<MemoryBrainSettings> {
        if let Some(enabled) = request.enabled {
            self.editor.set_setting(ENABLED, Some(json!(enabled))).await?;
        }
        if let Some(enabled) = request.workspace_enabled {
            if self.editor.workspace_folders().await?.is_empty() {
                self.editor.set_setting(WORKSPACE_ENABLED, Some(json!(enabled))).await?;
            } else {
                self.editor.set_workspace_setting(WORKSPACE_ENABLED, Some(json!(enabled))).await?;
            }
        }
        if let Some(memory) = self.memory() {
            memory.change_switches(|now| *now = switches(&*self.editor));
        }
        Ok(settings(&*self.editor))
    }

    pub(crate) fn memory(&self) -> Option<&Arc<WindowMemory>> {
        self.connection.as_ref().map(|connection| &connection.memory)
    }

    pub(crate) fn recipes(&self) -> Option<&Arc<WindowRecipes>> {
        self.connection.as_ref().map(|connection| &connection.recipes)
    }
}

/// The next turn looks at what the user typed in files, to weigh what it holds (MEM-33). The text itself is not stored.
fn follow_typing(window: &Arc<Window>, memory: &Arc<WindowMemory>) {
    let Some(runtime) = window.connection.as_ref().map(|connection| connection.runtime.clone()) else { return };
    let (memory, later) = (Arc::downgrade(memory), Later::default());
    window.editor.on_did_insert_text(Arc::new(move |document, text| {
        let text = js::trim(text);
        let Some(memory) = memory.upgrade().filter(|memory| memory.memory.is_enabled()) else { return };
        if !document.starts_with("file:") || js::len(text) < MIN_TYPED {
            return;
        }
        let text = format!("[{}] {}", uri::basename(document), js::slice(text, 0, Some(MAX_TYPED as isize)));
        later.start(&runtime, TYPING_DELAY, async move {
            let taken = tokio::task::spawn_blocking(paths::carried(move || memory.memory.take_in(&text, None))).await;
            if let Err(error) = taken.map_err(Into::into).and_then(|taken| taken) {
                LOG.debug(format_args!("The edit was not taken in: {error:#}"));
            }
        });
    }));
}

/// Writes a line for each hook that this window runs (K-023). All windows of the app have one log.
fn follow_hooks(window: &Arc<Window>) {
    let Some(connection) = window.connection.as_ref() else { return };
    let (before, mut new) = log::subscribe();
    let window = Arc::downgrade(window);
    connection.runtime.spawn(async move {
        if let Some(window) = window.upgrade() {
            for ran in &before {
                window.hook_ran(ran, false).await;
            }
        }
        drop(before);
        loop {
            match new.recv().await {
                Ok(ran) => match window.upgrade() {
                    Some(window) => window.hook_ran(&ran, true).await,
                    None => return,
                },
                Err(RecvError::Lagged(missed)) => LOG.warn(format_args!("{missed} hooks are not in the log")),
                Err(RecvError::Closed) => return,
            }
        }
    });
}

impl Window {
    async fn hook_ran(&self, ran: &Ran, is_new: bool) {
        if !self.has_folder(ran.folder.as_deref()).await {
            return;
        }
        self.editor.append_output(HOOKS, redact_secrets(&log::format(&ran.entry)).into_owned());
        // The one outcome that the user has to see right away.
        if is_new
            && ran.entry.outcome == "deny"
            && let Err(error) = self.editor.show_output(HOOKS).await
        {
            LOG.warn(format_args!("The log of the hooks is not shown: {error:#}"));
        }
    }

    /// Whether the user or the agent works in the folder here. A window without a folder has only what ran without one.
    async fn has_folder(&self, folder: Option<&Path>) -> bool {
        let Some(folder) = folder else { return self.editor.workspace_folders().await.is_ok_and(|folders| folders.is_empty()) };
        let Some(core) = self.core() else { return false };
        let is_in = |folders: Result<Vec<String>>| folders.is_ok_and(|folders| folders.iter().any(|of| uri::to_path(of) == folder));
        is_in(self.ide.workspace_dirs().await) || is_in(core.agent_ide().workspace_dirs().await)
    }
}

pub(crate) async fn show_hooks_log(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.editor.show_output(HOOKS).await.map(|()| Value::Null)
}
