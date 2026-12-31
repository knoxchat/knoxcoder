// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tiers in the database (MEM-15, MEM-75). Writing, attribution and sleep compute them; no clock does.

use super::{Db, FromRow, compression, fts, list, organization};
use crate::forgetting::{Leaf, Vitals};
use crate::fsrs;
use crate::tiers::{Circumstances, classify};
use crate::time;
use crate::types::{MemoryKind, MemoryRef, MemoryTier};
use crate::value::Params;
use anyhow::Result;
use knox_util::clock;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

/// The columns that decide the life of a memory.
struct LeafRow {
    id: i64,
    /// Empty for no session.
    session: String,
    tier: String,
    leaf: Leaf,
    pinned: bool,
    stability: Option<f64>,
    difficulty: Option<f64>,
    i0: Option<f64>,
    importance: Option<f64>,
    helpful: f64,
    unhelpful: f64,
    last_accessed_at: Option<String>,
    created_at: Option<String>,
}

impl LeafRow {
    fn select(kind: MemoryKind, condition: &str) -> String {
        let (category, session, pinned) = match kind {
            MemoryKind::Semantic => {
                ("category", "source_session_id", "id IN (SELECT memory_id FROM brain_tags WHERE memory_type = 'semantic' AND tag = 'pinned')")
            }
            MemoryKind::Episodic => ("NULL", "session_id", "0"),
        };
        format!(
            "SELECT id, {session} AS session, tier, {category} AS category, {pinned} AS pinned, stability, difficulty, i0, importance_score, helpful_count,
                    unhelpful_count, last_accessed_at, created_at
               FROM {} WHERE {condition}",
            kind.table()
        )
    }

    fn vitals(&self) -> Vitals<'_> {
        Vitals {
            leaf: self.leaf,
            stability: self.stability,
            difficulty: self.difficulty,
            i0: self.i0,
            importance: self.importance,
            helpful: self.helpful,
            unhelpful: self.unhelpful,
            last_accessed_at: self.last_accessed_at.as_deref(),
            created_at: self.created_at.as_deref(),
        }
    }
}

impl FromRow for LeafRow {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let row = super::row::Columns(row);
        Ok(Self {
            id: row.int("id")?,
            session: row.text("session")?,
            tier: row.text("tier")?,
            leaf: row.opt_word("category")?.map_or(Leaf::Episodic, Leaf::Semantic),
            pinned: row.flag("pinned")?,
            stability: row.opt_real("stability")?,
            difficulty: row.opt_real("difficulty")?,
            i0: row.opt_real("i0")?,
            importance: row.opt_real("importance_score")?,
            helpful: row.real("helpful_count", 0.0)?,
            unhelpful: row.real("unhelpful_count", 0.0)?,
            last_accessed_at: row.opt_text("last_accessed_at")?,
            created_at: row.opt_text("created_at")?,
        })
    }
}

/// What a use of a memory does to its stability and difficulty (MEM-14, [`fsrs`]). The only caller is attribution: being
/// retrieved or shown changes nothing. FIX-33: a helpful use also restarts the clock of R, so a second one a minute later
/// adds almost nothing; a harmful one does not.
pub fn strengthen(db: &Db, kind: MemoryKind, id: i64, outcome: fsrs::Outcome) -> Result<Option<fsrs::State>> {
    let row: Option<LeafRow> = db.row(&LeafRow::select(kind, "id = ?"), [id])?;
    let Some(row) = row else { return Ok(None) };
    let now = clock::now_ms();
    let state = fsrs::Params::from(&*db.config()).apply_to(&row.vitals(), outcome, now);
    let used_at = match outcome {
        fsrs::Outcome::Unused => return Ok(Some(state)),
        fsrs::Outcome::Helpful => Some(time::to_sqlite(now)),
        fsrs::Outcome::Harmful => None,
    };
    db.run(
        &format!("UPDATE {} SET stability = ?, difficulty = ?, last_accessed_at = COALESCE(?, last_accessed_at) WHERE id = ?", kind.table()),
        (state.stability, state.difficulty, used_at, id),
    )?;
    Ok(Some(state))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Recomputed {
    pub promoted: usize,
    pub demoted: usize,
    pub unchanged: usize,
    pub active: usize,
    pub frozen: usize,
}

/// Decides tiers as of now.
struct Classifier<'a> {
    params: Params,
    now: i64,
    /// The memories in working memory.
    active: &'a HashSet<MemoryRef>,
    /// The sessions used within the last half hour.
    sessions: HashSet<String>,
}

impl<'a> Classifier<'a> {
    fn new(db: &Db, active: &'a HashSet<MemoryRef>) -> Result<Self> {
        let (config, now) = (db.config(), clock::now_ms());
        let minutes = config.consolidate_active_session_minutes.floor();
        let minutes = if minutes.is_finite() && minutes != 0.0 { minutes.max(1.0) } else { 30.0 };
        let since = time::to_sqlite(now - (minutes * 60_000.0) as i64);
        let sessions: Vec<String> = db.values("SELECT id FROM brain_sessions WHERE updated_at >= datetime(?)", [since])?;
        Ok(Self { params: Params::from(&*config), now, active, sessions: sessions.into_iter().collect() })
    }

    fn tier(&self, kind: MemoryKind, row: &LeafRow) -> MemoryTier {
        let active = self.active.contains(&MemoryRef { kind, id: row.id }) || self.sessions.contains(&row.session);
        classify(&row.vitals(), Circumstances { active, pinned: row.pinned }, &self.params, self.now)
    }
}

/// Writes the tier of every memory that is neither erased nor archived: an archived one keeps the tier the user gave it.
/// `active` are the memories in working memory.
pub fn recompute(db: &Db, active: &HashSet<MemoryRef>) -> Result<Recomputed> {
    let mut result = Recomputed::default();
    db.atomic(|| {
        let classifier = Classifier::new(db, active)?;
        for kind in [MemoryKind::Semantic, MemoryKind::Episodic] {
            let rows: Vec<LeafRow> = db.rows(&LeafRow::select(kind, "tombstoned_at IS NULL AND archived_at IS NULL"), [])?;
            let mut changed: BTreeMap<MemoryTier, Vec<i64>> = BTreeMap::new();
            for row in &rows {
                let (from, to) = (MemoryTier::parse_or_default(&row.tier), classifier.tier(kind, row));
                result.active += usize::from(to == MemoryTier::Active);
                result.frozen += usize::from(to == MemoryTier::Frozen);
                match to.cmp(&from) {
                    std::cmp::Ordering::Less => result.promoted += 1,
                    std::cmp::Ordering::Equal => result.unchanged += 1,
                    std::cmp::Ordering::Greater => result.demoted += 1,
                }
                if to.as_str() != row.tier {
                    changed.entry(to).or_default().push(row.id);
                }
            }
            for (tier, ids) in changed {
                set(db, kind, &ids, tier)?;
            }
        }
        fts::sync_frozen(db)
    })?;
    Ok(result)
}

fn set(db: &Db, kind: MemoryKind, ids: &[i64], tier: MemoryTier) -> Result<()> {
    let sql = format!("UPDATE {} SET tier = ? WHERE id IN (SELECT value FROM json_each(?)) AND tombstoned_at IS NULL", kind.table());
    db.run(&sql, (tier, list(ids)))?;
    Ok(())
}

/// Writes the tier of one memory after a use (MEM-17) and returns it. An erased or archived one keeps its own.
pub fn refresh(db: &Db, kind: MemoryKind, id: i64, active: &HashSet<MemoryRef>) -> Result<Option<MemoryTier>> {
    let row: Option<LeafRow> = db.row(&LeafRow::select(kind, "id = ?"), [id])?;
    let Some(row) = row else { return Ok(None) };
    let kept = format!("SELECT 1 FROM {} WHERE id = ? AND (tombstoned_at IS NOT NULL OR archived_at IS NOT NULL)", kind.table());
    if db.exists(&kept, [id])? {
        return Ok(Some(MemoryTier::parse_or_default(&row.tier)));
    }
    let tier = Classifier::new(db, active)?.tier(kind, &row);
    if tier.as_str() != row.tier {
        db.atomic(|| {
            set(db, kind, &[id], tier)?;
            if tier == MemoryTier::Frozen { fts::freeze(db, kind, &[id]) } else { fts::thaw(db, kind, &[id]) }
        })?;
    }
    Ok(Some(tier))
}

const STALE_SAMPLE: i64 = 24;
const STALE_MIN_ROWS: usize = 8;

/// Do half of the oldest memories that are labelled hot belong elsewhere? Old versions labelled every new row hot.
fn look_stale(db: &Db) -> Result<bool> {
    let none = HashSet::new();
    let classifier = Classifier { params: Params::from(&*db.config()), now: clock::now_ms(), active: &none, sessions: HashSet::new() };
    let mut sample = Vec::new();
    for kind in [MemoryKind::Semantic, MemoryKind::Episodic] {
        let oldest = LeafRow::select(kind, "tombstoned_at IS NULL AND tier IN ('hot', 'active') ORDER BY created_at ASC, id ASC LIMIT ?");
        sample.extend(db.rows::<LeafRow>(&oldest, [STALE_SAMPLE])?.into_iter().map(|row| (kind, row)));
    }
    sample.sort_by(|(_, a), (_, b)| (&a.created_at, a.id).cmp(&(&b.created_at, b.id)));
    sample.truncate(STALE_SAMPLE as usize);
    let wrong = sample.iter().filter(|(kind, row)| !matches!(classifier.tier(*kind, row), MemoryTier::Hot | MemoryTier::Active)).count();
    Ok(sample.len() >= STALE_MIN_ROWS && wrong >= sample.len().div_ceil(2))
}

/// Computes the tiers again when the stored ones look stale. The Memory page asks for it, so it happens at most every ten
/// minutes.
pub fn recompute_if_stale(db: &Db, active: &HashSet<MemoryRef>) -> Result<Option<Recomputed>> {
    let now = clock::now_ms();
    if now - db.tiers_recomputed_at.get() < 10 * 60 * 1000 || !look_stale(db)? {
        return Ok(None);
    }
    db.tiers_recomputed_at.set(now);
    recompute(db, active).map(Some)
}

/// What [`consolidate`] did. No memory is lost: a colder tier only costs less.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Consolidated {
    pub tiers: Recomputed,
    /// The long cold and frozen memories that got a pointer.
    pub pointed: usize,
}

/// The five tiers again, then pointers to the cold and frozen memories and the plain text of those in use. Sleep takes the
/// same steps, with a rest after each.
pub fn consolidate(db: &Db, active: &HashSet<MemoryRef>) -> Result<Consolidated> {
    let tiers = recompute(db, active)?;
    super::safety::prune_dangling_leaves(db)?;
    let pointed = compression::point_at(db, &[MemoryTier::Cold, MemoryTier::Frozen])?;
    if tiers.promoted > 0 {
        compression::expand_live(db)?;
    }
    Ok(Consolidated { tiers, pointed })
}

/// The facts the user pinned.
pub fn pinned(db: &Db) -> Result<HashSet<i64>> {
    let ids: Vec<i64> = db.values("SELECT memory_id FROM brain_tags WHERE memory_type = 'semantic' AND tag = ?", [organization::PINNED])?;
    Ok(ids.into_iter().collect())
}
