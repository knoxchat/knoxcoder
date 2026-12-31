// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The drafts and reports of 2.x (`tests/fixtures/self-improve.json`), byte for byte.

use super::analysis::{self, Options, Recorded};
use super::health::{self, Audit, Commit, Inputs, Marker, Project, RecipeHealth, Scan, TestRun, Vulnerabilities};
use super::issue::{self, Draft, Evidence, Folders, Report};
use super::tuning::{Gate, GateInput, History, Tuning};
use crate::recipes::self_review::{Finding, Kind};
use crate::testing::fixture;
use indexmap::IndexMap;
use knox_util::testing::TempDir;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const NOW: i64 = 1_780_315_200_000;

fn read<T: DeserializeOwned + Default>(value: &Value) -> T {
    if value.is_null() { T::default() } else { T::deserialize(value).unwrap_or_else(|error| panic!("{error}: {value}")) }
}

fn rows<'a>(all: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    all[name].as_array().unwrap().iter()
}

#[test]
fn drafts_are_those_of_2x() {
    let all: Value = fixture("self-improve.json");
    for row in rows(&all, "issues") {
        let (input, draft) = (&row["input"], &row["draft"]);
        let finding = |found: &Value| Finding {
            kind: Kind::parse(found["kind"].as_str().unwrap()).unwrap(),
            signature: read(&found["signature"]),
            count: read::<usize>(&found["count"]),
            recipe_ids: Default::default(),
        };
        let findings: Vec<_> = rows(input, "findings").map(finding).collect();
        let evidence: Vec<_> = rows(input, "evidence")
            .map(|item| Evidence { label: item["label"].as_str().unwrap(), text: item["text"].as_str().unwrap(), checkpoint_id: item["checkpointId"].as_str() })
            .collect();
        let (files, steps) = (read::<Vec<String>>(&input["suspectedFiles"]), read::<Vec<String>>(&input["repro"]));
        let folders = Folders { workspace: input["workspaceRoot"].as_str(), home: input["homeDir"].as_str() };
        let report = Report { findings: &findings, evidence: &evidence, suspected_files: &files, folders, title: input["title"].as_str(), steps: &steps };
        let ours = Draft::new(&report, NOW);
        assert_eq!((ours.title(), ours.body()), (draft["title"].as_str().unwrap(), draft["body"].as_str().unwrap()));
        assert_eq!((ours.id(), ours.created_at()), (draft["id"].as_str().unwrap(), draft["createdAt"].as_str().unwrap()));
        assert_eq!((json!(ours.suspected_files()), json!(ours.preview())), (draft["suspectedFiles"].clone(), row["preview"].clone()));
    }
    let folders = Folders { workspace: Some("/tmp/knox-fixture/shop"), home: Some("/tmp/knox-fixture/ada") };
    for row in rows(&all, "scrubbed") {
        assert_eq!(issue::scrub(row["text"].as_str().unwrap(), folders), row["scrubbed"].as_str().unwrap());
    }
}

fn recipes_of(value: &Value) -> Option<RecipeHealth> {
    value.is_object().then(|| RecipeHealth {
        verified: read(&value["verified"]),
        candidate: read(&value["candidate"]),
        quarantined: read(&value["quarantined"]),
        unlinked_verified: read(&value["unlinkedVerified"]),
        wrong_reuse: read(&value["wrongReuse"]),
        replays: read(&value["replays"]),
        wrong_apply_rate: read(&value["wrongApplyRate"]),
        audit: Audit {
            skips: read(&value["skips"]),
            skip_reasons: read(&value["skipReasons"]),
            near_misses: read(&value["nearMisses"]),
            wrong_apply_rate: None,
        },
    })
}

#[test]
fn the_health_report_is_that_of_2x() {
    let all: Value = fixture("self-improve.json");
    for row in rows(&all, "health") {
        let input = &row["inputs"];
        let run = |run: &Value| TestRun { name: read(&run["name"]), is_passed: run["passed"] == true, session_id: read(&run["sessionId"]) };
        let marker = |marker: &Value| Marker { file: read(&marker["file"]), todo: read(&marker["todo"]), fixme: read(&marker["fixme"]) };
        let inputs = Inputs {
            project: Project {
                name: Some(read(&input["projectName"])),
                runtime_dependencies: read(&input["dependencies"]["runtime"]),
                dev_dependencies: read(&input["dependencies"]["dev"]),
                known_issues: read(&input["knownIssuesDoc"]),
            },
            folder_name: "folder".into(),
            generated_at: read(&input["generatedAt"]),
            audit: input["audit"].is_object().then(|| read::<Vulnerabilities>(&input["audit"])),
            test_runs: rows(input, "testRuns").map(run).collect(),
            commits: rows(input, "commitChurn").map(|commit| Commit { id: read(&commit["commitId"]), paths: read(&commit["changedPaths"]) }).collect(),
            scan: Scan { markers: rows(input, "markers").map(marker).collect(), files: read(&input["scannedFiles"]), lines: read(&input["scannedLines"]) },
            observed_issues: read(&input["observedIssues"]),
            recipes: recipes_of(&input["recipes"]),
        };
        assert_eq!(health::report(&inputs), row["report"].as_str().unwrap());
    }
}

/// The answers of the gate of 2.x for the samples of a history.
struct Answers<'a>(&'a Value);

impl Gate for Answers<'_> {
    fn bar(&self) -> f64 {
        0.25
    }

    fn passes(&self, input: &GateInput, bar: f64) -> bool {
        let sample = self.0.as_array().unwrap().iter().find(|sample| read::<GateInput>(&sample["input"]) == *input).unwrap();
        let answer = sample["bars"].as_array().unwrap().iter().find(|answer| answer[0] == json!(bar)).unwrap();
        answer[1] == true
    }
}

#[test]
fn settings_are_tuned_as_in_2x() {
    let all: Value = fixture("self-improve.json");
    for row in rows(&all, "tuning") {
        let recorded = Recorded::parse(&row["history"].to_string()).unwrap();
        let history = History { recalled: &recorded.recalled, replays: &recorded.replays, attribution: recorded.attribution.as_ref() };
        assert_eq!(Tuning::of(&history, &Answers(&row["gate"])).report("2026-06-01T12:00:00.000Z"), row["report"].as_str().unwrap());
    }
}

#[test]
fn the_analysis_is_that_of_2x() {
    let all: Value = fixture("self-improve.json");
    let repo = &all["repo"][0];
    let dir = TempDir::new("self-improve");
    for (path, text) in read::<IndexMap<String, String>>(&repo["files"]) {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    for row in rows(&all, "analysis") {
        let options = Options {
            repo: dir.path(),
            folders: &["src/", "scripts"],
            package: dir.path(),
            git_log: repo["gitLog"].as_str().unwrap(),
            history: Recorded::parse(&row["history"].to_string()).unwrap(),
            baseline: &row["baseline"],
            scale: &row["scale"],
            recipes: recipes_of(&row["recipes"]),
            org: None,
            gate: &Answers(&row["gate"]),
        };
        let report = analysis::report(&options, NOW);
        assert_eq!(report, row["report"].as_str().unwrap());
        let path = analysis::save(&report, &dir.path().join("out"), NOW).unwrap();
        assert_eq!(path.file_name().unwrap().to_str(), row["name"].as_str());
    }
}
