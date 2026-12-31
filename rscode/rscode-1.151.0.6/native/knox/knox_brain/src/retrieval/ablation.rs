// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Was a memory used that the answer does not cite? (MEM-59)
//!
//! Such a memory only collects ω of unhelpful evidence (MEM-57). For a share of the successful turns a probe asks again
//! without one of them, later and beside the chat. When the answer changes, the memory had shaped it: it counts as helpful,
//! and the charge is taken back.
//!
//! A probe costs two model calls, so probes are off by default and have a budget for each day. The judge compares words, or
//! takes the tests of the turn when there are any; it is never a model. The two calls and the queue of the jobs are the
//! caller's, like the way that helpful memories are counted.

use crate::calibration::ablation_turn_id;
use crate::cite;
use crate::store::attribution::{self, NewAttribution};
use crate::store::{Db, audit, episodic, semantic};
use crate::text::words::{jaccard, word_set};
use crate::thompson::Rng;
use crate::types::{AttributionFeatures, AttributionRow, AttributionSource, CiteKind, MemoryKind};
use anyhow::Result;
use knox_util::{clock, js};
use serde_json::json;

/// How far apart two answers are when one of them "changed" (`ABLATION_DISTANCE_THRESHOLD`).
const DISTANCE_MIN: f64 = 0.3;
/// How much less of the memory's words the changed answer has.
const DROP_MIN: f64 = 0.1;
/// `ABLATION_MAX_QUEUE`.
pub const QUEUE_MAX: usize = 20;
const MEMORIES_MAX: usize = 8;
const NOTE_CHARS: usize = 1200;
const TASK_CHARS: usize = 4000;
/// What the two calls of a probe may cost, for the rate limit, and the tokens of each answer.
pub const TOKENS_EXPECTED: i64 = 1500;
pub const ANSWER_TOKENS_MAX: u64 = 700;

/// A memory that a turn was shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub kind: MemoryKind,
    pub id: i64,
    pub title: String,
    pub text: String,
}

impl Shown {
    fn load(db: &Db, row: &AttributionRow) -> Result<Option<Self>> {
        let kind = match row.mem_type {
            CiteKind::Semantic => MemoryKind::Semantic,
            CiteKind::Episodic => MemoryKind::Episodic,
            CiteKind::Recipe => return Ok(None),
        };
        let Ok(id) = row.mem_id.parse() else { return Ok(None) };
        let found = match kind {
            MemoryKind::Semantic => semantic::get(db, id)?.map(|memory| (memory.title, memory.content)),
            MemoryKind::Episodic => episodic::get(db, id)?.map(|turn| (String::new(), turn.content)),
        };
        Ok(found.filter(|(_, text)| !js::trim(text).is_empty()).map(|(title, text)| Self { kind, id, title, text }))
    }

    fn cite_kind(&self) -> CiteKind {
        match self.kind {
            MemoryKind::Semantic => CiteKind::Semantic,
            MemoryKind::Episodic => CiteKind::Episodic,
        }
    }
}

/// A turn that succeeded.
#[derive(Clone, Copy, Debug, Default)]
pub struct Turn<'a> {
    pub id: &'a str,
    pub session_id: Option<&'a str>,
    pub scope_key: Option<&'a str>,
    pub question: &'a str,
    pub answer: &'a str,
}

/// A probe to run (`AblationJob`).
#[derive(Clone, Debug)]
pub struct Job {
    pub turn_id: String,
    pub session_id: Option<String>,
    pub scope_key: String,
    pub question: String,
    pub answer: String,
    pub removed: Shown,
    /// The other memories of the turn.
    pub remaining: Vec<Shown>,
    score: Option<f64>,
    channel: Option<String>,
    propensity: Option<f64>,
    features: Option<AttributionFeatures>,
}

/// How many probes the day still allows; `queued` wait to be run (`ablationBudgetRemaining`). The log counts them, so a
/// restart does not start over.
pub fn budget_left(db: &Db, queued: usize) -> Result<u64> {
    let today = &clock::now_iso()[..10];
    let used = db.count("SELECT COUNT(DISTINCT turn_id) FROM brain_attribution WHERE source = 'ablation' AND date(created_at) = ?", [today])?;
    Ok((db.config().ablation_daily_budget.max(0.0) as u64).saturating_sub(used as u64 + queued as u64))
}

/// Chooses whether to probe a turn, and which of its memories to leave out (`maybeEnqueueAblation`).
pub fn choose(db: &Db, turn: &Turn<'_>, queued: usize, rng: &mut dyn Rng) -> Result<Option<Job>> {
    let config = db.config();
    if !config.ablation_enabled || queued >= QUEUE_MAX || !(config.ablation_rate > 0.0 && rng.next() < config.ablation_rate) || budget_left(db, queued)? == 0 {
        return Ok(None);
    }
    let rows: Vec<AttributionRow> = attribution::of_turn(db, turn.id)?.into_iter().filter(|row| row.injected && row.mem_type != CiteKind::Recipe).collect();
    let uncited: Vec<&AttributionRow> = rows.iter().filter(|row| !row.cited && !row.is_ablation()).collect();
    if uncited.is_empty() {
        return Ok(None);
    }
    let chosen = uncited[((rng.next() * uncited.len() as f64) as usize).min(uncited.len() - 1)];
    let Some(removed) = Shown::load(db, chosen)? else { return Ok(None) };
    let mut remaining = Vec::new();
    for row in rows.iter().filter(|row| row.id != chosen.id) {
        if remaining.len() == MEMORIES_MAX {
            break;
        }
        remaining.extend(Shown::load(db, row)?);
    }
    Ok(Some(Job {
        turn_id: turn.id.into(),
        session_id: turn.session_id.map(Into::into),
        scope_key: turn.scope_key.or(chosen.scope_key.as_deref()).unwrap_or_default().into(),
        question: turn.question.into(),
        answer: turn.answer.into(),
        removed,
        remaining,
        score: chosen.score,
        channel: chosen.channel.clone(),
        propensity: chosen.propensity,
        features: chosen.features,
    }))
}

impl Job {
    /// The prompts of the two calls: with all memories, and without the removed one. The first one shows how much an answer
    /// changes by itself.
    pub fn prompts(&self) -> (String, String) {
        let with_all: Vec<&Shown> = std::iter::once(&self.removed).chain(&self.remaining).collect();
        (self.prompt(&with_all), self.prompt(&self.remaining.iter().collect::<Vec<_>>()))
    }

    fn prompt(&self, memories: &[&Shown]) -> String {
        let note = |memory: &&Shown| {
            let title = if memory.title.is_empty() { String::new() } else { format!("{}: ", memory.title) };
            js::truncate(&format!("{} {title}{}", cite::token(memory.cite_kind(), memory.id), memory.text), NOTE_CHARS).to_owned()
        };
        let notes = memories.iter().map(note).collect::<Vec<_>>().join("\n");
        let notes = if notes.is_empty() { "Notes: (none)".into() } else { format!("Notes:\n{notes}") };
        let task = js::truncate(&self.question, TASK_CHARS);
        format!("Answer the task using the quoted notes only where they help.\n\n{notes}\n\nTask:\n{task}\n\nAnswer concisely.")
    }
}

/// The two answers, and whether the tests of the turn passed with them, if it has any (`AblationRunResult`).
#[derive(Clone, Debug, Default)]
pub struct Run {
    pub without: String,
    /// Else the answer of the turn is compared.
    pub control: Option<String>,
    pub without_passed: Option<bool>,
    pub control_passed: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Verdict {
    pub changed: bool,
    /// The distance of the answers and the drop in the memory's words; `None` when the tests decided.
    pub words: Option<(f64, f64)>,
}

/// 1 − the shared part of the content words (`lexicalDistance`).
fn distance(a: &str, b: &str) -> f64 {
    let (a, b) = (word_set(a), word_set(b));
    if a.is_empty() && b.is_empty() { 0.0 } else { 1.0 - jaccard(&a, &b) }
}

/// The share of a memory's content words that `answer` has (`vocabularyCoverage`).
fn vocabulary(answer: &str, memory: &str) -> f64 {
    let (memory, answer) = (word_set(memory), word_set(answer));
    if memory.is_empty() { 0.0 } else { memory.intersection(&answer).count() as f64 / memory.len() as f64 }
}

/// Did the answer change without the memory (`judgeAblation`)? Other words alone do not count: they must also lack what the
/// memory says.
pub fn judge(run: &Run, answer: &str, memory: &str) -> Verdict {
    match (run.control_passed, run.without_passed) {
        (Some(control), Some(without)) => return Verdict { changed: control && !without, words: None },
        (None, Some(false)) => return Verdict { changed: true, words: None },
        _ => {}
    }
    let control = run.control.as_deref().unwrap_or(answer);
    let distance = distance(control, &run.without);
    let drop = vocabulary(control, memory) - vocabulary(&run.without, memory);
    Verdict { changed: distance >= DISTANCE_MIN && drop >= DROP_MIN, words: Some((distance, drop)) }
}

/// Judges a probe and logs it (the end of `runAblationJob`). `credit` counts a helpful memory in the same way as after a
/// turn; without a change only the log gets a row, because ω has charged the memory already.
pub fn settle(db: &Db, job: &Job, run: &Run, credit: impl FnOnce(&Db, &NewAttribution<'_>) -> Result<()>) -> Result<Verdict> {
    let removed = &job.removed;
    let verdict = judge(run, &job.answer, &format!("{} {}", removed.title, removed.text));
    let (turn_id, id) = (ablation_turn_id(&job.turn_id), removed.id.to_string());
    let row = NewAttribution {
        turn_id: &turn_id,
        session_id: job.session_id.as_deref(),
        mem_type: removed.cite_kind(),
        mem_id: &id,
        injected: true,
        cited: false,
        helpful: Some(verdict.changed),
        channel: job.channel.as_deref(),
        score: job.score,
        source: AttributionSource::Ablation,
        propensity: job.propensity,
        scope_key: Some(&job.scope_key),
        features: job.features,
    };
    db.atomic(|| {
        if verdict.changed {
            credit(db, &row)?;
            let refund = format!("UPDATE {} SET unhelpful_count = MAX(0, COALESCE(unhelpful_count, 0) - ?) WHERE id = ?", removed.kind.table());
            db.run(&refund, (db.config().utility_omega.max(0.0), removed.id))?;
        } else {
            attribution::upsert(db, &row)?;
        }
        Ok(())
    })?;
    let status = if verdict.changed { "changed" } else { "unchanged" };
    let mut details = json!({ "turn_id": job.turn_id, "status": status, "via": if verdict.words.is_some() { "lexical" } else { "oracle" } });
    if let Some((distance, drop)) = verdict.words {
        details["distance"] = json!(distance);
        details["coverage_drop"] = json!(drop);
    }
    audit::record(db, "ablation", removed.kind.as_str(), &id, &details);
    Ok(verdict)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsrs::Outcome;
    use crate::store::tiers;
    use crate::testing::{TestBrain, audited, fact, session};

    const MEMORY: &str = "Deploy with docker compose on port 5173 using the staging profile";
    const CONTROL: &str = "Run docker compose with the staging profile and expose port 5173 for the deploy";
    const OTHER: &str = "Check the logs directory and restart the service manually after reading output";

    fn run(without: &str, control: &str) -> Run {
        Run { without: without.into(), control: Some(control.into()), ..Run::default() }
    }

    #[test]
    fn the_distance_of_answers_is_that_of_their_words() {
        assert_eq!(distance("use tabs for indentation", "use tabs for indentation"), 0.0);
        assert_eq!(distance("alpha beta gamma", "delta epsilon zeta"), 1.0);
        assert_eq!(distance("", ""), 0.0);
        assert_eq!(distance("alpha", ""), 1.0);
    }

    #[test]
    fn a_change_needs_other_words_and_less_of_the_memory() {
        let verdict = judge(&run(OTHER, CONTROL), CONTROL, MEMORY);
        assert!(verdict.changed && verdict.words.unwrap().0 >= DISTANCE_MIN);
        // Other words with the same content.
        let same = "Deploy: docker compose, staging profile, port 5173";
        assert!(!judge(&run(same, CONTROL), CONTROL, MEMORY).changed);
        assert!(vocabulary(same, MEMORY) > 0.5);
        // Far apart, but neither says what the memory does.
        let (a, b) = ("completely other phrases regarding oceans and tides", "totally unrelated words about gardens and soil");
        assert!(!judge(&run(a, b), b, "port 5173 staging profile").changed);
        // Without a control the answer of the turn is compared.
        assert!(judge(&Run { without: OTHER.into(), ..Run::default() }, CONTROL, MEMORY).changed);
    }

    #[test]
    fn the_tests_of_the_turn_decide_when_there_are_any() {
        let judged = |control, without| judge(&Run { control_passed: control, without_passed: without, ..run("same text", "same text") }, "same text", "x");
        assert_eq!(judged(Some(true), Some(false)), Verdict { changed: true, words: None });
        assert_eq!(judged(Some(true), Some(true)), Verdict { changed: false, words: None });
        assert_eq!(judged(Some(false), Some(false)), Verdict { changed: false, words: None });
        assert_eq!(judged(None, Some(false)), Verdict { changed: true, words: None });
        assert!(judged(None, Some(true)).words.is_some());
    }

    const QUESTION: &str = "how do I deploy quartzmem59leaf";
    const ANSWER: &str = "Run docker compose with the staging profile on port 5173.";

    /// A turn that was shown two memories and cited one. Returns the other one.
    fn turn_with_uncited(db: &Db) -> i64 {
        session(db, "s");
        let id = fact(db, "Release quartzmem59leaf docker staging", "The quartzmem59leaf release uses docker compose on port 5173 with the staging profile.");
        let cited = fact(db, "Ports", "Port 5173 is the port of the dev server.");
        for (id, cited) in [(id, false), (cited, true)] {
            let row = NewAttribution {
                turn_id: "t",
                mem_id: &id.to_string(),
                injected: true,
                cited,
                helpful: cited.then_some(true),
                score: Some(0.4),
                propensity: Some(0.9),
                ..NewAttribution::default()
            };
            attribution::upsert(db, &row).unwrap();
        }
        // What MEM-57 charges for it.
        attribution::count_use(db, MemoryKind::Semantic, id, 0.0, 0.1).unwrap();
        db.save_config("ablation_enabled", "true").unwrap();
        id
    }

    fn chosen(db: &Db, queued: usize, draw: f64) -> Option<Job> {
        choose(db, &Turn { id: "t", session_id: Some("s"), scope_key: None, question: QUESTION, answer: ANSWER }, queued, &mut || draw).unwrap()
    }

    /// What the pipeline does for a helpful memory.
    fn credit(db: &Db, row: &NewAttribution<'_>) -> Result<()> {
        attribution::upsert(db, row)?;
        let id = row.mem_id.parse()?;
        attribution::count_use(db, MemoryKind::Semantic, id, 1.0, 0.0)?;
        tiers::strengthen(db, MemoryKind::Semantic, id, Outcome::Helpful)?;
        Ok(())
    }

    fn counts(db: &Db, id: i64) -> (f64, f64, f64) {
        db.row("SELECT helpful_count + 0.0, unhelpful_count + 0.0, stability FROM brain_semantic WHERE id = ?", [id]).unwrap().unwrap()
    }

    fn logged(db: &Db) -> Vec<(String, Option<bool>, bool, bool)> {
        db.rows("SELECT source, helpful, cited, injected FROM brain_attribution WHERE turn_id = 'ablation:t'", []).unwrap()
    }

    #[test]
    fn a_share_of_the_turns_is_probed_when_it_is_on() {
        let brain = TestBrain::new();
        let db = brain.db();
        let id = turn_with_uncited(&db);
        assert!(chosen(&db, 0, 0.99).is_none());
        assert!(chosen(&db, QUEUE_MAX, 0.0).is_none());
        let job = chosen(&db, 0, 0.0).unwrap();
        assert_eq!((job.removed.kind, job.removed.id), (MemoryKind::Semantic, id));
        assert!(job.removed.text.contains("quartzmem59leaf"));
        assert_eq!(job.remaining.iter().map(|memory| memory.title.as_str()).collect::<Vec<_>>(), ["Ports"]);
        let (control, without) = job.prompts();
        assert!(control.contains(&format!("[mem:semantic:{id}] Release quartzmem59leaf docker staging: The quartzmem59leaf")));
        assert_eq!(
            without,
            format!(
                "Answer the task using the quoted notes only where they help.\n\nNotes:\n[mem:semantic:{}] Ports: Port 5173 is the port of the dev server.\n\n\
                 Task:\n{QUESTION}\n\nAnswer concisely.",
                job.remaining[0].id
            )
        );
        db.save_config("ablation_enabled", "false").unwrap();
        assert!(chosen(&db, 0, 0.0).is_none());
    }

    #[test]
    fn a_changed_answer_credits_the_memory_and_takes_the_charge_back() {
        let brain = TestBrain::new();
        let db = brain.db();
        let id = turn_with_uncited(&db);
        let before = counts(&db, id);
        assert_eq!((before.0, before.1), (0.0, 0.1));
        let verdict = settle(&db, &chosen(&db, 0, 0.0).unwrap(), &run(OTHER, CONTROL), credit).unwrap();
        assert!(verdict.changed);
        let after = counts(&db, id);
        assert_eq!((after.0, after.1), (1.0, 0.0));
        assert!(after.2 > before.2);
        assert_eq!(logged(&db), [("ablation".into(), Some(true), false, true)]);
        assert_eq!(budget_left(&db, 0).unwrap(), 9);
        let audit = audited(&db, "ablation");
        assert_eq!((&audit[0]["status"], &audit[0]["via"], &audit[0]["turn_id"]), (&json!("changed"), &json!("lexical"), &json!("t")));
    }

    #[test]
    fn an_answer_that_stays_the_same_is_only_logged() {
        let brain = TestBrain::new();
        let db = brain.db();
        let id = turn_with_uncited(&db);
        let before = counts(&db, id);
        let same = run("Run docker compose staging profile port 5173", ANSWER);
        let verdict = settle(&db, &chosen(&db, 0, 0.0).unwrap(), &same, |_, _| panic!("not helpful")).unwrap();
        assert!(!verdict.changed);
        assert_eq!(counts(&db, id), before);
        assert_eq!(logged(&db), [("ablation".into(), Some(false), false, true)]);
    }

    #[test]
    fn the_budget_of_a_day_counts_what_waits() {
        let brain = TestBrain::new();
        let db = brain.db();
        turn_with_uncited(&db);
        db.save_config("ablation_daily_budget", "1").unwrap();
        let job = chosen(&db, 0, 0.0).unwrap();
        assert_eq!(budget_left(&db, 1).unwrap(), 0);
        assert!(chosen(&db, 1, 0.0).is_none());
        settle(&db, &job, &run(ANSWER, ANSWER), credit).unwrap();
        assert_eq!(budget_left(&db, 0).unwrap(), 0);
        assert!(chosen(&db, 0, 0.0).is_none());
    }
}
