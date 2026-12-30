//! repl.ts's completion provider on the Debug Console input, with its suggest widget: the focused session's DAP
//! `completions` (when it `supportsCompletionsRequest`) and the input history (`debug.console.historySuggestions`),
//! filtered and ranked by the typed word as CompletionModel does.

use std::ops::Range;

use gpui::{Context, MouseButton, ScrollEvent, Window, div, prelude::*, px};
use serde_json::{Value, json};

use super::super::Workbench;
use super::super::keybindings_editor_view::highlighted;
use crate::commands::Outcome;
use crate::debug::repl_completions::{completion_range, history_completion};
use crate::filters::{FuzzyScoreOptions, Matches, create_matches, fuzzy_score};
use crate::suggest::memory::kind_from_string;
use crate::symbol_icons::completion_kind_icon;

/// suggestWidget.ts: 12 rows show, 430px wide, the large corner radius.
const MAX_VISIBLE: usize = 12;
const WIDTH: f32 = 430.;
const RADIUS: f32 = 8.;
/// `CompletionItemKind.Text`, the kind of a history suggestion.
const KIND_TEXT: u64 = 18;

pub(in crate::workbench) struct ReplSuggest {
    /// The matching items, best first.
    items: Vec<ReplItem>,
    selected: usize,
    top: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct ReplItem {
    label: String,
    /// `CompletionItem.detail` as the label's description.
    description: Option<String>,
    kind: u64,
    insert_text: String,
    /// The chars of the input the item replaces.
    range: Range<usize>,
    /// `selectionStart` and `selectionLength` in `insert_text`, chars: selected after the insert (the snippet's
    /// placeholder upstream).
    selection: Option<(usize, usize)>,
    filter_text: Option<String>,
    sort_text: Option<String>,
    matches: Matches,
    score: i32,
}

#[derive(Clone, Copy)]
enum SuggestCommand {
    Trigger,
    Accept,
    Hide,
    Select(isize, bool),
}

impl Workbench {
    /// The suggest commands run on the Debug Console input while it has the focus and the widget shows, else on the
    /// handlers registered before them.
    pub(in crate::workbench) fn register_repl_suggest_commands(&mut self) {
        let page = MAX_VISIBLE as isize - 1;
        let commands = [
            ("editor.action.triggerSuggest", SuggestCommand::Trigger),
            ("acceptSelectedSuggestion", SuggestCommand::Accept),
            ("hideSuggestWidget", SuggestCommand::Hide),
            ("selectNextSuggestion", SuggestCommand::Select(1, true)),
            ("selectPrevSuggestion", SuggestCommand::Select(-1, true)),
            ("selectNextPageSuggestion", SuggestCommand::Select(page, false)),
            ("selectPrevPageSuggestion", SuggestCommand::Select(-page, false)),
        ];
        for (id, command) in commands {
            let previous = self.commands.get(id);
            self.commands.register(id, move |workbench, args, window, cx| {
                let input_focused = workbench.debug_console.input_focus.is_focused(window);
                let applies = input_focused && (matches!(command, SuggestCommand::Trigger) || workbench.debug_console.suggest.is_some());
                if !applies {
                    return previous.as_ref().map_or_else(Outcome::done, |handler| handler(workbench, args, window, cx));
                }
                match command {
                    SuggestCommand::Trigger => workbench.request_repl_completions(cx),
                    SuggestCommand::Accept => workbench.accept_repl_suggestion(None, window, cx),
                    SuggestCommand::Hide => workbench.hide_repl_suggest(),
                    SuggestCommand::Select(delta, wrap) => workbench.debug_console.suggest.as_mut().expect("checked above").select(delta, wrap),
                }
                cx.notify();
                Outcome::done()
            });
        }
    }

    /// The keys the suggest keybindings read while the input has the focus.
    pub(in crate::workbench) fn repl_suggest_context(&self, context: &mut crate::contextkey::KeyContext) {
        context.insert("editorHasCompletionItemProvider".into(), json!(self.repl_completions_session().is_some()));
        let Some(suggest) = &self.debug_console.suggest else { return };
        context.insert("suggestWidgetVisible".into(), json!(true));
        context.insert("suggestWidgetHasFocusedSuggestion".into(), json!(true));
        context.insert("suggestWidgetMultipleSuggestions".into(), json!(suggest.items.len() > 1));
        context.insert("suggestionMakesTextEdit".into(), json!(true));
        context.insert("acceptSuggestionOnEnter".into(), json!(self.setting("debug.console.acceptSuggestionOnEnter") == "on"));
        // repl.ts `setHistoryNavigationEnablement(false)`: Up and Down move in the widget.
        context.insert("historyNavigationForwardsEnabled".into(), json!(false));
        context.insert("historyNavigationBackwardsEnabled".into(), json!(false));
    }

    /// After an edit of the input: quick suggestions after a word char or a trigger character that was typed, or
    /// that an open widget follows; any other caret hides the widget.
    pub(in crate::workbench) fn update_repl_suggest(&mut self, typed: Option<char>, cx: &mut Context<Self>) {
        let input = &self.debug_console.input;
        let caret = input.selection.1;
        let before = input.value.chars().nth(caret.wrapping_sub(1));
        let triggers = self.repl_trigger_characters();
        let continues = before.is_some_and(|char| is_word_char(char) || triggers.contains(&char));
        let open = self.debug_console.suggest.is_some() || self.debug_console.suggest_request.is_some();
        match continues && (open || typed == before) {
            true => self.request_repl_completions(cx),
            false => self.hide_repl_suggest(),
        }
    }

    pub(in crate::workbench) fn hide_repl_suggest(&mut self) {
        self.debug_console.suggest = None;
        self.debug_console.suggest_request = None;
    }

    /// The focused session when it answers `completions` (repl.ts `onDidFocusSession`).
    fn repl_completions_session(&self) -> Option<&crate::debug::session::Session> {
        self.debug.focused_session().filter(|session| session.capabilities["supportsCompletionsRequest"] == true)
    }

    /// `completionTriggerCharacters`, `.` by default.
    fn repl_trigger_characters(&self) -> Vec<char> {
        let Some(session) = self.repl_completions_session() else { return Vec::new() };
        match session.capabilities["completionTriggerCharacters"].as_array() {
            Some(characters) => characters.iter().filter_map(|character| character.as_str()?.chars().next()).collect(),
            None => vec!['.'],
        }
    }

    /// `provideCompletionItems`: the adapter's targets for the input at the caret, then the history entries.
    fn request_repl_completions(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.repl_completions_session().map(|session| session.id.clone()) else { return self.hide_repl_suggest() };
        let (text, caret) = (self.debug_console.input.value.clone(), self.debug_console.input.selection.1);
        let column = crate::editor::utf16_column(&text, caret) + 1;
        let mut arguments = json!({ "text": text, "column": column, "line": 1 });
        if let Some(frame) = self.debug.focus.frame {
            arguments["frameId"] = json!(frame);
        }
        let reply = self.dap_request(&session_id, "completions", arguments);
        let history = match self.setting("debug.console.historySuggestions") != json!(false) {
            true => self.debug_console.history.elements().to_vec(),
            false => Vec::new(),
        };
        self.debug_console.suggest_request = Some(cx.spawn(async move |workbench, cx| {
            let targets = match reply.await {
                Ok(Ok(body)) => body["targets"].as_array().cloned().unwrap_or_default(),
                _ => Vec::new(),
            };
            let _ = workbench.update(cx, |workbench, cx| {
                let input = &workbench.debug_console.input;
                // The input changed meanwhile: its own request answers it.
                if input.value != text || input.selection.1 != caret {
                    return;
                }
                workbench.debug_console.suggest_request = None;
                let items = rank(repl_items(&text, caret, &targets, &history), &text, caret);
                workbench.debug_console.suggest = (!items.is_empty()).then_some(ReplSuggest { items, selected: 0, top: 0 });
                cx.notify();
            });
        }));
    }

    /// The item replaces its range; its selection is selected.
    fn accept_repl_suggestion(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(suggest) = self.debug_console.suggest.take() else { return };
        let item = suggest.items[index.unwrap_or(suggest.selected)].clone();
        self.hide_repl_suggest();
        let input = &mut self.debug_console.input;
        input.insert(Some(item.range.clone()), &item.insert_text);
        if let Some((start, length)) = item.selection {
            input.select(item.range.start + start, item.range.start + start + length);
        }
        window.focus(&self.debug_console.input_focus, cx);
        cx.notify();
    }

    /// The widget above the input, at the caret, while the input has the focus.
    pub(in crate::workbench) fn repl_suggest_widget(&self, text_left: f32, input_height: f32, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let console = &self.debug_console;
        let suggest = console.suggest.as_ref().filter(|_| console.input_focus.is_focused(window))?;
        let left = text_left + console.input_view.x_of_char(&console.input.value, console.input.selection.1);
        let row_height = (12_f32 * 1.4).round();
        let rows = suggest.items.iter().enumerate().skip(suggest.top).take(MAX_VISIBLE).map(|(index, item)| {
            let selected = index == suggest.selected;
            let (foreground, highlight) = match selected {
                true => (self.color("editorSuggestWidget.selectedForeground"), self.color("editorSuggestWidget.focusHighlightForeground")),
                false => (self.color("editorSuggestWidget.foreground"), self.color("editorSuggestWidget.highlightForeground")),
            };
            let (codicon, icon_color) = completion_kind_icon(item.kind);
            let icon_color = match (selected, icon_color) {
                (true, _) => self.theme.color("editorSuggestWidget.selectedIconForeground").unwrap_or(foreground),
                (false, Some(key)) => self.foreground_or(key),
                (false, None) => foreground,
            };
            div()
                .id(("repl-suggest", index))
                .h(px(row_height))
                .pl(px(2.))
                .pr(px(10.))
                .flex()
                .items_center()
                .whitespace_nowrap()
                .overflow_hidden()
                .cursor_pointer()
                .text_color(foreground)
                .when(selected, |row| row.bg(self.color("editorSuggestWidget.selectedBackground")))
                .child(div().flex_none().mr(px(4.)).child(self.icon(codicon, 16., 16., icon_color)))
                .child(highlighted(&item.label.replace(['\r', '\n'], ""), &item.matches, highlight).flex_none())
                .children(item.description.as_ref().map(|description| div().ml_auto().pl(px(8.)).opacity(0.7).overflow_hidden().text_ellipsis().child(description.clone())))
                .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, _, window, cx| {
                    cx.stop_propagation();
                    workbench.accept_repl_suggestion(Some(index), window, cx);
                }))
        });
        Some(
            div()
                .id("repl-suggest-widget")
                .debug_selector(|| "repl-suggest-widget".into())
                .absolute()
                .bottom(px(input_height))
                .left(px(left))
                .w(px(WIDTH))
                .rounded(px(RADIUS))
                .overflow_hidden()
                .when_some(self.theme.color("editorSuggestWidget.border"), |widget, border| widget.border_1().border_color(border))
                .bg(self.color("editorSuggestWidget.background"))
                .shadow(vec![gpui::BoxShadow { color: self.color("widget.shadow").into(), offset: gpui::point(px(0.), px(2.)), blur_radius: px(8.), spread_radius: px(0.), inset: false }])
                .on_scroll(cx.listener(move |workbench, event: &ScrollEvent, window, cx| {
                    let Some(suggest) = &mut workbench.debug_console.suggest else { return };
                    let delta = f32::from(event.delta.pixel_delta(window.line_height()).y);
                    let rows = (-delta / row_height).round() as isize;
                    suggest.top = suggest.top.saturating_add_signed(rows).min(suggest.items.len().saturating_sub(MAX_VISIBLE));
                    cx.notify();
                }))
                .children(rows)
                // repl.ts `options.suggest = { showStatusBar: true }`.
                .child(self.suggest_status_bar(12., row_height, window, cx)),
        )
    }
}

impl ReplSuggest {
    /// `selectNext`/`selectPrevious` wrap around the ends; the page moves stop at them.
    fn select(&mut self, delta: isize, wrap: bool) {
        let count = self.items.len() as isize;
        let target = self.selected as isize + delta;
        self.selected = if wrap { target.rem_euclid(count) } else { target.clamp(0, count - 1) } as usize;
        if self.selected < self.top {
            self.top = self.selected;
        } else if self.selected >= self.top + MAX_VISIBLE {
            self.top = self.selected + 1 - MAX_VISIBLE;
        }
    }
}

/// wordCharacters of the default word definition: what continues a quick suggestion.
fn is_word_char(char: char) -> bool {
    char.is_alphanumeric() || char == '_' || char == '$'
}

/// repl.ts `provideCompletionItems`'s suggestions, unfiltered.
fn repl_items(text: &str, caret: usize, targets: &[Value], history: &[String]) -> Vec<ReplItem> {
    let mut items = Vec::new();
    for target in targets {
        let Some(label) = target["label"].as_str().filter(|label| !label.is_empty()) else { continue };
        let (start, length) = (target["start"].as_u64(), target["length"].as_u64());
        let Some(range) = completion_range(text, caret, start, length) else { continue };
        let insert_text = target["text"].as_str().unwrap_or(label).to_owned();
        // A `selectionStart` makes the item a snippet whose placeholder is the selection (#90974).
        let selection = target["selectionStart"].as_u64().map(|start| (start as usize, target["selectionLength"].as_u64().unwrap_or(0) as usize));
        // `filterText` is the replaced text then the label when both `start` and `length` are truthy.
        let filter_text = match (start, length) {
            (Some(start), Some(length)) if start > 0 && length > 0 => {
                let units: Vec<u16> = text.encode_utf16().collect();
                let end = (start + length).min(units.len() as u64) as usize;
                Some(format!("{}{label}", String::from_utf16_lossy(&units[(start as usize).min(end)..end])))
            }
            _ => None,
        };
        items.push(ReplItem {
            label: label.to_owned(),
            description: target["detail"].as_str().filter(|detail| !detail.is_empty()).map(str::to_owned),
            kind: kind_from_string(target["type"].as_str().unwrap_or("property")),
            insert_text,
            range,
            selection,
            filter_text,
            sort_text: target["sortText"].as_str().map(str::to_owned),
            matches: Matches::new(),
            score: 0,
        });
    }
    let digits = history.len().to_string().len();
    for (index, entry) in history.iter().enumerate() {
        let Some((insert_text, range)) = history_completion(text, caret, entry) else { continue };
        items.push(ReplItem {
            label: entry.clone(),
            description: None,
            kind: KIND_TEXT,
            filter_text: Some(insert_text.clone()),
            insert_text,
            range,
            selection: None,
            sort_text: Some(format!("ZZZ{:0>digits$}", history.len() - index)),
            matches: Matches::new(),
            score: 0,
        });
    }
    items
}

/// CompletionModel: each item's word runs from its range's start to the caret and must `fuzzyScore` its filter text
/// (the label without one); best score first, then `sortText`, then the label.
fn rank(items: Vec<ReplItem>, text: &str, caret: usize) -> Vec<ReplItem> {
    let mut ranked = Vec::new();
    for mut item in items {
        let word: String = text.chars().skip(item.range.start).take(caret.saturating_sub(item.range.start)).collect();
        if !word.is_empty() {
            let word_low = word.to_lowercase();
            let filter = item.filter_text.clone().unwrap_or_else(|| item.label.clone());
            let Some(score) = fuzzy_score(&word, &word_low, 0, &filter, &filter.to_lowercase(), 0, FuzzyScoreOptions::default()) else { continue };
            item.score = score.score;
            // The highlights are the label's, scored again when the filter text differs.
            item.matches = match filter == item.label {
                true => create_matches(Some(&score)),
                false => create_matches(fuzzy_score(&word, &word_low, 0, &item.label, &item.label.to_lowercase(), 0, FuzzyScoreOptions::default()).as_ref()),
            };
        }
        ranked.push(item);
    }
    ranked.sort_by(|a, b| {
        let sort_text = match (&a.sort_text, &b.sort_text) {
            (Some(a), Some(b)) => a.to_lowercase().cmp(&b.to_lowercase()),
            _ => std::cmp::Ordering::Equal,
        };
        b.score.cmp(&a.score).then(sort_text).then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
    });
    ranked
}

#[cfg(test)]
mod tests;
