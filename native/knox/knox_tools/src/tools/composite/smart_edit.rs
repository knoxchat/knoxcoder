// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_smart_edit`.

use super::{pattern, read, replace_all};
use crate::context::ToolContext;
use crate::tool::{Args, BuiltinTool, Effect, Spec, flag, required};
use crate::write::{self, Change, Writer, Written};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use knox_util::js;
use serde_json::{Value, json};

pub struct SmartEdit;

#[async_trait]
impl BuiltinTool for SmartEdit {
    fn spec(&self) -> Spec {
        Spec {
            name: "composite_smart_edit",
            titles: ["compositeSmartEditToolTitle", "compositeSmartEditToolWants", "compositeSmartEditToolRuns", "compositeSmartEditToolRan"],
            readonly: false,
            group: "Composite",
            description: r#"Edit a file with backup + optional validation:
1. Read current content (optional backup)
2. Apply the requested modification
3. Optionally validate and roll back on failure

Implementation: read → modify → optional validate (not full AST analysis)."#
                .into(),
            parameters: json!({
                "type": "object",
                "required": ["filepath", "modification"],
                "properties": {
                    "filepath": {"type": "string", "description": "Path to the file to edit"},
                    "modification": {
                        "type": "object",
                        "properties": {
                            "type": {
                                "type": "string",
                                "enum": ["insert", "replace", "delete", "refactor", "fix"],
                                "description": "Type of modification",
                            },
                            "target": {"type": "string", "description": "Target location (function name, line number, pattern)"},
                            "content": {"type": "string", "description": "New content for insert/replace operations"},
                            "description": {"type": "string", "description": "Description of what to change for intelligent operations"},
                        },
                    },
                    "validate": {"type": "boolean", "description": "Run validation after modification"},
                    "format": {"type": "boolean", "description": "Format the file after modification"},
                    "backup": {"type": "boolean", "description": "Create a backup before editing"},
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        Effect::Edits
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let path = required(&args, "filepath")?;
        let (uri, original) = read(cx, tool_names::EDIT_FILE, path).await?;
        let has_backup = flag(&args, "backup") != Some(false);
        let empty = Args::new();
        let change = args.get("modification").and_then(Value::as_object).unwrap_or(&empty);

        let mut items = Vec::new();
        let length = js::len(&original);
        if has_backup {
            items.push(ContextItem::new("Backup Created", "Original content saved for rollback", format!("Backup saved ({length} characters)")));
        }
        items.push(ContextItem::new("Original Content", format!("Read {path}"), format!("File read successfully. Length: {length} characters.")));
        items.push(ContextItem::new("Code Analysis", "Structure analysis", js::stringify_pretty(&analyze(path, &original))?));

        let mut modified = modify(&original, change)?;
        let mut is_rolled_back = false;
        if flag(&args, "validate") == Some(true) && modified != original {
            items.push(if is_valid(path, &modified) {
                ContextItem::new("Validation Passed", "Content validation successful", "✅ All validation checks passed")
            } else if has_backup {
                is_rolled_back = true;
                modified.clone_from(&original);
                ContextItem::new("Validation Failed", "Rolling back changes", "Content validation failed. Restoring original content.")
            } else {
                let warning = "Content may have syntax issues but no backup available for rollback.";
                ContextItem::new("Validation Warning", "Validation issues detected", warning)
            });
        }
        if flag(&args, "format") == Some(true) && modified != original {
            modified = format_code(path, &modified);
            items.push(ContextItem::new("Formatting Applied", "Code formatted", "Applied standard formatting to the content"));
        }

        if change.get("dryRun").and_then(Value::as_bool) == Some(true) {
            items.push(ContextItem::new("Preview", "Modified content preview", modified));
            return Ok(items);
        }
        if modified == original {
            // 2.x told the model of a success, also when the target was not in the file.
            let reason = if is_rolled_back { "The file has its original content." } else { "The modification changes nothing: check its type and target." };
            items.push(ContextItem::new("Not Modified", format!("Left {path} as it was"), reason));
            return Ok(items);
        }
        let done = format!("File modified successfully. New length: {} characters.", js::len(&modified));
        let change = Change { path: path.into(), uri, before: Some(original), after: Some(modified), move_to: None };
        let writer = Writer { tool: tool_names::EDIT_FILE, action: "Edit file" };
        match write::commit(cx, writer, vec![change]).await.map_err(|failure| failure.explained(str::to_string))? {
            Written::Done(warnings) => {
                items.push(ContextItem::new("Modification Complete", format!("Updated {path}"), done));
                items.extend(warnings);
            }
            Written::Blocked(item) => items.push(item),
        }
        Ok(items)
    }
}

fn extension(path: &str) -> String {
    path.rsplit('.').next().unwrap_or_default().to_lowercase()
}

/// What looks like a module of JavaScript. In C, assembly and Kconfig the same words mean something else (HL-39).
fn analyze(path: &str, content: &str) -> Value {
    let lines = content.split('\n').count();
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    if re!(r"(?i)^(Makefile|Kconfig|Kbuild)").is_match(name) || re!(r"(?i)\.(c|h|cc|cpp|cxx|hpp|hh|s|lds|ld)$").is_match(name) {
        let note = "C/asm/Kconfig — JS import/export/class heuristics skipped";
        return json!({"totalLines": lines, "skippedJsHeuristics": true, "note": note});
    }
    json!({
        "totalLines": lines,
        "hasImports": content.contains("import ") || content.contains("require("),
        "hasExports": content.contains("export ") || content.contains("module.exports"),
        "hasClasses": content.contains("class "),
        "hasFunctions": re!(r"function\s+\w+|const\s+\w+\s*=\s*(async\s*)?\(|=>\s*\{").is_match(content),
        "skippedJsHeuristics": false,
    })
}

/// Inserts before the first place of the target; replaces or deletes what its pattern matches. Other types change nothing.
fn modify(original: &str, change: &Args) -> Result<String> {
    let own = |key: &str| change.get(key).and_then(Value::as_str);
    let Some(target) = own("target").filter(|target| !target.is_empty()) else { return Ok(original.into()) };
    Ok(match (own("type").filter(|kind| !kind.is_empty()).unwrap_or("insert"), own("content")) {
        ("insert", Some(content)) => match original.find(target) {
            Some(at) => format!("{}{content}{}", &original[..at], &original[at..]),
            None => original.into(),
        },
        ("replace", Some(content)) => replace_all(original, &pattern(target)?, content),
        ("delete", _) => pattern(target)?.replace_all(original, "").into_owned(),
        _ => original.into(),
    })
}

fn is_valid(path: &str, content: &str) -> bool {
    match extension(path).as_str() {
        "json" => serde_json::from_str::<Value>(content).is_ok(),
        "ts" | "js" | "tsx" | "jsx" => content.matches('{').count() == content.matches('}').count(),
        _ => true,
    }
}

fn format_code(path: &str, content: &str) -> String {
    let content = content.replace("\r\n", "\n");
    match extension(path).as_str() {
        "json" => serde_json::from_str::<Value>(&content).and_then(|value| js::stringify_pretty(&value)).unwrap_or(content),
        "ts" | "js" | "tsx" | "jsx" => {
            let content = content.replace('\t', "  ");
            let content = re!(r"(?m)[ \t]+$").replace_all(&content, "");
            format!("{}\n", js::trim(&re!(r"\n{3,}").replace_all(&content, "\n\n")))
        }
        _ => format!("{}\n", js::trim(&content)),
    }
}
