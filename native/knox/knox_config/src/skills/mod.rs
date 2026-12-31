// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Skills: folders with a `SKILL.md` that tells the model how to do one kind of work.
//!
//! The model sees their names and descriptions and loads the text when it needs it. They come from here, and a later one replaces
//! an earlier one with its name: shipped with Knox; `.claude/skills` and `.agents/skills`, then `.opencode/skill` and
//! `.opencode/skills`, each in the home folder and from every workspace folder up to its repository; `~/.knoxcoder/skills`;
//! `skills` and `skill` in the workspace folders; the paths and the remote indexes of [`SkillsConfig`].

mod bundled;
pub mod front_matter;
mod matching;
mod remote;
#[cfg(test)]
mod tests;

pub use bundled::bundled;
pub(crate) use bundled::text as bundled_text;
pub use front_matter::{FrontMatter, file_refs, shell_refs};
pub use matching::{SkillMatch, TurnInput, matched_hint, no_skill_hint, picked_hint, rank, select_for_turn};
pub use remote::pull;

use crate::fetch::Fetch;
use crate::policy::paths::home_dir;
use crate::rules::globs_apply;
use indexmap::IndexMap;
use knox_types::SkillsConfig;
use knox_util::log::Logger;
use knox_util::{js, paths, uri};
use std::fs;
use std::path::{Path, PathBuf};

const LOG: Logger = Logger("Skills");

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// Its `SKILL.md`.
    pub location: PathBuf,
    /// The text without front matter.
    pub content: String,
    /// Only offered while a file that fits one of these is open (`globs`, `paths` or `applyTo`). Empty = always.
    pub globs: Vec<String>,
}

impl Skill {
    /// None when the file has no name or no description.
    fn read(file: &Path) -> Option<Self> {
        let text = fs::read(file).inspect_err(|error| LOG.debug(format_args!("{} cannot be read: {error}", file.display()))).ok()?;
        let FrontMatter { mut data, content } = FrontMatter::parse(&String::from_utf8_lossy(&text))?;
        let mut take = |key: &str| data.swap_remove(key);
        let globs = ["globs", "paths", "applyTo"].iter().find_map(|key| take(key)).map(|globs| parse_globs(&globs)).unwrap_or_default();
        let mut text_of = |key: &str| take(key).filter(|value| !value.is_empty());
        Some(Self { name: text_of("name")?, description: text_of("description")?, location: file.into(), content, globs })
    }

    /// Whether to offer it while `active` files are open, which are relative to the workspace.
    pub fn applies_to(&self, active: &[String]) -> bool {
        globs_apply(&self.globs, active)
    }
}

/// `a, b` or `["a", "b"]`; a comma in braces belongs to the glob.
fn parse_globs(text: &str) -> Vec<String> {
    let text = js::trim(text);
    let text = text.strip_prefix('[').unwrap_or(text);
    let text = text.strip_suffix(']').unwrap_or(text);
    let mut depth = 0_usize;
    let parts = text.split(|c| {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        c == ',' && depth == 0
    });
    let unquote = |glob: &str| {
        let glob = js::trim(glob);
        let glob = glob.strip_prefix(['"', '\'']).unwrap_or(glob);
        glob.strip_suffix(['"', '\'']).unwrap_or(glob).to_string()
    };
    parts.map(unquote).filter(|glob| !glob.is_empty()).collect()
}

/// Where to look for skills.
#[derive(Clone, Debug, Default)]
pub struct Sources {
    pub workspace_dirs: Vec<PathBuf>,
    pub config: SkillsConfig,
}

impl Sources {
    /// `workspace_dirs` are URIs.
    pub fn new(workspace_dirs: &[String], config: Option<SkillsConfig>) -> Self {
        Self { workspace_dirs: workspace_dirs.iter().map(|dir| uri::to_path(dir)).collect(), config: config.unwrap_or_default() }
    }
}

/// Whether both find the same skills, so that a new config need not load them again. The order of the folders does not count.
impl PartialEq for Sources {
    fn eq(&self, other: &Self) -> bool {
        let key = |sources: &Self| {
            let SkillsConfig { paths, urls, disable_external_skills, pins } = sources.config.clone();
            let mut dirs = sources.workspace_dirs.clone();
            dirs.sort();
            (dirs, paths.unwrap_or_default(), urls.unwrap_or_default(), disable_external_skills.unwrap_or_default(), pins.unwrap_or_default())
        };
        key(self) == key(other)
    }
}

/// All skills that were found.
#[derive(Clone, Debug, Default)]
pub struct Skills(IndexMap<String, Skill>);

impl Skills {
    /// Finds the skills on disk.
    pub fn load(sources: &Sources) -> Self {
        Self::load_from(sources, Path::new(&home_dir()))
    }

    fn load_from(sources: &Sources, home: &Path) -> Self {
        let mut skills = Self::default();
        match bundled() {
            Ok(dir) => skills.add_folder(&dir),
            Err(error) => LOG.error(format_args!("The skills of Knox cannot be used: {error:#}")),
        }
        if !sources.config.disable_external_skills.unwrap_or_default() {
            let projects: Vec<PathBuf> = sources.workspace_dirs.iter().flat_map(|dir| folders_to_repository(dir)).collect();
            for (owners, names) in [([".claude", ".agents"].as_slice(), ["skills"].as_slice()), (&[".opencode"], &["skill", "skills"])] {
                for folder in std::iter::once(home).chain(projects.iter().map(PathBuf::as_path)) {
                    for (owner, name) in owners.iter().flat_map(|owner| names.iter().map(move |name| (owner, name))) {
                        skills.add_folder(&folder.join(owner).join(name));
                    }
                }
            }
        }
        skills.add_folder(&paths::skills());
        for folder in &sources.workspace_dirs {
            skills.add_folder(&folder.join("skills"));
            skills.add_folder(&folder.join("skill"));
        }
        for path in sources.config.paths.iter().flatten() {
            let path = match path.strip_prefix("~/") {
                Some(rest) => home.join(rest),
                None => sources.workspace_dirs.first().map_or_else(|| PathBuf::from(path), |dir| dir.join(path)),
            };
            if path.is_dir() {
                skills.add_folder(&path);
            } else {
                LOG.warn(format_args!("Configured path not found: {}", path.display()));
            }
        }
        skills
    }

    /// Adds the skills of the remote indexes in the config.
    pub async fn add_remote(&mut self, sources: &Sources, http: &dyn Fetch) {
        for url in sources.config.urls.iter().flatten() {
            match pull(url, sources.config.pins.as_ref(), http).await {
                Ok(folders) => folders.iter().for_each(|folder| self.add_folder(folder)),
                Err(error) => LOG.error(format_args!("Failed to pull from {url}: {error:#}")),
            }
        }
    }

    fn add_folder(&mut self, folder: &Path) {
        for skill in find_files(folder).iter().filter_map(|file| Skill::read(file)) {
            if let Some(before) = self.0.get(&skill.name) {
                LOG.warn(format_args!("Duplicate skill \"{}\": {} -> {}", skill.name, before.location.display(), skill.location.display()));
            }
            self.0.insert(skill.name.clone(), skill);
        }
    }

    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.0.get(name)
    }

    pub fn all(&self) -> impl ExactSizeIterator<Item = &Skill> {
        self.0.values()
    }

    /// The skills to offer while `active` files are open.
    pub fn visible<'a>(&'a self, active: &'a [String]) -> impl Iterator<Item = &'a Skill> {
        self.all().filter(|skill| skill.applies_to(active))
    }
}

/// Every `SKILL.md` below `root`, in the order of names. Links are followed.
fn find_files(root: &Path) -> Vec<PathBuf> {
    fn walk(folder: &Path, above: &mut Vec<PathBuf>, found: &mut Vec<PathBuf>) {
        // A link to a folder above would never end.
        let Ok(real) = folder.canonicalize() else { return };
        if above.contains(&real) {
            return;
        }
        let Ok(entries) = fs::read_dir(folder) else { return };
        above.push(real);
        let mut entries: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        entries.sort();
        for path in entries {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if path.is_dir() {
                let is_skipped = matches!(name.as_ref(), "node_modules" | "__pycache__");
                let is_hidden = name.starts_with('.') && !matches!(name.as_ref(), ".claude" | ".agents" | ".opencode");
                if !is_skipped && !is_hidden {
                    walk(&path, above, found);
                }
            } else if name == "SKILL.md" {
                found.push(path);
            }
        }
        above.pop();
    }
    let mut found = Vec::new();
    walk(root, &mut Vec::new(), &mut found);
    found
}

/// `folder` and those above it, up to the root of its repository or, without one, of the disk.
fn folders_to_repository(folder: &Path) -> Vec<PathBuf> {
    let repository = folder.ancestors().find(|folder| folder.join(".git").exists());
    let mut folders = Vec::new();
    for folder in folder.ancestors() {
        folders.push(folder.to_path_buf());
        if Some(folder) == repository {
            break;
        }
    }
    folders
}

/// The description of the `builtin_skill` tool.
pub fn tool_description<'a>(skills: impl IntoIterator<Item = &'a Skill>) -> String {
    let skills: Vec<&Skill> = skills.into_iter().collect();
    const PURPOSE: &str = "Load a specialized skill that provides domain-specific instructions and workflows.";
    if skills.is_empty() {
        return format!("{PURPOSE} No skills are currently available.");
    }
    let entry = |skill: &&Skill| {
        let Skill { name, description, location, .. } = skill;
        let location = uri::from_path(location);
        format!("  <skill>\n    <name>{name}</name>\n    <description>{description}</description>\n    <location>{location}</location>\n  </skill>")
    };
    let list = skills.iter().map(entry).collect::<Vec<_>>().join("\n");
    let examples = skills.iter().take(3).map(|skill| format!("'{}'", skill.name)).collect::<Vec<_>>().join(", ");
    [
        PURPOSE,
        "",
        "When you recognize that a task matches one of the available skills listed below, use this tool to load the full skill instructions.",
        "",
        "The skill will inject detailed instructions, workflows, and access to bundled resources (scripts, references, templates) into the conversation context.",
        "",
        "Tool output includes a `<skill_content name=\"...\">` block with the loaded content.",
        "",
        &format!("The following skills provide specialized sets of instructions for particular tasks (e.g., {examples}, ...)."),
        "Invoke this tool to load a skill when a task matches one of the available skills listed below:",
        "",
        "<available_skills>",
        &list,
        "</available_skills>",
    ]
    .join("\n")
}
