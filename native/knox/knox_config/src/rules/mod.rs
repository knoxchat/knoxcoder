// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Instructions of the user and the project that go into the system prompt: `.knoxrules`, `AGENTS.md`, `CLAUDE.md`.
//!
//! They are put together from low to high priority, so what speaks last wins:
//! `~/.knoxcoder/.knoxrules` (0), `~/.knoxcoder/rules/*` (5), and in each workspace folder `CLAUDE.md` (7), `AGENTS.md` (8),
//! `.knoxcoder/AGENTS.md` (9), `.knoxrules` (10), then each `AGENTS.md` between there and an open file (12 and more). The rules of
//! Cursor (4) and Copilot (5) are read when the user asks for them. Front matter may set another `priority`, and with `applyTo` a
//! file is only used while a file that fits is open.
//!
//! `always`, `ask` and `never` in the front matter, or as `- never: rm -rf *` in the text, become the policy for tools (P1.3, P1.12).
//! `always` in a file of the project counts only when the user agreed ([`consent`]): whoever wrote the project wrote it.

pub mod agents_md;
pub mod consent;
mod front_matter;
pub mod report;
#[cfg(test)]
mod tests;
pub mod verify;

use crate::policy::{self, PolicyBlocks, merge_policies};
use anyhow::Result;
use consent::ProjectRules;
use knox_types::{AgentPolicy, FileType, Ide};
use knox_util::gitignore::{Gitignore, is_relative};
use knox_util::log::Logger;
use knox_util::{js, paths, uri};
use std::collections::HashSet;

const LOG: Logger = Logger("Rules");

pub const RULES_FILE: &str = ".knoxrules";
const NESTED_PRIORITY: i64 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleSource {
    Global,
    Workspace,
    /// An `AGENTS.md` below the workspace folder.
    Folder,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RuleFile {
    pub source: RuleSource,
    /// A path or a URI.
    pub file: String,
    /// Globs of the files it is about.
    pub apply_to: Vec<String>,
    pub priority: i64,
    /// The text without front matter.
    pub content: String,
    pub policy: Option<AgentPolicy>,
    /// The `always` rules of a file of the project, as written. They are not in `policy`.
    pub wants_to_allow: Vec<String>,
}

impl RuleFile {
    fn new(source: RuleSource, file: String, priority: i64, text: &str) -> Self {
        let (front, body) = front_matter::parse(text);
        let list = |list: &Option<Vec<String>>| list.clone().unwrap_or_default();
        let from_front = PolicyBlocks { always: list(&front.always), ask: list(&front.ask), never: list(&front.never) };
        let mut blocks = [from_front, PolicyBlocks::parse(body)];
        let wants_to_allow = match source {
            RuleSource::Global => Vec::new(),
            RuleSource::Workspace | RuleSource::Folder => blocks.iter_mut().flat_map(|blocks| std::mem::take(&mut blocks.always)).collect(),
        };
        Self {
            source,
            file,
            priority: front.priority.unwrap_or(priority),
            content: js::trim(body).into(),
            policy: policy_of(&blocks),
            wants_to_allow,
            apply_to: normalize_globs(front.apply_to.unwrap_or_default()),
        }
    }

    /// Whether it is about one of the open files, which are relative to the workspace.
    pub fn applies_to(&self, active: &[String]) -> bool {
        globs_apply(&self.apply_to, active)
    }

    /// The text for the model.
    fn text(&self) -> String {
        let home = policy::paths::home_dir();
        self.content.replace("{os}", node_platform()).replace("{arch}", node_arch()).replace("{home}", &home)
    }
}

/// `process.platform`, which the rules people wrote know.
pub fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

/// `process.arch`.
pub fn node_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

fn normalize_globs(globs: Vec<String>) -> Vec<String> {
    if globs.is_empty() {
        return vec!["**".into()];
    }
    globs.iter().map(|glob| front_matter::unquote(js::trim(glob)).to_string()).filter(|glob| !glob.is_empty()).collect()
}

fn policy_of(blocks: &[PolicyBlocks]) -> Option<AgentPolicy> {
    let policies: Vec<AgentPolicy> = blocks.iter().map(PolicyBlocks::to_policy).collect();
    let merged = merge_policies(policies.iter().map(Some));
    let is_empty = |rules: &Option<Vec<_>>| rules.as_ref().is_none_or(Vec::is_empty);
    (!is_empty(&merged.paths) || !is_empty(&merged.commands)).then_some(merged)
}

/// Whether globs, written like those in a `.gitignore`, fit one of the open files. `**` and `*` always do.
pub fn globs_apply(globs: &[String], active: &[String]) -> bool {
    if globs.is_empty() || globs.iter().any(|glob| glob == "**" || glob == "*") {
        return true;
    }
    if active.is_empty() {
        return false;
    }
    let globs: Vec<String> = globs.iter().flat_map(|glob| expand_braces(glob)).collect();
    let rules = match Gitignore::new(globs.iter().map(String::as_str)) {
        Ok(rules) => rules,
        Err(error) => {
            LOG.warn(format_args!("Rules for {globs:?} are not used: {error}"));
            return false;
        }
    };
    active.iter().any(|path| {
        let path = path.replace('\\', "/");
        let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
        [path.as_str(), name].iter().any(|path| is_relative(path) && rules.ignores(path))
    })
}

/// `*.{ts,tsx}` as `*.ts` and `*.tsx`, because a `.gitignore` has no braces.
fn expand_braces(glob: &str) -> Vec<String> {
    const LIMIT: usize = 256;
    let mut done = Vec::new();
    let mut open = vec![glob.to_string()];
    while let Some(glob) = open.pop() {
        let found = re!(r"\{([^{}]*,[^{}]*)\}").captures(&glob).and_then(|found| Some((found.get(0)?, found.get(1)?)));
        match found {
            Some((whole, inner)) if open.len() + done.len() < LIMIT => {
                open.extend(inner.as_str().split(',').rev().map(|part| format!("{}{part}{}", &glob[..whole.start()], &glob[whole.end()..])));
            }
            _ => done.push(glob),
        }
    }
    done
}

/// A file relative to its workspace folder, with `/`.
pub fn relative_path(file: &str, workspace_dirs: &[String]) -> String {
    let posix = |uri: &str| uri::to_path(uri).to_string_lossy().replace('\\', "/");
    let file = posix(file);
    for dir in workspace_dirs {
        let dir = posix(dir);
        match file.strip_prefix(dir.trim_end_matches('/')) {
            Some("") => return ".".into(),
            Some(rest) if rest.starts_with('/') => return rest[1..].into(),
            _ => {}
        }
    }
    file.trim_start_matches('/').into()
}

/// The open files relative to the workspace. Empty when there are none or nobody knows.
pub async fn active_paths(ide: &dyn Ide) -> Vec<String> {
    let find = async {
        let dirs = ide.workspace_dirs().await?;
        let mut paths: Vec<String> = Vec::new();
        for file in open_files(ide).await? {
            let path = relative_path(&file, &dirs);
            if !path.is_empty() && !paths.contains(&path) {
                paths.push(path);
            }
        }
        anyhow::Ok(paths)
    };
    find.await.unwrap_or_else(|error| {
        LOG.debug(format_args!("The open files are not known: {error}"));
        Vec::new()
    })
}

async fn open_files(ide: &dyn Ide) -> Result<Vec<String>> {
    let current = ide.current_file().await?.filter(|file| !file.path.is_empty() && !file.is_untitled).map(|file| file.path);
    Ok(current.into_iter().chain(ide.open_files().await?).collect())
}

/// `uri` and the folders above it, up to a workspace folder. Empty when it is in none.
fn folders_to_root(uri: &str, workspace_dirs: &[String]) -> Vec<(String, i64)> {
    let uri = uri::like_dirs(uri, workspace_dirs);
    let uri = uri.trim_end_matches('/');
    let roots = workspace_dirs.iter().map(|dir| dir.trim_end_matches('/'));
    // The innermost folder when one workspace folder holds another.
    let Some(root) = roots.filter(|root| uri.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'))).max_by_key(|root| root.len()) else {
        return Vec::new();
    };
    let below = |folder: &str| folder[root.len()..].split('/').filter(|part| !part.is_empty()).count() as i64;
    let folders = uri.rmatch_indices('/').map(|(at, _)| &uri[..at]).take_while(|folder| folder.len() >= root.len());
    folders.map(|folder| (folder.to_string(), below(folder))).collect()
}

struct Discovery<'a> {
    ide: &'a dyn Ide,
    rules: Vec<RuleFile>,
    seen: HashSet<String>,
}

impl Discovery<'_> {
    /// Adds a file that exists, says something and is not there yet.
    async fn add(&mut self, folder: &str, name: &str, source: RuleSource, priority: i64) {
        let read = async {
            let file = uri::join(folder, &[name])?;
            if self.seen.contains(&file) || !self.ide.file_exists(&file).await? {
                return anyhow::Ok(None);
            }
            let text = self.ide.read_file(&file).await?;
            Ok(Some(RuleFile::new(source, file, priority, &text)))
        };
        match read.await {
            Ok(Some(rule)) if !rule.content.is_empty() => {
                self.seen.insert(rule.file.clone());
                self.rules.push(rule);
            }
            Ok(_) => {}
            Err(error) => LOG.warn(format_args!("{name} in {folder} cannot be read: {error}")),
        }
    }

    /// Adds the text files of a folder, which may be missing.
    async fn add_folder(&mut self, folder: &str, extensions: &[&str], source: RuleSource, priority: i64) {
        // Most people have no such folder.
        let Ok(entries) = self.ide.list_dir(folder).await else { return };
        for (name, kind) in entries {
            if kind == FileType::File && extensions.iter().any(|extension| name.ends_with(extension)) {
                self.add(folder, &name, source, priority).await;
            }
        }
    }
}

/// The rules of other editors that the user wants: `cursor`, `copilot`.
async fn compat_sources(ide: &dyn Ide) -> Vec<String> {
    let known = |names: Vec<String>| names.into_iter().filter(|name| name == "cursor" || name == "copilot").collect::<Vec<_>>();
    let from_env = std::env::var("KNOX_COMPAT_INSTRUCTIONS").unwrap_or_default();
    let from_env = known(from_env.split(|c: char| c == ',' || js::is_space(c)).map(str::to_string).collect());
    if !from_env.is_empty() {
        return from_env;
    }
    known(ide.ide_settings().await.ok().and_then(|settings| settings.compat_instructions).unwrap_or_default())
}

/// Every instruction file, in the order in which it is put into the prompt.
pub async fn discover(ide: &dyn Ide) -> Result<Vec<RuleFile>> {
    let mut found = Discovery { ide, rules: Vec::new(), seen: HashSet::new() };
    let global = paths::global();
    let global_file = global.join(RULES_FILE);
    match std::fs::read(&global_file) {
        Ok(text) => found.rules.push(RuleFile::new(RuleSource::Global, global_file.display().to_string(), 0, &String::from_utf8_lossy(&text))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => LOG.warn(format_args!("{} cannot be read: {error}", global_file.display())),
    }
    found.add_folder(&uri::from_path(&paths::rules()), &[".md", ".txt"], RuleSource::Global, 5).await;

    let dirs = ide.workspace_dirs().await?;
    for dir in &dirs {
        for (name, priority) in [("CLAUDE.md", 7), ("AGENTS.md", 8), (".knoxcoder/AGENTS.md", 9), (RULES_FILE, 10)] {
            found.add(dir, name, RuleSource::Workspace, priority).await;
        }
    }
    let compat = compat_sources(ide).await;
    if compat.iter().any(|source| source == "cursor") {
        for dir in &dirs {
            found.add(dir, ".cursorrules", RuleSource::Workspace, 4).await;
            found.add_folder(&uri::join(dir, &[".cursor/rules"])?, &[".md", ".mdc", ".txt"], RuleSource::Workspace, 4).await;
        }
    }
    if compat.iter().any(|source| source == "copilot") {
        for dir in &dirs {
            found.add(dir, ".github/copilot-instructions.md", RuleSource::Workspace, 5).await;
        }
    }
    let open = open_files(ide).await.unwrap_or_else(|error| {
        LOG.debug(format_args!("The open files are not known: {error}"));
        Vec::new()
    });
    for file in open {
        for (folder, depth) in folders_to_root(&file, &dirs) {
            // The file of the workspace folder itself is there already.
            if depth > 0 {
                found.add(&folder, "AGENTS.md", RuleSource::Folder, NESTED_PRIORITY + depth).await;
            }
        }
    }
    found.rules.sort_by_key(|rule| rule.priority);
    Ok(found.rules)
}

/// The rules that are used while `active` files are open, as one text.
pub fn merge(rules: &[RuleFile], active: &[String]) -> String {
    let used = rules.iter().filter(|rule| !rule.content.is_empty() && rule.applies_to(active));
    used.map(RuleFile::text).collect::<Vec<_>>().join("\n\n")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectInstructions {
    /// None when no file says anything now.
    pub system_prompt: Option<String>,
    /// From all files, also those that are not used now. Of the rules in `project_rules` it has those that the user agreed to.
    pub policy: AgentPolicy,
    pub project_rules: Vec<ProjectRules>,
    /// Files that are too large (K-027).
    pub warnings: Vec<String>,
}

pub async fn load(ide: &dyn Ide) -> Result<ProjectInstructions> {
    let rules = discover(ide).await?;
    if rules.is_empty() {
        return Ok(ProjectInstructions::default());
    }
    let active = active_paths(ide).await;
    let project_rules = consent::of_projects(&rules, &ide.workspace_dirs().await?);
    let agreed: Vec<AgentPolicy> = project_rules.iter().map(ProjectRules::agreed).collect();
    Ok(ProjectInstructions {
        system_prompt: Some(merge(&rules, &active)).filter(|prompt| !prompt.is_empty()),
        policy: merge_policies(rules.iter().map(|rule| rule.policy.as_ref()).chain(agreed.iter().map(Some))),
        project_rules,
        warnings: report::Report::new(&rules, &[], &active).warnings,
    })
}
