// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-48, MEM-43: the report about Knox itself (`selfAnalysis.ts`), which a maintainer runs by hand in the repository.
//!
//! It begins with the error rates of retrieval, then the health of the project, and proposals for the thresholds. It writes its
//! own file and nothing else, and sends nothing.

use super::brain_file::Attribution;
use super::health::{self, Commit, Inputs, Project, RecipeHealth, Scan};
use super::number;
use super::theorem::{Coverage, Errors, Section, points};
use super::tuning::{Gate, History, Recalled, Replayed, Tuning};
use crate::channel_refit::{Channel, Current};
use crate::types::AttributionRow;
use anyhow::{Context as _, Result};
use knox_util::js;
use knox_util::redact::redact_secrets;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The commits of `git log --name-only --pretty=format:@@%h`, with the files below one of the folders.
pub fn commits(log: &str, folders: &[String]) -> Vec<Commit> {
    let mut commits: Vec<Commit> = Vec::new();
    for line in log.split('\n').map(js::trim).filter(|line| !line.is_empty()) {
        if let Some(id) = line.strip_prefix("@@") {
            commits.push(Commit { id: id.into(), paths: Vec::new() });
        } else if let Some(commit) = commits.last_mut()
            && folders.iter().any(|folder| line.starts_with(folder.as_str()))
            && line.rsplit('/').next() != Some("package-lock.json")
        {
            commit.paths.push(line.into());
        }
    }
    commits.retain(|commit| !commit.paths.is_empty());
    commits
}

/// A recorded history from a file, `{ relevance, replays, attribution, current }`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recorded {
    pub recalled: Vec<Recalled>,
    pub replays: Vec<Replayed>,
    pub attribution: Option<Attribution>,
}

impl Recorded {
    pub fn parse(json: &str) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(default)]
        struct File {
            relevance: Vec<Recalled>,
            replays: Vec<Replayed>,
            attribution: Option<Vec<Value>>,
            current: Value,
        }
        impl Default for File {
            fn default() -> Self {
                Self { relevance: Vec::new(), replays: Vec::new(), attribution: None, current: Value::Null }
            }
        }
        let file: File = serde_json::from_str(json).context("not a history of Knox")?;
        let row = |row: &Value| {
            let helpful = number(&row["helpful"]).map(|helpful| helpful == 1.0);
            // A row with an outcome and no word about it was cited.
            let cited = if row["cited"].is_null() { helpful.is_some() } else { number(&row["cited"]) == Some(1.0) };
            let channel = row["channel"].as_str().map(str::to_owned);
            AttributionRow { injected: number(&row["injected"]) == Some(1.0), cited, helpful, channel, ..AttributionRow::default() }
        };
        let mut current = Current::default();
        current.theta = number(&file.current["theta"]).unwrap_or(current.theta);
        for channel in Channel::ALL {
            let weight = current.weights.get_mut(*channel);
            *weight = number(&file.current["weights"][channel.as_str()]).unwrap_or(*weight);
        }
        let attribution = file.attribution.map(|rows| Attribution { rows: rows.iter().map(row).collect(), current });
        Ok(Self { recalled: file.relevance, replays: file.replays, attribution })
    }
}

pub struct Options<'a> {
    pub repo: &'a Path,
    /// The folders of the repository that are Knox, with `/`.
    pub folders: &'a [&'a str],
    /// The folder with `package.json` and `docs/known-issues.md`.
    pub package: &'a Path,
    pub git_log: &'a str,
    pub history: Recorded,
    /// `baseline.json` of the memory bench, or null.
    pub baseline: &'a Value,
    /// `theorem-errors.json` of the scale bench, or null.
    pub scale: &'a Value,
    pub recipes: Option<RecipeHealth>,
    /// The section about the Department (ORG-087) in Markdown, when it has run in the repository.
    pub org: Option<&'a str>,
    pub gate: &'a dyn Gate,
}

pub fn report(options: &Options<'_>, now_ms: i64) -> String {
    let folders: Vec<_> = options.folders.iter().map(|folder| folder.replace('\\', "/")).map(|folder| folder.trim_end_matches('/').to_owned()).collect();
    let mut scan = Scan::default();
    for folder in &folders {
        let found = health::scan(&options.repo.join(folder));
        scan.markers.extend(found.markers.into_iter().map(|marker| health::Marker { file: format!("{folder}/{}", marker.file), ..marker }));
        scan.files += found.files;
        scan.lines += found.lines;
    }
    let folders: Vec<_> = folders.iter().map(|folder| format!("{folder}/")).collect();
    let inputs = Inputs {
        project: Project::read(options.package),
        folder_name: options.repo.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
        generated_at: js::iso_string(now_ms),
        commits: commits(options.git_log, &folders),
        scan,
        recipes: options.recipes.clone(),
        ..Inputs::default()
    };

    let history = History { recalled: &options.history.recalled, replays: &options.history.replays, attribution: options.history.attribution.as_ref() };
    let mut seen = BTreeSet::new();
    let theorem = Section {
        points: points(options.scale).into_iter().filter(|point| seen.insert(point.n.to_bits())).collect(),
        errors: Errors::best_of(options.scale, options.baseline),
        false_inject_rate: number(&options.baseline["falseInjectRate"]),
        coverage: history.attribution.filter(|_| !history.is_empty()).map(|log| Coverage::of(&log.rows)),
        wrong_apply_rate: inputs.recipes.as_ref().map(|recipes| recipes.wrong_apply_rate),
    };
    let baseline = if options.baseline.is_object() {
        let shown = |name: &str| format!("{name} {}", number(&options.baseline[name]).map_or_else(|| "n/a".into(), js::number_to_string));
        format!("- {}", ["recallAtK", "precision", "falseInjectRate", "tokensMean"].map(shown).join(", "))
    } else {
        "- No baseline supplied.".into()
    };
    let tuning = if history.is_empty() {
        "No recorded history or brain_attribution log was supplied, so no threshold proposal was made. Pass `--history <file.json>` with \
         `{ relevance, replays, attribution }` or a live `--brain` sqlite."
            .into()
    } else {
        Tuning::of(&history, options.gate).text(&inputs.generated_at)
    };
    let org = options.org.map_or("## Org (Knox Department)\n\nNo org store for this workspace (the Department has not run here).", |org| org.trim_end());
    let text = format!(
        "{}\n\n{}\n{}\n## Memory bench baseline\n\n{baseline}\n\n## Threshold tuning\n\n{tuning}\n\n{org}\n\n## Next steps\n\n\
         - Read the theorem numbers, hot files, and flaky tests above; open issues by hand if they are real.\n- Nothing in this file was sent anywhere.\n",
        health::intro(&inputs),
        theorem.text(),
        health::sections(&inputs),
    );
    redact_secrets(&text).into_owned()
}

/// Writes the report of a day into `folder`, usually `docs/self-improve`.
pub fn save(report: &str, folder: &Path, now_ms: i64) -> Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let path = folder.join(format!("{}-self-improve.md", js::truncate(&js::iso_string(now_ms), 10)));
    knox_util::atomic::write(&path, report)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::super::health::Audit;
    use super::super::tuning::tests::ByScore;
    use super::*;
    use knox_util::testing::TempDir;
    use serde_json::json;

    /// 2026-10-13.
    const NOW: i64 = 1_791_849_600_000;

    fn repo() -> TempDir {
        let root = TempDir::new("self-analysis");
        std::fs::create_dir_all(root.path().join("pkg/src")).unwrap();
        std::fs::write(root.path().join("pkg/package.json"), r#"{"name":"knox","dependencies":{"a":"1"}}"#).unwrap();
        std::fs::write(root.path().join("pkg/src/x.ts"), "// TODO one\n// FIXME two\n").unwrap();
        root
    }

    #[test]
    fn the_log_of_git_by_commit() {
        let log = "@@aaa111\nextensions/knox/src/a.ts\ndocs/other.md\n\n@@bbb222\ndocs/other.md\n\n@@ccc333\nextensions/knox/package-lock.json\nextensions/knox/src/a.ts";
        let commit = |id: &str| Commit { id: id.into(), paths: vec!["extensions/knox/src/a.ts".into()] };
        assert_eq!(commits(log, &["extensions/knox/".into()]), [commit("aaa111"), commit("ccc333")]);
    }

    #[test]
    fn a_report_without_a_history() {
        let root = repo();
        let baseline = json!({
            "recallAtK": 1, "precision": 1, "falseInjectRate": 0, "tokensMean": 10, "sigma": 1, "epsilon_b": null, "epsilon_b_note": "n/a — flat FTS",
            "epsilon_s": 0, "theorem_held": false,
        });
        let options = Options {
            repo: root.path(),
            folders: &["pkg/"],
            package: &root.path().join("pkg"),
            git_log: "@@a1\npkg/src/x.ts\n@@a2\npkg/src/x.ts\n",
            history: Recorded::default(),
            baseline: &baseline,
            scale: &Value::Null,
            recipes: None,
            org: None,
            gate: &ByScore,
        };
        let text = report(&options, NOW);
        assert_eq!(
            text,
            "# Project health: knox\n\nGenerated 2026-10-13T00:00:00.000Z. Local only; nothing was sent anywhere.\n\n\
             ## Theorem\n\n- Rec vs N: not published\n- σ 1, ε_Ω 0, ε_B n/a — flat FTS, ε_S 0, theorem_held false\n- false-inject: 0\n\
             - attribution coverage: not collected\n- recipe wrongApplyRate: not collected\n\n\
             ## Dependencies\n\n- Runtime: 1, dev: 0\n- Audit: not run (provide `npm audit --json` output to include it)\n\n\
             ## Flaky tests\n\nNone seen across sessions.\n\n## Hot files (commit churn)\n\n- `pkg/src/x.ts`: 2 commits\n\n\
             ## TODO / FIXME density\n\n- 1 TODO, 1 FIXME in 1 files (666.7 per 1000 lines)\n- `pkg/src/x.ts`: 1 TODO, 1 FIXME\n\n\
             ## Undocumented known issues\n\nEvery observed issue is covered by `docs/known-issues.md`.\n\n\
             ## Recipes\n\nNot collected (pass recipe stats from Memory Brain to include them).\n\n\
             ## Memory bench baseline\n\n- recallAtK 1, precision 1, falseInjectRate 0, tokensMean 10\n\n\
             ## Threshold tuning\n\nNo recorded history or brain_attribution log was supplied, so no threshold proposal was made. \
             Pass `--history <file.json>` with `{ relevance, replays, attribution }` or a live `--brain` sqlite.\n\n\
             ## Org (Knox Department)\n\nNo org store for this workspace (the Department has not run here).\n\n\
             ## Next steps\n\n- Read the theorem numbers, hot files, and flaky tests above; open issues by hand if they are real.\n\
             - Nothing in this file was sent anywhere.\n"
        );
        let path = save(&text, &root.path().join("docs/self-improve"), NOW).unwrap();
        assert_eq!(path, root.path().join("docs/self-improve/2026-10-13-self-improve.md"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    }

    #[test]
    fn a_report_with_the_whole_history() {
        let root = repo();
        let rows: Vec<_> = (0..10)
            .map(|n| json!({ "injected": 1, "cited": i32::from(n < 3), "helpful": (n < 3).then_some(1), "channel": if n == 1 { "graph" } else { "lexical" } }))
            .collect();
        let history = Recorded::parse(&json!({ "attribution": rows }).to_string()).unwrap();
        let scale = json!({
            "sigma": 0.2, "epsilon_b": 0.05, "epsilon_s": 0.2, "theorem_held": true,
            "points": [{ "n": 1000, "rec": 0.9 }, { "n": 10000, "rec": 0.85 }, { "n": 1000, "rec": 0.1 }],
        });
        let recipes = RecipeHealth {
            verified: 2,
            candidate: 1,
            quarantined: 1,
            unlinked_verified: 1,
            wrong_reuse: 3,
            replays: 6,
            wrong_apply_rate: 0.5,
            audit: Audit { skips: 4, skip_reasons: [("no_oracle".to_owned(), 3)].into(), near_misses: 2, wrong_apply_rate: None },
        };
        let options = Options {
            repo: root.path(),
            folders: &["pkg"],
            package: &root.path().join("pkg"),
            git_log: "",
            history,
            baseline: &json!({ "recallAtK": 1, "precision": 0.5, "falseInjectRate": 0.12, "tokensMean": 20, "epsilon_s": 0.2, "theorem_held": false }),
            scale: &scale,
            recipes: Some(recipes),
            org: Some("## Org (Knox Department)\n\n- Tickets: 3\n"),
            gate: &ByScore,
        };
        let text = report(&options, NOW);
        for part in [
            "- Rec vs N: N=1000 Rec=0.9; N=10000 Rec=0.85\n- σ 0.2, ε_Ω 0, ε_B 0.05, ε_S 0.2, theorem_held true\n- false-inject: 0.12\n\
             - attribution coverage: 30% (3/10 injects have an outcome)\n- recipe wrongApplyRate: 0.5\n\n## Dependencies",
            "- Verified: 2, candidate: 1, quarantined: 1\n- Unlinked verified (no workflow memory): 1\n",
            "- Capture skips: 4 (no_oracle 3)\n",
            "## Threshold tuning\n\nGenerated 2026-10-13T00:00:00.000Z. Fits θ",
            "- Current: 0.35\n- Proposed: 0.3\n",
            "(`fusion.channelWeights`)",
            "\n\n## Org (Knox Department)\n\n- Tickets: 3\n\n## Next steps\n",
        ] {
            assert!(text.contains(part), "{part}\n---\n{text}");
        }
        assert!(!text.contains("Not collected") && !text.contains("checkpoint"));
    }

    #[test]
    fn a_history_from_a_file() {
        let json = r#"{
            "relevance": [{ "relevant": true, "input": { "query": "q", "fts5": 0.6, "queryEntities": ["Knox"], "mismatchCount": 1 } }],
            "replays": [{ "score": 0.9, "outcome": "failed_verify" }],
            "attribution": [{ "injected": 1, "helpful": 0, "score": 0.2, "mem_type": "semantic" }, { "injected": 0, "helpful": null, "channel": null }],
            "current": { "theta": 0.5, "weights": { "lexical": 1.2 } }
        }"#;
        let found = Recorded::parse(json).unwrap();
        assert_eq!((found.recalled[0].input.fts5, &found.recalled[0].input.query_entities[..]), (0.6, &["Knox".to_owned()][..]));
        assert_eq!(found.replays[0].outcome.as_str(), "failed_verify");
        let log = found.attribution.unwrap();
        assert_eq!((log.rows[0].cited, log.rows[0].helpful, log.rows[1].injected, log.rows[1].cited), (true, Some(false), false, false));
        assert_eq!((log.current.theta, log.current.weights.lexical, log.current.weights.graph), (0.5, 1.2, 0.3));
        assert_eq!(Recorded::parse("{}").unwrap(), Recorded::default());
        assert!(Recorded::parse("7").is_err());
    }
}
