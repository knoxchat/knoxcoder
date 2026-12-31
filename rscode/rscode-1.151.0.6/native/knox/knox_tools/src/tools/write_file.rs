// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_write_file` (`implementations/writeFile.ts`).

use crate::context::ToolContext;
use crate::rust_defaults;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, base_name, file_item, flag, required};
use crate::write::{self, Change, Failure, Writer, Written, is_missing_folder};
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use knox_util::i18n::{t, t_with};
use knox_util::js;
use knox_util::log::Logger;
use serde_json::{Value, json};

const LOG: Logger = Logger("WriteFile");

/// What models call the path and the text of a file.
pub(super) const FILE_ALIASES: (&str, &[&str]) = ("filepath", &["path", "file_path", "file", "filename", "target_file"]);
pub(super) const CONTENT_ALIASES: (&str, &[&str]) =
    ("contents", &["content", "file_content", "file_contents", "fileContent", "fileContents", "text", "body", "code"]);

pub struct WriteFile;

#[async_trait]
impl BuiltinTool for WriteFile {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::WRITE_FILE,
            titles: ["writeFile", "wouldLikeToWriteFile", "isWritingFile", "hasWrittenFile"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Create a file or overwrite it with the full new contents.

Use this for a complete rewrite of an existing file, or to create a file when you already have the entire contents. Existing files are overwritten; there is no separate create-only tool.
Prefer builtin_edit_file for small, targeted changes.
Prefer builtin_apply_patch for multi-file edits in one call.
Never use the terminal (cat, echo, heredoc) to write files.

Always emit filepath BEFORE contents. Keep contents under roughly 200 lines: for a bigger file write a skeleton first, then extend it with builtin_edit_file (a very long call can be cut off and loses its arguments)."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["filepath", "contents"],
                "properties": {
                    "filepath": {
                        "type": "string",
                        "description": "Workspace-relative path to create or overwrite (e.g. 'src/app.ts'). Parent directories are created as needed.",
                    },
                    "contents": {
                        "type": "string",
                        "description": "Full file contents to write (required, non-empty). Always include it in the same call as filepath.",
                    },
                    "openAfterWrite": {"type": "boolean", "description": "Open the file in the editor after writing. Default: true."},
                },
            }),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[FILE_ALIASES, CONTENT_ALIASES]
    }

    fn effect(&self) -> Effect {
        Effect::Edits
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let path = required(&args, "filepath")?;
        let Some(requested) = args.get("contents").and_then(Value::as_str) else { bail!(t("invalidContentsMustBeString")) };
        let uri = write::target(cx, path).await?;
        let before = current(cx, &uri).await?;
        let is_new = before.is_none();
        let contents = if is_new { rust_defaults::apply(path, requested).into_owned() } else { requested.to_string() };
        let mut note = if is_new { rust_defaults::describe_rewrite(path, requested, &contents) } else { String::new() };
        if !note.is_empty() {
            note.insert_str(0, "\n\n");
        }
        let size = js::len(&contents);

        let change = Change { path: path.into(), uri: uri.clone(), before, after: Some(contents), move_to: None };
        let writer = Writer { tool: tool_names::WRITE_FILE, action: "Write file" };
        let warnings = match write::commit(cx, writer, vec![change]).await.map_err(|failure| explain_write(failure, path, "failedToWriteFile"))? {
            Written::Done(warnings) => warnings,
            Written::Blocked(item) => return Ok(vec![item]),
        };
        if flag(&args, "openAfterWrite") != Some(false) {
            write::open(cx, path, &uri).await;
        }
        let action = if is_new { "Created" } else { "Overwrote" };
        let content = format!("File \"{path}\" has been {} successfully.\n\nPath: {uri}\nSize: {size} bytes{note}", action.to_lowercase());
        let mut items = vec![file_item(base_name(path), format!("{action} file: {path}"), content, &uri)];
        items.extend(warnings);
        Ok(items)
    }
}

/// The text of a file before it is written; `None`: there is none. One that cannot be read can still be written.
pub(super) async fn current(cx: &ToolContext, uri: &str) -> Result<Option<String>> {
    if !cx.ide.file_exists(uri).await? {
        return Ok(None);
    }
    Ok(Some(cx.ide.read_file(uri).await.unwrap_or_else(|error| {
        LOG.warn(format_args!("{uri} cannot be read before it is written: {error}"));
        String::new()
    })))
}

pub(super) fn explain_write(failure: Failure, path: &str, key: &str) -> anyhow::Error {
    failure.explained(|error| {
        if is_missing_folder(error) {
            t_with("failedToCreateFileParentDir", &[("filepath", &path)])
        } else {
            t_with(key, &[("filepath", &path), ("error", &error)])
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemoryIde, context, run};

    #[tokio::test]
    async fn files_are_created_and_overwritten() {
        let ide = MemoryIde::with([("file:///ws/src/a.ts", "old")]);
        let cx = context(ide.clone());
        let item = run(&WriteFile, json!({"filepath": "src/new.ts", "contents": "export const x = 1;\n"}), &cx).await.unwrap().remove(0);
        assert_eq!(item.description, "Created file: src/new.ts");
        assert_eq!(item.content, "File \"src/new.ts\" has been created successfully.\n\nPath: file:///ws/src/new.ts\nSize: 20 bytes");
        let item = run(&WriteFile, json!({"filepath": "src/a.ts", "contents": "rewritten", "openAfterWrite": false}), &cx).await.unwrap().remove(0);
        assert_eq!(item.description, "Overwrote file: src/a.ts");
        assert_eq!(ide.0.log(), ["write file:///ws/src/new.ts", "open file:///ws/src/new.ts", "write file:///ws/src/a.ts"]);
        assert_eq!(
            (ide.0.text("file:///ws/src/new.ts").unwrap().as_str(), ide.0.text("file:///ws/src/a.ts").unwrap().as_str()),
            ("export const x = 1;\n", "rewritten")
        );
    }

    #[tokio::test]
    async fn incomplete_calls_fail() {
        let cx = context(MemoryIde::with([]));
        for (args, word) in [(json!({"contents": "x"}), "filepath"), (json!({"filepath": "a.ts", "contents": 1}), "string")] {
            assert!(run(&WriteFile, args, &cx).await.unwrap_err().to_string().contains(word));
        }
    }

    #[tokio::test]
    async fn a_new_crate_gets_the_current_edition() {
        let write = async |existing: &str, contents: &str| {
            let ide = MemoryIde::with([("file:///ws/old/Cargo.toml", existing)]);
            let path = if existing.is_empty() { "Cargo.toml" } else { "old/Cargo.toml" };
            let item = run(&WriteFile, json!({"filepath": path, "contents": contents}), &context(ide.clone())).await.unwrap().remove(0);
            (item.content, ide.0.text(&format!("file:///ws/{path}")).unwrap())
        };
        let (content, text) = write("", "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").await;
        assert!(text.contains("edition = \"2024\"") && text.contains("rust-version = \"1.98.1\"") && !text.contains("2021"), "{text}");
        assert!(
            content.contains("\n\nKnox normalized new Rust project pins")
                && content.contains("edition = \"2024\"")
                && content.contains("read it before editing")
        );
        let current = "[package]\nname = \"demo\"\nedition = \"2024\"\nrust-version = \"1.98.1\"\n";
        assert!(!write("", current).await.0.contains("normalized"));
        let old = "[package]\nname = \"demo\"\nedition = \"2021\"\n";
        assert_eq!(write("x", old).await.1, old, "an existing crate keeps its edition");
    }

    #[tokio::test]
    async fn a_failure_says_what_to_do() {
        let ide = MemoryIde::with([]);
        for (message, expected) in [("EACCES: no", "EACCES: no"), ("ENOENT: x", "Parent directory does not exist")] {
            ide.0.fail("file:///ws/a.ts", message);
            let error = run(&WriteFile, json!({"filepath": "a.ts", "contents": "x"}), &context(ide.clone())).await.unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
    }
}
