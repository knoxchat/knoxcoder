//! codelens.ts, codelensController.ts and codelensWidget.ts: the providers' lenses of the active model, each line's
//! lenses in a view zone above the line, resolved while they are in the viewport, their commands run on a click.

use std::time::Duration;

use futures::channel::oneshot;
use gpui::{Animation, AnimationExt, AnyElement, Context, MouseButton, Task, Window, div, prelude::*, px};
use serde_json::{Value, json};

use super::Workbench;
use super::editor_status::{StatusPick, label_item};
use super::quick_input_view::icon_at;
use crate::commands::Outcome;
use crate::editor::OpenEditor;
use crate::language_features::Candidate;
use crate::quick_input::{Entry, Kind, QuickInput};

const REGISTER: &str = "$registerCodeLensSupport";
const CACHE_KEY: &str = "codelens/cache2";
/// The debouncers' minimum (`CodeLensProvide` and `CodeLensResolve`).
const DELAY: Duration = Duration::from_millis(250);
const UI_FONT: &str = ".SystemUIFont";

#[derive(Default)]
pub(super) struct CodeLenses {
    model_id: Option<u32>,
    groups: Vec<LensGroup>,
    /// The providers' lists the shown lenses came from, released when replaced.
    caches: Vec<(u64, u64)>,
    /// The lenses in the editors that the other groups show.
    others: Vec<OtherLenses>,
    provide: Option<Task<()>>,
    /// `provide` is in its 250ms delay, which a blur cancels; a request sent goes on.
    provide_delayed: bool,
    expire_cached: Option<Task<()>>,
    resolve: Option<Task<()>>,
    /// `CodeLensCache`, oldest first; read from the workspace storage on first use.
    cache: Option<Vec<CachedLenses>>,
    cache_serial: u64,
}

/// The lenses of an editor whose group is not the active one: they stay as they were until it is active again.
struct OtherLenses {
    model_id: u32,
    groups: Vec<LensGroup>,
    caches: Vec<(u64, u64)>,
}

/// A `CacheItem`: a model's lenses with commands cut to their titles, valid while its line count holds.
struct CachedLenses {
    uri: String,
    line_count: usize,
    lenses: Vec<Lens>,
    serial: u64,
}

/// One `CodeLensWidget`: the lenses of one line, the view zone above it, and what its content widget shows once
/// it has any command.
struct LensGroup {
    zone_id: u32,
    lenses: Vec<Lens>,
    shown: Option<Vec<Option<Value>>>,
    /// `fadein`: the first commands came from a resolve, not with the lenses.
    fade_in: bool,
}

#[derive(Clone)]
struct Lens {
    /// None for a cached lens, which nothing resolves (`_fakeProvider`).
    handle: Option<u64>,
    /// Knox's Accept or Reject of a change in the text; no provider's, and not for the cache.
    own: bool,
    symbol: Value,
}

impl Workbench {
    pub(super) fn register_code_lens(&mut self) {
        self.commands.register("codelens.showLensesInCurrentLine", |workbench, _, window, cx| {
            workbench.show_lenses_in_current_line(window, cx);
            Outcome::done()
        });
        self.commands.register("_executeCodeLensProvider", |workbench, args, _, cx| workbench.execute_code_lens_provider(&args, cx));
    }

    /// `editorHasCodeLensProvider`.
    pub(super) fn code_lens_context(&self, context: &mut crate::contextkey::KeyContext) {
        let Some(editor) = self.editors.active() else { return };
        context.insert("editorHasCodeLensProvider".into(), json!(!self.code_lens_providers(editor).is_empty()));
    }

    /// The handles of `editor`'s providers (`LanguageFeatureRegistry.ordered`). languageSelector.ts `score`: an
    /// extension's provider scores 0 on a model the host was not given, such as a notebook editor's placeholder with
    /// no cell focused; asking it would fail with "Unable to retrieve document".
    fn code_lens_providers(&self, editor: &OpenEditor) -> Vec<u64> {
        if !self.host.is_document(editor) {
            return Vec::new();
        }
        let uri = editor.document().uri();
        let candidate = Candidate { uri: &uri, language: &editor.document().language_id };
        self.language_features.ordered(REGISTER, &candidate).iter().map(|registration| registration.handle).collect()
    }

    /// `_onModelChange`: another model drops the lenses, shows its cached ones at once and asks its providers. With
    /// no provider the cached lenses go after 30 seconds unless the cache changed.
    pub(super) fn code_lens_model_changed(&mut self, cx: &mut Context<Self>) {
        let model_id = self.editors.active().map(|editor| editor.model_id);
        self.drop_hidden_code_lenses(model_id);
        if model_id == self.code_lenses.model_id {
            return;
        }
        self.leave_code_lenses();
        self.code_lenses.model_id = model_id;
        let here = self.code_lenses.others.iter().position(|other| Some(other.model_id) == model_id);
        if let Some(index) = here {
            let other = self.code_lenses.others.remove(index);
            (self.code_lenses.groups, self.code_lenses.caches) = (other.groups, other.caches);
        }
        let Some(editor) = self.editors.active() else { return };
        let is_off = self.suggest_setting(editor, "editor.codeLens") == json!(false);
        if here.is_some() {
            if !is_off && !self.code_lens_providers(editor).is_empty() {
                self.refresh_own_code_lenses(cx);
                return self.schedule_code_lenses(cx);
            }
            self.dispose_code_lenses();
        }
        let Some(editor) = self.editors.active().filter(|_| !is_off) else { return };
        let (uri, line_count) = (editor.document().uri_string(), editor.document().lines.len());
        let has_provider = !self.code_lens_providers(editor).is_empty();
        let cached = self.code_lens_cache().iter().find(|item| item.uri == uri && item.line_count == line_count).map(|item| (item.lenses.clone(), item.serial));
        self.render_code_lenses(cached.iter().flat_map(|(lenses, _)| lenses.clone()).collect());
        if has_provider {
            return self.schedule_code_lenses(cx);
        }
        let Some((_, serial)) = cached else { return };
        self.code_lenses.expire_cached = Some(cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(Duration::from_secs(30)).await;
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.code_lenses.expire_cached = None;
                let cache = workbench.code_lens_cache();
                let Some(index) = cache.iter().position(|item| item.uri == uri && item.serial == serial) else { return };
                cache.remove(index);
                workbench.code_lenses.model_id = None;
                workbench.code_lens_model_changed(cx);
                cx.notify();
            });
        }));
    }

    /// `CodeLensCache`, read on first use from `codelens/cache2`: each line a lens there with an empty range of 10.
    fn code_lens_cache(&mut self) -> &mut Vec<CachedLenses> {
        if self.code_lenses.cache.is_none() {
            let raw: Value = self.workspace_storage.lock().unwrap().get(CACHE_KEY).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
            let mut cache = Vec::new();
            for (uri, item) in raw.as_object().into_iter().flatten() {
                let lines = item["lines"].as_array().into_iter().flatten().filter_map(Value::as_u64);
                let lenses = lines.map(|line| Lens { handle: None, own: false, symbol: json!({ "range": { "startLineNumber": line, "startColumn": 1, "endLineNumber": line, "endColumn": 11 } }) }).collect();
                self.code_lenses.cache_serial += 1;
                cache.push(CachedLenses { uri: uri.clone(), line_count: item["lineCount"].as_u64().unwrap_or(0) as usize, lenses, serial: self.code_lenses.cache_serial });
            }
            self.code_lenses.cache = Some(cache);
        }
        self.code_lenses.cache.as_mut().expect("read above")
    }

    /// `CodeLensCache.put` of the shown lenses: commands keep their titles, without ids. `LRUCache(20, 0.75)` keeps
    /// the newest 15 once it passes 20.
    fn put_code_lenses_in_cache(&mut self) {
        let Some(editor) = self.editors.active().filter(|editor| Some(editor.model_id) == self.code_lenses.model_id) else { return };
        let (uri, line_count) = (editor.document().uri_string(), editor.document().lines.len());
        let mut lenses = Vec::new();
        for lens in self.code_lenses.groups.iter().flat_map(|group| &group.lenses).filter(|lens| !lens.own) {
            let mut symbol = json!({ "range": lens.symbol["range"] });
            if let Some(title) = lens.symbol["command"]["title"].as_str() {
                symbol["command"] = json!({ "id": "", "title": title });
            }
            lenses.push(Lens { handle: None, own: false, symbol });
        }
        self.code_lenses.cache_serial += 1;
        let serial = self.code_lenses.cache_serial;
        let cache = self.code_lens_cache();
        cache.retain(|item| item.uri != uri);
        cache.push(CachedLenses { uri, line_count, lenses, serial });
        if cache.len() > 20 {
            let excess = cache.len() - 15;
            cache.drain(..excess);
        }
    }

    /// `CodeLensCache` on shutdown: per model its line count and the lines with lenses.
    pub(super) fn save_code_lens_cache(&mut self) {
        let Some(cache) = &self.code_lenses.cache else { return };
        let mut data = serde_json::Map::new();
        for item in cache {
            let mut lines: Vec<u64> = Vec::new();
            for line in item.lenses.iter().filter_map(|lens| lens.symbol["range"]["startLineNumber"].as_u64()) {
                if !lines.contains(&line) {
                    lines.push(line);
                }
            }
            data.insert(item.uri.clone(), json!({ "lineCount": item.line_count, "lines": lines }));
        }
        let mut storage = self.workspace_storage.lock().unwrap();
        storage.delete("codelens/cache");
        storage.set(CACHE_KEY, Value::Object(data).to_string());
    }

    /// `onDidChangeModelContent`: the lenses ask again and pending resolves stop; a group whose line now holds
    /// another group's lenses goes.
    pub(super) fn code_lens_content_changed(&mut self, cx: &mut Context<Self>) {
        if self.code_lenses.groups.is_empty() && self.code_lenses.provide.is_none() {
            return;
        }
        if let Some(editor) = lens_editor(&mut self.editors, self.code_lenses.model_id) {
            let mut last_line = None;
            let mut removed = Vec::new();
            for (index, group) in self.code_lenses.groups.iter().enumerate() {
                let line = editor.view_zone(group.zone_id).and_then(|zone| zone.anchor).map(|anchor| anchor.line);
                if line.is_none() || line == last_line {
                    removed.push(index);
                } else {
                    last_line = line;
                }
            }
            for index in removed.into_iter().rev() {
                let group = self.code_lenses.groups.remove(index);
                editor.remove_view_zone(group.zone_id);
            }
        }
        self.code_lenses.resolve = None;
        self.schedule_code_lenses(cx);
    }

    /// `onDidScrollChange`: the lenses that came into view resolve soon.
    pub(super) fn code_lens_scrolled(&mut self, cx: &mut Context<Self>) {
        if !self.code_lenses.groups.is_empty() {
            self.resolve_code_lenses_soon(cx);
        }
    }

    /// The registry changed (`onDidChange` of `codeLensProvider`): the model asks again, or drops its lenses when
    /// no provider is left.
    pub(super) fn code_lens_registrations_changed(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active() else { return };
        match self.code_lens_providers(editor).is_empty() {
            true => {
                self.dispose_code_lenses();
                self.render_code_lenses(Vec::new());
                cx.notify();
            }
            false => self.schedule_code_lenses(cx),
        }
    }

    /// `$emitCodeLensEvent`: a provider of the model changed its lenses.
    pub(crate) fn code_lens_provider_changed(&mut self, event_handle: u64, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active() else { return };
        if !self.host.is_document(editor) {
            return;
        }
        let uri = editor.document().uri();
        let language = editor.document().language_id.clone();
        let candidate = Candidate { uri: &uri, language: &language };
        if self.language_features.ordered(REGISTER, &candidate).iter().any(|registration| registration.event_handle == Some(event_handle)) {
            self.schedule_code_lenses(cx);
        }
    }

    /// The active editor is another now. Its lenses stay while another group shows it, as each code editor has a
    /// controller of its own upstream.
    fn leave_code_lenses(&mut self) {
        let shown = self.code_lenses.model_id.filter(|&id| self.editors.is_shown_in_other_group(id));
        if let Some(model_id) = shown.filter(|_| !self.code_lenses.groups.is_empty()) {
            let (groups, caches) = (std::mem::take(&mut self.code_lenses.groups), std::mem::take(&mut self.code_lenses.caches));
            self.code_lenses.others.push(OtherLenses { model_id, groups, caches });
        }
        self.dispose_code_lenses();
    }

    /// The lenses of an editor that neither another group nor the active one (`active`) shows any more go.
    fn drop_hidden_code_lenses(&mut self, active: Option<u32>) {
        let others = std::mem::take(&mut self.code_lenses.others);
        let (shown, hidden): (Vec<_>, Vec<_>) = others.into_iter().partition(|other| active == Some(other.model_id) || self.editors.is_shown_in_other_group(other.model_id));
        self.code_lenses.others = shown;
        for other in hidden {
            if let Some(editor) = lens_editor(&mut self.editors, Some(other.model_id)) {
                editor.remove_view_zones(other.groups.iter().map(|group| group.zone_id));
            }
            self.release_code_lens_lists(other.caches);
        }
    }

    /// `_disposeAllLenses` and the lists they came from.
    fn dispose_code_lenses(&mut self) {
        let groups = std::mem::take(&mut self.code_lenses.groups);
        if let Some(editor) = lens_editor(&mut self.editors, self.code_lenses.model_id) {
            for group in &groups {
                editor.remove_view_zone(group.zone_id);
            }
        }
        let caches = std::mem::take(&mut self.code_lenses.caches);
        self.release_code_lens_lists(caches);
        self.code_lenses.provide = None;
        self.code_lenses.expire_cached = None;
        self.code_lenses.resolve = None;
    }

    /// `onDidFocusEditorText` asks the providers again; `onDidBlurEditorText` cancels a request not yet sent.
    pub(super) fn code_lens_text_focus_changed(&mut self, focused: bool, cx: &mut Context<Self>) {
        if focused {
            self.schedule_code_lenses(cx);
        } else if self.code_lenses.provide_delayed {
            self.code_lenses.provide = None;
            self.code_lenses.provide_delayed = false;
        }
    }

    fn release_code_lens_lists(&self, caches: Vec<(u64, u64)>) {
        for (handle, cache_id) in caches {
            self.host.send("ExtHostLanguageFeatures", "$releaseCodeLenses", vec![json!(handle), json!(cache_id)]);
        }
    }

    /// The `RunOnceScheduler` that asks the providers 250ms after the last request for it.
    fn schedule_code_lenses(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active().filter(|editor| Some(editor.model_id) == self.code_lenses.model_id) else { return };
        let uri = editor.document().uri();
        let handles = self.code_lens_providers(editor);
        if handles.is_empty() || self.suggest_setting(editor, "editor.codeLens") == json!(false) {
            return;
        }
        self.code_lenses.provide_delayed = true;
        self.code_lenses.provide = Some(cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(DELAY).await;
            let Ok(calls) = workbench.update(cx, |workbench, _| {
                workbench.code_lenses.provide_delayed = false;
                handles.iter().map(|&handle| (handle, workbench.host.call_cancellable("ExtHostLanguageFeatures", "$provideCodeLenses", vec![json!(handle), uri.clone()]))).collect::<Vec<_>>()
            }) else {
                return;
            };
            let (lenses, caches) = collect_code_lenses(calls).await;
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.code_lenses.provide = None;
                let old = std::mem::replace(&mut workbench.code_lenses.caches, caches);
                workbench.render_code_lenses(lenses);
                workbench.put_code_lenses_in_cache();
                workbench.release_code_lens_lists(old);
                workbench.resolve_code_lenses_soon(cx);
                match workbench.code_lenses.model_id {
                    Some(id) => workbench.notify_editor_parts(Some(id), cx),
                    None => cx.notify(),
                }
            });
        }));
    }

    /// `_renderCodeLensSymbols`: the lenses grouped by line; a group on a line that had one keeps its zone and what
    /// it shows, the others get a zone; the lines in view stay where they were (`StableEditorScrollState`).
    fn render_code_lenses(&mut self, lenses: Vec<Lens>) {
        let lenses = self.with_own_lenses(lenses);
        let viewport = self.editors.viewport;
        let height = self.code_lens_height();
        let mut old = std::mem::take(&mut self.code_lenses.groups);
        let Some(editor) = lens_editor(&mut self.editors, self.code_lenses.model_id) else { return };
        let line_count = editor.document().lines.len();
        let mut groups: Vec<(usize, Vec<Lens>)> = Vec::new();
        for lens in lenses {
            let line = lens.symbol["range"]["startLineNumber"].as_u64().unwrap_or(0) as usize;
            if line < 1 || line > line_count {
                continue;
            }
            match groups.last_mut() {
                Some((last, group)) if *last == line - 1 => group.push(lens),
                _ => groups.push((line - 1, vec![lens])),
            }
        }
        if groups.is_empty() && old.is_empty() {
            return;
        }
        // `StableEditorScrollState` leaves an editor at the top of the file alone.
        let scroll_top = editor.scroll.top;
        let first_view_line = editor.view_line_at(scroll_top, viewport);
        let offset = scroll_top - editor.line_top(first_view_line, viewport);
        let mut new_groups = Vec::new();
        for (line, lenses) in groups {
            let existing = old.iter().position(|group| editor.view_zone(group.zone_id).and_then(|zone| zone.anchor).is_some_and(|anchor| anchor.line == line));
            match existing {
                Some(index) => {
                    let mut group = old.remove(index);
                    let had_own = group.lenses.iter().filter(|lens| lens.own).count();
                    let own: Vec<_> = lenses.iter().filter(|lens| lens.own).map(|lens| Some(lens.symbol.clone())).collect();
                    if had_own + own.len() > 0 {
                        // Known without a resolve, and first in their line.
                        let provided = group.shown.take().unwrap_or_default().into_iter().skip(had_own);
                        group.shown = Some(own.into_iter().chain(provided).collect()).filter(|shown: &Vec<_>| !shown.is_empty());
                    }
                    new_groups.push(LensGroup { lenses, ..group });
                }
                None => {
                    let with_commands: Vec<Option<Value>> = lenses.iter().filter(|lens| !lens.symbol["command"].is_null()).map(|lens| Some(lens.symbol.clone())).collect();
                    let zone_id = editor.add_view_zone_before(line, height);
                    new_groups.push(LensGroup { zone_id, lenses, shown: (!with_commands.is_empty()).then_some(with_commands), fade_in: false });
                }
            }
        }
        for group in old {
            editor.remove_view_zone(group.zone_id);
        }
        if scroll_top != 0. {
            let top = editor.line_top(first_view_line, viewport) + offset;
            editor.set_scroll(top, editor.scroll.left, viewport);
        }
        self.code_lenses.groups = new_groups;
    }

    /// The providers' lenses and Knox's, by line; Knox's are the first of theirs.
    fn with_own_lenses(&self, mut lenses: Vec<Lens>) -> Vec<Lens> {
        let Some(editor) = self.editors.active().filter(|editor| Some(editor.model_id) == self.code_lenses.model_id) else { return lenses };
        let own = self.inline_diff_lenses(editor);
        if own.is_empty() || self.suggest_setting(editor, "editor.codeLens") == json!(false) {
            return lenses;
        }
        let range = |line: usize| json!({ "startLineNumber": line + 1, "startColumn": 1, "endLineNumber": line + 1, "endColumn": 1 });
        let mut all: Vec<_> = own.into_iter().map(|(line, command)| Lens { handle: None, own: true, symbol: json!({ "range": range(line), "command": command }) }).collect();
        all.append(&mut lenses);
        all.sort_by_key(|lens| lens.symbol["range"]["startLineNumber"].as_u64());
        all
    }

    /// Knox's lenses are others now; the providers' stay, on the lines they are on.
    pub(super) fn refresh_own_code_lenses(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active().filter(|editor| Some(editor.model_id) == self.code_lenses.model_id) else { return };
        let mut lenses = Vec::new();
        for group in &self.code_lenses.groups {
            let Some(anchor) = editor.view_zone(group.zone_id).and_then(|zone| zone.anchor) else { continue };
            for mut lens in group.lenses.iter().filter(|lens| !lens.own).cloned() {
                lens.symbol["range"]["startLineNumber"] = json!(anchor.line + 1);
                lenses.push(lens);
            }
        }
        self.render_code_lenses(lenses);
        self.resolve_code_lenses_soon(cx);
    }

    /// `_getLayoutInfo`: the lens font is `editor.codeLensFontSize`, or 90% of the editor's; the zone is that size
    /// times the editor's line height factor, at least 1.3.
    pub(super) fn code_lens_font_size(&self) -> f32 {
        let editor = self.editors.active();
        let size = editor.map(|editor| self.suggest_setting(editor, "editor.codeLensFontSize")).and_then(|size| size.as_f64()).unwrap_or(0.) as f32;
        let font_size = self.active_editor_font_size();
        if size < 5. { (font_size * 0.9).floor() } else { size }
    }

    pub(super) fn code_lens_height(&self) -> f32 {
        let font_size = self.active_editor_font_size();
        let factor = (self.editors.viewport.line_height / font_size).max(1.3);
        (self.code_lens_font_size() * factor).floor()
    }

    fn resolve_code_lenses_soon(&mut self, cx: &mut Context<Self>) {
        self.code_lenses.resolve = Some(cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(DELAY).await;
            let _ = workbench.update(cx, |workbench, cx| workbench.resolve_code_lenses_in_viewport(cx));
        }));
    }

    /// `_resolveCodeLensesInViewport`: the groups whose zone is in view resolve their lenses without a command;
    /// each group then shows its lenses, a failed resolve leaving a gap.
    fn resolve_code_lenses_in_viewport(&mut self, cx: &mut Context<Self>) {
        let viewport = self.editors.viewport;
        let Some(editor) = self.editors.active().filter(|editor| Some(editor.model_id) == self.code_lenses.model_id) else { return };
        let mut requests = Vec::new();
        for (index, group) in self.code_lenses.groups.iter().enumerate() {
            let Some(top) = editor.view_zone_top(group.zone_id, viewport) else { continue };
            let height = editor.view_zone(group.zone_id).map_or(0., |zone| zone.height);
            if top + height <= editor.scroll.top || top >= editor.scroll.top + viewport.height {
                continue;
            }
            let calls: Vec<_> = group
                .lenses
                .iter()
                .map(|lens| match (lens.handle, lens.symbol["command"].is_null()) {
                    (Some(handle), true) => Err(self.host.call_cancellable("ExtHostLanguageFeatures", "$resolveCodeLens", vec![json!(handle), lens.symbol.clone()])),
                    _ => Ok(lens.symbol.clone()),
                })
                .collect();
            requests.push((index, group.zone_id, calls));
        }
        if requests.is_empty() {
            return;
        }
        self.code_lenses.resolve = Some(cx.spawn(async move |workbench, cx| {
            let mut resolved = Vec::new();
            for (index, zone_id, calls) in requests {
                let mut symbols = Vec::new();
                for call in calls {
                    symbols.push(match call {
                        Ok(symbol) => Some(symbol),
                        Err(call) => call.await.ok().and_then(Result::ok).filter(|symbol| !symbol.is_null()),
                    });
                }
                resolved.push((index, zone_id, symbols));
            }
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.code_lenses.resolve = None;
                for (index, zone_id, symbols) in resolved {
                    let Some(group) = workbench.code_lenses.groups.get_mut(index).filter(|group| group.zone_id == zone_id) else { continue };
                    for (lens, symbol) in group.lenses.iter_mut().zip(&symbols) {
                        if let Some(command) = symbol.as_ref().map(|symbol| &symbol["command"]).filter(|command| !command.is_null()) {
                            lens.symbol["command"] = command.clone();
                        }
                    }
                    let was_empty = group.shown.as_ref().is_none_or(|shown| shown.iter().all(Option::is_none));
                    group.fade_in |= was_empty && symbols.iter().any(Option::is_some);
                    group.shown = Some(symbols);
                }
                workbench.put_code_lenses_in_cache();
                cx.notify();
            });
        }));
    }

    /// `CodeLensContentWidget`s over their zones, at the line's first non-whitespace column.
    pub(super) fn code_lens_widgets(&self, editor: &OpenEditor, content_left: f32, char_width: f32, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let groups = if self.code_lenses.model_id == Some(editor.model_id) {
            &self.code_lenses.groups
        } else {
            let Some(other) = self.code_lenses.others.iter().find(|other| other.model_id == editor.model_id) else { return Vec::new() };
            &other.groups
        };
        let viewport = self.editors.viewport;
        let font_size = self.code_lens_font_size();
        let height = self.code_lens_height();
        // `--vscode-editorCodeLens-fontFamily` is set only for a non-empty setting; the UI font is inherited otherwise.
        let family = self.suggest_setting(editor, "editor.codeLensFontFamily");
        let family = family.as_str().filter(|family| !family.is_empty()).unwrap_or(UI_FONT).to_owned();
        let foreground = self.color("editorCodeLens.foreground");
        let active = self.color("editorLink.activeForeground");
        // Zones are numbered per editor, and two groups draw theirs in one frame.
        let id_base = (editor.model_id as usize) << 32;
        let mut widgets = Vec::new();
        for group in groups {
            let (Some(shown), Some(zone)) = (&group.shown, editor.view_zone(group.zone_id)) else { continue };
            let Some(top) = editor.view_zone_top(group.zone_id, viewport) else { continue };
            let line = zone.anchor.expect("code lens zones sit above a line").line;
            let first = {
                let text = &editor.document().lines[line];
                text.chars().position(|character| !character.is_whitespace()).unwrap_or(text.chars().count())
            };
            let left = content_left + editor.column_x_of(line, first) * char_width - editor.scroll.left;
            let mut widget = div()
                .absolute()
                .left(px(left))
                .top(px(top - editor.scroll.top))
                .h(px(height))
                .pr(px(font_size * 0.5))
                .flex()
                .items_center()
                .whitespace_nowrap()
                .overflow_hidden()
                .debug_selector({
                    let family = family.clone();
                    let is_inactive = self.editor_groups.drawing_inactive;
                    move || if is_inactive { "code-lens inactive".into() } else { format!("code-lens {family}") }
                })
                .font_family(family.clone())
                .text_size(px(font_size))
                .line_height(px(height))
                .text_color(foreground);
            if !shown.iter().any(Option::is_some) {
                widgets.push(widget.child("no commands").into_any_element());
                continue;
            }
            for (index, symbol) in shown.iter().enumerate() {
                let Some(command) = symbol.as_ref().map(|symbol| &symbol["command"]).filter(|command| !command.is_null()) else { continue };
                let title = self.code_lens_title(command["title"].as_str().unwrap_or_default().trim(), font_size, foreground);
                match command["id"].as_str().filter(|id| !id.is_empty()) {
                    Some(id) => {
                        let in_group = self.editors.id;
                        let (id, args) = (id.to_owned(), command["arguments"].as_array().cloned().unwrap_or_default());
                        let link = div()
                            .id(("code-lens", id_base + group.zone_id as usize * 1000 + index))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .hover(move |style| style.text_color(active))
                            .child(title)
                            .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, _, window, cx| {
                                cx.stop_propagation();
                                if workbench.editors.id != in_group {
                                    workbench.focus_group(in_group, window, cx);
                                }
                                workbench.run_code_lens_command(&id, args.clone(), window, cx);
                            }));
                        widget = widget.child(link);
                    }
                    None => widget = widget.child(div().flex().items_center().child(title)),
                }
                if index + 1 < shown.len() {
                    widget = widget.child("\u{a0}|\u{a0}");
                }
            }
            match group.fade_in {
                true => widgets.push(widget.debug_selector(|| "code-lens fadein".into()).with_animation(("code-lens-fadein", id_base + group.zone_id as usize), Animation::new(Duration::from_millis(100)), |widget, delta| widget.opacity(delta)).into_any_element()),
                false => widgets.push(widget.into_any_element()),
            }
        }
        widgets
    }

    /// `renderLabelWithIcons`: `$(name)` draws a codicon in the lens color.
    fn code_lens_title(&self, title: &str, font_size: f32, color: gpui::Rgba) -> gpui::Div {
        let chars: Vec<char> = title.chars().collect();
        let mut row = div().flex().items_center();
        let mut text = String::new();
        let mut index = 0;
        while index < chars.len() {
            if let Some((name, length)) = icon_at(&chars[index..]) {
                if !text.is_empty() {
                    row = row.child(std::mem::take(&mut text));
                }
                row = row.child(self.icon(&name, font_size, font_size, color));
                index += length;
                continue;
            }
            text.push(chars[index]);
            index += 1;
        }
        if !text.is_empty() {
            row = row.child(text);
        }
        row
    }

    /// A lens command runs; its failure is an error notification.
    pub(super) fn run_code_lens_command(&mut self, id: &str, args: Vec<Value>, window: &mut Window, cx: &mut Context<Self>) {
        self.run_command_until_done(id, args, window, cx).detach();
    }

    /// `run_code_lens_command` as a task that ends when the command is done, with whether it succeeded.
    pub(super) fn run_command_until_done(&mut self, id: &str, args: Vec<Value>, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let outcome = self.execute_command(id, args, window, cx);
        let pending = match outcome {
            Outcome::Ready(Ok(_)) => return Task::ready(true),
            Outcome::Ready(Err(error)) => {
                self.notify_error(error_message(&error));
                return Task::ready(false);
            }
            Outcome::Pending(pending) => pending,
        };
        cx.spawn(async move |workbench, cx| match pending.await {
            Ok(Ok(_)) => true,
            Ok(Err(error)) => {
                let _ = workbench.update(cx, |workbench, cx| {
                    workbench.notify_error(error_message(&error));
                    cx.notify();
                });
                false
            }
            Err(_) => false,
        })
    }

    /// `ShowLensesInCurrentLine`: a pick of the resolved lens commands on the cursor's line.
    fn show_lenses_in_current_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active().filter(|editor| Some(editor.model_id) == self.code_lenses.model_id) else { return };
        let line = editor.selection().head.line;
        let mut rows = Vec::new();
        for lens in self.code_lenses.groups.iter().flat_map(|group| &group.lenses) {
            let command = &lens.symbol["command"];
            if command.is_null() || lens.symbol["range"]["startLineNumber"].as_u64() != Some(line as u64 + 1) {
                continue;
            }
            let pick = StatusPick::ExtensionCommand(command["id"].as_str().unwrap_or_default().to_owned(), command["arguments"].as_array().cloned().unwrap_or_default());
            rows.push((Entry::Item(label_item(command["title"].as_str().unwrap_or_default())), pick));
        }
        if rows.is_empty() {
            return;
        }
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(crate::nls::localize_key(Some("vs/editor/contrib/codelens/browser/codelensController#placeHolder"), "Select a command").into_owned());
        self.show_status_picker(input, rows, window, cx);
    }

    /// `_executeCodeLensProvider`: the lenses of a model; with `itemResolveCount`, the ones without a command up to
    /// that count resolved and the rest left out.
    fn execute_code_lens_provider(&mut self, args: &[Value], cx: &mut Context<Self>) -> Outcome {
        let Some(editor) = super::host_requests::uri_parts(&args.first().cloned().unwrap_or_default()).ok().and_then(|(scheme, path)| self.editors.model(scheme, &path)) else {
            return Outcome::Ready(Err(crate::commands::error_value("Illegal argument")));
        };
        let uri = editor.document().uri();
        let calls: Vec<_> = self.code_lens_providers(editor).into_iter().map(|handle| (handle, self.host.call_cancellable("ExtHostLanguageFeatures", "$provideCodeLenses", vec![json!(handle), uri.clone()]))).collect();
        let mut resolve_count = args.get(1).and_then(Value::as_u64);
        let (sender, receiver) = oneshot::channel();
        cx.spawn(async move |workbench, cx| {
            let (lenses, caches) = collect_code_lenses(calls).await;
            let mut result = Vec::new();
            for lens in lenses {
                let Some(count) = resolve_count.filter(|_| lens.symbol["command"].is_null()) else {
                    result.push(lens.symbol);
                    continue;
                };
                if count == 0 {
                    continue;
                }
                resolve_count = Some(count - 1);
                let Ok(call) = workbench.update(cx, |workbench, _| workbench.host.call_cancellable("ExtHostLanguageFeatures", "$resolveCodeLens", vec![json!(lens.handle.expect("a provided lens")), lens.symbol.clone()])) else { return };
                let resolved = call.await.ok().and_then(Result::ok).filter(|symbol| !symbol.is_null());
                result.push(resolved.unwrap_or(lens.symbol));
            }
            let _ = sender.send(Ok(Value::Array(result)));
            cx.background_executor().timer(Duration::from_millis(100)).await;
            let _ = workbench.update(cx, |workbench, _| workbench.release_code_lens_lists(caches));
        })
        .detach();
        Outcome::Pending(receiver)
    }
}

/// `getCodeLensModel` after the calls went out: the lenses by line, then provider order, then column.
async fn collect_code_lenses(calls: Vec<(u64, oneshot::Receiver<Result<Value, Value>>)>) -> (Vec<Lens>, Vec<(u64, u64)>) {
    let mut lenses = Vec::new();
    let mut caches = Vec::new();
    for (rank, (handle, call)) in calls.into_iter().enumerate() {
        let Ok(Ok(list)) = call.await else { continue };
        if let Some(cache_id) = list["cacheId"].as_u64() {
            caches.push((handle, cache_id));
        }
        for symbol in list["lenses"].as_array().into_iter().flatten() {
            lenses.push((rank, Lens { handle: Some(handle), own: false, symbol: symbol.clone() }));
        }
    }
    let start = |lens: &Lens, key: &str| lens.symbol["range"][key].as_u64().unwrap_or(0);
    lenses.sort_by_key(|(rank, lens)| (start(lens, "startLineNumber"), *rank, start(lens, "startColumn")));
    (lenses.into_iter().map(|(_, lens)| lens).collect(), caches)
}

/// The editor of the model the lenses are for.
fn lens_editor(editors: &mut crate::editor::EditorGroup, model_id: Option<u32>) -> Option<&mut OpenEditor> {
    editors.all_tabs_mut().find(|editor| Some(editor.model_id) == model_id)
}

fn error_message(error: &Value) -> String {
    error["message"].as_str().or(error.as_str()).unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests;
