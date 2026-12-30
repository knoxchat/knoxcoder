//! customEditorOutline.ts (the proposed `customEditorOutline` API, 1.151.0 #352742): the symbols an extension
//! provides for a custom editor, such as the sections of a PDF, in the Outline view, the breadcrumbs and Go to Symbol
//! in Editor, with the symbol at the top of the view active.
//!
//! The Outline view and the breadcrumbs draw a document symbol tree, so the symbols become an `OutlineModel` whose
//! symbol of id `n` starts on line `n + 1` and ends on the line of its last descendant: ids are positions in document
//! order (`ICustomEditorOutlineSymbol.id`), so sorting by position, the enclosing symbol of the active one and the path
//! to it (`getPath`) come out as upstream's, and a row's line gives back its id to reveal.

use gpui::{Context, Task, Window};
use serde_json::{Value, json};

use super::Workbench;
use super::quick_access::Accept;
use crate::outline_model::{DocumentSymbol, OutlineModel, Range};
use crate::quick_input::{Entry, Item};

/// `ICustomEditorOutlineSymbol`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct OutlineSymbol {
    /// The position of the symbol in document order, in its version of the outline.
    pub(super) id: i64,
    pub(super) name: String,
    pub(super) detail: Option<String>,
    pub(super) kind: u64,
    pub(super) children: Vec<OutlineSymbol>,
}

impl OutlineSymbol {
    fn from_dto(dto: &Value) -> Option<Self> {
        Some(OutlineSymbol {
            id: dto["id"].as_i64()?,
            name: dto["name"].as_str()?.to_owned(),
            detail: dto["detail"].as_str().map(str::to_owned),
            kind: dto["kind"].as_u64().unwrap_or_default(),
            children: dto["children"].as_array().map(|children| children.iter().filter_map(OutlineSymbol::from_dto).collect()).unwrap_or_default(),
        })
    }

    /// The id of the last symbol in it, itself included.
    fn last_id(&self) -> i64 {
        self.children.last().map_or(self.id, OutlineSymbol::last_id)
    }

    /// A document symbol over the lines of the ids it spans.
    fn document_symbol(&self) -> DocumentSymbol {
        let line = |id: i64| id.max(0) as usize + 1;
        DocumentSymbol {
            name: self.name.clone(),
            detail: self.detail.clone().unwrap_or_default(),
            kind: self.kind,
            tags: Vec::new(),
            container_name: None,
            range: Range::new(line(self.id), 1, line(self.last_id()), 2),
            selection_range: Range::new(line(self.id), 1, line(self.id), 1),
            children: self.children.iter().map(OutlineSymbol::document_symbol).collect(),
        }
    }
}

/// `CustomEditorOutline`: the outline of one custom editor panel, shown from the moment its provider is asked
/// (`resolveCustomEditorOutline`), to take the symbols the extension sends meanwhile.
#[derive(Default)]
pub(super) struct CustomOutline {
    version: i64,
    pub(super) symbols: Vec<OutlineSymbol>,
    /// The symbols and their descendants, in document order.
    pub(super) all: Vec<OutlineSymbol>,
    pub(super) active: Option<i64>,
    /// `$resolveCustomEditorOutline` while the host answers: dropping it with the panel cancels the request.
    pub(super) _request: Option<Task<()>>,
}

impl CustomOutline {
    /// `update`: new symbols when given, and the active one by id. True when the symbols changed, false when only
    /// the active one did (`affectOnlyActiveElement`).
    pub(super) fn update(&mut self, version: i64, symbols: Option<Vec<OutlineSymbol>>, active: i64) -> bool {
        let changed = symbols.is_some();
        if let Some(symbols) = symbols {
            fn flatten(level: &[OutlineSymbol], all: &mut Vec<OutlineSymbol>) {
                for symbol in level {
                    all.push(OutlineSymbol { children: Vec::new(), ..symbol.clone() });
                    flatten(&symbol.children, all);
                }
            }
            self.version = version;
            self.all.clear();
            flatten(&symbols, &mut self.all);
            self.symbols = symbols;
        }
        self.active = self.all.iter().any(|symbol| symbol.id == active).then_some(active);
        changed
    }

    /// The symbols as an outline model of one provider, the breadcrumbs' and the Outline view's tree.
    pub(super) fn model(&self) -> OutlineModel {
        OutlineModel::new(vec![(String::new(), self.symbols.iter().map(OutlineSymbol::document_symbol).collect())])
    }

    /// The position of the active symbol in `model`.
    pub(super) fn active_position(&self) -> Option<(usize, usize)> {
        self.active.map(|id| (id.max(0) as usize + 1, 1))
    }
}

/// The id of the symbol of `model`'s element.
pub(super) fn symbol_id(symbol: &DocumentSymbol) -> i64 {
    symbol.selection_range.start.0 as i64 - 1
}

/// The custom editor outline target of a Go to Symbol pick: the panel, the outline version and the symbol id.
#[derive(Clone, Debug, PartialEq)]
pub struct OutlineSymbolTarget {
    pub handle: String,
    pub version: i64,
    pub id: i64,
}

impl Workbench {
    /// The handle of the custom editor panel over the active editor, with its outline.
    fn active_custom_outline(&self) -> Option<(&str, &CustomOutline)> {
        let editor = self.editors.active()?;
        let panel = self.custom_panel_of(editor)?;
        Some((&panel.handle, panel.custom.as_ref()?.outline.as_ref()?))
    }

    /// The outline of the custom editor panel over `editor`.
    pub(super) fn custom_outline_of(&self, editor: &crate::editor::OpenEditor) -> Option<&CustomOutline> {
        self.custom_panel_of(editor)?.custom.as_ref()?.outline.as_ref()
    }

    /// The custom editor panel of `editor`: the tab of a custom editor (`CustomEditorInput`), or the text tab a
    /// custom text editor shows over.
    pub(super) fn custom_panel_of(&self, editor: &crate::editor::OpenEditor) -> Option<&super::webview_panels::WebviewPanel> {
        self.webview_panels.panels.iter().find(|panel| panel.custom.is_some() && panel.shows(editor))
    }

    /// mainThreadCustomEditors.ts `resolveCustomEditorOutline`: the outline shows first, then the host is asked
    /// for it; a failure or no outline removes it.
    pub(super) fn resolve_custom_editor_outline(&mut self, handle: &str, view_type: &str, resource: Value, cx: &mut Context<Self>) {
        let request = self.host.call_cancellable("ExtHostCustomEditors", "$resolveCustomEditorOutline", vec![json!(handle), json!(view_type), resource]);
        let Some(custom) = self.webview_panel_mut(handle).and_then(|panel| panel.custom.as_mut()) else { return };
        let handle = handle.to_owned();
        custom.outline = Some(CustomOutline {
            _request: Some(cx.spawn(async move |workbench, cx| {
                let answer = request.await;
                let _ = workbench.update(cx, |workbench, cx| {
                    let Some(custom) = workbench.webview_panel_mut(&handle).and_then(|panel| panel.custom.as_mut()) else { return };
                    match answer {
                        Ok(Ok(Value::Bool(true))) => {
                            if let Some(outline) = custom.outline.as_mut() {
                                outline._request = None;
                            }
                        }
                        answer => {
                            if let Ok(Err(error)) = answer {
                                eprintln!("[custom editor] outline: {error}");
                            }
                            custom.outline = None;
                            workbench.outline_providers_changed(cx);
                        }
                    }
                });
            })),
            ..CustomOutline::default()
        });
        self.outline_providers_changed(cx);
    }

    /// `$onDidChangeCustomEditorOutline`: the Outline view builds its tree again only for new symbols, and follows
    /// the active one either way.
    pub(super) fn custom_editor_outline_changed(&mut self, handle: &str, version: i64, symbols: &Value, active: i64, window: &Window, cx: &mut Context<Self>) {
        let Some(outline) = self.webview_panel_mut(handle).and_then(|panel| panel.custom.as_mut()).and_then(|custom| custom.outline.as_mut()) else { return };
        let symbols = symbols.as_array().map(|symbols| symbols.iter().filter_map(OutlineSymbol::from_dto).collect());
        let was_empty = outline.all.is_empty();
        if outline.update(version, symbols, active) {
            self.outline_providers_changed(cx);
            // gotoSymbolQuickAccess.ts: a picker opened before the editor had symbols shows them once it has some.
            if was_empty && let Some(id) = self.quick_access.symbols.as_ref().map(|state| state.input) {
                self.update_quick_access_picks(id, window, cx);
            }
        } else {
            self.reveal_outline_active_element(false, cx);
        }
        cx.notify();
    }

    /// The provider is gone: its editors lose their outlines.
    pub(super) fn dispose_custom_editor_outlines(&mut self, view_type: &str, cx: &mut Context<Self>) {
        for panel in self.webview_panels.panels.iter_mut().filter(|panel| panel.view_type == view_type) {
            if let Some(custom) = panel.custom.as_mut() {
                custom.outline = None;
            }
        }
        self.outline_providers_changed(cx);
    }

    /// `CustomEditorOutlineModel.reveal` and `CustomEditorOutlineCreator`'s `willReveal`: a symbol of the current
    /// version pins the editor when asked and focuses it unless `preserve_focus`, then the extension reveals it.
    pub(super) fn reveal_custom_outline_symbol(&mut self, target: &OutlineSymbolTarget, pinned: bool, preserve_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.webview_panels.panels.iter().find(|panel| panel.handle == target.handle) else { return };
        let Some(outline) = panel.custom.as_ref().and_then(|custom| custom.outline.as_ref()) else { return };
        // Not the symbols of an earlier version, e.g. in a picker that was open when they changed.
        if outline.version != target.version || !outline.all.iter().any(|symbol| symbol.id == target.id) {
            return;
        }
        if pinned && let Some(index) = self.editors.editors.iter().position(|editor| panel.shows(editor)) {
            self.editors.pin(index);
            self.editors_changed(cx);
        }
        if !preserve_focus {
            self.focus_webview_panel(&target.handle, window, cx);
        }
        drop(self.host.call("ExtHostCustomEditors", "$revealCustomEditorOutlineSymbol", vec![json!(target.handle), json!(target.version), json!(target.id), json!(preserve_focus)]));
    }

    /// The Outline view's or the breadcrumbs' symbol of the custom editor over the active editor, as a target.
    pub(super) fn custom_outline_target(&self, symbol: &DocumentSymbol) -> Option<OutlineSymbolTarget> {
        let (handle, outline) = self.active_custom_outline()?;
        Some(OutlineSymbolTarget { handle: handle.to_owned(), version: outline.version, id: symbol_id(symbol) })
    }

    /// gotoSymbolQuickAccess.ts `doGetOutlinePicks` and `installNavigablePicks` for a custom editor with an outline:
    /// every symbol in document order as `$(icon) name` with its detail, fuzzy filtered on the label without icons
    /// and kept in order; none matching is `No matching entries`.
    pub(super) fn custom_outline_symbol_picks(&self, value: &str) -> Option<(Vec<Entry>, Vec<Accept>, bool)> {
        let (handle, outline) = self.active_custom_outline()?;
        Some(outline_picks(handle, outline, value))
    }
}

/// customEditorOutline.ts getAriaLabel, shared by the tree and the picker.
pub(super) fn aria_label(name: &str, detail: &str) -> String {
    if detail.is_empty() { name.to_owned() } else { format!("{name}, {detail}") }
}

fn outline_picks(handle: &str, outline: &CustomOutline, value: &str) -> (Vec<Entry>, Vec<Accept>, bool) {
    let query = value[super::quick_access::goto_symbol::PREFIX.len()..].trim();
    let query_low = query.to_lowercase();
    let (mut entries, mut accepts) = (Vec::new(), Vec::new());
    for symbol in &outline.all {
        let label = format!("$({}) {}", crate::symbol_icons::codicon(symbol.kind), crate::filters::escape_icons(&symbol.name));
        let mut highlights = Vec::new();
        if value != super::quick_access::goto_symbol::PREFIX {
            let parsed = crate::filters::parse_label_with_icons(&label);
            let options = crate::filters::FuzzyScoreOptions { first_match_can_be_weak: true, boost_full_match: true };
            if crate::filters::fuzzy_score(query, &query_low, 0, &parsed.text, &parsed.text.to_lowercase(), 0, options).is_none() {
                continue;
            }
            highlights = crate::filters::matches_fuzzy_icon_aware(query, &parsed).unwrap_or_default();
        }
        let handle_index = accepts.len() as i64;
        let aria_label = Some(aria_label(&symbol.name, symbol.detail.as_deref().unwrap_or_default()).into_boxed_str());
        entries.push(Entry::Item(Item { handle: handle_index, label, aria_label, description: symbol.detail.clone(), label_highlights: highlights, ..Item::default() }));
        accepts.push(Accept::OutlineSymbol(OutlineSymbolTarget { handle: handle.to_owned(), version: outline.version, id: symbol.id }));
    }
    if accepts.is_empty() {
        return (
            vec![Entry::Item(Item { handle: 0, label: crate::nls::localize_key(Some("vs/workbench/contrib/codeEditor/browser/quickaccess/gotoSymbolQuickAccess#empty"), "No matching entries").into_owned(), ..Item::default() })],
            vec![Accept::Nothing],
            false,
        );
    }
    (entries, accepts, false)
}

#[cfg(test)]
mod tests;
