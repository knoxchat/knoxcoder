// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the user and the memory tools add to the graph, the tags and the collections by hand: each with an entry in the audit
//! log, which what extraction writes has not.

use crate::graph;
use crate::store::{Db, audit, organization};
use crate::types::{AddEdgeInput, AddEntityInput, TaggedType};
use anyhow::Result;
use serde_json::json;

pub fn add_entity(db: &Db, new: &AddEntityInput) -> Result<i64> {
    let id = graph::add(db, new)?;
    audit::event(db, "entity:added", &json!({ "id": id, "name": new.name, "entity_type": new.entity_type }));
    Ok(id)
}

/// `None` when both ends are one thing.
pub fn add_edge(db: &Db, new: &AddEdgeInput) -> Result<Option<i64>> {
    let id = graph::connect(db, new)?;
    if let Some(id) = id {
        let details = json!({
            "id": id, "source_entity_id": new.source_entity_id, "target_entity_id": new.target_entity_id, "relationship": new.relationship,
        });
        audit::event(db, "edge:added", &details);
    }
    Ok(id)
}

pub fn tag(db: &Db, kind: TaggedType, memory_id: i64, tag: &str) -> Result<i64> {
    let id = organization::add_tag(db, kind, memory_id, tag)?;
    audit::event(db, "tag:added", &json!({ "id": id, "memory_type": kind, "memory_id": memory_id, "tag": tag }));
    Ok(id)
}

/// Whether it had the tag.
pub fn untag(db: &Db, kind: TaggedType, memory_id: i64, tag: &str) -> Result<bool> {
    let removed = organization::remove_tag(db, kind, memory_id, tag)?;
    if removed {
        audit::event(db, "tag:removed", &json!({ "memory_type": kind, "memory_id": memory_id, "tag": tag }));
    }
    Ok(removed)
}

pub fn create_collection(db: &Db, name: &str, description: &str) -> Result<i64> {
    let id = organization::create_collection(db, name, description)?;
    audit::event(db, "collection:created", &json!({ "id": id, "name": name }));
    Ok(id)
}

pub fn add_to_collection(db: &Db, collection_id: i64, kind: TaggedType, memory_id: i64) -> Result<i64> {
    let id = organization::add_to_collection(db, collection_id, kind, memory_id)?;
    audit::event(db, "collection:item_added", &json!({ "id": id, "collection_id": collection_id, "memory_type": kind, "memory_id": memory_id }));
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TestBrain, audited, fact};

    #[test]
    fn every_edit_is_in_the_audit_log() {
        let test = TestBrain::new();
        let db = test.db();
        let entity =
            |name: &str| add_entity(&db, &AddEntityInput { name: name.into(), entity_type: "technology".into(), ..AddEntityInput::default() }).unwrap();
        let (redis, kafka) = (entity("Redis"), entity("Kafka"));
        let edge = |to| {
            add_edge(&db, &AddEdgeInput { source_entity_id: redis, target_entity_id: to, relationship: "uses".into(), ..AddEdgeInput::default() }).unwrap()
        };
        assert!(edge(kafka).is_some() && edge(redis).is_none());
        let id = fact(&db, "Port", "The server listens on 5173.");
        tag(&db, TaggedType::Semantic, id, "net").unwrap();
        assert!(untag(&db, TaggedType::Semantic, id, "net").unwrap() && !untag(&db, TaggedType::Semantic, id, "net").unwrap());
        let collection = create_collection(&db, "Net", "").unwrap();
        add_to_collection(&db, collection, TaggedType::Semantic, id).unwrap();

        assert_eq!(audited(&db, "entity:added")[1], json!({ "id": kafka, "name": "Kafka", "entity_type": "technology" }));
        assert_eq!(audited(&db, "edge:added"), [json!({ "id": 1, "source_entity_id": redis, "target_entity_id": kafka, "relationship": "uses" })]);
        assert_eq!(audited(&db, "tag:added"), [json!({ "id": 1, "memory_type": "semantic", "memory_id": id, "tag": "net" })]);
        assert_eq!(audited(&db, "tag:removed"), [json!({ "memory_type": "semantic", "memory_id": id, "tag": "net" })]);
        assert_eq!(audited(&db, "collection:created"), [json!({ "id": collection, "name": "Net" })]);
        assert_eq!(audited(&db, "collection:item_added"), [json!({ "id": 1, "collection_id": collection, "memory_type": "semantic", "memory_id": id })]);
    }
}
