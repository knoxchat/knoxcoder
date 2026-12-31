// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Memories tab: loading, the selection, and every change that the user makes to a memory.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use indexmap::IndexSet;
use knox_types::protocol::brain::{MemoryRow, MemoryTier};
use knox_types::protocol::core::*;
use knox_util::{clock, js};

use super::super::{Controller, LOG, Timer};
use super::{PAGE, known};
use crate::memory::browse::{self, ExportFormat, FormKind, MemoryFilter, MemoryForm};
use crate::state::memory::{BrowserState, Deletion, Selected};
use crate::text::Text;

const SEARCH_DELAY: Duration = Duration::from_millis(300);
const ERROR_TIME: Duration = Duration::from_secs(5);
const NOTICE_TIME: Duration = Duration::from_secs(4);

/// How much a memory counts that the user wrote.
const WRITTEN_IMPORTANCE: f64 = 0.85;

/// What the user is told about a change.
enum Outcome {
    Silent,
    Notice(Text),
    Error(Text),
}

impl BrowserState {
    fn clear_selection(&mut self) {
        self.last_clicked = None;
        if let Some(selection) = &mut self.selection {
            selection.clear();
        }
    }

    fn remove(&mut self, ids: &[i64]) {
        Arc::make_mut(&mut self.memories).retain(|row| !ids.contains(&row.id));
        if let Some(selection) = &mut self.selection {
            selection.retain(|id| !ids.contains(id));
        }
    }
}

impl Controller {
    /// `more`: the next page.
    pub async fn load_memories(self: &Arc<Self>, more: bool) {
        let number = {
            let number = &mut self.work().memory.memories;
            *number += u64::from(!more);
            *number
        };
        self.show_memory_error(None);
        let (filter, offset) = self.store.update(|state| {
            let browser = &mut state.memory.browser;
            if more {
                browser.is_loading_more = true;
            } else {
                browser.is_loading = true;
            }
            (browser.filter.clone(), if more { browser.memories.len() } else { 0 })
        });
        let query = js::trim(&filter.query).to_string();
        // A search ranks everything, so that its pages are cut off here.
        let (limit, skipped) = if query.is_empty() { (PAGE + 1, 0) } else { (offset + PAGE + 1, offset) };
        let request = BrainSearchMemories {
            query: Some(query.clone()).filter(|query| !query.is_empty()),
            category: filter.category,
            tier: filter.tier.map(|tier| MemoryTier::as_str(tier).into()),
            pinned: filter.pinned.wanted(),
            limit: Some(limit),
            offset: Some(offset - skipped),
        };
        let (rows, last) = tokio::join!(self.ask(request), self.ask(BrainLastInject {}));
        let is_newest = self.work().memory.memories == number;
        let failed = self.store.update(|state| {
            if let Some(last) = known(last).flatten() {
                state.memory.last_inject = last.items;
            }
            let browser = &mut state.memory.browser;
            if more {
                browser.is_loading_more = false;
            }
            if !is_newest {
                return false;
            }
            if !more {
                browser.is_loading = false;
            }
            let Some(rows) = known(rows) else { return true };
            browser.has_more = rows.len() > skipped + PAGE;
            if !more {
                browser.memories = Arc::default();
            }
            let memories = Arc::make_mut(&mut browser.memories);
            for row in rows.into_iter().skip(skipped).take(PAGE) {
                if !memories.iter().any(|known| known.id == row.id) {
                    memories.push(row);
                }
            }
            browser.searched = query;
            false
        });
        if failed {
            self.show_memory_error(Some(Text::key("memoryLoadError")));
        }
    }

    pub fn search_memories(self: &Arc<Self>, query: &str) {
        self.store.update(|state| {
            state.memory.browser.filter.query = query.into();
            state.memory.browser.clear_selection();
        });
        let delay = if query.is_empty() { Duration::ZERO } else { SEARCH_DELAY };
        self.after(Timer::MemorySearch, delay, |this| async move { this.load_memories(false).await });
    }

    /// The menus next to the search. The order alone needs no other rows.
    pub fn filter_memories(self: &Arc<Self>, change: impl FnOnce(&mut MemoryFilter)) {
        let needs_rows = self.store.update(|state| {
            let browser = &mut state.memory.browser;
            let before = browser.filter.clone();
            change(&mut browser.filter);
            let needs_rows = MemoryFilter { sort: browser.filter.sort, ..before } != browser.filter;
            if needs_rows {
                browser.clear_selection();
            }
            needs_rows
        });
        if needs_rows {
            self.run(|this| async move { this.load_memories(false).await });
        }
    }

    pub(in super::super) fn show_memory_error(self: &Arc<Self>, error: Option<Text>) {
        let is_shown = error.is_some();
        self.store.update_if(|state| std::mem::replace(&mut state.memory.browser.error, error.clone()) != error);
        if is_shown {
            self.after(Timer::MemoryError, ERROR_TIME, |this| async move { this.dismiss_memory_error() });
        } else {
            self.stop_timer(Timer::MemoryError);
        }
    }

    fn show_memory_notice(self: &Arc<Self>, notice: Text) {
        self.store.update(|state| state.memory.browser.notice = Some(notice));
        self.after(Timer::MemoryNotice, NOTICE_TIME, |this| async move { this.dismiss_memory_browser_notice() });
    }

    pub fn dismiss_memory_error(&self) {
        self.store.update(|state| state.memory.browser.error = None);
    }

    pub fn dismiss_memory_browser_notice(&self) {
        self.store.update(|state| state.memory.browser.notice = None);
    }

    /// Runs a change of the user, one at a time, and says what became of it. `failed`: when there was no answer.
    async fn change_memories(self: &Arc<Self>, failed: &'static str, change: impl Future<Output = Result<Outcome>>) -> bool {
        if self.store.update(|state| std::mem::replace(&mut state.memory.browser.is_busy, true)) {
            return false;
        }
        self.show_memory_error(None);
        let outcome = change.await;
        self.store.update(|state| state.memory.browser.is_busy = false);
        self.tell_outcome(failed, outcome)
    }

    fn tell_outcome(self: &Arc<Self>, failed: &'static str, outcome: Result<Outcome>) -> bool {
        match outcome {
            Ok(Outcome::Silent) => return true,
            Ok(Outcome::Notice(notice)) => {
                self.show_memory_notice(notice);
                return true;
            }
            Ok(Outcome::Error(error)) => self.show_memory_error(Some(error)),
            Err(error) => {
                LOG.warn(format!("{failed}: {error:#}"));
                self.show_memory_error(Some(Text::key(failed)));
            }
        }
        false
    }

    /// MEM-72: takes a memory out of what the prompts get. Its text stays.
    pub async fn archive_memory(self: &Arc<Self>, id: i64) {
        let change = async {
            if !self.ask(BrainArchiveMemory { id }).await?.success {
                return Ok(Outcome::Error(Text::key("memoryArchiveFailed")));
            }
            self.store.update(|state| state.memory.browser.remove(&[id]));
            Ok(Outcome::Notice(Text::key("memoryArchived")))
        };
        self.change_memories("memoryArchiveFailed", change).await;
    }

    pub async fn archive_selected_memories(self: &Arc<Self>) {
        let ids = self.selected_memories();
        if ids.is_empty() {
            return;
        }
        let change = async {
            let failed = self.ask(BrainArchiveMemories { ids: ids.clone() }).await?.failed;
            self.store.update(|state| state.memory.browser.remove(&ids));
            Ok(if failed > 0 {
                Outcome::Error(Text::with("memoryBulkArchivePartialFail", &[("count", &failed)]))
            } else {
                Outcome::Notice(Text::key("memoryArchived"))
            })
        };
        self.change_memories("memoryArchiveFailed", change).await;
    }

    /// Asks first.
    pub fn ask_to_delete_memory(&self, id: i64) {
        self.store.update(|state| state.memory.browser.deleting = Some(Deletion { ids: vec![id], is_bulk: false }));
    }

    /// Asks first.
    pub fn ask_to_delete_selected_memories(&self) {
        let ids = self.selected_memories();
        if !ids.is_empty() {
            self.store.update(|state| state.memory.browser.deleting = Some(Deletion { ids, is_bulk: true }));
        }
    }

    pub fn cancel_memory_deletion(&self) {
        self.store.update(|state| {
            let browser = &mut state.memory.browser;
            browser.deleting.take_if(|_| !browser.is_busy);
        });
    }

    /// The answer to the question of [`Self::ask_to_delete_memory`].
    pub async fn delete_memories(self: &Arc<Self>) {
        let Some(Deletion { ids, is_bulk }) = self.store.read(|state| state.memory.browser.deleting.clone()) else { return };
        let change = async {
            if !is_bulk {
                if !self.ask(BrainDeleteMemory { id: ids[0] }).await?.success {
                    return Ok(Outcome::Error(Text::key("memoryDeleteFailed")));
                }
                self.store.update(|state| state.memory.browser.remove(&ids));
                return Ok(Outcome::Silent);
            }
            let failed = self.ask(BrainDeleteMemories { ids: ids.clone() }).await?.failed;
            self.store.update(|state| state.memory.browser.remove(&ids));
            Ok(if failed > 0 { Outcome::Error(Text::with("memoryBulkDeletePartialFail", &[("count", &failed)])) } else { Outcome::Silent })
        };
        self.change_memories("memoryDeleteFailed", change).await;
        self.store.update(|state| {
            let browser = &mut state.memory.browser;
            browser.deleting = None;
            if is_bulk {
                (browser.selection, browser.last_clicked) = (None, None);
            }
        });
    }

    /// A pinned memory is always in the prompt. Several may be pinned one after the other, so that this one waits for none.
    pub async fn pin_memory(self: &Arc<Self>, id: i64, pinned: bool) {
        self.show_memory_error(None);
        let done = if pinned { self.ask(BrainPinMemory { id }).await } else { self.ask(BrainUnpinMemory { id }).await };
        let outcome = done.map(|done| if done.success { Outcome::Silent } else { Outcome::Error(Text::key("memoryPinFailed")) });
        if self.tell_outcome("memoryPinFailed", outcome) {
            self.set_pinned(&[id], pinned);
        }
    }

    pub async fn pin_selected_memories(self: &Arc<Self>, pinned: bool) {
        let ids = self.selected_memories();
        if ids.is_empty() {
            return;
        }
        let change = async {
            let done = if pinned { self.ask(BrainPinMemories { ids: ids.clone() }).await? } else { self.ask(BrainUnpinMemories { ids: ids.clone() }).await? };
            self.set_pinned(&ids, pinned);
            let done_key = if pinned { "memoryBulkPinned" } else { "memoryBulkUnpinned" };
            Ok(if done.failed > 0 {
                Outcome::Error(Text::with("memoryBulkPinPartialFail", &[("count", &done.failed)]))
            } else {
                Outcome::Notice(Text::key(done_key))
            })
        };
        self.change_memories("memoryPinFailed", change).await;
    }

    fn set_pinned(&self, ids: &[i64], pinned: bool) {
        self.store.update(|state| {
            Arc::make_mut(&mut state.memory.browser.memories).iter_mut().filter(|row| ids.contains(&row.id)).for_each(|row| row.pinned = pinned)
        });
    }

    /// "Not relevant": the memory counts less for prompts like the last one.
    pub async fn mismatch_memory(self: &Arc<Self>, id: i64) {
        let session = self.memory_session();
        let change = async {
            let done = self.ask(BrainMismatchMemory { id, session_id: session }).await?.success;
            Ok(if done { Outcome::Notice(Text::key("memoryMismatched")) } else { Outcome::Error(Text::key("memoryMismatchFailed")) })
        };
        self.change_memories("memoryMismatchFailed", change).await;
    }

    /// The chat's session. The Memory page has none of its own.
    pub(in super::super) fn memory_session(&self) -> Option<String> {
        Some(self.store.read(|state| state.chat.session_id.clone())).filter(|id| !id.is_empty()).or_else(|| self.host.chat_session())
    }

    pub fn create_memory(&self) {
        self.store.update(|state| state.memory.form = Some(MemoryForm::create()));
    }

    pub fn edit_memory(&self, id: i64) {
        self.store.update(|state| {
            if let Some(row) = state.memory.browser.memories.iter().find(|row| row.id == id) {
                state.memory.form = Some(MemoryForm::edit(row));
            }
        });
    }

    /// Remember, in the chat (T2). `selection`: what is selected in the composer.
    pub fn remember(&self, selection: &str) {
        self.store.update(|state| state.memory.form = Some(MemoryForm::remember(selection, &state.composer.doc.to_text())));
    }

    /// The user typed in the form.
    pub fn change_memory_form(&self, change: impl FnOnce(&mut MemoryForm)) {
        self.store.update(|state| state.memory.form.as_mut().map(change));
    }

    pub fn close_memory_form(&self) {
        self.store.update(|state| state.memory.form.take_if(|_| !state.memory.browser.is_busy));
    }

    /// Stores what the form has, without a model. The form stays open when that fails.
    pub async fn save_memory_form(self: &Arc<Self>) {
        let Some(form) = self.store.read(|state| state.memory.form.clone()) else { return };
        let failed = if matches!(form.kind, FormKind::Edit { .. }) { "memoryUpdateFailed" } else { "memoryCreateFailed" };
        if !form.can_save() {
            return self.show_memory_error(Some(Text::key(failed)));
        }
        let (category, title, content) = (form.category, js::trim(&form.title).to_string(), js::trim(&form.content).to_string());
        let session = self.memory_session();
        let change = async {
            if let FormKind::Edit { id } = form.kind {
                let request = BrainUpdateMemory { id, category: category.clone(), title: title.clone(), content: content.clone(), keywords: None };
                if !self.ask(request).await?.success {
                    return Ok(Outcome::Error(Text::key(failed)));
                }
                self.store.update(|state| {
                    if let Some(row) = Arc::make_mut(&mut state.memory.browser.memories).iter_mut().find(|row| row.id == id) {
                        (row.category, row.title, row.content) = (Some(category), title, content);
                    }
                });
                return Ok(Outcome::Notice(Text::key("memoryUpdated")));
            }
            let request = BrainStoreMemory {
                category: category.clone(),
                title: title.clone(),
                content: content.clone(),
                keywords: None,
                importance: Some(WRITTEN_IMPORTANCE),
                session_id: session,
                ttl_days: None,
            };
            let id = self.ask(request).await?.id;
            if id <= 0 {
                return Ok(Outcome::Error(Text::key(failed)));
            }
            let row = MemoryRow { id, category: Some(category), title, content, created_at: Some(clock::now_iso()), ..Default::default() };
            self.store.update(|state| {
                let memories = Arc::make_mut(&mut state.memory.browser.memories);
                memories.retain(|known| known.id != id);
                memories.insert(0, row);
            });
            Ok(Outcome::Notice(Text::key("memoryCreated")))
        };
        if self.change_memories(failed, change).await {
            self.store.update(|state| state.memory.form = None);
        }
    }

    pub fn start_selecting_memories(&self) {
        self.store.update(|state| state.memory.browser.selection = Some(IndexSet::new()));
    }

    /// Exit, or Escape.
    pub fn stop_selecting_memories(&self) {
        self.store.update(|state| {
            let browser = &mut state.memory.browser;
            if browser.deleting.is_none() {
                (browser.selection, browser.last_clicked) = (None, None);
            }
        });
    }

    /// Everything that is shown (Ctrl+A). It starts the selection mode too.
    pub fn select_all_memories(&self) {
        self.store.update(|state| {
            let browser = &mut state.memory.browser;
            if browser.deleting.is_none() {
                browser.selection = Some(browser.visible().iter().map(|row| row.id).collect());
            }
        });
    }

    pub fn clear_memory_selection(&self) {
        self.store.update(|state| state.memory.browser.clear_selection());
    }

    /// The box above the list.
    pub fn toggle_all_memories(&self) {
        if self.store.read(|state| state.memory.browser.selected()) == Selected::All { self.clear_memory_selection() } else { self.select_all_memories() }
    }

    /// A click opens or closes a row. In the selection mode it selects, with Shift from the last click on (M-01).
    pub fn click_memory(&self, id: i64, with_shift: bool) {
        self.store.update(|state| {
            let browser = &mut state.memory.browser;
            let ordered: Vec<_> = browser.visible().iter().map(|row| row.id).collect();
            if let Some(selection) = &mut browser.selection {
                browse::select_range(&ordered, browser.last_clicked.filter(|_| with_shift), id, selection);
                browser.last_clicked = Some(id);
            } else {
                browser.expanded = Some(id).filter(|_| browser.expanded != Some(id));
            }
        });
    }

    fn selected_memories(&self) -> Vec<i64> {
        self.store.read(|state| state.memory.browser.selection.iter().flatten().copied().collect())
    }

    /// Copies the selected memories that are shown.
    pub fn copy_selected_memories(self: &Arc<Self>, format: ExportFormat) {
        let copied = self.store.read(|state| {
            let browser = &state.memory.browser;
            let rows: Vec<_> = browser.visible().into_iter().filter(|row| browser.is_selected(row.id)).collect();
            (rows.len(), browse::export(&rows, format, &clock::now_iso()))
        });
        match copied {
            (0, _) => {}
            (count, Ok(text)) => {
                self.host.copy_text(&text);
                self.show_memory_notice(Text::with("memoryExportSelectedCopied", &[("count", &count)]));
            }
            (_, Err(error)) => {
                LOG.warn(format!("The memories could not be exported: {error}"));
                self.show_memory_error(Some(Text::key("memoryExportSelectedFailed")));
            }
        }
    }
}
