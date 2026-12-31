// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A folder on the disk with an editor that has open documents and real checkpoints.

use super::{UserTree, chart, department_of, store_of};
use crate::chart::{OrgPreset, TreeSetup};
use crate::department::{Department, Office, RepoPorts};
use crate::landing::editor::EditorLander;
use crate::ownership::OwnershipMap;
use crate::ports::{FileContents, NotWritten, OrgLander, QueueTree, VerifyTarget, Writes, Written, WrittenFile};
use crate::runner::ShellRunner;
use crate::trees::{TreeOptions, Trees};
use crate::types::TreeSource;
use anyhow::Result;
use async_trait::async_trait;
use knox_checkpoints::host::{Choice, Host, Level, Progress, Question};
use knox_checkpoints::manager::CheckpointManager;
use knox_tools::layer::{IdeLayer, Layered};
use knox_tools::testing::git_in;
use knox_types::{Ide, WorkspaceCheckpoints};
use knox_util::fs_ide::FileSystemIde;
use knox_util::testing::{GlobalDir, TempDir};
use knox_util::uri;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A window with the folder open and no settings.
struct Window(String);

struct NoProgress;

impl Progress for NoProgress {
    fn report(&self, _percent: f64, _message: &str) {}
    fn is_cancelled(&self) -> bool {
        false
    }
}

#[async_trait]
impl Host for Window {
    fn workspace_folders(&self) -> Vec<String> {
        vec![self.0.clone()]
    }
    fn setting(&self, _id: &str) -> Option<Value> {
        None
    }
    async fn set_setting(&self, _id: &str, _value: Option<Value>) -> Result<()> {
        Ok(())
    }
    fn unsaved_files(&self) -> Vec<String> {
        Vec::new()
    }
    fn machine_id(&self) -> String {
        "test-machine".into()
    }
    async fn secret(&self, _id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn set_secret(&self, _id: &str, _value: &str) -> Result<()> {
        Ok(())
    }
    fn notify(&self, _level: Level, _text: &str) {}
    async fn ask(&self, _question: Question) -> Option<usize> {
        None
    }
    async fn choose(&self, _placeholder: &str, _choices: Vec<Choice>) -> Option<usize> {
        None
    }
    fn progress(&self, _title: &str) -> Box<dyn Progress> {
        Box::new(NoProgress)
    }
}

pub struct Editor {
    disk: Arc<dyn Ide>,
    pub checkpoints: Mutex<Option<Arc<dyn WorkspaceCheckpoints>>>,
    /// The texts of the documents that are open, by path.
    pub open: Mutex<HashMap<PathBuf, String>>,
}

#[async_trait]
impl IdeLayer for Editor {
    fn inner(&self) -> &Arc<dyn Ide> {
        &self.disk
    }
    async fn open_document_text(&self, uri: &str) -> Result<Option<String>> {
        Ok(self.open.lock().get(&uri::to_path(uri)).cloned())
    }
    /// Saves, as the editor does: it keeps the byte order mark of a file, which its text does not have.
    async fn write_file(&self, uri: &str, contents: &str) -> Result<()> {
        let path = uri::to_path(uri);
        let is_marked = fs::read(&path).is_ok_and(|old| old.starts_with("\u{feff}".as_bytes()));
        if let Some(text) = self.open.lock().get_mut(&path) {
            *text = contents.into();
        }
        fs::create_dir_all(path.parent().unwrap())?;
        Ok(fs::write(path, format!("{}{contents}", if is_marked { "\u{feff}" } else { "" }))?)
    }
    async fn remove_file(&self, uri: &str) -> Result<()> {
        let path = uri::to_path(uri);
        self.open.lock().remove(&path);
        Ok(fs::remove_file(path)?)
    }
    fn checkpoints(&self) -> Option<Arc<dyn WorkspaceCheckpoints>> {
        self.checkpoints.lock().clone()
    }
}

/// An editor with checkpoints that has this folder open.
pub async fn editor_of(root: &Path) -> Arc<Layered<Editor>> {
    let manager = CheckpointManager::new(Arc::new(Window(root.to_string_lossy().into_owned())));
    manager.open().await;
    let disk = Arc::new(FileSystemIde::new(uri::from_path(root)));
    Arc::new(Layered(Editor { disk, checkpoints: Mutex::new(Some(manager)), open: Mutex::default() }))
}

pub struct Project {
    pub editor: Arc<Layered<Editor>>,
    folder: TempDir,
    pub global: GlobalDir,
}

impl Project {
    /// A folder with these files and no repository.
    pub async fn plain(files: &[(&str, &str)]) -> Self {
        let (global, folder) = (GlobalDir::new(), TempDir::new("org-project"));
        let root = folder.path().join("repo");
        fs::create_dir(&root).unwrap();
        let project = Self { editor: editor_of(&root).await, folder, global };
        files.iter().for_each(|(path, text)| project.write(path, text));
        project
    }

    /// The same, committed.
    pub async fn repo(files: &[(&str, &str)]) -> Self {
        let project = Self::plain(files).await;
        project.git(&["init", "-q", "-b", "main"]);
        for (key, value) in [("user.email", "test@knox.dev"), ("user.name", "Knox Test"), ("commit.gpgsign", "false")] {
            project.git(&["config", key, value]);
        }
        project.git(&["add", "-A"]);
        project.git(&["commit", "-q", "--allow-empty", "-m", "init"]);
        project
    }

    pub fn root(&self) -> PathBuf {
        self.folder.path().join("repo")
    }

    /// The folder around the project. It is empty otherwise.
    pub fn outside(&self) -> &Path {
        self.folder.path()
    }

    pub fn git(&self, args: &[&str]) -> String {
        git_in(&self.root(), args)
    }

    pub fn write(&self, path: &str, text: impl AsRef<[u8]>) {
        let at = self.root().join(path);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, text).unwrap();
    }

    pub fn read(&self, path: &str) -> Option<String> {
        fs::read_to_string(self.root().join(path)).ok()
    }

    /// Opens a file in the editor with a text that is not saved.
    pub fn edit(&self, path: &str, text: &str) {
        self.editor.0.open.lock().insert(self.root().join(path), text.into());
    }

    pub fn options(&self, setup: TreeSetup) -> TreeOptions {
        TreeOptions::new(self.root(), self.editor.clone(), setup, Arc::new(ShellRunner::default()))
    }

    pub fn trees_with(&self, setup: TreeSetup) -> Trees {
        Trees::new(self.options(setup))
    }

    pub fn trees(&self, source: TreeSource) -> Trees {
        self.trees_with(TreeSetup { trees: Some(source), ..TreeSetup::default() })
    }

    pub fn lander(&self, source: TreeSource) -> EditorLander {
        EditorLander { editor: self.editor.clone(), workspace: self.root(), trees: Arc::new(self.trees(source)) }
    }

    /// Every file of the project with its bytes, without `.git`.
    pub fn files(&self) -> Vec<(String, Vec<u8>)> {
        let (mut files, mut folders) = (Vec::new(), vec![self.root()]);
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|name| name != ".git") {
                        folders.push(path);
                    }
                } else {
                    let name = path.strip_prefix(self.root()).unwrap().to_string_lossy().replace('\\', "/");
                    files.push((name, fs::read(&path).unwrap()));
                }
            }
        }
        files.sort();
        files
    }
}

/// A Department that works in a project, like after a start of the program. Every tree verifies.
pub fn at_work(project: &Project, source: TreeSource, lander: Arc<dyn OrgLander>) -> Department {
    let chart = chart(OrgPreset::Standard);
    let ownership = OwnershipMap::new(&chart.teams, &[]);
    let trees = Arc::new(project.trees(source));
    let ports = RepoPorts { lander, verifier: Arc::new(UserTree::default()), trees, workspace_dir: Some(project.root()) };
    department_of(Office::new(store_of(&project.root()), chart, ownership), ports)
}

/// The process dies at one step: before or after something is on the disk.
#[derive(Clone)]
pub struct Death(pub Arc<AtomicUsize>);

impl Death {
    pub fn step(&self) {
        if self.0.try_update(Ordering::Relaxed, Ordering::Relaxed, |left| left.checked_sub(1)) == Ok(1) {
            std::panic::resume_unwind(Box::new("dead"));
        }
    }
}

struct Dying {
    lander: EditorLander,
    death: Death,
    /// The last file of every write does not fit.
    is_full: bool,
}

#[async_trait]
impl OrgLander for Dying {
    async fn checkpoint(&self, description: &str, paths: &[String], tags: &[String]) -> std::result::Result<String, NotWritten> {
        self.death.step();
        let checkpoint = self.lander.checkpoint(description, paths, tags).await;
        self.death.step();
        checkpoint
    }

    async fn read(&self, path: &str) -> Result<Option<String>> {
        self.death.step();
        self.lander.read(path).await
    }

    async fn write(&self, writes: &Writes) -> Written {
        let files = writes.texts.len() + writes.bytes.len();
        let texts = writes.texts.iter().map(|(path, text)| Writes::from(FileContents::from([(path.clone(), text.clone())])));
        let bytes = writes.bytes.iter().map(|(path, bytes)| Writes { bytes: [(path.clone(), bytes.clone())].into(), ..Writes::default() });
        for (index, one) in texts.chain(bytes).enumerate() {
            if self.is_full && index + 1 == files {
                return Err(NotWritten("disk full".into()));
            }
            self.lander.write(&one).await?;
            self.death.step();
        }
        self.lander.write(&Writes { modes: writes.modes.clone(), ..Writes::default() }).await
    }

    async fn queue_tree(&self, label: &str) -> Result<Arc<dyn QueueTree>> {
        self.lander.queue_tree(label).await
    }

    async fn restore(&self, checkpoint_id: &str, files: &[WrittenFile]) -> Written {
        for file in files {
            self.lander.restore(checkpoint_id, std::slice::from_ref(file)).await?;
            self.death.step();
        }
        Ok(())
    }

    fn target(&self) -> VerifyTarget {
        self.lander.target()
    }
}

/// A Department that dies at the step which the test sets, counted in what it reads, writes and records.
pub fn mortal(project: &Project, source: TreeSource, is_full: bool) -> (Department, Death) {
    let death = Death(Arc::default());
    let lander = Dying { lander: project.lander(source), death: death.clone(), is_full };
    let department = at_work(project, source, Arc::new(lander));
    let observer = death.clone();
    std::mem::forget(department.store.observe(move |_| observer.step()));
    (department, death)
}

/// What the user sees in the files, saved or not.
pub async fn seen(project: &Project, paths: &[&str]) -> Vec<Option<String>> {
    let lander = project.lander(TreeSource::Checkpoint);
    let mut texts = Vec::new();
    for path in paths {
        texts.push(lander.read(path).await.unwrap());
    }
    texts
}
