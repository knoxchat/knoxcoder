// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a checkpoint changed, how risky it is to go back to, and which checkpoints belong together (CP-26, `analysis.ts`).
//! Only rules about names and numbers: nothing is sent anywhere.

use super::Engine;
use super::classify::is_binary_name;
use super::filter::posix;
use super::list::{is_listable, searchable_paths, session_id};
use super::preview::line_delta;
use crate::model::{CaptureMode, ChangeType, Checkpoint, FileSnapshot};
use crate::parallel;
use crate::store::blobs;
use crate::store::encoding::Encoding;
use indexmap::{IndexMap, IndexSet};
use knox_types::protocol::host::{AffectedFeature, AnalysisCounts, CheckpointAnalysis, GroupingSuggestion, ImpactAnalysis, RiskAssessment, RiskFactor};
use knox_util::js;
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;

/// A longer pause ends a group of checkpoints.
const TIME_GAP_MS: i64 = 30 * 60 * 1000;
const GROUP_LIMIT: usize = 50;

const LOCKFILES: &[&str] = &[
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "bun.lockb",
    "cargo.lock",
    "poetry.lock",
    "pipfile.lock",
    "go.sum",
    "gemfile.lock",
    "composer.lock",
    "flake.lock",
];

const CONFIGS: &[&str] = &[
    "package.json",
    "tsconfig.json",
    "jsconfig.json",
    "cargo.toml",
    "go.mod",
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "requirements.txt",
    "pipfile",
    "dockerfile",
    "docker-compose.yml",
    "docker-compose.yaml",
    "makefile",
    "cmakelists.txt",
    "turbo.json",
    ".eslintrc.json",
    ".eslintrc.cjs",
    "eslint.config.js",
    "eslint.config.mjs",
];

const LAYERS: &[&str] = &["src", "lib", "core", "gui", "extensions", "test", "tests", "spec", "docs", "scripts", "config", "packages", "apps"];

/// A changed file.
#[derive(Clone, Debug, Default)]
pub struct ChangedFile {
    pub path: String,
    pub change: Option<ChangeType>,
    pub binary: bool,
}

fn basename(path: &str) -> String {
    path.rsplit('/').next().unwrap_or_default().to_lowercase()
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |(folder, _)| folder)
}

fn top_level(path: &str) -> &str {
    path.split('/').next().unwrap_or_default()
}

fn is_lockfile(path: &str) -> bool {
    LOCKFILES.contains(&basename(path).as_str())
}

fn is_config(path: &str) -> bool {
    static CONFIG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.config\.(js|ts|mjs|cjs)$").expect("a constant"));
    let name = basename(path);
    CONFIGS.contains(&name.as_str()) || path.to_lowercase().contains(".github/workflows/") || CONFIG.is_match(&name)
}

fn is_test(path: &str) -> bool {
    static TEST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.(test|spec)\.[a-z0-9]+$").expect("a constant"));
    static FOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/(__tests__|tests?|spec)/").expect("a constant"));
    let name = basename(path);
    TEST.is_match(&name)
        || name.starts_with("test_") && name.ends_with(".py")
        || ["_test.go", "_test.ts", "_test.js"].iter().any(|end| name.ends_with(end))
        || FOLDER.is_match(&format!("/{}", path.to_lowercase()))
}

fn number(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

fn counts(files: &[ChangedFile]) -> AnalysisCounts {
    let unique: IndexMap<&str, &ChangedFile> = files.iter().map(|file| (file.path.as_str(), file)).collect();
    let count = |test: &dyn Fn(&ChangedFile) -> bool| number(unique.values().filter(|file| test(file)).count());
    let is_deleted = |file: &ChangedFile| file.change == Some(ChangeType::Deleted);
    let is_created = |file: &ChangedFile| file.change == Some(ChangeType::Created);
    AnalysisCounts {
        changed: number(unique.len()),
        created: count(&is_created),
        deleted: count(&is_deleted),
        modified: count(&|file| !is_deleted(file) && !is_created(file)),
        binary: count(&|file| file.binary || is_binary_name(&file.path)),
        config: count(&|file| is_config(&file.path)),
        lockfile: count(&|file| is_lockfile(&file.path)),
        tests: count(&|file| is_test(&file.path)),
    }
}

fn scope(paths: &[String], counts: &AnalysisCounts) -> (&'static str, usize) {
    let folders: IndexSet<&str> = paths.iter().map(|path| folder(path)).collect();
    let top_levels = paths.iter().map(|path| top_level(path)).filter(|top| !top.is_empty()).collect::<IndexSet<_>>().len();
    let scope = if counts.config > 0 || counts.lockfile > 0 || top_levels >= 4 {
        "SystemWide"
    } else if top_levels >= 2 {
        "CrossModule"
    } else if folders.len() > 1 || paths.len() > 3 {
        "Module"
    } else {
        "Isolated"
    };
    (scope, folders.len())
}

fn features(paths: &[String]) -> Vec<AffectedFeature> {
    let mut by_top: IndexMap<&str, Vec<String>> = IndexMap::new();
    for path in paths {
        by_top.entry(Some(top_level(path)).filter(|top| !top.is_empty()).unwrap_or(".")).or_default().push(path.clone());
    }
    by_top.sort_by(|a, own, b, other| other.len().cmp(&own.len()).then_with(|| js::locale_compare(a, b)));
    let level = |count| match count {
        8.. => "High",
        3..8 => "Medium",
        _ => "Low",
    };
    by_top.into_iter().map(|(name, files)| AffectedFeature { name: name.into(), impact_level: level(files.len()).into(), changed_files: files }).collect()
}

fn layers(paths: &[String]) -> Vec<String> {
    let mut layers = BTreeSet::new();
    for path in paths {
        layers.extend(path.split('/').map(str::to_lowercase).filter(|part| LAYERS.contains(&part.as_str())));
        if is_test(path) {
            layers.insert("test".into());
        }
        if is_config(path) || is_lockfile(path) {
            layers.insert("config".into());
        }
    }
    layers.into_iter().collect()
}

fn risk(counts: &AnalysisCounts, impact: &ImpactAnalysis) -> RiskAssessment {
    let mut factors = Vec::new();
    let mut add = |category: &str, weight: f64, description: String| {
        factors.push(RiskFactor { category: category.into(), description, weight, affected_files: Vec::new() });
    };
    if counts.deleted > 0 {
        add("Deletions", (f64::from(counts.deleted) * 1.5).min(4.0), format!("{} file(s) removed from the reconstructed tree", counts.deleted));
    }
    if counts.binary > 0 {
        add("Binary", f64::from(counts.binary).min(2.0), format!("{} binary file(s) changed", counts.binary));
    }
    if counts.config > 0 {
        add("Config", 2.0, format!("{} project config file(s) changed", counts.config));
    }
    if counts.lockfile > 0 {
        add("Lockfile", 1.5, format!("{} dependency lockfile(s) changed", counts.lockfile));
    }
    let lines = impact.lines_added.saturating_add(impact.lines_deleted);
    if lines >= 200 {
        add("Diff size", if lines >= 800 { 2.0 } else { 1.0 }, format!("{lines} lines changed"));
    }
    match impact.scope.as_str() {
        "SystemWide" => add("Scope", 1.5, "Changes span config or many top-level directories".into()),
        "CrossModule" => add("Scope", 0.5, "Changes span multiple top-level directories".into()),
        _ => {}
    }
    let sum: f64 = factors.iter().map(|factor| factor.weight).sum();
    let score = (js::round(sum * 10.0) / 10.0).min(10.0);
    let level = match score {
        7.5.. => "Critical",
        5.0.. => "High",
        2.5.. => "Medium",
        _ => "Low",
    };
    let advice = [
        (counts.deleted > 0, "Review deleted paths before restoring this checkpoint."),
        (counts.config > 0 || counts.lockfile > 0, "Reinstall or re-sync dependencies if you restore this checkpoint."),
        (counts.tests > 0, "Run the affected tests after restore or merge."),
        (score >= 5.0, "Pin this checkpoint if it is a known-good rollback point."),
    ];
    let mut recommendations: Vec<String> = advice.into_iter().filter(|(applies, _)| *applies).map(|(_, text)| text.into()).collect();
    if recommendations.is_empty() {
        recommendations.push("Low-risk change set; restore is unlikely to affect project config.".into());
    }
    RiskAssessment { level: level.into(), score, factors, recommendations }
}

fn describe(checkpoint: &Checkpoint, counts: &AnalysisCounts, impact: &ImpactAnalysis) -> String {
    let ending = if impact.unique_directories == 1 { "y" } else { "ies" };
    let mut parts = vec![
        if checkpoint.capture_mode == Some(CaptureMode::Baseline) { "Full-tree baseline" } else { "Delta" }.to_owned(),
        format!("{} file(s)", counts.changed),
        format!("{} director{ending}", impact.unique_directories),
        format!("scope {}", impact.scope),
    ];
    if impact.lines_added > 0 || impact.lines_deleted > 0 {
        parts.push(format!("+{}/-{} lines", impact.lines_added, impact.lines_deleted));
    }
    if counts.deleted > 0 {
        parts.push(format!("{} deleted", counts.deleted));
    }
    for (count, text) in [(counts.config, "includes config"), (counts.tests, "includes tests")] {
        if count > 0 {
            parts.push(text.into());
        }
    }
    let (summary, title) = (parts.join(", "), js::trim(&checkpoint.description));
    if title.is_empty() { format!("{summary}.") } else { format!("{title} — {summary}.") }
}

/// The analysis of a checkpoint that changed `files` and added and deleted that many lines (`buildCheckpointAnalysis`).
pub fn analyze(checkpoint: &Checkpoint, files: &[ChangedFile], (added, deleted): (usize, usize), group: Option<GroupingSuggestion>) -> CheckpointAnalysis {
    let files: Vec<ChangedFile> =
        files.iter().map(|file| ChangedFile { path: posix(&file.path), ..file.clone() }).filter(|file| !file.path.is_empty()).collect();
    let paths: Vec<String> = files.iter().map(|file| file.path.clone()).collect();
    let counts = counts(&files);
    let (scope, folders) = scope(&paths, &counts);
    let impact_analysis = ImpactAnalysis {
        affected_features: features(&paths),
        affected_layers: layers(&paths),
        scope: scope.into(),
        unique_directories: number(folders),
        test_files_changed: counts.tests > 0,
        lines_added: number(added),
        lines_deleted: number(deleted),
    };
    CheckpointAnalysis {
        checkpoint_id: checkpoint.id.clone(),
        generated_description: describe(checkpoint, &counts, &impact_analysis),
        risk_assessment: risk(&counts, &impact_analysis),
        impact_analysis,
        grouping_suggestion: group,
        counts,
    }
}

/// The folder at the top with the most changed files (`dominantPathPrefix`).
fn main_folder(checkpoint: &Checkpoint) -> Option<String> {
    let mut counts: IndexMap<String, usize> = IndexMap::new();
    for path in searchable_paths(checkpoint) {
        *counts.entry(top_level(&posix(path)).to_owned()).or_default() += 1;
    }
    counts.shift_remove("");
    let most = counts.values().copied().max()?;
    counts.into_iter().find(|(_, count)| *count == most).map(|(name, _)| name)
}

/// Checkpoints of the same session, made one after another, or in the same folder. The surest group first.
pub fn suggest_groups(history: &[Checkpoint], limit: usize) -> Vec<GroupingSuggestion> {
    let mut recent: Vec<&Checkpoint> = history.iter().filter(|checkpoint| is_listable(checkpoint)).collect();
    recent.sort_by_key(|checkpoint| checkpoint.created);
    let recent = &recent[recent.len().saturating_sub(limit.max(1))..];
    let mut groups = Vec::new();
    let mut add = |kind: &str, name: String, rationale: String, confidence: f64, group: &[&Checkpoint]| {
        if group.len() >= 2 {
            let checkpoint_ids: Vec<String> = group.iter().map(|checkpoint| checkpoint.id.clone()).collect();
            groups.push(GroupingSuggestion {
                id: format!("{kind}:{name}:{}", checkpoint_ids[0]),
                kind: kind.into(),
                group_name: name,
                rationale,
                confidence,
                checkpoint_ids,
            });
        }
    };
    let by = |key: &dyn Fn(&Checkpoint) -> Option<String>| {
        let mut groups: IndexMap<String, Vec<&Checkpoint>> = IndexMap::new();
        for checkpoint in recent {
            if let Some(key) = key(checkpoint).filter(|key| !key.is_empty()) {
                groups.entry(key).or_default().push(checkpoint);
            }
        }
        groups
    };
    for (session, group) in by(&|checkpoint| session_id(checkpoint).map(String::from)) {
        add("session", format!("session {}", js::truncate(&session, 8)), format!("{} checkpoints from the same session", group.len()), 0.9, &group);
    }
    for group in recent.chunk_by(|a, b| b.created.0 - a.created.0 <= TIME_GAP_MS) {
        let start = group[0].created.to_string();
        add("time", format!("burst {}", js::truncate(&start, 16)), format!("{} checkpoints within {} minutes", group.len(), TIME_GAP_MS / 60_000), 0.7, group);
    }
    for (folder, group) in by(&main_folder) {
        add("path", folder.clone(), format!("{} checkpoints mainly changing {folder}/", group.len()), 0.6, &group);
    }
    groups.sort_by(|a, b| b.confidence.total_cmp(&a.confidence).then(b.checkpoint_ids.len().cmp(&a.checkpoint_ids.len())));
    groups
}

/// The analysis as a document (`formatCheckpointAnalysisMarkdown`).
pub fn markdown(analysis: &CheckpointAnalysis, groups: &[GroupingSuggestion]) -> String {
    let CheckpointAnalysis { risk_assessment: risk, impact_analysis: impact, counts, .. } = analysis;
    let mut lines = vec![
        "# Checkpoint analysis".to_owned(),
        String::new(),
        analysis.generated_description.clone(),
        String::new(),
        format!("- **Id:** `{}`", analysis.checkpoint_id),
        format!("- **Risk:** {} ({})", risk.level, js::number_to_string(risk.score)),
        format!("- **Scope:** {}", impact.scope),
        format!("- **Files:** {} changed, {} created, {} modified, {} deleted", counts.changed, counts.created, counts.modified, counts.deleted),
        format!("- **Lines:** +{} / -{}", impact.lines_added, impact.lines_deleted),
        format!("- **Directories:** {}", impact.unique_directories),
        format!("- **Tests changed:** {}", if impact.test_files_changed { "yes" } else { "no" }),
        format!("- **Config / lockfile / binary:** {} / {} / {}", counts.config, counts.lockfile, counts.binary),
    ];
    let mut section = |title: &str, items: Vec<String>| {
        if !items.is_empty() {
            lines.extend([String::new(), format!("## {title}")]);
            lines.extend(items.into_iter().map(|item| format!("- {item}")));
        }
    };
    let factor = |factor: &RiskFactor| format!("**{}** ({}): {}", factor.category, js::number_to_string(factor.weight), factor.description);
    section("Risk factors", risk.factors.iter().map(factor).collect());
    section("Recommendations", risk.recommendations.clone());
    let feature = |feature: &AffectedFeature| format!("{} ({}, {} files)", feature.name, feature.impact_level, feature.changed_files.len());
    section("Affected areas", impact.affected_features.iter().map(feature).collect());
    let own = analysis.grouping_suggestion.as_ref();
    let others = groups.iter().filter(|group| group.checkpoint_ids.contains(&analysis.checkpoint_id) && own.is_none_or(|own| own.id != group.id));
    let group =
        |group: &GroupingSuggestion| format!("**{}** ({}, {}%): {}", group.group_name, group.kind, js::round(group.confidence * 100.0), group.rationale);
    section("Groups", own.into_iter().chain(others).map(group).collect());
    lines.join("\n") + "\n"
}

impl Engine {
    /// `None` when there is no such checkpoint.
    pub fn analyze(&self, id: &str) -> anyhow::Result<Option<CheckpointAnalysis>> {
        let Some(checkpoint) = self.find(id) else { return Ok(None) };
        let manifest = self.load(id)?;
        // The old path of a renamed file is not deleted; 2.x counted it as that.
        let changed: IndexSet<String> = changed_paths_of(&manifest.file_snapshots);
        let files: Vec<ChangedFile> = manifest
            .file_snapshots
            .iter()
            .filter(|file| changed.contains(&file.posix_path()))
            .map(|file| ChangedFile {
                path: file.posix_path(),
                change: if file.is_deleted() { Some(ChangeType::Deleted) } else { file.change_type },
                binary: Encoding::parse(&file.encoding).is_binary(),
            })
            .collect();
        let diff = self.diff(id, None)?.filter(|diff| diff.old_checkpoint.is_some());
        let lines = match diff {
            Some(diff) => {
                let is_binary = |encoding: &Option<String>| encoding.as_deref() == Some("base64");
                let text = diff.files.iter().filter(|file| !is_binary(&file.new_encoding) && !is_binary(&file.old_encoding) && !is_binary_name(&file.path));
                let deltas = text.map(|file| line_delta(file.old_content.as_deref().unwrap_or_default(), file.new_content.as_deref().unwrap_or_default()));
                deltas.fold((0, 0), |(added, deleted), delta| (added + delta.additions as usize, deleted + delta.deletions as usize))
            }
            // The first one: everything is new.
            None => (self.line_count(&manifest.file_snapshots)?, 0),
        };
        let groups = suggest_groups(&self.history(), GROUP_LIMIT);
        let mut own = groups.into_iter().filter(|group| group.checkpoint_ids.iter().any(|own| own == id));
        Ok(Some(analyze(&checkpoint, &files, lines, own.next())))
    }

    fn line_count(&self, files: &[FileSnapshot]) -> anyhow::Result<usize> {
        let key = self.read_key()?;
        let text: Vec<&FileSnapshot> =
            files.iter().filter(|file| !file.is_deleted() && !Encoding::parse(&file.encoding).is_binary() && !is_binary_name(&file.relative_path)).collect();
        let counts = parallel::map(&text, |file| {
            let bytes = match (&file.hash, &file.content) {
                (Some(hash), _) => blobs::get(&self.store, hash, key.as_ref())?,
                (None, content) => content.clone().unwrap_or_default().into_bytes(),
            };
            anyhow::Ok(if bytes.is_empty() { 0 } else { bytes.iter().filter(|byte| **byte == b'\n').count() + 1 })
        });
        counts.into_iter().sum()
    }

    pub fn suggest_groups(&self, limit: Option<usize>) -> Vec<GroupingSuggestion> {
        suggest_groups(&self.history(), limit.unwrap_or(GROUP_LIMIT))
    }
}

/// Every changed path, without the limit of the index.
fn changed_paths_of(files: &[FileSnapshot]) -> IndexSet<String> {
    let sources: IndexSet<String> = files.iter().filter_map(|file| file.renamed_from.as_deref()).map(posix).collect();
    files.iter().filter(|file| !(file.is_deleted() && sources.contains(&file.posix_path()))).map(FileSnapshot::posix_path).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Workspace, fixture};
    use serde_json::{Value, json};

    fn set(value: &Value) -> Value {
        match value {
            Value::Object(object) => object.iter().map(|(key, value)| (key.clone(), set(value))).collect(),
            Value::Array(list) => list.iter().map(set).collect(),
            Value::Number(number) => json!(number.as_f64()),
            other => other.clone(),
        }
    }

    #[test]
    fn analyses_and_groups_are_those_of_2_x() {
        let saved = fixture("analysis-2x.json");
        let history: Vec<Checkpoint> = serde_json::from_value(saved["history"].clone()).unwrap();
        let groups = suggest_groups(&history, GROUP_LIMIT);
        assert_eq!(set(&json!(groups)), set(&saved["groups"]));
        assert_eq!(set(&json!(suggest_groups(&history, 3))), set(&saved["latest"]));
        for case in saved["analyses"].as_array().unwrap() {
            let input = &case["input"];
            let id = input["checkpointId"].as_str().unwrap();
            let checkpoint: Checkpoint =
                serde_json::from_value(json!({"id": id, "description": input["description"], "captureMode": input["captureMode"]})).unwrap();
            let files: Vec<ChangedFile> = input["paths"]
                .as_array()
                .unwrap()
                .iter()
                .map(|file| ChangedFile {
                    path: file["relativePath"].as_str().unwrap().into(),
                    change: serde_json::from_value(file["changeType"].clone()).unwrap(),
                    binary: file["encoding"] == "base64",
                })
                .collect();
            let lines = ["linesAdded", "linesDeleted"].map(|key| input[key].as_u64().unwrap() as usize);
            let mut analysis = analyze(&checkpoint, &files, lines.into(), Some(groups[0].clone()).filter(|_| id == "cp_1"));
            assert_eq!(set(&json!(analysis)), set(&case["analysis"]), "{id}");
            if id == "cp_1" {
                analysis.checkpoint_id = "cp_a".into();
            }
            assert_eq!(markdown(&analysis, &groups), case["markdown"].as_str().unwrap());
        }
    }

    #[test]
    fn a_checkpoint_is_analyzed_from_what_it_changed() {
        let ws = Workspace::new(&[
            ("package.json", "{\"name\":\"demo\"}\n"),
            ("src/app.ts", "export const n = 1;\n"),
            ("src/app.test.ts", "test(\"n\", () => {});\n"),
            ("gone.ts", "export const gone = 1;\n"),
            ("old.ts", "one\ntwo\nthree\n"),
        ]);
        ws.engine.shared.set_session(Some("session-alpha".into()));
        let first = ws.checkpoint("base");
        ws.write("package.json", "{\"name\":\"demo\",\"version\":\"2\"}\n");
        ws.write("src/app.ts", "export const n = 2;\nexport const m = 3;\n");
        ws.remove("gone.ts");
        ws.remove("old.ts");
        ws.write("new.ts", "one\ntwo\nthree\n");
        let second = ws.checkpoint("risky edit");
        assert!(ws.engine.analyze("cp_missing").unwrap().is_none());
        let analysis = ws.engine.analyze(&second).unwrap().unwrap();
        let counts = analysis.counts;
        assert_eq!((counts.config, counts.deleted, counts.changed), (1, 1, 4));
        assert_eq!((analysis.impact_analysis.lines_added, analysis.impact_analysis.lines_deleted), (3, 4));
        assert_eq!((analysis.impact_analysis.scope.as_str(), analysis.risk_assessment.level.as_str()), ("SystemWide", "High"));
        assert!(analysis.generated_description.starts_with("risky edit — Delta, 4 file(s), "));
        let group = analysis.grouping_suggestion.unwrap();
        assert_eq!((group.kind.as_str(), group.checkpoint_ids), ("session", vec![first.clone(), second.clone()]));
        let kinds: Vec<String> = ws.engine.suggest_groups(None).into_iter().map(|group| group.kind).collect();
        assert_eq!(kinds, ["session", "time"]);
        let base = ws.engine.analyze(&first).unwrap().unwrap().impact_analysis;
        assert_eq!((base.lines_added, base.lines_deleted), (2 + 2 + 2 + 2 + 4, 0));
    }
}
