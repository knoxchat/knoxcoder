// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Files for a message that names none with `@` (`context/autoContext.ts`): those whose path or symbols are in the text, what they
//! import, their tests, and what is open. All signals are lexical or structural; there is no index and no model.

use super::imports;
use super::visible::{Visibility, is_inside};
use anyhow::Result;
use futures::future::join_all;
use indexmap::{IndexMap, IndexSet};
use knox_llm::messages::tokens::count_tokens;
use knox_types::{ContextItem, ContextItemUri, ContextItemUriType, Ide, SearchOptions};
use knox_util::log::Logger;
use knox_util::{js, uri};
use std::collections::HashSet;
use std::path::Path;

const LOG: Logger = Logger("AutoContext");

const MAX_TOKENS: usize = 8_000;
const MAX_FILES: usize = 5;
/// A larger file is cut to its first lines.
const MAX_FILE_TOKENS: usize = MAX_TOKENS / 2;
const LINES_OF_LARGE_FILE: usize = 100;
/// With more symbols than this, the message is about something else than a few of them.
const MAX_SYMBOLS: usize = 10;
const SEARCHED_SYMBOLS: usize = 5;
const MAX_HITS_PER_SYMBOL: u32 = 50;
const OPEN_FILES: usize = 3;
const IMPORT_DEPTH: usize = 2;

/// Capitalized words that are no symbols.
const WORDS: &[&str] = &[
    "The", "This", "That", "What", "When", "Where", "Which", "While", "How", "For", "From", "With", "About", "After", "Before", "Because", "Also", "But",
    "And", "Not", "All", "Any", "Are", "Can", "Did", "Does", "Each", "Find", "Get", "Has", "Her", "His", "Into", "Its", "Let", "May", "New", "Now", "One",
    "Our", "Out", "Own", "Run", "Set", "She", "Too", "Try", "Two", "Use", "Was", "Way", "Who", "Add", "Fix", "Yes", "JSON", "API", "URL", "CSS", "HTML", "SQL",
    "CLI", "IDE", "TODO", "FIXME", "NOTE", "README",
];

/// `extractFileReferences`: what looks like the path of a file.
fn file_references(message: &str) -> IndexSet<String> {
    let patterns = [re!(r#"(?m)(?:^|\s|["'`(,])([.~/]?[a-zA-Z0-9_\-./]+\.[a-zA-Z]{1,10})(?:\s|["'`),:]|$)"#), re!(r"`([a-zA-Z0-9_\-./]+\.[a-zA-Z]{1,10})`")];
    let found = patterns.iter().flat_map(|pattern| pattern.captures_iter(message)).map(|found| found[1].to_string());
    found.filter(|path| path.len() > 3 && !path.starts_with("http") && !re!(r"^\d+\.\d+").is_match(path)).collect()
}

/// `extractSymbolReferences`: names in PascalCase, and names in backticks.
fn symbol_references(message: &str) -> IndexSet<String> {
    let pascal_case = re!(r"\b([A-Z][a-zA-Z0-9]{2,})\b").find_iter(message).map(|name| name.as_str()).filter(|name| !WORDS.contains(name));
    let quoted = re!(r"`([a-zA-Z_][a-zA-Z0-9_]*)(?:\(\))?`").captures_iter(message).filter_map(|name| Some(name.get(1)?.as_str()));
    pascal_case.chain(quoted.filter(|name| name.len() > 2)).map(str::to_string).collect()
}

/// Why a file may matter.
#[derive(Clone, Debug, PartialEq)]
enum Reason {
    Mentioned,
    HasSymbol(String),
    Imported { depth: usize },
    Open,
    TestOf(String),
}

impl Reason {
    fn text(&self) -> String {
        match self {
            Self::Mentioned => "Directly referenced in message".into(),
            Self::HasSymbol(symbol) => format!("Contains symbol: {symbol}"),
            Self::Imported { depth } => format!("Import-chain neighbor (depth {depth})"),
            Self::Open => "Recently open/edited file".into(),
            Self::TestOf(name) => format!("Test file for {name}"),
        }
    }
}

/// What the message says and what is open.
struct Signals<'a> {
    paths: &'a IndexSet<String>,
    symbols: &'a IndexSet<String>,
    open: &'a [String],
}

impl Signals<'_> {
    /// `scoreFile` of `relevanceScorer.ts`, from 0 to 1.
    fn score(&self, file: &str, reason: &Reason) -> f64 {
        let is_mentioned = *reason == Reason::Mentioned || self.paths.iter().any(|path| file.ends_with(path.trim_start_matches("./")));
        let lower = file.to_lowercase();
        let in_path = self.symbols.iter().filter(|symbol| lower.contains(&symbol.to_lowercase())).count();
        let symbols = if self.symbols.is_empty() { 0.0 } else { in_path as f64 / self.symbols.len() as f64 };
        let imported = if let Reason::Imported { depth } = reason { 0.5 / (*depth).max(1) as f64 } else { 0.0 };
        let recent = self.open.iter().position(|open| open == file).map_or(0.0, |index| 1.0 - index as f64 * 0.2);
        let kind = if re!(r"\.(ts|tsx|js|jsx|py|rs|go|java)$").is_match(file) { 0.8 } else { 0.4 };
        (f64::from(is_mentioned) * 0.35 + symbols * 0.25 + imported * 0.2 + recent * 0.1 + kind * 0.1).clamp(0.0, 1.0)
    }

    /// `calculateSymbolOverlap`: the part of the symbols that is in the text.
    fn overlap(&self, text: &str) -> f64 {
        if self.symbols.is_empty() { 0.0 } else { self.symbols.iter().filter(|symbol| text.contains(*symbol)).count() as f64 / self.symbols.len() as f64 }
    }
}

/// Where the tests of `src/utils/foo.ts` may be.
fn test_paths(path: &str) -> Vec<String> {
    let (folder, name) = path.rsplit_once('/').map_or(("", path), |(folder, name)| (folder, name));
    let (stem, extension) = name.rfind('.').map_or((name, ""), |dot| name.split_at(dot));
    let in_folder = |folder: &str, name: &str| if folder.is_empty() { name.to_string() } else { format!("{folder}/{name}") };
    let below_first = folder.split_once('/').map_or("", |(_, below)| below);
    vec![
        in_folder(folder, &format!("{stem}.test{extension}")),
        in_folder(folder, &format!("{stem}.spec{extension}")),
        in_folder(folder, &format!("__tests__/{name}")),
        format!("tests/{}", in_folder(below_first, name)),
        format!("test/{}", in_folder(below_first, name)),
    ]
}

struct Workspace<'a> {
    ide: &'a dyn Ide,
    dirs: &'a [String],
}

impl Workspace<'_> {
    /// The file with this path in the first workspace folder that has one. A path that leads out of the workspace is none.
    async fn find(&self, path: &str) -> Option<String> {
        if path.starts_with('/') || Path::new(path).is_absolute() {
            let file = uri::like_dirs(&uri::from_path(Path::new(path)), self.dirs);
            return if self.dirs.iter().any(|dir| is_inside(&file, dir)) { self.existing(file).await } else { None };
        }
        let mut names: Vec<&str> = Vec::new();
        for name in path.split('/').filter(|name| !matches!(*name, "" | ".")) {
            if name == ".." {
                names.pop()?;
            } else {
                names.push(name);
            }
        }
        for dir in self.dirs {
            if let Ok(file) = uri::join(dir, &names)
                && let Some(file) = self.existing(file).await
            {
                return Some(file);
            }
        }
        None
    }

    async fn existing(&self, file: String) -> Option<String> {
        let exists = self.ide.file_exists(&file).await.unwrap_or_else(|error| {
            LOG.debug(format_args!("{file} cannot be looked up: {error}"));
            false
        });
        exists.then_some(file)
    }

    async fn files_with(&self, symbol: &str) -> Vec<String> {
        let options = SearchOptions {
            output_mode: Some("files_with_matches".into()),
            max_results: Some(MAX_HITS_PER_SYMBOL),
            case_sensitive: Some(true),
            ..SearchOptions::default()
        };
        let output = self.ide.search_results(symbol, options).await.unwrap_or_else(|error| {
            LOG.debug(format_args!("No search for {symbol}: {error}"));
            String::new()
        });
        let mut files = Vec::new();
        // A line that is no path, such as a note, is no file either.
        for line in output.lines().map(js::trim).filter(|line| !line.is_empty()) {
            files.extend(self.find(&line.replace('\\', "/")).await);
        }
        files
    }

    async fn test_of(&self, file: &str, known: &IndexMap<String, Reason>) -> Option<String> {
        let dir = self.dirs.iter().find(|dir| is_inside(file, dir))?;
        for path in test_paths(&uri::find_in_dirs(file, std::slice::from_ref(dir)).ok()?.relative_path_or_basename) {
            if let Some(test) = self.find(&path).await.filter(|test| !known.contains_key(test)) {
                return Some(test);
            }
        }
        None
    }
}

/// The text for the model, its tokens, and whether it is only the beginning.
fn shorten(text: String) -> (String, usize, bool) {
    let tokens = count_tokens(&text);
    let lines = text.split('\n').count();
    if tokens <= MAX_FILE_TOKENS || lines <= LINES_OF_LARGE_FILE {
        return (text, tokens, false);
    }
    let first = text.split('\n').take(LINES_OF_LARGE_FILE).collect::<Vec<_>>().join("\n");
    let text = format!("{first}\n\n... ({} more lines)", lines - LINES_OF_LARGE_FILE);
    let tokens = count_tokens(&text);
    (text, tokens, true)
}

/// `gatherAutoContext`: at most five files in 8000 tokens. `existing` are the files that the message already has.
pub async fn gather(message: &str, ide: &dyn Ide, existing: &HashSet<String>) -> Result<Vec<ContextItem>> {
    let dirs = ide.workspace_dirs().await?;
    let open = ide.open_files().await.unwrap_or_else(|error| {
        LOG.debug(format_args!("No open files: {error}"));
        Vec::new()
    });
    let workspace = Workspace { ide, dirs: &dirs };
    let (paths, symbols) = (file_references(message), symbol_references(message));

    let mut candidates: IndexMap<String, Reason> = IndexMap::new();
    let add = |candidates: &mut IndexMap<String, Reason>, file: String, reason: Reason| {
        if !existing.contains(&file) && dirs.iter().any(|dir| is_inside(&file, dir)) {
            candidates.entry(file).or_insert(reason);
        }
    };
    for path in paths.iter().filter(|path| !existing.contains(*path)) {
        if let Some(file) = workspace.find(path).await {
            add(&mut candidates, file, Reason::Mentioned);
        }
    }
    let mentioned: Vec<String> = candidates.keys().cloned().collect();
    if symbols.len() <= MAX_SYMBOLS {
        let hits = join_all(symbols.iter().take(SEARCHED_SYMBOLS).map(async |symbol| (symbol, workspace.files_with(symbol).await))).await;
        for (symbol, files) in hits {
            files.into_iter().for_each(|file| add(&mut candidates, file, Reason::HasSymbol(symbol.clone())));
        }
    }
    for (file, depth) in imports::neighbors(ide, &dirs, &mentioned, IMPORT_DEPTH).await {
        add(&mut candidates, file, Reason::Imported { depth });
    }
    for file in open.iter().take(OPEN_FILES) {
        add(&mut candidates, file.clone(), Reason::Open);
    }
    for file in &mentioned {
        if let Some(test) = workspace.test_of(file, &candidates).await {
            add(&mut candidates, test, Reason::TestOf(uri::basename(file)));
        }
    }

    let signals = Signals { paths: &paths, symbols: &symbols, open: &open };
    let mut ranked: Vec<(f64, String, Reason)> = candidates.into_iter().map(|(file, reason)| (signals.score(&file, &reason), file, reason)).collect();
    ranked.sort_by(|(a, ..), (b, ..)| b.total_cmp(a));

    // Twice as many as needed: what is in a file says more than its name.
    let mut visibility = Visibility::new(ide, &dirs);
    let mut loaded = Vec::new();
    for (_, file, reason) in ranked {
        if loaded.len() == 2 * MAX_FILES {
            break;
        }
        if !visibility.shows(&file).await {
            continue;
        }
        match ide.read_file(&file).await {
            Ok(text) => loaded.push((signals.overlap(&text), file, reason, text)),
            Err(error) => LOG.debug(format_args!("{file} cannot be read: {error}")),
        }
    }
    loaded.sort_by(|(a, ..), (b, ..)| b.total_cmp(a));

    let (mut items, mut used) = (Vec::new(), 0);
    for (_, file, reason, text) in loaded {
        if items.len() == MAX_FILES || used >= MAX_TOKENS {
            break;
        }
        let (text, tokens, is_cut) = shorten(text);
        if used + tokens > MAX_TOKENS {
            continue;
        }
        used += tokens;
        let description = if is_cut { format!("{} (truncated)", reason.text()) } else { reason.text() };
        let name = uri::basename(&file);
        let content = format!("```{file}\n{text}\n```");
        items.push(ContextItem { uri: Some(ContextItemUri { kind: ContextItemUriType::File, value: file }), ..ContextItem::new(name, description, content) });
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testing::{ROOT, World, WorldIde, strings};
    use crate::testing::fixture;
    use serde_json::{Value, json};
    use std::sync::Arc;

    async fn names(message: &str, ide: &Arc<WorldIde>) -> Vec<(String, String)> {
        let items = gather(message, &**ide, &HashSet::new()).await.unwrap();
        items
            .into_iter()
            .map(|item| (uri::find_in_dirs(&item.uri.unwrap().value, &[ROOT.into()]).unwrap().relative_path_or_basename, item.description))
            .collect()
    }

    #[tokio::test]
    async fn files_are_those_of_2_x() {
        let fixture = fixture::<Value>("context.json");
        let mut world = fixture["worlds"]["app"].clone();
        world["files"].as_object_mut().unwrap().remove("test/lib/cache.ts");
        let mut compared = 0;
        for case in fixture["auto"].as_array().unwrap() {
            let message = case["message"].as_str().unwrap();
            assert_eq!(file_references(message).into_iter().collect::<Vec<_>>(), strings(&case["files"]), "{message}");
            assert_eq!(symbol_references(message).into_iter().collect::<Vec<_>>(), strings(&case["symbols"]), "{message}");
            if !case["items"].is_null() {
                let existing = strings(&case["existing"]).into_iter().collect();
                let items = gather(message, &*World::new(world.clone()).ide(), &existing).await.unwrap();
                assert_eq!(serde_json::to_value(items).unwrap(), case["items"], "{message}");
                compared += 1;
            }
        }
        assert!(compared >= 16);
    }

    #[tokio::test]
    async fn paths_are_found_as_people_write_them() {
        let ide = World::named("app").ide();
        assert_eq!(names("see ./src/lib/cache.ts", &ide).await[0], ("src/lib/cache.ts".into(), "Directly referenced in message".into()));
        assert_eq!(names("see /tmp/knox-fixture/ws/src/old.ts and src/../src/lib/log.ts", &ide).await[0].0, "src/lib/log.ts");
        let workspace = Workspace { ide: &*ide, dirs: &[ROOT.into()] };
        for outside in ["../ws/src/app.ts", "/etc/hosts.conf", "src/../../ws/src/app.ts", "/tmp/knox-fixture/ws-other/a.ts"] {
            assert_eq!(workspace.find(outside).await, None, "{outside}");
        }
    }

    #[tokio::test]
    async fn tests_come_along() {
        let ide = World::named("app").ide();
        assert!(names("see src/lib/cache.ts", &ide).await.contains(&("test/lib/cache.ts".into(), "Test file for cache.ts".into())));
        assert_eq!(
            test_paths("src/utils/foo.ts"),
            ["src/utils/foo.test.ts", "src/utils/foo.spec.ts", "src/utils/__tests__/foo.ts", "tests/utils/foo.ts", "test/utils/foo.ts"]
        );
        assert_eq!(test_paths("Makefile")[3], "tests/Makefile");
    }

    #[tokio::test]
    async fn hidden_files_stay_hidden() {
        let world = World::named("app").with("openFiles", json!(["private/keys.ts", ".env", "src/lib/log.ts"]));
        world.put(".env", "TOKEN=1");
        world.put("src/uses.ts", "import '../private/keys';\nimport '../generated/api';");
        let found = names("Compare private/keys.ts, generated/api.ts and src/uses.ts", &world.ide()).await;
        let files: Vec<&str> = found.iter().map(|(file, _)| file.as_str()).collect();
        assert_eq!(files, ["src/uses.ts", "src/lib/log.ts"]);
    }

    #[tokio::test]
    async fn the_best_of_many_files_win() {
        let mut files: serde_json::Map<String, Value> = (0..30).map(|i| (format!("docs/note{i}.md"), json!("Widget"))).collect();
        files.insert("src/widget.ts".into(), json!("export class Widget {}"));
        let hits: Vec<String> = files.keys().cloned().collect();
        let world = World::of_files(&Value::Object(files)).with("search", json!({ "Widget": hits }));
        let ide = world.ide();
        let found = names("Explain Widget", &ide).await;
        assert_eq!((found.len(), found[0].0.as_str()), (5, "src/widget.ts"));
        assert_eq!(ide.0.read_files().iter().filter(|file| file.ends_with(".md")).count(), 9, "only the best are read");
    }

    #[test]
    fn large_files_are_cut() {
        let (text, _, is_cut) = shorten("0123456789\n".repeat(3_000));
        assert!(is_cut && text.ends_with("0123456789\n\n... (2901 more lines)"), "{}", &text[text.len() - 60..]);
        assert!(!shorten("x".repeat(20_000)).2, "one long line has no first lines");
    }
}
