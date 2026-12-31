// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_lsp` (`implementations/lsp.ts`): what the language servers of the editor know.

use crate::context::ToolContext;
use crate::tags;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, PathLines, Spec, number, text};
use crate::verify::{is_beyond_lsp, is_rust};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::agent_profile::WorkspaceKind;
use knox_config::project_path;
use knox_config::tool_names;
use knox_shell::compile_commands::{LspOutcome, find_compile_commands, lsp_failure_advice};
use knox_types::{ContextItem, Ide, Location, Position};
use knox_util::{js, uri};
use serde::Serialize;
use serde_json::json;

pub struct Lsp;

#[async_trait]
impl BuiltinTool for Lsp {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::LSP,
            titles: ["lspToolTitle", "lspToolWants", "lspToolRuns", "lspToolRan"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: r#"Interact with Language Server Protocol (LSP) servers to get code intelligence features.

Supported operations:
- goToDefinition: Find where a symbol is defined
- findReferences: Find all references to a symbol
- hover: Get hover information (documentation, type info) for a symbol
- documentSymbol: Get all symbols (functions, classes, variables) in a document
- workspaceSymbol: Search for symbols across the entire workspace (requires query)
- goToImplementation: Find implementations of an interface or abstract method
- prepareCallHierarchy: Get call hierarchy item at a position (functions/methods)
- incomingCalls: Find all functions/methods that call the function at a position
- outgoingCalls: Find all functions/methods called by the function at a position

workspaceSymbol requires:
- query: Symbol name to search (e.g. copy_process)

documentSymbol requires:
- filePath: The file to inspect

All other operations require:
- filePath: The absolute or relative path to the file
- line: The line number (1-based, as shown in editors)
- character: The character offset (1-based, as shown in editors)

Note: LSP servers must be configured for the file type.
- If no language server is installed, the error says so (not a missing compile DB).
- Kernel/C trees typically need compile_commands.json for clangd. Generate it once with `bear -- make`, `compiledb -n make`, or `python scripts/clang-tools/gen_compile_commands.py`. Do not invent include paths.
- If clangd is not ready but `tags` or `cscope.out` exists, workspaceSymbol falls back to those (`make tags`).
- On Rust (.rs): hover / goToDefinition before writing a method call. rust-analyzer hover includes types (inlays). Prefer goToDefinition into dependency source over docs.rs guesses.
- If rust-analyzer is missing, empty Rust results say so — use builtin_build (cargo check) and read ~/.cargo/registry/src or vendor/. Never mention compile_commands.json for Rust."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["operation"],
                "properties": {
                    "operation": {
                        "type": "string",
                        "enum": [
                            "goToDefinition",
                            "findReferences",
                            "hover",
                            "documentSymbol",
                            "workspaceSymbol",
                            "goToImplementation",
                            "prepareCallHierarchy",
                            "incomingCalls",
                            "outgoingCalls",
                        ],
                        "description": "The LSP operation to perform",
                    },
                    "query": {"type": "string", "description": "Symbol query for workspaceSymbol (e.g. copy_process). Ignored for other operations."},
                    "filePath": {"type": "string", "description": "The absolute or relative path to the file"},
                    "line": {"type": "number", "description": "The line number (1-based, as shown in editors)"},
                    "character": {"type": "number", "description": "The character offset (1-based, as shown in editors)"},
                },
            }),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[("filePath", &["filepath", "file_path", "path", "file"])]
    }

    fn take_lines(&self, args: &mut Args, key: &str, lines: PathLines) {
        if matches!(key, "filePath" | "filepath") && args.get("line").is_none_or(|line| line.is_null()) {
            args.insert("line".into(), lines.start.into());
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let ide = &*cx.ide;
        let Some(operation) = text(&args, "operation") else { return missing("operation", "unknown") };
        if operation == "workspaceSymbol" {
            let Some(query) = text(&args, "query") else { return missing("query", operation) };
            return workspace_symbol(ide, query, text(&args, "filePath")).await;
        }

        let Some(path) = text(&args, "filePath") else { return missing("filePath", operation) };
        let Some(uri) = project_path::existing(ide, path).await? else {
            return error_item(format!("File not found: {path}"), format!("File not found: {path}"));
        };
        let name = uri::describe(&uri, &ide.workspace_dirs().await?)?.found.relative_path_or_basename;
        let (place, answer) = if operation == "documentSymbol" {
            (name, ide.document_symbols(&uri).await.and_then(listed))
        } else {
            // The model counts lines and characters from one.
            let position = |key: &str| number(&args, key).filter(|number| *number >= 1.0).map(|number| number as u32);
            let Some(line) = position("line") else { return missing("line (1-based)", operation) };
            let Some(character) = position("character") else { return missing("character (1-based)", operation) };
            let at = Location { filepath: uri.clone(), position: Position { line: line - 1, character: character - 1 } };
            let answer = match operation {
                "goToDefinition" => ide.goto_definition(at).await.and_then(listed),
                "findReferences" => ide.find_references(at).await.and_then(listed),
                "hover" => ide.hover(at).await.map(|text| text.filter(|text| !js::trim(text).is_empty())),
                "goToImplementation" => ide.goto_implementation(at).await.and_then(listed),
                "prepareCallHierarchy" => ide.prepare_call_hierarchy(at).await.and_then(listed),
                "incomingCalls" => ide.incoming_calls(at).await.and_then(listed),
                "outgoingCalls" => ide.outgoing_calls(at).await.and_then(listed),
                _ => return error_item(format!("Unknown operation: {operation}"), format!("Unknown LSP operation: {operation}")),
            };
            (format!("{name}:{line}:{character}"), answer)
        };
        let is_c_like = is_beyond_lsp(&uri);
        with_advice(ide, operation, &place, answer, Some(&uri), is_c_like).await
    }
}

/// A result as the model reads it; `None` when there is nothing in it.
fn listed<T: Serialize>(found: Vec<T>) -> Result<Option<String>> {
    if found.is_empty() { Ok(None) } else { Ok(Some(js::stringify_pretty(&found)?)) }
}

fn error_item(description: String, content: String) -> Result<Vec<ContextItem>> {
    Ok(vec![ContextItem::new("LSP Error", description, content)])
}

fn missing(argument: &str, operation: &str) -> Result<Vec<ContextItem>> {
    error_item(format!("Missing {argument}"), format!("LSP {operation} requires {argument}."))
}

/// The answer, or that there is none and what helps against it (HL-25, RL-26).
async fn with_advice(
    ide: &dyn Ide,
    operation: &str,
    place: &str,
    answer: Result<Option<String>>,
    file: Option<&str>,
    is_c_like: bool,
) -> Result<Vec<ContextItem>> {
    let error = match answer {
        Ok(Some(content)) => return Ok(vec![ContextItem::new(format!("{operation} {place}"), format!("LSP {operation}"), content)]),
        Ok(None) => None,
        Err(error) => Some(error.to_string()),
    };
    let is_rust = file.is_some_and(is_rust);
    let advice = lsp_failure_advice(LspOutcome {
        error: error.as_deref(),
        empty_result: true,
        is_c_like: is_c_like && !is_rust,
        is_rust,
        has_compile_commands: find_compile_commands(ide, file).await?.is_some(),
        via_tags: false,
    });
    let advice = advice.map(|advice| format!("\n\n{advice}")).unwrap_or_default();
    match error {
        Some(error) => error_item(format!("Error performing {operation}"), format!("Error performing LSP {operation} on {place}: {error}{advice}")),
        None => Ok(vec![ContextItem::new(format!("{operation} {place}"), format!("LSP {operation}"), format!("No results found for {operation}{advice}"))]),
    }
}

async fn workspace_symbol(ide: &dyn Ide, query: &str, file: Option<&str>) -> Result<Vec<ContextItem>> {
    let answer = ide.workspace_symbols(query).await.and_then(listed);
    if !matches!(answer, Ok(Some(_)))
        && let Some(found) = tags::find(ide, query).await?
    {
        return Ok(vec![ContextItem::new(format!("workspaceSymbol {query}"), "tags fallback", found)]);
    }
    let is_c_like = file.is_some_and(is_beyond_lsp) || WorkspaceKind::of_workspace(ide).await.is_some_and(WorkspaceKind::is_systems);
    with_advice(ide, "workspaceSymbol", query, answer, file, is_c_like).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::{IdeLayer, Layered};
    use crate::testing::{MemoryIde, TestIde, context, run};
    use anyhow::{anyhow, bail};
    use knox_shell::compile_commands::{COMPILE_COMMANDS_ADVICE, NO_LSP_SERVER_ADVICE, RUST_ANALYZER_ADVICE};
    use knox_types::{LspSymbol, Range, RangeInFile};
    use serde_json::Value;
    use std::sync::{Arc, Mutex};

    /// Language servers that know `copy_process` only.
    struct Servers {
        ide: Arc<dyn Ide>,
        asked: Mutex<Vec<String>>,
        has_server: bool,
    }

    #[async_trait]
    impl IdeLayer for Servers {
        fn inner(&self) -> &Arc<dyn Ide> {
            &self.ide
        }
        async fn workspace_symbols(&self, query: &str) -> Result<Vec<LspSymbol>> {
            self.asked.lock().unwrap().push(query.into());
            let symbol = LspSymbol { name: query.into(), kind: 12, filepath: Some("file:///ws/sched.c".into()), ..LspSymbol::default() };
            Ok(Vec::from_iter((query == "copy_process" && self.has_server).then_some(symbol)))
        }
        async fn goto_definition(&self, location: Location) -> Result<Vec<RangeInFile>> {
            if !self.has_server {
                bail!("No language server is available");
            }
            let is_known = location.position == Position { line: 9, character: 0 };
            Ok(Vec::from_iter(is_known.then(|| RangeInFile { filepath: location.filepath, range: Range::default() })))
        }
        async fn hover(&self, _: Location) -> Result<Option<String>> {
            Ok(None)
        }
        async fn document_symbols(&self, _: &str) -> Result<Vec<LspSymbol>> {
            Err(anyhow!("it crashed"))
        }
    }

    async fn ask(files: Arc<TestIde>, has_server: bool, args: Value) -> ContextItem {
        let ide = Arc::new(Layered(Servers { ide: files, asked: Mutex::default(), has_server }));
        run(&Lsp, args, &context(ide)).await.unwrap().remove(0)
    }

    fn app() -> Arc<TestIde> {
        MemoryIde::with([("file:///ws/src/app.ts", ""), ("file:///ws/src/lib.rs", ""), ("file:///ws/mm/filemap.c", "")])
    }

    #[tokio::test]
    async fn answers_are_json() {
        let item = ask(app(), true, json!({"operation": "workspaceSymbol", "query": " copy_process "})).await;
        let expected = "[\n  {\n    \"name\": \"copy_process\",\n    \"kind\": 12,\n    \"filepath\": \"file:///ws/sched.c\"\n  }\n]";
        assert_eq!((item.name.as_str(), item.description.as_str(), item.content.as_str()), ("workspaceSymbol copy_process", "LSP workspaceSymbol", expected));
        // The line may be a part of the path.
        let item = ask(app(), true, json!({"operation": "goToDefinition", "path": "src/app.ts:10", "character": 1})).await;
        assert_eq!(item.name, "goToDefinition src/app.ts:10:1");
        assert!(item.content.contains("\"filepath\": \"file:///ws/src/app.ts\""), "{}", item.content);
    }

    #[tokio::test]
    async fn missing_arguments_are_named() {
        for (args, expected) in [
            (json!({}), "LSP unknown requires operation."),
            (json!({"operation": "workspaceSymbol"}), "LSP workspaceSymbol requires query."),
            (json!({"operation": "hover"}), "LSP hover requires filePath."),
            (json!({"operation": "hover", "filePath": "src/app.ts"}), "LSP hover requires line (1-based)."),
            (json!({"operation": "hover", "filePath": "src/app.ts", "line": 0, "character": 1}), "LSP hover requires line (1-based)."),
            (json!({"operation": "hover", "filePath": "src/app.ts", "line": 1}), "LSP hover requires character (1-based)."),
            (json!({"operation": "hover", "filePath": "src/none.ts", "line": 1, "character": 1}), "File not found: src/none.ts"),
            (json!({"operation": "fly", "filePath": "src/app.ts", "line": 1, "character": 1}), "Unknown LSP operation: fly"),
        ] {
            let item = ask(app(), true, args).await;
            assert_eq!((item.name.as_str(), item.content.as_str()), ("LSP Error", expected));
        }
    }

    #[tokio::test]
    async fn a_tags_file_helps_out() {
        let tags = "copy_process\tkernel/fork.c\t/^pid_t copy_process(/;\"\tf\n";
        let ide = MemoryIde::with([("file:///ws/tags", tags)]);
        let item = ask(ide, false, json!({"operation": "workspaceSymbol", "query": "copy_process"})).await;
        assert_eq!(item.description, "tags fallback");
        assert!(item.content.starts_with("Resolved via tags") && item.content.contains("kernel/fork.c"), "{}", item.content);
        let item = ask(app(), true, json!({"operation": "workspaceSymbol", "query": "schedule"})).await;
        assert_eq!(item.content, "No results found for workspaceSymbol");
    }

    #[tokio::test]
    async fn advice_fits_the_language() {
        let at = |path: &str, operation: &str| json!({"operation": operation, "filePath": path, "line": 4, "character": 8});
        let empty = "No results found for goToDefinition\n\n";
        let c = ask(app(), true, at("mm/filemap.c", "goToDefinition")).await;
        assert_eq!(c.content, format!("{empty}{COMPILE_COMMANDS_ADVICE}"));
        let rust = ask(app(), true, at("src/lib.rs", "hover")).await;
        assert_eq!(rust.content, format!("No results found for hover\n\n{RUST_ANALYZER_ADVICE}"));
        let script = ask(app(), false, at("src/app.ts", "goToDefinition")).await;
        let error = "Error performing LSP goToDefinition on src/app.ts:4:8: No language server is available";
        assert_eq!((script.description.as_str(), script.content), ("Error performing goToDefinition", format!("{error}\n\n{NO_LSP_SERVER_ADVICE}")));
        let crashed = ask(app(), true, json!({"operation": "documentSymbol", "filePath": "src/app.ts"})).await;
        assert_eq!(crashed.content, "Error performing LSP documentSymbol on src/app.ts: it crashed");
    }

    #[tokio::test]
    async fn a_systems_workspace_without_symbols_needs_compile_commands() {
        let files = [("file:///ws/Kconfig", ""), ("file:///ws/Makefile", ""), ("file:///ws/arch/x86/a.c", "")];
        let args = json!({"operation": "workspaceSymbol", "query": "schedule"});
        let item = ask(MemoryIde::with(files), true, args.clone()).await;
        assert_eq!(item.content, format!("No results found for workspaceSymbol\n\n{COMPILE_COMMANDS_ADVICE}"));
        let ide = MemoryIde::with(files);
        ide.0.put("file:///ws/compile_commands.json", "[]");
        assert_eq!(ask(ide, true, args).await.content, "No results found for workspaceSymbol");
    }
}
