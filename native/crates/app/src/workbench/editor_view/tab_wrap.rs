//! Wrapped tabs (`workbench.editor.wrapTabs`, multiEditorTabsControl.ts `doLayoutTabsWrapping`): with the setting on
//! and the tabs wider than their bar, they wrap over rows when every tab fits a row and the rows fit the group. The rows
//! above the last show their tabs as the pinned tabs' own bar does (`connected-tab-upper-row`), the last row keeps the
//! connected tabs and the editor actions at its end.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::{AnyElement, Context, Div, Window, canvas, div, prelude::*, px};

use super::super::Workbench;
use super::super::add_tab::AddTabPlace;
use super::super::editor_groups::TabBar;
use super::{TabRow, WRAPPED_TAB_ROW_HEIGHT};
use super::tab_scroll::{FIT_TAB_MAX_WIDTH, TabWidth};
use crate::contextkey::KeyContext;
use crate::workbench::part_view::redraw_after_frame;

#[cfg(test)]
mod tests;

/// connectedEditorTabs.css: the wrapped strip's 2px padding at the top and the start, and the 1px under the last row.
const CONNECTED_PADDING: f32 = 2.;
/// tabs.css: a tab's 8px before its label, the inset of a `+` alone on its row.
const TAB_LABEL_PADDING: f32 = 8.;
/// multiEditorTabsControl.ts `TAB_WIDTH.shrink`: the last wrapped tab is cut to no less.
const SHRINK_TAB_WIDTH: f32 = 80.;
/// `--modern-ui-tab-terminal-gutter`: the shoulder radius beside connected tabs, 4px beside pills.
const CONNECTED_GUTTER: f32 = super::tab_scroll::CONNECTED_TAB_RADIUS;
const PILL_GUTTER: f32 = 4.;

/// The widths one group's tab bar measured in the last frame, read to lay out the next.
#[derive(Clone, Default)]
pub(in crate::workbench) struct TabWrap {
    /// Each tab's width by model id, as laid out.
    widths: Rc<RefCell<HashMap<u32, f32>>>,
    strip_width: Rc<Cell<f32>>,
    pub(super) toolbar_width: Rc<Cell<f32>>,
    /// The add tab button's width with its margins; 0 without the button.
    pub(in crate::workbench) add_tab_width: Rc<Cell<f32>>,
    /// The height of the group: wrapped rows taller than it do not wrap.
    group_height: Rc<Cell<f32>>,
    /// The wrapped strip's height as last drawn, 0 while the tabs do not wrap: the drop area starts below it.
    wrapped_height: Rc<Cell<f32>>,
}

/// `doLayoutTabsWrapping` over the tabs' widths: rows filled in order, the last tab keeping `trailing` (its gutter, the
/// add tab button and the editor actions) beside it. `None` when a tab does not fit a row (`tabsFitWrapped`).
pub(super) fn wrap_rows(widths: &[f32], available: f32, trailing: f32) -> Option<Vec<Range<usize>>> {
    let mut rows = Vec::new();
    let (mut start, mut used) = (0, 0.);
    for (index, width) in widths.iter().enumerate() {
        let needed = if index + 1 == widths.len() { width + trailing } else { *width };
        // Allow for rounding at zoom levels (#116385).
        if needed - available > 1. {
            return None;
        }
        if index > start && used + needed - available > 1. {
            rows.push(start..index);
            (start, used) = (index, 0.);
        }
        used += width;
    }
    rows.push(start..widths.len());
    Some(rows)
}

/// `wrap_rows` with the `+` (`add_tab` wide with its gutter, 0 without it) and the editor actions after the last tab,
/// over the tabs cut to fit (tabs.css `.wrapping .tab.sizing-fit`): a tab at most a row wide, the last one at most what
/// its row leaves beside the trailing controls, never under 80px. Where the last tab and the `+` do not fit a row
/// (`layoutAddTabWithLastTab`), the `+` wraps alone onto an empty last row (`controls-only-row`). Returns the rows
/// and each tab's width.
pub(super) fn wrap_rows_with_add_tab(widths: &[f32], available: f32, gutter: f32, add_tab: f32, toolbar: f32) -> Option<(Vec<Range<usize>>, Vec<f32>)> {
    let cut = |reserve: f32| {
        let mut cut: Vec<f32> = widths.iter().map(|width| width.min(available)).collect();
        if let Some(last) = cut.last_mut() {
            *last = last.min(SHRINK_TAB_WIDTH.max(available - reserve));
        }
        cut
    };
    let following = cut(gutter + add_tab + toolbar);
    if let Some(rows) = wrap_rows(&following, available, gutter + add_tab + toolbar) {
        return Some((rows, following));
    }
    if add_tab == 0. || add_tab + toolbar - available > 1. {
        return None;
    }
    let alone = cut(add_tab + toolbar);
    let mut rows = wrap_rows(&alone, available, gutter + toolbar)?;
    rows.push(widths.len()..widths.len());
    Some((rows, alone))
}

impl Workbench {
    /// editorDropTarget.ts `getDropAreaOffsetHeight` with wrapped tabs: the height of `group`'s wrapped strip.
    pub(in crate::workbench) fn wrapped_title_height(&self, group: u32) -> Option<f32> {
        let height = self.tab_wrap(group).wrapped_height.get();
        (self.wraps_tabs() && height > 0.).then_some(height)
    }

    pub(in crate::workbench) fn tab_wrap(&self, group: u32) -> TabWrap {
        self.editor_groups.tab_wraps.borrow_mut().entry(group).or_default().clone()
    }

    pub(in crate::workbench) fn wraps_tabs(&self) -> bool {
        self.setting("workbench.editor.wrapTabs") == serde_json::json!(true)
    }

    /// Lay out from the intrinsic widths, never from a previous row's expanded or cut last tab.
    /// The pinned bar of MultiRowEditorControl wraps independently, without a toolbar reserve.
    pub(super) fn tab_wrap_rows(&self) -> Option<(Vec<Range<usize>>, Vec<TabWidth>)> {
        if !self.wraps_tabs() || self.editors.editors.is_empty() {
            return None;
        }
        let wrap = self.tab_wrap(self.editors.id);
        let legacy = self.legacy_tab_sizing();
        let connected = self.connected_editor_tabs();
        let (padding, gutter) = if connected { (CONNECTED_PADDING, CONNECTED_GUTTER) } else if legacy { (0., 0.) } else { (0., PILL_GUTTER) };
        let available = wrap.strip_width.get() - padding;
        if available <= 0. {
            return None;
        }
        let add_tab = match wrap.add_tab_width.get() {
            0. => 0.,
            width => width + gutter,
        };
        let split = if self.two_tab_bars() { self.editors.sticky_count() } else { 0 };
        let toolbar = wrap.toolbar_width.get();
        let count = self.editors.editors.len();
        let sizing = self.tab_width(available - toolbar - add_tab, count - split, FIT_TAB_MAX_WIDTH);
        let fit = matches!(sizing, TabWidth::Fit { .. });
        let measured = wrap.widths.borrow();
        let widths: Vec<f32> = self.editors.editors.iter().enumerate().map(|(index, editor)| {
            self.sticky_tab_width(index).or_else(|| match sizing {
                TabWidth::Fit { .. } => measured.get(&editor.model_id).copied(),
                TabWidth::Shrink => Some(SHRINK_TAB_WIDTH),
                TabWidth::Exact(width) => Some(width),
            })
        }).collect::<Option<_>>()?;
        let (mut rows, mut fitted) = if legacy && fit && add_tab == 0. {
            // multieditortabscontrol.css .last-tab: even the 120px minimum yields to the toolbar.
            let mut fitted: Vec<_> = widths.iter().map(|w| w.min(available)).collect();
            let last = fitted.len() - 1;
            if self.sticky_tab_width(last).is_none() {
                fitted[last] = fitted[last].min((available - toolbar).max(0.));
            }
            (wrap_rows(&fitted[split..], available, toolbar)?, fitted)
        } else {
            let (rows, mut fitted) = wrap_rows_with_add_tab(&widths[split..], available, gutter, add_tab, toolbar)?;
            fitted.splice(0..0, widths[..split].iter().map(|w| w.min(available)));
            (rows, fitted)
        };
        if split > 0 {
            let mut pinned = wrap_rows(&fitted[..split], available, 0.)?;
            pinned.extend(rows.into_iter().map(|row| row.start + split..row.end + split));
            rows = pinned;
        }
        let overflows = rows.len() > 1 + usize::from(split > 0) || widths != fitted;
        if !overflows || self.wrapped_strip_height(rows.len()) > wrap.group_height.get() {
            return None;
        }
        // multiEditorTabsControl.ts legacyFitWidths and .sizing-fit.last-in-row:not(:last-child).
        // Break rows at the capped bases first. Only the last ordinary Fit tab grows into the spare space.
        if legacy && fit {
            for row in &rows {
                let Some(end) = row.clone().last() else { continue };
                if row.end != widths.len() && row.end != split && self.sticky_tab_width(end).is_none() {
                    fitted[end] = available - fitted[row.start..end].iter().sum::<f32>();
                }
            }
        }
        let slots = widths.into_iter().zip(fitted).map(|(base, width)| if base == width { sizing } else { TabWidth::Exact(width) }).collect();
        Some((rows, slots))
    }

    pub(super) fn wrapped_strip_height(&self, rows: usize) -> f32 {
        let padding = if self.connected_editor_tabs() { CONNECTED_PADDING + 1. } else { 0. };
        rows as f32 * WRAPPED_TAB_ROW_HEIGHT + padding
    }

    /// Measure only an intrinsic Fit slot. A row-end adjustment must not change its base width.
    // shortcut: a cut tab's name changing keeps its old uncut width, upgrade when the label is measured on its own.
    pub(super) fn measured_tab(&self, index: usize, active: bool, row: TabRow, sizing: TabWidth, window: &Window, cx: &mut Context<Self>) -> Div {
        if !matches!(sizing, TabWidth::Fit { .. }) || !self.wraps_tabs() || self.sticky_tab_width(index).is_some() {
            return self.tab(index, active, row, sizing, window, cx);
        }
        let widths = self.tab_wrap(self.editors.id).widths;
        let id = self.editors.editors[index].model_id;
        // A group too short for all rows falls back to scrolling. Preserve the intrinsic measurement
        // while applying its narrower viewport cap, so a taller group can wrap again.
        let sizing = match sizing {
            TabWidth::Fit { max, .. } if max < FIT_TAB_MAX_WIDTH => {
                if widths.borrow().contains_key(&id) {
                    return self.tab(index, active, row, sizing, window, cx);
                }
                TabWidth::fit(FIT_TAB_MAX_WIDTH, self.legacy_tab_sizing())
            }
            _ => sizing,
        };
        let tab = self.tab(index, active, row, sizing, window, cx);
        let measure = move |bounds: gpui::Bounds<gpui::Pixels>, window: &mut Window, cx: &mut gpui::App| {
            let width = f32::from(bounds.size.width);
            if widths.borrow_mut().insert(id, width) != Some(width) {
                redraw_after_frame(window, cx);
            }
        };
        div().relative().h_full().flex_none().child(tab).child(canvas(measure, |_, _, _, _| {}).absolute().size_full())
    }

    /// Measures the strip, its editor actions and the group for the next layout; `wrapped_height` is the strip's
    /// height when its tabs wrap, else 0.
    pub(super) fn measure_tab_strip(&self, strip: Div, actions: Option<Div>, wrapped_height: f32) -> (Div, Option<Div>) {
        if !self.wraps_tabs() {
            return (strip, actions);
        }
        let wrap = self.tab_wrap(self.editors.id);
        wrap.wrapped_height.set(wrapped_height);
        // The button writes its outer width during prepaint. If hidden it leaves zero.
        let previous_button = wrap.add_tab_width.replace(0.);
        let strip = strip.child(canvas(move |bounds, window, cx| {
            let width = f32::from(bounds.size.width);
            if wrap.strip_width.replace(width) != width || wrap.add_tab_width.get() != previous_button {
                redraw_after_frame(window, cx);
            }
        }, |_, _, _, _| {}).absolute().size_full());
        let actions = actions.map(|actions| actions.child(canvas(move |bounds, window, cx| {
            let width = f32::from(bounds.size.width);
            if wrap.toolbar_width.replace(width) != width {
                redraw_after_frame(window, cx);
            }
        }, |_, _, _, _| {}).absolute().size_full()));
        (strip, actions)
    }

    /// The group's height, measured on its editor part.
    pub(super) fn measure_group_height(&self, part: Div) -> Div {
        if !self.wraps_tabs() {
            return part;
        }
        let height = self.tab_wrap(self.editors.id).group_height;
        part.child(canvas(move |bounds, window, cx| {
            let value = f32::from(bounds.size.height);
            if height.replace(value) != value {
                redraw_after_frame(window, cx);
            }
        }, |_, _, _, _| {}).absolute().size_full())
    }

    /// The wrapped strip: the rows above the last as the pinned tabs' bar, then the last row with the add tab button and
    /// the editor actions at its end (`.wrapping .editor-toolbars`, absolute at the bottom).
    pub(super) fn wrapped_tab_strip(&self, (rows, slots): (Vec<Range<usize>>, Vec<TabWidth>), actions: Option<Div>, context: &OnceCell<KeyContext>, window: &Window, cx: &mut Context<Self>) -> Div {
        let connected = self.connected_editor_tabs();
        let active = self.editors.active_index().expect("tab bars are drawn only with an editor open");
        let last = rows.len() - 1;
        let height = self.wrapped_strip_height(rows.len());
        let bottom_line = connected.then(|| div().absolute().bottom_0().left_0().right_0().h(px(1.)).bg(self.connected_tab_border()));
        // `updateWrappedAddTabAlignment`: a `+` alone lines up with the label of the row above's first tab, as far as
        // the room before the editor actions allows.
        let add_tab_place = match rows[last].is_empty() {
            true => {
                let wrap = self.tab_wrap(self.editors.id);
                let padding = if connected { CONNECTED_PADDING } else { 0. };
                let room = wrap.strip_width.get() - padding - wrap.toolbar_width.get() - wrap.add_tab_width.get();
                AddTabPlace::OwnRow { inset: room.clamp(0., TAB_LABEL_PADDING) }
            }
            // tabs.css `.add-tab-follows-last-tab`: the button starts after the last tab's gutter.
            false => AddTabPlace::AfterLastTab { gap: if connected { CONNECTED_GUTTER } else { PILL_GUTTER } },
        };
        let rows: Vec<AnyElement> = rows
            .into_iter()
            .enumerate()
            .map(|(at, range)| {
                let first = range.start;
                let row = |index: usize| match at == last {
                    true => TabRow::Main { first: index == first, clip: Default::default(), after_sticky: false, wrapped: true },
                    false => TabRow::Upper { wrapped: true, first: index == first },
                };
                // The last row reaches 1px further, through the strip's bottom line, where its shoulders end.
                let row_height = if at == last && connected { WRAPPED_TAB_ROW_HEIGHT + 1. } else { WRAPPED_TAB_ROW_HEIGHT };
                div()
                    .flex_none()
                    .h(px(row_height))
                    .flex()
                    .children(range.map(|index| self.measured_tab(index, index == active, row(index), slots[index], window, cx)))
                    .when(at == last, |row| row.children(self.add_tab_button(self.editors.id, add_tab_place, TabBar::All, context, window, cx)))
                    .into_any_element()
            })
            .collect();
        let group = self.editors.id;
        let end = self.editors.editors.len();
        let strip = div()
            .debug_selector(|| "editor-tab-strip".into())
            .relative()
            .flex_none()
            .h(px(height))
            .cursor_pointer()
            .flex()
            .flex_col()
            .bg(if connected { self.tab_strip_background() } else { self.pill_tab_strip_background() })
            .when(connected, |strip| strip.pt(px(CONNECTED_PADDING)).pl(px(CONNECTED_PADDING)))
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |workbench, event: &gpui::MouseDownEvent, window, cx| workbench.show_tabs_bar_context_menu(group, event.position, window, cx)))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(move |workbench, event: &gpui::MouseUpEvent, window, cx| workbench.double_click_tabs_container(group, event, window, cx)))
            // multiEditorTabsControl.ts: files dropped on the bar's empty space go after its last tab.
            .on_drop(cx.listener(move |workbench, paths: &gpui::ExternalPaths, window, cx| workbench.drop_external_paths_on_tabs(paths.paths().to_vec(), group, end, window, cx)))
            .children(bottom_line)
            .children(rows);
        let strip = self.tab_bar_drop(strip, group, TabBar::All, cx);
        // connectedEditorTabs.css `.wrapping > .editor-toolbars`: one wrapped row high, 1px above the strip's bottom.
        // actionViewItems.ts stops an action's double click, so it does not reach the tabs container.
        let actions = actions.map(|actions| {
            actions
                .absolute()
                .right_0()
                .bottom(px(if connected { 1. } else { 0. }))
                .h(px(WRAPPED_TAB_ROW_HEIGHT))
                .on_mouse_up(gpui::MouseButton::Left, |event: &gpui::MouseUpEvent, _, cx| {
                    if event.click_count == 2 {
                        cx.stop_propagation();
                    }
                })
        });
        let (strip, actions) = self.measure_tab_strip(strip, actions, height);
        self.clip_to_part_corners(strip.children(actions))
    }
}
