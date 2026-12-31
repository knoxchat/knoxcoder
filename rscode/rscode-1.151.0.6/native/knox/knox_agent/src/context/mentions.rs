// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files and folders that `@` offers (MN-01, MN-04, MN-13): the submenus of `@file` and `@repo-map`, and the search for each
//! keystroke (`context/searchWorkspaceMentions.ts`). One walk of the workspace serves all three for a few seconds.

use anyhow::Result;
use knox_config::walk::{self, Entry};
use knox_types::{ContextSubmenuItem, Ide};
use knox_util::{js, uri};
use serde_json::json;
use std::cmp::{Ordering, Reverse};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::OnceCell;
use tokio::task::spawn_blocking;
use tokio::time::Instant;

/// Files of a workspace folder, and also the entries among which its folders are looked for.
const MAX_WALKED: usize = 10_000;
const MAX_SUBMENU_ITEMS: usize = 10_000;
/// Hits of a search.
pub const MAX_HITS: usize = 200;
/// A new file appears after this time.
const FRESH: Duration = Duration::from_secs(10);

/// A file or folder with what a search compares.
struct Mention {
    uri: String,
    is_dir: bool,
    title: String,
    /// The shortest end of the path that no other entry has.
    path: String,
    lower_title: String,
    lower_path: String,
}

impl Mention {
    fn item(&self) -> ContextSubmenuItem {
        ContextSubmenuItem {
            id: self.uri.clone(),
            title: self.title.clone(),
            description: self.path.clone(),
            icon: Some(if self.is_dir { "folder" } else { "file" }.into()),
            metadata: None,
        }
    }
}

fn describe(entries: Vec<Entry>, dirs: &[String]) -> Result<Vec<Mention>> {
    let uris: Vec<String> = entries.iter().map(|entry| entry.uri.clone()).collect();
    let paths = uri::shortest_unique_paths(&uris, dirs)?;
    let mention = |(Entry { uri, is_dir }, path): (Entry, String)| {
        let title = uri::basename(&uri);
        Mention { lower_title: title.to_lowercase(), lower_path: path.to_lowercase(), uri, is_dir, title, path }
    };
    Ok(entries.into_iter().zip(paths).map(mention).collect())
}

/// What a walk found: the files of all workspace folders, then their folders.
struct Listing {
    dirs: Vec<String>,
    entries: Vec<Entry>,
    /// The same entries, made for the first search.
    mentions: OnceCell<Arc<Vec<Mention>>>,
}

impl Listing {
    async fn walk(ide: &dyn Ide, dirs: Vec<String>) -> Self {
        let (mut files, mut folders) = (Vec::new(), Vec::new());
        // Twice the number, so that folders do not take the place of files.
        let options = walk::Options { with_dirs: true, max_entries: 2 * MAX_WALKED, workspace_dirs: &dirs, ..Default::default() };
        for dir in &dirs {
            let entries = walk::entries(ide, dir, options).await;
            folders.extend(entries.iter().take(MAX_WALKED).filter(|entry| entry.is_dir).cloned());
            files.extend(entries.into_iter().filter(|entry| !entry.is_dir).take(MAX_WALKED));
        }
        files.append(&mut folders);
        Self { dirs, entries: files, mentions: OnceCell::new() }
    }

    async fn mentions(self: &Arc<Self>) -> Result<Arc<Vec<Mention>>> {
        let make = async || {
            let listing = Arc::clone(self);
            anyhow::Ok(Arc::new(spawn_blocking(move || describe(listing.entries.clone(), &listing.dirs)).await??))
        };
        self.mentions.get_or_try_init(make).await.cloned()
    }
}

/// A walk that is running or done, with the time it ended.
type Walk = OnceCell<(Instant, Arc<Listing>)>;

/// The last walk. Requests that come while it runs wait for it and do not start another one.
#[derive(Default)]
pub struct Mentions(Mutex<Option<(Vec<String>, Arc<Walk>)>>);

impl Mentions {
    async fn listing(&self, ide: &dyn Ide) -> Result<Arc<Listing>> {
        let dirs = ide.workspace_dirs().await?;
        let walk = {
            let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            match &*last {
                Some((of, walk)) if *of == dirs && walk.get().is_none_or(|(ended, _)| ended.elapsed() < FRESH) => Arc::clone(walk),
                _ => Arc::clone(&last.insert((dirs.clone(), Arc::default())).1),
            }
        };
        let (_, listing) = walk
            .get_or_init(async || {
                let listing = Listing::walk(ide, dirs).await;
                (Instant::now(), Arc::new(listing))
            })
            .await;
        Ok(Arc::clone(listing))
    }

    /// `searchWorkspaceMentions`: files and folders with the query in their name or path, the best first. For fewer than two characters
    /// there is no answer.
    pub async fn search(&self, ide: &dyn Ide, query: &str, limit: usize) -> Result<Vec<ContextSubmenuItem>> {
        let query = js::trim(query).to_lowercase();
        if js::len(&query) < 2 {
            return Ok(Vec::new());
        }
        let mentions = self.listing(ide).await?.mentions().await?;
        spawn_blocking(move || Ok(best(&mentions, &query, limit).into_iter().map(Mention::item).collect())).await?
    }

    /// The submenu of `@file`: the entries nearest to the root first.
    pub async fn files_and_folders(&self, ide: &dyn Ide) -> Result<Vec<ContextSubmenuItem>> {
        let listing = self.listing(ide).await?;
        let items = move || {
            let mut entries = listing.entries.clone();
            let is_cut = entries.len() > MAX_SUBMENU_ITEMS;
            entries.sort_by_cached_key(|entry| (depth(&entry.uri), Collated(entry.uri.clone())));
            entries.truncate(MAX_SUBMENU_ITEMS);
            let metadata = is_cut.then(|| json!({ "truncated": true, "truncatedCount": MAX_SUBMENU_ITEMS }));
            let items = describe(entries, &listing.dirs)?;
            Ok(items.iter().map(|mention| ContextSubmenuItem { metadata: metadata.clone(), ..mention.item() }).collect())
        };
        spawn_blocking(items).await?
    }

    /// The folders, for `@repo-map`.
    pub async fn folders(&self, ide: &dyn Ide) -> Result<Vec<ContextSubmenuItem>> {
        let listing = self.listing(ide).await?;
        let items = move || {
            let folders = listing.entries.iter().filter(|entry| entry.is_dir).cloned().collect();
            Ok(describe(folders, &listing.dirs)?.iter().map(Mention::item).collect())
        };
        spawn_blocking(items).await?
    }
}

fn depth(uri: &str) -> usize {
    uri::clean_path(uri).split('/').filter(|part| !part.is_empty()).count()
}

/// Sorts as people read.
#[derive(PartialEq, Eq)]
struct Collated(String);

impl Ord for Collated {
    fn cmp(&self, other: &Self) -> Ordering {
        js::locale_compare(&self.0, &other.0)
    }
}

impl PartialOrd for Collated {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `rankLiveMentionHits`: the exact name, then names that begin with the query, then short names. `query` is in lower case.
fn best<'a>(mentions: &'a [Mention], query: &str, limit: usize) -> Vec<&'a Mention> {
    let hits = mentions.iter().filter(|mention| mention.lower_title.contains(query) || mention.lower_path.contains(query));
    let rank = |mention: &&Mention| (Reverse(mention.lower_title == query), Reverse(mention.lower_title.starts_with(query)), js::len(&mention.lower_title));
    let mut hits: Vec<_> = hits.map(|mention| (rank(&mention), mention)).collect();
    // Comparing names is slow, so only those that can be shown are sorted by it.
    hits.sort_by_key(|(rank, _)| *rank);
    if let Some(last) = limit.checked_sub(1).and_then(|last| hits.get(last)).map(|(rank, _)| *rank) {
        hits.truncate(hits.partition_point(|(rank, _)| *rank <= last));
    }
    hits.sort_by(|(a, one), (b, other)| a.cmp(b).then_with(|| js::locale_compare(&one.title, &other.title)));
    hits.into_iter().take(limit).map(|(_, mention)| mention).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testing::World;
    use crate::testing::fixture;
    use knox_util::fs_ide::FileSystemIde;
    use knox_util::testing::TempDir;
    use serde_json::Value;

    #[tokio::test]
    async fn hits_are_those_of_2_x() {
        let ide = World::named("app").ide();
        let mentions = Mentions::default();
        for case in fixture::<Value>("context.json")["mentions"].as_array().unwrap() {
            let limit = case["limit"].as_u64().map_or(MAX_HITS, |limit| limit as usize);
            let hits = mentions.search(&*ide, case["query"].as_str().unwrap(), limit).await.unwrap();
            assert_eq!(serde_json::to_value(hits).unwrap(), case["items"], "{}", case["query"]);
        }
        let listed = ide.0.listed_folders();
        assert_eq!(listed.iter().filter(|folder| *folder == "src").count(), 1, "one walk for all queries: {listed:?}");
    }

    #[test]
    fn names_are_better_than_paths() {
        let entry = |name: &str| Entry { uri: format!("file:///ws/{name}"), is_dir: false };
        let mentions = describe(vec![entry("lib/score.ts"), entry("core/core.ts"), entry("core/a.ts")], &["file:///ws".into()]).unwrap();
        let titles: Vec<&str> = best(&mentions, "core.ts", 9).iter().map(|mention| mention.title.as_str()).collect();
        assert_eq!(titles, ["core.ts", "score.ts"]);
        assert_eq!(best(&mentions, "core", 1).len(), 1);
        assert!(best(&mentions, "core", 0).is_empty() && best(&mentions, "zzz", 9).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_file_appears_after_a_while() {
        let ide = World::named("app").ide();
        let mentions = Mentions::default();
        let find = async || mentions.search(&*ide, "brand-new", MAX_HITS).await.unwrap().len();
        assert_eq!(find().await, 0);
        ide.0.put("brand-new-xyz.ts", "");
        assert_eq!(find().await, 0);
        tokio::time::advance(FRESH).await;
        assert_eq!(find().await, 1);
    }

    #[tokio::test]
    async fn requests_at_the_same_time_share_a_walk() {
        let ide = World::named("app").ide();
        let mentions = Mentions::default();
        let (hits, files, folders) = tokio::join!(mentions.search(&*ide, "app", 9), mentions.files_and_folders(&*ide), mentions.folders(&*ide));
        assert!(!hits.unwrap().is_empty() && !files.unwrap().is_empty() && !folders.unwrap().is_empty());
        assert_eq!(ide.0.listed_folders().iter().filter(|folder| folder.is_empty()).count(), 1);
        // A request that was given up leaves the walk to the next one.
        let mentions = Mentions::default();
        drop(tokio::time::timeout(Duration::ZERO, mentions.folders(&*ide)).await);
        assert_eq!(mentions.folders(&*ide).await.unwrap().len(), 6);
    }

    #[tokio::test]
    async fn a_large_workspace_shows_what_is_near_the_root() {
        let files: serde_json::Map<String, Value> =
            (0..MAX_WALKED + 5).map(|i| (format!("a/deep/{i}.ts"), json!(""))).chain([("z.ts".to_string(), json!(""))]).collect();
        let ide = World::of_files(&Value::Object(files)).ide();
        let items = Mentions::default().files_and_folders(&*ide).await.unwrap();
        assert_eq!(items.len(), MAX_SUBMENU_ITEMS);
        assert_eq!(items.iter().take(3).map(|item| item.description.as_str()).collect::<Vec<_>>(), ["a", "deep", "0.ts"]);
        assert_eq!(items[0].metadata, Some(json!({ "truncated": true, "truncatedCount": 10_000 })));
    }

    /// `cargo test --release -p knox_agent -- --ignored --nocapture fifty_thousand`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "a measurement"]
    async fn fifty_thousand_files() {
        let dir = TempDir::new("mentions-scale");
        for i in 0..50_000 {
            let file = dir.path().join(format!("pkg{}/src/mod{}/file_{i}.ts", i % 50, i % 1000));
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        let ide = FileSystemIde::new(uri::from_path(dir.path()));
        let mentions = Mentions::default();
        for query in ["file_49", "file_49", "ts", "mod7", "zzz"] {
            let start = std::time::Instant::now();
            let hits = mentions.search(&ide, query, MAX_HITS).await.unwrap().len();
            println!("{query}: {hits} hits in {:?}", start.elapsed());
        }
        let start = std::time::Instant::now();
        println!("submenu: {} items in {:?}", mentions.files_and_folders(&ide).await.unwrap().len(), start.elapsed());
    }
}
