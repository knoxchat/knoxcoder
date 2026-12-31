//! The text diff editor (diffEditorWidget.ts and textDiffEditor.ts): the original model read-only on the left, the
//! modified model in the group's code editor on the right (inline: the deleted lines as view zones of that editor),
//! line and character decorations (diffEditorDecorations.ts), the alignment view zones (diffEditorViewZones.ts) and
//! the two-lane overview ruler (overviewRulerFeature.ts). Opened by `_workbench.diff` (editorCommands.ts).

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use diff::{LineRange, LinesDiff};
use gpui::{Context, Div, PathBuilder, Rgba, ScrollEvent, StyledText, Window, canvas, div, fill, point, prelude::*, px, size};
use serde_json::{Value, json};

use super::diff_sash::{DiffSplit, SashEdge};
use super::font_info::EditorFontStyled as _;
use super::unchanged_regions_view::{PLACEHOLDER_HEIGHT, zero_based};
use super::{EditorMetrics, LineNumbers, Workbench};
use crate::workbench::comment_thread_floating::FloatingHost;
use crate::workbench::hover::{HoverContent, HoverOptions};
use crate::workbench::media_preview::media_kind;
use crate::commands::Outcome;
use crate::diff_editor::unchanged_regions::UnchangedRegion;
use crate::diff_editor::{ComputedDiff, CustomDiff, DIFF_DELAY, DIFF_EDITOR_SCHEME, DiffInput, DiffZone, PendingDiff, Side, ZoneContent, ZoneSide, additional_heights, diff_options, next_diff, range_alignment, view_zones};
use crate::editor::view_zones::ZoneHeights;
use crate::editor::{OpenEditor, Position, TextDocument, VerticalReveal, expand_tabs};
use crate::notifications::{Action, Notification, Run, Severity};
use crate::workbench::host_requests::{selection_range, uri_parts};

/// textDiffEditor.ts `lineDecorationsWidth: '2ch'`, in whole pixels as `EditorIntOption.clampedInt` rounds it.
pub(crate) fn diff_decorations_width(char_width: f32) -> f32 {
    (2. * char_width).floor()
}

/// overviewRulerFeature.ts `ENTIRE_DIFF_OVERVIEW_WIDTH`: two 15px lanes, the original's left of the modified's.
const DIFF_OVERVIEW_WIDTH: f32 = 30.;
const ONE_OVERVIEW_WIDTH: f32 = 15.;
/// diffEditorOptions.ts `renderSideBySideInlineBreakpoint`.
const INLINE_BREAKPOINT: f32 = 900.;

/// The Remove Limit action of the stopped-early prompt (an inline action upstream).
const REMOVE_DIFF_LIMIT: &str = "_diffEditor.removeComputationLimit";

/// Whose diff a pending one is, by the tab's id: a diff editor's or one file's of a multi diff editor.
#[derive(Clone)]
pub(super) struct DiffOwner {
    pub id: u32,
    /// `PendingDiff.key`.
    pub key: Rc<()>,
    pub original: Option<Side>,
    pub modified: Option<Side>,
}

impl Workbench {
    pub(in crate::workbench) fn register_diff_editor_commands(&mut self) {
        self.commands.register("_workbench.diff", |workbench, args, window, cx| workbench.open_diff_editor(args, window, cx));
        self.commands.register(REMOVE_DIFF_LIMIT, |workbench, _, _, cx| {
            workbench.update_setting("diffEditor.maxComputationTime", json!(0));
            cx.notify();
            Outcome::done()
        });
        self.commands.register("workbench.action.compareEditor.nextChange", |workbench, _, _, cx| {
            workbench.navigate_diff(true, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.compareEditor.previousChange", |workbench, _, _, cx| {
            workbench.navigate_diff(false, cx);
            Outcome::done()
        });
        self.commands.register("toggle.diff.renderSideBySide", |workbench, _, _, cx| {
            let side_by_side = workbench.setting("diffEditor.renderSideBySide") != json!(false);
            workbench.update_setting("diffEditor.renderSideBySide", json!(!side_by_side));
            cx.notify();
            Outcome::done()
        });
        for (id, side_by_side, automatic) in [("diffEditor.setViewMode.inline", false, None), ("diffEditor.setViewMode.sideBySide", true, Some(false)), ("diffEditor.setViewMode.automatic", true, Some(true))] {
            self.commands.register(id, move |workbench, _, _, cx| {
                workbench.update_setting("diffEditor.renderSideBySide", json!(side_by_side));
                if let Some(automatic) = automatic {
                    workbench.update_setting("diffEditor.useInlineViewWhenSpaceIsLimited", json!(automatic));
                }
                cx.notify();
                Outcome::done()
            });
        }
        self.commands.register("workbench.action.compareEditor.swapSides", |workbench, _, _, cx| {
            workbench.swap_diff_sides(cx);
            cx.notify();
            Outcome::done()
        });
        // diffEditorCommandsService.ts `openActiveDiffSide`: the original side when it has the text focus.
        self.commands.register("workbench.action.compareEditor.openSide", |workbench, _, window, cx| {
            let original_focused = workbench.editor_focus.is_focused(window);
            let Some(diff) = workbench.editors.active_diff() else { return Outcome::done() };
            let side = if original_focused && diff.original_focused { &diff.original } else { &diff.modified };
            let uri = crate::editor::uri_value(&side.scheme, &side.path);
            workbench.execute_command("vscode.open", vec![uri], window, cx)
        });
        // diffEditorCommandsService.ts `focusInDiffEditor`: `None` toggles, to the original side when the modified has the focus.
        for (id, original) in [("workbench.action.compareEditor.focusPrimarySide", Some(false)), ("workbench.action.compareEditor.focusSecondarySide", Some(true)), ("workbench.action.compareEditor.focusOtherSide", None)] {
            self.commands.register(id, move |workbench, _, window, cx| {
                let editor_focused = workbench.editor_focus.is_focused(window);
                let Some(diff) = workbench.editors.active_diff() else { return Outcome::done() };
                let original = original.unwrap_or(editor_focused && !diff.original_focused);
                let side = if original { diff.original_editor.as_ref() } else { diff.modified_editor.as_ref() };
                if let Some(model_id) = side.map(|editor| editor.model_id) {
                    workbench.focus_code_editor(model_id, window, cx);
                }
                Outcome::done()
            });
        }
        self.commands.register("diffEditor.switchSide", |workbench, _, window, cx| {
            workbench.switch_diff_side(window, cx);
            Outcome::done()
        });
        self.commands.register("diffEditor.toggleCollapseUnchangedRegions", |workbench, _, _, cx| {
            let enabled = workbench.setting("diffEditor.hideUnchangedRegions.enabled") == json!(true);
            workbench.update_setting("diffEditor.hideUnchangedRegions.enabled", json!(!enabled));
            cx.notify();
            Outcome::done()
        });
        self.commands.register("toggle.diff.ignoreTrimWhitespace", |workbench, _, _, cx| {
            let ignore = workbench.setting("diffEditor.ignoreTrimWhitespace") != json!(false);
            workbench.update_setting("diffEditor.ignoreTrimWhitespace", json!(!ignore));
            cx.notify();
            Outcome::done()
        });
    }

    /// editorCommands.ts `_workbench.diff`: `(original, modified, labelOrDescription?, [column?, options?])`. Both
    /// models open first, a missing one from its content or file system provider.
    fn open_diff_editor(&mut self, args: Vec<Value>, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let original = args.first().cloned().unwrap_or(Value::Null);
        let modified = args.get(1).cloned().unwrap_or(Value::Null);
        let sides = match (uri_parts(&original), uri_parts(&modified)) {
            (Ok((original_scheme, original_path)), Ok((modified_scheme, modified_path))) => (Side { scheme: original_scheme.to_string(), path: original_path }, Side { scheme: modified_scheme.to_string(), path: modified_path }),
            (Err(error), _) | (_, Err(error)) => return Outcome::Ready(Err(error)),
        };
        let label = match args.get(2) {
            Some(Value::String(label)) => Some(label.clone()),
            Some(Value::Object(labels)) => labels.get("label").and_then(Value::as_str).map(str::to_string),
            _ => None,
        };
        // localHistoryFileSystemProvider.ts: the file service reads an entry's side from the history folder.
        for side in [&sides.0, &sides.1] {
            if side.scheme == crate::workbench::local_history_actions::LOCAL_HISTORY_SCHEME && self.editors.model(&side.scheme, &side.path).is_none() {
                if let Err(error) = self.open_local_history_model(&side.path) {
                    return Outcome::Ready(Err(exthost::main_thread::serialized_error(&error)));
                }
            }
        }
        let column_and_options = args.get(3).cloned().unwrap_or_default();
        let mut options = super::super::actions::mixin_open_context(args.get(4), column_and_options[1].clone());
        if !column_and_options[0].is_null() {
            options["position"] = column_and_options[0].clone();
        }
        let missing: Vec<Value> = [(&original, &sides.0), (&modified, &sides.1)]
            .into_iter()
            .filter(|(_, side)| side.scheme != "file" && self.editors.model(&side.scheme, &side.path).is_none())
            .map(|(uri, _)| uri.clone())
            .collect();
        let contents: Vec<_> = missing.iter().map(|uri| (uri.clone(), self.host.call("workbench", "resolveTextContent", vec![uri.clone()]))).collect();
        let (sender, receiver) = futures::channel::oneshot::channel();
        cx.spawn_in(window, async move |workbench, cx| {
            let mut resolved = Vec::new();
            for (uri, content) in contents {
                resolved.push((uri, content.await.unwrap_or_else(|_| Err(exthost::main_thread::serialized_error("Canceled")))));
            }
            let result = workbench.update_in(cx, |workbench, window, cx| {
                for (uri, content) in resolved {
                    // textModelResolverService.ts shares one resolution per uri: a model a concurrent call opened
                    // stands, even once the provider it came from is gone.
                    let (scheme, path) = uri_parts(&uri)?;
                    if workbench.editors.model(scheme, &path).is_none() {
                        workbench.try_open_document(&uri, &Value::Null, &content?, false, cx)?;
                    }
                }
                for (uri, side) in [(&original, &sides.0), (&modified, &sides.1)] {
                    if side.scheme == "file" && workbench.editors.model(&side.scheme, &side.path).is_none() {
                        workbench.try_open_document(uri, &Value::Null, &Value::Null, false, cx)?;
                    }
                }
                let custom = workbench.custom_diff_editor_for(&sides.1).filter(|view_type| !workbench.exceeds_max_file_size(view_type, &[(&sides.0.scheme, &sides.0.path), (&sides.1.scheme, &sides.1.path)]));
                if let Some(view_type) = custom {
                    return Ok(match media_kind(&view_type) {
                        Some(kind) => workbench.open_media_preview_diff(kind, &view_type, sides.0, sides.1, label, &options, window, cx),
                        None => workbench.open_custom_editor(view_type, modified, Some((sides.0, label)), options, window, cx),
                    });
                }
                workbench.show_diff_editor(sides.0, sides.1, label, None, &options, window, cx);
                Ok(Outcome::done())
            });
            let canceled = || Err(exthost::main_thread::serialized_error("Canceled"));
            let result = match result {
                Ok(Ok(Outcome::Pending(opened))) => opened.await.unwrap_or_else(|_| canceled()),
                Ok(Ok(Outcome::Ready(result))) => result,
                Ok(Err(error)) => Err(error),
                Err(_) => canceled(),
            };
            drop(sender.send(result));
        })
        .detach();
        Outcome::Pending(receiver)
    }

    /// `openEditor` of a `DiffEditorInput`: an open diff editor of the same sides is activated, else a new one
    /// opens (a preview unless `pinned` or `preview: false`).
    pub(in crate::workbench) fn show_diff_editor(&mut self, original: Side, modified: Side, label: Option<String>, custom: Option<CustomDiff>, options: &Value, window: &mut Window, cx: &mut Context<Self>) {
        self.activate_column(&options["position"], None);
        let same = |diff: &DiffInput| diff.original == original && diff.modified == modified && diff.custom == custom;
        let revealed = self.reveal_group(options, |editor| self.editors.diffs.get(&editor.model_id).is_some_and(same));
        if let Some(group) = revealed {
            self.activate_group(group);
        } else if !crate::workbench::editor_groups::explicit_group(&options["position"]) {
            self.enter_modal_group_for_all(window, cx);
        }
        let existing = self.editors.editors.iter().position(|editor| self.editors.diffs.get(&editor.model_id).is_some_and(same));
        let pinned = options["pinned"] == json!(true) || options["preview"] == json!(false);
        match existing {
            Some(index) => {
                self.editors.activate(index);
                if pinned {
                    self.editors.pin(index);
                }
            }
            None => {
                let id = self.editors.diffs.len() + self.editors.editors.len() + 1;
                let entry = TextDocument::from_text(DIFF_EDITOR_SCHEME, Path::new(&format!("/{id}")), "", "utf8".into(), Some("plaintext"), &self.languages, &self.settings.lock().unwrap());
                self.leave_locked_group(DIFF_EDITOR_SCHEME, &entry.path);
                self.editors.open_diff(entry, DiffInput { custom, ..DiffInput::new(original, modified, label) }, !pinned);
            }
        }
        self.marked_text = None;
        let id = self.editors.active_tab().expect("shown above").model_id;
        if (existing.is_none() || !options["selection"].is_null())
            && let Some(cursor) = self.editors.active_diff_modified_mut().map(|editor| editor.selection())
        {
            self.editors.diffs.get_mut(&id).expect("shown above").reveal = Some((options["selection"].clone(), cursor));
        }
        self.update_diff_editor(cx);
        self.reveal_in_diff(id);
        if options["preserveFocus"] != json!(true) {
            window.focus(&self.editor_focus, cx);
        }
        self.editors_changed(cx);
    }

    /// textDiffEditor.ts `setInput` once the first diff is there: shows the `selection` option or, in a new editor, puts
    /// the cursor on the first change (`revealFirstDiff`), unless it moved since the editor opened. Returns whether it
    /// did.
    fn reveal_in_diff(&mut self, id: u32) -> bool {
        let viewport = self.editors.viewport;
        let mut revealed = false;
        let Some(mut input) = self.editors.diffs.remove(&id) else { return false };
        if let Some(computed) = &input.diff
            && let Some((selection, cursor)) = input.reveal.take()
            && let Some(editor) = self.editors.diff_modified_mut(&mut input.modified_editor, &input.modified)
            && editor.selection() == cursor
        {
            revealed = true;
            if !selection.is_null() {
                let (start, end) = selection_range(editor, &selection);
                editor.move_to(start, false);
                editor.move_to(end, true);
                editor.reveal_range(start, end, VerticalReveal::Center, viewport);
            } else if let Some(first) = computed.diff.changes.first() {
                let line = Position::new(first.modified.start.saturating_sub(1).min(editor.document().lines.len() - 1), 0);
                editor.move_to(line, false);
                match viewport.height == 0. {
                    true => editor.reveal_after_layout = Some(line),
                    false => editor.reveal_range(line, line, VerticalReveal::CenterIfOutsideViewport, viewport),
                }
            }
        }
        self.editors.diffs.insert(id, input);
        revealed
    }

    /// Starts the diff of `owner`'s models as its next one, `None` while the shown or the pending one will do.
    pub(super) fn start_diff(owner: DiffOwner, versions: (u32, u32), options: diff::DiffOptions, delay: Duration, cx: &mut Context<Self>) -> PendingDiff {
        let key = owner.key.clone();
        let task = cx.spawn(async move |workbench, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let Ok(Some((versions, original, modified))) = workbench.update(cx, |workbench, _| workbench.diff_texts(&owner)) else { return };
            let computed = cx.background_spawn(async move { ComputedDiff::of(&original, &modified, versions, options) }).await;
            let _ = workbench.update(cx, |workbench, cx| workbench.diff_computed(owner, computed, cx));
        });
        PendingDiff { key, versions, options, running: false, edited: cx.background_executor().now(), _task: task }
    }

    fn diff_slot(&mut self, owner: &DiffOwner) -> Option<(&mut Option<ComputedDiff>, &mut Option<PendingDiff>)> {
        if let Some(input) = self.editors.diffs.get_mut(&owner.id) {
            return Some((&mut input.diff, &mut input.pending_diff));
        }
        let files = &mut self.editors.multi_diffs.get_mut(&owner.id)?.files;
        let file = files.iter_mut().find(|file| file.pending_diff.as_ref().is_some_and(|pending| Rc::ptr_eq(&pending.key, &owner.key)))?;
        Some((&mut file.diff, &mut file.pending_diff))
    }

    /// The texts `owner`'s pending diff compares and their versions, copied when it starts.
    fn diff_texts(&mut self, owner: &DiffOwner) -> Option<((u32, u32), String, String)> {
        let text = |side: &Option<Side>| match side {
            None => Some((0, String::new())),
            Some(side) => self.editors.model(&side.scheme, &side.path).map(|model| (model.text_model().version_id, model.document().lines.join("\n"))),
        };
        let texts = text(&owner.original).zip(text(&owner.modified));
        let (_, pending) = self.diff_slot(owner)?;
        let Some(((original_version, original), (modified_version, modified))) = texts else {
            *pending = None;
            return None;
        };
        let versions = (original_version, modified_version);
        if let Some(pending) = pending {
            (pending.versions, pending.running) = (versions, true);
        }
        Some((versions, original, modified))
    }

    /// `onDidUpdateDiff`, in the group of the editor, which another one can be active in place of by now.
    pub(super) fn diff_computed(&mut self, owner: DiffOwner, computed: ComputedDiff, cx: &mut Context<Self>) {
        let Some(group) = self.editors.group_of_tab(owner.id) else { return };
        let id = owner.id;
        let stopped_after = computed.diff.hit_timeout.then_some(computed.options.max_computation_time_ms);
        let Some((diff, pending)) = self.diff_slot(&owner) else { return };
        if let Some(last) = pending.take().filter(|last| last.versions != computed.versions) {
            let delay = DIFF_DELAY.saturating_sub(cx.background_executor().now() - last.edited);
            *pending = Some(Self::start_diff(owner, last.versions, last.options, delay, cx));
        }
        *diff = Some(computed);
        self.with_group(group, |workbench| {
            if !workbench.editors.diffs.contains_key(&id) {
                workbench.update_multi_diff_editor(cx);
                workbench.reveal_opened_multi_diff(id, false, cx);
                return;
            }
            // diffEditorHelper.ts: a diff the algorithm stopped early is announced with each update.
            if let Some(limit) = stopped_after {
                workbench.prompt_diff_quit_early(limit);
            }
            workbench.update_diff_editor(cx);
            if workbench.reveal_in_diff(id) && workbench.editors.active_tab().is_some_and(|tab| tab.model_id == id) {
                workbench.host.send_selection(workbench.editors.diff_modified(&workbench.editors.diffs[&id]).expect("revealed above"), "api");
            }
        });
        cx.notify();
    }

    /// Starts a new diff of the active diff editor after an edit or a changed option, and places the view zones of the
    /// shown one in its modified editor; other diff editors take theirs back.
    pub(in crate::workbench) fn update_diff_editor(&mut self, cx: &mut Context<Self>) {
        if self.editors.diffs.is_empty() {
            return;
        }
        let options = diff_options(|key| self.setting(key));
        let side_by_side = self.diff_side_by_side();
        let active = self.editors.active_tab().map(|tab| tab.model_id);
        let ids: Vec<u32> = self.editors.diffs.keys().copied().collect();
        for id in ids {
            let mut input = self.editors.diffs.remove(&id).expect("listed above");
            // An embedded diff of read-only models keeps the zones it placed while another group's editor is active.
            if input.embedded && Some(id) != active && (input.diff.is_some() || input.pending_diff.is_some()) {
                self.editors.diffs.insert(id, input);
                continue;
            }
            // testResultsOutput.ts `diffEditorOptions`: an embedded diff widget reads no `diffEditor.*` setting.
            let (options, side_by_side, hide_unchanged) = match input.embedded {
                true => (diff::DiffOptions { max_computation_time_ms: 5000, ..Default::default() }, true, None),
                false => (options, side_by_side, self.hide_unchanged_regions()),
            };
            let placed = std::mem::take(&mut input.placed_zones);
            let placed_unchanged = std::mem::take(&mut input.placed_unchanged);
            if let Some(modified) = self.editors.diff_modified_mut(&mut input.modified_editor, &input.modified) {
                modified.remove_view_zones(placed.iter().map(|zone| zone.0).chain(placed_unchanged.iter().map(|zone| zone.0)));
                modified.folding.set_hidden_areas(Vec::new());
            }
            if let Some(original) = input.original_editor.as_mut() {
                let (zones, unchanged) = (std::mem::take(&mut input.placed_original_zones), std::mem::take(&mut input.placed_original_unchanged));
                original.remove_view_zones(zones.iter().map(|zone| zone.0).chain(unchanged.iter().map(|zone| zone.0)));
                original.folding.set_hidden_areas(Vec::new());
            }
            if (Some(id) == active || input.embedded)
                && let (Some(original), Some(modified)) = (self.editors.model(&input.original.scheme, &input.original.path), self.editors.model(&input.modified.scheme, &input.modified.path))
            {
                let versions = (original.text_model().version_id, modified.text_model().version_id);
                if let Some(delay) = next_diff(input.diff.as_ref(), &mut input.pending_diff, versions, options, cx.background_executor().now()) {
                    let owner = DiffOwner { id, key: Rc::default(), original: Some(input.original.clone()), modified: Some(input.modified.clone()) };
                    input.pending_diff = Some(Self::start_diff(owner, versions, options, delay, cx));
                }
                input.inline_now = !side_by_side;
                let Some(diff) = &mut input.diff else {
                    self.editors.diffs.insert(id, input);
                    continue;
                };
                diff.follow(Some(&original.text_model()), Some(&modified.text_model()));
                input.update_unchanged(&original.text_model(), &modified.text_model(), hide_unchanged);
                let computed = input.diff.as_ref().expect("checked above");
                let line_height = self.editors.viewport.line_height;
                let modified_editor = self.editors.diff_modified(&input).expect("found above");
                let original_editor = input.original_editor.as_ref().unwrap_or(original);
                // findWidget.ts `_showViewZone`: a side's find widget space is a view zone above its line 1; inline the
                // original lanes follow the modified editor's lines, so only side by side aligns it.
                let find_space = |editor: &OpenEditor, focused: bool| {
                    let space = if focused { self.editors.viewport.top_whitespace } else { self.code_editor_viewport(editor.model_id).top_whitespace };
                    (side_by_side && space > 0.).then_some((0, space))
                };
                let modified_zones = additional_heights(modified_editor.view_zones_after_lines().chain(find_space(modified_editor, !input.original_focused)));
                let original_zones = match side_by_side {
                    true => additional_heights(original_editor.view_zones_after_lines().chain(find_space(original_editor, input.original_focused))),
                    false => Vec::new(),
                };
                let alignments = range_alignment(&computed.diff, &original.document().lines, side_by_side, &original_zones, &modified_zones, line_height);
                input.zones = view_zones(&computed.diff, &alignments, side_by_side, line_height);
                let modified = self.editors.diff_modified_mut(&mut input.modified_editor, &input.modified).expect("found above");
                for zone in input.zones.iter().filter(|zone| zone.side == ZoneSide::Modified) {
                    let anchor = zone.after_line.checked_sub(1).map(|line| Position::new(line, 0));
                    let id = modified.add_view_zone(anchor, zone.height);
                    input.placed_zones.push((id, zone.clone()));
                }
                self.place_unchanged_regions(&mut input);
                if side_by_side {
                    place_original_zones(&mut input);
                    self.sync_diff_scroll(&mut input);
                }
            }
            self.editors.diffs.insert(id, input);
        }
    }

    /// diffEditorViewZones.ts `onDidScrollChange`: a side scrolled by the wheel moves the other one in the same frame,
    /// as the wheel redraws the editor part only, not the workbench whose render runs `update_diff_editor`.
    pub(in crate::workbench) fn sync_active_diff_scroll(&mut self) {
        let Some(id) = self.editors.active_tab().map(|tab| tab.model_id) else { return };
        let Some(mut input) = self.editors.diffs.remove(&id) else { return };
        if !input.inline_now {
            self.sync_diff_scroll(&mut input);
        }
        self.editors.diffs.insert(id, input);
    }

    /// diffEditorViewZones.ts: the zones align both sides' lines, so each axis syncs from whichever side moved,
    /// clamping each side to its own viewport bounds so a shorter side clamping `left` never pulls the other back.
    fn sync_diff_scroll(&mut self, input: &mut DiffInput) {
        let Some(orig_id) = input.original_editor.as_ref().map(|editor| editor.model_id) else { return };
        let Some(mod_id) = self.editors.diff_modified(input).map(|editor| editor.model_id) else { return };
        let orig_vp = self.code_editor_viewport(orig_id);
        let mod_vp = self.code_editor_viewport(mod_id);
        let (Some(original), Some(modified)) = (input.original_editor.as_mut(), self.editors.diff_modified_mut(&mut input.modified_editor, &input.modified)) else { return };
        let [synced_orig, synced_mod] = input.synced_scroll;
        let (orig_top, mod_top) = sync_diff_axis(original.scroll.top, modified.scroll.top, synced_orig.top, synced_mod.top, input.original_focused);
        let (orig_left, mod_left) = sync_diff_axis(original.scroll.left, modified.scroll.left, synced_orig.left, synced_mod.left, input.original_focused);
        apply_diff_scroll(original, orig_top, orig_left, orig_vp);
        apply_diff_scroll(modified, mod_top, mod_left, mod_vp);
        input.synced_scroll = [original.scroll, modified.scroll];
    }

    /// `editor_laid_out` clamped a diff side's scroll to its own bounds (for instance on resize): record the
    /// clamped axis so `sync_diff_scroll` does not treat the clamp as a scroll by that side.
    pub(super) fn record_clamped_diff_scroll(&mut self, model_id: u32, before: crate::editor::Scroll, after: crate::editor::Scroll) {
        let Some(tab_id) = self.editors.active_tab().map(|tab| tab.model_id) else { return };
        let side = {
            let Some(diff) = self.editors.diffs.get(&tab_id) else { return };
            if diff.original_editor.as_ref().is_some_and(|editor| editor.model_id == model_id) {
                0
            } else if self.editors.diff_modified(diff).is_some_and(|editor| editor.model_id == model_id) {
                1
            } else {
                return;
            }
        };
        let synced = &mut self.editors.diffs.get_mut(&tab_id).expect("checked above").synced_scroll[side];
        if after.top != before.top && before.top == synced.top {
            synced.top = after.top;
        }
        if after.left != before.left && before.left == synced.left {
            synced.left = after.left;
        }
    }

    /// diffEditorOptions.ts `renderSideBySide` with `useInlineViewWhenSpaceIsLimited` below the 900px breakpoint.
    pub(super) fn diff_side_by_side(&self) -> bool {
        let configured = self.setting("diffEditor.renderSideBySide") != json!(false);
        let limited = self.setting("diffEditor.useInlineViewWhenSpaceIsLimited") != json!(false);
        configured && !(limited && self.editors.diff_part_width.get() > 0. && self.editors.diff_part_width.get() < INLINE_BREAKPOINT)
    }

    /// diffEditorHelper.ts `hintWhitespace`: a diff whose only differences are trimmed whitespace shows a
    /// `FloatingEditorClickWidget` at the modified editor's bottom right corner that stops ignoring them.
    pub(in crate::workbench) fn whitespace_hint_widget(&self, minimap_width: f32, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let computed = self.editors.active_diff()?.diff.as_ref()?;
        if !computed.diff.changes.is_empty() || computed.identical {
            return None;
        }
        let background = self.theme.color("button.background").unwrap_or_else(|| self.color("editor.background"));
        let foreground = self.theme.color("button.foreground").unwrap_or_else(|| self.color("editor.foreground"));
        let widget = div()
            .id("diff-whitespace-hint")
            .absolute()
            .right(px(2. * self.editors.viewport.vertical_scrollbar_width + minimap_width))
            .bottom(px(2. * self.editors.viewport.horizontal_scrollbar_height))
            .px(px(11.))
            .py(px(6.))
            .rounded(px(2.))
            .cursor_pointer()
            .font_family(".SystemUIFont")
            .text_size(px(13.))
            .bg(background)
            .text_color(foreground)
            .when_some(self.theme.color("contrastBorder"), |widget, border| widget.border_1().border_color(border))
            .child(crate::nls::localize_key(Some("vs/workbench/contrib/codeEditor/browser/diffEditorHelper#hintWhitespace"), "Show Whitespace Differences").into_owned())
            // The editor under the widget would take the press and move its cursor.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|workbench, _, _, cx| {
                workbench.update_setting("diffEditor.ignoreTrimWhitespace", json!(false));
                cx.notify();
            }));
        Some(widget.into_any_element())
    }

    /// diffEditorHelper.ts `hintTimeout`: Remove Limit sets `diffEditor.maxComputationTime` to 0.
    fn prompt_diff_quit_early(&mut self, max_computation_time_ms: u64) {
        let mut notification = Notification::new(Severity::Warning, crate::nls::localize_args("vs/workbench/contrib/codeEditor/browser/diffEditorHelper#hintTimeout", "The diff algorithm was stopped early (after {0} ms.)", &[&max_computation_time_ms.to_string()]));
        notification.primary = vec![Action { id: REMOVE_DIFF_LIMIT.into(), label: crate::nls::localize_key(Some("vs/workbench/contrib/codeEditor/browser/diffEditorHelper#removeTimeout"), "Remove Limit").into_owned(), run: Run::Command(REMOVE_DIFF_LIMIT.into(), Vec::new()) }];
        self.notify(notification);
    }

    /// mainThreadDocumentDiff.ts `$computeDocumentDiff`: the advanced diff of two open models, null when either is
    /// not open (editorWorker.ts `computeDiff` finds no model).
    pub(crate) fn compute_document_diff(&self, original: &Value, modified: &Value, ignore_trim_whitespace: bool, max_computation_time_ms: u64, compute_moves: bool) -> Value {
        let model = |uri: &Value| uri_parts(uri).ok().and_then(|(scheme, path)| self.editors.model(scheme, &path));
        let (Some(original), Some(modified)) = (model(original), model(modified)) else { return Value::Null };
        let (original, modified) = (&original.document().lines, &modified.document().lines);
        let options = diff::DiffOptions { algorithm: diff::DiffAlgorithm::Advanced, ignore_trim_whitespace, max_computation_time_ms, compute_moves, extend_to_subwords: false };
        let result = diff::compute_diff(original, modified, options);
        let line_range = |range: LineRange| json!({ "startLineNumber": range.start, "startColumn": 1, "endLineNumber": range.end, "endColumn": 1 });
        let text_range = |range: diff::Range, lines: &[String]| {
            let column = |position: diff::Position| lines.get(position.line - 1).map_or(position.column, |line| line.chars().take(position.column - 1).map(char::len_utf16).sum::<usize>() + 1);
            json!({ "startLineNumber": range.start.line, "startColumn": column(range.start), "endLineNumber": range.end.line, "endColumn": column(range.end) })
        };
        let change = |change: &diff::LineRangeMapping| {
            json!({
                "originalRange": line_range(change.original),
                "modifiedRange": line_range(change.modified),
                "innerChanges": change.inner_changes.as_ref().map(|inner| inner.iter().map(|i| json!({ "originalRange": text_range(i.original, original), "modifiedRange": text_range(i.modified, modified) })).collect::<Vec<_>>()),
            })
        };
        json!({
            "identical": result.changes.is_empty() && original == modified,
            "quitEarly": result.hit_timeout,
            "changes": result.changes.iter().map(change).collect::<Vec<_>>(),
            "moves": result.moves.iter().map(|m| json!({
                "originalRange": line_range(m.line_range_mapping.original),
                "modifiedRange": line_range(m.line_range_mapping.modified),
                "changes": m.changes.iter().map(change).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }

    /// editorGroupView.ts `activeCompareEditorCanSwap`: the original is writable and both sides are files or untitled.
    fn diff_can_swap(&self, input: &DiffInput) -> bool {
        let provided = |side: &Side| matches!(side.scheme.as_str(), "file" | "untitled");
        provided(&input.original) && provided(&input.modified) && self.readonly(&input.original.scheme, &input.original.path).is_none()
    }

    /// commands.ts `SwitchSide` (diffEditorWidget.ts `switchSide`): the other side of the focused diff editor, or of
    /// the multi diff's active file, takes the focus and the focused side's selection mapped through the diff.
    fn switch_diff_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = if let Some(diff) = self.editors.active_diff() {
            other_diff_side(diff.original_editor.as_ref(), diff.modified_editor.as_ref(), diff.original_focused, diff.diff.as_ref())
        } else if let Some(input) = self.editors.active_multi_diff() {
            let Some((file, _)) = input.cursor else { return };
            let file = &input.files[file];
            other_diff_side(file.original_editor.as_ref(), file.modified_editor.as_ref(), input.original_focused, file.diff.as_ref())
        } else {
            return;
        };
        let Some((model_id, selection)) = target else { return };
        self.focus_code_editor(model_id, window, cx);
        if let Some(selection) = selection {
            self.editors.active_mut().expect("the side just focused").set_selections(vec![selection]);
        }
    }

    /// diffEditorCommandsService.ts `swapDiffSides`: the diff editor shows the modified side as the original.
    fn swap_diff_sides(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.editors.active_tab().map(|tab| tab.model_id) else { return };
        if !self.editors.diffs.get(&id).is_some_and(|input| self.diff_can_swap(input)) {
            return;
        }
        let mut input = self.editors.diffs.remove(&id).expect("found above");
        let placed = std::mem::take(&mut input.placed_zones);
        if let Some(model) = self.editors.diff_modified_mut(&mut input.modified_editor, &input.modified) {
            for (zone, _) in placed {
                model.remove_view_zone(zone);
            }
        }
        let mut swapped = DiffInput::new(input.modified, input.original, input.label);
        self.editors.attach_side_editors(&mut swapped);
        self.editors.diffs.insert(id, swapped);
        self.update_diff_editor(cx);
    }

    /// The diff editor's `navigation` actions of the editor title with their menu orders: previous and next change,
    /// swap sides, whitespace and collapse unchanged regions.
    pub(in crate::workbench) fn diff_title_actions(&self, cx: &mut Context<Self>) -> Vec<(f64, gpui::Stateful<Div>)> {
        let Some(input) = self.editors.active_diff() else { return Vec::new() };
        let mut actions = Vec::new();
        if input.custom.is_some() {
            // editor.contribution.ts Reopen as Text, when `activeCustomEditorTextDiff`.
            if self.active_custom_editor_text_diff() {
                actions.push((16., "workbench.action.reopenTextEditor", "file-code", "Reopen as Text", true, false));
            }
        } else {
            let has_changes = input.diff.as_ref().is_some_and(|diff| !diff.diff.changes.is_empty());
            actions.push((10., "workbench.action.compareEditor.previousChange", "arrow-up", "Previous Change", has_changes, false));
            actions.push((11., "workbench.action.compareEditor.nextChange", "arrow-down", "Next Change", has_changes, false));
            if self.diff_can_swap(input) {
                actions.push((15., "workbench.action.compareEditor.swapSides", "arrow-swap", "Swap Left and Right Side", true, false));
            }
            // editor.contribution.ts: toggled when `config.diffEditor.ignoreTrimWhitespace` is false.
            let shows_whitespace = self.setting("diffEditor.ignoreTrimWhitespace") == json!(false);
            actions.push((20., "toggle.diff.ignoreTrimWhitespace", "whitespace", "Show Leading/Trailing Whitespace Differences", true, shows_whitespace));
            actions.push((22., "diffEditor.toggleCollapseUnchangedRegions", "map", "Toggle Collapse Unchanged Regions", true, false));
        }
        let icon_color = self.color("icon.foreground");
        let disabled_color = self.color("disabledForeground");
        // editorGroupView.ts `highlightToggledItems`: a checked action label gets `actionBar.toggledBackground`.
        let toggled_background = self.theme.color("actionBar.toggledBackground").unwrap_or(self.color("inputOption.activeBackground"));
        actions
            .into_iter()
            .map(|(order, command, icon, title, enabled, toggled)| {
                let color = if enabled { icon_color } else { disabled_color };
                let element = self
                    .icon(icon, 22., 16., color)
                    .id(command)
                    .rounded(px(4.))
                    .when(toggled, |icon| icon.bg(toggled_background))
                    .when(enabled, |icon| {
                        let hover_background = if toggled { toggled_background } else { self.color("toolbar.hoverBackground") };
                        icon.cursor_pointer().hover(|icon| icon.bg(hover_background)).on_click(cx.listener(move |workbench, _, window, cx| {
                            drop(workbench.execute_command(command, Vec::new(), window, cx));
                        }))
                    })
                    .child(self.hover_target(gpui::SharedString::from(format!("diff-title-{command}")), HoverContent::Action { title, command }, HoverOptions::mouse()));
                (order, element)
            })
            .collect()
    }

    /// The context keys of an active diff editor (editor.ts `TextCompareEditorActiveContext` and the diff
    /// editor's own `isInDiffEditor`).
    pub(in crate::workbench) fn insert_diff_editor_context(&self, context: &mut crate::contextkey::KeyContext) {
        let Some(input) = self.editors.active_diff() else { return };
        if let Some(custom) = &input.custom {
            // webviewEditor.ts `WebviewEditor.ID`, sideBySideEditor.ts `SideBySideEditor.ID`.
            context.insert("activeEditor".into(), json!(if custom.inline { "WebviewEditor" } else { "workbench.editor.sidebysideEditor" }));
            context.insert("activeCustomEditorTextDiff".into(), json!(self.active_custom_editor_text_diff()));
            return;
        }
        context.insert("activeEditor".into(), json!("workbench.editors.textDiffEditor"));
        context.insert("textCompareEditorActive".into(), json!(true));
        context.insert("textCompareEditorVisible".into(), json!(true));
        context.insert("isInDiffEditor".into(), json!(true));
        context.insert("saveConflictResolutionContext".into(), json!(self.active_conflict_resolution_path().is_some()));
        context.insert("diffEditorRenderSideBySideInlineBreakpointReached".into(), json!(input.inline_now && self.setting("diffEditor.renderSideBySide") != json!(false)));
        context.insert("diffEditorAutomaticRenderSideBySide".into(), json!(!input.inline_now));
        context.insert("diffEditorOriginalUri".into(), json!(crate::editor::uri_string(&input.original.scheme, &input.original.path)));
        context.insert("diffEditorModifiedUri".into(), json!(crate::editor::uri_string(&input.modified.scheme, &input.modified.path)));
        context.insert("activeCompareEditorCanSwap".into(), json!(self.diff_can_swap(input)));
        context.insert("editorHasChanges".into(), json!(input.diff.as_ref().is_some_and(|diff| !diff.diff.changes.is_empty())));
    }

    /// The tab label of a diff editor (`DiffEditorInput.getName`) or a multi diff editor (`MultiDiffEditorInput.getName`).
    pub(in crate::workbench) fn diff_name(&self, editor: &OpenEditor) -> Option<String> {
        self.editors.diffs.get(&editor.model_id).map(DiffInput::name).or_else(|| self.editors.multi_diffs.get(&editor.model_id).map(crate::multi_diff_editor::MultiDiffInput::name))
    }

    /// `navigateInDiffEditor`: the cursor goes to the next change's first line, wrapping around (diffNavigator).
    fn navigate_diff(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(changes) = self.editors.active_diff().and_then(|diff| diff.diff.as_ref()).map(|diff| diff.diff.changes.iter().map(|change| change.modified.start - 1).collect::<Vec<_>>()) else { return };
        if changes.is_empty() {
            return;
        }
        let viewport = self.editors.viewport;
        let editor = self.editors.active_diff_modified_mut().expect("the diff editor's modified model");
        let line = editor.selection().head.line;
        let target = match next {
            true => changes.iter().copied().find(|&start| start > line).unwrap_or(changes[0]),
            false => changes.iter().rev().copied().find(|&start| start < line).unwrap_or(*changes.last().expect("not empty")),
        };
        let target = target.min(editor.document().lines.len() - 1);
        editor.move_to(Position::new(target, 0), false);
        editor.reveal_range(Position::new(target, 0), Position::new(target, 0), VerticalReveal::CenterIfOutsideViewport, viewport);
        cx.notify();
    }

    /// The diff editor below the breadcrumbs: side by side the original pane, its sash and the modified code editor,
    /// inline the modified code editor alone, then the diff overview ruler.
    pub(in crate::workbench) fn diff_editor_body(&self, input: &DiffInput, modified: &OpenEditor, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let part_width = self.editors.diff_part_width.clone();
        let measure = canvas(move |bounds, _, _| part_width.set(f32::from(bounds.size.width)), |_, _, _, _| {}).absolute().inset_0();
        let mut body = div().flex_1().min_h_0().relative().flex().child(measure);
        let original = input.original_editor.as_ref().or_else(|| self.editors.model(&input.original.scheme, &input.original.path));
        let gutter_width = self.diff_gutter_width(input);
        let split = self.diff_split(input);
        if !input.inline_now
            && let Some(original) = input.original_editor.as_ref()
        {
            // diffEditorWidget.ts: the gutter is taken from the original editor.
            body = body.child(div().w(px(split.left - gutter_width)).flex_none().relative().flex().flex_col().children(self.code_editor_area(original, window, cx)));
            if gutter_width > 0. {
                body = body.child(self.diff_gutter(input, modified, cx));
            }
        } else {
            if gutter_width > 0. {
                body = body.child(self.diff_gutter(input, modified, cx));
            }
            if let Some(original) = original
                && self.setting("diffEditor.hideOriginalLineNumbers") != json!(true)
            {
                // diffEditorWidget.ts: inline, the original editor shows up to its decorations, its line numbers
                // (no glyph margin: `_adjustOptionsForLeftHandSide`).
                let metrics = EditorMetrics::measure(window, self.editor_font(original, window), original.document().lines.len(), LineNumbers::On);
                let width = metrics.line_numbers_width.max(5.);
                body = body.child(self.original_pane(input, original, modified, window, cx).w(px(width)).flex_none());
            }
        }
        let shadow = self.theme.color("scrollbar.shadow");
        // style.css `.side-by-side .editor.modified`: the shadow and border the modified editor casts on the original; modernUI
        // shadows.css draws the border in surface.border.
        let border = self.color("surface.border");
        let modified_pane = div()
            .flex_1()
            .min_w_0()
            .relative()
            .flex()
            .flex_col()
            .when(!input.inline_now, |pane| pane.border_l_1().border_color(border))
            .children(self.code_editor_area(modified, window, cx))
            .when(!input.inline_now, |pane| pane.when_some(shadow, |pane, shadow| pane.child(div().absolute().top_0().bottom_0().left(px(-6.)).w(px(6.)).child(side_shadow(shadow)))));
        // testResultsOutput.ts `diffEditorOptions`: `renderOverviewRuler: false`.
        body.child(modified_pane)
            .when(!input.embedded, |body| body.child(self.diff_overview(input, modified, cx).w(px(DIFF_OVERVIEW_WIDTH)).flex_none().h_full()))
            .when(!input.inline_now, |body| {
                let gutter_sash = (gutter_width > 0.).then(|| self.diff_sash(SashEdge::Gutter, split.left - gutter_width, split.clone(), cx));
                let drag = self.diff_sash_drag(split.width, cx);
                body.child(self.diff_sash(SashEdge::Split, split.left, split, cx)).children(gutter_sash).children(drag)
            })
    }

    /// Side by side, where the sash splits the width left of the overview ruler (diffEditorWidget.ts `_sashLayout`).
    fn diff_split(&self, input: &DiffInput) -> DiffSplit {
        let width = self.editors.diff_part_width.get() - if input.embedded { 0. } else { DIFF_OVERVIEW_WIDTH };
        let ratio = self.editors.diff_split_ratio.clone();
        DiffSplit { left: crate::diff_editor::sash_left(ratio.get(), width), width, ratio }
    }

    /// The diff side editor without the focus, for its floating comment widgets: the original side by side
    /// (commentsController.ts `isEditorInlineOriginal` leaves the inline one out), or the modified one.
    pub(in crate::workbench) fn diff_unfocused_floating_host(&self) -> Option<FloatingHost> {
        let input = self.editors.active_diff()?;
        let editor = match input.original_focused {
            true => self.editors.diff_modified(input)?,
            false => input.original_editor.as_ref().filter(|_| !input.inline_now)?,
        };
        Some(FloatingHost::of(editor, self.code_editor_viewport(editor.model_id)))
    }

    /// A diff side's `lineDecorationsWidth` (`base`), with the comment lane when its model has threads or
    /// commenting ranges.
    pub(super) fn diff_side_decorations_width(&self, editor: &OpenEditor, base: f32) -> f32 {
        let reserved = if self.editor_has_comment_threads(editor) { super::comment_glyph::reserved_width(false) } else { 0. };
        base + reserved
    }

    /// Inline, the original editor up to its decorations (diffEditorWidget.ts): its line numbers scrolled with the
    /// modified editor, beside the deleted lines that editor shows in its view zones.
    fn original_pane(&self, input: &DiffInput, original: &OpenEditor, modified: &OpenEditor, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut metrics = EditorMetrics::measure(window, self.editor_font(original, window), original.document().lines.len(), LineNumbers::On);
        let line_height = metrics.line_height;
        metrics.decorations_width = diff_decorations_width(metrics.char_width);
        let content_left = metrics.line_numbers_width + metrics.decorations_width;
        let zones: Vec<&DiffZone> = input.zones.iter().filter(|zone| zone.side == ZoneSide::Original).collect();
        let scroll_top = modified.scroll.top;
        let height = self.editors.viewport.height;
        // The pane is the original editor's margin: its zones do not scroll sideways.
        let mut rows = Vec::new();
        let mut top = self.editors.viewport.top_whitespace;
        for zone in zones.iter().filter(|zone| zone.after_line == 0) {
            rows.push(self.diff_zone_view(zone, line_height, content_left, 0.).absolute().top(px(top - scroll_top)).left_0().right_0());
            top += zone.height;
        }
        // hideUnchangedRegionsFeature.ts: the original editor's hidden areas, each with its placeholder above.
        let hidden: Vec<(LineRange, usize)> = input.unchanged.iter().enumerate().filter(|(_, region)| !region.is_fully_revealed()).map(|(index, region)| (region.hidden_original(), index)).collect();
        let mut index = 0;
        while index < original.document().lines.len() {
            if top > scroll_top + height {
                break;
            }
            if let Some((range, region)) = hidden.iter().find(|(range, _)| range.start == index + 1) {
                if top + PLACEHOLDER_HEIGHT >= scroll_top {
                    rows.push(self.unchanged_placeholder(input, *region, ZoneSide::Original, content_left, true, cx).absolute().top(px(top - scroll_top)).left_0().right_0());
                }
                top += PLACEHOLDER_HEIGHT;
                index = range.end - 1;
                continue;
            }
            let zones_below: f32 = zones.iter().filter(|zone| zone.after_line == index + 1).map(|zone| zone.height).sum();
            if top + line_height + zones_below >= scroll_top {
                rows.push(self.original_line_number(input.diff.as_ref().map(|computed| &computed.diff), original, index, metrics).absolute().top(px(top - scroll_top)).left_0().right_0());
                let mut zone_top = top + line_height;
                for zone in zones.iter().filter(|zone| zone.after_line == index + 1) {
                    rows.push(self.diff_zone_view(zone, line_height, content_left, 0.).absolute().top(px(zone_top - scroll_top)).left_0().right_0());
                    zone_top += zone.height;
                }
            }
            top += line_height + zones_below;
            index += 1;
        }
        div()
            .h_full()
            .relative()
            .overflow_hidden()
            .font_family(metrics.font_family)
            .font_fallbacks(metrics.font_fallbacks)
            .font_weight(metrics.font_weight)
            .font_features(self.editor_option(original, &crate::workbench::editor_options::FONT_LIGATURES))
            .text_size(px(metrics.font_size))
            .line_height(px(line_height))
            .bg(self.color("editor.background"))
            .text_color(self.color("editor.foreground"))
            .children(rows)
    }

    /// One line number of the inline original editor, over the `gutter-delete` margin of a removed line.
    pub(super) fn original_line_number(&self, diff: Option<&LinesDiff>, original: &OpenEditor, index: usize, metrics: EditorMetrics) -> Div {
        let removed = diff_change(diff, ZoneSide::Original, index).is_some();
        // lineNumbers.ts: the original editor's own cursor line is `active-line-number`, focused or not.
        let number_color = if original.selection().head.line == index { "editorLineNumber.activeForeground" } else { "editorLineNumber.foreground" };
        div()
            .h(px(metrics.line_height))
            .flex()
            .when(removed, |row| row.children(self.margin_background(ZoneSide::Original, metrics.line_numbers_width + metrics.decorations_width)))
            .child(div().w(px(metrics.line_numbers_width)).flex_none().flex().justify_end().whitespace_nowrap().text_color(self.color(number_color)).child((index + 1).to_string()))
    }

    /// A zone's view: the diagonal fill, or the inline view's deleted lines.
    fn diff_zone_view(&self, zone: &DiffZone, line_height: f32, content_left: f32, scroll_left: f32) -> Div {
        let height = zone.height;
        match &zone.content {
            ZoneContent::Fill => {
                let color = self.theme.color("diffEditor.diagonalFill");
                div().h(px(height)).relative().children(color.map(|color| diagonal_fill(color).absolute().top_0().bottom_0().right_0().left(px(content_left))))
            }
            ZoneContent::Deleted { original: lines, change } => {
                let Some(input) = self.editors.active_diff() else { return div() };
                let (Some(original), Some(computed)) = (self.editors.model(&input.original.scheme, &input.original.path), input.diff.as_ref()) else { return div() };
                self.deleted_lines(original, *lines, &computed.diff.changes[*change], self.diff_render_indicators(), line_height, content_left, scroll_left)
            }
        }
    }

    /// A view zone of a diff side's code editor: a diff zone's view, an unchanged region's placeholder, a test
    /// result's Expected or Actual title, else empty whitespace.
    pub(super) fn view_zone_body(&self, editor: &OpenEditor, id: u32, height: f32, content_left: f32, cx: &mut Context<Self>) -> Div {
        if let Some(deleted) = self.quick_diff_deleted_zone(editor, id, content_left) {
            return deleted.flex_none();
        }
        let Some((input, side)) = self.diff_side_of(editor) else {
            return div().flex_none().h(px(height));
        };
        let (placed_unchanged, placed_zones) = match side {
            ZoneSide::Modified => (&input.placed_unchanged, &input.placed_zones),
            ZoneSide::Original => (&input.placed_original_unchanged, &input.placed_original_zones),
        };
        if let Some((_, region)) = placed_unchanged.iter().find(|placed| placed.0 == id) {
            return self.unchanged_placeholder(input, *region, side, content_left, false, cx);
        }
        match placed_zones.iter().find(|placed| placed.0 == id) {
            Some((_, zone)) => self.diff_zone_view(zone, self.editors.viewport.line_height, content_left, editor.scroll.left).flex_none(),
            None => self.testing_diff_lens(editor, id, height, content_left).unwrap_or_else(|| div().h(px(height))).flex_none(),
        }
    }

    /// diffEditorViewZones.ts: the alignment fills of `editor`'s side are `suppressMouseDown` zones, its deleted lines not.
    pub(super) fn suppresses_mouse_down(&self, editor: &OpenEditor, id: u32) -> bool {
        if let Some((index, side)) = self.editors.multi_diff_side(editor.model_id) {
            // Side by side, a file side's placed zones are fills; inline, the modified side's are its deleted lines.
            let file = &self.editors.active_multi_diff().expect("a multi diff side is of the active one").files[index];
            let placed = if side == ZoneSide::Original { &file.placed_zones.0 } else { &file.placed_zones.1 };
            return self.diff_side_by_side() && placed.contains(&id);
        }
        let Some((input, side)) = self.diff_side_of(editor) else {
            return false;
        };
        let placed_zones = match side {
            ZoneSide::Modified => &input.placed_zones,
            ZoneSide::Original => &input.placed_original_zones,
        };
        placed_zones.iter().any(|(placed, zone)| *placed == id && zone.content == ZoneContent::Fill)
    }

    /// inlineDiffDeletedCodeMargin.ts and renderLines.ts: the original's deleted lines with their margin and signs.
    /// viewZones.ts puts a zone's `domNode` in the lines content, which viewLines.ts moves by the scroll left
    /// (`_linesContent.setLeft`), and its `marginDomNode` in the margin: the text and its character backgrounds move
    /// by `scroll_left`, the scroll of the editor that shows the zone, the margin and the sign stay.
    #[allow(clippy::too_many_arguments, reason = "the lines and where the editor that shows them draws and scrolls")]
    pub(super) fn deleted_lines(&self, original: &OpenEditor, lines: LineRange, change: &diff::LineRangeMapping, indicators: bool, line_height: f32, content_left: f32, scroll_left: f32) -> Div {
        let tab_size = original.document().indentation.tab_size;
        let colorization = self.bracket_pair_colorization(original);
        let char_width = self.editors.viewport.char_width;
        let mut block = div().h(px(lines.len() as f32 * line_height)).relative();
        for (row, line_number) in (lines.start..lines.end).enumerate() {
            let text_len = {
                let document = original.document();
                let Some(text) = document.lines.get(line_number - 1) else { break };
                text.chars().count()
            };
            let mut scrolled = div().absolute().top_0().bottom_0().right_0().left(px(-scroll_left));
            if !change.modified.is_empty() {
                let layout = original.model_text_layout(line_number - 1);
                scrolled = scrolled.children(
                    char_ranges_with(change, ZoneSide::Original, line_number, text_len, char_width, false, |column| layout.text_x_at(column))
                        .into_iter()
                        .map(|(left, width)| self.char_background(ZoneSide::Original, left, width)),
                );
            }
            let text = &original.document().lines[line_number - 1];
            let highlights = original.document().tokens.highlights(&self.theme, &self.languages, &original.document().lines, line_number - 1, tab_size, colorization);
            scrolled = scrolled.child(div().debug_selector(move || format!("diff-deleted-line-{line_number}")).absolute().top_0().left_0().whitespace_nowrap().child(StyledText::new(expand_tabs(text, tab_size)).with_highlights(highlights)));
            let content = div().absolute().top_0().bottom_0().right_0().left(px(content_left)).overflow_hidden().children(self.line_background(ZoneSide::Original)).child(scrolled);
            let metrics = EditorMetrics { font_family: super::EDITOR_FONT, font_fallbacks: None, font_weight: gpui::FontWeight::NORMAL, font_size: 0., line_height, char_width, line_numbers: LineNumbers::Off, line_numbers_width: 0., decorations_width: 0., glyph_margin: true };
            let sign_left = content_left - diff_decorations_width(char_width);
            block = block.child(
                div()
                    .absolute()
                    .top(px(row as f32 * line_height))
                    .left_0()
                    .right_0()
                    .h(px(line_height))
                    .children(self.margin_background(ZoneSide::Original, content_left))
                    .when(indicators, |line| line.child(div().absolute().top_0().left(px(sign_left)).child(self.diff_sign(ZoneSide::Original, metrics))))
                    .child(content),
            );
        }
        block
    }

    /// A diff side editor's line and character decorations of the active diff (`line-insert`, `char-insert`,
    /// `line-delete`, `char-delete`).
    pub(super) fn diff_line_decorations(&self, editor: &OpenEditor, index: usize, char_width: f32, scroll_left: f32) -> Vec<Div> {
        let Some((diff, unchanged, side)) = self.diff_lines_of(editor) else { return Vec::new() };
        let Some(change) = diff_change(diff, side, index) else {
            return self.unchanged_line_background(unchanged, side, index + 1).map(|line| line.left(px(scroll_left))).into_iter().collect();
        };
        let line_len = editor.document().lines[index].chars().count();
        let mut decorations: Vec<Div> = self.line_background(side).into_iter().map(|line| line.left(px(scroll_left))).collect();
        let other_side = if side == ZoneSide::Modified { &change.original } else { &change.modified };
        if !other_side.is_empty() {
            let layout = editor.model_text_layout(index);
            for (left, width) in char_ranges_with(change, side, index + 1, line_len, char_width, true, |column| layout.text_x_at(column)) {
                decorations.push(self.char_background(side, left, width));
            }
        }
        decorations
    }

    /// A diff side editor's margin of a changed line: `gutter-insert` and the `+` sign, `gutter-delete` and the `-`.
    pub(super) fn diff_margin(&self, editor: &OpenEditor, index: usize, metrics: EditorMetrics) -> Vec<Div> {
        let Some((diff, _, side)) = self.diff_lines_of(editor) else { return Vec::new() };
        if diff_change(diff, side, index).is_none() {
            return Vec::new();
        }
        let mut margin: Vec<Div> = self.margin_background(side, metrics.content_left()).into_iter().collect();
        // quickDiffWidget.ts `_fillBody`: `renderIndicators: false`.
        if self.diff_render_indicators() && self.quick_diff_editor_diff(editor).is_none() {
            margin.push(div().absolute().top_0().left(px(metrics.glyph_margin_width() + metrics.line_numbers_width)).child(self.diff_sign(side, metrics)));
        }
        margin
    }

    /// The active diff and the side `editor` shows: its modified model, or its original editor side by side.
    fn diff_side_of(&self, editor: &OpenEditor) -> Option<(&DiffInput, ZoneSide)> {
        let input = self.editors.active_diff()?;
        if editor.document().is(&input.modified.scheme, &input.modified.path) {
            return Some((input, ZoneSide::Modified));
        }
        input.original_editor.as_ref().filter(|original| original.model_id == editor.model_id).map(|_| (input, ZoneSide::Original))
    }

    /// The diff, unchanged regions and side `editor` shows: of the active diff, of its file in the multi diff editor,
    /// or of the quick diff peek's embedded editor.
    fn diff_lines_of(&self, editor: &OpenEditor) -> Option<(Option<&LinesDiff>, &[UnchangedRegion], ZoneSide)> {
        if let Some((input, side)) = self.diff_side_of(editor) {
            return Some((input.diff.as_ref().map(|computed| &computed.diff), &input.unchanged, side));
        }
        if let Some(diff) = self.quick_diff_editor_diff(editor) {
            return Some((Some(diff), &[], ZoneSide::Modified));
        }
        let (index, side) = self.editors.multi_diff_side(editor.model_id)?;
        let file = &self.editors.active_multi_diff()?.files[index];
        Some((file.diff.as_ref().map(|computed| &computed.diff), &file.unchanged, side))
    }

    pub(super) fn diff_render_indicators(&self) -> bool {
        self.setting("diffEditor.renderIndicators") != json!(false)
    }

    /// style.css `.line-insert`, `.line-delete`: the whole line, with the text border in high contrast (dashed).
    pub(in crate::workbench) fn line_background(&self, side: ZoneSide) -> Option<Div> {
        let (line, text, border) = match side {
            ZoneSide::Modified => ("diffEditor.insertedLineBackground", "diffEditor.insertedTextBackground", "diffEditor.insertedTextBorder"),
            ZoneSide::Original => ("diffEditor.removedLineBackground", "diffEditor.removedTextBackground", "diffEditor.removedTextBorder"),
        };
        let background = self.theme.color(line).or_else(|| self.theme.color(text));
        let border = self.theme.color(border);
        if background.is_none() && border.is_none() {
            return None;
        }
        let mut decoration = div().absolute().inset_0();
        if let Some(background) = background {
            decoration = decoration.bg(background);
        }
        if let Some(border) = border {
            decoration = decoration.border_1().border_dashed().border_color(border);
        }
        Some(decoration)
    }

    /// style.css `.char-insert`, `.char-delete`.
    pub(super) fn char_background(&self, side: ZoneSide, left: f32, width: f32) -> Div {
        let (text, border) = match side {
            ZoneSide::Modified => ("diffEditor.insertedTextBackground", "diffEditor.insertedTextBorder"),
            ZoneSide::Original => ("diffEditor.removedTextBackground", "diffEditor.removedTextBorder"),
        };
        let mut decoration = div().absolute().top_0().h_full().left(px(left));
        decoration = if width.is_infinite() { decoration.right_0() } else { decoration.w(px(width)) };
        if let Some(background) = self.theme.color(text) {
            decoration = decoration.bg(background);
        }
        if let Some(border) = self.theme.color(border) {
            decoration = decoration.border_1().border_dashed().border_color(border);
        }
        decoration
    }

    /// style.css `.gutter-insert`, `.gutter-delete`: the margin of a changed line.
    pub(super) fn margin_background(&self, side: ZoneSide, width: f32) -> Option<Div> {
        // style.css `var(--gutter, var(--line), var(--text))`: the fallback "line, text" is no color, so only the
        // gutter key paints.
        let key = match side {
            ZoneSide::Modified => "diffEditorGutter.insertedLineBackground",
            ZoneSide::Original => "diffEditorGutter.removedLineBackground",
        };
        let color = self.theme.color(key)?;
        Some(div().absolute().top_0().left_0().h_full().w(px(width)).bg(color))
    }

    /// `insert-sign codicon-diff-insert`, `delete-sign codicon-diff-remove`: 11px at 0.7 opacity (1 in high contrast).
    pub(super) fn diff_sign(&self, side: ZoneSide, metrics: EditorMetrics) -> Div {
        let name = if side == ZoneSide::Modified { "add" } else { "remove" };
        let opacity = if self.theme.kind.is_high_contrast() { 1. } else { 0.7 };
        // style.css: `display: flex; align-items: center` puts the glyph at the left of its lane, centered in the line.
        div().h(px(metrics.line_height)).flex().items_center().child(self.icon(name, 11., 11., self.color("editor.foreground"))).opacity(opacity)
    }

    /// overviewRulerFeature.ts: the original's removed lines in the left lane, the modified's inserted ones in the
    /// right, over the modified editor's scroll height, and the viewport as a slider (`.diffViewport`).
    fn diff_overview(&self, input: &DiffInput, modified: &OpenEditor, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let viewport = self.editors.viewport;
        let scrollbar = modified.vertical_scrollbar(viewport);
        let scroll_height = modified.scroll_height(viewport).max(1.);
        let mut zones = Vec::new();
        let insert = self.theme.color("diffEditorOverview.insertedForeground").or_else(|| self.theme.color("diffEditor.insertedTextBackground").map(twice_as_opaque));
        let remove = self.theme.color("diffEditorOverview.removedForeground").or_else(|| self.theme.color("diffEditor.removedTextBackground").map(twice_as_opaque));
        let line_tops = self.aligned_line_tops(input, modified);
        let line_height = viewport.line_height;
        // overviewRulerFeature.ts `createZones` passes the line count: a zone is its lines tall, without view zones.
        for change in input.diff.as_ref().map_or(&[][..], |diff| &diff.diff.changes[..]) {
            if let (Some(color), false) = (remove, change.original.is_empty()) {
                let top = line_tops.original(change.original.start);
                zones.push((0., top, top + change.original.len() as f32 * line_height, color));
            }
            if let (Some(color), false) = (insert, change.modified.is_empty()) {
                let top = line_tops.modified(change.modified.start);
                zones.push((ONE_OVERVIEW_WIDTH, top, top + change.modified.len() as f32 * line_height, color));
            }
        }
        // style.css: `.vs .diffOverview` 3% black, `.vs-dark` 1% white; high contrast none.
        let background = match self.theme.kind {
            crate::theme::ThemeKind::Light => Some(gpui::rgba(0x00000008)),
            crate::theme::ThemeKind::Dark => Some(gpui::rgba(0xffffff03)),
            _ => None,
        };
        let slider = self.theme.color("scrollbarSlider.background");
        let (workbench, group) = (cx.entity(), self.editors.id);
        div()
            .id("diff-overview")
            .debug_selector(|| "diff-overview".into())
            .relative()
            .when_some(background, |ruler, background| ruler.bg(background))
            .on_scroll(cx.listener(|workbench, event: &ScrollEvent, window, cx| workbench.editor_wheel(event, window, cx)))
            .on_pinch(self.editor_pinch(modified.model_id, cx))
            .child(
                canvas(
                    |bounds, window, _| (window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal), crate::workbench::edge_scrollbar::at_window_edge(bounds, window)),
                    move |bounds, (hitbox, at_edge), window, cx| {
                        // edgeScrollbar.ts: at the window's edge the ruler hands the modified editor's scrollbar a press.
                        let edge = at_edge.then(|| (bounds, hitbox.clone(), scrollbar));
                        workbench.update(cx, |workbench, _| workbench.note_edge_track(crate::workbench::edge_scrollbar::EdgeTarget::DiffOverview(group), edge));
                        // overviewRulerFeature.ts: a pointer down on the ruler is `delegateVerticalScrollbarPointerDown` of
                        // the modified editor, so a press on the track jumps there and one on the viewport slider drags it.
                        window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, window, cx| {
                            if phase != gpui::DispatchPhase::Bubble || event.button != gpui::MouseButton::Left || !scrollbar.needed || !hitbox.is_hovered(window) {
                                return;
                            }
                            cx.stop_propagation();
                            workbench.update(cx, |workbench, cx| {
                                if group != workbench.editors.id {
                                    workbench.focus_group(group, window, cx);
                                }
                                workbench.press_scrollbar(gpui::Axis::Vertical, f32::from(event.position.y - bounds.top()), f32::from(event.position.y), cx);
                            });
                        });
                        let height = f32::from(bounds.size.height);
                        for (left, top, bottom, color) in &zones {
                            let (top, bottom) = (top / scroll_height * height, (bottom / scroll_height * height).max(top / scroll_height * height + 2.));
                            window.paint_quad(fill(gpui::Bounds::new(bounds.origin + point(px(*left), px(top)), size(px(ONE_OVERVIEW_WIDTH), px(bottom - top))), *color));
                        }
                        if let Some(slider) = slider.filter(|_| scrollbar.needed) {
                            let slider_bounds = gpui::Bounds::new(bounds.origin + point(px(0.), px(scrollbar.slider_position)), size(bounds.size.width, px(scrollbar.slider_size)));
                            window.paint_quad(fill(slider_bounds, slider));
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
    }

    /// Where lines start in the aligned layout both editors share.
    fn aligned_line_tops<'a>(&self, input: &DiffInput, modified: &'a OpenEditor) -> LineTops<'a, impl Fn(usize) -> f32 + use<>> {
        let mut original_zones: Vec<(usize, f32)> = input.zones.iter().filter(|zone| zone.side == ZoneSide::Original).map(|zone| (zone.after_line, zone.height)).collect();
        if !input.inline_now
            && let Some(original) = self.editors.model(&input.original.scheme, &input.original.path)
        {
            original_zones.extend(original.view_zones_after_lines());
        }
        LineTops { line_height: self.editors.viewport.line_height, original_zones: ZoneHeights::new(original_zones), editor: modified, modified_top: modified.line_tops(self.editors.viewport), modified_lines: modified.document().lines.len() }
    }
}

struct LineTops<'a, F> {
    line_height: f32,
    original_zones: ZoneHeights,
    editor: &'a OpenEditor,
    modified_top: F,
    modified_lines: usize,
}

impl<F: Fn(usize) -> f32> LineTops<'_, F> {
    /// The top of 1-based original line `line` (one past the end for the end of the model).
    fn original(&self, line: usize) -> f32 {
        (line - 1) as f32 * self.line_height + self.original_zones.up_to(line - 1)
    }

    fn modified(&self, line: usize) -> f32 {
        let view_line = self.editor.view_line((line - 1).min(self.modified_lines.saturating_sub(1)));
        (self.modified_top)(view_line) + if line - 1 >= self.modified_lines { self.line_height } else { 0. }
    }
}

/// diffEditorViewZones.ts and hideUnchangedRegionsFeature.ts: side by side the original editor takes its side's
/// zones and hides its side of the collapsed regions, each with its placeholder above, as the modified one does.
fn place_original_zones(input: &mut DiffInput) {
    let Some(original) = input.original_editor.as_mut() else { return };
    for zone in input.zones.iter().filter(|zone| zone.side == ZoneSide::Original) {
        let anchor = zone.after_line.checked_sub(1).map(|line| Position::new(line, 0));
        let id = original.add_view_zone(anchor, zone.height);
        input.placed_original_zones.push((id, zone.clone()));
    }
    original.folding.set_hidden_areas(input.unchanged.iter().filter(|region| !region.is_fully_revealed()).map(|region| zero_based(region.hidden_original())).collect());
    for (index, region) in input.unchanged.iter().enumerate().filter(|(_, region)| !region.is_fully_revealed()) {
        let after_line = region.hidden_original().start - 1;
        let anchor = after_line.checked_sub(1).map(|line| Position::new(line, 0));
        let id = original.add_view_zone(anchor, PLACEHOLDER_HEIGHT);
        input.placed_original_unchanged.push((id, index));
    }
}

/// `mapToOtherSide`: the code editor of the side without the focus and, once the diff is computed, the focused
/// side's selection on it.
fn other_diff_side(original: Option<&OpenEditor>, modified: Option<&OpenEditor>, original_focused: bool, diff: Option<&ComputedDiff>) -> Option<(u32, Option<crate::editor::Selection>)> {
    let (source, destination) = if original_focused { (original?, modified?) } else { (modified?, original?) };
    let selection = diff.map(|diff| {
        let mappings: Vec<_> = if original_focused { diff.diff.changes.clone() } else { diff.diff.changes.iter().map(diff::LineRangeMapping::flip).collect() };
        crate::diff_editor::map_to_other_side(source.selection(), &mappings)
    });
    Some((destination.model_id, selection))
}

/// The change 0-based line `index` of `side` is in.
fn diff_change(diff: Option<&LinesDiff>, side: ZoneSide, index: usize) -> Option<&diff::LineRangeMapping> {
    let changes = &diff?.changes;
    changes.iter().find(|change| if side == ZoneSide::Modified { change.modified.contains(index + 1) } else { change.original.contains(index + 1) })
}

/// `Color.transparent(2)`: twice the alpha.
fn twice_as_opaque(color: Rgba) -> Rgba {
    Rgba { a: (color.a * 2.).min(1.), ..color }
}

/// The character ranges of `change` on 1-based `line_number` of one side, as (left, width) in pixels; a range
/// reaching past the line's end fills to the line break (`shouldFillLineOnLineBreak`), an empty one is 3px wide
/// (`diff-range-empty`).
/// The left and width of each inner change on a line; `f32::INFINITY` is `width: 100%`. `fill_line_break`: a model
/// decoration's `shouldFillLineOnLineBreak` (diffAddDecoration, diffDeleteDecoration), the line filled to its end
/// where the change goes on; without it (an inline decoration of the inline view's deleted lines) the change
/// covers only the line's text, and nothing on an empty line (viewLineRenderer.ts).
#[cfg(test)]
pub(super) fn char_ranges(change: &diff::LineRangeMapping, side: ZoneSide, line_number: usize, text: &str, tab_size: usize, char_width: f32, fill_line_break: bool) -> Vec<(f32, f32)> {
    let layout = crate::editor::injected_text::LineLayout::new(text, tab_size, []);
    char_ranges_with(change, side, line_number, text.chars().count(), char_width, fill_line_break, |column| layout.text_x_at(column))
}

pub(super) fn char_ranges_with(change: &diff::LineRangeMapping, side: ZoneSide, line_number: usize, line_length: usize, char_width: f32, fill_line_break: bool, x_at: impl Fn(usize) -> f32) -> Vec<(f32, f32)> {
    if !fill_line_break && line_length == 0 {
        return Vec::new();
    }
    let x = |column: usize| x_at(column.min(line_length)) * char_width;
    let mut ranges = Vec::new();
    for inner in change.inner_changes.iter().flatten() {
        let range = if side == ZoneSide::Modified { inner.modified } else { inner.original };
        if range.start.line > line_number || range.end.line < line_number {
            continue;
        }
        let start = if range.start.line == line_number { range.start.column - 1 } else { 0 };
        let continues = range.end.line != line_number;
        let end = if continues { line_length } else { range.end.column - 1 };
        let left = x(start);
        let width = if continues && fill_line_break { f32::INFINITY } else { x(end) - left };
        if range.is_empty() {
            ranges.push((left, 3.));
        } else if width > 0. {
            ranges.push((left, width));
        }
    }
    ranges
}

/// style.css `.diagonal-fill`: a -45deg stripe pattern in 8px tiles, 2px wide stripes every 4px.
pub(super) fn diagonal_fill(color: Rgba) -> gpui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
            let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                let mut x = -height - (left.rem_euclid(4.));
                while x < width {
                    let mut path = PathBuilder::fill();
                    path.move_to(point(px(left + x), px(top + height)));
                    path.line_to(point(px(left + x + 2.), px(top + height)));
                    path.line_to(point(px(left + x + 2. + height), px(top)));
                    path.line_to(point(px(left + x + height), px(top)));
                    path.close();
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                    x += 4.;
                }
            });
        },
    )
}

/// The 6px box-shadow `-6px 0 5px -5px` of the modified editor over the original's right edge.
fn side_shadow(color: Rgba) -> gpui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for step in 0..6 {
                let alpha = color.a * (1. - step as f32 / 6.) * 0.5;
                let x = bounds.origin.x + bounds.size.width - px(step as f32 + 1.);
                window.paint_quad(fill(gpui::Bounds::new(point(x, bounds.origin.y), size(px(1.), bounds.size.height)), Rgba { a: alpha, ..color }));
            }
        },
    )
}

fn sync_diff_axis(original: f32, modified: f32, synced_original: f32, synced_modified: f32, original_focused: bool) -> (f32, f32) {
    match (original != synced_original, modified != synced_modified) {
        (true, false) => (original, original),
        (false, true) => (modified, modified),
        (true, true) => if original_focused { (original, original) } else { (modified, modified) },
        (false, false) => (original, modified),
    }
}

fn apply_diff_scroll(editor: &mut OpenEditor, top: f32, left: f32, viewport: crate::editor::Viewport) {
    if viewport.width > 0. && viewport.height > 0. {
        editor.set_scroll(top, left, viewport);
    } else {
        editor.scroll = crate::editor::Scroll { top, left };
    }
}

#[cfg(test)]
mod tests;
