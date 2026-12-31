// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The history as the pages show it: the list (CP-32, `listQuery.ts`), the graph (CPG-03, `graphPayload.ts`) and the
//! timeline (CP-25, `timeline.ts`). Everything comes from the index, so no contents get into a page.

use super::{Engine, LOG};
use crate::model::{Branch, CaptureMode, Checkpoint, Detached, FileSnapshot};
use indexmap::IndexMap;
use knox_types::protocol::host::{
    BisectInProgress, CheckpointGraph, CheckpointGraphGet, CheckpointPage, CheckpointTimeline, CompareCatalogEntry, DetachedHead, FileChangeCounts,
    GraphBranch, GraphNode, ListCheckpoints, MergeInProgress, TimelineBranch, TimelineCheckpoint, TimelineMetadata,
};
use knox_util::js;
use serde::Serialize;
use serde_with::skip_serializing_none;
use std::collections::HashSet;

pub const PAGE_SIZE: usize = 50;
const COMPARE_CATALOG_LIMIT: usize = 1000;
/// The most checkpoints of a graph or a timeline.
pub const GRAPH_LIMIT: usize = 500;
const PATHS_LIMIT: usize = super::create::CHANGED_PATHS_LIMIT;

pub const BRANCH_COLORS: [&str; 8] = ["#61afef", "#98c379", "#e5c07b", "#e06c75", "#c678dd", "#56b6c2", "#d19a66", "#abb2bf"];

/// Old versions made a checkpoint for each question, which is nothing to go back to.
pub fn is_listable(checkpoint: &Checkpoint) -> bool {
    let is_question = checkpoint.conversation_context.as_ref().is_some_and(|context| context.role == "user");
    !is_question && !checkpoint.description.starts_with("User query at index")
}

pub fn session_id(checkpoint: &Checkpoint) -> Option<&str> {
    checkpoint.session_id.as_deref().or_else(|| checkpoint.conversation_context.as_ref()?.session_id.as_deref())
}

/// The first paths that the checkpoint changed.
pub fn searchable_paths(checkpoint: &Checkpoint) -> &[String] {
    let paths = checkpoint.changed_paths.as_deref().unwrap_or_default();
    &paths[..paths.len().min(PATHS_LIMIT)]
}

/// Whether a search finds the checkpoint, by its id, texts, tags, session and paths.
pub fn matches_query(checkpoint: &Checkpoint, query: &str) -> bool {
    let needle = js::trim(query).to_lowercase();
    let found = |text: &str| text.to_lowercase().contains(&needle);
    let texts =
        [Some(checkpoint.id.as_str()), Some(&checkpoint.description), checkpoint.label.as_deref(), checkpoint.intent.as_deref(), session_id(checkpoint)];
    needle.is_empty()
        || texts.into_iter().flatten().any(found)
        || checkpoint.tags.iter().flatten().any(|tag| found(tag))
        || searchable_paths(checkpoint).iter().any(|path| found(path))
}

/// Whether the checkpoint is of the session, or of none.
pub fn matches_session(checkpoint: &Checkpoint, session: &str) -> bool {
    session.is_empty() || self::session_id(checkpoint).is_none_or(|own| own.is_empty() || own == session)
}

/// The ids between two others, both included, in the order of the list.
pub fn select_range<'a>(ids: &'a [String], from: &'a String, to: &'a String) -> &'a [String] {
    let place = |id: &String| ids.iter().position(|own| own == id);
    match (place(from), place(to)) {
        (Some(from), Some(to)) => &ids[from.min(to)..=from.max(to)],
        (Some(only), None) | (None, Some(only)) => &ids[only..=only],
        (None, None) => &[],
    }
}

/// `CheckpointTimelineKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Manual,
    Auto,
    Ai,
    Merge,
    BranchPoint,
}

impl Kind {
    pub fn of(checkpoint: &Checkpoint, branches: &[Branch]) -> Self {
        let role = checkpoint.conversation_context.as_ref().map(|context| context.role.as_str());
        if checkpoint.tags.iter().flatten().any(|tag| tag.to_lowercase() == "merge") {
            Self::Merge
        } else if matches!(role, Some("agent-turn" | "assistant")) {
            Self::Ai
        } else if checkpoint.message_id.as_ref().is_some_and(|id| id.starts_with("auto-")) || checkpoint.description.starts_with("Auto:") {
            Self::Auto
        } else if branches.iter().any(|branch| branch.base_checkpoint_id == checkpoint.id && branch.parent_branch_id.is_some()) {
            Self::BranchPoint
        } else {
            Self::Manual
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
            Self::Ai => "ai",
            Self::Merge => "merge",
            Self::BranchPoint => "branch-point",
        }
    }
}

/// `cp_` and the first 8 characters after it.
pub fn short_id(id: &str) -> &str {
    let length = if id.starts_with("cp_") { 11 } else { 8 };
    js::truncate(id, length)
}

/// New path → old path of renamed files.
fn renamed_from(files: &[FileSnapshot]) -> IndexMap<String, String> {
    let clean = |path: &str| js::trim(&path.replace('\\', "/")).to_owned();
    let pairs = files.iter().filter_map(|file| Some((clean(&file.relative_path), clean(file.renamed_from.as_deref()?))));
    pairs.filter(|(to, from)| !to.is_empty() && !from.is_empty() && to != from).collect()
}

fn count(number: usize) -> u32 {
    u32::try_from(number).unwrap_or(u32::MAX)
}

fn trimmed(id: Option<&String>) -> Option<String> {
    id.map(|id| js::trim(id)).filter(|id| !id.is_empty()).map(String::from)
}

fn parents(checkpoint: &Checkpoint) -> Vec<String> {
    let all: Vec<String> = checkpoint.parent_checkpoint_ids.iter().flatten().filter_map(|id| trimmed(Some(id))).collect();
    if all.is_empty() { trimmed(checkpoint.parent_checkpoint_id.as_ref()).into_iter().collect() } else { all }
}

/// The listable checkpoints, the newest first.
fn listed(history: &[Checkpoint]) -> Vec<&Checkpoint> {
    let mut listed: Vec<&Checkpoint> = history.iter().filter(|checkpoint| is_listable(checkpoint)).collect();
    listed.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| js::compare(&a.id, &b.id)));
    listed
}

/// Which checkpoints a graph has (`CheckpointGraphQuery`).
#[derive(Clone, Copy, Debug, Default)]
pub struct GraphQuery<'a> {
    pub active_branch: Option<&'a str>,
    pub detached: Option<&'a Detached>,
    /// [`GRAPH_LIMIT`] at most, and without a number.
    pub limit: Option<usize>,
    /// The checkpoints of these branches and where they begin; all when unset, none when empty.
    pub branch_ids: Option<&'a [String]>,
}

/// The graph; `stash_count` and what is in progress are left to the caller (`buildCheckpointGraph`).
pub fn graph(history: &[Checkpoint], branches: &[Branch], query: GraphQuery) -> CheckpointGraph {
    let selected = query.branch_ids.map(|ids| ids.iter().filter_map(|id| trimmed(Some(id))).collect::<HashSet<_>>());
    let is_selected = |checkpoint: &Checkpoint| {
        let Some(selected) = &selected else { return true };
        checkpoint.branch_id.as_ref().is_some_and(|id| selected.contains(id))
            || branches.iter().any(|branch| selected.contains(&branch.id) && branch.base_checkpoint_id == checkpoint.id)
    };
    let mut listed = listed(history);
    listed.retain(|checkpoint| is_selected(checkpoint));
    let total = listed.len();
    listed.truncate(query.limit.unwrap_or(GRAPH_LIMIT).min(GRAPH_LIMIT));
    let detached = query.detached.and_then(|detached| trimmed(Some(&detached.checkpoint_id)));
    let active = query.active_branch.and_then(|id| branches.iter().find(|branch| branch.id == id));
    let node = |checkpoint: &&Checkpoint| {
        let stats = checkpoint.file_stats.unwrap_or_default();
        let label = checkpoint.label.clone().filter(|label| !label.is_empty());
        GraphNode {
            id: checkpoint.id.clone(),
            description: label.clone().unwrap_or_else(|| checkpoint.description.clone()),
            label,
            intent: checkpoint.intent.clone().filter(|intent| !intent.is_empty()),
            created: checkpoint.created.to_string(),
            kind: Kind::of(checkpoint, branches).as_str().into(),
            branch_id: checkpoint.branch_id.clone(),
            parents: parents(checkpoint),
            tags: checkpoint.tags.clone().unwrap_or_default(),
            file_changes: FileChangeCounts {
                added: count(stats.created),
                modified: count(stats.modified + stats.renamed.unwrap_or(0) + stats.copied.unwrap_or(0)),
                deleted: count(stats.deleted),
            },
            changed_paths: searchable_paths(checkpoint).to_vec(),
            renamed_from: None,
            session_id: session_id(checkpoint).map(String::from),
            short_id: short_id(&checkpoint.id).into(),
            pinned: checkpoint.is_pinned(),
        }
    };
    let line = |(index, branch): (usize, &Branch)| GraphBranch {
        id: branch.id.clone(),
        name: branch.name.clone(),
        head_checkpoint_id: branch.head_checkpoint_id.clone(),
        base_checkpoint_id: branch.base_checkpoint_id.clone(),
        color: BRANCH_COLORS[index % BRANCH_COLORS.len()].into(),
        is_active: detached.is_none() && query.active_branch == Some(&branch.id),
    };
    CheckpointGraph {
        nodes: listed.iter().map(node).collect(),
        branches: branches.iter().enumerate().map(line).collect(),
        head_checkpoint_id: detached.clone().or_else(|| trimmed(active.map(|branch| &branch.head_checkpoint_id))),
        has_more: Some(total > listed.len()),
        detached_from: query.detached.map(|own| DetachedHead { checkpoint_id: own.checkpoint_id.clone(), previous_branch_id: own.previous_branch_id.clone() }),
        ..CheckpointGraph::default()
    }
}

/// The checkpoints with their lines (`buildCheckpointTimeline`).
pub fn timeline(history: &[Checkpoint], branches: &[Branch], active_branch: Option<&str>, limit: Option<usize>) -> CheckpointTimeline {
    let mut listed = listed(history);
    listed.truncate(limit.unwrap_or(GRAPH_LIMIT));
    let item = |checkpoint: &&Checkpoint| TimelineCheckpoint {
        id: checkpoint.id.clone(),
        description: checkpoint.description.clone(),
        created: checkpoint.created.to_string(),
        kind: Kind::of(checkpoint, branches).as_str().into(),
        branch_id: checkpoint.branch_id.clone(),
        parent_id: checkpoint.parent_checkpoint_id.clone(),
        tags: checkpoint.tags.clone().unwrap_or_default(),
        file_changes: checkpoint.file_stats.map(|stats| FileChangeCounts {
            added: count(stats.created),
            modified: count(stats.modified),
            deleted: count(stats.deleted),
        }),
        metadata: checkpoint
            .conversation_context
            .as_ref()
            .map(|context| TimelineMetadata { message_content: Some(context.message_content.clone()), role: Some(context.role.clone()) }),
        is_incremental: checkpoint.capture_mode == Some(CaptureMode::Delta),
    };
    let line = |(index, branch): (usize, &Branch)| TimelineBranch {
        id: branch.id.clone(),
        name: branch.name.clone(),
        color: BRANCH_COLORS[index % BRANCH_COLORS.len()].into(),
        base_checkpoint_id: branch.base_checkpoint_id.clone(),
        checkpoints: listed.iter().filter(|checkpoint| checkpoint.branch_id.as_ref() == Some(&branch.id)).map(|checkpoint| checkpoint.id.clone()).collect(),
        is_active: active_branch == Some(&branch.id),
    };
    CheckpointTimeline {
        success: true,
        checkpoints: listed.iter().map(item).collect(),
        branches: branches.iter().enumerate().map(line).collect(),
        active_branch_id: active_branch.map(String::from),
    }
}

/// A row of the list, as the pages of 2.x read it.
#[skip_serializing_none]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row<'a> {
    id: &'a str,
    description: &'a str,
    date_created: String,
    workspace_path: Option<&'a str>,
    message_id: Option<&'a str>,
    session_id: Option<&'a str>,
    conversation_context: Option<&'a crate::model::ConversationContext>,
    pinned: bool,
    tags: &'a [String],
    changed_paths: &'a [String],
    file_stats: Stats,
}

#[derive(Serialize)]
struct Stats {
    total: usize,
    created: usize,
    deleted: usize,
    modified: usize,
}

/// A page of the list. `workspace_folders` and `active_workspace_path` are left to the caller.
pub fn page(history: &[Checkpoint], query: &ListCheckpoints) -> anyhow::Result<CheckpointPage> {
    let listed = listed(history);
    let session = query.session_id.as_deref().filter(|_| query.this_session_only == Some(true)).unwrap_or_default();
    let is_found = |checkpoint: &&&Checkpoint| matches_session(checkpoint, session) && matches_query(checkpoint, query.query.as_deref().unwrap_or_default());
    let found: Vec<&&Checkpoint> = listed.iter().filter(is_found).collect();
    let (offset, limit) = (query.offset.unwrap_or(0), query.limit.filter(|limit| *limit > 0).unwrap_or(PAGE_SIZE));
    let row = |checkpoint: &&&Checkpoint| {
        let stats = checkpoint.file_stats.unwrap_or_default();
        serde_json::to_value(Row {
            id: &checkpoint.id,
            description: &checkpoint.description,
            date_created: checkpoint.created.to_string(),
            workspace_path: checkpoint.workspace_path.as_deref(),
            message_id: checkpoint.message_id.as_deref(),
            session_id: session_id(checkpoint),
            conversation_context: checkpoint.conversation_context.as_ref(),
            pinned: checkpoint.is_pinned(),
            tags: checkpoint.tags.as_deref().unwrap_or_default(),
            changed_paths: searchable_paths(checkpoint),
            file_stats: Stats { total: stats.total, created: stats.created, deleted: stats.deleted, modified: stats.modified },
        })
    };
    let checkpoints = found.iter().skip(offset).take(limit).map(row).collect::<Result<Vec<_>, _>>()?;
    let entry = |checkpoint: &&Checkpoint| CompareCatalogEntry {
        id: checkpoint.id.clone(),
        description: checkpoint.description.clone(),
        date_created: checkpoint.created.to_string(),
    };
    Ok(CheckpointPage {
        has_more: offset + checkpoints.len() < found.len(),
        checkpoints,
        total: count(found.len()),
        offset: count(offset),
        limit: count(limit),
        compare_catalog: listed.iter().take(COMPARE_CATALOG_LIMIT).map(entry).collect(),
        ..CheckpointPage::default()
    })
}

impl Engine {
    /// The graph of the folder with what is in progress.
    pub fn graph(&self, query: &CheckpointGraphGet) -> CheckpointGraph {
        let history = self.history();
        let (branches, active, detached) = {
            let state = self.state();
            (state.branches.clone(), state.active().map(|branch| branch.id.clone()), state.detached.clone())
        };
        let own: Vec<String> = active.iter().cloned().collect();
        let branch_ids = if query.active_branch_only == Some(true) { Some(own.as_slice()) } else { query.branch_ids.as_deref() };
        let asked = GraphQuery { active_branch: active.as_deref(), detached: detached.as_ref(), limit: query.limit, branch_ids };
        let mut graph = graph(&history, &branches, asked);
        // The index has only the number of renamed files. 2.x never found their old names here.
        let renamed: HashSet<&str> =
            history.iter().filter(|own| own.file_stats.is_some_and(|stats| stats.renamed.unwrap_or(0) > 0)).map(|own| own.id.as_str()).collect();
        for node in graph.nodes.iter_mut().filter(|node| renamed.contains(node.id.as_str())) {
            match self.load(&node.id) {
                Ok(manifest) => node.renamed_from = Some(renamed_from(&manifest.file_snapshots)).filter(|names| !names.is_empty()),
                Err(error) => LOG.warn(format!("Cannot read the renamed files of {}: {error}", node.id)),
            }
        }
        graph.stash_count = Some(count(self.stashes().len()));
        graph.merge_in_progress = self.merge_state().map(|state| MergeInProgress {
            operation: state.operation.name().into(),
            source_name: state.source_name,
            target_name: state.target_name,
            conflict_paths: state.conflict_paths,
        });
        graph.bisect_in_progress = self.bisect().map(|state| BisectInProgress {
            current_id: state.current,
            remaining: count(state.remaining.len()),
            first_bad_id: state.first_bad_id,
        });
        graph
    }

    pub fn timeline(&self, limit: Option<usize>) -> CheckpointTimeline {
        let history = self.history();
        let state = self.state();
        timeline(&history, &state.branches, state.active().map(|branch| branch.id.as_str()), limit)
    }

    /// How many checkpoints the pages show.
    pub fn listable_count(&self) -> usize {
        self.history().iter().filter(|checkpoint| is_listable(checkpoint)).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Workspace, fixture};
    use serde_json::{Value, json};

    fn checkpoint(value: Value) -> Checkpoint {
        serde_json::from_value(value).unwrap()
    }

    /// Without what is not set: 2.x writes `null` for some, and leaves out others.
    fn set(value: &Value) -> Value {
        match value {
            Value::Object(object) => object.iter().filter(|(_, value)| !value.is_null()).map(|(key, value)| (key.clone(), set(value))).collect(),
            Value::Array(list) => list.iter().map(set).collect(),
            other => other.clone(),
        }
    }

    #[test]
    fn graphs_and_timelines_are_those_of_2_x() {
        let saved = fixture("graph-2x.json");
        let history: Vec<Checkpoint> = serde_json::from_value(saved["history"].clone()).unwrap();
        let branches = super::super::branch::parse_all(Some(&saved["branches"]));
        for case in saved["graphs"].as_array().unwrap() {
            let query = &case["query"];
            let detached = super::super::branch::parse_detached(query.get("detachedFrom"));
            let branch_ids: Option<Vec<String>> = serde_json::from_value(query["branchIds"].clone()).unwrap();
            let asked = GraphQuery {
                active_branch: query["activeBranchId"].as_str(),
                detached: detached.as_ref(),
                limit: query["limit"].as_i64().map(|limit| limit.max(0) as usize),
                branch_ids: branch_ids.as_deref(),
            };
            assert_eq!(set(&serde_json::to_value(graph(&history, &branches, asked)).unwrap()), set(&case["graph"]), "{query}");
        }
        let mut own = set(&serde_json::to_value(timeline(&history, &branches, Some("br_feature"), Some(6))).unwrap());
        own.as_object_mut().unwrap().remove("success");
        let mut theirs = set(&saved["timeline"]);
        // Two of the same time are in the order of the history there, which is by chance.
        theirs["checkpoints"].as_array_mut().unwrap().swap(0, 1);
        assert_eq!(own, theirs);
        for search in saved["searches"].as_array().unwrap() {
            let query = search["query"].as_str().unwrap();
            let found: Vec<&String> = history.iter().filter(|own| matches_query(own, query)).map(|own| &own.id).collect();
            assert_eq!(json!(found), search["ids"], "{query}");
        }
    }

    #[test]
    fn the_kind_comes_from_tags_roles_names_and_forks() {
        let branches = [Branch { base_checkpoint_id: "cp_fork".into(), parent_branch_id: Some("br_main".into()), ..Branch::default() }];
        for (value, kind) in [
            (json!({"id": "a", "tags": ["merge"]}), "merge"),
            (json!({"id": "a", "conversationContext": {"role": "agent-turn"}}), "ai"),
            (json!({"id": "a", "messageId": "auto-1"}), "auto"),
            (json!({"id": "a", "description": "Auto: Periodic checkpoint"}), "auto"),
            (json!({"id": "cp_fork"}), "branch-point"),
            (json!({"id": "a"}), "manual"),
        ] {
            assert_eq!(Kind::of(&checkpoint(value.clone()), &branches).as_str(), kind, "{value}");
        }
    }

    #[test]
    fn a_session_keeps_the_checkpoints_of_nobody() {
        let [own, other, nobody] =
            ["s1", "s2", ""].map(|id| Checkpoint { session_id: Some(id.into()).filter(|id: &String| !id.is_empty()), ..Checkpoint::default() });
        assert_eq!([&own, &other, &nobody].map(|checkpoint| matches_session(checkpoint, "s1")), [true, false, true]);
        assert!(matches_session(&other, ""));
    }

    #[test]
    fn a_page_has_a_part_of_what_was_found() {
        let history: Vec<Checkpoint> = (0..500)
            .map(|n| checkpoint(json!({"id": format!("cp_{n:03}"), "description": if n % 2 == 0 { "even" } else { "odd" }, "created": format!("2026-08-17T00:00:00.{n:03}Z")})))
            .collect();
        let ask = |query: ListCheckpoints| page(&history, &query).unwrap();
        let first = ask(ListCheckpoints::default());
        assert_eq!((first.checkpoints.len(), first.total, first.limit, first.has_more, first.compare_catalog.len()), (50, 500, 50, true, 500));
        assert_eq!(
            (&first.checkpoints[0]["id"], &first.checkpoints[0]["fileStats"]["total"], &first.checkpoints[0]["tags"]),
            (&json!("cp_499"), &json!(0), &json!([]))
        );
        let last = ask(ListCheckpoints { offset: Some(450), limit: Some(0), ..ListCheckpoints::default() });
        assert_eq!((last.checkpoints.len(), last.has_more, &last.checkpoints[49]["id"]), (50, false, &json!("cp_000")));
        let found = ask(ListCheckpoints { query: Some(" EVEN ".into()), limit: Some(3), ..ListCheckpoints::default() });
        assert_eq!((found.checkpoints.len(), found.total, found.compare_catalog.len()), (3, 250, 500));
        assert_eq!(ask(ListCheckpoints { offset: Some(900), ..ListCheckpoints::default() }).checkpoints.len(), 0);
    }

    #[test]
    fn a_range_of_the_list_can_be_selected() {
        let ids = ["a", "b", "c", "d"].map(String::from);
        let select = |from: &str, to: &str| select_range(&ids, &from.into(), &to.into()).concat();
        assert_eq!([select("b", "d"), select("d", "b"), select("x", "c"), select("x", "y")], ["bcd", "bcd", "c", ""]);
    }

    #[test]
    fn the_graph_names_renamed_files_and_what_is_in_progress() {
        let ws = Workspace::new(&[("a.ts", "one\ntwo\nthree\n")]);
        let first = ws.checkpoint("first");
        ws.remove("a.ts");
        ws.write("b.ts", "one\ntwo\nthree\n");
        let second = ws.checkpoint("second");
        assert!(ws.engine.set_label(&second, Some("Rename a.ts")).unwrap());
        ws.write("b.ts", "unsaved");
        ws.engine.push_stash(None).unwrap();
        let graph = ws.engine.graph(&CheckpointGraphGet::default());
        assert_eq!(graph.nodes.iter().map(|node| node.id.as_str()).collect::<Vec<_>>(), [second.as_str(), &first]);
        assert_eq!((graph.nodes[0].description.as_str(), &graph.nodes[0].renamed_from), ("Rename a.ts", &Some([("b.ts".into(), "a.ts".into())].into())));
        assert_eq!((graph.stash_count, graph.head_checkpoint_id, graph.nodes[1].renamed_from.clone()), (Some(1), Some(second.clone()), None));
        let branch = ws.engine.create_branch("feature", &first, "").unwrap();
        let only = |ids: Vec<String>| ws.engine.graph(&CheckpointGraphGet { branch_ids: Some(ids), ..CheckpointGraphGet::default() }).nodes.len();
        assert_eq!((only(vec![]), only(vec![branch.id])), (0, 1));
        assert_eq!(ws.engine.graph(&CheckpointGraphGet { active_branch_only: Some(true), ..CheckpointGraphGet::default() }).nodes.len(), 1);
        assert_eq!((ws.engine.timeline(Some(1)).checkpoints.len(), ws.engine.listable_count()), (1, 2));
    }
}
