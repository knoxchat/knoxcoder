// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the answers do not show on their own: the tree as it grows, the beam, the graph (`retrieval/parts.json.gz`, by 2.x).

use super::answers::{Group, assert_equal, differences};
use crate::graph as writing;
use crate::project::ProjectScope;
use crate::retrieval::graph;
use crate::retrieval::tree::{self, BeamSearch};
use crate::store::filters::AsOf;
use crate::store::{Blob, Db};
use crate::summary_tree;
use crate::types::{MemoryKind, MemoryRef};
use knox_util::{crypto, js};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn hash(bytes: impl AsRef<[u8]>) -> String {
    crypto::sha256_hex(bytes.as_ref())[..16].to_owned()
}

/// The terms of a node in the order of their code units.
fn sorted(terms: &str) -> String {
    let mut terms: Value = serde_json::from_str(terms).unwrap();
    if let Some(counts) = terms.as_object() {
        let mut counts: Vec<(&String, &Value)> = counts.iter().collect();
        counts.sort_by(|a, b| js::compare(a.0, b.0));
        terms = json!(counts);
    }
    js::stringify(&terms).unwrap()
}

fn memory(value: &Value) -> MemoryRef {
    let (kind, id) = value.as_str().unwrap().split_once(':').unwrap();
    MemoryRef { kind: MemoryKind::parse_or_default(kind), id: id.parse().unwrap() }
}

/// Every row of the tree, texts and sketches as hashes.
fn rows(db: &Db) -> Value {
    type Node = (i64, Option<i64>, String, Option<String>, Option<String>, String, i64);
    let nodes: Vec<Node> = db.rows("SELECT id, parent_id, kind, leaf_type, leaf_id, text, token_count FROM brain_summary_tree ORDER BY id", []).unwrap();
    let sketches: Vec<(Blob, Option<String>)> = db.rows("SELECT sketch_bloom, sketch_terms FROM brain_summary_tree ORDER BY id", []).unwrap();
    let shown = |((id, parent, kind, leaf_type, leaf_id, text, tokens), (bloom, terms)): (Node, (Blob, Option<String>))| {
        json!([id, parent, kind, leaf_type, leaf_id, hash(text), tokens, bloom.0.map(hash), terms.map(|terms| hash(sorted(&terms)))])
    };
    nodes.into_iter().zip(sketches).map(shown).collect()
}

/// The depth of a session's tree and the most children of a node.
pub(super) fn shape(db: &Db, session_id: &str) -> (i64, i64) {
    let Some((root, _)) = summary_tree::root_of(db, session_id).unwrap() else { return (0, 0) };
    let sql = "WITH RECURSIVE below(id, depth) AS (
                 SELECT ?, 0 UNION ALL SELECT c.id, below.depth + 1 FROM brain_summary_tree c JOIN below ON c.parent_id = below.id
               )
               SELECT MAX(depth), (SELECT MAX(n) FROM (SELECT COUNT(*) AS n FROM below JOIN brain_summary_tree t ON t.id = below.id GROUP BY t.parent_id)) FROM below";
    db.row(sql, [root]).unwrap().unwrap()
}

#[test]
fn the_tree_grows_and_is_searched_the_same() {
    let group = Group::parts();
    let expected = &group.answers;
    let db = group.brain.db();
    db.run("DELETE FROM brain_summary_tree", []).unwrap();
    db.run("DELETE FROM sqlite_sequence WHERE name = 'brain_summary_tree'", []).unwrap();
    let mut all = Vec::new();
    let mut check = |name: String, actual: Value, expected: &Value| {
        let mut wrong = Vec::new();
        differences(&actual, expected, "", &mut wrong);
        all.push((name, wrong));
    };
    for session in expected["sessions"].as_array().unwrap() {
        let id = session.as_str().unwrap();
        let linked = summary_tree::ingest_session(&db, id).unwrap();
        let (depth, children) = shape(&db, id);
        check(format!("tree of {id}"), json!([linked, depth, children]), &expected["linked"][id]);
    }
    check("rows".into(), rows(&db), &expected["rows"]);

    let relevant: Vec<MemoryRef> = expected["relevant"].as_array().unwrap().iter().map(memory).collect();
    let settings = db.config();
    for asked in expected["beams"].as_array().unwrap() {
        let scope = &asked["scope"];
        for (key, asked, default) in
            [("tree_beam_B", &scope["beam"], settings.tree_beam_b), ("tree_branching_b", &scope["branching"], settings.tree_branching_b)]
        {
            db.save_config(key, &asked.as_f64().unwrap_or(default).to_string()).unwrap();
        }
        let sessions = scope["projectSessionIds"].as_array().map(|sessions| sessions.iter().map(|id| id.as_str().unwrap().to_owned()).collect());
        let project = ProjectScope { sessions, project_id: None };
        let search = BeamSearch {
            facts_only: scope["includeEpisodic"] == false,
            limit: scope["limit"].as_u64().unwrap_or(50) as usize,
            relevant: if scope["relevantLeaves"].is_null() { &[] } else { &relevant },
            ..BeamSearch::new(asked["query"].as_str().unwrap(), &project, scope["sessionId"].as_str())
        };
        let found = tree::search(&db, &search).unwrap();
        let miss = found.miss.clone().unwrap_or_default();
        let actual = json!({
            "query": asked["query"], "scope": scope, "ready": found.ready, "leaves": found.leaves, "visited": found.visited,
            "hits": found.hits.iter().map(|(memory, score)| json!([memory.kind, memory.id, score])).collect::<Vec<_>>(),
            "epsilon": miss.rate(), "note": (!found.ready).then_some(tree::FLAT),
            "opportunities": miss.opportunities, "misses": miss.misses, "levels": miss.levels,
        });
        check(format!("{} in {scope}", asked["query"]), actual, asked);
    }
    for (key, value) in [("tree_beam_B", settings.tree_beam_b), ("tree_branching_b", settings.tree_branching_b)] {
        db.save_config(key, &value.to_string()).unwrap();
    }

    for asked in expected["overflow"].as_array().unwrap() {
        let node = tree::overflow_node(&db, asked["session"].as_str().unwrap(), asked["share"].as_u64().unwrap()).unwrap();
        let shown = node.map(|node| json!([node.node_id, node.text, node.dropped_turn_ids]));
        let node = &asked["node"];
        let expected = if node.is_null() { Value::Null } else { json!([node["nodeId"], node["text"], node["droppedTurnIds"]]) };
        check(format!("overflow of {} at {}", asked["session"], asked["share"]), json!(shown), &expected);
    }

    let scores = |scores: &indexmap::IndexMap<i64, f64>| json!(scores.iter().collect::<Vec<_>>());
    for asked in expected["graph"].as_array().unwrap() {
        let query = asked["query"].as_str().unwrap();
        let found = graph::search_entities(&db, query, None, 10).unwrap();
        let hits = graph::memories(&db, query, &ProjectScope::default(), &AsOf::Now).unwrap();
        let project = ProjectScope { sessions: Some(vec!["app-old-1".into(), "app-now".into()]), project_id: None };
        let past = graph::memories(&db, query, &project, &AsOf::At("2026-10-01 00:00:00".into())).unwrap();
        let explored = found.first().map(|center| graph::explore(&db, center.id, None, Some(12)).unwrap());
        let near = found.first().map(|center| graph::explore(&db, center.id, Some(1), Some(30)).unwrap());
        let activation: Option<BTreeMap<String, f64>> =
            explored.as_ref().map(|explored| explored.activation_scores.iter().map(|(id, score)| (id.to_string(), *score)).collect());
        let actual = json!({
            "query": query, "entities": found.iter().map(|entity| entity.id).collect::<Vec<_>>(), "list": graph::format_entities(&found, &format!("Entities for {query}")),
            "scores": scores(&hits.scores), "visited": hits.visited, "past": scores(&past.scores), "explored": explored.as_ref().map(graph::format_explored),
            "activation": activation, "near": near.map(|near| near.entities.iter().map(|entity| entity.id).collect::<Vec<_>>()),
        });
        check(format!("graph of {query}"), actual, asked);
    }
    check("stats".into(), json!(graph::format_stats(&graph::cap_status(&db).unwrap())), &expected["stats"]);

    for asked in expected["extracted"].as_array().unwrap() {
        let text = asked["text"].as_str().unwrap();
        check(format!("entities of {text}"), json!(writing::extract(text)), &asked["entities"]);
        check(format!("definitions of {text}"), json!(writing::definitions(text)), &asked["definitions"]);
    }
    assert_equal("parts", &all);
}
