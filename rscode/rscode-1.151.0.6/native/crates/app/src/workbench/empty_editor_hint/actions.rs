//! emptyEditorHintActions.ts, `workbench.editor.experimental.emptyEditorHintActions`: a new untitled file's hint as a
//! list of actions in the top quarter of the editor, styled like the empty group's watermark rows. Chat's rows (Generate
//! Code, New Chat Editor) are left out with chat (port/notes.md), and no telemetry is logged.

use std::collections::HashSet;
use std::time::Duration;

use gpui::{AnyElement, ClickEvent, Context, Div, MouseButton, Task, Window, div, prelude::*, px};
use serde_json::{Value, json};

use super::{CHANGE_LANGUAGE, SETTING};
use crate::editor::OpenEditor;
use crate::workbench::Workbench;
use crate::workbench::hover::{HoverContent, HoverOptions};
use crate::workbench::custom_editors::TEXT_EDITOR_ID;
use crate::main_thread_quick_open::Owner;

pub(in crate::workbench) const ACTIONS_SETTING: &str = "workbench.editor.experimental.emptyEditorHintActions";
const HIDE_COMMAND: &str = "editor.action.hideEmptyEditorHint";
const LAST_UNTITLED_EDITOR: &str = "emptyEditorHint.lastUntitledEditor";
const MARKDOWN_EDITOR: &str = "vscode.markdown.editor";
const VERBOSITY_SETTING: &str = "accessibility.verbosity.emptyEditorHint";

const PREFERRED_WIDTH: f32 = 336.;
/// Narrower than this, the classic hint is shown instead.
const MIN_WIDTH: f32 = 220.;
const MARGIN: f32 = 8.;
/// emptyTextEditorHint.css `padding: var(--vscode-spacing-size80)`.
const PADDING: f32 = 8.;
/// editorgroupview.css `.watermark-entry` `height: var(--vscode-spacing-size280)`.
const ROW_HEIGHT: f32 = 28.;
/// actionbar.css's vertical separator: 1px padding and border, the hint's 8px margins.
const SEPARATOR_HEIGHT: f32 = 18.;
/// The footer's 12px margin and its line of 11px text.
const FOOTER_HEIGHT: f32 = 12. + 14.;

/// `EmptyTextEditorHintContribution` state across editors.
#[derive(Default)]
pub(in crate::workbench) struct EmptyEditorHint {
    /// `closedForModels`: the models whose hint was closed, by model id (untitled URIs are reused, models are not).
    pub(super) closed_for_models: HashSet<u32>,
    /// The model whose list of actions the last frame drew (`EmptyEditorHintActionsVisible`).
    shown_for_model: std::cell::Cell<Option<u32>>,
    focus_announcement: Option<Task<()>>,
}

impl EmptyEditorHint {
    /// The frame draws this model's editor without the list until it shows it again.
    pub(super) fn hide_actions_of(&self, model_id: u32) {
        if self.shown_for_model.get() == Some(model_id) {
            self.shown_for_model.set(None);
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub(super) enum Run {
    SelectLanguage,
    ReopenWith(String),
    ShowEditorPicker,
}

/// `IEmptyEditorHintActionEntry`.
#[derive(Clone, Debug)]
pub(super) struct Entry {
    pub(super) label: String,
    icon: &'static str,
    keybinding_command: Option<&'static str>,
    pub(super) run: Run,
    /// A split row whose dropdown shows the Reopen Editor With picker.
    pub(super) editor_picker: bool,
}

impl Workbench {
    pub(in crate::workbench) fn register_empty_editor_hint_commands(&mut self) {
        // emptyTextEditorHint.ts (1.150.0, #349453): Escape hides either variant of the hint for this model.
        self.commands.register(HIDE_COMMAND, |workbench, _, window, cx| {
            if workbench.empty_editor_hint_visible() {
                workbench.close_empty_editor_hint(window, cx);
            }
            crate::commands::Outcome::done()
        });
    }

    /// `EmptyEditorHintVisible`: the active editor shows the list of actions or the classic hint.
    pub(in crate::workbench) fn empty_editor_hint_visible(&self) -> bool {
        self.editors.active().is_some_and(|editor| self.shows_empty_editor_hint(editor))
    }

    pub(in crate::workbench) fn empty_editor_hint_actions_visible(&self) -> bool {
        let shown = self.empty_editor_hint.shown_for_model.get();
        shown.is_some() && shown == self.editors.active().map(|editor| editor.model_id)
    }

    /// `shouldRenderActions` and `layout`: the list's width and top in an editor `editor_width` wide, `None` when the
    /// setting is off, the model is not untitled or the list does not fit, which shows the classic hint.
    pub(super) fn empty_editor_hint_actions_layout(&self, editor: &OpenEditor, editor_width: f32) -> Option<(f32, f32)> {
        if editor.document().scheme != "untitled" || self.setting(ACTIONS_SETTING) != true {
            return None;
        }
        let groups = self.empty_editor_hint_entry_groups(editor);
        let rows = groups.iter().map(Vec::len).sum::<usize>() as f32;
        let content_height = 2. * PADDING + rows * ROW_HEIGHT + (groups.len() - 1) as f32 * SEPARATOR_HEIGHT + FOOTER_HEIGHT;
        actions_layout(editor_width - self.editors.viewport.vertical_scrollbar_width, self.editors.viewport.height, self.editors.viewport.line_height, content_height)
    }

    /// `_getEntryGroups`: Select a Language, then the editor last picked from the hint or the Markdown Editor, else
    /// Open With Another Editor.
    pub(super) fn empty_editor_hint_entry_groups(&self, editor: &OpenEditor) -> Vec<Vec<Entry>> {
        let document = editor.document();
        let other_editors: Vec<(String, String)> = match self.resource_editors(&document.scheme, &document.path, false) {
            editors if editors.iter().any(|(.., rank, _)| *rank == crate::workbench::custom_editors::RANK_EXCLUSIVE) => Vec::new(),
            editors => editors.into_iter().filter(|(id, ..)| id != TEXT_EDITOR_ID).map(|(id, label, ..)| (id, label)).collect(),
        };
        let last_editor = self.profile_storage.lock().unwrap().get(LAST_UNTITLED_EDITOR).map(str::to_owned);
        let primary = other_editors.iter().find(|(id, _)| Some(id) == last_editor.as_ref()).or_else(|| other_editors.iter().find(|(id, _)| id == MARKDOWN_EDITOR));
        let select_language = Entry { label: crate::nls::localize_key(Some("vs/workbench/contrib/codeEditor/browser/emptyTextEditorHint/emptyEditorHintActions#emptyEditorHintActions.selectLanguage"), "Select a Language").into_owned(), icon: "json", keybinding_command: Some(CHANGE_LANGUAGE), run: Run::SelectLanguage, editor_picker: false };
        let open = match primary {
            Some((id, label)) => {
                let icon = if id == MARKDOWN_EDITOR { "markdown" } else { "files" };
                Entry { label: crate::nls::localize_args("vs/workbench/contrib/codeEditor/browser/emptyTextEditorHint/emptyEditorHintActions#emptyEditorHintActions.openInEditor", "Open in {0}", &[&label]), icon, keybinding_command: None, run: Run::ReopenWith(id.clone()), editor_picker: true }
            }
            None => Entry { label: crate::nls::localize_key(Some("vs/workbench/contrib/codeEditor/browser/emptyTextEditorHint/emptyEditorHintActions#emptyEditorHintActions.openWith"), "Open With Another Editor...").into_owned(), icon: "files", keybinding_command: None, run: Run::ShowEditorPicker, editor_picker: false },
        };
        vec![vec![select_language], vec![open]]
    }

    /// The action `toAction` builds: this editor becomes the active one (it is), then the entry runs.
    pub(super) fn run_empty_editor_hint_entry(&mut self, run: Run, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.editor_focus, cx);
        match run {
            Run::SelectLanguage => drop(self.execute_command(CHANGE_LANGUAGE, Vec::new(), window, cx)),
            Run::ReopenWith(editor_id) => {
                let Some((resource, _)) = self.active_editor_type() else { return };
                drop(self.reopen_active_editor_with(Some(editor_id), window, cx));
                self.remember_untitled_editor(&resource);
            }
            Run::ShowEditorPicker => self.show_empty_editor_hint_picker(window, cx),
        }
    }

    /// `_showEditorPicker`: Reopen Editor With, remembering the picked editor.
    fn show_empty_editor_hint_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((resource, current)) = self.active_editor_type() else { return };
        self.show_open_with_picker(resource, current, false, true, window, cx);
        let picker = self.quick_inputs.find_id(|owner| matches!(owner, Owner::OpenWith(_)));
        if let Some(Owner::OpenWith(picker)) = picker.and_then(|id| self.quick_inputs.owner_mut(id)) {
            picker.remember_untitled_editor = true;
        }
    }

    /// `_reopenAndRemember` after the reopen: an editor other than the text editor now showing the resource is offered
    /// first next time.
    pub(in crate::workbench) fn remember_untitled_editor(&mut self, resource: &Value) {
        let Some((active_resource, editor_id)) = self.active_editor_type() else { return };
        if editor_id != TEXT_EDITOR_ID && active_resource == *resource {
            self.profile_storage.lock().unwrap().set(LAST_UNTITLED_EDITOR, editor_id);
        }
    }

    /// `close`: hides the hint for this model only.
    fn close_empty_editor_hint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.editor_focus, cx);
        if let Some(editor) = self.editors.active() {
            self.empty_editor_hint.closed_for_models.insert(editor.model_id);
        }
        cx.notify();
    }

    /// `onDidFocusEditorText` debounced by 500ms: announces the list with `accessibility.verbosity.emptyEditorHint`.
    pub(in crate::workbench) fn empty_editor_hint_text_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.empty_editor_hint.focus_announcement = Some(cx.spawn_in(window, async move |workbench, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let _ = workbench.update_in(cx, |workbench, window, _| {
                let Some(editor) = workbench.editors.active() else { return };
                if workbench.empty_editor_hint_actions_visible() && workbench.editor_focus.is_focused(window) && workbench.setting(VERBOSITY_SETTING) == true {
                    let label = workbench.empty_editor_hint_aria_label(editor, window);
                    workbench.aria_status(&label);
                }
            });
        }));
    }

    /// `_ariaLabel`.
    pub(super) fn empty_editor_hint_aria_label(&self, editor: &OpenEditor, window: &Window) -> String {
        let context = self.key_context(window);
        let mut labels = Vec::new();
        for entry in self.empty_editor_hint_entry_groups(editor).into_iter().flatten() {
            let keybinding = entry.keybinding_command.and_then(|command| self.keybindings.resolver.lookup_primary_keybinding(command, &context));
            labels.push(match keybinding {
                Some(item) => crate::nls::localize_args("vs/workbench/contrib/codeEditor/browser/emptyTextEditorHint/emptyEditorHintActions#emptyEditorHintActions.entryAriaLabel", "{0} ({1})", &[&entry.label, &crate::keybindings::aria_label(&item.keybinding)]),
                None => entry.label,
            });
        }
        crate::nls::localize_args("vs/workbench/contrib/codeEditor/browser/emptyTextEditorHint/emptyEditorHintActions#emptyEditorHintActions.hintAriaLabel", "Empty editor actions: {0}. Start typing to dismiss. Toggle {1} in settings to disable this hint.", &[&labels.join(", "), VERBOSITY_SETTING])
    }

    /// `EmptyEditorHintActionsWidget`: centered over the editor (without its vertical scrollbar) at `top`.
    pub(super) fn empty_editor_hint_actions(&self, editor: &OpenEditor, editor_width: f32, width: f32, top: f32, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        self.empty_editor_hint.shown_for_model.set(Some(editor.model_id));
        let center = ((editor_width - self.editors.viewport.vertical_scrollbar_width) / 2.).round();
        let description = self.color("descriptionForeground");
        let mut rows = div().flex().flex_col();
        for (index, group) in self.empty_editor_hint_entry_groups(editor).into_iter().enumerate() {
            if index > 0 {
                rows = rows.child(div().mx(px(8.)).my(px(8.)).pt(px(1.)).border_b_1().border_color(self.color("menu.separatorBackground")).opacity(0.6));
            }
            for entry in group {
                rows = rows.child(self.empty_editor_hint_row(entry, window, cx));
            }
        }
        // `_createFooterLink` (1.150.0, #351642): "dismiss" in "Start typing to dismiss" replaces the close button.
        let link = |id: &'static str, label: String, hover_text: String| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .relative()
                .text_color(self.color("textLink.foreground"))
                .cursor_pointer()
                .hover(|link| link.underline())
                .child(label)
                .child(self.hover_target(format!("{id}-hover"), HoverContent::Text(hover_text), HoverOptions::element()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        let dismiss = link("empty-editor-hint-actions-dismiss", crate::nls::localize_key(Some("vs/workbench/contrib/codeEditor/browser/emptyTextEditorHint/emptyEditorHintActions#emptyEditorHintActions.dismiss"), "dismiss").into_owned(), crate::nls::localize_key(Some("vs/workbench/contrib/codeEditor/browser/emptyTextEditorHint/emptyEditorHintActions#emptyEditorHintActions.dismissHover"), "Hide for this editor").into_owned()).on_click(cx.listener(|workbench, _: &ClickEvent, window, cx| workbench.close_empty_editor_hint(window, cx)));
        let dont_show = link("empty-editor-hint-actions-dont-show", crate::nls::localize_key(Some("vs/workbench/contrib/codeEditor/browser/emptyTextEditorHint/emptyEditorHintActions#emptyEditorHintActions.dontShowAgain"), "Don't Show Again").into_owned(), crate::nls::localize_key(Some("vs/workbench/contrib/codeEditor/browser/emptyTextEditorHint/emptyEditorHintActions#emptyEditorHintActions.dontShowAgainHover"), "Disable the empty editor hint").into_owned()).on_click(cx.listener(|workbench, _: &ClickEvent, window, cx| {
            window.focus(&workbench.editor_focus, cx);
            workbench.update_setting(SETTING, json!("hidden"));
            cx.notify();
        }));
        let start = crate::nls::localize_key(Some("vs/workbench/contrib/codeEditor/browser/emptyTextEditorHint/emptyEditorHintActions#emptyEditorHintActions.startTypingToDismiss"), "Start typing to {0}");
        let (before, after) = start.split_once("{0}").unwrap_or(("Start typing to ", ""));
        let footer = div()
            .id("empty-editor-hint-actions-footer")
            .flex()
            .gap(px(4.))
            .mt(px(12.))
            .px(px(8.))
            .text_size(px(11.))
            .text_color(description)
            .opacity(0.6)
            .hover(|footer| footer.opacity(1.))
            .child(div().flex().child(before.replace(' ', "\u{a0}")).child(dismiss).child(after.replace(' ', "\u{a0}")))
            .child("\u{b7}")
            .child(dont_show);
        div()
            .absolute()
            .top(px(top))
            .left(px(center - width / 2.))
            .w(px(width))
            .p(px(PADDING))
            .font_family(".SystemUIFont")
            .text_size(px(13.))
            .text_color(self.color("editor.foreground"))
            .child(rows)
            .child(footer)
            .into_any_element()
    }

    /// `WatermarkActionViewItem`, and `EmptyEditorHintSplitActionViewItem` with its dropdown for a split row.
    fn empty_editor_hint_row(&self, entry: Entry, window: &Window, cx: &mut Context<Self>) -> Div {
        let description = self.color("descriptionForeground");
        let hover = self.color("toolbar.hoverBackground");
        let mut row = div()
            .id(gpui::SharedString::from(entry.label.clone()))
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(8.))
            .h(px(ROW_HEIGHT))
            .px(px(8.))
            .rounded(px(4.))
            .opacity(0.6)
            .cursor_pointer()
            .hover(|row| row.opacity(1.).bg(hover))
            .child(self.icon(entry.icon, 16., 16., description))
            .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(entry.label.clone()));
        let context = self.key_context(window);
        if let Some(keybinding) = entry.keybinding_command.and_then(|command| self.keybindings.resolver.lookup_primary_keybinding(command, &context)) {
            let mut caps = div().flex().items_center().mx(px(-2.)).text_color(description);
            for chord in &keybinding.keybinding {
                caps = caps.children(chord.key_caps().iter().map(|cap| self.key_cap(cap, false)));
            }
            row = row.child(caps);
        }
        let run = entry.run.clone();
        let row = row
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| workbench.run_empty_editor_hint_entry(run.clone(), window, cx)));
        if !entry.editor_picker {
            return div().flex().child(row);
        }
        let dropdown = div()
            .id("empty-editor-hint-actions-dropdown")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(28.))
            .rounded(px(4.))
            .opacity(0.6)
            .cursor_pointer()
            .hover(|dropdown| dropdown.opacity(1.).bg(hover))
            .child(self.icon("chevron-down", 16., 16., description))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|workbench, _: &ClickEvent, window, cx| workbench.run_empty_editor_hint_entry(Run::ShowEditorPicker, window, cx)));
        div().flex().items_center().gap(px(4.)).child(row).child(dropdown)
    }
}

/// `layout`: the width shrinks to the editor's, and the top moves up from the top quarter in a short editor but keeps
/// three lines above the list; `None` when it does not fit (`fits`).
fn actions_layout(available_width: f32, height: f32, line_height: f32, content_height: f32) -> Option<(f32, f32)> {
    let available_width = available_width - 2. * MARGIN;
    let width = MIN_WIDTH.max(PREFERRED_WIDTH.min(available_width));
    let min_top = 3. * line_height;
    let top = min_top.max((height / 4.).round().min(height - content_height));
    (available_width >= MIN_WIDTH && top + content_height <= height).then_some((width, top))
}

#[cfg(test)]
mod tests;
