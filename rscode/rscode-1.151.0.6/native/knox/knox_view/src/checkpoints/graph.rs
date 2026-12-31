// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The checkpoint graph as it is drawn (`graph.ts`): rows, lanes and lines. It is computed once per change; the drawing
//! code takes the rows that show.

use std::collections::HashMap;
use std::ops::Range;

use knox_types::protocol::host::{CheckpointGraphUiState, GraphBranch, GraphColumnWidths, TimelineBranch};
use knox_util::i18n::Language;
use knox_util::{clock, js};

use super::lanes::{self, COLORS, Edge, Lanes};
use super::{DAY, HOUR, MINUTE, Node};
use crate::text::Text;

/// Checkpoints that a page adds.
pub const PAGE: usize = 100;
pub const LIMIT: usize = 500;
pub const ROW_HEIGHT: f32 = 28.0;
/// Of the details below the open row.
pub const DETAILS_HEIGHT: f32 = 240.0;
pub const VERTEX_RADIUS: f32 = 4.0;
const LANE_GAP: f32 = 16.0;
const LANE_PADDING: f32 = 12.0;
/// How far a line to another lane goes on straight, as a part of the height.
const BEND: f32 = 0.8;
/// Rows above and below those that show.
const OVERSCAN: usize = 8;
/// Before the height is known.
const FALLBACK_HEIGHT: f32 = ROW_HEIGHT * 24.0;
pub const LEAST_COLUMN: f32 = 48.0;

/// One Dark Pro, as the settings show and save the colours. 2.x saved branches with `LEGACY_COLORS` before.
const DARK_COLORS: [u32; COLORS] = [0x61afef, 0x98c379, 0xe5c07b, 0xe06c75, 0xc678dd, 0x56b6c2, 0xd19a66, 0xabb2bf];
const LEGACY_COLORS: [u32; COLORS] = [0x3b82f6, 0x10b981, 0xf59e0b, 0xef4444, 0x8b5cf6, 0xec4899, 0x06b6d4, 0xf97316];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneColor {
    /// The theme's blue, green, yellow, red, purple, cyan, orange and foreground.
    Theme(usize),
    /// `0xrrggbb`, that the user chose.
    Custom(u32),
}

fn parse_color(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('#').filter(|digits| digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_hexdigit()))?;
    u32::from_str_radix(digits, 16).ok()
}

impl LaneColor {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let color = parse_color(text)?;
        let theme = DARK_COLORS.iter().position(|own| *own == color).or_else(|| LEGACY_COLORS.iter().position(|own| *own == color));
        Some(theme.map_or(Self::Custom(color), Self::Theme))
    }

    fn of_lane(index: usize, palette: &[String]) -> Self {
        let chosen = palette.get(index % palette.len().max(1)).and_then(|color| Self::parse(color));
        chosen.unwrap_or(Self::Theme(index % COLORS))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Column {
    Date,
    Kind,
    Id,
}

impl Column {
    pub const ALL: [Self; 3] = [Self::Date, Self::Kind, Self::Id];

    fn name(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Kind => "kind",
            Self::Id => "id",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Date => "checkpointGraph.columns.date",
            Self::Kind => "checkpointGraph.columns.kind",
            Self::Id => "checkpointGraph.columns.id",
        }
    }

    fn default_width(self) -> f32 {
        match self {
            Self::Date => 152.0,
            Self::Kind => 104.0,
            Self::Id => 112.0,
        }
    }
}

/// The branches that the graph shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BranchFilter {
    #[default]
    All,
    Active,
    Only(Vec<String>),
}

impl BranchFilter {
    pub fn includes(&self, branch: &Branch) -> bool {
        match self {
            Self::All => true,
            Self::Active => branch.is_active,
            Self::Only(ids) => ids.contains(&branch.id),
        }
    }

    /// The box of a branch in the list of branches. It is ticked only when the branch was chosen.
    pub fn is_ticked(&self, branch: &Branch) -> bool {
        matches!(self, Self::Only(ids) if ids.contains(&branch.id))
    }

    pub(crate) fn tick(&self, branch: &str, is_ticked: bool) -> Self {
        let mut ids = if let Self::Only(ids) = self { ids.clone() } else { Vec::new() };
        ids.retain(|id| id != branch);
        if is_ticked {
            ids.push(branch.into());
        }
        Self::Only(ids)
    }

    /// Selects or unselects a branch from its menu. All of them are no filter.
    pub(crate) fn toggle(&self, branch: &Branch, branches: &[Branch]) -> Self {
        let others = || branches.iter().map(|own| own.id.clone()).filter(|id| *id != branch.id).collect::<Vec<_>>();
        let ids = match self {
            Self::All => others(),
            Self::Active if branch.is_active => others(),
            Self::Active => vec![branch.id.clone()],
            Self::Only(ids) if ids.contains(&branch.id) => ids.iter().filter(|id| **id != branch.id).cloned().collect(),
            Self::Only(ids) => ids.iter().cloned().chain([branch.id.clone()]).collect(),
        };
        if ids.len() == branches.len() { Self::All } else { Self::Only(ids) }
    }

    pub fn label_key(&self) -> &'static str {
        match self {
            Self::All => "checkpointGraph.allBranches",
            Self::Active => "checkpointGraph.activeBranchOnly",
            Self::Only(_) => "checkpointGraph.branches",
        }
    }
}

/// How the user set up the graph. It is kept per window.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphUi {
    pub hidden_columns: Vec<Column>,
    /// In the order of [`Column::ALL`].
    widths: [f32; 3],
    /// Dims what is not in the history of the head.
    pub mutes: bool,
    /// The details show beside the graph, not below the row.
    pub is_docked: bool,
    pub has_absolute_dates: bool,
    pub shows_file_tree: bool,
    pub lane_colors: Vec<String>,
    pub filter: BranchFilter,
}

impl Default for GraphUi {
    fn default() -> Self {
        Self {
            hidden_columns: Vec::new(),
            widths: Column::ALL.map(Column::default_width),
            mutes: true,
            is_docked: false,
            has_absolute_dates: false,
            shows_file_tree: false,
            lane_colors: DARK_COLORS.iter().map(|color| format!("#{color:06x}")).collect(),
            filter: BranchFilter::All,
        }
    }
}

impl GraphUi {
    pub(crate) fn from_saved(saved: CheckpointGraphUiState) -> Self {
        let default = Self::default();
        let widths = saved.column_widths.unwrap_or_default();
        let width = |saved: Option<f32>, column: Column| saved.filter(|width| *width != 0.0 && width.is_finite()).unwrap_or(column.default_width());
        let colors: Vec<String> = saved.lane_colors.unwrap_or_default().into_iter().filter(|color| parse_color(color).is_some()).collect();
        let hidden = saved.hidden_columns.unwrap_or_default();
        Self {
            hidden_columns: hidden.iter().filter_map(|name| Column::ALL.into_iter().find(|column| column.name() == name)).collect(),
            widths: [width(widths.date, Column::Date), width(widths.kind, Column::Kind), width(widths.id, Column::Id)],
            mutes: saved.mute != Some(false),
            is_docked: saved.details_location.as_deref() == Some("dock"),
            has_absolute_dates: saved.date_style.as_deref() == Some("absolute"),
            shows_file_tree: saved.file_view.as_deref() == Some("tree"),
            lane_colors: if colors.is_empty() { default.lane_colors } else { colors },
            filter: match saved.branch_ids {
                _ if saved.active_branch_only == Some(true) => BranchFilter::Active,
                Some(ids) => BranchFilter::Only(ids),
                None => BranchFilter::All,
            },
        }
    }

    pub(crate) fn to_saved(&self) -> CheckpointGraphUiState {
        let [date, kind, id] = self.widths.map(Some);
        let named = |is_second: bool, first: &str, second: &str| Some(if is_second { second } else { first }.to_string());
        CheckpointGraphUiState {
            hidden_columns: Some(self.hidden_columns.iter().map(|column| column.name().into()).collect()),
            column_widths: Some(GraphColumnWidths { date, kind, id }),
            mute: Some(self.mutes),
            details_location: named(self.is_docked, "inline", "dock"),
            date_style: named(self.has_absolute_dates, "relative", "absolute"),
            file_view: named(self.shows_file_tree, "list", "tree"),
            lane_colors: Some(self.lane_colors.clone()),
            branch_ids: if let BranchFilter::Only(ids) = &self.filter { Some(ids.clone()) } else { None },
            active_branch_only: (self.filter == BranchFilter::Active).then_some(true),
        }
    }

    pub fn width(&self, column: Column) -> f32 {
        self.widths[column as usize]
    }

    pub(crate) fn set_width(&mut self, column: Column, width: f32) {
        self.widths[column as usize] = width.max(LEAST_COLUMN);
    }

    pub fn is_hidden(&self, column: Column) -> bool {
        self.hidden_columns.contains(&column)
    }

    /// The columns after the graph and the description, with their widths.
    pub fn columns(&self) -> impl Iterator<Item = (Column, f32)> + '_ {
        Column::ALL.into_iter().filter(|column| !self.is_hidden(*column)).map(|column| (column, self.width(column)))
    }

    pub fn lane_color(&self, index: usize) -> LaneColor {
        LaneColor::of_lane(index, &self.lane_colors)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub id: String,
    pub name: String,
    pub head_id: String,
    pub is_active: bool,
    pub color: LaneColor,
}

/// The branch that is never deleted.
const MAIN: &str = "main";
/// Starts the name of a branch that tries something out.
const WHAT_IF: &str = "what-if/";

impl Branch {
    fn new(id: String, name: String, head_id: String, is_active: bool, color: &str) -> Self {
        Self { id, name, head_id, is_active, color: LaneColor::parse(color).unwrap_or(LaneColor::Theme(0)) }
    }

    pub fn is_what_if(&self) -> bool {
        self.name.starts_with(WHAT_IF)
    }

    pub fn is_deletable(&self) -> bool {
        !self.is_active && self.name != MAIN
    }

    pub fn tooltip(&self) -> Text {
        if self.is_what_if() { Text::with("checkpointGraph.whatIfBranch", &[("branch", &self.name)]) } else { Text::Plain(self.name.clone()) }
    }
}

impl From<GraphBranch> for Branch {
    fn from(branch: GraphBranch) -> Self {
        Self::new(branch.id, branch.name, branch.head_checkpoint_id, branch.is_active, &branch.color)
    }
}

/// The timeline does not say which checkpoint is the head of a branch.
impl From<TimelineBranch> for Branch {
    fn from(branch: TimelineBranch) -> Self {
        Self::new(branch.id, branch.name, String::new(), branch.is_active, &branch.color)
    }
}

/// The details below a row push the rest down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Expand {
    pub row: usize,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

/// A line from the vertex of a row to the lane it takes in the next one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub start: Point,
    /// A cubic curve to another lane: its two control points, and where it ends. The line goes on straight from there.
    pub curve: Option<[Point; 3]>,
    pub end: Point,
    pub color: LaneColor,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    pub center: Point,
    pub color: LaneColor,
    /// It is a ring, not a dot.
    pub is_head: bool,
}

/// The place of a row, below the header.
pub fn row_top(row: usize, expand: Option<Expand>) -> f32 {
    row as f32 * ROW_HEIGHT + expand.filter(|expand| row > expand.row).map_or(0.0, |expand| expand.height)
}

fn center(row: usize, lane: usize, expand: Option<Expand>) -> Point {
    Point { x: LANE_PADDING + lane as f32 * LANE_GAP, y: row_top(row, expand) + ROW_HEIGHT / 2.0 }
}

/// The rows to draw for a scroll position. `viewport` is 0 before it is known.
pub fn visible_rows(count: usize, scroll_top: f32, viewport: f32, expand: Option<Expand>) -> Range<usize> {
    let top = scroll_top.max(0.0);
    let bottom = top + if viewport > 0.0 { viewport } else { FALLBACK_HEIGHT };
    let row_at = |y: f32, round: fn(f32) -> f32, in_details: usize| {
        let details = expand.map(|expand| ((expand.row + 1) as f32 * ROW_HEIGHT, expand.height));
        match details {
            Some((start, height)) if y >= start && y < start + height => in_details,
            Some((start, height)) if y >= start + height => round((y - height) / ROW_HEIGHT) as usize,
            _ => round(y / ROW_HEIGHT) as usize,
        }
    };
    let open = expand.map_or(0, |expand| expand.row);
    let start = row_at(top, f32::floor, open).saturating_sub(OVERSCAN);
    start.min(count)..(row_at(bottom, f32::ceil, open + 1) + OVERSCAN).min(count)
}

/// Where to scroll so that all from `top` to `bottom` shows. `None` when it does already, or nothing was measured yet.
pub fn reveal(top: f32, bottom: f32, scroll_top: f32, viewport: f32) -> Option<f32> {
    match () {
        () if viewport <= 0.0 => None,
        () if bottom > scroll_top + viewport => Some(bottom - viewport),
        () => (top < scroll_top).then_some(top),
    }
}

/// Scrolls a found row to the top, unless it shows.
pub fn reveal_found(top: f32, scroll_top: f32, viewport: f32) -> Option<f32> {
    (top < scroll_top || top + ROW_HEIGHT > scroll_top + viewport).then_some(top)
}

#[derive(Clone, Debug, Default)]
pub struct Graph {
    /// The newest first, below the row of the working tree when files changed.
    nodes: Vec<Node>,
    pub branches: Vec<Branch>,
    pub head: Option<String>,
    lanes: Lanes,
    rows: HashMap<String, usize>,
    /// The branches whose head is in a row, by their index.
    heads: HashMap<usize, Vec<usize>>,
    /// The head and what it was made from.
    in_head_history: Vec<bool>,
    /// The next checkpoint of the same lane, above and below.
    neighbors: Vec<[Option<usize>; 2]>,
}

impl Graph {
    pub(crate) fn new(mut nodes: Vec<Node>, branches: Vec<Branch>, head: Option<String>, changed: Vec<String>) -> Self {
        let head = head.filter(|head| !head.is_empty()).or_else(|| branches.iter().find(|branch| branch.is_active).map(|branch| branch.head_id.clone()));
        if let Some(head) = head.as_deref().filter(|_| !changed.is_empty()) {
            nodes.insert(0, Node::working_tree(head, changed, clock::now_ms()));
        }
        let laid_out: Vec<(&str, Vec<&str>)> = nodes.iter().map(|node| (node.id.as_str(), node.parents.iter().map(String::as_str).collect())).collect();
        let lanes = lanes::layout(&laid_out);
        let mut rows = HashMap::new();
        for (row, node) in nodes.iter().enumerate() {
            rows.entry(node.id.clone()).or_insert(row);
        }
        let mut heads: HashMap<usize, Vec<usize>> = HashMap::new();
        for (index, branch) in branches.iter().enumerate() {
            if let Some(row) = rows.get(&branch.head_id) {
                heads.entry(*row).or_default().push(index);
            }
        }
        let mut neighbors = vec![[None; 2]; nodes.len()];
        for (row, node) in nodes.iter().enumerate() {
            let parent = node.parents.first().and_then(|parent| rows.get(parent).copied());
            if let Some(parent) = parent.filter(|parent| lanes.rows[*parent].lane == lanes.rows[row].lane) {
                neighbors[row][1] = Some(parent);
                if parent > row {
                    // The rows come from the top, so the nearest child stays.
                    neighbors[parent][0] = Some(row);
                }
            }
        }
        let mut in_head_history = vec![false; nodes.len()];
        let mut open: Vec<usize> = head.as_ref().and_then(|head| rows.get(head).copied()).into_iter().collect();
        while let Some(row) = open.pop() {
            if !std::mem::replace(&mut in_head_history[row], true) {
                open.extend(nodes[row].parents.iter().filter_map(|parent| rows.get(parent)));
            }
        }
        Self { nodes, branches, head, lanes, rows, heads, in_head_history, neighbors }
    }

    /// The same checkpoints with other files changed in the working tree.
    pub(crate) fn with_changes(&self, changed: Vec<String>) -> Self {
        Self::new(self.checkpoints().to_vec(), self.branches.clone(), self.head.clone(), changed)
    }

    pub(crate) fn set_pinned(&mut self, id: &str, is_pinned: bool) {
        if let Some(row) = self.row_of(id) {
            self.nodes[row].is_pinned = is_pinned;
        }
    }

    /// The rows.
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// The rows without the working tree.
    pub fn checkpoints(&self) -> &[Node] {
        let working_tree = self.nodes.first().is_some_and(Node::is_working_tree);
        &self.nodes[usize::from(working_tree)..]
    }

    pub fn row_of(&self, id: &str) -> Option<usize> {
        self.rows.get(id).copied()
    }

    pub fn node(&self, id: &str) -> Option<&Node> {
        self.row_of(id).map(|row| &self.nodes[row])
    }

    /// The branches whose head is in the row.
    pub fn branches_at(&self, row: usize) -> impl Iterator<Item = &Branch> {
        self.heads.get(&row).into_iter().flatten().map(|index| &self.branches[*index])
    }

    pub fn active_branch(&self) -> Option<&Branch> {
        self.branches.iter().find(|branch| branch.is_active)
    }

    pub fn is_head(&self, row: usize) -> bool {
        self.nodes.get(row).is_some_and(|node| self.head.as_ref() == Some(&node.id))
    }

    /// The row is neither the working tree nor in the history of the head.
    pub fn is_aside(&self, row: usize) -> bool {
        !self.in_head_history[row] && !self.nodes[row].is_working_tree()
    }

    pub fn neighbor(&self, row: usize, is_down: bool) -> Option<usize> {
        self.neighbors.get(row)?[usize::from(is_down)]
    }

    pub fn width(&self) -> f32 {
        LANE_PADDING * 2.0 + self.lanes.width.saturating_sub(1) as f32 * LANE_GAP
    }

    pub fn height(&self, expand: Option<Expand>) -> f32 {
        row_top(self.nodes.len(), expand)
    }

    pub fn vertex(&self, row: usize, expand: Option<Expand>, ui: &GraphUi) -> Vertex {
        let lane = &self.lanes.rows[row];
        Vertex { center: center(row, lane.lane, expand), color: ui.lane_color(lane.color), is_head: self.is_head(row) }
    }

    /// The lines that cross the rows, from the row above them.
    pub fn lines<'a>(&'a self, rows: &Range<usize>, expand: Option<Expand>, ui: &'a GraphUi) -> impl Iterator<Item = Line> + 'a {
        let from = rows.start.saturating_sub(1);
        let above = self.lanes.rows.get(from..rows.end.min(self.lanes.rows.len())).unwrap_or_default();
        let edges = above.iter().enumerate().flat_map(move |(index, row)| row.edges.iter().map(move |edge| (from + index, edge)));
        edges.map(move |(row, edge)| line(row, edge, expand, ui))
    }

    /// The rows that hold the text of a search in the checkpoint or the name of a branch.
    pub(crate) fn find(&self, query: &str) -> Vec<usize> {
        let query = js::trim(query).to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let holds = |text: &str| text.to_lowercase().contains(&query);
        let is_found = |row: &usize| {
            let node = &self.nodes[*row];
            let is_titled =
                if node.is_working_tree() { Language::ALL.iter().any(|language| holds(&node.title().show(*language))) } else { holds(&node.description) };
            is_titled
                || holds(&node.id)
                || holds(&node.short_id)
                || node.tags.iter().chain(&node.changed_paths).any(|text| holds(text))
                || self.branches_at(*row).any(|branch| holds(&branch.name))
        };
        (0..self.nodes.len()).filter(is_found).collect()
    }
}

fn line(row: usize, edge: &Edge, expand: Option<Expand>, ui: &GraphUi) -> Line {
    let (start, end) = (center(row, edge.lane, expand), center(row + 1, edge.to_lane, expand));
    let curve = (edge.lane != edge.to_lane).then(|| {
        // The curve ends above the details, and goes on straight beside them.
        let to = Point { x: end.x, y: start.y + ROW_HEIGHT };
        let bend = ROW_HEIGHT * BEND;
        [Point { x: start.x, y: start.y + bend }, Point { x: to.x, y: to.y - bend }, to]
    });
    Line { start, curve, end, color: ui.lane_color(edge.color) }
}

impl Node {
    /// When it was made, in full.
    pub fn date(&self) -> Text {
        self.time.map_or_else(|| Text::Plain(self.created.clone()), Text::Time)
    }

    /// How long ago it was made; the date after a week.
    pub fn age(&self, now: i64) -> Text {
        let Some(time) = self.time else { return self.date() };
        let elapsed = (now - time).max(0);
        let ago = |one, more, count: i64| if count == 1 { Text::with(one, &[("count", &count)]) } else { Text::with(more, &[("count", &count)]) };
        match elapsed {
            ..MINUTE => Text::key("checkpointGraph.justNow"),
            ..HOUR => ago("checkpointGraph.minuteAgo", "checkpointGraph.minutesAgo", elapsed / MINUTE),
            ..DAY => ago("checkpointGraph.hourAgo", "checkpointGraph.hoursAgo", elapsed / HOUR),
            _ if elapsed < 7 * DAY => ago("checkpointGraph.dayAgo", "checkpointGraph.daysAgo", elapsed / DAY),
            _ => Text::Time(time),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::checkpoints::Kind;
    use crate::text::assert_translated;

    fn node(id: &str, parents: &[&str]) -> Node {
        Node { parents: parents.iter().map(ToString::to_string).collect(), ..Node::new(id.into(), format!("Node {id}"), "2026-01-01T00:00:00.000Z".into()) }
    }

    fn branch(id: &str, head: &str, is_active: bool) -> Branch {
        Branch::new(id.into(), format!("branch-{id}"), head.into(), is_active, "")
    }

    fn graph(nodes: &[(&str, &[&str])], branches: Vec<Branch>, head: Option<&str>, changed: &[&str]) -> Graph {
        let nodes = nodes.iter().map(|(id, parents)| node(id, parents)).collect();
        Graph::new(nodes, branches, head.map(String::from), changed.iter().map(ToString::to_string).collect())
    }

    /// `drawCheckpointGraph` and `checkpointGraphWindow` of 2.x.
    #[test]
    fn it_is_drawn_like_in_2_x() {
        let fixture: Value = serde_json::from_str(include_str!("../../fixtures/checkpoint_graph.json")).unwrap();
        let number = |value: &Value| value.as_f64().unwrap() as f32;
        let expand = |value: &Value| (!value.is_null()).then(|| Expand { row: number(&value[0]) as usize, height: number(&value[1]) });
        let ui = GraphUi::default();
        for case in fixture["drawn"].as_array().unwrap() {
            let nodes: Vec<(String, Vec<String>)> = serde_json::from_value(case["nodes"].clone()).unwrap();
            let nodes = nodes.into_iter().map(|(id, parents)| Node { parents, ..node(&id, &[]) }).collect();
            let graph = Graph::new(nodes, Vec::new(), None, Vec::new());
            let expand = expand(&case["expand"]);
            assert_eq!((graph.width(), graph.height(expand)), (number(&case["width"]), number(&case["height"])));
            let show = |point: Point| {
                format!(
                    "{},{}",
                    js::number_to_string(js::round(f64::from(point.x) * 10.0) / 10.0),
                    js::number_to_string(js::round(f64::from(point.y) * 10.0) / 10.0)
                )
            };
            let path = |line: Line| {
                let curve = line.curve.map(|[a, b, to]| format!(" C{} {} {}", show(a), show(b), show(to))).unwrap_or_default();
                let is_straight = line.curve.is_none_or(|curve| curve[2] != line.end);
                format!("M{}{curve}{}", show(line.start), if is_straight { format!(" L{}", show(line.end)) } else { String::new() })
            };
            let count = graph.nodes().len();
            let paths: Vec<Value> = graph.lines(&(0..count), expand, &ui).map(|line| json!(path(line))).collect();
            let expected: Vec<Value> = case["paths"].as_array().unwrap().iter().flat_map(|row| row.as_array().unwrap().clone()).collect();
            assert_eq!(paths, expected);
            let vertices: Vec<[f32; 2]> = (0..count).map(|row| graph.vertex(row, expand, &ui).center).map(|center| [center.x, center.y]).collect();
            assert_eq!(json!(vertices).as_array().unwrap().len(), case["vertices"].as_array().unwrap().len());
            for (center, expected) in vertices.iter().zip(case["vertices"].as_array().unwrap()) {
                assert_eq!(*center, [number(&expected[0]), number(&expected[1])]);
            }
        }
        for window in fixture["windows"].as_array().unwrap() {
            let rows = visible_rows(number(&window[0]) as usize, number(&window[1]), number(&window[2]), expand(&window[3]));
            assert_eq!([rows.start, rows.end], [number(&window[4]) as usize, number(&window[5]) as usize], "{window}");
        }
        let fork = graph(&[("feature", &["base"]), ("main", &["base"]), ("base", &[])], Vec::new(), None, &[]);
        assert_eq!(fork.lines(&(2..3), None, &ui).count(), 2, "a range also has the lines that come into its first row");
    }

    #[test]
    fn neighbors_heads_and_history() {
        let nodes: &[(&str, &[&str])] = &[("feature", &["base"]), ("main", &["old"]), ("base", &["old"]), ("old", &[])];
        let graph = graph(nodes, vec![branch("m", "main", true), branch("f", "feature", false), branch("x", "main", false)], None, &[]);
        assert_eq!(graph.head.as_deref(), Some("main"));
        assert_eq!((0..4).map(|row| graph.is_aside(row)).collect::<Vec<_>>(), [true, false, true, false]);
        assert_eq!(graph.branches_at(1).map(|branch| branch.id.as_str()).collect::<Vec<_>>(), ["m", "x"]);
        assert_eq!(
            [graph.neighbor(0, true), graph.neighbor(2, false), graph.neighbor(2, true), graph.neighbor(3, false)],
            [Some(2), Some(0), Some(3), Some(2)]
        );
        assert_eq!([graph.neighbor(1, true), graph.neighbor(0, false), graph.neighbor(9, false)], [None; 3], "main is in another lane");
        assert!(graph.vertex(1, None, &GraphUi::default()).is_head);
    }

    #[test]
    fn the_working_tree_is_a_row_above_the_head() {
        clock::set_for_test(Some(1_767_312_000_000));
        let clean = graph(&[("b", &["a"]), ("a", &[])], Vec::new(), Some("b"), &[]);
        assert_eq!(clean.nodes().len(), 2);
        let dirty = clean.with_changes(vec!["src/a.ts".into(), "b.ts".into()]);
        let row = &dirty.nodes()[0];
        assert!(row.is_working_tree() && !dirty.is_aside(0) && !dirty.is_head(0));
        assert_eq!((row.parents.as_slice(), row.file_changes.modified, row.time), (&["b".to_string()][..], 2, Some(1_767_312_000_000)));
        assert_eq!(dirty.checkpoints().iter().map(|node| node.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        assert_eq!(dirty.with_changes(Vec::new()).nodes().len(), 2);
        assert_eq!(graph(&[("a", &[])], Vec::new(), None, &["x"]).nodes().len(), 1, "there is no head");
        assert_eq!([dirty.find("uncheckpointed"), dirty.find("未保存"), dirty.find("src/A")], [vec![0], vec![0], vec![0]]);
        clock::set_for_test(None);
    }

    #[test]
    fn finding() {
        let mut nodes = vec![node("cp-aaa", &[]), node("cp-bbb", &[]), node("cp-ccc", &[])];
        nodes[0].description = "Fix the parser".into();
        nodes[1].tags = vec!["Release".into()];
        nodes[2].changed_paths = vec!["src/Lib/x.ts".into()];
        let graph = Graph::new(nodes, vec![branch("one", "cp-bbb", false)], None, Vec::new());
        for (query, expected) in
            [("  ", vec![]), ("PARSER", vec![0]), ("release", vec![1]), ("lib/x", vec![2]), ("branch-one", vec![1]), ("cp-", vec![0, 1, 2]), ("zzz", vec![])]
        {
            assert_eq!(graph.find(query), expected, "{query}");
        }
    }

    #[test]
    fn scrolling_to_what_opened() {
        assert_eq!(reveal(560.0, 828.0, 0.0, 200.0), Some(628.0));
        assert_eq!(reveal(56.0, 84.0, 100.0, 200.0), Some(56.0));
        assert_eq!(reveal(100.0, 300.0, 100.0, 200.0), None);
        assert_eq!(reveal(560.0, 828.0, 0.0, 0.0), None);
        assert_eq!([reveal_found(980.0, 0.0, 200.0), reveal_found(28.0, 0.0, 200.0), reveal_found(0.0, 5.0, 200.0)], [Some(980.0), None, Some(0.0)]);
    }

    #[test]
    fn ages() {
        let now = 1_767_312_000_000;
        for (elapsed, expected) in [
            (0, "just now"),
            (-5 * MINUTE, "just now"),
            (MINUTE, "1 minute ago"),
            (16 * MINUTE, "16 minutes ago"),
            (HOUR, "1 hour ago"),
            (5 * HOUR, "5 hours ago"),
            (DAY, "1 day ago"),
            (6 * DAY, "6 days ago"),
        ] {
            let node = Node { time: Some(now - elapsed), ..Node::default() };
            assert_eq!(node.age(now).show(Language::English).to_lowercase(), expected);
        }
        assert_eq!(Node { time: Some(now - 7 * DAY), ..Node::default() }.age(now), Text::Time(now - 7 * DAY));
        assert_eq!(Node::new("a".into(), String::new(), "soon".into()).age(now), Text::Plain("soon".into()));
        assert_translated(["minuteAgo", "hourAgo", "dayAgo", "workingTree"].map(|key| format!("checkpointGraph.{key}")).iter().map(String::as_str));
        assert_translated(Kind::ALL.map(Kind::label_key).into_iter().chain(Column::ALL.map(Column::label_key)));
    }

    #[test]
    fn the_setup_is_kept() {
        let ui = GraphUi::default();
        assert_eq!(GraphUi::from_saved(CheckpointGraphUiState::default()), ui);
        assert_eq!(GraphUi::from_saved(ui.to_saved()), ui);
        assert_eq!(ui.columns().collect::<Vec<_>>(), [(Column::Date, 152.0), (Column::Kind, 104.0), (Column::Id, 112.0)]);
        let saved = json!({ "hiddenColumns": ["kind", "size"], "columnWidths": { "date": 0, "id": 90 }, "mute": false, "detailsLocation": "dock", "dateStyle": "absolute",
            "laneColors": ["#112233", "red", "#3b82f6"], "fileView": "tree", "branchIds": ["m"] });
        let mut custom = GraphUi::from_saved(serde_json::from_value(saved).unwrap());
        assert_eq!(custom.columns().collect::<Vec<_>>(), [(Column::Date, 152.0), (Column::Id, 90.0)]);
        assert!(!custom.mutes && custom.is_docked && custom.has_absolute_dates && custom.shows_file_tree);
        assert_eq!(custom.filter, BranchFilter::Only(vec!["m".into()]));
        assert_eq!(
            [0, 1, 2, 3].map(|index| custom.lane_color(index)),
            [LaneColor::Custom(0x112233), LaneColor::Theme(0), LaneColor::Custom(0x112233), LaneColor::Theme(0)]
        );
        custom.set_width(Column::Id, 3.0);
        custom.filter = BranchFilter::Active;
        assert_eq!(GraphUi::from_saved(custom.to_saved()), custom);
        assert_eq!((custom.width(Column::Id), custom.to_saved().branch_ids), (LEAST_COLUMN, None));
    }

    #[test]
    fn filtering_branches() {
        let branches = [branch("m", "", true), branch("f", "", false), branch("g", "", false)];
        let only = |ids: &[&str]| BranchFilter::Only(ids.iter().map(ToString::to_string).collect());
        for (filter, toggled, expected) in [
            (BranchFilter::All, 1, only(&["m", "g"])),
            (BranchFilter::Active, 0, only(&["f", "g"])),
            (BranchFilter::Active, 1, only(&["f"])),
            (only(&["m", "g"]), 1, BranchFilter::All),
            (only(&["m", "g"]), 2, only(&["m"])),
        ] {
            assert_eq!(filter.toggle(&branches[toggled], &branches), expected);
        }
        assert!(BranchFilter::All.includes(&branches[1]) && !BranchFilter::Active.includes(&branches[1]) && !BranchFilter::All.is_ticked(&branches[1]));
        assert_eq!(BranchFilter::Active.tick("f", true), only(&["f"]));
        assert_eq!(only(&["f", "g"]).tick("f", false), only(&["g"]));
    }

    #[test]
    fn colors_and_names_of_branches() {
        for (color, expected) in
            [("#98c379", LaneColor::Theme(1)), ("#ef4444", LaneColor::Theme(3)), ("#123456", LaneColor::Custom(0x123456)), ("", LaneColor::Theme(0))]
        {
            assert_eq!(Branch::new(String::new(), String::new(), String::new(), false, color).color, expected);
        }
        let named = |name: &str, is_active| Branch { name: name.into(), ..branch("x", "", is_active) };
        assert!(named("what-if/a", false).is_what_if() && named("a", false).is_deletable());
        assert!(!named("main", false).is_deletable() && !named("a", true).is_deletable());
        assert_translated(["checkpointGraph.whatIfBranch"]);
    }
}
