// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The channel of exact hits (MEM-23): names, quoted text, paths and regular expressions of the question.
//!
//! Two places are searched. In the memories, the index gives the few rows that can match and the text of those is matched
//! here, line by line as `rg` does it; 2.x wrote them to a file and started a process for that. In the files of the project
//! the caller searches with the real `rg`, which knows `.knoxignore`; a file that matches leads to the memories that name it.

use super::gate::GENERIC;
use crate::entity_names::name_like_tokens;
use crate::project::ProjectScope;
use crate::store::filters::{self, AsOf, Bitemporal};
use crate::store::{Db, Filter, LOG, compression, fts, like};
use crate::text::words::content_words;
use crate::types::{MemoryKind, MemoryRef, SemanticCategory};
use anyhow::Result;
use indexmap::{IndexMap, IndexSet};
use knox_types::ide::SearchOptions;
use knox_util::js;
use regex::Regex;
use rusqlite::types::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

const NEEDLES_MAX: usize = 6;
const WORKSPACE_NEEDLES_MAX: usize = 3;
/// Rows taken from the index for a search, and the hits looked at to find them.
const ROWS_MAX: usize = 256;
const INDEX_HITS_MAX: i64 = 2000;
/// Lines that count for a needle in all, and in one memory.
const LINES_MAX: usize = 80;
const LINES_PER_MEMORY: usize = 8;
const WORKSPACE_LINES_MAX: u32 = 40;
const FILES_MAX: usize = 20;
const MEMORIES_PER_FILE: i64 = 5;
/// A shorter word (`session`, `refresh`) is for the lexical channel. Quoted text, names and expressions have no such floor.
const WORD_MIN: usize = 12;
/// What a matching line of a file gives the memories that name the file.
const FILE_WEIGHT: f64 = 0.75;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeedleKind {
    Identifier,
    Exact,
    Regex,
}

impl NeedleKind {
    const fn weight(self) -> f64 {
        match self {
            Self::Identifier => 2.0,
            Self::Exact => 1.5,
            Self::Regex => 1.0,
        }
    }
}

/// Something to look for as it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Needle {
    pub pattern: String,
    pub kind: NeedleKind,
    pub whole_word: bool,
}

impl Needle {
    pub const fn is_literal(&self) -> bool {
        !matches!(self.kind, NeedleKind::Regex)
    }

    /// For the search in the files of the project.
    pub fn search_options(&self) -> SearchOptions {
        SearchOptions {
            max_results: Some(WORKSPACE_LINES_MAX),
            context_lines: Some(0),
            fixed_strings: Some(self.is_literal()),
            whole_word: Some(self.whole_word),
            case_sensitive: Some(false),
            ..SearchOptions::default()
        }
    }

    /// The `MATCH` that finds the rows which can have this needle.
    fn index_query(&self) -> Option<String> {
        static WORD: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\w+"));
        let least = if self.is_literal() { 2 } else { 3 };
        let is_operator = |word: &str| ["and", "or", "not", "near"].contains(&word.to_lowercase().as_str());
        let words = WORD.find_iter(&self.pattern).map(|word| word.as_str()).filter(|word| word.len() >= least && !is_operator(word));
        let terms: Vec<String> = words.map(|word| format!("{word}*")).collect();
        if self.is_literal() {
            return (!terms.is_empty()).then(|| terms.join(" AND "));
        }
        let mut seen = IndexSet::new();
        let unique: Vec<&str> = terms.iter().map(String::as_str).filter(|term| seen.insert(term.to_lowercase())).collect();
        (!unique.is_empty()).then(|| unique.join(" OR "))
    }

    /// The expression that `rg -i` would use. `None` for one that is not valid, which finds nothing.
    fn expression(&self) -> Option<Regex> {
        let pattern = if self.is_literal() { regex::escape(&self.pattern) } else { self.pattern.clone() };
        let pattern = if self.whole_word { format!(r"(?i)\b{{start-half}}(?:{pattern})\b{{end-half}}") } else { format!("(?i){pattern}") };
        Regex::new(&pattern).inspect_err(|error| LOG.debug(&format!("not searched for: {error}"))).ok()
    }
}

fn looks_like_regex(text: &str) -> bool {
    static SIGNS: LazyLock<[Regex; 3]> =
        LazyLock::new(|| [r"^/.+/[gimsuy]*$", r"\\[bBdDsSwWnt]|\\[0-9]|\.\*|\.\+|\[\^|\(\?:", r"^[^\s|]{1,40}\|[^\s|]{1,40}$"].map(js::regex));
    let text = js::trim(text);
    (2..=80).contains(&js::len(text)) && SIGNS.iter().any(|sign| sign.is_match(text))
}

/// `/expression/flags` without what is around the expression.
fn unwrap_regex(text: &str) -> &str {
    static LITERAL: LazyLock<Regex> = LazyLock::new(|| js::regex(r"^/(.+)/[gimsuy]*$"));
    let text = js::trim(text);
    LITERAL.captures(text).and_then(|parts| parts.get(1)).map_or(text, |inner| inner.as_str())
}

/// What to look for, from the text that the user typed: quoted text, paths, names, an expression, long words. The search
/// query would not do, it has neither quotes nor capitals left (FIX-23).
pub fn needles(question: &str) -> Vec<Needle> {
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| js::regex(r#""([^"]{2,})"|'([^']{2,})'|`([^`]{2,})`"#));
    static PATH: LazyLock<Regex> = LazyLock::new(|| js::regex(r#"(?:^|[\s"'`(])([./~]?(?:[\w.-]+/)+[\w.-]+\.\w{1,10})"#));
    let quoted = QUOTED
        .captures_iter(question)
        .filter_map(|parts| parts.iter().skip(1).flatten().next())
        .map(|text| (text.as_str().to_owned(), NeedleKind::Exact, false));
    let paths = PATH.captures_iter(question).filter_map(|parts| parts.get(1)).map(|path| (path.as_str().to_owned(), NeedleKind::Identifier, false));
    let names = name_like_tokens(question).into_iter().map(|name| (name.to_owned(), NeedleKind::Identifier, !name.contains(['.', '/', '\\'])));
    let expression = looks_like_regex(question).then(|| (unwrap_regex(question).to_owned(), NeedleKind::Regex, false));
    let words = content_words(question).into_iter().filter(|word| js::len(word) >= WORD_MIN).map(|word| (word, NeedleKind::Exact, true));

    let mut found: Vec<Needle> = Vec::new();
    for (pattern, kind, whole_word) in quoted.chain(paths).chain(names).chain(expression).chain(words) {
        let pattern = js::trim(&pattern);
        let lower = pattern.to_lowercase();
        let known = found.iter().any(|needle| needle.kind == kind && needle.pattern.to_lowercase() == lower);
        if js::len(pattern) >= 2 && !known && !GENERIC.contains(lower.as_str()) {
            found.push(Needle { pattern: pattern.to_owned(), kind, whole_word });
        }
    }
    found.truncate(NEEDLES_MAX);
    found
}

/// Those of [`needles`] that the files of the project are searched for.
pub fn workspace_needles(question: &str) -> Vec<Needle> {
    let mut needles = needles(question);
    needles.truncate(WORKSPACE_NEEDLES_MAX);
    needles
}

/// The files of the project. `search` returns the output of `rg` for a needle, with the options of
/// [`Needle::search_options`] and `ripgrep_timeout_ms` as its limit. An async caller runs the searches of
/// [`workspace_needles`] first and answers from their output, so that the database is not held meanwhile.
#[derive(Clone, Copy)]
pub struct Workspace<'a> {
    pub folder: &'a str,
    pub search: &'a dyn Fn(&str, &Needle) -> String,
}

#[derive(Clone, Copy)]
pub struct Search<'a> {
    pub question: &'a str,
    pub category: Option<SemanticCategory>,
    pub session_id: Option<&'a str>,
    pub scope: &'a ProjectScope,
    pub as_of: &'a AsOf,
    pub facts_only: bool,
    pub workspace: Option<Workspace<'a>>,
    pub limit: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hits {
    /// Best first.
    pub hits: Vec<(MemoryRef, f64)>,
    pub visited: usize,
    pub timed_out: bool,
}

/// The memories with exact hits (`searchRipgrepChannel`).
pub fn search(db: &Db, search: &Search<'_>) -> Result<Hits> {
    let needles = needles(search.question);
    let mut scores: IndexMap<MemoryRef, f64> = IndexMap::new();
    if needles.is_empty() {
        return Ok(Hits::default());
    }
    let mut visited = search.in_memories(db, &needles, &mut scores)?;
    let mut timed_out = false;
    if let Some(workspace) = search.workspace.filter(|workspace| !workspace.folder.is_empty()) {
        let files = files(&workspace, &needles[..needles.len().min(WORKSPACE_NEEDLES_MAX)], &mut timed_out);
        visited += files.len();
        search.of_files(db, workspace.folder, &files, &mut scores)?;
    }
    let mut hits: Vec<(MemoryRef, f64)> = scores.into_iter().collect();
    hits.sort_by(|(a, a_score), (b, b_score)| b_score.total_cmp(a_score).then_with(|| a.kind.as_str().cmp(b.kind.as_str())).then(a.id.cmp(&b.id)));
    hits.truncate(search.limit.max(1));
    Ok(Hits { hits, visited, timed_out })
}

impl Search<'_> {
    fn kinds(&self) -> &'static [MemoryKind] {
        if self.facts_only { &[MemoryKind::Semantic] } else { &[MemoryKind::Semantic, MemoryKind::Episodic] }
    }

    /// The conditions of a search in one table. `None` when nothing can be in scope.
    fn filter(&self, kind: MemoryKind, alias: &str) -> Option<Filter> {
        let mut filter = filters::in_scope(kind, alias, &Bitemporal { as_of: self.as_of.clone(), known_at: None });
        match kind {
            MemoryKind::Semantic => {
                filter.and(filters::not_expired(alias));
                if let Some(category) = self.category {
                    filter.and_with(format!("{alias}.category = ?"), category.as_str().to_owned());
                }
                self.scope.limit_semantic(&mut filter, alias);
            }
            MemoryKind::Episodic if self.scope.sessions.is_some() => {
                if !self.scope.limit_sessions(&mut filter, &format!("{alias}.session_id")) {
                    return None;
                }
            }
            MemoryKind::Episodic => {
                if let Some(session) = self.session_id.filter(|id| !id.is_empty()) {
                    filter.and_with(format!("{alias}.session_id = ?"), session.to_owned());
                }
            }
        }
        Some(filter)
    }

    /// Counts the matching lines of the rows that the index gives. Returns how many rows that were.
    fn in_memories(&self, db: &Db, needles: &[Needle], scores: &mut IndexMap<MemoryRef, f64>) -> Result<usize> {
        let mut rows: Vec<(MemoryRef, String)> = Vec::new();
        for kind in self.kinds() {
            rows.extend(self.rows(db, *kind, needles)?);
        }
        for needle in needles {
            let Some(expression) = needle.expression() else { continue };
            let lines = rows.iter().flat_map(|(memory, text)| text.split('\n').map(move |line| (*memory, line)));
            let mut counts: IndexMap<MemoryRef, usize> = IndexMap::new();
            for (memory, _) in lines.filter(|(_, line)| expression.is_match(line)).take(LINES_MAX) {
                *counts.entry(memory).or_default() += 1;
            }
            for (memory, count) in counts {
                *scores.entry(memory).or_default() += needle.kind.weight() * count.min(LINES_PER_MEMORY) as f64;
            }
        }
        Ok(rows.len())
    }

    /// The rows that can have one of the needles, each with its text.
    fn rows(&self, db: &Db, kind: MemoryKind, needles: &[Needle]) -> Result<IndexMap<MemoryRef, String>> {
        let Some(filter) = self.filter(kind, "m") else { return Ok(IndexMap::new()) };
        let (index, rank, text) = match kind {
            MemoryKind::Semantic => (fts::SEMANTIC, "bm25(brain_semantic_fts, 5.0, 1.0, 3.0, 0.5)", "m.title, m.content, m.keywords"),
            MemoryKind::Episodic => (fts::EPISODIC, "bm25(brain_episodic_fts)", "NULL, m.content, NULL"),
        };
        let sql = format!(
            "WITH hits AS (SELECT rowid AS id, -{rank} AS rank FROM {index} WHERE {index} MATCH ? ORDER BY rank DESC LIMIT {INDEX_HITS_MAX})
             SELECT m.id, {text} FROM hits CROSS JOIN {} m ON m.id = hits.id WHERE {} ORDER BY hits.rank DESC LIMIT {ROWS_MAX}",
            kind.table(),
            filter.sql()
        );
        fts::search(db, || {
            let mut rows = IndexMap::new();
            for query in needles.iter().filter_map(Needle::index_query) {
                let found: Vec<(i64, Option<String>, String, Option<String>)> = db.rows(&sql, filter.params_after([Value::Text(query)], []))?;
                for (id, title, content, keywords) in found {
                    if rows.len() < ROWS_MAX {
                        let content = compression::decompress(content);
                        rows.entry(MemoryRef { kind, id })
                            .or_insert_with(|| [title, Some(content), keywords].into_iter().flatten().collect::<Vec<_>>().join("\n"));
                    }
                }
            }
            Ok(rows)
        })
    }

    /// Gives the memories that name one of the files their share of its lines.
    fn of_files(&self, db: &Db, folder: &str, files: &[(String, usize)], scores: &mut IndexMap<MemoryRef, f64>) -> Result<()> {
        let mut names: IndexSet<String> = IndexSet::new();
        for (file, _) in files {
            names.insert(file.clone());
            names.extend(Some(base_name(file).to_owned()).filter(|name| js::len(name) >= 3));
        }
        let entities = file_entities(db, &names)?;
        let mut seen_names = IndexSet::new();
        names.extend(entities);
        names.retain(|name| js::len(name) >= 3 && seen_names.insert(name.to_lowercase()));

        let mut mapped: HashMap<MemoryRef, usize> = HashMap::new();
        for (file, lines) in files {
            let mut names: Vec<&str> = names.iter().map(String::as_str).filter(|name| is_same_path(name, file, folder)).collect();
            if names.is_empty() {
                names.push(file);
            }
            for memory in self.naming(db, &names)? {
                if mapped.insert(memory, *lines).is_none() {
                    *scores.entry(memory).or_default() += FILE_WEIGHT * (*lines).min(LINES_PER_MEMORY) as f64;
                }
            }
        }
        Ok(())
    }

    /// The newest memories that say one of the names.
    fn naming(&self, db: &Db, names: &[&str]) -> Result<IndexSet<MemoryRef>> {
        let mut found = IndexSet::new();
        for name in names {
            let pattern = like(name);
            for kind in self.kinds() {
                let Some(mut filter) = self.filter(*kind, "m") else { continue };
                match kind {
                    MemoryKind::Semantic => filter.and_values(
                        r"(m.title LIKE ? ESCAPE '\' OR m.content LIKE ? ESCAPE '\' OR m.keywords LIKE ? ESCAPE '\')",
                        [pattern.clone(), pattern.clone(), pattern.clone()],
                    ),
                    MemoryKind::Episodic => filter.and_with(r"m.content LIKE ? ESCAPE '\'", pattern.clone()),
                };
                let sql = format!("SELECT m.id FROM {} m WHERE {} ORDER BY m.created_at DESC LIMIT ?", kind.table(), filter.sql());
                let ids: Vec<i64> = db.values(&sql, filter.params([MEMORIES_PER_FILE]))?;
                found.extend(ids.into_iter().map(|id| MemoryRef { kind: *kind, id }));
            }
        }
        Ok(found)
    }
}

/// The files of the graph that are among `names`.
fn file_entities(db: &Db, names: &IndexSet<String>) -> Result<Vec<String>> {
    let mut found = Vec::new();
    for name in names.iter().take(FILES_MAX) {
        let near: Vec<String> =
            db.values(r"SELECT name FROM brain_entities WHERE entity_type = 'file' AND REPLACE(name, '\', '/') LIKE ? ESCAPE '\' LIMIT 20", [like(name)])?;
        found.extend(near.into_iter().map(|entity| js::trim(&entity).to_owned()).filter(|entity| !entity.is_empty() && is_same_path(entity, name, "")));
    }
    Ok(found)
}

/// The files with hits and their matching lines, most first.
fn files(workspace: &Workspace<'_>, needles: &[Needle], timed_out: &mut bool) -> Vec<(String, usize)> {
    let mut files: IndexMap<String, usize> = IndexMap::new();
    for needle in needles {
        let output = (workspace.search)(workspace.folder, needle);
        for (file, lines) in parse(&output) {
            let file = relative(file, workspace.folder);
            if !file.is_empty() {
                *files.entry(file).or_default() += lines;
            }
        }
        if output.contains("[search stopped: timed out after ") {
            *timed_out = true;
            break;
        }
    }
    let mut files: Vec<(String, usize)> = files.into_iter().collect();
    files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| js::locale_compare(&a.0, &b.0)));
    files.truncate(FILES_MAX);
    files
}

/// The files in the output of a search, with how many lines match (`parseRipgrepContentHits`).
fn parse(output: &str) -> Vec<(&str, usize)> {
    static FILE: LazyLock<Regex> = LazyLock::new(|| js::regex(r"[\\/]|\.\w{1,8}$"));
    if output == "No matches found" || output.starts_with("Error:") || output.starts_with("Search error:") {
        return Vec::new();
    }
    let mut files: Vec<(&str, usize)> = Vec::new();
    for line in output.split('\n').take_while(|line| !line.starts_with("truncated;") && !line.starts_with("[search stopped:")) {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        match line.as_bytes().get(digits) {
            Some(b':') if digits > 0 => {
                if let Some(file) = files.last_mut() {
                    file.1 += 1;
                }
            }
            Some(b'-') if digits > 0 => {}
            _ if line == "--" || ["…", "...", "Search error:", "Error:"].iter().any(|start| line.starts_with(start)) => {}
            _ if FILE.is_match(line) => files.push((line.strip_prefix("./").unwrap_or(line), 0)),
            _ => {}
        }
    }
    files.retain(|(_, lines)| *lines > 0);
    files
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// A path from `folder` on with `/` between its parts; one outside stays as it is.
fn relative(path: &str, folder: &str) -> String {
    let path = js::trim(path).replace('\\', "/");
    let path = path.strip_prefix("./").unwrap_or(&path);
    let folder = folder.replace('\\', "/");
    let inside = path.strip_prefix(folder.trim_end_matches('/')).and_then(|rest| rest.strip_prefix('/')).filter(|_| !folder.is_empty());
    inside.unwrap_or(path).to_owned()
}

/// Whether two paths can mean one file: they are equal, or one ends with the other.
fn is_same_path(name: &str, file: &str, folder: &str) -> bool {
    let (a, b) = (relative(name, folder), relative(file, folder));
    let ends_with = |long: &str, short: &str| long.strip_suffix(short).is_some_and(|start| start.is_empty() || start.ends_with('/'));
    !a.is_empty() && !b.is_empty() && (ends_with(&a, &b) || ends_with(&b, &a))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patterns(question: &str) -> Vec<String> {
        needles(question).into_iter().map(|needle| needle.pattern).collect()
    }

    #[test]
    fn names_paths_quotes_and_long_words_are_needles() {
        let found = needles("fix AuthService in `src/auth.ts` plus knoxRgCorpusTokenAlpha");
        for pattern in ["AuthService", "src/auth.ts", "knoxrgcorpustokenalpha"] {
            assert!(found.iter().any(|needle| needle.pattern == pattern), "{pattern}");
        }
        let of = |pattern: &str| found.iter().find(|needle| needle.pattern == pattern).unwrap();
        assert_eq!((of("AuthService").kind, of("AuthService").whole_word), (NeedleKind::Identifier, true));
        assert!(!of("src/auth.ts").whole_word);
        assert_eq!(patterns("please continue the work now"), [""; 0]);
        assert_eq!(patterns("how should login and token refresh work for a user session"), [""; 0]);
        let ours = patterns("fix AuthService plus knoxRgCorpusTokenAlpha");
        assert!(ours.contains(&"AuthService".into()) && ours.contains(&"knoxRgCorpusTokenAlpha".into()));
        let files = workspace_needles("alpha knoxRgFileTokenAlpha src/auth.ts");
        assert!(files.iter().all(|needle| needle.pattern != "alpha") && files.iter().any(|needle| needle.pattern == "src/auth.ts"));
    }

    #[test]
    fn expressions_are_told_from_text() {
        assert!(looks_like_regex("/oauth.*token/i") && looks_like_regex("foo|bar") && !looks_like_regex("fn ui(&mut self,"));
        assert_eq!(unwrap_regex("/oauth.*token/i"), "oauth.*token");
        assert!(needles("foo|bar").iter().any(|needle| needle.kind == NeedleKind::Regex && needle.pattern == "foo|bar"));
    }

    #[test]
    fn the_index_is_asked_for_the_words_of_a_needle() {
        let query = |pattern: &str, kind| Needle { pattern: pattern.into(), kind, whole_word: false }.index_query();
        assert_eq!(query("AuthService", NeedleKind::Identifier).as_deref(), Some("AuthService*"));
        assert_eq!(query("src/auth.ts", NeedleKind::Identifier).as_deref(), Some("src* AND auth* AND ts*"));
        assert_eq!(query("oauth.*(token|OAuth)|id", NeedleKind::Regex).as_deref(), Some("oauth* OR token*"));
        assert_eq!(query("登录", NeedleKind::Exact), None);
        assert!(NeedleKind::Identifier.weight() > NeedleKind::Exact.weight() && NeedleKind::Exact.weight() > NeedleKind::Regex.weight());
    }

    #[test]
    fn a_needle_matches_as_rg_does() {
        let is_match =
            |pattern: &str, kind, whole_word, line: &str| Needle { pattern: pattern.into(), kind, whole_word }.expression().is_some_and(|it| it.is_match(line));
        assert!(is_match("AuthService", NeedleKind::Identifier, true, "the authservice, then"));
        assert!(!is_match("AuthService", NeedleKind::Identifier, true, "OAuthServiceImpl"));
        assert!(is_match("a.b(", NeedleKind::Exact, false, "x a.b( y") && !is_match("a.b(", NeedleKind::Exact, false, "x axb( y"));
        assert!(is_match("-x", NeedleKind::Exact, true, "run -x now"), "a needle that starts with a sign has a word edge too");
        assert!(!is_match("(", NeedleKind::Regex, false, "("), "not an expression: no hits");
    }

    #[test]
    fn paths_are_compared_from_the_folder() {
        assert_eq!(relative("./src/auth.ts", "/proj"), "src/auth.ts");
        assert_eq!(relative("/proj/src/auth.ts", "/proj"), "src/auth.ts");
        assert_eq!(relative("/project/src/auth.ts", "/proj"), "/project/src/auth.ts");
        assert!(is_same_path("src/auth.ts", "src/auth.ts", "") && is_same_path("auth.ts", "src/auth.ts", ""));
        assert!(!is_same_path("src/auth.ts", "lib/auth.ts", "") && !is_same_path("oauth.ts", "auth.ts", ""));
    }

    #[test]
    fn output_of_rg_is_read() {
        let output = "src/auth.ts\n12:  knoxRgFileTokenAlpha\n18:  knoxRgFileTokenAlpha()\n\nlib/other.ts\n3: mention\n4- context\n";
        assert_eq!(parse(output), [("src/auth.ts", 2), ("lib/other.ts", 1)]);
        assert_eq!(parse(&format!("{output}truncated; more\nlib/third.ts\n1: x")), [("src/auth.ts", 2), ("lib/other.ts", 1)]);
        assert!(parse("No matches found").is_empty() && parse("").is_empty() && parse("Search error: no such file.rs").is_empty());
    }
}
