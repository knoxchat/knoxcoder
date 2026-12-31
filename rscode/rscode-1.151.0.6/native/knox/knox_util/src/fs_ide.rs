// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! An [`Ide`] over one folder, for tests, evals and the command line (`core/util/filesystem.ts`). It has files and
//! search, and nothing else that an editor has.

use crate::uri;
use anyhow::Result;
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_types::*;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

/// Searches `folder`; `knox_tools` has the one over ripgrep.
pub type Search = Arc<dyn Fn(PathBuf, String, SearchOptions) -> Pin<Box<dyn Future<Output = Result<String>> + Send>> + Send + Sync>;

/// Answers a shell command with its standard output.
type CommandOutput = Arc<dyn Fn(&str) -> String + Send + Sync>;

#[derive(Clone)]
pub struct FileSystemIde {
    workspace_dirs: Vec<String>,
    /// The first is the active one.
    open_files: Vec<String>,
    settings: IdeSettings,
    search: Option<Search>,
    command_output: Option<CommandOutput>,
    remote_name: String,
}

impl FileSystemIde {
    /// `workspace_dir` is a file URI.
    pub fn new(workspace_dir: impl Into<String>) -> Self {
        Self {
            workspace_dirs: vec![workspace_dir.into()],
            open_files: Vec::new(),
            settings: IdeSettings::default(),
            search: None,
            command_output: None,
            remote_name: "na".into(),
        }
    }

    /// One more workspace folder.
    pub fn with_workspace_dir(mut self, workspace_dir: impl Into<String>) -> Self {
        self.workspace_dirs.push(workspace_dir.into());
        self
    }

    /// URIs of open files, the active one first.
    pub fn with_open_files(mut self, uris: impl IntoIterator<Item = String>) -> Self {
        self.open_files = uris.into_iter().collect();
        self
    }

    pub fn with_settings(mut self, settings: IdeSettings) -> Self {
        self.settings = settings;
        self
    }

    pub fn with_search(mut self, search: Search) -> Self {
        self.search = Some(search);
        self
    }

    /// Where the workspace is: `local`, `ssh-remote` and so on.
    pub fn with_remote_name(mut self, remote_name: impl Into<String>) -> Self {
        self.remote_name = remote_name.into();
        self
    }

    /// What `subprocess` answers. Without it, every command prints nothing.
    pub fn with_command_output(mut self, output: impl Fn(&str) -> String + Send + Sync + 'static) -> Self {
        self.command_output = Some(Arc::new(output));
        self
    }
}

#[async_trait]
impl Ide for FileSystemIde {
    async fn ide_info(&self) -> Result<IdeInfo> {
        Ok(IdeInfo {
            ide_type: "vscode".into(),
            name: "na".into(),
            version: "0.1".into(),
            remote_name: self.remote_name.clone(),
            extension_version: "na".into(),
        })
    }
    async fn ide_settings(&self) -> Result<IdeSettings> {
        Ok(self.settings.clone())
    }
    async fn unique_id(&self) -> Result<String> {
        Ok("NOT_UNIQUE".into())
    }
    async fn workspace_dirs(&self) -> Result<Vec<String>> {
        Ok(self.workspace_dirs.clone())
    }

    async fn file_exists(&self, uri: &str) -> Result<bool> {
        Ok(uri::to_path(uri).exists())
    }
    async fn read_file(&self, uri: &str) -> Result<String> {
        Ok(String::from_utf8_lossy(&std::fs::read(uri::to_path(uri))?).into_owned())
    }
    async fn read_range_in_file(&self, _uri: &str, _range: Range) -> Result<String> {
        Ok(String::new())
    }
    async fn write_file(&self, uri: &str, contents: &str) -> Result<()> {
        Ok(std::fs::write(uri::to_path(uri), contents)?)
    }
    async fn save_file(&self, _uri: &str) -> Result<()> {
        Ok(())
    }
    async fn list_dir(&self, dir: &str) -> Result<Vec<(String, FileType)>> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(uri::to_path(dir))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let kind = if kind.is_symlink() {
                FileType::SymbolicLink
            } else if kind.is_dir() {
                FileType::Directory
            } else {
                FileType::File
            };
            entries.push((entry.file_name().to_string_lossy().into_owned(), kind));
        }
        entries.sort_by(|(a, _), (b, _)| a.cmp(b));
        Ok(entries)
    }
    async fn file_stats(&self, files: &[String]) -> Result<IndexMap<String, FileStats>> {
        let stats = |file: &String| {
            let metadata = std::fs::metadata(uri::to_path(file)).ok()?;
            let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis();
            Some((file.clone(), FileStats { size: metadata.len(), last_modified: i64::try_from(modified).ok()? }))
        };
        Ok(files.iter().filter_map(stats).collect())
    }
    async fn remove_file(&self, uri: &str) -> Result<()> {
        match std::fs::remove_file(uri::to_path(uri)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    async fn show_virtual_file(&self, _title: &str, _contents: &str) -> Result<()> {
        Ok(())
    }
    async fn open_file(&self, _path: &str) -> Result<()> {
        Ok(())
    }
    async fn open_url(&self, _url: &str) -> Result<()> {
        Ok(())
    }
    async fn show_lines(&self, _uri: &str, _start_line: u32, _end_line: u32) -> Result<()> {
        Ok(())
    }
    async fn open_files(&self) -> Result<Vec<String>> {
        Ok(self.open_files.clone())
    }
    async fn current_file(&self) -> Result<Option<CurrentFile>> {
        let Some(path) = self.open_files.first() else { return Ok(None) };
        let contents = self.read_file(path).await.unwrap_or_default();
        Ok(Some(CurrentFile { is_untitled: false, path: path.clone(), contents, cursor_line: None }))
    }
    async fn pinned_files(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    async fn clipboard_content(&self) -> Result<ClipboardContent> {
        Ok(ClipboardContent { text: String::new(), copied_at: crate::clock::now_iso() })
    }
    async fn show_toast(&self, _kind: ToastType, _message: &str, _actions: &[String]) -> Result<Option<String>> {
        Ok(None)
    }
    fn on_did_change_active_text_editor(&self, _callback: Arc<dyn Fn(String) + Send + Sync>) {}

    async fn run_command(&self, _command: &str, _options: TerminalOptions) -> Result<()> {
        Ok(())
    }
    async fn terminal_contents(&self) -> Result<String> {
        Ok(String::new())
    }
    async fn search_results(&self, query: &str, options: SearchOptions) -> Result<String> {
        match &self.search {
            Some(search) => {
                let folder = self.workspace_dirs.first().map(|dir| uri::to_path(dir)).unwrap_or_default();
                search(folder, query.to_string(), options).await
            }
            None => Err(Unsupported("getSearchResults").into()),
        }
    }
    async fn subprocess(&self, command: &str, _cwd: Option<&str>) -> Result<(String, String)> {
        Ok((self.command_output.as_ref().map(|output| output(command)).unwrap_or_default(), String::new()))
    }

    async fn diff(&self, _include_unstaged: bool) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    async fn git_changed_files(&self) -> Result<Vec<GitChangedFile>> {
        Ok(Vec::new())
    }
    async fn branch(&self, _dir: &str) -> Result<String> {
        Ok(String::new())
    }
    async fn repo_name(&self, _dir: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn git_root_path(&self, dir: &str) -> Result<Option<String>> {
        Ok(Some(dir.to_string()))
    }

    async fn problems(&self, _uri: Option<&str>) -> Result<Vec<Problem>> {
        Ok(Vec::new())
    }
    async fn goto_definition(&self, _location: Location) -> Result<Vec<RangeInFile>> {
        Ok(Vec::new())
    }
    async fn goto_implementation(&self, _location: Location) -> Result<Vec<RangeInFile>> {
        Ok(Vec::new())
    }
    async fn find_references(&self, _location: Location) -> Result<Vec<RangeInFile>> {
        Ok(Vec::new())
    }
    async fn hover(&self, _location: Location) -> Result<Option<String>> {
        Ok(None)
    }
    async fn document_symbols(&self, _filepath: &str) -> Result<Vec<LspSymbol>> {
        Ok(Vec::new())
    }
    async fn workspace_symbols(&self, _query: &str) -> Result<Vec<LspSymbol>> {
        Ok(Vec::new())
    }
    async fn prepare_call_hierarchy(&self, _location: Location) -> Result<Vec<CallHierarchyItem>> {
        Ok(Vec::new())
    }
    async fn incoming_calls(&self, _location: Location) -> Result<Vec<CallHierarchyCall>> {
        Ok(Vec::new())
    }
    async fn outgoing_calls(&self, _location: Location) -> Result<Vec<CallHierarchyCall>> {
        Ok(Vec::new())
    }

    async fn debug_locals(&self, _thread_index: usize) -> Result<String> {
        Ok(String::new())
    }
    async fn call_stack_sources(&self, _thread_index: usize, _stack_depth: usize) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    async fn available_threads(&self) -> Result<Vec<DebugThread>> {
        Ok(Vec::new())
    }
    async fn debug_control(&self, _request: DebugControlRequest) -> Result<DebugControlResult> {
        Ok(DebugControlResult { ok: false, content: "No DAP backend in filesystem IDE.".into(), session_active: Some(false), frames: None })
    }

    async fn read_secrets(&self, _keys: &[String]) -> Result<IndexMap<String, String>> {
        Ok(IndexMap::new())
    }
    async fn write_secrets(&self, _secrets: IndexMap<String, String>) -> Result<()> {
        Ok(())
    }
}
