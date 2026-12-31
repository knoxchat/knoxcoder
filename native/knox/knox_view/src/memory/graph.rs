// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Graph tab: entities, their types, the surroundings of one, and where a drawing puts them.

use std::collections::HashMap;
use std::f64::consts::TAU;

use indexmap::IndexMap;
use knox_types::protocol::brain::{GraphExploration, MemoryEdge, MemoryEntity};
use knox_util::js;

use super::format::entity_color;

/// The part of the drawing's smaller side that the circle's radius takes.
const RADIUS: f64 = 0.36;
/// How far from a node's middle a click still hits it.
const HIT_RADIUS: f64 = 14.;

/// The entities that have every word of `query`.
pub fn filtered<'a>(entities: &'a [MemoryEntity], query: &str) -> Vec<&'a MemoryEntity> {
    let query = query.to_lowercase();
    let words: Vec<_> = query.split(js::is_space).filter(|word| !word.is_empty()).collect();
    let has_all = |entity: &&MemoryEntity| {
        let text = [&entity.name, &entity.entity_type, entity.description.as_deref().unwrap_or_default()].join(" ").to_lowercase();
        words.iter().all(|word| text.contains(word))
    };
    entities.iter().filter(has_all).collect()
}

/// A type with how many entities have it, the most common first. One that the counts lack has none.
pub fn types(counts: Option<&IndexMap<String, u64>>, entities: &[MemoryEntity]) -> Vec<(String, u64)> {
    let mut types = counts.cloned().unwrap_or_default();
    for entity in entities {
        types.entry(entity.entity_type.clone()).or_insert(0);
    }
    let mut types: Vec<_> = types.into_iter().filter(|(kind, _)| !kind.is_empty()).collect();
    types.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| js::locale_compare(&a.0, &b.0)));
    types
}

/// The letter in an entity's circle.
pub fn initial(entity: &MemoryEntity) -> String {
    entity.entity_type.chars().next().map_or_else(|| "?".into(), |letter| letter.to_uppercase().collect())
}

/// The surroundings of an entity, for its panel.
#[derive(Clone, Debug, PartialEq)]
pub struct Exploration {
    pub center: Option<i64>,
    pub center_name: String,
    pub center_description: Option<String>,
    pub depth: Option<u32>,
    pub relations: Vec<Relation>,
    /// The entities besides the center.
    pub connected: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Relation {
    /// Hops from the center.
    pub depth: Option<u32>,
    pub from: Chip,
    pub relationship: String,
    pub to: Chip,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub id: i64,
    pub name: String,
    pub color: u32,
    /// It is explored already, so that a click does nothing.
    pub is_center: bool,
    pub hint: String,
}

impl Exploration {
    pub fn new(found: &GraphExploration) -> Self {
        let center = found.center.as_ref();
        let entities = entities(found);
        let chip = |id: i64| {
            let entity = entities[&id];
            let hint = entity.description.as_ref().filter(|text| !text.is_empty()).unwrap_or(&entity.entity_type);
            let is_center = center.is_some_and(|center| center.id == id);
            Chip { id, name: entity.name.clone(), color: entity_color(&entity.entity_type), is_center, hint: hint.clone() }
        };
        let relation = |edge: &MemoryEdge| Relation {
            depth: depth(found, edge),
            from: chip(edge.source_entity_id),
            relationship: edge.relationship.clone(),
            to: chip(edge.target_entity_id),
        };
        Self {
            center: center.map(|center| center.id),
            center_name: center.map(|center| center.name.clone()).unwrap_or_default(),
            center_description: center.and_then(|center| center.description.clone()).filter(|text| !text.is_empty()),
            depth: found.depth_reached,
            relations: edges(found).into_iter().map(relation).collect(),
            connected: entities.len().saturating_sub(1),
        }
    }
}

/// The entities by id, the center first.
fn entities(found: &GraphExploration) -> IndexMap<i64, &MemoryEntity> {
    let mut entities = IndexMap::new();
    let center = found.center.as_ref().filter(|center| !found.entities.iter().any(|entity| entity.id == center.id));
    for entity in center.into_iter().chain(&found.entities) {
        entities.entry(entity.id).or_insert(entity);
    }
    entities
}

/// The farther end counts. Unset when the distance of one is not known.
fn depth(found: &GraphExploration, edge: &MemoryEdge) -> Option<u32> {
    let of = |id| found.entity_depths.get(&id).copied();
    of(edge.source_entity_id).zip(of(edge.target_entity_id)).map(|(from, to)| from.max(to))
}

/// The edges with both ends, the nearest and heaviest first.
fn edges(found: &GraphExploration) -> Vec<&MemoryEdge> {
    let known = entities(found);
    let mut edges: Vec<_> =
        found.edges.iter().filter(|edge| known.contains_key(&edge.source_entity_id) && known.contains_key(&edge.target_entity_id)).collect();
    let weight = |edge: &MemoryEdge| edge.weight.unwrap_or(1.);
    edges.sort_by(|a, b| {
        let of = |edge| depth(found, edge).unwrap_or(u32::MAX);
        of(a).cmp(&of(b)).then_with(|| weight(b).total_cmp(&weight(a)))
    });
    edges
}

/// The graph as a drawing: the entities on a circle, and lines between them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub nodes: Vec<Node>,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: i64,
    pub name: String,
    pub color: u32,
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub from: (f64, f64),
    pub to: (f64, f64),
}

/// Places `entities` clockwise from the top. An edge whose ends are not both there has no line.
pub fn layout(entities: &[MemoryEntity], edges: &[MemoryEdge], width: f64, height: f64) -> Layout {
    let radius = width.min(height) * RADIUS;
    let node = |(index, entity): (usize, &MemoryEntity)| {
        let angle = TAU * index as f64 / entities.len() as f64 - TAU / 4.;
        let (x, y) = (width / 2. + angle.cos() * radius, height / 2. + angle.sin() * radius);
        Node { id: entity.id, name: entity.name.clone(), color: entity_color(&entity.entity_type), x, y }
    };
    let nodes: Vec<_> = entities.iter().enumerate().map(node).collect();
    let places: HashMap<_, _> = nodes.iter().map(|node| (node.id, (node.x, node.y))).collect();
    let line = |edge: &MemoryEdge| Some(Line { from: *places.get(&edge.source_entity_id)?, to: *places.get(&edge.target_entity_id)? });
    let lines = edges.iter().filter_map(line).collect();
    Layout { nodes, lines }
}

impl Layout {
    /// The node nearest to a click.
    pub fn hit(&self, x: f64, y: f64) -> Option<i64> {
        let distance = |node: &Node| (node.x - x).hypot(node.y - y);
        let near = self.nodes.iter().filter(|node| distance(node) <= HIT_RADIUS);
        near.min_by(|a, b| distance(a).total_cmp(&distance(b))).map(|node| node.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(id: i64, kind: &str) -> MemoryEntity {
        MemoryEntity { id, name: format!("E{id}"), entity_type: kind.into(), ..Default::default() }
    }

    fn edge(id: i64, from: i64, to: i64, weight: f64) -> MemoryEdge {
        MemoryEdge { id, source_entity_id: from, target_entity_id: to, relationship: "uses".into(), weight: Some(weight) }
    }

    #[test]
    fn entities_have_every_word() {
        let mut redis = entity(1, "database");
        redis.description = Some("Cache for sessions".into());
        let entities = [redis, entity(2, "file")];
        let ids = |query: &str| filtered(&entities, query).iter().map(|entity| entity.id).collect::<Vec<_>>();
        assert_eq!(ids("  Sessions database"), [1]);
        assert_eq!(ids("sessions file"), Vec::<i64>::new());
        assert_eq!(ids(" "), [1, 2]);
    }

    #[test]
    fn the_common_types_come_first() {
        let counts = IndexMap::from([("file".to_string(), 1), ("concept".into(), 2), ("api".into(), 1)]);
        let types = types(Some(&counts), &[entity(1, "tool"), entity(2, "file"), entity(3, "")]);
        assert_eq!(types, [("concept".to_string(), 2), ("api".into(), 1), ("file".into(), 1), ("tool".into(), 0)]);
        assert_eq!((initial(&entity(1, "tool")), initial(&entity(1, ""))), ("T".into(), "?".into()));
    }

    #[test]
    fn near_and_heavy_relations_come_first() {
        let found = GraphExploration {
            center: Some(entity(1, "concept")),
            entities: vec![entity(2, "file"), entity(3, "file"), entity(4, "file")],
            edges: vec![edge(10, 2, 3, 1.), edge(11, 1, 2, 0.5), edge(12, 1, 3, 0.9), edge(13, 2, 9, 1.), edge(14, 1, 4, 5.)],
            depth_reached: Some(2),
            entity_depths: IndexMap::from([(1, 0), (2, 1), (3, 1)]),
            ..Default::default()
        };
        let shown = Exploration::new(&found);
        let ends: Vec<_> = shown.relations.iter().map(|it| (it.from.id, it.to.id, it.depth)).collect();
        assert_eq!(ends, [(2, 3, Some(1)), (1, 3, Some(1)), (1, 2, Some(1)), (1, 4, None)]);
        assert_eq!((shown.center, shown.center_name.as_str(), shown.connected), (Some(1), "E1", 3));
        assert!(shown.relations[1].from.is_center && !shown.relations[1].to.is_center);
        assert_eq!(shown.relations[0].from.hint, "file");
    }

    #[test]
    fn a_circle_that_can_be_clicked() {
        let entities: Vec<_> = (1..=4).map(|id| entity(id, "file")).collect();
        let layout = layout(&entities, &[edge(1, 1, 3, 1.), edge(2, 1, 9, 1.)], 200., 100.);
        let places: Vec<_> = layout.nodes.iter().map(|node| (js::to_fixed(node.x, 3), js::to_fixed(node.y, 3))).collect();
        let expected = [("100.000", "14.000"), ("136.000", "50.000"), ("100.000", "86.000"), ("64.000", "50.000")];
        assert_eq!(places, expected.map(|(x, y)| (x.to_string(), y.to_string())));
        assert_eq!((layout.lines.len(), layout.lines[0].to), (1, (layout.nodes[2].x, layout.nodes[2].y)));
        assert_eq!((layout.hit(137., 59.), layout.hit(100., 50.)), (Some(2), None));
        assert_eq!(super::layout(&[], &[], 10., 10.), Layout::default());
    }
}
