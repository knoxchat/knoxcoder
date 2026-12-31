//! Wrapping right-to-left and mixed-direction text in reading order
//! (gpui-kit#3442).
//!
//! The platform shapes a whole paragraph as one line, its glyphs in display
//! order: a paragraph that opens with Arabic is laid out right to left, its
//! opening at the right end. `LineLayout::compute_wrap_boundaries` cuts that
//! line into rows from left to right, so the opening lands on the last row
//! and the closing punctuation opens the first one.
//!
//! Lines are broken in reading order instead (UAX #9 section 3.4): each row
//! takes the next stretch of text that fits, at the line break opportunities
//! of UAX #14, measured by the advances of its glyphs, and keeps those
//! glyphs in the order the whole paragraph displays them. Taking the glyphs
//! of a stretch of text in the paragraph's display order is the same as
//! reordering the stretch on its own with the paragraph's embedding levels
//! (rule L2), so every row reads as it should without shaping it again.
//!
//! The rows are laid end to end in one line, each row's glyphs contiguous, so
//! the wrapped layout keeps upstream's shape: a row is the glyphs between two
//! wrap boundaries. Text without right-to-left characters is left as
//! upstream wraps it.

use crate::text_system::LineWrapper;
use crate::{LineLayout, Pixels, ShapedRun, WrapBoundary, px};
use smallvec::SmallVec;
use std::sync::Arc;

/// Rewraps `layout`, which upstream wrapped at `boundaries`, in reading
/// order when `text` holds right-to-left characters.
pub(crate) fn wrap_in_reading_order(
    layout: Arc<LineLayout>,
    boundaries: SmallVec<[WrapBoundary; 1]>,
    text: &str,
    wrap_width: Option<Pixels>,
    max_lines: Option<usize>,
) -> (Arc<LineLayout>, SmallVec<[WrapBoundary; 1]>) {
    match wrap_width {
        Some(wrap_width) if !boundaries.is_empty() && has_rtl(text) => {
            let (layout, boundaries) = rewrap(&layout, text, wrap_width, max_lines);
            (Arc::new(layout), boundaries)
        }
        _ => (layout, boundaries),
    }
}

/// Whether `text` holds characters written right to left: Hebrew, Arabic,
/// Syriac, Thaana, N'Ko and the other scripts of their blocks, their
/// presentation forms, or an explicit right-to-left mark or embedding.
fn has_rtl(text: &str) -> bool {
    !text.is_ascii()
        && text.chars().any(|c| {
            matches!(
                c,
                '\u{0590}'..='\u{08FF}'
                    | '\u{200F}'
                    | '\u{202B}'
                    | '\u{202E}'
                    | '\u{2067}'
                    | '\u{FB1D}'..='\u{FDFF}'
                    | '\u{FE70}'..='\u{FEFF}'
                    | '\u{10800}'..='\u{10FFF}'
                    | '\u{1E800}'..='\u{1EFFF}'
            )
        })
}

/// A glyph of the shaped line, in display order.
struct Placed {
    run_ix: usize,
    glyph_ix: usize,
    /// How far the next glyph in display order starts after this one.
    advance: Pixels,
}

fn rewrap(
    layout: &LineLayout,
    text: &str,
    wrap_width: Pixels,
    max_lines: Option<usize>,
) -> (LineLayout, SmallVec<[WrapBoundary; 1]>) {
    // The glyphs in display order, left to right.
    let mut placed: Vec<(Pixels, usize, usize)> = layout
        .runs
        .iter()
        .enumerate()
        .flat_map(|(run_ix, run)| {
            run.glyphs
                .iter()
                .enumerate()
                .map(move |(glyph_ix, glyph)| (glyph.position.x, run_ix, glyph_ix))
        })
        .collect();
    placed.sort_by(|a, b| a.0.0.total_cmp(&b.0.0));
    let placed: Vec<Placed> = placed
        .iter()
        .enumerate()
        .map(|(ix, &(x, run_ix, glyph_ix))| {
            let next_x = placed.get(ix + 1).map_or(layout.width, |next| next.0);
            Placed {
                run_ix,
                glyph_ix,
                advance: (next_x - x).max(px(0.)),
            }
        })
        .collect();
    let index_of = |glyph: &Placed| layout.runs[glyph.run_ix].glyphs[glyph.glyph_ix].index;

    // The clusters in reading order: the text index each starts at and the
    // width of its glyphs.
    let mut clusters: Vec<(usize, Pixels)> = placed
        .iter()
        .map(|glyph| (index_of(glyph), glyph.advance))
        .collect();
    clusters.sort_by_key(|(index, _)| *index);
    clusters.dedup_by(|cluster, previous| {
        let same = cluster.0 == previous.0;
        if same {
            previous.1 += cluster.1;
        }
        same
    });

    // Where each row starts, as a position in `clusters`.
    let mut breaks = LineWrapper::break_indices(text).peekable();
    let mut row_starts = vec![0];
    let mut row_start = 0;
    let mut row_width = px(0.);
    let mut last_break = None;
    for (ix, &(index, width)) in clusters.iter().enumerate() {
        while breaks.next_if(|at| *at < index).is_some() {}
        if ix > row_start && breaks.peek() == Some(&index) {
            last_break = Some(ix);
        }
        row_width += width;
        // Trailing white space hangs past the end of its row.
        if text[index..].starts_with(char::is_whitespace) {
            continue;
        }
        if row_width > wrap_width && ix > row_start {
            if max_lines.is_some_and(|max_lines| row_starts.len() >= max_lines) {
                break;
            }
            row_start = last_break.take().unwrap_or(ix);
            row_starts.push(row_start);
            row_width = clusters[row_start..=ix]
                .iter()
                .map(|(_, width)| *width)
                .sum();
        }
    }
    let row_text_starts: Vec<usize> = row_starts.iter().map(|ix| clusters[*ix].0).collect();

    // Each row's glyphs, in display order, rows laid end to end.
    let mut rows: Vec<Vec<&Placed>> = vec![Vec::new(); row_starts.len()];
    for glyph in &placed {
        let row = row_text_starts.partition_point(|start| *start <= index_of(glyph)) - 1;
        rows[row].push(glyph);
    }
    let mut runs: Vec<ShapedRun> = Vec::new();
    let mut boundaries = SmallVec::new();
    let mut x = px(0.);
    for (row_ix, row) in rows.iter().enumerate() {
        let mut previous_run = None;
        for glyph in row {
            if previous_run != Some(glyph.run_ix) {
                if previous_run.is_none() && row_ix > 0 {
                    boundaries.push(WrapBoundary {
                        run_ix: runs.len(),
                        glyph_ix: 0,
                    });
                }
                previous_run = Some(glyph.run_ix);
                runs.push(ShapedRun {
                    font_id: layout.runs[glyph.run_ix].font_id,
                    glyphs: Default::default(),
                });
            }
            let mut shaped = layout.runs[glyph.run_ix].glyphs[glyph.glyph_ix].clone();
            shaped.position.x = x;
            x += glyph.advance;
            runs.last_mut().unwrap().glyphs.push(shaped);
        }
    }

    let layout = LineLayout {
        font_size: layout.font_size,
        width: x,
        ascent: layout.ascent,
        descent: layout.descent,
        runs,
        len: layout.len,
    };
    (layout, boundaries)
}

#[cfg(test)]
mod tests {
    use super::{LineLayout, ShapedRun, WrapBoundary, px, wrap_in_reading_order};
    use crate::{FontId, GlyphId, ShapedGlyph, point};
    use std::sync::Arc;

    /// A line shaped like CoreText shapes `text` as a right-to-left
    /// paragraph whose every character is one glyph `advance` wide: the
    /// characters of `display` (the text in display order, left to right,
    /// each paired with its index in `text`).
    fn shaped(text: &str, display: &[usize], advance: f32) -> LineLayout {
        let glyphs: Vec<_> = display
            .iter()
            .enumerate()
            .map(|(column, &index)| ShapedGlyph {
                id: GlyphId(0),
                position: point(px(advance * column as f32), px(0.)),
                index,
                is_emoji: false,
            })
            .collect();
        LineLayout {
            font_size: px(16.),
            width: px(advance * glyphs.len() as f32),
            ascent: px(12.),
            descent: px(4.),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                glyphs: crate::ShapedGlyphs::from_vec(glyphs),
            }],
            len: text.len(),
        }
    }

    /// Each row's characters, in display order.
    fn rows(text: &str, layout: &LineLayout, boundaries: &[WrapBoundary]) -> Vec<String> {
        let mut rows = vec![String::new()];
        let mut boundaries = boundaries.iter().peekable();
        for (run_ix, run) in layout.runs.iter().enumerate() {
            for (glyph_ix, glyph) in run.glyphs.iter().enumerate() {
                if boundaries
                    .next_if_eq(&&WrapBoundary { run_ix, glyph_ix })
                    .is_some()
                {
                    rows.push(String::new());
                }
                rows.last_mut()
                    .unwrap()
                    .push(text[glyph.index..].chars().next().unwrap());
            }
        }
        rows
    }

    /// "אבג def ghi." as a right-to-left paragraph displays, left to right:
    /// ".def ghi גבא", the space after the Hebrew between "ghi" and it.
    fn rtl_paragraph() -> (&'static str, LineLayout) {
        let text = "אבג def ghi.";
        let index = |c: char| text.find(c).unwrap();
        let display: Vec<usize> = [
            index('.'),
            index('d'),
            index('e'),
            index('f'),
            index('f') + 1,
            index('g'),
            index('h'),
            index('i'),
            index('ג') + 2,
            index('ג'),
            index('ב'),
            index('א'),
        ]
        .into();
        (text, shaped(text, &display, 10.))
    }

    #[test]
    fn a_right_to_left_paragraph_opens_on_its_first_row() {
        let (text, layout) = rtl_paragraph();
        let upstream = layout.compute_wrap_boundaries(
            text,
            px(45.),
            None,
            &mut crate::text_system::WrapScratch::default(),
        );
        // Upstream cuts the display order, opening the paragraph last.
        assert!(
            rows(text, &layout, &upstream).last().unwrap().contains('א'),
            "upstream no longer wraps in display order; is this module still needed?"
        );

        let (layout, boundaries) =
            wrap_in_reading_order(Arc::new(layout), upstream, text, Some(px(45.)), None);
        assert_eq!(rows(text, &layout, &boundaries), [" גבא", "def ", ".ghi"]);
    }

    #[test]
    fn rows_are_laid_end_to_end() {
        let (text, layout) = rtl_paragraph();
        let upstream = smallvec::smallvec![WrapBoundary {
            run_ix: 0,
            glyph_ix: 4
        }];
        let (layout, boundaries) =
            wrap_in_reading_order(Arc::new(layout), upstream, text, Some(px(45.)), None);
        let xs: Vec<f32> = layout
            .runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .map(|g| g.position.x.0)
            .collect();
        assert_eq!(
            xs,
            (0..12)
                .map(|column| column as f32 * 10.)
                .collect::<Vec<_>>()
        );
        assert_eq!(layout.width, px(120.));
        assert_eq!(boundaries.len(), 2);
    }

    #[test]
    fn max_lines_keeps_the_rest_on_the_last_row() {
        let (text, layout) = rtl_paragraph();
        let upstream = smallvec::smallvec![WrapBoundary {
            run_ix: 0,
            glyph_ix: 4
        }];
        let (layout, boundaries) =
            wrap_in_reading_order(Arc::new(layout), upstream, text, Some(px(45.)), Some(2));
        assert_eq!(rows(text, &layout, &boundaries), [" גבא", ".def ghi"]);
    }

    #[test]
    fn left_to_right_text_is_left_as_upstream_wraps_it() {
        let text = "abc def ghi.";
        let layout = Arc::new(shaped(text, &(0..text.len()).collect::<Vec<_>>(), 10.));
        let upstream = layout.compute_wrap_boundaries(
            text,
            px(45.),
            None,
            &mut crate::text_system::WrapScratch::default(),
        );
        let (rewrapped, boundaries) =
            wrap_in_reading_order(layout.clone(), upstream.clone(), text, Some(px(45.)), None);
        assert!(Arc::ptr_eq(&rewrapped, &layout));
        assert_eq!(boundaries, upstream);
    }
}
