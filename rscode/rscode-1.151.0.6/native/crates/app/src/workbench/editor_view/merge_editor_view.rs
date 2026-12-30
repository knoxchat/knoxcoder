//! The merge editor (view/mergeEditor.ts, view/editors/*.ts, viewZones.ts, conflictActions.ts, scrollSynchronizer.ts
//! and commands/commands.ts): input 1 and input 2 as read-only code editors beside each other, the result model in
//! the group's code editor, and base on request, in the mixed or the column layout; an action row above each modified base range,
//! accept checkboxes in the inputs' gutters and spacers that line the panes up.

use std::path::Path;

use diff::LineRange;
use gpui::{Context, Div, MouseButton, Rgba, ScrollEvent, StyledText, Window, div, prelude::*, px, relative};
use serde_json::{Value, json};

use super::diff_editor_view::{char_ranges_with, diagonal_fill};
use super::font_info::EditorFontStyled as _;
use super::{EditorMetrics, Workbench};
use crate::commands::Outcome;
use crate::diff_editor::{Side, ZoneSide};
use crate::editor::edit_stack::UndoElement;
use crate::editor::{EditReason, OpenEditor, Position, TextDocument, VerticalReveal, expand_tabs};
use crate::menus::MenuAction;
use crate::merge_editor::{DocumentRangeMap, Input, InputData, LAYOUT_KEY, Layout, LineEdit, MERGE_EDITOR_SCHEME, MergeInput, MergeModel, SHOW_NON_CONFLICTING_KEY, State, ViewZones, Zone, ZoneKind, ZoneOptions, text_edit, text_of};
use crate::quick_input::{Entry, Item, Kind, QuickInput};
use crate::workbench::editor_options::{FONT_LIGATURES, FONT_SIZE};
use crate::workbench::host_requests::uri_parts;
use crate::workbench::hover::{HoverContent, HoverOptions};

/// mergeEditor.css `.code-view > .header` height.
const TITLE_HEIGHT: f32 = 30.;
/// mergeEditor.css `.code-view > .container > .gutter`.
const GUTTER_WIDTH: f32 = 24.;
/// mergeEditor.css `.merge-accept-gutter-marker`: 28px wide with a 4px left margin.
const MARKER_WIDTH: f32 = 32.;
/// viewZones.ts `Placeholder` height in base.
const PLACEHOLDER_HEIGHT: f32 = 16.;

/// One action of a range's row: its label, and what it does when clicked (`None`: a label only).
type Action = (String, Option<MergeAction>);

#[derive(Clone, Copy)]
enum MergeAction {
    SetState(usize, State),
    Ignore(usize, Input),
}

impl Workbench {
    pub(in crate::workbench) fn register_merge_editor_commands(&mut self) {
        self.commands.register("_open.mergeEditor", |workbench, args, window, cx| workbench.open_merge_editor(args, window, cx));
        self.commands.register("merge.goToNextUnhandledConflict", |workbench, _, _, cx| {
            workbench.go_to_unhandled_conflict(true, cx);
            Outcome::done()
        });
        self.commands.register("merge.goToPreviousUnhandledConflict", |workbench, _, _, cx| {
            workbench.go_to_unhandled_conflict(false, cx);
            Outcome::done()
        });
        for (id, input) in [("merge.acceptAllInput1", Input::One), ("merge.acceptAllInput2", Input::Two)] {
            self.commands.register(id, move |workbench, _, _, cx| {
                workbench.accept_all(input, cx);
                Outcome::done()
            });
        }
        for (id, input) in [("merge.toggleActiveConflictInput1", Input::One), ("merge.toggleActiveConflictInput2", Input::Two)] {
            self.commands.register(id, move |workbench, _, _, cx| workbench.toggle_active_conflict(input, cx));
        }
        self.commands.register("mergeEditor.resetResultToBaseAndAutoMerge", |workbench, _, _, cx| {
            workbench.reset_merge_result(cx);
            Outcome::done()
        });
        self.commands.register("mergeEditor.acceptMerge", |workbench, _, window, cx| workbench.accept_merge(window, cx));
        // mergeEditor.ts `setLayoutKind`, `toggleBase`, `toggleShowBaseTop` and `toggleShowBaseCenter`.
        let layouts: [(&str, fn(Layout) -> Layout); 5] = [
            ("merge.mixedLayout", |layout| Layout { columns: false, ..layout }),
            ("merge.columnLayout", |layout| Layout { columns: true, ..layout }),
            ("merge.showBase", |layout| Layout { show_base: !layout.show_base, ..layout }),
            ("merge.showBaseTop", |layout| Layout { show_base: !(layout.show_base && layout.show_base_at_top), show_base_at_top: true, ..layout }),
            ("merge.showBaseCenter", |layout| Layout { show_base: !(layout.show_base && !layout.show_base_at_top), show_base_at_top: false, ..layout }),
        ];
        for (id, change) in layouts {
            self.commands.register(id, move |workbench, _, _, cx| {
                if workbench.editors.active_merge().is_some() {
                    let layout = change(workbench.merge_layout());
                    workbench.profile_storage.lock().unwrap().set(LAYOUT_KEY, layout.to_json());
                    cx.notify();
                }
                Outcome::done()
            });
        }
        self.commands.register("merge.showNonConflictingChanges", |workbench, _, _, cx| {
            if workbench.editors.active_merge().is_some() {
                let shown = workbench.merge_show_non_conflicting();
                workbench.profile_storage.lock().unwrap().set(SHOW_NON_CONFLICTING_KEY, json!(!shown).to_string());
                cx.notify();
            }
            Outcome::done()
        });
        // commands.ts `OpenResultResource` and `OpenBaseFile`: the result or base in an editor of its own.
        for (id, base) in [("merge.openResult", false), ("merge.openBaseEditor", true)] {
            self.commands.register(id, move |workbench, _, window, cx| {
                let Some(merge) = workbench.editors.active_merge() else { return Outcome::done() };
                let side = if base { &merge.base } else { &merge.result };
                let uri = crate::editor::uri_value(&side.scheme, &side.path);
                workbench.execute_command("vscode.open", vec![uri], window, cx)
            });
        }
        self.commands.register("mergeEditor.acceptAllCombination", |workbench, _, _, cx| {
            workbench.accept_all_combination(cx);
            Outcome::done()
        });
        for (id, input) in [("mergeEditor.compareInput1WithBase", Input::One), ("mergeEditor.compareInput2WithBase", Input::Two)] {
            self.commands.register(id, move |workbench, _, window, cx| workbench.compare_input_with_base(input, window, cx));
        }
        self.commands.register("mergeEditor.resetCloseWithConflictsChoice", |workbench, _, _, _| {
            workbench.profile_storage.lock().unwrap().delete(CLOSE_WITH_CONFLICTS_KEY);
            Outcome::done()
        });
        self.commands.register("mergeEditor.toggleBetweenInputs", |workbench, _, window, cx| {
            let Some(merge) = workbench.editors.active_merge() else { return Outcome::done() };
            let input1_focused = workbench.editor_focus.is_focused(window) && merge.focused_input == Some(Input::One);
            let input = if input1_focused { Input::Two } else { Input::One };
            if let Some(model_id) = merge.input_editors[input as usize].as_ref().map(|editor| editor.model_id) {
                workbench.focus_code_editor(model_id, window, cx);
            }
            Outcome::done()
        });
        self.register_merge_dev_commands();
    }

    /// devCommands.ts of browser/ and electron-browser/.
    fn register_merge_dev_commands(&mut self) {
        self.commands.register("merge.dev.copyContentsJson", |workbench, _, _, cx| {
            let Some(contents) = workbench.merge_contents() else { return workbench.merge_info(&crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/commands/devCommands#mergeEditor.noActiveMergeEditor"), "No active merge editor")) };
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(pretty_json(&contents)));
            workbench.merge_info(&crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/commands/devCommands#mergeEditor.successfullyCopiedMergeEditorContents"), "Successfully copied merge editor state"))
        });
        self.commands.register("merge.dev.saveContentsToFolder", |workbench, _, window, cx| {
            let Some(contents) = workbench.merge_contents() else { return workbench.merge_info(&crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/commands/devCommands#mergeEditor.noActiveMergeEditor"), "No active merge editor")) };
            let extension = workbench.merge_result().and_then(|result| result.document().path.extension().map(|extension| format!(".{}", extension.to_string_lossy()))).unwrap_or_default();
            let picked = workbench.show_open_dialog(select_folder_dialog(), cx);
            cx.spawn_in(window, async move |workbench, cx| {
                let Ok(paths) = picked.await else { return };
                let Some(folder) = paths.first() else { return };
                let written: std::io::Result<()> = ["base", "input1", "input2", "result", "initialResult"].into_iter().try_for_each(|name| std::fs::write(folder.join(format!("{name}{extension}")), contents[name].as_str().unwrap_or_default()));
                drop(workbench.update(cx, |workbench, cx| {
                    match written {
                        Ok(()) => drop(workbench.merge_info(&crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/commands/devCommands#mergeEditor.successfullySavedMergeEditorContentsToFolder"), "Successfully saved merge editor state to folder"))),
                        Err(error) => workbench.notify_error(error.to_string()),
                    }
                    cx.notify();
                }));
            })
            .detach();
            Outcome::done()
        });
        self.commands.register("merge.dev.loadContentsFromFolder", |workbench, args, window, cx| {
            let options = args.first().cloned().unwrap_or(Value::Null);
            let folder = uri_parts(&options["folderUri"]).ok().map(|(_, path)| path);
            let picked = folder.is_none().then(|| workbench.show_open_dialog(select_folder_dialog(), cx));
            cx.spawn_in(window, async move |workbench, cx| {
                let folder = match (folder, picked) {
                    (Some(folder), _) => folder,
                    (None, Some(picked)) => match picked.await {
                        Ok(paths) if !paths.is_empty() => paths[0].clone(),
                        _ => return,
                    },
                    (None, None) => return,
                };
                let Ok(entries) = std::fs::read_dir(&folder) else { return };
                let names: Vec<String> = entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
                let open_initial = open_initial_result(&workbench, cx, options["resultState"].as_str()).await;
                let find = |prefix: &str| names.iter().find(|name| name.starts_with(prefix)).map(|name| file_uri(&folder.join(name)));
                let (Some(base), Some(input1), Some(input2), Some(result)) = (find("base"), find("input1"), find("input2"), find(if open_initial { "initialResult" } else { "result" })) else { return };
                drop(workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_open.mergeEditor", vec![merge_args(base, input1, input2, result, "(from file)")], window, cx))));
            })
            .detach();
            Outcome::done()
        });
        self.commands.register("merge.dev.openContentsJson", |workbench, args, window, cx| {
            let options = args.first().cloned().unwrap_or(Value::Null);
            let result_state = options["resultState"].as_str().map(str::to_string);
            if !options["data"].is_null() {
                workbench.open_merge_contents(options["data"].clone(), result_state, window, cx);
                return Outcome::done();
            }
            let mut input = QuickInput::new(0, Kind::InputBox);
            input.prompt = Some(crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/electron-browser/devCommands#mergeEditor.enterJSON"), "Enter JSON").into_owned());
            input.set_value(cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default());
            let answer = workbench.ask_input(input, window, cx);
            cx.spawn_in(window, async move |workbench, cx| {
                let Ok(Ok(Value::String(text))) = answer.await else { return };
                drop(workbench.update_in(cx, |workbench, window, cx| {
                    let data = match text.as_str() {
                        "" => json!({ "base": "", "input1": "", "input2": "", "result": "", "languageId": "plaintext" }),
                        text => match serde_json::from_str(text) {
                            Ok(data) => data,
                            Err(error) => return workbench.notify_error(error.to_string()),
                        },
                    };
                    workbench.open_merge_contents(data, result_state, window, cx);
                }));
            })
            .detach();
            Outcome::done()
        });
        self.commands.register("merge.dev.openSelectionInTemporaryMergeEditor", |workbench, _, window, cx| {
            workbench.sync_merge();
            let Some(data) = workbench.merge_selection_contents() else { return Outcome::done() };
            workbench.open_merge_contents(data, None, window, cx);
            Outcome::done()
        });
    }

    /// devCommands.ts `MergeEditorContents` of the active merge editor.
    fn merge_contents(&self) -> Option<Value> {
        let merge = self.editors.active_merge()?;
        let text = |side: &Side| self.editors.model(&side.scheme, &side.path).map(|model| model.document().lines.join("\n"));
        Some(json!({
            "languageId": self.merge_result()?.document().language_id,
            "base": text(&merge.base)?,
            "input1": text(&merge.input1.side)?,
            "input2": text(&merge.input2.side)?,
            "result": text(&merge.result)?,
            "initialResult": merge.initial_result.join("\n"),
        }))
    }

    /// `OpenSelectionInTemporaryMergeEditor`: the result's selections in base, and the same ranges of each model.
    fn merge_selection_contents(&self) -> Option<Value> {
        let model = self.active_merge_model()?;
        let result = self.merge_result()?;
        let to_base = DocumentRangeMap::of(&model.result_diffs).reverse();
        let to_result = DocumentRangeMap::of(&model.result_diffs);
        let to_input = |input: Input| DocumentRangeMap::of(&model.ranges.iter().flat_map(|range| range.diffs(input).iter().cloned()).collect::<Vec<_>>());
        let (to_input1, to_input2) = (to_input(Input::One), to_input(Input::Two));
        let ranges: Vec<_> = result
            .selections
            .iter()
            .map(|selection| {
                let (start, end) = (selection.anchor.min(selection.head), selection.anchor.max(selection.head));
                to_base.project_range(((start.line + 1, start.column + 1), (end.line + 1, end.column + 1)))
            })
            .collect();
        if ranges.is_empty() {
            return None;
        }
        let join = |lines: &[String], map: Option<&DocumentRangeMap>| ranges.iter().map(|range| text_of(lines, map.map_or(*range, |map| map.project_range(*range)))).collect::<Vec<_>>().join("\n");
        Some(json!({
            "base": join(&model.base, None),
            "input1": join(&model.input1, Some(&to_input1)),
            "input2": join(&model.input2, Some(&to_input2)),
            "result": join(&result.document().lines, Some(&to_result)),
            "languageId": result.document().language_id,
        }))
    }

    /// electron-browser/devCommands.ts `MergeEditorOpenContentsFromJSON`: the contents written to a temporary folder
    /// and opened in a merge editor.
    fn open_merge_contents(&mut self, data: Value, result_state: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let extension = data["languageId"].as_str().and_then(|id| self.languages.extensions(id).first().map(|extension| extension.to_string())).unwrap_or_default();
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_nanos());
        let folder = std::env::temp_dir().join(format!("merge-editor-{nanos:x}"));
        cx.spawn_in(window, async move |workbench, cx| {
            let open_initial = open_initial_result(&workbench, cx, result_state.as_deref()).await;
            let text = |key: &str| data[key].as_str().unwrap_or_default().to_string();
            let files = [("base", text("base")), ("input1", text("input1")), ("input2", text("input2")), ("result", if open_initial { text("initialResult") } else { text("result") }), ("initialResult", text("initialResult"))];
            let written = std::fs::create_dir_all(&folder).and_then(|()| files.iter().try_for_each(|(name, text)| std::fs::write(folder.join(format!("{name}{extension}")), text)));
            drop(workbench.update_in(cx, |workbench, window, cx| match written {
                Ok(()) => {
                    let uri = |name: &str| file_uri(&folder.join(format!("{name}{extension}")));
                    drop(workbench.execute_command("_open.mergeEditor", vec![merge_args(uri("base"), uri("input1"), uri("input2"), uri("result"), "(from JSON)")], window, cx));
                }
                Err(error) => workbench.notify_error(error.to_string()),
            }));
        })
        .detach();
    }

    fn merge_info(&mut self, message: &str) -> Outcome {
        self.notify(crate::notifications::Notification::new(crate::notifications::Severity::Info, message));
        Outcome::done()
    }

    /// commands.ts `AcceptAllCombination`: every range that takes neither input yet and can be combined takes both.
    fn accept_all_combination(&mut self, cx: &mut Context<Self>) {
        if !self.sync_merge() {
            return;
        }
        let count = self.active_merge_model().map_or(0, |model| model.ranges.len());
        for index in 0..count {
            let model = self.active_merge_model().expect("synced above");
            let state = model.accepted[index];
            if state == State::Unrecognized || state.includes(Input::One) || !model.can_be_combined(index) {
                continue;
            }
            self.set_merge_state(index, state.with_input(Input::One, true, false).with_input(Input::Two, true, true), cx);
        }
    }

    /// commands.ts `mergeEditorCompare`: the merge editor is pinned, then a diff editor of base and the input opens
    /// at the input line beside the result's cursor.
    fn compare_input_with_base(&mut self, input: Input, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        self.sync_merge();
        let (Some(merge), Some(model), Some(result)) = (self.editors.active_merge(), self.active_merge_model(), self.merge_result()) else { return Outcome::done() };
        let side = if input == Input::One { &merge.input1.side } else { &merge.input2.side };
        let line = model.input_line_for_result_line(input, result.selection().head.line + 1);
        let (base, input_uri) = (crate::editor::uri_value(&merge.base.scheme, &merge.base.path), crate::editor::uri_value(&side.scheme, &side.path));
        if let Some(index) = self.editors.active_index() {
            self.editors.pin(index);
        }
        let options = json!({ "selection": { "startLineNumber": line, "startColumn": 1, "endLineNumber": line, "endColumn": 1 }, "pinned": true });
        self.execute_command("_workbench.diff", vec![base, input_uri, Value::Null, json!([Value::Null, options])], window, cx)
    }

    fn merge_layout(&self) -> Layout {
        Layout::parse(self.profile_storage.lock().unwrap().get(LAYOUT_KEY))
    }

    /// mergeEditor.ts `showNonConflictingChangesStore`.
    fn merge_show_non_conflicting(&self) -> bool {
        self.profile_storage.lock().unwrap().get(SHOW_NON_CONFLICTING_KEY) == Some("true")
    }

    /// commands.ts `OpenMergeEditor`: `{ base, input1: { uri, title, description, detail }, input2, output }`. The
    /// models open first, a missing one from its content or file system provider.
    fn open_merge_editor(&mut self, args: Vec<Value>, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let arg = args.first().cloned().unwrap_or(Value::Null);
        let uris = [arg["base"].clone(), arg["input1"]["uri"].clone(), arg["input2"]["uri"].clone(), arg["output"].clone()];
        let mut sides = Vec::new();
        for uri in &uris {
            match uri_parts(uri) {
                Ok((scheme, path)) => sides.push(Side { scheme: scheme.to_string(), path }),
                Err(error) => return Outcome::Ready(Err(error)),
            }
        }
        let missing: Vec<Value> = uris.iter().zip(&sides).filter(|(_, side)| side.scheme != "file" && self.editors.model(&side.scheme, &side.path).is_none()).map(|(uri, _)| uri.clone()).collect();
        let contents: Vec<_> = missing.iter().map(|uri| (uri.clone(), self.host.call("workbench", "resolveTextContent", vec![uri.clone()]))).collect();
        let (sender, receiver) = futures::channel::oneshot::channel();
        cx.spawn_in(window, async move |workbench, cx| {
            let mut resolved = Vec::new();
            for (uri, content) in contents {
                resolved.push((uri, content.await.unwrap_or_else(|_| Err(exthost::main_thread::serialized_error("Canceled")))));
            }
            let result = workbench.update_in(cx, |workbench, window, cx| {
                for (uri, content) in resolved {
                    workbench.try_open_document(&uri, &Value::Null, &content?, false, cx)?;
                }
                for (uri, side) in uris.iter().zip(&sides) {
                    if side.scheme == "file" && workbench.editors.model(&side.scheme, &side.path).is_none() {
                        workbench.try_open_document(uri, &Value::Null, &Value::Null, false, cx)?;
                    }
                }
                let data = |input: &Value, side: &Side| {
                    let label = |key: &str| input[key].as_str().map(str::to_string);
                    InputData { side: side.clone(), title: label("title"), description: label("description"), detail: label("detail") }
                };
                let (input1, input2) = (data(&arg["input1"], &sides[1]), data(&arg["input2"], &sides[2]));
                workbench.show_merge_editor(sides[0].clone(), input1, input2, sides[3].clone(), window, cx);
                Ok(Value::Null)
            });
            drop(sender.send(result.unwrap_or_else(|_| Err(exthost::main_thread::serialized_error("Canceled")))));
        })
        .detach();
        Outcome::Pending(receiver)
    }

    /// `openEditor` of a `MergeEditorInput`: an open merge editor of the same result is activated, else a new one
    /// opens; a result with conflict markers is reset to the auto-merged text (mergeEditorInputModel.ts), and the
    /// first conflict becomes the active range (mergeEditor.ts `setInput`).
    fn show_merge_editor(&mut self, base: Side, input1: InputData, input2: InputData, result: Side, window: &mut Window, cx: &mut Context<Self>) {
        match self.editors.editors.iter().position(|editor| self.editors.merges.get(&editor.model_id).is_some_and(|merge| merge.result == result)) {
            Some(index) => self.editors.activate(index),
            None => {
                let initial_result = self.editors.model(&result.scheme, &result.path).map_or_else(Vec::new, |model| model.document().lines.clone());
                let id = self.editors.merges.len() + self.editors.editors.len() + 1;
                let input = MergeInput::new(base, input1, input2, result, initial_result);
                // The entry's file name is the tab label (`MergeEditorInput.getName`).
                let entry = TextDocument::from_text(MERGE_EDITOR_SCHEME, Path::new(&format!("/{id}/{}", input.name())), "", "utf8".into(), Some("plaintext"), &self.languages, &self.settings.lock().unwrap());
                self.leave_locked_group(MERGE_EDITOR_SCHEME, &entry.path);
                self.editors.open_merge(entry, input, false);
                self.update_merge_editor(cx);
                let merge = self.editors.active_merge_mut().expect("opened above");
                merge.active_range = merge.model.as_ref().and_then(|model| model.ranges.iter().position(|range| range.is_conflicting()));
            }
        }
        self.marked_text = None;
        self.update_merge_editor(cx);
        window.focus(&self.editor_focus, cx);
        self.editors_changed(cx);
    }

    /// Brings the active merge editor's model up to its models, resets a result opened with conflict markers and
    /// places the result's view zones; other merge editors take theirs back.
    pub(in crate::workbench) fn update_merge_editor(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<u32> = self.editors.merges.keys().copied().collect();
        for id in ids {
            let merge = self.editors.merges.get_mut(&id).expect("listed above");
            for (editor, placed) in merge.input_editors.iter_mut().zip(&mut merge.placed_input_zones) {
                for (zone, _) in std::mem::take(placed) {
                    editor.as_mut().expect("placed above").remove_view_zone(zone);
                }
            }
            let (placed, result) = (std::mem::take(&mut merge.placed_zones), merge.result.clone());
            if let Some(model) = self.editors.model_mut(&result.scheme, &result.path) {
                for (zone, _) in placed {
                    model.remove_view_zone(zone);
                }
            }
        }
        if !self.sync_merge() {
            return;
        }
        let merge = self.editors.active_merge_mut().expect("synced above");
        if std::mem::take(&mut merge.reset_pending) {
            self.reset_merge_result(cx);
            // The reference resets the result model before its code editor attaches: the cursor stays at Ln 1, Col 1.
            let result = self.editors.active_merge().expect("synced above").result.clone();
            self.editors.model_mut(&result.scheme, &result.path).expect("synced above").set_selections(vec![crate::editor::Selection::caret(Position::new(0, 0))]);
        }
        let zones = self.merge_view_zones();
        let height = |zone: &Zone| self.merge_zone_height(zone.kind);
        let [result, input1, input2] = [&zones.result, &zones.input1, &zones.input2].map(|zones| zones.iter().map(|zone| (zone.clone(), height(zone))).collect::<Vec<_>>());
        let place = |editor: &mut OpenEditor, zones: Vec<(Zone, f32)>| zones.into_iter().map(|(zone, height)| (editor.add_view_zone(zone.after_line.checked_sub(1).map(|line| Position::new(line, 0)), height), zone)).collect();
        let merge = self.editors.active_merge().expect("synced above");
        let result_side = merge.result.clone();
        let placed = place(self.editors.model_mut(&result_side.scheme, &result_side.path).expect("synced above"), result);
        let merge = self.editors.active_merge_mut().expect("synced above");
        merge.placed_zones = placed;
        for (input, zones) in [(Input::One, input1), (Input::Two, input2)] {
            if let Some(editor) = merge.input_editors[input as usize].as_mut() {
                merge.placed_input_zones[input as usize] = place(editor, zones);
            }
        }
        self.sync_merge_scroll();
    }

    /// scrollSynchronizer.ts `alignScrolling`: the code editor that scrolled since the last synchronization (the
    /// result first) scrolls the others; the inputs move together, and with the result in the column layout, else
    /// to the line `DocumentLineRangeMap.project` maps their first line to.
    fn sync_merge_scroll(&mut self) {
        let columns = self.merge_layout().columns;
        let (Some(merge), Some(result)) = (self.editors.active_merge(), self.merge_result()) else { return };
        let (Some(model), [Some(input1), Some(input2)]) = (merge.model.as_ref(), &merge.input_editors) else { return };
        let editors = [input1, input2, result];
        let Some(source) = [2, 0, 1].into_iter().find(|&index| editors[index].scroll.top != merge.synced_scroll[index]) else { return };
        let scrolled = editors[source];
        let viewport = self.merge_viewport(scrolled);
        let first_view_line = scrolled.view_line_at(scrolled.scroll.top, viewport);
        let first_line = scrolled.model_line(first_view_line) + 1;
        let offset = scrolled.scroll.top - scrolled.line_top(first_view_line, viewport);
        let mut tops = [scrolled.scroll.top; 3];
        for target in 0..3 {
            let input_with_input = source != 2 && target != 2;
            if target == source || input_with_input || columns {
                continue;
            }
            let line = match source {
                2 => model.input_line_for_result_line(if target == 0 { Input::One } else { Input::Two }, first_line),
                _ => model.result_line_for_input_line(if source == 0 { Input::One } else { Input::Two }, first_line),
            };
            let editor = editors[target];
            let view_line = editor.view_line(line.clamp(1, editor.document().lines.len()) - 1);
            tops[target] = editor.line_top(view_line, self.merge_viewport(editor)) + offset;
        }
        let viewports = editors.map(|editor| self.merge_viewport(editor));
        let result_side = merge.result.clone();
        let merge = self.editors.active_merge_mut().expect("found above");
        for (index, editor) in merge.input_editors.iter_mut().enumerate() {
            let editor = editor.as_mut().expect("found above");
            editor.set_scroll(tops[index], editor.scroll.left, viewports[index]);
            merge.synced_scroll[index] = editor.scroll.top;
        }
        let result = self.editors.model_mut(&result_side.scheme, &result_side.path).expect("found above");
        result.set_scroll(tops[2], result.scroll.left, viewports[2]);
        let top = result.scroll.top;
        self.editors.active_merge_mut().expect("found above").synced_scroll[2] = top;
    }

    /// The active merge editor's result code editor, whichever of its code editors has the focus.
    pub(super) fn merge_result(&self) -> Option<&OpenEditor> {
        let result = &self.editors.active_merge()?.result;
        self.editors.model(&result.scheme, &result.path)
    }

    /// The viewport `editor`, one of the merge editor's code editors, was last laid out in.
    fn merge_viewport(&self, editor: &OpenEditor) -> crate::editor::Viewport {
        match self.editors.active().is_some_and(|active| active.model_id == editor.model_id) {
            true => self.editors.viewport,
            false => self.code_editor_viewport(editor.model_id),
        }
    }

    /// Recomputes the active merge editor's ranges when an input changed and reads its states back from a result
    /// that changed, after following its undo history (mergeEditorModel.ts autoruns, viewModel.ts
    /// `AttachedHistory`); false without an active merge editor or one of its models.
    fn sync_merge(&mut self) -> bool {
        let Some(id) = self.editors.active_tab().map(|tab| tab.model_id) else { return false };
        let Some(mut merge) = self.editors.merges.remove(&id) else { return false };
        let model = |side: &Side| self.editors.model(&side.scheme, &side.path);
        let synced = if let (Some(base), Some(input1), Some(input2), Some(result)) = (model(&merge.base), model(&merge.input1.side), model(&merge.input2.side), model(&merge.result)) {
            let versions = (base.text_model().version_id, input1.text_model().version_id, input2.text_model().version_id);
            let algorithm = crate::diff_editor::diff_algorithm(&self.setting("mergeEditor.diffAlgorithm"));
            if merge.model.as_ref().is_none_or(|model| model.versions != versions || model.algorithm != algorithm) {
                let mut new = MergeModel::new(versions, base.document().lines.clone(), input1.document().lines.clone(), input2.document().lines.clone(), algorithm);
                new.alternative_version_id = result.alternative_version_id();
                merge.model = Some(new);
            }
            let model = merge.model.as_mut().expect("set above");
            model.follow_history(result.alternative_version_id());
            model.sync_result(&result.document().lines, result.text_model().version_id, true);
            true
        } else {
            false
        };
        self.editors.merges.insert(id, merge);
        synced
    }

    /// Applies a line edit of the active merge editor's model to its result, then takes the result's new diff.
    fn apply_merge_edit(&mut self, edit: LineEdit, cx: &mut Context<Self>) {
        let result_id = self.merge_result().expect("the merge editor's result model").model_id;
        self.with_code_editor(result_id, |workbench| {
            workbench.run_indenting(
                |editor, _| {
                    let (start, end, text) = text_edit(&edit, &editor.document().lines, editor.document().eol);
                    editor.execute_edits(vec![(start, end, text, false)], None, EditReason::Unknown("mergeEditor")).into_iter().collect()
                },
                cx,
            )
        });
        let result = self.merge_result().expect("the merge editor's result model");
        let (lines, version, alternative) = (result.document().lines.clone(), result.text_model().version_id, result.alternative_version_id());
        if let Some(model) = self.editors.active_merge_mut().and_then(|merge| merge.model.as_mut()) {
            model.sync_result(&lines, version, false);
            model.alternative_version_id = alternative;
        }
        cx.notify();
    }

    /// `MergeEditorViewModel.setState`: the range becomes active, the result takes the state's lines and the edit
    /// carries the range's handled states for undo.
    fn set_merge_state(&mut self, index: usize, state: State, cx: &mut Context<Self>) {
        if !self.sync_merge() {
            return;
        }
        let merge = self.editors.active_merge_mut().expect("synced above");
        merge.active_range = Some(index);
        let model = merge.model.as_mut().expect("synced above");
        let handled_before = model.handled[index];
        let edit = model.set_state(index, state);
        self.apply_merge_edit(edit, cx);
        let alternative = self.merge_result().expect("the merge editor's result model").alternative_version_id();
        if let Some(model) = self.active_merge_model_mut() {
            model.attach(alternative, index, handled_before);
        }
    }

    fn run_merge_action(&mut self, action: MergeAction, cx: &mut Context<Self>) {
        match action {
            MergeAction::SetState(index, state) => self.set_merge_state(index, state, cx),
            MergeAction::Ignore(index, input) => self.set_merge_input_handled(index, input, cx),
        }
    }

    /// mergeEditorModel.ts `setInputHandled`: an undo element on the result's stack marks the input handled.
    fn set_merge_input_handled(&mut self, index: usize, input: Input, cx: &mut Context<Self>) {
        let Some(merge) = self.editors.active_merge() else { return };
        let Some(model) = merge.model.as_ref() else { return };
        let (handled1, handled2) = model.handled[index];
        if (input == Input::One && handled1) || (input == Input::Two && handled2) {
            return;
        }
        let element = UndoElement::MergeHandled { scheme: merge.result.scheme.clone(), path: merge.result.path.clone(), index, input, handled: true };
        self.editors.undo_redo.borrow_mut().push(crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/model/mergeEditorModel#setInputHandled"), "Set Input Handled").into_owned(), element.resources(), files::operations::new_undo_group(), 0, false, element);
        self.active_merge_model_mut().expect("checked above").set_input_handled(index, input, true);
        cx.notify();
    }

    /// `acceptAll`: every range takes `input` too.
    fn accept_all(&mut self, input: Input, cx: &mut Context<Self>) {
        if !self.sync_merge() {
            return;
        }
        let count = self.active_merge_model().map_or(0, |model| model.ranges.len());
        for index in 0..count {
            let state = self.active_merge_model().expect("synced above").accepted[index].with_input(input, true, false);
            self.set_merge_state(index, state, cx);
        }
    }

    /// `MergeEditorModel.reset` (Reset Result).
    fn reset_merge_result(&mut self, cx: &mut Context<Self>) {
        if !self.sync_merge() {
            return;
        }
        let line_count = self.merge_result().map_or(0, |result| result.document().lines.len());
        let edit = self.active_merge_model_mut().expect("synced above").reset(line_count);
        self.apply_merge_edit(edit, cx);
    }

    fn active_merge_model(&self) -> Option<&MergeModel> {
        self.editors.active_merge()?.model.as_ref()
    }

    fn active_merge_model_mut(&mut self) -> Option<&mut MergeModel> {
        self.editors.active_merge_mut()?.model.as_mut()
    }

    /// viewModel.ts `activeModifiedBaseRange`: the range at the last focused editor's cursor, else the one last acted on.
    fn active_merge_range(&self) -> Option<usize> {
        let model = self.active_merge_model()?;
        let merge = self.editors.active_merge()?;
        // The last focused editor at its cursor, not `active()`: that is each merge editor in turn while it is drawn.
        let line = merge.focused_input_editor().or_else(|| self.merge_result())?.selection().head.line + 1;
        let at_cursor = (0..model.ranges.len()).find(|&index| {
            let range = range_in_editor(model, merge.focused_input, index);
            range.contains(line) || (range.is_empty() && range.start == line)
        });
        at_cursor.or(merge.active_range)
    }

    /// `toggleActiveConflict`.
    fn toggle_active_conflict(&mut self, input: Input, cx: &mut Context<Self>) -> Outcome {
        self.sync_merge();
        let Some(index) = self.active_merge_range() else { return Outcome::error(crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/view/viewModel#noConflictMessage"), "There is currently no conflict focused that can be toggled.").into_owned()) };
        let state = self.active_merge_model().expect("found a range").accepted[index].toggle(input);
        self.set_merge_state(index, state, cx);
        Outcome::done()
    }

    /// `goToNextModifiedBaseRange` and `goToPreviousModifiedBaseRange` of the unhandled ranges, in the last focused
    /// editor: the cursor goes to the range's first line, revealed near the top; wraps around.
    fn go_to_unhandled_conflict(&mut self, next: bool, cx: &mut Context<Self>) {
        self.sync_merge();
        let (Some(merge), Some(model)) = (self.editors.active_merge(), self.active_merge_model()) else { return };
        let Some(editor) = self.editors.active() else { return };
        let line = editor.selection().head.line + 1;
        let unhandled: Vec<(usize, LineRange)> = (0..model.ranges.len()).filter(|&index| !model.is_handled(index)).map(|index| (index, range_in_editor(model, merge.focused_input, index))).collect();
        let target = match next {
            true => unhandled.iter().find(|(_, range)| range.start > line).or(unhandled.first()),
            false => unhandled.iter().rev().find(|(_, range)| range.end < line).or(unhandled.last()),
        };
        let Some(&(index, range)) = target else { return };
        let viewport = self.editors.viewport;
        let editor = self.editors.active_mut().expect("found above");
        let target_line = (range.start - 1).min(editor.document().lines.len() - 1);
        let column = editor.document().lines[target_line].chars().position(|c| c != ' ' && c != '\t').unwrap_or(0);
        editor.move_to(Position::new(target_line, column), false);
        editor.reveal_range(Position::new(target_line, 0), Position::new(target_line, 0), VerticalReveal::NearTop, viewport);
        if let Some(merge) = self.editors.active_merge_mut() {
            merge.active_range = Some(index);
        }
        cx.notify();
    }

    /// commands.ts `AcceptMerge` (Complete Merge): with unhandled conflicts after a confirmation, saves the result,
    /// then closes the merge editor.
    fn accept_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        self.sync_merge();
        let Some(merge) = self.editors.active_merge() else { return Outcome::done() };
        let result = merge.result.clone();
        let unhandled = merge.model.as_ref().is_some_and(|model| model.unhandled_count() > 0);
        let (sender, receiver) = futures::channel::oneshot::channel();
        cx.spawn_in(window, async move |workbench, cx| {
            let message = crate::nls::localize_args("vs/workbench/contrib/mergeEditor/browser/commands/commands#mergeEditor.acceptMerge.unhandledConflicts.message", "Do you want to complete the merge of {0}?", &[&result.name()]);
            let detail = Some(crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/commands/commands#mergeEditor.acceptMerge.unhandledConflicts.detail"), "The file contains unhandled conflicts.").into_owned());
            if unhandled && !crate::workbench::explorer_actions::confirm(&workbench, cx, gpui::PromptLevel::Info, message, detail, &crate::menus::mnemonic_menu_label(&crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/commands/commands#mergeEditor.acceptMerge.unhandledConflicts.accept"), "&&Complete with Conflicts"))).await {
                drop(sender.send(Ok(json!({ "successful": false }))));
                return;
            }
            let saved = workbench.update(cx, |workbench, cx| workbench.save_model(result.scheme.clone(), result.path.clone(), crate::workbench::auto_save::SaveReason::Explicit, cx));
            let saved = match saved {
                Ok(saved) => saved.await.unwrap_or(false),
                Err(_) => false,
            };
            let closed = workbench.update_in(cx, |workbench, window, cx| {
                let index = workbench.editors.editors.iter().position(|editor| workbench.editors.merges.get(&editor.model_id).is_some_and(|merge| merge.result == result));
                if let (true, Some(index)) = (saved, index) {
                    drop(workbench.execute_command("workbench.action.closeActiveEditor", vec![json!({ "editorIndex": index })], window, cx));
                }
            });
            drop(sender.send(closed.map(|_| json!({ "successful": saved })).map_err(|_| exthost::main_thread::serialized_error("Canceled"))));
        })
        .detach();
        Outcome::Pending(receiver)
    }

    /// The context keys of an active merge editor (mergeEditor.ts `_ctx*`, common/mergeEditor.ts).
    pub(in crate::workbench) fn insert_merge_editor_context(&self, context: &mut crate::contextkey::KeyContext, window: &Window) {
        let Some(merge) = self.editors.active_merge() else { return };
        let layout = self.merge_layout();
        context.insert("activeEditor".into(), json!("mergeEditor"));
        context.insert("isMergeEditor".into(), json!(true));
        // resultCodeEditorView.ts binds it in the result editor's scoped context keys.
        context.insert("isMergeResultEditor".into(), json!(self.editor_focus.is_focused(window) && merge.focused_input.is_none()));
        context.insert("mergeEditorLayout".into(), json!(if layout.columns { "columns" } else { "mixed" }));
        context.insert("mergeEditorShowBase".into(), json!(layout.show_base));
        context.insert("mergeEditorShowBaseAtTop".into(), json!(layout.show_base_at_top));
        context.insert("mergeEditorShowNonConflictingChanges".into(), json!(self.merge_show_non_conflicting()));
        context.insert("mergeEditorBaseUri".into(), json!(crate::editor::uri_string(&merge.base.scheme, &merge.base.path)));
        context.insert("mergeEditorResultUri".into(), json!(crate::editor::uri_string(&merge.result.scheme, &merge.result.path)));
    }

    /// The merge editor's `navigation` actions of the editor title: Open File, previous and next unhandled conflict.
    pub(in crate::workbench) fn merge_title_actions(&self, cx: &mut Context<Self>) -> Vec<(f64, gpui::Stateful<Div>)> {
        if self.editors.active_merge().is_none() {
            return Vec::new();
        }
        let actions = [
            (1., "merge.openResult", "go-to-file", "Open File"),
            (2., "merge.goToPreviousUnhandledConflict", "arrow-up", "Go to Previous Unhandled Conflict"),
            (3., "merge.goToNextUnhandledConflict", "arrow-down", "Go to Next Unhandled Conflict"),
        ];
        actions
            .into_iter()
            .map(|(order, command, icon, title)| (order, self.merge_toolbar_button(command, icon, title, cx)))
            .collect()
    }

    /// An action bar item: the command's icon with its hover.
    fn merge_toolbar_button(&self, command: &'static str, icon: &str, title: &'static str, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        self.icon(icon, 22., 16., self.color("icon.foreground"))
            .id(command)
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|icon| icon.bg(self.color("toolbar.hoverBackground")))
            .on_click(cx.listener(move |workbench, _, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx))))
            .child(self.hover_target(gpui::SharedString::from(format!("merge-action-{command}")), HoverContent::Action { title, command }, HoverOptions::mouse()))
    }

    /// The editor title's "More Actions..." of a merge editor: its `1_merge`, `2_merge` and `3_merge` items.
    pub(in crate::workbench) fn merge_more_actions(&self) -> Vec<MenuAction> {
        let layout = self.merge_layout();
        let item = |id: &str, title: &str, checked: bool| MenuAction::Command { id: id.into(), title: title.into(), enabled: true, checked, alt: None };
        let mut actions = vec![item("merge.mixedLayout", &crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/commands/commands#layout.mixed"), "Mixed Layout"), !layout.columns), item("merge.columnLayout", &crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/commands/commands#layout.column"), "Column Layout"), layout.columns), MenuAction::Separator];
        match layout.columns {
            true => actions.push(item("merge.showBase", &crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/commands/commands#layout.showBase"), "Show Base"), layout.show_base)),
            false => {
                actions.push(item("merge.showBaseTop", &crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/commands/commands#layout.showBaseTop"), "Show Base Top"), layout.show_base && layout.show_base_at_top));
                actions.push(item("merge.showBaseCenter", &crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/commands/commands#layout.showBaseCenter"), "Show Base Center"), layout.show_base && !layout.show_base_at_top));
            }
        }
        actions.push(MenuAction::Separator);
        actions.push(item("merge.showNonConflictingChanges", &crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/commands/commands#showNonConflictingChanges"), "Show Non-Conflicting Changes"), self.merge_show_non_conflicting()));
        actions
    }

    /// viewZones.ts `computeViewZones` for the layout: the result lines up with the inputs in columns, base in the
    /// center of the mixed layout.
    fn merge_view_zones(&self) -> ViewZones {
        let (Some(merge), Some(model)) = (self.editors.active_merge(), self.active_merge_model()) else { return ViewZones::default() };
        let layout = self.merge_layout();
        let show_non_conflicting = self.merge_show_non_conflicting();
        let options = ZoneOptions { align_result: layout.columns, align_base: layout.show_base && !layout.columns && !layout.show_base_at_top, show_non_conflicting };
        model.view_zones(options, |index| input_actions(merge, model, Input::One, index, show_non_conflicting).is_empty() && input_actions(merge, model, Input::Two, index, show_non_conflicting).is_empty())
    }

    /// conflictActions.ts `codeLensHeight + 2` for actions, lines for spacers, the placeholder's 16px.
    fn merge_zone_height(&self, kind: ZoneKind) -> f32 {
        let line_height = self.editors.viewport.line_height;
        match kind {
            ZoneKind::Actions(_) => {
                let font_size = self.merge_code_lens_font_size();
                (font_size * (line_height / (font_size / 0.9)).max(1.3)).floor() + 2.
            }
            ZoneKind::Spacer(lines) => lines as f32 * line_height,
            ZoneKind::Placeholder => PLACEHOLDER_HEIGHT,
        }
    }

    /// conflictActions.ts `_getLayoutInfo`: 90% of the editor font size.
    fn merge_code_lens_font_size(&self) -> f32 {
        let font_size = self.global_editor_option(&FONT_SIZE) * self.editor_zoom.multiplier();
        (font_size * 0.9).floor()
    }

    /// mergeEditor.ts `applyLayout`: mixed puts the inputs over the result (38:62) with base on top or between them;
    /// columns puts input 1, the result and input 2 beside each other with base above (40:60).
    pub(super) fn merge_editor_body(&self, merge: &MergeInput, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let layout = self.merge_layout();
        let border = self.color("surface.border");
        let result = self.merge_result().expect("a merge editor's result model stays open");
        let base_zones = self.merge_view_zones().base;
        let base_scroll = self.merge_base_scroll(merge, result, &base_zones, layout);
        let input = |workbench: &Self, input: Input, window: &mut Window, cx: &mut Context<Self>| workbench.merge_input_pane(merge, input, window, cx).flex_1().min_w_0().min_h_0();
        let base = |workbench: &Self, window: &mut Window, cx: &mut Context<Self>| workbench.merge_base_pane(merge, &base_zones, base_scroll, window, cx).flex_1().min_w_0().min_h_0();
        let result_pane = div().flex().flex_col().min_h_0().min_w_0().child(self.merge_result_title(merge, result, window, cx)).child(self.merge_result_area(result, window, cx));
        let base_on_top = |body: Div, window: &mut Window, cx: &mut Context<Self>, size: f32| match layout.show_base {
            true => body.child(base(self, window, cx).flex_none().h(relative(size)).border_b_1().border_color(border)),
            false => body,
        };
        let body = div().flex_1().min_h_0().flex().flex_col();
        if layout.columns {
            let base_size = 40. / 100.;
            let row = div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(input(self, Input::One, window, cx))
                .child(result_pane.flex_1().border_l_1().border_color(border))
                .child(input(self, Input::Two, window, cx).border_l_1().border_color(border));
            return base_on_top(body, window, cx, base_size).child(row);
        }
        let with_base_on_top = layout.show_base && layout.show_base_at_top;
        let total = if with_base_on_top { 38. + 38. + 62. } else { 38. + 62. };
        let mut inputs = div().flex_none().h(relative(38. / total)).min_h_0().flex().child(input(self, Input::One, window, cx));
        if layout.show_base && !layout.show_base_at_top {
            inputs = inputs.child(base(self, window, cx).border_l_1().border_color(border));
        }
        inputs = inputs.child(input(self, Input::Two, window, cx).border_l_1().border_color(border));
        let body = if with_base_on_top { base_on_top(body, window, cx, 38. / total) } else { body };
        body.child(inputs).child(result_pane.flex_1().border_t_1().border_color(border))
    }

    /// scrollSynchronizer.ts for base: in columns at the result's scroll top; in the mixed layout locked with the
    /// inputs in the center, else at the line `resultBaseMapping` maps the result's first line to.
    fn merge_base_scroll(&self, merge: &MergeInput, result: &OpenEditor, zones: &[Zone], layout: Layout) -> f32 {
        let viewport = self.merge_viewport(result);
        let locked = result.scroll.top - viewport.top_whitespace;
        let Some(model) = merge.model.as_ref().filter(|_| !layout.columns) else { return locked };
        if layout.show_base && !layout.show_base_at_top {
            return merge.input_editors[0].as_ref().map_or(locked, |input| input.scroll.top);
        }
        let first_view_line = result.view_line_at(result.scroll.top, viewport);
        let first_line = result.model_line(first_view_line) + 1;
        let offset = result.scroll.top - result.line_top(first_view_line, viewport);
        let base_line = model.base_line_for_result_line(first_line).min(model.base.len());
        self.merge_line_top(zones, base_line) + offset
    }

    /// The top of 1-based `line` in a read-only pane, below the zones above it.
    fn merge_line_top(&self, zones: &[Zone], line: usize) -> f32 {
        let above: f32 = zones.iter().filter(|zone| zone.after_line < line).map(|zone| self.merge_zone_height(zone.kind)).sum();
        (line.max(1) - 1) as f32 * self.editors.viewport.line_height + above
    }

    /// The tops of a pane's zones, each below its line and the zones before it on that line.
    fn merge_zone_tops(&self, zones: &[Zone]) -> Vec<(f32, f32, ZoneKind)> {
        let line_height = self.editors.viewport.line_height;
        let mut sorted: Vec<&Zone> = zones.iter().collect();
        sorted.sort_by_key(|zone| zone.after_line);
        let mut above = 0.;
        sorted
            .into_iter()
            .map(|zone| {
                let height = self.merge_zone_height(zone.kind);
                let top = zone.after_line as f32 * line_height + above;
                above += height;
                (top, height, zone.kind)
            })
            .collect()
    }

    /// codeEditorView.ts `.header` and mergeEditor.css: the 13px title, then the 12px description and detail with
    /// their `$(icon)`s as codicons; an input's detail follows a half-transparent "•".
    fn merge_title(&self, title: &str, description: Option<&str>, detail: Option<&str>) -> Div {
        let (foreground, dim) = (self.color("foreground"), self.color("descriptionForeground"));
        let label = |text: &str, color: Rgba, icon_size: f32| self.highlighted_label(text, &[], color, icon_size, color).text_color(color);
        let detail = detail.map(|detail| div().flex().items_center().text_size(px(12.)).text_color(dim).child(div().opacity(0.5).pr(px(3.)).child("\u{2022}")).child(label(detail, dim, 13.)));
        div()
            .h(px(TITLE_HEIGHT))
            .flex_none()
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(6.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_size(px(13.))
            .child(label(title, foreground, 14.).flex_none())
            .children(description.map(|description| label(description, dim, 14.).flex_none().text_size(px(12.))))
            .children(detail)
    }

    /// resultCodeEditorView.ts title: "Result", the result's path, the remaining conflicts counter and Reset. Complete
    /// Merge is git's `git.acceptMerge` in the result's `editor/content` floating menu.
    fn merge_result_title(&self, merge: &MergeInput, result: &OpenEditor, window: &Window, cx: &mut Context<Self>) -> Div {
        let count = merge.model.as_ref().map_or(0, MergeModel::unhandled_count);
        let counter = if count == 1 { crate::nls::localize_args("vs/workbench/contrib/mergeEditor/browser/view/editors/resultCodeEditorView#mergeEditor.remainingConflicts", "{0} Conflict Remaining", &["1"]) } else { crate::nls::localize_args("vs/workbench/contrib/mergeEditor/browser/view/editors/resultCodeEditorView#mergeEditor.remainingConflict", "{0} Conflicts Remaining ", &[&count.to_string()]) };
        let path = self.merge_result_path(result);
        // mergeEditor.css `.code-view.result > .header > .description`: the path alone shrinks, cut with an ellipsis.
        let path = div().debug_selector(|| "merge-result-path".into()).min_w_0().overflow_hidden().text_ellipsis().text_size(px(12.)).text_color(self.color("descriptionForeground")).child(path);
        self.merge_title(&crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/view/editors/resultCodeEditorView#result"), "Result"), None, None)
            .child(path)
            .child(
                // The counter is an ActionBar's `.action-label`: 11px with 3px of padding (actionbar.css).
                div()
                    .id("merge-counter")
                    .debug_selector(|| "merge-counter".into())
                    .flex_none()
                    .ml_auto()
                    .px(px(3.))
                    .text_size(px(11.))
                    .text_color(self.color("descriptionForeground"))
                    .when(count > 0, |counter| counter.cursor_pointer().on_click(cx.listener(|workbench, _, _, cx| workbench.go_to_unhandled_conflict(true, cx))))
                    .child(counter),
            )
            // mergeEditor.css `.header > span`: the toolbar's 6px right padding; its buttons touch.
            .child(div().flex().flex_none().pr(px(6.)).children(self.merge_result_toolbar(merge, window, cx)))
    }

    /// codeEditorView.ts `TitleMenu` of `MergeInputResultToolbar` (`mergeEditor/result/title`): the `primary` group
    /// as icon buttons, Reset sorted among them, the other groups behind "More Actions...".
    fn merge_result_toolbar(&self, merge: &MergeInput, window: &Window, cx: &mut Context<Self>) -> Vec<gpui::Stateful<Div>> {
        let menu = crate::menus::MenuId::MergeInputResultToolbar;
        let context = self.key_context(window);
        let foreground = self.color("icon.foreground");
        let mut buttons = Vec::new();
        for action in crate::menus::menu_group_actions(&self.menus, menu, &context, |group| group == "primary") {
            let MenuAction::Command { id, title, enabled: true, .. } = action else { continue };
            let selector = format!("merge-result-action-{id}");
            let button = match id.as_str() {
                "mergeEditor.resetResultToBaseAndAutoMerge" => self.merge_toolbar_button("mergeEditor.resetResultToBaseAndAutoMerge", "discard", "Reset Result", cx),
                _ => self.command_button(&id, title, Vec::new(), foreground, cx),
            };
            buttons.push(button.flex_none().debug_selector(|| selector));
        }
        let secondary = crate::menus::menu_group_actions(&self.menus, menu, &context, |group| group != "primary");
        if !secondary.is_empty() {
            let bounds = std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
            let measured = bounds.clone();
            // style.css `.action-item.active`: the button of the open menu.
            let open = self.context_menu.is_some() && merge.more_menu == Some(self.context_menus_shown);
            let more = self
                .icon("toolbar-more", 22., 16., foreground)
                .id("merge-result-more")
                .debug_selector(|| "merge-result-more".into())
                .flex_none()
                .rounded(px(4.))
                .when(open, |button| button.bg(self.color("toolbar.activeBackground")))
                .cursor_pointer()
                .hover(|button| button.bg(self.color("toolbar.hoverBackground")))
                .child(self.hover_target("merge-result-more-hover", HoverContent::Text(crate::nls::localize_key(Some("vs/base/browser/ui/toolbar/toolbar#moreActions"), "More Actions...").into_owned()), HoverOptions::mouse()))
                .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, _: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    workbench.show_dropdown_menu_actions(secondary.clone(), &context, bounds.get(), Vec::new(), window, cx);
                    let shown = workbench.context_menus_shown;
                    if let Some(merge) = workbench.editors.active_merge_mut() {
                        merge.more_menu = Some(shown);
                    }
                }))
                .child(gpui::canvas(move |element_bounds, _, _| measured.set(element_bounds), |_, _, _, _| {}).absolute().size_full());
            buttons.push(more);
        }
        buttons
    }

    /// resultCodeEditorView.ts `getUriLabel(resultUri, { relative: true })`.
    fn merge_result_path(&self, result: &OpenEditor) -> String {
        crate::quick_input::path_label(&result.document().path, self.workspace())
    }

    /// The result's code editor, with each range's action row and spacer fill in its view zones and its block border.
    fn merge_result_area(&self, result: &OpenEditor, window: &mut Window, cx: &mut Context<Self>) -> Div {
        div().flex_1().min_h_0().relative().flex().flex_col().children(self.code_editor_area(result, window, cx))
    }

    /// inputCodeEditorView.ts: the title bar over the accept checkboxes' gutter and the input's read-only code editor,
    /// with its action rows in its view zones and its range blocks.
    fn merge_input_pane(&self, merge: &MergeInput, input: Input, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let data = if input == Input::One { &merge.input1 } else { &merge.input2 };
        let (accept_all, compare, accept_title) = match input {
            Input::One => ("merge.acceptAllInput1", "mergeEditor.compareInput1WithBase", "Accept All Incoming Changes from Left"),
            Input::Two => ("merge.acceptAllInput2", "mergeEditor.compareInput2WithBase", "Accept All Current Changes from Right"),
        };
        // `MergeInput1Toolbar` and `MergeInput2Toolbar`: Accept All and Compare With Base.
        let toolbar = div().ml_auto().pr(px(6.)).flex().child(self.merge_toolbar_button(accept_all, "check-all", accept_title, cx)).child(self.merge_toolbar_button(compare, "git-compare", "Compare With Base", cx));
        let pane = div().flex().flex_col().child(self.merge_title(&input_title(merge, input), data.description.as_deref(), data.detail.as_deref()).child(toolbar));
        let (Some(editor), Some(model)) = (merge.input_editors[input as usize].as_ref(), merge.model.as_ref()) else { return pane };
        let show_non_conflicting = self.merge_show_non_conflicting();
        let handled = |index: usize| if input == Input::One { model.handled[index].0 } else { model.handled[index].1 };
        let blocks: Vec<(usize, LineRange, bool)> = (0..model.ranges.len()).filter(|&index| model.shows_actions(index, show_non_conflicting)).map(|index| (index, model.ranges[index].range(input), handled(index))).collect();
        let viewport = self.merge_viewport(editor);
        let active = self.active_merge_range();
        let mut gutter = div().debug_selector(move || format!("merge-input{}-gutter", input as usize + 1)).w(px(GUTTER_WIDTH)).flex_none().relative().overflow_hidden().bg(self.color("editor.background"));
        let checkboxes_visible = self.setting("mergeEditor.showCheckboxes") == json!(true);
        for &(index, lines, handled) in blocks.iter().filter(|(index, _, _)| checkboxes_visible && !model.ranges[*index].diffs(input).is_empty()) {
            let (top, height) = merge_block_span(editor, viewport, lines);
            gutter = gutter.child(self.merge_checkbox(model, index, input, lines, handled, active == Some(index), height, cx).absolute().left_0().top(px(top)));
        }
        let area = div().flex_1().min_w_0().relative().flex().flex_col().children(self.code_editor_area(editor, window, cx));
        pane.child(div().flex_1().min_h_0().flex().child(gutter).child(area))
    }

    /// The overlays of `editor`, if it is one of the merge editor's code editors. Its text area draws them over the
    /// lines, under its widgets and sticky scroll.
    pub(super) fn merge_editor_overlays(&self, editor: &OpenEditor, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let merge = self.editors.active_merge()?;
        let model = merge.model.as_ref()?;
        let show_non_conflicting = self.merge_show_non_conflicting();
        let shown = (0..model.ranges.len()).filter(|&index| model.shows_actions(index, show_non_conflicting));
        let input = [Input::One, Input::Two].into_iter().find(|input| merge.input_editors[*input as usize].as_ref().is_some_and(|shown| shown.model_id == editor.model_id));
        let overlays = if let Some(input) = input {
            let handled = |index: usize| if input == Input::One { model.handled[index].0 } else { model.handled[index].1 };
            let blocks: Vec<(usize, LineRange, bool)> = shown.map(|index| (index, model.ranges[index].range(input), handled(index))).collect();
            let action_id = if input == Input::One { "merge-input1-action" } else { "merge-input2-action" };
            self.merge_overlays(editor, &merge.placed_input_zones[input as usize], |index| input_actions(merge, model, input, index, show_non_conflicting), action_id, &blocks, window, cx)
        } else if self.merge_result().is_some_and(|result| result.model_id == editor.model_id) {
            let line_count = editor.document().lines.len();
            let blocks: Vec<(usize, LineRange, bool)> = shown.map(|index| (index, model.result_line_range(model.ranges[index].base), model.is_handled(index))).filter(|(_, lines, _)| lines.start <= line_count + 1).collect();
            self.merge_overlays(editor, &merge.placed_zones, |index| result_actions(merge, model, index), "merge-result-action", &blocks, window, cx)
        } else {
            return None;
        };
        // blockDecorations.ts: the blocks stop short of the vertical scrollbar.
        Some(div().absolute().inset_0().right(px(self.editor_scrollbar_sizes(editor).0)).overflow_hidden().children(overlays))
    }

    /// A merge code editor's overlays: the action rows and the spacers' diagonal fill in its view zones, and the border
    /// of each range in `blocks` (its index, its lines and whether it is handled).
    fn merge_overlays(&self, editor: &OpenEditor, placed: &[(u32, Zone)], actions: impl Fn(usize) -> Vec<Action>, id: &'static str, blocks: &[(usize, LineRange, bool)], window: &mut Window, cx: &mut Context<Self>) -> Vec<Div> {
        let viewport = self.merge_viewport(editor);
        let content_left = self.editor_metrics(editor, window).content_left();
        let fill = self.theme.color("diffEditor.diagonalFill");
        let mut overlays = Vec::new();
        for (position, (_, zone)) in placed.iter().enumerate() {
            let below: f32 = placed[position..].iter().filter(|(_, other)| other.after_line == zone.after_line).map(|(_, other)| self.merge_zone_height(other.kind)).sum();
            let zone_top = editor.line_top(editor.view_line(zone.after_line), viewport) - editor.scroll.top - below;
            let element = match zone.kind {
                ZoneKind::Actions(index) => self.merge_action_row((id, index), actions(index), cx).debug_selector(move || format!("{id}-row-{index}")),
                ZoneKind::Spacer(_) | ZoneKind::Placeholder => div().relative().children(fill.map(|fill| diagonal_fill(fill).absolute().inset_0())),
            };
            overlays.push(element.absolute().left(px(content_left)).right_0().top(px(zone_top)).h(px(self.merge_zone_height(zone.kind))));
        }
        let active = self.active_merge_range();
        for &(index, lines, handled) in blocks {
            let (top, height) = merge_block_span(editor, viewport, lines);
            overlays.push(self.merge_block(handled, active == Some(index)).debug_selector(move || format!("{id}-block-{index}")).left(px(content_left)).right_0().top(px(top)).h(px(height)));
        }
        overlays
    }

    /// inputCodeEditorView.ts and resultCodeEditorView.ts `decorations`: `merge-editor-diff`
    /// (`mergeEditor.change.background`) on the changed lines, `merge-editor-diff-word` on their changed characters. An
    /// input shows the diffs of its shown ranges, the result its base-to-result diffs outside a range or touching a
    /// conflicting one.
    pub(super) fn merge_line_decorations(&self, editor: &OpenEditor, index: usize, char_width: f32, scroll_left: f32) -> Vec<Div> {
        let Some(merge) = self.editors.active_merge() else { return Vec::new() };
        let Some(model) = merge.model.as_ref() else { return Vec::new() };
        let line_number = index + 1;
        let shows = |input: &Input| merge.input_editors[*input as usize].as_ref().is_some_and(|shown| shown.model_id == editor.model_id);
        let change = if let Some(input) = [Input::One, Input::Two].into_iter().find(shows) {
            let shown = model.ranges.iter().enumerate().filter(|(index, range)| range.is_conflicting() || !model.is_handled(*index));
            shown.flat_map(|(_, range)| range.diffs(input)).find(|diff| diff.modified.contains(line_number))
        } else if self.merge_result().is_some_and(|result| result.model_id == editor.model_id) {
            let rows = model.join_result_diffs().into_iter().filter(|(range, _)| range.is_none_or(|index| model.ranges[index].is_conflicting()));
            rows.flat_map(|(_, diffs)| diffs).find(|diff| diff.modified.contains(line_number))
        } else {
            None
        };
        let Some(change) = change else { return Vec::new() };
        self.merge_change_decorations(change, ZoneSide::Modified, editor, index, line_number, char_width, scroll_left)
    }

    /// baseCodeEditorView.ts `decorations`: while an input was focused last (`baseShowDiffAgainst`), base's lines and
    /// characters that input changes, in `merge-editor-diff base` and `merge-editor-diff-word base`. mergeEditor.css's
    /// `.monaco-workbench .merge-editor .merge-editor-diff` outranks `.merge-editor-diff.base`: the colors are the inputs'.
    fn merge_base_decorations(&self, editor: &OpenEditor, index: usize, char_width: f32) -> Vec<Div> {
        let Some(merge) = self.editors.active_merge() else { return Vec::new() };
        let (Some(input), Some(model)) = (merge.focused_input, merge.model.as_ref()) else { return Vec::new() };
        let show_non_conflicting = self.merge_show_non_conflicting();
        let line_number = index + 1;
        let shown = model.ranges.iter().enumerate().filter(|(index, range)| range.is_conflicting() || !model.is_handled(*index) || show_non_conflicting);
        let Some(change) = shown.flat_map(|(_, range)| range.diffs(input)).find(|diff| diff.original.contains(line_number)) else { return Vec::new() };
        self.merge_change_decorations(change, ZoneSide::Original, editor, index, line_number, char_width, 0.)
    }

    /// The whole-line background of `change` on one line, then its changed characters on `side`.
    fn merge_change_decorations(&self, change: &diff::LineRangeMapping, side: ZoneSide, editor: &OpenEditor, index: usize, line_number: usize, char_width: f32, scroll_left: f32) -> Vec<Div> {
        let mut decorations = vec![div().absolute().inset_0().left(px(scroll_left)).bg(self.color("mergeEditor.change.background"))];
        let word = self.color("mergeEditor.change.word.background");
        let line_length = editor.document().lines[index].chars().count();
        let layout = editor.model_text_layout(index);
        for (left, width) in char_ranges_with(change, side, line_number, line_length, char_width, false, |column| layout.text_x_at(column)) {
            decorations.push(div().absolute().top_0().h_full().left(px(left)).w(px(width)).bg(word));
        }
        decorations
    }

    /// mergeEditor.css `.merge-editor-block`: 1px, focused and unhandled 2px.
    fn merge_block(&self, handled: bool, focused: bool) -> Div {
        let key = match (handled, focused) {
            (false, false) => "mergeEditor.conflict.unhandledUnfocused.border",
            (false, true) => "mergeEditor.conflict.unhandledFocused.border",
            (true, false) => "mergeEditor.conflict.handledUnfocused.border",
            (true, true) => "mergeEditor.conflict.handledFocused.border",
        };
        let block = div().absolute().border_color(self.color(key));
        if focused && !handled { block.border_2() } else { block.border_1() }
    }

    /// conflictActions.ts actions as a codelens-like row: links joined with " | ".
    fn merge_action_row(&self, id: (&'static str, usize), actions: Vec<Action>, cx: &mut Context<Self>) -> Div {
        let foreground = self.color("descriptionForeground");
        let link = self.color("textLink.foreground");
        let mut row = div().flex().items_end().whitespace_nowrap().text_size(px(self.merge_code_lens_font_size())).text_color(foreground);
        for (position, (label, action)) in actions.into_iter().enumerate() {
            if position > 0 {
                row = row.child("\u{a0}|\u{a0}");
            }
            row = match action {
                Some(action) => row.child(
                    div()
                        .id((id.0, id.1 * 16 + position))
                        .cursor_pointer()
                        .hover(move |item| item.text_color(link))
                        .on_click(cx.listener(move |workbench, _, _, cx| workbench.run_merge_action(action, cx)))
                        .child(label),
                ),
                None => row.child(label),
            };
        }
        row
    }

    /// baseCodeEditorView.ts: the title bar over base's read-only lines, its zones and range blocks.
    fn merge_base_pane(&self, merge: &MergeInput, zones: &[Zone], scroll_top: f32, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let comparing = merge.focused_input.map(|input| crate::nls::localize_args("vs/workbench/contrib/mergeEditor/browser/view/editors/baseCodeEditorView#compareWith", "Comparing with {0}", &[&input_title(merge, input)]));
        let container = div().flex().flex_col().child(self.merge_title(&crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/view/editors/baseCodeEditorView#base"), "Base"), comparing.as_deref(), None));
        let (Some(editor), Some(model)) = (self.editors.model(&merge.base.scheme, &merge.base.path), merge.model.as_ref()) else { return container };
        container.child(self.merge_base_lines(model, editor, zones, scroll_top, window, cx))
    }

    fn merge_base_lines(&self, model: &MergeModel, editor: &OpenEditor, zones: &[Zone], scroll_top: f32, window: &mut Window, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let metrics = EditorMetrics::measure(window, self.editor_font(editor, window), editor.document().lines.len(), super::LineNumbers::On);
        let line_height = metrics.line_height;
        let content_left = metrics.content_left();
        let height = self.editors.viewport.height;
        let show_non_conflicting = self.merge_show_non_conflicting();
        let active = self.active_merge_range();
        let mut rows = Vec::new();
        let line_count = editor.document().lines.len();
        let mut line = 1;
        while line < line_count && self.merge_line_top(zones, line + 1) - scroll_top < 0. {
            line += 1;
        }
        while line <= line_count {
            let top = self.merge_line_top(zones, line) - scroll_top;
            if top > height {
                break;
            }
            rows.push(self.merge_base_line(editor, line - 1, metrics).absolute().top(px(top)).left_0().right_0());
            line += 1;
        }
        let fill = self.theme.color("diffEditor.diagonalFill");
        for (top, zone_height, kind) in self.merge_zone_tops(zones) {
            let top = top - scroll_top;
            if !matches!(kind, ZoneKind::Spacer(_)) || top + zone_height < 0. || top > height {
                continue;
            }
            let element = div().relative().children(fill.map(|fill| diagonal_fill(fill).absolute().inset_0()));
            rows.push(element.absolute().left(px(content_left)).right_0().top(px(top)).h(px(zone_height)));
        }
        for (index, range) in model.ranges.iter().enumerate() {
            if !model.shows_actions(index, show_non_conflicting) {
                continue;
            }
            let lines = range.base;
            // blockDecorations.ts: from the top of the zones above the first line to the bottom of the zones below the last.
            let top_above_zones = if lines.start > 1 { self.merge_line_top(zones, lines.start - 1) + line_height } else { 0. };
            let bottom = self.merge_line_top(zones, if lines.is_empty() { lines.start } else { lines.end });
            let (block_top, block_height) = (top_above_zones - scroll_top, bottom - top_above_zones);
            if block_top + block_height < 0. || block_top > height {
                continue;
            }
            rows.push(self.merge_block(model.is_handled(index), active == Some(index)).left(px(content_left)).right_0().top(px(block_top)).h(px(block_height)));
        }
        div()
            .id("merge-base")
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .font_family(metrics.font_family)
            .font_fallbacks(metrics.font_fallbacks)
            .font_weight(metrics.font_weight)
            .font_features(self.editor_option(editor, &FONT_LIGATURES))
            .text_size(px(metrics.font_size))
            .line_height(px(line_height))
            .bg(self.color("editor.background"))
            .text_color(self.color("editor.foreground"))
            .on_scroll(cx.listener(|workbench, event: &ScrollEvent, window, cx| workbench.editor_wheel(event, window, cx)))
            .on_pinch(self.editor_pinch(editor.model_id, cx))
            .children(rows)
    }

    /// inputCodeEditorView.ts `MergeConflictGutterItemView`: a checkbox at the range's first line, a bracket along a
    /// longer range; checking it adds the input to the range's state, unchecking removes it.
    fn merge_checkbox(&self, model: &MergeModel, index: usize, input: Input, lines: LineRange, handled: bool, focused: bool, block_height: f32, cx: &mut Context<Self>) -> Div {
        let state = model.accepted[index];
        let checked = state.includes(input);
        let second = matches!(state, State::Both { first, .. } if first != input) && model.is_order_relevant(index);
        let (icon, title) = match (checked, second) {
            (false, _) => (None, crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/view/editors/inputCodeEditorView#accept.excluded"), "Accept")),
            (true, false) => (Some("check"), crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/view/editors/inputCodeEditorView#accept.first"), "Undo accept")),
            (true, true) => (Some("check-all"), crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/view/editors/inputCodeEditorView#accept.second"), "Undo accept (currently second)")),
        };
        let size = 18.;
        let border = if focused || !handled { self.merge_block(handled, focused) } else { div().absolute().border_color(self.color("checkbox.border")).border_2() };
        let multi_line = lines.len() > 1;
        let target_state = state.with_input(input, !checked, false);
        let id = if input == Input::One { ("merge-checkbox1", index) } else { ("merge-checkbox2", index) };
        div()
            .debug_selector(move || format!("{}-{}", id.0, id.1))
            .w(px(MARKER_WIDTH))
            .h(px(block_height.max(size)))
            .when(multi_line, |marker| marker.child(border.border_r_0().rounded_l(px(3.)).left(px(12.)).w(px(10.)).top_0().bottom_0()))
            .child(
                div()
                    .id(id)
                    .absolute()
                    .top_0()
                    .left(px(7.))
                    .size(px(size))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .border_1()
                    .border_color(self.color("checkbox.border"))
                    .bg(self.color("checkbox.background"))
                    .cursor_pointer()
                    .children(icon.map(|icon| self.icon(icon, size - 2., 14., self.color("checkbox.foreground"))))
                    .on_click(cx.listener(move |workbench, _, _, cx| workbench.set_merge_state(index, target_state, cx)))
                    .child(self.hover_target(gpui::SharedString::from(format!("{}-{}", id.0, id.1)), HoverContent::Text(title.into()), HoverOptions::mouse())),
            )
    }

    /// One read-only line of base: its number, then its text.
    fn merge_base_line(&self, editor: &OpenEditor, index: usize, metrics: EditorMetrics) -> Div {
        let text = &editor.document().lines[index];
        let tab_size = editor.document().indentation.tab_size;
        let highlights = editor.document().tokens.highlights(&self.theme, &self.languages, &editor.document().lines, index, tab_size, self.bracket_pair_colorization(editor));
        let content = div().absolute().top_0().bottom_0().right_0().left(px(metrics.content_left())).children(self.merge_base_decorations(editor, index, metrics.char_width)).child(div().absolute().top_0().left_0().whitespace_nowrap().child(StyledText::new(expand_tabs(text, tab_size)).with_highlights(highlights)));
        div()
            .h(px(metrics.line_height))
            .flex()
            .child(div().w(px(metrics.glyph_margin_width())).flex_none())
            .child(super::line_number_column(metrics.line_numbers_width).text_color(self.color("editorLineNumber.foreground")).child((index + 1).to_string()))
            .child(content)
    }
}

/// common/mergeEditor.ts `StorageCloseWithConflicts`.
const CLOSE_WITH_CONFLICTS_KEY: &str = "mergeEditorCloseWithConflicts";

/// `JSON.stringify(contents, undefined, 4)`.
/// devCommands.ts's folder picker, of both commands.
fn select_folder_dialog() -> crate::file_dialog::FileDialog {
    crate::file_dialog::FileDialog { title: Some(crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/commands/devCommands#mergeEditor.selectFolderToSaveTo"), "Select folder to save to").into_owned()), folders: true, ..Default::default() }
}

fn pretty_json(value: &Value) -> String {
    use serde::Serialize;
    let mut buffer = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut buffer, serde_json::ser::PrettyFormatter::with_indent(b"    "));
    value.serialize(&mut serializer).expect("a JSON value serializes");
    String::from_utf8(buffer).expect("serde_json writes UTF-8")
}

fn file_uri(path: &Path) -> Value {
    crate::editor::uri_value("file", path)
}

/// The `_open.mergeEditor` argument of the dev commands' files: inputs labeled "Input 1" and "Input 2".
fn merge_args(base: Value, input1: Value, input2: Value, result: Value, detail: &str) -> Value {
    let input = |uri: Value, label: &str| json!({ "uri": uri, "title": label, "description": label, "detail": detail });
    json!({ "base": base, "input1": input(input1, "Input 1"), "input2": input(input2, "Input 2"), "output": result })
}

/// devCommands.ts `promptOpenInitial`: the `resultState` argument, else the user's pick of the current or the initial
/// result.
async fn open_initial_result(workbench: &gpui::WeakEntity<Workbench>, cx: &mut gpui::AsyncWindowContext, result_state: Option<&str>) -> bool {
    if let Some(state) = result_state {
        return state == "initial";
    }
    let picked = workbench.update_in(cx, |workbench, window, cx| {
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.set_items(vec![Entry::Item(Item { handle: 0, label: "result".into(), ..Item::default() }), Entry::Item(Item { handle: 1, label: "initial result".into(), ..Item::default() })]);
        workbench.choose(input, window, cx)
    });
    match picked {
        Ok(picked) => picked.await == Ok(Ok(json!(1))),
        Err(_) => false,
    }
}

/// blockDecorations.ts `render` of the block around `lines` in `editor`, its top and height: from the top of the zones
/// above the first line to the bottom of the zones below the last; an empty range takes only the zones above it.
fn merge_block_span(editor: &OpenEditor, viewport: crate::editor::Viewport, lines: LineRange) -> (f32, f32) {
    let first = editor.view_line(lines.start - 1);
    let top_above_zones = if first == 0 { viewport.line_top(0) } else { editor.line_top(first - 1, viewport) + viewport.line_height };
    let bottom = if lines.is_empty() { editor.line_top(first, viewport) } else { editor.line_top(editor.view_line(lines.end - 2) + 1, viewport) };
    (top_above_zones - editor.scroll.top, bottom - top_above_zones)
}

/// viewModel.ts `getRangeOfModifiedBaseRange`: range `index` in the focused input, else in the result.
fn range_in_editor(model: &MergeModel, focused_input: Option<Input>, index: usize) -> LineRange {
    match focused_input {
        Some(input) => model.ranges[index].range(input),
        None => model.result_line_range(model.ranges[index].base),
    }
}

/// `MergeEditorInputData.title`, else "Input 1" or "Input 2".
fn input_title(merge: &MergeInput, input: Input) -> String {
    match input {
        Input::One => merge.input1.title.clone().unwrap_or_else(|| crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/view/editors/inputCodeEditorView#input1"), "Input 1").into_owned()),
        Input::Two => merge.input2.title.clone().unwrap_or_else(|| crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/view/editors/inputCodeEditorView#input2"), "Input 2").into_owned()),
    }
}

/// conflictActions.ts `getItemsInput`: Accept (or Append), Accept Combination, Ignore.
fn input_actions(merge: &MergeInput, model: &MergeModel, input: Input, index: usize, show_non_conflicting: bool) -> Vec<Action> {
    let state = model.accepted[index];
    let mut actions = Vec::new();
    let handled = if input == Input::One { model.handled[index].0 } else { model.handled[index].1 };
    if (!model.ranges[index].is_conflicting() && model.is_handled(index) && !show_non_conflicting) || state == State::Unrecognized || state.includes(input) {
        return actions;
    }
    let title = input_title(merge, input);
    // `shouldUseAppendInsteadOfAccept` is off by default: the other input's acceptance shows Accept, not Append.
    actions.push((crate::nls::localize_args("vs/workbench/contrib/mergeEditor/browser/view/conflictActions#accept", "Accept {0}", &[&title]), Some(MergeAction::SetState(index, state.with_input(input, true, false)))));
    if model.can_be_combined(index) {
        let label = if model.is_order_relevant(index) { crate::nls::localize_args("vs/workbench/contrib/mergeEditor/browser/view/conflictActions#acceptBoth0First", "Accept Combination ({0} First)", &[&title]) } else { crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/view/conflictActions#acceptBoth"), "Accept Combination").into_owned() };
        actions.push((label, Some(MergeAction::SetState(index, State::Base.with_input(input, true, false).with_input(input.other(), true, true)))));
    }
    if !handled {
        actions.push((crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/view/conflictActions#ignore"), "Ignore").into_owned(), Some(MergeAction::Ignore(index, input))));
    }
    actions
}

/// conflictActions.ts `resultItems`: what the range takes, Remove per included input, Reset to base.
fn result_actions(merge: &MergeInput, model: &MergeModel, index: usize) -> Vec<Action> {
    let state = model.accepted[index];
    let mut actions: Vec<Action> = Vec::new();
    let mut inputs = vec![Input::One, Input::Two];
    if let State::Both { first: Input::Two, .. } = state {
        inputs.reverse();
    }
    match state {
        State::Unrecognized => actions.push((crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/view/conflictActions#manualResolution"), "Manual Resolution").into_owned(), None)),
        State::Base => actions.push((crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/view/conflictActions#noChangesAccepted"), "No Changes Accepted").into_owned(), None)),
        _ => actions.push((inputs.iter().filter(|input| state.includes(**input)).map(|input| input_title(merge, *input)).collect::<Vec<_>>().join(" + "), None)),
    }
    for input in inputs {
        if state.includes(input) {
            actions.push((crate::nls::localize_args("vs/workbench/contrib/mergeEditor/browser/view/conflictActions#remove", "Remove {0}", &[&input_title(merge, input)]), Some(MergeAction::SetState(index, state.with_input(input, false, false)))));
        }
    }
    if state == State::Unrecognized {
        actions.push((crate::nls::localize_key(Some("vs/workbench/contrib/mergeEditor/browser/view/conflictActions#resetToBase"), "Reset to base").into_owned(), Some(MergeAction::SetState(index, State::Base))));
    }
    actions
}

#[cfg(test)]
mod tests;
