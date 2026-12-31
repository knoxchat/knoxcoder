// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a click in the chat opens: attached context, paths, and the names of files and symbols in replies.

use indexmap::{IndexMap, IndexSet};
use knox_util::{js, tool_path, uri};
use serde_json::Value;

use crate::input::{Block, LineRange, OpenAction};
use crate::state::chat::Symbol;
use crate::state::{AttachedContext, History, HistoryItem};

/// The lines in a name like `stream.ts (3-8)`, 0-based.
fn lines_of_name(name: &str) -> Option<LineRange> {
    let (_, lines) = name.split_once('(')?;
    let (start, end) = lines.split(')').next()?.split_once('-')?;
    let line = |text: &str| js::trim(text).parse::<u32>().ok().map(|line| line.saturating_sub(1));
    Some(LineRange { start: line(start)?, end: line(end)? })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRef {
    pub uri: String,
    /// 0-based; 0 to 0 when the message names no lines.
    pub range: LineRange,
}

/// The files that the messages attach or quote.
pub fn file_refs<'a>(items: impl Iterator<Item = &'a HistoryItem> + Clone) -> Vec<FileRef> {
    let file = |uri: &str, name: &str| FileRef { uri: uri.into(), range: lines_of_name(name).unwrap_or_default() };
    let attached = items.clone().flat_map(|item| &item.context_items).filter_map(|item| Some(file(item.uri.as_deref()?, &item.name)));
    let quoted = items.filter_map(|item| item.input_doc.as_ref()).flat_map(|doc| doc.iter()).filter_map(|block| {
        let Block::CodeBlock(block) = block else { return None };
        Some(file(block.filepath.as_deref()?, block.item_name.as_deref().unwrap_or_default()))
    });
    attached.chain(quoted).collect()
}

/// The files whose symbols are not known yet.
pub fn missing_symbols(history: &History, symbols: &IndexMap<String, Vec<Symbol>>) -> Vec<String> {
    let mut uris: Vec<String> = Vec::new();
    for file in file_refs(history.iter().map(|item| &**item)) {
        if !symbols.contains_key(&file.uri) && !uris.contains(&file.uri) {
            uris.push(file.uri);
        }
    }
    uris
}

/// The symbols of `context/getSymbolsForFiles`. An entry that is not a symbol is left out.
pub fn parse_symbols(files: IndexMap<String, Vec<Value>>) -> IndexMap<String, Vec<Symbol>> {
    let parse = |uri: &str, raw: &Value| {
        let text = |key: &str| raw[key].as_str().unwrap_or_default().to_string();
        let line = |edge: &str| raw["range"][edge]["line"].as_u64().and_then(|line| line.try_into().ok());
        Some(Symbol {
            name: raw["name"].as_str()?.into(),
            kind: text("type"),
            filepath: raw["filepath"].as_str().unwrap_or(uri).into(),
            content: text("content"),
            start_line: line("start")?,
            end_line: line("end")?,
        })
    };
    files
        .into_iter()
        .map(|(uri, list)| {
            let symbols = list.iter().filter_map(|raw| parse(&uri, raw)).collect();
            (uri, symbols)
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodeLink {
    File(FileRef),
    Symbol(Symbol),
}

/// The files and symbols that inline code of a reply can name: those of the messages up to it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnownCode {
    files: Vec<FileRef>,
    symbols: Vec<Symbol>,
}

impl KnownCode {
    pub fn until(history: &History, index: usize, symbols: &IndexMap<String, Vec<Symbol>>) -> Self {
        let files = file_refs(history.iter().take(index + 1).map(|item| &**item));
        let symbols = symbols.iter().filter(|(uri, _)| files.iter().any(|file| file.uri == **uri)).flat_map(|(_, list)| list.clone()).collect();
        Self { files, symbols }
    }

    /// The file with this name, else the symbol, else the symbol that the code starts with: `runRound()`.
    pub fn find(&self, code: &str) -> Option<CodeLink> {
        let file = self.files.iter().find(|file| code.contains('.') && js::len(code) > 2 && file.uri.rsplit('/').next() == Some(code));
        let symbol = || self.symbols.iter().find(|symbol| symbol.name == code).or_else(|| self.symbols.iter().find(|symbol| code.starts_with(&symbol.name)));
        file.map(|file| CodeLink::File(file.clone())).or_else(|| symbol().map(|symbol| CodeLink::Symbol(symbol.clone())))
    }
}

impl Symbol {
    /// Its source, cut at 200 characters.
    pub fn tooltip(&self) -> String {
        match self.content.as_str() {
            "" => self.filepath.clone(),
            content if js::len(content) > 200 => format!("{}\n...", js::truncate(content, 196)),
            content => content.into(),
        }
    }
}

/// What a click on attached context opens.
#[derive(Clone, Debug, PartialEq)]
pub enum ContextTarget {
    Url(String),
    Open(OpenAction),
}

impl AttachedContext {
    pub fn target(&self) -> ContextTarget {
        if let Some(url) = self.url.as_ref().filter(|url| !url.is_empty()) {
            return ContextTarget::Url(url.clone());
        }
        ContextTarget::Open(match self.uri.clone().filter(|uri| !uri.is_empty()) {
            None => OpenAction::Virtual { name: self.name.clone(), content: self.content.clone() },
            Some(uri) => match lines_of_name(&self.name).filter(|_| self.name.contains(" (") && self.name.ends_with(')')) {
                Some(LineRange { start, end }) => OpenAction::Lines { uri, start, end },
                None => OpenAction::File { uri },
            },
        })
    }

    /// The file whose icon the item gets. `None` = the item is not code.
    pub fn icon_file(&self) -> Option<&str> {
        if self.uri.is_none() && !self.content.contains("```") {
            return None;
        }
        let path = self.description.as_deref().unwrap_or_default().split([' ', '#']).next().filter(|path| !path.is_empty());
        path.or_else(|| self.name.split(" (").next())
    }
}

/// Where a path in the chat may be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenPath {
    /// A URI or an absolute path: it needs no search.
    pub is_direct: bool,
    /// URIs, the likeliest first.
    pub candidates: Vec<String>,
    /// When none of them exists: the file may be about to be created.
    pub fallback: String,
}

/// Finds the URIs that `raw` can mean. Models often put the name of the workspace folder before the path.
pub fn open_path(raw: &str, dirs: &[String]) -> Option<OpenPath> {
    let path = tool_path::parse(raw).filepath;
    if path.is_empty() {
        return None;
    }
    let direct = |uri| Some(OpenPath { is_direct: true, candidates: Vec::new(), fallback: uri });
    if re!(r"^[a-zA-Z][a-zA-Z0-9+.-]*:\/\/").is_match(&path) {
        return direct(path);
    }
    if path.starts_with('/') || re!(r"^[A-Za-z]:[\\/]").is_match(&path) {
        return direct(absolute(&path));
    }
    let mut relatives = IndexSet::new();
    for seed in [tool_path::sanitize(&path), path] {
        let seed = seed.replace('\\', "/");
        let seed = js::trim(seed.strip_prefix("./").unwrap_or(&seed));
        relatives.insert(seed.to_string());
        for dir in dirs {
            let base = uri::basename(dir);
            match seed.strip_prefix(base.as_str()).filter(|_| !base.is_empty()) {
                Some("") => _ = relatives.insert(".".into()),
                Some(rest) if rest.len() > 1 && rest.starts_with('/') => _ = relatives.insert(rest[1..].into()),
                _ => {}
            }
        }
    }
    let join = |dir: &String, relative: &str| if relative == "." { dir.clone() } else { uri::join(dir, &[relative]).unwrap_or_else(|_| dir.clone()) };
    let candidates: IndexSet<_> = relatives.iter().flat_map(|relative| dirs.iter().map(move |dir| join(dir, relative))).collect();
    let preferred = relatives.get_index(1).or(relatives.first())?;
    let fallback = dirs.first().map_or_else(|| absolute(preferred), |dir| join(dir, preferred));
    Some(OpenPath { is_direct: false, candidates: candidates.into_iter().collect(), fallback })
}

fn absolute(path: &str) -> String {
    let path = path.replace('\\', "/");
    match path.get(..2).filter(|drive| drive.ends_with(':')) {
        Some(drive) => format!("file:///{drive}/{}", uri::path_to_uri_segment(&path[2..])),
        None => format!("file:///{}", uri::path_to_uri_segment(&path)),
    }
}

#[cfg(test)]
mod tests {
    use knox_types::ChatRole;
    use serde_json::json;

    use super::*;

    fn symbol(content: &str) -> Symbol {
        Symbol { name: "runRound".into(), kind: "function".into(), filepath: "/w/src/stream.ts".into(), content: content.into(), start_line: 4, end_line: 9 }
    }

    #[test]
    fn inline_code_names_files_and_symbols() {
        let ask = |name: &str, uri: &str| HistoryItem {
            context_items: vec![AttachedContext { name: name.into(), uri: Some(uri.into()), ..Default::default() }],
            ..HistoryItem::new(ChatRole::User, "look")
        };
        let history =
            History::from(vec![ask("stream.ts (3-8)", "/w/src/stream.ts"), HistoryItem::new(ChatRole::Assistant, "see"), ask("late.ts", "/w/late.ts")]);
        let symbols = IndexMap::from([("/w/src/stream.ts".to_string(), vec![symbol("fn")]), ("/w/late.ts".into(), vec![])]);
        let known = KnownCode::until(&history, 1, &symbols);
        let file = FileRef { uri: "/w/src/stream.ts".into(), range: LineRange { start: 2, end: 7 } };
        assert_eq!(known.find("stream.ts"), Some(CodeLink::File(file)));
        assert_eq!(known.find("runRound()"), Some(CodeLink::Symbol(symbol("fn"))));
        assert_eq!(known.find("late.ts"), None);
        let known = IndexMap::from([("/w/src/stream.ts".to_string(), vec![])]);
        assert_eq!(missing_symbols(&history, &known), ["/w/late.ts"]);
    }

    #[test]
    fn symbols_of_the_core() {
        let raw = json!({"name": "runRound", "type": "function", "content": "x", "range": {"start": {"line": 4}, "end": {"line": 9}}});
        let parsed = parse_symbols(IndexMap::from([("/w/src/stream.ts".into(), vec![raw, json!({"name": "bad"})])]));
        assert_eq!(parsed["/w/src/stream.ts"], [symbol("x")]);
        assert!(symbol(&"x".repeat(300)).tooltip().ends_with("\n...") && symbol("").tooltip() == "/w/src/stream.ts");
    }

    #[test]
    fn attached_context_opens() {
        let item = |name: &str, content: &str, uri: Option<&str>| AttachedContext {
            name: name.into(),
            content: content.into(),
            uri: uri.map(Into::into),
            ..Default::default()
        };
        let docs = AttachedContext { url: Some("https://x.dev".into()), ..item("Docs", "", None) };
        assert_eq!(docs.target(), ContextTarget::Url("https://x.dev".into()));
        for (item, expected) in [
            (item("a.ts (3-8)", "", Some("/w/a.ts")), OpenAction::Lines { uri: "/w/a.ts".into(), start: 2, end: 7 }),
            (item("a.ts", "", Some("/w/a.ts")), OpenAction::File { uri: "/w/a.ts".into() }),
            (item("Terminal", "out", None), OpenAction::Virtual { name: "Terminal".into(), content: "out".into() }),
        ] {
            assert_eq!(item.target(), ContextTarget::Open(expected));
        }
        let described = AttachedContext { description: Some("src/a.ts#L3 more".into()), ..item("a.ts", "", Some("/w/a.ts")) };
        assert_eq!(
            (described.icon_file(), item("b.ts (1-2)", "", Some("x")).icon_file(), item("Terminal", "out", None).icon_file()),
            (Some("src/a.ts"), Some("b.ts"), None)
        );
    }
    #[test]
    fn paths_as_models_write_them() {
        let dirs = |dirs: &[&str]| dirs.iter().map(|dir| dir.to_string()).collect::<Vec<_>>();
        let workspace = dirs(&["file:///Users/me/snake_game"]);
        let direct = |uri: &str| Some(OpenPath { is_direct: true, candidates: Vec::new(), fallback: uri.into() });
        assert_eq!(open_path("file:///w/a.rs", &workspace), direct("file:///w/a.rs"));
        assert_eq!(open_path("/Users/me/a b.rs", &workspace), direct("file:///Users/me/a%20b.rs"));
        assert_eq!(open_path(r"C:\w\a.rs", &[]), direct("file:///C:/w/a.rs"));
        assert_eq!(open_path("  ", &workspace), None);

        let found = |raw: &str, workspace: &[String]| open_path(raw, workspace).filter(|path| !path.is_direct).unwrap();
        let path = found("snake_game/src/main.rs", &workspace);
        assert_eq!(path.candidates, ["file:///Users/me/snake_game/snake_game/src/main.rs", "file:///Users/me/snake_game/src/main.rs"]);
        assert_eq!(path.fallback, "file:///Users/me/snake_game/src/main.rs");
        assert_eq!(found("./Cargo.toml", &workspace).candidates[0], "file:///Users/me/snake_game/Cargo.toml");
        assert!(found(">snake_game/src/main.rs", &workspace).candidates.contains(&"file:///Users/me/snake_game/src/main.rs".into()));
        let path = found(r#"">kernel/src/interrupts.rs""#, &dirs(&["file:///ws/kernel"]));
        assert_eq!(path.fallback, "file:///ws/kernel/src/interrupts.rs");
    }
}
