// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Settings tab of the Memory page: the configuration, maintenance, and backups.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use knox_types::protocol::brain::ConfigValue;
use knox_types::protocol::core::*;
use knox_types::protocol::turn::{MemoryBrainSettings, MemoryBrainSettingsGet, MemoryBrainSettingsSet};
use knox_util::js;
use serde_json::Value;

use super::super::{Controller, LOG, Timer};
use super::known;
use crate::memory::settings::{Field, Shown, changes, expert_defaults, to_text};
use crate::state::memory::{Maintenance, MemoryTask, TaskResult};

const SAVED_TIME: Duration = Duration::from_secs(2);
const RESULT_TIME: Duration = Duration::from_secs(5);
/// A backup's result says where the file is.
const BACKUP_RESULT_TIME: Duration = Duration::from_secs(8);

const ENCRYPTED: &str = "knox-brain-encrypted-v1";

impl Controller {
    pub(in super::super) async fn load_memory_config(&self) {
        self.store.update(|state| state.memory.settings.is_loading = true);
        let config = known(self.ask(BrainGetConfig {}).await).map(|answer| answer.config);
        self.store.update(|state| {
            let settings = &mut state.memory.settings;
            settings.is_loading = false;
            if let Some(config) = config {
                if let Some(ConfigValue::Text(mode)) = config.get("memory_mode") {
                    state.memory.mode.clone_from(mode);
                }
                settings.config = Some(config);
            }
        });
    }

    /// What the user typed, chose or switched. An input that is not valid changes nothing.
    pub fn set_memory_config(self: &Arc<Self>, field: &'static Field, input: &Shown) {
        let value = self.store.read(|state| field.parse(input, state.memory.settings.config.as_ref().unwrap_or(&Default::default())));
        let Some(value) = value else { return };
        let saved = self.save_memory_config(field.key, value);
        self.run(|this| async move {
            if known(saved.await).is_none() {
                return;
            }
            this.store.update(|state| state.memory.settings.saved = Some(field.key.into()));
            this.after(Timer::MemorySaved, SAVED_TIME, |this| async move { this.store.update(|state| state.memory.settings.saved = None) });
        });
    }

    fn save_memory_config(&self, key: &str, value: ConfigValue) -> impl Future<Output = Result<knox_types::protocol::Success>> + Send + use<> {
        let text = to_text(&value);
        self.store.update(|state| {
            if let (true, ConfigValue::Text(mode)) = (key == "memory_mode", &value) {
                state.memory.mode.clone_from(mode);
            }
            state.memory.settings.config.get_or_insert_default().insert(key.into(), value);
        });
        self.ask(BrainUpdateConfig { key: key.into(), value: text })
    }

    /// Puts every expert setting back.
    pub fn reset_expert_memory_config(self: &Arc<Self>) {
        for (key, value) in expert_defaults() {
            let saved = self.save_memory_config(key, value);
            self.run(|_| async move { _ = known(saved.await) });
        }
    }

    pub fn toggle_expert_memory_config(&self) {
        self.store.update(|state| state.memory.settings.expert_open ^= true);
    }

    pub(super) async fn load_memory_brain_settings(&self) {
        if let Some(settings) = known(self.ask(MemoryBrainSettingsGet {}).await) {
            self.store.update(|state| state.memory.settings.brain = settings);
        }
    }

    /// Switches the memory on or off, everywhere or in this workspace.
    pub async fn set_memory_brain_settings(&self, enabled: Option<bool>, workspace_enabled: Option<bool>) {
        let before = self.store.update(|state| {
            let brain = &mut state.memory.settings.brain;
            let changed =
                MemoryBrainSettings { enabled: enabled.unwrap_or(brain.enabled), workspace_enabled: workspace_enabled.unwrap_or(brain.workspace_enabled) };
            std::mem::replace(brain, changed)
        });
        let answer = known(self.ask(MemoryBrainSettingsSet { enabled, workspace_enabled }).await);
        self.store.update(|state| state.memory.settings.brain = answer.unwrap_or(before));
    }

    /// Optimize and Heal start at once. Consolidate and Purge ask first.
    pub fn start_maintenance(self: &Arc<Self>, task: Maintenance) {
        if task.question().is_some() {
            return self.store.update(|state| state.memory.settings.asking = Some(task));
        }
        self.run(|this| async move { this.maintain_memory(task).await });
    }

    pub fn answer_maintenance(self: &Arc<Self>, is_confirmed: bool) {
        let task = self.store.update(|state| state.memory.settings.asking.take()).filter(|_| is_confirmed);
        if let Some(task) = task {
            self.run(|this| async move { this.maintain_memory(task).await });
        }
    }

    async fn maintain_memory(self: &Arc<Self>, task: Maintenance) {
        if !self.begin_memory_task(MemoryTask::Maintenance(task)) {
            return;
        }
        let done = match task {
            Maintenance::Optimize => self.ask(BrainOptimize {}).await,
            Maintenance::Consolidate => self.ask(BrainConsolidate {}).await.map(|done| self.consolidated(done.result.as_ref())),
            Maintenance::Heal => self.ask(BrainHeal { action: None }).await.map(|_| String::new()),
            Maintenance::Purge => self.ask(BrainHeal { action: Some("prune_expired".into()) }).await.map(|_| String::new()),
        };
        if !self.end_memory_task(done, RESULT_TIME) {
            return;
        }
        self.load_memory_overview(false).await;
        if matches!(task, Maintenance::Consolidate | Maintenance::Purge) {
            self.load_memories(false).await;
        }
    }

    /// `false`: another one runs.
    fn begin_memory_task(&self, task: MemoryTask) -> bool {
        let begins = self.store.update(|state| {
            let settings = &mut state.memory.settings;
            let begins = settings.running.is_none();
            if begins {
                (settings.running, settings.result) = (Some(task), None);
            }
            begins
        });
        if begins {
            self.stop_timer(Timer::MemoryResult);
        }
        begins
    }

    /// Without a text of its own a result says that it worked.
    fn end_memory_task(self: &Arc<Self>, done: Result<String>, shown_for: Duration) -> bool {
        self.store.update(|state| state.memory.settings.running = None);
        let done = known(done);
        let text = done
            .clone()
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| self.text(if done.is_some() { "memoryActionSuccess" } else { "memoryActionFailed" }));
        self.show_memory_result(done.is_none(), text, shown_for);
        done.is_some()
    }

    fn show_memory_result(self: &Arc<Self>, is_error: bool, text: String, shown_for: Duration) {
        self.store.update(|state| state.memory.settings.result = Some(TaskResult { is_error, text }));
        self.after(Timer::MemoryResult, shown_for, |this| async move { this.dismiss_memory_result() });
    }

    pub fn dismiss_memory_result(&self) {
        self.store.update(|state| state.memory.settings.result = None);
    }

    fn consolidated(&self, done: Option<&knox_types::protocol::brain::Consolidated>) -> String {
        let Some(done) = done else { return String::new() };
        let parts: Vec<_> = changes(done).into_iter().map(|(key, count)| self.text_with(key, &[("count", &count)])).collect();
        if parts.is_empty() { self.text("memoryConsolidateNoChanges") } else { format!("{}: {}", self.text("memoryConsolidateResult"), parts.join(", ")) }
    }

    pub fn set_memory_passwords(&self, change: impl FnOnce(&mut String, &mut String)) {
        self.store.update(|state| change(&mut state.memory.settings.export_password, &mut state.memory.settings.import_password));
    }

    /// Copies a backup, and says where its file is. With a password it is encrypted.
    pub async fn export_memory(self: &Arc<Self>) {
        if !self.begin_memory_task(MemoryTask::Export) {
            return;
        }
        let password = self.store.read(|state| password(&state.memory.settings.export_password));
        let done = self.ask(BrainExport { password }).await.map(|backup| {
            self.host.copy_text(&backup.data);
            let size = js::to_fixed(js::len(&backup.data) as f64 / 1024., 1);
            let place = match backup.file_path.filter(|path| !path.is_empty()) {
                Some(path) => format!("{} ({size} KB) → {path}", self.text("memoryExportSuccess")),
                None => format!("{} ({size} KB)", self.text("memoryExportCopied")),
            };
            let is_encrypted = backup.encrypted == Some(true);
            format!("{place} · {}", self.text(if is_encrypted { "memoryExportEncrypted" } else { "memoryExportLocalOnly" }))
        });
        if self.end_memory_task(done, BACKUP_RESULT_TIME) {
            self.store.update(|state| state.memory.settings.export_password.clear());
        }
    }

    /// Adds a backup, whose text the user picked, to the memory.
    pub async fn import_memory(self: &Arc<Self>, data: String) {
        if self.store.read(|state| state.memory.settings.running.is_some()) {
            return;
        }
        let password = self.store.read(|state| password(&state.memory.settings.import_password));
        // Reading a large backup takes a while.
        let checked = tokio::task::spawn_blocking(move || (backup_version(&data), data)).await;
        let (version, data) = match checked {
            Ok(checked) => checked,
            Err(error) => return LOG.error(format!("The backup could not be read: {error}")),
        };
        let refused = match version.as_deref() {
            None => Some("memoryImportInvalidFile"),
            Some(ENCRYPTED) if password.is_none() => Some("memoryImportPasswordRequired"),
            Some(_) => None,
        };
        if let Some(key) = refused {
            return self.show_memory_result(true, self.text(key), RESULT_TIME);
        }
        if !self.begin_memory_task(MemoryTask::Import) {
            return;
        }
        let done = self.ask(BrainImport { file_path: None, data: Some(data), password }).await.map(|done| done.result);
        if self.end_memory_task(done, BACKUP_RESULT_TIME) {
            self.store.update(|state| state.memory.settings.import_password.clear());
            self.load_memory().await;
        }
    }
}

fn password(typed: &str) -> Option<String> {
    Some(js::trim(typed).to_string()).filter(|password| !password.is_empty())
}

/// Unset for a file that is no backup.
fn backup_version(data: &str) -> Option<String> {
    match serde_json::from_str::<Value>(data).ok()?.get("version")? {
        Value::String(version) if !version.is_empty() => Some(version.clone()),
        Value::Number(version) if version.as_f64() != Some(0.) => Some(version.to_string()),
        _ => None,
    }
}
