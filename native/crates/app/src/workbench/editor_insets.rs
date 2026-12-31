//! mainThreadCodeInsets.ts (the proposed `editorInsets` API): a webview in a view zone below a line of a text
//! editor, `heightInLines` lines high.

use std::ops::Range;

use gpui::{AnyElement, Bounds, Context, Window, canvas, div, point, prelude::*, px, size};
use serde_json::{Value, json};

use super::Workbench;
use super::webview_panels::local_resource_roots;
use crate::commands::Outcome;
use crate::editor::{OpenEditor, Position};
use crate::host_sync::snapshot_id;
use crate::webview::{self, ClipView, Retained, Webview, WebviewEvent};

/// The prefix of an inset webview's id, which routes its host page's events here.
pub(super) const INSET_ID_PREFIX: &str = "editor-inset-";

pub(super) struct EditorInset {
    handle: i64,
    /// The text editor (`snapshot_id`) and the group that shows it.
    editor_id: String,
    group: u32,
    zone_id: u32,
    extension_id: String,
    html: String,
    content_options: Value,
    /// Created when the zone first shows; kept while hidden, as the zone's DOM node keeps its iframe.
    pub(super) webview: Option<Webview>,
    /// Holds the webview and clips it to the part of the zone inside the editor, as the editor clips the iframe.
    clip: Option<Retained<ClipView>>,
    /// Set by `update_editor_insets` for this frame: the zone shows, at least partly, in its group's editor.
    shown: bool,
}

impl Drop for EditorInset {
    fn drop(&mut self) {
        if let Some(clip) = &self.clip {
            clip.remove();
        }
    }
}

impl Workbench {
    pub(crate) fn handle_editor_insets_request(&mut self, method: &str, args: &[Value], cx: &mut Context<Self>) -> Outcome {
        let handle = args.first().and_then(Value::as_i64).unwrap_or_default();
        let arg = |index: usize| args.get(index).cloned().unwrap_or(Value::Null);
        match method {
            "$createEditorInset" => self.create_editor_inset(handle, args, cx),
            "$disposeEditorInset" => {
                let Some(index) = self.inset_index(handle) else { return Outcome::error("Unknown inset") };
                let inset = self.webview_panels.insets.remove(index);
                self.remove_inset_zone(&inset);
                cx.notify();
            }
            "$setHtml" => {
                let Some(inset) = self.inset_mut(handle) else { return Outcome::error("Unknown inset") };
                inset.html = arg(1).as_str().unwrap_or_default().to_owned();
                inset.update_content();
            }
            "$setOptions" => {
                let Some(inset) = self.inset_mut(handle) else { return Outcome::error("Unknown inset") };
                let options = arg(1);
                if options == inset.content_options {
                    return Outcome::done();
                }
                inset.content_options = options;
                if let Some(webview) = &inset.webview {
                    webview.set_local_resource_roots(local_resource_roots(&inset.content_options));
                }
                inset.update_content();
            }
            "$postMessage" => {
                let Some(inset) = self.inset_mut(handle) else { return Outcome::error("Unknown inset") };
                if let Some(webview) = &mut inset.webview {
                    webview.send("message", json!({ "message": arg(1).to_string(), "buffers": [] }));
                }
                return Outcome::Ready(Ok(json!(true)));
            }
            _ => {}
        }
        Outcome::done()
    }

    /// `$createEditorInset`: the zone goes below `afterLineNumber` of the group's editor whose id and model match;
    /// without one the host hears the inset disposed.
    fn create_editor_inset(&mut self, handle: i64, args: &[Value], cx: &mut Context<Self>) {
        // A short call from an extension reaches upstream as undefined per field, not a crash, so read tolerantly (#816).
        const NULL: Value = Value::Null;
        let at = |index: usize| args.get(index).unwrap_or(&NULL);
        let (editor_id, uri, line, height, options, extension_id) = (at(1).as_str().unwrap_or_default(), at(2), at(3).as_u64().unwrap_or_default() as usize, at(4).as_f64().unwrap_or_default(), at(5).clone(), at(6));
        let path = super::host_requests::uri_parts(uri).map(|(_, path)| path).unwrap_or_default();
        let scheme = uri["scheme"].as_str().unwrap_or_default();
        let group = self.groups_in_grid_order().into_iter().find(|&group| self.editors.group_active(group).is_some_and(|(editor, _)| snapshot_id(editor) == editor_id && editor.document().is(scheme, &path)));
        let Some(group) = group else {
            self.host.send("ExtHostEditorInsets", "$onDidDispose", vec![json!(handle)]);
            return;
        };
        let zone_id = self.with_group(group, |workbench| {
            let line_height = workbench.editors.viewport.line_height;
            let anchor = line.checked_sub(1).map(|line| Position::new(line, 0));
            workbench.editors.active_mut().expect("the group shows the editor").add_view_zone(anchor, height as f32 * line_height)
        });
        let extension_id = extension_id["value"].as_str().or(extension_id.as_str()).unwrap_or_default().to_owned();
        self.webview_panels.insets.push(EditorInset { handle, editor_id: editor_id.to_owned(), group, zone_id, extension_id, html: String::new(), content_options: options, webview: None, clip: None, shown: false });
        cx.notify();
    }

    /// Run from `editors_changed`: an inset whose editor no longer shows its model is disposed (`onDidChangeModel`,
    /// `onDidDispose` of the code editor).
    pub(super) fn sync_editor_insets(&mut self) {
        let insets = std::mem::take(&mut self.webview_panels.insets);
        for inset in insets {
            let alive = self.editors.group_active(inset.group).is_some_and(|(editor, _)| snapshot_id(editor) == inset.editor_id);
            match alive {
                true => self.webview_panels.insets.push(inset),
                false => {
                    self.remove_inset_zone(&inset);
                    self.host.send("ExtHostEditorInsets", "$onDidDispose", vec![json!(inset.handle)]);
                }
            }
        }
    }

    /// Runs each render: the insets whose zone shows in the editor get their webview, the others hide.
    pub(super) fn update_editor_insets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let covered = self.webview_covered();
        let mut created = Vec::new();
        for index in 0..self.webview_panels.insets.len() {
            let inset = &self.webview_panels.insets[index];
            let shown = !covered
                && self.editors.group_active(inset.group).is_some_and(|(editor, viewport)| {
                    let top = editor.view_zone_top(inset.zone_id, viewport).map(|top| top - editor.scroll.top);
                    let height = editor.view_zone(inset.zone_id).map_or(0., |zone| zone.height);
                    top.and_then(|top| visible_part(top, height, viewport.height)).is_some()
                });
            let inset = &mut self.webview_panels.insets[index];
            inset.shown = shown;
            match (&inset.webview, &inset.clip, shown) {
                (None, _, true) => created.push(index),
                (Some(webview), Some(clip), false) => {
                    webview.hide();
                    clip.hide();
                }
                _ => {}
            }
        }
        if created.is_empty() || !webview::supported() {
            return;
        }
        let events = self.webview_events(window, cx);
        let pre = webview::pre_dir(&self.app_root);
        let styles = self.webview_styles();
        for index in created {
            let inset = &mut self.webview_panels.insets[index];
            let id = format!("{INSET_ID_PREFIX}{}", inset.handle);
            let mut view = Webview::new(window, &id, &id, &inset.extension_id, pre.clone(), local_resource_roots(&inset.content_options), events.clone());
            view.send("styles", styles.clone());
            inset.clip = Some(ClipView::new(window, &view));
            inset.webview = Some(view);
            inset.update_content();
        }
    }

    /// The boxes the insets of `editor` place their webviews over: the part of each zone inside the editor, the
    /// webview at the whole zone within it.
    pub(super) fn editor_inset_elements(&self, editor: &OpenEditor, content_left: f32) -> Vec<AnyElement> {
        let viewport = self.editors.viewport;
        let mut elements = Vec::new();
        for inset in self.webview_panels.insets.iter().filter(|inset| inset.shown && inset.group == self.editors.id && inset.editor_id == snapshot_id(editor)) {
            let (Some(top), Some(zone), Some(view), Some(clip)) = (editor.view_zone_top(inset.zone_id, viewport), editor.view_zone(inset.zone_id), inset.webview.as_ref().map(Webview::view), inset.clip.clone()) else { continue };
            let top = top - editor.scroll.top;
            let Some(visible) = visible_part(top, zone.height, viewport.height) else { continue };
            let zone_height = zone.height;
            let place = canvas(
                move |bounds, window, cx| {
                    let frame = Bounds { origin: point(px(0.), px(top - visible.start)), size: size(bounds.size.width, px(zone_height)) };
                    let whole_clip = Bounds { origin: point(px(0.), px(0.)), size: bounds.size };
                    clip.place(&view, window, bounds, frame, vec![whole_clip], None, cx);
                    #[cfg(target_os = "macos")]
                    view.setHidden(false);
                },
                |_, _, _, _| {},
            )
            .size_full();
            elements.push(div().absolute().left(px(content_left)).right(px(14.)).top(px(visible.start)).h(px(visible.end - visible.start)).child(place).into_any_element());
        }
        elements
    }

    /// webviewElement.ts events of an inset's host page; its messages go to `ExtHostEditorInsets`.
    pub(super) fn handle_editor_inset_event(&mut self, event: WebviewEvent) {
        let Some(handle) = event.id.strip_prefix(INSET_ID_PREFIX).and_then(|handle| handle.parse::<i64>().ok()) else { return };
        let Some(inset) = self.inset_mut(handle) else { return };
        match event.channel.as_str() {
            "webview-ready" => {
                if let Some(webview) = &mut inset.webview {
                    webview.did_become_ready();
                }
            }
            "onmessage" => {
                let message: Value = event.data["message"].as_str().and_then(|text| serde_json::from_str(text).ok()).unwrap_or_default();
                self.host.send("ExtHostEditorInsets", "$onDidReceiveMessage", vec![json!(handle), message]);
            }
            _ => {}
        }
    }

    fn remove_inset_zone(&mut self, inset: &EditorInset) {
        if !self.groups_in_grid_order().contains(&inset.group) {
            return;
        }
        let editor_id = inset.editor_id.clone();
        self.with_group(inset.group, |workbench| {
            if let Some(editor) = workbench.editors.active_mut().filter(|editor| snapshot_id(editor) == editor_id) {
                editor.remove_view_zone(inset.zone_id);
            }
        });
    }

    fn inset_index(&self, handle: i64) -> Option<usize> {
        self.webview_panels.insets.iter().position(|inset| inset.handle == handle)
    }

    fn inset_mut(&mut self, handle: i64) -> Option<&mut EditorInset> {
        self.webview_panels.insets.iter_mut().find(|inset| inset.handle == handle)
    }
}

/// The part of a zone `top..top + height` (in the editor's viewport) inside its `viewport_height`.
fn visible_part(top: f32, height: f32, viewport_height: f32) -> Option<Range<f32>> {
    let visible = top.max(0.)..(top + height).min(viewport_height);
    (visible.start < visible.end).then_some(visible)
}

impl EditorInset {
    /// webviewElement.ts `doUpdateContent`, with the inset's `enableFindWidget: false` element options.
    fn update_content(&mut self) {
        let Some(webview) = &mut self.webview else { return };
        let allow_scripts = self.content_options["enableScripts"] == true;
        let allow_forms = self.content_options["enableForms"].as_bool().unwrap_or(allow_scripts);
        webview.send(
            "content",
            json!({
                "contents": self.html,
                "title": Value::Null,
                "options": { "allowMultipleAPIAcquire": false, "allowScripts": allow_scripts, "allowForms": allow_forms },
                "state": Value::Null,
                "cspSource": "'self' https://*.vscode-cdn.net",
                "confirmBeforeClose": "keyboardOnly",
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// mainThreadCodeInsets.ts mounts the webview in the zone's DOM node, which the editor clips: a zone partly
    /// scrolled out shows its visible part.
    #[test]
    fn a_zone_partly_scrolled_out_shows_its_visible_part() {
        assert_eq!(visible_part(10., 40., 300.), Some(10. ..50.));
        assert_eq!(visible_part(-15., 40., 300.), Some(0. ..25.), "scrolled out above");
        assert_eq!(visible_part(280., 40., 300.), Some(280. ..300.), "cut at the bottom");
        assert_eq!(visible_part(-40., 40., 300.), None);
        assert_eq!(visible_part(300., 40., 300.), None);
    }
}
