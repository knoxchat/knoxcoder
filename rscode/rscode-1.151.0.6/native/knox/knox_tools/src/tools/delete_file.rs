// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_delete_file` (`implementations/deleteFile.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, base_name, file_item, required};
use crate::tools::write_file::FILE_ALIASES;
use crate::write::{self, Change, Writer, Written};
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::{ContextItem, ToolCallError, ToolCallErrorCode};
use knox_util::i18n::t_with;
use knox_util::js;
use knox_util::redact::is_sensitive_secret_file;
use serde_json::json;

const NAME: &str = tool_names::DELETE_FILE;

pub struct DeleteFile;

#[async_trait]
impl BuiltinTool for DeleteFile {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::DELETE_FILE,
            titles: ["deleteFile", "wouldLikeToDeleteFile", "isDeletingFile", "hasDeletedFile"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Delete one workspace file.

File only: never a directory, never recursive. Workspace-relative path. Secret files (.env, keys, certs) are refused. Prefer this over rm/unlink in the terminal so permissions, review mode, and the turn checkpoint still apply.

Already-missing files succeed (idempotent)."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["filepath"],
                "properties": {
                    "filepath": {
                        "type": "string",
                        "description": "Workspace-relative file to delete (e.g. 'src/old.ts'). Directories, '..', and absolute paths are refused.",
                    },
                },
            }),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[FILE_ALIASES]
    }

    fn effect(&self) -> Effect {
        Effect::Edits
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let path = required(&args, "filepath")?.replace('\\', "/");
        let about = |key: &str| t_with(key, &[("filepath", &path)]);
        let refused = |key: &str| ToolCallError::new(ToolCallErrorCode::PermissionDenied, NAME, about(key));
        if path.ends_with('/') {
            bail!(about("cannotDeleteDirectory"));
        }
        if !is_in_workspace(&path) {
            bail!(refused("unsafeDeletePath"));
        }
        let uri = write::target(cx, &path).await?;
        if is_sensitive_secret_file(&path) || is_sensitive_secret_file(&uri) {
            bail!(refused("refusedDeleteSecretFile"));
        }
        let name = base_name(&path).to_string();
        if !cx.ide.file_exists(&uri).await? {
            let text = format!("File \"{path}\" was already absent.\n\nPath: {uri}");
            return Ok(vec![file_item(name, format!("Already absent: {path}"), text, &uri)]);
        }
        // Listing a file fails, which is what is expected here.
        if cx.ide.list_dir(&uri).await.is_ok() {
            bail!(about("cannotDeleteDirectory"));
        }

        // A file that cannot be read can still be deleted.
        let before = cx.ide.read_file(&uri).await.unwrap_or_default();
        let change = Change { path: path.clone(), uri: uri.clone(), before: Some(before), after: None, move_to: None };
        let writer = Writer { tool: NAME, action: "Delete file" };
        let explain = |error: &str| t_with("failedToDeleteFile", &[("filepath", &path), ("error", &error)]);
        let warnings = match write::commit(cx, writer, vec![change]).await.map_err(|failure| failure.explained(explain))? {
            Written::Done(warnings) => warnings,
            Written::Blocked(item) => return Ok(vec![item]),
        };
        let mut items = vec![file_item(name, format!("Deleted file: {path}"), format!("File \"{path}\" has been deleted.\n\nPath: {uri}"), &uri)];
        items.extend(warnings);
        Ok(items)
    }
}

/// `isWorkspaceRelPath`: only what is plainly below the workspace. The write path also looks where links lead.
fn is_in_workspace(path: &str) -> bool {
    js::len(path) <= 400
        && !path.contains(['\0', '\\'])
        && !path.starts_with(['/', '~'])
        && !re!(r"^[A-Za-z]:").is_match(path)
        && !path.split('/').any(|part| part == "..")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemoryIde, context, run};

    #[tokio::test]
    async fn one_file_is_deleted() {
        let ide = MemoryIde::with([("file:///ws/src/old.ts", "x")]);
        let cx = context(ide.clone());
        for (description, content) in [
            ("Deleted file: src/old.ts", "File \"src/old.ts\" has been deleted.\n\nPath: file:///ws/src/old.ts"),
            ("Already absent: src/old.ts", "File \"src/old.ts\" was already absent.\n\nPath: file:///ws/src/old.ts"),
        ] {
            let item = run(&DeleteFile, json!({"filepath": "src/old.ts"}), &cx).await.unwrap().remove(0);
            assert_eq!((item.description.as_str(), item.content.as_str()), (description, content));
        }
        assert_eq!(ide.0.log(), ["remove file:///ws/src/old.ts"]);
    }

    #[tokio::test]
    async fn folders_secrets_and_other_places_are_refused() {
        let ide = MemoryIde::with([("file:///ws/src/a.ts", "x"), ("file:///ws/.env", "KEY=1")]);
        let cx = context(ide.clone());
        for (path, word, is_denied) in [
            ("src", "director", false),
            ("src/", "director", false),
            (".env", "secret", true),
            ("../outside.ts", "workspace", true),
            ("/etc/passwd", "workspace", true),
            ("C:/x", "workspace", true),
            ("", "filepath", false),
        ] {
            let error = run(&DeleteFile, json!({"filepath": path}), &cx).await.unwrap_err();
            assert!(error.to_string().to_lowercase().contains(word), "{path}: {error}");
            let code = error.downcast_ref::<ToolCallError>().map(|error| error.code);
            assert_eq!(code == Some(ToolCallErrorCode::PermissionDenied), is_denied, "{path}");
        }
        assert!(ide.0.log().is_empty());
    }
}
