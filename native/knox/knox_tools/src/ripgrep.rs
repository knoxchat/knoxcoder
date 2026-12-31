// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Search in the files of the workspace with ripgrep (`tools/ripgrep.ts`). There is no index.

use anyhow::{Context as _, Result, bail};
use knox_config::policy::paths;
use knox_types::SearchOptions;
use knox_util::js;
use knox_util::log::Logger;
use knox_util::tool_path;
use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tempfile::NamedTempFile;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::task::spawn_blocking;

const LOG: Logger = Logger("Ripgrep");

/// Names that `rg --type` of ripgrep 15.2.0 knows. Others become the glob `*.name`.
const TYPES: &str = "
ada agda aidl alire amake asciidoc asm asp ats avro awk bat batch bazel
bitbake boxlang brotli buildstream bzip2 c cabal candid carp cbor ceylon
cfml clojure cmake cmd cml coffeescript config container coq cpp creole
crystal cs csharp cshtml csproj css csv cuda cython d dart devicetree
dhall diff dita docker dockercompose dts dvc ebuild edn elisp elixir elm
erb erlang fennel fidl fish flatbuffers fortran fsharp fut gap gdscript
gleam gn go gprbuild gradle graphql groovy gzip h haml hare haskell hbs
hs html hurl hy idris janet java jinja jl js json jsonl julia jupyter k
kconfig kotlin lean less license lilypond lisp llvm lock log lua lz4 lzma
m4 make mako man markdown matlab md meson minified mint mk ml mojo motoko
msbuild nim nix objc objcpp ocaml org pants pascal pdf perl php pkgbuild
po pod postscript prolog proto protobuf ps puppet purs py python qmake
qml qrc qui r racket raku rdoc readme reasonml red rescript robot rocq
rst ruby rust sass scala scdoc seed7 sh slim smarty sml solidity soy spark
spec sql ssa stylus sv svelte svg swift swig systemd taskpaper tcl tex
texinfo textile tf thrift toml ts twig txt typescript typoscript typst usd
v vala vb vcl verilog vhdl vim vimscript vue webidl wgsl wiki xml xz yacc
yaml yang z zig zsh zstd";

pub const DEFAULT_CONTEXT_LINES: u32 = 2;
pub const DEFAULT_MAX_RESULTS: u32 = 50;
/// For kernel and QEMU trees (HL-22).
pub const SYSTEMS_MAX_RESULTS: u32 = 200;
/// `maxResults: -1`.
pub const UNLIMITED: u32 = u32::MAX;
const MAX_FILE_SIZE: &str = "8M";
const MAX_COLUMNS: u32 = 400;
/// These two keep a search of a very large repository from hanging or filling the memory.
const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(60);

pub const NO_MATCHES: &str = "No matches found";
/// Tells the model to narrow the search, not to page through it.
pub const TRUNCATION_HINT: &str = "truncated; pass maxResults/path/fileType";

/// What a search prints (`outputMode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Content,
    Files,
    Count,
}

impl Mode {
    pub fn of(name: Option<&str>) -> Self {
        match name {
            Some("files_with_matches") => Self::Files,
            Some("count") => Self::Count,
            _ => Self::Content,
        }
    }
}

/// The time that one folder may take. Tests of large repositories set `KNOX_SEARCH_TIMEOUT_MS`.
pub fn time_limit() -> Duration {
    let ms = std::env::var("KNOX_SEARCH_TIMEOUT_MS").ok().and_then(|ms| ms.parse().ok()).filter(|ms| *ms > 0);
    ms.map_or(TIME_LIMIT, Duration::from_millis)
}

/// What rg gets besides the files with ignore rules (`buildRipgrepArgs`).
///
/// `-I` is not among them: in ripgrep it means "no file names", and binary files are skipped anyway.
fn arguments(query: &str, options: &SearchOptions) -> Vec<String> {
    fn is_set(option: Option<bool>) -> bool {
        option == Some(true)
    }
    let mut args: Vec<String> = Vec::new();
    let mut push = |parts: &[&str]| args.extend(parts.iter().map(|part| part.to_string()));
    // .gitignore also counts in folders without git, such as an unpacked archive.
    push(&["--no-config", "--color", "never", "--no-require-git"]);
    if cfg!(windows) {
        push(&["--path-separator", "/"]);
    }
    push(&[if is_set(options.case_sensitive) { "-s" } else { "-i" }]);
    if is_set(options.whole_word) {
        push(&["-w"]);
    }
    // Text is found as it is, so code with an open bracket is no broken pattern. `pcre2` or `fixedStrings: false` ask for a pattern.
    match (options.fixed_strings, options.pcre2) {
        (None | Some(false), Some(true)) => push(&["-P"]),
        (Some(false), _) => {}
        _ => push(&["-F"]),
    }
    if is_set(options.multiline) {
        push(&["-U", "--multiline-dotall"]);
    }
    if is_set(options.hidden) {
        push(&["--hidden"]);
    }
    if is_set(options.follow) {
        push(&["--follow"]);
    }

    let mode = Mode::of(options.output_mode.as_deref());
    match mode {
        Mode::Content => {
            let context = match (options.before_context, options.after_context) {
                (None, None) => [("-C", options.context_lines.unwrap_or(DEFAULT_CONTEXT_LINES)), ("", 0)],
                (before, after) => [("-B", before.unwrap_or(0)), ("-A", after.unwrap_or(0))],
            };
            for (flag, lines) in context.into_iter().filter(|(_, lines)| *lines > 0) {
                push(&[flag, &lines.to_string()]);
            }
            let columns = options.max_columns.unwrap_or(MAX_COLUMNS).to_string();
            push(&["-H", "--heading", "--line-number", "--max-columns", &columns, "--max-columns-preview"]);
        }
        Mode::Files => push(&["-l"]),
        Mode::Count => push(&["--count-matches"]),
    }

    let [flag, value] = options.file_type.as_deref().map(type_flag).unwrap_or_default();
    if !flag.is_empty() {
        push(&[flag.as_str(), value.as_str()]);
    }
    let path = options.path.as_deref().map(js::trim).filter(|path| !path.is_empty()).unwrap_or(".");
    let file_glob = options.file_glob.as_deref().unwrap_or_default();
    // Without a .gitignore, dependencies would fill the result. A later glob wins, so this one comes first.
    if !path.contains("node_modules") && !file_glob.contains("node_modules") {
        push(&["--glob", "!**/node_modules/**"]);
    }
    if !file_glob.is_empty() {
        push(&["--glob", file_glob]);
    }
    let exclude = js::trim(options.exclude_glob.as_deref().unwrap_or_default());
    if !exclude.is_empty() {
        push(&["--glob", &format!("!{}", exclude.strip_prefix('!').unwrap_or(exclude))]);
    }
    push(&["--max-filesize", options.max_filesize.as_deref().unwrap_or(MAX_FILE_SIZE)]);
    // For each file; `merge` limits the whole.
    let max = options.max_results.unwrap_or(DEFAULT_MAX_RESULTS);
    if mode == Mode::Content && max > 0 && max != UNLIMITED {
        push(&["-m", &max.to_string()]);
    }
    push(&["-e", query, "--", path]);
    args
}

/// `fileTypeToRipgrepFlags`: a flag and its value, both empty when no type is given.
fn type_flag(name: &str) -> [String; 2] {
    let name = js::trim(name);
    let name = name.strip_prefix('.').unwrap_or(name).to_lowercase();
    let known = match name.as_str() {
        "" => return Default::default(),
        "rs" => "rust",
        "rb" => "ruby",
        "tsx" => "ts",
        "jsx" => "js",
        "kt" => "kotlin",
        "htm" => "html",
        "yml" => "yaml",
        "cc" | "hh" | "hpp" | "cxx" => "cpp",
        "s" => "asm",
        name => name,
    };
    if TYPES.split_whitespace().any(|known_type| known_type == known) { ["--type".into(), known.into()] } else { ["--glob".into(), format!("*.{name}")] }
}

fn is_cut(line: &str) -> bool {
    line.starts_with('…') || line.starts_with("...")
}

fn is_failure(output: &str) -> bool {
    output.starts_with("Error:") || output.starts_with("Search error:")
}

/// The path above the matches of a file.
fn is_file_header(line: &str) -> bool {
    if line.is_empty() || line == "--" || is_cut(line) || is_failure(line) || re!(r"^\d+[:\-]").is_match(line) {
        return false;
    }
    line.contains(['/', '\\']) || re!(r"\.\w{1,8}$").is_match(line)
}

/// `12:text`; lines around a match are `12-text`.
fn is_match(line: &str) -> bool {
    re!(r"^\d+:").is_match(line)
}

/// A line that `maxResults` and `offset` count.
fn is_result(line: &str, mode: Mode) -> bool {
    let trimmed = js::trim(line);
    if mode == Mode::Content { is_match(line) } else { !trimmed.is_empty() && trimmed != "--" && !is_cut(trimmed) }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub files: usize,
    pub matches: usize,
}

/// `summarizeSearchOutput`.
pub fn summarize(output: &str, mode: Mode) -> Summary {
    if output.is_empty() || output == NO_MATCHES || is_failure(output) {
        return Summary::default();
    }
    match mode {
        Mode::Files => {
            let files = output.split('\n').filter(|line| is_result(line, mode)).count();
            Summary { files, matches: files }
        }
        Mode::Count => {
            let counts = output.split('\n').filter_map(|line| re!(r":(\d+)\s*$").captures(line)?[1].parse::<usize>().ok());
            counts.fold(Summary::default(), |sum, matches| Summary { files: sum.files + 1, matches: sum.matches + matches })
        }
        Mode::Content => {
            let files: std::collections::HashSet<&str> = output.split('\n').filter(|line| !js::trim(line).is_empty() && is_file_header(line)).collect();
            Summary { files: files.len(), matches: output.split('\n').filter(|line| is_match(line)).count() }
        }
    }
}

/// The results of all folders without the first `offset` matches, and at most `max` of them (`mergeWorkspaceSearchResults`).
fn merge(results: &[String], max: u32, mode: Mode, offset: usize) -> String {
    let found: Vec<&str> = results.iter().map(String::as_str).filter(|result| !result.is_empty() && *result != NO_MATCHES && !is_failure(result)).collect();
    if found.is_empty() {
        return results.iter().find(|result| is_failure(result)).cloned().unwrap_or_else(|| NO_MATCHES.into());
    }
    let merged = found.join("\n\n");
    if max == UNLIMITED && offset == 0 {
        return merged;
    }
    let notice = format!("{TRUNCATION_HINT} (showing {max} matches).");
    let mut lines: Vec<&str> = Vec::new();
    let (mut skipped, mut shown) = (0, 0);
    for line in merged.split('\n') {
        let is_result = is_result(line, mode);
        let is_header = mode == Mode::Content && is_file_header(line);
        if is_result && skipped < offset {
            skipped += 1;
            continue;
        }
        if shown >= max && (is_result || is_header) {
            lines.extend(["", &notice]);
            break;
        }
        if is_result {
            shown += 1;
        } else if skipped < offset && is_file_header(line) {
            continue;
        }
        lines.push(line);
    }
    let text = lines.join("\n");
    if text.is_empty() { NO_MATCHES.into() } else { text }
}

/// Where rg runs, and the path it gets.
#[derive(Debug, PartialEq, Eq)]
struct Root {
    folder: PathBuf,
    path: String,
}

/// `resolveSearchRoots`: all workspace folders, or the first one that has the path, which may begin with the name of the folder.
/// The error is for the model.
fn roots(folders: &[PathBuf], requested: Option<&str>) -> Result<Vec<Root>, String> {
    if folders.is_empty() {
        return Err("Search error: no workspace folders".into());
    }
    let requested = requested.unwrap_or_default();
    let path = tool_path::sanitize(requested);
    let path = path.strip_prefix("./").unwrap_or(&path);
    if path.is_empty() || path == "." {
        return Ok(folders.iter().map(|folder| Root { folder: folder.clone(), path: ".".into() }).collect());
    }
    for folder in folders {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        let without_name = if path == name { Some(".") } else { path.strip_prefix(&*name).and_then(|rest| rest.strip_prefix('/')) };
        for candidate in std::iter::once(path).chain(without_name) {
            let full = PathBuf::from(paths::normalize(&folder.join(candidate).to_string_lossy()));
            if !full.exists() {
                continue;
            }
            let path = full.strip_prefix(folder).unwrap_or(&full).to_string_lossy().into_owned();
            return Ok(vec![Root { folder: folder.clone(), path: if path.is_empty() { ".".into() } else { path } }]);
        }
    }
    Err(format!("Search error: path not found: {requested}"))
}

/// A line of an ignore file in `folder` as it has to be in one of the workspace folder: rg reads the patterns of `--ignore-file`
/// from the folder it runs in.
fn prefix_pattern(folder: &str, line: &str) -> Option<String> {
    let line = line.trim_end_matches(js::is_space);
    if line.starts_with('#') {
        return None;
    }
    let (not, pattern) = line.strip_prefix('!').map_or(("", line), |pattern| ("!", pattern));
    if pattern.is_empty() {
        return None;
    }
    // A folder of a web framework may be called `[id]`.
    let folder = re!(r"[\\*?\[\]{}!#]").replace_all(folder, r"\$0");
    // As in git, a slash at the end does not tie the pattern to the folder.
    Some(match pattern.strip_prefix('/') {
        Some(pattern) => format!("{not}{folder}/{pattern}"),
        None if pattern.trim_end_matches('/').contains('/') => format!("{not}{folder}/{pattern}"),
        None => format!("{not}{folder}/**/{pattern}"),
    })
}

/// The `.knoxignore` files below `folder` with the path of their folder; the one in `folder` itself is not among them.
fn nested_ignore_files(folder: &Path) -> Vec<(String, String)> {
    const MAX_FILES: usize = 200;
    const SKIPPED: &[&str] = &["node_modules", ".git", "dist", "out", ".next", "__pycache__", ".venv", "venv", "target", "coverage", ".turbo", ".cache"];
    let mut files = Vec::new();
    let mut folders = vec![(folder.to_path_buf(), String::new())];
    while let Some((folder, path)) = folders.pop() {
        // What cannot be listed or read cannot be searched either.
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name().to_string_lossy().into_owned();
            if kind.is_dir() && !SKIPPED.contains(&name.as_str()) {
                folders.push((entry.path(), if path.is_empty() { name } else { format!("{path}/{name}") }));
            } else if kind.is_file()
                && name == ".knoxignore"
                && !path.is_empty()
                && let Ok(text) = fs::read_to_string(entry.path())
            {
                files.push((path.clone(), text));
                if files.len() == MAX_FILES {
                    return files;
                }
            }
        }
    }
    files
}

/// The `.knoxignore` files of a folder, for `--ignore-file`.
struct IgnoreFiles {
    top: Option<PathBuf>,
    /// The rules of the folders below, in one file that is deleted on drop.
    nested: Option<NamedTempFile>,
}

impl IgnoreFiles {
    fn of(folder: &Path) -> Result<Self> {
        let top = Some(folder.join(".knoxignore")).filter(|path| path.exists());
        let patterns: Vec<String> =
            nested_ignore_files(folder).iter().flat_map(|(folder, text)| text.lines().filter_map(|line| prefix_pattern(folder, line))).collect();
        if patterns.is_empty() {
            return Ok(Self { top, nested: None });
        }
        let mut nested = NamedTempFile::with_prefix("knox-rg-ignore-")?;
        nested.write_all(patterns.join("\n").as_bytes())?;
        Ok(Self { top, nested: Some(nested) })
    }

    fn paths(&self) -> impl Iterator<Item = &Path> {
        self.top.as_deref().into_iter().chain(self.nested.as_ref().map(NamedTempFile::path))
    }
}

/// `runRipgrepSearch`. Dropping the future stops rg.
async fn run(ripgrep: &Path, root: Root, query: &str, options: &SearchOptions, limit: Duration) -> Result<String> {
    let folder = root.folder.clone();
    let ignore_files = spawn_blocking(move || IgnoreFiles::of(&folder)).await?.context("Could not collect .knoxignore files")?;
    let options = SearchOptions { path: Some(root.path), ..options.clone() };
    let mut command = Command::new(ripgrep);
    for path in ignore_files.paths() {
        command.arg("--ignore-file").arg(path);
    }
    command.args(arguments(query, &options)).current_dir(&root.folder);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = match command.spawn() {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok("Error: ripgrep binary not found. Please ensure ripgrep 15.2.0 is bundled.".into());
        }
        child => child?,
    };
    let (Some(stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else { bail!("ripgrep has no output") };
    // Read at the same time: rg waits when nobody reads its errors. It ends with rg.
    let errors = tokio::spawn(async move {
        let mut errors = Vec::new();
        stderr.read_to_end(&mut errors).await.map(|_| String::from_utf8_lossy(&errors).into_owned())
    });
    let mut output = Vec::new();
    let mut stdout = stdout.take(MAX_OUTPUT_BYTES as u64 + 1);
    let stopped = match tokio::time::timeout(limit, stdout.read_to_end(&mut output)).await {
        Err(_) => Some(format!("timed out after {} ms", limit.as_millis())),
        Ok(read) => (read? > MAX_OUTPUT_BYTES).then(|| format!("output exceeded {MAX_OUTPUT_BYTES} bytes")),
    };
    if let Some(why) = stopped {
        child.kill().await?;
        // The last line may be cut.
        output.truncate(output.iter().rposition(|byte| *byte == b'\n').unwrap_or(0));
        let notice = format!("\n\n[search stopped: {why}; results are partial. Narrow with path/fileGlob/fileType.]");
        return Ok((String::from_utf8_lossy(&output) + notice.as_str()).trim_start_matches(js::is_space).to_string());
    }
    let status = child.wait().await?;
    let errors = errors.await??;
    match status.code() {
        Some(0) => {}
        Some(1) => return Ok(NO_MATCHES.into()),
        // One file that could not be read also ends with 2; what was found in others counts.
        Some(2) if !output.is_empty() => LOG.warn(format_args!("Not all files were searched: {}", js::trim(&errors))),
        Some(2) => {
            let errors = js::trim(&errors);
            return Ok(format!("Search error: {}", if errors.is_empty() { "Invalid search pattern" } else { errors }));
        }
        code => bail!("Process exited with code: {}. {errors}", code.map_or("null".into(), |code| code.to_string())),
    }
    Ok(String::from_utf8_lossy(&output).into_owned())
}

/// Searches the folders one after the other (`searchWorkspaceWithRipgrep`). What is wrong with the query is part of the text, as the
/// model can correct it. An empty `ripgrep` means the one on the `PATH`; `limit` is for each folder.
pub async fn search(ripgrep: &Path, folders: &[PathBuf], query: &str, options: &SearchOptions, limit: Duration) -> Result<String> {
    let ripgrep = if ripgrep.as_os_str().is_empty() { Path::new("rg") } else { ripgrep };
    let roots = match roots(folders, options.path.as_deref()) {
        Ok(roots) => roots,
        Err(problem) => return Ok(problem),
    };
    let mut results = Vec::with_capacity(roots.len());
    for root in roots {
        results.push(run(ripgrep, root, query, options, limit).await?);
    }
    let (max, mode) = (options.max_results.unwrap_or(DEFAULT_MAX_RESULTS), Mode::of(options.output_mode.as_deref()));
    let offset = options.offset.unwrap_or(0) as usize;
    Ok(spawn_blocking(move || merge(&results, max, mode, offset)).await?)
}

/// The search ended at its time limit, so the result is not complete.
pub fn is_timeout(output: &str) -> bool {
    re!(r"\[search stopped: timed out after \d+ ms").is_match(output)
}

#[cfg(test)]
pub(crate) mod tests;
