// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the fused search returns for a brain with a few memories.

use super::{facts, global_brain, hit, stored};
use crate::channel_cost::Channel;
use crate::channel_refit::PerChannel;
use crate::project;
use crate::retrieval::context::{self, BuildContext};
use crate::retrieval::coverage::{self, Coverage};
use crate::retrieval::fusion::{self, FusionHit, Search};
use crate::retrieval::ripgrep::{Needle, Workspace};
use crate::retrieval::tree::{self, BeamSearch};
use crate::retrieval::{class, graph, rank};
use crate::store::outcomes::{self, Origin};
use crate::store::topics::{self, NewTopic};
use crate::store::{Db, erasure, semantic};
use crate::summary_tree;
use crate::testing::{TestBrain, assert_close, new_fact, session, session_in, turn};
use crate::time::to_sqlite;
use crate::types::{AddEdgeInput, AddEntityInput, MemoryRef, SemanticCategory, SemanticMemory, StoreInput, UpdateSemanticInput};
use crate::value::prior_factor;
use knox_util::clock;

const JWT: [&str; 3] = ["Use JWT refresh with OAuth", "oauth-jwt-refresh-token-alpha is the auth approach.", "auth, jwt, oauth, refresh"];
const README_QUESTION: &str = "readme-badges-shields-zeta unique docs header";

fn weights(db: &Db, query: &str) -> PerChannel<f64> {
    let config = db.config();
    class::scale(PerChannel { lexical: config.w_lexical, ripgrep: config.w_ripgrep, graph: config.w_graph, tree: config.w_tree }, class::classify(query))
}

/// The score is made of the ranks and the priors, and of nothing else.
fn assert_scored(db: &Db, query: &str, hit: &FusionHit) {
    let config = db.config();
    assert_close(hit.rel, rank::relevance(&hit.ranks, &weights(db, query), config.rrf_k0), 1e-12);
    assert_close(hit.prior_factor, prior_factor(hit.utility, hit.retrievability, config.eta_utility, config.eta_retrievability), 1e-12);
    assert_close(hit.score, hit.rel * hit.prior_factor, 1e-12);
    assert!((1.0..=1.95).contains(&hit.prior_factor) && hit.score > hit.rel);
}

/// REL-02, REL-03, MEM-20 to MEM-24: importance is no reason, in no channel.
#[test]
fn an_important_memory_about_something_else_is_not_found() {
    let test = global_brain();
    let db = test.db();
    stored(&db, JWT[0], JWT[1], JWT[2], 0.99);
    for i in 0..8 {
        stored(&db, &format!("JWT {i} leafidx{i}"), &format!("oauth-jwt-refresh-token-omega leaf {i} leafidx{i}"), &format!("auth, jwt, oauth, leaf{i}"), 0.99);
    }
    summary_tree::ingest_session(&db, "s").unwrap();
    for min_score in [None, Some(0.35)] {
        for session_id in [None, Some("s")] {
            let search = Search { facts_only: true, min_score, session_id, limit: Some(20), ..Search::new(README_QUESTION) };
            assert_eq!(fusion::search(&db, &search, None).unwrap().hits, []);
        }
    }
}

/// REL-02: BM25 is not stretched to the best of the set.
#[test]
fn the_strength_of_a_hit_does_not_depend_on_the_others() {
    let test = global_brain();
    let db = test.db();
    let id = stored(&db, "Target rel02targetneedle", "This document is about rel02targetneedle specifically.", "rel02targetneedle", 0.5);
    let strength = || hit(&facts(&db, "rel02targetneedle"), id).unwrap().strengths.words;
    let alone = strength();
    assert!(alone > 0.0);
    for i in 0..12 {
        stored(
            &db,
            &format!("Filler {i} rel02targetneedle"),
            &format!("Filler document {i} also mentions rel02targetneedle in passing."),
            "rel02targetneedle",
            0.5,
        );
    }
    assert_close(strength(), alone, 0.005);
}

/// MEM-20.
#[test]
fn the_words_decide_the_rank_and_not_the_importance() {
    let test = global_brain();
    let db = test.db();
    let strong = stored(&db, "Alpha beta quartzleaf", "This document is about alpha beta quartzleaf specifically.", "quartzleaf, alpha, beta", 0.2);
    let weak = stored(&db, "Also quartzleaf", "Passing mention of alpha beta quartzleaf only.", "quartzleaf", 0.99);
    let hits = facts(&db, "alpha beta quartzleaf");
    let (strong, weak) = (hit(&hits, strong).unwrap(), hit(&hits, weak).unwrap());
    assert_eq!(strong.ranks.lexical, Some(1.0));
    assert!(weak.ranks.lexical > Some(1.0) && strong.rel > weak.rel);
    assert_eq!(strong.channel, Some(Channel::Lexical));
    for hit in [strong, weak] {
        assert_scored(&db, "alpha beta quartzleaf", hit);
    }
}

/// MEM-21: the priors change the order of what is relevant.
#[test]
fn utility_and_age_change_the_order_of_equals() {
    let test = global_brain();
    let db = test.db();
    let of = |name: &str| stored(&db, &format!("{name} quartzprior"), &format!("{name} document about quartzprior for the ranking."), "quartzprior", 0.8);
    let (useful, useless, old) = (of("Useful"), of("Useless"), of("Old"));
    db.run("UPDATE brain_semantic SET helpful_count = 20 WHERE id = ?", [useful]).unwrap();
    db.run("UPDATE brain_semantic SET unhelpful_count = 20 WHERE id = ?", [useless]).unwrap();
    db.run("UPDATE brain_semantic SET last_accessed_at = ? WHERE id = ?", (to_sqlite(clock::now_ms() - 43 * 86_400_000), old)).unwrap();
    let hits = facts(&db, "quartzprior");
    let [useful, useless, old] = [useful, useless, old].map(|id| hit(&hits, id).unwrap());
    assert!(useful.utility > useless.utility && useful.score > useless.score);
    assert!(useful.retrievability > old.retrievability && old.prior_factor > 1.0);
    for hit in &hits {
        assert_scored(&db, "quartzprior", hit);
    }
}

/// MEM-21, REL-05, REL-13: the topic and the task of the conversation come first, by a factor.
#[test]
fn the_topic_and_the_task_of_the_conversation_come_first() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let topic = |topic| topics::add_topic(&db, &NewTopic { session_id: "s", topic, keywords: "", start: 0, end: 1, confidence: 0.9 }).unwrap();
    let (before, now) = (topic("before"), topic("now"));
    let of = |topic: i64, task: Option<&str>| {
        let name = format!("{topic} {}", task.unwrap_or("none"));
        let new = StoreInput {
            session_id: Some("s".into()),
            topic_id: Some(topic),
            task_id: task.map(str::to_owned),
            ..new_fact(&format!("Quartz {name}"), &format!("quartztask of {name}"))
        };
        semantic::insert(&db, &new).unwrap()
    };
    let (other_topic, same_topic, same_task) = (of(before, None), of(now, None), of(before, Some("task-b")));
    let scope = project::scope_of(&db, Some("s"), None).unwrap();
    let search = Search { facts_only: true, session_id: Some("s"), scope: scope.clone(), task_id: Some("task-b"), ..Search::new("quartztask") };
    let hits = fusion::search(&db, &search, None).unwrap().hits;
    assert_eq!(hits.iter().map(|hit| hit.key().id).collect::<Vec<_>>(), [same_task, same_topic, other_topic]);
    assert_eq!([same_task, same_topic, other_topic].map(|id| hit(&hits, id).unwrap().priming), [1.2, 1.12, 1.0]);
    for hit in &hits {
        assert_close(hit.score, hit.rel * hit.prior_factor * hit.priming, 1e-12);
    }
    // Nothing is found because of its topic.
    assert!(fusion::search(&db, &Search { query: "unrelated", ..search }, None).unwrap().hits.is_empty());
}

/// MEM-22.
#[test]
fn the_best_are_taken_and_then_cut_by_their_score() {
    let test = global_brain();
    let db = test.db();
    let config = db.config();
    assert_eq!((config.retrieval_top_k, config.fusion_candidate_cutoff, config.retrieval_threshold), (50.0, 50.0, 0.35));
    let id = stored(&db, "Alpha quartztheta", "This document is about quartztheta specifically.", "quartztheta", 0.8);
    let miss = stored(&db, JWT[0], JWT[1], JWT[2], 0.99);
    let hits = facts(&db, "alpha quartztheta");
    let found = hit(&hits, id).unwrap();
    assert_eq!(found.ranks.lexical, Some(1.0));
    let channels = Channel::ALL.iter().copied().filter(|channel| hits.iter().any(|hit| hit.ranks.get(*channel).is_some()));
    assert!(found.score >= 0.35 * rank::ceiling(&weights(&db, "alpha quartztheta"), config.rrf_k0, channels));
    assert!(hit(&hits, miss).is_none());

    db.save_config("fusion_candidate_cutoff", "3").unwrap();
    for i in 0..8 {
        stored(&db, &format!("quartzcap leaf {i}"), &format!("Document {i} about quartzcap for the cap."), &format!("quartzcap, leaf{i}"), 0.5);
    }
    let hits = facts(&db, "quartzcap");
    assert!(!hits.is_empty() && hits.iter().filter(|hit| !hit.reserved).count() <= 3 && hits.iter().all(|hit| hit.score > 0.0));
}

/// MEM-25.
#[test]
fn a_near_thing_in_the_graph_ranks_above_a_far_one() {
    let test = global_brain();
    let db = test.db();
    let entity =
        |name: &str| crate::graph::add(&db, &AddEntityInput { name: name.into(), entity_type: "technology".into(), ..AddEntityInput::default() }).unwrap();
    let [start, near, far] = ["PprSeedAuth", "PprMidReact", "PprLeafVue"].map(entity);
    for (source_entity_id, target_entity_id) in [(start, near), (near, far)] {
        let edge = AddEdgeInput { source_entity_id, target_entity_id, relationship: "related_to".into(), weight: Some(1.0), ..AddEdgeInput::default() };
        crate::graph::connect(&db, &edge).unwrap().unwrap();
    }
    let near = stored(&db, "PprMidReact wiring", "Use PprMidReact next to PprSeedAuth in the graph channel fixture.", "PprMidReact, PprSeedAuth", 0.5);
    let far = stored(&db, "PprLeafVue note", "PprLeafVue sits two hops from PprSeedAuth.", "PprLeafVue, PprSeedAuth", 0.5);
    let search = Search { facts_only: true, session_id: Some("s"), ..Search::new("PprSeedAuth") };
    let scores = graph::memories(&db, search.query, &search.scope, &search.as_of).unwrap().scores;
    assert!(scores[&far] > 0.0 && scores[&near] > scores[&far]);
    let hits = fusion::search(&db, &search, None).unwrap().hits;
    let (near, far) = (hit(&hits, near).unwrap(), hit(&hits, far).unwrap());
    assert!(near.ranks.graph >= Some(1.0) && far.ranks.graph >= Some(1.0));
    assert_scored(&db, "PprSeedAuth", near);
    assert_scored(&db, "PprSeedAuth", far);
}

/// MEM-24: no beam search in a small tree; in a larger one the tree gives a rank.
#[test]
fn the_tree_counts_once_it_has_as_many_leaves_as_branches() {
    let test = global_brain();
    let db = test.db();
    let search = Search { facts_only: true, session_id: Some("s"), ..Search::new("knoxTreeToken") };
    let beam = BeamSearch::new(search.query, &search.scope, search.session_id);
    let mut ids = Vec::new();
    for (count, ready) in [(3, false), (8, true)] {
        for i in ids.len()..count {
            ids.push(stored(&db, &format!("knoxTreeToken {i}"), &format!("Stored text {i} mentions knoxTreeToken, unique-{i}."), &format!("leaf{i}"), 0.5));
        }
        summary_tree::ingest_session(&db, "s").unwrap();
        let found = tree::search(&db, &beam).unwrap();
        assert_eq!((found.ready, found.leaves, found.hits.is_empty()), (ready, count, !ready));
        assert_eq!(found.miss.and_then(|miss| miss.rate()), None, "no answer was given to measure by");
        let hits = fusion::search(&db, &search, None).unwrap().hits;
        assert_eq!(hits.iter().any(|hit| hit.ranks.tree.is_some() || hit.strengths.tree > 0.0), ready);
        assert!(hits.iter().any(|hit| ids.contains(&hit.key().id)));
        for hit in &hits {
            assert_scored(&db, search.query, hit);
        }
    }
}

/// MEM-24, MEM-42.
#[test]
fn a_beam_follows_the_words_and_misses_what_is_elsewhere() {
    let test = global_brain();
    let db = test.db();
    let omega = stored(&db, "Beam 0", "branch 0 is about knoxTreeUniqueOmega", "leaf0", 0.5);
    for i in 1..8 {
        stored(&db, &format!("Beam {i}"), &format!("branch {i} is about knoxTreeFillerAlpha"), &format!("leaf{i}"), 0.5);
    }
    summary_tree::ingest_session(&db, "s").unwrap();
    let scope = project::ProjectScope::default();
    let found = tree::search(&db, &BeamSearch { facts_only: true, ..BeamSearch::new("knoxTreeUniqueOmega", &scope, Some("s")) }).unwrap();
    assert_eq!(found.hits[0].0, MemoryRef::semantic(omega));
    assert!(found.hits[0].1 > 0.0);

    // Two branches of two leaves: a beam of one follows the branch with the word and drops the one with the answer.
    let narrow = global_brain();
    let db = narrow.db();
    db.save_config("tree_branching_b", "2").unwrap();
    db.save_config("tree_beam_B", "1").unwrap();
    let quiet = stored(&db, "Miss 0", "quiet leaf 0 knoxTreeGoldOmega unique-0", "leaf0", 0.5);
    stored(&db, "Miss 1", "quiet leaf 1 knoxTreeQuietFill unique-1", "leaf1", 0.5);
    for i in 2..4 {
        stored(&db, &format!("Miss {i}"), &format!("alpha alpha alpha branch {i} knoxTreeAlphaFill unique-{i}"), &format!("leaf{i}"), 0.5);
    }
    summary_tree::ingest_session(&db, "s").unwrap();
    let relevant = [MemoryRef::semantic(quiet)];
    let search = BeamSearch { facts_only: true, relevant: &relevant, ..BeamSearch::new("knoxTreeAlphaFill", &scope, Some("s")) };
    let miss = tree::search(&db, &search).unwrap().miss.unwrap();
    assert!(miss.opportunities > 0 && miss.misses > 0 && miss.rate() > Some(0.0));
    db.save_config("tree_branching_b", "8").unwrap();
    let small = tree::search(&db, &search).unwrap();
    assert!(!small.ready && small.miss.is_none_or(|miss| miss.rate().is_none()));
}

/// NEW-07.
#[test]
fn a_memory_with_every_word_of_the_question_is_marked() {
    let test = global_brain();
    let db = test.db();
    stored(&db, "East rack pairing", "The quokka and the marmot share the east rack.", "", 0.5);
    let whole = stored(&db, "Service runbook", "The quokka ledger uses a marmot throttle before the wombat exporter runs.", "", 0.5);
    let marked = |query: &str| facts(&db, query).iter().map(|hit| (hit.key().id, hit.full_coverage)).collect::<Vec<_>>();
    let hits = marked("quokka marmot wombat");
    assert!(hits.contains(&(whole, true)) && hits.iter().all(|(id, full)| *full == (*id == whole)));
    assert_eq!(marked("wombat"), [(whole, false)], "one word is no whole question");
}

/// MEM-23.
#[test]
fn an_identifier_is_an_exact_hit() {
    let test = global_brain();
    let db = test.db();
    let id = stored(&db, "Leaf knoxRgCorpusTokenAlpha", "Stored text mentions knoxRgCorpusTokenAlpha exactly once.", "knoxRgCorpusTokenAlpha", 0.4);
    let hits = facts(&db, "knoxRgCorpusTokenAlpha");
    let found = hit(&hits, id).unwrap();
    assert!(found.ranks.ripgrep == Some(1.0) && found.strengths.ripgrep > 0.0 && found.has_exact_hit());
    assert_scored(&db, "knoxRgCorpusTokenAlpha", found);
}

/// MEM-23: the text is in a file, and a memory is about that file. What `rg` is not allowed to read it does not return, so
/// that leads to nothing.
#[test]
fn a_hit_in_a_file_leads_to_the_memory_about_it() {
    let test = TestBrain::new();
    let db = test.db();
    session_in(&db, "s", "files");
    let entity = AddEntityInput { name: "src/auth.ts".into(), entity_type: "file".into(), confidence: Some(0.9), ..AddEntityInput::default() };
    crate::graph::add(&db, &entity).unwrap();
    let id = stored(&db, "JWT lives in src/auth.ts", "We changed src/auth.ts last week for session tokens.", "src/auth.ts, jwt", 0.5);
    let rg = |folder: &str, needle: &Needle| {
        assert_eq!(folder, "/w/files");
        if needle.pattern.eq_ignore_ascii_case("knoxRgFileTokenAlpha") {
            "src/auth.ts\n1: export function knoxRgFileTokenAlpha() {}"
        } else {
            "No matches found"
        }
        .to_owned()
    };
    let scope = project::scope_of(&db, Some("s"), None).unwrap();
    let find = |query: &str| {
        let search = Search {
            facts_only: true,
            session_id: Some("s"),
            scope: scope.clone(),
            workspace: Some(Workspace { folder: "", search: &rg }),
            ..Search::new(query)
        };
        fusion::search(&db, &search, None).unwrap().hits
    };
    let hits = find("knoxRgFileTokenAlpha");
    let found = hit(&hits, id).unwrap();
    assert!(found.ranks.ripgrep >= Some(1.0) && found.channel == Some(Channel::Ripgrep));
    assert!(find("knoxRgIgnoredTokenOmega").is_empty());
}

/// NEW-12, FIX-24: words that were written for a memory lead to it at half the weight, until it is edited or forgotten.
#[test]
fn a_memory_is_found_by_the_words_written_for_it() {
    const QUESTION: &str = "calculate the invoice total with tax and discount";
    let test = global_brain();
    let db = test.db();
    let text = "All amounts are stored and passed as integer cents. Convert to decimal only at the UI edge.";
    let id = stored(&db, "Money is integer cents, never floats", text, "money, cents", 0.5);
    let is_found = || hit(&facts(&db, QUESTION), id).is_some();
    assert!(!is_found());
    let write = |terms: &str| db.run("UPDATE brain_semantic SET expansion_terms = ? WHERE id = ?", (terms, id)).unwrap();
    write("calculate invoice total tax discount rounding price representation");
    assert!(is_found());
    // They lead to the memory and are no part of it.
    let shown = context::build(&db, &BuildContext { session_id: Some("s"), ..BuildContext::new(QUESTION) }, None).unwrap().context;
    assert!(shown.contains("integer cents") && !shown.contains("representation"), "{shown}");

    let memory = MemoryRef::semantic(id);
    let share = |question: &str| coverage::measure(&db, question, &[memory], &[]).as_ref().map(|coverage: &Coverage| coverage.share(memory)).unwrap();
    assert_close(share("integer cents"), 1.0, 1e-5);
    assert_close(share("invoice tax"), 0.5, 1e-5);

    let (title, content) = ("Money is integer cents, never floats".into(), "Amounts are int64 cents everywhere.".into());
    let edit = UpdateSemanticInput { id, category: SemanticCategory::Fact, title, content, keywords: None };
    semantic::update(&db, &edit).unwrap();
    assert!(!is_found());
    write("invoice total tax");
    assert!(is_found());
    erasure::erase(&db, memory.kind, &[id], &erasure::Erase::new("test", "forget")).unwrap();
    assert!(!is_found());
}

/// MC-50: the gate counts how a memory did before.
#[test]
fn a_proven_memory_needs_less_and_an_undone_one_does_not() {
    let recipe = format!("Verified recipe: create Button\nrecipe_id: {}", "a".repeat(64));
    let of = |verified, reverted| fusion::is_verified(&recipe, Some(&outcomes::Outcomes { verified, reverted }));
    assert!(fusion::is_verified(&recipe, None) && of(1, 0) && !of(1, 1));
    assert!(!fusion::is_verified("no recipe", None));

    let test = global_brain();
    let db = test.db();
    let id = stored(&db, "Queue backend", "Jobs run on the shared broker.", "queue", 0.5);
    outcomes::record(&db, &[id], true, Origin::default()).unwrap();
    assert_eq!(outcomes::of(&db, &[id]).unwrap()[&id], outcomes::Outcomes { verified: 1, reverted: 0 });
}

/// MEM-16.
#[test]
fn searching_does_not_strengthen_a_memory() {
    let test = global_brain();
    let db = test.db();
    let id = stored(
        &db,
        "Login quartzinject oauth jwt refresh",
        "The quartzinject service stores login facts for the session module.",
        "quartzinject, oauth, jwt",
        0.99,
    );
    turn(&db, "s", "user", "What does the quartzinject service store?");
    db.run("UPDATE brain_semantic SET last_accessed_at = '2020-01-15 12:00:00' WHERE id = ?", [id]).unwrap();
    let before = semantic::get(&db, id).unwrap();
    for _ in 0..20 {
        assert!(!fusion::search(&db, &Search { limit: Some(10), ..Search::new("quartzinject") }, None).unwrap().hits.is_empty());
    }
    assert_eq!(semantic::get(&db, id).unwrap(), before);

    // Whoever shows the hits counts them, and only that.
    fusion::count_inject(&db, &facts(&db, "quartzinject")).unwrap();
    let after = semantic::get(&db, id).unwrap().unwrap();
    assert_eq!(after.inject_count, 1);
    assert_eq!(SemanticMemory { inject_count: 0, ..after }, before.unwrap());
}

/// MEM-16: a memory is not found because it was found often.
#[test]
fn a_plain_search_ranks_by_the_words() {
    let test = global_brain();
    let db = test.db();
    let noise = stored(&db, "unrelated noise", "zzzz filler document with no shared tokens", "noise", 1.0);
    let strong = stored(&db, "oauth jwt refresh", "oauth jwt refresh login service", "oauth, jwt", 0.2);
    db.run("UPDATE brain_semantic SET retrieval_count = 80 WHERE id = ?", [noise]).unwrap();
    assert_eq!(semantic::search(&db, "oauth jwt refresh", None, 10).unwrap()[0].id, strong);
}
