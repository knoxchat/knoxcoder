// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Agents that the user defines (K-025, `customAgents.ts`): Markdown files with a front matter, in `.knoxcoder/agents` of the workspace
//! folders and in `~/.knoxcoder/agents`. The first definition of a name wins.
//!
//! ```text
//! ---
//! name: reviewer
//! description: Reviews diffs for risk
//! tools: [builtin_read_file, builtin_exact_search]   # only these; default: all that the base profile has
//! readonly: true                                     # default: false
//! model: my-fast-model                               # title of a model
//! ---
//! What the agent is told.
//! ```
//!
//! Never `.knox/agents` or `~/.knox`: those belong to the Knox extension of the marketplace. A file from a repository can take tools away
//! from a child, and give it none.

use super::profile::Profile;
use knox_config::yaml;
use knox_types::Ide;
use knox_util::log::Logger;
use knox_util::{js, paths, uri};
use serde_json::{Map, Value};
use std::path::Path;

const LOG: Logger = Logger("Agents");
/// The folder of the agents of a workspace folder.
pub const WORKSPACE_FOLDER: &str = ".knoxcoder/agents";

/// Whether an agent can have this name: letters, digits, `_` and `-`.
pub fn is_name(name: &str) -> bool {
    re!(r"^[a-zA-Z0-9][a-zA-Z0-9_-]{0,47}$").is_match(name)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CustomAgent {
    pub name: String,
    pub description: String,
    pub prompt: String,
    /// Only these tools. `None`: all that the base profile has.
    pub tools: Option<Vec<String>>,
    pub readonly: bool,
    /// The title of the model it prefers.
    pub model: Option<String>,
    /// The URI of its file.
    pub source: String,
}

/// The front matter and the text after it; a file without front matter is all text. `None`: the front matter is no YAML. The Department's
/// charters have the same form (ORG-005).
pub fn split_front_matter(text: &str) -> Option<(Map<String, Value>, &str)> {
    let Some(found) = re!(r"^---\r?\n([\s\S]*?)\r?\n---\r?\n?([\s\S]*)$").captures(text) else { return Some((Map::new(), text)) };
    let body = found.get(2).map_or("", |body| body.as_str());
    match yaml::parse(&found[1]).ok()? {
        Value::Object(meta) => Some((meta, body)),
        _ => Some((Map::new(), body)),
    }
}

impl CustomAgent {
    /// `None`: the name is not valid, or there is no prompt.
    pub fn parse(text: &str, source: &str) -> Option<Self> {
        let (meta, body) = split_front_matter(text)?;
        let text_of = |key: &str| meta.get(key).and_then(Value::as_str).map(|text| js::trim(text).to_string());
        let file_name = source.rsplit(['/', '\\']).next().unwrap_or(source);
        let name = text_of("name").unwrap_or_else(|| re!(r"(?i)\.md$").replace(file_name, "").into_owned());
        let prompt = js::trim(body);
        if !is_name(&name) || prompt.is_empty() {
            return None;
        }
        let tools: Vec<String> = match meta.get("tools") {
            Some(Value::Array(tools)) => tools.iter().filter_map(Value::as_str).map(str::to_string).collect(),
            Some(Value::String(tools)) => tools.split(',').map(js::trim).filter(|tool| !tool.is_empty()).map(str::to_string).collect(),
            _ => Vec::new(),
        };
        Some(Self {
            name,
            description: text_of("description").unwrap_or_default(),
            prompt: prompt.into(),
            tools: Some(tools).filter(|tools| !tools.is_empty()),
            readonly: meta.get("readonly") == Some(&Value::Bool(true)),
            model: text_of("model"),
            source: source.into(),
        })
    }

    /// The profile whose tools and limits it has.
    pub fn base(&self) -> Profile {
        if self.readonly { Profile::Explore } else { Profile::General }
    }
}

async fn load_folder(ide: &dyn Ide, folder: &Path, agents: &mut Vec<CustomAgent>) {
    let folder = uri::from_path(folder);
    // Most workspaces have no such folder.
    let Ok(mut entries) = ide.list_dir(&folder).await else { return };
    entries.sort_by(|(a, _), (b, _)| js::locale_compare(a, b));
    for (file, _) in entries.iter().filter(|(file, _)| file.to_lowercase().ends_with(".md")) {
        let source = format!("{folder}/{file}");
        match ide.read_file(&source).await {
            Ok(text) => match CustomAgent::parse(&text, &source) {
                Some(agent) if agents.iter().any(|known| known.name == agent.name) => {}
                Some(agent) => agents.push(agent),
                None => LOG.warn(format_args!("{source} defines no agent: it needs a valid name, YAML and a prompt")),
            },
            Err(error) => LOG.warn(format_args!("{source} cannot be read: {error}")),
        }
    }
}

/// All agents: those of the workspace, then those of the user.
pub async fn load(ide: &dyn Ide) -> Vec<CustomAgent> {
    let mut agents = Vec::new();
    match ide.workspace_dirs().await {
        Ok(dirs) => {
            for dir in dirs {
                load_folder(ide, &uri::to_path(&dir).join(WORKSPACE_FOLDER), &mut agents).await;
            }
        }
        Err(error) => LOG.warn(format_args!("The agents of the workspace are not known: {error}")),
    }
    load_folder(ide, &paths::global().join("agents"), &mut agents).await;
    agents
}

pub async fn find(ide: &dyn Ide, name: &str) -> Option<CustomAgent> {
    load(ide).await.into_iter().find(|agent| agent.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::{IdeLayer, Layered};
    use crate::testing::MemoryIde;
    use anyhow::Result;
    use async_trait::async_trait;
    use knox_util::testing::GlobalDir;
    use std::fs;
    use std::sync::Arc;

    /// Files with what 2.x reads in them.
    #[test]
    fn files_are_read_as_before() {
        let rows: Vec<(String, String, Option<Value>)> = serde_json::from_str(include_str!("../../fixtures/agents.json")).unwrap();
        for (text, source, expected) in rows {
            let agent = CustomAgent::parse(&text, &source).map(|agent| {
                let mut json = serde_json::json!({
                    "name": agent.name, "description": agent.description, "prompt": agent.prompt, "readonly": agent.readonly, "source": agent.source,
                });
                if let Some(tools) = agent.tools {
                    json["tools"] = tools.into();
                }
                if let Some(model) = agent.model {
                    json["model"] = model.into();
                }
                json
            });
            assert_eq!(agent, expected, "{text}");
        }
    }

    #[tokio::test]
    async fn the_workspace_comes_before_the_user() {
        let global = GlobalDir::new();
        fs::create_dir(global.path().join("agents")).unwrap();
        fs::write(global.path().join("agents/reviewer.md"), "Of the user").unwrap();
        fs::write(global.path().join("agents/mine.MD"), "Mine").unwrap();
        fs::write(global.path().join("agents/notes.txt"), "No agent").unwrap();
        let ide = MemoryIde::with([
            ("file:///ws/.knoxcoder/agents/b.md", "---\nname: reviewer\n---\nOf the workspace"),
            ("file:///ws/.knoxcoder/agents/a.md", "First"),
            ("file:///ws/.knoxcoder/agents/bad.md", "---\n: [\n---\nx"),
            ("file:///ws/.knox/agents/other.md", "Of another product"),
        ]);
        let agents = load(&*ide).await;
        let found: Vec<_> = agents.iter().map(|agent| (agent.name.as_str(), agent.prompt.as_str())).collect();
        // The files of the user are on disk, which `MemoryIde` does not see.
        assert_eq!(found, [("a", "First"), ("reviewer", "Of the workspace")]);
        let disk = knox_util::fs_ide::FileSystemIde::new("file:///tmp/knox-fixture/none");
        let names: Vec<_> = load(&disk).await.into_iter().map(|agent| agent.name).collect();
        assert_eq!(names, ["mine", "reviewer"]);
        assert_eq!(find(&disk, "reviewer").await.unwrap().prompt, "Of the user");
    }

    struct TwoRoots(Arc<dyn Ide>);

    #[async_trait]
    impl IdeLayer for TwoRoots {
        fn inner(&self) -> &Arc<dyn Ide> {
            &self.0
        }
        async fn workspace_dirs(&self) -> Result<Vec<String>> {
            Ok(vec!["file:///app".into(), "file:///lib".into()])
        }
    }

    #[tokio::test]
    async fn every_root_has_agents_and_the_first_wins() {
        let _global = GlobalDir::new();
        let ide = MemoryIde::with([
            ("file:///lib/.knoxcoder/agents/helper.md", "Help lib."),
            ("file:///lib/.knoxcoder/agents/reviewer.md", "Review lib."),
            ("file:///app/.knoxcoder/agents/reviewer.md", "Review app."),
        ]);
        let agents = load(&Layered(TwoRoots(ide))).await;
        let found: Vec<_> = agents.iter().map(|agent| (agent.name.as_str(), agent.prompt.as_str())).collect();
        assert_eq!(found, [("reviewer", "Review app."), ("helper", "Help lib.")]);
    }
}
