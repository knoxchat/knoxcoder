// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_glob` (`implementations/glob.ts`): files by name.

use crate::args::parse_glob;
use crate::context::{CallOptions, ToolContext};
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, number, required, text};
use crate::truncate::{MAX_CHARS, cap_chars};
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_config::policy::glob::Glob as Pattern;
use knox_config::project_path;
use knox_config::tool_names;
use knox_config::walk::{IGNORE_FILES, IgnoreLayers, KERNEL_ARTIFACTS, MAX_ENTRIES};
use knox_types::{ContextItem, FileType, Ide};
use knox_util::i18n::{t, t_with};
use knox_util::{js, uri};
use serde_json::{Value, json};

const MAX_RESULTS: usize = 200;

const SKIPPED: &[&str] = &["node_modules", ".git", "dist", "out", ".next", "__pycache__", ".venv", "venv", "target", "coverage", ".turbo", ".cache"];

/// `build` is a folder of the source tree when it has one of these, as with QEMU.
const BUILD_FILES: &[&str] = &["Makefile", "makefile", "GNUmakefile", "config-host.mak", "build.ninja", "build.make"];

pub struct Glob;

#[async_trait]
impl BuiltinTool for Glob {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GLOB,
            titles: ["glob", "wouldLikeToGlob", "isGlobbing", "hasGlobbed"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: r#"Find files by glob pattern (Claude/OpenCode Glob).

Returns a sorted list of workspace-relative paths (absolute for additional roots in a multi-root window). Skips node_modules, .git, and other junk. Honors `.gitignore` / `.knoxignore` including nested `.knoxignore`. Skips `build/` unless it looks like an in-tree QEMU/CMake build (Makefile / config-host.mak). Object files (`*.o` / `*.ko`) and vmlinux are omitted unless the pattern asks for them.

On huge trees the result is truncated explicitly (result cap or walk cap) — pass `path` via target_directory (e.g. `mm/`) or raise max_results. Walk cap is 100k entries.

Examples:
- All TypeScript files: pattern="**/*.ts"
- Kernel C under mm: pattern="**/*.c", target_directory="mm"
- Tests under src: pattern="src/**/*.test.ts"
- Bare "*.json" matches at any depth

Prefer this over listing a whole tree when you know the filename pattern. Use builtin_view_subdirectory for a directory tree, builtin_exact_search to search file contents."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["pattern"],
                "properties": {
                    "pattern": {
                        "type": "string",
                        "description": "Glob to match, e.g. '**/*.ts', 'src/**/*.tsx', '*.md'. Bare filename globs match at any depth.",
                    },
                    "target_directory": {"type": "string", "description": "Workspace-relative directory to search from. Default: every workspace root ('.')."},
                    "max_results": {"type": "number", "description": "Maximum paths to return. Default: 200."},
                },
            }),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[("pattern", &["glob", "glob_pattern", "query"]), ("target_directory", &["directory_path", "directory", "path"])]
    }

    fn normalize(&self, args: &mut Args, _options: &CallOptions) {
        if let Some(Value::String(pattern)) = args.get_mut("pattern") {
            *pattern = parse_glob(pattern).filepath;
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let pattern = required(&args, "pattern")?;
        let folder = text(&args, "target_directory").unwrap_or(".");
        let max_results = number(&args, "max_results").filter(|max| *max > 0.0).map_or(MAX_RESULTS, |max| max as usize);
        let ide = &*cx.ide;
        let dirs = match ide.workspace_dirs().await {
            Ok(dirs) if dirs.is_empty() => bail!(t_with("failedToResolveFilePath", &[("filepath", &folder), ("error", &t("noDirsProvided"))])),
            Ok(dirs) => dirs,
            Err(error) => bail!(t_with("failedToResolveFilePath", &[("filepath", &folder), ("error", &error)])),
        };
        let roots = if folder == "." {
            // Paths in the first folder are relative.
            let prefix = |(index, dir): (usize, &String)| if index == 0 { String::new() } else { uri::to_path(dir).to_string_lossy().replace('\\', "/") + "/" };
            dirs.iter().enumerate().map(|root| Root { uri: root.1.clone(), path: String::new(), prefix: prefix(root) }).collect()
        } else {
            match project_path::existing(ide, folder).await? {
                Some(uri) => {
                    let path = folder.replace('\\', "/");
                    vec![Root { uri, path: path.strip_prefix("./").unwrap_or(&path).into(), prefix: String::new() }]
                }
                // That a folder is not there is an answer.
                None => {
                    let content = format!("Directory \"{folder}\" does not exist in this project; no files matched.");
                    return Ok(vec![ContextItem::new("glob", format!("{pattern} in {folder}"), content)]);
                }
            }
        };

        let folders: Vec<&str> = roots.iter().map(|root| root.uri.as_str()).chain(dirs.iter().map(String::as_str)).collect();
        let mut search = Search {
            pattern: Pattern::new(pattern),
            with_objects: re!(r"(?i)\.(o|ko|obj)\b").is_match(pattern),
            with_artifacts: re!(r"(?i)vmlinux|system\.map|module\.symvers|modules\.(order|builtin)").is_match(pattern),
            ignored: IgnoreLayers::load(ide, folders).await,
            max_results,
            visited: 0,
            found: Vec::new(),
        };
        for root in roots {
            search.walk(ide, root).await;
        }

        let (found, visited) = (search.found, search.visited);
        let header = match found.len() {
            count if visited >= MAX_ENTRIES => {
                format!("Found {count} file(s) matching \"{pattern}\" (visited {visited}, stopped at walk cap {MAX_ENTRIES}; use a narrower path).")
            }
            count if count >= max_results => {
                format!("Found {count} file(s) matching \"{pattern}\" (truncated at {max_results}; pass max_results or a narrower path).")
            }
            count => format!("Found {count} file(s) matching \"{pattern}\"."),
        };
        let body = if found.is_empty() { "(no matches)".into() } else { found.join("\n") };
        let body = cap_chars(&body, MAX_CHARS, "pass a narrower path or pattern");
        Ok(vec![ContextItem::new("Glob", header.as_str(), format!("{header}\n\n{body}"))])
    }
}

struct Root {
    uri: String,
    /// What the pattern sees before the path in this folder.
    path: String,
    /// What the model sees before that.
    prefix: String,
}

struct Search {
    pattern: Pattern,
    with_objects: bool,
    with_artifacts: bool,
    ignored: IgnoreLayers,
    max_results: usize,
    visited: usize,
    found: Vec<String>,
}

type Entries = std::vec::IntoIter<(String, FileType)>;

impl Search {
    fn is_over(&self) -> bool {
        self.found.len() >= self.max_results || self.visited >= MAX_ENTRIES
    }

    /// A folder that cannot be read has no files.
    async fn open(&mut self, ide: &dyn Ide, folder: &str) -> Vec<(String, FileType)> {
        let mut entries = ide.list_dir(folder).await.unwrap_or_default();
        entries.sort_by(|(a, _), (b, _)| js::locale_compare(a, b));
        entries
    }

    async fn read_ignore_files(&mut self, ide: &dyn Ide, folder: &str, entries: &[(String, FileType)]) {
        for (name, kind) in entries {
            if *kind == FileType::File && IGNORE_FILES.contains(&name.as_str()) {
                self.ignored.read(ide, folder, name).await;
            }
        }
    }

    async fn walk(&mut self, ide: &dyn Ide, root: Root) {
        if self.is_over() {
            return;
        }
        let is_build = uri::basename(&root.uri).eq_ignore_ascii_case("build");
        let entries = self.open(ide, &root.uri).await;
        self.read_ignore_files(ide, &root.uri, &entries).await;
        let mut open: Vec<(String, String, Entries)> = vec![(root.uri, root.path, entries.into_iter())];
        while let Some((folder, parent, entries)) = open.last_mut() {
            if self.is_over() {
                return;
            }
            let Some((name, kind)) = entries.next() else {
                open.pop();
                continue;
            };
            if matches!(name.as_str(), "." | "..") {
                continue;
            }
            self.visited += 1;
            let Ok(uri) = uri::join(folder, &[&name]) else { continue };
            let is_dir = kind == FileType::Directory;
            if self.ignored.ignores(&uri, is_dir) {
                continue;
            }
            let path = if parent.is_empty() { name.clone() } else { format!("{parent}/{name}") };
            if is_dir {
                if SKIPPED.contains(&name.as_str()) {
                    continue;
                }
                let entries = self.open(ide, &uri).await;
                if name == "build" && !is_build && !entries.iter().any(|(name, _)| BUILD_FILES.contains(&name.as_str())) {
                    continue;
                }
                self.read_ignore_files(ide, &uri, &entries).await;
                open.push((uri, path, entries.into_iter()));
            } else if kind == FileType::File && self.wants(&name) && (self.pattern.is_match(&path) || self.pattern.is_match(&name)) {
                self.found.push(format!("{}{path}", root.prefix));
            }
        }
    }

    /// Object files and what a kernel build leaves are only listed for a pattern that names them.
    fn wants(&self, name: &str) -> bool {
        (self.with_objects || !re!(r"(?i)\.(o|ko|obj)$").is_match(name)) && (self.with_artifacts || !KERNEL_ARTIFACTS.contains(&name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemoryIde, context, run};
    use knox_util::fs_ide::FileSystemIde;
    use std::sync::Arc;

    async fn find(files: &[(&str, &str)], args: Value) -> String {
        let ide = MemoryIde::with([]);
        for (path, text) in files {
            ide.0.put(&format!("file:///ws/{path}"), text);
        }
        run(&Glob, args, &context(ide)).await.unwrap().remove(0).content
    }

    fn empty(paths: &[&'static str]) -> Vec<(&'static str, &'static str)> {
        paths.iter().map(|path| (*path, "")).collect()
    }

    /// The header without its beginning, and the paths.
    fn found(paths: &[&str]) -> impl Fn(&str) -> String {
        let paths = paths.join("\n");
        let count = paths.lines().count();
        move |pattern| format!("Found {count} file(s) matching \"{pattern}\".\n\n{}", if paths.is_empty() { "(no matches)" } else { &paths })
    }

    #[tokio::test]
    async fn files_are_found_by_pattern() {
        let files = empty(&["src/a.ts", "src/b.tsx", "src/nested/c.ts", "README.md", "node_modules/pkg/d.ts", "build/CMakeCache.txt", "foo.o"]);
        for (args, pattern, paths) in [
            (json!({"pattern": "**/*.ts"}), "**/*.ts", &["src/a.ts", "src/nested/c.ts"][..]),
            (json!({"query": "*.ts", "path": "src/nested"}), "*.ts", &["src/nested/c.ts"]),
            (json!({"pattern": "\"src/*.ts\"", "target_directory": "./src/"}), "src/*.ts", &[]),
            (json!({"pattern": "**/*"}), "**/*", &["README.md", "src/a.ts", "src/b.tsx", "src/nested/c.ts"]),
            (json!({"pattern": "**/*.o"}), "**/*.o", &["foo.o"]),
            (json!({"pattern": "*.py"}), "*.py", &[]),
        ] {
            assert_eq!(find(&files, args).await, found(paths)(pattern));
        }
        let missing = find(&files, json!({"pattern": "*", "target_directory": "nope"})).await;
        assert_eq!(missing, "Directory \"nope\" does not exist in this project; no files matched.");
    }

    #[tokio::test]
    async fn a_build_folder_of_the_source_tree_is_searched() {
        let files = empty(&["build/Makefile", "build/qemu-system-x86_64", "build/softmmu/main.c"]);
        assert_eq!(find(&files, json!({"pattern": "**/*.c"})).await, found(&["build/softmmu/main.c"])("**/*.c"));
        let files = empty(&["build/x/build/a.c"]);
        assert_eq!(find(&files, json!({"pattern": "*.c", "path": "build"})).await, found(&["build/x/build/a.c"])("*.c"), "it was asked for");
    }

    #[tokio::test]
    async fn ignore_files_count() {
        let kernel = [
            (".gitignore", "*.ko\ngenerated/\nvmlinux\n"),
            ("mm/filemap.c", ""),
            ("mm/filemap.ko", ""),
            ("generated/foo.c", ""),
            ("vmlinux", ""),
            ("sub/System.map", ""),
        ];
        assert_eq!(find(&kernel, json!({"pattern": "**/*"})).await, found(&[".gitignore", "mm/filemap.c"])("**/*"));
        assert_eq!(find(&kernel, json!({"pattern": "System.map"})).await, found(&["sub/System.map"])("System.map"));
        let nested = [("pkg/.knoxignore", "secret/\n"), ("pkg/ok.ts", ""), ("pkg/secret/hidden.ts", ""), ("keep.ts", "")];
        assert_eq!(find(&nested, json!({"pattern": "**/*.ts"})).await, found(&["keep.ts", "pkg/ok.ts"])("**/*.ts"));
    }

    #[tokio::test]
    async fn results_and_visits_are_limited() {
        let ide = MemoryIde::with([]);
        for folder in 0..20 {
            for file in 0..20 {
                ide.0.put(&format!("file:///ws/d{folder}/f{file}.c"), "");
            }
        }
        let cx = context(ide);
        for (args, max) in [(json!({"pattern": "**/*.c"}), 200), (json!({"pattern": "**/*.c", "max_results": 3.7}), 3)] {
            let content = run(&Glob, args, &cx).await.unwrap().remove(0).content;
            let notice = format!("Found {max} file(s) matching \"**/*.c\" (truncated at {max}; pass max_results or a narrower path).\n\nd0/f0.c\n");
            assert!(content.starts_with(&notice), "{content}");
            assert_eq!(content.lines().filter(|line| line.ends_with(".c")).count(), max);
        }
    }

    #[tokio::test]
    async fn all_workspace_folders_are_searched() {
        let folders = FileSystemIde::new("file:///ws/app").with_workspace_dir("file:///ws/lib");
        let ide = MemoryIde::over(Arc::new(folders), [("file:///ws/app/a.ts", ""), ("file:///ws/lib/src/b.ts", "")]);
        let content = run(&Glob, json!({"pattern": "**/*.ts"}), &context(ide)).await.unwrap().remove(0).content;
        assert_eq!(content, found(&["a.ts", "/ws/lib/src/b.ts"])("**/*.ts"));
    }

    #[tokio::test]
    async fn a_pattern_is_needed() {
        let error = run(&Glob, json!({}), &context(MemoryIde::with([]))).await.unwrap_err();
        assert_eq!(error.to_string(), "Missing or invalid required parameter: pattern");
    }
}
