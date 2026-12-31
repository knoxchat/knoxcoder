// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The lanes of the checkpoint graph (`lanes.ts`), laid out like Git Graph does it.

use std::collections::HashMap;

/// As many colours as the palette has.
pub const COLORS: usize = 8;

/// A line from a row to the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub lane: usize,
    pub to_lane: usize,
    pub color: usize,
    /// It leads to another parent than the first.
    pub is_merge: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaneRow {
    pub lane: usize,
    pub color: usize,
    /// The edges that start here.
    pub edges: Vec<Edge>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lanes {
    pub rows: Vec<LaneRow>,
    /// The number of lanes.
    pub width: usize,
}

/// Where a line goes: a row below, or a parent that is not in the graph.
type Parent = Option<usize>;

#[derive(Default)]
struct Vertex {
    parents: Vec<Parent>,
    next_parent: usize,
    branch: Option<usize>,
    lane: usize,
    next_lane: usize,
    /// What passes in each lane: where it goes, and its branch.
    passing: Vec<(Parent, usize)>,
}

impl Vertex {
    fn parent(&self) -> Option<Parent> {
        self.parents.get(self.next_parent).copied()
    }

    /// Takes the next free lane, when `lane` is that.
    fn occupy(&mut self, lane: usize, parent: Parent, branch: usize) {
        if lane == self.next_lane {
            self.next_lane += 1;
            self.passing.push((parent, branch));
        }
    }

    fn lane_to(&self, parent: usize, branch: usize) -> Option<usize> {
        self.passing.iter().position(|it| *it == (Some(parent), branch))
    }
}

struct Layout {
    vertices: Vec<Vertex>,
    edges: Vec<Vec<Edge>>,
    /// Per colour, the row from which it is free again.
    colors: Vec<usize>,
    /// The colour of each branch.
    branches: Vec<usize>,
}

impl Layout {
    fn add_edge(&mut self, row: usize, lane: usize, to_lane: usize, branch: usize, is_merge: bool) {
        self.edges[row].push(Edge { lane, to_lane, color: self.branches[branch] % COLORS, is_merge });
    }

    fn free_color(&mut self, row: usize) -> usize {
        self.colors.iter().position(|end| row > *end).unwrap_or_else(|| {
            self.colors.push(0);
            self.colors.len() - 1
        })
    }

    /// Draws the line from `start` to its next parent, and on along the first parents.
    fn follow(&mut self, start: usize) {
        let vertex = &self.vertices[start];
        let is_extra_parent = vertex.next_parent > 0;
        let mut lane = if vertex.branch.is_none() { vertex.next_lane } else { vertex.lane };
        let mut parent = vertex.parent();
        if let Some(Some(target)) = parent
            && vertex.parents.len() > 1
            && vertex.branch.is_some()
            && let Some(branch) = self.vertices[target].branch
        {
            return self.join(start, lane, target, branch);
        }
        let color = self.free_color(start);
        let branch = self.branches.len();
        self.branches.push(color);
        let mut at = start;
        let vertex = &mut self.vertices[start];
        if vertex.branch.is_none() {
            (vertex.branch, vertex.lane) = (Some(branch), lane);
        }
        vertex.occupy(lane, Some(start), branch);
        let mut is_merge = is_extra_parent;
        let mut row = start + 1;
        while row < self.vertices.len() {
            let is_parent = parent == Some(Some(row));
            let below = &self.vertices[row];
            let to_lane = if is_parent && below.branch.is_some() { below.lane } else { below.next_lane };
            self.add_edge(row - 1, lane, to_lane, branch, is_merge);
            let below = &mut self.vertices[row];
            below.occupy(to_lane, parent.flatten(), branch);
            lane = to_lane;
            if is_parent {
                self.vertices[at].next_parent += 1;
                let below = &mut self.vertices[row];
                let had_branch = below.branch.is_some();
                if !had_branch {
                    (below.branch, below.lane) = (Some(branch), to_lane);
                }
                at = row;
                parent = below.parent();
                is_merge = false;
                if parent.is_none() || had_branch {
                    break;
                }
            }
            row += 1;
        }
        if row == self.vertices.len() && parent == Some(None) {
            self.vertices[at].next_parent += 1;
        }
        self.colors[color] = row;
    }

    /// Joins the line of `branch` that leads to `target` already.
    fn join(&mut self, start: usize, mut lane: usize, target: usize, branch: usize) {
        for row in start + 1..self.vertices.len() {
            let below = &self.vertices[row];
            let joined = below.lane_to(target, branch);
            let to_lane = joined.unwrap_or(below.next_lane);
            self.add_edge(row - 1, lane, to_lane, branch, true);
            self.vertices[row].occupy(to_lane, Some(target), branch);
            lane = to_lane;
            if joined.is_some() {
                break;
            }
        }
        self.vertices[start].next_parent += 1;
    }
}

/// Lays out checkpoints, each with its id and the ids of its parents, the newest first.
pub fn layout<'a>(nodes: &[(&'a str, Vec<&'a str>)]) -> Lanes {
    // A parent is always below. An id that is there twice means the nearest one.
    let mut below: HashMap<&str, usize> = HashMap::new();
    let mut vertices: Vec<Vertex> = Vec::with_capacity(nodes.len());
    for (row, (id, parents)) in nodes.iter().enumerate().rev() {
        vertices.push(Vertex { parents: parents.iter().map(|parent| below.get(parent).copied()).collect(), ..Vertex::default() });
        below.insert(id, row);
    }
    vertices.reverse();
    let mut layout = Layout { edges: vec![Vec::new(); vertices.len()], vertices, colors: Vec::new(), branches: Vec::new() };
    for row in 0..nodes.len() {
        while layout.vertices[row].parent().is_some() || layout.vertices[row].branch.is_none() {
            layout.follow(row);
        }
    }
    let Layout { vertices, edges, branches, .. } = layout;
    let width = vertices.iter().map(|vertex| vertex.next_lane).max().unwrap_or(0);
    let color = |vertex: &Vertex| vertex.branch.map_or(0, |branch| branches[branch]) % COLORS;
    let rows = vertices.iter().zip(edges).map(|(vertex, edges)| LaneRow { lane: vertex.lane, color: color(vertex), edges }).collect();
    Lanes { rows, width }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    /// `layoutCheckpointLanes` of 2.x for graphs with forks, merges, crossings and parents that are not there.
    #[test]
    fn lanes_are_those_of_2_x() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../../fixtures/checkpoint_lanes.json")).unwrap();
        assert!(cases.len() > 20);
        for case in &cases {
            let text = |value: &Value| value.as_str().unwrap().to_string();
            let nodes: Vec<(String, Vec<String>)> =
                case["nodes"].as_array().unwrap().iter().map(|node| (text(&node[0]), node[1].as_array().unwrap().iter().map(text).collect())).collect();
            let nodes: Vec<(&str, Vec<&str>)> = nodes.iter().map(|(id, parents)| (id.as_str(), parents.iter().map(String::as_str).collect())).collect();
            let lanes = layout(&nodes);
            let number = |value: &Value| value.as_u64().unwrap() as usize;
            let edge = |edge: &Value| Edge { lane: number(&edge[0]), to_lane: number(&edge[1]), color: number(&edge[2]), is_merge: edge[3] == true };
            let row = |row: &Value| LaneRow {
                lane: number(&row["lane"]),
                color: number(&row["color"]),
                edges: row["edges"].as_array().unwrap().iter().map(edge).collect(),
            };
            let expected = Lanes { rows: case["rows"].as_array().unwrap().iter().map(row).collect(), width: number(&case["width"]) };
            assert_eq!(lanes, expected, "{nodes:?}");
        }
    }
}
