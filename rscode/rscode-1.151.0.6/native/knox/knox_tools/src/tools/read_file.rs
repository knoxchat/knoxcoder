// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_read_file` (`implementations/readFile.ts`).

use crate::context::ToolContext;
use crate::templates::language_of;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, PathLines, Spec, base_name, file_item, flag, is_missing, number, required};
use crate::truncate::{HEAD_TAIL_LINES, MAX_LINES, cap_chars, cap_lines};
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use chrono::{Local, TimeZone};
use knox_config::project_path;
use knox_config::tool_names;
use knox_types::{ContextItem, Position, Range};
use knox_util::i18n::{t, t_with};
use knox_util::js;
use knox_util::log::Logger;
use serde_json::json;

const LOG: Logger = Logger("ReadFile");
const MAX_BYTES: usize = 100_000;
/// Beyond the end of every line and file.
const END: u32 = 999_999;

pub struct ReadFile;

#[async_trait]
impl BuiltinTool for ReadFile {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::READ_FILE,
            titles: ["readFile", "wouldLikeToReadFile", "isReadingFile", "hasReadFile"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "Read an existing file. For a line range, pass startLine and endLine (1-based, inclusive) on this tool — there is no read_file_line tool. filepath is workspace-relative (src/main.rs). Large files return line count plus the first and last 40 lines; pass startLine/endLine for a range. Refuses binaries (*.o, vmlinux, ELF).".into(),
            parameters: json!({
                "type": "object",
                "required": ["filepath"],
                "properties": {
                    "filepath": {"type": "string", "description": "The file path to read, relative to the workspace root (not a URI or absolute path)"},
                    "startLine": {
                        "type": "number",
                        "description": "Optional starting line number (1-based, inclusive) to read from. Use for partial file reads. If not provided, reads from the beginning.",
                    },
                    "endLine": {
                        "type": "number",
                        "description": "Optional ending line number (1-based, inclusive) to read to. Use for partial file reads. If not provided, reads to the end.",
                    },
                    "includeMetadata": {
                        "type": "boolean",
                        "description": "Whether to include file metadata (size, line count, language, encoding, last modified). Default: false. Set to true when you need comprehensive file information.",
                    },
                    "includeLineNumbers": {
                        "type": "boolean",
                        "description": "Whether to prepend line numbers to each line in the output. Default: false. Useful for referencing specific lines in discussions.",
                    },
                    "encoding": {
                        "type": "string",
                        "description": "Optional encoding to use when reading the file (e.g., 'utf8', 'ascii', 'base64'). Auto-detected if not provided.",
                    },
                    "maxBytes": {
                        "type": "number",
                        "description": "Maximum bytes to read from the file. Default: 100000. Over-budget reads return first/last 40 lines plus startLine/endLine instructions instead of a truncated middle.",
                    },
                    "showSyntaxInfo": {
                        "type": "boolean",
                        "description": "Whether to include syntax/language information and file statistics. Default: false. Useful for understanding file structure.",
                    },
                },
            }),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[
            ("filepath", &["path", "file_path", "file", "filename", "target_file"]),
            ("startLine", &["start_line", "start", "from_line", "line"]),
            ("endLine", &["end_line", "end", "to_line"]),
        ]
    }

    fn take_lines(&self, args: &mut Args, key: &str, lines: PathLines) {
        if !matches!(key, "filepath" | "file_path" | "file" | "path" | "target_file") {
            return;
        }
        for (name, line) in [("startLine", Some(lines.start)), ("endLine", lines.end)] {
            if let Some(line) = line.filter(|_| is_missing(args.get(name))) {
                args.insert(name.into(), line.into());
            }
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let path = required(&args, "filepath")?;
        if is_binary_path(path) {
            let refusal = format!(
                "Refused to read binary/generated artifact {path} (*.o, *.ko, vmlinux, ELF). Use readelf/objdump, builtin_build logs, or a hex dump — not this tool."
            );
            return Ok(vec![ContextItem::new(base_name(path), path, refusal)]);
        }
        let found = match project_path::existing(&*cx.ide, path).await {
            Ok(found) => found,
            Err(error) => bail!(t_with("failedToResolveFilePath", &[("filepath", &path), ("error", &error)])),
        };
        let Some(uri) = found else {
            let dirs = cx.ide.workspace_dirs().await.unwrap_or_default();
            let searched = if dirs.is_empty() {
                " No workspace folder is open, so relative paths cannot resolve; open a folder first.".to_string()
            } else {
                format!(" Searched workspace folders: {}.", dirs.join(", "))
            };
            return Ok(not_there(path, &format!("{}.{searched}", t_with("couldNotFindFile", &[("filepath", &path)]))));
        };
        if !cx.ide.file_exists(&uri).await? {
            return Ok(not_there(path, &t_with("fileDoesNotExist", &[("filepath", &path)])));
        }

        let lines = Lines::of(&args)?;
        let read = if lines.is_range() { cx.ide.read_range_in_file(&uri, lines.range()).await } else { cx.ide.read_file(&uri).await };
        let content = read.map_err(|error| anyhow!(t_with("failedToReadFile", &[("filepath", &path), ("error", &error)])))?;
        if !lines.is_range() {
            cx.services.seen_files.note(&uri, &content);
        }
        if is_binary_content(&content) {
            let refusal = format!("Refused to read {path}: content looks like a binary (ELF or NUL bytes). Use readelf/objdump instead of builtin_read_file.");
            return Ok(vec![file_item(base_name(path), path, refusal, &uri)]);
        }

        let total = content.split('\n').count();
        let first = lines.start.unwrap_or(1);
        let numbered = if flag(&args, "includeLineNumbers") == Some(true) { with_line_numbers(&content, first) } else { content.clone() };
        let max = number(&args, "maxBytes").filter(|max| *max != 0.0).map_or(MAX_BYTES, |max| max as usize);
        let body = if content.len() > max {
            cut_middle(&numbered, content.len(), max, lines)
        } else {
            let hint = |left: usize| format!("… {left} more lines (file/range has {total}). Continue with startLine={}.", first as usize + MAX_LINES);
            cap_lines(&numbered, MAX_LINES, hint).into_owned()
        };
        let about = about(path, &uri, &content, lines, &args, cx).await;
        let place = if lines.is_range() { format!(" (lines {first}-{})", lines.last(total)) } else { String::new() };
        Ok(vec![file_item(format!("{}{place}", base_name(path)), format!("{path}{place}"), format!("{}{about}{body}", lines.swapped), &uri)])
    }
}

/// A file that is not there is an answer: models look whether there is a Cargo.toml.
fn not_there(path: &str, detail: &str) -> Vec<ContextItem> {
    vec![ContextItem::new(base_name(path), path, format!("{detail} The file does not exist in this project; continue without it."))]
}

/// The lines to read, from 1, both included.
#[derive(Clone, Copy, Default)]
struct Lines {
    start: Option<u32>,
    end: Option<u32>,
    swapped: Swapped,
}

/// The note about a range that was the wrong way round.
#[derive(Clone, Copy, Default)]
struct Swapped(Option<(u32, u32)>);

impl std::fmt::Display for Swapped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Some((first, last)) = self.0 else { return Ok(()) };
        write!(f, "Note: startLine ({last}) was greater than endLine ({first}); the range was swapped to lines {first}-{last}.\n\n")
    }
}

impl Lines {
    fn of(args: &Args) -> Result<Self> {
        let line = |key: &str, error: &str| match number(args, key) {
            Some(line) if line < 1.0 => Err(anyhow!(t(error))),
            line => Ok(line.map(|line| line as u32)),
        };
        let (start, end) = (line("startLine", "startLineMustBeGte1")?, line("endLine", "endLineMustBeGte1")?);
        Ok(match (start, end) {
            // It is clear what a reversed range means.
            (Some(start), Some(end)) if start > end => Self { start: Some(end), end: Some(start), swapped: Swapped(Some((end, start))) },
            _ => Self { start, end, swapped: Swapped::default() },
        })
    }

    fn is_range(self) -> bool {
        self.start.is_some() || self.end.is_some()
    }

    /// The last line, when `count` lines were read.
    fn last(self, count: usize) -> usize {
        self.end.map_or(self.start.unwrap_or(1) as usize + count - 1, |end| end as usize)
    }

    fn range(self) -> Range {
        let start = Position { line: self.start.unwrap_or(1) - 1, character: 0 };
        Range { start, end: Position { line: self.end.unwrap_or(END) - 1, character: END } }
    }
}

/// `isRefusedBinaryPath`: what builds leave behind.
fn is_binary_path(path: &str) -> bool {
    let path = path.split('?').next().unwrap_or(path).replace('\\', "/");
    let name = path.rsplit('/').next().unwrap_or_default().to_lowercase();
    let is_kernel = matches!(name.as_str(), "vmlinux" | "vmlinux.bin" | "vmlinux.o" | "vmlinux.elf" | "image" | "zimage" | "bzimage");
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    is_kernel || matches!(extension, "o" | "ko" | "a" | "so" | "dylib" | "dll" | "elf" | "dtb" | "exe" | "wasm")
}

fn is_binary_content(content: &str) -> bool {
    content.starts_with("\u{7f}ELF") || js::truncate(content, 256).contains('\0')
}

fn with_line_numbers(content: &str, first: u32) -> String {
    let lines: Vec<&str> = content.split('\n').collect();
    let width = (lines.len() + first as usize - 1).to_string().len().max(3);
    lines.iter().zip(first..).map(|(line, number)| format!("{number:>width$} | {line}")).collect::<Vec<_>>().join("\n")
}

/// `formatTruncatedFileRead`: the first and the last lines of a file above the limit.
fn cut_middle(text: &str, size: usize, max: usize, lines: Lines) -> String {
    let all: Vec<&str> = text.split('\n').collect();
    let total = all.len();
    let range = if lines.is_range() { format!("Requested range: lines {}-{}. ", lines.start.unwrap_or(1), lines.last(total)) } else { String::new() };
    let meta = format!("{range}File has {total} lines ({}); truncated at {}. Pass startLine/endLine to read a range.", format_bytes(size), format_bytes(max));
    if total <= 2 * HEAD_TAIL_LINES {
        // A few long lines, such as minified code.
        return format!("{meta}\n\n{}", cap_chars(text, max, "the lines are too long to show in full"));
    }
    let omitted = total - 2 * HEAD_TAIL_LINES;
    let (head, tail) = (all[..HEAD_TAIL_LINES].join("\n"), all[total - HEAD_TAIL_LINES..].join("\n"));
    format!("{meta}\n\n{head}\n\n… truncated {omitted} middle lines. Use startLine/endLine for a range.\n\n{tail}")
}

/// The part before the content, for `includeMetadata` and `showSyntaxInfo`.
async fn about(path: &str, uri: &str, content: &str, lines: Lines, args: &Args, cx: &ToolContext) -> String {
    let (metadata, syntax) = (flag(args, "includeMetadata") == Some(true), flag(args, "showSyntaxInfo") == Some(true));
    let total = content.split('\n').count();
    let mut parts = Vec::new();
    if metadata {
        parts.extend([format!("📄 File: {path}"), format!("📏 Size: {}", format_bytes(content.len())), format!("📝 Lines: {total}")]);
        match cx.ide.file_stats(&[uri.to_string()]).await {
            Ok(stats) => {
                let modified = stats.get(uri).and_then(|stats| Local.timestamp_millis_opt(stats.last_modified).single());
                parts.extend(modified.map(|time| format!("🕐 Last Modified: {}", time.format("%-m/%-d/%Y, %-I:%M:%S %p"))));
            }
            Err(error) => LOG.warn(format_args!("{}: {error}", t_with("couldNotRetrieveFileStats", &[("filepath", &path)]))),
        }
    }
    if syntax {
        parts.push(format!("💻 Language: {}", language_of(path)));
    }
    if !(metadata || syntax) {
        return String::new();
    }
    if lines.is_range() {
        parts.push(format!("📍 Range: Lines {} to {}", lines.start.unwrap_or(1), lines.last(total)));
    }
    format!("## File Metadata\n{}\n\n---\n\n", parts.join("\n"))
}

fn format_bytes(bytes: usize) -> String {
    const UNITS: [&str; 4] = ["Bytes", "KB", "MB", "GB"];
    let unit = (bytes.checked_ilog2().unwrap_or(0) / 10).min(3);
    let size = bytes as f64 / 1024_f64.powi(unit as i32);
    format!("{} {}", js::number_to_string(js::round(size * 100.0) / 100.0), UNITS[unit as usize])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemoryIde, context, run};
    use serde_json::Value;

    async fn read(files: &str, args: Value) -> ContextItem {
        let cx = context(MemoryIde::with([("file:///ws/src/a.rs", files)]));
        run(&ReadFile, args, &cx).await.unwrap().remove(0)
    }

    #[tokio::test]
    async fn binaries_are_refused() {
        for (path, expected) in [("vmlinux", true), ("mm/filemap.o", true), ("mm/filemap.c", false), ("a\\B.SO?x", true), ("o", false)] {
            assert_eq!(is_binary_path(path), expected, "{path}");
        }
        assert!(read("", json!({"filepath": "vmlinux"})).await.content.starts_with("Refused to read binary/generated artifact vmlinux (*.o, "));
        for (content, expected) in [("\u{7f}ELF\u{2}\u{1}", true), ("a\0b", true), ("int main(void) { return 0; }\n", false)] {
            assert_eq!(read(content, json!({"filepath": "src/a.rs"})).await.content.contains("looks like a binary"), expected);
        }
    }

    #[tokio::test]
    async fn a_file_is_read() {
        let item = read("fn a() {}\n", json!({"file_path": "src/a.rs"})).await;
        assert_eq!((item.name.as_str(), item.description.as_str(), item.content.as_str()), ("a.rs", "src/a.rs", "fn a() {}\n"));
        assert_eq!(item.uri.unwrap().value, "file:///ws/src/a.rs");
        let numbered = read("a\nb", json!({"filepath": "src/a.rs", "includeLineNumbers": true, "showSyntaxInfo": true})).await;
        assert_eq!(numbered.content, "## File Metadata\n💻 Language: rust\n\n---\n\n  1 | a\n  2 | b");
        let metadata = read("aé\nb", json!({"filepath": "src/a.rs", "includeMetadata": true})).await.content;
        assert!(metadata.starts_with("## File Metadata\n📄 File: src/a.rs\n📏 Size: 5 Bytes\n📝 Lines: 2\n"), "{metadata}");
    }

    #[tokio::test]
    async fn a_missing_file_is_an_answer() {
        let item = read("", json!({"filepath": "Cargo.toml"})).await;
        assert_eq!(
            item.content,
            "Could not find file Cargo.toml. Searched workspace folders: file:///ws. The file does not exist in this project; continue without it."
        );
    }

    #[tokio::test]
    async fn lines_of_a_file() {
        let text = (1..=200).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        let item = read(&text, json!({"filepath": "src/a.rs:3-4"})).await;
        assert_eq!((item.name.as_str(), item.content.as_str()), ("a.rs (lines 3-4)", "line 3\nline 4"));
        let item = read(&text, json!({"filepath": "src/a.rs", "startLine": 199})).await;
        assert_eq!((item.description.as_str(), item.content.as_str()), ("src/a.rs (lines 199-200)", "line 199\nline 200"));
        let item = read(&text, json!({"filepath": "src/a.rs", "startLine": 120, "endLine": 80, "includeLineNumbers": true})).await;
        let note = "Note: startLine (120) was greater than endLine (80); the range was swapped to lines 80-120.\n\n 80 | line 80\n";
        assert!(item.content.starts_with(note) && item.content.ends_with("\n120 | line 120"), "{}", item.content);
        assert_eq!(item.description, "src/a.rs (lines 80-120)");
        let cx = context(MemoryIde::with([("file:///ws/a", "")]));
        let error = run(&ReadFile, json!({"filepath": "a", "startLine": 0}), &cx).await.unwrap_err();
        assert_eq!(error.to_string(), "startLine must be >= 1");
    }

    /// HL-27
    #[tokio::test]
    async fn a_long_file_is_cut() {
        let text = |count: usize, tail: &str| (1..=count).map(|n| format!("line {n}{tail}")).collect::<Vec<_>>().join("\n");
        let large = read(&text(5000, &format!(" {}", "x".repeat(24))), json!({"filepath": "src/a.rs"})).await.content;
        let meta = "File has 5000 lines (169.82 KB); truncated at 97.66 KB. Pass startLine/endLine to read a range.\n\nline 1 x";
        assert!(large.starts_with(meta), "{}", &large[..200]);
        assert!(large.contains("\n\n… truncated 4920 middle lines. Use startLine/endLine for a range.\n\nline 4961 ") && large.contains("line 5000 "));
        assert!(!large.contains("line 2500 "));

        let many = read(&text(2500, ""), json!({"filepath": "src/a.rs", "startLine": 1})).await.content;
        assert!(many.ends_with("line 2000\n… 500 more lines (file/range has 2500). Continue with startLine=2001."));
        let minified = read(&"x".repeat(200_000), json!({"filepath": "src/a.rs"})).await.content;
        assert!(minified.len() < 101_000 && minified.contains("output truncated at 100000 chars"));
    }

    #[test]
    fn sizes() {
        for (bytes, text) in [(0, "0 Bytes"), (1023, "1023 Bytes"), (1024, "1 KB"), (1536, "1.5 KB"), (100_000, "97.66 KB"), (1 << 20, "1 MB")] {
            assert_eq!(format_bytes(bytes), text);
        }
    }
}
