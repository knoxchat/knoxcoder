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
            description: r#"Replace text in an existing file.

Rules:
- Read the file first and copy old_string from it as it is now: the lines to change, and only as many around them as make the place unique (usually 1-5 lines in all).
- Several changes in one file go into one call: edits:[{old_string,new_string}], each small and apart from the others. They are matched against the file as it was, then in order.
- Each edit that matches is written, also when another one does not. The result names those that failed and shows what is really there: send only these again, with the exact text.
- Differences in spacing, line wrapping, quotes and dashes are tolerated, and so are context lines that are out of date, while the place is unique. The lines that you change have to be right.
- An edit that matches more than once fails unless replace_all is true.
- The result has the changed lines with their line numbers, so the file does not have to be read again before the next edit.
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
                        "description": "Several edits to one file, applied in order. Use instead of old_string/new_string.",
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
        let (all, failed) = (edits.len(), edited.failed.len());
        let of_edits = match failed {
            0 if all > 1 => format!(" in {all} edits"),
            0 => String::new(),
            _ => format!(" in {} of {all} edits", all - failed),
        };
        let missing = match failed {
            0 => String::new(),
            _ => {
                let (are, these) = if failed == 1 { ("1 edit is", "this one") } else { (&*format!("{failed} edits are"), "these") };
                format!("\n{are} NOT in the file yet. All others are written: send only {these} again.\n{}\n", edited.failed.join("\n"))
            }
        };
        let stale = if is_stale { "\nWarning: this file changed on disk since you last read it. Re-read it to confirm the result." } else { "" };
        let text = format!("Updated \"{path}\" ({count} replacement{plural}{of_edits}).{missing}{notes}{stale}\n{diff}\nPath: {uri}");
        let mut items = vec![file_item(name, format!("Edited file: {path}{}", if failed > 0 { of_edits } else { String::new() }), text, &uri)];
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
        assert_eq!(
            result,
            "Updated \"src/a.ts\" (2 replacements in 2 edits).\n@@ line 1: -1 +1 @@\n-one\n+1\n@@ line 3: -1 +1 @@\n-three\n+3\nPath: file:///ws/src/a.ts"
        );
        assert_eq!(ide.0.text(FILE).unwrap(), "1\n2\n3\n");
    }

    #[tokio::test]
    async fn a_failure_leaves_the_file_as_it_was() {
        let ide = MemoryIde::with([(FILE, "a a\nb\n")]);
        for (args, message) in [
            (json!({"filepath": "src/a.ts", "old_string": "a", "new_string": "x"}), "matched 2 times"),
            (
                json!({"filepath": "src/a.ts", "edits": [{"old_string": "yy", "new_string": "c"}, {"old_string": "zz", "new_string": "c"}]}),
                "2 of 2 edits failed (no changes written).\nEdit 1: ",
            ),
            (json!({"filepath": "src/none.ts", "old_string": "a", "new_string": "x"}), "does not exist"),
            (json!({"filepath": "src/a.ts"}), "old_string"),
        ] {
            let error = edit(&ide, args).await.unwrap_err().to_string();
            assert!(error.contains(message), "{error}");
        }
        assert!(ide.0.log().is_empty());
    }

    /// 2.x wrote none of them, and the model sent all of them again.
    #[tokio::test]
    async fn the_edits_that_fit_are_written_and_the_others_named() {
        let text = "const a = 1;\nbutton.setAttribute(\"aria-label\", isHidden ? \"Hide\" : \"Show\");\nconst c = 3;\n";
        let ide = MemoryIde::with([(FILE, text)]);
        let edits = json!([
            {"old_string": "const a = 1;", "new_string": "const a = 10;"},
            {"old_string": "button.setAttribute(\"aria-label\", hidden ? \"Show\" : \"Hide\");", "new_string": "button.hide();"},
            {"old_string": "const c = 3;", "new_string": "const c = 30;"},
        ]);
        let cx = context(ide.clone());
        let item = run(&EditFile, json!({"filepath": "src/a.ts", "edits": edits}), &cx).await.unwrap().remove(0);
        assert_eq!(item.description, "Edited file: src/a.ts in 2 of 3 edits");
        let shown = "   1 | const a = 10;\n   2 | button.setAttribute(\"aria-label\", isHidden ? \"Hide\" : \"Show\");\n   3 | const c = 30;\n   4 | ";
        let expected = format!(
            "Updated \"src/a.ts\" (2 replacements in 2 of 3 edits).\n1 edit is NOT in the file yet. All others are written: send only this one again.\nEdit 2: old_string was not found in \"src/a.ts\". The closest text in the file now is:\n{shown}\nSend this edit again"
        );
        assert!(item.content.starts_with(&expected), "{}", item.content);
        assert!(
            item.content.ends_with(
                "\n@@ line 1: -1 +1 @@\n-const a = 1;\n+const a = 10;\n@@ line 3: -1 +1 @@\n-const c = 3;\n+const c = 30;\nPath: file:///ws/src/a.ts"
            ),
            "{}",
            item.content
        );
        assert_eq!(ide.0.text(FILE).unwrap(), text.replace("= 1;", "= 10;").replace("= 3;", "= 30;"));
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
