// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_edit_file` (`implementations/editFile.ts`). [`crate::edit`] finds and replaces the text.

use crate::args::edits;
use crate::context::{CallOptions, ToolContext};
use crate::edit::{self, compact_diff};
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, base_name, file_item, required};
use crate::tools::write_file::FILE_ALIASES;
use crate::write::{self, Change, Writer, Written};
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use knox_util::i18n::t_with;
use serde_json::{Value, json};

pub struct EditFile;

#[async_trait]
impl BuiltinTool for EditFile {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::EDIT_FILE,
            titles: ["editFile", "wouldLikeToEditFile", "isEditingFile", "hasEditedFile"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Surgically replace exact text in an existing file (Claude Edit / Pi edit / StrReplace semantics).

Rules:
- Read the file first. old_string/oldText should uniquely identify the edit.
- Matching is against the original file. Trailing whitespace, smart quotes, unicode dashes, indent, and markdown line-wrapping mismatches are recovered when the block is still unique. oldText/old_str/search aliases and a line-array old_string are accepted. A truncated trailing edits[] entry is skipped.
- If it matches 0 times the call fails. If it matches more than once the call fails unless replace_all is true.
- Several disjoint replacements in one file: edits:[{old_string,new_string}]. Do not emit overlapping or nested edits; merge nearby changes into one edit.
- Prefer this over rewriting the whole file or using the terminal (no cat/echo/heredoc writes).
- For a new file or a full rewrite use builtin_write_file. For several files in one call use builtin_apply_patch."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["filepath"],
                "properties": {
                    "filepath": {"type": "string", "description": "Workspace-relative path of the existing file to edit (e.g. 'src/app.ts')."},
                    "old_string": {
                        "type": "string",
                        "description": "Exact text to find (alias: oldText). Must be unique in the file unless replace_all is true.",
                    },
                    "new_string": {"type": "string", "description": "Replacement text (alias: newText). Empty or omitted deletes old_string."},
                    "replace_all": {
                        "type": "boolean",
                        "description": "If true, replace every occurrence of old_string. Default false (require a unique match).",
                    },
                    "edits": {
                        "type": "array",
                        "description": "Several edits to one file, applied in order and atomically. Use instead of old_string/new_string.",
                        "items": {
                            "type": "object",
                            "required": ["old_string", "new_string"],
                            "properties": {"old_string": {"type": "string"}, "new_string": {"type": "string"}, "replace_all": {"type": "boolean"}},
                        },
                    },
                },
            }),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[FILE_ALIASES, ("replace_all", &["replaceAll"])]
    }

    fn effect(&self) -> Effect {
        Effect::Edits
    }

    fn normalize(&self, args: &mut Args, _options: &CallOptions) {
        for (name, keys) in [("old_string", edits::OLD_KEYS), ("new_string", edits::NEW_KEYS)] {
            if let Some(text) = edits::pick(args, keys) {
                args.insert(name.into(), text.into());
            }
        }
        if let Some(list) = edits::as_list(args.get("edits")) {
            args.insert("edits".into(), Value::Array(list.into_iter().map(edits::normalize).collect()));
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let path = required(&args, "filepath")?;
        let (edits, cut_off) = edit::collect(&args)?;
        let uri = write::target(cx, path).await?;
        if !cx.ide.file_exists(&uri).await? {
            bail!(t_with("fileDoesNotExist", &[("filepath", &path)]));
        }
        let read = cx.ide.read_file(&uri).await;
        let content = read.map_err(|error| anyhow!(t_with("failedToReadFile", &[("filepath", &path), ("error", &error)])))?;
        let is_stale = cx.services.seen_files.is_stale(&uri, &content);

        let edited = edit::apply(path, &content, &edits)?;
        let notes: String = [cut_off, edited.note].iter().filter(|note| !note.is_empty()).map(|note| format!("\n{note}")).collect();
        let name = base_name(path);
        if edited.text == content {
            let text = format!("No change needed in \"{path}\": it already contains the requested text.{notes}\nPath: {uri}");
            return Ok(vec![file_item(name, format!("Already up to date: {path}"), text, &uri)]);
        }
        let diff = compact_diff(&content, &edited.text);

        let change = Change { path: path.into(), uri: uri.clone(), before: Some(content), after: Some(edited.text), move_to: None };
        let writer = Writer { tool: tool_names::EDIT_FILE, action: "Edit file" };
        let explain = |error: &str| t_with("failedToWriteFile", &[("filepath", &path), ("error", &error)]);
        let warnings = match write::commit(cx, writer, vec![change]).await.map_err(|failure| failure.explained(explain))? {
            Written::Done(warnings) => warnings,
            Written::Blocked(item) => return Ok(vec![item]),
        };

        let count = edited.replaced;
        let plural = if count == 1 { "" } else { "s" };
        let of_edits = if edits.len() > 1 { format!(" in {} edits", edits.len()) } else { String::new() };
        let stale = if is_stale { "\nWarning: this file changed on disk since you last read it. Re-read it to confirm the result." } else { "" };
        let text = format!("Updated \"{path}\" ({count} replacement{plural}{of_edits}).{notes}{stale}\n{diff}\nPath: {uri}");
        let mut items = vec![file_item(name, format!("Edited file: {path}"), text, &uri)];
        items.extend(warnings);
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemoryIde, TestIde, context, run};
    use std::sync::Arc;

    const FILE: &str = "file:///ws/src/a.ts";

    async fn edit(ide: &Arc<TestIde>, args: Value) -> Result<String> {
        Ok(run(&EditFile, args, &context(ide.clone())).await?.remove(0).content)
    }

    #[tokio::test]
    async fn the_result_shows_the_change() {
        let ide = MemoryIde::with([(FILE, "one\ntwo\nthree\n")]);
        let result = edit(&ide, json!({"path": "src/a.ts", "oldText": "two", "newText": "2"})).await.unwrap();
        assert_eq!(result, "Updated \"src/a.ts\" (1 replacement).\n@@ line 2: -1 +1 @@\n-two\n+2\nPath: file:///ws/src/a.ts");
        let edits = json!({"filepath": "src/a.ts", "edits": [{"old_string": "one", "new_string": "1"}, {"old_string": "three", "new_string": "3"}]});
        let result = edit(&ide, edits).await.unwrap();
        assert!(result.starts_with("Updated \"src/a.ts\" (2 replacements in 2 edits).\n@@ line 1: -3 +3 @@\n"), "{result}");
        assert_eq!(ide.0.text(FILE).unwrap(), "1\n2\n3\n");
    }

    #[tokio::test]
    async fn one_failure_leaves_the_file_as_it_was() {
        let ide = MemoryIde::with([(FILE, "a a\nb\n")]);
        for (args, message) in [
            (json!({"filepath": "src/a.ts", "old_string": "a", "new_string": "x"}), "matched 2 times"),
            (
                json!({"filepath": "src/a.ts", "edits": [{"old_string": "b", "new_string": "c"}, {"old_string": "zz", "new_string": "c"}]}),
                "Edit 2 of 2 failed (no changes written): ",
            ),
            (json!({"filepath": "src/none.ts", "old_string": "a", "new_string": "x"}), "does not exist"),
            (json!({"filepath": "src/a.ts"}), "old_string"),
        ] {
            let error = edit(&ide, args).await.unwrap_err().to_string();
            assert!(error.contains(message), "{error}");
        }
        assert!(ide.0.log().is_empty());
    }

    #[tokio::test]
    async fn nothing_to_change_is_no_error() {
        let ide = MemoryIde::with([(FILE, "a\n")]);
        let result = edit(&ide, json!({"filepath": "src/a.ts", "old_string": "a", "new_string": "a"})).await.unwrap();
        assert!(result.starts_with("No change needed in \"src/a.ts\": it already contains the requested text.\nSkipped 1 no-op replacement"), "{result}");
        assert!(ide.0.log().is_empty());
    }

    #[tokio::test]
    async fn a_file_that_changed_since_it_was_read() {
        let ide = MemoryIde::with([(FILE, "a\nb\n")]);
        let cx = context(ide.clone());
        cx.services.seen_files.note(FILE, "a\nb\n");
        let edit = async |old: &str, new: &str| {
            run(&EditFile, json!({"filepath": "src/a.ts", "old_string": old, "new_string": new}), &cx).await.unwrap().remove(0).content
        };
        assert!(!edit("a", "c").await.contains("Warning: this file changed on disk"));
        assert!(!edit("c", "d").await.contains("Warning"), "its own edit is known");
        cx.services.seen_files.note(FILE, "other");
        assert!(edit("d", "e").await.contains("(1 replacement).\nWarning: this file changed on disk since you last read it."));
    }
}
