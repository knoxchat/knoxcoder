// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which memories helped (`attribution.ts`, MEM-17, MEM-19, MEM-39).
//!
//! A memory that an answer cites is credited when the turn worked: h goes up and FSRS makes it more stable. It is charged when the turn
//! failed or the next message corrects it. When nobody says how a turn went, the next message decides: one that does not object accepts
//! the answer. A memory that was shown and not cited is charged a little (ω, MEM-57), because that says little.

use crate::cite::{self, Cite};
use crate::retrieval::item::{InjectedMemoryItem, ItemKind};
use crate::store::attribution::{self, NewAttribution};
use crate::store::turn_voids::{self, VoidReason};
use crate::store::{Db, audit, reconcile, tiers};
use crate::text::words::{content_words, word_set};
use crate::types::{AttributionFeatures, AttributionRow, CiteKind, MemoryKind, MemoryRef};
use crate::{fsrs, time};
use anyhow::Result;
use knox_util::{clock, js};
use regex::Regex;
use serde::Serialize;
use serde_json::json;
use std::collections::HashSet;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// How long after an answer the next message still counts as accepting it (FIX-36).
const SETTLE_WINDOW_MS: f64 = 12.0 * 60.0 * 60.0 * 1000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Succeeded,
    Failed,
    #[default]
    Unknown,
}

/// How many memories were credited and charged, and how many wait for the next message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Applied {
    pub helpful: usize,
    pub unhelpful: usize,
    pub pending: usize,
}

impl Applied {
    fn count(&mut self, decision: Decision) {
        match decision {
            Decision { applied: Some(true), .. } => self.helpful += 1,
            Decision { applied: Some(false), .. } => self.unhelpful += 1,
            Decision { row: None, .. } => self.pending += 1,
            _ => {}
        }
    }
}

/// `AttributionTurnResult`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Settled {
    pub turn_id: String,
    pub injected: usize,
    pub cited: usize,
    /// Citations that the answer does not bear out (NEW-19).
    pub unsupported_cites: usize,
    pub rows: usize,
    pub outcome: Outcome,
    pub applied: Applied,
    /// Of the turn before.
    pub finalized_previous: Applied,
}

/// What is known about a turn that ended.
#[derive(Clone, Copy, Debug, Default)]
pub struct Turn<'a> {
    pub id: &'a str,
    pub session_id: Option<&'a str>,
    pub user_message: &'a str,
    pub answer: &'a str,
    pub tool_summary: &'a str,
    pub succeeded: Option<bool>,
    pub user_corrected: bool,
    pub recipe_hint: &'a str,
}

/// The id of a turn that has none (`generateTurnId`).
pub fn turn_id(session_id: Option<&str>) -> String {
    let session = session_id.map(js::trim).filter(|id| !id.is_empty()).unwrap_or("local");
    format!("{session}:{}", clock::now_ms())
}

/// The memory behind a shown item, if it can be credited (`attributableRef`).
pub fn cite_of(item: &InjectedMemoryItem) -> Option<Cite> {
    let kind = match item.kind {
        ItemKind::Semantic => Some(CiteKind::Semantic),
        ItemKind::Episodic => Some(CiteKind::Episodic),
        ItemKind::Recipe => Some(CiteKind::Recipe),
        _ => None,
    };
    let of_token = item.cite.as_deref().and_then(|token| cite::parse(token).into_iter().next());
    of_token.or_else(|| {
        let id = item.id.filter(|id| *id > 0 && kind != Some(CiteKind::Recipe)).map(|id| id.to_string()).or_else(|| item.mem_id.clone())?;
        Cite::new(kind?, &id)
    })
}

/// Entry of a recipe that was shown as a hint (`recipeInjectItem`).
pub fn recipe_item(id: &str, title: &str, reason: &str) -> InjectedMemoryItem {
    let (id, title) = (js::trim(id), js::trim(title));
    InjectedMemoryItem {
        mem_id: Some(id.into()),
        cite: Some(format!("[mem:recipe:{id}]")),
        ..InjectedMemoryItem::new(ItemKind::Recipe, if title.is_empty() { js::truncate(id, 8) } else { title }, reason)
    }
}

/// How a turn went. What a tool that tests or builds says comes before what the answer says about it, and the last verdict counts:
/// "tests failed … tests pass" worked. FIX-34: another tool that failed says nothing.
pub fn outcome(turn: &Turn<'_>) -> Outcome {
    static TOOLS: LazyLock<Regex> =
        LazyLock::new(|| js::regex(r"(?im)^- \S*(?:test|tests|build|oracle|vitest|jest|pytest|compile|lint|typecheck|tsc|cargo)\S* (ok|fail)\b"));
    static PROSE: LazyLock<Regex> = LazyLock::new(|| {
        js::regex(
            r"(?i)\b(?:(tests? (?:now )?pass(?:ed|es)?|all tests pass(?:ed)?|oracle passed|build succeeded)|(tests? (?:still )?fail(?:ed|s|ing)?|build failed|oracle failed))\b",
        )
    });
    let verdict = |worked: bool| if worked { Outcome::Succeeded } else { Outcome::Failed };
    if turn.user_corrected {
        return Outcome::Failed;
    }
    if let Some(succeeded) = turn.succeeded {
        return verdict(succeeded);
    }
    if let Some(last) = TOOLS.captures_iter(turn.tool_summary).last() {
        return verdict(last[1].eq_ignore_ascii_case("ok"));
    }
    let text = format!("{}\n{}", turn.tool_summary, turn.answer);
    PROSE.captures_iter(&text).last().map_or(Outcome::Unknown, |last| verdict(last.get(1).is_some()))
}

/// "That's wrong", "not how we do it", "[mem:semantic:3] is wrong" (`looksLikeMemoryCorrection`).
pub fn is_correction(message: &str) -> bool {
    static CORRECTION: LazyLock<Regex> = LazyLock::new(|| {
        js::regex(
            r"(?i)(\b(that'?s (not|wrong|incorrect)|that is (not|wrong|incorrect)|you('re| are) wrong|incorrect memory|not (true|right|correct)|not how (we|it)|wrong memory|the memory is wrong|don'?t use (that|this))|\[mem:(semantic|episodic|recipe):[^\]]+\]\s+is (wrong|incorrect))\b",
        )
    });
    CORRECTION.is_match(message)
}

/// A memory of a turn, with how it was found.
#[derive(Clone, Debug)]
struct Shown {
    cite: Cite,
    channel: Option<&'static str>,
    score: Option<f64>,
    propensity: Option<f64>,
    features: Option<AttributionFeatures>,
}

impl From<Cite> for Shown {
    fn from(cite: Cite) -> Self {
        Self { cite, channel: None, score: None, propensity: None, features: None }
    }
}

/// Each memory that was shown once, with the first value that any of its entries has.
fn collect(items: &[InjectedMemoryItem], recipe_hint: &str) -> Vec<Shown> {
    let mut all: Vec<Shown> = Vec::new();
    let of_items = items.iter().filter_map(|item| {
        let channel = item.channel.map(|channel| channel.as_str());
        Some(Shown { cite: cite_of(item)?, channel, score: item.score, propensity: item.propensity, features: item.features })
    });
    for new in of_items.chain(cite::parse(recipe_hint).into_iter().map(Shown::from)) {
        match all.iter_mut().find(|shown| shown.cite == new.cite) {
            Some(shown) => {
                shown.channel = shown.channel.or(new.channel);
                shown.score = shown.score.or(new.score);
                shown.propensity = shown.propensity.or(new.propensity);
                shown.features = shown.features.or(new.features);
            }
            None => all.push(new),
        }
    }
    all
}

/// The outcome in the row of a memory, and whether it was counted now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Decision {
    row: Option<bool>,
    applied: Option<bool>,
}

/// Writes the row, and counts the outcome when it is new (`persistAttributionDecision`). A turn that is settled twice counts once.
fn decide(db: &Db, new: &NewAttribution<'_>, active: &HashSet<MemoryRef>) -> Result<Decision> {
    db.atomic(|| {
        let is_same = |row: &&AttributionRow| row.mem_type == new.mem_type && row.mem_id == js::trim(new.mem_id);
        let before = attribution::of_turn(db, new.turn_id)?.iter().find(is_same).and_then(|row| row.helpful);
        let row = attribution::upsert(db, new)?.map_or(new.helpful, |row| row.helpful);
        let fresh = row.filter(|_| row != before);
        let counted = match fresh {
            Some(helpful) => count(db, new.mem_type, new.mem_id, helpful, active)?,
            None => false,
        };
        Ok(Decision { row, applied: fresh.filter(|_| counted) })
    })
}

/// Books an outcome on the memory itself (`applyLeafOutcome`). `false` when there is no such memory.
fn count(db: &Db, kind: CiteKind, id: &str, helpful: bool, active: &HashSet<MemoryRef>) -> Result<bool> {
    let (h, u) = if helpful { (1.0, 0.0) } else { (0.0, 1.0) };
    let Some(kind) = memory_kind(kind) else { return Ok(attribution::count_recipe_use(db, id, h, u)?.is_some()) };
    let id: i64 = id.parse()?;
    attribution::count_use(db, kind, id, h, u)?;
    tiers::strengthen(db, kind, id, if helpful { fsrs::Outcome::Helpful } else { fsrs::Outcome::Harmful })?;
    tiers::refresh(db, kind, id, active)?;
    Ok(true)
}

fn memory_kind(kind: CiteKind) -> Option<MemoryKind> {
    match kind {
        CiteKind::Semantic => Some(MemoryKind::Semantic),
        CiteKind::Episodic => Some(MemoryKind::Episodic),
        CiteKind::Recipe => None,
    }
}

/// MEM-57: shown and not cited adds ω to u, without a change of its stability.
fn charge_uncited(db: &Db, cite: &Cite) -> Result<()> {
    let omega = db.config().utility_omega;
    if omega > 0.0 {
        match memory_kind(cite.kind) {
            Some(kind) => attribution::count_use(db, kind, cite.id.parse()?, 0.0, omega)?,
            None => attribution::count_recipe_use(db, &cite.id, 0.0, omega)?,
        };
    }
    Ok(())
}

/// Credits a memory that a probe found helpful, as after a turn.
pub fn count_probe(db: &Db, row: &NewAttribution<'_>, active: &HashSet<MemoryRef>) -> Result<()> {
    decide(db, row, active).map(drop)
}

/// Title and text of a memory, for the check of a citation (`loadCiteText`).
fn text_of(db: &Db, cite: &Cite) -> Result<Option<(String, String)>> {
    match cite.kind {
        CiteKind::Semantic => db.row("SELECT title, content FROM brain_semantic WHERE id = ?", [&cite.id]),
        CiteKind::Episodic => db.row("SELECT '', content FROM brain_episodic WHERE id = ?", [&cite.id]),
        CiteKind::Recipe => db.row("SELECT COALESCE(title, ''), COALESCE(intent_text, '') FROM brain_recipes WHERE id = ?", [&cite.id]),
    }
}

/// The memories that a correction is about: those it cites, else those it shares words with, else all.
fn corrected(db: &Db, message: &str, cited: Vec<Cite>, by_user: bool) -> Result<Vec<Cite>> {
    let named = cite::parse(message);
    if !named.is_empty() {
        return Ok(cited.into_iter().filter(|cite| named.contains(cite)).collect());
    }
    if by_user {
        return Ok(cited);
    }
    let words = word_set(message);
    let mut about = Vec::new();
    for cite in &cited {
        let (title, content) = text_of(db, cite)?.unwrap_or_default();
        if content_words(&format!("{title} {content}")).iter().any(|word| words.contains(word)) {
            about.push(cite.clone());
        }
    }
    Ok(if about.is_empty() { cited } else { about })
}

/// Settles the turn before with what the user says now (`finalizePreviousAttribution`): a correction charges the memories that were
/// cited, and anything else within half a day accepts them. `skip` is the turn that is being settled.
pub fn settle_previous(db: &Db, session_id: Option<&str>, message: &str, user_corrected: bool, skip: &str, active: &HashSet<MemoryRef>) -> Result<Applied> {
    let mut applied = Applied::default();
    let Some(session) = session_id.map(js::trim).filter(|id| !id.is_empty()) else { return Ok(applied) };
    db.atomic(|| {
        let Some((turn_id, rows)) = attribution::latest_turn(db, session)?.filter(|(turn_id, _)| turn_id != skip) else { return Ok(()) };
        let is_wrong = user_corrected || is_correction(message);
        if !is_wrong {
            let newest = rows.iter().filter_map(|row| row.created_at.as_deref().and_then(time::parse)).max();
            if newest.is_some_and(|at| (clock::now_ms() - at) as f64 > SETTLE_WINDOW_MS) {
                return Ok(());
            }
            // NEW-18: an answer that the user threw away was not accepted.
            if turn_voids::is_resend(db, session)? {
                turn_voids::void_latest(db, session, VoidReason::Regenerated)?;
            }
            if turn_voids::reason_of(db, &turn_id)?.is_some() {
                return Ok(());
            }
        }
        // What is settled as helpful can still be corrected; it is not credited twice.
        let of_turn = rows.iter().filter(|row| row.cited && row.injected && (is_wrong || row.helpful.is_none()));
        let cited: Vec<Cite> = of_turn.filter_map(|row| Cite::new(row.mem_type, &row.mem_id)).collect();
        for cite in if is_wrong { corrected(db, message, cited, user_corrected)? } else { cited } {
            let row = NewAttribution {
                turn_id: &turn_id,
                session_id: Some(session),
                mem_type: cite.kind,
                mem_id: &cite.id,
                injected: true,
                cited: true,
                helpful: Some(!is_wrong),
                ..NewAttribution::default()
            };
            applied.count(decide(db, &row, active)?);
        }
        Ok(())
    })?;
    Ok(applied)
}

/// Settles a turn against what it was shown (`recordTurnAttribution`), all of it or nothing.
pub fn settle(db: &Db, turn: &Turn<'_>, items: &[InjectedMemoryItem], active: &HashSet<MemoryRef>) -> Result<Settled> {
    db.atomic(|| {
        let load = |cite: &Cite| text_of(db, cite).ok().flatten();
        let (cited, unsupported) = cite::verify(turn.answer, cite::parse(turn.answer), load);
        let shown = collect(items, turn.recipe_hint);
        let mut settled = Settled {
            turn_id: turn.id.into(),
            outcome: outcome(turn),
            finalized_previous: settle_previous(db, turn.session_id, turn.user_message, turn.user_corrected, turn.id, active)?,
            ..Settled::default()
        };
        let made_up = cited.iter().filter(|cite| !shown.iter().any(|shown| shown.cite == **cite)).cloned().map(Shown::from);
        let all: Vec<Shown> = shown.iter().cloned().chain(made_up).collect();
        if all.is_empty() {
            return Ok(settled);
        }
        // FIX-36: ω says nothing about a memory without an answer to cite it in, nor about one that is shown whatever the question is.
        let answered = !js::trim(turn.answer).is_empty();
        let standing: HashSet<Cite> = items.iter().filter(|item| item.pinned || item.standing).filter_map(cite_of).collect();
        let logged = attribution::of_turn(db, turn.id)?;
        let scope_key = reconcile::scope_key(db, turn.session_id)?;
        for (at, memory) in all.iter().enumerate() {
            let cite = &memory.cite;
            let (is_shown, is_cited) = (at < shown.len(), cited.contains(cite));
            let is_new = !logged.iter().any(|row| row.mem_type == cite.kind && row.mem_id == cite.id);
            if is_shown && !is_cited && is_new && answered && !standing.contains(cite) {
                charge_uncited(db, cite)?;
            }
            let row = NewAttribution {
                turn_id: turn.id,
                session_id: turn.session_id,
                mem_type: cite.kind,
                mem_id: &cite.id,
                injected: is_shown,
                cited: is_cited,
                helpful: match settled.outcome {
                    Outcome::Succeeded if is_shown && is_cited => Some(true),
                    Outcome::Failed if is_shown && is_cited => Some(false),
                    _ => None,
                },
                channel: memory.channel,
                score: memory.score,
                propensity: memory.propensity,
                scope_key: Some(&scope_key),
                features: memory.features,
                ..NewAttribution::default()
            };
            settled.applied.count(decide(db, &row, active)?);
        }
        (settled.injected, settled.cited, settled.unsupported_cites, settled.rows) = (shown.len(), cited.len(), unsupported.len(), all.len());
        let details = json!({
            "turn_id": settled.turn_id, "injected": settled.injected, "cited": settled.cited, "unsupported_cites": settled.unsupported_cites,
            "outcome": settled.outcome, "applied": settled.applied, "finalized_previous": settled.finalized_previous,
        });
        audit::record(db, "attribution", "pipeline", turn.session_id.unwrap_or_default(), &details);
        Ok(settled)
    })
}

/// "yes", "unhelpful", 1 (`parseHelpfulFlag`).
pub fn helpful_flag(value: &serde_json::Value) -> Option<bool> {
    use serde_json::Value;
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) => number.as_f64().and_then(|number| if number == 1.0 { Some(true) } else { (number == 0.0).then_some(false) }),
        Value::String(text) => match js::trim(text).to_lowercase().as_str() {
            "true" | "1" | "yes" | "helpful" => Some(true),
            "false" | "0" | "no" | "unhelpful" | "not_helpful" | "harmful" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// `12`, `episodic:7` or a citation. A bare number is a fact, unless `kind` says otherwise (`parseAttributeTarget`).
pub fn target(id: &str, kind: Option<&str>) -> Option<Cite> {
    static TYPED: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)^(semantic|episodic|recipe):(.+)$"));
    let (id, kind) = (js::trim(id), kind.and_then(CiteKind::parse));
    let named = match TYPED.captures(id) {
        Some(typed) => Some(Cite::new(CiteKind::parse(&typed[1].to_lowercase())?, &typed[2])?),
        None => cite::parse(id).into_iter().next(),
    };
    match named {
        Some(cite) => kind.is_none_or(|kind| kind == cite.kind).then_some(cite),
        None => Cite::new(kind.unwrap_or(CiteKind::Semantic), id),
    }
}

/// Feedback on one memory.
#[derive(Clone, Copy, Debug, Default)]
pub struct Feedback<'a> {
    pub id: &'a str,
    pub kind: Option<&'a str>,
    pub helpful: Option<bool>,
    pub session_id: Option<&'a str>,
    /// Made up when empty.
    pub turn_id: &'a str,
    /// FIX-39: a model may only praise what it was shown. The user needs no such proof.
    pub from_model: bool,
    /// The prompt of the answer that is being written has it. There is no row of that turn yet.
    pub is_in_prompt: bool,
}

/// The answer to feedback. `applied` says what was counted; the same feedback for the same turn counts once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Heard {
    pub ok: bool,
    pub applied: Option<bool>,
    pub message: String,
}

fn next_number() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

/// Marks a memory helpful or not (`attributeMemory`, MEM-19).
pub fn feedback(db: &Db, given: &Feedback<'_>, active: &HashSet<MemoryRef>) -> Result<Heard> {
    let refuse = |message: String| Ok(Heard { message, ..Heard::default() });
    let Some(helpful) = given.helpful else { return refuse("attribute needs helpful: true or false.".into()) };
    let Some(cite) = target(given.id, given.kind) else { return refuse("attribute needs id (memory number or [mem:type:id] cite).".into()) };
    if text_of(db, &cite)?.is_none() {
        return refuse(format!("Memory {cite} not found."));
    }
    let was_shown = || db.exists("SELECT 1 FROM brain_attribution WHERE mem_type = ? AND mem_id = ? AND injected = 1", (cite.kind, &cite.id));
    if helpful && given.from_model && !given.is_in_prompt && !was_shown()? {
        return refuse(format!("Memory {cite} was never shown in a prompt, so it cannot be credited as helpful."));
    }
    let made_up = format!("tool-attribute:{}:{}:{}:{}", cite.kind, cite.id, clock::now_ms(), next_number());
    let turn_id = Some(js::trim(given.turn_id)).filter(|id| !id.is_empty()).unwrap_or(&made_up);
    let row = NewAttribution {
        turn_id,
        session_id: given.session_id.map(js::trim).filter(|id| !id.is_empty()),
        mem_type: cite.kind,
        mem_id: &cite.id,
        injected: true,
        cited: true,
        helpful: Some(helpful),
        ..NewAttribution::default()
    };
    let applied = db.atomic(|| {
        let applied = decide(db, &row, active)?.applied;
        let name = applied.map(|helpful| if helpful { "helpful" } else { "unhelpful" });
        let details = json!({ "via": "tool", "helpful": helpful, "applied": name, "turn_id": turn_id });
        audit::record(db, "attribution", cite.kind.as_str(), &cite.id, &details);
        Ok(applied)
    })?;
    Ok(Heard { ok: true, applied, message: format!("Memory {cite} marked {}.", if helpful { "helpful" } else { "unhelpful" }) })
}

/// ORG-184: books what the author of a landed change was shown and what of it the author cited. A fact counts once in a turn.
pub fn settle_landing(db: &Db, turn_id: &str, session_id: &str, shown: &[i64], cited: &[i64], active: &HashSet<MemoryRef>) -> Result<()> {
    db.atomic(|| {
        let mut known: HashSet<String> = attribution::of_turn(db, turn_id)?.into_iter().map(|row| row.mem_id).collect();
        for fact in shown {
            let Some(cite) = Cite::new(CiteKind::Semantic, &fact.to_string()).filter(|cite| known.insert(cite.id.clone())) else { continue };
            let is_cited = cited.contains(fact);
            decide(db, &NewAttribution { cited: is_cited, helpful: is_cited.then_some(true), ..shown_fact(turn_id, session_id, &cite) }, active)?;
            if !is_cited {
                charge_uncited(db, &cite)?;
            }
        }
        Ok(())
    })
}

/// ORG-184: a postmortem says that these facts misled the author of a change.
pub fn blame(db: &Db, turn_id: &str, session_id: &str, facts: &[i64], active: &HashSet<MemoryRef>) -> Result<()> {
    db.atomic(|| {
        for cite in facts.iter().filter_map(|fact| Cite::new(CiteKind::Semantic, &fact.to_string())) {
            decide(db, &NewAttribution { cited: true, helpful: Some(false), ..shown_fact(turn_id, session_id, &cite) }, active)?;
        }
        Ok(())
    })
}

fn shown_fact<'a>(turn_id: &'a str, session_id: &'a str, cite: &'a Cite) -> NewAttribution<'a> {
    NewAttribution { turn_id, session_id: Some(session_id), mem_type: cite.kind, mem_id: &cite.id, injected: true, ..NewAttribution::default() }
}

/// Feedback on a recipe that was a hint (`attributeRecipeHint`, MEM-39). The record of its replays does not change.
pub fn recipe_feedback(db: &Db, recipe_id: &str, helpful: bool, session_id: Option<&str>, turn_id: &str) -> Result<Heard> {
    let id = js::trim(recipe_id);
    let made_up = format!("recipe-hint:{id}:{}:{}", clock::now_ms(), next_number());
    let turn_id = if js::trim(turn_id).is_empty() { &made_up } else { turn_id };
    feedback(db, &Feedback { id, kind: Some("recipe"), helpful: Some(helpful), session_id, turn_id, ..Feedback::default() }, &HashSet::new())
}

#[cfg(test)]
mod tests;
