// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Rows of the `@` picker: files, folders and context providers, how they are matched, ranked and grouped
//! (`knoxGuiInput/mentions.ts`).

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use knox_types::{ContextProviderDescription, ContextProviderType, ContextSubmenuItem};
use knox_util::js;

use super::doc::{ItemKind, Mention, has_scheme};

pub const TOP_LEVEL_LIMIT: usize = 40;
pub const EMPTY_QUERY_FILE_LIMIT: usize = 8;
pub const LIVE_SEARCH_DEBOUNCE_MS: u64 = 150;
pub const LIVE_SEARCH_CAP: usize = 200;
const LIVE_SEARCH_MIN_QUERY: usize = 2;
const LIVE_SEARCH_HIT_THRESHOLD: usize = 8;
const TRUNCATED_ID: &str = "mention-truncated";
const NEW_PROMPT_FILE_ID: &str = "config/newPromptFile";
/// The provider of `.prompt` files. Its rows end with one that creates a file (GP-049).
pub const PROMPT_FILE_PROVIDER: &str = ".prompt file";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlashSource {
    Builtin,
    Prompt,
}

/// A row of the `@`, `/` or `#` picker.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SuggestItem {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub kind: Option<ItemKind>,
    pub query: Option<String>,
    /// `file`, `folder` or the title of a provider.
    pub icon: Option<String>,
    pub provider_type: Option<ContextProviderType>,
    pub provider_category: Option<String>,
    /// The provider whose submenu the row is from.
    pub provider_title: Option<String>,
    pub render_inline_as: Option<String>,
    pub bookmarked: bool,
    pub recent: bool,
    pub slash_source: Option<SlashSource>,
    /// The index behind the row was cut.
    pub truncated: bool,
    pub truncated_count: Option<usize>,
}

impl SuggestItem {
    pub fn is_folder(&self) -> bool {
        self.icon.as_deref() == Some("folder") || self.kind == Some(ItemKind::Folder)
    }

    pub fn is_path(&self) -> bool {
        self.is_folder() || self.icon.as_deref() == Some("file") || self.kind == Some(ItemKind::File)
    }

    /// The row has a button that opens the file.
    pub fn is_openable(&self) -> bool {
        !matches!(self.kind, Some(ItemKind::ContextProvider | ItemKind::SlashCommand)) && self.is_path()
    }

    /// The note that the index was cut. It cannot be picked.
    pub fn is_note(&self) -> bool {
        self.id == TRUNCATED_ID
    }

    fn key(&self) -> &str {
        if self.id.is_empty() { &self.label } else { &self.id }
    }

    fn selection_key(&self) -> &str {
        [self.id.as_str(), self.query.as_deref().unwrap_or_default()].into_iter().find(|key| !key.is_empty()).unwrap_or(&self.label)
    }

    pub fn new_prompt_file(title: String, description: String) -> Self {
        Self { id: NEW_PROMPT_FILE_ID.into(), label: title, description: Some(description), kind: Some(ItemKind::Action), ..Default::default() }
    }

    pub fn is_new_prompt_file(&self) -> bool {
        self.id == NEW_PROMPT_FILE_ID && self.kind == Some(ItemKind::Action)
    }

    pub fn truncated_note(count: usize) -> Self {
        Self { id: TRUNCATED_ID.into(), kind: Some(ItemKind::Action), truncated: true, truncated_count: Some(count), ..Default::default() }
    }
}

impl From<&ContextProviderDescription> for SuggestItem {
    fn from(provider: &ContextProviderDescription) -> Self {
        Self {
            id: provider.title.clone(),
            label: display_title(provider).into(),
            description: Some(provider.description.clone()).filter(|text| !text.is_empty()),
            kind: Some(ItemKind::ContextProvider),
            provider_type: Some(provider.kind),
            render_inline_as: provider.render_inline_as.clone(),
            icon: Some(provider.title.clone()),
            provider_category: provider.category.clone(),
            ..Default::default()
        }
    }
}

fn display_title(provider: &ContextProviderDescription) -> &str {
    if provider.display_title.is_empty() { &provider.title } else { &provider.display_title }
}

/// `fileHitToSuggestItem`.
pub fn file_item(hit: &ContextSubmenuItem) -> SuggestItem {
    let folder = hit.icon.as_deref() == Some("folder");
    SuggestItem {
        id: hit.id.clone(),
        label: hit.title.clone(),
        description: Some(hit.description.clone()),
        kind: Some(if folder { ItemKind::Folder } else { ItemKind::File }),
        query: Some(hit.id.clone()),
        icon: Some(if folder { "folder" } else { "file" }.into()),
        truncated: hit.metadata.as_ref().is_some_and(|metadata| metadata.get("truncated") == Some(&serde_json::Value::Bool(true))),
        ..Default::default()
    }
}

/// `submenuHitToSuggestItem`: rows of other providers (prompt files, repo maps) keep the provider's kind of chip.
pub fn submenu_item(hit: &ContextSubmenuItem, provider: &str) -> SuggestItem {
    let mut item = file_item(hit);
    item.provider_title = Some(provider.into());
    if provider != "file" && !item.is_folder() {
        item.kind = Some(ItemKind::from(provider.to_string()));
        item.icon = hit.icon.clone();
    }
    item
}

pub fn provider_matches(provider: &ContextProviderDescription, query: &str) -> bool {
    let query = query.to_lowercase();
    let matches = |title: &str| {
        let title = title.to_lowercase();
        query.starts_with(&title) || title.contains(&query)
    };
    query.is_empty() || matches(&provider.title) || matches(display_title(provider))
}

fn dedupe(items: impl Iterator<Item = SuggestItem>, limit: usize) -> Vec<SuggestItem> {
    let mut seen = HashSet::new();
    items.filter(|item| seen.insert(item.key().to_string())).take(limit).collect()
}

/// `buildTopLevelMentionItems`: files first, then the providers, of which `file` is the first and integrations the last.
pub fn top_level_items(query: &str, providers: &[ContextProviderDescription], files: &[SuggestItem]) -> Vec<SuggestItem> {
    let query = js::trim(query);
    let mut matches: Vec<SuggestItem> = providers.iter().filter(|provider| provider_matches(provider, query)).map(SuggestItem::from).collect();
    matches.sort_by_key(|item| if item.id == "file" { 0 } else { 1 + u8::from(item.provider_category.as_deref() == Some("integration")) });
    let cap = if query.is_empty() { EMPTY_QUERY_FILE_LIMIT } else { TOP_LEVEL_LIMIT.saturating_sub(matches.len()) };
    dedupe(files.iter().take(cap).cloned().chain(matches), TOP_LEVEL_LIMIT)
}

/// A titled part of a picker; `label` is a key of [`crate::TEXTS`].
#[derive(Clone, Debug, PartialEq)]
pub struct Section<'a> {
    pub id: SectionId,
    pub items: Vec<&'a SuggestItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectionId {
    Open,
    Files,
    Folders,
    Providers,
    Other,
    Bookmarked,
    Recent,
    Commands,
    Prompts,
}

impl SectionId {
    /// Its title in [`crate::TEXTS`].
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Open => "mentionSectionOpen",
            Self::Files => "mentionSectionFiles",
            Self::Folders => "mentionSectionFolders",
            Self::Providers => "mentionSectionProviders",
            Self::Other => "mentionSectionOther",
            Self::Bookmarked => "slashSectionBookmarked",
            Self::Recent => "slashSectionRecent",
            Self::Commands => "slashSectionCommands",
            Self::Prompts => "slashSectionPrompts",
        }
    }
}

/// Puts the rows in the sections of `order`, without empty ones.
pub(super) fn sections<'a>(items: &'a [SuggestItem], order: &[SectionId], section: impl Fn(&SuggestItem) -> SectionId) -> Vec<Section<'a>> {
    let rows: Vec<(SectionId, &SuggestItem)> = items.iter().filter(|item| !item.is_note()).map(|item| (section(item), item)).collect();
    let part = |id: SectionId| Section { id, items: rows.iter().filter(|(of, _)| *of == id).map(|(_, item)| *item).collect() };
    order.iter().map(|id| part(*id)).filter(|section| !section.items.is_empty()).collect()
}

pub fn group_mentions<'a>(items: &'a [SuggestItem], query: &str, in_submenu: bool) -> Vec<Section<'a>> {
    use SectionId::*;
    let open = js::trim(query).is_empty() && !in_submenu;
    let section = |item: &SuggestItem| {
        if item.kind == Some(ItemKind::ContextProvider) {
            Providers
        } else if item.is_path() && open {
            Open
        } else if item.is_folder() {
            Folders
        } else if item.is_path() {
            Files
        } else {
            Other
        }
    };
    let order: &[SectionId] = if in_submenu {
        &[Files, Folders, Other]
    } else if open {
        &[Open, Providers, Other]
    } else {
        &[Files, Folders, Providers, Other]
    };
    sections(items, order, section)
}

pub fn shows_mention_headers(sections: &[Section], in_submenu: bool) -> bool {
    let labeled = sections.iter().filter(|section| section.id != SectionId::Other).count();
    labeled > usize::from(in_submenu)
}

/// A search on disk is worth it when the index gave few paths.
pub fn should_search_live(query: &str, existing: &[SuggestItem]) -> bool {
    if js::len(js::trim(query)) < LIVE_SEARCH_MIN_QUERY {
        return false;
    }
    let mut selectable = existing.iter().filter(|item| item.kind != Some(ItemKind::Action)).peekable();
    if selectable.peek().is_some() && selectable.all(|item| item.kind == Some(ItemKind::SlashCommand)) {
        return false;
    }
    existing.iter().filter(|item| item.is_path()).count() < LIVE_SEARCH_HIT_THRESHOLD
}

pub fn merge_live_items(existing: &mut Vec<SuggestItem>, live: Vec<SuggestItem>) {
    let mut seen: HashSet<String> = existing.iter().map(|item| item.key().to_string()).collect();
    existing.extend(live.into_iter().filter(|item| !item.key().is_empty() && seen.insert(item.key().to_string())));
}

/// `splitCamelCaseAndNonAlphaNumeric`, in lower case.
fn words(text: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut previous = ' ';
    for c in text.chars() {
        let new_hump = c.is_ascii_uppercase() && (previous.is_ascii_lowercase() || previous.is_ascii_digit());
        if new_hump || !c.is_ascii_alphanumeric() {
            words.push(String::new());
        }
        if c.is_ascii_alphanumeric()
            && let Some(word) = words.last_mut()
        {
            word.push(c.to_ascii_lowercase());
        }
        previous = c;
    }
    words.retain(|word| !word.is_empty());
    words
}

fn normalize(text: &str) -> String {
    text.to_lowercase().replace('\\', "/")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathMatch {
    Substring,
    /// `src/ma` finds `src/lib/main.rs`.
    Segments,
}

fn match_path(path: &str, query: &str) -> Option<PathMatch> {
    let (path, query) = (normalize(path), normalize(query));
    if query.is_empty() {
        return None;
    }
    if path.contains(&query) {
        return Some(PathMatch::Substring);
    }
    if !query.contains('/') {
        return None;
    }
    let mut rest = path.as_str();
    for part in query.split('/').filter(|part| !part.is_empty()) {
        rest = &rest[rest.find(part)? + part.len()..];
    }
    Some(PathMatch::Segments)
}

fn word_matches(title: &str, query: &str) -> bool {
    let query = normalize(query);
    words(title).iter().any(|word| word.starts_with(&query))
}

pub fn item_matches(item: &SuggestItem, query: &str) -> bool {
    let query = js::trim(query);
    query.is_empty()
        || normalize(&item.label).contains(&normalize(query))
        || word_matches(&item.label, query)
        || match_path(item.description.as_deref().unwrap_or_default(), query).is_some()
}

fn score(item: &SuggestItem, query: &str, open_files: &[String]) -> i64 {
    let open = if open_files.contains(&item.id) { 1_000_000 } else { 0 };
    let path = item.description.as_deref().unwrap_or_default();
    let length = js::len(path).min(200) as i64;
    let query = js::trim(query);
    if query.is_empty() {
        return open - length;
    }
    let (title, needle) = (normalize(&item.label), normalize(query));
    let name = if title == needle {
        100_000
    } else if title.starts_with(&needle) {
        50_000
    } else if word_matches(&item.label, query) {
        25_000
    } else {
        0
    };
    let path = match match_path(path, query) {
        Some(PathMatch::Substring) => 10_000,
        Some(PathMatch::Segments) => 5_000,
        None => 0,
    };
    open + name + path - length
}

/// Open files first, then the exact name, a prefix or word of it, and the path; files before folders on a tie, then
/// shorter paths.
pub fn rank_mentions(mut items: Vec<SuggestItem>, query: &str, open_files: &[String]) -> Vec<SuggestItem> {
    items.sort_by_cached_key(|item| {
        let length = js::len(item.description.as_deref().unwrap_or_default());
        RankKey(-score(item, query, open_files), item.is_folder(), length, item.label.clone())
    });
    items
}

#[derive(PartialEq, Eq)]
struct RankKey(i64, bool, usize, String);

impl Ord for RankKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.0, self.1, self.2).cmp(&(other.0, other.1, other.2)).then_with(|| js::locale_compare(&self.3, &other.3))
    }
}

impl PartialOrd for RankKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// The path of a URI, as text: escapes stay.
fn uri_path(uri: &str) -> String {
    let path = if has_scheme(uri) { uri.split_once("://").map_or("", |(_, rest)| rest.find('/').map_or("", |at| &rest[at..])) } else { uri };
    path.replace('\\', "/")
}

/// The path below the first folder of `dirs` that has it, else the name.
fn relative_path(uri: &str, dirs: &[String]) -> String {
    let path = uri_path(uri);
    let below = dirs.iter().find_map(|dir| {
        let dir = uri_path(dir);
        let dir = dir.trim_end_matches('/');
        if dir.is_empty() { None } else { path.strip_prefix(dir)?.strip_prefix('/') }
    });
    below.unwrap_or_else(|| super::doc::base_name(&path)).to_string()
}

/// `getLastNUriRelativePathParts`: the last `n` parts of the path in the workspace.
pub fn last_path_parts(uri: &str, dirs: &[String], n: usize) -> String {
    let path = relative_path(uri, dirs);
    let parts: Vec<&str> = path.split('/').collect();
    parts[parts.len().saturating_sub(n)..].join("/")
}

/// The shortest end of each path that no other path has.
fn unique_paths(uris: &[String], dirs: &[String]) -> Vec<String> {
    let suffixes: Vec<Vec<String>> = uris
        .iter()
        .map(|uri| {
            let path = relative_path(uri, dirs);
            let starts = path.rmatch_indices('/').map(|(at, _)| at + 1).chain([0]);
            starts.map(|start| path[start..].to_string()).collect()
        })
        .collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for suffix in suffixes.iter().flatten() {
        *counts.entry(suffix).or_default() += 1;
    }
    let shortest = |of: &Vec<String>| of.iter().find(|suffix| counts[suffix.as_str()] == 1).or(of.last()).cloned().unwrap_or_default();
    suffixes.iter().map(shortest).collect()
}

pub fn open_file_items(uris: &[String], dirs: &[String]) -> Vec<SuggestItem> {
    let item = |(uri, path): (&String, String)| SuggestItem {
        id: uri.clone(),
        label: Some(super::doc::base_name(&uri_path(uri)).to_string()).filter(|name| !name.is_empty()).unwrap_or_else(|| uri.clone()),
        description: Some(path),
        kind: Some(ItemKind::File),
        query: Some(uri.clone()),
        icon: Some("file".into()),
        ..Default::default()
    };
    uris.iter().zip(unique_paths(uris, dirs)).map(item).collect()
}

/// Adds the open files that match and are not among `rows`.
pub fn add_open_files(rows: &mut Vec<SuggestItem>, open_files: &[SuggestItem], query: &str) {
    let extras: Vec<_> = open_files.iter().filter(|open| rows.iter().all(|row| row.id != open.id) && item_matches(open, query)).cloned().collect();
    rows.extend(extras);
}

/// Where the row that was selected is after the list changed underneath it.
pub fn keep_selection(items: &[SuggestItem], previous: &[SuggestItem], selected: usize) -> usize {
    let Some(previous) = previous.get(selected) else { return 0 };
    items.iter().position(|item| item.selection_key() == previous.selection_key()).unwrap_or(0)
}

/// `retainMentionItemsWhileLoading`: the last rows stay while others are fetched, so that the panel does not blink.
pub fn shown_while_loading<'a>(items: &'a [SuggestItem], previous: &'a [SuggestItem], loading: bool) -> &'a [SuggestItem] {
    if loading && items.iter().all(SuggestItem::is_note) && !previous.is_empty() { previous } else { items }
}

/// How many entries the cut index has, if it was cut.
pub fn truncated_count(items: &[SuggestItem]) -> Option<usize> {
    items.iter().find(|item| item.truncated).map(|item| item.truncated_count.unwrap_or(10_000))
}

impl Mention {
    pub fn is_folder(&self) -> bool {
        self.item_type == Some(ItemKind::Folder) || self.icon.as_deref() == Some("folder")
    }

    /// What a click on the chip opens: file and folder chips only.
    pub fn open_uri(&self) -> Option<&str> {
        let is_path = self.is_folder() || self.item_type == Some(ItemKind::File) || self.icon.as_deref() == Some("file");
        let uri = self.query.as_deref().filter(|query| !query.is_empty()).unwrap_or(&self.id);
        Some(js::trim(uri)).filter(|uri| is_path && !uri.is_empty())
    }

    pub fn tooltip(&self) -> Option<String> {
        if let Some(description) = self.description.as_deref().map(js::trim).filter(|text| !text.is_empty()) {
            return Some(description.into());
        }
        let uri = self.open_uri()?;
        Some(uri_path(uri)).filter(|path| !path.is_empty()).or_else(|| Some(uri.into()))
    }
}

/// The part of `text` that `query` matched, to highlight it.
pub fn matched_range(text: &str, query: &str) -> Option<Range<usize>> {
    let needle = js::trim(query).to_lowercase();
    if needle.is_empty() {
        return None;
    }
    text.char_indices().find_map(|(start, _)| {
        let mut lower = String::new();
        for (at, c) in text[start..].char_indices() {
            lower.extend(c.to_lowercase());
            if lower.len() >= needle.len() {
                return lower.starts_with(&needle).then_some(start..start + at + c.len_utf8());
            }
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(label: &str, path: &str, icon: &str) -> SuggestItem {
        submenu_item(
            &ContextSubmenuItem { id: format!("file:///w/{path}"), title: label.into(), description: path.into(), icon: Some(icon.into()), metadata: None },
            "file",
        )
    }

    fn labels(items: &[SuggestItem]) -> Vec<&str> {
        items.iter().map(|item| item.label.as_str()).collect()
    }

    #[test]
    fn hits_become_rows() {
        let hit = ContextSubmenuItem {
            id: "p.prompt".into(),
            title: "p".into(),
            icon: None,
            metadata: Some(serde_json::json!({"truncated": true})),
            ..Default::default()
        };
        let row = submenu_item(&hit, "prompt-files");
        assert_eq!((row.kind, row.icon, row.truncated), (Some(ItemKind::Provider("prompt-files".into())), None, true));
        let folder = item("src", "src", "folder");
        assert!(folder.is_folder() && folder.is_openable() && folder.kind == Some(ItemKind::Folder));
    }

    #[test]
    fn words_split_at_humps_and_punctuation() {
        assert_eq!(words("knoxGuiState2Test.ts"), ["knox", "gui", "state2", "test", "ts"]);
        assert_eq!(words("--"), Vec::<String>::new());
    }

    #[test]
    fn rows_match_by_name_word_and_path() {
        let row = item("agentLoop.ts", "src/core/agent/agentLoop.ts", "file");
        for (query, matches) in
            [("", true), ("loop", true), ("AGENT", true), ("core/agent", true), ("src/loop", true), ("src\\core", true), ("loops", false), ("x/loop", false)]
        {
            assert_eq!(item_matches(&row, query), matches, "{query}");
        }
    }

    #[test]
    fn open_files_exact_names_and_files_come_first() {
        let rows = vec![
            item("main", "main", "folder"),
            item("domain.rs", "domain.rs", "file"),
            item("main.rs", "very/long/path/main.rs", "file"),
            item("main.rs", "main.rs", "file"),
            item("x.rs", "main/x.rs", "file"),
        ];
        assert_eq!(
            rank_mentions(rows.clone(), "main", &["file:///w/main/x.rs".into()]).iter().map(|row| row.description.as_deref().unwrap()).collect::<Vec<_>>(),
            ["main/x.rs", "main", "main.rs", "very/long/path/main.rs", "domain.rs"]
        );
    }

    #[test]
    fn open_files_get_the_shortest_unique_path() {
        let uris = ["file:///w/a/mod.rs", "file:///w/b/mod.rs", "file:///w/lib.rs", "file:///other/x.rs"].map(String::from);
        let items = open_file_items(&uris, &["file:///w/".into()]);
        assert_eq!(items.iter().map(|item| item.description.as_deref().unwrap()).collect::<Vec<_>>(), ["a/mod.rs", "b/mod.rs", "lib.rs", "x.rs"]);
        assert_eq!(last_path_parts("file:///w/a/b/c.rs", &["file:///w".into()], 2), "b/c.rs");
    }

    #[test]
    fn sections_follow_the_query() {
        let provider = ContextProviderDescription {
            title: "diff".into(),
            display_title: "Git Diff".into(),
            description: String::new(),
            render_inline_as: None,
            kind: ContextProviderType::Normal,
            category: None,
        };
        let items = vec![item("a.ts", "a.ts", "file"), item("src", "src", "folder"), SuggestItem::from(&provider), SuggestItem::truncated_note(9)];
        let ids = |query: &str, submenu| group_mentions(&items, query, submenu).iter().map(|section| (section.id, section.items.len())).collect::<Vec<_>>();
        assert_eq!(ids("", false), [(SectionId::Open, 2), (SectionId::Providers, 1)]);
        assert_eq!(ids("a", false), [(SectionId::Files, 1), (SectionId::Folders, 1), (SectionId::Providers, 1)]);
        assert_eq!(ids("", true), [(SectionId::Files, 1), (SectionId::Folders, 1)]);
        assert!(shows_mention_headers(&group_mentions(&items, "", true), true));
        assert!(!shows_mention_headers(&group_mentions(&items[..1], "", true), true));
        assert_eq!(truncated_count(&items), Some(9));
    }

    #[test]
    fn a_search_on_disk_runs_for_few_hits() {
        let few = vec![item("a.ts", "a.ts", "file")];
        let many: Vec<_> = (0..8).map(|n| item("a.ts", &format!("{n}/a.ts"), "file")).collect();
        assert!(should_search_live("ab", &few) && should_search_live("ab", &[]));
        assert!(!should_search_live("a", &few) && !should_search_live("ab", &many));
        let mut merged = few.clone();
        merge_live_items(&mut merged, vec![few[0].clone(), item("b.ts", "b.ts", "file")]);
        assert_eq!(labels(&merged), ["a.ts", "b.ts"]);
    }

    #[test]
    fn the_selection_follows_its_row() {
        let (a, b) = (item("a", "a", "file"), item("b", "b", "file"));
        assert_eq!(keep_selection(&[b.clone(), a.clone()], &[a.clone(), b.clone()], 0), 1);
        assert_eq!(keep_selection(std::slice::from_ref(&b), &[a, b.clone()], 0), 0);
        assert_eq!(matched_range("SnakeGame.rs", " game "), Some(5..9));
        assert_eq!(matched_range("İx", "x"), Some(2..3));
    }

    #[test]
    fn chips_open_files_only() {
        let file = Mention { id: "file:///w/a%20b.ts".into(), label: "a b.ts".into(), item_type: Some(ItemKind::File), ..Default::default() };
        assert_eq!((file.open_uri(), file.tooltip().as_deref()), (Some("file:///w/a%20b.ts"), Some("/w/a%20b.ts")));
        let diff = Mention { id: "diff".into(), item_type: Some(ItemKind::ContextProvider), ..Default::default() };
        assert_eq!((diff.open_uri(), diff.tooltip()), (None, None));
    }
}
