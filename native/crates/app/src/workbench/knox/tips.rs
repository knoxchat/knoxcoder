// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The tips in the text (KN-345, 2.x: `activation/InlineTipManager.ts`): Chat and Edit with their keys beside a selection
//! that rests, and what an empty file is good for. `knox_host::tips` has the texts and the places.
//!
//! 2.x drew the first one as an SVG. Here it is a frame and the four parts in it, each a text after the line.

use std::rc::Rc;

use gpui::{Context, Task};
use knox_host::tips::{self, Place};
use serde_json::{Value, json};

use super::editor::uri_text;
use crate::editor::decoration_types::{ContentStyle, DecorationType, decorations_from_options};
use crate::editor::{ContentChanged, OpenEditor, Position};
use crate::workbench::Workbench;

const SELECTION_TIP: &str = "knox-tip";
const EMPTY_FILE_TIP: &str = "knox-tip-empty";
/// The frame, the keys and the tip of an empty file.
const COLOR: &str = "#159994";
/// The frame's distance from the text, in px.
const LEFT: f32 = 40.;
/// Of the font of the editor.
const SIZE: f32 = 0.8;
/// Between Chat and Edit, in columns: half the size of the font, whose columns are 0.6 of it wide.
const GAP: f32 = 0.5 / 0.6;

#[derive(Default)]
pub(super) struct Tips {
    /// `knoxchat.showInlineTip`. The cursor moves too often to ask the settings.
    is_on: bool,
    /// Shows the tip of the selection when it has rested.
    rest: Option<Task<()>>,
    is_selection_shown: bool,
    is_empty_file_shown: bool,
}

/// How many columns a text takes.
fn columns(text: &str) -> f32 {
    ContentStyle { content_text: Some(text.to_owned()), white_space_pre: true, ..ContentStyle::default() }.layout(1., 1.).width
}

/// `IDecorationOptions` of the tip of a selection, one for each text; `size` is that of its font.
fn selection_tip(parts: &[(String, bool)], place: Place, size: f32) -> Value {
    let at = json!({ "startLineNumber": place.line + 1, "startColumn": place.column + 1, "endLineNumber": place.line + 1, "endColumn": place.column + 1 });
    let (mut texts, mut width) = (Vec::new(), 0.);
    for (index, (text, is_key)) in parts.iter().enumerate() {
        let before = if index == 2 { GAP } else { 1. };
        let text = text.trim();
        width += before + columns(text);
        let color = if *is_key { json!(COLOR) } else { json!({ "id": "editor.foreground" }) };
        texts.push(json!({ "range": at, "renderOptions": { "after": { "contentText": text, "color": color, "fontSize": format!("{size}px"), "margin": format!("0 0 0 {before}ch") } } }));
    }
    width += 1.;
    // It takes no room, so the texts stand in it.
    let frame = json!({
        "contentText": "",
        "backgroundColor": { "id": "editor.background" },
        "border": format!("1px solid {COLOR}"),
        "borderRadius": "3px",
        "fontSize": format!("{size}px"),
        "margin": format!("0 -{width}ch 0 {LEFT}px"),
        "width": format!("{width}ch"),
    });
    let hover = json!({ "value": tips::hide_link(), "isTrusted": true });
    let frame = json!({ "range": at, "hoverMessage": hover, "renderOptions": { "after": frame } });
    [vec![frame], texts].concat().into()
}

/// `getMetaKeyLabel` and `getMetaKeyName`.
fn meta_key() -> (&'static str, &'static str) {
    if cfg!(target_os = "macos") { ("⌘", "Cmd") } else { ("Ctrl", "Ctrl") }
}

fn is_empty(editor: &OpenEditor) -> bool {
    matches!(&editor.document().lines[..], [line] if line.is_empty())
}

impl Workbench {
    pub(super) fn tip_setting_changed(&mut self, cx: &mut Context<Self>) {
        self.knox.tips.is_on = self.setting(tips::SETTING) == true;
        if !self.knox.tips.is_on {
            self.knox.tips.rest = None;
            self.hide_selection_tip(cx);
            self.hide_empty_file_tip(cx);
        }
    }

    fn hide_selection_tip(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.knox.tips.is_selection_shown) {
            self.remove_decoration_type(SELECTION_TIP, cx);
        }
    }

    fn hide_empty_file_tip(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.knox.tips.is_empty_file_shown) {
            self.remove_decoration_type(EMPTY_FILE_TIP, cx);
        }
    }

    /// The cursors of the active editor moved, or its text changed.
    pub(in crate::workbench) fn knox_selection_changed(&mut self, cx: &mut Context<Self>) {
        if !self.knox.tips.is_on {
            return;
        }
        if self.editors.active().is_none_or(|editor| editor.selections[0].is_empty()) {
            self.knox.tips.rest = None;
            return self.hide_selection_tip(cx);
        }
        self.knox.tips.rest = Some(cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(tips::DELAY).await;
            let _ = workbench.update(cx, |workbench, cx| workbench.show_selection_tip(cx));
        }));
    }

    fn show_selection_tip(&mut self, cx: &mut Context<Self>) {
        self.hide_selection_tip(cx);
        let Some(editor) = self.editors.active().filter(|editor| tips::has_tips(&uri_text(editor))) else { return };
        let place = {
            let document = editor.document();
            let place = |at: Position| Place { line: at.line, column: document.lines[at.line].chars().take(at.column).map(char::len_utf16).sum() };
            let selection = editor.selections[0];
            tips::place(|line| document.lines[line].as_str(), place(selection.start()), place(selection.end()))
        };
        let Some(place) = place else { return };
        let size = (self.editor_font_size(editor) * SIZE).ceil();
        let tip = selection_tip(&tips::selection_tip(meta_key().0), place, size);
        self.knox.tips.is_selection_shown = true;
        self.add_decoration_type(SELECTION_TIP, DecorationType::new(&json!({}), 0));
        // Beyond the end of the line it goes to the end.
        let _ = self.set_host_decorations(SELECTION_TIP, decorations_from_options(SELECTION_TIP, &tip), cx);
    }

    /// Another editor became active, or its text changed.
    pub(in crate::workbench) fn show_empty_file_tip(&mut self, cx: &mut Context<Self>) {
        if !self.knox.tips.is_on {
            return;
        }
        let Some(editor) = self.editors.active().filter(|editor| is_empty(editor) && self.host.is_text(editor)) else { return };
        if !tips::has_tips(&uri_text(editor)) || editor.text_decorations.iter().any(|decoration| decoration.key == EMPTY_FILE_TIP) {
            return;
        }
        let text = json!({ "contentText": tips::empty_file_tip(meta_key().1), "color": COLOR, "margin": "2em 0 0 0", "fontStyle": "italic" });
        let start = json!([{ "range": { "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 1 } }]);
        self.knox.tips.is_empty_file_shown = true;
        self.add_decoration_type(EMPTY_FILE_TIP, DecorationType::new(&json!({ "after": text }), 0));
        let _ = self.set_host_decorations(EMPTY_FILE_TIP, decorations_from_options(EMPTY_FILE_TIP, &start), cx);
    }

    /// A text changed: an empty file may have some now, or the other way round.
    pub(super) fn follow_empty_file(&mut self, event: &ContentChanged, cx: &mut Context<Self>) {
        if self.knox.tips.is_empty_file_shown {
            let has_tip = |editor: &OpenEditor| editor.text_decorations.iter().any(|decoration| decoration.key == EMPTY_FILE_TIP);
            for editor in self.editors.all_editors_mut().filter(|editor| Rc::ptr_eq(&editor.model, &event.model)) {
                if has_tip(editor) && !is_empty(editor) {
                    editor.replace_decorations(EMPTY_FILE_TIP, Vec::new());
                }
            }
            self.knox.tips.is_empty_file_shown = self.editors.all_editors().any(has_tip);
        }
        self.show_empty_file_tip(cx);
    }
}
