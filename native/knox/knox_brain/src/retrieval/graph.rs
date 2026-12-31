// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reading the knowledge graph (MEM-25, MEM-26): finding entities, walking from one of them, and the graph channel of the
//! fusion, which scores a memory by the best rank among the entities it names.

use super::ppr::{self, Neighbours, Ranks};
use crate::entity_names::{aliases, is_asked_for, is_common_noun, leads_to_memories, mentions};
use crate::project::ProjectScope;
use crate::store::filters::{AsOf, Bitemporal};
use crate::store::{Db, LOG, filters, fts, graph};
use crate::text::words::content_words;
use crate::types::{GraphCapStatus, GraphEntity, GraphExploreResult, MemoryKind};
use anyhow::{Context as _, Result};
use indexmap::IndexMap;
use knox_util::js;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

/// Whether a question has a word that can lead into the graph (`hasGraphExpandableTokens`).
pub fn can_expand(query: &str) -> bool {
    !crate::entity_names::name_like_tokens(query).is_empty()
        || !crate::entity_names::known_alias_tokens(query).is_empty()
        || content_words(query).iter().any(|word| js::len(word) >= 3)
}

/// Entities by name or description (`KnowledgeGraph.searchEntities`). A common noun is found only when the query names it
/// (REL-11). What is found counts as used.
pub fn search_entities(db: &Db, query: &str, entity_type: Option<&str>, limit: usize) -> Result<Vec<GraphEntity>> {
    let mut found = graph::search(db, query, entity_type, limit)?;
    if !js::trim(query).is_empty() {
        found.retain(|entity| !is_common_noun(&entity.name) || is_asked_for(query, &entity.name));
    }
    note_use(db, found.iter().map(|entity| entity.id));
    Ok(found)
}

/// A question must be answered also while another window holds the database.
fn note_use(db: &Db, ids: impl Iterator<Item = i64>) {
    if let Err(error) = graph::touch_all(db, &ids.collect::<Vec<_>>()) {
        LOG.debug(&format!("cannot note the use of entities: {error:#}"));
    }
}

/// The graph between canonical entities, read as the walk needs it.
struct View<'a> {
    db: &'a Db,
    canonical: HashMap<i64, i64>,
    neighbours: HashMap<i64, Neighbours>,
}

impl<'a> View<'a> {
    fn new(db: &'a Db) -> Self {
        Self { db, canonical: HashMap::new(), neighbours: HashMap::new() }
    }

    fn canonical(&mut self, id: i64) -> Result<i64> {
        if let Some(canonical) = self.canonical.get(&id) {
            return Ok(*canonical);
        }
        let canonical = graph::canonical_id(self.db, id)?;
        self.canonical.insert(id, canonical);
        Ok(canonical)
    }

    fn neighbours(&mut self, id: i64) -> Result<Neighbours> {
        let id = self.canonical(id)?;
        if let Some(known) = self.neighbours.get(&id) {
            return Ok(known.clone());
        }
        let own: HashSet<i64> = graph::cluster_ids(self.db, id)?.into_iter().collect();
        let mut neighbours = IndexMap::new();
        for edge in graph::edges_of(self.db, id)? {
            let other = if own.contains(&edge.source_entity_id) { edge.target_entity_id } else { edge.source_entity_id };
            let other = self.canonical(other)?;
            if !own.contains(&other) && edge.weight > 0.0 {
                *neighbours.entry(other).or_default() += edge.weight;
            }
        }
        let neighbours = Rc::new(neighbours);
        self.neighbours.insert(id, neighbours.clone());
        Ok(neighbours)
    }
}

/// The ranks of the entities around `starts` (`personalizedPageRank`).
pub fn ranks_from(db: &Db, starts: &[i64]) -> Result<Ranks> {
    let (alpha, epsilon) = db.config().ppr();
    let mut view = View::new(db);
    ppr::push(starts, alpha, epsilon, &mut |id| view.neighbours(id))
}

/// What is around an entity: up to `limit` things within `depth` hops, best rank first, and the edges among them. Without
/// `depth` the setting `graph_max_depth` applies; 0 is no bound.
pub fn explore(db: &Db, entity_id: i64, depth: Option<usize>, limit: Option<usize>) -> Result<GraphExploreResult> {
    let asked = graph::get(db, entity_id)?.with_context(|| format!("Entity #{entity_id} not found"))?;
    let center = graph::get(db, graph::canonical_id(db, asked.id)?)?.unwrap_or(asked);
    let max_depth = depth.unwrap_or(db.config().graph_max_depth as usize);
    let limit = limit.unwrap_or(50);

    let ranks = ranks_from(db, &[center.id])?;
    let depth_of = |id: i64| ranks.depths.get(&id).copied().unwrap_or(0);
    let near = |id: &i64| *id != center.id && (max_depth == 0 || depth_of(*id) <= max_depth);
    let chosen: Vec<i64> = ranks.top(limit * 2, 0.0).into_iter().map(|(id, _)| id).filter(near).take(limit.saturating_sub(1).max(1)).collect();
    let mut found: HashMap<i64, GraphEntity> = graph::by_ids(db, &chosen)?.into_iter().map(|entity| (entity.id, entity)).collect();
    let entities: Vec<GraphEntity> = std::iter::once(center.clone()).chain(chosen.iter().filter_map(|id| found.remove(id))).collect();

    let ids: Vec<i64> = entities.iter().map(|entity| entity.id).collect();
    note_use(db, ids.iter().copied());
    let entity_depths: BTreeMap<i64, usize> = ids.iter().map(|id| (*id, depth_of(*id))).collect();
    Ok(GraphExploreResult {
        edges: graph::edges_among(db, &ids)?,
        depth_reached: entity_depths.values().copied().max().unwrap_or(0),
        activation_scores: ids.iter().map(|id| (*id, ranks.score(*id))).collect(),
        entity_depths,
        center,
        entities,
    })
}

/// The graph channel: what each memory gets, and how many entities were looked at (`searchMemoriesByPpr`).
#[derive(Clone, Debug, Default)]
pub struct GraphHits {
    pub scores: IndexMap<i64, f64>,
    pub visited: usize,
}

/// Scores the facts that name an entity near those of `query`: S(m, q) = max π(e) over the entities e in m. The scope is
/// applied when the memories are read, before anything is ranked (MEM-64).
pub fn memories(db: &Db, query: &str, scope: &ProjectScope, as_of: &AsOf) -> Result<GraphHits> {
    let config = db.config();
    let mut starts = Vec::new();
    for entity in search_entities(db, query, None, config.graph_entity_search_limit as usize)? {
        let names = names_of(db, &entity)?;
        let canonical = graph::canonical_id(db, entity.id)?;
        if names.iter().any(|name| leads_to_memories(query, name)) && !starts.contains(&canonical) {
            starts.push(canonical);
        }
    }
    if starts.is_empty() {
        return Ok(GraphHits::default());
    }
    let ranks = ranks_from(db, &starts)?;
    let joined = config.graph_neighbor_limit.max(10.0) as usize;
    let ranked = ranks.top((joined * 3).max(20), config.ppr().1);
    let found: HashMap<i64, GraphEntity> =
        graph::by_ids(db, &ranked.iter().map(|(id, _)| *id).collect::<Vec<_>>())?.into_iter().map(|entity| (entity.id, entity)).collect();

    let per_entity = config.graph_neighbor_memory_limit as usize;
    let reader = Mentions::new(scope, as_of, (per_entity * 3).max(15));
    let mut hits = GraphHits { visited: ranks.depths.len(), ..GraphHits::default() };
    for (id, score) in ranked {
        let Some(entity) = found.get(&id) else { continue };
        let names = names_of(db, entity)?;
        if !names.iter().any(|name| leads_to_memories(query, name)) {
            continue;
        }
        let named = reader.read(db, &names)?.into_iter().filter(|(_, text)| names.iter().any(|name| mentions(text, name)));
        for (memory, _) in named.take(per_entity.max(1)) {
            let best = hits.scores.entry(memory).or_insert(score);
            *best = best.max(score);
        }
    }
    Ok(hits)
}

/// Every name that the graph has for an entity.
fn names_of(db: &Db, entity: &GraphEntity) -> Result<Vec<String>> {
    let mut names: Vec<String> = Vec::new();
    for member in graph::cluster(db, entity.id)? {
        if !names.contains(&member.name) {
            names.push(member.name);
        }
    }
    if names.is_empty() {
        names.push(entity.name.clone());
        names.extend(aliases(&entity.name).map(str::to_owned));
    }
    Ok(names)
}

/// Reads the facts that have a name in the lexical index (`loadMemoriesMentioning`).
struct Mentions {
    sql: String,
    scope: crate::store::Filter,
    limit: i64,
}

impl Mentions {
    fn new(scope: &ProjectScope, as_of: &AsOf, limit: usize) -> Self {
        let mut filter = filters::in_scope(MemoryKind::Semantic, "s", &Bitemporal { as_of: as_of.clone(), known_at: None });
        filter.and(filters::not_expired("s"));
        scope.limit_semantic(&mut filter, "s");
        let table = fts::SEMANTIC;
        let sql = format!(
            "WITH hits AS (
               SELECT rowid AS id, bm25({table}, 5.0, 1.0, 3.0, 0.5) AS rank FROM {table} WHERE {table} MATCH ? ORDER BY rank LIMIT ?
             )
             SELECT s.id, s.title || ' ' || s.content || ' ' || COALESCE(s.keywords, '')
             FROM hits CROSS JOIN brain_semantic s ON s.id = hits.id WHERE {} ORDER BY hits.rank LIMIT ?",
            filter.sql()
        );
        Self { sql, scope: filter, limit: limit as i64 }
    }

    /// The facts with their text, each once.
    fn read(&self, db: &Db, names: &[String]) -> Result<IndexMap<i64, String>> {
        let mut found = IndexMap::new();
        for name in names {
            let phrase = js::trim(&name.to_lowercase().replace('"', "")).to_owned();
            if phrase.is_empty() {
                continue;
            }
            let rows: Vec<(i64, String)> =
                fts::search(db, || db.rows(&self.sql, self.scope.params_after([format!("\"{phrase}\"").into(), (self.limit * 10).into()], [self.limit])))?;
            found.extend(rows);
        }
        Ok(found)
    }
}

/// The size of the graph (IMP-11, MEM-08): things, whatever their names. It has no cap and is not addressable memory.
pub fn cap_status(db: &Db) -> Result<GraphCapStatus> {
    let config = db.config();
    let stats = graph::stats(db)?;
    let (ppr_alpha, ppr_epsilon) = config.ppr();
    Ok(GraphCapStatus {
        entity_count: stats.entities,
        channel_size: stats.entities,
        max_depth: config.graph_max_depth,
        depth_decay_gamma: config.graph_depth_decay_gamma,
        ppr_alpha,
        ppr_epsilon,
        edges: stats.edges,
        entity_types: stats.entity_types,
        ..GraphCapStatus::default()
    })
}

// ── What the memory tool answers ──────────────────────────────────────────

pub fn format_entities(entities: &[GraphEntity], header: &str) -> String {
    if entities.is_empty() {
        return format!("{header}\nNo entities found.");
    }
    let mut lines = vec![header.to_owned()];
    for entity in entities {
        lines.push(format!(
            "  [#{}] [{}] {} (confidence: {}, mentions: {})",
            entity.id,
            entity.entity_type,
            entity.name,
            js::to_fixed(entity.confidence, 2),
            entity.mention_count
        ));
        if !entity.description.is_empty() {
            lines.push(format!("    {}", js::truncate(&entity.description, 200)));
        }
    }
    lines.join("\n")
}

pub fn format_explored(result: &GraphExploreResult) -> String {
    let mut lines = vec![
        format!("Graph Exploration from: {} [{}]", result.center.name, result.center.entity_type),
        format!("Depth reached: {}", result.depth_reached),
        format!("Entities found: {}", result.entities.len()),
        format!("Edges found: {}", result.edges.len()),
        String::new(),
        "Entities:".into(),
    ];
    for entity in &result.entities {
        lines.push(format!(
            "  {} [#{}] [{}] {} (depth: {}{})",
            if entity.id == result.center.id { "★" } else { "•" },
            entity.id,
            entity.entity_type,
            entity.name,
            result.entity_depths.get(&entity.id).unwrap_or(&0),
            result.activation_scores.get(&entity.id).map_or_else(String::new, |score| format!(", activation: {}", js::to_fixed(*score, 3)))
        ));
    }
    if !result.edges.is_empty() {
        let name = |id: i64| result.entities.iter().find(|entity| entity.id == id).map_or_else(|| format!("#{id}"), |entity| entity.name.clone());
        lines.extend([String::new(), "Relationships:".into()]);
        for edge in &result.edges {
            lines.push(format!(
                "  {} —[{}]→ {} (weight: {})",
                name(edge.source_entity_id),
                edge.relationship,
                name(edge.target_entity_id),
                js::to_fixed(edge.weight, 2)
            ));
        }
    }
    lines.join("\n")
}

/// `formatGraphStats` with the size of the channel.
pub fn format_stats(status: &GraphCapStatus) -> String {
    let types: Vec<String> = status.entity_types.iter().map(|(entity_type, count)| format!("{entity_type}={count}")).collect();
    [
        "Knowledge Graph Statistics:".to_owned(),
        format!("  Total Entities: {}", status.entity_count),
        format!("  Total Edges: {}", status.edges),
        format!("  Entity Types: {}", if types.is_empty() { "none".into() } else { types.join(", ") }),
        format!("  Channel size: {} entities (not C_addr)", status.channel_size),
        format!("  Hub-damped PPR: α={}, ε={}", js::number_to_string(status.ppr_alpha), js::number_to_string(status.ppr_epsilon)),
        "  No entity cap — disk budget is max_bytes".into(),
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestBrain;
    use crate::types::{AddEdgeInput, AddEntityInput};

    fn entity(db: &Db, name: &str) -> i64 {
        let new = AddEntityInput { name: name.into(), entity_type: "concept".into(), confidence: Some(1.0), ..AddEntityInput::default() };
        crate::graph::add(db, &new).unwrap()
    }

    fn edge(db: &Db, source_entity_id: i64, target_entity_id: i64) {
        let new = AddEdgeInput { source_entity_id, target_entity_id, relationship: "related_to".into(), weight: Some(1.0), ..AddEdgeInput::default() };
        crate::graph::connect(db, &new).unwrap().unwrap();
    }

    /// REL-11.
    #[test]
    fn a_question_without_a_name_expands_nothing() {
        for (query, expands) in [("continue", false), ("ok now do it", false), ("fix the login button", true), ("wire AuthService", true), ("TS", true)] {
            assert_eq!(can_expand(query), expands, "{query}");
        }
    }

    /// IMP-11, MEM-25: the rank of PageRank, and not a factor per hop.
    #[test]
    fn what_is_further_away_has_a_lower_rank() {
        let test = TestBrain::new();
        let db = test.db();
        db.save_config("graph_max_depth", "3").unwrap();
        db.save_config("ppr_alpha", "0.15").unwrap();
        let [root, middle, leaf] = ["DepthRoot", "DepthMid", "DepthLeaf"].map(|name| entity(&db, name));
        edge(&db, root, middle);
        edge(&db, middle, leaf);
        let around = explore(&db, root, Some(3), Some(10)).unwrap();
        assert_eq!([root, middle, leaf].map(|id| around.entity_depths[&id]), [0, 1, 2]);
        let [at_root, at_middle, at_leaf] = [root, middle, leaf].map(|id| around.activation_scores[&id]);
        assert!(at_root > at_leaf && at_middle > at_leaf && at_leaf > 0.0);
        assert!((at_middle - 0.7).abs() > 0.005, "{at_middle}");
        assert!((0.9..=1.01).contains(&(at_root + at_middle + at_leaf)));
        assert!(explore(&db, 99_999, None, None).is_err());
    }

    /// An edge whose ends are both found is listed once.
    #[test]
    fn an_edge_is_listed_once() {
        let test = TestBrain::new();
        let db = test.db();
        let [react, redux, vite, jest] = ["ReactLib", "ReduxLib", "ViteTool", "JestTool"].map(|name| entity(&db, name));
        edge(&db, react, redux);
        edge(&db, react, vite);
        edge(&db, redux, jest);
        let around = explore(&db, react, Some(3), None).unwrap();
        let ids: HashSet<i64> = around.edges.iter().map(|edge| edge.id).collect();
        assert_eq!((ids.len(), around.edges.len(), around.entities.len()), (3, 3, 4));
        assert!(format_explored(&around).contains("ReduxLib") && format_entities(&around.entities, "Found").contains("JestTool"));
    }
}
