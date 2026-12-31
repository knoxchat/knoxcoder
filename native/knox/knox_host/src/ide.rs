// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The [`Ide`] of the app (`host/VsCodeIde.ts`, `host/util/ideUtils.ts`, `host/util/lsp.ts`).

use crate::editor::{Editor, ShowDocument};
use crate::secrets::SecretStorage;
use crate::{TEXTS, Window, debug};
use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_tools::ripgrep;
use knox_types::*;
use knox_util::log::Logger;
use knox_util::{git, js, uri};
use serde_json::Value;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt};

/// What a read returns at most; a file ten times as big is refused.
const MAX_BYTES: u64 = 100_000;
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);
const ATTEMPTS: u32 = 3;
const READ_RETRY_DELAY: Duration = Duration::from_millis(200);
const WRITE_RETRY_DELAY: Duration = Duration::from_millis(300);
/// `git diff --binary` and `git ls-files` of real repositories are big (ORG-150).
const MAX_OUTPUT: u64 = 128 * 1024 * 1024;
/// The workspace key of the last text copied in an editor.
pub const COPY_BUFFER_KEY: &str = "knoxchat.copyBuffer";
/// Class, Method, Enum, Interface, Function, Variable, Constant and Struct of VS Code's `SymbolKind`.
const WORKSPACE_SYMBOL_KINDS: [u64; 8] = [4, 5, 9, 10, 11, 12, 13, 22];
const MAX_WORKSPACE_SYMBOLS: usize = 10;

const LOG: Logger = Logger("ide");

pub struct EditorIde {
    editor: Arc<dyn Editor>,
    secrets: Arc<SecretStorage>,
    /// The program that searches; empty for the one on the `PATH`.
    ripgrep: PathBuf,
    /// What it has beside the editor: the checks after edits, and the checkpoints.
    window: OnceLock<Weak<Window>>,
}

impl EditorIde {
    pub fn new(editor: Arc<dyn Editor>, secrets: Arc<SecretStorage>, ripgrep: PathBuf) -> Self {
        Self { editor, secrets, ripgrep, window: OnceLock::new() }
    }

    pub(crate) fn set_window(&self, window: &Arc<Window>) {
        let _ = self.window.set(Arc::downgrade(window));
    }

    fn window(&self) -> Option<Arc<Window>> {
        self.window.get()?.upgrade()
    }

    async fn folders(&self) -> Result<Vec<PathBuf>> {
        let active = self.editor.active_file().await?.filter(|file| file.path.starts_with("file:")).map(|file| uri::to_path(&file.path));
        Ok(active_folder_first(self.editor.workspace_folders().await?, active.as_deref()))
    }

    async fn git_roots(&self) -> Result<Vec<PathBuf>> {
        Ok(git::roots(&self.folders().await?).await)
    }

    async fn locations(&self, command: &str, location: &Location) -> Vec<RangeInFile> {
        let found = self.language(command, location).await;
        let file = |link: &Value| Some(RangeInFile { filepath: uri_text(&link["uri"])?, range: range(&link["range"])? });
        found.as_array().into_iter().flatten().filter_map(file).collect()
    }

    /// Null when the provider fails: the model then sees that nothing was found, as in 2.x.
    async fn language(&self, command: &str, Location { filepath, position }: &Location) -> Value {
        found(command, self.editor.language_command(command, &file_uri(filepath), Some(*position)).await)
    }

    async fn calls(&self, command: &str, location: &Location) -> Vec<CallHierarchyCall> {
        let items = self.language("_executePrepareCallHierarchy", location).await;
        let Some(item) = items.get(0) else { return Vec::new() };
        let calls = found(command, self.editor.call_hierarchy(command, item.clone()).await);
        let call = |call: &Value| CallHierarchyCall {
            from: call_item(&call["from"]),
            to: call_item(&call["to"]),
            from_ranges: call["fromRanges"].as_array().into_iter().flatten().filter_map(range).collect(),
        };
        calls.as_array().into_iter().flatten().map(call).collect()
    }
}

fn found(command: &str, answer: Result<Value>) -> Value {
    answer.unwrap_or_else(|error| {
        LOG.warn(format!("{command} failed: {error:#}"));
        Value::Null
    })
}

/// A path or a URI as a URI.
fn file_uri(file: &str) -> String {
    if file.contains("://") { file.to_string() } else { uri::editor_uri(Path::new(file)) }
}

/// The folder of the active file leads: tools take the first folder as the working directory. The deepest one counts
/// when folders are nested.
fn active_folder_first(mut folders: Vec<PathBuf>, active: Option<&Path>) -> Vec<PathBuf> {
    let Some(active) = active else { return folders };
    let containing = folders.iter().enumerate().filter(|(_, folder)| active.starts_with(folder));
    if let Some((at, _)) = containing.max_by_key(|(_, folder)| folder.components().count()) {
        folders[..=at].rotate_right(1);
    }
    folders
}

/// `UriComponents`, or a URI as text.
pub(crate) fn uri_text(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    let (scheme, path) = (value["scheme"].as_str()?, value["path"].as_str()?);
    let authority = value["authority"].as_str().unwrap_or_default();
    if scheme == "file" && authority.is_empty() {
        return Some(uri::editor_uri(Path::new(path)));
    }
    let path = uri::editor_uri(Path::new(path));
    Some(format!("{scheme}://{authority}{}", path.trim_start_matches("file://")))
}

/// Monaco's `IRange` counts from 1.
fn range(value: &Value) -> Option<Range> {
    let number = |key: &str| Some(u32::try_from(value[key].as_u64()?).ok()?.saturating_sub(1));
    let position = |line: &str, column: &str| Some(Position { line: number(line)?, character: number(column)? });
    Some(Range { start: position("startLineNumber", "startColumn")?, end: position("endLineNumber", "endColumn")? })
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

fn kind(value: &Value) -> Option<u32> {
    value["kind"].as_u64().and_then(|kind| u32::try_from(kind).ok())
}

fn document_symbol(value: &Value) -> Option<LspSymbol> {
    let children = value["children"].as_array().into_iter().flatten().filter_map(document_symbol).collect();
    Some(LspSymbol {
        name: text(&value["name"])?,
        kind: kind(value)?,
        detail: text(&value["detail"]),
        filepath: None,
        range: range(&value["range"]),
        selection_range: range(&value["selectionRange"]),
        children: Some(children),
    })
}

pub(crate) fn workspace_symbol(value: &Value) -> Option<LspSymbol> {
    let location = &value["location"];
    Some(LspSymbol {
        name: text(&value["name"])?,
        kind: kind(value)?,
        filepath: uri_text(&location["uri"]),
        range: range(&location["range"]),
        ..Default::default()
    })
}

fn call_item(value: &Value) -> Option<CallHierarchyItem> {
    Some(CallHierarchyItem {
        name: text(&value["name"])?,
        kind: kind(value)?,
        detail: text(&value["detail"]),
        filepath: uri_text(&value["uri"])?,
        range: range(&value["range"])?,
        selection_range: range(&value["selectionRange"])?,
    })
}

/// `TextDecoder.decode`: bad bytes become U+FFFD and a byte order mark goes.
fn decode(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned()
}

/// An I/O error with the code that Node gives it: the tools and the model know those.
fn node_error(error: &io::Error, path: &Path) -> anyhow::Error {
    let code = match error.kind() {
        io::ErrorKind::NotFound => "ENOENT: no such file or directory",
        io::ErrorKind::PermissionDenied => "EACCES: permission denied",
        io::ErrorKind::IsADirectory => "EISDIR: illegal operation on a directory",
        io::ErrorKind::NotADirectory => "ENOTDIR: not a directory",
        io::ErrorKind::ResourceBusy => "EBUSY: resource busy or locked",
        _ => return anyhow!("{error}, '{}'", path.display()),
    };
    anyhow!("{code}, '{}'", path.display())
}

async fn read_from_disk(uri_text: &str, path: &Path) -> Result<String> {
    let failed = |error: io::Error| node_error(&error, path);
    if path.extension().is_some_and(|extension| extension == "ipynb") {
        let bytes = tokio::fs::read(path).await.map_err(failed)?;
        return notebook_text(&bytes).with_context(|| format!("{uri_text} is not a notebook"));
    }
    let size = tokio::fs::metadata(path).await.map_err(failed)?.len();
    if size > 10 * MAX_BYTES {
        bail!("FILE_TOO_LARGE: {uri_text} is {size} bytes (max {})", 10 * MAX_BYTES);
    }
    let mut bytes = Vec::new();
    tokio::fs::File::open(path).await.map_err(failed)?.take(MAX_BYTES).read_to_end(&mut bytes).await.map_err(failed)?;
    Ok(decode(&bytes))
}

/// The cells of a notebook file, as an open notebook gives them.
fn notebook_text(bytes: &[u8]) -> Result<String> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(String::new());
    }
    let notebook: Value = serde_json::from_slice(bytes)?;
    let source = |cell: &Value| match &cell["source"] {
        Value::Array(lines) => lines.iter().filter_map(Value::as_str).collect(),
        source => source.as_str().unwrap_or_default().to_string(),
    };
    Ok(notebook["cells"].as_array().context("It has no cells")?.iter().map(source).collect::<Vec<_>>().join("\n\n"))
}

async fn write_to_disk(uri_text: &str, path: &Path, contents: &str) -> Result<()> {
    let write = async {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(path, contents).await
    };
    match tokio::time::timeout(WRITE_TIMEOUT, write).await {
        Ok(result) => result.map_err(|error| node_error(&error, path)),
        Err(_) => bail!("Write timeout after {}ms for {uri_text}", WRITE_TIMEOUT.as_millis()),
    }
}

/// Whole lines from the start line on, and the end line up to its character.
pub(crate) fn lines_of(contents: &str, range: Range) -> String {
    let lines: Vec<&str> = contents.split('\n').collect();
    let (start, end) = (range.start.line as usize, range.end.line as usize);
    if end >= lines.len() {
        return lines.get(start..).unwrap_or_default().join("\n");
    }
    let mut picked = lines.get(start..end).unwrap_or_default().to_vec();
    picked.push(js::slice(lines[end], 0, Some(range.end.character as isize)));
    picked.join("\n")
}

pub(crate) async fn read_lines(path: &Path, range: Range) -> Result<String> {
    Ok(lines_of(&decode(&tokio::fs::read(path).await.map_err(|error| node_error(&error, path))?), range))
}

/// Node's `child_process.exec`.
async fn exec(command: &str, cwd: Option<&Path>) -> Result<(String, String)> {
    #[cfg(unix)]
    let mut shell = {
        let mut shell = tokio::process::Command::new("/bin/sh");
        shell.args(["-c", command]);
        shell
    };
    #[cfg(windows)]
    let mut shell = {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut shell = tokio::process::Command::new(std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into()));
        shell.raw_arg(format!("/d /s /c \"{command}\"")).creation_flags(CREATE_NO_WINDOW);
        shell
    };
    if let Some(cwd) = cwd {
        shell.current_dir(cwd);
    }
    let mut child = shell.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn()?;
    let (stdout, stderr) = (child.stdout.take().context("No output")?, child.stderr.take().context("No output")?);
    let (stdout, stderr) = tokio::try_join!(read_output(stdout, "stdout"), read_output(stderr, "stderr"))?;
    if child.wait().await?.success() {
        return Ok((stdout, stderr));
    }
    match js::trim(&stderr) {
        "" => bail!("Command failed: {command}"),
        detail => bail!("{detail}"),
    }
}

async fn read_output(pipe: impl AsyncRead + Unpin, name: &str) -> Result<String> {
    let mut bytes = Vec::new();
    pipe.take(MAX_OUTPUT + 1).read_to_end(&mut bytes).await?;
    if bytes.len() as u64 > MAX_OUTPUT {
        bail!("{name} maxBuffer length exceeded");
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[async_trait]
impl Ide for EditorIde {
    async fn ide_info(&self) -> Result<IdeInfo> {
        self.editor.info().await
    }

    async fn ide_settings(&self) -> Result<IdeSettings> {
        let setting = |key: &str| self.editor.setting(&format!("knoxchat.{key}"));
        let string = |key: &str| text(&setting(key));
        let trimmed = |key: &str| string(key).map(|value| js::trim(&value).to_string()).filter(|value| !value.is_empty());
        // On unless it is switched off, and off unless it is switched on.
        let on = |key: &str| Some(setting(key) != false);
        let off = |key: &str| Some(setting(key) == true);
        let list = |key: &str| serde_json::from_value(setting(key)).ok();
        Ok(IdeSettings {
            agent_profile: serde_json::from_value(setting("agentProfile")).ok(),
            agent_max_steps: None,
            agent_doom_loop_threshold: None,
            agent_verify_command: trimmed("verifyCommand"),
            is_workspace_verify_command: self.editor.has_workspace_value("knoxchat.verifyCommand"),
            agent_verify_mode: serde_json::from_value(setting("verifyMode")).ok(),
            agent_verify_max_iterations: setting("verifyMaxIterations").as_f64().map(|count| count as u32),
            jev_enabled: off("jev.enabled"),
            jev_model: trimmed("jev.model"),
            memory_brain_max_bytes: setting("memoryBrain.maxBytes").as_f64().map(|bytes| bytes as u64),
            memory_brain_enabled: on("memoryBrain.enabled"),
            memory_brain_workspace_enabled: on("memoryBrain.workspaceEnabled"),
            network_mode: string("networkMode"),
            network_allowlist: list("networkAllowlist"),
            compat_instructions: list("compatInstructions"),
            defer_tools: on("deferTools"),
            enable_composite_tools: off("enableCompositeTools"),
            rust_analyzer_available: Some(self.editor.is_extension_active("rust-lang.rust-analyzer").await?),
            permission_default: string("permissionDefault"),
            org_enabled: off("org.enabled"),
            org_preset: string("org.preset"),
            org_git_hosted: off("org.gitHosted"),
            org_recipe_replay: off("org.recipeReplay"),
        })
    }

    async fn unique_id(&self) -> Result<String> {
        self.editor.machine_id().await
    }

    async fn workspace_dirs(&self) -> Result<Vec<String>> {
        Ok(self.folders().await?.iter().map(|folder| uri::editor_uri(folder)).collect())
    }

    async fn file_exists(&self, uri: &str) -> Result<bool> {
        Ok(tokio::fs::metadata(uri::to_path(uri)).await.is_ok())
    }

    async fn read_file(&self, uri: &str) -> Result<String> {
        if let Some(text) = self.editor.document_text(uri).await? {
            return Ok(text);
        }
        let path = uri::to_path(uri);
        let mut attempt = 1;
        loop {
            let read = tokio::time::timeout(READ_TIMEOUT, read_from_disk(uri, &path)).await;
            let error = match read.unwrap_or_else(|_| Err(anyhow!("Read timeout after {}ms", READ_TIMEOUT.as_millis()))) {
                Ok(text) => return Ok(text),
                Err(error) => error,
            };
            let message = error.to_string();
            if attempt >= ATTEMPTS || ["FILE_TOO_LARGE", "ENOENT", "EACCES", "EISDIR", "not a notebook"].iter().any(|code| message.contains(code)) {
                return Err(error);
            }
            LOG.warn(format!("Reading {uri} failed, attempt {attempt} of {ATTEMPTS}: {message}"));
            tokio::time::sleep(READ_RETRY_DELAY * attempt).await;
            attempt += 1;
        }
    }

    async fn read_range_in_file(&self, uri: &str, range: Range) -> Result<String> {
        read_lines(&uri::to_path(uri), range).await
    }

    async fn open_document_text(&self, uri: &str) -> Result<Option<String>> {
        self.editor.document_text(uri).await
    }

    /// An open document is written through its buffer: writing the file below it would race with the buffer and could
    /// ask the user what to do about unsaved changes.
    async fn write_file(&self, uri: &str, contents: &str) -> Result<()> {
        match self.editor.write_document(uri, contents).await {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => LOG.warn(format!("Writing {uri} through the editor failed, now to the file: {error:#}")),
        }
        let path = uri::to_path(uri);
        let mut attempt = 1;
        loop {
            let Err(error) = write_to_disk(uri, &path, contents).await else { return Ok(()) };
            let message = error.to_string();
            if attempt >= ATTEMPTS || !["EBUSY", "EPERM", "EACCES", "EAGAIN", "timeout"].iter().any(|code| message.contains(code)) {
                bail!("Failed to write file \"{uri}\" after {attempt} attempts: {message}");
            }
            LOG.warn(format!("Writing {uri} failed, attempt {attempt} of {ATTEMPTS}: {message}"));
            tokio::time::sleep(WRITE_RETRY_DELAY * attempt).await;
            attempt += 1;
        }
    }

    async fn save_file(&self, uri: &str) -> Result<()> {
        self.editor.save_document(uri).await
    }

    async fn list_dir(&self, dir: &str) -> Result<Vec<(String, FileType)>> {
        let path = uri::to_path(dir);
        let failed = |error: io::Error| node_error(&error, &path);
        let mut entries = Vec::new();
        let mut folder = tokio::fs::read_dir(&path).await.map_err(failed)?;
        while let Some(entry) = folder.next_entry().await.map_err(failed)? {
            let kind = match entry.file_type().await {
                Ok(kind) if kind.is_symlink() => FileType::SymbolicLink,
                Ok(kind) if kind.is_dir() => FileType::Directory,
                Ok(kind) if kind.is_file() => FileType::File,
                _ => FileType::Unknown,
            };
            entries.push((entry.file_name().to_string_lossy().into_owned(), kind));
        }
        entries.sort_by(|(a, _), (b, _)| a.cmp(b));
        Ok(entries)
    }

    async fn file_stats(&self, files: &[String]) -> Result<IndexMap<String, FileStats>> {
        let mut stats = IndexMap::new();
        for file in files {
            // One that is gone must not hide the others.
            let Ok(metadata) = tokio::fs::metadata(uri::to_path(file)).await else { continue };
            let modified = metadata.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
            stats.insert(file.clone(), FileStats { size: metadata.len(), last_modified: i64::try_from(modified)? });
        }
        Ok(stats)
    }

    async fn remove_file(&self, uri: &str) -> Result<()> {
        let path = uri::to_path(uri);
        match tokio::fs::remove_file(&path).await {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(node_error(&error, &path)),
            _ => Ok(()),
        }
    }

    async fn show_virtual_file(&self, title: &str, contents: &str) -> Result<()> {
        self.editor.show_virtual_document(title, contents).await
    }

    async fn open_file(&self, path: &str) -> Result<()> {
        self.editor.show_document(ShowDocument { uri: path.into(), first_group: true, preview: Some(false), ..Default::default() }).await
    }

    async fn open_url(&self, url: &str) -> Result<()> {
        self.editor.open_external(url).await
    }

    async fn show_lines(&self, uri: &str, start_line: u32, end_line: u32) -> Result<()> {
        let line = |line| Position { line, character: 0 };
        let selection = Some(Range { start: line(start_line), end: line(end_line) });
        self.editor.show_document(ShowDocument { uri: uri.into(), selection, ..Default::default() }).await
    }

    async fn open_files(&self) -> Result<Vec<String>> {
        let is_code = |uri: &String| uri.starts_with("file:") || uri.starts_with("vscode-remote:");
        Ok(self.editor.tabs().await?.into_iter().flatten().map(|tab| tab.uri).filter(is_code).collect())
    }

    async fn current_file(&self) -> Result<Option<CurrentFile>> {
        self.editor.active_file().await
    }

    async fn pinned_files(&self) -> Result<Vec<String>> {
        let first = self.editor.tabs().await?.into_iter().next().unwrap_or_default();
        Ok(first.into_iter().filter(|tab| tab.pinned).map(|tab| tab.uri).collect())
    }

    async fn clipboard_content(&self) -> Result<ClipboardContent> {
        let stored = self.editor.workspace_state(COPY_BUFFER_KEY).await?.and_then(|state| serde_json::from_str(&state).ok());
        Ok(stored.unwrap_or_else(|| ClipboardContent { text: String::new(), copied_at: "1900-01-01T00:00:00.000Z".into() }))
    }

    async fn show_toast(&self, kind: ToastType, message: &str, actions: &[String]) -> Result<Option<String>> {
        if kind != ToastType::Error {
            return self.editor.notify(kind, message, actions).await;
        }
        let show_log = TEXTS.t("ide.showLog");
        if self.editor.notify(kind, message, std::slice::from_ref(&show_log)).await? == Some(show_log) {
            self.editor.show_log().await?;
        }
        Ok(None)
    }

    fn on_did_change_active_text_editor(&self, callback: Arc<dyn Fn(String) + Send + Sync>) {
        self.editor.on_did_change_active_file(callback);
    }

    async fn run_command(&self, command: &str, options: TerminalOptions) -> Result<()> {
        self.editor.run_in_terminal(command, options).await
    }

    async fn terminal_contents(&self) -> Result<String> {
        Ok(self.editor.terminal_text().await?.map(|text| crate::terminal::last_command(&text)).unwrap_or_default())
    }

    async fn search_results(&self, query: &str, options: SearchOptions) -> Result<String> {
        ripgrep::search(&self.ripgrep, &self.folders().await?, query, &options, ripgrep::time_limit()).await
    }

    async fn subprocess(&self, command: &str, cwd: Option<&str>) -> Result<(String, String)> {
        let cwd = match cwd.filter(|cwd| !cwd.is_empty()) {
            Some(cwd) => Some(uri::to_path(cwd)),
            None => self.editor.workspace_folders().await?.into_iter().next(),
        };
        let result = exec(command, cwd.as_deref()).await;
        if let Err(error) = &result {
            LOG.debug(format!("Command failed: {command}: {error:#}"));
        }
        result
    }

    async fn diff(&self, include_unstaged: bool) -> Result<Vec<String>> {
        Ok(git::file_diffs(&self.git_roots().await?, include_unstaged).await)
    }

    async fn git_changed_files(&self) -> Result<Vec<GitChangedFile>> {
        Ok(git::changed_files(&self.git_roots().await?, &self.workspace_dirs().await?).await)
    }

    async fn branch(&self, dir: &str) -> Result<String> {
        Ok(git::branch(&uri::to_path(dir)).await)
    }

    async fn repo_name(&self, dir: &str) -> Result<Option<String>> {
        Ok(git::repo_name(&uri::to_path(dir)).await)
    }

    async fn git_root_path(&self, dir: &str) -> Result<Option<String>> {
        Ok(git::root(&uri::to_path(dir)).await.map(|root| uri::editor_uri(&root)))
    }

    async fn git_status_porcelain(&self) -> Result<Option<String>> {
        git::status_porcelain(&self.git_roots().await?).await
    }

    async fn git_diff_cached(&self, cached: bool) -> Result<Option<Vec<String>>> {
        let mut diffs = Vec::new();
        for root in self.git_roots().await? {
            diffs.push(git::diff(&root, cached).await?);
        }
        Ok((!diffs.is_empty()).then_some(diffs))
    }

    async fn problems(&self, uri: Option<&str>) -> Result<Vec<Problem>> {
        if uri.is_some_and(|uri| !uri.is_empty()) {
            return self.editor.problems(uri).await;
        }
        let open = self.open_files().await?;
        if open.is_empty() {
            return Ok(Vec::new());
        }
        let mut problems = self.editor.problems(None).await?;
        problems.retain(|problem| open.iter().any(|file| uri::equal(file, &problem.filepath)));
        Ok(problems)
    }

    async fn goto_definition(&self, location: Location) -> Result<Vec<RangeInFile>> {
        Ok(self.locations("_executeDefinitionProvider", &location).await)
    }

    async fn goto_implementation(&self, location: Location) -> Result<Vec<RangeInFile>> {
        Ok(self.locations("_executeImplementationProvider", &location).await)
    }

    async fn find_references(&self, location: Location) -> Result<Vec<RangeInFile>> {
        Ok(self.locations("_executeReferenceProvider", &location).await)
    }

    async fn hover(&self, location: Location) -> Result<Option<String>> {
        let hovers = self.language("_executeHoverProvider", &location).await;
        let contents = hovers.as_array().into_iter().flatten().filter_map(|hover| hover["contents"].as_array()).flatten();
        let parts: Vec<&str> = contents.filter_map(|content| content.as_str().or_else(|| content["value"].as_str())).collect();
        Ok((!parts.is_empty()).then(|| parts.join("\n\n")))
    }

    async fn document_symbols(&self, filepath: &str) -> Result<Vec<LspSymbol>> {
        const COMMAND: &str = "_executeDocumentSymbolProvider";
        let symbols = found(COMMAND, self.editor.language_command(COMMAND, &file_uri(filepath), None).await);
        Ok(symbols.as_array().into_iter().flatten().filter_map(document_symbol).collect())
    }

    async fn workspace_symbols(&self, query: &str) -> Result<Vec<LspSymbol>> {
        let symbols = self.editor.workspace_symbols(query).await?;
        let wanted = |symbol: &&Value| symbol["kind"].as_u64().is_some_and(|kind| WORKSPACE_SYMBOL_KINDS.contains(&kind));
        let mut found: Vec<LspSymbol> = Vec::new();
        for symbol in symbols.iter().filter(wanted).filter_map(workspace_symbol) {
            // Two providers can give the same symbol.
            if !found.contains(&symbol) {
                found.push(symbol);
            }
            if found.len() == MAX_WORKSPACE_SYMBOLS {
                break;
            }
        }
        Ok(found)
    }

    async fn prepare_call_hierarchy(&self, location: Location) -> Result<Vec<CallHierarchyItem>> {
        let items = self.language("_executePrepareCallHierarchy", &location).await;
        Ok(items.as_array().into_iter().flatten().filter_map(call_item).collect())
    }

    async fn incoming_calls(&self, location: Location) -> Result<Vec<CallHierarchyCall>> {
        Ok(self.calls("_executeProvideIncomingCalls", &location).await)
    }

    async fn outgoing_calls(&self, location: Location) -> Result<Vec<CallHierarchyCall>> {
        Ok(self.calls("_executeProvideOutgoingCalls", &location).await)
    }

    async fn recipe_control(&self, request: RecipeControlRequest) -> Result<RecipeControlResult> {
        let window = self.window().context("The window is closed")?;
        let connection = window.connection.as_ref().context("The window has no agent")?;
        Ok(connection.recipes.control(request).await)
    }

    async fn run_post_edit_verification(&self, request: PostEditVerification) -> Result<Vec<ContextItem>> {
        Ok(match self.window() {
            Some(window) => window.verify_edit(request).await,
            None => Vec::new(),
        })
    }

    fn checkpoints(&self) -> Option<Arc<dyn WorkspaceCheckpoints>> {
        Some(self.window()?.checkpoints.manager.clone())
    }

    async fn debug_locals(&self, thread_index: usize) -> Result<String> {
        debug::mentioned_locals(&self.editor, thread_index as i64).await
    }

    async fn call_stack_sources(&self, thread_index: usize, stack_depth: usize) -> Result<Vec<String>> {
        Ok(debug::call_stack_sources(&*self.editor, thread_index as i64, stack_depth).await)
    }

    async fn available_threads(&self) -> Result<Vec<DebugThread>> {
        let mut threads = self.editor.debug_session().await?.map(|session| session.stopped_threads).unwrap_or_default();
        threads.sort_by_key(|thread| thread.id);
        Ok(threads)
    }

    async fn debug_control(&self, request: DebugControlRequest) -> Result<DebugControlResult> {
        debug::control(&*self.editor, request).await
    }

    async fn read_secrets(&self, keys: &[String]) -> Result<IndexMap<String, String>> {
        let mut secrets = IndexMap::new();
        for key in keys {
            if let Some(value) = self.secrets.get(key).await? {
                secrets.insert(key.clone(), value);
            }
        }
        Ok(secrets)
    }

    async fn write_secrets(&self, secrets: IndexMap<String, String>) -> Result<()> {
        for (key, value) in secrets {
            self.secrets.store(&key, &value).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::Tab;
    use crate::testing::FakeEditor;
    use knox_util::testing::TempDir;
    use serde_json::json;
    use std::sync::Mutex;

    fn ide(editor: FakeEditor) -> (EditorIde, Arc<FakeEditor>) {
        let editor = Arc::new(editor);
        let secrets = Arc::new(SecretStorage::new(PathBuf::from("/nonexistent"), editor.clone()));
        let ripgrep = std::env::var_os("KNOX_TEST_RG").map(PathBuf::from).unwrap_or_default();
        (EditorIde::new(editor.clone(), secrets, ripgrep), editor)
    }

    fn at(line: u32, character: u32) -> Position {
        Position { line, character }
    }

    fn folders(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn the_folder_of_the_active_file_leads() {
        let order = |names: &[&str], active: Option<&str>| active_folder_first(folders(names), active.map(Path::new));
        assert_eq!(order(&["/work/a"], Some("/work/a/x.ts")), folders(&["/work/a"]));
        assert_eq!(order(&["/work/a", "/work/b"], None), folders(&["/work/a", "/work/b"]));
        assert_eq!(order(&["/work/a", "/work/b"], Some("/work/b/src/x.ts")), folders(&["/work/b", "/work/a"]));
        assert_eq!(order(&["/work/a", "/work/b"], Some("/work/a/src/x.ts")), folders(&["/work/a", "/work/b"]));
        assert_eq!(order(&["/work/a", "/work/b", "/work/a/pkg"], Some("/work/a/pkg/x.ts")), folders(&["/work/a/pkg", "/work/a", "/work/b"]));
        assert_eq!(order(&["/work/a", "/work/b"], Some("/tmp/x.ts")), folders(&["/work/a", "/work/b"]));
        // Not a folder of the same start.
        assert_eq!(order(&["/work/a", "/work/b"], Some("/work/bc/x.ts")), folders(&["/work/a", "/work/b"]));
    }

    #[test]
    fn a_range_is_whole_lines_and_the_start_of_the_last() {
        let text = "one\ntwo\nthree";
        assert_eq!(lines_of(text, Range { start: at(0, 2), end: at(2, 2) }), "one\ntwo\nth");
        assert_eq!(lines_of(text, Range { start: at(1, 0), end: at(1, 2) }), "tw");
        assert_eq!(lines_of(text, Range { start: at(1, 0), end: at(9, 0) }), "two\nthree");
        assert_eq!(lines_of(text, Range { start: at(7, 0), end: at(9, 0) }), "");
    }

    #[tokio::test]
    async fn reads_files_from_the_editor_then_from_disk() {
        let dir = TempDir::new("ide-read");
        let file = |name: &str| uri::editor_uri(&dir.path().join(name));
        let (ide, editor) = ide(FakeEditor::default());
        std::fs::write(dir.path().join("a.txt"), "\u{feff}disk").unwrap();
        assert_eq!(ide.read_file(&file("a.txt")).await.unwrap(), "disk");
        editor.documents.lock().unwrap().insert(file("a.txt"), "unsaved".into());
        assert_eq!(ide.read_file(&file("a.txt")).await.unwrap(), "unsaved");

        assert!(ide.read_file(&file("none")).await.unwrap_err().to_string().starts_with("ENOENT"));
        std::fs::write(dir.path().join("long"), "x".repeat(150_000)).unwrap();
        assert_eq!(ide.read_file(&file("long")).await.unwrap().len(), 100_000);
        std::fs::write(dir.path().join("huge"), "x".repeat(1_000_001)).unwrap();
        assert!(ide.read_file(&file("huge")).await.unwrap_err().to_string().ends_with("is 1000001 bytes (max 1000000)"));
        std::fs::write(dir.path().join("n.ipynb"), r##"{"cells":[{"source":["# a\n","b"]},{"source":"c"}]}"##).unwrap();
        assert_eq!(ide.read_file(&file("n.ipynb")).await.unwrap(), "# a\nb\n\nc");
    }

    #[tokio::test]
    async fn writes_through_the_editor_or_to_a_new_folder() {
        let dir = TempDir::new("ide-write");
        let (ide, editor) = ide(FakeEditor::default());
        let path = dir.path().join("new/deep/a.txt");
        let file = uri::editor_uri(&path);
        ide.write_file(&file, "one").await.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one");
        editor.documents.lock().unwrap().insert(file.clone(), "one".into());
        ide.write_file(&file, "two").await.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one");
        assert_eq!(ide.read_file(&file).await.unwrap(), "two");

        let blocked = uri::editor_uri(&path.join("below-a-file"));
        assert!(ide.write_file(&blocked, "x").await.unwrap_err().to_string().contains("after 1 attempts"));
        ide.remove_file(&file).await.unwrap();
        ide.remove_file(&file).await.unwrap();
        assert!(!ide.file_exists(&file).await.unwrap());
    }

    /// `@search` and the automatic context ask the editor, not the tools.
    #[tokio::test]
    async fn searches_the_files_of_every_folder() {
        let (one, two) = (TempDir::new("ide-search-one"), TempDir::new("ide-search-two"));
        std::fs::write(one.path().join("a.rs"), "fn needle_one() {}\n").unwrap();
        std::fs::write(two.path().join("b.rs"), "fn needle_two() {}\n").unwrap();
        std::fs::write(two.path().join("c.rs"), "fn other() {}\n").unwrap();
        let folders = vec![one.path().to_path_buf(), two.path().to_path_buf()];
        let (ide, _) = ide(FakeEditor { folders, ..FakeEditor::default() });
        if tokio::process::Command::new(if ide.ripgrep.as_os_str().is_empty() { Path::new("rg") } else { &ide.ripgrep })
            .arg("--version")
            .output()
            .await
            .is_err()
        {
            assert!(std::env::var_os("KNOX_REQUIRE_TEST_RG").is_none(), "no ripgrep");
            return eprintln!("skipped: no ripgrep on the PATH, and KNOX_TEST_RG is not set");
        }
        let found = ide.search_results("needle_", SearchOptions::default()).await.unwrap();
        assert!(["a.rs", "needle_one", "b.rs", "needle_two"].iter().all(|text| found.contains(text)) && !found.contains("other"), "{found}");
        let names = SearchOptions { output_mode: Some("files_with_matches".into()), ..SearchOptions::default() };
        let found = ide.search_results("needle_two", names).await.unwrap();
        assert!(found.contains("b.rs") && !found.contains("a.rs"), "{found}");
    }

    #[tokio::test]
    async fn lists_folders_and_files() {
        let dir = TempDir::new("ide-list");
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("b"), "12").unwrap();
        let (ide, _) = ide(FakeEditor::default());
        let root = uri::editor_uri(dir.path());
        assert_eq!(ide.list_dir(&root).await.unwrap(), [("b".to_string(), FileType::File), ("src".to_string(), FileType::Directory)]);
        assert!(ide.list_dir(&format!("{root}/none")).await.is_err());
        let stats = ide.file_stats(&[format!("{root}/none"), format!("{root}/b")]).await.unwrap();
        assert_eq!(stats.keys().collect::<Vec<_>>(), [&format!("{root}/b")]);
        assert_eq!(stats[0].size, 2);
    }

    #[tokio::test]
    async fn converts_what_the_language_providers_give() {
        let uri = json!({ "scheme": "file", "path": "/w/a b.rs" });
        let span = json!({ "startLineNumber": 3, "startColumn": 1, "endLineNumber": 4, "endColumn": 5 });
        let item = json!({ "name": "f", "kind": 11, "uri": uri, "range": span, "selectionRange": span });
        let (ide, editor) = ide(FakeEditor {
            language: [
                ("_executeDefinitionProvider", json!([{ "uri": uri, "range": span }, {}])),
                ("_executeHoverProvider", json!([{ "contents": [{ "value": "one" }, "two"] }, { "contents": [{ "value": "three" }] }])),
                (
                    "_executeDocumentSymbolProvider",
                    json!([{ "name": "A", "kind": 4, "detail": "", "range": span, "selectionRange": span, "children": [{ "name": "b", "kind": 5 }] }]),
                ),
                ("_executePrepareCallHierarchy", json!([item])),
                ("_executeProvideIncomingCalls", json!([{ "from": item, "fromRanges": [span] }])),
            ]
            .into(),
            symbols: vec![
                json!({ "name": "file", "kind": 0, "location": { "uri": uri, "range": span } }),
                json!({ "name": "S", "kind": 22, "location": { "uri": uri, "range": span } }),
                json!({ "name": "S", "kind": 22, "location": { "uri": uri, "range": span } }),
            ],
            ..Default::default()
        });
        let place = || Location { filepath: "/w/a b.rs".into(), position: at(1, 2) };
        let range = Range { start: at(2, 0), end: at(3, 4) };
        assert_eq!(ide.goto_definition(place()).await.unwrap(), [RangeInFile { filepath: "file:///w/a%20b.rs".into(), range }]);
        assert_eq!(editor.asked.lock().unwrap()[0], ("_executeDefinitionProvider".into(), "file:///w/a%20b.rs".into(), Some(at(1, 2))));
        assert_eq!(ide.hover(place()).await.unwrap().as_deref(), Some("one\n\ntwo\n\nthree"));
        let symbols = ide.document_symbols("file:///w/a.rs").await.unwrap();
        assert_eq!((symbols[0].name.as_str(), symbols[0].range, symbols[0].children.as_ref().unwrap()[0].name.as_str()), ("A", Some(range), "b"));
        let symbols = ide.workspace_symbols("s").await.unwrap();
        assert_eq!(symbols.iter().map(|symbol| symbol.name.as_str()).collect::<Vec<_>>(), ["S"]);
        let calls = ide.incoming_calls(place()).await.unwrap();
        assert_eq!((calls[0].from.as_ref().unwrap().name.as_str(), &calls[0].from_ranges), ("f", &vec![range]));
        // A provider that fails gives nothing.
        assert!(ide.find_references(place()).await.unwrap().is_empty());
        assert!(ide.outgoing_calls(place()).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn problems_without_a_file_are_those_of_open_files() {
        let problem = |file: &str| Problem { filepath: file.into(), range: Range::default(), message: "m".into(), severity: None };
        let tab = |uri: &str, pinned| Tab { uri: uri.into(), pinned };
        let (ide, _) = ide(FakeEditor {
            tabs: vec![vec![tab("file:///w/a.rs", true), tab("untitled:Untitled-1", false)], vec![tab("file:///w/c.rs", true)]],
            problems: vec![problem("file:///w/a.rs"), problem("file:///w/b.rs")],
            ..Default::default()
        });
        assert_eq!(ide.problems(None).await.unwrap(), [problem("file:///w/a.rs")]);
        assert_eq!(ide.problems(Some("file:///w/b.rs")).await.unwrap(), [problem("file:///w/b.rs")]);
        assert_eq!(ide.open_files().await.unwrap(), ["file:///w/a.rs", "file:///w/c.rs"]);
        assert_eq!(ide.pinned_files().await.unwrap(), ["file:///w/a.rs"]);
    }

    #[tokio::test]
    async fn an_error_offers_the_log() {
        let (ide, editor) = ide(FakeEditor { pressed: Some("Show Log".into()), ..Default::default() });
        assert_eq!(ide.show_toast(ToastType::Error, "bad", &["Retry".into()]).await.unwrap(), None);
        assert_eq!(*editor.logs_shown.lock().unwrap(), 1);
        assert_eq!(ide.show_toast(ToastType::Info, "hi", &["Show Log".into()]).await.unwrap().as_deref(), Some("Show Log"));
        assert_eq!(*editor.logs_shown.lock().unwrap(), 1);
        let toasts = editor.toasts.lock().unwrap();
        assert_eq!((&toasts[0].2, &toasts[1].2), (&vec!["Show Log".to_string()], &vec!["Show Log".to_string()]));
    }

    #[tokio::test]
    async fn settings_follow_their_defaults() {
        let settings = [
            ("knoxchat.jev.enabled", json!(true)),
            ("knoxchat.verifyCommand", json!(" make \n")),
            ("knoxchat.verifyMode", json!("command")),
            ("knoxchat.networkAllowlist", json!(["a.example"])),
        ];
        let (ide, editor) = ide(FakeEditor { settings: Mutex::new(settings.into()), ..Default::default() });
        let settings = ide.ide_settings().await.unwrap();
        assert!(!settings.is_workspace_verify_command);
        editor.workspace_settings.lock().unwrap().push("knoxchat.verifyCommand".into());
        assert!(ide.ide_settings().await.unwrap().is_workspace_verify_command);
        assert_eq!(
            (settings.jev_enabled, settings.memory_brain_enabled, settings.defer_tools, settings.org_enabled),
            (Some(true), Some(true), Some(true), Some(false))
        );
        assert_eq!((settings.agent_verify_command.as_deref(), settings.agent_verify_mode), (Some("make"), Some(VerifyMode::Command)));
        assert_eq!((settings.network_allowlist, settings.network_mode, settings.jev_model), (Some(vec!["a.example".into()]), None, None));
    }

    #[tokio::test]
    async fn the_copy_buffer_is_empty_at_first() {
        let (first, _) = ide(FakeEditor::default());
        assert_eq!(first.clipboard_content().await.unwrap(), ClipboardContent { text: String::new(), copied_at: "1900-01-01T00:00:00.000Z".into() });
        let state = [(COPY_BUFFER_KEY, r#"{"text":"hello","copiedAt":"2026-09-27T00:00:00.000Z"}"#.to_string())];
        let (second, _) = ide(FakeEditor { state: state.into(), ..Default::default() });
        assert_eq!(second.clipboard_content().await.unwrap().text, "hello");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runs_commands_in_the_first_folder() {
        let dir = TempDir::new("ide-exec");
        let folder = knox_util::paths::real(dir.path()).unwrap();
        let (ide, _) = ide(FakeEditor { folders: vec![folder.clone()], ..Default::default() });
        assert_eq!(ide.subprocess("pwd; echo x >&2", None).await.unwrap(), (format!("{}\n", folder.display()), "x\n".into()));
        assert_eq!(ide.subprocess("pwd", Some("file:///")).await.unwrap().0, "/\n");
        assert_eq!(ide.subprocess("echo ' no ' >&2; exit 3", None).await.unwrap_err().to_string(), "no");
        assert_eq!(ide.subprocess("exit 3", None).await.unwrap_err().to_string(), "Command failed: exit 3");
    }
}
