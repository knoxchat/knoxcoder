// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! An editor made of values, for tests.

use crate::Editor;
use crate::editor::{DebugSession, ShowDocument, Tab};
use anyhow::{Result, anyhow};
use async_trait::async_trait;
use knox_types::{CurrentFile, IdeInfo, Position, Problem, TerminalOptions, ToastType};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct FakeEditor {
    pub settings: HashMap<&'static str, Value>,
    pub state: HashMap<&'static str, String>,
    pub folders: Vec<PathBuf>,
    pub tabs: Vec<Vec<Tab>>,
    pub active: Option<CurrentFile>,
    /// Open documents, by URI.
    pub documents: Mutex<HashMap<String, String>>,
    pub shown: Mutex<Vec<ShowDocument>>,
    pub toasts: Mutex<Vec<(ToastType, String, Vec<String>)>>,
    /// The button that is pressed on every message.
    pub pressed: Option<String>,
    pub logs_shown: Mutex<usize>,
    pub terminal: Option<String>,
    pub problems: Vec<Problem>,
    /// The answers of the language commands, and what each was asked.
    pub language: HashMap<&'static str, Value>,
    pub asked: Mutex<Vec<(String, String, Option<Position>)>>,
    pub symbols: Vec<Value>,
    pub session: Mutex<Option<DebugSession>>,
    pub adapter: HashMap<&'static str, Value>,
    pub started: Mutex<Vec<Value>>,
    pub breakpoints: Mutex<Vec<String>>,
    pub secrets: Mutex<HashMap<String, String>>,
    pub no_keychain: bool,
}

impl FakeEditor {
    pub fn with_session(adapter: impl IntoIterator<Item = (&'static str, Value)>) -> Self {
        let session = DebugSession { id: "1".into(), name: "app".into(), kind: "gdb".into(), stopped_threads: Vec::new() };
        Self { session: Mutex::new(Some(session)), adapter: adapter.into_iter().collect(), ..Default::default() }
    }
}

#[async_trait]
impl Editor for FakeEditor {
    async fn info(&self) -> Result<IdeInfo> {
        Ok(IdeInfo { ide_type: "vscode".into(), name: "KnoxCoder".into(), version: "1".into(), remote_name: "local".into(), extension_version: "3".into() })
    }
    async fn machine_id(&self) -> Result<String> {
        Ok("machine".into())
    }
    fn setting(&self, key: &str) -> Value {
        self.settings.get(key).cloned().unwrap_or_default()
    }
    async fn is_extension_active(&self, _id: &str) -> Result<bool> {
        Ok(false)
    }
    async fn workspace_state(&self, key: &str) -> Result<Option<String>> {
        Ok(self.state.get(key).cloned())
    }
    async fn workspace_folders(&self) -> Result<Vec<PathBuf>> {
        Ok(self.folders.clone())
    }
    async fn tabs(&self) -> Result<Vec<Vec<Tab>>> {
        Ok(self.tabs.clone())
    }
    async fn active_file(&self) -> Result<Option<CurrentFile>> {
        Ok(self.active.clone())
    }
    fn on_did_change_active_file(&self, _callback: Arc<dyn Fn(String) + Send + Sync>) {}

    async fn document_text(&self, uri: &str) -> Result<Option<String>> {
        Ok(self.documents.lock().unwrap().get(uri).cloned())
    }
    async fn write_document(&self, uri: &str, contents: &str) -> Result<bool> {
        Ok(self.documents.lock().unwrap().get_mut(uri).map(|text| *text = contents.into()).is_some())
    }
    async fn save_document(&self, _uri: &str) -> Result<()> {
        Ok(())
    }
    async fn show_document(&self, request: ShowDocument) -> Result<()> {
        self.shown.lock().unwrap().push(request);
        Ok(())
    }
    async fn show_virtual_document(&self, _title: &str, _contents: &str) -> Result<()> {
        Ok(())
    }
    async fn open_external(&self, _url: &str) -> Result<()> {
        Ok(())
    }
    async fn notify(&self, kind: ToastType, message: &str, actions: &[String]) -> Result<Option<String>> {
        self.toasts.lock().unwrap().push((kind, message.into(), actions.to_vec()));
        Ok(self.pressed.clone())
    }
    async fn show_log(&self) -> Result<()> {
        *self.logs_shown.lock().unwrap() += 1;
        Ok(())
    }

    async fn run_in_terminal(&self, _command: &str, _options: TerminalOptions) -> Result<()> {
        Ok(())
    }
    async fn terminal_text(&self) -> Result<Option<String>> {
        Ok(self.terminal.clone())
    }

    async fn problems(&self, uri: Option<&str>) -> Result<Vec<Problem>> {
        Ok(self.problems.iter().filter(|problem| uri.is_none_or(|uri| uri == problem.filepath)).cloned().collect())
    }
    async fn language_command(&self, command: &str, uri: &str, position: Option<Position>) -> Result<Value> {
        self.asked.lock().unwrap().push((command.into(), uri.into(), position));
        self.language.get(command).cloned().ok_or_else(|| anyhow!("no provider"))
    }
    async fn call_hierarchy(&self, command: &str, _item: Value) -> Result<Value> {
        self.language.get(command).cloned().ok_or_else(|| anyhow!("no provider"))
    }
    async fn workspace_symbols(&self, _query: &str) -> Result<Vec<Value>> {
        Ok(self.symbols.clone())
    }

    async fn debug_session(&self) -> Result<Option<DebugSession>> {
        Ok(self.session.lock().unwrap().clone())
    }
    async fn debug_request(&self, _session_id: &str, command: &str, _arguments: Value) -> Result<Value> {
        self.adapter.get(command).cloned().ok_or_else(|| anyhow!("{command} is not supported"))
    }
    async fn start_debugging(&self, configuration: Value) -> Result<bool> {
        self.started.lock().unwrap().push(configuration);
        Ok(true)
    }
    async fn stop_debugging(&self, _session_id: &str) -> Result<()> {
        *self.session.lock().unwrap() = None;
        Ok(())
    }
    async fn add_breakpoint(&self, path: &Path, line: u32) -> Result<()> {
        self.breakpoints.lock().unwrap().push(format!("+{}:{line}", path.display()));
        Ok(())
    }
    async fn remove_breakpoints(&self, path: &Path, line: u32) -> Result<()> {
        self.breakpoints.lock().unwrap().push(format!("-{}:{line}", path.display()));
        Ok(())
    }

    async fn secret(&self, key: &str) -> Result<Option<String>> {
        anyhow::ensure!(!self.no_keychain, "no keychain");
        Ok(self.secrets.lock().unwrap().get(key).cloned())
    }
    async fn set_secret(&self, key: &str, value: &str) -> Result<()> {
        anyhow::ensure!(!self.no_keychain, "no keychain");
        self.secrets.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
}
