// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_skill` (`implementations/skill.ts`). The agent loop replaces the description with the list of skills.

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::skills::{file_refs, shell_refs};
use knox_config::tool_names;
use knox_types::ContextItem;
use knox_util::{js, paths, uri};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tokio::task::spawn_blocking;

pub struct Skill;

#[async_trait]
impl BuiltinTool for Skill {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::SKILL,
            titles: ["skillToolTitle", "skillToolWants", "skillToolRuns", "skillToolRan"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: r#"Load a specialized skill that provides domain-specific instructions and workflows. When you recognize that a task matches one of the available skills, use this tool to load the full skill instructions into the conversation context. The skill will inject detailed instructions, workflows, and access to bundled resources (scripts, references, templates). Tool output includes a `<skill_content name="...">` block with the loaded content."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "The name of the skill to load. Must match one of the available skills listed in the tool description's <available_skills> block.",
                    },
                },
            }),
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let Some(skills) = cx.services.skills.get() else {
            let content = "The skill system has not been initialized. No skills are available.";
            return Ok(vec![ContextItem::new("Skill Error", "Skill system not initialized", content)]);
        };
        let name = args.get("name").and_then(Value::as_str).unwrap_or_default();
        let Some(skill) = skills.get(name).cloned() else {
            let known: Vec<&str> = skills.all().map(|skill| skill.name.as_str()).collect();
            let list = if known.is_empty() { "none".into() } else { known.join(", ") };
            let content = format!("Skill \"{name}\" not found. Available skills: {list}");
            return Ok(vec![ContextItem::new("Skill Not Found", format!("Skill \"{name}\" not found"), content)]);
        };
        let folder = skill.location.parent().unwrap_or(Path::new("")).to_path_buf();
        let files = spawn_blocking(move || bundled_files(&folder)).await?;
        Ok(vec![ContextItem::new(format!("Loaded skill: {}", skill.name), &*skill.description, skill_text(&skill, &files))])
    }
}

const MAX_FILES: usize = 10;
const SKIPPED_FOLDERS: [&str; 4] = ["node_modules", ".git", "__pycache__", ".venv"];

/// What lies beside a `SKILL.md`, the first files by name. Links are followed.
fn bundled_files(folder: &Path) -> Vec<PathBuf> {
    fn walk(folder: &Path, above: &mut Vec<PathBuf>, files: &mut Vec<PathBuf>) {
        // A link to a folder above would never end.
        let Ok(real) = paths::real(folder) else { return };
        if above.contains(&real) {
            return;
        }
        let Ok(entries) = fs::read_dir(folder) else { return };
        let mut entries: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        entries.sort();
        above.push(real);
        for path in entries {
            if files.len() >= MAX_FILES {
                break;
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if path.is_dir() {
                if !SKIPPED_FOLDERS.contains(&&*name) {
                    walk(&path, above, files);
                }
            } else if name != "SKILL.md" && (path.is_file() || path.is_symlink()) {
                files.push(path);
            }
        }
        above.pop();
    }
    let mut files = Vec::new();
    walk(folder, &mut Vec::new(), &mut files);
    files
}

fn skill_text(skill: &knox_config::skills::Skill, files: &[PathBuf]) -> String {
    let base = uri::from_path(skill.location.parent().unwrap_or(Path::new("")));
    let mut sections = Vec::new();
    let refs = file_refs(&skill.content);
    if !refs.is_empty() {
        sections.push(format!("Referenced files: {}", refs.join(", ")));
        sections.push("These file references are relative to the skill's base directory unless they start with /.".into());
    }
    let commands = shell_refs(&skill.content);
    if !commands.is_empty() {
        sections.push(format!("Embedded shell commands: {}", commands.join("; ")));
        sections.push("These commands can be executed using the terminal tool when appropriate.".into());
    }
    let sections: String = if sections.is_empty() { String::new() } else { format!("\n{}\n", sections.join("\n")) };
    let files: Vec<String> = files.iter().map(|file| format!("<file>{}</file>", file.display())).collect();
    format!(
        "<skill_content name=\"{name}\">\n# Skill: {name}\n\n{}\n\nBase directory for this skill: {base}\n\
         Relative paths in this skill (e.g., scripts/, reference/) are relative to this base directory.\nNote: file list is sampled.\n\
         {sections}\n<skill_files>\n{}\n</skill_files>\n</skill_content>",
        js::trim(&skill.content),
        files.join("\n"),
        name = skill.name,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Services;
    use crate::testing::{MemoryIde, args, context};
    use knox_config::skills::{Skills, Sources};
    use knox_types::SkillsConfig;
    use knox_util::testing::{GlobalDir, TempDir, like_fixture};
    use serde::Deserialize;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    #[derive(Deserialize)]
    struct Fixture {
        files: BTreeMap<String, String>,
        calls: Vec<(Value, [String; 3])>,
    }

    /// The folder of the workspace is `/tmp/knox-fixture/skills` in the texts.
    #[tokio::test]
    async fn skills_read_as_before() {
        let (_global, dir) = (GlobalDir::new(), TempDir::new("skills"));
        let Fixture { files, calls } = serde_json::from_str(include_str!("../../fixtures/skill_calls.json")).unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("skills/deploy"), dir.path().join("skills/deploy/loop")).unwrap();
        let services = Services::default();
        let config = SkillsConfig { disable_external_skills: Some(true), ..SkillsConfig::default() };
        services.skills.set(Skills::load(&Sources { workspace_dirs: vec![dir.path().into()], config }));
        let cx = ToolContext { services: Arc::new(services), ..context(MemoryIde::with([])) };
        for (call, [name, description, content]) in calls {
            let item = Skill.run(args(call.clone()), &cx).await.unwrap().remove(0);
            assert_eq!((item.name, item.description), (name, description), "{call}");
            assert_eq!(like_fixture(&item.content, dir.path(), "/tmp/knox-fixture/skills"), content, "{call}");
        }
    }

    #[tokio::test]
    async fn skills_that_were_never_loaded() {
        let cx = context(MemoryIde::with([]));
        let item = Skill.run(args(json!({"name": "a"})), &cx).await.unwrap().remove(0);
        assert_eq!((item.name.as_str(), item.description.as_str()), ("Skill Error", "Skill system not initialized"));
        cx.services.skills.set(Skills::default());
        let item = Skill.run(args(json!({"name": "a"})), &cx).await.unwrap().remove(0);
        assert_eq!(item.content, "Skill \"a\" not found. Available skills: none");
    }
}
