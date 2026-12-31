// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Writing a message: the `@`, `/` and `#` pickers, files to edit, and what is attached (`gui/controller/composer.ts`).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use indexmap::IndexMap;
use knox_types::protocol::core::{ConfigAddPrompt, ConfigNewPromptFile, GetContextItems, LoadSubmenuItems, SearchFiles};
use knox_types::{ChatRole, ContextProviderDescription, ContextProviderType, RangeInFileWithContents, ToastType};
use knox_util::{js, uri};

use super::{Controller, LOG, Submit, Timer};
use crate::edit::add_code;
use crate::host::Scope;
use crate::input::commands::{providers_for_mode, with_builtin_commands, with_default_providers};
use crate::input::doc::{bare_command, base_name};
use crate::input::history::InputHistory;
use crate::input::mentions::*;
use crate::input::mutate::*;
use crate::input::slash::{command_item, rank_commands, toggle_bookmark};
use crate::input::submit::{is_blocked_by_tool, is_send_disabled};
use crate::input::{Caret, CodeBlock, Doc, ItemKind, LineRange, SuggestItem};
use crate::persist::keys;
use crate::settings::command_name;
use crate::state::{ChatMode, CodeToEdit, Image, Picker, PickerKind, Submenu, Target};
use crate::transcript::user_doc;

/// Rows of one provider.
const SUBMENU_LIMIT: usize = 70;
const OPEN_FILES_INTERVAL: Duration = Duration::from_secs(2);
const FILE_PROVIDER: &str = "file";
const MAX_RECENT_COMMANDS: usize = 8;

#[derive(Default)]
pub(super) struct Work {
    /// The newest request for rows; the answers to older ones are dropped.
    search: u64,
    /// The rows of the providers while a picker is open.
    submenus: IndexMap<String, Vec<SuggestItem>>,
    is_indexing: bool,
    /// The open editors, first the active one.
    open_files: Vec<String>,
    open_items: Vec<SuggestItem>,
    chat_history: Option<InputHistory>,
    edit_history: Option<InputHistory>,
    /// Of the message that is being edited.
    edited_history: Option<InputHistory>,
}

impl Work {
    fn history(&mut self, mode: ChatMode) -> (&mut Option<InputHistory>, &'static str) {
        match mode {
            ChatMode::Agent => (&mut self.chat_history, keys::INPUT_HISTORY_CHAT),
            ChatMode::Edit => (&mut self.edit_history, keys::INPUT_HISTORY_EDIT),
        }
    }
}

/// What a chosen row leaves to do.
enum Chosen {
    Nothing,
    Close,
    NewPromptFile,
    EditFile(String),
    /// A provider opened.
    Load(PickerKind, Target),
    Command,
}

impl Controller {
    /// Saves the prompt of the form as a command.
    pub fn save_prompt(&self) {
        if let Some(draft) = self.store.update(|state| state.settings.prompt_draft.take()) {
            let (description, prompt) = (js::trim(&draft.description).into(), js::trim(&draft.content).into());
            self.post(ConfigAddPrompt { name: command_name(&draft.name), description, prompt });
        }
    }

    pub fn toggle_bookmark(&self, command: &str) {
        self.store.update(|state| state.settings.bookmarked_commands = toggle_bookmark(&state.settings.bookmarked_commands, command));
        self.save_preferences();
    }

    /// Types `@` at the end of the composer and opens the picker, at `provider` if there is one.
    pub fn insert_context(self: &Arc<Self>, provider: Option<&str>) {
        self.close_picker();
        self.store.update(|state| {
            if provider.is_some() {
                state.toggle_overlay(None);
            }
            append_trigger(&mut state.composer.doc, '@');
            state.composer.caret = Some(state.composer.doc.end());
            state.composer.focused = true;
            let mut picker = Picker::new(PickerKind::Mention, Target::Composer);
            picker.submenu = provider.map(|provider| Submenu { provider: provider.into(), title: provider.into() });
            state.composer.picker = Some(picker);
        });
        self.load_mentions(PickerKind::Mention, Target::Composer, "");
    }

    /// The text of an editor changed. Opens, filters or closes the picker.
    pub fn on_input(self: &Arc<Self>, target: Target, doc: Doc, caret: Option<Caret>) {
        let (trigger, is_open) = self.store.update(|state| {
            state.composer.set_doc(target, doc, caret);
            let picker = state.composer.picker.as_ref();
            (detect_trigger(state.composer.doc(target), caret, state.chat.mode), picker.map(|picker| picker.target == target))
        });
        if is_open == Some(false) {
            self.close_picker();
        }
        match trigger {
            Some(Trigger::Mention(query)) => self.load_mentions(PickerKind::Mention, target, &query),
            Some(Trigger::CodeToEdit(query)) => self.load_mentions(PickerKind::CodeToEdit, target, &query),
            Some(Trigger::Slash(query)) => self.load_commands(target, &query),
            None if is_open.is_some() => self.close_picker(),
            None => {}
        }
    }

    pub fn close_picker(&self) {
        self.stop_timer(Timer::MentionSearch);
        self.stop_timer(Timer::OpenFiles);
        self.store.update_if(|state| state.composer.picker.take().is_some());
        let mut work = self.work();
        work.composer.search += 1;
        work.composer.submenus.clear();
        work.composer.is_indexing = false;
    }

    /// From a provider back to all of them.
    pub fn close_submenu(self: &Arc<Self>) {
        let picker = self.store.update(|state| {
            let picker = state.composer.picker.as_mut()?;
            (picker.submenu, picker.query_item, picker.selected) = (None, None, 0);
            Some((picker.kind, picker.target))
        });
        if let Some((kind, target)) = picker {
            self.load_mentions(kind, target, "");
        }
    }

    /// Asks for the rows again, with the same query.
    pub(super) fn reload_picker(self: &Arc<Self>) {
        let picker = self.store.read(|state| {
            let picker = state.composer.picker.as_ref().filter(|picker| picker.kind != PickerKind::Slash && picker.query_item.is_none())?;
            Some((picker.kind, picker.target, picker.query.clone()))
        });
        if let Some((kind, target, query)) = picker {
            self.load_mentions(kind, target, &query);
        }
    }

    /// The providers changed what they know.
    pub(super) fn forget_submenus(self: &Arc<Self>) {
        {
            let mut work = self.work();
            work.composer.submenus.clear();
            work.composer.is_indexing = false;
        }
        self.reload_picker();
    }

    fn load_commands(&self, target: Target, query: &str) {
        if self.store.read(|state| state.chat.mode == ChatMode::Edit) {
            return self.close_picker();
        }
        self.work().composer.search += 1;
        self.stop_timer(Timer::OpenFiles);
        self.store.update(|state| {
            let settings = &state.settings;
            let commands = with_builtin_commands(&settings.slash_commands);
            let items = commands.iter().map(|command| command_item(command, &settings.bookmarked_commands, &settings.recent_commands)).collect();
            state.composer.picker = Some(Picker { items: rank_commands(items, query), query: query.into(), ..Picker::new(PickerKind::Slash, target) });
        });
    }

    fn load_mentions(self: &Arc<Self>, kind: PickerKind, target: Target, query: &str) {
        self.store.update(|state| {
            let picker = state.composer.picker.take().filter(|picker| picker.kind == kind && picker.target == target);
            state.composer.picker = Some(Picker { query: query.into(), loading: true, ..picker.unwrap_or_else(|| Picker::new(kind, target)) });
        });
        let (search, is_polling) = {
            let mut work = self.work();
            work.composer.search += 1;
            (work.composer.search, work.timers.get(&Timer::OpenFiles).is_some_and(|timer| !timer.is_finished()))
        };
        if !is_polling {
            self.after(Timer::OpenFiles, Duration::ZERO, |this| async move {
                loop {
                    this.refresh_open_files().await;
                    tokio::time::sleep(OPEN_FILES_INTERVAL).await;
                }
            });
        }
        let query = query.to_string();
        self.run(|this| async move { this.fetch_mentions(search, kind, query).await });
    }

    async fn refresh_open_files(self: &Arc<Self>) {
        let ide = self.host.ide();
        let (files, directories) = futures::join!(ide.open_files(), ide.workspace_dirs());
        let files = match files {
            Ok(files) => files,
            Err(error) => return LOG.debug(format!("No open files: {error:#}")),
        };
        {
            let mut work = self.work();
            if work.composer.open_files == files {
                return;
            }
            work.composer.open_items = open_file_items(&files, &directories.unwrap_or_default());
            work.composer.open_files = files;
        }
        self.reload_picker();
    }

    /// The rows of one provider. They stay until the picker closes.
    async fn submenu_rows(&self, provider: &str) -> Vec<SuggestItem> {
        let cached = self.work().composer.submenus.get(provider).cloned();
        if let Some(rows) = cached {
            return rows;
        }
        match self.ask(LoadSubmenuItems { title: provider.into() }).await {
            Ok(rows) => {
                let rows: Vec<_> = rows.iter().map(|row| submenu_item(row, provider)).collect();
                self.work().composer.submenus.insert(provider.into(), rows.clone());
                rows
            }
            Err(error) => {
                LOG.debug(format!("No rows of {provider}: {error:#}"));
                Vec::new()
            }
        }
    }

    /// Asks every provider for its rows once, so that a query finds them without opening their submenus.
    fn index_submenus(self: &Arc<Self>, providers: &[ContextProviderDescription]) {
        let titles: Vec<_> = {
            let mut work = self.work();
            if std::mem::replace(&mut work.composer.is_indexing, true) {
                return;
            }
            let has_rows = |provider: &&ContextProviderDescription| provider.kind == ContextProviderType::Submenu && provider.title != FILE_PROVIDER;
            let is_new = |title: &String| !work.composer.submenus.contains_key(title);
            providers.iter().filter(has_rows).map(|provider| provider.title.clone()).filter(is_new).collect()
        };
        if titles.is_empty() {
            return;
        }
        self.run(|this| async move {
            futures::future::join_all(titles.iter().map(|title| this.submenu_rows(title))).await;
            let shows_them = this.store.read(|state| {
                let picker = state.composer.picker.as_ref();
                picker.is_some_and(|it| it.kind == PickerKind::Mention && it.submenu.is_none() && !js::trim(&it.query).is_empty())
            });
            if shows_them {
                this.reload_picker();
            }
        });
    }

    async fn fetch_mentions(self: Arc<Self>, search: u64, kind: PickerKind, query: String) {
        let submenu = self.store.read(|state| state.composer.picker.as_ref().and_then(|picker| picker.submenu.clone()));
        let submenu = if kind == PickerKind::CodeToEdit { Some(Submenu { provider: FILE_PROVIDER.into(), title: String::new() }) } else { submenu };
        let (items, is_file_list) = match submenu {
            Some(submenu) => (self.submenu_mentions(kind, &submenu, &query).await, submenu.provider == FILE_PROVIDER),
            None => (self.all_mentions(&query).await, true),
        };
        let searches = is_file_list && should_search_live(&query, &items);
        let is_shown = self.store.update(|state| {
            let picker = state.composer.picker.as_mut().filter(|_| self.work().composer.search == search)?;
            picker.selected = keep_selection(&items, &picker.items, picker.selected);
            (picker.items, picker.loading) = (items, false);
            Some(())
        });
        if is_shown.is_some() && searches {
            self.after(Timer::MentionSearch, Duration::from_millis(LIVE_SEARCH_DEBOUNCE_MS), |this| async move { this.search_live(query).await });
        }
    }

    async fn submenu_mentions(&self, kind: PickerKind, submenu: &Submenu, query: &str) -> Vec<SuggestItem> {
        let rows = self.submenu_rows(&submenu.provider).await;
        let (open_files, open_items) = self.open_files();
        let is_file = submenu.provider == FILE_PROVIDER;
        let mut items: Vec<_> = rows.iter().filter(|row| item_matches(row, query)).cloned().collect();
        if is_file {
            add_open_files(&mut items, &open_items, query);
        }
        if kind == PickerKind::CodeToEdit {
            let added = self.files_to_edit();
            items.retain(|row| !row.is_folder() && !is_added(&added, row));
        }
        items = rank_mentions(items, query, &open_files);
        items.truncate(SUBMENU_LIMIT);
        if is_file && rows.iter().any(|row| row.truncated) {
            items.push(SuggestItem::truncated_note(rows.len()));
        }
        let lists_prompts = [&submenu.provider, &submenu.title].into_iter().any(|name| js::trim(name) == PROMPT_FILE_PROVIDER);
        if lists_prompts && kind != PickerKind::CodeToEdit && !items.iter().any(SuggestItem::is_new_prompt_file) {
            items.push(SuggestItem::new_prompt_file(self.text("addNewPromptFile"), self.text("createNewPromptFile")));
        }
        items
    }

    async fn find_files(&self, query: &str) -> Vec<SuggestItem> {
        let limit = if query.is_empty() { EMPTY_QUERY_FILE_LIMIT } else { TOP_LEVEL_LIMIT };
        let search = || self.ask(SearchFiles { query: query.into(), limit: Some(limit) });
        let found = if query.is_empty() {
            match self.ask(LoadSubmenuItems { title: FILE_PROVIDER.into() }).await {
                Ok(files) => Ok(files),
                Err(_) => search().await,
            }
        } else {
            search().await
        };
        match found {
            Ok(files) => files.iter().map(file_item).collect(),
            Err(error) => {
                LOG.debug(format!("No files: {error:#}"));
                Vec::new()
            }
        }
    }

    async fn all_mentions(self: &Arc<Self>, query: &str) -> Vec<SuggestItem> {
        // KN-374: the built-in providers are there before the configuration is.
        let providers = self.store.read(|state| providers_for_mode(with_default_providers(&state.settings.context_providers), state.chat.mode));
        self.index_submenus(&providers);
        let mut rows = self.find_files(query).await;
        let (count, is_cut) = (rows.len(), rows.iter().any(|file| file.truncated));
        let (open_files, open_items) = self.open_files();
        add_open_files(&mut rows, &open_items, query);
        if !js::trim(query).is_empty() {
            let work = self.work();
            let shown = |title: &String| title != FILE_PROVIDER && providers.iter().any(|provider| provider.title == *title);
            let submenus = work.composer.submenus.iter().filter(|(title, _)| shown(title));
            rows.extend(submenus.flat_map(|(_, rows)| rows).filter(|row| item_matches(row, query)).cloned());
        }
        let mut items = top_level_items(query, &providers, &rank_mentions(rows, query, &open_files));
        if is_cut || count >= if query.is_empty() { EMPTY_QUERY_FILE_LIMIT } else { TOP_LEVEL_LIMIT } {
            items.push(SuggestItem::truncated_note(count));
        }
        items
    }

    fn open_files(&self) -> (Vec<String>, Vec<SuggestItem>) {
        let work = self.work();
        (work.composer.open_files.clone(), work.composer.open_items.clone())
    }

    /// Adds what a search on disk finds beyond the index.
    async fn search_live(&self, query: String) {
        match self.ask(SearchFiles { query: query.clone(), limit: Some(LIVE_SEARCH_CAP) }).await {
            Ok(files) => self.store.update_if(|state| {
                let Some(picker) = state.composer.picker.as_mut().filter(|picker| picker.kind != PickerKind::Slash && picker.query == query) else {
                    return false;
                };
                merge_live_items(&mut picker.items, files.iter().map(file_item).collect());
                true
            }),
            Err(error) => LOG.debug(format!("No search on disk: {error:#}")),
        }
    }

    /// The user chose a row of the picker.
    pub fn choose(self: &Arc<Self>, item: &SuggestItem) {
        if item.is_note() {
            return;
        }
        let chosen = self.store.update(|state| {
            let Some(picker) = &mut state.composer.picker else { return Chosen::Nothing };
            let (kind, target) = (picker.kind, picker.target);
            let is_provider = kind == PickerKind::Mention && item.kind == Some(ItemKind::ContextProvider);
            if is_provider && item.provider_type == Some(ContextProviderType::Query) {
                picker.query_item = Some(item.clone());
                return Chosen::Nothing;
            }
            let opens = is_provider && item.provider_type == Some(ContextProviderType::Submenu);
            if opens {
                let title = if item.id == FILE_PROVIDER { String::new() } else { item.label.clone() };
                (picker.submenu, picker.selected) = (Some(Submenu { provider: item.id.clone(), title }), 0);
            }
            let (doc, caret) = (state.composer.doc(target), state.composer.caret);
            let ((doc, caret), chosen) = if item.is_new_prompt_file() {
                (clear_mention_query(doc, caret), Chosen::NewPromptFile)
            } else if opens {
                (clear_mention_query(doc, caret), Chosen::Load(kind, target))
            } else {
                match kind {
                    PickerKind::CodeToEdit => {
                        let file = item.query.clone().filter(|query| !query.is_empty()).unwrap_or_else(|| item.id.clone());
                        (remove_code_to_edit_trigger(doc, caret), Chosen::EditFile(file))
                    }
                    PickerKind::Slash => (apply_slash(doc, item, caret), Chosen::Command),
                    PickerKind::Mention => (apply_mention(doc, item, caret), Chosen::Close),
                }
            };
            state.composer.set_doc(target, doc, Some(caret));
            state.composer.focused |= target == Target::Composer && !matches!(chosen, Chosen::NewPromptFile | Chosen::Load(..));
            if matches!(chosen, Chosen::Command) {
                let name = bare_command(if item.id.is_empty() { &item.label } else { &item.id }).to_string();
                let recent = &mut state.settings.recent_commands;
                recent.retain(|other| *other != name);
                recent.insert(0, name);
                recent.truncate(MAX_RECENT_COMMANDS);
            }
            chosen
        });
        match chosen {
            Chosen::Nothing => {}
            Chosen::Load(kind, target) => self.load_mentions(kind, target, ""),
            Chosen::Close => self.close_picker(),
            Chosen::NewPromptFile => {
                self.post(ConfigNewPromptFile {});
                self.close_picker();
            }
            Chosen::EditFile(file) => {
                self.close_picker();
                self.run(|this| async move { this.add_files_to_edit(&[file]).await });
            }
            Chosen::Command => {
                self.save_preferences();
                self.close_picker();
            }
        }
    }

    /// The text box of a provider that asks for a query was confirmed.
    pub fn submit_query(self: &Arc<Self>, value: &str) {
        let item = self.store.update(|state| state.composer.picker.as_mut()?.query_item.take());
        if let Some(item) = item {
            let label = format!("{}: {value}", item.label);
            self.choose(&SuggestItem { provider_type: Some(ContextProviderType::Normal), query: Some(value.into()), label, ..item });
        }
    }

    pub fn cancel_query(&self) {
        self.store.update(|state| {
            if let Some(picker) = &mut state.composer.picker {
                picker.query_item = None;
                state.composer.focused = picker.target == Target::Composer;
            }
        });
    }

    /// Sends the composer. While a turn runs the message waits in the queue (K-042).
    pub fn send(self: &Arc<Self>, alt: bool) {
        if self.queue_input() {
            return;
        }
        let (is_blocked, is_empty, awaits_tool) = self.store.read(|state| {
            let composer = &state.composer;
            let is_empty = js::trim(&composer.doc.to_text()).is_empty() && composer.images.is_empty();
            (is_send_disabled(state), is_empty, is_blocked_by_tool(state))
        });
        if awaits_tool && !is_empty {
            return self.toast(ToastType::Error, self.text("cannotSubmitWhileAwaitingTool"));
        }
        if is_blocked || is_empty {
            return;
        }
        self.count_send();
        self.remember_input();
        self.submit(Submit { alt, ..Submit::default() });
    }

    fn input_history<T>(&self, mode: ChatMode, change: impl FnOnce(&mut InputHistory) -> T) -> T {
        let mut work = self.work();
        let (history, key) = work.composer.history(mode);
        change(history.get_or_insert_with(|| InputHistory::from_storage(self.host.stored(Scope::Profile, key).as_deref())))
    }

    /// Up brings this message back (KN-374, I-01).
    fn remember_input(&self) {
        let (mode, doc) = self.store.read(|state| (state.chat.mode, state.composer.doc.clone()));
        let raw = self.input_history(mode, |history| {
            history.add(&doc);
            history.to_storage()
        });
        let key = if mode == ChatMode::Edit { keys::INPUT_HISTORY_EDIT } else { keys::INPUT_HISTORY_CHAT };
        match raw {
            Ok(raw) => self.host.store(Scope::Profile, key, Some(&raw)),
            Err(error) => LOG.warn(format!("The input history could not be stored: {error}")),
        }
    }

    /// Puts an earlier message into the composer, or a later one again.
    pub fn recall_input(&self, back: bool) {
        let (mode, doc) = self.store.read(|state| (state.chat.mode, state.composer.doc.clone()));
        let recalled = self.input_history(mode, |history| if back { history.previous(&doc) } else { history.next() });
        if let Some(doc) = recalled {
            self.store.update(|state| {
                let caret = recalled_caret(&doc, back);
                state.composer.set_doc(Target::Composer, doc, Some(caret));
            });
        }
    }

    /// The same for the message that is being edited. It goes through the messages on its own.
    pub fn recall_edited_input(&self, back: bool) {
        let mode = self.store.read(|state| state.chat.mode);
        let entries = self.input_history(mode, |history| history.clone());
        let doc = self.store.read(|state| state.composer.edited_doc.clone());
        let recalled = {
            let mut work = self.work();
            let history = work.composer.edited_history.get_or_insert_with(|| InputHistory::new(entries.entries().to_vec()));
            if back { history.previous(&doc) } else { history.next() }
        };
        if let Some(doc) = recalled {
            self.store.update(|state| {
                let caret = recalled_caret(&doc, back);
                state.composer.set_doc(Target::EditedMessage, doc, Some(caret));
            });
        }
    }

    /// Opens the editor of the user's message `index`.
    pub fn begin_edit(&self, index: usize) {
        self.work().composer.edited_history = None;
        self.store.update_if(|state| {
            let Some(item) = state.chat.history.get(index).filter(|item| item.role == ChatRole::User) else { return false };
            let caret = user_doc(item).end();
            state.composer.set_doc(Target::EditedMessage, user_doc(item), Some(caret));
            state.composer.historical_images.clone_from(&item.images);
            state.chat.editing_user = Some(index);
            true
        });
    }

    pub fn cancel_edit(&self) {
        self.store.update(|state| {
            state.chat.editing_user = None;
            state.composer.historical_images.clear();
            state.composer.edited_doc = Doc::default();
        });
    }

    /// Sends the edited message in place of the old one; what came after it goes.
    pub fn submit_edit(self: &Arc<Self>, alt: bool) {
        let edited = self.store.read(|state| Some((state.chat.editing_user?, state.composer.edited_doc.clone(), state.composer.historical_images.clone())));
        if let Some((index, doc, images)) = edited {
            self.submit(Submit { index: Some(index), doc: Some(doc), images: Some(images), alt, ..Submit::default() });
        }
    }

    /// `url`: a `data:` URL.
    pub fn add_image(&self, name: String, url: String) {
        self.store.update(|state| {
            state.composer.images.push(Image { name, url });
            state.composer.focused = true;
        });
    }

    /// A file that was dropped on the composer, by its URI or its path.
    pub fn mention_file(&self, file: &str) {
        let name = if file.contains("://") { uri::basename(file) } else { base_name(file).into() };
        let item = SuggestItem {
            id: file.into(),
            label: name,
            kind: Some(ItemKind::File),
            query: Some(file.into()),
            icon: Some(FILE_PROVIDER.into()),
            ..SuggestItem::default()
        };
        self.store.update(|state| {
            append_mention(&mut state.composer.doc, &item);
            state.composer.caret = Some(state.composer.doc.end());
        });
    }

    fn files_to_edit(&self) -> HashSet<String> {
        self.store.read(|state| state.edit.code.iter().map(|code| code.filepath.clone()).collect())
    }

    /// The rows of Edit mode's "Add file" list.
    pub async fn search_files_to_edit(&self, query: &str) -> Vec<SuggestItem> {
        match self.ask(SearchFiles { query: query.into(), limit: Some(TOP_LEVEL_LIMIT) }).await {
            Ok(files) => {
                let added = self.files_to_edit();
                files.iter().map(file_item).filter(|item| !is_added(&added, item)).collect()
            }
            Err(error) => {
                LOG.debug(format!("No files: {error:#}"));
                Vec::new()
            }
        }
    }

    /// Opens the "Add file" list and looks for what is typed in it. The rows are in the state once they were found.
    pub fn find_files_to_edit(self: &Arc<Self>, query: &str) {
        let query = query.to_string();
        self.store.update(|state| (state.composer.add_file_open, state.composer.add_file_query) = (true, query.clone()));
        self.run(|this| async move {
            let hits = this.search_files_to_edit(&query).await;
            this.store.update_if(|state| {
                let is_wanted = state.composer.add_file_open && state.composer.add_file_query == query;
                if is_wanted {
                    state.composer.add_file_hits = hits;
                }
                is_wanted
            });
        });
    }

    /// `false`: it was not open.
    pub fn close_add_file(&self) -> bool {
        let mut was_open = false;
        self.store.update_if(|state| {
            state.composer.add_file_hits.clear();
            state.composer.add_file_query.clear();
            was_open = std::mem::take(&mut state.composer.add_file_open);
            was_open
        });
        was_open
    }

    pub async fn add_files_to_edit(&self, uris: &[String]) {
        for uri in uris {
            let request = GetContextItems {
                name: FILE_PROVIDER.into(),
                query: uri.clone(),
                full_input: String::new(),
                selected_code: Vec::new(),
                selected_model_title: self.store.read(|state| state.models.title().to_string()),
            };
            let contents = match self.ask(request).await {
                Ok(items) => items.into_iter().next().map(|item| item.content).filter(|content| !content.is_empty()),
                Err(error) => {
                    LOG.warn(format!("A file to edit could not be read: {error:#}"));
                    None
                }
            };
            self.store.update(|state| add_code(&mut state.edit.code, [CodeToEdit { filepath: uri.clone(), contents, range: None }]));
        }
    }

    pub async fn add_open_files_to_edit(&self) {
        match self.host.ide().open_files().await {
            Ok(files) => self.add_files_to_edit(&files).await,
            Err(error) => LOG.warn(format!("No open files: {error:#}")),
        }
    }

    /// Shows a file or a range that Edit mode changes.
    pub fn open_code_to_edit(self: &Arc<Self>, code: &CodeToEdit) {
        let lines = code.range.map(|range| (range.start.line + 1, range.end.line + 1));
        self.show_file(&code.filepath, lines);
    }

    /// Code that the user selected in an editor goes above the text of the composer.
    pub(super) fn insert_code(self: &Arc<Self>, code: RangeInFileWithContents, prompt: Option<&str>, should_send: bool) {
        let range = Some(LineRange { start: code.range.start.line, end: code.range.end.line });
        let mut block = CodeBlock { filepath: Some(code.filepath), code: code.contents, range, ..CodeBlock::default() };
        // NP-06: two ranges of one file both stay.
        block.item_name = Some(block.title());
        self.store.update(|state| {
            insert_code_block(&mut state.composer.doc, block);
            if let Some(prompt) = prompt {
                append_text(&mut state.composer.doc, prompt);
            }
            state.composer.caret = Some(state.composer.doc.end());
            state.composer.focused = true;
        });
        if should_send {
            self.submit(Submit { no_context: Some(true), ..Submit::default() });
        }
    }
}

/// After Up at the start, so that the next Up goes on; after Down at the end.
fn recalled_caret(doc: &Doc, back: bool) -> Caret {
    if back { Caret::default() } else { doc.end() }
}

fn is_added(added: &HashSet<String>, item: &SuggestItem) -> bool {
    added.contains(&item.id) || item.query.as_ref().is_some_and(|query| added.contains(query))
}
