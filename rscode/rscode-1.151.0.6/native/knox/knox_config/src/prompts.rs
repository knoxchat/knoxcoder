// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `.prompt` files: YAML above a `---`, the prompt below it. Each one is a slash command.

use crate::walk::{Options, walk};
use crate::yaml;
use anyhow::{Result, bail};
use knox_types::{Ide, SlashCommandDescription};
use knox_util::log::Logger;
use knox_util::{global_context, js, paths, uri};
use serde_json::Value;
use std::collections::HashSet;

const LOG: Logger = Logger("Prompts");

/// Folders of a workspace that are searched; `~/.knoxcoder/prompts` is, too.
const FOLDERS: [&str; 2] = [".prompts", ".knoxcoder/prompts"];

const EXAMPLE: &str = include_str!("example.prompt");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptFile {
    /// A path or a URI.
    pub file: String,
    pub text: String,
}

/// Every prompt file of the workspace and the user.
pub async fn find(ide: &dyn Ide) -> Result<Vec<PromptFile>> {
    let mut files = Vec::new();
    for dir in ide.workspace_dirs().await? {
        for folder in FOLDERS {
            let folder = uri::join(&dir, &[folder])?;
            if !ide.file_exists(&folder).await? {
                continue;
            }
            for file in walk(ide, &folder, Options::default()).await.into_iter().filter(|file| file.ends_with(".prompt")) {
                match ide.read_file(&file).await {
                    Ok(text) => files.push(PromptFile { file, text }),
                    Err(error) => LOG.warn(format_args!("{file} cannot be read: {error}")),
                }
            }
        }
    }
    let global = paths::read_prompt_files(&paths::prompts());
    files.extend(global.into_iter().map(|(path, text)| PromptFile { file: path.display().to_string(), text }));
    // The home folder may be a workspace.
    let mut seen = HashSet::new();
    files.retain(|file| seen.insert(uri::to_path(&file.file)));
    Ok(files)
}

impl PromptFile {
    /// The command of the file. None when its name is empty.
    pub fn to_command(&self) -> Result<Option<SlashCommandDescription>> {
        let text = self.text.replace("\r\n", "\n");
        let (head, mut prompt) = text.split_once("\n---\n").unwrap_or(("", &text));
        let head = yaml::parse(head)?;
        let field = |name: &str| match &head[name] {
            Value::Null => None,
            Value::String(text) => Some(text.clone()),
            other => Some(other.to_string()),
        };
        let name = field("name").unwrap_or_else(|| {
            let file = uri::last_path_parts(&self.file, 1);
            file.split(".prompt").next().unwrap_or_default().to_string()
        });
        if js::trim(&name).is_empty() {
            return Ok(None);
        }
        let mut system = "";
        if let Some((_, rest)) = prompt.split_once("<system>") {
            let Some((inner, after)) = rest.split_once("</system>") else { bail!("<system> has no </system>") };
            (system, prompt) = (js::trim(inner), js::trim(after));
        }
        let prompt = if system.is_empty() { prompt.to_string() } else { js::trim(&format!("{system}\n\n{prompt}")).to_string() };
        Ok(Some(SlashCommandDescription { description: field("description").unwrap_or_else(|| name.clone()), name, prompt: Some(prompt), params: None }))
    }
}

/// Makes a new prompt file, in `folder` of the workspace or in `~/.knoxcoder/prompts`, and opens it. The first one is an example.
pub async fn create(ide: &dyn Ide, folder: Option<&str>) -> Result<()> {
    const KEY: &str = "hasAlreadyCreatedAPromptFile";
    let Some(workspace) = ide.workspace_dirs().await?.into_iter().next() else {
        bail!("No workspace directories found. Make sure you've opened a folder in your IDE.");
    };
    let folder = match folder.filter(|folder| !folder.is_empty()) {
        Some(folder) => uri::join(&workspace, &[folder])?,
        None => uri::from_path(&paths::prompts()),
    };
    let mut number = 0;
    let file = loop {
        let suffix = if number == 0 { String::new() } else { format!("-{number}") };
        let file = uri::join(&folder, &[&format!("new-prompt-file{suffix}.prompt")])?;
        if !ide.file_exists(&file).await? {
            break file;
        }
        number += 1;
    };
    let is_first = global_context::get(KEY) != Some(Value::Bool(true));
    global_context::update(KEY, true.into());
    ide.write_file(&file, if is_first { EXAMPLE } else { "" }).await?;
    ide.open_file(&file).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::fs_ide::FileSystemIde;
    use knox_util::testing::{GlobalDir, TempDir};

    fn command(file: &str, text: &str) -> Result<Option<SlashCommandDescription>> {
        PromptFile { file: file.into(), text: text.into() }.to_command()
    }

    #[test]
    fn a_file_is_a_command() {
        let cases = [
            (
                "/tmp/api.prompt",
                "---\nname: api-endpoint\ndescription: Generate an API endpoint\n---\nCreate a REST endpoint.\n{{{ input }}}",
                ("api-endpoint", "Generate an API endpoint", "Create a REST endpoint.\n{{{ input }}}"),
            ),
            ("/tmp/s.prompt", "name: with-sys\n---\nx <system>Be concise</system>\nDo the task", ("with-sys", "with-sys", "Be concise\n\nDo the task")),
            ("file:///w/.prompts/plain.prompt", "hello", ("plain", "plain", "hello")),
            ("C:\\p\\n.prompt", "name: 7\r\n---\r\na\n---\nb", ("7", "7", "a\n---\nb")),
        ];
        for (file, text, (name, description, prompt)) in cases {
            let expected = SlashCommandDescription { name: name.into(), description: description.into(), prompt: Some(prompt.into()), params: None };
            assert_eq!(command(file, text).unwrap(), Some(expected), "{file}");
        }
        assert_eq!(command("a.prompt", "name: ' '\n---\nx").unwrap(), None);
        assert!(command("a.prompt", "a: [\n---\nx").is_err());
        assert_eq!(command("a.prompt", "<system>x").unwrap_err().to_string(), "<system> has no </system>");
        assert_eq!(command("a.prompt", EXAMPLE).unwrap().unwrap().name, "Example");
    }

    #[tokio::test]
    async fn files_come_from_the_workspace_and_the_user() {
        let (global, dir) = (GlobalDir::new(), TempDir::new("prompts"));
        let write = |file: std::path::PathBuf| {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "text").unwrap();
        };
        write(dir.path().join(".prompts/a.prompt"));
        write(dir.path().join(".prompts/readme.md"));
        write(dir.path().join(".knoxcoder/prompts/deep/b.prompt"));
        write(global.path().join("prompts/c.prompt"));
        let ide = FileSystemIde::new(uri::from_path(dir.path()));
        let names: Vec<String> = find(&ide).await.unwrap().iter().map(|file| file.to_command().unwrap().unwrap().name).collect();
        assert_eq!(names, ["a", "b", "c"]);
    }

    #[tokio::test]
    async fn new_files() {
        let (global, dir) = (GlobalDir::new(), TempDir::new("new-prompt"));
        std::fs::create_dir(dir.path().join("mine")).unwrap();
        let ide = FileSystemIde::new(uri::from_path(dir.path()));
        create(&ide, None).await.unwrap();
        create(&ide, None).await.unwrap();
        create(&ide, Some("mine")).await.unwrap();
        let read = |file: std::path::PathBuf| std::fs::read_to_string(file).unwrap();
        assert_eq!(read(global.path().join("prompts/new-prompt-file.prompt")), EXAMPLE);
        assert_eq!(read(global.path().join("prompts/new-prompt-file-1.prompt")), "");
        assert_eq!(read(dir.path().join("mine/new-prompt-file.prompt")), "");
    }
}
