//! The syntax tree of one text model, ported from treeSitterTree.ts: edits from content changes, a parse that a
//! newer version abandons, and the ranges whose tokens the new tree changes. Every method takes `&self`, so the
//! model's owner can hold the tree in an `Arc` and parse on a background thread. A parse publishes a
//! `ParsedTree`, the tree of one version, and every read of a tree goes through one, so the tokens it gives
//! belong to that version's text.

use std::fmt;
use std::ops::{ControlFlow, Range};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tree_sitter::{InputEdit, Language, ParseOptions, Point, Tree, TreeCursor};

use crate::cursor_utils::{
    OutOfSync, get_closest_previous_nodes, goto_nth_child, goto_parent,
    next_sibling_or_parent_sibling,
};
use crate::engine::{Error, release_parser, take_parser};
use crate::grammar::Grammar;
use crate::text::{TextBuffer, TextSource};
use crate::tokens::{
    ContentChange, EndOffsetAndScopes, QueryCapture, RangeChange, TextRange,
    create_tokens_from_captures, find_likely_relevant_lines,
};

/// `TreeParseUpdateEvent`: the tree of a version, and the ranges whose tokens it changed.
#[derive(Clone, Debug)]
pub struct TreeParseUpdate {
    pub ranges: Vec<RangeChange>,
    pub tree: Arc<ParsedTree>,
    pub version_id: u64,
}

/// A parse that returned no tree although no newer version stopped it: the grammar failed on the text.
#[derive(Debug)]
pub struct ParseFailed;

impl fmt::Display for ParseFailed {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("the tree-sitter parse failed")
    }
}

/// Viewport guess tokens of a content (`_forceParseAndTokenizeContent`), relative to the content's start.
#[derive(Clone, Debug)]
pub struct GuessedTokens {
    pub tokens: Vec<EndOffsetAndScopes>,
}

/// The tree of one version of the text. It never changes, so it answers queries on any thread while newer
/// versions parse; every query takes the text of `version_id`, and the nodes it reads all lie inside that text.
pub struct ParsedTree {
    grammar: Arc<Grammar>,
    tree: Tree,
    version_id: u64,
}

impl fmt::Debug for ParsedTree {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ParsedTree")
            .field("language_id", &self.grammar.language_id())
            .field("version_id", &self.version_id)
            .finish_non_exhaustive()
    }
}

impl ParsedTree {
    /// The version of the text the tree was parsed from (`treeLastParsedVersion`).
    pub fn version_id(&self) -> u64 {
        self.version_id
    }

    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    /// `captureAtRangeWithInjections`, whose injections 1.148 stubs: the captures in the range. `text` is the
    /// text of `version_id`.
    pub fn captures(&self, text: &dyn TextSource, range: TextRange) -> Vec<QueryCapture> {
        self.grammar.captures(&self.tree, text, range)
    }

    /// `_tokenize` up to the metadata: the scopes of the range's tokens. `text` is the text of `version_id`.
    pub fn tokenize(
        &self,
        text: &dyn TextSource,
        range: TextRange,
        range_start_offset: usize,
        range_end_offset: usize,
    ) -> Option<Vec<EndOffsetAndScopes>> {
        create_tokens_from_captures(
            &self.captures(text, range),
            range_start_offset,
            range_end_offset,
            true,
            self.grammar.base_scope(),
            self.grammar.encoded_language_id(),
        )
    }
}

/// `TreeSitterTree._applyEdits` for one change: the tree edit, with the new end where the inserted text ends.
pub fn input_edit(change: &ContentChange) -> InputEdit {
    InputEdit {
        start_byte: change.range_offset,
        old_end_byte: change.range_offset + change.range_length,
        new_end_byte: change.range_offset + change.text.len(),
        start_position: change.range.start,
        old_end_position: change.range.end,
        new_end_position: point_after(change.range.start, &change.text),
    }
}

/// A point moved over a text the way tree-sitter counts: a row per `\n`, the column in bytes after the last one.
pub fn point_after(start: Point, text: &str) -> Point {
    match text.rfind('\n') {
        Some(last_break) => Point::new(
            start.row + text.bytes().filter(|&byte| byte == b'\n').count(),
            text.len() - last_break - 1,
        ),
        None => Point::new(start.row, start.column + text.len()),
    }
}

/// An offset of the text before an edit in the text after it; one inside the replaced text goes to the end of the
/// inserted one.
pub fn offset_after_edit(offset: usize, edit: &InputEdit) -> usize {
    if offset <= edit.start_byte {
        offset
    } else if offset >= edit.old_end_byte {
        offset - edit.old_end_byte + edit.new_end_byte
    } else {
        edit.new_end_byte
    }
}

impl From<tree_sitter::Range> for RangeChange {
    fn from(range: tree_sitter::Range) -> Self {
        RangeChange {
            new_range: TextRange::new(range.start_point, range.end_point),
            new_range_start_offset: range.start_byte,
            new_range_end_offset: range.end_byte,
        }
    }
}

fn whole_document(text: &dyn TextSource) -> RangeChange {
    RangeChange {
        new_range: TextRange::new(Point::new(0, 0), text.position_at(text.len())),
        new_range_start_offset: 0,
        new_range_end_offset: text.len(),
    }
}

/// `changes` with each one over the whole tree cut to the nodes whose content changed (docs/tree-sitter.md "From
/// edits to changed ranges").
fn clip_to_changed_nodes(
    changes: &[RangeChange],
    tree: &Tree,
    changed: &[Range<usize>],
    text: &dyn TextSource,
) -> Vec<RangeChange> {
    let spans = merge_regions(
        changed
            .iter()
            .map(|region| changed_node_span(tree, region))
            .collect(),
    );
    let root = tree.root_node();
    let mut regions: Vec<Range<usize>> = Vec::with_capacity(changes.len());
    for change in changes {
        let change = change.new_range_start_offset..change.new_range_end_offset;
        if change.start > root.start_byte() || change.end < root.end_byte() {
            regions.push(change);
            continue;
        }
        regions.extend(spans.iter().filter_map(|span| {
            let start = span.start.max(change.start);
            let end = span.end.min(change.end);
            (start < end).then_some(start..end)
        }));
    }
    merge_regions(regions)
        .into_iter()
        .map(|region| RangeChange {
            new_range: TextRange::new(text.position_at(region.start), text.position_at(region.end)),
            new_range_start_offset: region.start,
            new_range_end_offset: region.end,
        })
        .collect()
}

/// The bytes of the root's children a changed region of the tree touches, or the gap between two where it touches
/// none. It stops at the root's children: a capture can depend on a sibling inside its top-level node (the name of
/// a `const` on the kind of its value), and no highlights pattern spans two of them. Under an error root it is the
/// whole document: there the tokens are the root's own children, and regex.scm's look-behind pattern spans two.
fn changed_node_span(tree: &Tree, region: &Range<usize>) -> Range<usize> {
    let touches = |node: &tree_sitter::Node| {
        if region.is_empty() {
            node.start_byte() <= region.start && node.end_byte() >= region.start
        } else {
            node.start_byte() < region.end && node.end_byte() > region.start
        }
    };
    let root = tree.root_node();
    if root.is_error() {
        return 0..usize::MAX;
    }
    let mut cursor = root.walk();
    let mut gap = 0..usize::MAX;
    let mut span: Option<Range<usize>> = None;
    for child in root.children(&mut cursor) {
        if touches(&child) {
            let start = span.map_or(child.start_byte().min(region.start), |span| span.start);
            span = Some(start..child.end_byte().max(region.end));
        } else if child.end_byte() <= region.start {
            gap.start = child.end_byte();
        } else {
            gap.end = child.start_byte();
            break;
        }
    }
    span.unwrap_or(gap)
}

pub(crate) fn merge_regions(mut regions: Vec<Range<usize>>) -> Vec<Range<usize>> {
    regions.sort_unstable_by_key(|region| (region.start, region.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(regions.len());
    for region in regions {
        match merged.last_mut() {
            Some(last) if region.start <= last.end => last.end = last.end.max(region.end),
            _ => merged.push(region),
        }
    }
    merged
}

/// What the parses build on. A parse that a newer version abandons leaves it edited up to its version and
/// reports nothing, so the next parse starts from it and reports the changes of both.
struct TreeState {
    /// The byte regions of the edits since the last full parse, in the latest text.
    edited_regions: Vec<Range<usize>>,
    last_fully_parsed: Option<Tree>,
    last_fully_parsed_with_edits: Option<Tree>,
    tree: Option<Tree>,
}

pub struct TreeSitterTree {
    grammar: Arc<Grammar>,
    latest_version: AtomicU64,
    parsed: Mutex<Option<Arc<ParsedTree>>>,
    /// The edits `handle_content_change` queued for the next parse, each with its version.
    pending: Mutex<Vec<(u64, InputEdit)>>,
    state: Mutex<TreeState>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TreeSitterTree {
    /// A tree for a model at `version_id`; `parse` makes its first tree. Upstream's included ranges are left out:
    /// its one constructor passes none (`treeSitterSyntaxTokenBackend.ts`).
    pub fn new(grammar: Arc<Grammar>, version_id: u64) -> Result<Self, Error> {
        release_parser(take_parser(grammar.language())?);
        Ok(TreeSitterTree {
            grammar,
            latest_version: AtomicU64::new(version_id),
            parsed: Mutex::new(None),
            pending: Mutex::new(Vec::new()),
            state: Mutex::new(TreeState {
                edited_regions: Vec::new(),
                last_fully_parsed: None,
                last_fully_parsed_with_edits: None,
                tree: None,
            }),
        })
    }

    /// The version of the latest content change; a parse of an older version stops and returns nothing.
    pub fn latest_version(&self) -> u64 {
        self.latest_version.load(Ordering::Acquire)
    }

    /// The tree of the last parse that finished, `None` before the first. It can be older than the latest
    /// version: query it only with the text of its own `version_id`.
    pub fn parsed(&self) -> Option<Arc<ParsedTree>> {
        lock(&self.parsed).clone()
    }

    /// `handleContentChange`: records the model's changes of `version_id`. The next `parse` applies them; a
    /// running parse of an older version stops.
    pub fn handle_content_change(&self, changes: &[ContentChange], version_id: u64) {
        lock(&self.pending).extend(changes.iter().map(|change| (version_id, input_edit(change))));
        self.latest_version.store(version_id, Ordering::Release);
    }

    /// The task `handleContentChange` queues: parses `text`, the content at `version_id`, and returns the new tree
    /// with the ranges it changed. `Ok(None)` when a newer change came in before or during the parse; the parse of
    /// that change does the work.
    pub fn parse(
        &self,
        text: &dyn TextSource,
        version_id: u64,
    ) -> Result<Option<TreeParseUpdate>, ParseFailed> {
        let mut state = lock(&self.state);
        if self.latest_version() != version_id {
            return Ok(None);
        }
        for edit in self.take_pending(version_id) {
            for region in &mut state.edited_regions {
                *region = offset_after_edit(region.start, &edit)..offset_after_edit(region.end, &edit);
            }
            state.edited_regions.push(edit.start_byte..edit.new_end_byte);
            if let Some(tree) = &mut state.tree {
                tree.edit(&edit);
            }
            if let Some(tree) = &mut state.last_fully_parsed_with_edits {
                tree.edit(&edit);
            }
        }

        let changed_nodes = match (&state.last_fully_parsed_with_edits, &state.last_fully_parsed) {
            (Some(with_edits), Some(last)) => state.find_changed_nodes(with_edits, last).ok(),
            _ => None,
        };

        let Some(completed) = state.parse_and_update_tree(self.grammar.language(), text, version_id, &self.latest_version)? else {
            return Ok(None);
        };
        state.tree = Some(completed.clone());
        let changed = state.changed_regions(&completed);

        let ranges = match &changed_nodes {
            Some(changed_nodes) => find_tree_changes(&completed, changed_nodes),
            None => vec![whole_document(text)],
        };
        let ranges = match &changed {
            Some(changed) => clip_to_changed_nodes(&ranges, &completed, changed, text),
            None => ranges,
        };

        state.edited_regions.clear();
        state.last_fully_parsed = Some(completed.clone());
        state.last_fully_parsed_with_edits = Some(completed.clone());
        let tree = Arc::new(ParsedTree {
            grammar: self.grammar.clone(),
            tree: completed,
            version_id,
        });
        *lock(&self.parsed) = Some(tree.clone());
        Ok(Some(TreeParseUpdate {
            ranges,
            tree,
            version_id,
        }))
    }

    /// `createParsedTreeSync`: a throwaway tree of `source`; upstream makes a parser for the call and deletes it,
    /// this one borrows an idle parser.
    fn create_parsed_tree_sync(&self, source: &str) -> Option<Tree> {
        let mut parser = take_parser(self.grammar.language()).ok()?;
        let tree = parser.parse(source, None);
        release_parser(parser);
        tree
    }

    /// `_forceParseAndTokenizeContent`: tokens for `content`, the text from line `start_row` on, from a
    /// throwaway parse of it after the lines above that likely set its context.
    pub fn force_parse_and_tokenize_content(
        &self,
        text: &dyn TextSource,
        start_row: usize,
        content: &str,
    ) -> Option<GuessedTokens> {
        let likely_relevant_prefix = find_likely_relevant_lines(text, start_row).join(text.eol());
        let source = TextBuffer::new(format!("{likely_relevant_prefix}{content}"));
        let tree = self.create_parsed_tree_sync(source.text())?;
        let prefix_length = likely_relevant_prefix.len();
        let captures = self
            .grammar
            .captures_in_bytes(&tree, &source, prefix_length, source.len());
        let tokens = create_tokens_from_captures(
            &captures,
            prefix_length,
            source.len(),
            true,
            self.grammar.base_scope(),
            self.grammar.encoded_language_id(),
        )?;
        Some(GuessedTokens { tokens })
    }

    /// The edits up to `version_id`.
    fn take_pending(&self, version_id: u64) -> Vec<InputEdit> {
        let mut pending = lock(&self.pending);
        let split = pending.partition_point(|(version, _)| *version <= version_id);
        pending.drain(..split).map(|(_, edit)| edit).collect()
    }
}

/// `_findTreeChanges`: for each changed node, the smallest named node of the new tree around it, merged where they
/// touch. Upstream joins the new included ranges in and cuts the changes to the ranges; without ranges both are
/// nothing.
fn find_tree_changes(new_tree: &Tree, changed_nodes: &[tree_sitter::Range]) -> Vec<RangeChange> {
    let mut merged_changes: Vec<RangeChange> = Vec::new();
    for node in changed_nodes {
        if let Some(last) = merged_changes.last()
            && node.start_byte >= last.new_range_start_offset
            && node.end_byte <= last.new_range_end_offset
        {
            continue;
        }
        let mut cursor = new_tree.walk();
        descend_around(&mut cursor, node);
        let new_change = RangeChange::from(cursor.node().range());
        match merged_changes.last_mut() {
            Some(last) if last.new_range_end_offset >= new_change.new_range_start_offset => {
                last.new_range = TextRange::from_positions(last.new_range.start, new_change.new_range.end);
                last.new_range_end_offset = new_change.new_range_end_offset;
            }
            _ => merged_changes.push(new_change),
        }
    }
    merged_changes
}

/// Moves `cursor` down to the deepest named node that strictly contains `node`.
fn descend_around(cursor: &mut TreeCursor, node: &tree_sitter::Range) {
    let contains = |cursor: &TreeCursor| {
        cursor.node().start_byte() < node.start_byte && cursor.node().end_byte() > node.end_byte
    };
    while contains(cursor) {
        let mut child = cursor.goto_first_child();
        while child && !(contains(cursor) && cursor.node().is_named()) {
            child = cursor.goto_next_sibling();
        }
        if !child {
            cursor.goto_parent();
            return;
        }
        if cursor.node().child_count() == 0 {
            return;
        }
    }
}

impl TreeState {
    /// The byte regions a parse to `completed` changed: where tree-sitter reports the tree differs from the last full
    /// parse and the edits made since, merged; none before the first full parse.
    fn changed_regions(&self, completed: &Tree) -> Option<Vec<Range<usize>>> {
        let old = self.last_fully_parsed_with_edits.as_ref()?;
        let regions: Vec<Range<usize>> = old
            .changed_ranges(completed)
            .map(|range| range.start_byte..range.end_byte)
            .chain(self.edited_regions.iter().cloned())
            .collect();
        Some(merge_regions(regions))
    }

    /// `_parseAndUpdateTree`: the new tree, `Ok(None)` when a newer version came in. An abandoned parse is reset,
    /// so the next one starts from the edited tree and not from where this one stopped.
    fn parse_and_update_tree(
        &mut self,
        language: &Language,
        text: &dyn TextSource,
        version_id: u64,
        latest_version: &AtomicU64,
    ) -> Result<Option<Tree>, ParseFailed> {
        let is_latest = || latest_version.load(Ordering::Acquire) == version_id;
        let mut progress = |_: &tree_sitter::ParseState| {
            if is_latest() {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            }
        };
        let mut parser = take_parser(language).map_err(|_| ParseFailed)?;
        let tree = parser.parse_with_options(
            &mut |offset, _| text.chunk_at(offset),
            self.tree.as_ref(),
            Some(ParseOptions::new().progress_callback(&mut progress)),
        );
        release_parser(parser);
        if let Some(tree) = tree.filter(|_| is_latest()) {
            return Ok(Some(tree));
        }
        if is_latest() { Err(ParseFailed) } else { Ok(None) }
    }

    /// `_findChangedNodes`: walks the edited copy of the last tree beside the last tree and collects the ranges
    /// of the changed nodes, each from the end of the node before it.
    fn find_changed_nodes(
        &self,
        new_tree: &Tree,
        old_tree: &Tree,
    ) -> Result<Vec<tree_sitter::Range>, OutOfSync> {
        if new_tree.root_node().start_position().row != 0 {
            return Ok(Vec::new());
        }
        let mut new_cursor = new_tree.walk();
        let mut old_cursor = old_tree.walk();
        let mut nodes = Vec::new();
        let mut next = true;
        while next {
            let new_node = new_cursor.node();
            if !new_node.has_changes() {
                next = next_sibling_or_parent_sibling(&mut new_cursor, &mut old_cursor)?;
                continue;
            }
            let old_node = old_cursor.node();
            let old_child_count = old_node.child_count() as usize;
            let mut walker = new_node.walk();
            let first_changed_child = new_node
                .children(&mut walker)
                .enumerate()
                .position(|(index, child)| child.has_changes() || old_child_count <= index);
            match first_changed_child {
                Some(index) if new_node.has_error() == old_node.has_error() => {
                    next = goto_nth_child(&mut new_cursor, &mut old_cursor, index)?;
                }
                _ => {
                    while new_cursor.node().parent().is_some() && next && !new_cursor.node().is_named() {
                        next = goto_parent(&mut new_cursor, &mut old_cursor)?;
                    }
                    let new_node = new_cursor.node();
                    let closest_previous_node =
                        get_closest_previous_nodes(&new_cursor, new_tree).unwrap_or(new_node);
                    nodes.push(tree_sitter::Range {
                        start_byte: closest_previous_node.start_byte(),
                        end_byte: new_node.end_byte(),
                        start_point: closest_previous_node.start_position(),
                        end_point: new_node.end_position(),
                    });
                    next = next_sibling_or_parent_sibling(&mut new_cursor, &mut old_cursor)?;
                }
            }
        }
        Ok(nodes)
    }
}

#[cfg(test)]
mod tests;
