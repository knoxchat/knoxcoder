// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_exact_search` (`implementations/exactSearch.ts`): text in files, with ripgrep.

use crate::context::ToolContext;
use crate::ripgrep::{self, Mode, NO_MATCHES, Summary, TRUNCATION_HINT, UNLIMITED};
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, flag, number, required, text};
use crate::truncate::{MAX_CHARS, cap_chars};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::agent_profile::WorkspaceKind;
use knox_config::tool_names;
use knox_types::{ContextItem, SearchOptions};
use knox_util::uri;
use serde_json::json;

pub struct ExactSearch;

#[async_trait]
impl BuiltinTool for ExactSearch {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::EXACT_SEARCH,
            titles: ["exactSearch", "wouldLikeToSearch", "isSearching", "hasSearched"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: r#"Search file contents with ripgrep. Literal, case-insensitive match by default (code snippets can be pasted as-is); set pcre2=true or fixedStrings=false for regex. Output is grouped by file with line numbers; binary and ignored files are skipped, long lines truncated. Honors `.gitignore` and `.knoxignore` (including nested `.knoxignore`).
On large trees (kernel, QEMU) always pass path and fileType (e.g. path="mm", fileType="c"). Default maxResults is 50 (200 on systems workspaces); if truncated, narrow with path/fileType or page with offset.
Examples: query="Game::new" path="src"; query="useState" fileGlob="src/**/*.tsx"; query="TODO" outputMode="files_with_matches"; query="a|b" pcre2=true."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": {"type": "string", "description": "Text to find. Literal unless pcre2 or fixedStrings=false."},
                    "path": {"type": "string", "description": "Directory or file to search, workspace-relative (e.g. 'mm', 'src')."},
                    "fileType": {"type": "string", "description": "ripgrep type (c, asm, kconfig, make, ts, rust, py). Unknown names become *.ext."},
                    "fileGlob": {"type": "string", "description": "Only files matching this glob."},
                    "excludeGlob": {"type": "string", "description": "Skip files matching this glob."},
                    "contextLines": {"type": "number", "description": "Lines of context around each match (default 2)."},
                    "beforeContext": {"type": "number", "description": "Context lines before a match."},
                    "afterContext": {"type": "number", "description": "Context lines after a match."},
                    "maxResults": {"type": "number", "description": "Max matches (default 50, 200 on systems; -1 unlimited)."},
                    "offset": {"type": "number", "description": "Skip this many matches (paging)."},
                    "caseSensitive": {"type": "boolean", "description": "Default false."},
                    "wholeWord": {"type": "boolean", "description": "Whole words only."},
                    "multiline": {"type": "boolean", "description": "Let matches span lines."},
                    "hidden": {"type": "boolean", "description": "Search hidden files."},
                    "follow": {"type": "boolean", "description": "Follow symlinks."},
                    "fixedStrings": {"type": "boolean", "description": "Literal match (default true). False = Rust regex."},
                    "pcre2": {"type": "boolean", "description": "PCRE2 regex (lookaround, backreferences)."},
                    "outputMode": {
                        "type": "string",
                        "enum": ["content", "files_with_matches", "count"],
                        "description": "content (default), files_with_matches, or count.",
                    },
                },
            }),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[
            ("query", &["pattern", "search", "regex"]),
            ("path", &["directory", "dir", "target_directory", "cwd"]),
            ("fileGlob", &["glob", "include", "include_glob"]),
            ("excludeGlob", &["exclude", "exclude_glob"]),
            ("maxResults", &["head_limit", "limit", "max"]),
            ("outputMode", &["output_mode"]),
        ]
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        required(&args, "query")?;
        // The spaces around it count.
        let query = args["query"].as_str().unwrap_or_default();
        let is_systems = WorkspaceKind::of_workspace(&*cx.ide).await.is_some_and(WorkspaceKind::is_systems);
        let options = options(&args, is_systems);
        let folders: Vec<_> = cx.ide.workspace_dirs().await?.iter().map(|dir| uri::to_path(dir)).collect();
        let mut content = ripgrep::search(&cx.services.ripgrep, &folders, query, &options, ripgrep::time_limit()).await?;

        let mode = Mode::of(options.output_mode.as_deref());
        let Summary { files, matches } = ripgrep::summarize(&content, mode);
        // The limit may have cut off more in a single file.
        let is_full = options.max_results.is_some_and(|max| max > 0 && matches >= max as usize);
        if is_full && !content.contains(TRUNCATION_HINT) {
            content = format!("{}\n{TRUNCATION_HINT}", content.trim_end());
        }
        let content = cap_chars(&content, MAX_CHARS, "pass maxResults/path/fileType to narrow");
        let summary = match mode {
            _ if files == 0 && (content.starts_with("Error:") || content.starts_with("Search error:")) => {
                content.lines().next().unwrap_or_default().to_string()
            }
            _ if files == 0 => NO_MATCHES.to_string(),
            Mode::Files => format!("Found {files} file(s)"),
            _ => format!("Found {matches} match(es) in {files} file(s)"),
        };
        Ok(vec![ContextItem::new("Search Results", format!("Exact search results for \"{query}\" - {summary}"), content)])
    }
}

/// Kernel-sized trees get more results (HL-22).
fn options(args: &Args, is_systems: bool) -> SearchOptions {
    let lines = |key: &str| number(args, key).map(|lines| lines as u32);
    let string = |key: &str| text(args, key).map(str::to_string);
    let default_max = if is_systems { ripgrep::SYSTEMS_MAX_RESULTS } else { ripgrep::DEFAULT_MAX_RESULTS };
    SearchOptions {
        path: string("path"),
        file_type: string("fileType"),
        file_glob: string("fileGlob"),
        exclude_glob: string("excludeGlob"),
        context_lines: lines("contextLines"),
        before_context: lines("beforeContext"),
        after_context: lines("afterContext"),
        max_results: Some(number(args, "maxResults").map_or(default_max, |max| if max < 0.0 { UNLIMITED } else { max as u32 })),
        offset: lines("offset"),
        case_sensitive: flag(args, "caseSensitive"),
        whole_word: flag(args, "wholeWord"),
        multiline: flag(args, "multiline"),
        hidden: flag(args, "hidden"),
        follow: flag(args, "follow"),
        fixed_strings: flag(args, "fixedStrings"),
        pcre2: flag(args, "pcre2"),
        output_mode: string("outputMode"),
        ..SearchOptions::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Services;
    use crate::ripgrep::tests::binary;
    use crate::testing::{self, context, run};
    use knox_util::fs_ide::FileSystemIde;
    use knox_util::testing::TempDir;
    use std::fs;
    use std::sync::Arc;

    #[test]
    fn systems_workspaces_get_more_results() {
        for (args, is_systems, max) in
            [(json!({}), true, 200), (json!({}), false, 50), (json!({"maxResults": 12}), true, 12), (json!({"maxResults": -1}), false, UNLIMITED)]
        {
            assert_eq!(options(&testing::args(args), is_systems).max_results, Some(max));
        }
    }

    /// A folder with a file for each path, and a context for it.
    fn repository(files: &[(&str, &str)]) -> Option<(TempDir, ToolContext)> {
        let ripgrep = binary()?;
        let temp = TempDir::new("exact-search");
        for (path, text) in files {
            let path = temp.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let mut cx = context(Arc::new(FileSystemIde::new(uri::from_path(temp.path()))));
        cx.services = Arc::new(Services { ripgrep, ..Services::default() });
        Some((temp, cx))
    }

    #[tokio::test]
    async fn results_have_a_summary() {
        let Some((_temp, cx)) = repository(&[("a.ts", "foo(bar\nx\nfoo(bar\n"), ("src/b.ts", "FOO(BAR")]) else { return };
        for (args, description, content) in [
            (json!({"pattern": "foo(bar", "contextLines": 0, "path": "src"}), "\"foo(bar\" - Found 1 match(es) in 1 file(s)", "src/b.ts\n1:FOO(BAR\n"),
            (
                json!({"query": "foo(bar", "limit": 1, "path": "a.ts", "contextLines": 0}),
                "\"foo(bar\" - Found 1 match(es) in 1 file(s)",
                "a.ts\n1:foo(bar\ntruncated; pass maxResults/path/fileType",
            ),
            (json!({"query": "foo", "output_mode": "files_with_matches", "path": "src"}), "\"foo\" - Found 1 file(s)", "src/b.ts\n"),
            (json!({"query": "zzz"}), "\"zzz\" - No matches found", "No matches found"),
            (json!({"query": "x", "path": "nope"}), "\"x\" - Search error: path not found: nope", "Search error: path not found: nope"),
            (
                json!({"query": "f.o|BAR", "pcre2": true, "path": "src", "contextLines": 0}),
                "\"f.o|BAR\" - Found 1 match(es) in 1 file(s)",
                "src/b.ts\n1:FOO(BAR\n",
            ),
        ] {
            let item = run(&ExactSearch, args.clone(), &cx).await.unwrap().remove(0);
            assert_eq!((item.description, item.content.as_str()), (format!("Exact search results for {description}"), content), "{args}");
        }
    }

    #[tokio::test]
    async fn a_kernel_tree_is_recognised() {
        let many = "copy_to_user\n".repeat(120);
        let Some((_temp, cx)) = repository(&[("Kconfig", ""), ("Makefile", ""), ("arch/x", ""), ("mm/filemap.c", &many)]) else { return };
        let item = run(&ExactSearch, json!({"query": "copy_to_user"}), &cx).await.unwrap().remove(0);
        assert!(item.description.ends_with("Found 120 match(es) in 1 file(s)"), "{}", item.description);
    }

    #[tokio::test]
    async fn a_query_is_needed() {
        let cx = context(Arc::new(FileSystemIde::new("file:///tmp/knox-fixture/none")));
        assert_eq!(run(&ExactSearch, json!({"path": "src"}), &cx).await.unwrap_err().to_string(), "Missing or invalid required parameter: query");
    }
}
