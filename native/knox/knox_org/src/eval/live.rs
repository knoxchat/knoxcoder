// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Department against a single agent on the same real model (`liveBench.ts`, ORG-122). Both get the ten epics of the bench in real
//! folders, and code judges the files at the end, never a model:
//!
//! - an epic is done when the tests of its project pass and every file that it must change is changed;
//! - what the Department landed, and the bugs it let through, come from its own records;
//! - nobody reviews the single agent, so each bug that it writes gets through.
//!
//! This asks a model some hundred times:
//!
//! `KNOX_EVAL_PROVIDER=… KNOX_EVAL_MODEL=… KNOX_EVAL_API_KEY=… cargo test -p knox_org --lib -- --ignored --nocapture live_bench`
//!
//! `KNOX_EVAL_API_BASE`, `KNOX_EVAL_OUT` (the folder of the report, whose table belongs into `docs/org/bench.md`) and `KNOX_ORG_LIVE_EPICS`
//! (`feature,bug`) are optional. No seat and no agent may run commands.

use super::*;
use crate::chart::TreeSetup;
use crate::department::{Office, RepoPorts};
use crate::jobs::SeatJobs;
use crate::ownership::OwnershipMap;
use crate::policy::{check_permission, session_catalog};
use crate::seat::{SeatKit, SeatSessions};
use crate::staffing::Staffing;
use crate::store::OrgStore;
use crate::testing::project::Project;
use crate::testing::replay::Recorded;
use crate::testing::{crew_of, department_of};
use knox_agent::turn::agent_loop::{AgentLoop, CheckedByHost, LoopHost, LoopOptions, LoopTools};
use knox_brain::thompson::Seeded;
use knox_config::permissions::PermissionGate;
use knox_llm::catalog::pricing::{Cost, Usage};
use knox_llm::messages::system_prompt::SystemPrompt;
use knox_llm::model::Models;
use knox_tools::call::call_tool;
use knox_tools::context::{Services, ToolContext};
use knox_tools::registry::{Offer, basic_tools};
use knox_types::protocol::events::{ChatTurnEvent, LoopToolCall};
use knox_types::{ChatMessage, ContextItem, Llm, ModelDescription, PermissionMode, Tool, ToolCallError};
use knox_util::js;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

type Files = BTreeMap<String, String>;

/// One of the two in one epic.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Side {
    done: bool,
    tokens: i64,
    cost_usd: f64,
    wall_ms: i64,
    /// The bugs that are in the files at the end,
    escaped: usize,
    /// and those that were written at some time.
    seeded: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct DepartmentSide {
    #[serde(flatten)]
    side: Side,
    landed_green: usize,
    landed: usize,
    sod_violations: usize,
    ceo_interrupts: usize,
}

#[derive(Clone, Debug, Serialize)]
struct EpicRow {
    epic: String,
    #[serde(serialize_with = "level_name")]
    level: RiskLevel,
    department: DepartmentSide,
    single: Side,
}

fn level_name<S: serde::Serializer>(level: &RiskLevel, to: S) -> Result<S::Ok, S::Error> {
    to.collect_str(level)
}

fn read_in(files: &Files) -> impl Fn(&str) -> String {
    |path| files.get(path).cloned().unwrap_or_default()
}

/// Whether the work is done (`epicDone`). A file that the epic only reads may stay as it was.
fn is_done(epic: &BenchEpic, recorded: &Recorded, files: &Files) -> bool {
    let has_to_change = |path: &String| recorded.end.get(path) != recorded.files.get(path);
    (epic.is_green)(&read_in(files)) && recorded.end.keys().filter(|path| has_to_change(path)).all(|path| files.get(path) != recorded.files.get(path))
}

fn department_side(epic: &BenchEpic, recorded: &Recorded, metrics: &EpicMetrics, files: &Files) -> DepartmentSide {
    DepartmentSide {
        side: Side {
            done: metrics.tickets > 0 && metrics.landed == metrics.tickets && is_done(epic, recorded, files),
            tokens: metrics.tokens,
            escaped: metrics.escaped.len(),
            seeded: metrics.seeded,
            ..Side::default()
        },
        landed_green: metrics.landed_green,
        landed: metrics.landed,
        sod_violations: metrics.violations.len(),
        ceo_interrupts: metrics.ceo_interrupts,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Totals {
    epics: usize,
    done_rate: f64,
    seeded: usize,
    catch_rate: f64,
    tokens_per_epic: i64,
    cost_per_epic_usd: f64,
    wall_ms_median: i64,
}

impl Totals {
    fn of<'a>(sides: impl Iterator<Item = &'a Side>) -> Self {
        let sides: Vec<&Side> = sides.collect();
        let rounded = |value: f64, scale: f64| js::round(value * scale) / scale;
        let per_epic = |total: f64, scale: f64| if sides.is_empty() { 0.0 } else { rounded(total / sides.len() as f64, scale) };
        let count = |number: fn(&Side) -> usize| sides.iter().map(|side| number(side)).sum::<usize>();
        let (seeded, escaped) = (count(|side| side.seeded), count(|side| side.escaped));
        let mut walls: Vec<i64> = sides.iter().map(|side| side.wall_ms).collect();
        walls.sort_unstable();
        Self {
            epics: sides.len(),
            done_rate: per_epic(count(|side| usize::from(side.done)) as f64, 10_000.0),
            seeded,
            catch_rate: if seeded > 0 { rounded((seeded as f64 - escaped as f64) / seeded as f64, 10_000.0) } else { 1.0 },
            tokens_per_epic: per_epic(sides.iter().map(|side| side.tokens).sum::<i64>() as f64, 1.0) as i64,
            cost_per_epic_usd: per_epic(sides.iter().map(|side| side.cost_usd).sum(), 1e6),
            wall_ms_median: walls.get(walls.len().saturating_sub(1) / 2).copied().unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Verdict {
    ok: bool,
    reasons: Vec<String>,
    /// Of the epics with a high risk, for which a Department is made.
    department: Totals,
    single: Totals,
    sod_violations: usize,
}

/// The Department must be at least as good as the single agent on L2 and L3, must not cost more there, and nobody may break the separation
/// of duties anywhere (`liveVerdict`).
fn verdict(rows: &[EpicRow]) -> Verdict {
    let risky = || rows.iter().filter(|row| row.level >= RiskLevel::L2);
    let (department, single) = (Totals::of(risky().map(|row| &row.department.side)), Totals::of(risky().map(|row| &row.single)));
    let sod_violations = rows.iter().map(|row| row.department.sod_violations).sum();
    let number = js::number_to_string;
    let mut reasons = Vec::new();
    if department.done_rate < single.done_rate {
        reasons.push(format!("L2/L3 done rate {} < single agent {}", number(department.done_rate), number(single.done_rate)));
    }
    if department.catch_rate < single.catch_rate {
        reasons.push(format!("L2/L3 seeded-bug catch {} < single agent {}", number(department.catch_rate), number(single.catch_rate)));
    }
    if department.cost_per_epic_usd > single.cost_per_epic_usd && single.cost_per_epic_usd > 0.0 {
        let (department, single) = (number(department.cost_per_epic_usd), number(single.cost_per_epic_usd));
        reasons.push(format!("L2/L3 cost per epic ${department} > single agent ${single}"));
    }
    if sod_violations > 0 {
        reasons.push(format!("{sod_violations} separation-of-duties violation(s)"));
    }
    Verdict { ok: reasons.is_empty(), reasons, department, single, sod_violations }
}

/// For `docs/org/bench.md`: a row for each epic, then the totals and the verdict (`liveBenchMarkdown`).
fn markdown(model: &str, rows: &[EpicRow], date: &str) -> String {
    let verdict = verdict(rows);
    let seconds = |ms: i64| js::round(ms as f64 / 1_000.0);
    let percent = |share: f64| js::number_to_string(js::round(share * 1_000.0) / 10.0);
    let side = |side: &Side| {
        let done = if side.done { "yes" } else { "no" };
        let error = if side.error.is_some() { " (error)" } else { "" };
        format!("{done}{error} | {} | ${} | {} s", side.tokens, js::to_fixed(side.cost_usd, 4), seconds(side.wall_ms))
    };
    let total = |label: &str, totals: Totals| {
        let caught = if totals.seeded > 0 { format!("{}%", percent(totals.catch_rate)) } else { "n/a".into() };
        let cost = js::to_fixed(totals.cost_per_epic_usd, 4);
        let (epics, done, tokens, wall) = (totals.epics, percent(totals.done_rate), totals.tokens_per_epic, seconds(totals.wall_ms_median));
        format!("| {label} | {epics} | {done}% | {caught} | {tokens} | ${cost} | {wall} s |")
    };
    let gate = if verdict.ok { "**pass**".into() } else { format!("**fail**: {}", verdict.reasons.join("; ")) };
    let mut lines = vec![
        format!("### Live run: {model} ({date})\n"),
        "| Epic | Level | Dept done | Dept tokens | Dept cost | Dept wall | Single done | Single tokens | Single cost | Single wall |".into(),
        "| --- | --- | --- | ---: | ---: | ---: | --- | ---: | ---: | ---: |".into(),
    ];
    lines.extend(rows.iter().map(|row| format!("| {} | {} | {} | {} |", row.epic, row.level, side(&row.department.side), side(&row.single))));
    lines.extend([
        "\n| Run | Epics | Done | Seeded-bug catch | Tokens / epic | Cost / epic | Wall (median) |".into(),
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: |".into(),
        total("Department (all)", Totals::of(rows.iter().map(|row| &row.department.side))),
        total("Single agent (all)", Totals::of(rows.iter().map(|row| &row.single))),
        total("Department (L2/L3)", verdict.department),
        total("Single agent (L2/L3)", verdict.single),
        format!("\nSoD violations: {}. Gate: {gate}\n", verdict.sod_violations),
    ]);
    lines.join("\n")
}

/// The text files of a project.
fn texts(project: &Project) -> Files {
    project.files().into_iter().filter_map(|(path, bytes)| Some((path, String::from_utf8(bytes).ok()?))).collect()
}

async fn project_of(recorded: &Recorded) -> Project {
    let files: Vec<(&str, &str)> = recorded.files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    Project::repo(&files).await
}

/// Files may be changed, and nothing else that asks.
fn permissions() -> PermissionGate {
    PermissionGate { mode: PermissionMode::AcceptEdits, unattended: true, ..PermissionGate::default() }
}

fn context_of(project: &Project, llm: &Arc<dyn Llm>) -> ToolContext {
    ToolContext::new(project.editor.clone(), llm.clone(), Arc::new(Services::default()))
}

/// The tests of an epic, which only look at the files.
struct Tests(fn(&dyn Fn(&str) -> String) -> bool);

#[async_trait]
impl OrgVerifier for Tests {
    async fn verify(&self, target: &VerifyTarget) -> Result<VerifyResult> {
        let is_green = (self.0)(&|path| std::fs::read_to_string(target.root.join(path)).unwrap_or_default());
        let oracle = SoulOracle { kind: OracleKind::Test, passed: is_green, command: None, signature: None };
        let output = if is_green { "1 passing" } else { "1 failing" };
        Ok(VerifyResult { oracle: Some(oracle), output: output.into(), command: Some("test".into()) })
    }
}

async fn run_department(epic: &BenchEpic, recorded: &Recorded, llm: &Arc<dyn Llm>, cost: &dyn Fn(i64, i64) -> f64) -> DepartmentSide {
    let project = project_of(recorded).await;
    let chart = chart(epic.preset);
    let ownership = OwnershipMap::new(&chart.teams, &[]);
    let store = Arc::new(OrgStore::open(&project.root().to_string_lossy()).unwrap());
    let office = Office::new(store.clone(), chart, ownership);
    let ports = RepoPorts {
        lander: Arc::new(project.lander(TreeSource::Git)),
        verifier: Arc::new(Tests(epic.is_green)),
        trees: Arc::new(project.trees_with(TreeSetup { trees: Some(TreeSource::Git), ..TreeSetup::default() })),
        workspace_dir: Some(project.root()),
    };
    let permissions = permissions();
    let kit = SeatKit {
        context: context_of(&project, llm),
        models: HashMap::new(),
        catalog: session_catalog(&Offer::default().select(basic_tools()), &permissions),
        permissions,
        options: LoopOptions::default(),
        workspace_dir: project.root(),
        repos: BTreeMap::new(),
        memory_session: None,
    };
    let staffing = Staffing::new(office.clone(), Seeded::new(1));
    let seats = SeatSessions { office: office.clone(), memory: None, kit, staffing, jobs: SeatJobs::default(), run_id: "live".into() };
    let crew = crew_of(&department_of(office, ports), Arc::new(seats));

    let start = Instant::now();
    let ran = run_epic(&crew, &recorded.message).await;
    let wall_ms = start.elapsed().as_millis() as i64;
    let record = BenchRecord::load(&store).unwrap();
    let seeded: Vec<SeededBug> = epic.seeded.iter().map(|(file, marker)| SeededBug { ticket_id: "KX-1", file, marker }).collect();
    let metrics = record.measure("EP-1", &seeded, |seat| crew.env.role_of(seat));
    let mut department = department_side(epic, recorded, &metrics, &texts(&project));
    let spent = |tokens: fn(&LedgerEntry) -> i64| record.record.ledger.iter().map(tokens).sum::<i64>();
    let (tokens_in, tokens_out) = (spent(|row| row.tokens_in), spent(|row| row.tokens_out));
    let error = ran.err().map(|error| format!("{error:#}"));
    let done = department.side.done && error.is_none();
    department.side = Side { done, tokens: tokens_in + tokens_out, cost_usd: cost(tokens_in, tokens_out), wall_ms, error, ..department.side };
    store.close();
    department
}

/// The agent of the chat without a user.
struct Single {
    cx: ToolContext,
    permissions: PermissionGate,
    tokens: Mutex<(i64, i64)>,
}

#[async_trait]
impl LoopHost for Single {
    fn emit(&self, event: ChatTurnEvent) {
        if let ChatTurnEvent::PromptLog(log) = event {
            let usage = log.usage.unwrap_or_default();
            let mut tokens = self.tokens.lock();
            tokens.0 += usage.prompt_tokens.unwrap_or_default() as i64;
            tokens.1 += usage.completion_tokens.unwrap_or_default() as i64;
        }
    }

    async fn run(&self, tool: &Tool, call: &LoopToolCall) -> Result<Vec<ContextItem>, ToolCallError> {
        let args = Value::Object(call.args.clone());
        check_permission(&self.permissions, tool.name(), &args)?;
        let mut cx = self.cx.clone();
        cx.tool_call_id = call.id.clone();
        call_tool(tool, &args, &cx).await
    }
}

async fn run_single(epic: &BenchEpic, recorded: &Recorded, llm: &Arc<dyn Llm>, cost: &dyn Fn(i64, i64) -> f64) -> Side {
    let project = project_of(recorded).await;
    let host = Single { cx: context_of(&project, llm), permissions: permissions(), tokens: Mutex::default() };
    let tools = LoopTools::from(session_catalog(&Offer::default().select(basic_tools()), &host.permissions));
    let system = SystemPrompt { systems: false, ..SystemPrompt::default() }.build();
    let mut messages = vec![ChatMessage::system(system), ChatMessage::user(recorded.message.as_str())];
    let options = LoopOptions { max_steps: Some(30), holds_on_red_oracle: true, ..LoopOptions::default() };
    let cancel = host.cx.cancel.clone();
    let start = Instant::now();
    AgentLoop { llm: llm.clone(), messages: &mut messages, tools: &tools, host: &host, approval: &CheckedByHost, options, cancel }.run().await;
    let files = texts(&project);
    let bugs = epic.seeded.iter().filter(|(file, marker)| read_in(&files)(file).contains(marker)).count();
    let (tokens_in, tokens_out) = *host.tokens.lock();
    Side {
        done: is_done(epic, recorded, &files),
        tokens: tokens_in + tokens_out,
        cost_usd: cost(tokens_in, tokens_out),
        wall_ms: start.elapsed().as_millis() as i64,
        escaped: bugs,
        seeded: bugs,
        error: None,
    }
}

async fn compare(epics: impl Iterator<Item = &BenchEpic>, llm: &Arc<dyn Llm>, cost: &dyn Fn(i64, i64) -> f64) -> Vec<EpicRow> {
    let mut rows = Vec::new();
    for epic in epics {
        let recorded = Recorded::load(epic.name);
        let department = run_department(epic, &recorded, llm, cost).await;
        let single = run_single(epic, &recorded, llm, cost).await;
        rows.push(EpicRow { epic: epic.name.into(), level: epic.risk, department, single });
    }
    rows
}

#[tokio::test]
#[ignore = "asks a real model, which costs money: see the top of this file"]
async fn live_bench() {
    let setting = |name: &str| std::env::var(name).ok().map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
    let (Some(provider), Some(model)) = (setting("KNOX_EVAL_PROVIDER"), setting("KNOX_EVAL_MODEL")) else {
        return println!("KNOX_EVAL_PROVIDER and KNOX_EVAL_MODEL name the model to ask");
    };
    let description = ModelDescription {
        provider,
        model: model.clone(),
        api_key: setting("KNOX_EVAL_API_KEY"),
        api_base: setting("KNOX_EVAL_API_BASE"),
        ..ModelDescription::default()
    };
    let models = Models::default();
    let llm: Arc<dyn Llm> = Arc::new(models.from_description(description, "live").unwrap());
    let cost = |tokens_in: i64, tokens_out: i64| {
        let usage = Usage { prompt_tokens: tokens_in.unsigned_abs(), generated_tokens: tokens_out.unsigned_abs(), ..Usage::default() };
        models.catalogs.cost(&model, usage).map_or(0.0, Cost::total)
    };
    let only = setting("KNOX_ORG_LIVE_EPICS").unwrap_or_default();
    let is_wanted = |epic: &&BenchEpic| only.is_empty() || only.split(',').any(|name| name.trim().replace('-', "_") == epic.name);
    let rows = compare(BENCH.iter().filter(is_wanted), &llm, &cost).await;

    let table = markdown(&model, &rows, js::truncate(&js::iso_string(knox_util::clock::now_ms()), 10));
    let folder = setting("KNOX_EVAL_OUT").map_or_else(|| std::env::temp_dir().join("knox-org-live"), PathBuf::from);
    let name = format!("org-live-{}", re!(r"[^\w.-]").replace_all(&model, "_"));
    std::fs::create_dir_all(&folder).unwrap();
    let verdict = verdict(&rows);
    let report = js::stringify_pretty(&json!({ "model": model, "rows": rows, "verdict": verdict })).unwrap();
    std::fs::write(folder.join(format!("{name}.json")), report).unwrap();
    std::fs::write(folder.join(format!("{name}.md")), &table).unwrap();
    println!("{table}\nThe report is in {}", folder.display());
    assert_eq!(verdict.sod_violations, 0);
}

mod tests {
    use super::*;
    use crate::testing::model::{Model, calls, says};
    use knox_config::tool_names as tool;

    fn side() -> Side {
        Side { done: true, tokens: 1_000, cost_usd: 0.01, wall_ms: 10_000, ..Side::default() }
    }

    fn row(epic: &str, level: RiskLevel, department: Side, single: Side) -> EpicRow {
        EpicRow { epic: epic.into(), level, department: DepartmentSide { side: department, landed: 1, landed_green: 1, ..DepartmentSide::default() }, single }
    }

    fn epic(name: &str) -> (&'static BenchEpic, Recorded) {
        (BENCH.iter().find(|epic| epic.name == name).unwrap(), Recorded::load(name))
    }

    #[test]
    fn an_epic_is_done_when_the_tests_pass_and_the_files_changed() {
        let (kconfig, recorded) = epic("kconfig");
        let with = |path: &str, text: &str| recorded.files.clone().into_iter().chain([(path.into(), text.into())]).collect::<Files>();
        assert!(!is_done(kconfig, &recorded, &recorded.files));
        assert!(is_done(kconfig, &recorded, &recorded.end));
        assert!(!is_done(kconfig, &recorded, &with("drivers/foo/Kconfig", "config FOO_DEBUG\n\tdepends on BAR\n")));
        // The file that the epic only reads is as it was.
        let (docs, recorded) = epic("docs");
        let files: Files = recorded.files.clone().into_iter().chain([("docs/cli.md".into(), "# guide\n".into())]).collect();
        assert!(is_done(docs, &recorded, &files));
    }

    #[test]
    fn the_department_must_be_as_good_and_no_more_expensive() {
        use RiskLevel::{L1, L2, L3};
        let red = || Side { done: false, ..side() };
        let rows = [
            row("feature", L1, red(), side()),
            row("refactor", L2, side(), red()),
            row("security", L3, Side { seeded: 1, ..side() }, Side { seeded: 1, escaped: 1, ..side() }),
        ];
        let found = verdict(&rows);
        assert!(found.ok, "{found:?}");
        assert_eq!((found.department.epics, found.department.done_rate, found.department.catch_rate), (2, 1.0, 1.0));
        assert_eq!((found.single.epics, found.single.done_rate, found.single.catch_rate), (2, 0.5, 0.0));

        let pricey = verdict(&[row("refactor", L2, Side { cost_usd: 0.5, ..side() }, side())]);
        assert_eq!(pricey.reasons, ["L2/L3 cost per epic $0.5 > single agent $0.01"]);
        let mut own_review = row("feature", L1, side(), side());
        own_review.department.sod_violations = 1;
        assert_eq!(verdict(&[own_review]).reasons, ["1 separation-of-duties violation(s)"]);
    }

    #[test]
    fn the_table_of_the_docs() {
        let table = markdown("m", &[row("bug", RiskLevel::L1, side(), Side { done: false, ..side() })], "2026-11-28");
        assert!(table.contains("### Live run: m (2026-11-28)\n\n| Epic |"), "{table}");
        assert!(table.contains("| bug | L1 | yes | 1000 | $0.0100 | 10 s | no | 1000 | $0.0100 | 10 s |"), "{table}");
        assert!(table.contains("| Single agent (all) | 1 | 0% | n/a | 1000 | $0.0100 | 10 s |"), "{table}");
        assert!(table.contains("Gate: **pass**"), "{table}");
        assert_eq!(Totals::of([].iter()), Totals { catch_rate: 1.0, ..Totals::default() });
    }

    /// Both sides work in real folders, here with a script in place of the model.
    #[tokio::test]
    async fn both_sides_get_the_epic() {
        let json = |value: Value| says(value.to_string());
        let write = |text: &str| calls(tool::CREATE_NEW_FILE, json!({ "filepath": "docs/cli.md", "contents": text }));
        let plan = json!({ "tickets": [{
            "title": "CLI usage guide", "type": "docs", "description": "one page", "acceptance": ["lists every flag"], "scope": ["docs/cli.md"],
        }] });
        let model = Model::of_seats(
            [
                ("head-of-engineering", vec![json(json!({ "title": "Guide" })), json(json!({ "summary": "Done.", "risks": [], "asks": [] }))]),
                ("product-manager", vec![json(plan), json(json!({ "criteria": [{ "id": "ac-1", "met": true, "evidence": "ev-1" }] }))]),
                ("engineering-manager", vec![json(json!({ "tickets": [{ "index": 0, "estimate": 1, "assignee": "engineer-1" }] }))]),
                ("engineer-1", vec![write("# guide\n"), json(json!({ "summary": "Wrote it." }))]),
                ("tech-lead", vec![json(json!({ "verdict": "approve", "summary": "ok", "findings": [] }))]),
                ("qa", vec![json(json!({ "verdict": "pass", "summary": "covered" }))]),
                // The single agent, which first wants to run a command.
                ("?", vec![calls(tool::RUN_TERMINAL_COMMAND, json!({ "command": "touch ran" })), write("# mine\n"), says("Wrote it.")]),
            ],
            |_| {},
        );
        let llm: Arc<dyn Llm> = model;
        let rows = compare([epic("docs").0].into_iter(), &llm, &|tokens_in, tokens_out| (tokens_in + tokens_out) as f64 / 1e6).await;
        let [EpicRow { department, single, .. }] = rows.as_slice() else { panic!("{rows:?}") };
        assert!(department.side.done && department.side.error.is_none() && single.done, "{rows:#?}");
        assert_eq!((department.landed, department.landed_green, department.sod_violations), (1, 1, 0));
        assert!(verdict(&rows).ok);
    }
}
