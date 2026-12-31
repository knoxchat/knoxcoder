// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Memories tab: filters, groups by day, the selection, the form, and what an export holds.

use std::cmp::Reverse;

use indexmap::IndexSet;
use knox_types::protocol::brain::{MemoryRow, MemoryTier};
use knox_types::protocol::core::InjectedMemory;
use knox_util::i18n::Language;
use knox_util::js;
use serde::Serialize;

use super::format::{self, shorten};
use crate::text::Text;

pub const CATEGORIES: [&str; 9] = ["fact", "preference", "decision", "summary", "insight", "code_pattern", "error_fix", "project_context", "workflow"];
/// What the composer offers for Remember.
pub const REMEMBER_CATEGORIES: [&str; 3] = ["fact", "preference", "decision"];

const DAY: i64 = 86_400_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PinFilter {
    #[default]
    All,
    Pinned,
    Unpinned,
}

impl PinFilter {
    pub const ALL: [Self; 3] = [Self::All, Self::Pinned, Self::Unpinned];

    pub fn label_key(self) -> &'static str {
        match self {
            Self::All => "memoryAllPins",
            Self::Pinned => "memoryPinnedOnly",
            Self::Unpinned => "memoryUnpinnedOnly",
        }
    }

    pub fn wanted(self) -> Option<bool> {
        match self {
            Self::All => None,
            Self::Pinned => Some(true),
            Self::Unpinned => Some(false),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortBy {
    #[default]
    Recent,
    Importance,
    Accessed,
}

impl SortBy {
    pub const ALL: [Self; 3] = [Self::Recent, Self::Importance, Self::Accessed];

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Recent => "memorySortRecent",
            Self::Importance => "memorySortImportance",
            Self::Accessed => "memorySortAccessed",
        }
    }
}

/// Unset: all of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryFilter {
    pub query: String,
    pub category: Option<String>,
    pub tier: Option<MemoryTier>,
    pub pinned: PinFilter,
    pub sort: SortBy,
}

impl MemoryFilter {
    /// The memories that match, in the order that the user chose.
    pub fn apply<'a>(&self, memories: &'a [MemoryRow]) -> Vec<&'a MemoryRow> {
        let query = js::trim(&self.query).to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&query);
        let mut rows: Vec<_> = memories
            .iter()
            .filter(|row| {
                query.is_empty() || has(&row.title) || has(&row.content) || row.keywords.as_deref().is_some_and(has) || row.category.as_deref().is_some_and(has)
            })
            .filter(|row| self.category.is_none() || row.category == self.category)
            .filter(|row| self.tier.is_none() || row.tier == self.tier)
            .filter(|row| self.pinned.wanted().is_none_or(|pinned| row.pinned == pinned))
            .collect();
        match self.sort {
            SortBy::Recent => rows.sort_by_key(|row| Reverse(format::time(row.created_at.as_deref()))),
            SortBy::Importance => rows.sort_by(|a, b| b.importance_score.unwrap_or(0.).total_cmp(&a.importance_score.unwrap_or(0.))),
            SortBy::Accessed => rows.sort_by_key(|row| Reverse(row.retrieval_count.unwrap_or(0))),
        }
        rows
    }

    /// Why the list is empty: nothing matches, or there is nothing yet. The category does not count.
    pub fn empty_key(&self) -> &'static str {
        let filters = !self.query.is_empty() || self.pinned != PinFilter::All || self.tier.is_some();
        if filters { "memoryNoResults" } else { "memoryNoMemoriesStored" }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Age {
    Today,
    ThisWeek,
    ThisMonth,
    Earlier,
}

impl Age {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::ThisWeek => "thisWeek",
            Self::ThisMonth => "thisMonth",
            Self::Earlier => "memoryEarlier",
        }
    }

    fn of(time: i64, now: i64) -> Self {
        match now - time {
            ..DAY => Self::Today,
            age if age < 7 * DAY => Self::ThisWeek,
            age if age < 30 * DAY => Self::ThisMonth,
            _ => Self::Earlier,
        }
    }
}

/// Neighbours of the same age. `rows` are sorted by date.
pub fn by_age<'a>(rows: &[&'a MemoryRow], now: i64) -> Vec<(Age, Vec<&'a MemoryRow>)> {
    let age = |row: &MemoryRow| Age::of(format::time(row.created_at.as_deref()), now);
    rows.chunk_by(|a, b| age(a) == age(b)).map(|rows| (age(rows[0]), rows.to_vec())).collect()
}

/// The categories that the filter offers.
pub fn categories(memories: &[MemoryRow]) -> Vec<&str> {
    let mut categories: Vec<_> = memories.iter().filter_map(|row| row.category.as_deref()).filter(|category| !category.is_empty()).collect();
    categories.sort_by(|a, b| js::compare(a, b));
    categories.dedup();
    categories
}

/// Selects the rows from `from` to `to`; without a known `from` it turns `to` over.
pub fn select_range(ordered: &[i64], from: Option<i64>, to: i64, selected: &mut IndexSet<i64>) {
    let at = |id: i64| ordered.iter().position(|it| *it == id);
    match from.and_then(at).zip(at(to)) {
        Some((from, to)) => selected.extend(&ordered[from.min(to)..=from.max(to)]),
        None if !selected.shift_remove(&to) => _ = selected.insert(to),
        None => {}
    }
}

/// Why the last prompt got this memory, when it did.
pub fn injected_last_turn(id: i64, last_inject: &[InjectedMemory]) -> Option<Text> {
    last_inject.iter().find(|item| item.id == Some(id) && is_memory(item)).map(injection_reason)
}

/// A note about the turn's goal or about a timeout is no memory.
pub fn is_memory(item: &InjectedMemory) -> bool {
    item.kind != "timeout" && item.kind != "goal"
}

pub fn injection_reason(item: &InjectedMemory) -> Text {
    let evidence = || item.evidence.iter().flatten().filter(|text| !text.is_empty()).take(2).cloned().collect::<Vec<_>>().join(", ");
    let reason = Some(js::trim(&item.reason).to_string()).filter(|reason| !reason.is_empty()).unwrap_or_else(evidence);
    if reason.is_empty() { Text::key("memoryInjectedLastTurn") } else { Text::with("memoryInjectedLastTurnReason", &[("reason", &reason)]) }
}

/// The recipe that a workflow memory stands for: its content has the id on a line of its own.
pub fn recipe_id(content: &str) -> Option<&str> {
    re!(r"(?m)^recipe_id: ([0-9a-f]{64})$").captures(content).map(|found| found.extract::<1>().1[0])
}

/// The keywords as chips.
pub fn keywords(row: &MemoryRow) -> Vec<&str> {
    filled(&row.keywords).map(|keywords| keywords.split(',').map(js::trim).collect()).unwrap_or_default()
}

/// What an opened row shows below its content.
pub fn details(row: &MemoryRow, language: Language) -> Vec<(&'static str, Text)> {
    let date = |date| filled(date).map(|date| Text::Plain(format::date(date, language)));
    let session = filled(&row.source_session_id).map(|id| Text::Plain(format!("{}…", js::truncate(id, 8))));
    [
        ("memoryDetailImportance", Some(Text::Plain(js::to_fixed(row.importance_score.unwrap_or(0.), 2)))),
        ("memoryDetailUsed", Some(Text::with("memoryDetailUsedTimes", &[("count", &row.retrieval_count.unwrap_or(0))]))),
        ("memoryDetailCreated", date(&row.created_at)),
        ("memoryDetailLastAccessed", date(&row.last_accessed_at)),
        ("memoryDetailSession", session),
    ]
    .into_iter()
    .filter_map(|(label, value)| Some((label, value?)))
    .collect()
}

/// The first line, as the title of a memory that has none yet.
pub fn title_of(content: &str) -> String {
    shorten(js::trim(js::trim(content).split('\n').next().unwrap_or_default()), 80)
}

fn filled(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|text| !text.is_empty())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormKind {
    Create,
    Edit {
        id: i64,
    },
    /// Remember, in the chat's composer.
    Remember,
}

/// A memory that the user writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryForm {
    pub kind: FormKind,
    pub category: String,
    pub title: String,
    pub content: String,
}

impl MemoryForm {
    pub fn create() -> Self {
        Self { kind: FormKind::Create, category: "fact".into(), title: String::new(), content: String::new() }
    }

    pub fn edit(row: &MemoryRow) -> Self {
        let category = row.category.clone().filter(|category| !category.is_empty()).unwrap_or_else(|| "fact".into());
        Self { kind: FormKind::Edit { id: row.id }, category, title: row.title.clone(), content: row.content.clone() }
    }

    /// What is selected in the composer, or else all of its text.
    pub fn remember(selection: &str, draft: &str) -> Self {
        let content = [selection, draft].map(js::trim).into_iter().find(|text| !text.is_empty()).unwrap_or_default();
        Self { kind: FormKind::Remember, category: "fact".into(), title: title_of(content), content: content.into() }
    }

    pub fn title_key(&self) -> &'static str {
        match self.kind {
            FormKind::Create => "memoryCreateTitle",
            FormKind::Edit { .. } => "memoryEditTitle",
            FormKind::Remember => "memoryRememberTitle",
        }
    }

    /// A Lucide icon.
    pub fn icon(&self) -> &'static str {
        match self.kind {
            FormKind::Create => "plus",
            FormKind::Edit { .. } => "square-pen",
            FormKind::Remember => "bookmark",
        }
    }

    /// The categories to choose from. The memory's own one comes first when it is none of them.
    pub fn categories(&self) -> Vec<&str> {
        let known: &[&str] = if self.kind == FormKind::Remember { &REMEMBER_CATEGORIES } else { &CATEGORIES };
        let own = Some(self.category.as_str()).filter(|own| !own.is_empty() && !known.contains(own));
        own.into_iter().chain(known.iter().copied()).collect()
    }

    pub fn can_save(&self) -> bool {
        !js::trim(&self.title).is_empty() && !js::trim(&self.content).is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Json,
    Markdown,
}

#[derive(Serialize)]
struct Export<'a> {
    version: &'static str,
    exported_at: &'a str,
    count: usize,
    memories: Vec<ExportedMemory<'a>>,
}

#[serde_with::skip_serializing_none]
#[derive(Serialize)]
struct ExportedMemory<'a> {
    id: i64,
    category: Option<&'a str>,
    title: &'a str,
    content: Option<&'a str>,
    keywords: Option<&'a str>,
    importance_score: Option<f64>,
    retrieval_count: Option<u64>,
    tier: Option<MemoryTier>,
    created_at: Option<&'a str>,
    last_accessed_at: Option<&'a str>,
    source_session_id: Option<&'a str>,
    pinned: bool,
}

/// The selected memories for the clipboard. `now`: an ISO date.
pub fn export(memories: &[&MemoryRow], format: ExportFormat, now: &str) -> serde_json::Result<String> {
    match format {
        ExportFormat::Json => export_json(memories, now),
        ExportFormat::Markdown => Ok(export_markdown(memories, now)),
    }
}

impl<'a> ExportedMemory<'a> {
    fn new(row: &'a MemoryRow) -> Self {
        Self {
            id: row.id,
            category: filled(&row.category),
            title: &row.title,
            content: Some(row.content.as_str()).filter(|content| !content.is_empty()),
            keywords: filled(&row.keywords),
            importance_score: row.importance_score,
            retrieval_count: row.retrieval_count,
            tier: row.tier,
            created_at: filled(&row.created_at),
            last_accessed_at: filled(&row.last_accessed_at),
            source_session_id: filled(&row.source_session_id),
            pinned: row.pinned,
        }
    }
}

fn export_json(memories: &[&MemoryRow], now: &str) -> serde_json::Result<String> {
    let memories: Vec<_> = memories.iter().map(|row| ExportedMemory::new(row)).collect();
    js::stringify_pretty(&Export { version: "knox-memories-selected-v1", exported_at: now, count: memories.len(), memories })
}

fn export_markdown(memories: &[&MemoryRow], now: &str) -> String {
    let mut text = format!("# Memories export ({})\n\nExported {now}\n", memories.len());
    for row in memories {
        let title = if row.title.is_empty() { "(untitled)" } else { &row.title };
        let (category, tier) = (filled(&row.category).unwrap_or("general"), row.tier.map_or("—", MemoryTier::as_str));
        text += &format!("\n## {title}\n\n- Category: {category} · Tier: {tier} · Pin: {}\n", if row.pinned { "yes" } else { "no" });
        if let Some(keywords) = filled(&row.keywords) {
            text += &format!("- Keywords: {keywords}\n");
        }
        text += &format!("- Created: {}\n\n{}\n", filled(&row.created_at).unwrap_or("—"), row.content);
    }
    text
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// 2026-09-28T12:00:00Z
    const NOW: i64 = 1_790_596_800_000;

    fn row(id: i64, title: &str) -> MemoryRow {
        MemoryRow { id, title: title.into(), content: format!("about {title}"), ..Default::default() }
    }

    fn at(row: MemoryRow, date: &str) -> MemoryRow {
        MemoryRow { created_at: Some(format!("{date}T08:00:00.000Z")), ..row }
    }

    fn ids(rows: &[&MemoryRow]) -> Vec<i64> {
        rows.iter().map(|row| row.id).collect()
    }

    #[test]
    fn filters_and_order() {
        let rows = [
            at(
                MemoryRow {
                    category: Some("insight".into()),
                    tier: Some(MemoryTier::Hot),
                    importance_score: Some(0.2),
                    retrieval_count: Some(9),
                    pinned: true,
                    ..row(1, "hot")
                },
                "2026-09-25",
            ),
            at(
                MemoryRow {
                    category: Some("fact".into()),
                    tier: Some(MemoryTier::Cold),
                    importance_score: Some(0.9),
                    keywords: Some("Bun".into()),
                    ..row(2, "cold")
                },
                "2026-09-28",
            ),
            MemoryRow { category: Some("fact".into()), ..row(3, "undated") },
        ];
        let found = |change: fn(&mut MemoryFilter)| {
            let mut filter = MemoryFilter::default();
            change(&mut filter);
            ids(&filter.apply(&rows))
        };
        assert_eq!(found(|_| {}), [2, 1, 3]);
        assert_eq!(found(|it| it.sort = SortBy::Importance), [2, 1, 3]);
        assert_eq!(found(|it| it.sort = SortBy::Accessed), [1, 2, 3]);
        assert_eq!(found(|it| it.pinned = PinFilter::Pinned), [1]);
        assert_eq!(found(|it| it.pinned = PinFilter::Unpinned), [2, 3]);
        assert_eq!(found(|it| it.tier = Some(MemoryTier::Cold)), [2]);
        assert_eq!(found(|it| it.category = Some("fact".into())), [2, 3]);
        assert_eq!(found(|it| it.query = " HOT ".into()), [1]);
        assert_eq!(found(|it| it.query = "bun".into()), [2]);
        assert_eq!(categories(&rows), ["fact", "insight"]);

        let empty = |change: fn(&mut MemoryFilter)| {
            let mut filter = MemoryFilter::default();
            change(&mut filter);
            filter.empty_key()
        };
        assert_eq!(empty(|_| {}), "memoryNoMemoriesStored");
        assert_eq!(empty(|it| it.category = Some("fact".into())), "memoryNoMemoriesStored");
        assert_eq!(empty(|it| it.tier = Some(MemoryTier::Hot)), "memoryNoResults");
        assert_eq!(empty(|it| it.pinned = PinFilter::Pinned), "memoryNoResults");
        assert_eq!(empty(|it| it.query = "x".into()), "memoryNoResults");
    }

    #[test]
    fn groups_by_age() {
        let rows = [
            at(row(1, "a"), "2026-09-28"),
            at(row(2, "b"), "2026-09-28"),
            at(row(3, "c"), "2026-09-22"),
            at(row(4, "d"), "2026-09-19"),
            at(row(5, "e"), "2026-08-01"),
            row(6, "undated"),
        ];
        let groups = by_age(&rows.iter().collect::<Vec<_>>(), NOW);
        let groups: Vec<_> = groups.iter().map(|(age, rows)| (*age, ids(rows))).collect();
        assert_eq!(groups, [(Age::Today, vec![1, 2]), (Age::ThisWeek, vec![3]), (Age::ThisMonth, vec![4]), (Age::Earlier, vec![5, 6])]);
    }

    /// M-03
    #[test]
    fn a_click_with_shift_selects_a_range() {
        let after = |from, to, before: &[i64]| {
            let mut selected = before.iter().copied().collect();
            select_range(&[1, 2, 3, 4], from, to, &mut selected);
            selected.sort_unstable();
            selected.into_iter().collect::<Vec<_>>()
        };
        assert_eq!(after(None, 2, &[]), [2]);
        assert!(after(None, 2, &[2]).is_empty());
        assert_eq!(after(Some(4), 2, &[1]), [1, 2, 3, 4]);
        assert_eq!(after(Some(9), 2, &[1]), [1, 2], "the row of the last click is gone");
    }

    #[test]
    fn why_a_memory_was_in_the_prompt() {
        let item = |id, kind: &str, reason: &str, evidence: Option<Vec<String>>| InjectedMemory {
            id: Some(id),
            kind: kind.into(),
            reason: reason.into(),
            evidence,
            ..Default::default()
        };
        let last = [
            item(7, "semantic", "lexical: jwt", None),
            item(1, "goal", "task", None),
            item(8, "semantic", " ", Some(vec!["a".into(), String::new(), "b".into(), "c".into()])),
            item(9, "semantic", "", None),
        ];
        let because = |reason: &str| Some(Text::with("memoryInjectedLastTurnReason", &[("reason", &reason)]));
        assert_eq!(injected_last_turn(7, &last), because("lexical: jwt"));
        assert_eq!(injected_last_turn(8, &last), because("a, b"));
        assert_eq!(injected_last_turn(9, &last), Some(Text::key("memoryInjectedLastTurn")));
        assert_eq!((injected_last_turn(1, &last), injected_last_turn(2, &last)), (None, None));
    }

    #[test]
    fn what_a_row_shows() {
        let id = "aa".repeat(32);
        assert_eq!(recipe_id(&format!("Verified recipe\nrecipe_id: {id}\nmore")), Some(id.as_str()));
        assert_eq!((recipe_id("nope"), recipe_id(&format!("recipe_id: {id}0"))), (None, None));
        let shown = MemoryRow {
            keywords: Some("a, b".into()),
            importance_score: Some(0.5),
            retrieval_count: Some(3),
            source_session_id: Some("0123456789".into()),
            ..row(1, "t")
        };
        assert_eq!(keywords(&shown), ["a", "b"]);
        assert!(keywords(&row(1, "t")).is_empty());
        let lines: Vec<_> = details(&shown, Language::English).into_iter().map(|(label, value)| (label, value.show(Language::English))).collect();
        assert_eq!(lines[0], ("memoryDetailImportance", "0.50".into()));
        assert!(lines[1].1.contains('3'));
        assert_eq!(lines[2..], [("memoryDetailSession", "01234567…".to_string())]);
        crate::text::assert_translated(["memoryDetailCreated", "memoryDetailLastAccessed", "memoryDetailSession"]);
    }

    /// T2
    #[test]
    fn the_form() {
        let form = MemoryForm::remember("  selected fact  ", "draft");
        assert_eq!((form.content.as_str(), form.title.as_str(), form.categories()), ("selected fact", "selected fact", REMEMBER_CATEGORIES.to_vec()));
        let form = MemoryForm::remember(" ", "always use bun\nfor installs");
        assert_eq!((form.title.as_str(), form.content.as_str(), form.can_save()), ("always use bun", "always use bun\nfor installs", true));
        assert!(!MemoryForm::create().can_save());
        assert_eq!(MemoryForm::create().categories(), CATEGORIES);
        let form = MemoryForm::edit(&MemoryRow { category: Some("general".into()), ..row(7, "t") });
        assert_eq!((form.kind, form.categories()[0], form.categories().len()), (FormKind::Edit { id: 7 }, "general", 10));
        crate::text::assert_translated([MemoryForm::create().title_key(), form.title_key(), MemoryForm::remember("", "").title_key()]);
    }

    /// M-03
    #[test]
    fn exports() {
        let now = "2026-09-28T00:00:00.000Z";
        let memory = MemoryRow {
            id: 7,
            title: "t".into(),
            content: "c".into(),
            pinned: true,
            importance_score: Some(0.5),
            tier: Some(MemoryTier::Hot),
            ..Default::default()
        };
        let json: Value = serde_json::from_str(&export(&[&memory], ExportFormat::Json, now).unwrap()).unwrap();
        let expected = json!([{ "id": 7, "title": "t", "content": "c", "importance_score": 0.5, "tier": "hot", "pinned": true }]);
        assert_eq!(json, json!({ "version": "knox-memories-selected-v1", "exported_at": now, "count": 1, "memories": expected }));
        let memory = MemoryRow { id: 7, content: "c".into(), keywords: Some("a,b".into()), created_at: Some("2026-01-01".into()), ..Default::default() };
        assert_eq!(
            export(&[&memory], ExportFormat::Markdown, now).unwrap(),
            format!(
                "# Memories export (1)\n\nExported {now}\n\n## (untitled)\n\n- Category: general · Tier: — · Pin: no\n- Keywords: a,b\n- Created: 2026-01-01\n\nc\n"
            )
        );
    }

    #[test]
    fn every_name_has_a_text() {
        let keys = PinFilter::ALL.map(PinFilter::label_key).into_iter().chain(SortBy::ALL.map(SortBy::label_key));
        let ages = [Age::Today, Age::ThisWeek, Age::ThisMonth, Age::Earlier].map(Age::label_key);
        crate::text::assert_translated(keys.chain(ages).chain(["memoryNoMemoriesStored", "memoryNoResults", "memoryMemoriesFound"]));
        for category in CATEGORIES {
            assert!(matches!(format::category_label(category), Text::Key(..)), "{category}");
        }
    }
}
