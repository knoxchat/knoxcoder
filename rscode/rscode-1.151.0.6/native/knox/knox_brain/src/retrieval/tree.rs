// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Searching the branched trees of the sessions (MEM-24): a channel over the same memories, not more of them.
//!
//! A search goes down from the roots and keeps the best few nodes of each level. A node is scored by its text and by its
//! sketch, which knows every word below it. With fewer leaves than a node may have children there is nothing to route, and
//! the channel is silent. How often the beam drops the way to a right answer (ε_B, MEM-42) is measured on request. The trees
//! grow in `summary_tree.rs`.

use crate::entity_names::name_like_tokens;
use crate::project::ProjectScope;
use crate::store::tree::{estimate_tokens, root_text, session_of_root};
use crate::store::{Blob, Db, episodic, list, sessions, tree};
use crate::summary_tree::{self, branching};
use crate::text::sketch::{self, Bloom, TermCounts, parse_leaf_terms};
use crate::text::words::{jaccard, word_set};
use crate::types::{EpisodicMemory, MemoryKind, MemoryRef};
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::js;
use std::cmp::Ordering;
use std::collections::HashSet;

/// Most conversations that one search goes into (FIX-31): all whose sketch has a word of the question, up to this.
const ROOTS_MAX: usize = 16;
const DEPTH_MAX: usize = 16;
const QUERY_TERMS_MAX: usize = 32;
const NAME_BONUS: f64 = 0.25;
const NODE_TEXT_MAX: usize = 2000;
const TURN_LINE_MAX: usize = 160;
const OVERFLOW_TURNS: i64 = 1000;
/// What ε_B is while the tree is silent.
pub const FLAT: &str = "n/a — flat FTS";

/// `tree_beam_B`, B.
pub fn beam_width(db: &Db) -> usize {
    Some(db.config().tree_beam_b).filter(|beam| beam.is_finite() && *beam >= 1.0).map_or(4, |beam| beam as usize)
}

/// Most nodes that a search looks at: O(B · b · log_b n).
fn visits_max(beam: usize, branching: usize, leaves: usize) -> usize {
    let levels = ((leaves.max(branching) as f64).ln() / (branching as f64).ln()).ceil() as usize;
    beam * branching * levels.max(1)
}

/// A question, taken apart once for all nodes.
struct Question {
    words: HashSet<String>,
    names: Vec<String>,
    terms: Vec<String>,
}

impl Question {
    fn new(text: &str) -> Self {
        let mut terms = sketch::terms(text);
        terms.truncate(QUERY_TERMS_MAX);
        let names = name_like_tokens(text).into_iter().map(str::to_lowercase).filter(|name| js::len(name) >= 3).collect();
        Self { words: word_set(text), names, terms }
    }

    /// The words and names that a text has (`scoreTreeText`).
    fn score_text(&self, text: &str) -> f64 {
        let lower = text.to_lowercase();
        let names = self.names.iter().filter(|name| lower.contains(*name)).count();
        jaccard(&self.words, &word_set(text)) + names as f64 * NAME_BONUS
    }

    /// The text or the sketch, whichever fits better: a word deep in a leaf is in no text above it.
    fn score(&self, row: &Row) -> f64 {
        let text = self.score_text(&row.text);
        if self.terms.is_empty() {
            return text;
        }
        match (&row.leaf, &row.bloom) {
            (Some(_), _) => text.max(sketch::leaf_score(&self.terms, &parse_leaf_terms(row.terms.as_deref()))),
            (None, Some(bloom)) => text.max(sketch::node_score(&self.terms, Some(bloom), &TermCounts::parse(row.terms.as_deref()))),
            (None, None) => text,
        }
    }
}

struct Row {
    id: i64,
    leaf: Option<MemoryRef>,
    text: String,
    bloom: Option<Bloom>,
    terms: Option<String>,
}

const COLUMNS: &str = "id, kind, leaf_type, CAST(COALESCE(leaf_id, '0') AS INTEGER), text, sketch_bloom, sketch_terms";
type Columns = (i64, String, Option<MemoryKind>, i64, String, Blob, Option<String>);

impl From<Columns> for Row {
    fn from((id, kind, leaf_type, leaf_id, text, Blob(bloom), terms): Columns) -> Self {
        let leaf = (kind == "leaf").then(|| MemoryRef { kind: leaf_type.unwrap_or(MemoryKind::Episodic), id: leaf_id });
        Self { id, leaf, text, bloom: bloom.and_then(Bloom::from_bytes), terms }
    }
}

/// What to search.
#[derive(Clone, Debug, Default)]
pub struct BeamSearch<'a> {
    pub query: &'a str,
    /// The conversations; `None` for all.
    pub sessions: Option<Vec<&'a str>>,
    pub facts_only: bool,
    pub limit: usize,
    /// The right answers, to measure ε_B.
    pub relevant: &'a [MemoryRef],
}

impl<'a> BeamSearch<'a> {
    /// `session_id` is in the scope even before its row is.
    pub fn new(query: &'a str, scope: &'a ProjectScope, session_id: Option<&'a str>) -> Self {
        let session_id = session_id.filter(|id| !id.is_empty());
        let mut sessions: Option<Vec<&str>> = scope.sessions.as_ref().map(|sessions| sessions.iter().map(String::as_str).collect());
        if let Some(id) = session_id.filter(|id| sessions.as_ref().is_none_or(|sessions| !sessions.contains(id))) {
            sessions.get_or_insert_default().push(id);
        }
        Self { query, sessions, facts_only: false, limit: 50, relevant: &[] }
    }
}

/// How often the beam dropped the way to a right answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BeamMiss {
    pub opportunities: usize,
    pub misses: usize,
    /// Level, opportunities and misses (MEM-77).
    pub levels: Vec<(usize, usize, usize)>,
}

impl BeamMiss {
    /// ε_B; `None` when no right answer is in the tree.
    pub fn rate(&self) -> Option<f64> {
        (self.opportunities > 0).then(|| self.misses as f64 / self.opportunities as f64)
    }

    fn note(&mut self, level: usize, opportunities: usize, misses: usize) {
        if opportunities > 0 {
            self.opportunities += opportunities;
            self.misses += misses;
            self.levels.push((level, opportunities, misses));
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BeamHits {
    /// Best first.
    pub hits: Vec<(MemoryRef, f64)>,
    /// Whether the trees have leaves enough to be searched.
    pub ready: bool,
    pub leaves: usize,
    pub visited: usize,
    /// With right answers to look for that are in a tree.
    pub miss: Option<BeamMiss>,
}

fn best_first(a: (f64, i64), b: (f64, i64)) -> Ordering {
    b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal).then(a.1.cmp(&b.1))
}

/// The roots of the trees in scope.
fn roots(db: &Db, sessions: Option<&[&str]>) -> Result<Vec<i64>> {
    let rows: Vec<(i64, String)> =
        db.rows("SELECT id, text FROM brain_summary_tree WHERE parent_id IS NULL AND kind = 'node' AND text LIKE 'tree-root:%' ORDER BY id", [])?;
    let allowed: Option<HashSet<&str>> = sessions.map(|sessions| sessions.iter().copied().collect());
    let in_scope = |text: &str| session_of_root(text).is_some_and(|session| allowed.as_ref().is_none_or(|allowed| allowed.contains(session)));
    Ok(rows.into_iter().filter(|(_, text)| in_scope(text)).map(|(id, _)| id).collect())
}

/// Goes down the trees and returns the leaves it finds (`beamSearchTree`).
pub fn search(db: &Db, search: &BeamSearch<'_>) -> Result<BeamHits> {
    if js::trim(search.query).is_empty() {
        return Ok(BeamHits::default());
    }
    let (branching, width) = (branching(db), beam_width(db));
    let roots = roots(db, search.sessions.as_deref())?;
    let leaves = tree::count_leaves(db, &roots)?;
    if leaves < branching {
        return Ok(BeamHits { leaves, ..BeamHits::default() });
    }
    let question = Question::new(search.query);
    let mut paths = Paths::load(db, search.relevant)?;

    let mut beam: Vec<(f64, i64)> = Vec::with_capacity(roots.len());
    db.each(&format!("SELECT {COLUMNS} FROM brain_summary_tree WHERE id IN (SELECT value FROM json_each(?))"), [list(&roots)], |row: Columns| {
        let row = Row::from(row);
        beam.push((question.score(&row), row.id));
    })?;
    beam.sort_by(|a, b| best_first(*a, *b));
    let matching = beam.iter().filter(|(score, _)| *score > 0.0).count();
    beam.truncate(width.max(matching.min(ROOTS_MAX)));
    let mut beam: Vec<i64> = beam.into_iter().map(|(_, id)| id).collect();
    let visits_max = visits_max(width.max(beam.len()), branching, leaves);
    paths.check_roots(&beam);

    let mut visited: HashSet<i64> = beam.iter().copied().collect();
    let mut found: IndexMap<MemoryRef, f64> = IndexMap::new();
    for depth in 0..DEPTH_MAX {
        if beam.is_empty() || visited.len() >= visits_max {
            break;
        }
        let mut candidates: Vec<(f64, i64, Option<MemoryRef>)> = Vec::new();
        for node in &beam {
            if visited.len() >= visits_max {
                break;
            }
            let children: Vec<Columns> = db.rows(&format!("SELECT {COLUMNS} FROM brain_summary_tree WHERE parent_id = ? ORDER BY id"), [node])?;
            for child in children.into_iter().map(Row::from) {
                if visited.len() < visits_max && visited.insert(child.id) {
                    candidates.push((question.score(&child), child.id, child.leaf));
                }
            }
        }
        candidates.sort_by(|a, b| best_first((a.0, a.1), (b.0, b.1)));
        candidates.truncate(width * branching);
        let next: Vec<i64> = candidates.iter().filter(|(.., leaf)| leaf.is_none()).take(width).map(|(_, id, _)| *id).collect();
        paths.check_level(depth + 1, &beam, &candidates.iter().map(|(_, id, _)| *id).collect::<Vec<_>>(), &next);
        for (score, _, leaf) in candidates {
            let wanted = |leaf: &MemoryRef| leaf.id > 0 && score > 0.0 && !(search.facts_only && leaf.kind == MemoryKind::Episodic);
            if let Some(leaf) = leaf.filter(wanted) {
                let best = found.entry(leaf).or_insert(score);
                *best = best.max(score);
            }
        }
        beam = next;
    }

    let mut hits: Vec<(MemoryRef, f64)> = found.into_iter().collect();
    hits.sort_by(|(a, a_score), (b, b_score)| {
        b_score.partial_cmp(a_score).unwrap_or(Ordering::Equal).then_with(|| a.kind.as_str().cmp(b.kind.as_str())).then(a.id.cmp(&b.id))
    });
    hits.truncate(search.limit.max(1));
    Ok(BeamHits { hits, ready: true, leaves, visited: visited.len(), miss: paths.measured.then_some(paths.miss) })
}

/// The ways from the roots to the right answers that the beam has not left yet.
#[derive(Default)]
struct Paths {
    measured: bool,
    /// Root first, leaf last.
    alive: Vec<Vec<i64>>,
    miss: BeamMiss,
}

impl Paths {
    fn load(db: &Db, relevant: &[MemoryRef]) -> Result<Self> {
        let mut paths = Self::default();
        for memory in relevant.iter().collect::<indexmap::IndexSet<_>>() {
            let leaf: Option<i64> = db.value(
                "SELECT id FROM brain_summary_tree WHERE kind = 'leaf' AND leaf_type = ? AND leaf_id = ? ORDER BY id DESC LIMIT 1",
                (memory.kind, memory.id.to_string()),
            )?;
            if let Some(leaf) = leaf {
                let mut path = tree::path_up(db, leaf)?;
                path.reverse();
                paths.alive.push(path);
            }
        }
        paths.measured = !paths.alive.is_empty();
        Ok(paths)
    }

    fn check_roots(&mut self, beam: &[i64]) {
        let before = self.alive.len();
        self.alive.retain(|path| beam.contains(&path[0]));
        self.miss.note(0, before, before - self.alive.len());
    }

    /// A way goes on when its next node was considered, and unless that is the leaf, was kept for the next level.
    fn check_level(&mut self, level: usize, beam: &[i64], considered: &[i64], next: &[i64]) {
        let (mut opportunities, mut misses) = (0, 0);
        self.alive.retain(|path| {
            let Some(step) = path.windows(2).find(|step| beam.contains(&step[0])).map(|step| step[1]) else { return true };
            let is_leaf = path.last() == Some(&step);
            let kept = considered.contains(&step) && (is_leaf || next.contains(&step));
            opportunities += 1;
            misses += usize::from(!kept);
            kept && !is_leaf
        });
        self.miss.note(level, opportunities, misses);
    }
}

// ── The conversation that no longer fits (MEM-30) ─────────────────────────

/// Stands for the turns of a session that the window has no room for. The turns stay as they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverflowNode {
    pub node_id: i64,
    pub text: String,
    /// The oldest turns, which this call leaves out.
    pub dropped_turn_ids: Vec<i64>,
}

/// The turns, oldest first, that are left out when the newest ones may take `share` tokens.
pub fn turns_over(turns: &[EpisodicMemory], share: u64) -> Vec<i64> {
    let mut used = 0;
    let mut dropped: Vec<i64> = turns
        .iter()
        .rev()
        .filter(|turn| {
            let tokens = if turn.token_count > 0 { turn.token_count } else { estimate_tokens(&turn.content) };
            let fits = used + tokens as u64 <= share;
            used += if fits { tokens as u64 } else { 0 };
            !fits
        })
        .map(|turn| turn.id)
        .collect();
    dropped.reverse();
    dropped
}

/// The summary that replaces the turns over `share` (`resolveSessionOverflowNode`): the text of the session's tree, else its
/// summary, else the first words of each turn. `None` for a session without any.
pub fn overflow_node(db: &Db, session_id: &str, share: u64) -> Result<Option<OverflowNode>> {
    let session_id = js::trim(session_id);
    if session_id.is_empty() {
        return Ok(None);
    }
    summary_tree::ingest_session(db, session_id)?;
    let turns = episodic::of_session(db, session_id, OVERFLOW_TURNS)?;
    let session = sessions::get(db, session_id)?;
    let root = summary_tree::root_of(db, session_id)?;
    let own_text = root.as_ref().and_then(|(_, text)| text.split_once('\n')).map(|(_, text)| js::trim(text).to_owned()).filter(|text| !text.is_empty());
    let in_tree = own_text.is_some();
    let summary = || session.as_ref().and_then(|session| session.summary.as_deref()).map(js::trim).filter(|text| !text.is_empty()).map(str::to_owned);
    let Some(text) = own_text.or_else(summary).or_else(|| first_words(&turns)) else { return Ok(None) };

    let node_id = match (root, session.as_ref().and_then(|session| session.summary_node_id)) {
        (Some((id, _)), _) => {
            if !in_tree {
                let stored = format!("{}\n{text}", root_text(session_id));
                let stored = js::truncate(&stored, NODE_TEXT_MAX);
                db.run("UPDATE brain_summary_tree SET text = ?, token_count = ? WHERE id = ?", (stored, estimate_tokens(stored), id))?;
            }
            Some(id)
        }
        (None, Some(id)) => Some(id),
        (None, None) => {
            tree::set_session_summary(db, session_id, &text)?;
            sessions::get(db, session_id)?.and_then(|session| session.summary_node_id)
        }
    };
    Ok(node_id.map(|node_id| OverflowNode { node_id, text, dropped_turn_ids: turns_over(&turns, share) }))
}

fn first_words(turns: &[EpisodicMemory]) -> Option<String> {
    let line = |turn: &EpisodicMemory| {
        let words: Vec<&str> = turn.content.split(js::is_space).filter(|word| !word.is_empty()).collect();
        js::truncate(&words.join(" "), TURN_LINE_MAX).to_owned()
    };
    let lines: Vec<String> = turns.iter().map(line).filter(|line| !line.is_empty()).collect();
    Some(js::truncate(&lines.join("\n"), NODE_TEXT_MAX).to_owned()).filter(|text| !text.is_empty())
}

// ── Beam capacity (MEM-68) ────────────────────────────────────────────────

/// How many questions had more leaves from the tree than the beam is wide, which calls for a second search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BeamCapacity {
    pub questions: u64,
    pub over_beam: u64,
}

impl BeamCapacity {
    pub fn record(&mut self, over: bool) {
        self.questions += 1;
        self.over_beam += u64::from(over);
    }

    /// `None` until something is recorded.
    pub fn share(&self) -> Option<f64> {
        (self.questions > 0).then(|| self.over_beam as f64 / self.questions as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TestBrain, session, turn};

    /// MEM-30: the newest turns stay. A turn that is too long does not take the ones before it along.
    #[test]
    fn the_oldest_turns_are_left_out() {
        let test = TestBrain::new();
        let db = test.db();
        session(&db, "s");
        let turns: Vec<i64> = [40, 40, 10]
            .map(|tokens| {
                let id = turn(&db, "s", "user", &format!("turn of {tokens} tokens"));
                db.run("UPDATE brain_episodic SET token_count = ? WHERE id = ?", (tokens, id)).unwrap();
                id
            })
            .to_vec();
        let mut all = episodic::of_session(&db, "s", OVERFLOW_TURNS).unwrap();
        all.sort_by_key(|turn| turn.id);
        for (share, dropped) in [(15, &turns[..2]), (50, &turns[..1]), (90, &[]), (0, &turns[..])] {
            assert_eq!(turns_over(&all, share), dropped, "{share}");
        }
    }

    #[test]
    fn a_session_without_turns_has_no_node() {
        let test = TestBrain::new();
        let db = test.db();
        session(&db, "s");
        assert_eq!((overflow_node(&db, "s", 10).unwrap(), overflow_node(&db, " ", 10).unwrap()), (None, None));
        turn(&db, "s", "user", "The quokka ledger needs a marmot throttle.");
        let node = overflow_node(&db, "s", 0).unwrap().unwrap();
        assert!(node.text.contains("quokka ledger") && node.dropped_turn_ids.len() == 1);
    }

    /// MEM-68.
    #[test]
    fn the_share_of_questions_over_the_beam() {
        let mut capacity = BeamCapacity::default();
        assert_eq!(capacity.share(), None);
        for over in [false, true, true] {
            capacity.record(over);
        }
        assert_eq!((capacity, capacity.share()), (BeamCapacity { questions: 3, over_beam: 2 }, Some(2.0 / 3.0)));
    }

    /// MEM-67.
    #[test]
    fn a_search_looks_at_few_nodes_of_many() {
        assert!(visits_max(4, 8, 100_000) <= 4 * 8 * 6);
        assert!(visits_max(4, 8, 1) >= 32);
    }
}
