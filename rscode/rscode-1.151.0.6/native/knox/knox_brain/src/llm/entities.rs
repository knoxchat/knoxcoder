// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Entities and their relationships, found by the model: people, organisations and terms that no rule knows.

use super::{Ask, reply, require_live};
use crate::graph::{self, Extracted};
use crate::store::{self, Db};
use crate::types::{AddEdgeInput, AddEntityInput, GraphEntity, MemoryRef};
use anyhow::Result;
use knox_util::js;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const TEXT_MAX: usize = 3000;
const NEEDS: usize = 500;
const MAX_TOKENS: u64 = 1500;

const TYPES: [&str; 13] =
    ["person", "organization", "technology", "concept", "project", "file", "function", "class", "variable", "location", "event", "product", "custom"];
const RELATIONSHIPS: [&str; 15] = [
    "uses",
    "depends_on",
    "created_by",
    "contains",
    "related_to",
    "extends",
    "implements",
    "calls",
    "imports",
    "configures",
    "deployed_on",
    "part_of",
    "authored_by",
    "manages",
    "tested_by",
];

fn prompt(text: &str) -> String {
    format!(
        r#"Extract all named entities and their relationships from the following text. Return a JSON object with two arrays:

{{
  "entities": [
    {{"name": "entity name", "type": "person|organization|technology|concept|project|file|function|class|variable|location|event|product", "description": "brief description", "confidence": 0.0-1.0}}
  ],
  "relationships": [
    {{"source": "entity name", "target": "entity name", "relationship": "uses|depends_on|created_by|contains|related_to|extends|implements|calls|imports|configures|deployed_on|part_of|authored_by|manages|tested_by", "weight": 0.0-1.0}}
  ]
}}

For entities, focus on:
1. People's names (even partial or first-name only)
2. Organizations and companies
3. Technologies, frameworks, libraries, languages
4. Domain-specific concepts and terms
5. Project names
6. Locations mentioned
7. Events or milestones

For relationships, identify HOW entities relate:
- "uses": entity A uses/employs entity B
- "depends_on": entity A depends on entity B
- "created_by": entity A was created/written by entity B
- "contains": entity A contains/includes entity B
- "extends": entity A extends/inherits entity B
- "implements": entity A implements entity B
- "calls": entity A calls/invokes entity B
- "imports": entity A imports entity B
- "part_of": entity A is part of entity B
- "related_to": general relationship

Only return the JSON, no other text.

Text:
{}"#,
        js::truncate(text, TEXT_MAX)
    )
}

#[derive(Clone, Debug, Default)]
pub struct ExtractedEntities {
    pub found: Extracted,
    pub llm_used: bool,
}

/// Writes the entities of a text to the graph (`llmExtractEntities`): those the model finds and those the rules find. Without
/// an answer only the rules work. `source` is the memory with the text; its edges are forgotten with it.
pub async fn extract_entities(ask: &Ask<'_>, text: &str, source: Option<MemoryRef>) -> Result<ExtractedEntities> {
    match ask.complete(&prompt(text), NEEDS, MAX_TOKENS).await.and_then(|answer| Ok(write(&*ask.brain.db()?, text, &answer, source)?)) {
        Ok(found) => Ok(ExtractedEntities { found, llm_used: true }),
        Err(reason) => {
            reason.note("entities are extracted by rule");
            let db = ask.brain.db()?;
            db.atomic(|| {
                if source.is_some_and(|source| require_live(&db, &[source]).is_err()) {
                    return Ok(ExtractedEntities::default());
                }
                Ok(ExtractedEntities { found: graph::extract_and_store(&db, text, source)?, llm_used: false })
            })
        }
    }
}

fn write(db: &Db, text: &str, answer: &str, source: Option<MemoryRef>) -> Result<Extracted> {
    let answer = reply::json(answer).unwrap_or_default();
    let named = answer.as_array().map_or_else(|| reply::list(&answer, "entities"), Vec::as_slice);
    let relationships = reply::list(&answer, "relationships");

    let key = |entity: &AddEntityInput| (entity.entity_type.clone(), entity.name.to_lowercase());
    let mut entities: Vec<AddEntityInput> = named.iter().filter_map(entity).collect();
    let mut seen: HashSet<(String, String)> = entities.iter().map(key).collect();
    // The rules know paths and names in code that a model may leave out.
    entities.extend(graph::extract(text).into_iter().filter(|entity| seen.insert(key(entity))));

    db.atomic(|| {
        if let Some(source) = source {
            require_live(db, &[source])?;
        }
        let mut done = Extracted::default();
        for entity in &entities {
            let known = !store::graph::find(db, &[&entity.name], &entity.entity_type)?.is_empty();
            let id = graph::add(db, entity)?;
            done.entities.extend(store::graph::get(db, id)?);
            *(if known { &mut done.updated } else { &mut done.added }) += 1;
        }
        let connect = |source_entity_id: i64, target_entity_id: i64, relationship: &str, weight: f64| -> Result<()> {
            let edge = AddEdgeInput { source_entity_id, target_entity_id, relationship: relationship.into(), weight: Some(weight), ..AddEdgeInput::default() };
            if let (Some(edge), Some(source)) = (graph::connect(db, &edge)?, source) {
                store::graph::add_evidence(db, edge, source.kind, source.id)?;
            }
            Ok(())
        };
        let ids: HashMap<String, i64> = done.entities.iter().map(|entity| (entity.name.to_lowercase(), entity.id)).collect();
        let mut related: HashSet<(String, String)> = HashSet::new();
        for relationship in relationships {
            let end = |key: &str| reply::text(relationship, key).map(str::to_lowercase);
            let (Some(from), Some(to)) = (end("source"), end("target")) else { continue };
            if let (Some(from), Some(to), Some(kind)) = (ids.get(&from), ids.get(&to), reply::text(relationship, "relationship"))
                && from != to
            {
                let kind = if RELATIONSHIPS.contains(&kind) { kind } else { "related_to" };
                connect(*from, *to, kind, reply::share(relationship, "weight").unwrap_or(0.6))?;
            }
            related.insert((from, to));
        }
        // What stands together without a relationship is at least mentioned together.
        for (at, entity) in done.entities.iter().enumerate() {
            for near in done.entities.iter().skip(at + 1).take(4) {
                let name = |entity: &GraphEntity| entity.name.to_lowercase();
                if !related.contains(&(name(entity), name(near))) && !related.contains(&(name(near), name(entity))) {
                    connect(entity.id, near.id, "co_mentioned", 0.3)?;
                }
            }
        }
        Ok(done)
    })
}

fn entity(item: &Value) -> Option<AddEntityInput> {
    let (name, kind) = (reply::text(item, "name")?, reply::text(item, "type")?);
    Some(AddEntityInput {
        name: name.into(),
        entity_type: if TYPES.contains(&kind) { kind } else { "custom" }.into(),
        description: Some(item.get("description").and_then(Value::as_str).unwrap_or("Extracted by LLM").into()),
        confidence: Some(reply::share(item, "confidence").unwrap_or(0.8)),
        ..AddEntityInput::default()
    })
}
