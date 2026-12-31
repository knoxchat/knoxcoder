// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The editor of the fixtures: the worlds in `fixtures/context.json`, as the TypeScript saw them.

use super::web::{Reach, Web};
use super::{ContextServices, ProviderContext};
use crate::testing::fixture;
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use knox_config::fetch::{Request, Response};
use knox_tools::layer::{IdeLayer, Layered};
use knox_types::*;
use knox_util::fs_ide::FileSystemIde;
use knox_util::testing::TempDir;
use knox_util::uri;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub const ROOT: &str = "file:///tmp/knox-fixture/ws";

pub struct World {
    rest: Arc<dyn Ide>,
    pub root: String,
    /// By URI.
    files: Mutex<BTreeMap<String, String>>,
    /// The entry of `worlds`.
    is: Value,
    /// `run COMMAND`, `open URI`, `recipes REQUEST` and `toast TEXT`, as the script that made the fixtures writes them.
    log: Mutex<Vec<String>>,
    read: Mutex<Vec<String>>,
    listed: Mutex<Vec<String>>,
    pub settings: IdeSettings,
}

pub type WorldIde = Layered<World>;

pub fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().map(|text| text.as_str().unwrap().to_string()).collect()
}

impl World {
    pub fn new(is: Value) -> Self {
        let root = is["root"].as_str().unwrap_or(ROOT).to_string();
        let at = |name: &String| uri::join(&root, &[name]).unwrap();
        let files = is["files"].as_object().unwrap().iter().map(|(name, text)| (at(name), text.as_str().unwrap().to_string())).collect();
        Self {
            rest: Arc::new(FileSystemIde::new(root.clone())),
            root,
            files: Mutex::new(files),
            is,
            log: Mutex::default(),
            read: Mutex::default(),
            listed: Mutex::default(),
            settings: IdeSettings::default(),
        }
    }

    pub fn named(name: &str) -> Self {
        Self::new(fixture::<Value>("context.json")["worlds"][name].clone())
    }

    pub fn of_files(files: &Value) -> Self {
        Self::new(json!({ "files": files }))
    }

    pub fn with(mut self, key: &str, value: Value) -> Self {
        self.is[key] = value;
        self
    }

    pub fn ide(self) -> Arc<WorldIde> {
        Arc::new(Layered(self))
    }

    pub fn put(&self, name: &str, text: &str) {
        self.files.lock().unwrap().insert(self.at(name), text.into());
    }

    pub fn text(&self, uri: &str) -> Option<String> {
        self.files.lock().unwrap().get(uri).cloned()
    }

    pub fn at(&self, name: &str) -> String {
        uri::join(&self.root, &[name]).unwrap()
    }

    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn names(&self, uris: &Mutex<Vec<String>>) -> Vec<String> {
        uris.lock().unwrap().iter().map(|uri| uri::find_in_dirs(uri, std::slice::from_ref(&self.root)).unwrap().relative_path_or_basename).collect()
    }

    pub fn read_files(&self) -> Vec<String> {
        self.names(&self.read)
    }

    pub fn listed_folders(&self) -> Vec<String> {
        self.names(&self.listed)
    }

    fn uris(&self, key: &str) -> Vec<String> {
        strings(&self.is[key]).iter().map(|name| self.at(name)).collect()
    }
}

#[async_trait]
impl IdeLayer for World {
    fn inner(&self) -> &Arc<dyn Ide> {
        &self.rest
    }
    async fn workspace_dirs(&self) -> Result<Vec<String>> {
        Ok(if self.is["noWorkspace"] == true { Vec::new() } else { vec![self.root.clone()] })
    }
    async fn ide_settings(&self) -> Result<IdeSettings> {
        Ok(self.settings.clone())
    }
    async fn file_exists(&self, uri: &str) -> Result<bool> {
        let folder = format!("{}/", uri.trim_end_matches('/'));
        Ok(self.files.lock().unwrap().keys().any(|file| file == uri || file.starts_with(&folder)))
    }
    async fn read_file(&self, uri: &str) -> Result<String> {
        self.read.lock().unwrap().push(uri.into());
        self.text(uri).ok_or_else(|| anyhow!("ENOENT: no such file or directory, open '{uri}'"))
    }
    async fn write_file(&self, uri: &str, contents: &str) -> Result<()> {
        self.files.lock().unwrap().insert(uri.into(), contents.into());
        Ok(())
    }
    async fn list_dir(&self, dir: &str) -> Result<Vec<(String, FileType)>> {
        self.listed.lock().unwrap().push(dir.into());
        let folder = format!("{}/", dir.trim_end_matches('/'));
        let mut names: Vec<(String, FileType)> = Vec::new();
        for rest in self.files.lock().unwrap().keys().filter_map(|uri| uri.strip_prefix(&folder)) {
            let (name, kind) = rest.split_once('/').map_or((rest, FileType::File), |(name, _)| (name, FileType::Directory));
            let name = uri::basename(&format!("file:///{name}"));
            if !names.iter().any(|(known, _)| *known == name) {
                names.push((name, kind));
            }
        }
        if names.is_empty() {
            bail!("ENOTDIR: not a directory, scandir '{dir}'")
        }
        Ok(names)
    }
    async fn open_files(&self) -> Result<Vec<String>> {
        Ok(self.uris("openFiles"))
    }
    async fn pinned_files(&self) -> Result<Vec<String>> {
        Ok(self.uris("pinnedFiles"))
    }
    async fn current_file(&self) -> Result<Option<CurrentFile>> {
        let Some(path) = self.is["current"].as_str().map(|name| self.at(name)) else { return Ok(None) };
        Ok(Some(CurrentFile { is_untitled: false, contents: self.text(&path).unwrap(), path, cursor_line: None }))
    }
    async fn problems(&self, _: Option<&str>) -> Result<Vec<Problem>> {
        let problem = |problem: &Value| Problem {
            filepath: self.at(problem["filepath"].as_str().unwrap()),
            range: serde_json::from_value(problem["range"].clone()).unwrap(),
            message: problem["message"].as_str().unwrap().into(),
            severity: None,
        };
        Ok(self.is["problems"].as_array().into_iter().flatten().map(problem).collect())
    }
    async fn diff(&self, include_unstaged: bool) -> Result<Vec<String>> {
        Ok(strings(&self.is["diff"]).into_iter().filter(|diff| include_unstaged || !diff.contains("UNSTAGED")).collect())
    }
    async fn terminal_contents(&self) -> Result<String> {
        Ok(self.is["terminal"].as_str().unwrap_or_default().into())
    }
    async fn search_results(&self, query: &str, options: SearchOptions) -> Result<String> {
        if let Some(text) = self.is["searchText"].as_str() {
            return Ok(text.into());
        }
        // The names, as ripgrep prints them for this mode.
        assert_eq!(options.output_mode.as_deref(), Some("files_with_matches"));
        let found: Vec<String> = strings(&self.is["search"][query]).iter().map(|name| format!("./{name}")).collect();
        Ok(if found.is_empty() { "No matches found".into() } else { found.join("\n") })
    }
    async fn available_threads(&self) -> Result<Vec<DebugThread>> {
        Ok(serde_json::from_value(self.is.get("threads").cloned().unwrap_or_else(|| json!([]))).unwrap())
    }
    async fn debug_locals(&self, _: usize) -> Result<String> {
        Ok(self.is["locals"].as_str().unwrap_or_default().into())
    }
    async fn call_stack_sources(&self, _: usize, depth: usize) -> Result<Vec<String>> {
        Ok(strings(&self.is["stack"]).into_iter().take(depth).collect())
    }
    async fn recipe_control(&self, request: RecipeControlRequest) -> Result<RecipeControlResult> {
        let Some(answers) = self.is.get("recipes") else { return Err(Unsupported("recipeControl").into()) };
        self.log.lock().unwrap().push(format!("recipes {}", serde_json::to_string(&request)?));
        let answer = &answers[&request.op];
        Ok(RecipeControlResult {
            content: answer["content"].as_str().unwrap().into(),
            status: answer["status"].as_str().unwrap().into(),
            title: answer["title"].as_str().map(Into::into),
            recipes: serde_json::from_value(answer["recipes"].clone())?,
            ..Default::default()
        })
    }
    async fn run_command(&self, command: &str, _: TerminalOptions) -> Result<()> {
        self.log.lock().unwrap().push(format!("run {command}"));
        Ok(())
    }
    async fn open_file(&self, uri: &str) -> Result<()> {
        self.log.lock().unwrap().push(format!("open {uri}"));
        Ok(())
    }
    async fn show_toast(&self, _: ToastType, message: &str, _: &[String]) -> Result<Option<String>> {
        self.log.lock().unwrap().push(format!("toast {message}"));
        Ok(None)
    }
}

/// Answers requests in this order and keeps them.
#[derive(Default)]
pub struct Replies {
    pub left: Mutex<VecDeque<Response>>,
    pub asked: Mutex<Vec<(Request, Reach)>>,
    /// What `page` answers.
    pub page: Option<ContextItem>,
}

impl Replies {
    pub fn new(replies: impl IntoIterator<Item = (u16, String)>) -> Arc<Self> {
        let left = replies.into_iter().map(|(status, body)| Response { status, body }).collect();
        Arc::new(Self { left: Mutex::new(left), ..Self::default() })
    }

    /// `[{ status, body }]` of a fixture.
    pub fn of(replies: &Value) -> Arc<Self> {
        let body = |body: &Value| body.as_str().map_or_else(|| body.to_string(), Into::into);
        Self::new(replies.as_array().into_iter().flatten().map(|reply| (reply["status"].as_u64().unwrap_or(200) as u16, body(&reply["body"]))))
    }
}

#[async_trait]
impl Web for Replies {
    async fn page(&self, _: &dyn Ide, _: &str) -> Result<ContextItem> {
        self.page.clone().ok_or_else(|| anyhow!("Blocked host: localhost"))
    }
    async fn send(&self, _: &dyn Ide, request: Request, reach: Reach) -> Result<Response> {
        self.asked.lock().unwrap().push((request, reach));
        self.left.lock().unwrap().pop_front().ok_or_else(|| anyhow!("no reply left"))
    }
}

pub fn services() -> ContextServices {
    ContextServices::new(Arc::new(crate::ast::Grammars::new(Path::new("/nonexistent"))), Replies::new([]))
}

pub fn context(ide: Arc<WorldIde>, services: ContextServices) -> ProviderContext {
    ProviderContext { full_input: "the whole message".into(), ..ProviderContext::new(ide, Arc::new(services)) }
}

/// The repository that the script made for the TypeScript, with the same hashes.
pub fn repository() -> TempDir {
    let dir = TempDir::new("context-repository");
    for step in fixture::<Value>("context.json")["repository"].as_array().unwrap() {
        if let Some(name) = step["write"].as_str() {
            std::fs::write(dir.path().join(name), step["text"].as_str().unwrap()).unwrap();
            continue;
        }
        let date = step["date"].as_str().unwrap();
        let output = std::process::Command::new("git")
            .args(["-c", "user.name=Ann", "-c", "user.email=ann@example.com", "-c", "commit.gpgsign=false"])
            .args(strings(&step["git"]))
            .current_dir(dir.path())
            .envs([("GIT_AUTHOR_DATE", date), ("GIT_COMMITTER_DATE", date), ("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_SYSTEM", "/dev/null")])
            .output()
            .unwrap();
        assert!(output.status.success(), "{step}: {}", String::from_utf8_lossy(&output.stderr));
    }
    dir
}

/// A world without files whose workspace is `dir`.
pub fn world_in(dir: &TempDir) -> World {
    World::new(json!({ "root": uri::from_path(dir.path()), "files": {} }))
}
