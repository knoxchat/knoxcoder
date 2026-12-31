// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_create_new_file` (`implementations/createNewFile.ts`). It overwrites a file that is there: refusing made models try one tool
//! after the other.

use crate::context::ToolContext;
use crate::rust_defaults;
use crate::templates;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, base_name, file_item, flag, required, text};
use crate::tools::write_file::{CONTENT_ALIASES, FILE_ALIASES, current, explain_write};
use crate::write::{self, Change, Writer, Written};
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use knox_util::i18n::t_with;
use knox_util::js;
use serde_json::{Value, json};

pub struct CreateFile;

#[async_trait]
impl BuiltinTool for CreateFile {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::CREATE_NEW_FILE,
            titles: ["createNewFile", "wouldLikeToCreateFile", "isCreatingFile", "hasCreatedFile"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Create or overwrite a file (same as builtin_write_file). Prefer builtin_write_file for new files and full rewrites, builtin_edit_file for targeted changes. Never write files through the terminal.
Emit filepath BEFORE contents. Keep contents under ~200 lines: create a skeleton first, then extend with builtin_edit_file."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["filepath", "contents"],
                "properties": {
                    "filepath": {"type": "string", "description": "New file path, workspace-relative (e.g. 'src/components/Button.tsx')."},
                    "contents": {"type": "string", "description": "File contents (may be empty)."},
                    "template": {
                        "type": "string",
                        "description": "Optional boilerplate name (e.g. rust-module, python-class, markdown); omit to use contents.",
                    },
                    "openAfterCreate": {"type": "boolean", "description": "Open in the editor (default true)."},
                    "createDirectories": {"type": "boolean", "description": "Create parent dirs (default true)."},
                    "overwrite": {"type": "boolean", "description": "Replace an existing file (default false)."},
                    "encoding": {"type": "string", "enum": ["utf8", "utf-8", "ascii", "base64", "binary"], "description": "Default utf-8."},
                    "language": {"type": "string", "description": "Language id; auto-detected from the extension."},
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
        const ENCODINGS: [&str; 5] = ["utf8", "utf-8", "ascii", "base64", "binary"];
        let path = required(&args, "filepath")?;
        let uri = write::target(cx, path).await?;
        let before = current(cx, &uri).await?;

        let given = args.get("contents").and_then(Value::as_str).unwrap_or_default();
        let template = text(&args, "template").unwrap_or("none");
        let from_template =
            || if js::trim(given).is_empty() { templates::render(template, path).or_else(|| templates::render(templates::detect(path)?, path)) } else { None };
        let requested = from_template().unwrap_or_else(|| given.to_string());
        let contents = if before.is_some() { requested.clone() } else { rust_defaults::apply(path, &requested).into_owned() };
        if let Some(encoding) = text(&args, "encoding").filter(|encoding| !ENCODINGS.contains(&encoding.to_lowercase().as_str())) {
            bail!(t_with("invalidEncoding", &[("encoding", &encoding), ("validEncodings", &ENCODINGS.join(", "))]));
        }

        let is_new = before.is_none();
        let change = Change { path: path.into(), uri: uri.clone(), before, after: Some(contents.clone()), move_to: None };
        let writer = Writer { tool: tool_names::CREATE_NEW_FILE, action: "Create file" };
        let warnings = match write::commit(cx, writer, vec![change]).await.map_err(|failure| explain_write(failure, path, "failedToCreateFile"))? {
            Written::Done(warnings) => warnings,
            Written::Blocked(item) => return Ok(vec![item]),
        };
        if flag(&args, "openAfterCreate") != Some(false) {
            write::open(cx, path, &uri).await;
        }

        let action = if is_new { "Created" } else { "Updated" };
        let using = if template == "none" { String::new() } else { format!(" using {template} template") };
        let language = text(&args, "language").unwrap_or_else(|| templates::language_of(path));
        let size = js::len(&contents);
        let mut content = format!(
            "File \"{path}\" has been {} successfully.\n\nPath: {uri}\nLanguage: {language}\nSize: {size} bytes\n\n{}",
            action.to_lowercase(),
            js::truncate(&contents, 500)
        );
        if size > 500 {
            content.push_str("\n...(truncated)");
        }
        let rewritten = if is_new { rust_defaults::describe_rewrite(path, &requested, &contents) } else { String::new() };
        let overwritten =
            if is_new || flag(&args, "overwrite") == Some(true) { String::new() } else { t_with("fileExistedOverwritten", &[("filepath", &path)]) };
        for note in [rewritten, overwritten].iter().filter(|note| !note.is_empty()) {
            content.push_str(&format!("\n\n{note}"));
        }
        let mut items = vec![file_item(base_name(path), format!("{action} file: {path}{using}"), content, &uri)];
        items.extend(warnings);
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemoryIde, context, run};

    async fn create(existing: &str, args: Value) -> (ContextItem, String) {
        let ide = MemoryIde::with([("file:///ws/src/old.ts", existing)]);
        let item = run(&CreateFile, args, &context(ide.clone())).await.unwrap().remove(0);
        let text = ide.0.text(&item.uri.as_ref().unwrap().value).unwrap();
        (item, text)
    }

    #[tokio::test]
    async fn a_new_file() {
        let (item, text) = create("", json!({"filepath": "src/new.ts", "contents": "export const x = 1;\n"})).await;
        assert_eq!((item.description.as_str(), text.as_str()), ("Created file: src/new.ts", "export const x = 1;\n"));
        assert_eq!(
            item.content,
            "File \"src/new.ts\" has been created successfully.\n\nPath: file:///ws/src/new.ts\nLanguage: typescript\nSize: 20 bytes\n\nexport const x = 1;\n"
        );
    }

    #[tokio::test]
    async fn a_file_that_is_there_is_overwritten() {
        let (item, text) = create("old", json!({"path": "src/old.ts", "content": "next\n"})).await;
        assert_eq!((item.description.as_str(), text.as_str()), ("Updated file: src/old.ts", "next\n"));
        assert!(item.content.contains("Size: 5 bytes\n\nnext\n\n\nFile \"src/old.ts\" already existed and was overwritten."), "{}", item.content);
        let (item, _) = create("old", json!({"filepath": "src/old.ts", "contents": "x".repeat(501), "overwrite": true})).await;
        assert!(item.content.ends_with("x\n...(truncated)"));
    }

    #[tokio::test]
    async fn an_empty_file_starts_from_a_template() {
        let (item, text) = create("", json!({"filepath": "src/widget.rs", "contents": " ", "template": "rust-module"})).await;
        assert!(item.description == "Created file: src/widget.rs using rust-module template" && text.contains("pub struct Widget;"));
        for template in ["none", "no-such-template"] {
            let (_, text) = create("", json!({"filepath": "snake/Cargo.toml", "contents": "", "template": template})).await;
            assert!(text.contains("name = \"snake\"") && text.contains("edition = \"2024\""), "{text}");
        }
        assert_eq!(create("", json!({"filepath": "LICENSE", "contents": ""})).await.1, "");
    }

    #[tokio::test]
    async fn new_crates_get_the_current_edition() {
        let (item, text) = create("", json!({"filepath": "Cargo.toml", "contents": "[package]\nname = \"demo\"\nedition = \"2021\"\n"})).await;
        assert!(text.contains("edition = \"2024\"") && item.content.contains("Knox normalized new Rust project pins"));
    }
}
