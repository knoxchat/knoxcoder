// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What tests of tools need: files in memory, a model with prepared answers, and a context of both. Other crates get it with the feature
//! `testing`.
#![expect(clippy::unwrap_used, reason = "only tests use this")]

use crate::child::{ChildAgents, ChildOutcome, ChildTask, StoppedReason};
use crate::context::{ParentRights, Services, ToolContext, ToolEvents};
use crate::events::ToolEvent;
use crate::layer::{IdeLayer, Layered};
use crate::staged::text_in;
use crate::tool::{Args, BuiltinTool};
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use futures::future::BoxFuture;
use knox_shell::jobs::ShellJobs;
use knox_types::checkpoint::*;
use knox_types::{
    CancellationToken, ChatMessage, ChatStream, CheckpointCipher, CompletionOptions, ContextItem, CurrentFile, FileType, Ide, IdeSettings, Llm,
    ModelDescription, PostEditVerification, Range, TextStream, ToastType, Tool, WorkspaceCheckpoints,
};
use knox_util::fs_ide::FileSystemIde;
use knox_util::testing::{GlobalDir, TempDir};
use knox_util::uri;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::{Mutex as AsyncMutex, MutexGuard};

/// The workspace of [`MemoryIde`]. There is no such folder on disk.
pub const WORKSPACE: &str = "file:///ws";

/// Files in memory by URI, in the folder [`WORKSPACE`]. Everything else is a plain [`FileSystemIde`].
pub struct MemoryIde {
    rest: Arc<dyn Ide>,
    files: Mutex<BTreeMap<String, String>>,
    /// `write URI`, `remove URI`, `open URI` and `verify TOOL PATH`, as they happened.
    log: Mutex<Vec<String>>,
    /// Writing or removing this file fails with this message.
    failure: Mutex<Option<(String, String)>>,
    current: Mutex<Option<String>>,
    /// What [`Ide::run_post_edit_verification`] answers.
    pub verification: Mutex<Vec<ContextItem>>,
    pub checkpoints: Mutex<Option<Arc<TestCheckpoints>>>,
    /// What [`Ide::diff`] answers, with changes that are not staged and without.
    pub diff: Mutex<[Vec<String>; 2]>,
    pub settings: Mutex<IdeSettings>,
}

pub type TestIde = Layered<MemoryIde>;

impl MemoryIde {
    pub fn with<const N: usize>(files: [(&str, &str); N]) -> Arc<TestIde> {
        Self::over(Arc::new(FileSystemIde::new(WORKSPACE)), files)
    }

    pub fn over<const N: usize>(rest: Arc<dyn Ide>, files: [(&str, &str); N]) -> Arc<TestIde> {
        let files = files.into_iter().map(|(uri, text)| (uri.to_string(), text.to_string())).collect();
        Arc::new(Layered(Self {
            rest,
            files: Mutex::new(files),
            log: Mutex::default(),
            failure: Mutex::default(),
            current: Mutex::default(),
            verification: Mutex::default(),
            checkpoints: Mutex::default(),
            diff: Mutex::default(),
            settings: Mutex::default(),
        }))
    }

    pub fn text(&self, uri: &str) -> Option<String> {
        self.files.lock().unwrap().get(uri).cloned()
    }

    pub fn put(&self, uri: &str, text: &str) {
        self.files.lock().unwrap().insert(uri.into(), text.into());
    }

    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    pub fn fail(&self, uri: &str, message: &str) {
        *self.failure.lock().unwrap() = Some((uri.into(), message.into()));
    }

    /// The file in the active editor.
    pub fn show(&self, uri: &str) {
        *self.current.lock().unwrap() = Some(uri.into());
    }

    fn change(&self, what: &str, uri: &str) -> Result<()> {
        self.log.lock().unwrap().push(format!("{what} {uri}"));
        match &*self.failure.lock().unwrap() {
            Some((failing, message)) if failing == uri => bail!("{message}"),
            _ => Ok(()),
        }
    }
}

#[async_trait]
impl IdeLayer for MemoryIde {
    fn inner(&self) -> &Arc<dyn Ide> {
        &self.rest
    }
    async fn file_exists(&self, uri: &str) -> Result<bool> {
        let folder = format!("{}/", uri.trim_end_matches('/'));
        Ok(self.files.lock().unwrap().keys().any(|file| file == uri || file.starts_with(&folder)))
    }
    async fn read_file(&self, uri: &str) -> Result<String> {
        self.text(uri).ok_or_else(|| anyhow!("ENOENT: no such file or directory, open '{uri}'"))
    }
    async fn read_range_in_file(&self, uri: &str, range: Range) -> Result<String> {
        Ok(text_in(&self.read_file(uri).await?, range))
    }
    async fn write_file(&self, uri: &str, contents: &str) -> Result<()> {
        self.change("write", uri)?;
        self.files.lock().unwrap().insert(uri.into(), contents.into());
        Ok(())
    }
    async fn remove_file(&self, uri: &str) -> Result<()> {
        self.change("remove", uri)?;
        self.files.lock().unwrap().remove(uri);
        Ok(())
    }
    async fn ide_settings(&self) -> Result<IdeSettings> {
        Ok(self.settings.lock().unwrap().clone())
    }
    async fn save_file(&self, _uri: &str) -> Result<()> {
        Ok(())
    }
    async fn show_toast(&self, kind: ToastType, message: &str, _actions: &[String]) -> Result<Option<String>> {
        self.log.lock().unwrap().push(format!("toast {kind:?} {message}"));
        Ok(None)
    }
    async fn open_file(&self, uri: &str) -> Result<()> {
        self.log.lock().unwrap().push(format!("open {uri}"));
        Ok(())
    }
    async fn list_dir(&self, dir: &str) -> Result<Vec<(String, FileType)>> {
        let folder = format!("{}/", dir.trim_end_matches('/'));
        let files = self.files.lock().unwrap();
        let mut entries: Vec<(String, FileType)> = Vec::new();
        for rest in files.keys().filter_map(|uri| uri.strip_prefix(&folder)) {
            let (name, kind) = rest.split_once('/').map_or((rest, FileType::File), |(name, _)| (name, FileType::Directory));
            if !entries.iter().any(|(known, _)| known == name) {
                entries.push((name.into(), kind));
            }
        }
        if entries.is_empty() { Err(anyhow!("ENOTDIR: not a directory, scandir '{dir}'")) } else { Ok(entries) }
    }
    async fn diff(&self, include_unstaged: bool) -> Result<Vec<String>> {
        let [all, staged] = self.diff.lock().unwrap().clone();
        Ok(if include_unstaged { all } else { staged })
    }
    async fn run_post_edit_verification(&self, request: PostEditVerification) -> Result<Vec<ContextItem>> {
        self.log.lock().unwrap().push(format!("verify {} {}", request.tool_name, request.file_path.unwrap_or_default()));
        Ok(self.verification.lock().unwrap().clone())
    }
    fn checkpoints(&self) -> Option<Arc<dyn WorkspaceCheckpoints>> {
        self.checkpoints.lock().unwrap().clone().map(|checkpoints| checkpoints as _)
    }
    async fn current_file(&self) -> Result<Option<CurrentFile>> {
        let current = self.current.lock().unwrap().clone();
        Ok(current.map(|path| CurrentFile { is_untitled: false, contents: self.text(&path).unwrap_or_default(), path, cursor_line: None }))
    }
}

/// A model that gives prepared answers and remembers what it was asked.
#[derive(Default)]
pub struct TestLlm {
    pub description: ModelDescription,
    pub answers: Mutex<VecDeque<String>>,
    pub prompts: Mutex<Vec<String>>,
    /// Those of the last prompt.
    pub options: Mutex<CompletionOptions>,
}

impl TestLlm {
    pub fn with<const N: usize>(answers: [&str; N]) -> Arc<Self> {
        Arc::new(Self { answers: Mutex::new(answers.map(Into::into).into()), ..Self::default() })
    }
}

#[async_trait]
impl Llm for TestLlm {
    fn description(&self) -> &ModelDescription {
        &self.description
    }
    fn unique_id(&self) -> &str {
        "test"
    }
    fn context_length(&self) -> u64 {
        128_000
    }
    async fn stream_chat(&self, _: Vec<ChatMessage>, _: CancellationToken, _: CompletionOptions) -> Result<ChatStream> {
        bail!("not prepared")
    }
    async fn stream_complete(&self, _: String, _: CancellationToken, _: CompletionOptions) -> Result<TextStream> {
        bail!("not prepared")
    }
    async fn chat(&self, messages: Vec<ChatMessage>, cancel: CancellationToken, options: CompletionOptions) -> Result<ChatMessage> {
        let prompt = serde_json::to_string(&messages)?;
        Ok(ChatMessage::assistant(self.complete(prompt, cancel, options).await?))
    }
    async fn complete(&self, prompt: String, _: CancellationToken, options: CompletionOptions) -> Result<String> {
        *self.options.lock().unwrap() = options;
        self.prompts.lock().unwrap().push(prompt);
        self.answers.lock().unwrap().pop_front().ok_or_else(|| anyhow!("no answer left"))
    }
    async fn list_models(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    fn count_tokens(&self, text: &str) -> usize {
        text.len() / 4
    }
    fn supports_images(&self) -> bool {
        false
    }
    fn supports_completions(&self) -> bool {
        true
    }
    fn supports_prefill(&self) -> bool {
        true
    }
}

/// Checkpoints that remember which calls they got. Those that are not about a call of a tool have prepared answers.
#[derive(Default)]
pub struct TestCheckpoints {
    /// The answer of `before_risky_tool`.
    pub before_risky_tool: Option<String>,
    /// There is no room for the checkpoint of a turn.
    pub is_full: bool,
    pub answers: Mutex<VecDeque<Value>>,
    pub calls: Mutex<Vec<String>>,
}

impl TestCheckpoints {
    fn saw(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }
}

macro_rules! checkpoints_without {
    ($(async fn $name:ident($($arg:ident: $type:ty),*) -> $result:ty;)*) => {
        #[async_trait]
        impl WorkspaceCheckpoints for TestCheckpoints {
            async fn before_risky_tool(&self, tool_name: &str, session_id: Option<&str>, turn_id: Option<&str>) -> Result<Option<String>> {
                self.saw(format!("before_risky_tool {tool_name} {} {}", session_id.unwrap_or("-"), turn_id.unwrap_or("-")));
                Ok(self.before_risky_tool.clone())
            }
            async fn ensure_turn_checkpoint(&self, session_id: &str, turn_id: &str, tool_name: &str) -> Result<Option<String>> {
                self.saw(format!("ensure_turn_checkpoint {tool_name} {session_id} {turn_id}"));
                anyhow::ensure!(!self.is_full, "No space left");
                Ok(Some("cp-turn-1".into()))
            }
            async fn capture_before(&self, _: &str, _: &Value) -> Result<Option<String>> {
                self.saw("capture_before".into());
                Ok(Some("before-1".into()))
            }
            async fn record_after(&self, _: &str, _: &Value, before_id: Option<&str>, commit: bool) -> Result<()> {
                self.saw(format!("record_after {} {commit}", before_id.unwrap_or("-")));
                Ok(())
            }
            async fn cipher(&self) -> Result<Option<Arc<dyn CheckpointCipher>>> {
                Ok(None)
            }
            $(async fn $name(&self, $($arg: $type),*) -> Result<$result> {
                self.saw(format!("{} {}", stringify!($name), json!([$($arg),*])));
                let answer = self.answers.lock().unwrap().pop_front().ok_or_else(|| anyhow!("not prepared"))?;
                Ok(serde_json::from_value(answer)?)
            })*
        }
    };
}

checkpoints_without! {
    async fn list(limit: Option<usize>) -> Vec<CheckpointSummary>;
    async fn create(description: Option<&str>, session_id: Option<&str>) -> Option<String>;
    async fn delete(checkpoint_id: &str) -> CheckpointOutcome;
    async fn set_label(checkpoint_id: &str, label: &str) -> bool;
    async fn pin(checkpoint_id: &str, pinned: bool) -> CheckpointOutcome;
    async fn restore(request: RestoreRequest) -> RestoreResult;
    async fn preview_restore(checkpoint_id: &str) -> Option<RestorePreview>;
    async fn diff(request: DiffRequest) -> Option<CheckpointDiffSummary>;
    async fn create_branch(request: CreateBranchRequest) -> BranchResult;
    async fn switch_branch(branch_id: Option<&str>, name: Option<&str>) -> BranchResult;
    async fn checkout(checkpoint_id: &str) -> CheckoutResult;
    async fn cherry_pick(checkpoint_id: &str) -> ApplyResult;
    async fn revert(checkpoint_id: &str) -> ApplyResult;
    async fn continue_merge() -> ApplyResult;
    async fn abort_merge() -> CheckpointOutcome;
    async fn stash(message: Option<&str>) -> StashResult;
    async fn stashes() -> Vec<StashSummary>;
    async fn pop_stash(stash_id: Option<&str>) -> ApplyResult;
    async fn file_history(path: &str, follow: bool) -> Vec<FileHistoryEntry>;
    async fn blame(path: &str, at_checkpoint_id: Option<&str>) -> BlameResult;
    async fn start_bisect(bad_id: &str, good_id: Option<&str>) -> BisectResult;
    async fn mark_bisect(verdict: BisectVerdict) -> BisectResult;
    async fn run_bisect(command: &str) -> BisectResult;
    async fn reset_bisect() -> CheckpointOutcome;
    async fn export_patch(checkpoint_id: &str) -> PatchExport;
    async fn apply_patch(patch: &str) -> ApplyResult;
    async fn materialize_worktree(checkpoint_id: &str) -> WorktreeResult;
    async fn worktrees() -> Vec<WorktreeSummary>;
    async fn remove_worktree(worktree_id: &str) -> CheckpointOutcome;
    async fn create_landing(request: LandingCheckpointRequest) -> LandingCheckpointResult;
    async fn restore_landing(root: &str, checkpoint_id: &str, paths: &[String]) -> CheckpointOutcome;
    async fn put_blobs(root: &str, contents: &[String]) -> ();
    async fn read_blob(root: &str, hash: &str) -> Option<Vec<u8>>;
}

/// Keeps the events of the calls.
#[derive(Default)]
pub struct TestEvents(pub Mutex<Vec<ToolEvent>>);

#[async_trait]
impl ToolEvents for TestEvents {
    async fn record(&self, event: ToolEvent) {
        self.0.lock().unwrap().push(event);
    }
}

/// A parent that may do everything.
struct AllRights;

#[async_trait]
impl ParentRights for AllRights {
    fn offers(&self, _: &Tool) -> bool {
        true
    }

    async fn allows(&self, _: &Tool, _: &Value, _: &ToolContext) -> Result<bool> {
        Ok(true)
    }
}

/// A context without services.
pub fn context(ide: Arc<dyn Ide>) -> ToolContext {
    ToolContext { parent_rights: Some(Arc::new(AllRights)), ..ToolContext::new(ide, TestLlm::with([]), Arc::new(Services::default())) }
}

pub fn args(value: Value) -> Args {
    let Value::Object(args) = value else { panic!("arguments are an object") };
    args
}

/// Runs a tool as the pipeline does after its checks: with the names of the schema and clean paths.
pub async fn run(tool: &dyn BuiltinTool, raw: Value, cx: &ToolContext) -> Result<Vec<ContextItem>> {
    let normal = crate::args::normalize(Some(tool), args(raw), &cx.options);
    tool.run(normal, cx).await
}

type RunChild = dyn Fn(ChildTask, ToolContext) -> BoxFuture<'static, Result<ChildOutcome>> + Send + Sync;

/// A loop for child agents that a test writes.
pub struct TestChildren {
    pub project: String,
    pub memories: Option<String>,
    /// What each child was given.
    pub tasks: Mutex<Vec<(ChildTask, ToolContext)>>,
    run: Box<RunChild>,
}

impl TestChildren {
    pub fn new<F: Future<Output = Result<ChildOutcome>> + Send + 'static>(run: impl Fn(ChildTask, ToolContext) -> F + Send + Sync + 'static) -> Self {
        let run = Box::new(move |task, cx| Box::pin(run(task, cx)) as BoxFuture<'static, _>);
        Self { project: String::new(), memories: None, tasks: Mutex::default(), run }
    }
}

/// A child that is done.
pub fn child_says(summary: &str) -> ChildOutcome {
    ChildOutcome { stopped: StoppedReason::Completed, steps: 1, summary: summary.into(), build_errors: None }
}

#[async_trait]
impl ChildAgents for TestChildren {
    async fn project_context(&self, _: &str, _: &ToolContext) -> String {
        self.project.clone()
    }
    async fn memories(&self, _: &str, _: &ToolContext) -> Option<String> {
        self.memories.clone()
    }
    async fn run(&self, task: ChildTask, cx: &ToolContext) -> Result<ChildOutcome> {
        self.tasks.lock().unwrap().push((task.clone(), cx.clone()));
        (self.run)(task, cx.clone()).await
    }
}

/// A Git repository with one commit, on disk. Its editor runs commands.
pub struct TestRepo {
    dir: TempDir,
}

impl TestRepo {
    pub fn new<const N: usize>(files: [(&str, &str); N]) -> Self {
        let repo = Self { dir: TempDir::new("repo") };
        for (path, text) in files {
            repo.write(path, text);
        }
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.email", "test@knox.dev"]);
        repo.git(&["config", "user.name", "Knox Test"]);
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "--allow-empty", "-m", "init"]);
        repo
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn uri(&self, path: &str) -> String {
        uri::from_path(&self.path().join(path))
    }

    pub fn write(&self, path: &str, text: &str) {
        let path = self.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    pub fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.path().join(path)).ok()
    }

    pub fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git").args(args).current_dir(self.path()).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    /// Neither a worktree nor its branch.
    pub fn assert_no_worktrees(&self) {
        assert_eq!(self.git(&["worktree", "list"]).lines().count(), 1);
        assert_eq!(self.git(&["branch", "--format=%(refname:short)"]), "main\n");
    }

    pub fn ide(&self) -> Arc<dyn Ide> {
        Arc::new(Layered(DiskIde(Arc::new(FileSystemIde::new(uri::from_path(self.path()))))))
    }
}

pub fn git_in(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().into()
}

/// Files on disk; as with the editor, the folder of a new file need not be there. It runs commands in a shell.
pub struct DiskIde(Arc<dyn Ide>);

#[async_trait]
impl IdeLayer for DiskIde {
    fn inner(&self) -> &Arc<dyn Ide> {
        &self.0
    }
    async fn write_file(&self, uri: &str, contents: &str) -> Result<()> {
        if let Some(folder) = uri::to_path(uri).parent() {
            std::fs::create_dir_all(folder)?;
        }
        self.0.write_file(uri, contents).await
    }
    async fn subprocess(&self, command: &str, cwd: Option<&str>) -> Result<(String, String)> {
        let mut shell = if cfg!(windows) { tokio::process::Command::new("cmd") } else { tokio::process::Command::new("sh") };
        shell.args([if cfg!(windows) { "/C" } else { "-c" }, command]).kill_on_drop(true);
        if let Some(cwd) = cwd {
            shell.current_dir(uri::to_path(cwd));
        }
        let output = shell.output().await?;
        let [stdout, stderr] = [output.stdout, output.stderr].map(|text| String::from_utf8_lossy(&text).into_owned());
        if output.status.success() { Ok((stdout, stderr)) } else { Err(anyhow!("{}", stderr.trim())) }
    }
}

/// A folder on disk for tools that run programs. The jobs belong to the process, so one test at a time has them: they log to a folder of
/// this test, and what still runs is killed at its end.
pub struct Workshop {
    folder: TempDir,
    _global: GlobalDir,
    _turn: MutexGuard<'static, ()>,
}

impl Workshop {
    pub async fn new() -> Self {
        static TURN: LazyLock<AsyncMutex<()>> = LazyLock::new(AsyncMutex::default);
        let turn = TURN.lock().await;
        let workshop = Self { folder: TempDir::new("workshop"), _global: GlobalDir::new(), _turn: turn };
        std::fs::create_dir(workshop.dir()).unwrap();
        workshop
    }

    /// The workspace; the folder around it is empty and belongs to the test too.
    pub fn dir(&self) -> PathBuf {
        self.folder.path().join("ws")
    }

    /// Writes a file; one that starts with `#!` is a program.
    pub fn write(&self, path: impl AsRef<Path>, text: &str) {
        let file = self.dir().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        #[cfg(unix)]
        if text.starts_with("#!") {
            std::fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
    }

    pub fn read(&self, path: impl AsRef<Path>) -> Option<String> {
        std::fs::read_to_string(self.dir().join(path)).ok()
    }

    /// Makes the workspace a repository with a made-up identity, whatever the configuration of this machine, and commits its files.
    pub fn init_git(&self) {
        for args in [
            &["init", "-q", "-b", "main", "."][..],
            &["config", "user.email", "test@knox.dev"],
            &["config", "user.name", "Knox Test"],
            &["config", "commit.gpgsign", "false"],
        ] {
            self.git(args);
        }
        self.commit("init");
    }

    pub fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    /// What `git` prints in the workspace, without the space around it.
    pub fn git(&self, args: &[&str]) -> String {
        git_in(&self.dir(), args)
    }

    /// An editor on this machine over the workspace.
    pub fn ide(&self) -> Layered<DiskIde> {
        Layered(DiskIde(Arc::new(FileSystemIde::new(uri::from_path(&self.dir())).with_remote_name("local"))))
    }

    pub fn context(&self) -> ToolContext {
        context(Arc::new(self.ide()))
    }
}

impl Drop for Workshop {
    fn drop(&mut self) {
        ShellJobs::global().kill_all_now();
        ShellJobs::global().dismiss_finished();
    }
}
