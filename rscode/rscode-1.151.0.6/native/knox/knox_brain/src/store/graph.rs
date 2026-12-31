// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The entities and edges of the knowledge graph (MEM-26). Names of the same thing are rows with one `canonical_id`, and both
//! rows and edges are valid for a time.

use super::filters::valid_now;
use super::{Db, Filter, FromRow, like, list};
use crate::entity_names;
use crate::types::{AddEdgeInput, AddEntityInput, GraphEdge, GraphEntity, MemoryKind};
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::{clock, js};
use rusqlite::types::Value as Sql;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

// ── Entities ──────────────────────────────────────────────────────────────

pub fn add_entity(db: &Db, new: &AddEntityInput) -> Result<i64> {
    db.insert(
        "INSERT INTO brain_entities (name, entity_type, description, properties, confidence, canonical_id, valid_from, valid_to)
         VALUES (?, ?, ?, ?, ?, ?, COALESCE(?, datetime('now')), ?)",
        rusqlite::params![
            new.name,
            new.entity_type,
            new.description.as_deref().unwrap_or_default(),
            js::stringify(new.properties.as_ref().unwrap_or(&Map::new()))?,
            new.confidence.unwrap_or(0.8),
            new.canonical_id,
            new.valid_from,
            new.valid_to
        ],
    )
}

pub fn count(db: &Db) -> Result<i64> {
    db.count("SELECT COUNT(*) FROM brain_entities", [])
}

pub fn get(db: &Db, id: i64) -> Result<Option<GraphEntity>> {
    db.row("SELECT * FROM brain_entities WHERE id = ?", [id])
}

pub fn by_ids(db: &Db, ids: &[i64]) -> Result<Vec<GraphEntity>> {
    db.rows("SELECT * FROM brain_entities WHERE id IN (SELECT value FROM json_each(?))", [list(ids)])
}

/// The entities of a type with one of these names, whatever their case.
pub fn find<S: AsRef<str>>(db: &Db, names: &[S], entity_type: &str) -> Result<Vec<GraphEntity>> {
    let names: BTreeSet<String> = names.iter().map(|name| js::trim(name.as_ref()).to_lowercase()).filter(|name| !name.is_empty()).collect();
    db.rows("SELECT * FROM brain_entities WHERE entity_type = ? AND LOWER(name) IN (SELECT value FROM json_each(?))", (entity_type, list(names)))
}

/// The entity that `id` is another name of; `id` itself when it is none.
pub fn canonical_id(db: &Db, id: i64) -> Result<i64> {
    let mut seen = HashSet::new();
    let mut current = id;
    while seen.insert(current) {
        match db.value::<i64>("SELECT canonical_id FROM brain_entities WHERE id = ?", [current])? {
            Some(next) if next > 0 => current = next,
            _ => break,
        }
    }
    Ok(current)
}

/// The rows of all names of an entity.
pub fn cluster(db: &Db, id: i64) -> Result<Vec<GraphEntity>> {
    db.rows("SELECT * FROM brain_entities WHERE id = ?1 OR canonical_id = ?1", [canonical_id(db, id)?])
}

/// Their ids; `id` alone when the entity is gone.
pub fn cluster_ids(db: &Db, id: i64) -> Result<Vec<i64>> {
    let ids: Vec<i64> = db.values("SELECT id FROM brain_entities WHERE id = ?1 OR canonical_id = ?1", [canonical_id(db, id)?])?;
    Ok(if ids.is_empty() { vec![id] } else { ids })
}

/// Makes `id` another name of `canonical`, or a thing of its own.
pub fn set_canonical(db: &Db, id: i64, canonical: Option<i64>) -> Result<()> {
    let canonical = canonical.filter(|canonical| *canonical != id);
    db.run("UPDATE brain_entities SET canonical_id = ?, updated_at = datetime('now') WHERE id = ?", (canonical, id))?;
    Ok(())
}

/// Notes that an entity was used, and with `mentioned` that a memory names it once more.
pub fn touch(db: &Db, id: i64, mentioned: bool) -> Result<()> {
    db.run("UPDATE brain_entities SET mention_count = mention_count + ?, updated_at = datetime('now') WHERE id = ?", (mentioned, id))?;
    Ok(())
}

/// Notes that these entities were used, in one write.
pub fn touch_all(db: &Db, ids: &[i64]) -> Result<()> {
    if !ids.is_empty() {
        db.run("UPDATE brain_entities SET updated_at = datetime('now') WHERE id IN (SELECT value FROM json_each(?))", [list(ids)])?;
    }
    Ok(())
}

/// What to change of an entity; `None` leaves a field as it is.
#[derive(Clone, Debug, Default)]
pub struct EntityUpdate<'a> {
    pub description: Option<&'a str>,
    pub properties: Option<&'a Map<String, Value>>,
    pub confidence: Option<f64>,
    pub valid_from: Option<&'a str>,
    /// `Some(None)` opens the interval.
    pub valid_to: Option<Option<&'a str>>,
}

pub fn update(db: &Db, id: i64, update: &EntityUpdate<'_>) -> Result<()> {
    let properties = update.properties.map(js::stringify).transpose()?;
    db.run(
        "UPDATE brain_entities SET description = COALESCE(?, description), properties = COALESCE(?, properties), confidence = COALESCE(?, confidence),
           valid_from = COALESCE(?, valid_from), valid_to = CASE WHEN ? THEN ? ELSE valid_to END, updated_at = datetime('now')
         WHERE id = ?",
        (update.description, properties, update.confidence, update.valid_from, update.valid_to.is_some(), update.valid_to.flatten(), id),
    )?;
    Ok(())
}

/// The valid entities that a query names, most mentioned first, each thing once under its canonical name. A query without a
/// word that can be a name finds nothing; an empty one lists all.
pub fn search(db: &Db, query: &str, entity_type: Option<&str>, limit: usize) -> Result<Vec<GraphEntity>> {
    let query = js::trim(query);
    let terms = entity_names::search_terms(query);
    if !query.is_empty() && terms.is_empty() {
        return Ok(Vec::new());
    }
    let mut filter = Filter::new(valid_now(""));
    if let Some(entity_type) = entity_type.filter(|entity_type| !entity_type.is_empty()) {
        filter.and_with("entity_type = ?", entity_type.to_owned());
    }
    if !terms.is_empty() {
        let mut conditions = Vec::new();
        let mut values = Vec::new();
        for term in terms {
            if entity_names::needs_whole_match(&term) {
                conditions.push("LOWER(name) = ?");
                values.push(term.to_lowercase());
            } else {
                conditions.push(r"(LOWER(name) LIKE ? ESCAPE '\' OR LOWER(description) LIKE ? ESCAPE '\')");
                values.extend([like(&term.to_lowercase()), like(&term.to_lowercase())]);
            }
        }
        filter.and_values(format!("({})", conditions.join(" OR ")), values);
    }
    let sql = format!("SELECT * FROM brain_entities WHERE {} ORDER BY mention_count DESC, confidence DESC LIMIT ?", filter.sql());
    let rows: Vec<GraphEntity> = db.rows(&sql, filter.params([limit as i64 * 3]))?;
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for entity in rows {
        let canonical = entity.canonical_id.filter(|id| *id != entity.id && *id != 0);
        if found.len() == limit || !seen.insert(canonical.unwrap_or(entity.id)) {
            continue;
        }
        let canonical = canonical.map(|id| get(db, id)).transpose()?.flatten();
        let valid = |row: &GraphEntity| entity_names::is_valid_at(row.valid_from.as_deref(), row.valid_to.as_deref(), clock::now_ms());
        found.push(canonical.filter(valid).unwrap_or(entity));
    }
    Ok(found)
}

/// An entity with the number of its edges, as the Memory page lists it.
#[derive(Clone, Debug, Serialize)]
pub struct ListedEntity {
    #[serde(flatten)]
    pub entity: GraphEntity,
    pub edge_count: i64,
}

impl FromRow for ListedEntity {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self { entity: GraphEntity::from_row(row)?, edge_count: row.get("edge_count")? })
    }
}

#[derive(Clone, Debug, Default)]
pub struct EntityPage<'a> {
    /// A part of the name or the description; empty or `*` for all.
    pub query: &'a str,
    pub entity_type: Option<&'a str>,
    /// 50 when absent, at most 500.
    pub limit: Option<i64>,
    pub offset: i64,
}

/// One page of the entities and how many there are in all. Looking at them changes nothing.
pub fn page(db: &Db, page: &EntityPage<'_>) -> Result<(Vec<ListedEntity>, i64)> {
    let mut filter = Filter::default();
    if let Some(entity_type) = page.entity_type.filter(|entity_type| !entity_type.is_empty()) {
        filter.and_with("e.entity_type = ?", entity_type.to_owned());
    }
    let query = js::trim(page.query).to_lowercase();
    if !query.is_empty() && query != "*" {
        let pattern = Sql::Text(like(&query));
        filter.and_values(r"(LOWER(e.name) LIKE ? ESCAPE '\' OR LOWER(COALESCE(e.description, '')) LIKE ? ESCAPE '\')", [pattern.clone(), pattern]);
    }
    let total = db.count(&format!("SELECT COUNT(*) FROM brain_entities e WHERE {}", filter.sql()), filter.params([]))?;
    let sql = format!(
        "SELECT e.*, (SELECT COUNT(*) FROM brain_graph_edges g WHERE g.source_entity_id = e.id OR g.target_entity_id = e.id) AS edge_count
           FROM brain_entities e WHERE {} ORDER BY e.mention_count DESC, e.updated_at DESC, e.id DESC LIMIT ? OFFSET ?",
        filter.sql()
    );
    Ok((db.rows(&sql, filter.params([page.limit.unwrap_or(50).clamp(1, 500), page.offset.max(0)]))?, total))
}

// ── Edges ─────────────────────────────────────────────────────────────────

pub fn add_edge(db: &Db, new: &AddEdgeInput) -> Result<i64> {
    db.insert(
        "INSERT INTO brain_graph_edges (source_entity_id, target_entity_id, relationship, weight, properties, valid_from, valid_to)
         VALUES (?, ?, ?, ?, ?, COALESCE(?, datetime('now')), ?)",
        (
            new.source_entity_id,
            new.target_entity_id,
            &new.relationship,
            new.weight.unwrap_or(0.5),
            js::stringify(new.properties.as_ref().unwrap_or(&Map::new()))?,
            &new.valid_from,
            &new.valid_to,
        ),
    )
}

/// NEW-05: a memory that showed an edge.
pub fn add_evidence(db: &Db, edge_id: i64, kind: MemoryKind, memory_id: i64) -> Result<()> {
    db.run("INSERT OR IGNORE INTO brain_edge_evidence (edge_id, mem_type, mem_id) VALUES (?, ?, ?)", (edge_id, kind, memory_id))?;
    Ok(())
}

/// Forgets what these memories showed: their evidence, and every edge that has none left, which are returned. An edge that
/// never had evidence, from before it was kept, is left to the cleanup by name.
pub fn drop_evidence(db: &Db, kind: MemoryKind, memory_ids: &[i64]) -> Result<Vec<i64>> {
    let ids = list(memory_ids);
    db.atomic(|| {
        let edges: Vec<i64> =
            db.values("SELECT DISTINCT edge_id FROM brain_edge_evidence WHERE mem_type = ? AND mem_id IN (SELECT value FROM json_each(?))", (kind, &ids))?;
        db.run("DELETE FROM brain_edge_evidence WHERE mem_type = ? AND mem_id IN (SELECT value FROM json_each(?))", (kind, &ids))?;
        db.values(
            "DELETE FROM brain_graph_edges WHERE id IN (SELECT value FROM json_each(?)) AND id NOT IN (SELECT edge_id FROM brain_edge_evidence) RETURNING id",
            [list(edges)],
        )
    })
}

/// The valid edge between two things under any of their names, in either direction.
pub fn find_edge(db: &Db, source_id: i64, target_id: i64, relationship: &str) -> Result<Option<GraphEdge>> {
    let (source, target) = (list(cluster_ids(db, source_id)?), list(cluster_ids(db, target_id)?));
    let within = |column: &str, parameter: u8| format!("{column} IN (SELECT value FROM json_each(?{parameter}))");
    let sql = format!(
        "SELECT * FROM brain_graph_edges WHERE relationship = ?1 AND {} AND (({} AND {}) OR ({} AND {}))",
        valid_now(""),
        within("source_entity_id", 2),
        within("target_entity_id", 3),
        within("source_entity_id", 3),
        within("target_entity_id", 2)
    );
    db.row(&sql, (relationship, source, target))
}

pub fn set_edge_weight(db: &Db, id: i64, weight: f64) -> Result<()> {
    db.run("UPDATE brain_graph_edges SET weight = ? WHERE id = ?", (weight, id))?;
    Ok(())
}

/// The valid edges of a thing under any of its names, heaviest first.
pub fn edges_of(db: &Db, entity_id: i64) -> Result<Vec<GraphEdge>> {
    let sql = format!(
        "SELECT * FROM brain_graph_edges WHERE {} AND (source_entity_id IN (SELECT value FROM json_each(?1)) OR target_entity_id IN (SELECT value FROM json_each(?1)))
         ORDER BY weight DESC",
        valid_now("")
    );
    db.rows(&sql, [list(cluster_ids(db, entity_id)?)])
}

/// The valid edges among some things, whatever name an edge was filed under: between their canonical ids, each once.
pub fn edges_among(db: &Db, ids: &[i64]) -> Result<Vec<GraphEdge>> {
    let mut canonical_of: HashMap<i64, i64> = HashMap::new();
    let mut shown = HashSet::new();
    for id in ids {
        let canonical = canonical_id(db, *id)?;
        shown.insert(canonical);
        canonical_of.insert(*id, canonical);
        canonical_of.extend(cluster_ids(db, *id)?.into_iter().map(|member| (member, canonical)));
    }
    let sql = format!(
        "SELECT * FROM brain_graph_edges WHERE {} AND source_entity_id IN (SELECT value FROM json_each(?1)) AND target_entity_id IN (SELECT value FROM json_each(?1))",
        valid_now("")
    );
    let edges: Vec<GraphEdge> = db.rows(&sql, [list(canonical_of.keys())])?;
    let mut seen = HashSet::new();
    Ok(edges
        .into_iter()
        .filter_map(|edge| {
            let end = |id: i64| canonical_of.get(&id).copied().unwrap_or(id);
            let (source, target) = (end(edge.source_entity_id), end(edge.target_entity_id));
            let new = shown.contains(&source)
                && shown.contains(&target)
                && source != target
                && seen.insert((source.min(target), edge.relationship.clone(), source.max(target)));
            new.then_some(GraphEdge { source_entity_id: source, target_entity_id: target, ..edge })
        })
        .collect())
}

/// Valid things, valid edges, and things per type.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphStats {
    pub entities: i64,
    pub edges: i64,
    pub entity_types: IndexMap<String, i64>,
}

pub fn stats(db: &Db) -> Result<GraphStats> {
    let valid = valid_now("");
    let types: Vec<(String, i64)> =
        db.rows(&format!("SELECT entity_type, COUNT(DISTINCT COALESCE(canonical_id, id)) FROM brain_entities WHERE {valid} GROUP BY entity_type"), [])?;
    Ok(GraphStats {
        entities: db.count(&format!("SELECT COUNT(DISTINCT COALESCE(canonical_id, id)) FROM brain_entities WHERE {valid}"), [])?,
        edges: db.count(&format!("SELECT COUNT(*) FROM brain_graph_edges WHERE {valid}"), [])?,
        entity_types: types.into_iter().collect(),
    })
}
