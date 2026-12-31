// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A charter on trial runs the bench before the CEO is asked to staff it (`candidateBench.eval.ts`, ORG-142 and ORG-144).
//!
//! `KNOX_ORG_WORKSPACE=<repo> KNOX_ORG_CANDIDATE=<name> cargo test -p knox_org --lib -- --ignored --nocapture candidate_bench`
//!
//! It reads `.knoxcoder/org/roles/<name>.md` of the repo, runs the ten epics without the charter and with it at the head of a team, and files
//! the question to the CEO in the repo's Department, whose inbox shows it. The team owns the paths of the class of a hired specialist, those in
//! the memory scopes of another charter, or `KNOX_ORG_CANDIDATE_GLOBS`. No model is asked.

use super::*;
use crate::chart::PresetSetting;
use crate::department::Office;
use crate::hiring::{BenchRun, FAILURE_CLASSES, propose_hire, propose_promotion};
use crate::org_files::OrgFiles;
use crate::ownership::OwnershipMap;
use crate::store::OrgStore;
use crate::testing::project::Project;
use anyhow::{Context, anyhow};
use knox_types::ConfigValidationError;
use knox_util::fs_ide::FileSystemIde;
use knox_util::uri;
use std::path::Path;

fn problem(errors: Vec<ConfigValidationError>) -> anyhow::Error {
    anyhow!(errors.into_iter().map(|error| error.message).collect::<Vec<_>>().join("; "))
}

/// The charter leads a team that owns the paths of its class.
fn staffed(preset: OrgPreset, charter: &Charter, class: &FailureClass) -> Result<OrgChart> {
    let mut charters = CharterSet::builtin().staffed_from(preset);
    charters.charters.insert(charter.name.clone(), charter.clone());
    let (base, _) = OrgChart::build(None, &charters, &BuildOptions { preset: Some(preset), source: None }).map_err(problem)?;
    let yaml = with_specialist(&base, None, &charter.name, class)?;
    Ok(OrgChart::of_yaml(&yaml, "org.yaml", &charters, preset).map_err(problem)?.0)
}

async fn bench(chart_of: impl Fn(OrgPreset) -> Result<OrgChart>) -> Result<BenchTotals> {
    let mut measured = Vec::new();
    for epic in &BENCH {
        let mut replay = Replay::with_other_seats(epic.name, chart_of(epic.preset)?);
        if epic.name == "parallel" {
            replay.all_green_in_any_order();
        }
        let ran = run_epic(&replay, replay.message()).await.with_context(|| epic.name)?;
        measured.push(measure(&replay, &ran.epic.id, epic.seeded.as_slice()));
    }
    Ok(BenchTotals::of(&measured))
}

/// The question to the CEO, or why there is none.
async fn candidate(workspace: &Path, name: &str, globs: &[&str]) -> Result<(BenchRun, Result<DecisionRequest, String>)> {
    let files = OrgFiles::new(workspace);
    let text = files.read_charter(name)?.with_context(|| format!("there is no charter {name}"))?;
    let charter = Charter::parse(&text, &format!("{name}.md"), CharterOrigin::Workspace).map_err(|error| anyhow!(error))?;
    ensure!(charter.candidate, "{name} is not a candidate");
    let hired = FAILURE_CLASSES.iter().find(|class| class.specialist() == name);
    let own;
    let class = if let Some(class) = hired {
        class
    } else {
        let scoped = charter.memory_scope.iter().filter_map(|scope| scope.strip_prefix("file:"));
        let mut owns: Vec<&str> = if globs.is_empty() { scoped.collect() } else { globs.to_vec() };
        if owns.is_empty() {
            owns.push("**");
        }
        let kept: Vec<&'static str> = owns.into_iter().map(|glob| &*glob.to_string().leak()).collect();
        let id = re!(r"(?i)[^a-z0-9-]").replace_all(name, "-").into_owned().leak();
        own = FailureClass { id, label: name.to_string().leak(), globs: kept.leak() };
        &own
    };
    let baseline = bench(|preset| Ok(chart(preset))).await?;
    let with_hire = bench(|preset| staffed(preset, &charter, class)).await?;
    let run = BenchRun { with_hire, baseline };

    let ide = FileSystemIde::new(uri::from_path(workspace));
    let charters = CharterSet::load(&ide).await;
    let (chart, _) = OrgChart::load(&ide, &charters, PresetSetting::Auto).await.map_err(problem)?;
    let store = Arc::new(OrgStore::open(&workspace.to_string_lossy())?);
    let ownership = OwnershipMap::new(&chart.teams, &[]);
    let office = Office::new(store.clone(), chart, ownership);
    let question = if hired.is_some() { propose_hire(&office, &files, class, &run) } else { propose_promotion(&office, &files, name, &run) };
    store.close();
    Ok((run, question?))
}

#[tokio::test]
#[ignore = "files a question in a repo of the user: see the top of this file"]
async fn candidate_bench() {
    let setting = |name: &str| std::env::var(name).ok().map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
    let (Some(workspace), Some(name)) = (setting("KNOX_ORG_WORKSPACE"), setting("KNOX_ORG_CANDIDATE")) else {
        return println!("KNOX_ORG_WORKSPACE and KNOX_ORG_CANDIDATE name the repo and the charter");
    };
    let globs = setting("KNOX_ORG_CANDIDATE_GLOBS").unwrap_or_default();
    let globs: Vec<&str> = globs.split(',').map(str::trim).filter(|glob| !glob.is_empty()).collect();
    let workspace = knox_util::paths::real(Path::new(&workspace)).unwrap();
    let (run, question) = candidate(&workspace, &name, &globs).await.unwrap();
    println!("{}", crate::bench::table(&[("without it", run.baseline), (&name, run.with_hire)]));
    println!("{} waits in the inbox", question.unwrap().id);
}

#[tokio::test]
async fn a_charter_on_trial_is_put_before_the_ceo() {
    let project = Project::plain(&[("src/api.ts", "export {};\n")]).await;
    let charter = |name: &str, status: &str| {
        project.write(
            &format!(".knoxcoder/org/roles/{name}.md"),
            format!("---\nname: {name}\ndescription: Reviews the API\nrole: tech-lead\noutputSchema: review\n{status}memoryScope: [\"file:src/**\"]\n---\nYou review it.\n"),
        );
    };
    charter("api-reviewer", "status: candidate\n");
    charter("kconfig-specialist", "status: candidate\n");
    charter("at-work", "");
    for name in ["api-reviewer", "kconfig-specialist"] {
        let (run, question) = candidate(&project.root(), name, &[]).await.unwrap();
        assert_eq!(run.problems(), Vec::<String>::new(), "{run:?}");
        assert_eq!((run.with_hire.epics, run.with_hire.catch_rate), (10, 1.0));
        let question = question.unwrap();
        assert!(question.question.starts_with(&format!("Promote {name}?")), "{question:?}");
        let store = OrgStore::open(&project.root().to_string_lossy()).unwrap();
        assert_eq!(store.get::<DecisionRequest>(&question.id).unwrap().unwrap().state, question.state);
    }
    // Nothing is staffed before the CEO says so.
    assert!(!project.root().join(".knoxcoder/org.yaml").exists());
    for (name, problem) in [("at-work", "not a candidate"), ("nobody", "no charter")] {
        let error = candidate(&project.root(), name, &[]).await.unwrap_err().to_string();
        assert!(error.contains(problem), "{error}");
    }
}
