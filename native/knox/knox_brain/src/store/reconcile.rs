// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a new fact is to the ones that are known (MEM-49, MEM-51, MEM-52). It is decided and written in one transaction, so
//! two writers cannot both add the same fact.

use super::row::Blob;
use super::supersession::{self, Claim, contradicts};
use super::{Db, Filter, audit, derivation, filters, scope_tags, semantic};
use crate::anchors;
use crate::project::is_user_global;
use crate::provenance::{MemorySrc, can_supersede};
use crate::slots::{self, Slot};
use crate::text::words::{jaccard, word_set};
use crate::text::{minhash, sanitize};
use crate::types::{MemoryKind, SemanticCategory, StoreInput, text_enum};
use anyhow::Result;
use knox_util::{crypto, js};
use serde_json::json;
use std::collections::HashSet;

/// How alike titles and keywords have to be for the same fact.
pub const SIMILAR: f64 = 0.7;
/// The same for the words of the text, as MinHash estimates it (MEM-58).
pub const SIMILAR_TEXT: f64 = 0.8;

/// The key of a fact in its project. Case and spacing never make a new fact.
pub fn content_hash(category: SemanticCategory, content: &str) -> String {
    let lower = content.to_lowercase();
    let words: Vec<&str> = lower.split(js::is_space).filter(|word| !word.is_empty()).collect();
    let mut hash = crypto::sha256_hex(format!("{category}\n{}", words.join(" ")).as_bytes());
    hash.truncate(32);
    hash
}

/// The project of a write is that of its session; empty when it is not known.
pub fn scope_key(db: &Db, session_id: Option<&str>) -> Result<String> {
    Ok(db.value("SELECT project_id FROM brain_sessions WHERE id = ?", [session_id])?.unwrap_or_default())
}

text_enum! {
    Action {
        /// Nothing like it is known.
        Add = "ADD",
        /// It says more than the fact it is like, whose text it replaces.
        Update = "UPDATE",
        /// It replaces a fact, which is closed and stays queryable.
        Supersede = "SUPERSEDE",
        /// It adds nothing to the fact it is like.
        Merge = "MERGE",
        /// Word for word a known fact.
        Noop = "NOOP",
    } else Add
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    pub action: Action,
    /// The facts it is about; more than one when a single-valued slot gets a new value.
    pub targets: Vec<i64>,
    pub reason: String,
    /// The order of trust (MEM-48) kept it from changing the target.
    pub trust_blocked: bool,
}

impl Verdict {
    fn new(action: Action, target: i64, reason: impl Into<String>) -> Self {
        Self { action, targets: vec![target], reason: reason.into(), trust_blocked: false }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    pub id: i64,
    pub verdict: Verdict,
}

impl Stored {
    /// Whether no row was added.
    pub fn is_duplicate(&self) -> bool {
        matches!(self.verdict.action, Action::Update | Action::Merge | Action::Noop)
    }
}

/// A fact as it would be stored.
pub(super) struct Draft<'a> {
    pub new: &'a StoreInput,
    pub title: String,
    pub content: String,
    pub src: MemorySrc,
    pub scope: String,
    pub hash: String,
    /// The key of its slot, and whether the slot has one value at a time.
    pub slot: Option<(String, bool)>,
}

impl<'a> Draft<'a> {
    pub fn new(db: &Db, new: &'a StoreInput, src: MemorySrc) -> Result<Self> {
        let title = sanitize::enforce(&new.title, "semantic.title")?;
        let content = sanitize::enforce(&new.content, "semantic.content")?;
        // The slot that the writer named, else a well-known one.
        let key = |slot: Slot| Some((slot.key()?, slot.single));
        let slot = new.slot.clone().and_then(|slot| key(slot.into())).or_else(|| key(slots::detect(new.category, &title, &content)?));
        let hash = content_hash(new.category, &content);
        Ok(Self { new, title, content, src, scope: scope_key(db, new.session_id.as_deref())?, hash, slot })
    }

    /// The valid fact of the project with the same text.
    pub fn same(&self, db: &Db) -> Result<Option<i64>> {
        same_text(db, &self.scope, &self.hash)
    }

    fn keywords(&self) -> &str {
        self.new.keywords.as_deref().unwrap_or_default()
    }
}

fn same_text(db: &Db, scope: &str, hash: &str) -> Result<Option<i64>> {
    db.value("SELECT id FROM brain_semantic WHERE scope_key = ? AND content_hash = ? AND tombstoned_at IS NULL AND valid_to IS NULL LIMIT 1", (scope, hash))
}

/// Stores a fact unless it is known: decides, writes, and notes what it was derived from, its scopes and which code it
/// names.
pub fn store(db: &Db, new: &StoreInput) -> Result<Stored> {
    db.atomic(|| {
        // NEW-02: passing a text through the model does not raise its trust. A note from a reply that read an `external`
        // memory is `external`.
        let sources: Vec<_> = new.derived_from.iter().chain(&new.trust_sources).copied().collect();
        let src = derivation::lowest_trust(db, new.src.unwrap_or_default(), &sources)?;
        let draft = Draft::new(db, new, src)?;
        let verdict = decide(db, &draft)?;
        let id = match (verdict.action, verdict.targets.first()) {
            (Action::Noop, Some(id)) => {
                semantic::raise_src(db, *id, src)?;
                *id
            }
            (Action::Update, Some(id)) => {
                extend(db, *id, &draft.content)?;
                *id
            }
            (Action::Merge, Some(id)) => *id,
            (Action::Supersede, _) => {
                let id = semantic::insert_draft(db, &draft)?;
                if let Some(memory) = semantic::get(db, id)? {
                    let claim = Claim {
                        id,
                        category: memory.category,
                        title: memory.title,
                        content: memory.content,
                        created_at: Some(memory.created_at),
                        src: memory.src,
                        scope_key: Some(draft.scope.clone()),
                    };
                    supersession::replace_contradicted(db, &claim)?;
                }
                for old in &verdict.targets {
                    supersession::mark(db, *old, id, &verdict.reason)?;
                }
                id
            }
            _ => semantic::insert_draft(db, &draft)?,
        };
        let stored = Stored { id, verdict };
        // NEW-02: a new row gets its sources. An old one gets more only if it is derived itself: said again elsewhere, it is
        // then supported twice. A fact that the user stored by hand does not become forgettable by being repeated.
        if !new.derived_from.is_empty() && (!stored.is_duplicate() || derivation::is_derived(db, id)?) {
            derivation::add(db, id, &new.derived_from)?;
        }
        // ORG-080: a fact that was known gets the scopes as well.
        scope_tags::add(db, MemoryKind::Semantic, id, &new.scopes)?;
        // NEW-01: the versions of the code that the fact names. Said again, it was seen again, which clears a stale mark.
        anchors::anchor(db, id, &format!("{}\n{}", new.title, new.content), new.session_id.as_deref())?;
        let verdict = &stored.verdict;
        if verdict.action != Action::Add || verdict.trust_blocked {
            let details = json!({
                "action": verdict.action,
                "reason": verdict.reason,
                "src": src,
                "target": verdict.targets.first(),
                "trust_blocked": verdict.trust_blocked,
            });
            audit::record(db, "reconcile", "semantic", id, &details);
        }
        Ok(stored)
    })
}

/// φ₄ (MEM-49): what `new` is to the valid facts of its project.
pub fn reconcile(db: &Db, new: &StoreInput) -> Result<Verdict> {
    decide(db, &Draft::new(db, new, new.src.unwrap_or_default())?)
}

fn decide(db: &Db, draft: &Draft<'_>) -> Result<Verdict> {
    if let Some(id) = draft.same(db)? {
        return Ok(Verdict::new(Action::Noop, id, "same content hash"));
    }
    let blocked = |id: i64, reason: String| Verdict { trust_blocked: true, ..Verdict::new(Action::Add, id, reason) };
    let src = draft.src;

    // NEW-03: a new value of a single-valued slot replaces the current one, however little text the two share.
    if let Some((key, true)) = &draft.slot {
        let current: Vec<(i64, Option<MemorySrc>)> = db.rows(
            &format!(
                "SELECT id, src FROM brain_semantic WHERE slot_key = ? AND slot_single = 1 AND {} AND {} AND {}
                    AND (COALESCE(scope_key, '') = ? OR category IN ('preference', 'workflow'))",
                filters::live(""),
                filters::valid_now(""),
                filters::not_superseded("")
            ),
            (key, &draft.scope),
        )?;
        if let Some((first, first_src)) = current.first() {
            let targets: Vec<i64> = current.iter().filter(|(_, old)| can_supersede(Some(src), *old)).map(|(id, _)| *id).collect();
            return Ok(if targets.is_empty() {
                blocked(*first, format!("{src} write cannot change a {} value of {key}", first_src.unwrap_or(MemorySrc::User)))
            } else {
                Verdict { targets, reason: format!("new value of {key}"), action: Action::Supersede, trust_blocked: false }
            });
        }
    }

    let Some(old) = near_duplicate(db, draft)?.map(|id| semantic::get(db, id)).transpose()?.flatten() else {
        return Ok(Verdict { reason: "no near-duplicate".into(), ..Verdict::default() });
    };
    if !can_supersede(Some(src), old.src) {
        return Ok(blocked(old.id, format!("{src} write cannot change a {} fact", old.src.unwrap_or(MemorySrc::User))));
    }
    let claim = |id, category, title: &str, content: &str| Claim { id, category, title: title.into(), content: content.into(), ..Claim::default() };
    if contradicts(&claim(-1, draft.new.category, &draft.title, &draft.content), &claim(old.id, old.category, &old.title, &old.content)) {
        return Ok(Verdict::new(Action::Supersede, old.id, "contradicts near-duplicate"));
    }
    // FIX-12: trust decides what a near-duplicate may do. A less trusted write never changes the text of a more trusted
    // fact, which would keep its `user` with the words of the assistant in it.
    let (trust, old_src) = (db.config().trust(), old.src.unwrap_or_default());
    Ok(if trust.more_trusted(old_src, src) {
        Verdict::new(Action::Merge, old.id, format!("near-duplicate of a {old_src} fact"))
    } else if trust.more_trusted(src, old_src) {
        Verdict::new(Action::Supersede, old.id, format!("{src} statement replaces a {old_src} near-duplicate"))
    } else if js::len(&draft.content) > js::len(&old.content) {
        Verdict::new(Action::Update, old.id, "extends near-duplicate")
    } else {
        Verdict::new(Action::Merge, old.id, "near-duplicate adds nothing")
    })
}

/// Valid facts of the category, of one project only (FIX-13): preferences and workflows follow the user across projects.
fn comparable(category: Option<SemanticCategory>, scope: Option<&str>) -> Filter {
    let mut filter = Filter::new("tombstoned_at IS NULL");
    filter.and(filters::not_expired("")).and(filters::valid_now("")).and(filters::not_superseded(""));
    if let Some(category) = category {
        filter.and_with("category = ?", category.as_str().to_owned());
    }
    if let Some(scope) = scope.filter(|_| !category.is_some_and(is_user_global)) {
        filter.and_with("COALESCE(scope_key, '') = ?", scope.to_owned());
    }
    filter
}

/// The fact that is most alike by title and keywords, else the newest one alike by its text.
fn near_duplicate(db: &Db, draft: &Draft<'_>) -> Result<Option<i64>> {
    let category = draft.new.category;
    let alike = duplicates(db, &draft.title, draft.keywords(), Some(category), Some(&draft.scope))?;
    if let Some(best) = alike.first().filter(|best| best.similarity >= SIMILAR) {
        return Ok(Some(best.id));
    }
    // Titles from a model differ from those of the rules. Only a text whose words hold all of the other's is the same fact,
    // so "Alpha batch manage" and "Beta batch manage" stay apart.
    let words = word_set(&draft.content);
    if words.len() < 2 {
        return Ok(None);
    }
    let signature = minhash::signature(&format!("{} {} {}", draft.title, draft.keywords(), draft.content), minhash::Params::from(&*db.config()));
    let filter = comparable(Some(category), Some(&draft.scope));
    let rows: Vec<(i64, String, Blob)> =
        db.rows(&format!("SELECT id, content, minhash FROM brain_semantic WHERE {} ORDER BY created_at DESC LIMIT 40", filter.sql()), filter.params([]))?;
    let alike = rows.into_iter().find(|(_, content, Blob(stored))| {
        let stored = stored.as_deref().and_then(minhash::decode);
        if stored.is_some_and(|stored| minhash::similarity(&signature, &stored) >= SIMILAR_TEXT) {
            return true;
        }
        let other = word_set(content);
        other.len() >= 2 && (words.is_subset(&other) || other.is_subset(&words))
    });
    Ok(alike.map(|(id, ..)| id))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Duplicate {
    pub id: i64,
    pub title: String,
    /// 0.6 of the title, 0.4 of the keywords.
    pub similarity: f64,
}

/// Facts that share at least half of their title and keywords, the most alike first (`findDuplicates`).
pub fn duplicates(db: &Db, title: &str, keywords: &str, category: Option<SemanticCategory>, scope: Option<&str>) -> Result<Vec<Duplicate>> {
    fn split(text: &str, separator: impl Fn(char) -> bool) -> Vec<String> {
        text.to_lowercase().split(separator).filter(|word| js::len(word) > 2).map(str::to_owned).collect()
    }
    let title_words = |title: &str| -> HashSet<String> { split(title, js::is_space).into_iter().collect() };
    let keyword_list = |keywords: &str| split(keywords, |c| c == ',' || js::is_space(c));
    let (title, keywords) = (title_words(title), keyword_list(keywords));

    let mut filter = comparable(category, scope);
    let mut first: Vec<&String> = Vec::new();
    for keyword in &keywords {
        if first.len() < 5 && !first.contains(&keyword) {
            first.push(keyword);
        }
    }
    filter.and_any(r"LOWER(keywords) LIKE ? ESCAPE '\'", first.into_iter().map(|keyword| super::like(keyword)));
    let keywords: HashSet<String> = keywords.into_iter().collect();
    let rows: Vec<(i64, String, String)> =
        db.rows(&format!("SELECT id, title, COALESCE(keywords, '') FROM brain_semantic WHERE {} LIMIT 50", filter.sql()), filter.params([]))?;
    let mut found: Vec<Duplicate> = rows
        .into_iter()
        .map(|(id, other_title, other_keywords)| {
            let alike = jaccard(&title, &title_words(&other_title)) * 0.6;
            let similarity = alike + jaccard(&keywords, &keyword_list(&other_keywords).into_iter().collect()) * 0.4;
            Duplicate { id, title: other_title, similarity }
        })
        .filter(|duplicate| duplicate.similarity >= 0.5)
        .collect();
    found.sort_by(|a, b| b.similarity.total_cmp(&a.similarity));
    Ok(found)
}

/// Replaces the text of a fact by a longer one that says the same (`boostDuplicate`, FIX-12). Its strength stays: only
/// attribution changes that.
pub fn extend(db: &Db, id: i64, content: &str) -> Result<()> {
    let Some(old) = semantic::get(db, id)? else { return Ok(()) };
    let content = sanitize::enforce(content, "semantic.content")?;
    if js::len(&content) <= js::len(&old.content) {
        return Ok(());
    }
    let scope: String = db.value("SELECT scope_key FROM brain_semantic WHERE id = ?", [id])?.unwrap_or_default();
    let hash = content_hash(old.category, &content);
    if same_text(db, &scope, &hash)?.is_some_and(|other| other != id) {
        return Ok(());
    }
    let signature = minhash::encode(&format!("{} {} {content}", old.title, old.keywords), minhash::Params::from(&*db.config()));
    db.run(
        "UPDATE brain_semantic SET content = ?, content_hash = ?, minhash = ?, lex_extra = ?, expansion_terms = NULL WHERE id = ?",
        (&content, hash, signature, crate::text::ident::parts_text(&[&old.title, &content, &old.keywords]), id),
    )?;
    Ok(())
}
