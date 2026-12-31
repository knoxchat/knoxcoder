// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Writing the knowledge graph: finding the entities of a text by rule, and adding things and edges so that all names of
//! one thing stay one thing (MEM-26, NEW-05). Reading it for a question belongs to retrieval.

use crate::entity_names::{alias_group, known_names, normalize, preferred};
use crate::store::{Db, graph};
use crate::types::{AddEdgeInput, AddEntityInput, GraphEntity, MemoryRef};
use anyhow::Result;
use indexmap::IndexSet;
use knox_util::js;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// Words before a `(` that call nothing.
const NO_CALL: [&str; 28] = [
    "if",
    "for",
    "while",
    "switch",
    "catch",
    "return",
    "throw",
    "new",
    "typeof",
    "instanceof",
    "delete",
    "void",
    "import",
    "export",
    "from",
    "require",
    "function",
    "await",
    "async",
    "super",
    "this",
    "else",
    "elif",
    "def",
    "print",
    "assert",
    "match",
    "sizeof",
];

/// Lines that define a function or a class in the common languages.
static DEFINITIONS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    [
        (r"^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?function\*?\s+([A-Za-z_$][\w$]*)", "function"),
        (r"^\s*(?:async\s+)?def\s+([A-Za-z_][\w]*)\s*\(", "function"),
        (r"^\s*(?:pub(?:\([a-z]+\))?\s+)?(?:async\s+)?(?:const\s+)?(?:unsafe\s+)?fn\s+([A-Za-z_][\w]*)", "function"),
        (r"^\s*func\s+(?:\([^)]*\)\s*)?([A-Za-z_][\w]*)\s*\(", "function"),
        (
            r"^\s*(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*(?::[^=]+)?=\s*(?:async\s*)?(?:function\b|\([^)]*\)\s*(?::[^=]+)?=>|[A-Za-z_$][\w$]*\s*=>)",
            "function",
        ),
        (r"^\s*(?:export\s+)?(?:default\s+)?(?:abstract\s+)?class\s+([A-Za-z_$][\w$]*)", "class"),
        (r"^\s*(?:export\s+)?(?:interface|enum)\s+([A-Za-z_$][\w$]*)", "class"),
        (r"^\s*(?:export\s+)?type\s+([A-Za-z_$][\w$]*)\s*(?:<[^>]*>)?\s*=", "class"),
        (r"^\s*(?:pub(?:\([a-z]+\))?\s+)?(?:struct|enum|trait|union)\s+([A-Za-z_][\w]*)", "class"),
        (r"^\s*impl(?:<[^>]*>)?\s+(?:[A-Za-z_][\w:<>, ]*\s+for\s+)?([A-Za-z_][\w]*)", "class"),
        (r"^\s*type\s+([A-Za-z_][\w]*)\s+(?:struct|interface)\b", "class"),
    ]
    .into_iter()
    .map(|(pattern, kind)| (js::regex(pattern), kind))
    .collect()
});

/// The names that `text` defines, with `function` or `class`, one per line.
pub fn definitions(text: &str) -> Vec<(&str, &'static str)> {
    let mut found = IndexSet::new();
    for line in text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).filter(|line| js::len(line) <= 400) {
        let definition = DEFINITIONS.iter().find_map(|(pattern, kind)| Some((pattern.captures(line)?.get(1)?.as_str(), *kind)));
        found.extend(definition.filter(|(name, _)| name.len() >= 2 && !NO_CALL.contains(name)));
    }
    found.into_iter().collect()
}

/// Names of tools and terms, each with its type, in the order they are looked for.
static TERMS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    let lists = [
        (r"TypeScript|JavaScript|Python|Rust|Java|Go|Ruby|PHP|C\+\+|C#|Swift|Kotlin|Scala|Haskell|Elixir|Clojure", "technology"),
        (r"React|Vue|Angular|Svelte|Next\.js|Nuxt|Express|FastAPI|Django|Flask|Spring|Rails|Laravel|ASP\.NET", "technology"),
        (r"Node\.js|Deno|Bun|Docker|Kubernetes|PostgreSQL|MySQL|MongoDB|Redis|SQLite|Elasticsearch", "technology"),
        ("AWS|Azure|GCP|Vercel|Netlify|Cloudflare|Supabase|Firebase|Heroku", "technology"),
        ("Git|GitHub|GitLab|Bitbucket|npm|yarn|pnpm|pip|cargo|gradle|maven", "technology"),
        ("VS Code|Vim|Neovim|IntelliJ|WebStorm|Xcode|Android Studio", "technology"),
        (r"REST|GraphQL|gRPC|WebSocket|Socket\.IO|HTTP|HTTPS|TCP|UDP", "technology"),
        ("JWT|OAuth|SAML|OpenID|API|SDK|CLI|GUI|TUI|IDE", "concept"),
    ];
    let plain = known_names().filter(|name| name.bytes().all(|byte| byte.is_ascii_alphanumeric())).map(|name| (name, "technology"));
    // Without `-u` the Kelvin sign would be a `k`, which it is not in JavaScript.
    lists.into_iter().chain(plain).map(|(names, kind)| (js::regex(&format!(r"\b(?i-u:{names})\b")), kind)).collect()
});

/// The entities that a text names (`extractEntitiesFromText`): known tools, paths, names in PascalCase, what code defines,
/// calls and environment variables. Each once per type.
pub fn extract(text: &str) -> Vec<AddEntityInput> {
    static PATH: LazyLock<Regex> = LazyLock::new(|| js::regex(r#"(?m)(?:^|\s|["'`(])([./~]?(?:[\w-]+/)+[\w.-]+\.\w{1,10})(?:\s|["'`)]|$)"#));
    static PASCAL: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\b([A-Z][a-z]+(?:[A-Z][a-z]+)+)\b"));
    static CALL: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(`?)\b([A-Za-z_$][A-Za-z0-9_$]*)\s*\("));
    static COMPOUND: LazyLock<Regex> = LazyLock::new(|| js::regex("[a-z0-9][A-Z]|_[A-Za-z0-9]"));
    static CONSTANT: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\b([A-Z][A-Z0-9_]{2,})\b"));

    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut found = Vec::new();
    let mut add = |name: &str, entity_type: &str, description: &str, confidence: f64| {
        if seen.insert((entity_type.to_owned(), normalize(name))) {
            found.push(AddEntityInput {
                name: name.into(),
                entity_type: entity_type.into(),
                description: Some(description.into()),
                confidence: Some(confidence),
                ..AddEntityInput::default()
            });
        }
    };
    for (pattern, entity_type) in TERMS.iter() {
        pattern.find_iter(text).for_each(|name| add(name.as_str(), entity_type, "Mentioned in text", 0.85));
    }
    PATH.captures_iter(text).for_each(|path| add(&path[1], "file", "File path mentioned in text", 0.75));
    PASCAL.find_iter(text).for_each(|name| add(name.as_str(), "class", "PascalCase identifier", 0.6));
    // A name in a definition is one even when it is a plain word (`fn retry`).
    definitions(text).into_iter().for_each(|(name, kind)| add(name, kind, "Defined in code", 0.8));
    for call in CALL.captures_iter(text) {
        // In prose a word before a parenthesis is no function, unless it is written like one.
        let name = &call[2];
        if name.len() >= 3 && !NO_CALL.contains(&name) && (!call[1].is_empty() || COMPOUND.is_match(name)) {
            add(name, "function", "Function call in text", 0.55);
        }
    }
    for name in CONSTANT.find_iter(text).map(|name| name.as_str()).filter(|name| name.contains('_') && name.len() >= 4) {
        add(name, "variable", "Environment variable or constant", 0.5);
    }
    found
}

/// Adds an entity or counts one more mention of it; its canonical id (`KnowledgeGraph.addEntity`). Names of one group (TS,
/// TypeScript) become rows of the same thing, and the preferred name leads them.
pub fn add(db: &Db, new: &AddEntityInput) -> Result<i64> {
    db.atomic(|| {
        let name = js::trim(&new.name);
        let own_key = normalize(name);
        let row = |name: &str, canonical_id| AddEntityInput { name: name.into(), canonical_id, ..new.clone() };
        if let Some(known) = graph::find(db, &[&own_key], &new.entity_type)?.into_iter().next() {
            let id = graph::canonical_id(db, known.id)?;
            graph::touch(db, id, true)?;
            let described = graph::get(db, id)?.map_or(known.description, |entity| entity.description);
            if let Some(description) = new.description.as_deref().filter(|text| js::len(text) > js::len(&described)) {
                graph::update(db, id, &graph::EntityUpdate { description: Some(description), ..graph::EntityUpdate::default() })?;
            }
            return Ok(id);
        }
        let Some(group) = alias_group(name) else { return graph::add_entity(db, &row(name, None)) };
        let others = graph::find(db, &group.iter().map(|alias| normalize(alias)).filter(|alias| *alias != own_key).collect::<Vec<_>>(), &new.entity_type)?;
        let is_preferred = own_key == normalize(preferred(name));
        let Some(other) = others.first() else {
            let id = graph::add_entity(db, &row(preferred(name), None))?;
            if !is_preferred {
                graph::add_entity(db, &row(name, Some(id)))?;
            }
            return Ok(id);
        };
        let mut id = graph::canonical_id(db, other.id)?;
        if is_preferred && graph::get(db, id)?.is_some_and(|leading| normalize(&leading.name) != own_key) {
            let promoted = graph::add_entity(db, &row(name, None))?;
            for member in std::iter::once(id).chain(others.iter().map(|other| other.id)) {
                graph::set_canonical(db, member, Some(promoted))?;
            }
            id = promoted;
        } else {
            graph::add_entity(db, &row(name, Some(id)))?;
        }
        graph::touch(db, id, true)?;
        Ok(id)
    })
}

/// Adds an edge between two things, or strengthens the one they have; its id (`KnowledgeGraph.addEdge`). A thing has no
/// edge to itself: `None`. (2.x returned the id of the entity then, which its caller took for an edge.)
pub fn connect(db: &Db, new: &AddEdgeInput) -> Result<Option<i64>> {
    let (source, target) = (graph::canonical_id(db, new.source_entity_id)?, graph::canonical_id(db, new.target_entity_id)?);
    if let Some(edge) = graph::find_edge(db, source, target, &new.relationship)? {
        if source != target {
            graph::set_edge_weight(db, edge.id, (edge.weight + 0.1).min(1.0))?;
        }
        return Ok(Some(edge.id));
    }
    if source == target {
        return Ok(None);
    }
    graph::add_edge(db, &AddEdgeInput { source_entity_id: source, target_entity_id: target, ..new.clone() }).map(Some)
}

#[derive(Clone, Debug, Default)]
pub struct Extracted {
    pub added: usize,
    pub updated: usize,
    pub entities: Vec<GraphEntity>,
}

/// Writes the entities of a text, with an edge between those that stand near each other (`extractAndStore`). `evidence` is
/// the memory with the text: when it is forgotten, so are the edges that nothing else shows.
pub fn extract_and_store(db: &Db, text: &str, evidence: Option<MemoryRef>) -> Result<Extracted> {
    db.atomic(|| {
        let mut done = Extracted::default();
        for entity in extract(text) {
            let known = !graph::find(db, &[&entity.name], &entity.entity_type)?.is_empty();
            let id = add(db, &entity)?;
            done.entities.extend(graph::get(db, id)?);
            *(if known { &mut done.updated } else { &mut done.added }) += 1;
        }
        for (at, entity) in done.entities.iter().enumerate() {
            for near in done.entities.iter().skip(at + 1).take(4) {
                let edge = AddEdgeInput {
                    source_entity_id: entity.id,
                    target_entity_id: near.id,
                    relationship: "co_mentioned".into(),
                    weight: Some(0.3),
                    ..AddEdgeInput::default()
                };
                if let (Some(edge), Some(memory)) = (connect(db, &edge)?, evidence) {
                    graph::add_evidence(db, edge, memory.kind, memory.id)?;
                }
            }
        }
        Ok(done)
    })
}

/// The keywords of a memory with the names and types of the entities it names (IMP-21, `mergeEntityKeywords`).
pub fn merge_keywords(keywords: &str, title: &str, content: &str, entities: &[GraphEntity]) -> String {
    let mut merged: IndexSet<String> = keywords.split(',').map(js::trim).filter(|word| !word.is_empty()).map(str::to_owned).collect();
    let text = format!("{title} {content}").to_lowercase();
    for entity in entities {
        let name = entity.name.to_lowercase();
        if js::len(&entity.name) >= 2 && text.contains(&name) {
            merged.insert(name.split(js::is_space).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("_"));
            merged.insert(entity.entity_type.clone());
        }
    }
    merged.into_iter().collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::erasure::{self, Erase};
    use crate::testing::{TestBrain, session, turn};
    use crate::types::MemoryKind;

    /// NEW-05.
    #[test]
    fn names_that_code_defines() {
        let code = [
            "export async function fetchWithRetry(url: string) {",
            "def retry(times):",
            "pub fn backoff(attempt: u32) -> u64 {",
            "func (s *Server) Serve(ctx context.Context) error {",
            "export const toCents = (amount: number) => Math.round(amount * 100);",
            "class Ledger extends Base {",
            "export interface RetryPolicy {",
            "pub struct Limiter {",
            "impl Display for Limiter {",
            "type Store struct {",
            "  const local = compute();",
            "if (ready) {",
        ];
        assert_eq!(
            definitions(&code.join("\n")),
            [
                ("fetchWithRetry", "function"),
                ("retry", "function"),
                ("backoff", "function"),
                ("Serve", "function"),
                ("toCents", "function"),
                ("Ledger", "class"),
                ("RetryPolicy", "class"),
                ("Limiter", "class"),
                ("Store", "class"),
            ]
        );
    }

    #[test]
    fn prose_defines_no_function() {
        let functions =
            |text: &str| -> Vec<String> { extract(text).into_iter().filter(|found| found.entity_type == "function").map(|found| found.name).collect() };
        assert!(functions("The results (see below) differ, and the note (again) says so. We then call (roughly) the API.").is_empty());
        assert_eq!(
            functions("Call fetchWithRetry(url) and then parse_config(path); `retry()` is the entry point."),
            ["fetchWithRetry", "parse_config", "retry"]
        );
        assert_eq!(functions("fn retry(n: u32) -> u32 {\n    n + 1\n}"), ["retry"]);
    }

    #[test]
    fn an_edge_goes_with_the_last_memory_that_showed_it() {
        let brain = TestBrain::new();
        let db = brain.db();
        session(&db, "ce");
        let texts = ["QuailRouter forwards to HeronStore on every write.", "HeronStore is behind QuailRouter in staging as well."];
        let turns = texts.map(|text| turn(&db, "ce", "user", text));
        for (text, id) in texts.iter().zip(turns) {
            extract_and_store(&db, text, Some(MemoryRef::episodic(id))).unwrap();
        }
        let edges = || -> Vec<i64> { db.values("SELECT id FROM brain_graph_edges", []).unwrap() };
        assert_eq!(edges().len(), 1);
        assert_eq!(db.values::<i64>("SELECT mem_id FROM brain_edge_evidence ORDER BY mem_id", []).unwrap(), turns);
        erasure::erase(&db, MemoryKind::Episodic, &turns[..1], &Erase::new("user forget", "test")).unwrap();
        assert_eq!(edges().len(), 1);
        erasure::erase(&db, MemoryKind::Episodic, &turns[1..], &Erase::new("user forget", "test")).unwrap();
        assert!(edges().is_empty());
    }

    #[test]
    fn a_thing_has_no_edge_to_itself_and_a_second_edge_is_a_stronger_one() {
        let brain = TestBrain::new();
        let db = brain.db();
        let entity = |name: &str| add(&db, &AddEntityInput { name: name.into(), entity_type: "technology".into(), ..AddEntityInput::default() }).unwrap();
        let (short, other) = (entity("TS"), entity("Postgres"));
        assert_eq!(short, entity("TypeScript"), "one thing");
        let edge = |source, target| {
            connect(&db, &AddEdgeInput { source_entity_id: source, target_entity_id: target, relationship: "uses".into(), ..AddEdgeInput::default() }).unwrap()
        };
        assert_eq!(edge(short, short), None);
        let first = edge(short, other);
        assert!(first.is_some());
        assert_eq!(edge(other, short), first);
        assert_eq!(db.value::<f64>("SELECT weight FROM brain_graph_edges", []).unwrap(), Some(0.6));
    }

    #[test]
    fn the_keywords_name_the_entities() {
        let entity = |name: &str, entity_type: &str| {
            serde_json::from_value::<GraphEntity>(
                serde_json::json!({ "id": 1, "name": name, "entity_type": entity_type, "confidence": 1.0, "mention_count": 1 }),
            )
            .unwrap()
        };
        let entities = [entity("VS Code", "technology"), entity("Redis", "technology"), entity("x", "file")];
        assert_eq!(merge_keywords("editor, , theme", "Setup", "We use VS Code here, x", &entities), "editor, theme, vs_code, technology");
    }
}
