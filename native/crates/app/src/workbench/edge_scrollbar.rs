//! modernUI edgeScrollbar.ts (#351424): the floating cards' margin at the window's right edge hands a hover and a press
//! beside a vertical scrollbar of the outer right card to that scrollbar: a code editor's in any group, or a list's or
//! tree's or a terminal's in a side bar, the panel or an editor at that edge. Each scrollbar notes its track as it paints; the gutter
//! finds the one beside the pointer.

use std::collections::HashMap;

use gpui::{Axis, Bounds, Context, Div, Hitbox, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, Stateful, Window, div, point, prelude::*, px};
use serde_json::json;

use super::Workbench;
use super::list_scroll::ListId;
use crate::editor::Scrollbar;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum EdgeTarget {
    /// The code editor of this group.
    Editor(u32),
    /// The diff overview ruler of this group, which hands the press to the modified editor's scrollbar.
    DiffOverview(u32),
    List(ListId),
    /// The xterm scrollbar of this terminal.
    Terminal(u32),
}

/// A vertical track at the window's right card margin when it last painted, the hitbox a press at its right edge must
/// reach (edgeScrollbar.ts `elementFromPoint`), and its scrollbar then.
struct EdgeTrack {
    track: Bounds<Pixels>,
    probe: Hitbox,
    bar: Scrollbar,
}

#[derive(Default)]
pub(super) struct EdgeScrollbars {
    tracks: HashMap<EdgeTarget, EdgeTrack>,
    hovered: Option<EdgeTarget>,
}

/// Whether a vertical track ends at the window's right card margin: its card's content edge, a stroke from the margin.
pub(super) fn at_window_edge(track: Bounds<Pixels>, window: &Window) -> bool {
    window.viewport_size().width - track.right() <= px(super::layout::CARD_MARGIN + 1.5)
}

impl Workbench {
    /// Notes `target`'s track as it paints at the window's edge, or forgets it.
    pub(super) fn note_edge_track(&mut self, target: EdgeTarget, track: Option<(Bounds<Pixels>, Hitbox, Scrollbar)>) {
        match track {
            Some((track, probe, bar)) => drop(self.edge_scrollbars.tracks.insert(target, EdgeTrack { track, probe, bar })),
            None => drop(self.edge_scrollbars.tracks.remove(&target)),
        }
    }

    /// The window's right card margin and the cards' border beside the parts at the right edge.
    pub(super) fn edge_scrollbar_gutter(&self, left: f32, top: f32, width: f32, height: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("edge-scrollbar-gutter")
            .debug_selector(|| "edge-scrollbar-gutter".into())
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .h(px(height))
            .on_mouse_move(cx.listener(|workbench, event: &MouseMoveEvent, window, cx| {
                let target = workbench.edge_target_at(event.position, window);
                workbench.set_edge_hover(target, cx);
            }))
            .on_hover(cx.listener(|workbench, hovered: &bool, _, cx| {
                if !*hovered {
                    workbench.set_edge_hover(None, cx);
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|workbench, event: &MouseDownEvent, window, cx| {
                let Some(target) = workbench.edge_target_at(event.position, window) else { return };
                cx.stop_propagation();
                workbench.press_edge_scrollbar(target, event.position.y, window, cx);
            }))
    }

    /// The scrollbar beside `position` that a press at its track's right edge would reach: drawn in this frame, not
    /// covered, and shown (`canDelegatePointerDown`).
    fn edge_target_at(&self, position: Point<Pixels>, window: &Window) -> Option<EdgeTarget> {
        let (target, _) = self.edge_scrollbars.tracks.iter().find(|(_, edge)| {
            edge.bar.needed && edge.track.top() <= position.y && position.y < edge.track.bottom() && edge.probe.is_hovered_at(point(edge.track.right() - px(0.5), position.y), window)
        })?;
        Some(*target)
    }

    /// edgeScrollbar.ts `setHoveredScrollbar`: the scrollbar left loses the edge hover, the one entered gets it.
    fn set_edge_hover(&mut self, target: Option<EdgeTarget>, cx: &mut Context<Self>) {
        if target == self.edge_scrollbars.hovered {
            return;
        }
        if let Some(left) = std::mem::replace(&mut self.edge_scrollbars.hovered, target) {
            self.set_target_edge_hover(left, false, cx);
        }
        if let Some(entered) = target {
            self.set_target_edge_hover(entered, true, cx);
        }
    }

    fn set_target_edge_hover(&mut self, target: EdgeTarget, hovered: bool, cx: &mut Context<Self>) {
        match target {
            EdgeTarget::Editor(_) | EdgeTarget::DiffOverview(_) => self.set_editor_edge_hover(hovered, cx),
            EdgeTarget::List(list) => self.set_list_edge_hover(list, hovered, cx),
            EdgeTarget::Terminal(id) => self.set_terminal_edge_hover(id, hovered, cx),
        }
    }

    /// abstractScrollbar.ts `delegateEdgePointerDown`: the press acts on the track at the pointer's height. Another
    /// group's editor becomes the active one first, as a press in it does.
    fn press_edge_scrollbar(&mut self, target: EdgeTarget, y: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        let edge = &self.edge_scrollbars.tracks[&target];
        let (offset, bar) = (f32::from(y - edge.track.top()), edge.bar);
        match target {
            EdgeTarget::Editor(group) | EdgeTarget::DiffOverview(group) => {
                if group != self.editors.id {
                    self.focus_group(group, window, cx);
                }
                self.press_scrollbar(Axis::Vertical, offset, f32::from(y), cx);
            }
            EdgeTarget::List(list) => {
                let scroll_by_page = self.setting("workbench.list.scrollByPage") == json!(true);
                self.press_list_scrollbar(list, Axis::Vertical, bar, offset, f32::from(y), scroll_by_page, cx);
            }
            EdgeTarget::Terminal(id) => self.press_terminal_scrollbar(id, offset, f32::from(y), cx),
        }
    }
}
