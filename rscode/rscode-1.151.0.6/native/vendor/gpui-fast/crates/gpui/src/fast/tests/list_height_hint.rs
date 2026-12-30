//! Tests of `fast::list_height_hint`: a list's item height hint goes to the
//! items it makes after the first layout, so a paged list is not "near its
//! end" as soon as a page lands.
//!
//! A paged list asks for its next page when it is within a viewport of its
//! end (`near_end` below). That only works when the items not measured yet
//! count with the height they are given as a hint: otherwise the content ends
//! where the measured rows end, a page appended to it is worth nothing, and the
//! list is "near the end" again at once, whatever the position.

use std::rc::Rc;

use crate::{
    AnyElement, AppContext as _, Context, Element as _, IntoElement, ListOffset, ListState, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, list, point, px, size,
};

fn list_offset(item_ix: usize, offset: f32) -> ListOffset {
    ListOffset {
        item_ix,
        offset_in_item: px(offset),
    }
}

struct TestView {
    state: ListState,
    render_item: Rc<dyn Fn(usize) -> AnyElement>,
}

impl Render for TestView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let render_item = self.render_item.clone();
        list(self.state.clone(), move |index, _, _| render_item(index))
            .w_full()
            .h_full()
    }
}

/// How many of the list's items are measured.
fn measured(state: &ListState) -> usize {
    let state = state.0.borrow();
    let summary = state.items.summary();
    summary.count - summary.fast_unrendered.0
}

const PAGED_VIEWPORT: f32 = 300.;
const PAGED_ROW: f32 = 100.;
const PAGED_HINT: f32 = 160.;

/// What a page that asks for the next one asks: whether less than
/// `threshold` viewports of content are left below the visible part.
fn near_end(state: &ListState, threshold: f32) -> bool {
    let max = f32::from(state.max_offset_for_scrollbar().y);
    let scrolled = -f32::from(state.scroll_px_offset_for_scrollbar().y);
    max - scrolled <= PAGED_VIEWPORT * threshold
}

fn paged_list(items: usize) -> ListState {
    ListState::new(items, crate::ListAlignment::Top, px(100.))
        .with_uniform_item_height(px(PAGED_HINT))
}

fn draw_paged(cx: &mut VisualTestContext, state: &ListState, width: f32) {
    let state = state.clone();
    cx.draw(
        point(px(0.), px(0.)),
        size(px(width), px(PAGED_VIEWPORT)),
        move |_, cx| {
            cx.new(move |_| TestView {
                state,
                render_item: Rc::new(|_| div().h(px(PAGED_ROW)).w_full().into_any()),
            })
            .into_any_element()
        },
    );
}

#[gpui::test]
fn test_a_height_hint_outlives_the_first_layout(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let state = paged_list(23);
    // Before any layout every item has the hint.
    assert_eq!(
        state.max_offset_for_scrollbar().y,
        px(23. * PAGED_HINT) - px(0.)
    );

    draw_paged(cx, &state, 100.);

    // The rows shown and the overdraw are measured at 100; the others
    // still count 160 each. The first layout used to forget the hint.
    let measured = measured(&state);
    assert!(measured >= 3 && measured < 23, "{measured} rows measured");
    let content = 23. * PAGED_HINT - measured as f32 * (PAGED_HINT - PAGED_ROW);
    assert_eq!(
        f32::from(state.max_offset_for_scrollbar().y),
        content - PAGED_VIEWPORT
    );
    assert!(!near_end(&state, 1.0), "the top of 23 rows is not the end");
}

#[gpui::test]
fn test_a_page_appended_near_the_top_is_not_the_end(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let state = paged_list(23);
    draw_paged(cx, &state, 100.);
    let before = f32::from(state.max_offset_for_scrollbar().y);

    // A page of 20 items lands.
    state.splice(23..23, 20);
    assert!(
        !near_end(&state, 1.0),
        "a page landed on a list at the top: the end is not near"
    );
    assert_eq!(
        f32::from(state.max_offset_for_scrollbar().y),
        before + 20. * PAGED_HINT,
        "the new items count with the hint before they are measured"
    );
    draw_paged(cx, &state, 100.);
    assert!(
        !near_end(&state, 1.0),
        "a page landed on a list at the top, laid out: the end is not near"
    );
    // The same page after page, never near the end from the top.
    for _ in 0..5 {
        let count = state.item_count();
        state.splice(count..count, 20);
        draw_paged(cx, &state, 100.);
        assert!(!near_end(&state, 1.0));
    }
    assert_eq!(state.logical_scroll_top().item_ix, 0);
}

#[gpui::test]
fn test_the_end_is_near_when_the_user_gets_there(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let state = paged_list(23);
    draw_paged(cx, &state, 100.);

    // Scroll to within a viewport of the last item: near, once the rows
    // there are measured; and not before.
    state.scroll_to(list_offset(19, 0.));
    draw_paged(cx, &state, 100.);
    assert!(
        near_end(&state, 1.0),
        "19 of 23, 4 rows left, 300 px viewport"
    );
    state.scroll_to(list_offset(12, 0.));
    draw_paged(cx, &state, 100.);
    assert!(!near_end(&state, 1.0), "12 of 23: 11 rows left");

    // The real end: the last row's bottom is at the viewport's bottom.
    state.scroll_to_end();
    draw_paged(cx, &state, 100.);
    assert!(near_end(&state, 0.0));
    let last = state.bounds_for_item(22).expect("the last row is shown");
    assert_eq!(last.bottom(), px(PAGED_VIEWPORT));
    assert_eq!(state.is_scrolled_to_end(), Some(true));
}

#[gpui::test]
fn test_measuring_hinted_rows_does_not_move_the_row_at_the_top(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let state = paged_list(40);
    draw_paged(cx, &state, 100.);

    // Rows above the one at the top are measured (the leading overdraw),
    // 100 where the hint said 160: the offset in the content changes,
    // the row at the top does not move.
    state.scroll_to(list_offset(10, 40.));
    draw_paged(cx, &state, 100.);
    let top = state.bounds_for_item(10).expect("row 10 is shown");
    assert_eq!(top.top(), px(-40.));
    let offset_before = state.scroll_px_offset_for_scrollbar().y;

    // A page lands after the rows shown; another measure of the rows
    // before them (none left to measure: the overdraw rows were).
    state.splice(40..40, 20);
    draw_paged(cx, &state, 100.);
    assert_eq!(
        state.bounds_for_item(10).expect("row 10 is shown").top(),
        px(-40.)
    );
    assert_eq!(state.logical_scroll_top().item_ix, 10);
    assert_eq!(state.logical_scroll_top().offset_in_item, px(40.));
    assert_eq!(state.scroll_px_offset_for_scrollbar().y, offset_before);

    // Scrolling on measures rows below; the first row shown stays put
    // between the frames that measure them.
    for step in 1..=6 {
        state.scroll_by(px(37.));
        draw_paged(cx, &state, 100.);
        let (item, offset) = {
            let top = state.logical_scroll_top();
            (top.item_ix, top.offset_in_item)
        };
        let bounds = state.bounds_for_item(item).expect("the top row is shown");
        assert_eq!(bounds.top(), -offset, "step {step}: row {item}");
    }
}

#[gpui::test]
fn test_a_change_of_width_keeps_the_hint(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let state = paged_list(23);
    draw_paged(cx, &state, 100.);
    draw_paged(cx, &state, 120.);
    // Every height is forgotten at a new width (it may wrap another way),
    // and the hint stands in for it again.
    let measured = measured(&state);
    let content = 23. * PAGED_HINT - measured as f32 * (PAGED_HINT - PAGED_ROW);
    assert_eq!(
        f32::from(state.max_offset_for_scrollbar().y),
        content - PAGED_VIEWPORT
    );
    assert!(!state.0.borrow().items.summary().has_unknown_height);
}

#[gpui::test]
fn test_a_list_without_a_hint_is_as_it_was(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let state = ListState::new(23, crate::ListAlignment::Top, px(100.));
    draw_paged(cx, &state, 100.);
    let measured = measured(&state);
    // Only the measured rows count, as for any list that has no hint.
    assert_eq!(
        f32::from(state.max_offset_for_scrollbar().y),
        measured as f32 * PAGED_ROW - PAGED_VIEWPORT
    );
    state.splice(23..23, 20);
    assert!(state.0.borrow().items.summary().has_unknown_height);
    assert_eq!(
        f32::from(state.max_offset_for_scrollbar().y),
        measured as f32 * PAGED_ROW - PAGED_VIEWPORT
    );
}

#[gpui::test]
fn test_a_reset_and_a_new_hint_apply_to_what_is_spliced_later(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let state = paged_list(10);
    draw_paged(cx, &state, 100.);
    // A new hint is the hint of the items made from here on, and of the
    // ones the reset makes.
    state.reset_with_uniform_height(10, px(200.));
    state.splice(10..10, 5);
    assert_eq!(
        f32::from(state.max_offset_for_scrollbar().y),
        15. * 200. - PAGED_VIEWPORT
    );
    // A plain reset keeps the hint that was set.
    state.reset(4);
    state.splice(4..4, 1);
    assert_eq!(
        f32::from(state.max_offset_for_scrollbar().y),
        5. * 200. - PAGED_VIEWPORT
    );
}
