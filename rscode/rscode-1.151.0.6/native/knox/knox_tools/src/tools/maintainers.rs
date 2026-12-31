// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_maintainers` (`implementations/maintainers.ts`).

use crate::context::ToolContext;
use crate::folders::{has_file, read_named};
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, text};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::policy::paths::{home_dir, is_outside_workspace};
use knox_config::policy::{self, PolicyInput};
use knox_config::tool_names;
use knox_shell::maintainers::{MaintainerRecord, format_maintainer_hits, lookup_maintainers, parse_maintainers, search_maintainers};
use knox_types::{ContextItem, ToolCallError, ToolCallErrorCode};
use serde_json::json;

pub struct Maintainers;

#[async_trait]
impl BuiltinTool for Maintainers {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::MAINTAINERS,
            titles: ["maintainers", "wouldLikeToMaintainers", "isReadingMaintainers", "hasReadMaintainers"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: r#"Look up Linux/QEMU MAINTAINERS without dumping the file.

Ops:
- lookup: who owns a path (F:/X: glob match, most specific first). path=mm/filemap.c
- search: subsystem title / M: / L: / F: substring (query=mm or "MEMORY MANAGEMENT")
- list: subsystem titles (optional query prefix, cap 40)

Do not read MAINTAINERS with builtin_read_file. scripts/get_maintainer.pl is mentioned when present."#
                .into(),
            parameters: json!({
                "type": "object",
                "required": [],
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": ["lookup", "search", "list"],
                        "description": "lookup (path), search (query), or list. Inferred from path/query when omitted.",
                    },
                    "path": {"type": "string", "description": "Workspace-relative file or directory (lookup)."},
                    "query": {"type": "string", "description": "Substring for search, or title prefix for list."},
                    "file": {"type": "string", "description": "Optional MAINTAINERS path (default workspace root)."},
                },
            }),
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let ide = &*cx.ide;
        let (path, query) = (text(&args, "path").or_else(|| text(&args, "filepath")), text(&args, "query").or_else(|| text(&args, "symbol")));
        let op = text(&args, "op").or_else(|| text(&args, "action")).map(str::to_lowercase);
        let op = op.as_deref().unwrap_or(match (path, query) {
            (Some(_), _) => "lookup",
            (None, Some(_)) => "search",
            (None, None) => "list",
        });
        let answer = |description: &str, content: String| Ok(vec![ContextItem::new("MAINTAINERS", description, content)]);

        let file = text(&args, "file");
        if let Some(file) = file {
            check_file(file, cx).await?;
        }
        let records = match read_named(ide, file, &["MAINTAINERS", "MAINTAINERS.txt"], NO_FILE).await? {
            Ok(text) => parse_maintainers(&text),
            Err(missing) => return answer("missing", missing.into()),
        };
        let hint = if has_file(ide, "scripts/get_maintainer.pl").await? {
            let path = path.map(|path| format!(" {path}")).unwrap_or_default();
            format!("\n\nscripts/get_maintainer.pl is present: `perl scripts/get_maintainer.pl -f{path}`")
        } else {
            String::new()
        };
        match (op, path, query) {
            ("lookup", None, _) => answer("missing path", "lookup needs path=mm/filemap.c (workspace-relative).".into()),
            ("lookup", Some(path), _) => {
                let empty = format!("No MAINTAINERS record matches {path}. Try search= or a parent directory.");
                answer(path, format_maintainer_hits(&lookup_maintainers(&records, path, MAX_LOOKUP), MAX_LOOKUP, &empty) + &hint)
            }
            ("search", _, None) => answer("missing query", "search needs query=mm or query=\"MEMORY MANAGEMENT\".".into()),
            ("search", _, Some(query)) => {
                let empty = format!("No MAINTAINERS record contains \"{query}\".");
                answer(query, format_maintainer_hits(&search_maintainers(&records, query, MAX_FOUND), MAX_FOUND, &empty) + &hint)
            }
            ("list", _, query) => answer("list", titles(&records, query.unwrap_or_default()) + &hint),
            _ => answer("invalid op", "Unknown op. Use lookup, search, or list.".into()),
        }
    }
}

const NO_FILE: &str = "No MAINTAINERS file at the workspace root. This tool is for Linux/QEMU trees — do not dump a random file.";
const MAX_LISTED: usize = 40;
const MAX_LOOKUP: usize = 8;
const MAX_FOUND: usize = 12;

/// The policy looks at the arguments that are named like paths, and `file` is not one of them.
async fn check_file(file: &str, cx: &ToolContext) -> Result<()> {
    let dirs = match &cx.options.workspace_dirs {
        Some(dirs) => dirs.clone(),
        None => cx.ide.workspace_dirs().await?,
    };
    let (home, args) = (home_dir(), json!({ "filepath": file }));
    let policy = cx.options.policy.as_ref();
    policy::assert_allowed(&PolicyInput {
        tool_name: tool_names::MAINTAINERS,
        args: Some(&args),
        policy,
        workspace_dirs: &dirs,
        home: Some(&home),
        ..PolicyInput::default()
    })?;
    if is_outside_workspace(file, &dirs, &home) {
        let message = format!("Refusing to read \"{file}\": it is outside the workspace.");
        return Err(ToolCallError::new(ToolCallErrorCode::PermissionDenied, tool_names::MAINTAINERS, message).into());
    }
    Ok(())
}

/// The subsystems with `query` in their title, each with its first two files.
fn titles(records: &[MaintainerRecord], query: &str) -> String {
    let query = query.to_lowercase();
    let lines: Vec<String> = records
        .iter()
        .filter(|record| record.title.to_lowercase().contains(&query))
        .take(MAX_LISTED)
        .map(|MaintainerRecord { title, files, .. }| match files.as_slice() {
            [] => title.clone(),
            files => format!("{title}  ({})", files[..files.len().min(2)].join(", ")),
        })
        .collect();
    if lines.is_empty() {
        return "MAINTAINERS has no subsystem titles.".into();
    }
    let footer = if lines.len() == MAX_LISTED { format!("\ntruncated at {MAX_LISTED}; pass a narrower query") } else { String::new() };
    lines.join("\n") + &footer
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemoryIde, context, run};

    const FILE: &str = "MEMORY MANAGEMENT\nM:\tA Person <a@example.org>\nF:\tmm/\n\nFILESYSTEMS [GENERIC]\nM:\tB Person <b@example.org>\nF:\tfs/\n";

    #[tokio::test]
    async fn the_op_follows_from_the_arguments() {
        let cx = context(MemoryIde::with([("file:///ws/MAINTAINERS", FILE), ("file:///ws/scripts/get_maintainer.pl", "")]));
        let answer = async |args| run(&Maintainers, args, &cx).await.unwrap().remove(0);
        let owner = answer(json!({"path": "mm/filemap.c"})).await;
        assert!(
            owner.content.contains("A Person") && !owner.content.contains("FILESYSTEMS") && owner.content.ends_with("-f mm/filemap.c`"),
            "{}",
            owner.content
        );
        assert!(answer(json!({"query": "memory"})).await.content.contains("A Person"));
        let list = answer(json!({})).await;
        assert!(list.content.starts_with("MEMORY MANAGEMENT  (mm/)\nFILESYSTEMS [GENERIC]  (fs/)\n\n"), "{}", list.content);
    }

    #[tokio::test]
    async fn another_file_has_to_be_in_the_workspace() {
        let cx = context(MemoryIde::with([("file:///ws/doc/OWNERS", FILE), ("file:///etc/OWNERS", FILE)]));
        assert!(run(&Maintainers, json!({"file": "doc/OWNERS"}), &cx).await.unwrap()[0].content.contains("MEMORY"));
        for file in ["/etc/OWNERS", "../etc/OWNERS", "file:///etc/OWNERS"] {
            let error = run(&Maintainers, json!({ "file": file }), &cx).await.unwrap_err();
            assert_eq!(error.downcast_ref::<ToolCallError>().unwrap().code, ToolCallErrorCode::PermissionDenied, "{file}");
        }
    }
}
