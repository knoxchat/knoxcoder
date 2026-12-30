//! gpui-fast's bounds tree, which `gpui.rs` puts in place of upstream's
//! `bounds_tree.rs`. It hands out the same orderings upstream's does, from a
//! grid of cells rather than a tree, and replays last frame's orderings,
//! which is what drawing a retained view again costs most.

use crate::{Bounds, Half};
use std::{
    fmt::Debug,
    ops::{Add, Sub},
};

/// How many bounds a replay may compare against, counted over every search
/// it makes — for bounds that changed, and for bounds that might meet them —
/// before building the grid costs less than going on without it.
const REPLAY_SEARCH_BUDGET: usize = 1 << 15;

/// How far ahead in `previous` a replay looks to resynchronise after bounds
/// are inserted, removed, or replaced in place.
const RESYNC_LOOKAHEAD: usize = 64;

/// The side of a grid cell, in the units of the bounds. A frame's bounds are
/// mostly a few dozen scaled pixels across, so each takes a cell or a few.
const CELL_SIZE: f64 = 64.;

/// The most cells the grid spans along either axis. Bounds reaching past the
/// last cell are kept in it.
const MAX_CELLS_PER_AXIS: usize = 256;

/// No entry: the end of a cell's list.
const NONE: u32 = u32::MAX;

/// Precomputed axis-aligned edges (`min`, `max`) of a [`Bounds`], avoiding
/// repeated `origin + size` additions during grid queries and inserts.
#[derive(Clone, Debug)]
struct Rect<U> {
    min_x: U,
    min_y: U,
    max_x: U,
    max_y: U,
}

impl<U> Rect<U>
where
    U: Clone + Debug + Default + PartialOrd + Add<U, Output = U>,
{
    #[inline]
    fn from_bounds(bounds: &Bounds<U>) -> Self {
        Rect {
            min_x: bounds.origin.x.clone(),
            min_y: bounds.origin.y.clone(),
            max_x: bounds.origin.x.clone() + bounds.size.width.clone(),
            max_y: bounds.origin.y.clone() + bounds.size.height.clone(),
        }
    }

    /// Whether this rectangle spans a non-empty open area after adding its
    /// extent to its origin, which is what it takes to be kept in cells or
    /// searched for through them.
    #[inline]
    fn has_area(&self) -> bool {
        self.max_x > self.min_x && self.max_y > self.min_y
    }

    #[inline]
    fn intersects(&self, other: &Self) -> bool {
        self.min_x < other.max_x
            && self.max_x > other.min_x
            && self.min_y < other.max_y
            && self.max_y > other.min_y
    }
}

/// Hands out orderings for bounds inserted one after another, each one
/// greater than that of every bounds inserted before it that it intersects,
/// and no greater than it has to be, so that primitives that don't overlap
/// share an ordering and are drawn in one batch.
///
/// The bounds are kept in a uniform grid over the plane. Each cell lists the
/// bounds that reach into it, newest first, except those that cover it
/// whole: every search that reaches into the cell meets those, so the cell
/// keeps only the greatest of their orderings. Upstream kept an R-tree,
/// whose searches and splits cost several times as much for the few
/// thousand bounds of a frame, most of them a cell or a few across.
#[derive(Debug)]
pub(crate) struct BoundsTree<U>
where
    U: Clone + Debug + Default + PartialEq,
{
    grid: Grid<U>,
    /// The bounds with the greatest ordering so far, and that ordering: a
    /// search that meets it has its answer at once.
    max: Option<(Rect<U>, u32)>,
    /// The bounds inserted since the tree was last cleared, in order, each
    /// with the ordering it was given.
    recorded: Vec<(Bounds<U>, u32)>,
    /// What `recorded` held when the tree was cleared.
    previous: Vec<(Bounds<U>, u32)>,
    /// The next position in `previous` expected while replaying. Advancing it
    /// independently of `recorded.len()` lets replay resynchronise across
    /// insertions and deletions without falling back to the grid.
    previous_cursor: usize,
    /// Whether the tree is still being replayed rather than built: every
    /// ordering since it was cleared has been found without it, and it is
    /// built from `recorded` once that stops paying.
    replaying: bool,
    /// While replaying, every bounds in `previous[..previous_cursor]` or
    /// `recorded` not paired 1-to-1 with an identical `(bounds, order)` entry
    /// in the other. An insert matching `previous[match_ix]` that meets none
    /// of them (nor anything skipped before `match_ix`) has the ordering it
    /// had then.
    changed: ChangedBounds<U>,
    /// How many more bounds replaying may compare against, over every search
    /// it makes, before the tree is built instead.
    replay_search_budget: usize,
}

/// The grid a [`BoundsTree`] keeps its bounds in. Cell `(column, row)`
/// spans `column * CELL_SIZE` to `(column + 1) * CELL_SIZE` across, and
/// likewise down, except that the first and last column and row reach on
/// without end, so every point of the plane is in exactly one cell.
#[derive(Debug)]
struct Grid<U>
where
    U: Clone + Debug + Default + PartialEq,
{
    columns: usize,
    rows: usize,
    /// Row by row.
    cells: Vec<Cell>,
    /// Every cell's list, linked through `next`.
    entries: Vec<Entry<U>>,
    /// Bounds without a positive width and height. Such bounds may still
    /// meet others, `intersects` being what it is, but have no cells.
    degenerate: Vec<(Rect<U>, u32)>,
    /// Whether anything has been added to `cells`, `entries`, or `degenerate`
    /// since the grid was last cleared. Kept false on fully replayed frames so
    /// [`Grid::clear`] does not zero `cells` again.
    dirty: bool,
}

#[derive(Clone, Copy, Debug)]
struct Cell {
    /// The newest entry of the cell's list.
    head: u32,
    /// The greatest ordering among the bounds that cover the cell whole.
    cover: u32,
    /// The greatest ordering among all the cell's bounds, covering or not.
    max: u32,
}

impl Cell {
    const EMPTY: Cell = Cell {
        head: NONE,
        cover: 0,
        max: 0,
    };
}

#[derive(Clone, Debug)]
struct Entry<U>
where
    U: Clone + Debug + Default + PartialEq,
{
    rect: Rect<U>,
    order: u32,
    /// The greatest ordering of this entry and every one after it in its
    /// list, so a search stops as soon as the rest can't raise its result.
    rest_max: u32,
    next: u32,
}

/// A bounds' extent along one axis, as the grid sees it.
#[derive(Clone, Copy)]
struct Span {
    start: f64,
    end: f64,
    first_cell: usize,
    last_cell: usize,
}

impl Span {
    #[inline]
    fn new(start: f64, end: f64, cells: usize) -> Self {
        let first_cell = cell_at(start, cells);
        let mut last_cell = cell_at(end, cells);
        // A non-degenerate span ending exactly on a cell's left edge never
        // enters that cell, and any bounds intersecting it must start strictly
        // before that edge (so in `..last_cell`). Trimming it keeps cell-aligned
        // quads out of the neighbouring column or row.
        if last_cell > first_cell && start < end && end == cell_start(last_cell) {
            last_cell -= 1;
        }
        Span {
            start,
            end,
            first_cell,
            last_cell,
        }
    }

    /// Whether this span reaches into the interior of `cell`, of `cells`,
    /// rather than stopping at one of its edges.
    #[inline]
    fn enters(&self, cell: usize, cells: usize) -> bool {
        self.start < cell_end(cell, cells) && self.end > cell_start(cell)
    }

    /// Whether this span covers all of `cell`, of `cells`.
    #[inline]
    fn covers(&self, cell: usize, cells: usize) -> bool {
        self.start <= cell_start(cell) && self.end >= cell_end(cell, cells)
    }
}

fn cell_at(coordinate: f64, cells: usize) -> usize {
    // `as` truncates toward zero, which is flooring for all that isn't
    // clamped to the first cell anyway; it saturates, and turns NaN into 0.
    ((coordinate * (1. / CELL_SIZE)) as isize).clamp(0, cells as isize - 1) as usize
}

fn cell_start(cell: usize) -> f64 {
    if cell == 0 {
        f64::NEG_INFINITY
    } else {
        cell as f64 * CELL_SIZE
    }
}

fn cell_end(cell: usize, cells: usize) -> f64 {
    if cell + 1 == cells {
        f64::INFINITY
    } else {
        (cell + 1) as f64 * CELL_SIZE
    }
}

/// How many columns and rows of cells [`ChangedBounds`] marks, each
/// [`CELL_SIZE`] across; the first and last reach on without end, as the
/// grid's do.
const CHANGED_CELLS: usize = 64;

/// The bounds that changed while a tree is replayed, with the cells of a
/// coarse grid each reaches into marked, so that an insert reaching into no
/// marked cell is known to meet none of them without comparing it with each.
///
/// Two bounds that intersect overlap along each axis, and so do the cells
/// they span, which is what a search checks. Bounds whose far edge is not
/// past their near one, or not a number, span no cells to mark or check;
/// once one has changed, or for such a search, every changed bounds is
/// compared.
#[derive(Debug)]
struct ChangedBounds<U>
where
    U: Clone + Debug + Default + PartialEq,
{
    bounds: Vec<Bounds<U>>,
    /// Row by row, a bit per column.
    rows: [u64; CHANGED_CELLS],
    /// Whether a changed bounds spans no cells, so that none can be ruled
    /// out by them.
    unmarked: bool,
}

impl<U> ChangedBounds<U>
where
    U: Clone
        + Debug
        + PartialEq
        + PartialOrd
        + Add<U, Output = U>
        + Sub<Output = U>
        + Half
        + Default
        + Into<f64>,
{
    fn clear(&mut self) {
        if self.bounds.is_empty() {
            return;
        }
        self.bounds.clear();
        self.rows = [0; CHANGED_CELLS];
        self.unmarked = false;
    }

    /// The first and last column, and the first and last row, of the cells
    /// `bounds` spans, if it spans any.
    fn cells(bounds: &Bounds<U>) -> Option<(usize, usize, usize, usize)> {
        let left: f64 = bounds.origin.x.clone().into();
        let top: f64 = bounds.origin.y.clone().into();
        let right: f64 = (bounds.origin.x.clone() + bounds.size.width.clone()).into();
        let bottom: f64 = (bounds.origin.y.clone() + bounds.size.height.clone()).into();
        // False for a NaN at either end.
        (right >= left && bottom >= top).then(|| {
            (
                cell_at(left, CHANGED_CELLS),
                cell_at(right, CHANGED_CELLS),
                cell_at(top, CHANGED_CELLS),
                cell_at(bottom, CHANGED_CELLS),
            )
        })
    }

    /// The bits of the columns `first..=last`.
    fn columns(first: usize, last: usize) -> u64 {
        (u64::MAX >> (CHANGED_CELLS - 1 - last)) & (u64::MAX << first)
    }

    fn push(&mut self, bounds: &Bounds<U>) {
        match Self::cells(bounds) {
            Some((left, right, top, bottom)) => {
                let columns = Self::columns(left, right);
                for row in &mut self.rows[top..=bottom] {
                    *row |= columns;
                }
            }
            None => self.unmarked = true,
        }
        self.bounds.push(bounds.clone());
    }

    /// Whether `bounds` might meet a changed bounds: false only when it
    /// cannot.
    fn might_meet(&self, bounds: &Bounds<U>) -> bool {
        if self.bounds.is_empty() {
            return false;
        }
        if self.unmarked {
            return true;
        }
        match Self::cells(bounds) {
            Some((left, right, top, bottom)) => {
                let columns = Self::columns(left, right);
                self.rows[top..=bottom].iter().any(|row| row & columns != 0)
            }
            None => true,
        }
    }
}

impl<U> Grid<U>
where
    U: Clone
        + Debug
        + PartialEq
        + PartialOrd
        + Add<U, Output = U>
        + Sub<Output = U>
        + Half
        + Default
        + Into<f64>,
{
    fn clear(&mut self) {
        if !self.dirty {
            return;
        }
        self.cells.fill(Cell::EMPTY);
        self.entries.clear();
        self.degenerate.clear();
        self.dirty = false;
    }

    #[inline]
    fn spans(&self, rect: &Rect<U>) -> (Span, Span) {
        (
            Span::new(
                rect.min_x.clone().into(),
                rect.max_x.clone().into(),
                self.columns,
            ),
            Span::new(
                rect.min_y.clone().into(),
                rect.max_y.clone().into(),
                self.rows,
            ),
        )
    }

    /// How many columns and rows a grid should grow to in order to hold a
    /// bounds reaching `(right, bottom)` without keeping it in its last column
    /// or row, if more than it has. Growing from `1` jumps straight to the
    /// needed extent (so an initial full-window bounds sizes the grid exactly);
    /// further growth steps to the next power of two (up to
    /// [`MAX_CELLS_PER_AXIS`]) so incremental painting resizes logarithmically
    /// rather than rebuilding the grid every [`CELL_SIZE`].
    #[inline]
    fn needs_edges(&self, right: f64, bottom: f64) -> Option<(usize, usize)> {
        if right <= self.columns as f64 * CELL_SIZE && bottom <= self.rows as f64 * CELL_SIZE {
            return None;
        }
        let needed = |end: f64| {
            ((end / CELL_SIZE).ceil() as isize).clamp(1, MAX_CELLS_PER_AXIS as isize) as usize
        };
        let grow = |needed: usize, current: usize| {
            if needed <= current {
                current
            } else if current == 1 {
                needed
            } else {
                needed
                    .max((current + 1).next_power_of_two())
                    .min(MAX_CELLS_PER_AXIS)
            }
        };
        let (columns, rows) = (
            grow(needed(right), self.columns),
            grow(needed(bottom), self.rows),
        );
        (columns > self.columns || rows > self.rows).then_some((columns, rows))
    }

    /// Makes the grid `columns` by `rows` and empties it.
    fn resize(&mut self, columns: usize, rows: usize) {
        self.columns = columns;
        self.rows = rows;
        self.cells.clear();
        self.cells.resize(columns * rows, Cell::EMPTY);
        self.entries.clear();
        self.degenerate.clear();
        self.dirty = false;
    }

    fn add_bounds(&mut self, bounds: &Bounds<U>, order: u32) {
        let rect = Rect::from_bounds(bounds);
        if rect.has_area() {
            let spans = self.spans(&rect);
            self.add_area(&rect, spans, order);
        } else {
            self.add_degenerate(rect, order);
        }
    }

    fn add_degenerate(&mut self, rect: Rect<U>, order: u32) {
        self.dirty = true;
        self.degenerate.push((rect, order));
    }

    fn add_area(&mut self, rect: &Rect<U>, (x, y): (Span, Span), order: u32) {
        self.dirty = true;
        for row in y.first_cell..=y.last_cell {
            let covers_row = y.covers(row, self.rows);
            let row_offset = row * self.columns;
            for column in x.first_cell..=x.last_cell {
                let cell = &mut self.cells[row_offset + column];
                cell.max = cell.max.max(order);
                if covers_row && x.covers(column, self.columns) {
                    cell.cover = cell.cover.max(order);
                } else {
                    let rest_max = match self.entries.get(cell.head as usize) {
                        Some(next) => next.rest_max.max(order),
                        None => order,
                    };
                    let entry = self.entries.len() as u32;
                    self.entries.push(Entry {
                        rect: rect.clone(),
                        order,
                        rest_max,
                        next: cell.head,
                    });
                    cell.head = entry;
                }
            }
        }
    }

    /// The greatest ordering among the bounds that intersect `query`, which
    /// has a positive width and height, or 0.
    ///
    /// Two such bounds that intersect share a point inside both, and the
    /// cell holding that point lists one of them if it doesn't cover it, and
    /// the query reaches into its interior. A bounds that covers a cell whole
    /// meets every query that reaches into its interior, so the cell's cover
    /// counts there without looking at the bounds.
    fn max_intersecting(&self, query: &Rect<U>, (x, y): (Span, Span)) -> u32 {
        let mut max = 0;
        for (rect, order) in &self.degenerate {
            if *order > max && rect.intersects(query) {
                max = *order;
            }
        }
        for row in y.first_cell..=y.last_cell {
            let enters_row = y.enters(row, self.rows);
            let row_offset = row * self.columns;
            for column in x.first_cell..=x.last_cell {
                let cell = &self.cells[row_offset + column];
                if cell.max <= max {
                    continue;
                }
                if cell.cover > max && enters_row && x.enters(column, self.columns) {
                    max = cell.cover;
                    if cell.max <= max {
                        continue;
                    }
                }
                let mut entry_ix = cell.head;
                while let Some(entry) = self.entries.get(entry_ix as usize) {
                    if entry.rest_max <= max {
                        break;
                    }
                    if entry.order > max && entry.rect.intersects(query) {
                        max = entry.order;
                    }
                    entry_ix = entry.next;
                }
            }
        }
        max
    }
}

impl<U> BoundsTree<U>
where
    U: Clone
        + Debug
        + PartialEq
        + PartialOrd
        + Add<U, Output = U>
        + Sub<Output = U>
        + Half
        + Default
        + Into<f64>,
{
    /// Clears all bounds from the tree.
    ///
    /// What was inserted since the last clear is kept aside: a frame usually
    /// inserts the same bounds in the same order as the one before it, and an
    /// ordering depends on nothing but the bounds inserted before it, so as
    /// long as that holds the orderings can be handed out again as they were.
    pub fn clear(&mut self) {
        self.grid.clear();
        self.max = None;
        std::mem::swap(&mut self.previous, &mut self.recorded);
        self.recorded.clear();
        self.previous_cursor = 0;
        self.replaying = !self.previous.is_empty();
        self.changed.clear();
        self.replay_search_budget = REPLAY_SEARCH_BUDGET;
    }

    /// Clears the tree and forgets what was inserted before, so the next fill
    /// is ordered from scratch rather than replayed.
    #[cfg(test)]
    pub fn forget(&mut self) {
        self.clear();
        self.previous.clear();
        self.replaying = false;
    }

    /// Inserts bounds into the tree and returns its assigned ordering.
    ///
    /// The ordering is one greater than the maximum ordering of any
    /// existing bounds that intersect with the new bounds.
    pub fn insert(&mut self, new_bounds: Bounds<U>) -> u32 {
        if self.replaying {
            if let Some(ordering) = self.replay(&new_bounds) {
                self.recorded.push((new_bounds, ordering));
                return ordering;
            }
            self.replaying = false;
            self.build_from_recorded();
        }

        let rect = Rect::from_bounds(&new_bounds);
        let ordering = if rect.has_area() {
            let mut spans = self.grid.spans(&rect);
            let max_order = if let Some((max_rect, max)) = &self.max
                && rect.intersects(max_rect)
            {
                *max
            } else {
                self.grid.max_intersecting(&rect, spans)
            };
            let ordering = max_order + 1;
            if let Some((columns, rows)) = self.grid.needs_edges(spans.0.end, spans.1.end) {
                self.grid.resize(columns, rows);
                for (recorded, recorded_ordering) in &self.recorded {
                    self.grid.add_bounds(recorded, *recorded_ordering);
                }
                spans = self.grid.spans(&rect);
            }
            self.grid.add_area(&rect, spans, ordering);
            ordering
        } else {
            let max_order = if let Some((max_rect, max)) = &self.max
                && rect.intersects(max_rect)
            {
                *max
            } else {
                // Without an area of its own the query may miss the interior of
                // every cell it touches, so the covers can't answer for it.
                self.max_intersecting_recorded(&rect)
            };
            let ordering = max_order + 1;
            self.grid.add_degenerate(rect.clone(), ordering);
            ordering
        };
        if self.max.as_ref().is_none_or(|(_, max)| *max < ordering) {
            self.max = Some((rect, ordering));
        }
        self.recorded.push((new_bounds, ordering));
        ordering
    }

    /// The ordering `bounds` is given while the tree is being replayed, or
    /// `None` once finding it without the tree would cost more than building
    /// the tree.
    ///
    /// An ordering depends only on the multiset of intersecting bounds
    /// inserted before it, not on their positions. While replaying, every
    /// entry in `previous[..previous_cursor]` and `recorded` not paired
    /// 1-to-1 with an identical `(bounds, order)` in the other is recorded in
    /// `changed`. If `bounds` matches `previous[match_ix]` (at `previous_cursor`
    /// or within a bounded lookahead window) and meets nothing in `changed`
    /// or `previous[previous_cursor..match_ix]`, its ordering is the same as
    /// last frame's. Otherwise its ordering is worked out from `recorded`,
    /// leaving `previous_cursor` in place on a miss so insertions and
    /// in-place edits resynchronise on the next bounds.
    fn replay(&mut self, bounds: &Bounds<U>) -> Option<u32> {
        let cursor = self.previous_cursor;
        if let Some((previous_bounds, ordering)) = self.previous.get(cursor)
            && previous_bounds == bounds
        {
            self.previous_cursor = cursor + 1;
            if self.changed.bounds.is_empty() {
                return Some(*ordering);
            }
            return self.replay_matched(bounds, *ordering);
        }

        if cursor < self.previous.len() {
            let search_start = cursor + 1;
            let search_end = (search_start + RESYNC_LOOKAHEAD).min(self.previous.len());
            let window = &self.previous[search_start..search_end];
            let found = window
                .iter()
                .position(|(previous_bounds, _)| previous_bounds == bounds);
            let checked = match found {
                Some(offset) => offset + 1,
                None => window.len(),
            };
            self.replay_search_budget = self.replay_search_budget.checked_sub(checked)?;
            if let Some(offset) = found {
                let match_ix = search_start + offset;
                let previous_ordering = self.previous[match_ix].1;
                for (skipped_bounds, _) in &self.previous[cursor..match_ix] {
                    self.changed.push(skipped_bounds);
                }
                self.previous_cursor = match_ix + 1;
                return self.replay_matched(bounds, previous_ordering);
            }
        }

        self.replay_search_budget = self.replay_search_budget.checked_sub(self.recorded.len())?;
        let rect = Rect::from_bounds(bounds);
        let ordering = self.max_intersecting_recorded(&rect) + 1;
        self.changed.push(bounds);
        Some(ordering)
    }

    /// Resolves a replay step whose `bounds` matched an entry in `previous`
    /// with `previous_ordering`, once any skipped entries have been added to
    /// `changed`.
    fn replay_matched(&mut self, bounds: &Bounds<U>, previous_ordering: u32) -> Option<u32> {
        let meets_changed = self.changed.might_meet(bounds) && {
            self.replay_search_budget = self
                .replay_search_budget
                .checked_sub(self.changed.bounds.len())?;
            self.changed
                .bounds
                .iter()
                .any(|changed| changed.intersects(bounds))
        };
        if !meets_changed {
            return Some(previous_ordering);
        }
        self.replay_search_budget = self.replay_search_budget.checked_sub(self.recorded.len())?;
        let rect = Rect::from_bounds(bounds);
        let ordering = self.max_intersecting_recorded(&rect) + 1;
        if previous_ordering != ordering {
            self.changed.push(bounds);
        }
        Some(ordering)
    }

    /// The greatest ordering among `self.recorded` intersecting `query`, or 0.
    fn max_intersecting_recorded(&self, query: &Rect<U>) -> u32 {
        let mut max = 0;
        for (other, ordering) in &self.recorded {
            if *ordering > max
                && other.origin.x < query.max_x
                && (other.origin.x.clone() + other.size.width.clone()) > query.min_x
                && other.origin.y < query.max_y
                && (other.origin.y.clone() + other.size.height.clone()) > query.min_y
            {
                max = *ordering;
            }
        }
        max
    }

    /// Builds the grid from what has been inserted since it was cleared,
    /// whose orderings were handed out without it. Their orderings are
    /// known, so there is nothing to search for, only bounds to place.
    fn build_from_recorded(&mut self) {
        let mut size = (self.grid.columns, self.grid.rows);
        for (bounds, _) in &self.recorded {
            let rect = Rect::from_bounds(bounds);
            if rect.has_area()
                && let Some((columns, rows)) =
                    self.grid.needs_edges(rect.max_x.into(), rect.max_y.into())
            {
                size = (size.0.max(columns), size.1.max(rows));
            }
        }
        if size != (self.grid.columns, self.grid.rows) {
            self.grid.resize(size.0, size.1);
        }
        for (bounds, ordering) in &self.recorded {
            let rect = Rect::from_bounds(bounds);
            if rect.has_area() {
                let spans = self.grid.spans(&rect);
                self.grid.add_area(&rect, spans, *ordering);
            } else {
                self.grid.add_degenerate(rect.clone(), *ordering);
            }
            if self.max.as_ref().is_none_or(|(_, max)| max < ordering) {
                self.max = Some((rect, *ordering));
            }
        }
    }
}

impl<U> Default for BoundsTree<U>
where
    U: Clone + Debug + Default + PartialEq,
{
    fn default() -> Self {
        BoundsTree {
            grid: Grid {
                columns: 1,
                rows: 1,
                cells: vec![Cell::EMPTY],
                entries: Vec::new(),
                degenerate: Vec::new(),
                dirty: false,
            },
            max: None,
            recorded: Vec::new(),
            previous: Vec::new(),
            previous_cursor: 0,
            replaying: false,
            changed: ChangedBounds {
                bounds: Vec::new(),
                rows: [0; CHANGED_CELLS],
                unmarked: false,
            },
            replay_search_budget: REPLAY_SEARCH_BUDGET,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BoundsTree, CELL_SIZE, CHANGED_CELLS, MAX_CELLS_PER_AXIS};
    use crate::{Bounds, Point, Size};
    use rand::{Rng, SeedableRng};

    #[test]
    fn test_insert() {
        let mut tree = BoundsTree::<f32>::default();
        let bounds1 = Bounds {
            origin: Point { x: 0.0, y: 0.0 },
            size: Size {
                width: 10.0,
                height: 10.0,
            },
        };
        let bounds2 = Bounds {
            origin: Point { x: 5.0, y: 5.0 },
            size: Size {
                width: 10.0,
                height: 10.0,
            },
        };
        let bounds3 = Bounds {
            origin: Point { x: 10.0, y: 10.0 },
            size: Size {
                width: 10.0,
                height: 10.0,
            },
        };

        // Insert the bounds into the tree and verify the order is correct
        assert_eq!(tree.insert(bounds1), 1);
        assert_eq!(tree.insert(bounds2), 2);
        assert_eq!(tree.insert(bounds3), 3);

        // Insert non-overlapping bounds and verify they can reuse orders
        let bounds4 = Bounds {
            origin: Point { x: 20.0, y: 20.0 },
            size: Size {
                width: 10.0,
                height: 10.0,
            },
        };
        let bounds5 = Bounds {
            origin: Point { x: 40.0, y: 40.0 },
            size: Size {
                width: 10.0,
                height: 10.0,
            },
        };
        let bounds6 = Bounds {
            origin: Point { x: 25.0, y: 25.0 },
            size: Size {
                width: 10.0,
                height: 10.0,
            },
        };
        assert_eq!(tree.insert(bounds4), 1); // bounds4 does not overlap with bounds1, bounds2, or bounds3
        assert_eq!(tree.insert(bounds5), 1); // bounds5 does not overlap with any other bounds
        assert_eq!(tree.insert(bounds6), 2); // bounds6 overlaps with bounds4, so it should have a different order
    }

    #[test]
    fn test_random_iterations() {
        let max_bounds = 100;
        for seed in 1..=1000 {
            // let seed = 44;
            let mut tree = BoundsTree::default();
            let mut rng = rand::rngs::StdRng::seed_from_u64(seed as u64);
            let mut expected_quads: Vec<(Bounds<f32>, u32)> = Vec::new();

            // Insert a random number of random AABBs into the tree.
            let num_bounds = rng.random_range(1..=max_bounds);
            for _ in 0..num_bounds {
                let min_x: f32 = rng.random_range(-100.0..100.0);
                let min_y: f32 = rng.random_range(-100.0..100.0);
                let width: f32 = rng.random_range(0.0..50.0);
                let height: f32 = rng.random_range(0.0..50.0);
                let bounds = Bounds {
                    origin: Point { x: min_x, y: min_y },
                    size: Size { width, height },
                };

                let expected_ordering = expected_quads
                    .iter()
                    .filter_map(|quad| quad.0.intersects(&bounds).then_some(quad.1))
                    .max()
                    .unwrap_or(0)
                    + 1;
                expected_quads.push((bounds, expected_ordering));

                // Insert the AABB into the tree and collect intersections.
                let actual_ordering = tree.insert(bounds);
                assert_eq!(actual_ordering, expected_ordering);
            }
        }
    }

    fn random_bounds(rng: &mut rand::rngs::StdRng) -> Bounds<f32> {
        Bounds {
            origin: Point {
                x: rng.random_range(-100.0..100.0),
                y: rng.random_range(-100.0..100.0),
            },
            size: Size {
                width: rng.random_range(0.0..50.0),
                height: rng.random_range(0.0..50.0),
            },
        }
    }
    fn fill(tree: &mut BoundsTree<f32>, frame: &[Bounds<f32>]) {
        tree.clear();
        let mut inserted: Vec<(Bounds<f32>, u32)> = Vec::new();
        for bounds in frame {
            let expected = inserted
                .iter()
                .filter_map(|(other, order)| other.intersects(bounds).then_some(*order))
                .max()
                .unwrap_or(0)
                + 1;
            assert_eq!(tree.insert(*bounds), expected);
            inserted.push((*bounds, expected));
        }
    }

    /// A tree hands out last fill's orderings again while the bounds come in
    /// as they did then, and builds itself the moment they stop. Each frame
    /// here follows the one before for a while and then goes its own way, or
    /// repeats it, or differs from the start, and every ordering is checked
    /// against every bounds inserted before it in that frame.
    #[test]
    fn replaying_the_last_fill_gives_what_inserting_it_would() {
        for seed in 1..=300 {
            let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
            let mut tree = BoundsTree::default();
            let count = rng.random_range(1..=120);
            let first: Vec<_> = (0..count).map(|_| random_bounds(&mut rng)).collect();
            fill(&mut tree, &first);

            // Follows the last fill for a while, then diverges.
            let kept = rng.random_range(0..=count);
            let mut second: Vec<_> = first[..kept].to_vec();
            second.extend((0..rng.random_range(0..=60)).map(|_| random_bounds(&mut rng)));
            fill(&mut tree, &second);

            // Repeats it exactly.
            fill(&mut tree, &second);

            // Differs from the first bounds on.
            let third: Vec<_> = (0..count).map(|_| random_bounds(&mut rng)).collect();
            fill(&mut tree, &third);
        }
    }

    /// A frame that repeats the last one but for a few bounds scattered
    /// through it — a label grown by a digit, a row inserted or taken out —
    /// is replayed past each of them, and must still give every bounds the
    /// ordering inserting it afresh would. Frames with changes enough to
    /// exhaust what replaying may search are built as before, from wherever
    /// that happens.
    #[test]
    fn replaying_past_scattered_changes_gives_what_inserting_it_would() {
        for seed in 1..=300 {
            let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
            let mut tree = BoundsTree::default();
            let count = rng.random_range(1..=if seed % 10 == 0 { 800 } else { 150 });
            let mut frame: Vec<_> = (0..count).map(|_| random_bounds(&mut rng)).collect();
            fill(&mut tree, &frame);
            for _ in 0..6 {
                for _ in 0..rng.random_range(0..=count / 8 + 1) {
                    let at = rng.random_range(0..frame.len().max(1));
                    match rng.random_range(0..10) {
                        0 if !frame.is_empty() => {
                            frame.remove(at);
                        }
                        1 => frame.insert(at.min(frame.len()), random_bounds(&mut rng)),
                        _ if !frame.is_empty() => {
                            let grown = &mut frame[at];
                            grown.size.width += rng.random_range(-5.0..5.0);
                        }
                        _ => {}
                    }
                }
                fill(&mut tree, &frame);
            }
        }
    }

    /// The random cases above stay small enough that few nodes ever split
    /// more than once. These are large enough for splits to reach several
    /// levels up, and still checked against every bounds inserted before.
    #[test]
    fn test_random_iterations_deep_enough_to_split_every_level() {
        for seed in 1..=10 {
            let mut tree = BoundsTree::default();
            let mut rng = rand::rngs::StdRng::seed_from_u64(seed as u64);
            let mut expected_quads: Vec<(Bounds<f32>, u32)> = Vec::new();
            for _ in 0..2000 {
                let bounds = Bounds {
                    origin: Point {
                        x: rng.random_range(-1000.0..1000.0),
                        y: rng.random_range(-1000.0..1000.0),
                    },
                    size: Size {
                        width: rng.random_range(0.0..80.0),
                        height: rng.random_range(0.0..80.0),
                    },
                };
                let expected_ordering = expected_quads
                    .iter()
                    .filter_map(|quad| quad.0.intersects(&bounds).then_some(quad.1))
                    .max()
                    .unwrap_or(0)
                    + 1;
                expected_quads.push((bounds, expected_ordering));
                assert_eq!(tree.insert(bounds), expected_ordering);
            }
        }
    }

    /// A frame repeating the last one but for a few bounds, where bounds of
    /// every awkward kind come and go, and lie anywhere — past the cells
    /// changed bounds are marked in too — is still replayed only as far as
    /// inserting it afresh would give.
    #[test]
    fn replaying_past_awkward_changes_gives_what_inserting_it_would() {
        let edge = CELL_SIZE as f32;
        let coordinate = |rng: &mut rand::rngs::StdRng| match rng.random_range(0..14) {
            0 => f32::INFINITY,
            1 => f32::NEG_INFINITY,
            2 => f32::NAN,
            3 => rng.random_range(-4..(CHANGED_CELLS as i32 + 4)) as f32 * edge,
            4..8 => rng.random_range(-3..8) as f32 * edge,
            8 => rng.random_range(0.0..(CHANGED_CELLS as f32 + 8.) * edge),
            _ => rng.random_range(-2.0 * edge..6.0 * edge),
        };
        let length = |rng: &mut rand::rngs::StdRng| match rng.random_range(0..12) {
            0 => 0.,
            1 => -rng.random_range(0.0..edge),
            2 => f32::INFINITY,
            3 => f32::NAN,
            4..7 => rng.random_range(0..4) as f32 * edge,
            _ => rng.random_range(0.0..3.0 * edge),
        };
        let awkward = |rng: &mut rand::rngs::StdRng| Bounds {
            origin: Point {
                x: coordinate(rng),
                y: coordinate(rng),
            },
            size: Size {
                width: length(rng),
                height: length(rng),
            },
        };
        for seed in 1..=400 {
            let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
            let mut tree = BoundsTree::default();
            let mut frame: Vec<_> = (0..rng.random_range(1..200))
                .map(|_| awkward(&mut rng))
                .collect();
            fill(&mut tree, &frame);
            for _ in 0..4 {
                for _ in 0..rng.random_range(0..6) {
                    let at = rng.random_range(0..frame.len());
                    frame[at] = awkward(&mut rng);
                }
                fill(&mut tree, &frame);
            }
        }
    }

    /// Bounds the grid can't simply file under the cells they reach into:
    /// ones on cells' edges, covering cells whole or reaching past the grid,
    /// without a width or height, negative, infinite or not a number. Each
    /// still gets the ordering comparing it with every bounds before it gives.
    #[test]
    fn awkward_bounds_are_ordered_as_comparing_them_with_all_would() {
        let edge = CELL_SIZE as f32;
        let coordinate = |rng: &mut rand::rngs::StdRng| match rng.random_range(0..12) {
            0 => f32::INFINITY,
            1 => f32::NEG_INFINITY,
            2 => f32::NAN,
            3 => rng.random_range(-4..(MAX_CELLS_PER_AXIS as i32 + 4)) as f32 * edge,
            4..8 => rng.random_range(-3..8) as f32 * edge,
            _ => rng.random_range(-2.0 * edge..6.0 * edge),
        };
        let length = |rng: &mut rand::rngs::StdRng| match rng.random_range(0..10) {
            0 => 0.,
            1 => -rng.random_range(0.0..edge),
            2 => f32::INFINITY,
            3..6 => rng.random_range(0..4) as f32 * edge,
            _ => rng.random_range(0.0..3.0 * edge),
        };
        for seed in 1..=400 {
            let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
            let mut tree = BoundsTree::default();
            for _ in 0..3 {
                let frame: Vec<_> = (0..rng.random_range(1..200))
                    .map(|_| Bounds {
                        origin: Point {
                            x: coordinate(&mut rng),
                            y: coordinate(&mut rng),
                        },
                        size: Size {
                            width: length(&mut rng),
                            height: length(&mut rng),
                        },
                    })
                    .collect();
                tree.forget();
                let mut inserted: Vec<(Bounds<f32>, u32)> = Vec::new();
                for bounds in &frame {
                    let expected = inserted
                        .iter()
                        .filter_map(|(other, order)| other.intersects(bounds).then_some(*order))
                        .max()
                        .unwrap_or(0)
                        + 1;
                    assert_eq!(tree.insert(*bounds), expected, "seed {seed}: {bounds:?}");
                    inserted.push((*bounds, expected));
                }
            }
        }
    }

    #[test]
    fn clear_without_previous_does_not_replay() {
        let mut tree = BoundsTree::<f32>::default();
        tree.clear();
        assert!(!tree.replaying);
        assert!(!tree.grid.dirty);

        let frame = [Bounds {
            origin: Point { x: 0.0, y: 0.0 },
            size: Size {
                width: 100.0,
                height: 100.0,
            },
        }];
        fill(&mut tree, &frame);
        assert!(!tree.replaying);
        assert!(tree.grid.dirty);

        // An empty frame clears `recorded`; the following frame has no previous
        // bounds to replay against and goes straight to the grid.
        tree.clear();
        assert!(tree.replaying);
        assert!(!tree.grid.dirty);
        tree.clear();
        assert!(!tree.replaying);
        assert!(!tree.grid.dirty);
    }

    #[test]
    fn unchanged_replay_leaves_grid_clean() {
        let frame: Vec<_> = (0..200)
            .map(|i| Bounds {
                origin: Point {
                    x: (i % 10) as f32 * 80.0,
                    y: (i / 10) as f32 * 40.0,
                },
                size: Size {
                    width: 60.0,
                    height: 30.0,
                },
            })
            .collect();
        let mut tree = BoundsTree::default();
        fill(&mut tree, &frame);
        assert!(tree.grid.dirty);

        fill(&mut tree, &frame);
        assert!(tree.replaying);
        assert!(!tree.grid.dirty);

        fill(&mut tree, &frame);
        assert!(tree.replaying);
        assert!(!tree.grid.dirty);
    }

    #[test]
    fn replay_resynchronises_across_insertions_deletions_and_replacements() {
        let base: Vec<_> = (0..1200)
            .map(|i| Bounds {
                origin: Point {
                    x: (i % 20) as f32 * 60.0,
                    y: (i / 20) as f32 * 24.0,
                },
                size: Size {
                    width: 48.0,
                    height: 18.0,
                },
            })
            .collect();
        let mut tree = BoundsTree::default();
        fill(&mut tree, &base);

        // Single insertion early in the frame (e.g., blinking caret or extra digit).
        let mut inserted = base.clone();
        inserted.insert(
            40,
            Bounds {
                origin: Point { x: 12.0, y: 50.0 },
                size: Size {
                    width: 2.0,
                    height: 16.0,
                },
            },
        );
        fill(&mut tree, &inserted);
        assert!(tree.replaying);

        // Single deletion returning to the original frame.
        fill(&mut tree, &base);
        assert!(tree.replaying);

        // Multi-primitive deletion (a whole row removed).
        let mut deleted = base.clone();
        deleted.drain(100..120);
        fill(&mut tree, &deleted);
        assert!(tree.replaying);

        // Multi-primitive replacement of different length.
        fill(&mut tree, &base);
        let mut replaced = base.clone();
        let replacement: Vec<_> = (0..24)
            .map(|i| Bounds {
                origin: Point {
                    x: (i as f32) * 20.0,
                    y: 250.0,
                },
                size: Size {
                    width: 14.0,
                    height: 14.0,
                },
            })
            .collect();
        replaced.splice(200..220, replacement);
        fill(&mut tree, &replaced);
        assert!(tree.replaying);

        // Duplicate stacked bounds across deletion and insertion.
        let r = Bounds {
            origin: Point { x: 10.0, y: 10.0 },
            size: Size {
                width: 40.0,
                height: 20.0,
            },
        };
        let s = Bounds {
            origin: Point { x: 20.0, y: 15.0 },
            size: Size {
                width: 40.0,
                height: 20.0,
            },
        };
        let x = Bounds {
            origin: Point { x: 0.0, y: 0.0 },
            size: Size {
                width: 15.0,
                height: 15.0,
            },
        };
        let mut dup_tree = BoundsTree::default();
        fill(&mut dup_tree, &[r, r, s]);
        fill(&mut dup_tree, &[r, s]);
        assert!(dup_tree.replaying);
        fill(&mut dup_tree, &[r, r, s]);
        assert!(dup_tree.replaying);
        fill(&mut dup_tree, &[x, r, r, s]);
        assert!(dup_tree.replaying);
    }

    #[test]
    fn replaying_past_awkward_shifts_gives_what_inserting_it_would() {
        let edge = CELL_SIZE as f32;
        let coordinate = |rng: &mut rand::rngs::StdRng| match rng.random_range(0..16) {
            0 => f32::INFINITY,
            1 => f32::NEG_INFINITY,
            2 => f32::NAN,
            3 => 1e9,
            4 => rng.random_range(-4..(CHANGED_CELLS as i32 + 4)) as f32 * edge,
            5..9 => rng.random_range(-3..8) as f32 * edge,
            9 => rng.random_range(0.0..(CHANGED_CELLS as f32 + 8.) * edge),
            _ => rng.random_range(-2.0 * edge..6.0 * edge),
        };
        let length = |rng: &mut rand::rngs::StdRng| match rng.random_range(0..14) {
            0 => 0.,
            1 => -rng.random_range(0.0..edge),
            2 => f32::INFINITY,
            3 => f32::NAN,
            4 => 1e-30,
            5..8 => rng.random_range(0..4) as f32 * edge,
            _ => rng.random_range(0.0..3.0 * edge),
        };
        let awkward = |rng: &mut rand::rngs::StdRng| Bounds {
            origin: Point {
                x: coordinate(rng),
                y: coordinate(rng),
            },
            size: Size {
                width: length(rng),
                height: length(rng),
            },
        };
        for seed in 1..=300 {
            let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
            let mut tree = BoundsTree::default();
            let mut frame: Vec<_> = (0..rng.random_range(1..200))
                .map(|_| awkward(&mut rng))
                .collect();
            fill(&mut tree, &frame);
            for _ in 0..6 {
                for _ in 0..rng.random_range(0..6) {
                    let at = rng.random_range(0..frame.len().max(1));
                    match rng.random_range(0..5) {
                        0 if !frame.is_empty() => {
                            let end = (at + rng.random_range(1..=12)).min(frame.len());
                            frame.drain(at..end);
                        }
                        1 => {
                            let count = rng.random_range(1..=8);
                            let extra: Vec<_> = (0..count).map(|_| awkward(&mut rng)).collect();
                            let pos = at.min(frame.len());
                            frame.splice(pos..pos, extra);
                        }
                        2 if !frame.is_empty() => {
                            // Duplicate an existing bounds elsewhere.
                            let copy = frame[rng.random_range(0..frame.len())];
                            frame.insert(at.min(frame.len()), copy);
                        }
                        _ if !frame.is_empty() => {
                            frame[at] = awkward(&mut rng);
                        }
                        _ => {}
                    }
                }
                fill(&mut tree, &frame);
            }
        }
    }

    #[test]
    fn grid_cell_boundary_and_collapsed_spans_match_oracle() {
        let edge = CELL_SIZE as f32;
        let frame = vec![
            // Exact cell-boundary-aligned rectangles.
            Bounds {
                origin: Point { x: 0.0, y: 0.0 },
                size: Size {
                    width: edge,
                    height: edge,
                },
            },
            Bounds {
                origin: Point { x: edge, y: 0.0 },
                size: Size {
                    width: edge,
                    height: edge,
                },
            },
            Bounds {
                origin: Point { x: 0.0, y: edge },
                size: Size {
                    width: 2.0 * edge,
                    height: edge,
                },
            },
            Bounds {
                origin: Point { x: 0.0, y: 0.0 },
                size: Size {
                    width: 3.0 * edge,
                    height: 3.0 * edge,
                },
            },
            // Positive width that rounds away when added to origin in f32.
            Bounds {
                origin: Point { x: edge, y: edge },
                size: Size {
                    width: 1e-30,
                    height: 1e-30,
                },
            },
            Bounds {
                origin: Point {
                    x: edge - 1e-4,
                    y: edge - 1e-4,
                },
                size: Size {
                    width: 1e-30,
                    height: 1e-30,
                },
            },
            Bounds {
                origin: Point { x: 0.0, y: 0.0 },
                size: Size {
                    width: 2e9,
                    height: 2e9,
                },
            },
            Bounds {
                origin: Point { x: 1e9, y: 1e9 },
                size: Size {
                    width: 1.0,
                    height: 1.0,
                },
            },
        ];
        let mut tree = BoundsTree::default();
        fill(&mut tree, &frame);
        fill(&mut tree, &frame);
        let mut shifted = frame.clone();
        shifted.remove(1);
        fill(&mut tree, &shifted);
    }
}
