// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-11: the tables `brain_recipes` and `brain_recipe_steps` (`RecipeStore.ts`, `blobPins.ts`).
//!
//! A recipe holds hashes of blobs and ids of checkpoints, never bytes. Free text loses its secrets before it is hashed and
//! stored, so the id describes exactly what is there.

use super::{NewRecipe, Oracle, OracleKind, Precondition, Recipe, Scope, Slot, SlotKind, Stats, Status, Step, StepKind, inspector, intent};
use crate::store::outcomes::ReplayOutcome;
use crate::store::safety::BUSY;
use crate::store::{Db, Filter, FromRow, LOG, fts, like, list as ids};
use crate::text::words::content_words;
use crate::time;
use anyhow::{Context as _, Result, bail};
use indexmap::{IndexMap, IndexSet};
use knox_util::redact::redact_secrets;
use knox_util::{clock, crypto, js};
use regex::Regex;
use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{Connection, OpenFlags, Params, Row, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::Path;
use std::sync::LazyLock;

/// MEM-34: what the recipe channel answers at most. It is a page of candidates, not the inventory.
pub const CHANNEL_CAP: i64 = 50;
/// What a page of the inventory holds at most.
pub const LIST_MAX: i64 = 1000;
/// Words of a request that are looked for one by one when there is no search index.
const LIKE_TERMS: usize = 12;
/// The name under which [`pinned_blobs`] is registered with the checkpoints.
pub const BLOB_PINS: &str = "recipes";
/// The statuses that take part in captures and matches.
pub const LIVE: [Status; 2] = [Status::Candidate, Status::Verified];
/// Every status but `retired`: these keep their blobs, because also a quarantined recipe can be proved again.
pub const KEPT: [Status; 3] = [Status::Candidate, Status::Verified, Status::Quarantined];
/// Days after which [`purge_stale`] deletes a retired and a quarantined recipe.
pub const RETIRED_DAYS: f64 = 30.0;
pub const QUARANTINED_DAYS: f64 = 90.0;

/// Whether a recipe may move from one status to the other. A quarantined one starts again as a candidate.
pub fn can_move(from: Status, to: Status) -> bool {
    matches!(
        (from, to),
        (Status::Candidate, Status::Verified | Status::Quarantined | Status::Retired)
            | (Status::Verified, Status::Quarantined | Status::Retired)
            | (Status::Quarantined, Status::Candidate | Status::Retired)
    )
}

/// A status that a recipe cannot take (`RecipeTransitionError`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransitionError {
    pub id: String,
    pub from: Status,
    pub to: Status,
    pub why: Refusal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Illegal,
    NoOracle,
    /// Somebody else moved the recipe in the meantime.
    Raced,
}

impl fmt::Display for TransitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { id, from, to, why } = self;
        match why {
            Refusal::Illegal => write!(f, "Illegal recipe transition {from} -> {to} ({id})"),
            Refusal::NoOracle => write!(f, "Recipe {id} cannot be verified without an oracle pass"),
            Refusal::Raced => write!(f, "Recipe {id} changed concurrently"),
        }
    }
}

impl std::error::Error for TransitionError {}

// ── New recipes ───────────────────────────────────────────────────────────

/// The command of a step as it is stored.
fn safe_command(step: &Step) -> String {
    redact_secrets(or_blank(&step.command)).into_owned()
}

fn or_blank(text: &Option<String>) -> &str {
    text.as_deref().unwrap_or_default()
}

/// The SHA-256 of what makes two recipes the same work: project, scope, fingerprint, slots, preconditions and the steps in
/// order, by their blobs and not by the checkpoint that held them. A second capture of the same work is found by it.
pub fn canonical_id(new: &NewRecipe) -> Result<String> {
    #[derive(Serialize)]
    struct Canonical<'a> {
        p: &'a str,
        s: Scope,
        f: &'a str,
        slots: Vec<SlotKey<'a>>,
        pre: Vec<Check<'a>>,
        steps: Vec<StepKey<'a>>,
    }
    #[derive(Serialize)]
    struct SlotKey<'a> {
        name: &'a str,
        kind: SlotKind,
    }
    #[derive(Serialize)]
    struct Check<'a> {
        kind: &'a str,
        value: &'a str,
    }
    #[derive(Serialize)]
    struct StepKey<'a> {
        k: StepKind,
        p: &'a str,
        b: &'a str,
        base: &'a str,
        c: String,
    }
    let mut slots: Vec<_> = new.slots.iter().map(|slot| SlotKey { name: &slot.name, kind: slot.kind }).collect();
    slots.sort_by(|a, b| js::locale_compare(a.name, b.name));
    let mut pre: Vec<_> = new.preconditions.iter().map(|check| (format!("{}\0{}", check.kind, check.value), check)).collect();
    pre.sort_by(|(a, _), (b, _)| js::locale_compare(a, b));
    let canonical = Canonical {
        p: &new.project_id,
        s: new.scope,
        f: &new.intent_fingerprint,
        slots,
        pre: pre.iter().map(|(_, check)| Check { kind: &check.kind, value: &check.value }).collect(),
        steps: new
            .steps
            .iter()
            .map(|step| StepKey {
                k: step.kind,
                p: or_blank(&step.path),
                b: or_blank(&step.blob_hash),
                base: or_blank(&step.base_blob_hash),
                c: safe_command(step),
            })
            .collect(),
    };
    Ok(crypto::sha256_hex(js::stringify(&canonical)?))
}

fn validate(new: &NewRecipe) -> Result<()> {
    if js::trim(&new.intent_fingerprint).is_empty() {
        bail!("Recipe needs an intentFingerprint");
    }
    if new.steps.is_empty() {
        bail!("Recipe needs at least one step");
    }
    for step in &new.steps {
        if step.kind == StepKind::Command {
            if js::trim(or_blank(&step.command)).is_empty() {
                bail!("Command step needs a command");
            }
        } else if or_blank(&step.path).is_empty() {
            bail!("{} step needs a path", step.kind);
        } else if step.kind == StepKind::WriteFile && or_blank(&step.blob_hash).is_empty() {
            bail!("write_file step needs a blobHash (recipes never store bytes)");
        }
    }
    Ok(())
}

/// Stores a candidate, and whether it is new. A recipe that is there already stays as it is, whatever its status: a new
/// capture does not revive a retired or a quarantined one.
pub fn create(db: &Db, new: &NewRecipe) -> Result<(Recipe, bool)> {
    validate(new)?;
    let safe = NewRecipe {
        title: redact_secrets(&new.title).into_owned(),
        intent_text: redact_secrets(&new.intent_text).into_owned(),
        intent_fingerprint: redact_secrets(&new.intent_fingerprint).into_owned(),
        ..new.clone()
    };
    let id = canonical_id(&safe)?;
    db.atomic(|| {
        if let Some(recipe) = get(db, &id)? {
            return Ok((recipe, false));
        }
        let now = clock::now_iso();
        let oracle = safe.oracle.as_ref();
        db.run(
            "INSERT INTO brain_recipes
               (id, project_id, scope, status, title, intent_text, intent_fingerprint, family_id, slots, slot_values, preconditions,
                oracle_kind, oracle_command, oracle_passed_at, source_session_id, memory_id, created_at, updated_at)
             VALUES (?, ?, ?, 'candidate', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                id,
                safe.project_id,
                safe.scope,
                safe.title,
                safe.intent_text,
                safe.intent_fingerprint,
                safe.family_id,
                js::stringify(&safe.slots)?,
                js::stringify(&safe.slot_values)?,
                js::stringify(&safe.preconditions)?,
                oracle.map_or("", |oracle| oracle.kind.as_str()),
                oracle.map(stored_command).unwrap_or_default(),
                oracle.map(|oracle| oracle.passed_at.as_str()),
                safe.source_session_id,
                safe.memory_id,
                now,
                now,
            ],
        )?;
        for (seq, step) in safe.steps.iter().enumerate() {
            db.run(
                "INSERT INTO brain_recipe_steps (recipe_id, seq, kind, path, blob_hash, base_blob_hash, checkpoint_id, command)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    id,
                    seq as i64,
                    step.kind,
                    or_blank(&step.path),
                    or_blank(&step.blob_hash),
                    or_blank(&step.base_blob_hash),
                    or_blank(&step.checkpoint_id),
                    safe_command(step)
                ],
            )?;
        }
        Ok((must_get(db, &id)?, true))
    })
}

fn stored_command(oracle: &Oracle) -> String {
    redact_secrets(or_blank(&oracle.command)).into_owned()
}

// ── Reading ───────────────────────────────────────────────────────────────

/// The recipe without its steps, which [`with_steps`] adds.
impl FromRow for Recipe {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let text = |name| opt_text(row, name).map(Option::unwrap_or_default);
        let count = |name| number(row, name).map(|number| number.map(|number| number as i64));
        let oracle = match (OracleKind::parse(&text("oracle_kind")?), opt_text(row, "oracle_passed_at")?) {
            (Some(kind), Some(passed_at)) => Some(Oracle { kind, passed_at, command: opt_text(row, "oracle_command")? }),
            _ => None,
        };
        Ok(Self {
            id: text("id")?,
            project_id: text("project_id")?,
            scope: Scope::parse_or_default(&text("scope")?),
            status: Status::parse_or_default(&text("status")?),
            title: text("title")?,
            intent_text: text("intent_text")?,
            intent_fingerprint: text("intent_fingerprint")?,
            family_id: opt_text(row, "family_id")?,
            slots: items(&text("slots")?),
            slot_values: words(&text("slot_values")?),
            preconditions: items(&text("preconditions")?),
            steps: Vec::new(),
            source_checkpoint_ids: Vec::new(),
            oracle,
            stats: Stats {
                replays: count("replay_count")?.unwrap_or(0),
                ok: count("ok_count")?.unwrap_or(0),
                reverted: count("reverted_count")?.unwrap_or(0),
                failed_verify: count("failed_verify_count")?.unwrap_or(0),
            },
            capture_count: count("capture_count")?.unwrap_or(1),
            user_accepted_at: opt_text(row, "user_accepted_at")?,
            source_session_id: opt_text(row, "source_session_id")?,
            memory_id: count("memory_id")?,
            pinned: count("pinned")? == Some(1),
            notes: text("notes")?,
            created_at: text("created_at")?,
            updated_at: text("updated_at")?,
            last_replayed_at: opt_text(row, "last_replayed_at")?,
            helpful_count: number(row, "helpful_count")?.map(|count| count.max(0.0)),
            unhelpful_count: number(row, "unhelpful_count")?.map(|count| count.max(0.0)),
        })
    }
}

/// A text column; an empty one is none.
fn opt_text(row: &Row<'_>, name: &str) -> rusqlite::Result<Option<String>> {
    Ok(match row.get_ref(name)? {
        ValueRef::Text(text) if !text.is_empty() => Some(String::from_utf8_lossy(text).into_owned()),
        _ => None,
    })
}

fn number(row: &Row<'_>, name: &str) -> rusqlite::Result<Option<f64>> {
    Ok(match row.get_ref(name)? {
        ValueRef::Integer(number) => Some(number as f64),
        ValueRef::Real(number) => Some(number).filter(|number| number.is_finite()),
        _ => None,
    })
}

/// The items of a JSON column. One that cannot be read becomes an empty slot or an empty precondition: both refuse a replay,
/// which leaving it out would not.
fn items<T: DeserializeOwned + Default>(json: &str) -> Vec<T> {
    let items: Vec<Value> = serde_json::from_str(json).unwrap_or_else(|error| {
        LOG.warn(format_args!("a recipe has a list that cannot be read: {error}"));
        Vec::new()
    });
    items.into_iter().map(|item| serde_json::from_value(item).unwrap_or_default()).collect()
}

fn words(json: &str) -> IndexMap<String, String> {
    let words: Map<String, Value> = serde_json::from_str(json).unwrap_or_default();
    words.into_iter().filter_map(|(name, value)| Some((name, value.as_str()?.to_owned()))).collect()
}

/// Adds the steps, in one query for all recipes.
fn with_steps(db: &Db, mut recipes: Vec<Recipe>) -> Result<Vec<Recipe>> {
    if recipes.is_empty() {
        return Ok(recipes);
    }
    type StepRow = (String, StepKind, String, String, String, String, String);
    let mut steps: HashMap<String, Vec<Step>> = HashMap::new();
    let filled = |text: String| Some(text).filter(|text| !text.is_empty());
    let rows: Vec<StepRow> = db.rows(
        "SELECT recipe_id, kind, path, blob_hash, base_blob_hash, checkpoint_id, command FROM brain_recipe_steps
          WHERE recipe_id IN (SELECT value FROM json_each(?)) ORDER BY recipe_id, seq",
        [ids(recipes.iter().map(|recipe| recipe.id.as_str()))],
    )?;
    for (recipe, kind, path, blob, base, checkpoint, command) in rows {
        steps.entry(recipe).or_default().push(Step {
            kind,
            path: filled(path),
            blob_hash: filled(blob),
            base_blob_hash: filled(base),
            checkpoint_id: filled(checkpoint),
            command: filled(command),
        });
    }
    for recipe in &mut recipes {
        recipe.steps = steps.remove(&recipe.id).unwrap_or_default();
        let checkpoints: IndexSet<&String> = recipe.steps.iter().filter_map(|step| step.checkpoint_id.as_ref()).collect();
        recipe.source_checkpoint_ids = checkpoints.into_iter().cloned().collect();
    }
    Ok(recipes)
}

pub fn get(db: &Db, id: &str) -> Result<Option<Recipe>> {
    Ok(with_steps(db, db.rows("SELECT * FROM brain_recipes WHERE id = ?", [id])?)?.pop())
}

/// The recipe, which has to be there.
pub fn must_get(db: &Db, id: &str) -> Result<Recipe> {
    get(db, id)?.with_context(|| format!("Recipe not found: {id}"))
}

/// Whose recipes a query sees.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reach<'a> {
    #[default]
    All,
    /// Those of this project.
    Project(&'a str),
    /// Those of this project and the ones the user made global. Nothing else may be shown in a project (MC-53).
    VisibleIn(&'a str),
}

impl Reach<'_> {
    fn filter(self) -> Filter {
        let mut filter = Filter::default();
        match self {
            Self::All => {}
            Self::Project(id) => {
                filter.and_with("r.project_id = ?", id.to_owned());
            }
            Self::VisibleIn(id) => {
                filter.and_with("(r.project_id = ? OR r.scope = 'global')", id.to_owned());
            }
        }
        filter
    }
}

/// Which recipes to list. `None` leaves a condition out.
#[derive(Clone, Copy, Debug, Default)]
pub struct Query<'a> {
    pub reach: Reach<'a>,
    pub statuses: Option<&'a [Status]>,
    pub intent_fingerprint: Option<&'a str>,
    pub family_id: Option<&'a str>,
}

fn and_statuses(filter: &mut Filter, statuses: &[Status]) {
    filter.and_with("r.status IN (SELECT value FROM json_each(?))", ids(statuses));
}

fn page(db: &Db, query: &Query<'_>, limit: i64) -> Result<Vec<Recipe>> {
    let mut filter = query.reach.filter();
    if let Some(statuses) = query.statuses {
        and_statuses(&mut filter, statuses);
    }
    for (column, value) in [("r.intent_fingerprint = ?", query.intent_fingerprint), ("r.family_id = ?", query.family_id)] {
        if let Some(value) = value {
            filter.and_with(column, value.to_owned());
        }
    }
    let sql = format!("SELECT * FROM brain_recipes r WHERE {} ORDER BY r.updated_at DESC, r.id LIMIT ?", filter.sql());
    with_steps(db, db.rows(&sql, filter.params([limit]))?)
}

/// A page of the inventory, the newest first, with 1000 at most. To find a recipe for a request there is [`search`].
pub fn list(db: &Db, query: &Query<'_>, limit: i64) -> Result<Vec<Recipe>> {
    page(db, query, limit.clamp(1, LIST_MAX))
}

/// Every recipe of the query, for what has to see also the oldest (MEM-35). Without statuses all but the retired ones.
pub fn list_all(db: &Db, query: &Query<'_>) -> Result<Vec<Recipe>> {
    page(db, &Query { statuses: query.statuses.or(Some(&KEPT)), ..*query }, -1)
}

/// What to look for in the recipe channel (MEM-34).
#[derive(Clone, Copy, Debug, Default)]
pub struct Search<'a> {
    pub reach: Reach<'a>,
    /// Without them candidates and verified ones.
    pub statuses: Option<&'a [Status]>,
    pub query: &'a str,
    /// Recipes whose fact was found are candidates too.
    pub memory_ids: &'a [i64],
    /// Open and mentioned files, as more words to look for.
    pub paths: &'a [String],
    /// At most, and never over [`CHANNEL_CAP`].
    pub limit: Option<i64>,
}

/// The recipes that share words, the fingerprint or a found fact with a request, the best first. Lexical: the words are
/// matched by the search index, and without one by `LIKE`.
pub fn search(db: &Db, search: &Search<'_>) -> Result<Vec<Recipe>> {
    let text = js::trim(search.query);
    let fingerprint = intent::fingerprint(text);
    let extra: Vec<&str> = fingerprint.tokens.iter().chain(search.paths).map(String::as_str).collect();
    let mut filter = search.reach.filter();
    and_statuses(&mut filter, search.statuses.unwrap_or(&LIVE));
    let limit = search.limit.unwrap_or(CHANNEL_CAP).clamp(1, CHANNEL_CAP);

    let run = |words: Vec<(&str, Vec<Sql>)>| {
        let mut parts = words;
        if !fingerprint.key.is_empty() {
            parts.push(("SELECT id, 1.0 AS score FROM brain_recipes WHERE intent_fingerprint = ?", vec![fingerprint.key.clone().into()]));
        }
        if search.memory_ids.iter().any(|id| *id > 0) {
            let found = ids(search.memory_ids.iter().filter(|id| **id > 0));
            parts.push(("SELECT id, 0.5 AS score FROM brain_recipes WHERE memory_id IN (SELECT value FROM json_each(?))", vec![found.into()]));
        }
        if parts.is_empty() {
            return Ok(Vec::new());
        }
        let (selects, values): (Vec<&str>, Vec<Vec<Sql>>) = parts.into_iter().unzip();
        let sql = format!(
            "WITH found AS ({})
             SELECT r.*, MAX(found.score) AS channel_score FROM found JOIN brain_recipes r ON r.id = found.id
              WHERE {} GROUP BY r.id ORDER BY channel_score DESC, r.updated_at DESC, r.id LIMIT ?",
            selects.join(" UNION ALL "),
            filter.sql()
        );
        db.rows(&sql, filter.params_after(values.into_iter().flatten(), [limit]))
    };
    let by_index = match_query(text, &extra).map(|words| {
        fts::search(db, || {
            run(vec![(
                "SELECT lex.recipe_id AS id, -bm25(brain_recipes_fts, 0, 4.0, 3.0, 2.0, 2.0) AS score
                   FROM brain_recipes_fts JOIN brain_recipe_lex lex ON lex.id = brain_recipes_fts.rowid WHERE brain_recipes_fts MATCH ?",
                vec![words.clone().into()],
            )])
        })
    });
    let found = match by_index {
        Some(Ok(found)) => found,
        None => run(Vec::new())?,
        Some(Err(error)) => {
            LOG.warn(format_args!("the search index of the recipes does not answer: {error:#}"));
            let by_word = |word: &str| {
                let word = Sql::from(like(word));
                (
                    r"SELECT id, 0.25 AS score FROM brain_recipes WHERE title LIKE ? ESCAPE '\' OR intent_text LIKE ? ESCAPE '\'
                       OR id IN (SELECT recipe_id FROM brain_recipe_steps WHERE path LIKE ? ESCAPE '\')",
                    vec![word; 3],
                )
            };
            run(like_terms(text, &extra).into_iter().map(by_word).collect())?
        }
    };
    with_steps(db, found)
}

/// The query for the index: phrases in quotes as they are, then the content words, then the extra ones, any of which may
/// match (`buildFts5Query` with OR). `None` when there is nothing to look for.
fn match_query(text: &str, extra: &[&str]) -> Option<String> {
    static PHRASE: LazyLock<Regex> = LazyLock::new(|| js::regex(r#""[^"]+""#));
    let phrases = PHRASE.find_iter(text).map(|phrase| phrase.as_str().to_owned());
    let words = content_words(&PHRASE.replace_all(text, ""));
    // A word that both name counts once; one that the extra ones repeat weighs more.
    let extra: Vec<String> = extra.iter().flat_map(|text| content_words(text)).filter(|word| !words.contains(word)).collect();
    let quoted = |word: &String| {
        let is_plain = word.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        if is_plain { word.clone() } else { format!("\"{}\"", word.replace('"', "")) }
    };
    let terms: Vec<String> = phrases.chain(words.iter().map(quoted)).chain(extra.iter().map(quoted)).collect();
    (!terms.is_empty()).then(|| terms.join(" OR "))
}

fn like_terms<'a>(text: &'a str, extra: &[&'a str]) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    let words = text.split(|c: char| js::is_space(c) || "/._-".contains(c));
    let terms = extra.iter().copied().chain(words).map(js::trim).filter(|term| js::len(term) >= 2 && !term.starts_with('$'));
    terms.filter(|term| seen.insert(term.to_lowercase())).take(LIKE_TERMS).collect()
}

// ── Changes ───────────────────────────────────────────────────────────────

/// Runs an update of the recipe `id`, which is the last parameter, and reads it back.
fn update(db: &Db, id: &str, sql: &str, values: impl Params, missing: &str) -> Result<Recipe> {
    if db.run(sql, values)? == 0 {
        bail!("{missing}: {id}");
    }
    must_get(db, id)
}

/// Moves a recipe to another status. `verified` takes a check that passed.
pub fn transition(db: &Db, id: &str, to: Status) -> Result<Recipe> {
    let current = must_get(db, id)?;
    let refuse = |why| Err(TransitionError { id: id.to_owned(), from: current.status, to, why }.into());
    if !can_move(current.status, to) {
        return refuse(Refusal::Illegal);
    }
    if to == Status::Verified && current.oracle.is_none() {
        return refuse(Refusal::NoOracle);
    }
    // Another window may have moved it since it was read.
    let changed = db.run("UPDATE brain_recipes SET status = ?, updated_at = ? WHERE id = ? AND status = ?", (to, clock::now_iso(), id, current.status))?;
    if changed == 0 { refuse(Refusal::Raced) } else { must_get(db, id) }
}

/// Records a check that passed later: a build, a test, the user's approval.
pub fn record_oracle(db: &Db, id: &str, oracle: &Oracle) -> Result<Recipe> {
    let sql = "UPDATE brain_recipes SET oracle_kind = ?, oracle_command = ?, oracle_passed_at = ?, updated_at = ? WHERE id = ? AND status != 'retired'";
    update(db, id, sql, (oracle.kind, stored_command(oracle), &oracle.passed_at, clock::now_iso(), id), "Recipe not found or retired")
}

/// The same work was captured again after a check that passed.
pub fn record_capture(db: &Db, id: &str, oracle: &Oracle) -> Result<Recipe> {
    let sql = "UPDATE brain_recipes SET capture_count = capture_count + 1, oracle_kind = ?, oracle_command = ?, oracle_passed_at = ?, updated_at = ?
                WHERE id = ? AND status IN ('candidate', 'verified')";
    update(db, id, sql, (oracle.kind, stored_command(oracle), &oracle.passed_at, clock::now_iso(), id), "Recipe not found or not live")
}

/// Points the recipe at the fact that describes it (MC-17).
pub fn set_memory_id(db: &Db, id: &str, memory_id: Option<i64>) -> Result<Recipe> {
    update(db, id, "UPDATE brain_recipes SET memory_id = ?, updated_at = ? WHERE id = ?", (memory_id, clock::now_iso(), id), "Recipe not found")
}

/// The user accepted the diff behind the recipe. This alone does not change the status.
pub fn record_user_accept(db: &Db, id: &str, at_ms: i64) -> Result<Recipe> {
    let sql = "UPDATE brain_recipes SET user_accepted_at = ?, updated_at = ? WHERE id = ? AND status IN ('candidate', 'verified')";
    update(db, id, sql, (js::iso_string(at_ms), clock::now_iso(), id), "Recipe not found or not live")
}

/// How often the kind of work of a recipe was captured in its project with a check that passed: by its family, or else by
/// its fingerprint. Quarantined and retired work proves nothing.
pub fn count_successes(db: &Db, recipe: &Recipe) -> Result<i64> {
    let count = |column: &str, value: &str| {
        let sql = format!(
            "SELECT SUM(capture_count) FROM brain_recipes WHERE project_id = ? AND {column} = ? AND status IN ('candidate', 'verified')
                AND oracle_kind != '' AND oracle_passed_at IS NOT NULL"
        );
        db.count(&sql, [recipe.project_id.as_str(), value])
    };
    let by_family = recipe.family_id.as_deref().map(|family| count("family_id", family)).transpose()?;
    match by_family {
        Some(successes) if successes > 0 => Ok(successes),
        _ => count("intent_fingerprint", &recipe.intent_fingerprint),
    }
}

/// Puts a recipe into a family, with its slots and what it has in them. The id and the status stay.
pub fn set_family(db: &Db, id: &str, family_id: &str, slots: &[Slot], slot_values: &IndexMap<String, String>) -> Result<Recipe> {
    let safe = |value: &String| redact_secrets(value).into_owned();
    let slots: Vec<Slot> = slots.iter().map(|slot| Slot { examples: slot.examples.iter().map(safe).collect(), ..slot.clone() }).collect();
    let values: IndexMap<&String, String> = slot_values.iter().map(|(name, value)| (name, safe(value))).collect();
    let sql = "UPDATE brain_recipes SET family_id = ?, slots = ?, slot_values = ?, updated_at = ? WHERE id = ? AND status != 'retired'";
    update(db, id, sql, (family_id, js::stringify(&slots)?, js::stringify(&values)?, clock::now_iso(), id), "Recipe not found or retired")
}

/// Counts a replay that finished.
pub fn record_replay(db: &Db, id: &str, outcome: ReplayOutcome) -> Result<Recipe> {
    let column = match outcome {
        ReplayOutcome::Ok => "ok_count",
        ReplayOutcome::Reverted => "reverted_count",
        ReplayOutcome::FailedVerify => "failed_verify_count",
    };
    let sql =
        format!("UPDATE brain_recipes SET replay_count = replay_count + 1, {column} = {column} + 1, last_replayed_at = ?1, updated_at = ?1 WHERE id = ?2");
    update(db, id, &sql, (clock::now_iso(), id), "Recipe not found")
}

/// The user undid a replay that counted as a success (MC-34): the success becomes a revert, and no replay is added.
pub fn record_revert(db: &Db, id: &str) -> Result<Recipe> {
    let sql = "UPDATE brain_recipes SET reverted_count = reverted_count + 1, ok_count = MAX(ok_count - 1, 0), updated_at = ? WHERE id = ?";
    update(db, id, sql, (clock::now_iso(), id), "Recipe not found")
}

/// MC-12: the blobs that recipes need, as content or to see drift. They must survive the clean-up of the checkpoints, for
/// which the app registers this under [`BLOB_PINS`]. An error has to reach the checkpoints: they then delete nothing.
pub fn pinned_blobs(db: &Db) -> Result<Vec<String>> {
    db.values(PINNED, [])
}

const PINNED: &str = "SELECT s.blob_hash FROM brain_recipe_steps s JOIN brain_recipes r ON r.id = s.recipe_id WHERE r.status != 'retired' AND s.blob_hash != ''
     UNION
     SELECT s.base_blob_hash FROM brain_recipe_steps s JOIN brain_recipes r ON r.id = s.recipe_id WHERE r.status != 'retired' AND s.base_blob_hash != ''";

/// [`pinned_blobs`] of a brain that is not open. Nothing is made, migrated or written, because memory may be switched off while its recipes
/// still need their blobs.
pub fn pinned_blobs_at(path: &Path) -> Result<Vec<String>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    db.busy_timeout(BUSY)?;
    // An older version may not have had recipes yet.
    if !db.table_exists(None, "brain_recipe_steps")? {
        return Ok(Vec::new());
    }
    let mut pinned = db.prepare(PINNED)?;
    let hashes = pinned.query_map([], |row| row.get(0))?.collect::<Result<_, _>>()?;
    Ok(hashes)
}

/// The recipe, if the user can still change it.
fn editable(db: &Db, id: &str) -> Result<Recipe> {
    let recipe = must_get(db, id)?;
    if recipe.status == Status::Retired {
        bail!("Recipe {id} is retired");
    }
    Ok(recipe)
}

/// Renames a recipe, pins it, or changes its note. `None` leaves a value as it is.
pub fn annotate(db: &Db, id: &str, title: Option<&str>, notes: Option<&str>, pinned: Option<bool>) -> Result<Recipe> {
    let current = editable(db, id)?;
    let title = title.map_or(Ok(current.title), inspector::title)?;
    let notes = notes.map_or(current.notes, inspector::notes);
    let sql = "UPDATE brain_recipes SET title = ?, notes = ?, pinned = ?, updated_at = ? WHERE id = ? AND status != 'retired'";
    update(db, id, sql, (title, notes, pinned.unwrap_or(current.pinned), clock::now_iso(), id), "Recipe not found or retired")
}

/// Replaces the slots, and the checks that a user may edit. `None` leaves them as they are.
pub fn edit_procedure(db: &Db, id: &str, slots: Option<&[inspector::SlotEdit]>, checks: Option<&[Precondition]>) -> Result<Recipe> {
    let current = editable(db, id)?;
    let mut slots = slots.map_or_else(|| Ok(current.slots.clone()), inspector::slots)?;
    for slot in &mut slots {
        // What another version wrote on a slot stays with it.
        if let Some(known) = current.slots.iter().find(|known| known.name == slot.name) {
            slot.more.clone_from(&known.more);
        }
    }
    let checks = checks.map_or_else(|| Ok(current.preconditions.clone()), |edits| inspector::preconditions(&current.preconditions, edits))?;
    let sql = "UPDATE brain_recipes SET slots = ?, preconditions = ?, updated_at = ? WHERE id = ? AND status != 'retired'";
    update(db, id, sql, (js::stringify(&slots)?, js::stringify(&checks)?, clock::now_iso(), id), "Recipe not found or retired")
}

/// MC-53: makes a recipe usable in every project. That takes the user's explicit yes, a verified recipe, and at least one
/// precondition, so that every other project checks something before a replay.
pub fn promote_to_global(db: &Db, id: &str, has_consent: bool) -> Result<Recipe> {
    if !has_consent {
        bail!("Promoting a recipe to global scope needs explicit user consent");
    }
    let recipe = must_get(db, id)?;
    if recipe.status != Status::Verified {
        bail!("Only verified recipes can become global ({id} is {})", recipe.status);
    }
    if recipe.preconditions.is_empty() {
        bail!("A global recipe needs at least one precondition");
    }
    set_scope(db, id, Scope::Global)
}

pub fn demote_to_project(db: &Db, id: &str) -> Result<Recipe> {
    set_scope(db, id, Scope::Project)
}

fn set_scope(db: &Db, id: &str, scope: Scope) -> Result<Recipe> {
    update(db, id, "UPDATE brain_recipes SET scope = ?, updated_at = ? WHERE id = ?", (scope, clock::now_iso(), id), "Recipe not found")
}

/// MC-41: merges duplicates. The one that stays takes the sum of the counters, the others are retired, which frees their
/// blobs. Ids that are missing or retired already are left out.
pub fn absorb(db: &Db, keep: &str, others: &[String]) -> Result<Recipe> {
    db.atomic(|| {
        let kept = must_get(db, keep)?;
        if kept.status == Status::Retired {
            bail!("Recipe {keep} is retired and cannot absorb others");
        }
        let mut sum = kept.stats;
        for id in others.iter().filter(|id| *id != keep).collect::<IndexSet<_>>() {
            if let Some(other) = get(db, id)?.filter(|other| other.status != Status::Retired) {
                sum += other.stats;
                transition(db, id, Status::Retired)?;
            }
        }
        let sql = "UPDATE brain_recipes SET replay_count = ?, ok_count = ?, reverted_count = ?, failed_verify_count = ?, updated_at = ? WHERE id = ?";
        update(db, keep, sql, (sum.replays, sum.ok, sum.reverted, sum.failed_verify, clock::now_iso(), keep), "Recipe not found")
    })
}

/// Deletes a recipe with its steps, and whether there was one. To take one out of use there is the status `retired`.
pub fn delete(db: &Db, id: &str) -> Result<bool> {
    db.atomic(|| {
        db.run("DELETE FROM brain_recipe_steps WHERE recipe_id = ?", [id])?;
        Ok(db.run("DELETE FROM brain_recipes WHERE id = ?", [id])? > 0)
    })
}

/// Deletes the retired and the quarantined recipes that nobody changed for so many days; how many.
pub fn purge_stale(db: &Db, retired_days: f64, quarantined_days: f64) -> Result<usize> {
    let now = clock::now_ms();
    let mut deleted = 0;
    for recipe in list_all(db, &Query { statuses: Some(&[Status::Retired, Status::Quarantined]), ..Query::default() })? {
        let days = if recipe.status == Status::Retired { retired_days } else { quarantined_days };
        let is_stale = time::parse(&recipe.updated_at).is_some_and(|at| (now - at) as f64 >= days * time::DAY_MS);
        if is_stale && delete(db, &recipe.id)? {
            deleted += 1;
        }
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestBrain;

    fn oracle() -> Oracle {
        Oracle { kind: OracleKind::Build, passed_at: "2026-01-01T00:00:00.000Z".into(), command: Some("npm run build".into()) }
    }

    fn write(path: &str, blob: &str, checkpoint: &str) -> Step {
        Step { kind: StepKind::WriteFile, path: Some(path.into()), blob_hash: Some(blob.into()), checkpoint_id: Some(checkpoint.into()), ..Step::default() }
    }

    fn button() -> NewRecipe {
        NewRecipe {
            project_id: "p1".into(),
            title: "Add button".into(),
            intent_text: "create a button component".into(),
            intent_fingerprint: "create button component".into(),
            steps: vec![write("src/Button.tsx", "aaa", "cp1"), Step::command("npm test")],
            oracle: Some(oracle()),
            ..NewRecipe::default()
        }
    }

    fn add(db: &Db, new: &NewRecipe) -> Recipe {
        create(db, new).unwrap().0
    }

    fn slot(name: &str, kind: SlotKind) -> Slot {
        Slot { name: name.into(), kind, ..Slot::default() }
    }

    fn error<T: fmt::Debug>(result: Result<T>) -> String {
        result.unwrap_err().to_string()
    }

    #[test]
    fn a_new_recipe_is_a_candidate_with_its_steps_in_order() {
        let brain = TestBrain::new();
        let (recipe, is_new) = create(&brain.db(), &button()).unwrap();
        assert!(is_new);
        assert_eq!(recipe.id.len(), 64);
        assert_eq!(
            (recipe.status, recipe.steps.clone(), recipe.source_checkpoint_ids.as_slice()),
            (Status::Candidate, button().steps, ["cp1".to_owned()].as_slice())
        );
        assert_eq!((recipe.oracle, recipe.stats, recipe.capture_count), (Some(oracle()), Stats::default(), 1));
    }

    #[test]
    fn the_same_work_is_one_recipe() {
        let brain = TestBrain::new();
        let db = brain.db();
        let first = add(&db, &button());
        let again = NewRecipe { title: "other title".into(), steps: vec![write("src/Button.tsx", "aaa", "cp9"), Step::command("npm test")], ..button() };
        let (same, is_new) = create(&db, &again).unwrap();
        assert_eq!((is_new, same.id.as_str(), same.title.as_str()), (false, first.id.as_str(), "Add button"));
        assert_eq!((db.count("SELECT COUNT(*) FROM brain_recipes", []).unwrap(), db.count("SELECT COUNT(*) FROM brain_recipe_steps", []).unwrap()), (1, 2));

        let others = [
            NewRecipe { steps: vec![write("src/Button.tsx", "bbb", "cp1")], ..button() },
            NewRecipe { project_id: "p2".into(), ..button() },
            NewRecipe { steps: button().steps.into_iter().rev().collect(), ..button() },
        ];
        let found: HashSet<String> = others.iter().map(|new| add(&db, new).id).chain([first.id.clone()]).collect();
        assert_eq!(found.len(), 4);

        transition(&db, &first.id, Status::Retired).unwrap();
        let (revived, is_new) = create(&db, &button()).unwrap();
        assert_eq!((is_new, revived.status), (false, Status::Retired));
    }

    #[test]
    fn the_id_does_not_depend_on_the_order_of_slots_and_checks() {
        let new = |slots: [Slot; 2], checks: [Precondition; 2]| NewRecipe { slots: slots.into(), preconditions: checks.into(), ..button() };
        let slots = || [slot("a", SlotKind::Identifier), slot("b", SlotKind::Path)];
        let checks = || [Precondition::new("file", "x"), Precondition::new("dep", "y")];
        let reversed = |[a, b]: [Slot; 2]| [b, a];
        let turned = |[a, b]: [Precondition; 2]| [b, a];
        assert_eq!(canonical_id(&new(slots(), checks())).unwrap(), canonical_id(&new(reversed(slots()), turned(checks()))).unwrap());
    }

    #[test]
    fn secrets_are_gone_before_anything_is_stored() {
        const SECRET: &str = "sk-abcdefghijklmnopqrstuvwxyz0123456789ABCD";
        let brain = TestBrain::new();
        let new = NewRecipe {
            intent_text: format!("use key {SECRET}"),
            steps: vec![Step::command(&format!("curl -H \"Authorization: Bearer {SECRET}\" x"))],
            ..button()
        };
        assert!(!js::stringify(&add(&brain.db(), &new)).unwrap().contains(SECRET));
    }

    #[test]
    fn what_is_not_a_recipe_is_refused() {
        let brain = TestBrain::new();
        let db = brain.db();
        let steps = |steps: Vec<Step>| NewRecipe { steps, ..button() };
        for (new, message) in [
            (steps(Vec::new()), "Recipe needs at least one step"),
            (NewRecipe { intent_fingerprint: " ".into(), ..button() }, "Recipe needs an intentFingerprint"),
            (steps(vec![Step { blob_hash: None, ..write("a.ts", "", "") }]), "write_file step needs a blobHash (recipes never store bytes)"),
            (steps(vec![Step { path: None, ..write("", "a", "") }]), "write_file step needs a path"),
            (steps(vec![Step::command(" ")]), "Command step needs a command"),
        ] {
            assert_eq!(error(create(&db, &new)), message);
        }
        assert_eq!(db.count("SELECT COUNT(*) FROM brain_recipes", []).unwrap(), 0);
    }

    #[test]
    fn the_status_follows_its_rules() {
        let brain = TestBrain::new();
        let db = brain.db();
        let id = add(&db, &NewRecipe { oracle: None, ..button() }).id;
        let refusal = |to| transition(&db, &id, to).unwrap_err().downcast::<TransitionError>().unwrap();
        assert_eq!(refusal(Status::Verified).to_string(), format!("Recipe {id} cannot be verified without an oracle pass"));
        record_oracle(&db, &id, &oracle()).unwrap();
        assert_eq!(transition(&db, &id, Status::Verified).unwrap().status, Status::Verified);
        assert_eq!(transition(&db, &id, Status::Quarantined).unwrap().status, Status::Quarantined);
        assert_eq!(refusal(Status::Verified).to_string(), format!("Illegal recipe transition quarantined -> verified ({id})"));
        assert_eq!(transition(&db, &id, Status::Retired).unwrap().status, Status::Retired);
        assert_eq!(refusal(Status::Candidate).why, Refusal::Illegal);
        assert_eq!(error(record_oracle(&db, &id, &oracle())), format!("Recipe not found or retired: {id}"));
        assert_eq!(error(transition(&db, "nope", Status::Retired)), "Recipe not found: nope");

        assert!(can_move(Status::Candidate, Status::Verified) && can_move(Status::Quarantined, Status::Candidate));
        assert!(!can_move(Status::Verified, Status::Candidate));
        for status in Status::ALL {
            assert!(!can_move(Status::Retired, *status) && !can_move(*status, *status));
        }
    }

    #[test]
    fn lists_and_counters() {
        let brain = TestBrain::new();
        let db = brain.db();
        let first = add(&db, &button()).id;
        add(&db, &NewRecipe { project_id: "p2".into(), ..button() });
        transition(&db, &first, Status::Verified).unwrap();
        let count = |query: Query<'_>| list(&db, &query, 200).unwrap().len();
        assert_eq!(count(Query { reach: Reach::Project("p1"), ..Query::default() }), 1);
        assert_eq!(count(Query { statuses: Some(&[Status::Verified]), ..Query::default() }), 1);
        assert_eq!(count(Query { statuses: Some(&LIVE), ..Query::default() }), 2);
        assert_eq!(count(Query { statuses: Some(&[]), ..Query::default() }), 0);
        assert_eq!(count(Query { intent_fingerprint: Some("nothing"), ..Query::default() }), 0);

        record_replay(&db, &first, ReplayOutcome::Ok).unwrap();
        let recipe = record_replay(&db, &first, ReplayOutcome::Reverted).unwrap();
        assert_eq!(recipe.stats, Stats { replays: 2, ok: 1, reverted: 1, failed_verify: 0 });
        assert!(recipe.last_replayed_at.is_some());
        assert_eq!(record_revert(&db, &first).unwrap().stats, Stats { replays: 2, ok: 0, reverted: 2, failed_verify: 0 });
    }

    #[test]
    fn blobs_are_pinned_until_the_last_recipe_is_retired() {
        let brain = TestBrain::new();
        let db = brain.db();
        let first = add(&db, &button()).id;
        let base = Step { base_blob_hash: Some("base".into()), ..write("src/B.tsx", "aaa", "cp2") };
        let second = add(&db, &NewRecipe { intent_fingerprint: "other".into(), steps: vec![base], ..button() }).id;
        assert_eq!(pinned_blobs(&db).unwrap(), ["aaa", "base"]);
        transition(&db, &second, Status::Quarantined).unwrap();
        assert_eq!(pinned_blobs(&db).unwrap(), ["aaa", "base"]);
        transition(&db, &second, Status::Retired).unwrap();
        assert_eq!(pinned_blobs(&db).unwrap(), ["aaa"]);
        transition(&db, &first, Status::Retired).unwrap();
        assert!(pinned_blobs(&db).unwrap().is_empty());
    }

    /// Memory is off, so its file is only looked at.
    #[test]
    fn a_brain_that_is_not_open_pins_its_blobs() {
        let brain = TestBrain::new();
        add(&brain.db(), &button());
        brain.brain.close();
        // One of a version that had no recipes.
        let old = TestBrain::of_fixture("db/2026-09-27.sqlite");
        for (brain, pinned) in [(brain, vec!["aaa".to_owned()]), (old, Vec::new())] {
            let path = brain.brain.path();
            let before = std::fs::read(path).unwrap();
            assert_eq!(pinned_blobs_at(path).unwrap(), pinned);
            assert!(std::fs::read(path).unwrap() == before);
        }
        let nowhere = TestBrain::new().dir.path().join("none.sqlite");
        assert_eq!((pinned_blobs_at(&nowhere).unwrap(), nowhere.exists()), (Vec::new(), false));
    }

    #[test]
    fn edits_of_the_user_are_kept() {
        let brain = TestBrain::new();
        let db = brain.db();
        let checks = vec![Precondition::new("language", "typescript"), Precondition::new("file_exists", "src/a.ts")];
        let id = add(&db, &NewRecipe { preconditions: checks, ..button() }).id;
        let renamed = annotate(&db, &id, Some("Create Button"), Some("from the lint turn"), Some(true)).unwrap();
        assert_eq!((renamed.title.as_str(), renamed.notes.as_str(), renamed.pinned), ("Create Button", "from the lint turn", true));
        let edit = inspector::SlotEdit { name: "componentName".into(), kind: "identifier".into(), examples: vec!["Button".into()] };
        let edited = edit_procedure(&db, &id, Some(&[edit]), Some(&[Precondition::new("file_exists", "src/Button.tsx")])).unwrap();
        assert_eq!(edited.slots, [Slot { examples: vec!["Button".into()], ..slot("componentName", SlotKind::Identifier) }]);
        assert_eq!(edited.preconditions, [Precondition::new("language", "typescript"), Precondition::new("file_exists", "src/Button.tsx")]);

        let family = "f".repeat(64);
        let values = IndexMap::from([("componentName".to_owned(), "Button".to_owned())]);
        let member = set_family(&db, &id, &family, &edited.slots, &values).unwrap();
        assert_eq!((member.id.as_str(), member.family_id.as_deref(), &member.slot_values), (id.as_str(), Some(family.as_str()), &values));
        assert_eq!(list(&db, &Query { family_id: Some(&family), ..Query::default() }, 200).unwrap().len(), 1);

        transition(&db, &id, Status::Retired).unwrap();
        assert_eq!(error(annotate(&db, &id, Some("nope"), None, None)), format!("Recipe {id} is retired"));
        assert!(delete(&db, &id).unwrap());
        assert_eq!(db.count("SELECT COUNT(*) FROM brain_recipe_steps", []).unwrap(), 0);
        assert_eq!(get(&db, &id).unwrap(), None);
    }

    #[test]
    fn fields_of_another_version_survive() {
        let brain = TestBrain::new();
        let db = brain.db();
        let id = add(&db, &button()).id;
        db.run(
            r#"UPDATE brain_recipes SET slots = '[{"name":"x","kind":"identifier","hint":"a name"},7]', slot_values = '{"x":"Button","y":1}',
                 preconditions = '[{"kind":"file_exists","value":"a.ts","since":3},"odd"]'"#,
            [],
        )
        .unwrap();
        let recipe = must_get(&db, &id).unwrap();
        // What cannot be read stays as something that refuses a replay.
        assert_eq!((recipe.slots.len(), recipe.preconditions.len()), (2, 2));
        assert_eq!((recipe.slots[1].name.as_str(), recipe.preconditions[1].kind.as_str()), ("", ""));
        set_family(&db, &id, "f", &recipe.slots[..1], &recipe.slot_values).unwrap();
        let edit = inspector::SlotEdit { name: "x".into(), kind: "text".into(), examples: Vec::new() };
        let edited = edit_procedure(&db, &id, Some(&[edit]), Some(&[Precondition::new("file_exists", "a.ts")])).unwrap();
        assert_eq!((&edited.slots[0].more["hint"], edited.slots[0].kind), (&"a name".into(), SlotKind::Text));
        assert!(edited.preconditions.iter().any(|check| check.more.get("since") == Some(&3.into())));
    }

    #[test]
    fn the_query_for_the_index() {
        for (text, extra, expected) in [
            ("", vec![], None),
            ("the", vec![], None),
            ("create button", vec![], Some("create OR button")),
            ("\"exact words\" button", vec!["button", "src/Card.tsx"], Some("\"exact words\" OR button OR src OR card OR tsx")),
        ] {
            assert_eq!(match_query(text, &extra).as_deref(), expected, "{text}");
        }
        assert_eq!(like_terms("fix src/a.ts the_fix", &["fix", "$path", "x"]), ["fix", "src", "ts", "the"]);
    }
}
