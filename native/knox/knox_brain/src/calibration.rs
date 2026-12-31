// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MEM-61: from the score of a memory to the chance that it helps, and the cut-off θ on that chance.
//!
//! The map is a rising step function, a least-squares fit (pool adjacent violators) of the attribution log. Each sample
//! weighs 1 / propensity, so a rarely shown memory counts as much as the many it stands for. A scope uses its own map after
//! `calibration_min_injections`, else the global one, else the cut is the top k by score. It is no model and ranks nothing.

use crate::store::{Db, attribution};
use crate::types::{AttributionRow, CiteKind};
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::js;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// So one rarely shown memory cannot decide a fit.
const WEIGHT_CAP: f64 = 20.0;
/// Injections a global map needs.
const GLOBAL_MIN_SAMPLES: usize = 40;
/// FIX-35: a memory that was shown and not cited is weak evidence against it, because models leave citations out. At full
/// weight the map learned how often a model cites, and the cut fell to its minimum.
pub(crate) const UNCITED_WEIGHT: f64 = 0.1;
/// Helpful injections a map needs.
pub const MIN_POSITIVES: usize = 10;
/// A map that refuses everything would end the data it is refitted from, so this many always pass.
const MIN_KEEP: usize = 3;
const ABLATION_PREFIX: &str = "ablation:";

#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub score: f64,
    pub helpful: bool,
    pub weight: f64,
    pub scope_key: String,
    /// The turn it comes from, which splits training from holdout in MEM-62.
    pub turn_id: String,
}

/// A step: `p` holds for the scores from `lo` to that of the next block.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub lo: f64,
    pub hi: f64,
    pub p: f64,
    /// Total weight.
    pub w: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fit {
    /// Samples used; 0 when there were too few helpful ones.
    pub n: usize,
    pub blocks: Vec<Block>,
}

/// The map in force.
#[derive(Clone, Debug, PartialEq)]
pub enum Selection {
    Scope(Fit),
    Global(Fit),
    /// None yet; `n` samples so far.
    Cold {
        n: usize,
    },
}

/// 1 / propensity, capped. Without one the memory was always shown.
pub fn weight(propensity: Option<f64>) -> f64 {
    propensity.filter(|p| p.is_finite() && *p > 0.0).map_or(1.0, |p| (1.0 / p.min(1.0)).min(WEIGHT_CAP))
}

/// Did the memory of this row help? `None` when the row says nothing: a cited one still waits for the outcome of the turn.
pub fn label(row: &AttributionRow) -> Option<bool> {
    let scored = row.score.is_some_and(|score| score.is_finite() && score > 0.0);
    let pending = row.helpful.is_none() && (row.is_ablation() || row.cited);
    (row.injected && scored && !pending).then_some(row.helpful == Some(true))
}

pub fn ablation_turn_id(turn_id: &str) -> String {
    format!("{ABLATION_PREFIX}{turn_id}")
}

/// The turn that an ablation probed.
pub(crate) fn ablated_turn(turn_id: &str) -> Option<&str> {
    turn_id.strip_prefix(ABLATION_PREFIX).filter(|turn| !turn.is_empty())
}

/// The samples of a log. The verdict of an ablation replaces the row of the turn it probed.
pub fn samples(rows: &[AttributionRow]) -> Vec<Sample> {
    let origin = |row: &AttributionRow| row.turn_id.as_deref().and_then(|turn| turn.strip_prefix(ABLATION_PREFIX)).map(str::to_owned);
    let judged: HashSet<(String, CiteKind, &str)> = rows
        .iter()
        .filter(|row| row.is_ablation() && row.helpful.is_some())
        .filter_map(|row| Some((origin(row).filter(|turn| !turn.is_empty())?, row.mem_type, row.mem_id.as_str())))
        .collect();
    let mut samples = Vec::new();
    for row in rows {
        let turn = row.turn_id.clone().unwrap_or_default();
        if !row.is_ablation() && judged.contains(&(turn.clone(), row.mem_type, row.mem_id.as_str())) {
            continue;
        }
        let (Some(helpful), Some(score)) = (label(row), row.score) else { continue };
        let uncited = !row.is_ablation() && !row.cited;
        samples.push(Sample {
            score,
            helpful,
            weight: weight(row.propensity) * if uncited { UNCITED_WEIGHT } else { 1.0 },
            scope_key: row.scope_key.clone().unwrap_or_default(),
            turn_id: origin(row).unwrap_or(turn),
        });
    }
    samples
}

impl Fit {
    pub fn of<'a>(samples: impl IntoIterator<Item = &'a Sample>) -> Self {
        let mut sorted: Vec<&Sample> = samples.into_iter().filter(|sample| sample.score.is_finite() && sample.weight > 0.0).collect();
        sorted.sort_by(|a, b| a.score.total_cmp(&b.score));
        // Equal scores are one block first, so a tie is never split.
        let mut ties: Vec<Block> = Vec::new();
        for sample in &sorted {
            let (y, w) = (f64::from(u8::from(sample.helpful)), sample.weight);
            match ties.last_mut() {
                Some(last) if last.hi == sample.score => {
                    last.p = (last.p * last.w + y * w) / (last.w + w);
                    last.w += w;
                }
                _ => ties.push(Block { lo: sample.score, hi: sample.score, p: y, w }),
            }
        }
        let mut blocks: Vec<Block> = Vec::new();
        for mut block in ties {
            while let Some(before) = blocks.pop_if(|before| before.p > block.p) {
                let w = before.w + block.w;
                block = Block { lo: before.lo, hi: block.hi, p: (before.p * before.w + block.p * block.w) / w, w };
            }
            blocks.push(block);
        }
        Self { n: sorted.len(), blocks }
    }

    /// The chance at `score`; below the first block that of the first.
    pub fn predict(&self, score: f64) -> f64 {
        let Some(first) = self.blocks.first().filter(|_| score.is_finite()) else { return 0.0 };
        self.blocks.iter().take_while(|block| block.lo <= score).last().unwrap_or(first).p
    }

    /// `p` never falls and `lo` always rises.
    pub fn is_monotone(&self) -> bool {
        self.blocks.windows(2).all(|pair| pair[1].p >= pair[0].p - 1e-12 && pair[1].lo > pair[0].lo)
    }
}

impl Selection {
    pub fn of(scope: Option<Fit>, global: Option<Fit>, min_injections: f64) -> Self {
        let n = [&scope, &global].into_iter().flatten().map(|fit| fit.n).max().unwrap_or(0);
        if let Some(fit) = scope.filter(|fit| fit.n as f64 >= min_injections && !fit.blocks.is_empty()) {
            return Self::Scope(fit);
        }
        match global {
            Some(fit) if fit.n >= GLOBAL_MIN_SAMPLES && !fit.blocks.is_empty() => Self::Global(fit),
            _ => Self::Cold { n },
        }
    }

    pub const fn fit(&self) -> Option<&Fit> {
        match self {
            Self::Scope(fit) | Self::Global(fit) => Some(fit),
            Self::Cold { .. } => None,
        }
    }

    /// The candidates that pass, of a list with the best first: those with a chance of at least θ and the pinned ones, or
    /// the first `top_k` while there is no map. `read` gives the score and whether the candidate is pinned.
    pub fn cut<T>(&self, ranked: Vec<T>, theta: f64, top_k: usize, read: impl Fn(&T) -> (f64, bool)) -> Vec<T> {
        let Some(fit) = self.fit() else {
            return ranked.into_iter().take(top_k.max(1)).collect();
        };
        let mut passes: Vec<bool> = ranked
            .iter()
            .map(|candidate| {
                let (score, pinned) = read(candidate);
                pinned || fit.predict(score) >= theta
            })
            .collect();
        let missing = MIN_KEEP.saturating_sub(passes.iter().filter(|passes| **passes).count());
        passes.iter_mut().filter(|passes| !**passes).take(missing).for_each(|passes| *passes = true);
        ranked.into_iter().zip(passes).filter_map(|(candidate, passes)| passes.then_some(candidate)).collect()
    }
}

// ── Persistence ───────────────────────────────────────────────────────────

/// What [`refit`] stored: the samples of each map, 0 where there were too few helpful ones.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Refitted {
    pub samples: usize,
    pub global_n: usize,
    pub scopes: IndexMap<String, usize>,
}

/// φ₇: fits the global map and one per project again and replaces the stored ones. A map that may not be used yet is stored
/// too, so its count shows.
pub fn refit(db: &Db) -> Result<Refitted> {
    let samples = samples(&attribution::log(db)?);
    let mut scopes: IndexMap<&str, Vec<&Sample>> = IndexMap::new();
    for sample in &samples {
        if !sample.scope_key.is_empty() {
            scopes.entry(&sample.scope_key).or_default().push(sample);
        }
    }
    db.atomic(|| {
        let store = |scope: &str, samples: &[&Sample]| {
            let fit = Fit::of(samples.iter().copied());
            // 0 reads as "not fitted": the cut of the cold start stays.
            let n = if samples.iter().filter(|sample| sample.helpful).count() >= MIN_POSITIVES { fit.n } else { 0 };
            db.run("INSERT INTO brain_calibration (scope_key, n, points) VALUES (?, ?, ?)", (scope, n as i64, js::stringify(&fit.blocks)?))?;
            anyhow::Ok(n)
        };
        db.run("DELETE FROM brain_calibration", [])?;
        let global_n = store("", &samples.iter().collect::<Vec<_>>())?;
        let scopes = scopes.iter().map(|(scope, samples)| Ok(((*scope).to_owned(), store(scope, samples)?))).collect::<Result<_>>()?;
        Ok(Refitted { samples: samples.len(), global_n, scopes })
    })
}

/// The map in force for a project.
pub fn load(db: &Db, scope_key: &str, min_injections: f64) -> Result<Selection> {
    let read = |scope: &str| -> Result<Option<Fit>> {
        let row: Option<(i64, String)> = db.row("SELECT n, points FROM brain_calibration WHERE scope_key = ?", [scope])?;
        Ok(row.and_then(|(n, points)| Some(Fit { n: usize::try_from(n).unwrap_or(0), blocks: serde_json::from_str(&points).ok()? })))
    };
    let scope = if scope_key.is_empty() { None } else { read(scope_key)? };
    Ok(Selection::of(scope, read("")?, min_injections))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{assert_close, fixture};
    use crate::types::AttributionSource;

    fn row(score: f64) -> AttributionRow {
        AttributionRow { turn_id: Some("t1".into()), mem_id: "1".into(), injected: true, score: Some(score), ..AttributionRow::default() }
    }

    fn sample(score: f64, helpful: bool) -> Sample {
        Sample { score, helpful, weight: 1.0, scope_key: String::new(), turn_id: String::new() }
    }

    #[test]
    fn weights() {
        for (propensity, expected) in [(None, 1.0), (Some(0.0), 1.0), (Some(f64::NAN), 1.0), (Some(0.5), 2.0), (Some(2.0), 1.0), (Some(0.001), 20.0)] {
            assert_eq!(weight(propensity), expected, "{propensity:?}");
        }
    }

    #[test]
    fn labels() {
        assert_eq!(label(&row(0.1)), Some(false));
        assert_eq!(label(&AttributionRow { cited: true, ..row(0.1) }), None);
        assert_eq!(label(&AttributionRow { cited: true, helpful: Some(true), ..row(0.1) }), Some(true));
        assert_eq!(label(&AttributionRow { injected: false, ..row(0.1) }), None);
        assert_eq!(label(&row(0.0)), None);
        assert_eq!(label(&AttributionRow { source: AttributionSource::Ablation, ..row(0.1) }), None);
        assert_eq!(label(&AttributionRow { source: AttributionSource::Ablation, helpful: Some(false), ..row(0.1) }), Some(false));
    }

    #[test]
    fn an_ablation_replaces_the_row_it_probed() {
        let probe = AttributionRow { turn_id: Some(ablation_turn_id("t1")), source: AttributionSource::Ablation, helpful: Some(false), ..row(0.2) };
        let cited = AttributionRow { cited: true, helpful: Some(true), ..row(0.2) };
        let samples = samples(&[cited, probe, AttributionRow { mem_id: "2".into(), ..row(0.1) }]);
        assert_eq!(
            samples.iter().map(|sample| (sample.helpful, sample.weight, sample.turn_id.as_str())).collect::<Vec<_>>(),
            [(false, 1.0, "t1"), (false, UNCITED_WEIGHT, "t1")]
        );
    }

    #[test]
    fn same_fits_as_typescript() {
        #[derive(Deserialize)]
        struct Case {
            samples: Vec<(f64, u8, f64)>,
            blocks: Vec<[f64; 4]>,
        }
        for case in fixture::<Vec<Case>>("math/isotonic.json") {
            let samples: Vec<_> = case.samples.iter().map(|&(score, y, weight)| Sample { weight, ..sample(score, y == 1) }).collect();
            let fit = Fit::of(&samples);
            assert!(fit.is_monotone());
            assert_eq!((fit.n, fit.blocks.len()), (samples.len(), case.blocks.len()));
            for (block, expected) in fit.blocks.iter().zip(case.blocks) {
                assert_eq!([block.lo, block.hi], expected[..2]);
                assert_close(block.p, expected[2], 1e-12);
                assert_close(block.w, expected[3], 1e-12);
            }
        }
    }

    #[test]
    fn predictions_are_steps() {
        let fit = Fit::of(&[sample(0.1, false), sample(0.2, true), sample(0.3, false), sample(0.4, true)]);
        assert_eq!(fit.blocks.iter().map(|block| (block.lo, block.hi, block.p)).collect::<Vec<_>>(), [(0.1, 0.1, 0.0), (0.2, 0.3, 0.5), (0.4, 0.4, 1.0)]);
        assert_eq!([0.0, 0.1, 0.25, 0.35, 9.0].map(|score| fit.predict(score)), [0.0, 0.0, 0.5, 0.5, 1.0]);
        assert_eq!(Fit::default().predict(1.0), 0.0);
        assert_eq!(fit.predict(f64::NAN), 0.0);
    }

    #[test]
    fn the_scope_then_the_global_then_none() {
        let fit = |n| Some(Fit { n, blocks: vec![Block { lo: 0.0, hi: 1.0, p: 0.5, w: 1.0 }] });
        assert!(matches!(Selection::of(fit(200), fit(500), 200.0), Selection::Scope(_)));
        assert!(matches!(Selection::of(fit(199), fit(500), 200.0), Selection::Global(_)));
        assert_eq!(Selection::of(fit(12), fit(39), 200.0), Selection::Cold { n: 39 });
        assert_eq!(Selection::of(None, Some(Fit { n: 90, blocks: vec![] }), 200.0), Selection::Cold { n: 90 });
    }

    #[test]
    fn the_cut_keeps_pinned_and_never_starves() {
        let ranked = || vec![(0.9, false), (0.5, false), (0.4, false), (0.2, false), (0.1, true)];
        let cold = Selection::Cold { n: 0 };
        assert_eq!(cold.cut(ranked(), 0.35, 2, |c| *c).len(), 2);
        assert_eq!(cold.cut(ranked(), 0.35, 0, |c| *c).len(), 1);
        let map = |p| Selection::Global(Fit { n: 50, blocks: vec![Block { lo: 0.0, hi: 0.3, p: 0.0, w: 1.0 }, Block { lo: 0.4, hi: 1.0, p, w: 1.0 }] });
        assert_eq!(map(0.8).cut(ranked(), 0.35, 2, |c| *c), [(0.9, false), (0.5, false), (0.4, false), (0.1, true)]);
        assert_eq!(map(0.1).cut(ranked(), 0.35, 2, |c| *c), [(0.9, false), (0.5, false), (0.1, true)]);
        assert_eq!(map(0.1).cut(vec![(0.1, false)], 0.35, 2, |c| *c).len(), 1);
    }

    #[test]
    fn stored_maps_replace_the_old_ones() {
        let test = crate::testing::TestBrain::new();
        let db = test.db();
        let shown = |scope: &str, count: usize, helpful: usize| {
            for i in 0..count {
                db.run(
                    "INSERT INTO brain_attribution (turn_id, mem_type, mem_id, injected, cited, helpful, score, scope_key) VALUES (?, 'semantic', '1', 1, ?, ?, ?, ?)",
                    (format!("{scope}-{i}"), i < helpful, (i < helpful).then_some(1), if i < helpful { 0.9 } else { 0.1 }, scope),
                )
                .unwrap();
            }
        };
        assert_eq!(load(&db, "p1", 30.0).unwrap(), Selection::of(None, None, 30.0));
        shown("p1", 60, 20);
        shown("p2", 40, 3);
        let refitted = refit(&db).unwrap();
        // Three helpful ones are too few to say what helps in p2: its map waits, and the one of all is used.
        assert_eq!((refitted.samples, refitted.global_n, refitted.scopes["p1"], refitted.scopes["p2"]), (100, 100, 60, 0));
        let of = |scope| load(&db, scope, 30.0).unwrap();
        assert!(matches!(of("p1"), Selection::Scope(ref fit) if fit.n == 60 && fit.is_monotone()));
        assert!(matches!(of("p2"), Selection::Global(ref fit) if fit.n == 100));
        assert!(of("p1").fit().unwrap().predict(0.9) > of("p1").fit().unwrap().predict(0.1));
        db.batch("DELETE FROM brain_attribution").unwrap();
        assert_eq!(refit(&db).unwrap(), Refitted::default());
        assert_eq!(db.count("SELECT COUNT(*) FROM brain_calibration", []).unwrap(), 1);
        assert_eq!(of("p1").fit(), None);
    }
}
