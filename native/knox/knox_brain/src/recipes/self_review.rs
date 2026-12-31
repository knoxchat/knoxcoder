// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-40, MC-41: what the recorded failures, reverts and corrections say (`selfReview.ts`, `selfReviewApply.ts`).
//!
//! Only what is safe is applied, that is what makes Knox more careful or tidier: a fact about a failure that comes back, a
//! recipe put into quarantine, duplicates merged. All else is a draft for the user. No settings and no code change here.

use super::family::record;
use super::memory_link::Memories;
use super::store::{self, LIVE, Query};
use super::{Recipe, Status, StepKind};
use crate::brain::Brain;
use crate::store::Db;
use crate::types::{SemanticCategory, StoreInput, text_enum};
use anyhow::Result;
use indexmap::{IndexMap, IndexSet};
use knox_util::js;
use knox_util::redact::redact_secrets;
use regex::Regex;
use serde_json::{Map, Value};
use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// How often a failure has to come back before something is done.
pub const MIN_REPEATS: usize = 3;
/// How far the review looks back.
pub const WINDOW_DAYS: i64 = 30;
const MAX_ROWS: i64 = 2000;
const MAX_SIGNATURE: usize = 160;

text_enum! {
    /// What went wrong. A correction is a rejected diff, a skipped recipe, or an edit after a replay.
    Kind { ToolError = "tool_error", BuildFail = "build_fail", UserCorrection = "user_correction", Revert = "revert" } else ToolError
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: Kind,
    /// The error or the correction; for a revert the first file, so that reverts of one file count together.
    pub text: String,
    pub recipe_id: Option<String>,
}

/// Something that went wrong again and again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub kind: Kind,
    pub signature: String,
    pub count: usize,
    pub recipe_ids: IndexSet<String>,
}

/// An error without what changes from one time to the next: paths, numbers, hashes and quoted text.
pub fn signature(text: &str) -> String {
    static PARTS: LazyLock<[(Regex, &str); 5]> = LazyLock::new(|| {
        [
            (js::regex(r#"(?:[a-z]:)?[\\/][^\s:'"]+"#), "<path>"),
            (js::regex(r"0x[0-9a-f]+|\b[0-9a-f]{7,}\b"), "<hex>"),
            (js::regex(r"\d+"), "<n>"),
            (js::regex(r#"["'`][^"'`]*["'`]"#), "<q>"),
            (js::regex(r"\s+"), " "),
        ]
    });
    let text = PARTS.iter().fold(text.to_lowercase(), |text, (pattern, name)| pattern.replace_all(&text, *name).into_owned());
    js::truncate(js::trim(&text), MAX_SIGNATURE).into()
}

/// What happened at least `min` times, the most frequent first.
pub fn repeats(events: &[Event], min: usize) -> Vec<Finding> {
    let mut groups: IndexMap<(Kind, String), Finding> = IndexMap::new();
    for event in events {
        let signature = signature(&event.text);
        let finding =
            groups.entry((event.kind, signature.clone())).or_insert_with(|| Finding { kind: event.kind, signature, count: 0, recipe_ids: IndexSet::new() });
        finding.count += 1;
        finding.recipe_ids.extend(event.recipe_id.clone());
    }
    let mut found: Vec<_> = groups.into_values().filter(|finding| finding.count >= min).collect();
    found.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| js::locale_compare(&a.signature, &b.signature)));
    found
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    /// Remember the failure, so that the same action is not tried again as it was.
    AddErrorFix {
        signature: String,
        count: usize,
    },
    Quarantine {
        recipe_id: String,
        reason: String,
    },
    /// Recipes with the same bytes at the same paths.
    Merge {
        keep: String,
        drop: Vec<String>,
    },
}

/// Live recipes that do exactly the same; the one with the best record stays. Other bytes make a variant, not a duplicate.
pub fn duplicates(recipes: &[Recipe]) -> Vec<Update> {
    let mut groups: IndexMap<_, Vec<&Recipe>> = IndexMap::new();
    for recipe in recipes.iter().filter(|recipe| recipe.is_live()) {
        let steps: Vec<_> = recipe.steps.iter().map(|step| (step.kind, step.path.as_deref(), step.blob_hash.as_deref(), step.command.as_deref())).collect();
        groups.entry((&recipe.project_id, &recipe.intent_fingerprint, steps)).or_default().push(recipe);
    }
    let merge = |mut group: Vec<&Recipe>| {
        group.sort_by_key(|recipe| (Reverse(record(recipe)), &recipe.created_at, &recipe.id));
        let mut ids = group.iter().map(|recipe| recipe.id.clone());
        Some(Update::Merge { keep: ids.next()?, drop: ids.collect() })
    };
    groups.into_values().filter(|group| group.len() > 1).filter_map(merge).collect()
}

pub fn plan(events: &[Event], recipes: &[Recipe], min_repeats: usize) -> Vec<Update> {
    let live: HashSet<&str> = recipes.iter().filter(|recipe| recipe.is_live()).map(|recipe| recipe.id.as_str()).collect();
    let mut updates = Vec::new();
    for Finding { kind, signature, count, recipe_ids } in repeats(events, min_repeats) {
        // The text of a revert is a file, which is no failure to remember. A failed tool says nothing about a recipe.
        if kind != Kind::Revert {
            updates.push(Update::AddErrorFix { signature: signature.clone(), count });
        }
        if kind != Kind::ToolError {
            let reason = format!("{kind} x{count}: {signature}");
            let recipes = recipe_ids.into_iter().filter(|id| live.contains(id.as_str()));
            updates.extend(recipes.map(|recipe_id| Update::Quarantine { recipe_id, reason: reason.clone() }));
        }
    }
    updates.extend(duplicates(recipes));
    updates
}

/// The fact about a failure that comes back.
pub fn error_fix(signature: &str, count: usize) -> StoreInput {
    let signature = redact_secrets(signature);
    StoreInput {
        category: SemanticCategory::ErrorFix,
        title: js::truncate(&format!("Recurring failure: {signature}"), 120).into(),
        content: format!(
            "This failure happened {count} times in recent sessions.\nSignature: {signature}\nFind and fix the cause before trying the same action again."
        ),
        importance: Some(0.6),
        ..StoreInput::default()
    }
}

/// What was applied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub error_fixes: usize,
    pub quarantined: Vec<String>,
    /// The recipe that stayed, and those it took in.
    pub merged: Vec<(String, Vec<String>)>,
    /// With the reason.
    pub skipped: Vec<(Update, String)>,
}

async fn apply_one(brain: &Brain, update: &Update, memories: &dyn Memories, report: &mut Report) -> Result<Option<&'static str>> {
    let is_live = |db: &Db, id: &str| Ok::<_, anyhow::Error>(store::get(db, id)?.is_some_and(|recipe| recipe.is_live()));
    match update {
        Update::AddErrorFix { signature, count } => {
            memories.store(error_fix(signature, *count)).await?;
            report.error_fixes += 1;
        }
        Update::Quarantine { recipe_id, .. } => {
            let db = brain.db()?;
            if !is_live(&db, recipe_id)? {
                return Ok(Some("recipe is not live"));
            }
            store::transition(&db, recipe_id, Status::Quarantined)?;
            report.quarantined.push(recipe_id.clone());
        }
        Update::Merge { keep, drop } => {
            let db = brain.db()?;
            if !is_live(&db, keep)? {
                return Ok(Some("surviving recipe is not live"));
            }
            store::absorb(&db, keep, drop)?;
            report.merged.push((keep.clone(), drop.clone()));
        }
    }
    Ok(None)
}

/// Applies the updates one by one. One that fails does not stop the others.
pub async fn apply(brain: &Brain, updates: &[Update], memories: &dyn Memories) -> Report {
    let mut report = Report::default();
    for update in updates {
        match apply_one(brain, update, memories, &mut report).await {
            Ok(None) => {}
            Ok(Some(reason)) => report.skipped.push((update.clone(), reason.into())),
            Err(error) => report.skipped.push((update.clone(), format!("{error:#}"))),
        }
    }
    report
}

/// The events since a time, from the soul events among the episodic memories, the newest first.
pub fn collect(db: &Db, since_ms: i64) -> Result<Vec<Event>> {
    let rows: Vec<(String, String)> = db.rows(
        "SELECT content, metadata FROM brain_episodic WHERE metadata LIKE '%\"soul\":true%' AND created_at >= ? ORDER BY id DESC LIMIT ?",
        (crate::time::to_sqlite(since_ms), MAX_ROWS),
    )?;
    let event = |(content, metadata): (String, String)| {
        let metadata: Map<String, Value> = serde_json::from_str(&metadata).ok()?;
        let kind = match metadata.get("kind")?.as_str()? {
            "tool_error" => Kind::ToolError,
            "build:fail" => Kind::BuildFail,
            "restore" => Kind::Revert,
            "user_correction" => Kind::UserCorrection,
            _ => return None,
        };
        let first_file = || metadata.get("files")?.as_array()?.iter().find_map(Value::as_str).map(str::to_owned);
        let text = if kind == Kind::Revert { first_file().unwrap_or(content) } else { content };
        Some(Event { kind, text, recipe_id: metadata.get("recipeId").and_then(Value::as_str).map(Into::into) })
    };
    Ok(rows.into_iter().filter_map(event).collect())
}

/// Variants that look like one procedure and have no slots yet. The user decides: it is a draft, and is never applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub recipe_ids: Vec<String>,
    pub titles: Vec<String>,
}

impl Draft {
    fn reason(&self) -> String {
        format!("{} variants share an intent and step shape but have no slots yet", self.recipe_ids.len())
    }
}

/// The families that wait for slots, the largest first. Duplicates are not among them; those are merged.
pub fn drafts(recipes: &[Recipe]) -> Vec<Draft> {
    let mut groups: IndexMap<_, Vec<&Recipe>> = IndexMap::new();
    for recipe in recipes.iter().filter(|recipe| recipe.is_live() && (recipe.slots.is_empty() || recipe.family_id.is_none())) {
        let command = |step: &super::Step| (step.kind == StepKind::Command).then(|| step.command.clone().unwrap_or_default());
        let shape: Vec<_> = recipe.steps.iter().map(|step| (step.kind, command(step))).collect();
        groups.entry((&recipe.project_id, recipe.scope, &recipe.intent_fingerprint, shape)).or_default().push(recipe);
    }
    let content = |recipe: &&Recipe| recipe.steps.iter().map(|step| step.blob_hash.clone().unwrap_or_else(|| step.subject().into())).collect::<Vec<_>>();
    let differs = |group: &Vec<&Recipe>| group.iter().map(content).collect::<HashSet<_>>().len() > 1;
    let mut out: Vec<_> = groups
        .into_values()
        .filter(differs)
        .map(|group| Draft {
            recipe_ids: group.iter().map(|recipe| recipe.id.clone()).collect(),
            titles: group.iter().map(|recipe| recipe.label().to_owned()).collect(),
        })
        .collect();
    out.sort_by(|a, b| b.recipe_ids.len().cmp(&a.recipe_ids.len()).then_with(|| a.recipe_ids[0].cmp(&b.recipe_ids[0])));
    out
}

/// The drafts as a page in Markdown.
pub fn draft_page(drafts: &[Draft], now_ms: i64) -> String {
    let mut lines = vec![
        "# Recipe family drafts".to_owned(),
        String::new(),
        format!("Generated {}. Local only; nothing was applied or sent anywhere.", js::iso_string(now_ms)),
        String::new(),
        "These variants look like one procedure. Approve slot extraction from the Recipes tab".into(),
        "(edit slots, or recapture the second success). Sleep does not merge them automatically".into(),
        "unless they are byte-and-path identical.".into(),
        String::new(),
    ];
    if drafts.is_empty() {
        lines.extend(["No unmerged family variants waiting on slot extraction.".into(), String::new()]);
    }
    for draft in drafts {
        lines.extend([format!("## Extract slots ({} variants)", draft.recipe_ids.len()), String::new(), format!("- {}", draft.reason())]);
        lines.extend(draft.titles.iter().zip(&draft.recipe_ids).map(|(title, id)| format!("- `{title}` `{}`", js::truncate(id, 12))));
        lines.push(String::new());
    }
    lines.join("\n")
}

/// Writes the page of a day into the folder for reports (`~/.knoxcoder/reports`), in place of an earlier one.
pub fn write_draft_page(page: &str, reports: &Path, now_ms: i64) -> Result<PathBuf> {
    std::fs::create_dir_all(reports)?;
    let path = reports.join(format!("recipe-families-{}.md", js::truncate(&js::iso_string(now_ms), 10)));
    knox_util::atomic::write(&path, page)?;
    Ok(path)
}

/// What a review found and did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Review {
    pub events: usize,
    pub report: Report,
    pub drafts: Vec<Draft>,
}

/// The review of a sleep cycle, when the settings `selfImprove.enabled` and `recipes.enabled` are both on.
pub async fn run(brain: &Brain, memories: &dyn Memories, now_ms: i64) -> Result<Review> {
    let (events, recipes) = {
        let db = brain.db()?;
        let events = collect(&db, now_ms - WINDOW_DAYS * 86_400_000)?;
        (events, store::list_all(&db, &Query { statuses: Some(&LIVE), ..Query::default() })?)
    };
    let report = apply(brain, &plan(&events, &recipes, MIN_REPEATS), memories).await;
    Ok(Review { events: events.len(), report, drafts: drafts(&recipes) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::tests::{Facts, recipe, write};
    use crate::recipes::{NewRecipe, Oracle, OracleKind, Slot, Stats, Step};
    use crate::store::episodic;
    use crate::store::outcomes::ReplayOutcome;
    use crate::testing::{TestBrain, session};
    use crate::types::{AddEdgeInput, AddEntityInput};
    use anyhow::bail;
    use async_trait::async_trait;
    use knox_util::testing::TempDir;
    use parking_lot::Mutex;
    use serde_json::json;

    /// 2026-06-01.
    const NOW: i64 = 1_780_272_000_000;

    fn of(id: &str, ok: i64, step: Step) -> Recipe {
        let stats = Stats { replays: ok, ok, ..Stats::default() };
        Recipe { id: id.into(), title: String::new(), steps: vec![step], stats, created_at: id.into(), ..recipe("a request") }
    }

    fn event(kind: Kind, text: &str, recipe_id: Option<&str>) -> Event {
        Event { kind, text: text.into(), recipe_id: recipe_id.map(Into::into) }
    }

    #[test]
    fn an_error_without_what_varies() {
        assert_eq!(signature("ENOENT /Users/a/x.ts line 12"), "enoent <path> line <n>");
        assert_eq!(signature("ENOENT /tmp/y.ts line 99"), signature("ENOENT /Users/a/x.ts line 12"));
        assert_eq!(signature("C:\\a\\b.ts: 'Foo'  at 0xDEADBEEF, abcdef0123"), "<path>: <q> at <hex>, <hex>");
        assert_eq!(js::len(&signature(&"x ".repeat(200))), 160);
    }

    #[test]
    fn what_came_back_three_times() {
        let mut events: Vec<_> = (1..=3).map(|n| event(Kind::BuildFail, &format!("TS2304 at /src/f{n}.ts:{n}"), Some("r1"))).collect();
        events.extend([event(Kind::ToolError, "once", None), event(Kind::ToolError, "once", None)]);
        let found = repeats(&events, MIN_REPEATS);
        assert_eq!(found, [Finding { kind: Kind::BuildFail, signature: "ts<n> at <path>:<n>".into(), count: 3, recipe_ids: ["r1".to_owned()].into() }]);
    }

    #[test]
    fn duplicates_have_the_same_bytes() {
        let same = |id, ok| of(id, ok, write("a.ts", "same"));
        let retired = Recipe { status: Status::Retired, ..same("c", 9) };
        assert_eq!(duplicates(&[same("a", 1), same("b", 5), retired]), [Update::Merge { keep: "b".into(), drop: vec!["a".into()] }]);
        assert_eq!(duplicates(&[same("b", 1), same("a", 1)]), [Update::Merge { keep: "a".into(), drop: vec!["b".into()] }]);
        // P1.8.
        assert_eq!(duplicates(&[of("a", 1, write("a.ts", "a")), of("b", 5, write("a.ts", "b"))]), []);
    }

    #[test]
    fn a_review_plans_what_is_safe() {
        let events = |kind| vec![event(kind, "boom", Some("a")); 3];
        let recipes = [of("a", 1, write("a.ts", "same")), of("b", 5, write("a.ts", "same"))];
        let fix = Update::AddErrorFix { signature: "boom".into(), count: 3 };
        let quarantine = |kind| Update::Quarantine { recipe_id: "a".into(), reason: format!("{kind} x3: boom") };
        let merge = Update::Merge { keep: "b".into(), drop: vec!["a".into()] };
        assert_eq!(plan(&events(Kind::BuildFail), &recipes, 3), [fix.clone(), quarantine(Kind::BuildFail), merge.clone()]);
        // P7.1.
        assert_eq!(plan(&events(Kind::UserCorrection), &recipes[..1], 3), [fix.clone(), quarantine(Kind::UserCorrection)]);
        assert_eq!(plan(&events(Kind::Revert), &recipes[..1], 3), [quarantine(Kind::Revert)]);
        assert_eq!(plan(&events(Kind::ToolError), &recipes[..1], 3), [fix]);
        assert_eq!(plan(&events(Kind::Revert), &recipes[1..], 3), []);
    }

    /// P7.3.
    #[test]
    fn variants_without_slots_are_a_draft() {
        let named = |id: &str, title: &str, path: &str| Recipe { title: title.into(), ..of(id, 1, write(path, id)) };
        let (button, card) = (named("a", "Create Button", "src/Button.tsx"), named("b", "Create Card", "src/Card.tsx"));
        let drafts = drafts(&[button.clone(), card.clone()]);
        assert_eq!(drafts, [Draft { recipe_ids: vec!["a".into(), "b".into()], titles: vec!["Create Button".into(), "Create Card".into()] }]);
        let twins = [of("c", 1, write("a.ts", "same")), of("d", 1, write("a.ts", "same"))];
        assert_eq!(super::drafts(&twins), []);
        let slotted = Recipe { slots: vec![Slot::default()], family_id: Some("fam".into()), ..button };
        assert_eq!(super::drafts(&[slotted, card]), []);

        let page = draft_page(&drafts, NOW);
        assert!(page.starts_with("# Recipe family drafts\n\nGenerated 2026-06-01T00:00:00.000Z. Local only; nothing was applied or sent anywhere.\n"));
        assert!(page.ends_with(
            "\n## Extract slots (2 variants)\n\n- 2 variants share an intent and step shape but have no slots yet\n- `Create Button` `a`\n- `Create Card` `b`\n"
        ));
        assert!(draft_page(&[], NOW).ends_with("\nNo unmerged family variants waiting on slot extraction.\n"));
        let folder = TempDir::new("family-drafts");
        let path = write_draft_page(&page, &folder.path().join("reports"), NOW).unwrap();
        assert!(path.ends_with("reports/recipe-families-2026-06-01.md"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), page);
    }

    #[test]
    fn the_fact_of_a_failure_has_no_secret() {
        let fact = error_fix("token=sk_live_abcdefghijklmnop1234 failed", 4);
        assert!(!format!("{}{}", fact.content, fact.title).contains("abcdefghijklmnop1234"));
        let fact = error_fix("boom", 3);
        assert_eq!((fact.category, fact.title.as_str(), fact.importance), (SemanticCategory::ErrorFix, "Recurring failure: boom", Some(0.6)));
        assert_eq!(
            fact.content,
            "This failure happened 3 times in recent sessions.\nSignature: boom\nFind and fix the cause before trying the same action again."
        );
    }

    fn verified(brain: &TestBrain, blob: &str, slot: &str) -> String {
        let new = NewRecipe {
            project_id: "p1".into(),
            title: "Add button".into(),
            intent_fingerprint: "create button".into(),
            slots: vec![Slot { name: slot.into(), ..Slot::default() }],
            steps: vec![write("src/Button.tsx", blob)],
            oracle: Some(Oracle { kind: OracleKind::Build, passed_at: "2026-01-01T00:00:00.000Z".into(), command: None }),
            ..NewRecipe::default()
        };
        let id = store::create(&brain.db(), &new).unwrap().0.id;
        store::transition(&brain.db(), &id, Status::Verified).unwrap().id
    }

    fn status(brain: &TestBrain, id: &str) -> Status {
        store::must_get(&brain.db(), id).unwrap().status
    }

    #[tokio::test]
    async fn duplicates_are_merged_and_variants_stay() {
        let brain = TestBrain::new();
        let (variant, a, b) = (verified(&brain, "bbb", "x"), verified(&brain, "aaa", "x"), verified(&brain, "aaa", "y"));
        for id in [&a, &b, &b] {
            store::record_replay(&brain.db(), id, ReplayOutcome::Ok).unwrap();
        }
        let recipes = store::list_all(&brain.db(), &Query::default()).unwrap();
        let updates = plan(&[], &recipes, 3);
        assert_eq!(updates, [Update::Merge { keep: b.clone(), drop: vec![a.clone()] }]);
        assert_eq!(apply(&brain.brain, &updates, &Facts(&brain.brain)).await.merged, [(b.clone(), vec![a.clone()])]);
        let kept = store::must_get(&brain.db(), &b).unwrap();
        assert_eq!((kept.status, kept.stats.replays, kept.stats.ok), (Status::Verified, 3, 3));
        assert_eq!((status(&brain, &a), status(&brain, &variant)), (Status::Retired, Status::Verified));
        // What is retired holds no blobs.
        store::absorb(&brain.db(), &variant, &[b]).unwrap();
        assert_eq!(store::pinned_blobs(&brain.db()).unwrap(), ["bbb"]);
    }

    #[tokio::test]
    async fn only_a_live_recipe_is_put_into_quarantine() {
        let brain = TestBrain::new();
        let (live, gone) = (verified(&brain, "aaa", "x"), verified(&brain, "bbb", "x"));
        store::transition(&brain.db(), &gone, Status::Retired).unwrap();
        let quarantine = |id: &str| Update::Quarantine { recipe_id: id.into(), reason: "revert x3".into() };
        let updates = [quarantine(&live), quarantine(&gone), quarantine(&"f".repeat(64)), Update::Merge { keep: gone.clone(), drop: vec![live.clone()] }];
        let report = apply(&brain.brain, &updates, &Facts(&brain.brain)).await;
        assert_eq!(report.quarantined, std::slice::from_ref(&live));
        assert_eq!(
            report.skipped.iter().map(|(_, reason)| reason.as_str()).collect::<Vec<_>>(),
            ["recipe is not live", "recipe is not live", "surviving recipe is not live"]
        );
        assert_eq!(status(&brain, &live), Status::Quarantined);
    }

    /// Fails once.
    struct Busy(Mutex<bool>);

    #[async_trait]
    impl Memories for Busy {
        async fn store(&self, _: StoreInput) -> Result<i64> {
            if !std::mem::replace(&mut *self.0.lock(), true) {
                bail!("db busy");
            }
            Ok(1)
        }

        fn add_entity(&self, _: &Db, _: &AddEntityInput) -> Result<i64> {
            Ok(1)
        }

        fn add_edge(&self, _: &Db, _: &AddEdgeInput) -> Result<i64> {
            Ok(1)
        }
    }

    #[tokio::test]
    async fn an_update_that_fails_does_not_stop_the_others() {
        let brain = TestBrain::new();
        let fix = |signature: &str| Update::AddErrorFix { signature: signature.into(), count: 3 };
        let report = apply(&brain.brain, &[fix("a"), fix("b")], &Busy(Mutex::default())).await;
        assert_eq!((report.error_fixes, report.skipped), (1, vec![(fix("a"), "db busy".into())]));
    }

    fn seed(brain: &TestBrain, kind: &str, content: &str, more: Value, days_ago: i64) {
        let mut metadata = Map::from_iter([("soul".to_owned(), json!(true)), ("kind".to_owned(), json!(kind))]);
        metadata.extend(more.as_object().unwrap().clone());
        session(&brain.db(), "s1");
        let id = episodic::add(&brain.db(), &episodic::NewTurn { session_id: "s1", role: "tool", content, metadata, ..episodic::NewTurn::default() }).unwrap();
        let at = crate::time::to_sqlite(NOW - days_ago * 86_400_000);
        brain.db().run("UPDATE brain_episodic SET created_at = ? WHERE id = ?", (at, id)).unwrap();
    }

    #[test]
    fn events_are_read_from_the_episodic_memories() {
        let brain = TestBrain::new();
        seed(&brain, "build:fail", "build:fail error TS1 at /x.ts", json!({}), 1);
        seed(&brain, "restore", "restored", json!({ "files": ["src/a.ts", "b.ts"] }), 1);
        seed(&brain, "tool_success", "ok", json!({}), 1);
        seed(&brain, "tool_error", "too old", json!({}), 31);
        seed(&brain, "user_correction", "not this: skipped recipe Button", json!({ "recipeId": "r1" }), 1);
        assert_eq!(
            collect(&brain.db(), NOW - WINDOW_DAYS * 86_400_000).unwrap(),
            [
                event(Kind::UserCorrection, "not this: skipped recipe Button", Some("r1")),
                event(Kind::Revert, "src/a.ts", None),
                event(Kind::BuildFail, "build:fail error TS1 at /x.ts", None),
            ]
        );
    }

    #[tokio::test]
    async fn a_review_from_the_history_to_the_fact() {
        let brain = TestBrain::new();
        for n in 0..3 {
            seed(&brain, "build:fail", &format!("build:fail error TS{n}00 in /p{n}/x.ts"), json!({}), n);
        }
        let review = run(&brain.brain, &Facts(&brain.brain), NOW).await.unwrap();
        assert_eq!((review.events, review.report.error_fixes, review.drafts.len()), (3, 1, 0));
        assert_eq!(brain.db().count("SELECT COUNT(*) FROM brain_semantic WHERE category = 'error_fix'", []).unwrap(), 1);
    }
}
