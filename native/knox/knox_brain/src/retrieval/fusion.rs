// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The search over all channels (MEM-20 to MEM-23): words, exact hits, the graph and the summary tree each return a ranked
//! list of the same memories.
//!
//! 1. The lists are fused by rank into `rel`, which U and R then modulate; neither can add to a `rel` of 0.
//! 2. The gate and the coverage floor set the score to 0 where a candidate has no evidence (REL-03, FIX-24).
//! 3. The topic and the task of the session prime what is left (REL-05, REL-13).
//! 4. The best `fusion_candidate_cutoff` are cut at P(helpful) ≥ θ, with reserved places for the tree and for memories
//!    that hold the whole question.

use super::admission::{Exploration, Item, Policy, Row};
use super::coverage::{self, Coverage, Link};
use super::gate::{self, Gate};
use super::rank::{self, Ranks, Strengths};
use super::ripgrep::{self, Workspace};
use super::tree::{self, BeamSearch};
use super::trigrams::Trigrams;
use super::{class, graph, query, synonyms};
use crate::calibration;
use crate::channel_cost::{BelowFloor, Channel, ChannelCost, SearchReport};
use crate::channel_refit::PerChannel;
use crate::config::MemoryConfig;
use crate::forgetting::Vitals;
use crate::project::ProjectScope;
use crate::reserved_slots::{self, FULL_COVERAGE_MIN, FULL_COVERAGE_MIN_TERMS, LEXICAL_RESERVED_SLOTS, keep_full_coverage, merge_tree};
use crate::store::filters::{self, AsOf, Bitemporal};
use crate::store::outcomes::{self, Outcomes};
use crate::store::{Db, Filter, FromRow, LOG, fts, list, organization, reconcile, semantic, sessions, term_links, topics};
use crate::text::ident;
use crate::text::words::content_words;
use crate::thompson::{Rng, thompson_utility};
use crate::time;
use crate::types::{EpisodicMemory, MemoryKind, MemoryRef, MemoryScope, SemanticCategory, SemanticMemory, TaggedType};
use crate::value::{Params, initial_importance, modulate, prior_factor};
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::{clock, js};
use regex::Regex;
use rusqlite::Row as SqlRow;
use rusqlite::types::Value;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// FIX-29: the priming factor 1 + η · P. The same task is P = 1, the same topic P = 0.6; the task replaces the topic. A prior
/// raises relevance, so another topic costs nothing.
const TASK_PRIMING: f64 = 1.2;
const TOPIC_PRIMING: f64 = 1.12;
/// More question words than this need not all match.
const AND_TERMS_MAX: usize = 3;
const TRIGRAM_MIN: f64 = 0.05;
const PINNED_MAX: i64 = 500;

#[derive(Clone, Debug, PartialEq)]
pub enum Memory {
    Semantic(SemanticMemory),
    Episodic(EpisodicMemory),
}

impl Memory {
    pub const fn key(&self) -> MemoryRef {
        match self {
            Self::Semantic(memory) => MemoryRef::semantic(memory.id),
            Self::Episodic(memory) => MemoryRef::episodic(memory.id),
        }
    }

    pub const fn semantic(&self) -> Option<&SemanticMemory> {
        match self {
            Self::Semantic(memory) => Some(memory),
            Self::Episodic(_) => None,
        }
    }

    pub const fn episodic(&self) -> Option<&EpisodicMemory> {
        match self {
            Self::Episodic(memory) => Some(memory),
            Self::Semantic(_) => None,
        }
    }

    pub fn content(&self) -> &str {
        match self {
            Self::Semantic(memory) => &memory.content,
            Self::Episodic(memory) => &memory.content,
        }
    }

    fn vitals(&self) -> Vitals<'_> {
        match self {
            Self::Semantic(memory) => memory.into(),
            Self::Episodic(memory) => memory.into(),
        }
    }
}

/// A memory that the search returns (`FusionResult`).
#[derive(Clone, Debug, PartialEq)]
pub struct FusionHit {
    pub memory: Memory,
    pub score: f64,
    /// The relevance alone, without the priors.
    pub rel: f64,
    /// U(m) as the score has it; on a search that explored, a draw (MEM-60).
    pub utility: f64,
    /// U(m) from the counts.
    pub greedy_utility: f64,
    /// R(t, S).
    pub retrievability: f64,
    /// (1 + η_U U) · (1 + η_R R).
    pub prior_factor: f64,
    /// The search ranked by drawn utilities.
    pub explored: bool,
    /// The chance that it was returned, for the calibration.
    pub propensity: f64,
    /// P(helpful), once there is a calibration (MEM-61).
    pub chance: Option<f64>,
    /// What it holds of the question, 0 to 1; `None` where nothing could be measured (FIX-24).
    pub coverage: Option<f64>,
    pub covered: bool,
    /// It holds every word of the question, which kept it (NEW-07).
    pub full_coverage: bool,
    /// The tree kept it, its rank would not have (MEM-66).
    pub reserved: bool,
    /// The factor of the topic or the task.
    pub priming: f64,
    /// The channel that gave the most.
    pub channel: Option<Channel>,
    pub strengths: Strengths,
    pub ranks: Ranks,
}

impl FusionHit {
    fn new(memory: Memory) -> Self {
        Self {
            memory,
            score: 0.0,
            rel: 0.0,
            utility: 0.0,
            greedy_utility: 0.0,
            retrievability: 0.0,
            prior_factor: 1.0,
            explored: false,
            propensity: 1.0,
            chance: None,
            coverage: None,
            covered: false,
            full_coverage: false,
            reserved: false,
            priming: 1.0,
            channel: None,
            strengths: Strengths::default(),
            ranks: Ranks::default(),
        }
    }

    pub const fn key(&self) -> MemoryRef {
        self.memory.key()
    }

    /// An exact hit is evidence of its own.
    pub const fn has_exact_hit(&self) -> bool {
        self.ranks.ripgrep.is_some() || self.strengths.ripgrep > 0.0
    }

    /// e^(−λ · age in hours). It is shown, and no part of the score.
    pub fn recency(&self, config: &MemoryConfig, now_ms: i64) -> f64 {
        let created_at = match &self.memory {
            Memory::Semantic(memory) => &memory.created_at,
            Memory::Episodic(memory) => &memory.created_at,
        };
        time::parse(created_at).map_or(0.0, |at| (-config.recency_decay_lambda * ((now_ms - at) as f64 / 3_600_000.0)).exp())
    }

    fn drop_out(&mut self) {
        self.rel = 0.0;
        self.score = 0.0;
    }

    fn prime(&mut self, factor: f64) {
        self.score = self.score / self.priming * factor;
        self.priming = factor;
    }
}

/// What to search for. [`Search::new`] has the defaults.
#[derive(Clone)]
pub struct Search<'a> {
    /// The words to find ([`query::RetrievalQuery::text`]).
    pub query: &'a str,
    /// What the user typed: its class, its exact strings, and what the coverage is measured against. Empty: the query.
    pub question: &'a str,
    /// The message goes on with the topic, so it gets no synonyms and no linked words.
    pub continuation: bool,
    pub category: Option<SemanticCategory>,
    pub session_id: Option<&'a str>,
    pub scope: ProjectScope,
    pub facts_only: bool,
    /// `retrieval_top_k`.
    pub limit: Option<usize>,
    /// A share of the best possible score that replaces the calibrated cut.
    pub min_score: Option<f64>,
    pub as_of: AsOf,
    /// The open task, if it is not the one of the session.
    pub task_id: Option<&'a str>,
    /// Words that may match as well, for a second search (MEM-68).
    pub or_terms: &'a [String],
    pub workspace: Option<Workspace<'a>>,
}

impl<'a> Search<'a> {
    pub fn new(query: &'a str) -> Self {
        Self {
            query,
            question: "",
            continuation: false,
            category: None,
            session_id: None,
            scope: ProjectScope::default(),
            facts_only: false,
            limit: None,
            min_score: None,
            as_of: AsOf::Now,
            task_id: None,
            or_terms: &[],
            workspace: None,
        }
    }

    fn session(&self) -> Option<&'a str> {
        self.session_id.filter(|id| !id.is_empty())
    }

    /// The conditions of a search in one table. `None` when nothing can be in scope.
    fn filter(&self, kind: MemoryKind, alias: &str) -> Option<Filter> {
        let mut filter = filters::in_scope(kind, alias, &Bitemporal { as_of: self.as_of.clone(), known_at: None });
        match kind {
            MemoryKind::Semantic => {
                filter.and(filters::not_expired(alias));
                if let Some(category) = self.category {
                    filter.and_with(format!("{alias}.category = ?"), category.as_str().to_owned());
                }
                self.scope.limit_semantic(&mut filter, alias);
            }
            // FIX-28: within a project the turns of all its conversations are searched. Those of the current one are in the
            // chat already.
            MemoryKind::Episodic if self.scope.sessions.is_some() => {
                if !self.scope.limit_sessions(&mut filter, &format!("{alias}.session_id")) {
                    return None;
                }
            }
            MemoryKind::Episodic => {
                if let Some(session) = self.session() {
                    filter.and_with(format!("{alias}.session_id = ?"), session.to_owned());
                }
            }
        }
        Some(filter)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Found {
    /// Best first.
    pub hits: Vec<FusionHit>,
    pub report: SearchReport,
}

impl Found {
    /// The hits that the summary tree led to. When they are more than its beam is wide, the pipeline searches again
    /// (MEM-68, `treeRoutedCount`).
    pub fn from_tree(&self) -> usize {
        self.hits.iter().filter(|hit| hit.ranks.tree.is_some() || hit.strengths.tree > 0.0).count()
    }
}

/// Counts hits as shown, for the calibration (MEM-16, REL-12). A search only reads: whoever puts its hits before a model
/// calls this for them. (In 2.x `search` did it unless `recordInject` was false.)
pub fn count_inject(db: &Db, hits: &[FusionHit]) -> Result<()> {
    let facts: Vec<i64> = hits.iter().filter(|hit| hit.score > 0.0).filter_map(|hit| hit.memory.semantic()).map(|memory| memory.id).collect();
    if facts.is_empty() { Ok(()) } else { semantic::count_inject(db, &facts) }
}

/// Searches the memories (`RetrievalFusion.search`). With `rng`, a share `explore_rate` of the calls ranks by drawn
/// utilities, and every hit gets its propensity.
pub fn search(db: &Db, search: &Search<'_>, rng: Option<&mut dyn Rng>) -> Result<Found> {
    let config = db.config();
    let question = Some(js::trim(search.question)).filter(|question| !question.is_empty()).unwrap_or(search.query);
    let limit = search.limit.unwrap_or(config.retrieval_top_k as usize);
    let cap = (config.fusion_candidate_cutoff as usize).max(1);
    let per_channel = (limit.max(cap) * config.fusion_candidate_multiplier as usize).max(config.fusion_candidate_min as usize);
    // NEW-11: the class of the question scales the weights.
    let query_class = class::classify(question);
    let weights = class::scale(PerChannel { lexical: config.w_lexical, ripgrep: config.w_ripgrep, graph: config.w_graph, tree: config.w_tree }, query_class);
    let links = if search.continuation { Vec::new() } else { term_links::of_query(db, question)? };

    let (mut candidates, channels) = Channels { db, config: &config, search, per_channel }.collect(&links)?;
    let pinned: HashSet<i64> =
        organization::tagged(db, organization::PINNED, Some(TaggedType::Semantic), PINNED_MAX)?.iter().map(|tag| tag.memory_id).collect();
    let topic = match search.session() {
        Some(session) => topics::latest_topic(db, session)?.map(|topic| topic.id),
        None => None,
    };

    let mut exploration = rng.map(|rng| {
        let rate = config.explore_rate.max(0.0);
        let drawn = rate > 0.0 && rng.next() < rate;
        Exploration { rate, rng, drawn }
    });
    let params = Params::from(&*config);
    score(&mut candidates, &params, &weights, config.rrf_k0, per_channel, exploration.as_mut().filter(|exploration| exploration.drawn));
    let active: HashSet<Channel> = Channel::ALL.iter().copied().filter(|channel| candidates.values().any(|hit| hit.ranks.get(*channel).is_some())).collect();
    let ceiling = rank::ceiling(&weights, config.rrf_k0, Channel::ALL.iter().copied().filter(|channel| active.contains(channel)));

    let mut hits: Vec<FusionHit> = candidates.into_values().collect();
    for hit in &mut hits {
        if let Memory::Semantic(memory) = &hit.memory
            && !pinned.contains(&memory.id)
            && gate::is_mismatch_active(memory, topic)
        {
            hit.score = gate::penalize(hit.score, memory.mismatch_count);
        }
    }
    sort(&mut hits);
    keep_scope(&mut hits, &search.scope);

    let mut judged = Judged { db, search, question, links: &links, pinned: &pinned, topic, below_floor: Vec::new() };
    let coverage = judged.drop_without_evidence(&mut hits)?;
    let below_floor = judged.below_floor;

    if config.memory_scope == MemoryScope::Project
        && let Some(topic) = topic
    {
        prime(&mut hits, TOPIC_PRIMING, |memory| memory.topic_id == Some(topic));
    }
    let task = match (search.task_id.filter(|id| !id.is_empty()), search.session()) {
        (Some(task), _) => Some(task.to_owned()),
        (None, Some(session)) => topics::current_task(db, session)?.map(|task| task.id),
        (None, None) => None,
    };
    if let Some(task) = task {
        prime(&mut hits, TASK_PRIMING, |memory| memory.task_id.as_ref() == Some(&task));
    }

    // MEM-61: the fit of the project cuts, else the one of all, else the first few count until there is one.
    let selection = match search.min_score {
        Some(_) => calibration::Selection::Cold { n: 0 },
        None => calibration::load(db, &reconcile::scope_key(db, search.session())?, config.calibration_min_injections)?,
    };
    let top_k = cap.min((config.calibration_fallback_top_k as usize).max(1));
    let slots = reserved_slots::tree_slots(config.tree_reserved_slots, config.tree_beam_b, config.tree_branching_b);
    let keys = |wanted: &dyn Fn(&FusionHit) -> bool| hits.iter().filter(|hit| wanted(hit)).map(FusionHit::key).collect::<HashSet<MemoryRef>>();
    let in_tree = keys(&|hit| hit.strengths.tree > 0.0);
    let complete = match &coverage {
        Some(coverage) if coverage.known >= FULL_COVERAGE_MIN_TERMS => keys(&|hit| coverage.share(hit.key()) >= FULL_COVERAGE_MIN),
        _ => HashSet::new(),
    };
    let cut = |rows: Vec<Row>| {
        let head = merge_tree(rows.clone(), cap, &in_tree, slots);
        if let Some(theta) = search.min_score {
            return head.into_iter().filter(|row| rank::reaches(row.score, theta, ceiling, row.pinned)).collect();
        }
        let kept = selection.cut(head, config.retrieval_threshold, top_k, |row| (row.score, row.pinned));
        keep_full_coverage(&rows, kept, &complete, limit, LEXICAL_RESERVED_SLOTS)
    };
    let policy = Policy { eta_utility: params.eta_utility, eta_retrievability: params.eta_retrievability, kappa: params.kappa, limit, cut: &cut };
    let items: Vec<Item> = hits.iter().map(|hit| item(hit, &pinned)).collect();
    let plan = policy.plan(&items, exploration);

    let head: HashSet<MemoryRef> = hits.iter().take(cap).map(FusionHit::key).collect();
    let mut hits: HashMap<MemoryRef, FusionHit> = hits.into_iter().map(|hit| (hit.key(), hit)).collect();
    let kept = plan.into_iter().filter_map(|(memory, propensity)| {
        let hit = hits.remove(&memory)?;
        Some(FusionHit {
            propensity,
            chance: selection.fit().map(|fit| fit.predict(hit.score)),
            reserved: in_tree.contains(&memory) && !head.contains(&memory),
            full_coverage: complete.contains(&memory),
            ..hit
        })
    });
    let hits: Vec<FusionHit> = kept.collect();
    let report = SearchReport {
        channels,
        as_of: match &search.as_of {
            AsOf::Now => None,
            AsOf::At(at) => Some(at.clone()),
            AsOf::History => Some("history".into()),
        },
        reserved_tree_kept: hits.iter().filter(|hit| hit.reserved).count(),
        hops: 1,
        gw_over_beam: false,
        below_floor,
        query_class: Some(query_class),
    };
    Ok(Found { hits, report })
}

fn sort(hits: &mut [FusionHit]) {
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
}

/// MEM-64: what the tree and the files led to must be in the project as well.
fn keep_scope(hits: &mut Vec<FusionHit>, scope: &ProjectScope) {
    let Some(sessions) = &scope.sessions else { return };
    let allowed: HashSet<&str> = sessions.iter().map(String::as_str).collect();
    hits.retain(|hit| match &hit.memory {
        Memory::Semantic(memory) => {
            crate::project::is_user_global(memory.category) || memory.source_session_id.as_deref().is_some_and(|id| allowed.contains(id))
        }
        Memory::Episodic(memory) => allowed.contains(memory.session_id.as_str()),
    });
}

fn prime(hits: &mut [FusionHit], factor: f64, is_primed: impl Fn(&SemanticMemory) -> bool) {
    for hit in hits.iter_mut().filter(|hit| hit.memory.semantic().is_some_and(&is_primed)) {
        hit.prime(factor);
    }
    sort(hits);
}

fn item(hit: &FusionHit, pinned: &HashSet<i64>) -> Item {
    let vitals = hit.memory.vitals();
    let memory = hit.key();
    Item {
        memory,
        score: hit.score,
        prior_factor: hit.prior_factor,
        retrievability: hit.retrievability,
        utility: hit.greedy_utility,
        helpful: vitals.helpful,
        unhelpful: vitals.unhelpful,
        i0: initial_importance(&vitals),
        pinned: memory.kind == MemoryKind::Semantic && pinned.contains(&memory.id),
    }
}

/// Ranks the candidates of each channel, fuses the ranks and applies the priors.
fn score(
    candidates: &mut IndexMap<MemoryRef, FusionHit>,
    params: &Params,
    weights: &PerChannel<f64>,
    k0: f64,
    per_channel: usize,
    mut drawn: Option<&mut Exploration<'_>>,
) {
    let now = clock::now_ms();
    let of = |strength: fn(&Strengths) -> f64| rank::score_ranks(candidates.iter().map(|(memory, hit)| (*memory, strength(&hit.strengths))), per_channel);
    let ripgrep = of(|strengths| strengths.ripgrep);
    let graph = of(|strengths| strengths.graph);
    let tree = of(|strengths| strengths.tree);
    let lexical = rank::lexical_ranks(candidates.iter().map(|(memory, hit)| (*memory, hit.strengths)));
    for (memory, hit) in candidates {
        let vitals = hit.memory.vitals();
        let greedy = params.utility_of(&vitals);
        let utility = match &mut drawn {
            Some(exploration) => thompson_utility(vitals.helpful, vitals.unhelpful, initial_importance(&vitals), params.kappa, exploration.rng),
            None => greedy,
        };
        let retrievability = vitals.retrievability(params.curve, now);
        let place = |ranks: &HashMap<MemoryRef, f64>| ranks.get(memory).copied();
        hit.ranks = Ranks { lexical: place(&lexical), ripgrep: place(&ripgrep), graph: place(&graph), tree: place(&tree) };
        hit.rel = rank::relevance(&hit.ranks, weights, k0);
        hit.channel = rank::winner(&hit.ranks, weights, k0);
        (hit.utility, hit.greedy_utility, hit.retrievability, hit.explored) = (utility, greedy, retrievability, drawn.is_some());
        hit.prior_factor = prior_factor(utility, retrievability, params.eta_utility, params.eta_retrievability);
        hit.score = modulate(hit.rel, utility, retrievability, params.eta_utility, params.eta_retrievability);
    }
}

/// Whether a fact is proven work: a turn that used it was verified and none was undone, or it stands for a recipe
/// (`recipeMemoryIsVerified`).
pub(super) fn is_verified(content: &str, outcomes: Option<&Outcomes>) -> bool {
    static RECIPE: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?m)^recipe_id: [0-9a-f]{64}$"));
    outcomes.is_none_or(|outcomes| outcomes.reverted == 0) && (outcomes.is_some_and(|outcomes| outcomes.verified > 0) || RECIPE.is_match(content))
}

/// Judges the candidates of one search.
struct Judged<'a> {
    db: &'a Db,
    search: &'a Search<'a>,
    question: &'a str,
    links: &'a [term_links::LinkedTerm],
    pinned: &'a HashSet<i64>,
    topic: Option<i64>,
    below_floor: Vec<BelowFloor>,
}

impl Judged<'_> {
    /// Measured before the gate, for which it is evidence: the gate reads the text of a memory, and would reject one that
    /// matched through the words written for it or the parts of a name.
    fn coverage(&self, hits: &[FusionHit]) -> Result<Option<Coverage>> {
        let candidates: Vec<MemoryRef> = hits.iter().map(FusionHit::key).collect();
        let links: Vec<Link<'_>> = self.links.iter().filter(|link| link.weight > 0.0).map(|link| Link { source: &link.source, term: &link.term }).collect();
        let mut coverage = coverage::measure(self.db, self.question, &candidates, &links)?;
        // A bare "continue" has no words of its own: then the expanded query is the question.
        if coverage.known == 0 && self.question != self.search.query {
            coverage = coverage::measure(self.db, self.search.query, &candidates, &links)?;
        }
        Ok(Some(coverage).filter(|coverage| coverage.known > 0))
    }

    /// Drops what the gate rejects, then what holds too little of the question. The score of a rank is high for the best of
    /// any set, so a memory that only shares words must hold its share; an exact hit, the graph or a pin is evidence of
    /// another kind.
    fn drop_without_evidence(&mut self, hits: &mut Vec<FusionHit>) -> Result<Option<Coverage>> {
        let strict = self.db.config().retrieval_require_lexical;
        let coverage = if strict && !hits.is_empty() { self.coverage(hits)? } else { None };
        let facts: Vec<i64> = hits.iter().filter_map(|hit| hit.memory.semantic()).map(|memory| memory.id).collect();
        let outcomes = outcomes::of(self.db, &facts)?;
        let gate = Gate::new(self.search.query, &gate::query_entities(self.db, self.search.query)?, strict);
        for hit in hits.iter_mut() {
            let fact = hit.memory.semantic();
            let pinned = fact.is_some_and(|memory| self.pinned.contains(&memory.id));
            let verdict = gate.check(&gate::Candidate {
                title: fact.map_or("", |memory| &memory.title),
                keywords: fact.map_or("", |memory| &memory.keywords),
                content: hit.memory.content(),
                lexical_score: hit.strengths.words + hit.strengths.trigrams,
                pinned,
                demoted: fact.is_some_and(|memory| gate::is_mismatch_active(memory, self.topic)),
                mismatches: fact.map_or(0, |memory| memory.mismatch_count),
                verified: fact.is_some_and(|memory| is_verified(&memory.content, outcomes.get(&memory.id))),
                ripgrep_hit: hit.has_exact_hit(),
                covered: coverage.as_ref().is_some_and(|coverage| coverage.share(hit.key()) >= coverage.floor),
            });
            if !verdict.passed {
                hit.drop_out();
            }
        }
        hits.retain(|hit| hit.score > 0.0);
        if let Some(coverage) = &coverage {
            for hit in hits.iter_mut() {
                let memory = hit.key();
                let share = coverage.share(memory);
                hit.coverage = Some(share);
                hit.covered = share >= coverage.floor;
                let pinned = memory.kind == MemoryKind::Semantic && self.pinned.contains(&memory.id);
                if !pinned && !hit.covered && !hit.has_exact_hit() && hit.strengths.graph <= 0.0 {
                    hit.drop_out();
                    self.below_floor.push(BelowFloor { memory, title: hit.memory.semantic().map(|memory| memory.title.clone()).unwrap_or_default() });
                }
            }
            hits.retain(|hit| hit.score > 0.0);
        }
        Ok(coverage)
    }
}

// ── The channels ──────────────────────────────────────────────────────────

/// A row of a search in an index, with its rank as BM25 gives it: higher is better.
struct Ranked<T>(T, f64);

impl<T: FromRow> FromRow for Ranked<T> {
    fn from_row(row: &SqlRow<'_>) -> rusqlite::Result<Self> {
        Ok(Self(T::from_row(row)?, row.get::<_, Option<f64>>("bm25_score")?.unwrap_or(0.0)))
    }
}

struct Channels<'a> {
    db: &'a Db,
    config: &'a MemoryConfig,
    search: &'a Search<'a>,
    /// Most hits of a channel.
    per_channel: usize,
}

impl Channels<'_> {
    /// All candidates in the order that breaks ties: words, trigrams, graph, exact hits, tree.
    fn collect(&self, links: &[term_links::LinkedTerm]) -> Result<(IndexMap<MemoryRef, FusionHit>, Vec<ChannelCost>)> {
        let mut candidates = IndexMap::new();
        let (found, lexical) = ChannelCost::timed(Channel::Lexical, || self.lexical(links, &mut candidates), |found| *found.as_ref().unwrap_or(&0));
        found?;

        let (scope, as_of) = (&self.search.scope, &self.search.as_of);
        // A channel that fails is one opinion less, not a reason to answer without a memory.
        let (graph, graph_cost) = ChannelCost::timed(
            Channel::Graph,
            || {
                if graph::can_expand(self.search.query) {
                    or_nothing("graph", graph::memories(self.db, self.search.query, scope, as_of))
                } else {
                    Default::default()
                }
            },
            |found| found.visited,
        );
        let folder = self.folder()?;
        let exact = ripgrep::Search {
            question: Some(js::trim(self.search.question)).filter(|question| !question.is_empty()).unwrap_or(self.search.query),
            category: self.search.category,
            session_id: self.search.session(),
            scope,
            as_of,
            facts_only: self.search.facts_only,
            workspace: match (self.config.memory_scope, self.search.workspace, &folder) {
                (MemoryScope::Project, Some(workspace), Some(folder)) => Some(Workspace { folder, ..workspace }),
                _ => None,
            },
            limit: self.per_channel,
        };
        let (exact, mut exact_cost) = ChannelCost::timed(Channel::Ripgrep, || or_nothing("ripgrep", ripgrep::search(self.db, &exact)), |found| found.visited);
        exact_cost.timed_out = exact.timed_out;
        let beam =
            BeamSearch { facts_only: self.search.facts_only, limit: self.per_channel, ..BeamSearch::new(self.search.query, scope, self.search.session()) };
        let (leaves, tree_cost) = ChannelCost::timed(Channel::Tree, || or_nothing("tree", tree::search(self.db, &beam)), |found| found.visited);

        let graph: Vec<(MemoryRef, f64)> = graph.scores.into_iter().map(|(id, score)| (MemoryRef::semantic(id), score)).collect();
        self.merge(&mut candidates, &graph, |strengths| &mut strengths.graph)?;
        self.merge(&mut candidates, &exact.hits, |strengths| &mut strengths.ripgrep)?;
        self.merge(&mut candidates, &leaves.hits, |strengths| &mut strengths.tree)?;
        Ok((candidates, vec![lexical, graph_cost, exact_cost, tree_cost]))
    }

    /// The folder of the project: the one given, else that of the session.
    fn folder(&self) -> Result<Option<String>> {
        let given = self.search.workspace.map(|workspace| workspace.folder.to_owned());
        let folder = match (given.filter(|folder| !js::trim(folder).is_empty()), self.search.session()) {
            (Some(folder), _) => Some(folder),
            (None, Some(session)) => sessions::get(self.db, session)?.map(|session| session.workspace_directory),
            (None, None) => None,
        };
        Ok(folder.map(|folder| js::trim(&folder).to_owned()).filter(|folder| !folder.is_empty()))
    }

    /// Notes how strong the hits of a channel are, and reads those that no channel before it had.
    fn merge(&self, candidates: &mut IndexMap<MemoryRef, FusionHit>, found: &[(MemoryRef, f64)], strength: fn(&mut Strengths) -> &mut f64) -> Result<()> {
        let mut new: HashMap<MemoryRef, f64> = HashMap::new();
        for (memory, score) in found {
            match candidates.get_mut(memory) {
                Some(hit) => *strength(&mut hit.strengths) = *score,
                None => {
                    new.insert(*memory, *score);
                }
            }
        }
        let mut add = |memory: Memory| {
            let key = memory.key();
            let mut hit = FusionHit::new(memory);
            *strength(&mut hit.strengths) = new.get(&key).copied().unwrap_or(0.0);
            candidates.insert(key, hit);
        };
        self.load::<SemanticMemory>(MemoryKind::Semantic, new.keys())?.into_iter().map(Memory::Semantic).for_each(&mut add);
        if !self.search.facts_only {
            self.load::<EpisodicMemory>(MemoryKind::Episodic, new.keys())?.into_iter().map(Memory::Episodic).for_each(&mut add);
        }
        Ok(())
    }

    fn load<'b, T: FromRow>(&self, kind: MemoryKind, memories: impl Iterator<Item = &'b MemoryRef>) -> Result<Vec<T>> {
        let ids: Vec<i64> = memories.filter(|memory| memory.kind == kind).map(|memory| memory.id).collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut filter = Filter::new("m.id IN (SELECT value FROM json_each(?))");
        let scope = filters::in_scope(kind, "m", &Bitemporal { as_of: self.search.as_of.clone(), known_at: None });
        filter.and(scope.sql());
        let params = scope.params_after([Value::Text(list(ids))], []);
        self.db.rows(&format!("SELECT m.* FROM {} m WHERE {} ORDER BY m.id", kind.table(), filter.sql()), params)
    }

    /// The hits of the index, then the facts that are alike in their trigrams. Returns how many rows that were.
    fn lexical(&self, links: &[term_links::LinkedTerm], candidates: &mut IndexMap<MemoryRef, FusionHit>) -> Result<usize> {
        let query = self.search.query;
        let mut more: Vec<&str> = links.iter().map(|link| link.term.as_str()).collect();
        if self.config.enable_enhanced_semantic && !self.search.continuation {
            more.extend(synonyms::additions(query));
        }
        more.extend(self.search.or_terms.iter().map(|term| js::trim(term)).filter(|term| !term.is_empty()));
        // FIX-27: `RateLimiter` also looks for "rate" and "limiter".
        let parts: Vec<String> = ident::compounds(self.search.question).into_iter().flat_map(|(_, parts)| parts).filter(|part| js::len(part) > 2).collect();
        more.extend(parts.iter().map(String::as_str));

        let mut visited = 0;
        if let Some(matching) = self.matching(query, &more) {
            let facts: Vec<Ranked<SemanticMemory>> = self.indexed(MemoryKind::Semantic, &matching, self.per_channel)?;
            let turns: Vec<Ranked<EpisodicMemory>> =
                if self.search.facts_only { Vec::new() } else { self.indexed(MemoryKind::Episodic, &matching, self.per_channel)? };
            let facts = facts.into_iter().map(|Ranked(memory, score)| (Memory::Semantic(memory), score));
            let turns = turns.into_iter().map(|Ranked(memory, score)| (Memory::Episodic(memory), score));
            for (memory, score) in facts.chain(turns) {
                let mut hit = FusionHit::new(memory);
                hit.strengths.words = rank::normalize_bm25(score);
                candidates.insert(hit.key(), hit);
                visited += 1;
            }
        }

        let alike = if more.is_empty() || self.search.continuation { query.to_owned() } else { synonyms::expand(query) };
        for (memory, similarity) in self.alike(&alike)? {
            visited += 1;
            candidates.entry(MemoryRef::semantic(memory.id)).or_insert_with(|| FusionHit::new(Memory::Semantic(memory))).strengths.trigrams = similarity;
        }
        Ok(visited)
    }

    /// Up to three words have to match together, more need not (REL-01).
    fn matching(&self, text: &str, more: &[&str]) -> Option<String> {
        query::fts_query(text, self.config.fts5_use_and_for_content && content_words(text).len() <= AND_TERMS_MAX, more)
    }

    /// The best rows of an index in scope. The index is asked first and the rows filtered then (`CROSS JOIN`): the other
    /// way round SQLite walks a whole table and looks each row up in the index.
    fn indexed<T: FromRow>(&self, kind: MemoryKind, matching: &str, limit: usize) -> Result<Vec<Ranked<T>>> {
        let Some(filter) = self.search.filter(kind, "m") else { return Ok(Vec::new()) };
        let (index, rank) = match kind {
            MemoryKind::Semantic => (fts::SEMANTIC, "bm25(brain_semantic_fts, 5.0, 1.0, 3.0, 0.5)"),
            MemoryKind::Episodic => (fts::EPISODIC, "bm25(brain_episodic_fts)"),
        };
        let sql = format!(
            "WITH hits AS (SELECT rowid AS id, -{rank} AS bm25_score FROM {index} WHERE {index} MATCH ? ORDER BY bm25_score DESC LIMIT ?)
             SELECT m.*, hits.bm25_score AS bm25_score FROM hits CROSS JOIN {} m ON m.id = hits.id WHERE {} ORDER BY hits.bm25_score DESC LIMIT ?",
            kind.table(),
            filter.sql()
        );
        // Ten times the rows, for those that another project or an erasure takes away.
        let window = [Value::Text(matching.to_owned()), Value::Integer(limit as i64 * 10)];
        fts::search(self.db, || self.db.rows(&sql, filter.params_after(window.clone(), [limit as i64])))
    }

    /// The facts whose trigrams are most like those of `text`, among the best of the index.
    fn alike(&self, text: &str) -> Result<Vec<(SemanticMemory, f64)>> {
        let own = Trigrams::of(&text.to_lowercase());
        let limit = self.per_channel / 2;
        let Some(matching) = self.matching(text, &[]).filter(|_| !own.is_empty()) else { return Ok(Vec::new()) };
        let pool: Vec<Ranked<SemanticMemory>> = self.indexed(MemoryKind::Semantic, &matching, limit * 3)?;
        let similarity =
            |memory: &SemanticMemory| own.similarity(&Trigrams::of(&format!("{} {} {}", memory.title, memory.content, memory.keywords).to_lowercase()));
        let mut alike: Vec<(SemanticMemory, f64)> =
            pool.into_iter().map(|Ranked(memory, _)| (similarity(&memory), memory)).map(|(score, memory)| (memory, score)).collect();
        alike.retain(|(_, score)| *score > TRIGRAM_MIN);
        alike.sort_by(|a, b| b.1.total_cmp(&a.1));
        alike.truncate(limit);
        Ok(alike)
    }
}

fn or_nothing<T: Default>(channel: &str, found: Result<T>) -> T {
    found.unwrap_or_else(|error| {
        LOG.warn(format_args!("the {channel} channel failed: {error:#}"));
        T::default()
    })
}
