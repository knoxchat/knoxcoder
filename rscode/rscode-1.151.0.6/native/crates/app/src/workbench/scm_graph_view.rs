//! The Source Control Graph view (scmHistoryViewPane.ts): the "Graph" pane under "Changes" with the history items of
//! the active repository's history provider, their swimlane graph (scmHistory.ts), reference badges and changes.

use std::collections::HashMap;

use gpui::{AnyElement, Bounds, ClickEvent, Context, Div, FontWeight, MouseButton, MouseDownEvent, PathBuilder, Pixels, Point, Rgba, Window, canvas, div, point, prelude::*, px, size};
use serde_json::{Value, json};

use super::Workbench;
use super::hover::{HoverContent, HoverOptions};
use super::scm_view::ROW_HEIGHT;
use super::view_panes::{SCM_HISTORY_VIEW, ViewPane};
use crate::scm::Provider;
use crate::scm_history::{
    ColorId, HISTORY_ITEM_BASE_REF_COLOR, HISTORY_ITEM_REF_COLOR, HISTORY_ITEM_REMOTE_REF_COLOR, HistoryItem, HistoryItemKind, HistoryItemRef, HistoryItemViewModel, SCM_INCOMING_HISTORY_ITEM_ID,
    SCM_OUTGOING_HISTORY_ITEM_ID, history_item_index, node_color, to_history_item_view_models,
};

const REFERENCES_FILTER_KEY: &str = "scm.graphView.referencesFilter";
const SWIMLANE_HEIGHT: f32 = 22.;
const SWIMLANE_WIDTH: f32 = 11.;
const SWIMLANE_CURVE_RADIUS: f32 = 5.;
const CIRCLE_RADIUS: f32 = 4.;
const CIRCLE_STROKE_WIDTH: f32 = 2.;

/// The current, remote and base refs of `ISCMHistoryProvider`, colored as mainThreadSCM.ts `toISCMHistoryItemRef`.
type CurrentRefs = [Option<HistoryItemRef>; 3];

/// `SCMHistoryViewModel` of the active repository with its history items filter.
#[derive(Default)]
pub struct ScmGraph {
    /// The repository's `HistoryItemRefsFilter` the items are loaded for.
    pub(super) filter: RefsFilter,
    /// The refs the filter resolved to (`RepositoryState.historyItemsFilter`), empty while they resolve.
    pub(super) filter_refs: Vec<HistoryItemRef>,
    /// The provider handle and the `$onDidChangeHistoryProviderCurrentHistoryItemRefs` values the items belong to.
    pub(super) loaded_for: Option<(u64, [Option<Value>; 3])>,
    /// Bumped on every reload, so answers to an older one are dropped.
    generation: u64,
    loading: bool,
    /// Set once a page returns no items so `scm.graph.pageOnScroll` does not keep requesting past the end.
    exhausted: bool,
    pub(super) refs: CurrentRefs,
    history_items: Vec<HistoryItem>,
    pub(super) merge_base: Option<String>,
    pub(super) view_models: Vec<HistoryItemViewModel>,
    /// The expanded history items with their `SCMHistoryItemChangeDto`s, `None` while they load.
    pub(super) changes: HashMap<String, Option<Vec<Value>>>,
    /// The selected history item's id.
    pub(super) selected: Option<String>,
    pub(super) scroll: gpui::ScrollHandle,
    /// `_repositoryOutdated`: refs changed in the background while the list was scrolled down.
    pub(super) outdated: bool,
    /// The per-ref commands of the last history item menu (`_contextMenuDisposables`), disposed by the next one.
    pub(super) ref_commands: Vec<(String, crate::commands::Registration)>,
}

/// scmHistoryViewPane.ts `HistoryItemRefsFilter`: all refs, the current refs, or the refs by id.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum RefsFilter {
    All,
    #[default]
    Auto,
    Refs(Vec<String>),
}

impl ScmGraph {
    fn reset(&mut self, loaded_for: Option<(u64, [Option<Value>; 3])>, refs: CurrentRefs) {
        *self = ScmGraph { generation: self.generation + 1, loaded_for, refs, ..ScmGraph::default() };
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Segment {
    Move(f32, f32),
    Line(f32, f32),
    /// The SVG `A r r 0 0 sweep x y` command.
    Arc { radius: f32, sweep: bool, x: f32, y: f32 },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct GraphPath {
    pub color: ColorId,
    pub width: f32,
    pub segments: Vec<Segment>,
}

impl Workbench {
    /// Reloads the graph when the active repository or its current history item refs change (the
    /// `historyItemRef`/`historyItemRemoteRef`/`historyItemBaseRef` autorun of `SCMHistoryViewPane`), only while the
    /// Graph's body shows (`onDidChangeBodyVisibility`): its `git log --topo-order` walks the whole history.
    pub(super) fn update_scm_graph(&mut self, cx: &mut Context<Self>) {
        let Some(provider) = self.active_scm_provider().filter(|provider| provider.has_history_provider) else {
            if self.scm_graph.loaded_for.is_some() {
                self.scm_graph.reset(None, CurrentRefs::default());
            }
            return;
        };
        if !self.is_view_visible(SCM_HISTORY_VIEW) {
            return;
        }
        let loaded_for = (provider.handle, [provider.history_item_ref.clone(), provider.history_item_remote_ref.clone(), provider.history_item_base_ref.clone()]);
        if self.scm_graph.loaded_for.as_ref() == Some(&loaded_for) {
            return;
        }
        let refs = current_refs(provider);
        let (handle, key) = (provider.handle, provider_key(provider));
        self.scm_graph.reset(Some(loaded_for), refs);
        self.scm_graph.filter = self.refs_filter(&key);
        // `_resolveHistoryItemFilter`: 'all' and a list of refs ask the provider for the refs' latest revisions.
        let ids = match &self.scm_graph.filter {
            RefsFilter::Auto => {
                self.scm_graph.filter_refs = self.scm_graph.refs.iter().flatten().cloned().collect();
                return self.load_scm_graph_page(handle, cx);
            }
            RefsFilter::All => Value::Null,
            RefsFilter::Refs(ids) => json!(ids),
        };
        self.scm_graph.loading = true;
        let call = self.host.call_cancellable("ExtHostSCM", "$provideHistoryItemRefs", vec![json!(handle), ids]);
        let generation = self.scm_graph.generation;
        cx.spawn(async move |workbench, cx| {
            let answer = call.await.ok().and_then(Result::ok).unwrap_or_default();
            let _ = workbench.update(cx, |workbench, cx| {
                let graph = &mut workbench.scm_graph;
                if graph.generation != generation {
                    return;
                }
                let refs = answer.as_array().into_iter().flatten().filter_map(HistoryItemRef::from_dto).collect();
                let (filter, filter_refs) = resolve_refs_filter(&graph.filter, refs, &graph.refs);
                if filter != graph.filter {
                    workbench.store_refs_filter(&key, &filter);
                }
                workbench.scm_graph.filter = filter;
                workbench.scm_graph.filter_refs = filter_refs;
                workbench.load_scm_graph_page(handle, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// `SCMHistoryViewPane.refresh`: the graph reloads from the top and the Outdated badge goes.
    pub(super) fn refresh_scm_graph(&mut self, cx: &mut Context<Self>) {
        self.scm_graph.loaded_for = None;
        self.scm_graph.outdated = false;
        self.scm_graph.scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.update_scm_graph(cx);
        cx.notify();
    }

    /// `$onDidChangeHistoryProviderHistoryItemRefs` (`historyItemRefChanges` of the graph's repository): the graph
    /// refreshes; a silent change (auto fetch) while the list is scrolled down shows the Outdated badge instead.
    pub(super) fn scm_history_item_refs_changed(&mut self, handle: u64, silent: bool, cx: &mut Context<Self>) {
        if self.scm_graph.loaded_for.as_ref().map(|(loaded, _)| *loaded) != Some(handle) {
            return;
        }
        if silent && self.scm_graph.scroll.offset().y != px(0.) {
            self.scm_graph.outdated = true;
            cx.notify();
            return;
        }
        self.refresh_scm_graph(cx);
    }

    /// scmHistoryViewPane.ts `renderHeaderTitle`: the Outdated badge after the title (scm.css
    /// `.scm-graph-view-badge`, a long `monaco-count-badge`).
    pub(super) fn scm_graph_outdated_badge(&self) -> Option<AnyElement> {
        if !self.scm_graph.outdated {
            return None;
        }
        let hover = outdated_hover();
        let badge = div()
            .id("scm-graph-view-badge")
            .relative()
            .flex_none()
            .mx(px(6.))
            .px(px(4.))
            .py(px(2.))
            .rounded(px(4.))
            .when_some(self.theme.color("contrastBorder"), |badge, border| badge.border_1().border_color(border))
            .text_size(px(11.))
            .font_weight(gpui::FontWeight::NORMAL)
            .bg(self.color("badge.background"))
            .text_color(self.color("badge.foreground"))
            // scmHistoryViewPane.ts `renderHeaderTitle` sets this literal without an NLS key.
            .child("Outdated")
            .child(self.hover_target("scm-graph-view-badge-hover", hover, HoverOptions::action_item()));
        Some(badge.into_any_element())
    }

    /// `SCMHistoryViewModel.setHistoryItemsFilter`: stores the active repository's filter and reloads the graph.
    pub(super) fn set_scm_graph_filter(&mut self, filter: RefsFilter, cx: &mut Context<Self>) {
        let Some(provider) = self.active_scm_provider() else { return };
        let key = provider_key(provider);
        self.store_refs_filter(&key, &filter);
        self.scm_graph.loaded_for = None;
        self.update_scm_graph(cx);
        cx.notify();
    }

    /// `_repositoryFilterState` of a repository, from `scm.graphView.referencesFilter` (workspace storage, a JSON
    /// array of provider key and filter pairs).
    fn refs_filter(&self, key: &str) -> RefsFilter {
        let stored = self.workspace_storage.lock().unwrap().get(REFERENCES_FILTER_KEY).and_then(|raw| serde_json::from_str::<Vec<(String, Value)>>(raw).ok());
        let filter = stored.unwrap_or_default().into_iter().find(|(stored, _)| stored == key).map(|(_, filter)| filter);
        match filter {
            Some(Value::String(all)) if all == "all" => RefsFilter::All,
            Some(Value::Array(ids)) => RefsFilter::Refs(ids.iter().filter_map(|id| id.as_str().map(str::to_string)).collect()),
            _ => RefsFilter::Auto,
        }
    }

    /// `_saveHistoryItemsFilterState` after a change of one repository's filter; 'auto' is no entry.
    fn store_refs_filter(&mut self, key: &str, filter: &RefsFilter) {
        let mut storage = self.workspace_storage.lock().unwrap();
        let mut stored: Vec<(String, Value)> = storage.get(REFERENCES_FILTER_KEY).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        stored.retain(|(stored, _)| stored != key);
        match filter {
            RefsFilter::All => stored.push((key.to_owned(), json!("all"))),
            RefsFilter::Refs(ids) => stored.push((key.to_owned(), json!(ids))),
            RefsFilter::Auto => {}
        }
        storage.set(REFERENCES_FILTER_KEY, json!(stored).to_string());
    }

    /// `SCMHistoryViewModel.getHistoryItems`: the next page, and the merge base of the current and remote refs
    /// with the first one.
    fn load_scm_graph_page(&mut self, handle: u64, cx: &mut Context<Self>) {
        let limit = self.setting("scm.graph.pageSize").as_u64().unwrap_or(50).clamp(1, 1000);
        let graph = &mut self.scm_graph;
        graph.loading = true;
        let options = history_options(&graph.filter_refs, limit, graph.history_items.len());
        let items = self.host.call_cancellable("ExtHostSCM", "$provideHistoryItems", vec![json!(handle), options]);
        let merge_base = match &graph.refs {
            [Some(current), Some(remote), _] if graph.history_items.is_empty() => {
                Some(self.host.call_cancellable("ExtHostSCM", "$resolveHistoryItemRefsCommonAncestor", vec![json!(handle), json!([current.name, remote.name])]))
            }
            _ => None,
        };
        let generation = graph.generation;
        cx.spawn(async move |workbench, cx| {
            let page = items.await.ok().and_then(Result::ok).unwrap_or_default();
            let merge_base = match merge_base {
                Some(call) => call.await.ok().and_then(Result::ok).and_then(|base| base.as_str().map(str::to_string)),
                None => None,
            };
            let _ = workbench.update(cx, |workbench, cx| {
                if workbench.scm_graph.generation == generation {
                    workbench.add_scm_graph_page(&page, merge_base);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn add_scm_graph_page(&mut self, page: &Value, merge_base: Option<String>) {
        let show_incoming = self.setting("scm.graph.showIncomingChanges") != json!(false);
        let show_outgoing = self.setting("scm.graph.showOutgoingChanges") != json!(false);
        let graph = &mut self.scm_graph;
        graph.loading = false;
        let added: Vec<HistoryItem> = page.as_array().into_iter().flatten().filter_map(HistoryItem::from_dto).collect();
        if added.is_empty() {
            graph.exhausted = true;
            return;
        }
        graph.history_items.extend(added);
        if merge_base.is_some() {
            graph.merge_base = merge_base;
        }
        let [current, remote, base] = &graph.refs;
        // Incoming and outgoing changes show only while the remote or current ref is part of the graph.
        let in_filter = |reference: &Option<HistoryItemRef>| reference.as_ref().is_some_and(|reference| graph.filter_refs.iter().any(|filter| filter.id == reference.id));
        graph.view_models = to_history_item_view_models(
            &graph.history_items,
            &graph_color_map(&graph.refs, &graph.filter_refs),
            current.as_ref(),
            remote.as_ref(),
            base.as_ref(),
            show_incoming && in_filter(remote),
            show_outgoing && in_filter(current),
            graph.merge_base.as_deref(),
        );
    }

    /// A click on a history item: collapses it, or expands it with `$provideHistoryItemChanges`.
    fn toggle_scm_history_item(&mut self, handle: u64, index: usize, cx: &mut Context<Self>) {
        let graph = &mut self.scm_graph;
        let view_model = &graph.view_models[index];
        let id = view_model.history_item.id.clone();
        cx.notify();
        if graph.changes.remove(&id).is_some() {
            return;
        }
        let Some((item_id, parent_id)) = changes_request(view_model, &graph.refs, graph.merge_base.as_deref()) else { return };
        graph.changes.insert(id.clone(), None);
        let generation = graph.generation;
        let call = self.host.call_cancellable("ExtHostSCM", "$provideHistoryItemChanges", vec![json!(handle), json!(item_id), json!(parent_id)]);
        cx.spawn(async move |workbench, cx| {
            let mut changes = call.await.ok().and_then(Result::ok).and_then(|changes| changes.as_array().cloned()).unwrap_or_default();
            sort_history_item_changes(&mut changes);
            let _ = workbench.update(cx, |workbench, cx| {
                let graph = &mut workbench.scm_graph;
                if graph.generation == generation
                    && let Some(entry) = graph.changes.get_mut(&id)
                {
                    *entry = Some(changes);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// `SCMHistoryViewPane._onDidOpen` of a change: the diff of both sides, else the side there is.
    fn open_scm_history_change(&mut self, history_item: &HistoryItem, change: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let side = |key: &str| Some(change[key].clone()).filter(|uri| uri.is_object());
        match (side("originalUri"), side("modifiedUri")) {
            (Some(original), Some(modified)) => {
                let title = change_title(history_item, &original, &modified);
                drop(self.execute_command("_workbench.diff", vec![original, modified, json!(title)], window, cx));
            }
            (Some(uri), None) | (None, Some(uri)) => drop(self.execute_command("vscode.open", vec![uri], window, cx)),
            (None, None) => {}
        }
    }

    /// The Graph pane: the history items with their expanded changes and "Load More", virtualizing offscreen rows so
    /// scrolling through auto-loaded pages stays O(viewport).
    pub(super) fn scm_graph_pane(&self, provider: &Provider, window: &Window, cx: &mut Context<Self>) -> ViewPane {
        let graph = &self.scm_graph;
        let handle = provider.handle;
        let scroll_top = -f32::from(graph.scroll.offset().y);
        let view = scroll_top - 110.0..scroll_top + f32::from(window.viewport_size().height);
        let space = |height: f32| div().h(px(height)).flex_none().into_any_element();
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        let mut top = 0.;
        let mut out_of_view = 0.;
        let mut has_items = false;
        for (index, view_model) in graph.view_models.iter().enumerate() {
            has_items = true;
            let changes = graph.changes.get(&view_model.history_item.id);
            if top + ROW_HEIGHT > view.start && top < view.end {
                if out_of_view > 0. {
                    rows.push(space(std::mem::take(&mut out_of_view)));
                }
                rows.push(self.scm_history_item_row(handle, index, view_model, changes.is_some(), cx).into_any_element());
            } else {
                out_of_view += ROW_HEIGHT;
            }
            top += ROW_HEIGHT;
            for (change_index, change) in changes.into_iter().flatten().flatten().enumerate() {
                if top + ROW_HEIGHT > view.start && top < view.end {
                    if out_of_view > 0. {
                        rows.push(space(std::mem::take(&mut out_of_view)));
                    }
                    rows.push(self.scm_history_change_row(provider, view_model, change_index, change, cx).into_any_element());
                } else {
                    out_of_view += ROW_HEIGHT;
                }
                top += ROW_HEIGHT;
            }
        }
        if out_of_view > 0. {
            rows.push(space(out_of_view));
        }
        if let Some(last) = graph.view_models.last().filter(|_| !graph.exhausted && has_more(&graph.view_models)) {
            rows.push(self.scm_graph_load_more_row(handle, last, cx).into_any_element());
        }
        if !has_items && !graph.loading {
            rows.extend(self.view_welcome(SCM_HISTORY_VIEW, window, cx).map(IntoElement::into_any_element));
        }
        let body = self.scrollable("scm-graph-list", Some(&graph.scroll), div().id("scm-graph-list").debug_selector(|| "scm-graph-list".into()).children(rows), cx).flex_1().into_any_element();
        // scmHistoryViewPane.ts `ViewPaneShowActions.WhenExpanded`: the actions show while the pane is expanded.
        ViewPane { id: SCM_HISTORY_VIEW, title: "Graph".into(), description: None, actions: Some(self.scm_graph_title_actions(provider, window, cx).into_any_element()), draws_more: true, show_actions: true, body }
    }

    /// `HistoryItemRenderer.renderElement`: the graph, the subject with the author as description, the badges.
    fn scm_history_item_row(&self, handle: u64, index: usize, view_model: &HistoryItemViewModel, expanded: bool, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let history_item = &view_model.history_item;
        let mut paths = graph_paths(view_model);
        // scm.css: the last path of an expanded item is 3px wide.
        if let Some(last) = paths.last_mut().filter(|_| expanded) {
            last.width = 3.;
        }
        let circle_x = SWIMLANE_WIDTH * (history_item_index(view_model) + 1) as f32;
        let dashed = matches!(view_model.kind, HistoryItemKind::IncomingChanges | HistoryItemKind::OutgoingChanges);
        let circle_color = node_color(&history_item.id, &view_model.input_swimlanes, &view_model.output_swimlanes);
        let circle = Circle { x: circle_x, discs: self.resolve_discs(&graph_discs(view_model)), dashed: dashed.then(|| self.color(circle_color)) };
        let lanes = view_model.input_swimlanes.len().max(view_model.output_swimlanes.len()).max(1);
        let is_head = self.scm_graph.refs[0].as_ref().and_then(|current| current.revision.as_deref()) == Some(history_item.id.as_str());
        let all_badges = self.setting("scm.graph.badges").as_str() == Some("all");
        let foreground = self.foreground_or("sideBar.foreground");
        // scmHistoryViewPane.ts creates the row's IconLabel with `supportIcons`.
        let subject = self.highlighted_label(&history_item.subject, &[], foreground, 16., foreground);
        let label = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap()
            .child(div().flex_none().when(is_head, |name| name.font_weight(FontWeight::SEMIBOLD)).child(subject))
            .children(history_item.author.clone().map(|author| div().ml(px(6.)).text_size(px(12.)).opacity(0.7).child(author)));
        let badges = badges(&history_item.references, all_badges).into_iter().filter_map(|(reference, count, show_name)| self.scm_history_badge(reference, count, show_name));
        let selected = self.scm_graph.selected.as_ref() == Some(&history_item.id);
        div()
            .id(("scm-history-item", index))
            .h(px(ROW_HEIGHT))
            .pr(px(12.))
            .flex()
            .items_center()
            .cursor_pointer()
            .hover(|row| row.bg(self.color("list.hoverBackground")))
            .when(selected, |row| row.bg(self.color("list.inactiveSelectionBackground")))
            .on_click(cx.listener(move |workbench, _: &ClickEvent, _, cx| workbench.toggle_scm_history_item(handle, index, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| workbench.show_scm_history_item_menu(handle, index, event.position, window, cx)))
            .child(graph_canvas(self.resolve_paths(&paths), Some(circle), SWIMLANE_WIDTH * (lanes + 1) as f32))
            .child(label)
            .child(div().flex_none().ml(px(4.)).flex().gap(px(4.)).children(badges))
            .child(self.hover_target(
                gpui::SharedString::from(format!("scm-history-item-hover-{handle}-{}", history_item.id)),
                HoverContent::ScmHistoryItem(index),
                HoverOptions::history_item(),
            ))
    }

    /// `HistoryItemRenderer._renderBadge`: the ref's color as background, the count, the icon and the name.
    fn scm_history_badge(&self, reference: &HistoryItemRef, count: usize, show_name: bool) -> Option<Div> {
        let icon = theme_icon(reference)?;
        let (foreground, background) = match reference.color {
            Some(color) => (self.color("scmGraph.historyItemHoverLabelForeground"), self.color(color)),
            None => (self.color("scmGraph.historyItemHoverDefaultLabelForeground"), self.color("scmGraph.historyItemHoverDefaultLabelBackground")),
        };
        let icon_size = if icon == "git-branch" { 12. } else { 16. };
        Some(
            div()
                .h(px(18.))
                .flex()
                .items_center()
                .rounded(px(10.))
                .bg(background)
                .text_color(foreground)
                .text_size(px(12.))
                .when(count > 1, |badge| badge.child(div().pl(px(4.)).child(count.to_string())))
                .child(self.icon(icon, 18., icon_size, foreground))
                .when(show_name, |badge| badge.child(div().pr(px(4.)).max_w(px(100.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(reference.name.clone()))),
        )
    }

    /// `HistoryItemChangeRenderer` in list mode: the graph columns, the file icon, the name and its folder.
    fn scm_history_change_row(&self, provider: &Provider, view_model: &HistoryItemViewModel, change_index: usize, change: &Value, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let foreground = self.foreground_or("sideBar.foreground");
        let path = super::host_requests::uri_parts(&change["uri"]).map(|(_, path)| path).unwrap_or_default();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let root = super::host_requests::uri_parts(&provider.root_uri).map(|(_, path)| path).unwrap_or_default();
        let folder = path.parent().and_then(|parent| parent.strip_prefix(&root).ok()).map(|folder| folder.to_string_lossy().into_owned()).unwrap_or_default();
        let language = self.languages.language_of(&path, "").to_string();
        let icon = self.file_icons.as_ref().and_then(|icons| icons.file_icon(&path, &language, self.theme.kind, 13., ROW_HEIGHT, foreground)).unwrap_or_else(|| div().w(px(16.)));
        let columns = &view_model.output_swimlanes;
        let graph_width = SWIMLANE_WIDTH * (columns.len() + 1) as f32;
        let placeholder = graph_canvas(self.resolve_paths(&placeholder_paths(columns, Some(history_item_index(view_model)))), None, graph_width);
        let history_item = view_model.history_item.clone();
        let opened = change.clone();
        let (menu_item, menu_change) = (history_item.clone(), change.clone());
        div()
            .id(gpui::SharedString::from(format!("scm-history-change-{}-{change_index}", history_item.id)))
            .h(px(ROW_HEIGHT))
            .pr(px(12.))
            .flex()
            .items_center()
            .cursor_pointer()
            .hover(|row| row.bg(self.color("list.hoverBackground")))
            .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| workbench.open_scm_history_change(&history_item, &opened, window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| workbench.show_scm_history_change_menu(&menu_item, &menu_change, event.position, window, cx)))
            .child(placeholder)
            .child(icon.ml(px(16.)).mr(px(6.)))
            .child(div().flex_none().whitespace_nowrap().child(name))
            .child(div().flex_1().min_w_0().ml(px(6.)).overflow_hidden().whitespace_nowrap().text_size(px(12.)).opacity(0.7).child(folder))
    }

    /// `HistoryItemLoadMoreRenderer`: with `scm.graph.pageOnScroll` on (the default), paints the shimmer placeholder
    /// and loads the next page as soon as the row enters the viewport; with it off, shows "Load More..." and loads on click.
    fn scm_graph_load_more_row(&self, handle: u64, last: &HistoryItemViewModel, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let page_on_scroll = self.setting("scm.graph.pageOnScroll") != json!(false);
        let columns = &last.output_swimlanes;
        let placeholder = graph_canvas(self.resolve_paths(&placeholder_paths(columns, None)), None, SWIMLANE_WIDTH * (columns.len() + 1) as f32);
        let row = div().id("scm-graph-load-more").debug_selector(|| "scm-graph-load-more".into()).relative().h(px(ROW_HEIGHT)).flex().items_center().child(placeholder);
        if page_on_scroll {
            let entity = cx.entity().downgrade();
            let scrolled_to_end = canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| {
                    if window.content_mask().bounds.intersects(&bounds) {
                        let entity = entity.clone();
                        cx.defer(move |cx| {
                            let _ = entity.update(cx, |workbench, cx| {
                                if !workbench.scm_graph.loading
                                    && !workbench.scm_graph.exhausted
                                    && workbench.scm_graph.loaded_for.as_ref().map(|(loaded, _)| *loaded) == Some(handle)
                                    && has_more(&workbench.scm_graph.view_models)
                                {
                                    workbench.load_scm_graph_page(handle, cx);
                                    cx.notify();
                                }
                            });
                        });
                    }
                },
            )
            .absolute()
            .size_full();
            // scm.css `.history-item-placeholder.shimmer .monaco-icon-label-container`: 18px bar in the default badge background at 0.5 opacity.
            return row
                .child(div().flex_1().py(px(2.)).pr(px(12.)).child(div().h(px(18.)).rounded(px(2.)).bg(self.color("scmGraph.historyItemHoverDefaultLabelBackground")).opacity(0.5)))
                .when(!self.scm_graph.loading && !self.scm_graph.exhausted, |row| row.child(scrolled_to_end));
        }
        let foreground = self.color("textLink.foreground");
        let icon = if self.scm_graph.loading { "$(loading~spin)" } else { "$(fold-down)" };
        let label = crate::nls::localize_args("vs/workbench/contrib/scm/browser/scmHistoryViewPane#loadMore", "{0} Load More...", &[icon]);
        row.cursor_pointer()
            .hover(|row| row.bg(self.color("list.hoverBackground")))
            .on_click(cx.listener(move |workbench, _: &ClickEvent, _, cx| {
                if !workbench.scm_graph.loading {
                    workbench.load_scm_graph_page(handle, cx);
                    cx.notify();
                }
            }))
            .child(div().flex_1().flex().items_center().justify_center().text_color(foreground).child(self.button_label(&label, foreground)))
    }

    fn resolve_paths(&self, paths: &[GraphPath]) -> Vec<(Rgba, f32, Vec<Segment>)> {
        paths.iter().map(|path| (self.color(path.color), path.width, path.segments.clone())).collect()
    }

    /// The discs with their colors; the circle strokes are the side bar background (scm.css).
    fn resolve_discs(&self, discs: &[(f32, Option<ColorId>)]) -> Vec<(f32, Rgba)> {
        discs.iter().map(|(radius, color)| (*radius, self.color(color.unwrap_or("sideBar.background")))).collect()
    }
}

/// The resolved circle of a row: its center x, its discs outermost first and the dashed ring's color.
struct Circle {
    x: f32,
    discs: Vec<(f32, Rgba)>,
    dashed: Option<Rgba>,
}

fn graph_canvas(paths: Vec<(Rgba, f32, Vec<Segment>)>, circle: Option<Circle>, width: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let origin = bounds.origin;
            let at = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
            for (color, width, segments) in &paths {
                paint_stroke(window, PathBuilder::stroke(px(*width)), segments, at, *color);
            }
            let Some(circle) = &circle else { return };
            for (radius, color) in circle.discs.iter().filter(|(radius, _)| *radius > 0.) {
                let corner = at(circle.x - radius, SWIMLANE_WIDTH - radius);
                window.paint_quad(gpui::fill(Bounds::new(corner, size(px(radius * 2.), px(radius * 2.))), *color).corner_radii(px(*radius)));
            }
            if let Some(color) = circle.dashed {
                let radius = CIRCLE_RADIUS + 1.;
                let ring = [
                    Segment::Move(circle.x + radius, SWIMLANE_WIDTH),
                    Segment::Arc { radius, sweep: true, x: circle.x - radius, y: SWIMLANE_WIDTH },
                    Segment::Arc { radius, sweep: true, x: circle.x + radius, y: SWIMLANE_WIDTH },
                ];
                paint_stroke(window, PathBuilder::stroke(px(CIRCLE_STROKE_WIDTH - 1.)).dash_array(&[px(4.), px(2.)]), &ring, at, color);
            }
        },
    )
    .flex_none()
    .w(px(width))
    .h(px(SWIMLANE_HEIGHT))
}

fn paint_stroke(window: &mut Window, mut builder: PathBuilder, segments: &[Segment], at: impl Fn(f32, f32) -> Point<Pixels>, color: Rgba) {
    for segment in segments {
        match *segment {
            Segment::Move(x, y) => builder.move_to(at(x, y)),
            Segment::Line(x, y) => builder.line_to(at(x, y)),
            Segment::Arc { radius, sweep, x, y } => builder.arc_to(point(px(radius), px(radius)), px(0.), false, sweep, at(x, y)),
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn current_refs(provider: &Provider) -> CurrentRefs {
    let colored = |dto: &Option<Value>, color: ColorId| dto.as_ref().and_then(HistoryItemRef::from_dto).map(|reference| HistoryItemRef { color: Some(color), ..reference });
    [
        colored(&provider.history_item_ref, HISTORY_ITEM_REF_COLOR),
        colored(&provider.history_item_remote_ref, HISTORY_ITEM_REMOTE_REF_COLOR),
        colored(&provider.history_item_base_ref, HISTORY_ITEM_BASE_REF_COLOR),
    ]
}

/// `SCMHistoryItemRefsActionViewItem` `updateLabel` and `getTooltip`: All, Auto (the current refs' names), the one
/// ref's name or the count of refs (their names).
pub(super) fn refs_filter_label(filter: &RefsFilter, filter_refs: &[HistoryItemRef], current: &CurrentRefs) -> (String, String) {
    let names = |refs: Vec<&HistoryItemRef>| refs.iter().map(|reference| reference.name.as_str()).collect::<Vec<_>>().join(", ");
    match filter {
        RefsFilter::All => (
            crate::nls::localize_key(Some("vs/workbench/contrib/scm/browser/scmHistoryViewPane#all"), "All").into_owned(),
            crate::nls::localize_key(Some("vs/workbench/contrib/scm/browser/scmHistoryViewPane#allHistoryItemRefs"), "All history item references").into_owned(),
        ),
        RefsFilter::Auto => (crate::nls::localize_key(Some("vs/workbench/contrib/scm/browser/scmHistoryViewPane#auto"), "Auto").into_owned(), names(current.iter().flatten().collect())),
        RefsFilter::Refs(ids) if ids.len() == 1 => {
            let name = filter_refs.first().map_or(ids[0].clone(), |reference| reference.name.clone());
            (name.clone(), name)
        }
        RefsFilter::Refs(ids) => (crate::nls::localize_args("vs/workbench/contrib/scm/browser/scmHistoryViewPane#items", "{0} Items", &[&ids.len().to_string()]), names(filter_refs.iter().collect())),
    }
}

/// util.ts `getProviderKey`: the provider id, its label and its root uri.
pub(super) fn provider_key(provider: &Provider) -> String {
    match provider.root_uri.is_object() {
        true => format!("{}:{}:{}", provider.id, provider.label, crate::notebook::uri_string(&provider.root_uri)),
        false => format!("{}:{}", provider.id, provider.label),
    }
}

/// `_resolveHistoryItemFilter` of 'all' or a list of refs over the provider's answer: the filter as stored after it
/// and the refs to load. A list whose refs are all gone falls back to 'auto'.
pub(super) fn resolve_refs_filter(filter: &RefsFilter, refs: Vec<HistoryItemRef>, current: &CurrentRefs) -> (RefsFilter, Vec<HistoryItemRef>) {
    let auto = || (RefsFilter::Auto, current.iter().flatten().cloned().collect());
    match filter {
        RefsFilter::All => (RefsFilter::All, refs),
        RefsFilter::Auto => auto(),
        RefsFilter::Refs(ids) => {
            let picked: Vec<HistoryItemRef> = refs.into_iter().filter(|reference| ids.contains(&reference.id)).collect();
            if picked.is_empty() {
                return auto();
            }
            (RefsFilter::Refs(picked.iter().map(|reference| reference.id.clone()).collect()), picked)
        }
    }
}

/// The `ISCMHistoryOptions` of `SCMHistoryViewModel.getHistoryItems`: the filter refs' revisions, a page and the
/// items already loaded to skip.
pub(super) fn history_options(refs: &[HistoryItemRef], limit: u64, skip: usize) -> Value {
    let ids: Vec<&str> = refs.iter().map(|reference| reference.revision.as_deref().unwrap_or(&reference.id)).collect();
    json!({ "historyItemRefs": ids, "limit": limit, "skip": skip })
}

/// `SCMHistoryViewModel._getGraphColorMap`: the current refs keep their color while there is a current ref; the
/// filter's other refs take the color of the item they point to.
pub(super) fn graph_color_map(refs: &CurrentRefs, filter_refs: &[HistoryItemRef]) -> HashMap<String, Option<ColorId>> {
    let mut colors = HashMap::new();
    if refs[0].is_some() {
        for reference in refs.iter().flatten() {
            colors.insert(reference.id.clone(), reference.color);
        }
    }
    for reference in filter_refs {
        colors.entry(reference.id.clone()).or_insert(None);
    }
    colors
}

/// `SCMHistoryTreeDataSource.getChildren`: a "Load More" row follows a last item that still has parents to show.
pub(super) fn has_more(view_models: &[HistoryItemViewModel]) -> bool {
    view_models.last().is_some_and(|last| !last.output_swimlanes.is_empty())
}

/// `SCMHistoryTreeDataSource.getChildren` of a history item: the item and parent ids of `$provideHistoryItemChanges`;
/// incoming and outgoing changes compare the remote or current ref with the merge base.
pub(super) fn changes_request(view_model: &HistoryItemViewModel, refs: &CurrentRefs, merge_base: Option<&str>) -> Option<(String, Option<String>)> {
    let history_item = &view_model.history_item;
    match view_model.kind {
        HistoryItemKind::IncomingChanges | HistoryItemKind::OutgoingChanges => {
            let (current, remote) = (refs[0].as_ref()?, refs[1].as_ref()?);
            let id = if view_model.kind == HistoryItemKind::IncomingChanges { &remote.id } else { &current.id };
            Some((id.clone(), merge_base.map(str::to_string)))
        }
        HistoryItemKind::Head | HistoryItemKind::Node => Some((history_item.id.clone(), history_item.parent_ids.first().cloned())),
    }
}

/// The diff editor label of `SCMHistoryViewPane._onDidOpen`: `name (parent id) ↔ name (id)`.
/// `SCMHistoryTreeSorter` in list mode: a commit's changes by `comparePaths`, as the Explorer sorts them.
fn sort_history_item_changes(changes: &mut [Value]) {
    changes.sort_by(|one, other| crate::search_model::compare_paths(one["uri"]["path"].as_str().unwrap_or_default(), other["uri"]["path"].as_str().unwrap_or_default()));
}

fn change_title(history_item: &HistoryItem, original: &Value, modified: &Value) -> String {
    let base_name = |uri: &Value| uri["path"].as_str().unwrap_or_default().rsplit('/').next().unwrap_or_default().to_string();
    let display_id = match history_item.id.as_str() {
        SCM_INCOMING_HISTORY_ITEM_ID => crate::nls::localize_key(Some("vs/workbench/contrib/scm/browser/scmHistoryViewPane#incomingChanges"), "Incoming Changes").into_owned(),
        SCM_OUTGOING_HISTORY_ITEM_ID => crate::nls::localize_key(Some("vs/workbench/contrib/scm/browser/scmHistoryViewPane#outgoingChanges"), "Outgoing Changes").into_owned(),
        id => history_item.display_id.clone().unwrap_or_else(|| id.to_string()),
    };
    let parent_id = history_item.parent_ids.first().cloned().unwrap_or_default();
    let parent_display_id = match &history_item.display_id {
        Some(display_id) => parent_id.chars().take(display_id.chars().count()).collect(),
        None => parent_id,
    };
    format!("{} ({parent_display_id}) \u{2194} {} ({display_id})", base_name(original), base_name(modified))
}

/// `HistoryItemRenderer._renderBadges`: the first ref named if colored, then one badge per color and icon with
/// its count; refs without a color only with `scm.graph.badges` `all`. Each badge is its first ref, the count and
/// whether it shows the name.
pub(super) fn badges(references: &[HistoryItemRef], all: bool) -> Vec<(&HistoryItemRef, usize, bool)> {
    let mut badges = Vec::new();
    let mut rest = references;
    if let Some(first) = references.first().filter(|first| first.color.is_some()) {
        badges.push((first, 1, true));
        rest = &references[1..];
    }
    let mut colors: Vec<Option<ColorId>> = Vec::new();
    for reference in rest {
        if !colors.contains(&reference.color) {
            colors.push(reference.color);
        }
    }
    for color in colors.into_iter().filter(|color| color.is_some() || all) {
        let mut icons: Vec<&str> = Vec::new();
        for icon in rest.iter().filter(|reference| reference.color == color).filter_map(theme_icon) {
            if !icons.contains(&icon) {
                icons.push(icon);
            }
        }
        for icon in icons {
            let group: Vec<&HistoryItemRef> = rest.iter().filter(|reference| reference.color == color && theme_icon(reference) == Some(icon)).collect();
            badges.push((group[0], group.len(), false));
        }
    }
    badges
}

/// The codicon id of a ref's `ThemeIcon`, `None` for an icon given by uri.
fn theme_icon(reference: &HistoryItemRef) -> Option<&str> {
    reference.icon.as_ref()?["id"].as_str()
}

/// scmHistory.ts `renderSCMHistoryItemGraph`: the lane paths of one row, in paint order.
pub(super) fn graph_paths(view_model: &HistoryItemViewModel) -> Vec<GraphPath> {
    use Segment::*;
    let history_item = &view_model.history_item;
    let (input, output) = (&view_model.input_swimlanes, &view_model.output_swimlanes);
    let input_index = input.iter().position(|node| node.id == history_item.id);
    let circle_index = history_item_index(view_model);
    let circle_color = node_color(&history_item.id, input, output);
    let x = |index: usize| SWIMLANE_WIDTH * (index + 1) as f32;
    let middle = SWIMLANE_HEIGHT / 2.;
    let path = |color: ColorId, segments: Vec<Segment>| GraphPath { color, width: 1., segments };
    let mut paths = Vec::new();
    let mut output_index = 0;
    for (index, node) in input.iter().enumerate() {
        if node.id == history_item.id {
            if index == circle_index {
                output_index += 1;
            } else {
                let base = Arc { radius: SWIMLANE_WIDTH, sweep: true, x: SWIMLANE_WIDTH * index as f32, y: SWIMLANE_WIDTH };
                paths.push(path(node.color, vec![Move(x(index), 0.), base, Line(x(circle_index), SWIMLANE_WIDTH)]));
            }
            continue;
        }
        if output.get(output_index).is_none_or(|next| next.id != node.id) {
            continue;
        }
        if index == output_index {
            paths.push(path(node.color, vec![Move(x(index), 0.), Line(x(index), SWIMLANE_HEIGHT)]));
        } else {
            paths.push(path(
                node.color,
                vec![
                    Move(x(index), 0.),
                    Line(x(index), 6.),
                    Arc { radius: SWIMLANE_CURVE_RADIUS, sweep: true, x: x(index) - SWIMLANE_CURVE_RADIUS, y: middle },
                    Line(x(output_index) + SWIMLANE_CURVE_RADIUS, middle),
                    Arc { radius: SWIMLANE_CURVE_RADIUS, sweep: false, x: x(output_index), y: middle + SWIMLANE_CURVE_RADIUS },
                    Line(x(output_index), SWIMLANE_HEIGHT),
                ],
            ));
        }
        output_index += 1;
    }
    for parent_id in history_item.parent_ids.iter().skip(1) {
        let Some(parent_index) = output.iter().rposition(|node| &node.id == parent_id) else { continue };
        let start = Move(SWIMLANE_WIDTH * parent_index as f32, middle);
        let curve = Arc { radius: SWIMLANE_WIDTH, sweep: true, x: x(parent_index), y: SWIMLANE_HEIGHT };
        paths.push(path(output[parent_index].color, vec![start, curve, start, Line(x(circle_index), middle)]));
    }
    if let Some(index) = input_index {
        paths.push(path(input[index].color, vec![Move(x(circle_index), 0.), Line(x(circle_index), middle)]));
    }
    if !history_item.parent_ids.is_empty() {
        paths.push(path(circle_color, vec![Move(x(circle_index), middle), Line(x(circle_index), SWIMLANE_HEIGHT)]));
    }
    paths
}

/// scmHistory.ts `renderSCMHistoryGraphPlaceholder`: a line per column, the highlighted one 3px wide.
fn placeholder_paths(columns: &[crate::scm_history::GraphNode], highlight: Option<usize>) -> Vec<GraphPath> {
    let mut paths = Vec::new();
    for (index, column) in columns.iter().enumerate() {
        let x = SWIMLANE_WIDTH * (index + 1) as f32;
        let width = if Some(index) == highlight { 3. } else { 1. };
        paths.push(GraphPath { color: column.color, width, segments: vec![Segment::Move(x, 0.), Segment::Line(x, SWIMLANE_HEIGHT)] });
    }
    paths
}

/// The circles of `renderSCMHistoryItemGraph` as the discs they paint, outermost first: a radius and a color,
/// `None` for the side bar background of the circle strokes (scm.css). The dashed ring of incoming and outgoing
/// changes is painted over them.
fn graph_discs(view_model: &HistoryItemViewModel) -> Vec<(f32, Option<ColorId>)> {
    let color = Some(node_color(&view_model.history_item.id, &view_model.input_swimlanes, &view_model.output_swimlanes));
    let circle = |radius: f32, stroke: f32, fill: Option<ColorId>| [(radius + stroke / 2., None), (radius - stroke / 2., fill)];
    match view_model.kind {
        HistoryItemKind::Head => [circle(CIRCLE_RADIUS + 3., CIRCLE_STROKE_WIDTH, color), circle(CIRCLE_STROKE_WIDTH, CIRCLE_RADIUS, None)].concat(),
        HistoryItemKind::IncomingChanges | HistoryItemKind::OutgoingChanges => vec![(CIRCLE_RADIUS + 4., None)],
        HistoryItemKind::Node if view_model.history_item.parent_ids.len() > 1 => {
            [circle(CIRCLE_RADIUS + 2., CIRCLE_STROKE_WIDTH, color), circle(CIRCLE_RADIUS - 1., CIRCLE_STROKE_WIDTH, color)].concat()
        }
        HistoryItemKind::Node => circle(CIRCLE_RADIUS + 1., CIRCLE_STROKE_WIDTH, color).to_vec(),
    }
}

mod ref_picker;

pub use ref_picker::RefPicker;

fn outdated_hover() -> HoverContent {
    let value = crate::nls::localize_args("vs/workbench/contrib/scm/browser/scmHistoryViewPane#scmGraphViewOutdated", "Please refresh the graph using the refresh action ({0}).", &["$(refresh)"]);
    HoverContent::Markdown(json!({ "value": value, "supportThemeIcons": true }))
}

/// scmHistory.ts `toHistoryItemHoverContent` with `includeReferences` (scmHistoryViewPane.ts): the message, or the tooltip
/// the provider gives (git's hover.ts `getHistoryItemHover`: author, message, short stats, commands, each section trusted
/// by itself). Into an array tooltip it injects the references, as the extension does not know the colors the graph
/// gives them, before the last section, which holds the commands: per reference a `<span>` in the reference's color
/// (else the default label colors) with its icon and name, then a rule.
pub(super) fn history_item_hover(item: &HistoryItem) -> HoverContent {
    let Some(tooltip) = &item.tooltip else { return HoverContent::Text(item.message.clone()) };
    let Value::Array(sections) = tooltip else { return HoverContent::Markdown(tooltip.clone()) };
    if item.references.is_empty() {
        return HoverContent::Markdown(tooltip.clone());
    }
    let mut value = String::new();
    for reference in &item.references {
        let icon = theme_icon(reference).unwrap_or_default();
        let (foreground, background) = match reference.color {
            Some(color) => ("scmGraph.historyItemHoverLabelForeground", color),
            None => ("scmGraph.historyItemHoverDefaultLabelForeground", "scmGraph.historyItemHoverDefaultLabelBackground"),
        };
        // Long names are truncated (scm.css), so the full name is the title; `$` is encoded so that the theme icon
        // rendering does not rewrite `$(…)` inside the attribute.
        let title = html_attribute_encode(&reference.name).replace('$', "&#36;");
        let (foreground, background) = (css_variable(foreground), css_variable(background));
        value.push_str(&format!("<span title=\"{title}\" style=\"color:{foreground};background-color:{background};border-radius:10px;\">&nbsp;$({icon})&nbsp;"));
        value.push_str(&super::links::escape_markdown(&reference.name));
        value.push_str("&nbsp;&nbsp;</span>");
    }
    value.push_str("\n\n---\n\n");
    let references = json!({ "value": value, "supportHtml": true, "supportThemeIcons": true, "class": super::hover::HISTORY_ITEM_HOVER_REFERENCES });
    let mut sections = sections.clone();
    // `splice(length - 1, 0, …)`: an empty array takes it at 0.
    sections.insert(sections.len().saturating_sub(1), references);
    HoverContent::Markdown(Value::Array(sections))
}

/// colorRegistry.ts `asCssVariable`: `var(--vscode-` and the color id with its dots as dashes.
fn css_variable(color: ColorId) -> String {
    format!("var(--vscode-{})", color.replace('.', "-"))
}

/// strings.ts `htmlAttributeEncodeValue`.
fn html_attribute_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for char in value.chars() {
        match char {
            '<' => encoded.push_str("&lt;"),
            '>' => encoded.push_str("&gt;"),
            '"' => encoded.push_str("&quot;"),
            '\'' => encoded.push_str("&apos;"),
            '&' => encoded.push_str("&amp;"),
            _ => encoded.push(char),
        }
    }
    encoded
}

#[cfg(test)]
mod tests;
