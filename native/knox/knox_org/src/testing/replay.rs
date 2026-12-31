// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Runs of the evaluation of 2.x again. Each file of `tests/fixtures/epics` has what every seat was asked, what it answered, spent and
//! wrote to its checkout, what the check said about each tree, and the rows and files at the end. The seats here answer the same, when
//! they are asked the same.

use super::{TestDepartment, chart, chart_of, crew_of};
use crate::board::{NoEffects, apply_ceo_action};
use crate::chart::{OrgChart, OrgPreset};
use crate::crew::Crew;
use crate::epic::EpicRequest;
use crate::outputs::SeatOutput;
use crate::ports::VerifyPurpose;
use crate::rituals::intake::Hint;
use crate::session::{Failed, SeatRequest, SeatRunner, SeatSession};
use crate::store::By;
use crate::store::events::OrgEvent;
use crate::types::*;
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use knox_types::protocol::org::OrgCeoAction;
use knox_util::{crypto, js};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::ops::Deref;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

type Texts = BTreeMap<String, Option<String>>;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Asked {
    seat: String,
    output: String,
    task: String,
    ticket: Option<String>,
    epic: Option<String>,
    tree: bool,
    sections: Vec<(String, String)>,
    adrs: Vec<String>,
    memory_query: Option<String>,
    max_steps: Option<u32>,
    answer: Option<Value>,
    error: Option<String>,
    /// Tokens in and out, milliseconds and steps.
    spent: Option<[i64; 4]>,
    #[serde(default)]
    writes: Texts,
}

/// What the user changes while the queue makes its copy number `at`.
#[derive(Clone, Debug, Deserialize)]
struct Edit {
    at: usize,
    files: Texts,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recorded {
    /// The request of the CEO.
    pub message: String,
    pub files: BTreeMap<String, String>,
    requests: Vec<Asked>,
    /// By the purpose of the check and the hash of the tree.
    verdicts: HashMap<String, Vec<Value>>,
    edit: Option<Edit>,
    rows: Map<String, Value>,
    steps: BTreeMap<String, Vec<String>>,
    /// The files at the end.
    pub end: BTreeMap<String, String>,
}

impl Recorded {
    pub fn load(name: &str) -> Self {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/epics/{name}.json"));
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap()
    }
}

struct Seats {
    left: Mutex<Vec<Asked>>,
    /// Any seat gets the next answer to a question of this kind about the ticket, and the last one again.
    is_loose: bool,
    crew: OnceLock<Crew>,
    trees: Arc<super::MemoryTrees>,
}

/// The parts of a request that must be the same.
fn parts(asked: &Asked) -> Value {
    let Asked { seat, output, task, ticket, epic, tree, sections, adrs, memory_query, max_steps, .. } = asked;
    json!([seat, output, task, ticket, epic, tree, sections, adrs, memory_query, max_steps])
}

/// Tickets that are in work together take the numbers of their other rows in any order, and land one by one or as a batch.
fn without_numbers(value: &Value) -> Value {
    match value {
        Value::String(text) => {
            let text = re!(r"\b(CR|RV|TR|MM|HO)-\d+|\bcp-\d+").replace_all(text, "$1-n");
            let text = re!(r" \(on top of [^)]*\)").replace_all(&text, "");
            // The facts of a retro come in the order of the events.
            if !re!(r"(^|\n)(- )?F1\b").is_match(&text) {
                return text.into();
            }
            let text = re!(r"\bF\d+\b").replace_all(&text, "F-n");
            let mut lines: Vec<&str> = text.lines().collect();
            lines.sort_unstable();
            lines.join("\n").into()
        }
        Value::Array(items) => items.iter().map(without_numbers).collect(),
        Value::Object(fields) => fields.iter().map(|(key, value)| (key.clone(), without_numbers(value))).collect(),
        value => value.clone(),
    }
}

#[async_trait]
impl SeatRunner for Seats {
    async fn run(&self, request: SeatRequest) -> Result<SeatSession> {
        let sections = request.sections.iter().map(|section| (section.title.clone(), section.body.clone())).collect();
        let now = Asked {
            seat: request.seat.clone(),
            output: request.output.to_string(),
            task: request.task.clone(),
            ticket: request.ticket.as_ref().map(|ticket| ticket.id.clone()),
            epic: request.epic_id.clone().or_else(|| request.ticket.as_ref()?.epic_id.clone()),
            tree: request.tree.is_some(),
            sections,
            adrs: request.adrs.iter().map(|rfc| rfc.id.clone()).collect(),
            memory_query: request.memory_query.clone(),
            max_steps: request.max_steps,
            answer: None,
            error: None,
            spent: None,
            writes: Texts::new(),
        };
        let asked = if self.is_loose {
            let mut left = self.left.lock();
            let fits = |asked: &Asked, is_own: bool| (&asked.output, &asked.ticket) == (&now.output, &now.ticket) && (!is_own || asked.seat == now.seat);
            let place = left.iter().position(|asked| fits(asked, true)).or_else(|| left.iter().position(|asked| fits(asked, false)));
            let place = place.with_context(|| format!("nobody ever asked for a {} of {:?}", now.output, now.ticket))?;
            let is_last = left.iter().filter(|asked| fits(asked, false)).count() == 1;
            if is_last { left[place].clone() } else { left.remove(place) }
        } else {
            let mut left = self.left.lock();
            let is_same = |asked: &&Asked| (&asked.seat, &asked.output, &asked.ticket) == (&now.seat, &now.output, &now.ticket);
            let same = without_numbers(&parts(&now));
            let place = left.iter().position(|asked| without_numbers(&parts(asked)) == same).unwrap_or_else(|| {
                let was = left.iter().find(is_same).map(|asked| format!("{:#}", parts(asked)));
                panic!("2.x never asked this:\n{:#}\nbut\n{}", parts(&now), was.unwrap_or_else(|| "nothing like it".into()))
            });
            left.remove(place)
        };
        let crew = self.crew.get().context("no crew")?;
        let ledger_id = asked.spent.map(|spent| self.record(crew, &now, spent)).transpose()?;
        if let Some(ticket) = &now.ticket {
            asked.writes.iter().for_each(|(path, text)| self.trees.set(ticket, path, text.as_deref()));
        }
        // The other seats go on meanwhile.
        tokio::task::yield_now().await;
        let Some(answer) = asked.answer else { return Err(Failed { reason: asked.error.unwrap_or_default(), ledger_id }.into()) };
        match SeatOutput::parse(request.output, &answer.to_string()) {
            Ok(output) => Ok(SeatSession { output, ledger_id }),
            Err(error) => bail!("{error}: {answer}"),
        }
    }
}

impl Seats {
    fn record(&self, crew: &Crew, asked: &Asked, [tokens_in, tokens_out, wall_ms, steps]: [i64; 4]) -> Result<String> {
        let id = crew.store.next_id(RowKind::Ledger)?;
        let (ticket, epic) = (asked.ticket.as_deref(), asked.epic.clone());
        let row = LedgerEntry { id: id.clone(), epic_id: epic, tokens_out, wall_ms, steps, ..super::session_row(0, &asked.seat, ticket, tokens_in) };
        crew.store.put(&row, By::new(&asked.seat))?;
        Ok(id)
    }
}

/// A Department in which a recorded run happens again.
pub struct Replay {
    pub crew: Crew,
    /// What the user has open.
    pub test: TestDepartment,
    recorded: Recorded,
    asked: Arc<Seats>,
    /// Several tickets were in work at once, so the numbers of rows are not compared.
    pub is_parallel: bool,
}

impl Deref for Replay {
    type Target = Crew;

    fn deref(&self) -> &Crew {
        &self.crew
    }
}

/// Without times, places and other names that differ from run to run.
fn plain(value: &Value) -> Value {
    const NOT_COMPARED: [&str; 13] = [
        "createdAt",
        "updatedAt",
        "at",
        "schemaVersion",
        "baseCommit",
        "worktree",
        "branch",
        "patchPath",
        "source",
        "deadline",
        "period",
        "lastWeeklyReportAt",
        "due",
    ];
    match value {
        Value::Array(items) => items.iter().map(plain).collect(),
        Value::Object(fields) => {
            Value::Object(fields.iter().filter(|(key, _)| !NOT_COMPARED.contains(&key.as_str())).map(|(key, value)| (key.clone(), plain(value))).collect())
        }
        value => value.clone(),
    }
}

impl Replay {
    pub fn new(name: &str) -> Self {
        Self::with_chart(name, chart(OrgPreset::Standard))
    }

    pub fn with_org_yaml(name: &str, yaml: &str) -> Self {
        Self::with_chart(name, chart_of(OrgPreset::Standard, yaml))
    }

    pub fn with_chart(name: &str, chart: OrgChart) -> Self {
        Self::start(name, chart, false)
    }

    /// With seats that 2.x did not have in this run. The answers are the recorded ones, whoever is asked and with whatever text.
    pub fn with_other_seats(name: &str, chart: OrgChart) -> Self {
        Self::start(name, chart, true)
    }

    fn start(name: &str, chart: OrgChart, is_loose: bool) -> Self {
        let recorded = Recorded::load(name);
        let mut test = TestDepartment::with(chart);
        test.department.memory = None;
        // The clock of 2.x, which is in some of the texts.
        test.records.clock.store(1_700_000_000_000, Ordering::Relaxed);
        recorded.files.iter().for_each(|(path, text)| test.tree.set(path, Some(text)));
        let verdicts = Mutex::new(recorded.verdicts.clone());
        *test.tree.check.lock() = Some(Box::new(move |files, target| {
            let purpose = match target.purpose {
                VerifyPurpose::Worktree => "worktree",
                VerifyPurpose::Tests => "tests",
                VerifyPurpose::Integrated => "integrated",
            };
            let tree: String = files.iter().map(|(path, text)| format!("{path}\0{text}\0")).collect();
            let key = format!("{purpose} {}", js::truncate(&crypto::sha256_hex(tree), 16));
            let mut verdicts = verdicts.lock();
            let left = verdicts.get_mut(&key).unwrap_or_else(|| panic!("2.x never checked this tree ({purpose}): {files:#?}"));
            // The last answer stays true.
            if left.len() > 1 { left.remove(0).as_bool() } else { left[0].as_bool() }
        }));
        *test.tree.edit.lock() = recorded.edit.clone().map(|edit| (edit.at, edit.files));
        let seats = Arc::new(Seats { left: Mutex::new(recorded.requests.clone()), is_loose, crew: OnceLock::new(), trees: test.trees.clone() });
        let crew = crew_of(&test.department, seats.clone());
        assert!(seats.crew.set(crew.clone()).is_ok());
        Self { crew, test, recorded, asked: seats, is_parallel: false }
    }

    /// Which ticket lands first is by chance, and so are the trees that are checked.
    pub fn all_green_in_any_order(&mut self) {
        self.is_parallel = true;
        *self.test.tree.check.lock() = None;
    }

    pub fn message(&self) -> &str {
        &self.recorded.message
    }

    /// The CEO does this in the inbox.
    pub async fn act(&self, action: OrgCeoAction) {
        let result = apply_ceo_action(self, &NoEffects, action).await;
        assert!(result.ok, "{result:?}");
    }

    /// Nothing is left to ask, and the rows and files are those of 2.x. Handoffs are of the runner that plays the seats, and not compared.
    pub fn check(&self) {
        let left: Vec<Value> = self.asked.left.lock().iter().map(parts).collect();
        assert!(left.is_empty(), "never asked: {left:#?}");
        self.check_rows();
    }

    fn check_rows(&self) {
        let files = self.test.tree.files.lock().clone();
        assert_eq!(files, self.recorded.end);
        let mut steps = BTreeMap::new();
        for ticket in self.store.all::<Ticket>().unwrap() {
            let step = |event: OrgEvent| {
                let state = event.row.as_ref().and_then(|row| row["state"].as_str()).unwrap_or("undefined").to_string();
                format!("{} {state}: {}", event.actor, event.reason.unwrap_or_default())
            };
            steps.insert(ticket.id.clone(), self.store.history(RowKind::Ticket, &ticket.id).unwrap().into_iter().map(step).collect::<Vec<_>>());
        }
        self.compare("steps", &json!(steps), &json!(self.recorded.steps));
        self.check_kind::<Epic>();
        self.check_kind::<Ticket>();
        self.check_kind::<Rfc>();
        self.check_kind::<ChangeRequest>();
        self.check_kind::<Review>();
        self.check_kind::<TestReport>();
        self.check_kind::<Memo>();
        self.check_kind::<DecisionRequest>();
        self.check_kind::<Incident>();
        self.check_kind::<ScopeChange>();
        self.check_kind::<Roadmap>();
    }

    fn check_kind<T: Row + Serialize>(&self) {
        let sorted = |rows: &[Value]| {
            let mut rows: Vec<Value> = rows.iter().map(plain).collect();
            rows.sort_by_cached_key(|row| if self.is_parallel { without_numbers(row).to_string() } else { row["id"].to_string() });
            Value::Array(rows)
        };
        let rows: Vec<Value> = self.store.all::<T>().unwrap().iter().map(|row| serde_json::to_value(row).unwrap()).collect();
        let expected = self.recorded.rows.get(T::KIND.as_str()).and_then(Value::as_array).cloned().unwrap_or_default();
        self.compare(T::KIND.as_str(), &sorted(&rows), &sorted(&expected));
    }

    fn compare(&self, what: &str, value: &Value, expected: &Value) {
        let text = |value: &Value| format!("{:#}", if self.is_parallel { without_numbers(value) } else { value.clone() });
        let (value, expected) = (text(value), text(expected));
        let differs = value.lines().zip(expected.lines()).position(|(a, b)| a != b);
        let part = |text: &str| text.lines().skip(differs.unwrap_or(0).saturating_sub(5)).take(12).collect::<Vec<_>>().join("\n");
        assert!(value == expected, "{what}:\n{}\nand not\n{}", part(&value), part(&expected));
    }
}

/// A request of the CEO that nothing says more about.
pub fn request(message: &str) -> EpicRequest<'_> {
    EpicRequest { message, hint: Hint::default(), plan: None }
}
