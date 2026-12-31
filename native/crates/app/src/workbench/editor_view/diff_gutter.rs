//! The diff editor's gutter (gutterFeature.ts): a 35px column with a toolbar per change, the built-in Revert Block
//! and the `diffEditor/gutter/hunk` actions of extensions (git's Stage Block), shown for the change at the cursor
//! and for every change while the pointer is over the column. The text diff editor and each multi diff file have one.

use std::rc::Rc;

use gpui::{Bounds, Context, Div, MouseButton, MouseDownEvent, Pixels, SharedString, div, prelude::*, px};
use serde_json::{Value, json};

use super::Workbench;
use crate::diff_editor::{DiffInput, Side};
use crate::editor::{EditReason, OpenEditor, Position};
use crate::menus::{MenuAction, MenuId, menu_actions};
use crate::workbench::host_requests::uri_parts;
use crate::workbench::hover::{HoverContent, HoverOptions};

/// gutterFeature.ts `width`.
pub(super) const GUTTER_WIDTH: f32 = 35.;
/// actionbar.css: a 16px codicon with `padding: 1px 2px`.
const BUTTON_HEIGHT: f32 = 18.;
const REVERT: &str = "diffEditor.revert";

/// One toolbar action: the command, its icon, its title.
#[derive(Clone)]
pub(super) struct HunkAction {
    command: String,
    icon: String,
    title: String,
}

/// One change's place in a gutter: its top and height in the gutter and whether it shows without the pointer over
/// the gutter (the cursor is in it).
pub(super) struct GutterItem {
    pub(super) top: f32,
    pub(super) height: f32,
    pub(super) show_always: bool,
}

/// `ActionRunnerWithContext`: a toolbar's context, which holds the whole original, is made when an action runs. `None`
/// after an edit until its diff is there: the ranges until then only follow the edit.
pub(super) type HunkContext = Rc<dyn Fn(&Workbench) -> Option<Value>>;

impl Workbench {
    pub(in crate::workbench) fn register_diff_gutter_commands(&mut self) {
        self.commands.register(REVERT, |workbench, args, _, cx| {
            let Some(context) = args.first() else { return crate::commands::Outcome::done() };
            let Some((original, modified)) = line_range(&context["mapping"]["original"]).zip(line_range(&context["mapping"]["modified"])) else {
                return crate::commands::Outcome::done();
            };
            // diffEditorWidget.ts `revertRangeMappings`: a selection's mapping reverts only its inner changes.
            let inner = match context["mapping"]["innerChanges"].as_array() {
                Some(changes) => match changes.iter().map(range_mapping).collect::<Option<Vec<_>>>() {
                    Some(changes) => Some(changes),
                    None => return crate::commands::Outcome::done(),
                },
                None => None,
            };
            workbench.revert_block(&context["originalUri"], &context["modifiedUri"], original, modified, inner, cx)
        });
    }

    /// gutterFeature.ts `width`: 35px while the hunk toolbar has actions and `diffEditor.renderGutterMenu` is on.
    pub(super) fn gutter_width(&self, actions: &[HunkAction]) -> f32 {
        let shown = self.setting("diffEditor.renderGutterMenu") != json!(false) && !actions.is_empty();
        if shown { GUTTER_WIDTH } else { 0. }
    }

    pub(super) fn diff_gutter_width(&self, input: &DiffInput) -> f32 {
        self.gutter_width(&self.diff_hunk_actions(input, MenuId::DiffEditorHunkToolbar))
    }

    fn diff_hunk_actions(&self, input: &DiffInput, menu: MenuId) -> Vec<HunkAction> {
        let mut context = crate::contextkey::KeyContext::default();
        self.insert_diff_editor_context(&mut context);
        self.hunk_actions(menu, Some(&input.modified), input.inline_now, &context)
    }

    /// `menu` (`MenuId.DiffEditorHunkToolbar` or `DiffEditorSelectionToolbar`) in a diff editor's `context`: Revert
    /// Block or Revert Selection where the modified side is writable (diffEditor.contribution.ts, an arrow side by side
    /// and a discard icon inline), then the extensions' `primary` items. A missing modified side is an empty read-only
    /// model (multiDiffEditorInput.ts `getReadonlyConfiguration`).
    pub(super) fn hunk_actions(&self, menu: MenuId, modified: Option<&Side>, inline: bool, context: &crate::contextkey::KeyContext) -> Vec<HunkAction> {
        let mut actions = Vec::new();
        if modified.is_some_and(|modified| self.readonly(&modified.scheme, &modified.path).is_none()) {
            let icon = if inline { "discard" } else { "arrow-right" };
            let title = if menu == MenuId::DiffEditorSelectionToolbar { crate::nls::localize_key(Some("vs/editor/browser/widget/diffEditor/diffEditor.contribution#revertSelection"), "Revert Selection") } else { crate::nls::localize_key(Some("vs/editor/browser/widget/diffEditor/diffEditor.contribution#revertHunk"), "Revert Block") };
            actions.push(HunkAction { command: REVERT.into(), icon: icon.into(), title: title.into() });
        }
        for action in menu_actions(&self.menus, menu, context) {
            let MenuAction::Command { id, title, enabled: true, .. } = action else { continue };
            let icon = match self.command_icons.get(&id) {
                Some(crate::menus::CommandIcon::Codicon(name)) => name.clone(),
                _ => "symbol-misc".into(),
            };
            actions.push(HunkAction { command: id, icon, title });
        }
        actions
    }

    /// The gutter column over the modified editor's rows: per change a 2px line over its lines and the zones above
    /// them, and its toolbar centered on it, kept inside the change and the view.
    pub(super) fn diff_gutter(&self, input: &DiffInput, modified: &OpenEditor, cx: &mut Context<Self>) -> Div {
        let Some(computed) = &input.diff else { return div().w(px(GUTTER_WIDTH)).flex_none().h_full() };
        let viewport = self.editors.viewport;
        let cursor = modified.selection().head.line + 1;
        let line_count = modified.document().lines.len();
        let view_line_top = modified.line_tops(viewport);
        let top_of = |line: usize| match line {
            line if line < line_count => view_line_top(modified.view_line(line)),
            _ => view_line_top(modified.view_line(line_count - 1)) + viewport.line_height,
        };
        // getTopForLineNumber(includeViewZones): the zones above the line belong to the change.
        let zones_above = |line: usize| match line {
            0 => top_of(0) - viewport.line_top(0),
            line if line < line_count => top_of(line) - top_of(line - 1) - viewport.line_height,
            _ => 0.,
        };
        let item = |change: &diff::LineRangeMapping, show_always: bool| {
            let start = change.modified.start - 1;
            let top = top_of(start) - zones_above(start) - modified.scroll.top;
            let bottom = top_of(change.modified.end - 1).max(top_of(start)) - modified.scroll.top;
            (change.original.start, GutterItem { top, height: bottom - top, show_always })
        };
        let (original_side, modified_side, versions) = (input.original.clone(), input.modified.clone(), computed.versions);
        if let Some(selected) = selected_mapping(&computed.diff.changes, &modified.selections) {
            let actions = self.diff_hunk_actions(input, MenuId::DiffEditorSelectionToolbar);
            let items = vec![item(&selected, true)];
            let context: HunkContext = Rc::new(move |workbench| selection_context(workbench, &original_side, &modified_side, &selected, versions));
            return self.gutter("diff-gutter".into(), &actions, items, |_| context.clone(), 0., viewport.height, cx).h_full();
        }
        let items = computed.diff.changes.iter().map(|change| item(change, change.modified.contains(cursor))).collect();
        let context = |index: usize| -> HunkContext {
            let (original, modified, change) = (original_side.clone(), modified_side.clone(), computed.diff.changes[index].clone());
            Rc::new(move |workbench| hunk_context(workbench, Some(&original), &modified, &change, versions))
        };
        let actions = self.diff_hunk_actions(input, MenuId::DiffEditorHunkToolbar);
        self.gutter("diff-gutter".into(), &actions, items, context, 0., viewport.height, cx).h_full()
    }

    /// A gutter column (`DiffEditorGutter`) of `items`, each with the original start line of its change and with
    /// `context` of its index; the column's top is `view_top` in a view `view_height` tall, where the toolbars stay.
    #[allow(clippy::too_many_arguments, reason = "the items and their place in the view")]
    pub(super) fn gutter(&self, group: SharedString, actions: &[HunkAction], items: Vec<(usize, GutterItem)>, context: impl Fn(usize) -> HunkContext, view_top: f32, view_height: f32, cx: &mut Context<Self>) -> Div {
        let mut gutter = div().w(px(GUTTER_WIDTH)).flex_none().relative().overflow_hidden().group(group.clone());
        let separator = self.color("menu.separatorBackground");
        for (index, (original_start, item)) in items.into_iter().enumerate() {
            let (top, height) = (item.top, item.height);
            if view_top + top + height < 0. || view_top + top > view_height {
                continue;
            }
            let small = original_start == 1 && height < 30.;
            let max_items = if small { 1 } else { 3 };
            let (primary, overflow) = if actions.len() >= max_items { actions.split_at(max_items - 1) } else { (actions, &[][..]) };
            let count = primary.len() + usize::from(!overflow.is_empty());
            let buttons_top = toolbar_top(view_top + top, height, count as f32 * BUTTON_HEIGHT, view_height) - view_top - top;
            let key = format!("{group}-{index}");
            let context = context(index);
            let mut buttons = div().flex().flex_col().rounded(px(4.)).bg(self.color("editorGutter.itemBackground"));
            for action in primary {
                buttons = buttons.child(self.hunk_button(&key, &action.icon, &action.title, &action.command, context.clone(), cx));
            }
            if !overflow.is_empty() {
                let overflow = overflow.to_vec();
                let menu_context = context.clone();
                buttons = buttons.child(self.hunk_button(&key, "ellipsis", &crate::nls::localize_key(Some("vs/base/browser/ui/toolbar/toolbar#moreActions"), "More Actions..."), "", context, cx).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let Some(context) = menu_context(workbench) else { return };
                        let actions = overflow.iter().map(|action| MenuAction::Command { id: action.command.clone(), title: action.title.clone(), enabled: true, checked: false, alt: None }).collect();
                        let anchor: Bounds<Pixels> = Bounds::new(event.position, Default::default());
                        workbench.show_context_menu_actions(actions, &Default::default(), anchor, vec![context], window, cx);
                    }),
                ));
            }
            let toolbar = div().absolute().top(px(buttons_top)).w_full().flex().justify_center().child(buttons);
            let group = group.clone();
            let element = div()
                .absolute()
                .top(px(top))
                .h(px(height))
                .left_0()
                .w(px(GUTTER_WIDTH - 1.))
                .when(!item.show_always, |element| element.opacity(0.).group_hover(group, |element| element.opacity(1.)))
                .child(div().absolute().top_0().bottom_0().left(px(((GUTTER_WIDTH - 1.) / 2.).floor())).w(px(2.)).bg(separator))
                .child(toolbar);
            gutter = gutter.child(element);
        }
        gutter
    }

    fn hunk_button(&self, key: &str, icon: &str, title: &str, command: &str, context: HunkContext, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let id = SharedString::from(format!("diff-hunk-{key}-{command}-{icon}"));
        let selector = id.clone();
        let mut button = div()
            .id(id.clone())
            .debug_selector(move || selector.to_string())
            .px(px(2.))
            .py(px(1.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|button| button.bg(self.color("toolbar.hoverBackground")))
            .child(self.icon(icon, 16., 16., self.color("editorGutter.itemGlyphForeground")))
            .child(self.hover_target(SharedString::from(format!("{id}-hover")), HoverContent::Text(title.to_string()), HoverOptions::mouse()));
        if !command.is_empty() {
            let command = command.to_string();
            button = button.on_mouse_down(MouseButton::Left, cx.listener(move |workbench, _: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if let Some(context) = context(workbench) {
                    drop(workbench.execute_command(&command, vec![context], window, cx));
                }
            }));
        }
        button
    }

    /// commands.ts `RevertHunkOrSelection` of a whole block: the modified lines get the original's (none for an
    /// added file). The active diff editor's modified editor edits; a multi diff file's model edits as
    /// `workspace.applyEdit` edits a model without an editor.
    fn revert_block(&mut self, original_uri: &Value, modified_uri: &Value, original: diff::LineRange, modified: diff::LineRange, inner: Option<Vec<diff::RangeMapping>>, cx: &mut Context<Self>) -> crate::commands::Outcome {
        let modified_side = match (uri_parts(modified_uri), self.editors.active_diff()) {
            (Ok((scheme, path)), _) => Side { scheme: scheme.to_string(), path },
            (Err(_), Some(input)) => input.modified.clone(),
            (Err(_), None) => return crate::commands::Outcome::done(),
        };
        let Side { scheme, path } = &modified_side;
        let active_diff = self.editors.active_diff().filter(|input| input.modified == modified_side);
        let in_active_diff = active_diff.is_some();
        let original_side = match active_diff {
            Some(input) => Some(input.original.clone()),
            None => uri_parts(original_uri).ok().map(|(scheme, path)| Side { scheme: scheme.to_string(), path }),
        };
        // commands.ts `findDiffEditor`: only a shown diff editor of these resources reverts, and only a writable one.
        let in_multi_diff = self.editors.active_multi_diff().is_some_and(|input| input.files.iter().any(|file| file.original == original_side && file.modified.as_ref() == Some(&modified_side)));
        if !(in_active_diff || in_multi_diff) || self.readonly(scheme, path).is_some() {
            return crate::commands::Outcome::done();
        }
        // The ranges come from the command's arguments, which any extension can pass.
        let fits = |range: diff::LineRange, count: usize| range.start >= 1 && range.start <= range.end && range.end <= count + 1;
        let Some((modified_lines, eol)) = self.editors.model(scheme, path).map(|model| (model.document().lines.clone(), model.document().eol)) else { return crate::commands::Outcome::done() };
        if !fits(modified, modified_lines.len()) {
            return crate::commands::Outcome::done();
        }
        let original_text = match original_side {
            Some(side) => match self.editors.model(&side.scheme, &side.path) {
                Some(model) if fits(original, model.document().lines.len()) => Some(model.document().lines.clone()),
                _ => return crate::commands::Outcome::done(),
            },
            None => None,
        };
        let edits = match inner {
            None => {
                let original_lines = original_text.map_or(Vec::new(), |lines| lines[original.start - 1..original.end - 1].to_vec());
                let (start, end, text) = block_edit(&modified_lines, modified, &original_lines, eol);
                vec![(start, end, text, false)]
            }
            Some(inner) => {
                // An added file's original is an empty model.
                let original_text = original_text.unwrap_or_else(|| vec![String::new()]);
                let mut edits = Vec::new();
                for change in inner {
                    if !range_fits(&original_text, change.original) || !range_fits(&modified_lines, change.modified) {
                        return crate::commands::Outcome::done();
                    }
                    edits.push((editor_position(change.modified.start), editor_position(change.modified.end), text_in(&original_text, change.original, eol), false));
                }
                edits
            }
        };
        if in_active_diff {
            // diffEditorWidget.ts `revertRangeMappings` runs the edits on `this._editors.modified`, whichever side has the focus.
            let Some(model_id) = self.editors.active_diff().and_then(|input| self.editors.diff_modified(input)).map(|editor| editor.model_id) else { return crate::commands::Outcome::done() };
            return self.with_code_editor(model_id, move |workbench| workbench.run_indenting(move |editor, _| editor.execute_edits(edits.clone(), None, EditReason::Unknown("revert")).into_iter().collect(), cx));
        }
        let Some(model) = self.editors.model_mut(scheme, path) else { return crate::commands::Outcome::done() };
        model.push_undo_stop();
        let change = model.execute_edits(edits, None, EditReason::Unknown("revert"));
        model.push_undo_stop();
        if let Some(change) = change {
            self.model_content_changed(Some(change), crate::workbench::model_events::Cursor::model_change(), cx);
        }
        cx.notify();
        crate::commands::Outcome::done()
    }
}

/// The edit replacing the modified `lines` with `replacement`: whole lines, an empty range inserting before its line
/// (or after the last), an empty replacement deleting the lines with one line break.
fn block_edit(lines: &[String], range: diff::LineRange, replacement: &[String], eol: &str) -> (Position, Position, String) {
    let (start, end) = (range.start - 1, range.end - 1);
    let joined = replacement.join(eol);
    if end < lines.len() {
        let text = if replacement.is_empty() { String::new() } else { format!("{joined}{eol}") };
        return (Position::new(start, 0), Position::new(end, 0), text);
    }
    // The block reaches the end of the model: the break before it goes or comes with the text.
    let last = lines.len() - 1;
    let end_position = Position::new(last, lines[last].chars().count());
    match (start, replacement.is_empty()) {
        (0, _) => (Position::new(0, 0), end_position, joined),
        (start, true) => (Position::new(start - 1, lines[start - 1].chars().count()), end_position, String::new()),
        (start, false) if start > last => (end_position, end_position, format!("{eol}{joined}")),
        (start, false) => (Position::new(start, 0), end_position, joined),
    }
}

/// `{ startLineNumber, endLineNumberExclusive }` as the extension host gets a `LineRange`.
fn line_range(value: &Value) -> Option<diff::LineRange> {
    Some(diff::LineRange::new(value["startLineNumber"].as_u64()? as usize, value["endLineNumberExclusive"].as_u64()? as usize))
}

fn range_value(range: diff::Range) -> Value {
    json!({ "startLineNumber": range.start.line, "startColumn": range.start.column, "endLineNumber": range.end.line, "endColumn": range.end.column })
}

fn range(value: &Value) -> Option<diff::Range> {
    let number = |key: &str| value[key].as_u64().map(|number| number as usize);
    Some(diff::Range::new(number("startLineNumber")?, number("startColumn")?, number("endLineNumber")?, number("endColumn")?))
}

/// `{ originalRange, modifiedRange }` as the extension host gets a `RangeMapping`.
fn range_mapping(value: &Value) -> Option<diff::RangeMapping> {
    Some(diff::RangeMapping { original: range(&value["originalRange"])?, modified: range(&value["modifiedRange"])? })
}

/// Whether the 1-based `range` lies inside `lines`.
fn range_fits(lines: &[String], range: diff::Range) -> bool {
    let fits = |position: diff::Position| position.line >= 1 && position.column >= 1 && lines.get(position.line - 1).is_some_and(|line: &String| position.column <= line.chars().count() + 1);
    fits(range.start) && fits(range.end)
}

fn editor_position(position: diff::Position) -> Position {
    Position::new(position.line - 1, position.column - 1)
}

/// The byte offset of the 1-based `position` in `lines` joined by `eol`.
fn offset(lines: &[String], position: diff::Position, eol: &str) -> usize {
    let before: usize = lines[..position.line - 1].iter().map(|line| line.len() + eol.len()).sum();
    let line = &lines[position.line - 1];
    before + line.char_indices().nth(position.column - 1).map_or(line.len(), |(index, _)| index)
}

/// `getValueInRange`.
fn text_in(lines: &[String], range: diff::Range, eol: &str) -> String {
    lines.join(eol)[offset(lines, range.start, eol)..offset(lines, range.end, eol)].to_string()
}

/// gutterFeature.ts `_selectedDiffs` joined by `DetailedLineRangeMapping.fromRangeMappings`: the inner changes the
/// modified editor's selections touch, of the changes on their lines; none while every selection is empty.
fn selected_mapping(changes: &[diff::LineRangeMapping], selections: &[crate::editor::Selection]) -> Option<diff::LineRangeMapping> {
    let ranges: Vec<_> = selections.iter().map(|selection| diff::Range::new(selection.anchor.line + 1, selection.anchor.column + 1, selection.head.line + 1, selection.head.column + 1)).collect();
    if ranges.iter().all(diff::Range::is_empty) {
        return None;
    }
    let on_selected_lines = |lines: diff::LineRange| ranges.iter().any(|range| range.start.line < lines.end && lines.start < range.end.line + 1);
    let mut inner: Vec<diff::RangeMapping> = Vec::new();
    for change in changes {
        let Some(changes) = &change.inner_changes else { continue };
        if on_selected_lines(change.modified) {
            inner.extend(changes.iter().filter(|change| ranges.iter().any(|range| intersecting(change.modified, *range))));
        }
    }
    let inclusive = |range: diff::Range| diff::LineRange::new(range.start.line, range.end.line + 1);
    let original = inner.iter().map(|change| inclusive(change.original)).reduce(|a, b| a.join(&b))?;
    let modified = inner.iter().map(|change| inclusive(change.modified)).reduce(|a, b| a.join(&b))?;
    Some(diff::LineRangeMapping { original, modified, inner_changes: Some(inner) })
}

/// `Range.areIntersecting`: touching ranges do not intersect.
fn intersecting(a: diff::Range, b: diff::Range) -> bool {
    let before = |a: diff::Range, b: diff::Range| a.end.line < b.start.line || (a.end.line == b.start.line && a.end.column <= b.start.column);
    !before(a, b) && !before(b, a)
}

/// The selection toolbar's `DiffEditorSelectionHunkToolbarContext`: its mapping carries the inner changes, and
/// `computeStagedValue` applies only those to the original.
fn selection_context(workbench: &Workbench, original: &Side, modified: &Side, mapping: &diff::LineRangeMapping, versions: (u32, u32)) -> Option<Value> {
    let mut context = hunk_context(workbench, Some(original), modified, mapping, versions)?;
    let inner = mapping.inner_changes.as_deref().expect("a selected mapping has its inner changes");
    context["mapping"]["innerChanges"] = inner.iter().map(|change| json!({ "originalRange": range_value(change.original), "modifiedRange": range_value(change.modified) })).collect();
    let (original_model, modified_model) = (workbench.editors.model(&original.scheme, &original.path)?, workbench.editors.model(&modified.scheme, &modified.path)?);
    let (original_lines, modified_lines, eol) = (&original_model.document().lines, &modified_model.document().lines, original_model.document().eol);
    let mut staged = original_lines.join(eol);
    for change in inner.iter().rev() {
        let replacement = text_in(modified_lines, change.modified, eol);
        staged.replace_range(offset(original_lines, change.original.start, eol)..offset(original_lines, change.original.end, eol), &replacement);
    }
    context["originalWithModifiedChanges"] = json!(staged);
    Some(context)
}

/// `DiffEditorSelectionHunkToolbarContext`: the change, the original with the change applied (`computeStagedValue`)
/// and both resources; an added file's original is an empty model without a resource. `versions`: the models'
/// versions the change was computed for.
pub(super) fn hunk_context(workbench: &Workbench, original: Option<&Side>, modified: &Side, change: &diff::LineRangeMapping, versions: (u32, u32)) -> Option<Value> {
    let range = |range: diff::LineRange| json!({ "startLineNumber": range.start, "endLineNumberExclusive": range.end });
    let original_model = original.and_then(|original| workbench.editors.model(&original.scheme, &original.path));
    let modified_model = workbench.editors.model(&modified.scheme, &modified.path)?;
    if versions != (original_model.map_or(0, |model| model.text_model().version_id), modified_model.text_model().version_id) {
        return None;
    }
    let (mut lines, eol) = match original_model {
        Some(model) => (model.document().lines.clone(), model.document().eol),
        None => (vec![String::new()], modified_model.document().eol),
    };
    let replacement = modified_model.document().lines[change.modified.start - 1..change.modified.end - 1].to_vec();
    lines.splice(change.original.start - 1..change.original.end - 1, replacement);
    Some(json!({
        "mapping": { "original": range(change.original), "modified": range(change.modified) },
        "originalWithModifiedChanges": lines.join(eol),
        "originalUri": original.map_or(Value::Null, |original| crate::editor::uri_value(&original.scheme, &original.path)),
        "modifiedUri": crate::editor::uri_value(&modified.scheme, &modified.path),
    }))
}

/// `DiffToolBar.layout`: centered on the item, then clipped to the view and to the item, a toolbar height away
/// from their edges, where the item has room for that.
fn toolbar_top(item_top: f32, item_height: f32, toolbar_height: f32, view_height: f32) -> f32 {
    let margin = toolbar_height;
    let centered = item_top + item_height / 2. - toolbar_height / 2.;
    let view = (margin, view_height - margin - toolbar_height);
    let parent = (item_top + margin, item_top + item_height - toolbar_height - margin);
    if view.0 <= view.1 && parent.0 < parent.1 {
        return centered.clamp(view.0, view.1).clamp(parent.0, parent.1);
    }
    centered
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.split('\n').map(str::to_string).collect()
    }

    fn apply(text: &str, range: (usize, usize), replacement: &str) -> String {
        let lines = lines(text);
        let replacement = if replacement.is_empty() { Vec::new() } else { self::lines(replacement) };
        let (start, end, new_text) = block_edit(&lines, diff::LineRange::new(range.0, range.1), &replacement, "\n");
        let offset = |position: Position| lines[..position.line].iter().map(|line| line.len() + 1).sum::<usize>() + position.column;
        let mut result = text.to_string();
        result.replace_range(offset(start)..offset(end), &new_text);
        result
    }

    #[test]
    fn block_edits_replace_whole_lines() {
        assert_eq!(apply("a\nB\nc", (2, 3), "b"), "a\nb\nc");
        assert_eq!(apply("a\nnew\nc", (2, 3), ""), "a\nc");
        assert_eq!(apply("a\nc", (2, 2), "b"), "a\nb\nc");
        assert_eq!(apply("a\nnew", (2, 3), ""), "a");
        assert_eq!(apply("a", (2, 2), "b"), "a\nb");
        assert_eq!(apply("x\ny", (1, 3), "a"), "a");
    }

    #[test]
    fn the_toolbar_stays_inside_its_change() {
        // A tall change centers the toolbar; scrolled mostly above the view it moves down, but stays a toolbar
        // height above the change's bottom.
        assert_eq!(toolbar_top(100., 200., 18., 600.), 191.);
        assert_eq!(toolbar_top(-150., 200., 18., 600.), 14.);
        assert_eq!(toolbar_top(-100., 200., 18., 600.), 18.);
        // A change too short for the margins keeps the centered position.
        assert_eq!(toolbar_top(0., 18., 18., 600.), 0.);
    }

    /// gutterFeature.ts: a selection over changes replaces the hunk toolbars with one `MenuId.DiffEditorSelectionToolbar`
    /// toolbar, whose Revert Selection reverts only the selected inner changes (`revertRangeMappings`) and whose
    /// context stages only them (`computeStagedValue`).
    #[gpui::test]
    fn a_selection_over_changes_shows_the_selection_toolbar(cx: &mut gpui::TestAppContext) {
        use crate::menus::{Entry, MenuItem};
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("code-gpui-diff-selection-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        std::fs::write(&a, "one\nalpha beta gamma delta\nfour\nfive\n").unwrap();
        std::fs::write(&b, "one\nALPHA beta gamma DELTA\nfour\nFIVE\n").unwrap();
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        cx.simulate_resize(gpui::size(px(1600.), px(900.)));
        workbench.update(cx, |workbench, _| {
            let entry = Entry::Command { id: "port.stage".into(), precondition: None, toggled: None, alt: None };
            workbench.menus.push(MenuItem { menu: MenuId::DiffEditorSelectionToolbar, entry, title: "Port Stage".into(), group: "primary".into(), order: 10., when: None });
        });
        let uri = |path: &std::path::Path| exthost::scan::file_uri(&path);
        workbench.update_in(cx, |workbench, window, cx| {
            drop(workbench.execute_command("selectForCompare", vec![uri(&a)], window, cx));
            drop(workbench.execute_command("compareFiles", vec![uri(&b)], window, cx));
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
        };
        draw(cx);
        assert!(cx.debug_bounds("diff-hunk-diff-gutter-1-diffEditor.revert-arrow-right").is_some(), "no selection: a toolbar per change");
        assert!(cx.debug_bounds("diff-hunk-diff-gutter-0-port.stage-symbol-misc").is_none(), "the hunk toolbar has no selection items");

        workbench.update(cx, |workbench, _| workbench.editors.active_mut().unwrap().set_selections(vec![crate::editor::Selection { anchor: Position::new(1, 0), head: Position::new(1, 3) }]));
        draw(cx);
        assert!(cx.debug_bounds("diff-hunk-diff-gutter-1-diffEditor.revert-arrow-right").is_none(), "the selection toolbar replaces the hunk toolbars");
        assert!(cx.debug_bounds("diff-hunk-diff-gutter-0-port.stage-symbol-misc").is_some(), "the selection toolbar shows diffEditor/gutter/selection");
        let staged = workbench.read_with(cx, |workbench, _| {
            let input = workbench.editors.active_diff().unwrap();
            let computed = input.diff.as_ref().unwrap();
            let selected = selected_mapping(&computed.diff.changes, &workbench.editors.active().unwrap().selections).unwrap();
            selection_context(workbench, &input.original, &input.modified, &selected, computed.versions).unwrap()["originalWithModifiedChanges"].clone()
        });
        assert_eq!(staged, json!("one\nALPHA beta gamma delta\nfour\nfive\n"));
        let revert = cx.debug_bounds("diff-hunk-diff-gutter-0-diffEditor.revert-arrow-right").expect("Revert Selection is drawn");
        cx.simulate_click(revert.center(), gpui::Modifiers::default());
        let text = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines.join("\n"));
        assert_eq!(text, "one\nalpha beta gamma DELTA\nfour\nFIVE\n");

        // The original loses its text while the next diff is pending: the second change follows to past its one line.
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        draw(cx);
        workbench.update(cx, |workbench, _| {
            let original = workbench.editors.model_mut("file", &a).unwrap();
            original.set_selections(vec![crate::editor::Selection { anchor: Position::new(0, 0), head: Position::new(4, 0) }]);
            original.type_text("");
        });
        draw(cx);
        workbench.read_with(cx, |workbench, _| {
            let input = workbench.editors.active_diff().unwrap();
            let computed = input.diff.as_ref().unwrap();
            assert!(input.pending_diff.is_some() && workbench.editors.model("file", &a).unwrap().document().lines.len() == 1);
            let selected = selected_mapping(&computed.diff.changes, &[crate::editor::Selection { anchor: Position::new(3, 0), head: Position::new(3, 4) }]).unwrap();
            assert_eq!(selection_context(workbench, &input.original, &input.modified, &selected, computed.versions), None);
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// rscode#531: Revert Block edits the modified side of the diff, whichever side has the focus
    /// (diffEditorWidget.ts revertRangeMappings executes on this._editors.modified).
    #[gpui::test]
    fn revert_block_edits_the_modified_side_whichever_side_has_the_focus(cx: &mut gpui::TestAppContext) {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("code-gpui-diff-revert-side-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        std::fs::write(&a, "a\nb\nc\nd\n").unwrap();
        std::fs::write(&b, "a\nX\nY\nc\nd\n").unwrap();
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        cx.simulate_resize(gpui::size(px(1600.), px(900.)));
        let uri = |path: &std::path::Path| exthost::scan::file_uri(path);
        workbench.update_in(cx, |workbench, window, cx| {
            drop(workbench.execute_command("selectForCompare", vec![uri(&a)], window, cx));
            drop(workbench.execute_command("compareFiles", vec![uri(&b)], window, cx));
        });
        cx.run_until_parked();
        // diffEditorCommandsService.ts focusInDiffEditor: the secondary side is the original one.
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.compareEditor.focusSecondarySide", Vec::new(), window, cx)));
        cx.run_until_parked();
        let draw = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
        };
        draw(cx);
        let focused = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().path.clone());
        assert_eq!(focused, a, "the original side has the focus");

        // An edit whose diff is not there yet: a press changes nothing.
        let shorten = |workbench: &mut Workbench| {
            let editor = workbench.editors.active_diff_modified_mut().unwrap();
            editor.set_selections(vec![crate::editor::Selection { anchor: Position::new(1, 0), head: Position::new(5, 0) }]);
            editor.type_text("");
            editor.document().lines.join("\n")
        };
        assert_eq!(workbench.update(cx, |workbench, _| shorten(workbench)), "a\n");
        let stale = cx.debug_bounds("diff-hunk-diff-gutter-0-diffEditor.revert-arrow-right").expect("the change shows Revert Block");
        cx.simulate_click(stale.center(), gpui::Modifiers::default());
        assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.model("file", &b).unwrap().document().lines.join("\n")), "a\n");
        workbench.update(cx, |workbench, cx| {
            workbench.editors.active_diff_modified_mut().unwrap().undo();
            cx.notify();
        });
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        draw(cx);
        let caret = vec![crate::editor::Selection::caret(Position::new(4, 1))];
        workbench.update(cx, |workbench, _| workbench.editors.active_diff_modified_mut().unwrap().selections = caret.clone());
        let revert = cx.debug_bounds("diff-hunk-diff-gutter-0-diffEditor.revert-arrow-right").expect("the change shows Revert Block");
        cx.simulate_click(revert.center(), gpui::Modifiers::default());
        draw(cx);
        let (original, modified) = workbench.read_with(cx, |workbench, _| (workbench.editors.model("file", &a).unwrap().document().lines.join("\n"), workbench.editors.model("file", &b).unwrap().document().lines.join("\n")));
        assert_eq!(modified, "a\nb\nc\nd\n", "the block goes into the modified side");
        assert_eq!(original, "a\nb\nc\nd\n", "the original side keeps its text");
        // The undo element keeps the cursors of the editor that ran the edit: the diff's own modified editor.
        let undone = workbench.update(cx, |workbench, _| {
            let editor = workbench.editors.active_diff_modified_mut().unwrap();
            editor.undo();
            editor.selections.clone()
        });
        assert_eq!(undone, caret, "the revert ran in the diff's modified editor");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Regression for #719: `providerFilesChanged` for an open `git:` model in a local folder workspace must
    /// reload the model so staging a second hunk builds on top of the first staged hunk instead of dropping it.
    #[gpui::test]
    fn staging_a_second_hunk_reloads_the_git_original_model(cx: &mut gpui::TestAppContext) {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("code-gpui-diff-stage-two-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        let index_initial = "a1\nmid1\nmid2\nb1\n";
        let working_tree = "A1\nmid1\nmid2\nB1\n";
        std::fs::write(&file, working_tree).unwrap();

        let workspace = config::workspace::Workspace::folder(dir.clone());
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
        let (sender, receiver) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(sender), cx));

        let git_uri = json!({ "scheme": "git", "path": "/repo/a.txt", "query": "{\"path\":\"/repo/a.txt\",\"ref\":\"~\"}" });
        let file_uri = crate::editor::uri_value("file", &file);
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![git_uri.clone(), file_uri.clone()], window, cx)));
        let resolve = receiver.try_iter().find(|message| message.method == "resolveTextContent").expect("opens git original via provider");
        let _ = resolve.reply.expect("call").send(Ok(json!(index_initial.as_bytes().to_vec())));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        // Stage first hunk (a1 -> A1): `originalWithModifiedChanges` contains A1 and still-unstaged b1.
        let staged_after_first = workbench.read_with(cx, |workbench, _| {
            let diff = workbench.editors.active_diff().unwrap();
            let changes = &diff.diff.as_ref().unwrap().diff.changes;
            assert_eq!(changes.len(), 2, "two distant hunks before staging");
            hunk_context(workbench, Some(&diff.original), &diff.modified, &changes[0], diff.diff.as_ref().unwrap().versions).unwrap()["originalWithModifiedChanges"].as_str().unwrap().to_owned()
        });
        assert_eq!(staged_after_first, "A1\nmid1\nmid2\nb1\n");

        // Git extension fires `$onFileSystemChange` -> `providerFilesChanged` for the updated `git:` index URI.
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.answer_host_request("workbench", "providerFilesChanged", &[json!([{ "type": 0, "resource": git_uri }])], window, cx).unwrap();
        });
        let reload = receiver
            .try_iter()
            .find(|message| message.method == "resolveTextContent" && message.args.first() == Some(&git_uri))
            .expect("providerFilesChanged reloads the open git: model");
        let _ = reload.reply.expect("call").send(Ok(json!(staged_after_first.as_bytes().to_vec())));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();

        // Only the second hunk remains, and staging it preserves the first hunk too.
        let staged_after_second = workbench.read_with(cx, |workbench, _| {
            let diff = workbench.editors.active_diff().unwrap();
            let changes = &diff.diff.as_ref().unwrap().diff.changes;
            assert_eq!(changes.len(), 1, "first hunk disappears from Changes once index reloads");
            hunk_context(workbench, Some(&diff.original), &diff.modified, &changes[0], diff.diff.as_ref().unwrap().versions).unwrap()["originalWithModifiedChanges"].as_str().unwrap().to_owned()
        });
        assert_eq!(staged_after_second, working_tree, "staging the second hunk preserves the first");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Regression for PR #735 review: rapid `providerFilesChanged` events (stale-first then fresh-second, and
    /// out-of-order async `resolveTextContent` completion) must not let an older stale reply overwrite a newer reload.
    #[gpui::test]
    fn provider_reload_ignores_stale_out_of_order_replies(cx: &mut gpui::TestAppContext) {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("code-gpui-diff-reload-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        let index_initial = "a1\nmid1\nmid2\nb1\n";
        let staged_first = "A1\nmid1\nmid2\nb1\n";
        let working_tree = "A1\nmid1\nmid2\nB1\n";
        std::fs::write(&file, working_tree).unwrap();

        let workspace = config::workspace::Workspace::folder(dir.clone());
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
        let (sender, receiver) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(sender), cx));

        let git_uri = json!({ "scheme": "git", "path": "/repo/a.txt", "query": "{\"path\":\"/repo/a.txt\",\"ref\":\"~\"}" });
        let file_uri = crate::editor::uri_value("file", &file);
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![git_uri.clone(), file_uri.clone()], window, cx)));
        let resolve = receiver.try_iter().find(|message| message.method == "resolveTextContent").expect("opens git original via provider");
        let _ = resolve.reply.expect("call").send(Ok(json!(index_initial.as_bytes().to_vec())));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        // 1. Stale-first, then fresh-second reload events completing in order.
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.answer_host_request("workbench", "providerFilesChanged", &[json!([{ "type": 0, "resource": git_uri }])], window, cx).unwrap();
        });
        let stale_first = receiver
            .try_iter()
            .find(|message| message.method == "resolveTextContent" && message.args.first() == Some(&git_uri))
            .expect("first reload calls resolveTextContent");
        let _ = stale_first.reply.expect("call").send(Ok(json!(index_initial.as_bytes().to_vec())));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        workbench.update_in(cx, |workbench, window, cx| {
            workbench.answer_host_request("workbench", "providerFilesChanged", &[json!([{ "type": 0, "resource": git_uri }])], window, cx).unwrap();
        });
        let fresh_second = receiver
            .try_iter()
            .find(|message| message.method == "resolveTextContent" && message.args.first() == Some(&git_uri))
            .expect("second reload calls resolveTextContent");
        let _ = fresh_second.reply.expect("call").send(Ok(json!(staged_first.as_bytes().to_vec())));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        let (original_text, hunk_count) = workbench.read_with(cx, |workbench, _| {
            let diff = workbench.editors.active_diff().unwrap();
            let original = workbench.editors.model(&diff.original.scheme, &diff.original.path).unwrap().document().lines.join("\n");
            (original, diff.diff.as_ref().unwrap().diff.changes.len())
        });
        assert_eq!(original_text, staged_first, "fresh second reload updates the original model");
        assert_eq!(hunk_count, 1, "one hunk remains after the first hunk is staged");

        // 2. Out-of-order async completion: earlier slow stale reply resolves AFTER later fresh reply.
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.answer_host_request("workbench", "providerFilesChanged", &[json!([{ "type": 0, "resource": git_uri }])], window, cx).unwrap();
        });
        let slow_stale = receiver
            .try_iter()
            .find(|message| message.method == "resolveTextContent" && message.args.first() == Some(&git_uri))
            .expect("earlier reload calls resolveTextContent");

        workbench.update_in(cx, |workbench, window, cx| {
            workbench.answer_host_request("workbench", "providerFilesChanged", &[json!([{ "type": 0, "resource": git_uri }])], window, cx).unwrap();
        });
        let fast_fresh = receiver
            .try_iter()
            .find(|message| message.method == "resolveTextContent" && message.args.first() == Some(&git_uri))
            .expect("later reload calls resolveTextContent");

        // Resolve the later fresh reply first.
        let _ = fast_fresh.reply.expect("call").send(Ok(json!(working_tree.as_bytes().to_vec())));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        let original_after_fresh = workbench.read_with(cx, |workbench, _| {
            let diff = workbench.editors.active_diff().unwrap();
            workbench.editors.model(&diff.original.scheme, &diff.original.path).unwrap().document().lines.join("\n")
        });
        assert_eq!(original_after_fresh, working_tree, "later fresh reply updates the model");

        // Now resolve the earlier slow stale reply: it must be ignored.
        let _ = slow_stale.reply.expect("call").send(Ok(json!(staged_first.as_bytes().to_vec())));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        let (original_after_stale, remaining_hunks) = workbench.read_with(cx, |workbench, _| {
            let diff = workbench.editors.active_diff().unwrap();
            let original = workbench.editors.model(&diff.original.scheme, &diff.original.path).unwrap().document().lines.join("\n");
            (original, diff.diff.as_ref().unwrap().diff.changes.len())
        });
        assert_eq!(original_after_stale, working_tree, "stale out-of-order reply must not overwrite newer content");
        assert_eq!(remaining_hunks, 0, "diff stays clean after ignoring stale reply");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
