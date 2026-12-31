// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MEM-42, MEM-43: the error rates of retrieval that a bench run published, for the report (`attributionStats.ts`, and what
//! reads `theorem-errors.json` in `bench/errors.ts`). The bounds and their proof are in the docs of the Memory Brain.

use super::{field, number, r3};
use crate::types::AttributionRow;
use knox_util::js;
use serde_json::Value;

/// Said instead of ε_B when the bench had no summary tree.
pub const FLAT_FTS: &str = "n/a — flat FTS";

/// The error rates of a bench run.
#[derive(Clone, Debug, PartialEq)]
pub struct Errors {
    /// σ, the share of the memories that a query may see.
    pub sigma: f64,
    /// ε_Ω, what is relevant and outside of that share.
    pub epsilon_omega: f64,
    /// ε_B, what the beam misses per level of the tree. `Err` says why it was not measured.
    pub epsilon_b: Result<f64, String>,
    /// ε_S, what was found and did not fit into the budget.
    pub epsilon_s: f64,
    /// The recall for what fits into the budget.
    pub rec_w: Option<f64>,
    pub is_held: bool,
}

fn rounded(value: f64, digits: usize) -> String {
    js::number_to_string(js::to_fixed(value, digits).parse().unwrap_or(0.0))
}

impl Errors {
    /// From `baseline.json` or `theorem-errors.json`; `None` when it has none of the rates.
    pub fn read(raw: &Value) -> Option<Self> {
        let source = ["theorem", "theorem_errors"].map(|name| &raw[name]).into_iter().find(|value| value.is_object()).unwrap_or(raw);
        // A null is an answer here: it was not measured.
        let beam = source.as_object()?;
        let beam = ["epsilon_b", "epsilonB", "ε_B"].iter().find_map(|name| beam.get(*name));
        let is_unknown = beam.is_some_and(|beam| beam.is_null() || beam.as_str().is_some_and(|text| text.to_lowercase().contains("n/a")));
        let sigma = number(field(source, &["sigma", "σ"]));
        let selection = number(field(source, &["epsilon_s", "epsilonS", "ε_S"]));
        let omega = number(field(source, &["epsilon_omega", "epsilonOmega", "ε_Ω"]));
        let beam = beam.filter(|_| !is_unknown).and_then(number);
        if sigma.is_none() && selection.is_none() && omega.is_none() && beam.is_none() && !is_unknown {
            return None;
        }

        let rec_w = number(field(source, &["rec_w", "recW", "Rec_W"]));
        let (epsilon_s, epsilon_omega) = (selection.unwrap_or(0.0).max(0.0), omega.unwrap_or(0.0).max(0.0));
        let note = field(source, &["epsilon_b_note", "epsilonBNote"]).as_str().map(js::trim).filter(|note| !note.is_empty());
        // One query sees no level of the tree, so ε_B is not in its floor.
        let is_held = beam.is_some() && rec_w.is_none_or(|rec| rec + 1e-12 >= 1.0 - epsilon_omega - epsilon_s);
        let said = ["theorem_held", "theoremHeld"].iter().find_map(|name| source[*name].as_bool());
        Some(Self {
            sigma: sigma.unwrap_or(0.0).max(0.0),
            epsilon_omega,
            epsilon_b: beam.ok_or_else(|| note.unwrap_or(FLAT_FTS).to_owned()),
            epsilon_s,
            rec_w: rec_w.map(|rec| rec.clamp(0.0, 1.0)),
            is_held: said.unwrap_or(is_held),
        })
    }

    /// The run over a real tree, when it measured ε_B; the baseline of the fixtures often has none.
    pub fn best_of(scale: &Value, baseline: &Value) -> Option<Self> {
        let scale = Self::read(scale);
        if scale.as_ref().is_some_and(|errors| errors.epsilon_b.is_ok()) { scale } else { Self::read(baseline).or(scale) }
    }

    fn line(&self) -> String {
        format!(
            "σ {}, ε_Ω {}, ε_B {}, ε_S {}{}, theorem_held {}",
            rounded(self.sigma, 4),
            rounded(self.epsilon_omega, 3),
            self.epsilon_b.as_ref().map_or_else(Clone::clone, |rate| rounded(*rate, 3)),
            rounded(self.epsilon_s, 3),
            self.rec_w.map_or_else(String::new, |rec| format!(", Rec_W {}", rounded(rec, 3))),
            self.is_held
        )
    }
}

/// Recall among `n` memories.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub n: f64,
    pub rec: f64,
}

/// The points of a scale bench, in the list itself or below `points`, by size.
pub fn points(raw: &Value) -> Vec<Point> {
    let list = raw.as_array().or_else(|| raw["points"].as_array());
    let point = |row: &Value| {
        let point = Point { n: number(&row["n"])?, rec: number(field(row, &["rec", "recall", "recallAtK"]))? };
        (point.n > 0.0).then_some(point)
    };
    let mut points: Vec<_> = list.into_iter().flatten().filter_map(point).collect();
    points.sort_by(|a, b| a.n.total_cmp(&b.n));
    points
}

/// How many of the memories that were shown got an outcome.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Coverage {
    pub injected: usize,
    pub settled: usize,
}

impl Coverage {
    pub fn of(rows: &[AttributionRow]) -> Self {
        let shown = || rows.iter().filter(|row| row.injected);
        Self { injected: shown().count(), settled: shown().filter(|row| row.helpful.is_some()).count() }
    }

    fn text(self) -> String {
        if self.injected == 0 {
            return "n/a (no injects)".into();
        }
        let percent = js::round(self.settled as f64 / self.injected as f64 * 1000.0) / 10.0;
        format!("{}% ({}/{} injects have an outcome)", js::number_to_string(percent), self.settled, self.injected)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Section {
    pub points: Vec<Point>,
    pub errors: Option<Errors>,
    pub false_inject_rate: Option<f64>,
    pub coverage: Option<Coverage>,
    pub wrong_apply_rate: Option<f64>,
}

impl Section {
    /// The part of the report that comes first.
    pub fn text(&self) -> String {
        let points: Vec<_> =
            self.points.iter().map(|point| format!("N={} Rec={}", js::number_to_string(point.n), js::number_to_string(r3(point.rec)))).collect();
        let rate = |rate: Option<f64>, none: &str| rate.map_or_else(|| none.to_owned(), js::number_to_string);
        format!(
            "## Theorem\n\n- Rec vs N: {}\n- {}\n- false-inject: {}\n- attribution coverage: {}\n- recipe wrongApplyRate: {}\n",
            if points.is_empty() { "not published".into() } else { points.join("; ") },
            self.errors.as_ref().map_or_else(|| "σ / ε_B / ε_S: not published".into(), Errors::line),
            rate(self.false_inject_rate, "not published"),
            self.coverage.map_or_else(|| "not collected".into(), Coverage::text),
            rate(self.wrong_apply_rate, "not collected"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn coverage_counts_what_was_shown() {
        let row = |injected, helpful| AttributionRow { injected, helpful, ..AttributionRow::default() };
        let coverage = Coverage::of(&[row(true, Some(true)), row(true, Some(false)), row(true, None), row(false, Some(true))]);
        assert_eq!((coverage, coverage.text()), (Coverage { injected: 3, settled: 2 }, "66.7% (2/3 injects have an outcome)".into()));
        assert_eq!(Coverage::default().text(), "n/a (no injects)");
    }

    #[test]
    fn the_section_of_the_report() {
        let points = points(&json!({ "points": [{ "n": 10000, "rec": 0.85, "epsilon_s": 0.1 }, { "n": "1000", "recall": 0.9 }, { "n": 0, "rec": 1 }, 7] }));
        let section = Section {
            points,
            errors: Errors::read(&json!({ "sigma": 0.2, "epsilon_b": 0.05, "epsilon_s": 0.1, "theorem_held": true })),
            false_inject_rate: Some(0.12),
            coverage: Some(Coverage { injected: 10, settled: 3 }),
            wrong_apply_rate: Some(0.5),
        };
        assert_eq!(
            section.text(),
            "## Theorem\n\n- Rec vs N: N=1000 Rec=0.9; N=10000 Rec=0.85\n- σ 0.2, ε_Ω 0, ε_B 0.05, ε_S 0.1, theorem_held true\n- false-inject: 0.12\n\
             - attribution coverage: 30% (3/10 injects have an outcome)\n- recipe wrongApplyRate: 0.5\n"
        );
        assert_eq!(
            Section::default().text(),
            "## Theorem\n\n- Rec vs N: not published\n- σ / ε_B / ε_S: not published\n- false-inject: not published\n\
             - attribution coverage: not collected\n- recipe wrongApplyRate: not collected\n"
        );
    }

    #[test]
    fn rates_from_the_files_of_the_benches() {
        assert_eq!(Errors::read(&json!({ "recallAtK": 1 })), None);
        assert_eq!(Errors::read(&json!([1])), None);
        let flat = Errors::read(&json!({ "theorem": { "sigma": 1, "epsilon_b": null, "epsilonS": "0.25" } })).unwrap();
        assert_eq!((flat.epsilon_b.clone(), flat.epsilon_s, flat.is_held), (Err(FLAT_FTS.into()), 0.25, false));
        let noted = json!({ "epsilon_b": "n/a", "epsilon_b_note": " gold only " });
        assert_eq!(Errors::read(&noted).unwrap().epsilon_b, Err("gold only".into()));
        // Without the word of the bench, the recall decides.
        let measured = |rec: f64| json!({ "epsilon_b": 0.1, "epsilon_s": 0.2, "epsilon_omega": 0.1, "rec_w": rec });
        assert!(Errors::read(&measured(0.7)).unwrap().is_held && !Errors::read(&measured(0.69)).unwrap().is_held);

        assert_eq!(Errors::best_of(&measured(0.7), &json!({ "sigma": 1 })), Errors::read(&measured(0.7)));
        assert_eq!(Errors::best_of(&noted, &json!({ "sigma": 1 })), Errors::read(&json!({ "sigma": 1 })));
        assert_eq!(Errors::best_of(&noted, &Value::Null), Errors::read(&noted));
    }
}
