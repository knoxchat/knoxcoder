// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-43: a report about the health of a project (`healthReport.ts`), as a file in `~/.knoxcoder/reports`. Nothing here uses
//! the network: the caller brings the result of `npm audit`.

use crate::recipes::Status;
use indexmap::{IndexMap, IndexSet};
use knox_types::protocol::host::RecipeMetrics;
use knox_util::js;
use knox_util::redact::redact_secrets;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::cmp::Reverse;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// `metadata.vulnerabilities` of `npm audit --json`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Vulnerabilities {
    pub critical: u64,
    pub high: u64,
    pub moderate: u64,
    pub low: u64,
}

impl Vulnerabilities {
    pub fn parse(json: &str) -> Option<Self> {
        let json: Value = serde_json::from_str(json).ok()?;
        Self::deserialize(&json["metadata"]["vulnerabilities"]).ok()
    }
}

#[derive(Clone, Debug)]
pub struct TestRun {
    pub name: String,
    pub is_passed: bool,
    pub session_id: String,
}

/// The files of a commit in `git log`. This is no checkpoint, neither of the workspace nor of the brain.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub file: String,
    pub todo: usize,
    pub fixme: usize,
}

/// What a scan found in the sources.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scan {
    pub markers: Vec<Marker>,
    pub files: usize,
    pub lines: usize,
}

/// What the audit log of the checkpoints says about recipes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Audit {
    pub skips: u32,
    pub skip_reasons: IndexMap<String, u32>,
    pub near_misses: u32,
    /// `None` without a replay in the log.
    pub wrong_apply_rate: Option<f64>,
}

/// From the numbers of the dashboard (`knox_checkpoints::engine::dashboard::recipes`).
impl From<RecipeMetrics> for Audit {
    fn from(found: RecipeMetrics) -> Self {
        Self {
            skips: found.skips.unwrap_or(0),
            skip_reasons: found.skip_reasons.unwrap_or_default(),
            near_misses: found.near_misses.unwrap_or(0),
            wrong_apply_rate: (found.attempts > 0).then_some(found.wrong_apply_rate),
        }
    }
}

/// The counts of one recipe.
#[derive(Clone, Copy, Debug)]
pub struct Tally {
    pub status: Status,
    /// Whether it has a fact in the brain.
    pub is_linked: bool,
    pub replays: i64,
    /// Replays that failed their check or were taken back.
    pub wrong: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecipeHealth {
    pub verified: usize,
    pub candidate: usize,
    pub quarantined: usize,
    pub unlinked_verified: usize,
    pub wrong_reuse: i64,
    pub replays: i64,
    pub wrong_apply_rate: f64,
    pub audit: Audit,
}

impl RecipeHealth {
    pub fn of(recipes: impl IntoIterator<Item = Tally>, audit: Audit) -> Self {
        let mut out = Self::default();
        for Tally { status, is_linked, replays, wrong } in recipes {
            match status {
                Status::Verified => out.verified += 1,
                Status::Candidate => out.candidate += 1,
                Status::Quarantined => out.quarantined += 1,
                Status::Retired => {}
            }
            out.unlinked_verified += usize::from(status == Status::Verified && !is_linked);
            out.replays += replays;
            out.wrong_reuse += wrong;
        }
        let rate = if out.replays == 0 { 0.0 } else { (out.wrong_reuse as f64 / out.replays as f64).min(1.0) };
        out.wrong_apply_rate = audit.wrong_apply_rate.unwrap_or(rate);
        out.audit = audit;
        out
    }
}

/// `package.json` and `docs/known-issues.md` of a project, as far as they are there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Project {
    pub name: Option<String>,
    pub runtime_dependencies: usize,
    pub dev_dependencies: usize,
    pub known_issues: String,
}

impl Project {
    pub fn read(root: &Path) -> Self {
        let text = |path: &str| std::fs::read_to_string(root.join(path)).unwrap_or_default();
        let package: Map<String, Value> = serde_json::from_str(&text("package.json")).unwrap_or_default();
        let size = |field: &str| package.get(field).and_then(Value::as_object).map_or(0, Map::len);
        Self {
            name: package.get("name").and_then(Value::as_str).map(Into::into),
            runtime_dependencies: size("dependencies"),
            dev_dependencies: size("devDependencies"),
            known_issues: text("docs/known-issues.md"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Inputs {
    pub project: Project,
    /// The name of the project when `package.json` has none.
    pub folder_name: String,
    pub generated_at: String,
    pub audit: Option<Vulnerabilities>,
    pub test_runs: Vec<TestRun>,
    pub commits: Vec<Commit>,
    pub scan: Scan,
    /// Issues that the history shows.
    pub observed_issues: Vec<String>,
    pub recipes: Option<RecipeHealth>,
}

impl Inputs {
    /// Reads and scans a project. The history comes from the caller.
    pub fn of(root: &Path, now_ms: i64) -> Self {
        let folder_name = root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        Self { project: Project::read(root), folder_name, generated_at: js::iso_string(now_ms), scan: scan(root), ..Self::default() }
    }

    pub fn name(&self) -> &str {
        self.project.name.as_deref().unwrap_or(&self.folder_name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlakyTest<'a> {
    pub name: &'a str,
    pub passes: usize,
    pub failures: usize,
    pub sessions: usize,
}

/// Tests that both passed and failed, in at least two sessions.
pub fn flaky_tests(runs: &[TestRun]) -> Vec<FlakyTest<'_>> {
    let mut tests: IndexMap<&str, (usize, usize, IndexSet<&str>)> = IndexMap::new();
    for run in runs {
        let (passes, failures, sessions) = tests.entry(&run.name).or_default();
        *(if run.is_passed { passes } else { failures }) += 1;
        sessions.insert(&run.session_id);
    }
    let found = tests.into_iter().map(|(name, (passes, failures, sessions))| FlakyTest { name, passes, failures, sessions: sessions.len() });
    let mut found: Vec<_> = found.filter(|test| test.passes > 0 && test.failures > 0 && test.sessions >= 2).collect();
    found.sort_by(|a, b| b.failures.cmp(&a.failures).then_with(|| js::locale_compare(a.name, b.name)));
    found
}

/// The ten files that the most commits changed, at least two.
pub fn hot_files(commits: &[Commit]) -> Vec<(&str, usize)> {
    let mut counts: IndexMap<&str, usize> = IndexMap::new();
    for commit in commits {
        for path in commit.paths.iter().collect::<IndexSet<_>>() {
            *counts.entry(path).or_default() += 1;
        }
    }
    let mut found: Vec<_> = counts.into_iter().filter(|(_, count)| *count >= 2).collect();
    found.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| js::locale_compare(a.0, b.0)));
    found.truncate(10);
    found
}

/// Issues of which the document leaves out a word that counts.
pub fn undocumented<'a>(observed: &'a [String], known_issues: &str) -> Vec<&'a str> {
    let known = known_issues.to_lowercase();
    let is_missing = |issue: &&String| {
        let issue = issue.to_lowercase();
        let mut words = issue.split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit()).filter(|word| word.len() > 3);
        words.any(|word| !known.contains(word))
    };
    observed.iter().filter(is_missing).map(String::as_str).collect()
}

const MAX_FILES: usize = 5000;
const MAX_BYTES: u64 = 512 * 1024;
const SKIPPED: &[&str] = &["node_modules", ".git", "out", "dist", "build", "target", ".next"];
const SOURCES: &[&str] = &["ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "rs", "go", "c", "h", "cpp", "java", "md"];

/// Counts TODO and FIXME in the sources below `root`, in at most 5000 files. It follows no links and leaves out large files
/// and the folders of others' code.
pub fn scan(root: &Path) -> Scan {
    static TODO: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\bTODO\b"));
    static FIXME: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\bFIXME\b"));
    let mut out = Scan::default();
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop().filter(|_| out.files < MAX_FILES) {
        // A folder or a file that cannot be read is left out, as in 2.x.
        let Ok(entries) = std::fs::read_dir(root.join(&folder)) else { continue };
        let mut entries: Vec<_> = entries.flatten().filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry))).collect();
        entries.sort_by(|a, b| js::locale_compare(&a.0, &b.0));
        for (name, entry) in entries {
            if out.files >= MAX_FILES {
                break;
            }
            let Ok(kind) = entry.file_type() else { continue };
            let is_source = || name.rsplit_once('.').is_some_and(|(_, extension)| SOURCES.contains(&extension.to_ascii_lowercase().as_str()));
            if kind.is_dir() && !SKIPPED.contains(&name.as_str()) {
                folders.push(folder.join(name));
            } else if kind.is_file() && is_source() && entry.metadata().is_ok_and(|file| file.len() <= MAX_BYTES) {
                let Ok(bytes) = std::fs::read(entry.path()) else { continue };
                let text = String::from_utf8_lossy(&bytes);
                out.files += 1;
                out.lines += text.split('\n').count();
                let (todo, fixme) = (TODO.find_iter(&text).count(), FIXME.find_iter(&text).count());
                if todo + fixme > 0 {
                    let parts: Vec<_> = folder.iter().map(|part| part.to_string_lossy()).chain([name.as_str().into()]).collect();
                    out.markers.push(Marker { file: parts.join("/"), todo, fixme });
                }
            }
        }
    }
    out
}

pub(super) fn intro(inputs: &Inputs) -> String {
    format!("# Project health: {}\n\nGenerated {}. Local only; nothing was sent anywhere.", inputs.name(), inputs.generated_at)
}

/// The sections of the report, without its title.
pub(super) fn sections(inputs: &Inputs) -> String {
    let mut out = Vec::new();
    // Without an entry, a section says so.
    let mut section = |title: &str, lines: Vec<String>, none: &str| {
        let text = if lines.is_empty() { none.to_owned() } else { lines.join("\n") };
        out.push(format!("## {title}\n\n{text}\n"));
    };
    let Project { runtime_dependencies, dev_dependencies, known_issues, .. } = &inputs.project;
    let audit = inputs.audit.map_or_else(
        || "- Audit: not run (provide `npm audit --json` output to include it)".to_owned(),
        |found| format!("- Audit: {} critical, {} high, {} moderate, {} low", found.critical, found.high, found.moderate, found.low),
    );
    section("Dependencies", vec![format!("- Runtime: {runtime_dependencies}, dev: {dev_dependencies}"), audit], "");

    let flaky = flaky_tests(&inputs.test_runs);
    let flaky = flaky.iter().map(|test| format!("- `{}`: {} fail / {} pass over {} sessions", test.name, test.failures, test.passes, test.sessions));
    section("Flaky tests", flaky.collect(), "None seen across sessions.");
    let hot = hot_files(&inputs.commits).into_iter().map(|(path, changes)| format!("- `{path}`: {changes} commits"));
    section("Hot files (commit churn)", hot.collect(), "No file changed in more than one commit.");

    let Scan { markers, files, lines } = &inputs.scan;
    let (todo, fixme) = markers.iter().fold((0, 0), |sum, marker| (sum.0 + marker.todo, sum.1 + marker.fixme));
    let density = if *lines == 0 { 0.0 } else { js::round((todo + fixme) as f64 / *lines as f64 * 10_000.0) / 10.0 };
    let mut density = vec![format!("- {todo} TODO, {fixme} FIXME in {files} files ({} per 1000 lines)", js::number_to_string(density))];
    let mut most: Vec<_> = markers.iter().collect();
    most.sort_by(|a, b| Reverse(a.todo + a.fixme).cmp(&Reverse(b.todo + b.fixme)).then_with(|| js::locale_compare(&a.file, &b.file)));
    density.extend(most.iter().take(5).map(|marker| format!("- `{}`: {} TODO, {} FIXME", marker.file, marker.todo, marker.fixme)));
    section("TODO / FIXME density", density, "");

    let missing = undocumented(&inputs.observed_issues, known_issues).into_iter().map(|issue| format!("- {issue}"));
    section("Undocumented known issues", missing.collect(), "Every observed issue is covered by `docs/known-issues.md`.");

    let recipes = inputs.recipes.as_ref().map_or_else(Vec::new, |found| {
        let mut reasons: Vec<_> = found.audit.skip_reasons.iter().filter(|(_, count)| **count > 0).collect();
        reasons.sort_by(|a, b| b.1.cmp(a.1).then_with(|| js::locale_compare(a.0, b.0)));
        let reasons: Vec<_> = reasons.iter().map(|(reason, count)| format!("{reason} {count}")).collect();
        let reasons = if reasons.is_empty() { String::new() } else { format!(" ({})", reasons.join(", ")) };
        vec![
            format!("- Verified: {}, candidate: {}, quarantined: {}", found.verified, found.candidate, found.quarantined),
            format!("- Unlinked verified (no workflow memory): {}", found.unlinked_verified),
            format!(
                "- Replays: {}, wrong-reuse (failed verify + revert): {}, wrongApplyRate {}",
                found.replays,
                found.wrong_reuse,
                js::number_to_string(found.wrong_apply_rate)
            ),
            format!("- Capture skips: {}{reasons}", found.audit.skips),
            format!("- Matcher near-misses: {}", found.audit.near_misses),
        ]
    });
    section("Recipes", recipes, "Not collected (pass recipe stats from Memory Brain to include them).");
    out.join("\n")
}

/// The report in Markdown, without secrets.
pub fn report(inputs: &Inputs) -> String {
    redact_secrets(&format!("{}\n\n{}", intro(inputs), sections(inputs))).into_owned()
}

/// Saves the report of a day, in place of an earlier one.
pub fn save(report: &str, folder: &Path, project: &str, now_ms: i64) -> io::Result<PathBuf> {
    static OTHER: LazyLock<Regex> = LazyLock::new(|| js::regex(r"[^a-zA-Z0-9._-]+"));
    std::fs::create_dir_all(folder)?;
    let name = OTHER.replace_all(project, "-");
    let name = if name.is_empty() { "project" } else { js::truncate(&name, 60) };
    let path = folder.join(format!("health-{name}-{}.md", js::truncate(&js::iso_string(now_ms), 10)));
    knox_util::atomic::write(&path, report)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    /// 2026-10-13.
    const NOW: i64 = 1_791_849_600_000;

    #[test]
    fn a_flaky_test_flips_between_sessions() {
        let run = |name: &str, is_passed, session: &str| TestRun { name: name.into(), is_passed, session_id: session.into() };
        let runs = [run("a", true, "s1"), run("a", false, "s2"), run("b", false, "s1"), run("b", false, "s2"), run("c", true, "s1"), run("c", false, "s1")];
        assert_eq!(flaky_tests(&runs), [FlakyTest { name: "a", passes: 1, failures: 1, sessions: 2 }]);
    }

    #[test]
    fn hot_files_count_commits() {
        let commit = |paths: &[&str]| Commit { id: String::new(), paths: paths.iter().map(|path| (*path).into()).collect() };
        assert_eq!(hot_files(&[commit(&["b.ts", "a.ts", "a.ts"]), commit(&["a.ts"]), commit(&["b.ts", "c.ts"])]), [("a.ts", 2), ("b.ts", 2)]);
    }

    #[test]
    fn issues_that_no_one_wrote_down() {
        let observed = ["sqlite lock contention".to_owned(), "terminal hangs on windows".into(), "a b".into()];
        assert_eq!(undocumented(&observed, "Known: SQLite lock contention under soak"), ["terminal hangs on windows"]);
    }

    #[test]
    fn the_output_of_npm_audit() {
        let found = Vulnerabilities::parse(r#"{"metadata":{"vulnerabilities":{"high":2,"low":1,"info":3}}}"#);
        assert_eq!(found, Some(Vulnerabilities { critical: 0, high: 2, moderate: 0, low: 1 }));
        assert_eq!((Vulnerabilities::parse("nope"), Vulnerabilities::parse("{}")), (None, None));
    }

    #[test]
    fn the_report_of_a_small_project() {
        let root = TempDir::new("health");
        let file = |path: &str, text: &str| {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        file("package.json", r#"{"name":"mini","dependencies":{"a":"1","b":"1"}}"#);
        file("node_modules/x.js", "// TODO a\n");
        file("a.ts", "// TODO one\n// FIXME two\n");
        file("src/b.C", "// TODO_LIST TODOS TODO\n");
        file("notes.txt", "TODO\n");
        file("big.md", &"TODO\n".repeat(110_000));
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.path().join("a.ts"), root.path().join("link.ts")).unwrap();

        let inputs = Inputs::of(root.path(), NOW);
        let marker = |file: &str, todo, fixme| Marker { file: file.into(), todo, fixme };
        assert_eq!(inputs.scan, Scan { markers: vec![marker("a.ts", 1, 1), marker("src/b.C", 1, 0)], files: 2, lines: 5 });
        let text = report(&inputs);
        assert_eq!(
            text,
            "# Project health: mini\n\nGenerated 2026-10-13T00:00:00.000Z. Local only; nothing was sent anywhere.\n\n\
             ## Dependencies\n\n- Runtime: 2, dev: 0\n- Audit: not run (provide `npm audit --json` output to include it)\n\n\
             ## Flaky tests\n\nNone seen across sessions.\n\n## Hot files (commit churn)\n\nNo file changed in more than one commit.\n\n\
             ## TODO / FIXME density\n\n- 2 TODO, 1 FIXME in 2 files (600 per 1000 lines)\n- `a.ts`: 1 TODO, 1 FIXME\n- `src/b.C`: 1 TODO, 0 FIXME\n\n\
             ## Undocumented known issues\n\nEvery observed issue is covered by `docs/known-issues.md`.\n\n\
             ## Recipes\n\nNot collected (pass recipe stats from Memory Brain to include them).\n"
        );
        let path = save(&text, &root.path().join("reports"), "mini c!", NOW).unwrap();
        assert_eq!(path, root.path().join("reports/health-mini-c--2026-10-13.md"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    }

    /// P7.4.
    #[test]
    fn the_health_of_recipes() {
        let tally = |status, is_linked, replays, wrong| Tally { status, is_linked, replays, wrong };
        let audit =
            Audit { skips: 4, skip_reasons: [("secret_detected".to_owned(), 1), ("no_oracle".into(), 3)].into(), near_misses: 2, wrong_apply_rate: None };
        let tallies = [
            tally(Status::Verified, true, 3, 0),
            tally(Status::Verified, false, 1, 1),
            tally(Status::Quarantined, false, 2, 2),
            tally(Status::Candidate, false, 0, 0),
        ];
        let recipes = RecipeHealth::of(tallies, audit.clone());
        assert_eq!(
            recipes,
            RecipeHealth { verified: 2, candidate: 1, quarantined: 1, unlinked_verified: 1, wrong_reuse: 3, replays: 6, wrong_apply_rate: 0.5, audit }
        );
        let text = report(&Inputs { recipes: Some(recipes), ..Inputs::default() });
        assert!(text.ends_with(
            "## Recipes\n\n- Verified: 2, candidate: 1, quarantined: 1\n- Unlinked verified (no workflow memory): 1\n\
             - Replays: 6, wrong-reuse (failed verify + revert): 3, wrongApplyRate 0.5\n\
             - Capture skips: 4 (no_oracle 3, secret_detected 1)\n- Matcher near-misses: 2\n"
        ));
        assert_eq!(RecipeHealth::of([], Audit { wrong_apply_rate: Some(0.25), ..Audit::default() }).wrong_apply_rate, 0.25);
    }
}
