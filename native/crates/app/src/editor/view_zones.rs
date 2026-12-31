//! View zones: whitespace the view inserts below a model line, as viewZones.ts and linesLayout.ts lay them out for
//! one line height. A zone widget (zoneWidget.ts) draws over the whitespace of its zone.

use std::collections::HashSet;

use super::{OpenEditor, Position, Viewport, end_of, folding::tracked};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewZone {
    pub id: u32,
    /// The model position the zone follows (`afterLineNumber`, `afterColumn`): the zone sits below its line; `None`
    /// is `afterLineNumber` 0, above the first line.
    pub anchor: Option<Position>,
    pub height: f32,
    /// The zone sits above its anchor's line instead (`afterLineNumber` of the line before, 0 above the first).
    pub before: bool,
    /// `ordinal: 0`: the zone goes before the zones of the default ordinal after the same line.
    pub first: bool,
}

/// The height of the zones up to a line, for many lines: the zones, as (line, height), are summed once.
pub struct ZoneHeights(Vec<(usize, f32)>);

impl ZoneHeights {
    pub fn new(mut zones: Vec<(usize, f32)>) -> ZoneHeights {
        zones.sort_by_key(|zone| zone.0);
        let mut sum = 0.;
        for (_, height) in &mut zones {
            sum += *height;
            *height = sum;
        }
        ZoneHeights(zones)
    }

    pub fn up_to(&self, line: usize) -> f32 {
        self.0.partition_point(|zone| zone.0 <= line).checked_sub(1).map_or(0., |last| self.0[last].1)
    }
}

impl OpenEditor {
    fn next_zone_id(&mut self) -> u32 {
        self.last_zone_id += 1;
        self.last_zone_id
    }

    pub fn add_view_zone(&mut self, anchor: Option<Position>, height: f32) -> u32 {
        let id = self.next_zone_id();
        self.view_zones.push(ViewZone { id, anchor, height, before: false, first: false });
        id
    }

    /// A zone of `ordinal: 0`, after the other such zones and before the rest.
    pub fn add_view_zone_first(&mut self, anchor: Option<Position>, height: f32) -> u32 {
        let id = self.next_zone_id();
        let index = self.view_zones.iter().position(|zone| !zone.first).unwrap_or(self.view_zones.len());
        self.view_zones.insert(index, ViewZone { id, anchor, height, before: false, first: true });
        id
    }

    /// A zone above model line `line`, which follows the line's start.
    pub fn add_view_zone_before(&mut self, line: usize, height: f32) -> u32 {
        let id = self.add_view_zone(Some(Position::new(line, 0)), height);
        self.view_zones.last_mut().expect("just added").before = true;
        id
    }

    pub fn remove_view_zone(&mut self, id: u32) {
        self.view_zones.retain(|zone| zone.id != id);
    }

    pub fn remove_view_zones(&mut self, ids: impl Iterator<Item = u32>) {
        let ids: HashSet<u32> = ids.collect();
        self.view_zones.retain(|zone| !ids.contains(&zone.id));
    }

    /// The zones as (1-based model line they follow, 0 above the first line, height): `getWhitespaces` in model lines.
    pub fn view_zones_after_lines(&self) -> impl Iterator<Item = (usize, f32)> + '_ {
        self.view_zones.iter().map(|zone| (zone.anchor.map_or(0, |anchor| anchor.line + usize::from(!zone.before)), zone.height))
    }

    pub fn view_zone(&self, id: u32) -> Option<&ViewZone> {
        self.view_zones.iter().find(|zone| zone.id == id)
    }

    /// viewZones.ts `_computeWhitespaceProps`: the view lines above the zone; a zone in a folded range is not shown
    /// (`showInHiddenAreas` false), `None`.
    fn zone_view_position(&self, zone: &ViewZone) -> Option<usize> {
        let Some(anchor) = zone.anchor else { return Some(0) };
        let view_line = self.view_line(anchor.line);
        (self.model_line(view_line) == anchor.line).then_some(view_line + usize::from(!zone.before))
    }

    /// The shown zones as (view lines above, height), in the order linesLayout.ts sorts them.
    pub fn shown_zones(&self) -> Vec<(usize, f32)> {
        let mut zones: Vec<(usize, f32)> = self.view_zones.iter().filter_map(|zone| Some((self.zone_view_position(zone)?, zone.height))).collect();
        zones.sort_by_key(|zone| zone.0);
        zones
    }

    /// `getWhitespaceAccumulatedHeightBeforeLineNumber` for a 0-based view line.
    fn zones_height_before(&self, view_line: usize) -> f32 {
        self.shown_zones().iter().filter(|zone| zone.0 <= view_line).map(|zone| zone.1).sum()
    }

    /// `getVerticalOffsetForLineNumber`: the whitespace above, the lines before and the zones before.
    pub fn line_top(&self, view_line: usize, viewport: Viewport) -> f32 {
        viewport.line_top(view_line) + self.zones_height_before(view_line)
    }

    /// `line_top` for many lines: the zones are placed once.
    pub fn line_tops(&self, viewport: Viewport) -> impl Fn(usize) -> f32 + use<> {
        let zones = ZoneHeights::new(self.shown_zones());
        move |view_line| viewport.line_top(view_line) + zones.up_to(view_line)
    }

    /// The top of a zone's whitespace (`getVerticalOffsetForWhitespaceIndex`), `None` while it is folded away.
    pub fn view_zone_top(&self, id: u32, viewport: Viewport) -> Option<f32> {
        let zone = self.view_zone(id)?;
        let position = self.zone_view_position(zone)?;
        // The zones at the same position lie in their order above the line: this one and the ones after it.
        let below: f32 = self.view_zones.iter().skip_while(|other| other.id != id).filter(|other| self.zone_view_position(other) == Some(position)).map(|other| other.height).sum();
        Some(self.line_top(position, viewport) - below)
    }

    /// `getLineNumberAtOrAfterVerticalOffset` as a 0-based view line, not clamped to the line count: an offset in
    /// a zone is the line after it.
    pub fn view_line_at(&self, offset: f32, viewport: Viewport) -> usize {
        let offset = (offset - viewport.top_whitespace).max(0.);
        let mut above = 0.;
        for (position, height) in self.shown_zones() {
            let zone_top = position as f32 * viewport.line_height + above;
            if offset < zone_top {
                break;
            }
            if offset < zone_top + height {
                return position;
            }
            above += height;
        }
        ((offset - above) / viewport.line_height).floor() as usize
    }

    /// The zones and where they go between the lines `lines`: the zones under each view line before the last, and
    /// those above the first line when `lines` starts there, with their ids.
    pub fn zones_between(&self, lines: std::ops::Range<usize>) -> Vec<(usize, f32, u32)> {
        let mut zones: Vec<(usize, f32, u32)> = self.view_zones.iter().filter_map(|zone| Some((self.zone_view_position(zone)?, zone.height, zone.id))).collect();
        zones.sort_by_key(|zone| zone.0);
        zones.into_iter().filter(|zone| (zone.0 > lines.start || zone.0 == lines.start && lines.start == 0) && zone.0 < lines.end).collect()
    }

    /// A zone follows its anchor like a decoration with `NeverGrowsWhenTypingAtEdges`.
    pub(super) fn track_view_zones(&mut self, start: Position, end: Position, text: &str) {
        let new_end = end_of(start, text);
        for zone in &mut self.view_zones {
            zone.anchor = zone.anchor.map(|anchor| tracked(anchor, start, end, new_end, false));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::LINE_HEIGHT;
    use crate::editor::edit::tests::editor;

    const VIEWPORT: Viewport = Viewport { width: 400., height: 360., char_width: 7.2, line_height: LINE_HEIGHT, sticky_scroll_lines: 0, top_whitespace: 0., stop_rendering_line_after: None, vertical_scrollbar_width: 14., horizontal_scrollbar_height: 12., scroll_beyond_last_line: true };

    #[test]
    fn a_zone_pushes_the_lines_below_it_down() {
        let mut editor = editor("a\nb\nc\nd", "\n");
        let id = editor.add_view_zone(Some(Position::new(1, 0)), 50.);
        assert_eq!(editor.line_top(1, VIEWPORT), LINE_HEIGHT);
        assert_eq!(editor.line_top(2, VIEWPORT), 2. * LINE_HEIGHT + 50.);
        assert_eq!(editor.view_zone_top(id, VIEWPORT), Some(2. * LINE_HEIGHT));
        assert_eq!(editor.view_line_at(2. * LINE_HEIGHT + 10., VIEWPORT), 2);
        assert_eq!(editor.view_line_at(2. * LINE_HEIGHT + 50. + LINE_HEIGHT + 1., VIEWPORT), 3);
        assert_eq!(editor.view_line_at(LINE_HEIGHT + 1., VIEWPORT), 1);
        assert_eq!(editor.zones_between(0..4), vec![(2, 50., id)]);
        assert_eq!(editor.zones_between(2..4), vec![]);
    }

    #[test]
    fn a_zone_above_the_first_line_comes_before_it() {
        let mut editor = editor("a\nb", "\n");
        let id = editor.add_view_zone(None, 50.);
        assert_eq!(editor.line_top(0, VIEWPORT), 50.);
        assert_eq!(editor.view_zone_top(id, VIEWPORT), Some(0.));
        assert_eq!(editor.view_line_at(10., VIEWPORT), 0);
        assert_eq!(editor.zones_between(0..2), vec![(0, 50., id)]);
        assert_eq!(editor.zones_between(1..2), vec![]);
    }

    #[test]
    fn a_zone_before_the_first_line_pushes_every_line_down() {
        let mut editor = editor("a\nb", "\n");
        let id = editor.add_view_zone_before(0, 20.);
        assert_eq!(editor.view_zone_top(id, VIEWPORT), Some(0.));
        assert_eq!(editor.line_top(0, VIEWPORT), 20.);
        let below = editor.add_view_zone_before(1, 10.);
        assert_eq!(editor.view_zone_top(below, VIEWPORT), Some(20. + LINE_HEIGHT));
        assert_eq!(editor.line_top(1, VIEWPORT), 30. + LINE_HEIGHT);
    }

    #[test]
    fn many_lines_have_the_tops_each_has_alone() {
        let mut editor = editor("a\nb\nc\nd\ne", "\n");
        let ids: Vec<u32> = [(3, 7.), (1, 50.), (1, 5.), (4, 9.)].map(|(line, height)| editor.add_view_zone(Some(Position::new(line, 0)), height)).to_vec();
        editor.add_view_zone(None, 20.);
        let alone = |editor: &OpenEditor| (0..6).map(|line| editor.line_top(line, VIEWPORT)).collect::<Vec<_>>();
        let together = |editor: &OpenEditor| (0..6).map(editor.line_tops(VIEWPORT)).collect::<Vec<_>>();
        assert_eq!(together(&editor), alone(&editor));
        editor.remove_view_zones(ids.into_iter().take(3));
        assert_eq!(together(&editor), alone(&editor));
        assert_eq!(editor.view_zones.iter().map(|zone| zone.height).collect::<Vec<_>>(), [9., 20.]);
    }

    #[test]
    fn a_zone_follows_its_line_through_edits() {
        let mut editor = editor("a\nb\nc", "\n");
        let id = editor.add_view_zone(Some(Position::new(1, 0)), 50.);
        editor.track_view_zones(Position::new(0, 0), Position::new(0, 0), "x\ny\n");
        assert_eq!(editor.view_zone(id).unwrap().anchor, Some(Position::new(3, 0)));
        editor.remove_view_zone(id);
        assert!(editor.view_zone(id).is_none());
    }
}
