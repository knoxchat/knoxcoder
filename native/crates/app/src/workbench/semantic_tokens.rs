//! documentSemanticTokens.ts, viewportSemanticTokens.ts and getSemanticTokens.ts: the semantic tokens of the open
//! models from the extensions' providers, styled by the theme over the TextMate tokens (sparseTokensStore.ts).

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::ops::Range;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use exthost::session::VSBUFFER_KEY;
use futures::channel::oneshot;
use gpui::{Context, FontStyle, FontWeight, HighlightStyle, Hsla, Rgba, StrikethroughStyle, Task, UnderlineStyle, px};
use serde_json::{Value, json};

use super::Workbench;
use crate::commands::Outcome;
use crate::editor::{ContentChange, OpenEditor, SharedModel, TextModel, char_column, expand_tabs};
use crate::language_feature_debounce::FeatureDebounce;
use crate::language_features::{Candidate, LanguageFeatures};
use crate::semantic_tokens::{
    SemanticToken, SemanticTokensDto, SemanticTokensLegend, SemanticTokensProviderStyling, TokenStyle, apply_content_change, apply_semantic_tokens_edits,
    decode_semantic_tokens_dto, is_semantic_coloring_enabled, to_multiline_tokens,
};

const DOCUMENT_REGISTER: &str = "$registerDocumentSemanticTokensProvider";
const RANGE_REGISTER: &str = "$registerDocumentRangeSemanticTokensProvider";

#[derive(Default)]
pub(super) struct SemanticTokens {
    /// `DocumentSemanticTokensFeature._watchers`, by model uri; the tokens are on the models.
    watchers: HashMap<String, ModelSemanticColoring>,
    /// The model the viewport requests are for: the active code editor's (`ViewportSemanticTokensContribution`).
    viewport_model: Option<u32>,
    /// `SemanticTokensStylingService.getStyling` per provider handle; a theme change drops them.
    stylings: HashMap<u64, SemanticTokensProviderStyling>,
    /// `_tokenizeViewport` while it is scheduled.
    viewport: Option<Task<()>>,
    /// `_outstandingRequests`, by request id.
    range_requests: Vec<(u64, Task<()>)>,
    next_range_request: u64,
    /// `ModelSemanticColoring`'s `_debounceInformation`: `REQUEST_MIN_DELAY` and `REQUEST_MAX_DELAY`.
    document_debounce: FeatureDebounce<300, 2000>,
    /// `ViewportSemanticTokensContribution`'s `_debounceInformation`.
    range_debounce: FeatureDebounce<100, 500>,
}

/// `ModelSemanticColoring`: the document requests of one model with semantic coloring on.
struct ModelSemanticColoring {
    /// Weak: the editors' strong counts decide when a model is disposed (`keep_or_dispose`).
    model: Weak<RefCell<TextModel>>,
    /// `isAttachedToEditor`: a group's code editor shows the model.
    attached: bool,
    /// `_currentDocumentResponse`
    response: Option<Response>,
    /// `_fetchDocumentSemanticTokens` while it is scheduled.
    fetch: Option<Task<()>>,
    /// The running document request (`_currentDocumentRequestCancellationTokenSource`).
    request: Option<Task<()>>,
    providers_changed_during_request: bool,
}

struct Response {
    handle: u64,
    result_id: u32,
    data: Vec<u32>,
}

type Call = (u64, oneshot::Receiver<Result<Value, Value>>);

/// An open model: its uri, the model, whether semantic coloring is on for it.
type OpenModel = (String, SharedModel, bool);

impl Workbench {
    pub(super) fn register_semantic_tokens(&mut self) {
        self.commands.register("_provideDocumentSemanticTokensLegend", |workbench, args, _, cx| workbench.provide_document_semantic_tokens_legend(&args, cx));
        self.commands.register("_provideDocumentSemanticTokens", |workbench, args, _, cx| workbench.provide_document_semantic_tokens(&args, cx));
        self.commands.register("_provideDocumentRangeSemanticTokensLegend", |workbench, args, _, cx| workbench.provide_document_range_semantic_tokens_legend(&args, cx));
        self.commands.register("_provideDocumentRangeSemanticTokens", |workbench, args, _, cx| workbench.provide_document_range_semantic_tokens(&args, cx));
    }

    /// The open models or the shown ones changed: a watcher for each new model with coloring on (`onModelAdded`),
    /// none for a closed one (`onModelRemoved`), a request when a model is shown or hidden (`onDidChangeAttached`);
    /// the viewport asks again for a new active model (`onDidChangeModel`).
    pub(super) fn semantic_tokens_model_changed(&mut self, cx: &mut Context<Self>) {
        let (models, shown) = self.semantic_models();
        let closed: Vec<String> = self
            .semantic_tokens
            .watchers
            .iter()
            .filter(|(uri, watcher)| !models.iter().any(|(open_uri, model, _)| open_uri == *uri && watcher.model.upgrade().is_some_and(|watched| Rc::ptr_eq(model, &watched))))
            .map(|(uri, _)| uri.clone())
            .collect();
        for uri in closed {
            self.dispose_semantic_coloring(&uri);
        }
        for (uri, model, enabled) in models {
            let attached = shown.iter().any(|shown| Rc::ptr_eq(shown, &model));
            match self.semantic_tokens.watchers.get_mut(&uri) {
                None if enabled => self.register_semantic_coloring(uri, model, attached, cx),
                Some(watcher) if watcher.attached != attached => {
                    watcher.attached = attached;
                    if watcher.fetch.is_none() {
                        let delay = self.document_tokens_delay(&uri);
                        self.schedule_document_tokens(&uri, delay, cx);
                    }
                }
                _ => {}
            }
        }
        let model_id = self.editors.active().map(|editor| editor.model_id);
        if model_id != self.semantic_tokens.viewport_model {
            self.semantic_tokens.viewport_model = model_id;
            self.cancel_range_requests();
            self.schedule_viewport_tokens(cx);
        }
        cx.notify();
    }

    /// Every open model once, and the models the groups' code editors show.
    fn semantic_models(&self) -> (Vec<OpenModel>, Vec<SharedModel>) {
        let groups = std::iter::once(self.editors.id).chain(self.editors.other_groups.iter().map(|group| group.id));
        let shown: Vec<&OpenEditor> = groups.filter_map(|id| self.editors.group_active(id)).map(|(editor, _)| editor).collect();
        let mut models: Vec<OpenModel> = Vec::new();
        for editor in self.editors.all_editors().chain(shown.iter().copied()) {
            if !models.iter().any(|(_, model, _)| Rc::ptr_eq(model, &editor.model)) {
                models.push((editor.document().uri_string(), editor.model.clone(), self.semantic_coloring_enabled(editor)));
            }
        }
        (models, shown.into_iter().map(|editor| editor.model.clone()).collect())
    }

    /// `onDidChangeContent` of the model at `uri`: its document request after the debounce; the viewport drops its
    /// requests and asks again. The tokens moved with the edit and a running request recorded it (`ModelSemanticTokens`).
    pub(super) fn semantic_tokens_content_changed(&mut self, uri: &str, cx: &mut Context<Self>) {
        if self.semantic_tokens.watchers.get(uri).is_some_and(|watcher| watcher.fetch.is_none()) {
            let delay = self.document_tokens_delay(uri);
            self.schedule_document_tokens(uri, delay, cx);
        }
        if self.editors.active().is_some_and(|editor| editor.document().uri_string() == uri) {
            self.cancel_range_requests();
            self.schedule_viewport_tokens(cx);
        }
    }

    /// The registries' `onDidChange`: `handleRegistryChange` of every watcher, and the viewport asks again.
    pub(super) fn semantic_tokens_providers_changed(&mut self, cx: &mut Context<Self>) {
        let uris: Vec<String> = self.semantic_tokens.watchers.keys().cloned().collect();
        for uri in uris {
            let delay = self.document_tokens_delay(&uri);
            self.schedule_document_tokens(&uri, delay, cx);
        }
        self.cancel_range_requests();
        self.schedule_viewport_tokens(cx);
    }

    /// `handleSettingOrThemeChange`: per model, the watcher goes when coloring turns off, comes when it turns on, and
    /// after a theme change drops the tokens and asks again (`handleThemeChange`).
    pub(super) fn semantic_tokens_settings_changed(&mut self, theme_changed: bool, cx: &mut Context<Self>) {
        if theme_changed {
            self.semantic_tokens.stylings.clear();
        }
        let (models, shown) = self.semantic_models();
        for (uri, model, enabled) in models {
            match (self.semantic_tokens.watchers.contains_key(&uri), enabled) {
                (true, false) => self.dispose_semantic_coloring(&uri),
                (false, true) => {
                    let attached = shown.iter().any(|shown| Rc::ptr_eq(shown, &model));
                    self.register_semantic_coloring(uri, model, attached, cx);
                }
                (true, true) if theme_changed => {
                    self.release_document_response(&uri);
                    model.borrow_mut().semantic_tokens.set(Vec::new(), false);
                    let delay = self.document_tokens_delay(&uri);
                    self.schedule_document_tokens(&uri, delay, cx);
                }
                _ => {}
            }
        }
        self.cancel_range_requests();
        self.schedule_viewport_tokens(cx);
        cx.notify();
    }

    /// `$emitDocumentSemanticTokensEvent` and `$emitDocumentRangeSemanticTokensEvent`: a provider changed its tokens
    /// (`handleProviderDidChange` of the watchers of its models, the range providers' `onDidChange`).
    pub(crate) fn semantic_tokens_event(&mut self, event_handle: u64, cx: &mut Context<Self>) {
        let fired = |model: &SharedModel, method: &str| {
            let document = &model.borrow().document;
            let candidate = Candidate { uri: &document.uri(), language: &document.language_id };
            self.language_features.ordered(method, &candidate).iter().any(|registration| registration.event_handle == Some(event_handle))
        };
        let document: Vec<String> = self.semantic_tokens.watchers.iter().filter(|(_, watcher)| watcher.model.upgrade().is_some_and(|model| fired(&model, DOCUMENT_REGISTER))).map(|(uri, _)| uri.clone()).collect();
        let range = self.editors.active().is_some_and(|editor| fired(&editor.model, RANGE_REGISTER));
        for uri in document {
            let watcher = self.semantic_tokens.watchers.get_mut(&uri).expect("listed above");
            match watcher.request.is_some() {
                true => watcher.providers_changed_during_request = true,
                false => self.schedule_document_tokens(&uri, Duration::ZERO, cx),
            }
        }
        if range {
            self.cancel_range_requests();
            self.schedule_viewport_tokens(cx);
        }
    }

    /// The semantic styles of line `index` over its tab-expanded text, to lay over the TextMate styles with
    /// `overlay_semantic_styles`.
    pub(super) fn semantic_token_styles(&self, editor: &OpenEditor, index: usize, tab_size: usize) -> Vec<(Range<usize>, HighlightStyle)> {
        let model = editor.text_model();
        let tokens = &model.semantic_tokens.tokens;
        let first = tokens.partition_point(|token| token.line < index);
        let text = &model.document.lines[index];
        let expanded = |utf16: u32| expand_tabs(&text.chars().take(char_column(text, utf16 as usize)).collect::<String>(), tab_size).len();
        let mut styles = Vec::new();
        for token in tokens[first..].iter().take_while(|token| token.line == index) {
            let (start, end) = (expanded(token.start), expanded(token.end));
            if start < end {
                styles.push((start..end, highlight(&token.style)));
            }
        }
        styles
    }

    /// inspectEditorTokens.ts `_computeSemanticTokens`: the first document provider's full tokens, else the first
    /// range provider's for line `line`, each with its legend; none while semantic coloring is off for the model.
    pub(super) fn inspector_semantic_tokens(&self, editor: &OpenEditor, line: usize) -> impl Future<Output = Result<Option<(Vec<u32>, SemanticTokensLegend)>, Value>> + use<> {
        let enabled = self.semantic_coloring_enabled(editor);
        let uri = editor.document().uri();
        let language = editor.document().language_id.clone();
        let candidate = Candidate { uri: &uri, language: &language };
        let first = |method| self.language_features.ordered(method, &candidate).first().map(|registration| (registration.handle, legend(&registration.metadata)));
        let (document, range) = (first(DOCUMENT_REGISTER), first(RANGE_REGISTER));
        let end_column = editor.document().lines[line].encode_utf16().count() + 1;
        let line_range = json!({ "startLineNumber": line + 1, "startColumn": 1, "endLineNumber": line + 1, "endColumn": end_column });
        let call = self.host.caller();
        async move {
            if !enabled {
                return Ok(None);
            }
            if let Some((handle, legend)) = document {
                let reply = call("ExtHostLanguageFeatures", "$provideDocumentSemanticTokens", vec![json!(handle), uri.clone(), json!(0)]).await;
                if let Some(SemanticTokensDto::Full { data, .. }) = decode_reply(&reply.unwrap_or(Ok(Value::Null))?) {
                    return Ok(Some((data, legend)));
                }
            }
            if let Some((handle, legend)) = range {
                let reply = call("ExtHostLanguageFeatures", "$provideDocumentRangeSemanticTokens", vec![json!(handle), uri, line_range]).await;
                if let Some(SemanticTokensDto::Full { data, .. }) = decode_reply(&reply.unwrap_or(Ok(Value::Null))?) {
                    return Ok(Some((data, legend)));
                }
            }
            Ok(None)
        }
    }

    /// `isSemanticColoringEnabled` for the model.
    pub(super) fn semantic_coloring_enabled(&self, editor: &OpenEditor) -> bool {
        is_semantic_coloring_enabled(&self.suggest_setting(editor, "editor.semanticHighlighting.enabled"), self.theme.semantic_highlighting)
    }

    /// `onDidChangeLanguage` of the model at `uri`: its response, running request and tokens go, its providers are
    /// asked at once; the viewport asks again (`onDidChangeModelLanguage`).
    pub(super) fn semantic_tokens_language_changed(&mut self, uri: &str, cx: &mut Context<Self>) {
        if self.semantic_tokens.watchers.contains_key(uri) {
            self.release_document_response(uri);
            let watcher = self.semantic_tokens.watchers.get_mut(uri).expect("checked above");
            watcher.request = None;
            if let Some(model) = watcher.model.upgrade() {
                let mut model = model.borrow_mut();
                model.semantic_tokens.pending_changes = None;
                model.semantic_tokens.set(Vec::new(), false);
            }
            self.schedule_document_tokens(uri, Duration::ZERO, cx);
        }
        self.cancel_range_requests();
        self.schedule_viewport_tokens(cx);
    }

    /// `new ModelSemanticColoring`: asks at once.
    fn register_semantic_coloring(&mut self, uri: String, model: SharedModel, attached: bool, cx: &mut Context<Self>) {
        let watcher = ModelSemanticColoring { model: Rc::downgrade(&model), attached, response: None, fetch: None, request: None, providers_changed_during_request: false };
        self.semantic_tokens.watchers.insert(uri.clone(), watcher);
        self.schedule_document_tokens(&uri, Duration::ZERO, cx);
    }

    /// `ModelSemanticColoring.dispose`
    fn dispose_semantic_coloring(&mut self, uri: &str) {
        self.release_document_response(uri);
        let watcher = self.semantic_tokens.watchers.remove(uri).expect("a watched model");
        if let Some(model) = watcher.model.upgrade() {
            let mut model = model.borrow_mut();
            model.semantic_tokens.pending_changes = None;
            model.semantic_tokens.set(Vec::new(), false);
        }
    }

    /// `SemanticTokensResponse.dispose`
    fn release_document_response(&mut self, uri: &str) {
        if let Some(response) = self.semantic_tokens.watchers.get_mut(uri).and_then(|watcher| watcher.response.take()) {
            self.release_semantic_tokens(response.handle, response.result_id);
        }
    }

    fn release_semantic_tokens(&self, handle: u64, result_id: u32) {
        self.host.send("ExtHostLanguageFeatures", "$releaseDocumentSemanticTokens", vec![json!(handle), json!(result_id)]);
    }

    /// `_debounceInformation.get(model)` of the document request.
    fn document_tokens_delay(&mut self, uri: &str) -> Duration {
        let Some(model) = self.semantic_tokens.watchers.get(uri).and_then(|watcher| watcher.model.upgrade()) else { return Duration::ZERO };
        let key = self.semantic_debounce_key(&model, DOCUMENT_REGISTER);
        self.semantic_tokens.document_debounce.get(&key)
    }

    /// The debounce's key: the model with every provider of `register` for it.
    fn semantic_debounce_key(&self, model: &SharedModel, register: &str) -> String {
        let document = &model.borrow().document;
        let uri = document.uri();
        let candidate = Candidate { uri: &uri, language: &document.language_id };
        let handles: Vec<u64> = self.language_features.ordered(register, &candidate).iter().map(|registration| registration.handle).collect();
        format!("{uri}{handles:?}")
    }

    /// `_fetchDocumentSemanticTokens.schedule(delay)`
    fn schedule_document_tokens(&mut self, uri: &str, delay: Duration, cx: &mut Context<Self>) {
        let Some(watcher) = self.semantic_tokens.watchers.get_mut(uri) else { return };
        let uri = uri.to_string();
        watcher.fetch = Some(cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(delay).await;
            let _ = workbench.update(cx, |workbench, cx| {
                if let Some(watcher) = workbench.semantic_tokens.watchers.get_mut(&uri) {
                    watcher.fetch = None;
                    workbench.fetch_document_semantic_tokens_now(&uri, cx);
                }
            });
        }));
    }

    /// `_fetchDocumentSemanticTokensNow`: the highest scoring providers, the last result's id to its provider; a
    /// model no code editor shows is not asked.
    fn fetch_document_semantic_tokens_now(&mut self, uri: &str, cx: &mut Context<Self>) {
        let watcher = &self.semantic_tokens.watchers[uri];
        if watcher.request.is_some() {
            return;
        }
        let Some(model) = watcher.model.upgrade() else { return };
        let (uri_value, language, line_count) = {
            let document = &model.borrow().document;
            (document.uri(), document.language_id.clone(), document.lines.len())
        };
        let candidate = Candidate { uri: &uri_value, language: &language };
        let handles = highest_group(&self.language_features, DOCUMENT_REGISTER, &candidate);
        if handles.is_empty() {
            if watcher.response.is_some() {
                model.borrow_mut().semantic_tokens.set(Vec::new(), false);
                cx.notify();
            }
            return;
        }
        if !watcher.attached {
            return;
        }
        let last = watcher.response.as_ref().map(|response| (response.handle, response.result_id));
        let calls: Vec<Call> = handles
            .into_iter()
            .map(|handle| {
                let previous_result_id = last.filter(|(last_handle, _)| *last_handle == handle).map_or(0, |(_, result_id)| result_id);
                (handle, self.host.call_cancellable("ExtHostLanguageFeatures", "$provideDocumentSemanticTokens", vec![json!(handle), uri_value.clone(), json!(previous_result_id)]))
            })
            .collect();
        model.borrow_mut().semantic_tokens.pending_changes = Some(Vec::new());
        let debounce_key = self.semantic_debounce_key(&model, DOCUMENT_REGISTER);
        let watcher = self.semantic_tokens.watchers.get_mut(uri).expect("checked above");
        watcher.providers_changed_during_request = false;
        let uri = uri.to_string();
        watcher.request = Some(cx.spawn(async move |workbench, cx| {
            let started = cx.background_executor().now();
            let result = document_semantic_tokens(calls).await;
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.semantic_tokens.document_debounce.update(&debounce_key, cx.background_executor().now() - started);
                workbench.document_semantic_tokens_answered(&uri, result, line_count, cx);
            });
        }));
    }

    fn document_semantic_tokens_answered(&mut self, uri: &str, result: Result<Option<(u64, Option<SemanticTokensDto>)>, Value>, line_count: usize, cx: &mut Context<Self>) {
        let watcher = self.semantic_tokens.watchers.get_mut(uri).expect("a disposed watcher drops its request");
        watcher.request = None;
        let Some(model) = watcher.model.upgrade() else { return };
        let pending_changes = model.borrow_mut().semantic_tokens.pending_changes.take().unwrap_or_default();
        match result {
            Ok(Some((handle, tokens))) => self.set_document_semantic_tokens(uri, Some(handle), tokens, line_count, &pending_changes, cx),
            Ok(None) => self.set_document_semantic_tokens(uri, None, None, line_count, &pending_changes, cx),
            // Upstream reads an error as tokens not available yet.
            Err(_) => self.reschedule_document_tokens_if_needed(uri, &pending_changes, cx),
        }
        cx.notify();
    }

    /// `_setDocumentSemanticTokens`: a delta applies to the last result's data; the changes made while the request
    /// ran move the new tokens.
    fn set_document_semantic_tokens(&mut self, uri: &str, provider: Option<u64>, tokens: Option<SemanticTokensDto>, line_count: usize, pending_changes: &[ContentChange], cx: &mut Context<Self>) {
        let watcher = self.semantic_tokens.watchers.get_mut(uri).expect("a watched model");
        let (model, current) = (watcher.model.upgrade(), watcher.response.take());
        if let Some(current) = &current {
            self.release_semantic_tokens(current.handle, current.result_id);
        }
        let Some(model) = model else { return };
        let Some(handle) = provider.filter(|handle| self.language_features.registration(*handle).is_some()) else {
            model.borrow_mut().semantic_tokens.set(Vec::new(), false);
            return;
        };
        let Some(tokens) = tokens else {
            model.borrow_mut().semantic_tokens.set(Vec::new(), true);
            self.reschedule_document_tokens_if_needed(uri, pending_changes, cx);
            return;
        };
        let (result_id, data) = match tokens {
            SemanticTokensDto::Full { id, data } => (id, data),
            SemanticTokensDto::Delta { id, deltas } => {
                let Some(current) = current else {
                    self.release_semantic_tokens(handle, id);
                    model.borrow_mut().semantic_tokens.set(Vec::new(), true);
                    return;
                };
                match apply_semantic_tokens_edits(&current.data, &deltas) {
                    Ok(data) => (id, data),
                    Err(_) => {
                        self.release_semantic_tokens(handle, id);
                        model.borrow_mut().semantic_tokens.set(Vec::new(), true);
                        self.schedule_document_tokens(uri, Duration::ZERO, cx);
                        return;
                    }
                }
            }
        };
        let language = model.borrow().document.language_id.clone();
        let mut styled = self.style_semantic_tokens(handle, &data, &language, line_count);
        for change in pending_changes {
            apply_content_change(&mut styled, change);
        }
        self.semantic_tokens.watchers.get_mut(uri).expect("a watched model").response = Some(Response { handle, result_id, data });
        model.borrow_mut().semantic_tokens.set(styled, true);
        self.reschedule_document_tokens_if_needed(uri, pending_changes, cx);
    }

    fn reschedule_document_tokens_if_needed(&mut self, uri: &str, pending_changes: &[ContentChange], cx: &mut Context<Self>) {
        let watcher = &self.semantic_tokens.watchers[uri];
        let changed = !pending_changes.is_empty() || watcher.providers_changed_during_request;
        if changed && watcher.fetch.is_none() {
            let delay = self.document_tokens_delay(uri);
            self.schedule_document_tokens(uri, delay, cx);
        }
    }

    /// `toMultilineTokens2` with the provider's styling (`getStyling`).
    fn style_semantic_tokens(&mut self, handle: u64, data: &[u32], language: &str, line_count: usize) -> Vec<SemanticToken> {
        let styling = match self.semantic_tokens.stylings.entry(handle) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let Some(registration) = self.language_features.registration(handle) else { return Vec::new() };
                entry.insert(SemanticTokensProviderStyling::new(legend(&registration.metadata)))
            }
        };
        let theme = &self.theme.semantic;
        let style_of = |token_type: &str, modifiers: &[&str], language: &str| theme.get_token_style_metadata(token_type, modifiers, language);
        let lines = to_multiline_tokens(data, styling, language, line_count, &style_of);
        let mut tokens = Vec::new();
        for (line, ranges) in lines.into_iter().enumerate() {
            tokens.extend(ranges.into_iter().map(|range| SemanticToken { line, start: range.start, end: range.end, style: range.style }));
        }
        tokens
    }

    fn schedule_viewport_tokens(&mut self, cx: &mut Context<Self>) {
        let delay = match self.editors.active() {
            Some(editor) => {
                let key = self.semantic_debounce_key(&editor.model, RANGE_REGISTER);
                self.semantic_tokens.range_debounce.get(&key)
            }
            None => Duration::ZERO,
        };
        self.semantic_tokens.viewport = Some(cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(delay).await;
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.semantic_tokens.viewport = None;
                workbench.tokenize_viewport_now(cx);
            });
        }));
    }

    /// `_cancelAll`
    fn cancel_range_requests(&mut self) {
        self.semantic_tokens.range_requests.clear();
    }

    /// `_tokenizeViewportNow`: without complete document tokens, the range providers are asked for the visible
    /// ranges and a viewport above and below them.
    fn tokenize_viewport_now(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active() else { return };
        if editor.text_model().semantic_tokens.complete {
            return;
        }
        let uri = editor.document().uri();
        let language = editor.document().language_id.clone();
        let candidate = Candidate { uri: &uri, language: &language };
        let handles = highest_group(&self.language_features, RANGE_REGISTER, &candidate);
        if !self.semantic_coloring_enabled(editor) || handles.is_empty() {
            let mut model = editor.model.borrow_mut();
            if !model.semantic_tokens.tokens.is_empty() {
                model.semantic_tokens.set(Vec::new(), false);
                cx.notify();
            }
            return;
        }
        let (model_id, version_id, line_count) = (editor.model_id, editor.text_model().version_id, editor.document().lines.len());
        let debounce_key = self.semantic_debounce_key(&editor.model, RANGE_REGISTER);
        for (first, last) in visible_ranges_plus_viewport_above_below(editor, self.editors.viewport) {
            let range = json!({ "startLineNumber": first + 1, "startColumn": 1, "endLineNumber": last + 1, "endColumn": editor.document().lines[last].encode_utf16().count() + 1 });
            let calls: Vec<Call> = handles
                .iter()
                .map(|&handle| (handle, self.host.call_cancellable("ExtHostLanguageFeatures", "$provideDocumentRangeSemanticTokens", vec![json!(handle), uri.clone(), range.clone()])))
                .collect();
            let id = self.semantic_tokens.next_range_request;
            self.semantic_tokens.next_range_request += 1;
            let debounce_key = debounce_key.clone();
            let request = cx.spawn(async move |workbench, cx| {
                let started = cx.background_executor().now();
                let result = range_semantic_tokens(calls).await;
                let _ = workbench.update(cx, |workbench, cx| {
                    workbench.semantic_tokens.range_debounce.update(&debounce_key, cx.background_executor().now() - started);
                    workbench.semantic_tokens.range_requests.retain(|(request, _)| *request != id);
                    workbench.range_semantic_tokens_answered(model_id, version_id, line_count, (first, last), result, cx);
                });
            });
            self.semantic_tokens.range_requests.push((id, request));
        }
    }

    /// `_requestRange`'s answer: dropped when the model changed since, else `setPartialSemanticTokens`.
    fn range_semantic_tokens_answered(&mut self, model_id: u32, version_id: u32, line_count: usize, (first, last): (usize, usize), result: Option<(u64, Option<Vec<u32>>)>, cx: &mut Context<Self>) {
        let Some((handle, Some(data))) = result else { return };
        let Some(editor) = self.editors.active().filter(|editor| (editor.model_id, editor.text_model().version_id) == (model_id, version_id)) else { return };
        if editor.text_model().semantic_tokens.complete {
            return;
        }
        let (model, language) = (editor.model.clone(), editor.document().language_id.clone());
        let new_tokens = self.style_semantic_tokens(handle, &data, &language, line_count);
        let first = new_tokens.first().map_or(first, |token| token.line.min(first));
        let last = new_tokens.last().map_or(last, |token| token.line.max(last));
        let mut model = model.borrow_mut();
        let tokens = &mut model.semantic_tokens.tokens;
        let start = tokens.partition_point(|token| token.line < first);
        let end = tokens.partition_point(|token| token.line <= last);
        tokens.splice(start..end, new_tokens);
        cx.notify();
    }

    /// `_provideDocumentSemanticTokensLegend`: the first provider's legend, else the range providers'.
    fn provide_document_semantic_tokens_legend(&mut self, args: &[Value], cx: &mut Context<Self>) -> Outcome {
        let editor = match self.command_model(args) {
            Ok(Some(editor)) => editor,
            Ok(None) => return Outcome::Ready(Ok(Value::Null)),
            Err(error) => return Outcome::Ready(Err(error)),
        };
        let uri = editor.document().uri();
        let language = editor.document().language_id.clone();
        let candidate = Candidate { uri: &uri, language: &language };
        let Some(&handle) = highest_group(&self.language_features, DOCUMENT_REGISTER, &candidate).first() else {
            return self.provide_document_range_semantic_tokens_legend(&[uri], cx);
        };
        Outcome::Ready(Ok(self.legend_value(handle)))
    }

    /// `_provideDocumentSemanticTokens`: the full tokens as an encoded `VSBuffer`, else the range providers' for the
    /// whole model.
    fn provide_document_semantic_tokens(&mut self, args: &[Value], cx: &mut Context<Self>) -> Outcome {
        let editor = match self.command_model(args) {
            Ok(Some(editor)) => editor,
            Ok(None) => return Outcome::Ready(Ok(Value::Null)),
            Err(error) => return Outcome::Ready(Err(error)),
        };
        let uri = editor.document().uri();
        let language = editor.document().language_id.clone();
        let candidate = Candidate { uri: &uri, language: &language };
        let handles = highest_group(&self.language_features, DOCUMENT_REGISTER, &candidate);
        if handles.is_empty() {
            let full_range = {
                let lines = &editor.document().lines;
                json!({ "startLineNumber": 1, "startColumn": 1, "endLineNumber": lines.len(), "endColumn": lines[lines.len() - 1].encode_utf16().count() + 1 })
            };
            return self.provide_document_range_semantic_tokens(&[uri, full_range], cx);
        }
        let calls: Vec<Call> = handles.into_iter().map(|handle| (handle, self.host.call_cancellable("ExtHostLanguageFeatures", "$provideDocumentSemanticTokens", vec![json!(handle), uri.clone(), json!(0)]))).collect();
        let call = self.host.caller();
        let (sender, receiver) = oneshot::channel();
        cx.spawn(async move |_, _| {
            let reply = match document_semantic_tokens(calls).await {
                Err(error) => Err(error),
                Ok(Some((handle, Some(SemanticTokensDto::Full { id, data })))) => {
                    let buffer = encode_full_tokens(&data);
                    drop(call("ExtHostLanguageFeatures", "$releaseDocumentSemanticTokens", vec![json!(handle), json!(id)]));
                    Ok(buffer)
                }
                Ok(_) => Ok(Value::Null),
            };
            let _ = sender.send(reply);
        })
        .detach();
        Outcome::Pending(receiver)
    }

    /// `_provideDocumentRangeSemanticTokensLegend`: one provider's legend; with several, the legend of the one whose
    /// tokens for the range win.
    fn provide_document_range_semantic_tokens_legend(&mut self, args: &[Value], cx: &mut Context<Self>) -> Outcome {
        let editor = match self.command_model(args) {
            Ok(Some(editor)) => editor,
            Ok(None) => return Outcome::Ready(Ok(Value::Null)),
            Err(error) => return Outcome::Ready(Err(error)),
        };
        let uri = editor.document().uri();
        let language = editor.document().language_id.clone();
        let candidate = Candidate { uri: &uri, language: &language };
        let handles = highest_group(&self.language_features, RANGE_REGISTER, &candidate);
        let range = args.get(1).filter(|range| is_range(range));
        let range = match (handles.len(), range) {
            (0, _) => return Outcome::Ready(Ok(Value::Null)),
            (1, _) | (_, None) => return Outcome::Ready(Ok(self.legend_value(handles[0]))),
            (_, Some(range)) => range.clone(),
        };
        let legends: Vec<(u64, Value)> = handles.iter().map(|&handle| (handle, self.legend_value(handle))).collect();
        let calls: Vec<Call> = handles.into_iter().map(|handle| (handle, self.host.call_cancellable("ExtHostLanguageFeatures", "$provideDocumentRangeSemanticTokens", vec![json!(handle), uri.clone(), range.clone()]))).collect();
        let (sender, receiver) = oneshot::channel();
        cx.spawn(async move |_, _| {
            let legend = match range_semantic_tokens(calls).await {
                Some((handle, _)) => legends.into_iter().find(|(legend_handle, _)| *legend_handle == handle).map_or(Value::Null, |(_, legend)| legend),
                None => Value::Null,
            };
            let _ = sender.send(Ok(legend));
        })
        .detach();
        Outcome::Pending(receiver)
    }

    /// `_provideDocumentRangeSemanticTokens`: the range's tokens as an encoded `VSBuffer`.
    fn provide_document_range_semantic_tokens(&mut self, args: &[Value], cx: &mut Context<Self>) -> Outcome {
        let model = match self.command_model(args) {
            Ok(model) => model,
            Err(error) => return Outcome::Ready(Err(error)),
        };
        let Some(range) = args.get(1).filter(|range| is_range(range)).cloned() else {
            return Outcome::Ready(Err(exthost::main_thread::serialized_error("Unexpected type")));
        };
        let Some(editor) = model else { return Outcome::Ready(Ok(Value::Null)) };
        let uri = editor.document().uri();
        let language = editor.document().language_id.clone();
        let candidate = Candidate { uri: &uri, language: &language };
        let handles = highest_group(&self.language_features, RANGE_REGISTER, &candidate);
        let calls: Vec<Call> = handles.into_iter().map(|handle| (handle, self.host.call_cancellable("ExtHostLanguageFeatures", "$provideDocumentRangeSemanticTokens", vec![json!(handle), uri.clone(), range.clone()]))).collect();
        let (sender, receiver) = oneshot::channel();
        cx.spawn(async move |_, _| {
            let buffer = match range_semantic_tokens(calls).await {
                Some((_, Some(data))) => encode_full_tokens(&data),
                _ => Value::Null,
            };
            let _ = sender.send(Ok(buffer));
        })
        .detach();
        Outcome::Pending(receiver)
    }

    /// The model of a command's `uri` argument (`assertType(uri instanceof URI)`, `getModel`).
    fn command_model(&self, args: &[Value]) -> Result<Option<&OpenEditor>, Value> {
        let (scheme, path) = super::host_requests::uri_parts(args.first().unwrap_or(&Value::Null))?;
        Ok(self.editors.model(scheme, &path))
    }

    /// `getLegend()`: the legend the provider registered with.
    fn legend_value(&self, handle: u64) -> Value {
        self.language_features.registration(handle).map_or(Value::Null, |registration| registration.metadata.clone())
    }
}

/// `orderedGroups(model)[0]`: the handles of the best scoring providers.
fn highest_group(language_features: &LanguageFeatures, method: &str, candidate: &Candidate) -> Vec<u64> {
    let groups = language_features.ordered_groups(method, candidate);
    groups.first().map_or(Vec::new(), |group| group.iter().map(|registration| registration.handle).collect())
}

fn legend(value: &Value) -> SemanticTokensLegend {
    let strings = |key: &str| value[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    SemanticTokensLegend { token_types: strings("tokenTypes"), token_modifiers: strings("tokenModifiers") }
}

/// `Range.isIRange`
fn is_range(value: &Value) -> bool {
    ["startLineNumber", "startColumn", "endLineNumber", "endColumn"].iter().all(|key| value[key].is_number())
}

/// `getDocumentSemanticTokens` with `MainThreadDocumentSemanticTokensProvider`: the first provider that threw, else
/// the first with tokens, else the first.
async fn document_semantic_tokens(calls: Vec<Call>) -> Result<Option<(u64, Option<SemanticTokensDto>)>, Value> {
    let mut results = Vec::new();
    for (handle, call) in calls {
        let result = match call.await {
            Ok(Ok(reply)) => Ok(decode_reply(&reply)),
            Ok(Err(error)) => Err(error),
            Err(oneshot::Canceled) => Err(Value::Null),
        };
        results.push((handle, result));
    }
    let first = results.first().map(|(handle, _)| *handle);
    for (handle, result) in results {
        if let Some(tokens) = result? {
            return Ok(Some((handle, Some(tokens))));
        }
    }
    Ok(first.map(|handle| (handle, None)))
}

/// `getDocumentRangeSemanticTokens` with `MainThreadDocumentRangeSemanticTokensProvider`: a provider that threw or
/// answered a delta counts as no tokens.
async fn range_semantic_tokens(calls: Vec<Call>) -> Option<(u64, Option<Vec<u32>>)> {
    let mut results = Vec::new();
    for (handle, call) in calls {
        let data = match call.await {
            Ok(Ok(reply)) => match decode_reply(&reply) {
                Some(SemanticTokensDto::Full { data, .. }) => Some(data),
                _ => None,
            },
            _ => None,
        };
        results.push((handle, data));
    }
    let first = results.first().map(|(handle, _)| *handle);
    results.into_iter().find(|(_, data)| data.is_some()).or(first.map(|handle| (handle, None)))
}

/// A `VSBuffer` reply arrives as the array of its bytes; `null` is no tokens.
fn decode_reply(reply: &Value) -> Option<SemanticTokensDto> {
    let bytes: Vec<u8> = reply.as_array()?.iter().map(|byte| byte.as_u64().and_then(|byte| u8::try_from(byte).ok())).collect::<Option<_>>()?;
    decode_semantic_tokens_dto(&bytes)
}

/// `encodeSemanticTokensDto({ id: 0, type: 'full', data })` as the `VSBuffer` a command answers.
fn encode_full_tokens(data: &[u32]) -> Value {
    let mut bytes = Vec::with_capacity(4 * (data.len() + 3));
    for value in [0, 1, data.len() as u32].iter().chain(data) {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    json!({ VSBUFFER_KEY: STANDARD.encode(bytes) })
}

/// `getVisibleRangesPlusViewportAboveBelow`: the completely visible view lines and a viewport (20 lines at least)
/// above and below, as model line ranges around the folded lines.
pub(super) fn visible_ranges_plus_viewport_above_below(editor: &OpenEditor, viewport: crate::editor::Viewport) -> Vec<(usize, usize)> {
    let lines = editor.completely_visible_lines(viewport);
    let around = ((viewport.height / viewport.line_height).round() as usize).max(20);
    let start = lines.start.saturating_sub(around);
    let end = (lines.end - 1).saturating_add(around).min(editor.view_line_count() - 1);
    editor.folding.shown_ranges(editor.model_line(start), editor.model_line(end))
}

/// A token style as a highlight; a property the style leaves unset stays `None`.
fn highlight(style: &TokenStyle) -> HighlightStyle {
    // A zero thickness is an explicit `false`, which removes the TextMate line in `overlay_semantic_styles`.
    let line_thickness = |on: bool| if on { px(1.) } else { px(0.) };
    HighlightStyle {
        color: style.foreground.as_deref().and_then(|hex| Rgba::try_from(hex).ok()).map(Hsla::from),
        font_weight: style.bold.map(|bold| if bold { FontWeight::BOLD } else { FontWeight::NORMAL }),
        font_style: style.italic.map(|italic| if italic { FontStyle::Italic } else { FontStyle::Normal }),
        underline: style.underline.map(|on| UnderlineStyle { thickness: line_thickness(on), color: None, wavy: false }),
        strikethrough: style.strikethrough.map(|on| StrikethroughStyle { thickness: line_thickness(on), color: None }),
        ..HighlightStyle::default()
    }
}

/// The semantic styles over the TextMate ones (`SparseTokensStore.addSparseTokens`): each property a semantic token
/// sets replaces the TextMate token's, the others stay. Both lists are sorted and do not overlap themselves.
pub(super) fn overlay_semantic_styles(base: Vec<(Range<usize>, HighlightStyle)>, semantic: &[(Range<usize>, HighlightStyle)]) -> Vec<(Range<usize>, HighlightStyle)> {
    if semantic.is_empty() {
        return base;
    }
    let mut points: Vec<usize> = base.iter().chain(semantic).flat_map(|(range, _)| [range.start, range.end]).collect();
    points.sort_unstable();
    points.dedup();
    let (mut base_index, mut semantic_index) = (0, 0);
    let mut result: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for pair in points.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        while base_index < base.len() && base[base_index].0.end <= start {
            base_index += 1;
        }
        while semantic_index < semantic.len() && semantic[semantic_index].0.end <= start {
            semantic_index += 1;
        }
        let base_style = base.get(base_index).filter(|(range, _)| range.start <= start).map(|(_, style)| *style);
        let semantic_style = semantic.get(semantic_index).filter(|(range, _)| range.start <= start).map(|(_, style)| *style);
        let style = match (base_style, semantic_style) {
            (None, None) => continue,
            (Some(base_style), None) => base_style,
            (base_style, Some(semantic_style)) => merge_styles(base_style.unwrap_or_default(), semantic_style),
        };
        match result.last_mut() {
            Some((last, last_style)) if last.end == start && *last_style == style => last.end = end,
            _ => result.push((start..end, style)),
        }
    }
    result
}

/// A line follows the token's color, as CSS `currentColor` does.
fn merge_styles(base: HighlightStyle, semantic: HighlightStyle) -> HighlightStyle {
    let color = semantic.color.or(base.color);
    let line_color = |base_color: Option<Hsla>| if semantic.color.is_some() { color } else { base_color };
    let underline = match semantic.underline {
        Some(underline) if underline.thickness == px(0.) => None,
        Some(underline) => Some(UnderlineStyle { color, ..underline }),
        None => base.underline.map(|underline| UnderlineStyle { color: line_color(underline.color), ..underline }),
    };
    let strikethrough = match semantic.strikethrough {
        Some(strikethrough) if strikethrough.thickness == px(0.) => None,
        Some(strikethrough) => Some(StrikethroughStyle { color, ..strikethrough }),
        None => base.strikethrough.map(|strikethrough| StrikethroughStyle { color: line_color(strikethrough.color), ..strikethrough }),
    };
    HighlightStyle {
        color,
        // A non-bold token has no `mtkb` class and inherits the editor's `font-weight`.
        font_weight: semantic.font_weight.or(base.font_weight).filter(|weight| *weight == FontWeight::BOLD),
        font_style: semantic.font_style.or(base.font_style),
        underline,
        strikethrough,
        ..base
    }
}

#[cfg(test)]
mod tests;
