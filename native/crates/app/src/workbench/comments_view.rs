//! The Comments panel: commentsView.ts and commentsTreeViewer.ts. Each resource with comments, then each thread
//! with its first comment (icon, author, time, the text's first line, `[Ln n]`) and, with replies, a second line
//! naming the count and the last author. The title has the filter box with its Show Resolved, Show Unresolved and
//! Sort By menu, and Collapse All. A thread row has `commentsView/commentThread/context`'s inline actions and context
//! menu with Reply. The filter matches draw no highlights: commentsTreeViewer.ts's renderers ignore the filter data.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{Bounds, Context, Div, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Task, Window, div, prelude::*, px};
use serde_json::{Value, json};

use super::Workbench;
use super::comments::Thread;
use super::hover::{HoverContent, HoverOptions};
use super::input_box_view::{InputId, InputView};
use super::markdown_view::MarkdownStyle;
use super::panel::PanelView;
use super::view_filter::ViewFilter;
use crate::commands::Outcome;
use crate::filters::matches_fuzzy;
use crate::history::HistoryNavigator;
use crate::input_box::InputBox;
use crate::markdown::{Block, MarkdownString, parse_labeling_images, plain_text};
use crate::markers_filter::matches_fuzzy2;
use crate::contextkey::Expr;
use crate::menus::{Entry, MenuAction, MenuId, MenuItem, menu_group_actions};

/// mainThreadComments.ts `COMMENTS_VIEW_ID`.
pub(super) const COMMENTS_VIEW_ID: &str = "workbench.panel.comments";
/// commentsView.ts `VIEW_STORAGE_ID` in a `Memento`.
const MEMENTO_KEY: &str = "memento/commentsViewState";
const ROW_HEIGHT: f32 = 22.;

/// The view's filter and tree state (`CommentsFilters`, the filter widget, the tree's focus and selection).
pub(super) struct ViewState {
    pub(super) filter: InputBox,
    pub(super) filter_view: InputView,
    pub(super) filter_focus: FocusHandle,
    filtering: Option<Task<()>>,
    filters: Filters,
    menu_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(super) tree_focus: FocusHandle,
    /// The focused and selected row: a resource's uri or a thread.
    selected: Option<Row>,
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Resource(String),
    Thread(u64, u64),
}

impl ViewState {
    pub(super) fn new(cx: &mut Context<Workbench>) -> ViewState {
        ViewState {
            filter: InputBox::default(),
            filter_view: InputView::default(),
            filter_focus: cx.focus_handle(),
            filtering: None,
            filters: Filters { text: String::new(), history: HistoryNavigator::new(Vec::new(), 100), show_resolved: true, show_unresolved: true, sort_by_updated: false },
            menu_bounds: Rc::default(),
            tree_focus: cx.focus_handle(),
            selected: None,
        }
    }
}

/// `CommentsFilters` and the applied filter text, stored in the view's memento.
struct Filters {
    text: String,
    /// The filter box's history (`filterHistory`), at HistoryInputBox's limit of 100.
    history: HistoryNavigator,
    show_resolved: bool,
    show_unresolved: bool,
    /// `CommentsSortOrder.UpdatedAtDescending`, else `ResourceAscending`.
    sort_by_updated: bool,
}

impl Filters {
    fn memento(&self) -> Value {
        let sort_by = if self.sort_by_updated { "updatedAtDescending" } else { "resourceAscending" };
        json!({ "filter": self.text, "filterHistory": self.history.elements(), "showResolved": self.show_resolved, "showUnresolved": self.show_unresolved, "sortBy": sort_by })
    }

    /// commentsTreeViewer.ts `Filter.filterCommentNode`: the resolved state, then the text on the comments' bodies
    /// and authors; `parent_visible` when the resource's name matched.
    fn thread_visible(&self, thread: &Thread, parent_visible: bool) -> bool {
        let state_shown = match thread.state {
            Some(1) => self.show_resolved,
            Some(0) => self.show_unresolved,
            _ => true,
        };
        if !state_shown {
            return false;
        }
        let (negate, text) = filter_text(&self.text);
        if text.is_empty() {
            return true;
        }
        let matched = thread.comments.iter().any(|comment| matches_fuzzy(text, body_text(&comment["body"])).is_some() || matches_fuzzy(text, comment["userName"].as_str().unwrap_or_default()).is_some());
        match (matched, negate, parent_visible) {
            (true, false, _) => true,
            (_, true, false) => !matched,
            _ => parent_visible,
        }
    }
}

/// commentsFilterOptions.ts: a leading `!` negates the trimmed text.
fn filter_text(filter: &str) -> (bool, &str) {
    let filter = filter.trim();
    match filter.strip_prefix('!') {
        Some(rest) => (true, rest.trim()),
        None => (false, filter),
    }
}

/// `ResourceWithCommentThreads`: the threads with comments of one resource, by their controller.
struct Resource<'a> {
    uri: String,
    path: PathBuf,
    owner: Option<&'a str>,
    threads: Vec<(u64, &'a Thread)>,
}

impl Workbench {
    pub(super) fn register_comments_panel_view(&mut self) {
        let stored: Value = self.workspace_storage.lock().unwrap().get(MEMENTO_KEY).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        let view = &mut self.comments.view;
        view.filters.show_resolved = stored["showResolved"] != false;
        view.filters.show_unresolved = stored["showUnresolved"] != false;
        view.filters.sort_by_updated = stored["sortBy"] == "updatedAtDescending";
        view.filters.text = stored["filter"].as_str().unwrap_or_default().to_owned();
        view.filter.set_value(view.filters.text.clone());
        let history = stored["filterHistory"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        view.filters.history = HistoryNavigator::new(history, 100);
        self.register_panel_view(PanelView {
            id: COMMENTS_VIEW_ID,
            // mainThreadComments.ts registers the container and its view under the same id.
            view_id: COMMENTS_VIEW_ID,
            title: "Comments",
            location: super::layout::Part::Panel,
            open: |workbench, window, cx| {
                workbench.open_panel_view(COMMENTS_VIEW_ID, cx);
                window.focus(&workbench.comments.view.tree_focus, cx);
            },
            render: |workbench, window, cx| {
                let filter = (!workbench.view_filter_in_header(COMMENTS_VIEW_ID)).then(|| workbench.comments_filter_box(window, cx));
                div().flex_1().min_h_0().flex().flex_col().children(filter).child(workbench.comments_body(window, cx)).into_any_element()
            },
            actions: |workbench, window, cx| workbench.comments_actions(window, cx).into_any_element(),
            visible: Workbench::comments_view_registered,
            // comments.contribution.ts `UnresolvedCommentsBadge`: the unresolved threads with comments.
            badge: |workbench| {
                let threads = workbench.comments.controllers.iter().flat_map(|controller| &controller.threads);
                let number = threads.filter(|thread| thread.state == Some(0) && !thread.comments.is_empty()).count();
                Some(super::panel::NumberBadge { number, description: format!("{number} Unresolved Comments") })
            },
        });
        self.register_commenting_commands();
        self.register_comment_navigation_commands();
        self.commands.register("workbench.action.focusCommentsPanel", |workbench, _, window, cx| {
            workbench.open_panel_view(COMMENTS_VIEW_ID, cx);
            workbench.select_first_comment_thread();
            window.focus(&workbench.comments.view.tree_focus, cx);
            Outcome::done()
        });
        self.commands.register("workbench.actions.workbench.panel.comments.focusFilter", |workbench, _, window, cx| {
            window.focus(&workbench.comments.view.filter_focus, cx);
            Outcome::done()
        });
        self.commands.register("commentsFocusFilter", |workbench, _, window, cx| {
            window.focus(&workbench.comments.view.filter_focus, cx);
            Outcome::done()
        });
        self.commands.register("commentsFocusViewFromFilter", |workbench, _, window, cx| {
            workbench.select_first_comment_thread();
            window.focus(&workbench.comments.view.tree_focus, cx);
            Outcome::done()
        });
        self.commands.register("commentsClearFilterText", |workbench, _, window, cx| {
            workbench.edit_comments_filter(|input| input.set_value(String::new()), window, cx);
            Outcome::done()
        });
        self.commands.register("comments.reply", |workbench, args, window, cx| {
            let handle = |key: &str| args.first().and_then(|thread| thread[key].as_u64());
            if let (Some(controller), Some(thread)) = (handle("commentControlHandle"), handle("commentThreadHandle")) {
                workbench.reveal_comment_thread(controller, thread, true, window, cx);
            }
            Outcome::done()
        });
        self.commands.register("comments.collapse", |workbench, _, _, cx| {
            workbench.comments.view.selected = None;
            workbench.comments.collapsed = workbench.comment_resources().into_iter().map(|resource| resource.uri).collect();
            cx.notify();
            Outcome::done()
        });
        self.commands.register("comments.expand", |workbench, _, _, cx| {
            workbench.comments.collapsed.clear();
            cx.notify();
            Outcome::done()
        });
        let toggles: [(&str, fn(&mut ViewState)); 4] = [
            ("toggleUnResolvedComments", |view| view.filters.show_unresolved = !view.filters.show_unresolved),
            ("toggleResolvedComments", |view| view.filters.show_resolved = !view.filters.show_resolved),
            ("toggleSortByUpdatedAt", |view| view.filters.sort_by_updated = true),
            ("toggleSortByResource", |view| view.filters.sort_by_updated = false),
        ];
        for (name, toggle) in toggles {
            self.commands.register(format!("workbench.actions.{COMMENTS_VIEW_ID}.{name}"), move |workbench, _, _, cx| {
                toggle(&mut workbench.comments.view);
                workbench.comments_view_state_changed(cx);
                Outcome::done()
            });
        }
    }

    /// `saveState`: the filters in the workspace memento.
    fn comments_view_state_changed(&mut self, cx: &mut Context<Self>) {
        self.workspace_storage.lock().unwrap().set(MEMENTO_KEY, self.comments.view.filters.memento().to_string());
        cx.notify();
    }

    /// `FilterWidget.onDidChangeFilterText` after its 300 ms delay: the filter text applies.
    pub(super) fn edit_comments_filter(&mut self, edit: impl FnOnce(&mut InputBox), window: &mut Window, cx: &mut Context<Self>) {
        let before = self.comments.view.filter.value.clone();
        edit(&mut self.comments.view.filter);
        cx.notify();
        if self.comments.view.filter.value == before {
            return;
        }
        self.comments.view.filtering = Some(cx.spawn_in(window, async move |workbench, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            let _ = workbench.update(cx, |workbench, cx| {
                let view = &mut workbench.comments.view;
                view.filters.text = view.filter.value.clone();
                view.filters.history.add_to_history(&view.filters.text, false);
                workbench.comments_view_state_changed(cx);
            });
        }));
    }

    /// `history.showPrevious` and `history.showNext` in the filter box.
    pub(super) fn show_comments_filter_history_value(&mut self, previous: bool, window: &mut Window, cx: &mut Context<Self>) {
        let view = &mut self.comments.view;
        let value = match previous {
            true => view.filters.history.show_previous_value(&view.filter.value),
            false => Some(view.filters.history.show_next_value(&view.filter.value)),
        };
        if let Some(value) = value {
            self.edit_comments_filter(|input| input.set_value(value), window, cx);
        }
    }

    /// `commentsFilterFocus` (the filter widget's `focusContextKey`) and the history input's keys.
    pub(super) fn comments_filter_context(&self, window: &Window, context: &mut crate::contextkey::KeyContext) {
        let focused = self.comments.view.filter_focus.is_focused(window);
        context.insert("commentsFilterFocus".into(), json!(focused));
        if focused {
            for key in ["inputFocus", "historyNavigationWidgetFocus", "historyNavigationForwardsEnabled", "historyNavigationBackwardsEnabled"] {
                context.insert(key.into(), json!(true));
            }
        }
    }

    /// commentsView.ts `refresh`: with nothing selected, the first thread is focused and selected.
    pub(super) fn select_first_comment_thread(&mut self) {
        if self.comments.view.selected.is_some() {
            return;
        }
        let first = self.comment_resources().into_iter().next().and_then(|resource| resource.threads.first().map(|(controller, thread)| Row::Thread(*controller, thread.handle)));
        self.comments.view.selected = first;
    }

    /// The title's navigation group: the filter (with Show Resolved, Show Unresolved and Sort By), then Collapse
    /// All while a resource is expanded, else Expand All.
    fn comments_actions(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let resources = self.comment_resources();
        let some_expanded = resources.iter().any(|resource| !self.comments.collapsed.contains(&resource.uri));
        let (icon, command) = if some_expanded { ("collapse-all", "comments.collapse") } else { ("expand-all", "comments.expand") };
        div()
            .flex()
            .items_center()
            .when(self.view_filter_in_header(COMMENTS_VIEW_ID), |actions| actions.child(self.comments_filter_box(window, cx)))
            .when(!resources.is_empty(), |actions| actions.child(self.action_bar_item(COMMENTS_VIEW_ID, "expand", self.search_action(icon, command, true, cx), cx)))
    }

    fn comments_filter_box(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let resources = self.comment_resources();
        let total: usize = self.comments.controllers.iter().flat_map(|controller| &controller.threads).filter(|thread| !thread.comments.is_empty()).count();
        let shown: usize = resources.iter().map(|resource| resource.threads.len()).sum();
        let view = &self.comments.view;
        self.view_filter_box(
            ViewFilter {
                container: COMMENTS_VIEW_ID,
                input: InputId::CommentsFilter,
                focused: view.filter_focus.is_focused(window),
                placeholder: &crate::nls::localize_key(Some("vs/workbench/contrib/comments/browser/commentsView#comments.filter.placeholder"), "Filter (e.g. text, author)"),
                more_filters_checked: !view.filters.show_resolved || !view.filters.show_unresolved,
                badge: (total != shown && total != 0).then(|| crate::nls::localize_args("vs/workbench/contrib/comments/browser/commentsView#showing filtered results", "Showing {0} of {1}", &[&shown.to_string(), &total.to_string()])),
                menu_bounds: view.menu_bounds.clone(),
                show_menu: Some(Workbench::show_comments_filter_menu),
            },
            cx,
        )
    }

    /// `viewFilterSubmenu` of the Comments view: the two state filters, then the Sort By submenu.
    fn show_comments_filter_menu(&mut self, anchor: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let view = &self.comments.view;
        let item = |name: &str, title: &str, checked: bool| MenuAction::Command { id: format!("workbench.actions.{COMMENTS_VIEW_ID}.{name}"), title: title.into(), enabled: true, checked, alt: None };
        let sort = vec![item("toggleSortByResource", &crate::nls::localize_key(Some("vs/workbench/contrib/comments/browser/commentsViewActions#sorting by position in file"), "Position in File"), !view.filters.sort_by_updated), item("toggleSortByUpdatedAt", &crate::nls::localize_key(Some("vs/workbench/contrib/comments/browser/commentsViewActions#sorting by updated at"), "Updated Time"), view.filters.sort_by_updated)];
        let actions = vec![
            item("toggleUnResolvedComments", &crate::nls::localize_key(Some("vs/workbench/contrib/comments/browser/commentsViewActions#unresolved"), "Show Unresolved"), view.filters.show_unresolved),
            item("toggleResolvedComments", &crate::nls::localize_key(Some("vs/workbench/contrib/comments/browser/commentsViewActions#resolved"), "Show Resolved"), view.filters.show_resolved),
            MenuAction::Separator,
            MenuAction::Submenu { title: crate::nls::localize_key(Some("vs/workbench/contrib/comments/browser/commentsViewActions#comment sorts"), "Sort By").into_owned(), actions: sort, checked: false },
        ];
        let context = self.key_context(window);
        self.show_context_menu_actions(actions, &context, anchor, Vec::new(), window, cx);
    }

    /// `CommentsModel.resourceCommentThreads` through the view's filter and sorter: by uri and start line, or by
    /// the last update, newest first.
    fn comment_resources(&self) -> Vec<Resource<'_>> {
        let several_owners = self.comments.controllers.len() > 1;
        let mut by_uri: HashMap<String, Resource<'_>> = HashMap::new();
        for controller in &self.comments.controllers {
            for thread in controller.threads.iter().filter(|thread| !thread.comments.is_empty()) {
                let Ok((scheme, path)) = super::host_requests::uri_parts(&thread.resource) else { continue };
                let uri = crate::editor::uri_string(scheme, &path);
                let resource = by_uri.entry(format!("{}\u{0}{uri}", controller.handle)).or_insert_with(|| Resource { uri, path, owner: several_owners.then_some(controller.label.as_str()), threads: Vec::new() });
                resource.threads.push((controller.handle, thread));
            }
        }
        let view = &self.comments.view;
        let (negate, text) = filter_text(&view.filters.text);
        let mut resources: Vec<Resource<'_>> = by_uri.into_values().collect();
        for resource in &mut resources {
            let name = resource.path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let name_matched = !text.is_empty() && !negate && matches_fuzzy2(text, &name).is_some();
            resource.threads.retain(|(_, thread)| view.filters.thread_visible(thread, name_matched));
        }
        resources.retain(|resource| !resource.threads.is_empty());
        match view.filters.sort_by_updated {
            true => {
                for resource in &mut resources {
                    resource.threads.sort_by(|a, b| last_updated(b.1).cmp(last_updated(a.1)));
                }
                resources.sort_by(|a, b| last_updated(b.threads[0].1).cmp(last_updated(a.threads[0].1)));
            }
            false => {
                resources.sort_by(|a, b| a.uri.cmp(&b.uri));
                for resource in &mut resources {
                    resource.threads.sort_by_key(|(_, thread)| start_line(thread));
                }
            }
        }
        resources
    }

    /// The tree's rows in order, as Up and Down walk them.
    fn comment_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for resource in self.comment_resources() {
            let collapsed = self.comments.collapsed.contains(&resource.uri);
            rows.push(Row::Resource(resource.uri));
            if !collapsed {
                rows.extend(resource.threads.iter().map(|(controller, thread)| Row::Thread(*controller, thread.handle)));
            }
        }
        rows
    }

    fn comments_tree_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.comment_rows();
        let index = self.comments.view.selected.as_ref().and_then(|selected| rows.iter().position(|row| row == selected));
        let next = match event.keystroke.key.as_str() {
            "down" => index.map_or(0, |index| (index + 1).min(rows.len().saturating_sub(1))),
            "up" => index.map_or(0, |index| index.saturating_sub(1)),
            "enter" | "space" => {
                match self.comments.view.selected.clone() {
                    Some(Row::Thread(controller, thread)) => self.reveal_comment_thread(controller, thread, false, window, cx),
                    Some(Row::Resource(uri)) => self.toggle_comments_resource(uri, cx),
                    None => {}
                }
                return;
            }
            _ => return,
        };
        cx.stop_propagation();
        self.comments.view.selected = rows.get(next).cloned();
        cx.notify();
    }

    fn toggle_comments_resource(&mut self, uri: String, cx: &mut Context<Self>) {
        if !self.comments.collapsed.remove(&uri) {
            self.comments.collapsed.insert(uri);
        }
        cx.notify();
    }

    fn comments_body(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let resources = self.comment_resources();
        let focused = self.comments.view.tree_focus.is_focused(window);
        let list = div()
            .id("comments-tree")
            .debug_selector(|| "comments-tree".into())
            .track_focus(&self.comments.view.tree_focus)
            .on_key_down(cx.listener(|workbench, event: &KeyDownEvent, window, cx| workbench.comments_tree_key_down(event, window, cx)))
            .flex()
            .flex_col()
            .text_size(px(13.));
        // commentsView.ts renderMessage: hide the empty-workspace message while a filter hides existing threads.
        if resources.is_empty() && !self.comments.controllers.iter().any(|controller| controller.threads.iter().any(|thread| !thread.comments.is_empty())) {
            let message = crate::nls::localize_key(Some("vs/workbench/contrib/comments/browser/commentsModel#noComments"), "There are no comments in this workspace yet.").into_owned();
            let message = div().pl(px(20.)).line_height(px(22.)).child(message);
            return div().flex_1().min_h_0().flex().flex_col().child(self.scrollable("comments-tree", None, list.child(message), cx).flex_1());
        }
        let selected = self.comments.view.selected.as_ref();
        let mut rows = Vec::new();
        for resource in &resources {
            let collapsed = self.comments.collapsed.contains(&resource.uri);
            rows.push((self.comments_resource_row(resource, collapsed, focused, cx), 1, selected == Some(&Row::Resource(resource.uri.clone()))));
            if !collapsed {
                for (controller, thread) in &resource.threads {
                    rows.push((self.comment_thread_row(*controller, thread, focused, window, cx), 2, selected == Some(&Row::Thread(*controller, thread.handle))));
                }
            }
        }
        let depths: Vec<usize> = rows.iter().map(|(_, depth, _)| *depth).collect();
        let active: Vec<usize> = rows.iter().enumerate().filter(|(_, (_, _, selected))| *selected).map(|(index, _)| index).collect();
        let group = gpui::SharedString::from("comments-tree");
        let guides = self.tree_guides_in_group(group.clone(), depths, &active);
        let inset = self.pane_row_inset();
        let rows = rows.into_iter().enumerate().map(|(index, (row, _, _))| div().relative().flex_none().child(row).children(guides.row(index, inset)));
        div().flex_1().min_h_0().flex().flex_col().child(self.scrollable("comments-tree", None, list.group(group).children(rows), cx).flex_1())
    }

    /// listWidget.ts `style`: the selected row's background and, in the focused tree, the focused row's outline
    /// (`list.focusAndSelectionOutline` on a selected one, `list.focusOutline` else).
    pub(super) fn list_row_selection(&self, row: gpui::Stateful<Div>, selected: bool, is_focus: bool, tree_focused: bool) -> gpui::Stateful<Div> {
        let outline = match (tree_focused && is_focus, selected) {
            (false, _) => None,
            (true, true) => self.theme.color("list.focusAndSelectionOutline").or(self.theme.color("list.focusOutline")),
            (true, false) => self.theme.color("list.focusOutline"),
        };
        let row = match (selected, is_focus) {
            (false, false) => return row.hover(|row| row.bg(self.color("list.hoverBackground"))),
            (false, true) => row.relative(),
            (true, _) => {
                let (background, foreground) = match tree_focused {
                    true => (self.color("list.activeSelectionBackground"), self.theme.color("list.activeSelectionForeground")),
                    false => (self.color("list.inactiveSelectionBackground"), self.theme.color("list.inactiveSelectionForeground")),
                };
                row.relative().bg(background).when_some(foreground, |row, color| row.text_color(color))
            }
        };
        // The row's own rounding (the Problems rows' 4px) shows only on the background; the outline takes it too.
        row.when_some(outline, |mut row, color| {
            let radius = row.style().corner_radii.top_left;
            row.child(div().absolute().inset_0().border_1().border_color(color).debug_selector(|| "list-focus-outline".into()).when_some(radius, |outline, radius| outline.rounded(radius)))
        })
    }

    /// `ResourceWithCommentsRenderer`: the file label, then `· owner` when several controllers have comments.
    fn comments_resource_row(&self, resource: &Resource<'_>, collapsed: bool, tree_focused: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let foreground = self.foreground_or("foreground");
        let icon = self.file_icons.as_ref().and_then(|icons| icons.file_icon(&resource.path, self.languages.language_of(&resource.path, ""), self.theme.kind, 13., ROW_HEIGHT, foreground));
        let name = resource.path.file_name().map_or_else(|| resource.uri.clone(), |name| name.to_string_lossy().into_owned());
        let description = resource.path.parent().map(|parent| crate::quick_input::path_label(parent, self.workspace())).filter(|label| !label.is_empty());
        let key = resource.uri.clone();
        let selected = self.comments.view.selected == Some(Row::Resource(key.clone()));
        let row = div()
            .id(gpui::SharedString::from(format!("comments-resource-{key}")))
            .debug_selector(|| "comments-resource-row".into())
            .h(px(ROW_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .mx(px(self.pane_row_inset()))
            .rounded(px(4.))
            .pl(px(11.))
            .cursor_pointer();
        self.list_row_selection(row, selected, selected, tree_focused)
            .child(self.icon(if collapsed { "chevron-right" } else { "chevron-down" }, 16., 16., foreground).mr(px(3.)))
            .children(icon.map(|icon| icon.mr(px(6.))))
            .child(div().flex_none().child(name))
            .children(description.map(|description| super::icon_label::label_description().opacity(0.7).min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(description)))
            .children(resource.owner.map(|owner| div().flex().child(div().px(px(5.)).opacity(0.8).child("\u{b7}")).child(div().text_size(px(11.7)).opacity(0.8).child(owner.to_owned()))))
            .on_click(cx.listener(move |workbench, _, window, cx| {
                workbench.comments.view.selected = Some(Row::Resource(key.clone()));
                window.focus(&workbench.comments.view.tree_focus, cx);
                workbench.toggle_comments_resource(key.clone(), cx);
            }))
            .into_any_element()
    }

    /// `CommentNodeRenderer.renderElement`; a click selects the thread and reveals it in its file.
    fn comment_thread_row(&self, controller: u64, thread: &Thread, tree_focused: bool, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let foreground = self.foreground_or("foreground");
        let thread_handle = thread.handle;
        let row_id = gpui::SharedString::from(format!("comments-thread-{controller}-{thread_handle}"));
        let selected = self.comments.view.selected == Some(Row::Thread(controller, thread_handle));
        // panel.css: the row's inline actions show on hover and on the selected or focused row.
        let context = self.comments_view_thread_context(controller, thread, window);
        let actions = self.inline_actions(MenuId::CommentsViewThreadActions, None, &context, vec![marshalled_thread(controller, thread_handle)], foreground, cx).flex_none().invisible().when(selected, |actions| actions.visible()).group_hover(row_id.clone(), |actions| actions.visible());
        let first = &thread.comments[0];
        // `getIcon`: a draft comment, then an unresolved thread, else the plain comment icon.
        let draft = thread.comments.iter().any(|comment| comment["state"] == 1);
        let (icon, color) = match (draft, thread.state) {
            (true, _) => ("comment-draft", foreground),
            (false, Some(0)) => ("comment-unresolved", self.color("commentsView.unresolvedIcon")),
            (false, Some(_)) => ("comment", self.color("commentsView.resolvedIcon")),
            (false, None) => ("comment", foreground),
        };
        let now = chrono::Utc::now().timestamp_millis();
        let range = thread.range.as_ref().map(|range| match (range["startLineNumber"].as_u64(), range["endLineNumber"].as_u64()) {
            (Some(start), Some(end)) if start != end => crate::nls::localize_args("vs/workbench/contrib/comments/browser/commentsTreeViewer#commentRange", "[Ln {0}-{1}]", &[&start.to_string(), &end.to_string()]),
            (start, _) => crate::nls::localize_args("vs/workbench/contrib/comments/browser/commentsTreeViewer#commentLine", "[Ln {0}]", &[&start.unwrap_or(1).to_string()]),
        });
        let first_line = div()
            .debug_selector(|| "comments-thread-line".into())
            .h(px(ROW_HEIGHT))
            .flex()
            .items_center()
            .mr(px(5.))
            .child(self.icon(icon, 16., 16., color).mr(px(5.)))
            .child(div().flex_none().pr(px(5.)).child(first["userName"].as_str().unwrap_or_default().to_owned()))
            .children(timestamp(first, now).map(|time| div().flex_none().pr(px(5.)).text_size(px(11.7)).opacity(0.8).child(time)))
            .child(div().flex_none().pr(px(5.)).opacity(0.8).child("\u{b7}"))
            .child(self.comment_preview(&format!("comments-preview-{controller}-{}", thread.handle), &first["body"], cx))
            .children(range.map(|range| div().flex_none().pr(px(5.)).opacity(0.8).child(range)))
            .child(actions);
        let replies = (thread.comments.len() > 1).then(|| {
            let last = &thread.comments[thread.comments.len() - 1];
            let count = reply_count(thread.comments.len() - 1);
            div()
                .h(px(ROW_HEIGHT))
                .flex()
                .items_center()
                .pl(px(16.))
                .mr(px(5.))
                .child(self.icon("indent", 16., 16., foreground).mr(px(5.)))
                .child(div().flex_none().pr(px(5.)).child(count))
                .child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().pr(px(5.)).text_size(px(11.7)).opacity(0.8).child(crate::nls::localize_args("vs/workbench/contrib/comments/browser/commentsTreeViewer#lastReplyFrom", "Last reply from {0}", &[last["userName"].as_str().unwrap_or_default()])))
                .child(div().flex_none().pr(px(5.)).opacity(0.8).child("\u{b7}"))
                .children(timestamp(last, now).map(|time| div().text_size(px(11.7)).opacity(0.8).child(time)))
        });
        let row = div().id(row_id.clone()).group(row_id).flex_none().mx(px(self.pane_row_inset())).rounded(px(4.)).pl(px(38.)).cursor_pointer();
        self.list_row_selection(row, selected, selected, tree_focused)
            .child(first_line)
            .children(replies)
            .on_click(cx.listener(move |workbench, _, window, cx| {
                workbench.comments.view.selected = Some(Row::Thread(controller, thread_handle));
                workbench.reveal_comment_thread(controller, thread_handle, false, window, cx);
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| workbench.show_comments_thread_menu(controller, thread_handle, Bounds::new(event.position, Default::default()), window, cx)))
            .into_any_element()
    }

    /// `CommentsMenus.getActions`: the view's context overlaid with the thread's controller, resource scheme, context
    /// value and `canReply`.
    fn comments_view_thread_context(&self, controller: u64, thread: &Thread, window: &Window) -> crate::contextkey::KeyContext {
        let mut context = self.key_context(window);
        let owner = self.comments.controllers.iter().find(|candidate| candidate.handle == controller).map(|owner| owner.id.clone());
        context.insert("commentController".into(), json!(owner));
        context.insert("resourceScheme".into(), thread.resource["scheme"].clone());
        context.insert("commentThread".into(), json!(thread.context_value));
        context.insert("canReply".into(), thread.can_reply.clone());
        context
    }

    /// `MenuId.CommentsViewThreadActions`: the `commentsView/commentThread/context` contributions and the built-in
    /// Reply (comments.contribution.ts), which has no group, so only the context menu shows it.
    fn comments_view_thread_menus(&self) -> Vec<MenuItem> {
        let mut items: Vec<MenuItem> = self.menus.iter().filter(|item| item.menu == MenuId::CommentsViewThreadActions).cloned().collect();
        let reply = Entry::Command { id: "comments.reply".into(), precondition: Expr::deserialize("canReply == true"), toggled: None, alt: None };
        items.push(MenuItem { menu: MenuId::CommentsViewThreadActions, entry: reply, title: crate::nls::localize_key(Some("vs/workbench/contrib/comments/browser/comments.contribution#reply"), "Reply").into_owned(), group: String::new(), order: 100., when: None });
        items
    }

    /// `commentsOnContextMenu`: focuses the thread's row and shows the menu but its inline group.
    pub(super) fn comments_thread_menu_actions(&self, controller: u64, thread: u64, window: &Window) -> (Vec<MenuAction>, crate::contextkey::KeyContext) {
        let Some(state) = self.comment_thread(controller, thread) else { return (Vec::new(), Default::default()) };
        let context = self.comments_view_thread_context(controller, state, window);
        (menu_group_actions(&self.comments_view_thread_menus(), MenuId::CommentsViewThreadActions, &context, |group| group != "inline"), context)
    }

    fn show_comments_thread_menu(&mut self, controller: u64, thread: u64, anchor: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.comments.view.selected = Some(Row::Thread(controller, thread));
        window.focus(&self.comments.view.tree_focus.clone(), cx);
        let (actions, context) = self.comments_thread_menu_actions(controller, thread, window);
        self.show_context_menu_actions(actions, &context, anchor, vec![marshalled_thread(controller, thread)], window, cx);
    }

    /// `renderElement`'s comment preview: a string body as it is; a markdown body rendered (`getRenderedComment`), its
    /// leading rules dropped, a heading as plain text, then only its first block, with the block's text as the hover.
    fn comment_preview(&self, id: &str, body: &Value, cx: &mut Context<Self>) -> gpui::AnyElement {
        let preview = div().relative().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap();
        if body.is_string() {
            return preview.child(preview_text(body)).into_any_element();
        }
        let blocks = preview_blocks(body);
        let hover = plain_text(&blocks);
        let style = MarkdownStyle { font_size: 13., line_height: ROW_HEIGHT, foreground: self.foreground_or("foreground"), link_foreground: self.color("textLink.foreground"), action_handler: None, code_foreground: Some(self.color("textPreformat.foreground")), code_background: None, selectable: false, code_font: None };
        let rendered = match blocks.first() {
            None => div().into_any_element(),
            Some(Block::Heading(_, inline)) => div().child(inline.text.clone()).into_any_element(),
            Some(Block::Paragraph(inline)) => self.markdown_inline(id, inline, style, cx),
            Some(_) => self.markdown_blocks(id, &blocks, style, "", cx).into_any_element(),
        };
        preview.h(px(ROW_HEIGHT)).pr(px(5.)).child(rendered).child(self.hover_target(gpui::SharedString::from(format!("{id}-hover")), HoverContent::Text(hover), HoverOptions::mouse())).into_any_element()
    }
}

/// `MarshalledCommentThread` (`MarshalledId.CommentThread`, 7), the context of the row's actions.
fn marshalled_thread(controller: u64, thread: u64) -> Value {
    json!({ "$mid": 7, "commentControlHandle": controller, "commentThreadHandle": thread })
}

/// `getRenderedComment` then `renderElement`: a markdown body's blocks without its leading rules, cut to the first.
fn preview_blocks(body: &Value) -> Vec<Block> {
    let mut blocks = parse_labeling_images(&MarkdownString::from_value(body));
    while blocks.len() > 1 && blocks[0] == Block::Rule {
        blocks.remove(0);
    }
    blocks.truncate(1);
    blocks
}

fn start_line(thread: &Thread) -> u64 {
    thread.range.as_ref().and_then(|range| range["startLineNumber"].as_u64()).unwrap_or(0)
}

/// commentModel.ts `CommentNode.lastUpdatedAt`: the newest of the comments' timestamps, compared as strings.
fn last_updated(thread: &Thread) -> &str {
    thread.comments.iter().filter_map(|comment| comment["timestamp"].as_str()).max().unwrap_or_default()
}

fn body_text(body: &Value) -> &str {
    body.as_str().or(body["value"].as_str()).unwrap_or_default()
}

/// A string body's first line.
fn preview_text(body: &Value) -> String {
    body_text(body).lines().find(|line| !line.trim().is_empty()).unwrap_or_default().to_owned()
}
/// timestamp.ts with `comments.useRelativeTime`: `fromNow(date, true, true)`.
fn timestamp(comment: &Value, now_ms: i64) -> Option<String> {
    let time = chrono::DateTime::parse_from_rfc3339(comment["timestamp"].as_str()?).ok()?;
    Some(from_now_full_words(time.timestamp_millis(), now_ms))
}

/// date.ts `fromNow(date, true, true)`: the relative time in full words with " ago".
fn from_now_full_words(timestamp_ms: i64, now_ms: i64) -> String {
    let short = crate::timeline::from_now_ago(timestamp_ms, now_ms);
    let words = [("secs", "seconds"), ("sec", "second"), ("mins", "minutes"), ("min", "minute"), ("hrs", "hours"), ("hr", "hour"), ("wks", "weeks"), ("wk", "week"), ("mos", "months"), ("mo", "month"), ("yrs", "years"), ("yr", "year")];
    let mut parts: Vec<&str> = short.split(' ').collect();
    for part in &mut parts {
        if let Some((_, full)) = words.iter().find(|(word, _)| word == part) {
            *part = full;
        }
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_times_use_full_words() {
        let now = 1_000_000_000_000;
        assert_eq!(from_now_full_words(now - 3 * 60_000, now), "3 minutes ago");
        assert_eq!(from_now_full_words(now - 3_600_000, now), "1 hour ago");
        assert_eq!(from_now_full_words(now - 2 * 86_400_000, now), "2 days ago");
        assert_eq!(from_now_full_words(now, now), "now");
        assert_eq!(preview_text(&serde_json::json!("\nPlain start\nmore")), "Plain start");
    }

    /// commentsTreeViewer.ts `getRenderedComment`: a markdown body shows rendered, from its first block after the
    /// leading rules, a heading as its text.
    #[test]
    fn a_markdown_comment_previews_its_first_rendered_block() {
        let preview = |value: &str| plain_text(&preview_blocks(&json!({ "value": value })));
        assert_eq!(preview("---\n\n# **Bold** title\n\nmore"), "Bold title");
        assert_eq!(preview("Some `code` and [a link](https://example.com)\n\n- item"), "Some code and a link");
        assert_eq!(preview("See ![the chart](chart.png) and ![](x.png)"), "See Image: the chart and Image");
        let _pack = crate::nls::test_pack::set(json!({
            "vs/workbench/contrib/comments/browser/commentsTreeViewer": { "imageWithLabel": "Bild: {0}", "image": "Bild" },
        }));
        assert_eq!(preview("See ![the chart](chart.png) and ![](x.png)"), "See Bild: the chart and Bild");
    }

    /// commentsTreeViewer.ts `commentsOnContextMenu`: a thread's menu has the built-in Reply, enabled while the thread
    /// can reply; it opens the thread's file with the zone expanded and the reply editor open.
    #[gpui::test]
    fn the_thread_menu_replies_to_the_thread(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "comments-reply", "one\ntwo\n");
        let resource = exthost::scan::file_uri(&dir.join("a.txt"));
        let range = json!({ "startLineNumber": 2, "startColumn": 1, "endLineNumber": 2, "endColumn": 4 });
        let comment = json!({ "uniqueIdInThread": 1, "body": "Looks good", "userName": "Ann" });
        let menu = |cx: &mut gpui::VisualTestContext| workbench.update_in(cx, |workbench, window, _| workbench.comments_thread_menu_actions(1, 7, window).0);
        let reply = |enabled| vec![MenuAction::Command { id: "comments.reply".into(), title: "Reply".into(), enabled, checked: false, alt: None }];
        workbench.update_in(cx, |workbench, window, cx| {
            drop(workbench.handle_comments_request("$registerCommentController", &[json!(1), json!("review"), json!("Review"), json!("test.ext")], window, cx));
            drop(workbench.handle_comments_request("$createCommentThread", &[json!(1), json!(7), json!("t"), resource.clone(), range, json!([comment]), json!({ "value": "test.ext" }), json!(false)], window, cx));
            drop(workbench.handle_comments_request("$updateCommentThread", &[json!(1), json!(7), json!("t"), resource.clone(), json!({ "canReply": false })], window, cx));
        });
        assert_eq!(menu(cx), reply(false));
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_comments_request("$updateCommentThread", &[json!(1), json!(7), json!("t"), resource.clone(), json!({ "canReply": true })], window, cx)));
        assert_eq!(menu(cx), reply(true));
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("comments.reply", vec![marshalled_thread(1, 7)], window, cx)));
        let state = workbench.read_with(cx, |workbench, _| (workbench.comments.controllers[0].threads[0].collapse_state, workbench.comments.forms.first().map(|form| form.thread)));
        assert_eq!(state, (1, Some(7)));
    }

    /// viewFilter.ts: the filter is a history input whose applied texts are kept in the memento's `filterHistory`;
    /// commentsViewActions.ts: Escape clears it and Cmd+Down focuses the tree while `commentsFilterFocus`.
    #[gpui::test]
    fn the_filter_keeps_its_history_and_escape_clears_it(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "comments-filter-history", "one\n");
        workbench.update_in(cx, |workbench, _, _| workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("keybindings.json")));
        let resource = exthost::scan::file_uri(&dir.join("a.txt"));
        let range = json!({ "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 2 });
        let comment = json!({ "uniqueIdInThread": 1, "body": "Looks good", "userName": "Ann" });
        workbench.update_in(cx, |workbench, window, cx| {
            drop(workbench.handle_comments_request("$registerCommentController", &[json!(1), json!("review"), json!("Review"), json!("test.ext")], window, cx));
            drop(workbench.handle_comments_request("$createCommentThread", &[json!(1), json!(7), json!("t"), resource, range, json!([comment]), json!({ "value": "test.ext" }), json!(false)], window, cx));
            drop(workbench.execute_command("workbench.action.focusCommentsPanel", Vec::new(), window, cx));
        });
        cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-f a n n"));
        cx.executor().advance_clock(std::time::Duration::from_millis(300));
        cx.simulate_keystrokes("escape");
        cx.executor().advance_clock(std::time::Duration::from_millis(300));
        let filter = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| (workbench.comments.view.filter.value.clone(), workbench.comments.view.filters.text.clone()));
        assert_eq!(filter(cx), (String::new(), String::new()));
        cx.simulate_keystrokes("up");
        cx.executor().advance_clock(std::time::Duration::from_millis(300));
        assert_eq!(filter(cx), ("ann".to_owned(), "ann".to_owned()));
        let stored = workbench.read_with(cx, |workbench, _| workbench.workspace_storage.lock().unwrap().get(MEMENTO_KEY).map(str::to_owned).unwrap());
        assert_eq!(serde_json::from_str::<Value>(&stored).unwrap()["filterHistory"], json!(["ann"]));
        cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-down"));
        assert!(workbench.update_in(cx, |workbench, window, _| workbench.comments.view.tree_focus.is_focused(window)));
    }

    /// commentsTreeViewer.ts `Filter`: the resolved state first, then the text on bodies and authors, `!` negating
    /// it unless the resource's name matched.
    #[test]
    fn the_filter_takes_the_state_then_the_text() {
        let thread = |state: Option<u64>, body: &str, author: &str| Thread {
            handle: 1,
            thread_id: String::new(),
            resource: Value::Null,
            range: None,
            label: None,
            context_value: None,
            comments: vec![json!({ "body": body, "userName": author })],
            collapse_state: 0,
            revealed: false,
            can_reply: json!(true),
            state,
            is_template: false,
            state_styled_in: Vec::new(),
        };
        let filters = |text: &str, show_resolved: bool| Filters { text: text.into(), history: HistoryNavigator::new(Vec::new(), 100), show_resolved, show_unresolved: true, sort_by_updated: false };
        let resolved = thread(Some(1), "Rename total", "Cid");
        assert!(filters("", true).thread_visible(&resolved, false));
        assert!(!filters("", false).thread_visible(&resolved, false));
        assert!(filters("cid", true).thread_visible(&resolved, false));
        assert!(filters("renam", true).thread_visible(&resolved, false));
        assert!(!filters("ann", true).thread_visible(&resolved, false));
        assert!(filters("ann", true).thread_visible(&resolved, true));
        assert!(!filters("!cid", true).thread_visible(&resolved, false));
        assert!(filters(" ! ann ", true).thread_visible(&resolved, false));
    }
}

fn reply_count(replies: usize) -> String {
    match replies {
        1 => crate::nls::localize_key(Some("vs/workbench/contrib/comments/browser/commentsTreeViewer#commentsCountReply"), "1 reply").into_owned(),
        count => crate::nls::localize_args("vs/workbench/contrib/comments/browser/commentsTreeViewer#commentsCountReplies", "{0} replies", &[&count.to_string()]),
    }
}

#[test]
fn localized_reply_count_uses_separate_singular_and_plural_keys() {
    let _pack = crate::nls::test_pack::set(serde_json::json!({ "vs/workbench/contrib/comments/browser/commentsTreeViewer": {
        "commentsCountReply": "Jedna odpowiedź", "commentsCountReplies": "Odpowiedzi: {0}"
    }}));
    assert_eq!(reply_count(1), "Jedna odpowiedź");
    assert_eq!(reply_count(3), "Odpowiedzi: 3");
}
