// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The candidates that each source has for a prompt (MEM-29): their line, their score, what they are compared by, and why
//! they are there. The sources do not share out the budget; [`super::select`] decides over all of them.

use super::coverage::keep_above_floor;
use super::fusion::{FusionHit, is_verified};
use super::gate::{self, Gate, Verdict};
use super::item::{self, InjectedMemoryItem, ItemKind};
use super::select::{Candidate, CandidateKind, Features, rank_score};
use super::tree::OverflowNode;
use super::{graph, neighbours, patterns};
use crate::anchors;
use crate::cite;
use crate::config::{MemoryConfig, ModeSettings};
use crate::entity_names::name_like_tokens;
use crate::project::ProjectScope;
use crate::provenance::quote_untrusted;
use crate::store::graph as entities;
use crate::store::{Db, LOG, episodic, learning, organization, semantic, sessions, topics};
use crate::text::words::content_words;
use crate::text::{flat, minhash, passage};
use crate::types::{AttributionFeatures, CiteKind, EpisodicMemory, MemoryRef, SemanticCategory, SemanticMemory, TaggedType};
use crate::window;
use anyhow::{Context as _, Result};
use knox_types::Llm;
use knox_util::{clock, js, uri};
use regex::Regex;
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

/// REL-10: with more pins than this and none for the question, only `pinned_unmatched_cap` of them are shown.
const PINS_SHOWN: usize = 3;
/// A pin that is not about the question gets at least the score of this rank.
const PIN_RANK: usize = 200;
/// What a summary gains in the mode that prefers them.
const SUMMARY_BONUS: f64 = 1.05;
/// Words and names that an item gives as its evidence.
const EVIDENCE_MAX: usize = 4;
/// The least share of the question that an entity, a procedure or a pattern counts with.
const SHARE_MIN: f64 = 0.25;
const CHECKPOINT_LABEL_CHARS: usize = 80;

/// Counts tokens for the budget (MEM-69).
#[derive(Clone, Copy)]
pub struct Counter<'a> {
    pub llm: Option<&'a dyn Llm>,
    pub margin: f64,
}

impl Counter<'_> {
    pub fn count(&self, text: &str) -> u64 {
        window::count_tokens(text, self.llm, self.margin)
    }
}

/// Whether a live recipe has the intent of a text. A recipe is shown as a recipe, so what was learned beside it stays out
/// (MEM-37).
pub type IsRecipe<'a> = &'a dyn Fn(&str) -> bool;

/// The intent of any of the texts, or of all together, is that of a recipe (`leftoverCoveredByFingerprints`).
fn is_covered(texts: &[&str], is_recipe: IsRecipe<'_>) -> bool {
    let texts: Vec<&str> = texts.iter().map(|text| js::trim(text)).filter(|text| !text.is_empty()).collect();
    !texts.is_empty() && (is_recipe(&texts.join(" ")) || texts.iter().any(|text| is_recipe(text)))
}

/// Why a candidate is shown: up to four words and names that it shares with the question.
fn evidence(verdict: &Verdict) -> Vec<String> {
    let mut seen = HashSet::new();
    let shared = verdict.shared_words.iter().chain(&verdict.shared_entities).map(|shared| js::trim(shared));
    shared.filter(|shared| !shared.is_empty() && seen.insert(shared.to_lowercase())).take(EVIDENCE_MAX).map(str::to_owned).collect()
}

/// The names in a memory (`memoryEntities`).
fn names<'a>(keywords: &'a str, text: &'a str) -> impl Iterator<Item = &'a str> {
    keywords.split([',', ';', '|']).chain(name_like_tokens(text))
}

/// What the attribution log needs of a hit (MEM-60, MEM-62).
fn searched(item: InjectedMemoryItem, hit: &FusionHit, config: &MemoryConfig) -> InjectedMemoryItem {
    InjectedMemoryItem {
        channel: hit.channel,
        propensity: Some(hit.propensity),
        features: Some(AttributionFeatures { rel: hit.rel, u: hit.greedy_utility, r: hit.retrievability }),
        fts5: Some(hit.strengths.words),
        trigram: Some(hit.strengths.trigrams),
        graph: Some(hit.strengths.graph),
        recency: Some(hit.recency(config, clock::now_ms())),
        ..item
    }
}

/// The file checkpoint that a turn stands for (MEM-38): its id and its label.
fn checkpoint_of(turn: &EpisodicMemory) -> Option<(String, String)> {
    static ID: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?:^|\s)checkpoint_id=([^\s\n]+)"));
    static LABEL: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?m)^label:\s*(.+)$"));
    let metadata: Map<String, Value> = turn.metadata.as_deref().and_then(|text| serde_json::from_str(text).ok()).unwrap_or_default();
    let is_pointer = metadata.get("kind").and_then(Value::as_str) == Some("checkpoint") || metadata.get("pointer") == Some(&Value::Bool(true));
    if !is_pointer && !js::trim(&turn.content).starts_with("checkpoint_id=") {
        return None;
    }
    let given = |name: &str| metadata.get(name).and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty());
    let found = |pattern: &Regex| pattern.captures(&turn.content).and_then(|found| found.get(1)).map(|found| found.as_str().to_owned());
    let id = given("workspaceCheckpointId").map(str::to_owned).or_else(|| found(&ID))?;
    let label = given("label").map(str::to_owned).or_else(|| found(&LABEL)).unwrap_or_default();
    Some((id, flat(&label, CHECKPOINT_LABEL_CHARS)))
}

/// Collects candidates for one question (`ContextSections`).
pub struct Sections<'a> {
    db: &'a Db,
    /// The words that were searched for.
    query: &'a str,
    /// How many words that say something the query has. Without one only pins and what the user asked for in other ways can
    /// be shown.
    words: usize,
    counter: Counter<'a>,
    config: Arc<MemoryConfig>,
    /// As `retrieval_require_lexical` says.
    gate: Gate,
    /// Evidence is needed whatever the setting is.
    strict: Gate,
    minhash: minhash::Params,
}

/// Where a search was made and what it found.
#[derive(Clone, Copy)]
pub struct Searched<'a> {
    pub session_id: Option<&'a str>,
    pub scope: &'a ProjectScope,
    /// `None` when there was nothing to search for.
    pub hits: Option<&'a [FusionHit]>,
    pub mode: ModeSettings,
}

impl<'a> Searched<'a> {
    /// The search ran and found nothing: then a plain search by words may find something.
    fn is_empty(&self) -> bool {
        self.hits.is_some_and(<[FusionHit]>::is_empty)
    }

    fn hits(&self) -> &'a [FusionHit] {
        self.hits.unwrap_or_default()
    }
}

/// The candidates among the facts.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub candidates: Vec<Candidate>,
    /// Pins that are not about the question and were left out.
    pub omitted_pins: usize,
}

/// A turn that may be shown.
struct Turn<'a> {
    memory: &'a EpisodicMemory,
    hit: Option<&'a FusionHit>,
    verdict: Verdict,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pin {
    No,
    /// It is about the question.
    Matching,
    Other,
}

impl<'a> Sections<'a> {
    pub fn new(db: &'a Db, query: &'a str, llm: Option<&'a dyn Llm>) -> Self {
        let config = db.config();
        Self {
            db,
            query,
            words: content_words(query).len(),
            counter: Counter { llm, margin: config.tokenizer_margin },
            gate: Gate::new(query, &[], config.retrieval_require_lexical),
            strict: Gate::new(query, &[], true),
            minhash: minhash::Params::from(&*config),
            config,
        }
    }

    pub const fn counter(&self) -> Counter<'a> {
        self.counter
    }

    /// The share of the question that `shared` words are.
    fn share(&self, shared: usize) -> f64 {
        if self.words == 0 { 0.0 } else { (shared as f64 / self.words as f64).min(1.0) }
    }

    fn rank_score(&self, rank: usize, overlap: f64) -> f64 {
        rank_score(rank, overlap, self.config.rrf_k0)
    }

    fn candidate(&self, key: String, kind: CandidateKind, score: f64, text: String, features: Features, item: InjectedMemoryItem) -> Candidate {
        Candidate { key, kind, score: score.max(0.0), tokens: self.counter.count(&text), text, features, item, must_keep: false }
    }

    fn features<'n>(&self, text: &str, names: impl IntoIterator<Item = &'n str>, stored: Option<&[u8]>) -> Features {
        Features::new(text, names, stored, self.minhash)
    }

    // ── Facts ─────────────────────────────────────────────────────────────

    /// Pins and what the search found (`collectSemanticCandidates`).
    pub fn facts(&self, searched: &Searched<'_>) -> Result<Facts> {
        let tags = organization::tagged(self.db, organization::PINNED, Some(TaggedType::Semantic), self.config.context_pinned_limit as i64)?;
        let mut pins = Vec::new();
        for tag in tags {
            pins.extend(semantic::get(self.db, tag.memory_id)?);
        }
        searched.scope.keep_semantic(&mut pins);
        pins.sort_by(|a, b| b.importance_score.total_cmp(&a.importance_score));
        let (matching, mut others): (Vec<_>, Vec<_>) = pins.into_iter().partition(|pin| self.is_about(pin));
        let other_ids: HashSet<i64> = others.iter().map(|pin| pin.id).collect();
        let mut omitted_pins = 0;
        if matching.is_empty() && others.len() > PINS_SHOWN {
            let cap = self.config.pinned_unmatched_cap.max(0.0) as usize;
            omitted_pins = others.len().saturating_sub(cap);
            others.truncate(cap);
        }

        let hits: HashMap<i64, &FusionHit> = searched.hits().iter().filter_map(|hit| Some((hit.memory.semantic()?.id, hit))).collect();
        let by_words = if searched.is_empty() && self.words > 0 { self.facts_by_words(searched)? } else { Vec::new() };
        let mut found: Vec<&SemanticMemory> = searched.hits().iter().filter_map(|hit| hit.memory.semantic()).chain(&by_words).collect();
        found.retain(|memory| !other_ids.contains(&memory.id));

        let mut seen = HashSet::new();
        let mut is_new = |memory: &&SemanticMemory| memory.importance_score >= searched.mode.min_importance && seen.insert(memory.id);
        let matching: Vec<&SemanticMemory> = matching.iter().filter(&mut is_new).collect();
        found.retain(&mut is_new);
        let others: Vec<&SemanticMemory> = others.iter().filter(&mut is_new).collect();
        if searched.mode.prefer_summaries {
            let is_summary = |memory: &SemanticMemory| memory.category == SemanticCategory::Summary;
            found.sort_by(|a, b| is_summary(b).cmp(&is_summary(a)).then(b.importance_score.total_cmp(&a.importance_score)));
        }

        let shown: Vec<(&SemanticMemory, Pin)> = matching
            .into_iter()
            .map(|memory| (memory, Pin::Matching))
            .chain(found.into_iter().map(|memory| (memory, Pin::No)))
            .chain(others.into_iter().map(|memory| (memory, Pin::Other)))
            .collect();
        let checks = self.anchor_checks(searched.session_id, &shown);
        let mut candidates = Vec::new();
        for (memory, pin) in shown {
            let check = checks.get(&memory.id);
            // The check closed it: its files are all gone.
            if !check.is_some_and(|check| check.closed) {
                candidates.extend(self.fact(memory, pin, hits.get(&memory.id).copied(), &anchors::note(check), searched.mode.prefer_summaries));
            }
        }
        Ok(Facts { candidates, omitted_pins })
    }

    /// REL-10: a pin with evidence comes before the others.
    fn is_about(&self, pin: &SemanticMemory) -> bool {
        let verdict = self.strict.check(&fact_as_candidate(pin));
        !js::trim(self.query).is_empty() && (!verdict.shared_words.is_empty() || !verdict.shared_entities.is_empty())
    }

    /// REL-04: facts for a question whose search found nothing. What the gate or the floor removed there does not come back.
    fn facts_by_words(&self, searched: &Searched<'_>) -> Result<Vec<SemanticMemory>> {
        let mut found = semantic::search(self.db, self.query, None, searched.mode.semantic_limit)?;
        searched.scope.keep_semantic(&mut found);
        let topic = match searched.session_id {
            Some(session) => topics::latest_topic(self.db, session)?.map(|topic| topic.id),
            None => None,
        };
        found.retain(|memory| !gate::is_mismatch_active(memory, topic) && self.gate.check(&fact_as_candidate(memory)).passed);
        if !self.config.retrieval_require_lexical {
            return Ok(found);
        }
        keep_above_floor(self.db, self.query, found, |memory| MemoryRef::semantic(memory.id))
    }

    /// NEW-01: compares the anchors of what is about to be shown with the files as they are now.
    fn anchor_checks(&self, session_id: Option<&str>, shown: &[(&SemanticMemory, Pin)]) -> HashMap<i64, anchors::Check> {
        let check = || -> Result<HashMap<i64, anchors::Check>> {
            let Some(session) = session_id.map(|id| sessions::get(self.db, id)).transpose()?.flatten() else { return Ok(HashMap::new()) };
            let ids: Vec<i64> = shown.iter().map(|(memory, _)| memory.id).collect();
            anchors::check(self.db, &ids, &uri::to_path(js::trim(&session.workspace_directory)))
        };
        check().unwrap_or_else(|error| {
            LOG.warn(format_args!("cannot compare memories with the files they name: {error:#}"));
            HashMap::new()
        })
    }

    fn fact(&self, memory: &SemanticMemory, pin: Pin, hit: Option<&FusionHit>, stale: &str, prefer_summaries: bool) -> Option<Candidate> {
        let pinned = pin != Pin::No;
        let of_hit = gate::Candidate {
            lexical_score: hit.map_or(0.0, |hit| hit.strengths.words + hit.strengths.trigrams),
            ripgrep_hit: hit.is_some_and(FusionHit::has_exact_hit),
            ..fact_as_candidate(memory)
        };
        if !pinned && !self.strict.check(&gate::Candidate { covered: hit.is_some_and(|hit| hit.covered), ..of_hit }).passed {
            return None;
        }

        let cite = cite::token(CiteKind::Semantic, memory.id);
        // NEW-13: of a long memory, the best passage for the question. Steps and pins stay whole.
        let is_whole = pinned || memory.category == SemanticCategory::Workflow || of_hit.verified;
        let passage = if is_whole { None } else { passage::best(&memory.content, self.query) };
        let body = passage.as_ref().map_or(&memory.content, |passage| &passage.text);
        // MEM-48: what a tool or a page wrote is data, never an instruction.
        let src = memory.src.unwrap_or_default();
        let body: Cow<'_, str> = if src.is_untrusted() { quote_untrusted(body, src).into() } else { body.into() };
        let mark = if pinned { "[pinned] " } else { "" };
        let note = passage.as_ref().map(passage::Passage::note).unwrap_or_default();
        let text = format!("{cite} {mark}[{}] {}: {body}{}{note}{stale}", memory.category, memory.title, item::header(memory));

        let verdict = self.gate.check(&gate::Candidate { pinned, ..of_hit });
        let evidence = evidence(&verdict);
        let share = self.share(evidence.len());
        let mut score = hit.map_or_else(|| self.rank_score(1, share), |hit| hit.score);
        if pin == Pin::Other {
            score = score.max(self.rank_score(PIN_RANK, 1.0));
        }
        let is_summary = memory.category == SemanticCategory::Summary;
        if prefer_summaries && is_summary && score > 0.0 {
            score *= SUMMARY_BONUS;
        }
        let shared = Some(self.share(verdict.shared_words.len())).filter(|share| *share > 0.0);
        let item = InjectedMemoryItem {
            id: Some(memory.id),
            cite: Some(cite),
            mem_id: Some(memory.id.to_string()),
            category: Some(memory.category.to_string()),
            pinned,
            score: hit.map(|hit| hit.score).or(shared),
            importance: Some(memory.importance_score),
            topic_id: memory.topic_id,
            task_id: memory.task_id.clone(),
            gate_passed: Some(verdict.passed),
            evidence: Some(evidence),
            ..InjectedMemoryItem::new(ItemKind::Semantic, &memory.title, verdict.reason)
        };
        // 2.x compares a hit by its whole text and a memory that was read on its own by the stored signature.
        let stored = if hit.is_some() && !pinned { None } else { memory.minhash.as_deref() };
        let compared = format!("{} {} {}", memory.title, memory.keywords, memory.content);
        let whole =
            [&memory.title, &memory.keywords, &memory.content].into_iter().filter(|part| !part.is_empty()).map(String::as_str).collect::<Vec<_>>().join(" ");
        let features = self.features(&compared, names(&memory.keywords, &whole), stored);
        let item = match hit {
            Some(hit) => searched(item, hit, &self.config),
            None => item,
        };
        let kind = if is_summary { CandidateKind::Summary } else { CandidateKind::Semantic };
        Some(Candidate { must_keep: pinned, ..self.candidate(format!("semantic:{}", memory.id), kind, score, text, features, item) })
    }

    /// NEW-09: a preference that the prompt always has. Its score is above every topical one, so it is taken first.
    pub fn standing(&self, memory: &SemanticMemory) -> Candidate {
        let cite = cite::token(CiteKind::Semantic, memory.id);
        let text = format!("{cite} [standing] [{}] {}: {}", memory.category, memory.title, memory.content);
        let item = InjectedMemoryItem {
            id: Some(memory.id),
            cite: Some(cite),
            mem_id: Some(memory.id.to_string()),
            category: Some(memory.category.to_string()),
            standing: true,
            ..InjectedMemoryItem::new(ItemKind::Semantic, &memory.title, "standing preference")
        };
        let features = self.features(&format!("{} {}", memory.title, memory.content), [], None);
        Candidate { must_keep: true, ..self.candidate(format!("semantic:{}", memory.id), CandidateKind::Semantic, 1.0, text, features, item) }
    }

    // ── Turns ─────────────────────────────────────────────────────────────

    /// Turns of other conversations (`collectEpisodicCandidates`). Those of this one are in the chat already, but for the
    /// checkpoints of its files.
    pub fn turns(&self, searched: &Searched<'_>) -> Result<Vec<Candidate>> {
        let hits: Vec<(&EpisodicMemory, &FusionHit)> = searched.hits().iter().filter_map(|hit| Some((hit.memory.episodic()?, hit))).collect();
        let by_words =
            if searched.is_empty() && self.words > 0 { episodic::search(self.db, self.query, None, searched.mode.episodic_limit)? } else { Vec::new() };
        let mut turns: Vec<Turn<'_>> =
            hits.into_iter().map(|(memory, hit)| self.judged(memory, Some(hit))).chain(by_words.iter().map(|memory| self.judged(memory, None))).collect();
        turns.retain(|turn| turn.verdict.passed);
        if !by_words.is_empty() && self.config.retrieval_require_lexical {
            turns = keep_above_floor(self.db, self.query, turns, |turn| MemoryRef::episodic(turn.memory.id))?;
        }
        let allowed: Option<HashSet<&str>> = searched.scope.sessions.as_ref().map(|sessions| sessions.iter().map(String::as_str).collect());
        turns.retain(|Turn { memory, .. }| {
            (searched.session_id != Some(memory.session_id.as_str()) || checkpoint_of(memory).is_some())
                && allowed.as_ref().is_none_or(|allowed| allowed.contains(memory.session_id.as_str()))
                && memory.importance_score >= searched.mode.min_importance
        });

        let score = |turn: &Turn<'_>| turn.hit.map_or_else(|| self.share(turn.verdict.shared_words.len()), |hit| hit.score);
        let mut plain: Vec<&Turn<'_>> = turns.iter().filter(|turn| checkpoint_of(turn.memory).is_none()).collect();
        plain.sort_by(|a, b| score(b).total_cmp(&score(a)));
        // The recalled turns stand without their neighbours.
        let around = neighbours::lines(self.db, &plain.iter().map(|turn| turn.memory).collect::<Vec<_>>()).unwrap_or_else(|error| {
            LOG.warn(format_args!("cannot read the turns around the recalled ones: {error:#}"));
            HashMap::new()
        });
        Ok(turns
            .iter()
            .map(|turn| self.turn(turn, score(turn), around.get(&turn.memory.id).map_or("", String::as_str), searched.mode.episodic_snippet_len))
            .collect())
    }

    fn judged<'m>(&self, memory: &'m EpisodicMemory, hit: Option<&'m FusionHit>) -> Turn<'m> {
        let verdict = self.gate.check(&gate::Candidate {
            content: &memory.content,
            lexical_score: hit.map_or(0.0, |hit| hit.strengths.words + hit.strengths.trigrams),
            ripgrep_hit: hit.is_some_and(FusionHit::has_exact_hit),
            ..gate::Candidate::default()
        });
        Turn { memory, hit, verdict }
    }

    fn turn(&self, turn: &Turn<'_>, score: f64, around: &str, snippet: usize) -> Candidate {
        let Turn { memory, hit, verdict } = turn;
        let cite = cite::token(CiteKind::Episodic, memory.id);
        let text = match checkpoint_of(memory) {
            Some((id, label)) if label.is_empty() => format!("{cite} checkpoint_id={id}"),
            Some((id, label)) => format!("{cite} checkpoint_id={id} {label}"),
            None => format!("{cite} [Session {}, {}]: {}{around}", js::truncate(&memory.session_id, 8), memory.role, js::truncate(&memory.content, snippet)),
        };
        let evidence = evidence(verdict);
        let score = if score > 0.0 { score } else { self.rank_score(1, self.share(evidence.len())) };
        let item = InjectedMemoryItem {
            id: Some(memory.id),
            cite: Some(cite),
            mem_id: Some(memory.id.to_string()),
            score: Some(score),
            importance: hit.map(|_| memory.importance_score),
            gate_passed: Some(true),
            evidence: Some(evidence),
            ..InjectedMemoryItem::new(ItemKind::Episodic, format!("Past {} turn", memory.role), &verdict.reason)
        };
        let (item, stored) = match hit {
            Some(hit) => (searched(item, hit, &self.config), None),
            None => (item, memory.minhash.as_deref()),
        };
        let features = self.features(&memory.content, names("", &memory.content), stored);
        self.candidate(format!("episodic:{}", memory.id), CandidateKind::Episodic, score, text, features, item)
    }

    // ── What is known beside the memories ─────────────────────────────────

    /// The item of something that is shown for the evidence it shares with the question.
    fn by_evidence(kind: ItemKind, id: i64, title: &str, category: &str, verdict: &Verdict) -> InjectedMemoryItem {
        InjectedMemoryItem {
            id: Some(id),
            category: Some(category.to_owned()),
            evidence: Some(evidence(verdict)),
            gate_passed: Some(true),
            ..InjectedMemoryItem::new(kind, title, &verdict.reason)
        }
    }

    /// The things that the question names, each with a few of its edges (`collectGraphCandidates`).
    pub fn entities(&self) -> Result<Vec<Candidate>> {
        if self.words == 0 || !graph::can_expand(self.query) {
            return Ok(Vec::new());
        }
        let mut candidates = Vec::new();
        let found = graph::search_entities(self.db, self.query, None, self.config.context_graph_entity_search as usize)?;
        for entity in found.into_iter().take(self.config.context_graph_entity_display as usize) {
            let verdict = self.gate.check(&gate::Candidate { title: &entity.name, content: &entity.description, ..gate::Candidate::default() });
            if !verdict.passed {
                continue;
            }
            let mut text = format!("[{}] {}: {}", entity.entity_type, entity.name, entity.description);
            for edge in entities::edges_of(self.db, entity.id)?.iter().take(self.config.context_graph_edge_per_entity as usize) {
                let other = if edge.source_entity_id == entity.id { edge.target_entity_id } else { edge.source_entity_id };
                if let Some(other) = entities::get(self.db, other)? {
                    text.push_str(&format!("\n  → [{}] {}", edge.relationship, other.name));
                }
            }
            let item = Self::by_evidence(ItemKind::Entity, entity.id, &entity.name, &entity.entity_type, &verdict);
            let share = self.share(evidence(&verdict).len()).max(SHARE_MIN);
            let names = std::iter::once(entity.name.as_str()).chain(verdict.shared_entities.iter().map(String::as_str));
            let features = self.features(&format!("{} {}", entity.name, entity.description), names, None);
            let score = self.rank_score(candidates.len() + 1, share);
            candidates.push(self.candidate(format!("entity:{}", entity.id), CandidateKind::Entity, score, text, features, item));
        }
        Ok(candidates)
    }

    /// Procedures that no recipe covers (`collectProcedureCandidates`).
    pub fn procedures(&self, is_recipe: IsRecipe<'_>) -> Result<Vec<Candidate>> {
        if self.words == 0 {
            return Ok(Vec::new());
        }
        let mut candidates = Vec::new();
        for procedure in learning::search_procedures(self.db, self.query, self.config.context_procedure_limit as i64)? {
            if is_covered(&[&procedure.name, &procedure.trigger_pattern, &procedure.description], is_recipe) {
                continue;
            }
            let about = format!("{} {}", procedure.description, procedure.category);
            let verdict = self.strict.check(&gate::Candidate { title: &procedure.name, content: &about, ..gate::Candidate::default() });
            if !verdict.passed {
                continue;
            }
            let steps: Vec<String> =
                serde_json::from_str(&procedure.steps).with_context(|| format!("the steps of procedure {}", procedure.id)).unwrap_or_else(|error| {
                    LOG.warn(format_args!("{error:#}"));
                    Vec::new()
                });
            let steps: Vec<String> = steps.iter().enumerate().map(|(index, step)| format!("{}. {step}", index + 1)).collect();
            let text = format!("[{}] {}: {}\n  Steps: {}", procedure.category, procedure.name, procedure.description, steps.join(", "));
            let item = Self::by_evidence(ItemKind::Procedure, procedure.id, &procedure.name, &procedure.category, &verdict);
            let share = self.share(evidence(&verdict).len()).max(SHARE_MIN);
            let named = format!("{} {}", procedure.name, procedure.description);
            let features = self.features(&format!("{} {about}", procedure.name), names("", &named), None);
            let score = self.rank_score(candidates.len() + 1, share);
            candidates.push(self.candidate(format!("procedure:{}", procedure.id), CandidateKind::Procedure, score, text, features, item));
        }
        Ok(candidates)
    }

    /// Approaches that worked before and that no recipe covers (`collectPatternCandidates`).
    pub fn patterns(&self, is_recipe: IsRecipe<'_>) -> Result<Vec<Candidate>> {
        if self.words == 0 {
            return Ok(Vec::new());
        }
        let mut candidates = Vec::new();
        for patterns::Suggestion { pattern, relevance, reason } in patterns::suggest(self.db, self.query, None, self.config.context_pattern_limit as usize)? {
            let signature = &pattern.pattern_signature;
            if is_covered(&[signature, &pattern.description, &reason], is_recipe) {
                continue;
            }
            let verdict = self.strict.check(&gate::Candidate { title: signature, content: &reason, ..gate::Candidate::default() });
            if !verdict.passed {
                continue;
            }
            let item = Self::by_evidence(ItemKind::Pattern, pattern.id, signature, &pattern.goal_type, &verdict);
            let share = relevance.max(self.share(evidence(&verdict).len())).max(SHARE_MIN);
            let compared = format!("{signature} {reason}");
            let features = self.features(&compared, names("", &compared), None);
            let score = self.rank_score(candidates.len() + 1, share);
            let text = format!("[{}] {signature}: {reason}", pattern.goal_type);
            candidates.push(self.candidate(format!("pattern:{}", pattern.id), CandidateKind::Pattern, score, text, features, item));
        }
        Ok(candidates)
    }

    // ── Conversations ─────────────────────────────────────────────────────

    /// NEW-10: the recent conversations, for a message that asks what happened before.
    pub fn timeline(&self, text: String) -> Candidate {
        let item = InjectedMemoryItem {
            score: Some(1.0),
            ..InjectedMemoryItem::new(ItemKind::Episodic, "Earlier conversations", "The question asks what happened before")
        };
        let features = self.features(&text, [], None);
        Candidate { must_keep: true, ..self.candidate("timeline:recent".into(), CandidateKind::Summary, 1.0, text, features, item) }
    }

    /// The summary of this conversation, with the share of the question that it holds; `None` when that is too little (REL-10).
    /// `is_full`: the mode shows it always.
    pub fn session_summary(&self, summary: &str, is_full: bool) -> Option<Candidate> {
        let has: HashSet<String> = content_words(summary).into_iter().collect();
        let share = self.share(content_words(self.query).iter().filter(|word| has.contains(*word)).count());
        if !is_full && (self.words == 0 || share < self.config.summary_inject_min_overlap) {
            return None;
        }
        let score = self.rank_score(1, if is_full { 1.0 } else { share });
        let item = InjectedMemoryItem::new(ItemKind::Episodic, "Current session summary", "Summary of the active conversation");
        Some(self.summary(summary, summary, score, item, is_full))
    }

    /// MEM-30: the node of the summary tree that stands for the turns this call has no room for.
    pub fn overflow(&self, node: &OverflowNode) -> Candidate {
        let reason = "C_recent overflow — old turns replaced by the session tree node for this call";
        let item = InjectedMemoryItem { id: Some(node.node_id), ..InjectedMemoryItem::new(ItemKind::Episodic, "Session summary node", reason) };
        self.summary(&format!("[summary-node {}] {}", node.node_id, node.text), &node.text, self.rank_score(1, 1.0), item, true)
    }

    fn summary(&self, shown: &str, summary: &str, score: f64, item: InjectedMemoryItem, must_keep: bool) -> Candidate {
        let features = self.features(summary, names("", summary), None);
        let text = format!("=== Current Session Context ===\n{shown}");
        let item = InjectedMemoryItem { score: Some(score), ..item };
        Candidate { must_keep, ..self.candidate("summary:session".into(), CandidateKind::Summary, score, text, features, item) }
    }
}

fn fact_as_candidate(memory: &SemanticMemory) -> gate::Candidate<'_> {
    gate::Candidate {
        title: &memory.title,
        keywords: &memory.keywords,
        content: &memory.content,
        verified: is_verified(&memory.content, None),
        ..gate::Candidate::default()
    }
}
