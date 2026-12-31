// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `brain_summary_tree`: summaries that point at the memories below them (MEM-05, MEM-24, MEM-53).
//!
//! A row is a `leaf`, which names a memory, or a `node` with the summary of its children. Two kinds of trees live here: the
//! summary of a session or of a distilled fact with its sources, and the branched tree of each session that retrieval walks,
//! whose root has the text `tree-root:<session>`. A summary never replaces the content of a memory. The sketches of the nodes
//! are written with every leaf; only the summary text may lag. This module has what every writer needs; the tree of a session
//! grows in `summary_tree.rs`, and searching it belongs to retrieval.

use super::row::Blob;
use super::{Db, list};
use crate::text::sketch::{Bloom, TermCounts, parse_leaf_terms, terms};
use crate::types::{MemoryKind, MemoryRef};
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::js;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const ROOT: &str = "tree-root:";
const NODE_TEXT_MAX: usize = 2000;
const LEAF_TEXT_MAX: usize = 400;
const DIGEST_LINE_MAX: usize = 160;

/// `estimateSummaryTokens`: a quarter of the length, at least 1.
pub fn estimate_tokens(text: &str) -> i64 {
    js::len(text).div_ceil(4).max(1) as i64
}

// ── summary_of ────────────────────────────────────────────────────────────

/// The `summary_of` column of a summary; `None` without sources.
pub fn sources_json(sources: &[MemoryRef]) -> Result<Option<String>> {
    let sources: Vec<&MemoryRef> = sources.iter().filter(|source| source.id > 0).collect();
    Ok(if sources.is_empty() { None } else { Some(js::stringify(&sources)?) })
}

/// Reads a `summary_of` column. A bare number is a turn, as sleep wrote it once.
pub fn parse_sources(json: Option<&str>) -> Vec<MemoryRef> {
    let whole = |value: &Value| match value {
        Value::Number(number) => number.as_f64().map(|number| number as i64),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    };
    let items: Vec<Value> = json.and_then(|json| serde_json::from_str(json).ok()).unwrap_or_default();
    let source = |item: &Value| match item {
        Value::Object(object) => {
            let kind = if object.get("type").and_then(Value::as_str) == Some("semantic") { MemoryKind::Semantic } else { MemoryKind::Episodic };
            Some(MemoryRef { kind, id: whole(object.get("id")?)? })
        }
        item => whole(item).map(MemoryRef::episodic),
    };
    items.iter().filter_map(source).filter(|source| source.id > 0).collect()
}

// ── Rows ──────────────────────────────────────────────────────────────────

/// A child of a node.
#[derive(Clone, Debug, PartialEq)]
pub struct Child {
    pub id: i64,
    /// The memory of a leaf; `None` for a node.
    pub leaf: Option<MemoryRef>,
    pub text: String,
}

/// The children of a node, in the order they came.
pub fn children(db: &Db, node_id: i64) -> Result<Vec<Child>> {
    let rows: Vec<(i64, String, Option<MemoryKind>, i64, String)> = db
        .rows("SELECT id, kind, leaf_type, CAST(COALESCE(leaf_id, '0') AS INTEGER), text FROM brain_summary_tree WHERE parent_id = ? ORDER BY id", [node_id])?;
    let child = |(id, kind, leaf_type, leaf_id, text): (i64, String, Option<MemoryKind>, i64, String)| {
        let leaf = (kind == "leaf").then(|| MemoryRef { kind: leaf_type.unwrap_or(MemoryKind::Episodic), id: leaf_id });
        Child { id, leaf, text }
    };
    Ok(rows.into_iter().map(child).collect())
}

pub fn parent_of(db: &Db, id: i64) -> Result<Option<i64>> {
    Ok(db.value("SELECT parent_id FROM brain_summary_tree WHERE id = ?", [id])?.filter(|parent: &i64| *parent > 0))
}

/// `node_id` and every node above it. A cycle in a damaged tree ends the walk.
pub fn path_up(db: &Db, node_id: i64) -> Result<Vec<i64>> {
    let mut path = Vec::new();
    let mut current = Some(node_id).filter(|id| *id > 0);
    while let Some(id) = current.filter(|id| !path.contains(id)) {
        if !db.exists("SELECT 1 FROM brain_summary_tree WHERE id = ?", [id])? {
            break;
        }
        path.push(id);
        current = parent_of(db, id)?;
    }
    Ok(path)
}

/// The leaves under each root, as of the last row that the table had.
#[derive(Default)]
pub(super) struct LeafCounts {
    last_row: i64,
    by_root: HashMap<i64, i64>,
}

/// How many leaves are below these roots. The counts are kept between questions, because a search only needs them to size
/// itself; erased leaves still count.
pub fn count_leaves(db: &Db, roots: &[i64]) -> Result<usize> {
    let last_row = db.count("SELECT seq FROM sqlite_sequence WHERE name = 'brain_summary_tree'", [])?;
    let mut known = db.leaf_counts.borrow_mut();
    if last_row != known.last_row {
        // Only the trees that got new rows are counted again.
        let new: Vec<i64> = db.values("SELECT DISTINCT COALESCE(parent_id, id) FROM brain_summary_tree WHERE id > ? LIMIT 1000", [known.last_row])?;
        if last_row < known.last_row || new.len() == 1000 {
            known.by_root.clear();
        } else if !known.by_root.is_empty() {
            for id in new {
                if let Some(root) = path_up(db, id)?.last() {
                    known.by_root.remove(root);
                }
            }
        }
        known.last_row = last_row;
    }
    let mut total = 0;
    for root in roots {
        let count = match known.by_root.get(root) {
            Some(count) => *count,
            // Joined to the table a second time, SQLite would index the whole table anew for each root.
            None => db.count(
                "WITH RECURSIVE below(id, kind) AS (
                   SELECT id, kind FROM brain_summary_tree WHERE id = ?
                   UNION ALL SELECT c.id, c.kind FROM below JOIN brain_summary_tree c ON c.parent_id = below.id WHERE below.kind = 'node'
                 )
                 SELECT COUNT(*) FROM below WHERE kind = 'leaf'",
                [root],
            )?,
        };
        known.by_root.insert(*root, count);
        total += count as usize;
    }
    Ok(total)
}

/// Those of `sources` that are no leaf yet, each once.
fn unlinked(db: &Db, sources: Vec<(MemoryRef, String)>) -> Result<Vec<(MemoryRef, String)>> {
    let mut linked: HashSet<MemoryRef> = HashSet::new();
    for kind in [MemoryKind::Semantic, MemoryKind::Episodic] {
        let ids = sources.iter().filter(|(source, _)| source.kind == kind).map(|(source, _)| source.id.to_string());
        let found: Vec<i64> = db.values(
            "SELECT CAST(leaf_id AS INTEGER) FROM brain_summary_tree WHERE kind = 'leaf' AND leaf_type = ? AND leaf_id IN (SELECT value FROM json_each(?))",
            (kind, list(ids)),
        )?;
        linked.extend(found.into_iter().map(|id| MemoryRef { kind, id }));
    }
    Ok(sources.into_iter().filter(|(source, _)| source.id > 0 && linked.insert(*source)).collect())
}

fn add_leaf(db: &Db, parent_id: i64, source: MemoryRef, text: &str) -> Result<()> {
    let text = js::truncate(text, LEAF_TEXT_MAX);
    db.run(
        "INSERT INTO brain_summary_tree (parent_id, kind, leaf_type, leaf_id, text, token_count) VALUES (?, 'leaf', ?, ?, ?, ?)",
        (parent_id, source.kind, source.id.to_string(), text, estimate_tokens(text)),
    )?;
    Ok(())
}

/// Adds a summary with a leaf for each source that has none (`writeSummaryPointer`). `None` when all of them have one, so
/// writing it again does nothing; else the node and the number of its leaves.
pub fn add_summary(db: &Db, text: &str, sources: Vec<(MemoryRef, String)>) -> Result<Option<(i64, usize)>> {
    db.atomic(|| {
        let sources = unlinked(db, sources)?;
        if sources.is_empty() {
            return Ok(None);
        }
        let node = add_node(db, text)?;
        for (source, text) in &sources {
            add_leaf(db, node, *source, text)?;
        }
        Ok(Some((node, sources.len())))
    })
}

fn add_node(db: &Db, text: &str) -> Result<i64> {
    db.insert("INSERT INTO brain_summary_tree (kind, text, token_count) VALUES ('node', ?, ?)", (text, estimate_tokens(text)))
}

fn set_text(db: &Db, id: i64, text: &str) -> Result<()> {
    db.run("UPDATE brain_summary_tree SET text = ?, token_count = ? WHERE id = ?", (text, estimate_tokens(text), id))?;
    Ok(())
}

/// Writes the summary of a session and points the session at its node, whose leaves are its turns.
pub fn set_session_summary(db: &Db, session_id: &str, text: &str) -> Result<()> {
    db.atomic(|| {
        let node: Option<i64> =
            db.value("SELECT t.id FROM brain_sessions s JOIN brain_summary_tree t ON t.id = s.summary_node_id WHERE s.id = ?", [session_id])?;
        let turns: Vec<(i64, String)> = db.rows("SELECT id, content FROM brain_episodic WHERE session_id = ? ORDER BY id", [session_id])?;
        let turns: Vec<(MemoryRef, String)> = turns.into_iter().map(|(id, text)| (MemoryRef::episodic(id), text)).collect();
        let node = match node {
            Some(node) => {
                set_text(db, node, text)?;
                for (turn, text) in unlinked(db, turns)? {
                    add_leaf(db, node, turn, &text)?;
                }
                Some(node)
            }
            None if turns.is_empty() => Some(add_node(db, text)?),
            None => add_summary(db, text, turns)?.map(|(node, _)| node),
        };
        if let Some(node) = node {
            db.run("UPDATE brain_sessions SET summary_node_id = ? WHERE id = ?", (node, session_id))?;
        }
        Ok(())
    })
}

// ── Text of the nodes ─────────────────────────────────────────────────────

/// The text of the root of a session's branched tree; the summary follows on the next line.
pub fn root_text(session_id: &str) -> String {
    format!("{ROOT}{session_id}")
}

/// The session whose branched tree a text is the root of.
pub fn session_of_root(text: &str) -> Option<&str> {
    text.strip_prefix(ROOT).map(|rest| rest.split('\n').next().unwrap_or_default())
}

/// A line per child.
pub fn digest(db: &Db, node_id: i64) -> Result<String> {
    let lines: Vec<String> = children(db, node_id)?
        .iter()
        .map(|child| {
            let words: Vec<&str> = child.text.split(js::is_space).filter(|word| !word.is_empty()).collect();
            js::truncate(&words.join(" "), DIGEST_LINE_MAX).to_owned()
        })
        .filter(|line| !line.is_empty())
        .collect();
    Ok(js::truncate(&lines.join("\n"), NODE_TEXT_MAX).to_owned())
}

/// Writes the text of a node from its children. The root of a session's branched tree keeps the line that names the session.
/// (2.x gave every root such a line, so a distilled summary that lost a source became the tree of a session without a name.)
pub fn refresh_text(db: &Db, node_id: i64) -> Result<()> {
    let text: Option<String> = db.value("SELECT text FROM brain_summary_tree WHERE id = ? AND kind = 'node'", [node_id])?;
    let Some(text) = text else { return Ok(()) };
    let digest = digest(db, node_id)?;
    match session_of_root(&text) {
        Some(session) => set_text(db, node_id, js::truncate(&format!("{}\n{digest}", root_text(session)), NODE_TEXT_MAX)),
        None => set_text(db, node_id, &digest),
    }
}

/// Refreshes the text of a node and of every node above it.
pub fn refresh_text_up(db: &Db, node_id: i64) -> Result<()> {
    path_up(db, node_id)?.into_iter().try_for_each(|id| refresh_text(db, id))
}

// ── Sketches (MEM-53) ─────────────────────────────────────────────────────

/// The `sketch_terms` of a leaf, from the full text of its memory.
pub fn leaf_terms_json(text: &str) -> Result<String> {
    Ok(js::stringify(&terms(text))?)
}

/// The terms of a leaf: the stored ones, or those of its text on a row from before the sketches.
fn terms_of_leaf(stored: Option<&str>, text: &str) -> Vec<String> {
    let stored = parse_leaf_terms(stored);
    if stored.is_empty() { terms(text) } else { stored }
}

fn set_sketch(db: &Db, node_id: i64, bloom: &Bloom, counts: &TermCounts) -> Result<()> {
    db.run("UPDATE brain_summary_tree SET sketch_bloom = ?, sketch_terms = ? WHERE id = ?", (bloom.as_bytes(), counts.to_json()?, node_id))?;
    Ok(())
}

/// Merges the terms of a new leaf into `node_id` and every node above. A node without a sketch is built from what is below.
pub fn add_terms_up(db: &Db, node_id: i64, terms: &[String]) -> Result<()> {
    for id in path_up(db, node_id)? {
        let row: Option<(Blob, Option<String>)> = db.row("SELECT sketch_bloom, sketch_terms FROM brain_summary_tree WHERE id = ?", [id])?;
        let (Blob(bloom), counts) = row.unwrap_or((Blob(None), None));
        match bloom.and_then(Bloom::from_bytes) {
            None => rebuild_sketches(db, id)?,
            Some(mut bloom) => {
                terms.iter().for_each(|term| bloom.add(term));
                let mut counts = TermCounts::parse(counts.as_deref());
                counts.add(terms.iter().map(String::as_str));
                set_sketch(db, id, &bloom, &counts)?;
            }
        }
    }
    Ok(())
}

/// Computes every sketch from `node_id` down out of the leaves.
pub fn rebuild_sketches(db: &Db, node_id: i64) -> Result<()> {
    db.atomic(|| rebuild_below(db, node_id, &mut HashSet::new()).map(|_| ()))
}

/// The count of leaves per term, and the height of the node.
fn rebuild_below(db: &Db, node_id: i64, seen: &mut HashSet<i64>) -> Result<(IndexMap<String, f64>, u32)> {
    let rows: Vec<(i64, String, String, Option<String>)> =
        db.rows("SELECT id, kind, text, sketch_terms FROM brain_summary_tree WHERE parent_id = ? ORDER BY id", [node_id])?;
    let mut counts: IndexMap<String, f64> = IndexMap::new();
    let mut height = 0;
    seen.insert(node_id);
    for (id, kind, text, stored) in rows {
        if kind != "node" {
            for term in terms_of_leaf(stored.as_deref(), &text) {
                *counts.entry(term).or_default() += 1.0;
            }
        } else if !seen.contains(&id) {
            let (below, height_below) = rebuild_below(db, id, seen)?;
            height = height.max(height_below + 1);
            for (term, count) in below {
                *counts.entry(term).or_default() += count;
            }
        }
    }
    let mut bloom = Bloom::for_height(height);
    counts.keys().for_each(|term| bloom.add(term));
    set_sketch(db, node_id, &bloom, &TermCounts::from_entries(counts.clone().into_iter()))?;
    Ok((counts, height))
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct StaleSketch {
    pub leaf_tree_id: i64,
    pub node_id: i64,
    /// `missing` or `term_absent`.
    pub reason: &'static str,
}

/// MEM-54: every node above one of the newest leaves must have the terms of the leaf, else a write reached the tree without
/// its sketch. Returns how many leaves were looked at and what is stale.
pub fn stale_sketches(db: &Db, limit: i64) -> Result<(usize, Vec<StaleSketch>)> {
    let leaves: Vec<(i64, i64, String, Option<String>)> =
        db.rows("SELECT id, COALESCE(parent_id, 0), text, sketch_terms FROM brain_summary_tree WHERE kind = 'leaf' ORDER BY id DESC LIMIT ?", [limit.max(1)])?;
    let checked = leaves.len();
    let mut stale = Vec::new();
    for (leaf_tree_id, parent_id, text, stored) in leaves {
        let mut terms = terms_of_leaf(stored.as_deref(), &text);
        terms.truncate(20);
        for node_id in path_up(db, parent_id)? {
            let bloom: Option<Blob> = db.value("SELECT sketch_bloom FROM brain_summary_tree WHERE id = ?", [node_id])?;
            let reason = match bloom.and_then(|Blob(bytes)| bytes).and_then(Bloom::from_bytes) {
                None => "missing",
                Some(bloom) if terms.iter().any(|term| !bloom.has(term)) => "term_absent",
                Some(_) => continue,
            };
            stale.push(StaleSketch { leaf_tree_id, node_id, reason });
            break;
        }
    }
    Ok((checked, stale))
}

// ── Erasure (MEM-73) ──────────────────────────────────────────────────────

/// Blanks the leaves of erased memories and writes every node above them again from the children that are left. The leaf
/// itself stays and points at the tombstone.
pub fn regenerate_without(db: &Db, kind: MemoryKind, ids: &[i64]) -> Result<usize> {
    let leaves: Vec<(i64, i64)> = db.rows(
        "SELECT id, COALESCE(parent_id, 0) FROM brain_summary_tree
          WHERE kind = 'leaf' AND leaf_type = ? AND leaf_id IN (SELECT CAST(value AS TEXT) FROM json_each(?))",
        (kind, list(ids)),
    )?;
    // All leaves first: a node is written once with what is left, however many of its leaves went.
    for (leaf, _) in &leaves {
        db.run("UPDATE brain_summary_tree SET text = '', token_count = 0, sketch_terms = '[]' WHERE id = ?", [leaf])?;
    }
    let parents: HashSet<i64> = leaves.iter().map(|(_, parent)| *parent).collect();
    let mut roots = HashSet::new();
    for parent in parents {
        refresh_text_up(db, parent)?;
        roots.extend(path_up(db, parent)?.last().copied());
    }
    for root in roots {
        rebuild_sketches(db, root)?;
    }
    Ok(leaves.len())
}

/// Writes the nodes again that lost their text to an erasure while they were in a snapshot.
pub fn fill_blank_nodes(db: &Db) -> Result<()> {
    let blank: Vec<i64> = db.values(
        "SELECT id FROM brain_summary_tree
          WHERE kind = 'node' AND sketch_bloom IS NULL AND (text = '' OR (text LIKE ? AND instr(text, char(10)) = 0))",
        [format!("{ROOT}%")],
    )?;
    let mut roots = HashSet::new();
    for node in blank {
        refresh_text_up(db, node)?;
        roots.extend(path_up(db, node)?.last().copied());
    }
    roots.into_iter().try_for_each(|root| rebuild_sketches(db, root))
}
