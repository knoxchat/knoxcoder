// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_view_subdirectory` (`implementations/viewSubdirectory.ts`): a folder as a tree, a list or a table, with numbers about it.

use crate::context::{CallOptions, ToolContext};
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, flag, is_missing, number, text};
use crate::truncate::{MAX_CHARS, cap_chars};
use anyhow::Result;
use async_trait::async_trait;
use chrono::{Local, TimeZone};
use indexmap::IndexMap;
use knox_config::project_path;
use knox_config::tool_names;
use knox_config::walk::{IGNORE_FILES, IgnoreLayers};
use knox_types::{ContextItem, FileType, Ide};
use knox_util::i18n::{t, t_with};
use knox_util::log::Logger;
use knox_util::{clock, js, uri};
use regex::Regex;
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::fmt::Write;

const LOG: Logger = Logger("ViewSubdirectory");

const EXCLUDED: &[&str] = &[
    "node_modules",
    ".git",
    "dist",
    "build",
    ".next",
    "__pycache__",
    ".venv",
    "venv",
    ".pytest_cache",
    ".mypy_cache",
    "target",
    ".DS_Store",
    "*.pyc",
    "*.pyo",
    "*.class",
    "*.o",
    "*.obj",
];

pub struct ViewSubdirectory;

#[async_trait]
impl BuiltinTool for ViewSubdirectory {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::VIEW_SUBDIRECTORY,
            titles: ["viewSubdirectory", "wouldLikeToViewDir", "isGettingDir", "hasViewedDir"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: r#"List a directory tree (sorted, depth-limited). Ignores node_modules, .git, dist, build and honors .gitignore/.knoxignore; capped at maxFiles (default 1000). Use builtin_glob when you only need files matching a pattern.
Examples: directory_path="src", depth=1; directory_path="src", fileTypes=["ts","tsx"], depth=3."#.into(),
            parameters: json!({
                "type": "object",
                "required": [],
                "properties": {
                    "directory_path": {"type": "string", "description": "Directory relative to the workspace root ('.' for the root; defaults to '.')."},
                    "depth": {"type": "number", "description": "Max depth; 1 = immediate children, -1 = unlimited (default)."},
                    "fileTypes": {"type": "array", "items": {"type": "string"}, "description": "Only these extensions, e.g. ['ts','tsx']."},
                    "pattern": {"type": "string", "description": "Glob for files to include."},
                    "excludePatterns": {"type": "array", "items": {"type": "string"}, "description": "Globs to exclude (replaces the default junk list)."},
                    "includeHidden": {"type": "boolean", "description": "Include dotfiles."},
                    "includeStats": {"type": "boolean", "description": "Add size, line count, mtime."},
                    "includeGitStatus": {"type": "boolean", "description": "Add git status per file."},
                    "sortBy": {"type": "string", "enum": ["name", "size", "modified", "type"], "description": "Sort order (default name)."},
                    "maxFiles": {"type": "number", "description": "Max files returned (default 1000)."},
                    "showSummary": {"type": "boolean", "description": "Add counts by type (default true)."},
                    "outputFormat": {"type": "string", "enum": ["tree", "flat", "detailed"], "description": "tree (default), flat, or detailed table."},
                },
            }),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[("directory_path", &["path", "directory", "dir", "directoryPath", "target_directory"])]
    }

    fn normalize(&self, args: &mut Args, options: &CallOptions) {
        if is_missing(args.get("directory_path")) {
            args.insert("directory_path".into(), ".".into());
        }
        if is_missing(args.get("maxFiles")) {
            args.insert("maxFiles".into(), tool_names::view_subdirectory_max_files(options.default_max_files).into());
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let path = text(&args, "directory_path").unwrap_or(".");
        // That a folder is not there is an answer.
        let answer = |text: String| Ok(vec![ContextItem::new(path, path, text)]);
        let ide = &*cx.ide;
        let Some(folder) = project_path::existing(ide, path).await? else {
            return answer(format!("{} Use a workspace-relative path.", t_with("directoryPathNotExist", &[("path", &path)])));
        };
        let entries = match ide.list_dir(&folder).await {
            Ok(entries) => entries,
            Err(error) => return answer(t_with("cannotAccessDirectory", &[("path", &path), ("error", &error)])),
        };

        let filter = Filter::new(&args);
        let mut files = collect(ide, &folder, entries, &filter).await;
        let is_truncated = files.len() >= filter.max_files;
        let with_stats = flag(&args, "includeStats") == Some(true);
        if with_stats {
            add_stats(ide, &mut files).await;
        }
        if flag(&args, "includeGitStatus") == Some(true) {
            add_git_status(ide, &folder, &mut files).await;
        }
        sort(&mut files, text(&args, "sortBy").unwrap_or("name"));

        let mut items = Vec::new();
        if flag(&args, "showSummary") != Some(false) {
            items.push(ContextItem::new("Directory Summary", format!("Analysis of {path}"), summary(&files, path, &args)?));
        }
        let structure = match text(&args, "outputFormat") {
            Some("flat") => files.iter().map(|file| file.line(&file.path, with_stats)).collect::<Vec<_>>().join("\n"),
            Some("detailed") => table(&files),
            _ => {
                let mut tree = format!("{path}/\n");
                Node::of(&files).render("", with_stats, &mut tree);
                tree
            }
        };
        let structure = cap_chars(&structure, MAX_CHARS, "pass a narrower directory or filters");
        items.push(ContextItem::new("Directory Structure", format!("Structure of {path}"), structure));
        if is_truncated {
            let notice = format!(
                "⚠️ Output was truncated to {} files. Use more specific filters, pass a higher maxFiles argument, or raise \"Directory listing max files\" in Settings.",
                filter.max_files
            );
            items.push(ContextItem::new("Notice", "Output truncated", notice));
        }
        Ok(items)
    }
}

/// `simpleGlobMatch`: `*` and `?` match any character, `/` too, and case does not count.
fn glob(pattern: &str) -> Regex {
    let pattern: String = pattern
        .chars()
        .map(|c| match c {
            '*' => ".*".into(),
            '?' => ".".into(),
            c => regex::escape(c.encode_utf8(&mut [0; 4])),
        })
        .collect();
    // Only the size of the pattern could be an error, which then matches nothing.
    Regex::new(&format!("(?i)^{pattern}$")).unwrap_or_else(|_| re!(r"[^\s\S]").clone())
}

struct Filter {
    /// Folders below this depth are not opened; `None`: all are.
    depth: Option<usize>,
    /// A pattern, and the same below any folder.
    excluded: Vec<(Regex, Regex)>,
    extensions: Vec<String>,
    pattern: Option<Regex>,
    with_hidden: bool,
    max_files: usize,
}

fn texts(args: &Args, key: &str) -> Option<Vec<String>> {
    Some(args.get(key)?.as_array()?.iter().filter_map(Value::as_str).map(Into::into).collect())
}

impl Filter {
    fn new(args: &Args) -> Self {
        let excluded = texts(args, "excludePatterns").unwrap_or_else(|| EXCLUDED.iter().map(|name| (*name).into()).collect());
        Self {
            depth: number(args, "depth").filter(|depth| *depth != -1.0).map(|depth| depth as usize),
            excluded: excluded.iter().map(|pattern| (glob(pattern), glob(&format!("**/{pattern}")))).collect(),
            extensions: texts(args, "fileTypes").unwrap_or_default(),
            pattern: text(args, "pattern").map(glob),
            with_hidden: flag(args, "includeHidden") == Some(true),
            max_files: number(args, "maxFiles").map_or(tool_names::DEFAULT_VIEW_SUBDIRECTORY_MAX_FILES as usize, |max| max as usize),
        }
    }

    fn excludes(&self, path: &str) -> bool {
        self.excluded.iter().any(|(pattern, anywhere)| path.split('/').any(|part| pattern.is_match(part)) || pattern.is_match(path) || anywhere.is_match(path))
    }

    fn includes(&self, name: &str, path: &str) -> bool {
        let has_type = || extension(name).is_some_and(|extension| self.extensions.contains(&extension));
        (self.extensions.is_empty() || has_type()) && self.pattern.as_ref().is_none_or(|pattern| pattern.is_match(name) || pattern.is_match(path))
    }
}

fn extension(name: &str) -> Option<String> {
    name.rfind('.').filter(|dot| *dot > 0).map(|dot| name[dot + 1..].to_lowercase())
}

struct File {
    name: String,
    /// Below the listed folder.
    path: String,
    uri: String,
    is_dir: bool,
    extension: Option<String>,
    size: Option<u64>,
    /// Milliseconds since 1970.
    modified: Option<i64>,
    git: Option<char>,
    depth: usize,
}

impl File {
    fn stats(&self) -> String {
        let git = self.git.map(|git| format!("[{git}]"));
        [self.size.map(format_size), self.modified.map(format_time), git].into_iter().flatten().collect::<Vec<_>>().join(", ")
    }

    fn line(&self, label: &str, with_stats: bool) -> String {
        let stats = if with_stats && !self.is_dir { self.stats() } else { String::new() };
        let stats = if stats.is_empty() { stats } else { format!("  ({stats})") };
        format!("{label}{}{stats}", if self.is_dir { "/" } else { "" })
    }
}

/// `walkDirectory`: each folder is followed by what is in it. A folder that is open when the limit is reached is still listed to its end.
async fn collect(ide: &dyn Ide, folder: &str, entries: Vec<(String, FileType)>, filter: &Filter) -> Vec<File> {
    let workspace = ide.workspace_dirs().await.unwrap_or_default();
    let folders: Vec<&str> = std::iter::once(folder).chain(workspace.iter().map(String::as_str)).collect();
    let mut ignored = IgnoreLayers::load(ide, folders).await;
    let mut files: Vec<File> = Vec::new();
    let mut open = vec![(folder.to_string(), String::new(), entries.into_iter())];
    while let Some((folder, parent, entries)) = open.last_mut() {
        let Some((name, kind)) = entries.next() else {
            open.pop();
            continue;
        };
        if !filter.with_hidden && name.starts_with('.') {
            continue;
        }
        let Ok(uri) = uri::join(folder, &[&name]) else { continue };
        let path = if parent.is_empty() { name.clone() } else { format!("{parent}/{name}") };
        let is_dir = kind == FileType::Directory;
        if ignored.ignores(&uri, is_dir) || filter.excludes(&path) || !(is_dir || filter.includes(&name, &path)) {
            continue;
        }
        let extension = extension(&name).filter(|_| !is_dir);
        let depth = open.len() - 1;
        files.push(File { name, path: path.clone(), uri: uri.clone(), is_dir, extension, size: None, modified: None, git: None, depth });
        if !is_dir || files.len() >= filter.max_files || filter.depth.is_some_and(|max| depth >= max) {
            continue;
        }
        match ide.list_dir(&uri).await {
            Ok(entries) => {
                for (name, _) in entries.iter().filter(|(name, _)| IGNORE_FILES.contains(&name.as_str())) {
                    ignored.read(ide, &uri, name).await;
                }
                open.push((uri, path, entries.into_iter()));
            }
            Err(error) => LOG.warn(format_args!("{}: {error}", t_with("couldNotReadDirectory", &[("path", &uri)]))),
        }
    }
    files
}

async fn add_stats(ide: &dyn Ide, files: &mut [File]) {
    let uris: Vec<String> = files.iter().filter(|file| !file.is_dir).map(|file| file.uri.clone()).collect();
    match ide.file_stats(&uris).await {
        Ok(stats) => {
            for file in files {
                if let Some(stats) = stats.get(&file.uri) {
                    (file.size, file.modified) = (Some(stats.size), Some(stats.last_modified));
                }
            }
        }
        Err(error) => LOG.warn(format_args!("{}: {error}", t("couldNotGetFileStats"))),
    }
}

/// Marks files that differ from the last commit. Git names them from the root of the repository.
async fn add_git_status(ide: &dyn Ide, folder: &str, files: &mut [File]) {
    let read = async {
        let Some(root) = ide.git_root_path(folder).await? else { return anyhow::Ok(None) };
        Ok(Some((root, ide.diff(true).await?)))
    };
    let (root, diffs) = match read.await {
        Ok(Some(read)) => read,
        Ok(None) => return,
        Err(error) => return LOG.warn(format_args!("{}: {error}", t("couldNotGetGitStatus"))),
    };
    let status = |diff: &str| match diff {
        diff if diff.contains("new file") => 'A',
        diff if diff.contains("deleted file") => 'D',
        _ => 'M',
    };
    let changed: HashMap<&str, char> =
        diffs.iter().filter_map(|diff| Some((re!(r"diff --git a\/(.+?) b\/").captures(diff)?.get(1)?.as_str(), status(diff)))).collect();
    let root = uri::to_path(&root);
    for file in files {
        let path = uri::to_path(&file.uri);
        let path = path.strip_prefix(&root).map(|path| path.to_string_lossy().replace('\\', "/")).unwrap_or_default();
        file.git = changed.get(path.as_str()).copied();
    }
}

fn sort(files: &mut [File], by: &str) {
    match by {
        "size" => files.sort_by_key(|file| Reverse(file.size.unwrap_or(0))),
        "modified" => files.sort_by_key(|file| Reverse(file.modified.unwrap_or(0))),
        "type" => files.sort_by(|a, b| {
            let extension = |file: &File| file.extension.clone().unwrap_or_default();
            js::locale_compare(&extension(a), &extension(b)).then_with(|| js::locale_compare(&a.name, &b.name))
        }),
        _ => files.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| js::locale_compare(&a.name, &b.name))),
    }
}

#[derive(Default)]
struct Node<'a> {
    file: Option<&'a File>,
    children: IndexMap<&'a str, Node<'a>>,
}

impl<'a> Node<'a> {
    fn of(files: &'a [File]) -> Self {
        let mut root = Self::default();
        for file in files {
            let mut node = &mut root;
            for part in file.path.split('/') {
                node = node.children.entry(part).or_default();
            }
            node.file = Some(file);
        }
        root
    }

    fn is_dir(&self) -> bool {
        self.file.is_none_or(|file| file.is_dir)
    }

    fn render(&self, prefix: &str, with_stats: bool, tree: &mut String) {
        let mut children: Vec<_> = self.children.iter().collect();
        children.sort_by(|(a, first), (b, second)| second.is_dir().cmp(&first.is_dir()).then_with(|| js::locale_compare(a, b)));
        let last = children.len().saturating_sub(1);
        for (index, (name, child)) in children.into_iter().enumerate() {
            let (branch, indent) = if index == last { ("└── ", "    ") } else { ("├── ", "│   ") };
            let line = child.file.map_or_else(|| format!("{name}/"), |file| file.line(name, with_stats));
            tree.push_str(&format!("{prefix}{branch}{line}\n"));
            child.render(&format!("{prefix}{indent}"), with_stats, tree);
        }
    }
}

fn pad(text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(js::len(text))))
}

fn table(files: &[File]) -> String {
    let mut rows = vec![["Name", "Type", "Size", "Modified", "Git"].map(String::from)];
    let or_dash = |text: Option<String>| text.unwrap_or_else(|| "-".into());
    rows.extend(files.iter().filter(|file| !file.is_dir).map(|file| {
        let git = file.git.map(String::from);
        [file.path.clone(), or_dash(file.extension.clone()), or_dash(file.size.map(format_size)), or_dash(file.modified.map(format_time)), or_dash(git)]
    }));
    let widths: [usize; 5] = std::array::from_fn(|column| rows.iter().map(|row| js::len(&row[column])).max().unwrap_or(0));
    let mut lines: Vec<String> = rows.iter().map(|row| row.iter().zip(widths).map(|(cell, width)| pad(cell, width)).collect::<Vec<_>>().join(" │ ")).collect();
    lines.insert(1, widths.map(|width| "─".repeat(width)).join("─┼─"));
    lines.join("\n") + "\n"
}

/// `generateSummary`.
fn summary(files: &[File], path: &str, args: &Args) -> Result<String> {
    const RULE: &str = "══════════════════════════════════════";
    let (dirs, files): (Vec<&File>, Vec<&File>) = files.iter().partition(|file| file.is_dir);
    let count = files.len();
    let mut text = format!("\nDirectory Analysis Summary\n{RULE}\n\n📁 Path: {path}\n📊 Total Files: {count}\n📂 Total Directories: {}\n", dirs.len());
    let size: u64 = files.iter().filter_map(|file| file.size).sum();
    if size > 0 {
        let average = js::round(size as f64 / count as f64) as u64;
        write!(text, "💾 Total Size: {}\n📏 Average File Size: {}\n", format_size(size), format_size(average))?;
    }
    let depth = files.iter().chain(&dirs).map(|file| file.depth).max().unwrap_or(0);
    write!(text, "🔢 Max Depth: {depth}\n\n")?;

    // Most first; equal ones in the order they were found.
    let counted = |of: fn(&File) -> &str| {
        let mut counts: IndexMap<&str, usize> = IndexMap::new();
        files.iter().for_each(|file| *counts.entry(of(file)).or_default() += 1);
        counts.sort_by(|_, a, _, b| b.cmp(a));
        counts
    };
    if count > 0 {
        text.push_str("📈 Files by Category:\n");
        for (category, files) in counted(|file| category(file.extension.as_deref())).into_iter().take(10) {
            let share = files as f64 / count as f64 * 100.0;
            // A block for each 5%, of the number that is shown.
            let share = js::to_fixed(share, 1);
            let bar = "█".repeat((share.parse::<f64>()? / 5.0).ceil() as usize);
            writeln!(text, "   {} {bar} {files} ({share}%)", pad(category, 12))?;
        }
        text.push_str("\n📋 Top File Extensions:\n");
        for (extension, files) in counted(|file| file.extension.as_deref().unwrap_or("no extension")).into_iter().take(8) {
            writeln!(text, "   .{extension}: {files}")?;
        }
        text.push('\n');
    }

    let mut largest: Vec<(u64, &str)> = files.iter().filter_map(|file| Some((file.size?, file.path.as_str()))).collect();
    largest.sort_by_key(|(size, _)| Reverse(*size));
    let mut latest: Vec<(i64, &str)> = files.iter().filter_map(|file| Some((file.modified?, file.path.as_str()))).collect();
    latest.sort_by_key(|(modified, _)| Reverse(*modified));
    if !largest.is_empty() {
        text.push_str("📦 Largest Files:\n");
        for (size, path) in largest.into_iter().take(5) {
            writeln!(text, "   {} {path}", pad(&format_size(size), 10))?;
        }
        text.push_str("\n🕐 Recently Modified:\n");
        for (modified, path) in latest.into_iter().take(5) {
            writeln!(text, "   {} {path}", pad(&format_time(modified), 15))?;
        }
        text.push('\n');
    }

    let mut filters = Vec::new();
    filters.extend(texts(args, "fileTypes").filter(|types| !types.is_empty()).map(|types| format!("File types: {}", types.join(", "))));
    filters.extend(args.get("pattern").and_then(Value::as_str).filter(|pattern| !pattern.is_empty()).map(|pattern| format!("Pattern: {pattern}")));
    filters.extend(number(args, "depth").filter(|depth| *depth != -1.0).map(|depth| format!("Max depth: {}", js::number_to_string(depth))));
    filters.extend((flag(args, "includeHidden") == Some(true)).then(|| "Including hidden files".to_string()));
    if !filters.is_empty() {
        write!(text, "🔍 Filters Applied:\n   {}\n", filters.join("\n   "))?;
    }
    write!(text, "\n{RULE}\n")?;
    Ok(text)
}

fn category(extension: Option<&str>) -> &'static str {
    match extension.unwrap_or_default() {
        "ts" | "tsx" | "mts" | "cts" => "TypeScript",
        "js" | "jsx" | "mjs" | "cjs" => "JavaScript",
        "py" | "pyi" | "pyw" => "Python",
        "rs" => "Rust",
        "go" => "Go",
        "java" => "Java",
        "c" | "cpp" | "cc" | "cxx" | "h" | "hpp" | "hxx" => "C/C++",
        "cs" => "C#",
        "rb" | "rake" => "Ruby",
        "php" => "PHP",
        "swift" => "Swift",
        "kt" | "kts" => "Kotlin",
        "md" | "mdx" => "Markdown",
        "json" | "jsonc" => "JSON",
        "yml" | "yaml" => "YAML",
        "toml" => "TOML",
        "html" | "htm" => "HTML",
        "css" | "scss" | "sass" | "less" => "CSS",
        "sql" => "SQL",
        "sh" | "bash" | "zsh" | "fish" => "Shell",
        "config" | "conf" | "cfg" | "ini" | "env" => "Config",
        _ => "Other",
    }
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let unit = (bytes.checked_ilog2().unwrap_or(0) / 10).min(3);
    if unit == 0 {
        return format!("{bytes} B");
    }
    format!("{} {}", js::to_fixed(bytes as f64 / 1024_f64.powi(unit as i32), 1), UNITS[unit as usize])
}

fn format_time(ms: i64) -> String {
    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    match clock::now_ms() - ms {
        ..MINUTE => "just now".into(),
        age @ ..HOUR => format!("{} min ago", age / MINUTE),
        age @ ..DAY => format!("{} hours ago", age / HOUR),
        age if age < 7 * DAY => format!("{} days ago", age / DAY),
        _ => Local.timestamp_millis_opt(ms).single().map(|time| time.format("%-m/%-d/%Y").to_string()).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::{IdeLayer, Layered};
    use crate::testing::{MemoryIde, context, run};
    use knox_types::FileStats;
    use serde::Deserialize;
    use std::sync::Arc;

    /// The calls of 2.x and their results, `[name, description, content]` for each item.
    #[derive(Deserialize)]
    struct Fixture {
        now: i64,
        /// Text, size and time by path.
        files: IndexMap<String, (String, u64, i64)>,
        diffs: Vec<String>,
        calls: Vec<(Value, Vec<(String, String, String)>)>,
    }

    struct Repository {
        ide: Arc<dyn Ide>,
        fixture: Arc<Fixture>,
    }

    #[async_trait]
    impl IdeLayer for Repository {
        fn inner(&self) -> &Arc<dyn Ide> {
            &self.ide
        }
        async fn file_stats(&self, files: &[String]) -> Result<IndexMap<String, FileStats>> {
            let stats = |uri: &String| {
                self.fixture
                    .files
                    .get(uri.strip_prefix("file:///ws/")?)
                    .map(|(_, size, last_modified)| FileStats { size: *size, last_modified: *last_modified })
            };
            Ok(files.iter().filter_map(|uri| Some((uri.clone(), stats(uri)?))).collect())
        }
        async fn git_root_path(&self, _: &str) -> Result<Option<String>> {
            Ok(Some("file:///ws".into()))
        }
        async fn diff(&self, _: bool) -> Result<Vec<String>> {
            Ok(self.fixture.diffs.clone())
        }
    }

    fn repository() -> (Arc<Fixture>, ToolContext) {
        let fixture: Arc<Fixture> = Arc::new(serde_json::from_str(include_str!("../../fixtures/listing.json")).unwrap());
        let ide = MemoryIde::with([]);
        for (path, (text, ..)) in &fixture.files {
            ide.0.put(&format!("file:///ws/{path}"), text);
        }
        let cx = context(Arc::new(Layered(Repository { ide, fixture: Arc::clone(&fixture) })));
        (fixture, cx)
    }

    #[tokio::test]
    async fn listings_are_those_of_2x() {
        let (fixture, cx) = repository();
        clock::set_for_test(Some(fixture.now));
        for (args, expected) in &fixture.calls {
            let items = run(&ViewSubdirectory, args.clone(), &cx).await.unwrap();
            let items: Vec<_> = items.into_iter().map(|item| (item.name, item.description, item.content)).collect();
            assert_eq!(items.len(), expected.len(), "{args}");
            for (item, expected) in items.iter().zip(expected) {
                assert_eq!(item.2, expected.2, "{args}");
                assert_eq!(item, expected, "{args}");
            }
        }
        clock::set_for_test(None);
    }

    #[tokio::test]
    async fn git_marks_files_of_a_folder() {
        let (_, cx) = repository();
        let args = json!({"path": "src", "includeGitStatus": true, "outputFormat": "detailed", "showSummary": false, "depth": 0});
        let table = run(&ViewSubdirectory, args, &cx).await.unwrap().remove(0).content;
        let marks: Vec<(&str, char)> = table.lines().skip(2).map(|line| (line.split(' ').next().unwrap(), line.trim_end().chars().last().unwrap())).collect();
        assert_eq!(marks, [("alpha.ts", 'A'), ("lib.rs", '-'), ("main.rs", 'M'), ("Zed.ts", 'D')]);
    }

    #[tokio::test]
    async fn the_setting_limits_a_listing() {
        let (_, mut cx) = repository();
        cx.options = Arc::new(CallOptions { default_max_files: Some(50), ..CallOptions::default() });
        for index in 0..60 {
            cx.ide.write_file(&format!("file:///ws/many/{index}"), "").await.unwrap();
        }
        let notice = async |args: Value| run(&ViewSubdirectory, args, &cx).await.unwrap().pop().unwrap().content;
        assert!(notice(json!({"directory": "many"})).await.starts_with("⚠️ Output was truncated to 50 files."));
        assert!(notice(json!({"directory": "many", "maxFiles": 70})).await.starts_with("many/\n"));
        assert!(notice(json!({})).await.contains("50 files"), "without a folder: the workspace");
    }

    #[test]
    fn old_files_have_a_date() {
        clock::set_for_test(Some(1_790_000_000_000));
        assert!(re!(r"^[78]/\d{1,2}/2026$").is_match(&format_time(1_785_000_000_000)));
        clock::set_for_test(None);
    }
}
