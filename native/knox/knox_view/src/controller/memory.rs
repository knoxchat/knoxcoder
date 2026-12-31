// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Memory page (`gui/controller/memory.ts`): its tabs, the overview, the sessions and the graph. The Memories and the
//! Settings tab have their own modules, the Recipes tab is in [`super::recipes`].

mod browser;
mod settings;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use knox_types::protocol::core::*;
use knox_types::protocol::host::{GetMemoryViewUiState, MemoryViewUiState, SaveMemoryViewUiState};
use knox_util::js;

use super::{Controller, LOG, Timer, message};
use crate::memory::sessions::{MIN_SEARCH, matches_of};
use crate::state::memory::MemoryTab;
use crate::text::Text;

/// Rows that a list gets at once.
const PAGE: usize = 50;
/// How far the graph is explored when it does not say how deep it goes.
const EXPLORED_DEPTH: u32 = 3;

const SESSION_SEARCH_DELAY: Duration = Duration::from_millis(350);
const GRAPH_SEARCH_DELAY: Duration = Duration::from_millis(300);

/// The number of the newest load of each list. An answer to an older one comes too late.
#[derive(Default)]
pub(super) struct Work {
    memories: u64,
    graph: u64,
}

/// An answer that the page can do without.
fn known<T>(answer: Result<T>) -> Option<T> {
    answer.inspect_err(|error| LOG.debug(format!("Memory: {error:#}"))).ok()
}

impl Controller {
    /// The page opens on the tab of the last time, and loads all of them (KN-376).
    pub(super) async fn open_memory(self: &Arc<Self>) {
        let saved = known(self.ask(GetMemoryViewUiState {}).await).flatten().and_then(|saved| saved.active_tab_id);
        let tab = saved.as_deref().and_then(MemoryTab::from_id).unwrap_or(MemoryTab::Overview);
        // The user may have clicked one already.
        self.store.update(|state| _ = state.memory.tab.get_or_insert(tab));
        self.load_memory().await;
    }

    /// Loads every tab.
    pub async fn load_memory(self: &Arc<Self>) {
        self.store.update(|state| state.memory.is_loading = true);
        tokio::join!(
            self.load_memory_overview(true),
            self.load_memories(false),
            self.load_memory_sessions(),
            self.load_memory_graph(false),
            self.load_recipes(),
            self.load_memory_config(),
            self.load_recipe_settings(),
            self.load_memory_brain_settings(),
        );
        self.store.update(|state| state.memory.is_loading = false);
    }

    pub fn show_memory_tab(self: &Arc<Self>, tab: MemoryTab) {
        self.store.update(|state| state.memory.tab = Some(tab));
        self.post(SaveMemoryViewUiState { state: MemoryViewUiState { active_tab_id: Some(tab.id().into()) } });
        self.run(|this| async move {
            match tab {
                MemoryTab::Overview => this.load_memory_overview(false).await,
                MemoryTab::Memories => this.load_memories(false).await,
                MemoryTab::Sessions => this.load_memory_sessions().await,
                MemoryTab::Graph => this.load_memory_graph(false).await,
                MemoryTab::Recipes => this.load_recipes().await,
                MemoryTab::Settings => _ = tokio::join!(this.load_memory_config(), this.load_recipe_settings()),
            }
        });
    }

    /// The memory changed: loads the visible tab again, unless that would take away what the user works on.
    pub(super) async fn refresh_memory(self: &Arc<Self>) {
        let (tab, is_blocked) = self.store.read(|state| {
            let browser = &state.memory.browser;
            let is_blocked = state.memory.is_loading || browser.is_busy || browser.selection.is_some() || browser.memories.len() > PAGE;
            (state.memory.tab, is_blocked)
        });
        match tab {
            Some(MemoryTab::Overview) => self.load_memory_overview(false).await,
            Some(MemoryTab::Memories) if !is_blocked => self.load_memories(false).await,
            Some(MemoryTab::Sessions) => self.load_memory_sessions().await,
            Some(MemoryTab::Graph) => self.load_memory_graph(false).await,
            Some(MemoryTab::Recipes) => self.load_recipes().await,
            Some(MemoryTab::Memories | MemoryTab::Settings) | None => {}
        }
    }

    pub async fn load_memory_overview(&self, shows_loading: bool) {
        if shows_loading {
            self.store.update(|state| state.memory.overview.is_loading = true);
        }
        let (dashboard, context, trend, cycle, reviews, retention) = tokio::join!(
            self.ask(BrainDashboardGet {}),
            self.ask(BrainGetEffectiveContext {}),
            self.ask(BrainGetMetricsTrend { hours: Some(24.) }),
            self.ask(BrainGetPhaseStatus {}),
            self.ask(BrainGetReviewDue { limit: Some(8) }),
            self.ask(BrainGetEbbinghausStats {}),
        );
        self.store.update(|state| {
            let overview = &mut state.memory.overview;
            overview.dashboard = known(dashboard);
            (overview.context, overview.trend, overview.cycle) = (known(context), known(trend), known(cycle));
            (overview.reviews, overview.retention) = (known(reviews).map(|due| due.items).unwrap_or_default(), known(retention));
            if shows_loading {
                overview.is_loading = false;
            }
            if let Some(last) = overview.dashboard.as_ref().and_then(|dashboard| dashboard.last_inject.as_ref()) {
                state.memory.last_inject.clone_from(&last.items);
            }
        });
    }

    /// The overview's button. The Settings tab has the one that asks first and counts.
    pub async fn consolidate_memory(&self) {
        let is_running = self.store.update(|state| {
            let is_running = std::mem::replace(&mut state.memory.overview.is_consolidating, true);
            if !is_running {
                state.memory.notice = None;
            }
            is_running
        });
        if is_running {
            return;
        }
        let done = self.ask(BrainConsolidate {}).await;
        let key = if done.is_ok() { "memoryConsolidateResult" } else { "memoryActionFailed" };
        self.store.update(|state| state.memory.notice = Some(Text::key(key)));
        if known(done).is_some() {
            self.load_memory_overview(true).await;
        }
        self.store.update(|state| state.memory.overview.is_consolidating = false);
    }

    pub fn dismiss_memory_notice(&self) {
        self.store.update(|state| state.memory.notice = None);
    }

    pub async fn load_memory_sessions(&self) {
        self.store.update(|state| (state.memory.sessions.is_loading, state.memory.sessions.error) = (true, None));
        let list = known(self.ask(BrainListSessions { limit: Some(100), workspace_directory: None }).await);
        self.store.update(|state| {
            let sessions = &mut state.memory.sessions;
            sessions.is_loading = false;
            match list {
                Some(list) => sessions.list = list,
                None => sessions.error = Some(Text::key("memorySessionHistoryLoadError")),
            }
        });
    }

    /// Filters the sessions, and searches what was said in them.
    pub fn search_memory_sessions(self: &Arc<Self>, query: &str) {
        let is_search = js::len(js::trim(query)) >= MIN_SEARCH;
        self.store.update(|state| {
            let sessions = &mut state.memory.sessions;
            sessions.query = query.into();
            sessions.is_searching = is_search;
            if !is_search {
                sessions.matches.clear();
            }
        });
        if !is_search {
            return self.stop_timer(Timer::MemorySessionSearch);
        }
        self.after(Timer::MemorySessionSearch, SESSION_SEARCH_DELAY, |this| async move { this.search_backlogs().await });
    }

    async fn search_backlogs(&self) {
        let query = self.store.read(|state| state.memory.sessions.query.clone());
        let known_directory = self.workspace();
        let directory = if known_directory.is_empty() { self.resolve_workspace().await } else { known_directory };
        let request = BrainSearchBacklogs {
            query: js::trim(&query).into(),
            limit: Some(30),
            workspace_dir: Some(directory),
            session_ids: None,
            session_id: None,
            date_from: None,
            date_to: None,
            roles: None,
            include_semantic: None,
            include_episodic: None,
        };
        let matches = known(self.ask(request).await).map(|found| matches_of(found.result)).unwrap_or_default();
        self.store.update(|state| {
            let sessions = &mut state.memory.sessions;
            if sessions.query == query {
                (sessions.matches, sessions.is_searching) = (matches, false);
            }
        });
    }

    pub async fn open_memory_session(&self, id: &str) {
        self.store.update(|state| {
            let sessions = &mut state.memory.sessions;
            // Another session's messages below this one's title would mislead.
            if sessions.selected.as_deref() != Some(id) {
                sessions.history = None;
            }
            (sessions.selected, sessions.is_loading_history, sessions.error) = (Some(id.into()), true, None);
        });
        let request = BrainGetSessionHistory { session_id: id.into(), episodic_limit: Some(200), semantic_limit: Some(100) };
        let history = known(self.ask(request).await);
        self.store.update(|state| {
            let sessions = &mut state.memory.sessions;
            if sessions.selected.as_deref() != Some(id) {
                return;
            }
            sessions.is_loading_history = false;
            match history {
                Some(history) => sessions.history = Some(history),
                None => sessions.error = Some(Text::key("memorySessionHistoryLoadError")),
            }
        });
    }

    /// The next message gets what the memory knows of this session.
    pub async fn use_memory_session(&self, id: &str) {
        let done = known(self.ask(BrainUseSessionAsContext { session_id: id.into() }).await).is_some_and(|used| used.ok);
        self.store.update(|state| {
            state.memory.sessions.error = (!done).then(|| Text::key("memorySessionUseAsContextFailed"));
            if done {
                state.memory.notice = Some(Text::key("memorySessionUsedAsContext"));
            }
        });
    }

    /// Deletes the session itself, as the history does.
    pub async fn delete_memory_session(self: &Arc<Self>, id: &str) {
        self.delete_sessions(&[id.into()]).await;
        self.store.update(|state| {
            let sessions = &mut state.memory.sessions;
            if sessions.selected.as_deref() == Some(id) {
                (sessions.selected, sessions.history) = (None, None);
            }
            sessions.list.retain(|session| session.id != id);
        });
        self.load_memory_sessions().await;
    }

    /// `more`: the next page.
    pub async fn load_memory_graph(&self, more: bool) {
        let number = {
            let number = &mut self.work().memory.graph;
            *number += u64::from(!more);
            *number
        };
        let (query, kind, offset) = self.store.update(|state| {
            let graph = &mut state.memory.graph;
            if more {
                graph.is_loading_more = true;
            } else {
                (graph.is_loading, graph.error) = (true, None);
            }
            (js::trim(&graph.query).to_string(), graph.kind.clone(), if more { graph.entities.len() } else { 0 })
        });
        let request =
            BrainListEntities { query: Some(query.clone()).filter(|query| !query.is_empty()), entity_type: kind, limit: Some(PAGE), offset: Some(offset) };
        let entities = async {
            match self.ask(request).await {
                Ok(list) => Ok((list.entities, list.total as usize)),
                Err(error) if more => Err(error),
                Err(error) => {
                    LOG.debug(format!("No list of the graph: {error:#}"));
                    let found = self.ask(BrainSearchEntities { query, entity_type: None, limit: Some(PAGE) }).await?;
                    let total = found.len();
                    Ok((found, total))
                }
            }
        };
        let (stats, entities) = tokio::join!(self.ask(BrainGraphStats {}), entities);
        let is_newest = self.work().memory.graph == number;
        self.store.update(|state| {
            let graph = &mut state.memory.graph;
            if more {
                graph.is_loading_more = false;
            }
            if !is_newest {
                return;
            }
            if !more {
                graph.is_loading = false;
            }
            let (entities, total) = match entities {
                Ok(found) => found,
                Err(error) if more => return LOG.debug(format!("No more of the graph: {error:#}")),
                Err(error) => return graph.error = Some(message(&error)),
            };
            if !more {
                graph.entities.clear();
            }
            for entity in entities {
                if !graph.entities.iter().any(|known| known.id == entity.id) {
                    graph.entities.push(entity);
                }
            }
            (graph.total, graph.has_more, graph.stats) = (total, graph.entities.len() < total, known(stats));
            // The overview counts the same things.
            if let (Some(stats), Some(totals)) = (&graph.stats, state.memory.overview.dashboard.as_mut().and_then(|dashboard| dashboard.stats.as_mut())) {
                (totals.total_entities, totals.total_edges) = (stats.total_entities, stats.total_edges);
            }
        });
    }

    /// Filters what is loaded at once, and asks for the rest a little later.
    pub fn search_memory_graph(self: &Arc<Self>, query: &str) {
        self.store.update(|state| state.memory.graph.query = query.into());
        self.after(Timer::MemoryGraphSearch, GRAPH_SEARCH_DELAY, |this| async move { this.load_memory_graph(false).await });
    }

    /// Only entities of this type; `None`: all of them.
    pub fn filter_memory_graph(self: &Arc<Self>, kind: Option<&str>) {
        self.store.update(|state| state.memory.graph.kind = kind.map(Into::into));
        self.run(|this| async move { this.load_memory_graph(false).await });
    }

    /// Shows the neighbours of an entity. When that fails, those of the last one stay.
    pub async fn explore_memory(&self, id: i64) {
        let depth = self.store.update(|state| {
            let graph = &mut state.memory.graph;
            graph.exploring = Some(id);
            graph.stats.as_ref().and_then(|stats| stats.max_depth).unwrap_or(EXPLORED_DEPTH)
        });
        let found = known(self.ask(BrainExploreGraph { entity_id: id, depth: Some(depth) }).await).and_then(|found| found.result);
        self.store.update(|state| {
            let graph = &mut state.memory.graph;
            // The user may have asked for another one since.
            if graph.exploring == Some(id) {
                (graph.explored, graph.exploring) = (found.or_else(|| graph.explored.take()), None);
            }
        });
    }

    pub fn close_explored_memory(&self) {
        self.store.update(|state| (state.memory.graph.explored, state.memory.graph.exploring) = (None, None));
    }
}
