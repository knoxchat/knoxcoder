use super::*;
use crate::editor::word_wrap::{BREAK_AFTER, BREAK_BEFORE, Classifier, WrapOptions, WrappingIndent, line_breaks};

#[test]
fn injections_move_the_later_columns_right() {
    // "ab|cd" with a 3 column hint before `c`.
    let layout = LineLayout::new("abcd", 4, [(2, 3., "abc")]);
    assert_eq!((layout.x(1), layout.x(2), layout.char_x(2), layout.x(3)), (1., 2., 5., 6.));
    // A cursor at the hint draws before it, a range starting there after it, one ending there before it.
    assert_eq!(layout.range(2, 2), (2., 2.));
    assert_eq!(layout.range(2, 4), (5., 7.));
    assert_eq!(layout.range(0, 2), (0., 2.));
    assert_eq!(layout.width(), 7.);
}

#[test]
fn an_injection_at_the_line_end_widens_the_line() {
    let layout = LineLayout::new("ab", 4, [(2, 1.5, "")]);
    assert_eq!((layout.x(2), layout.width()), (2., 3.5));
}

#[test]
fn a_click_on_an_injection_goes_to_its_column() {
    let layout = LineLayout::new("abcd", 4, [(2, 3., "abc")]);
    assert_eq!(layout.column_at(1.4), 1);
    assert_eq!(layout.column_at(1.6), 2);
    assert_eq!(layout.column_at(3.), 2);
    assert_eq!(layout.column_at(5.4), 2);
    assert_eq!(layout.column_at(5.6), 3);
    assert_eq!(layout.column_at(20.), 4);
    assert_eq!(layout.model_visible(4.), 2.);
    // `columnFromVisibleColumn` takes the left column on a tie.
    assert_eq!(LineLayout::new("\ta", 4, []).column_at(2.), 0);
}

#[test]
fn mouse_visible_maps_injections_to_model_columns_and_keeps_the_overflow() {
    // "ab" + "abc" (3 columns wide) + "cd": layout x 6 is the model boundary after `c`, column 3.
    let layout = LineLayout::new("abcd", 4, [(2, 3., "abc")]);
    assert_eq!(layout.mouse_visible(3.), 2., "on the injection");
    assert_eq!(layout.mouse_visible(6.), 3.);
    assert_eq!(layout.mouse_visible(7.), 7., "at the rendered line's end");
    assert_eq!(layout.mouse_visible(8.), 8., "past the rendered line's end");
    // A tab snaps once to the boundary past its midpoint, not through the rounded pointer column.
    assert_eq!(LineLayout::new("\ta", 4, []).mouse_visible(2.2), 4.);
}

#[test]
fn a_hover_takes_the_char_under_the_mouse() {
    // "ab" + "abc" (3 columns wide) + "cd": a hover x on a char's right half stays on that char.
    let layout = LineLayout::new("abcd", 4, [(2, 3., "abc")]);
    assert_eq!(layout.model_x(1.8), 1.8);
    assert_eq!(layout.model_x(3.), 2.);
    assert_eq!(layout.model_x(5.5), 2.5);
    assert_eq!(layout.model_x(9.), 6.);
}

#[test]
fn hidden_text_takes_no_room() {
    // `t('ab')` with "xyz" drawn in place of the hidden "ab".
    let layout = LineLayout::new("t('ab')", 4, [(3, 3., "xyz")]).hiding(vec![Range { start: 3, end: 5 }]);
    assert_eq!((layout.char_x(3), layout.x(5), layout.width()), (6., 6., 8.));
    assert_eq!(layout.injection_x().collect::<Vec<_>>(), [(0, 3.)]);
    assert_eq!(layout.range(3, 5), (6., 6.));
    // A click on the drawn text goes to the hidden text's start, one right of it to the first char shown after it.
    assert_eq!((layout.column_at(4.), layout.column_at(6.2), layout.column_at(6.8)), (3, 5, 6));
    // A hover on the drawn text takes the hidden text's start, one after it the char under the mouse.
    assert_eq!((layout.model_x(4.), layout.model_x(6.5), layout.model_x(9.)), (3., 5.5, 8.));
}

#[test]
fn tab_stops_count_the_injected_chars() {
    // viewLineRenderer.ts `_renderLine` over "a" + "xy" + "\tb": the tab reaches visible column 4 from 3, one column.
    let layout = LineLayout::new("a\tb", 4, [(1, 2.5, "xy")]);
    assert_eq!((layout.char_x(1), layout.char_x(2), layout.visible(2)), (3.5, 4.5, 4));
    // A width-only injection (inlay hint padding) has no chars.
    assert_eq!(LineLayout::new("a\tb", 4, [(1, 0.5, "")]).char_x(2), 4.5);
}

/// #886: the caret, a selection's edges and a click follow the drawn text past a zero-width character, while a tab stop
/// still counts it (viewLineRenderer.ts `_renderLine`).
#[test]
fn a_zero_width_character_takes_no_room() {
    for c in ['\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}'] {
        // Persian "mi" + ZWNJ + "ravam", the case of the issue.
        let text = format!("می{c}روم");
        let layout = LineLayout::new(&text, 4, []);
        assert_eq!((layout.x(2), layout.x(3), layout.x(4), layout.width()), (2., 2., 3., 5.), "{c:?}");
        assert_eq!(layout.range(1, 4), (1., 3.), "{c:?}");
        assert_eq!(layout.column_at(2.8), 4, "{c:?}");
        assert_eq!(crate::editor::column_x(&text, 4, 4), 3., "{c:?}");
        assert_eq!(crate::editor::column_at_visible(&text, 2.8, 4), 4, "{c:?}");
        // A click on the right half of the char before it, through the layout as `text_position` does.
        assert_eq!(crate::editor::column_at_visible(&text, layout.model_visible(1.6), 4), 2, "{c:?}");
        assert_eq!(crate::editor::column_at_visible(&format!("{c}a"), 0., 4), 0, "{c:?}");

        let tab = format!("a{c}\tb");
        assert_eq!((crate::editor::visible_column(&tab, 3, 4), crate::editor::column_x(&tab, 3, 4)), (4, 3.), "{c:?}");
    }
}

/// #482: a line past the model's end (a caller holding another, longer model's line) lays out as an empty line
/// instead of panicking inside the window procedure.
#[test]
fn a_line_past_the_end_lays_out_empty() {
    let editor = crate::editor::edit::tests::editor("one line", "\n");
    assert_eq!(editor.line_layout(5886), LineLayout::new("", 4, []));
}

#[test]
fn an_injection_moves_with_the_text_typed_before_it() {
    let mut editor = crate::editor::edit::tests::editor("let x = f(1);", "\n");
    let hint = |column| InjectedText { position: Position::new(0, column), columns: 3., content: "abc".into(), wrap: WrapWidth::Chars, owner: InjectionOwner::InlayHint, id: 0, at_range_start: true };
    editor.set_injected_text(InjectionOwner::InlayHint, vec![hint(10)]);
    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(0, 0))]);
    editor.type_text("  ");
    assert_eq!(editor.injected_text_on(0)[0].position, Position::new(0, 12));
    // Typed at its own column, the text goes after an injection at its range's start.
    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(0, 12))]);
    editor.type_text("x");
    assert_eq!(editor.injected_text_on(0)[0].position, Position::new(0, 12));
    assert_eq!(editor.line_layout(0).char_x(12), 15.);
    editor.set_injected_text(InjectionOwner::InlayHint, Vec::new());
    assert!(editor.injected_text_on(0).is_empty());
}

/// modelLineProjectionData.ts with an inlay hint's `Right` stop: Right stops after the hint, then passes the char;
/// Left from there stops after it and skips the stop before it.
#[test]
fn cursor_moves_stop_after_an_inlay_hint() {
    let mut editor = crate::editor::edit::tests::editor("abcd\nf(1);\nabcd", "\n");
    let hint = |column| InjectedText { position: Position::new(1, column), columns: 3., content: "abc".into(), wrap: WrapWidth::Chars, owner: InjectionOwner::InlayHint, id: 0, at_range_start: true };
    editor.set_injected_text(InjectionOwner::InlayHint, vec![hint(2), hint(5)]);
    let head = |editor: &OpenEditor| (editor.selection().head.column, editor.head_past_injections(0));
    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(1, 1))]);
    let mut heads = Vec::new();
    for right in [true, true, false, false] {
        editor.move_horizontally(right, false);
        heads.push(head(&editor));
    }
    assert_eq!(heads, [(2, 1), (3, 0), (2, 1), (1, 0)]);
    assert_eq!(editor.line_layout(1).cursor_x(2, 1), 5.);
    // Down onto the hint's column lands after it, up before it.
    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(0, 2))]);
    editor.move_vertically(true, false, 1);
    assert_eq!(head(&editor), (2, 1));
    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(2, 2))]);
    editor.move_vertically(false, false, 1);
    assert_eq!(head(&editor), (2, 0));
    // `MoveOperations.vertical` counts the hint's chars of the view line "f(abc1);abc": down from "f(1|" keeps visible
    // column 6, up from "abcd|" lands in the hint and goes before it.
    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(1, 3))]);
    editor.move_vertically(true, false, 1);
    assert_eq!(editor.selection().head, Position::new(2, 4));
    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(2, 4))]);
    editor.move_vertically(false, false, 1);
    assert_eq!(head(&editor), (2, 0));
    // End goes to the view line's max column, after a hint at the line's end.
    editor.move_to_line_edge(true, false);
    assert_eq!(head(&editor), (5, 1));
}

/// mouseTarget.ts hit test, then `normalizePosition` with `PositionAffinity.None`: a press past the middle of a hint's
/// last char, or on the first half of the char after it, rests after the hint; a selection with its head there covers it.
#[test]
fn a_press_past_the_middle_of_a_hints_last_char_lands_after_it() {
    let layout = LineLayout::new("abcd", 4, [(2, 3., "abc")]);
    assert_eq!([1.6, 4.4, 4.6, 5.4, 5.6].map(|x| layout.position_at(x)), [(2, 0), (2, 0), (2, 1), (2, 1), (3, 0)]);
    let mut editor = crate::editor::edit::tests::editor("abcd", "\n");
    let hint = InjectedText { position: Position::new(0, 2), columns: 3., content: "abc".into(), wrap: WrapWidth::Chars, owner: InjectionOwner::InlayHint, id: 0, at_range_start: true };
    editor.set_injected_text(InjectionOwner::InlayHint, vec![hint]);
    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(0, 2))]);
    editor.click_past_injections(0, 4.6);
    assert_eq!(editor.head_past_injections(0), 1, "the click lands after the hint");
    // Shift+Right from "a|b" stops after the hint, so the selection of `b` covers it.
    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(0, 1))]);
    editor.move_horizontally(true, true);
    assert_eq!(editor.selection_x(0, &editor.line_layout(0), 0, 1, 2), (1., 5.));
}

/// `normalizeOffsetInInputWithInjectionsAroundInjections` with `PositionAffinity.None`.
#[test]
fn a_cursor_rests_at_the_injections_stops() {
    use CursorStops::{Both, Left, Right};
    // Ghost text has no stop after it, a color box both.
    assert_eq!((cursor_stop(&[Left], usize::MAX), cursor_stop(&[Both], 1), cursor_stop(&[Both], 0)), (0, 1, 0));
    // After a `Right` stop the cursor stays, after a `Left` only stop it goes back before it.
    assert_eq!((cursor_stop(&[Right, Left], 1), cursor_stop(&[Left, Right], 1), cursor_stop(&[Right, Right], 1)), (1, 0, 1));
    assert_eq!(cursor_stop(&[], 3), 0);
}

/// viewLine.ts `_readPixelOffset`: on an empty line with decoration content before and after it, the cursor sits at
/// the left edge of the first `after` content, wherever the press lands; with only `before` content, past it.
#[test]
fn a_cursor_on_an_empty_line_sits_between_before_and_after_content() {
    let mut editor = crate::editor::edit::tests::editor("\nx", "\n");
    let content = |id, at_range_start| InjectedText { position: Position::new(0, 0), columns: 2., content: "ab".into(), wrap: WrapWidth::Chars, owner: InjectionOwner::DecorationContent, id, at_range_start };
    editor.set_injected_text(InjectionOwner::DecorationContent, vec![content(0, true), content(1, false)]);
    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(0, 0))]);
    assert_eq!(editor.drawn_past_injections(0), 1, "a keyboard caret");
    for x in [0.5, 2.5, 3.9] {
        editor.click_past_injections(0, x);
        assert_eq!(editor.drawn_past_injections(0), 1, "a press at {x}");
    }
    editor.set_injected_text(InjectionOwner::DecorationContent, vec![content(0, true)]);
    assert_eq!(editor.drawn_past_injections(0), 1, "only before content");
    editor.set_injected_text(InjectionOwner::DecorationContent, vec![content(1, false)]);
    assert_eq!(editor.drawn_past_injections(0), 0, "only after content");
}

fn wrap_options() -> WrapOptions {
    WrapOptions {
        column: 10,
        viewport_wrapping: false,
        tab_size: 4,
        indent: WrappingIndent::None,
        keep_all: false,
        wrap_on_escaped_line_feeds: false,
        columns_for_full_width_char: 2.,
        two_cell_full_width: false,
        break_before: BREAK_BEFORE.into(),
        break_after: BREAK_AFTER.into(),
    }
}

fn injection(column: usize, columns: f32, content: &str, wrap: WrapWidth) -> InjectedText {
    InjectedText { position: Position::new(0, column), columns, content: content.into(), wrap, owner: InjectionOwner::InlayHint, id: 0, at_range_start: true }
}

#[test]
fn wrapping_counts_the_injected_width_and_breaks_before_it() {
    let options = wrap_options();
    let classifier = Classifier::new(BREAK_BEFORE, BREAK_AFTER);
    assert_eq!(line_breaks(&classifier, "aaaa bbbb", &options, &[]), None);
    // A 4 column hint before `bbbb` makes the line 13 columns: the hint goes to the second view line with it.
    let breaks = line_breaks(&classifier, "aaaa bbbb", &options, &[injection(5, 4., "", WrapWidth::Fixed)]).unwrap();
    assert_eq!(breaks.offsets, [5, 9]);
    // The tab after "a" + "xy" takes one column, so "a\tbbbbb" stays 9 columns wide.
    assert_eq!(line_breaks(&classifier, "a\tbbbbb", &options, &[injection(1, 2., "xy", WrapWidth::Chars)]), None);
}

/// monospaceLineBreaksComputer.ts measures a hint's label chars and its `paddingLeft` whitespace, not its padding
/// box: "ab |_[cccc |dddd]_|xy" breaks inside the hint before `dddd`, past the whitespace, the box's left side and 5
/// label chars. Each view line's span of the label draws its own box (inlayHintsController.ts `cssProperties.padding`
/// on the label's class), so the first ends past its right side too.
#[test]
fn wrapping_a_padded_inlay_hint_skips_its_padding_box() {
    let classifier = Classifier::new(BREAK_BEFORE, BREAK_AFTER);
    let hint = |first_part_end, last_part_start| injection(3, 13., "cccc dddd", WrapWidth::Hint { left: 1., right: 1., padding: 1., first_part_end, last_part_start });
    let breaks = line_breaks(&classifier, "ab xy", &wrap_options(), &[hint(9, 0)]).unwrap();
    assert_eq!(breaks.offsets, [3, 5]);
    assert!((breaks.injected[0] - 8.).abs() < 1e-4, "{:?}", breaks.injected);
    assert_eq!(breaks.hint_splits, [(0, 5)]);
    // Label parts "cccc " and "dddd": the wrap between them cuts no span.
    let breaks = line_breaks(&classifier, "ab xy", &wrap_options(), &[hint(5, 5)]).unwrap();
    assert!((breaks.injected[0] - 7.).abs() < 1e-4, "{:?}", breaks.injected);
    assert_eq!(breaks.hint_splits, []);
}

#[test]
fn shaped_layout_aligns_thai_clusters_with_injections_and_clicks() {
    let shaped: Rc<[f32]> = Rc::from([0., 1., 2., 2., 2., 3., 3., 3.]);
    let layout = LineLayout::with_text_x("aที่นี่", 4, Some(shaped), [(4, 2., "in")]);
    assert_eq!(layout.cluster_bounds(0), 0..1);
    assert_eq!(layout.cluster_bounds(1), 1..4);
    assert_eq!(layout.cluster_bounds(2), 1..4);
    assert_eq!(layout.cluster_bounds(3), 1..4);
    assert_eq!(layout.cluster_bounds(4), 4..7);
    assert_eq!(layout.cluster_bounds(7), 7..7);

    assert_eq!((layout.x(0), layout.x(1), layout.x(4), layout.char_x(4), layout.x(7)), (0., 1., 2., 4., 5.));
    // Clicks snap to grapheme cluster boundaries and injections, never inside combining marks.
    assert_eq!(layout.column_at(0.4), 0);
    assert_eq!(layout.column_at(1.2), 1);
    assert_eq!(layout.column_at(1.6), 4);
    assert_eq!(layout.position_at(2.5), (4, 0));
    assert_eq!(layout.position_at(3.6), (4, 1));
    assert_eq!(layout.column_at(4.6), 7);

    // Zero-width format characters keep a click stop before them (#886 / #932), while ZWJ emoji stay one cluster.
    for c in ['\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}'] {
        let text = format!("می{c}روم");
        assert_eq!(LineLayout::new(&text, 4, []).column_at(1.6), 2, "{c:?}");
    }
    let thai_zwnj = LineLayout::new("ที่\u{200C}นี่", 4, []);
    assert_eq!((thai_zwnj.cluster_bounds(0), thai_zwnj.cluster_bounds(3), thai_zwnj.cluster_bounds(4)), (0..3, 3..4, 4..7));
    let zwj_emoji = LineLayout::new("👨\u{200D}👩\u{200D}👧", 4, []);
    assert_eq!(zwj_emoji.cluster_bounds(0), 0..5);
}

#[test]
fn open_editor_shaped_line_cache_aligns_columns_and_vertical_cursor_moves() {
    let mut editor = crate::editor::edit::tests::editor("ที่นี่มีน้ำ\nabcdef\nabcdef", "\n");
    let shaped: Rc<[f32]> = Rc::from([0., 1., 1., 1., 2., 2., 2., 3., 3., 5., 5., 5.]);
    editor.set_shaped_context(7, None);
    editor.store_shaped_line(0, shaped);
    assert!(!editor.needs_shaping(0));

    assert_eq!(editor.column_x_of(0, 6), 2.);
    assert_eq!(editor.column_x_of(0, 8), 3.);
    assert_eq!(editor.column_x_of(0, 11), 5.);
    assert_eq!(editor.column_at_x(0, 2.2), 6);
    assert_eq!(editor.column_at_x(0, 4.8), 11);

    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(1, 3))]);
    editor.move_vertically(false, false, 1);
    assert_eq!(editor.selection().head, Position::new(0, 8));
    editor.move_vertically(true, false, 1);
    assert_eq!(editor.selection().head, Position::new(1, 3));

    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(2, 3))]);
    editor.move_vertically(false, false, 2);
    assert_eq!(editor.selection().head, Position::new(0, 8));
    editor.move_vertically(true, false, 2);
    assert_eq!(editor.selection().head, Position::new(2, 3));

    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(0, 0))]);
    editor.type_text("x");
    assert!(editor.needs_shaping(0));
}

#[test]
fn injection_inside_a_combining_cluster_only_takes_clicks_within_its_bounds() {
    let layout = LineLayout::with_text_x("a\u{301}", 4, Some(Rc::from([0., 1., 1.])), [(1, 2., "in")]);
    assert_eq!(layout.position_at(0.), (0, 0));
    assert_eq!(layout.position_at(1.), (1, 0));
    assert_eq!(layout.position_at(2.9), (1, 1));
    assert_eq!(layout.position_at(3.), (2, 0));
}

#[test]
fn moving_down_twice_at_a_shaped_document_end_resets_the_preferred_column() {
    let mut editor = crate::editor::edit::tests::editor("abcdef\na\u{301}", "\n");
    editor.set_shaped_context(7, None);
    editor.store_shaped_line(1, Rc::from([0., 1., 1.]));
    editor.set_selections(vec![crate::editor::Selection::caret(Position::new(0, 5))]);
    editor.move_vertically(true, false, 1);
    assert_eq!(editor.selection().head, Position::new(1, 2));
    editor.move_vertically(true, false, 1);
    editor.move_vertically(false, false, 1);
    assert_eq!(editor.selection().head, Position::new(0, 1));
}
