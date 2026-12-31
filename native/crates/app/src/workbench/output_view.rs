//! The Output view (outputView.ts `OutputViewPane` with output.contribution.ts): the active output channel's text in
//! a read-only editor.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Bounds, Context, Div, FocusHandle, MouseButton, MouseDownEvent, Pixels, Task, Window, canvas, div, prelude::*, px};
use serde_json::{Value, json};

use super::Workbench;
use super::panel::PanelView;
use super::bulk_text_edits::document_end;
use super::input_box_view::{InputId, InputView};
use super::view_filter::ViewFilter;
use crate::editor::decoration_types::{Stickiness, TextDecoration};
use crate::editor::{EditReason, OpenEditor, PANEL_GROUP, TextDocument};
use crate::input_box::InputBox;
use crate::main_thread_status_bar::{StatusEntry, set_or_update_entry};
use crate::output::filter::parse_log_entries;
use crate::output::{Content, OUTPUT_SCHEME};

#[cfg(test)]
mod tests;

/// output.ts `OUTPUT_VIEW_ID`.
pub const OUTPUT_VIEW_ID: &str = "workbench.panel.output";
const SHOW_QUIETLY_STATUS_ID: &str = "status.view.showQuietly";
/// findDecorations.ts `_FIND_MATCH_DECORATION`, the include pattern matches of the filter.
pub(super) const FILTER_MATCH_DECORATION: &str = "findMatch";

/// outputChannelModel.ts `FileContentProvider` polls its file every 500 ms (`ThrottledDelayer(500)`).
const POLL_INTERVAL: Duration = Duration::from_millis(500);

pub struct OutputView {
    /// A task reads the shown channel's file while the view is visible.
    polling: bool,
    /// The channel `$setVisibleChannel` last told the host about.
    visible_channel_sent: Option<String>,
    /// `outputView.scrollLock`: the view stops following the end of the text.
    pub(super) scroll_lock: bool,
    pub(super) filter: InputBox,
    pub(super) filter_view: InputView,
    pub(super) filter_focus: FocusHandle,
    /// The filter text applies 300 ms after the last edit.
    pub(super) filtering: Option<Task<()>>,
    /// The channels with a `workbench.action.output.show.<id>` command.
    pub(super) channel_commands: Vec<String>,
    /// Where the title's dropdowns last painted, to anchor their menus.
    channel_menu_bounds: Rc<Cell<Bounds<Pixels>>>,
    filter_menu_bounds: Rc<Cell<Bounds<Pixels>>>,
    level_menu_bounds: Rc<Cell<Bounds<Pixels>>>,
    more_menu_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl OutputView {
    pub fn new(cx: &mut gpui::App) -> Self {
        OutputView {
            polling: false,
            visible_channel_sent: None,
            scroll_lock: false,
            filter: InputBox::default(),
            filter_view: InputView::default(),
            filter_focus: cx.focus_handle(),
            filtering: None,
            channel_commands: Vec::new(),
            channel_menu_bounds: Rc::default(),
            filter_menu_bounds: Rc::default(),
            level_menu_bounds: Rc::default(),
            more_menu_bounds: Rc::default(),
        }
    }
}

impl Workbench {
    /// The Output view's code editor, in the panel's group, once a channel was shown.
    pub(super) fn output_editor(&self) -> Option<&OpenEditor> {
        let (editors, _) = self.editors.group_tabs(PANEL_GROUP);
        let in_panel = self.editors.id == PANEL_GROUP || self.editors.group(PANEL_GROUP).is_some();
        editors.first().filter(|editor| in_panel && editor.document().scheme == OUTPUT_SCHEME)
    }

    /// `isViewVisible(OUTPUT_VIEW_ID)`: the panel shows the Output view.
    /// The Output view's editor is the active one, so the links contribution follows its text.
    fn output_editor_active(&self) -> bool {
        self.editors.active().is_some_and(|editor| editor.document().scheme == OUTPUT_SCHEME)
    }

    fn output_links_reset(&mut self, cx: &mut Context<Self>) {
        if self.output_editor_active() {
            self.links_model_changed(cx);
        }
    }

    pub(crate) fn output_view_visible(&self) -> bool {
        self.panel_view_visible(OUTPUT_VIEW_ID)
    }

    /// The Output view's editor has focus.
    pub(super) fn output_focused(&self, window: &Window) -> bool {
        self.output_view_visible() && self.editors.id == PANEL_GROUP && self.editor_focus.is_focused(window)
    }

    /// output.contribution.ts registers the Output view container in the panel.
    pub(super) fn register_output_panel_view(&mut self) {
        self.register_panel_view(PanelView {
            id: OUTPUT_VIEW_ID,
            view_id: OUTPUT_VIEW_ID,
            title: "Output",
            location: super::layout::Part::Panel,
            open: |workbench, window, cx| {
                workbench.open_panel_view(OUTPUT_VIEW_ID, cx);
                workbench.open_output_view(true, window, cx);
            },
            render: |workbench, window, cx| {
                let filter = (!workbench.view_filter_in_header(OUTPUT_VIEW_ID)).then(|| workbench.output_filter_box(window, cx));
                div().flex_1().min_h_0().flex().flex_col().children(filter).child(workbench.output_panel_body(window, cx)).into_any_element()
            },
            actions: |workbench, window, cx| workbench.output_title_actions(window, cx).into_any_element(),
            visible: |_| true,
            badge: |_| None,
        });
    }

    /// `OutputViewPane`: the channel's read-only code editor; a press in it moves the focus from the editor groups.
    fn output_panel_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        if self.output_editor().is_none() {
            return div().flex_1();
        }
        let body = |workbench: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            let editor = workbench.editors.active().expect("the Output view's editor");
            div().flex_1().min_h_0().flex().flex_col().child(workbench.text_area(editor, window, cx))
        };
        match self.editors.id == PANEL_GROUP {
            true => body(self, window, cx),
            false => self.swapped_group_body(PANEL_GROUP, body, window, cx),
        }
    }

    /// `viewsService.openView(OUTPUT_VIEW_ID, focus)`: shows the active channel (`OutputViewPane.showChannel`).
    pub(super) fn open_output_view(&mut self, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.output.active.clone() else { return };
        self.show_output_channel(&id, !focus, window, cx);
    }

    /// `OutputService.showChannel`: the channel becomes the active one and the view opens with its text.
    pub fn show_output_channel(&mut self, id: &str, preserve_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = self.output_document(id) else { return };
        let path = Path::new(id);
        self.output.active = Some(id.to_owned());
        self.editors.ensure_panel_group();
        self.with_group(PANEL_GROUP, |workbench| match workbench.editors.editors.first() {
            Some(editor) if editor.document().path == path => workbench.editors.activate(0),
            Some(_) => workbench.editors.replace(0, document),
            None => workbench.editors.open(document, false),
        });
        self.filter_output(id);
        self.reveal_output_end();
        self.open_panel_view(OUTPUT_VIEW_ID, cx);
        match preserve_focus {
            true => self.editors_changed(cx),
            false => self.focus_group(PANEL_GROUP, window, cx),
        }
        self.sync_visible_output_channel();
        self.start_output_poll(cx);
    }

    /// `openActiveOutput`, `workbench.action.openLogFile`: `editorService.openEditor({ resource: channel.uri, options:
    /// { pinned: true } })`, a read-only text editor in the editor groups sharing the Output view's model.
    pub(super) fn open_output_resource(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = self.output_document(id) else { return };
        let path = Path::new(id);
        self.leave_panel_group();
        self.leave_locked_group(OUTPUT_SCHEME, path);
        match self.editors.editors.iter().position(|editor| editor.document().is(OUTPUT_SCHEME, path)) {
            Some(index) => {
                self.editors.activate(index);
                self.editors.pin(index);
            }
            None => self.editors.open(document, false),
        }
        window.focus(&self.editor_focus, cx);
        self.editors_changed(cx);
        self.start_output_poll(cx);
    }

    /// `OutputChannel.uri`'s document; an open model of it is shared by the new editor, so the channel is read only
    /// when there is none (`loadModel`).
    fn output_document(&mut self, id: &str) -> Option<TextDocument> {
        let path = Path::new(id);
        let loaded = self.editors.model(OUTPUT_SCHEME, path).is_some();
        let channel = self.output.channel_mut(id)?;
        let text = if loaded { String::new() } else { channel.read_all() };
        let language = channel.language().to_owned();
        Some(TextDocument::from_text(OUTPUT_SCHEME, path, &text, "utf8".into(), Some(&language), &self.languages, &self.settings.lock().unwrap()))
    }

    /// `MainThreadOutputService.$reveal`: with `workbench.view.showQuietly` on for the Output view and the view
    /// hidden, the channel is not shown; a status bar entry offers it.
    pub(crate) fn reveal_output_channel(&mut self, id: &str, preserve_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel) = self.output.channel(id) else { return };
        if !self.output_view_visible() && self.setting("workbench.view.showQuietly")[OUTPUT_VIEW_ID] == true {
            let label = channel.label.clone();
            self.show_output_channel_quietly(id, &label);
            return;
        }
        self.show_output_channel(id, preserve_focus, window, cx);
    }

    /// `_showChannelQuietly`: the prominent `$(output)` entry, at the right end before the notifications bell.
    // shortcut: the entry stays on the right when the bell is on the left; upgrade when status entries take a location.
    fn show_output_channel_quietly(&mut self, id: &str, label: &str) {
        let entry = StatusEntry {
            entry_id: SHOW_QUIETLY_STATUS_ID.into(),
            extension_id: None,
            id: SHOW_QUIETLY_STATUS_ID.into(),
            name: crate::nls::localize_key(Some("vs/workbench/api/browser/mainThreadOutputService#status.showOutput"), "Show Output").into_owned(),
            text: "$(output)".into(),
            tooltip: Some(serde_json::Value::String(crate::nls::localize_args("vs/workbench/api/browser/mainThreadOutputService#status.showOutputTooltip", "Show {0} Output Channel", &[label]))),
            command: Some(json!(format!("workbench.action.output.show.{id}"))),
            color: None,
            background_color: None,
            kind: Some("prominent"),
            align_left: false,
            priority: f64::NEG_INFINITY,
            secondary: 0,
            show_progress: false,
        };
        set_or_update_entry(&mut self.status_entries, entry);
    }

    /// `viewsService.closeView(OUTPUT_VIEW_ID)`.
    pub(crate) fn close_output_view(&mut self, cx: &mut Context<Self>) {
        self.close_panel_view(OUTPUT_VIEW_ID, cx);
        self.sync_visible_output_channel();
    }

    /// Channels were registered or removed: a removed shown channel gives way to the active one
    /// (outputServices.ts `onDidRemoveChannel`).
    pub(crate) fn output_channels_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_output_channel_commands();
        let Some(editor) = self.output_editor() else { return };
        let shown = editor.document().path.to_string_lossy().into_owned();
        if self.output.channel(&shown).is_some() {
            return;
        }
        match self.output.active.clone() {
            Some(active) if self.output_view_visible() => self.show_output_channel(&active, true, window, cx),
            _ => self.close_output_view(cx),
        }
    }

    /// `IOutputChannel.update`: an append reads what the file gained; a clear or a replace restarts the text at
    /// `till`, or at what was read without it.
    pub(crate) fn update_output_channel(&mut self, id: &str, mode: u64, till: Option<u64>, cx: &mut Context<Self>) {
        let loaded = self.editors.model(OUTPUT_SCHEME, Path::new(id)).is_some();
        let Some(channel) = self.output.channel_mut(id) else { return };
        if mode != 1 {
            channel.reset(till);
        }
        if !loaded {
            return;
        }
        // OutputChannelUpdateMode: 1 Append, 2 Replace, 3 Clear.
        let content = match mode {
            1 => channel.read_appended(),
            2 => Content::Reset(channel.read_all()),
            _ => Content::Reset(String::new()),
        };
        self.apply_output_content(id, content, cx);
    }

    fn output_editor_shows(&self, id: &str) -> bool {
        self.output_editor().is_some_and(|editor| editor.document().path == Path::new(id))
    }

    fn apply_output_content(&mut self, id: &str, content: Content, cx: &mut Context<Self>) {
        let path = Path::new(id);
        match content {
            Content::Append(text) if text.is_empty() => return,
            Content::Append(text) => {
                let model = self.editors.model_mut(OUTPUT_SCHEME, path).expect("the output editor shows the channel");
                let end = document_end(&model.document().lines);
                let change = model.execute_edits(vec![(end, end, text, false)], None, EditReason::ApplyEdits);
                model.mark_saved();
                if let Some(change) = change {
                    self.model_content_changed(Some(change), crate::workbench::model_events::Cursor::model_change(), cx);
                }
            }
            Content::Reset(text) => {
                self.replace_model_text(OUTPUT_SCHEME, path, text, true, cx);
                self.output_links_reset(cx);
            }
        }
        if self.output_editor_shows(id) {
            self.filter_output(id);
            if !self.output_view.scroll_lock {
                self.reveal_output_end();
            }
        }
        cx.notify();
    }

    /// `FilterController.filter` on `filters.onDidChange`.
    pub(super) fn output_filters_changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(id) = self.output.active.clone().filter(|id| self.output_editor_shows(id)) else { return };
        self.filter_output(&id);
        if !self.output_view.scroll_lock {
            self.reveal_output_end();
        }
    }

    /// `FilterController.filter`: the lines the filters hide are the Output view editor's hidden areas.
    fn filter_output(&mut self, id: &str) {
        self.with_group(PANEL_GROUP, |workbench| {
            let filters = &workbench.output.filters;
            let filtered = !filters.include.is_empty() || !filters.exclude.is_empty() || filters.more_filters(Some(id));
            let editor = &mut workbench.editors.editors[0];
            let (hidden, matches) = match filtered {
                true => {
                    let lines = &editor.document().lines;
                    filters.compute(lines, &parse_log_entries(lines), id)
                }
                false => Default::default(),
            };
            editor.folding.set_hidden_areas(hidden);
            // findDecorations.ts `_FIND_MATCH_DECORATION`: `NeverGrowsWhenTypingAtEdges`.
            let decorations = matches.into_iter().map(|range| TextDecoration { stickiness: Stickiness::NeverGrowsWhenTypingAtEdges, ..TextDecoration::new(FILTER_MATCH_DECORATION, range.start, range.end) }).collect();
            editor.replace_decorations(FILTER_MATCH_DECORATION, decorations);
        });
    }

    /// The view's title actions in the panel title: the filter, the channel dropdown, Clear
    /// Output, Toggle Auto Scrolling, the log level gear and More Actions... (output.contribution.ts `MenuId.ViewTitle` items).
    pub(super) fn output_title_actions(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let channel = self.output.active_channel();
        let label = channel.map(|channel| channel.label.clone()).unwrap_or_default();
        let level_settable = channel.is_some_and(|channel| channel.log);
        let scroll_icon = if self.output_view.scroll_lock { "unlock" } else { "lock" };
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .when(self.view_filter_in_header(OUTPUT_VIEW_ID), |actions| actions.child(self.output_filter_box(window, cx)))
            .child(self.action_bar_item(OUTPUT_VIEW_ID, "channel", self.output_select_box(label, cx), cx))
            .child(self.action_bar_item(OUTPUT_VIEW_ID, "clear", self.search_action("clear-all", "workbench.output.action.clearOutput", true, cx), cx))
            .child(self.action_bar_item(OUTPUT_VIEW_ID, "scroll", self.search_action(scroll_icon, "workbench.output.action.toggleAutoScroll", true, cx), cx))
            .when(level_settable, |actions| actions.child(self.action_bar_item(OUTPUT_VIEW_ID, "level", self.output_dropdown_action("gear", self.output_view.level_menu_bounds.clone(), Workbench::show_output_log_level_menu, cx), cx)))
            .child(self.action_bar_item(OUTPUT_VIEW_ID, "more", self.output_more_actions(cx), cx))
    }

    /// The filter dropdown shows as checked while level or category filters hide lines.
    fn output_filter_box(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        self.view_filter_box(
            ViewFilter {
                container: OUTPUT_VIEW_ID,
                input: InputId::OutputFilter,
                focused: self.output_view.filter_focus.is_focused(window),
                placeholder: &crate::nls::localize_key(Some("vs/workbench/contrib/output/browser/outputView#outputView.filter.placeholder"), "Filter (e.g. text, !excludeText, text1,text2)"),
                more_filters_checked: self.output.filters.more_filters(self.output.active.as_deref()),
                badge: None,
                menu_bounds: self.output_view.filter_menu_bounds.clone(),
                show_menu: Some(Workbench::show_output_filter_menu),
            },
            cx,
        )
    }

    /// selectBox.css `.monaco-select-box` in an action bar on macOS: 11px text, 24px high, 100px wide at least.
    fn output_select_box(&self, label: String, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let bounds = self.output_view.channel_menu_bounds.clone();
        let foreground = self.foreground_or("dropdown.foreground");
        div()
            .id("output-channel-select")
            .relative()
            .min_w(px(100.))
            .h(px(24.))
            .flex()
            .items_center()
            .pl(px(8.))
            .pr(px(23.))
            .border_1()
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(px(11.))
            .whitespace_nowrap()
            .bg(self.color("dropdown.background"))
            .border_color(self.color("dropdown.border"))
            .text_color(foreground)
            .child(label)
            .child(self.icon("chevron-down", 16., 16., foreground).absolute().right(px(4.)))
            .child(bounds_tracker(bounds.clone()))
            .on_mouse_down(MouseButton::Left, cx.listener({
                let bounds = bounds.clone();
                move |workbench, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    workbench.show_output_channel_menu(bounds.get(), window, cx);
                }
            }))
            // Enter and Space on the focused item: gpui's keyboard click.
            .on_click(cx.listener(move |workbench, event: &gpui::ClickEvent, window, cx| {
                if event.is_keyboard() {
                    workbench.show_output_channel_menu(bounds.get(), window, cx);
                }
            }))
    }

    /// A title action that opens a submenu below itself.
    fn output_dropdown_action(&self, icon: &'static str, bounds: Rc<Cell<Bounds<Pixels>>>, show: fn(&mut Workbench, Bounds<Pixels>, &mut Window, &mut Context<Workbench>), cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let hover = self.color("toolbar.hoverBackground");
        self.icon(icon, 22., 16., self.foreground_or("icon.foreground"))
            .id(icon)
            .relative()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|action| action.bg(hover))
            .child(bounds_tracker(bounds.clone()))
            .on_mouse_down(MouseButton::Left, cx.listener({
                let bounds = bounds.clone();
                move |workbench, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    show(workbench, bounds.get(), window, cx);
                }
            }))
            .on_click(cx.listener(move |workbench, event: &gpui::ClickEvent, window, cx| {
                if event.is_keyboard() {
                    show(workbench, bounds.get(), window, cx);
                }
            }))
    }

    fn output_more_actions(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let hover = super::hover::HoverContent::Text(crate::nls::localize_key(Some("vs/workbench/browser/parts/compositePart#viewsAndMoreActions"), "Views and More Actions...").into_owned());
        self.output_dropdown_action("toolbar-more", self.output_view.more_menu_bounds.clone(), Workbench::show_output_more_menu, cx).child(self.hover_target("output-more-actions-hover", hover, super::hover::HoverOptions::action_item()))
    }

    /// `OutputViewPane.onDidChangeContent`: the view follows the end of the text.
    fn reveal_output_end(&mut self) {
        if self.output_editor().is_none() {
            return;
        }
        self.with_group(PANEL_GROUP, |workbench| {
            let viewport = workbench.editors.viewport;
            let editor = &mut workbench.editors.editors[0];
            let end = document_end(&editor.document().lines);
            editor.reveal_range(end, end, crate::editor::VerticalReveal::Simple, viewport);
        });
    }

    fn start_output_poll(&mut self, cx: &mut Context<Self>) {
        if self.output_view.polling {
            return;
        }
        self.output_view.polling = true;
        cx.spawn(async move |workbench, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let visible = workbench.update(cx, |workbench, cx| workbench.poll_output(cx));
                if !matches!(visible, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// One `FileContentProvider.doWatch` of the channels with a model: the one the visible view shows and those of
    /// editors in the editor groups; false once there is none, which ends the poll.
    fn poll_output(&mut self, cx: &mut Context<Self>) -> bool {
        self.sync_visible_output_channel();
        let mut ids = Vec::new();
        for group in self.editors.group_ids_mru() {
            let (editors, _) = self.editors.group_tabs(group);
            ids.extend(editors.iter().filter(|editor| editor.document().scheme == OUTPUT_SCHEME).map(|editor| editor.document().path.to_string_lossy().into_owned()));
        }
        if let Some(active) = self.output.active.clone().filter(|id| self.output_view_visible() && self.output_editor_shows(id)) {
            ids.push(active);
        }
        if ids.is_empty() && !self.output_view_visible() {
            self.output_view.polling = false;
            return false;
        }
        ids.sort();
        ids.dedup();
        for id in ids {
            let Some(channel) = self.output.channel_mut(&id) else { continue };
            let content = channel.read_appended();
            self.apply_output_content(&id, content, cx);
        }
        true
    }

    /// mainThreadOutputService.ts `setVisibleChannel`: the host flushes a visible channel on every write.
    fn sync_visible_output_channel(&mut self) {
        let visible = self.output.active.clone().filter(|_| self.output_view_visible());
        if visible == self.output_view.visible_channel_sent {
            return;
        }
        self.host.send("ExtHostOutputService", "$setVisibleChannel", vec![visible.clone().map_or(Value::Null, |id| json!(id))]);
        self.output_view.visible_channel_sent = visible;
    }
}

/// Records where its parent painted.
pub(super) fn bounds_tracker(bounds: Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    canvas(move |painted, _, _| bounds.set(painted), |_, _, _, _| {}).absolute().size_full()
}
