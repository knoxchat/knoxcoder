// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A character of the test font is 6 pixels wide at this size.

use std::cell::Cell;

use gpui::{Context, Modifiers, ParentElement, Render, TestAppContext, VisualTestContext, point, rgb};

use super::*;

struct Page {
    selection: Selection,
    rows: Vec<Vec<Rc<RichText>>>,
    /// The first row that shows.
    top: usize,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.selection.begin_frame(rgb(0x264f78));
        let rows = self.rows.iter().enumerate().skip(self.top).take(2);
        let draw = |(row, texts): (usize, &Vec<Rc<RichText>>)| {
            let texts = texts.iter().enumerate().map(|(place, text)| text.draw(TextKey(row, place), &self.selection));
            div().flex().flex_col().children(texts)
        };
        div().size_full().child(self.selection.listener()).child(div().w(px(60.)).flex().flex_col().children(rows.map(draw)))
    }
}

fn text(text: &str) -> RichText {
    let mut content = RichText::new(10., 20.);
    content.push(text, gpui::font("test"), rgb(0xcccccc));
    content
}

fn open(cx: &mut TestAppContext, rows: Vec<Vec<RichText>>) -> (gpui::Entity<Page>, Selection, &mut VisualTestContext) {
    let rows = rows.into_iter().map(|row| row.into_iter().map(Rc::new).collect()).collect();
    let (page, cx) = cx.add_window_view(|_, _| Page { selection: Selection::default(), rows, top: 0 });
    let selection = cx.update(|_, cx| page.read(cx).selection.clone());
    (page, selection, cx)
}

fn at(column: f32, row: f32) -> Point<Pixels> {
    point(px(6. * column), px(10. + 20. * row))
}

fn drag(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
}

#[gpui::test]
fn a_drag_selects_across_texts_and_rows(cx: &mut TestAppContext) {
    let (page, selection, cx) = open(cx, vec![vec![text("one two three"), text("four")], vec![text("five")], vec![text("six seven")]]);
    // "one two " wraps before "three".
    drag(cx, at(4., 0.), at(2., 2.));
    assert_eq!(selection.text().as_deref(), Some("two three\nfo"));
    // The page scrolls while the mouse is down: the row that went away stays selected.
    cx.simulate_mouse_move(at(9., 3.), MouseButton::Left, Modifiers::none());
    page.update(cx, |page, cx| {
        page.top = 1;
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_mouse_move(at(3., 1.), MouseButton::Left, Modifiers::none());
    assert_eq!(selection.text().as_deref(), Some("two three\nfour\n\nfive\n\nsix"));
    cx.simulate_mouse_up(at(3., 1.), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(at(0., 0.), None, Modifiers::none());
    assert_eq!(selection.text().as_deref(), Some("two three\nfour\n\nfive\n\nsix"), "the button is up");
    cx.simulate_mouse_down(at(20., 8.), MouseButton::Left, Modifiers::none());
    assert!(selection.is_empty(), "a click beside the texts ends it");
}

#[gpui::test]
fn clicks_select_a_word_and_a_line(cx: &mut TestAppContext) {
    let (_, selection, cx) = open(cx, vec![vec![text("one two\nmore")]]);
    let click = |count| MouseDownEvent { position: at(5., 0.), button: MouseButton::Left, click_count: count, ..Default::default() };
    cx.simulate_event(click(2));
    assert_eq!(selection.text().as_deref(), Some("two"));
    cx.simulate_event(click(3));
    assert_eq!(selection.text().as_deref(), Some("one two"));
    selection.select_all();
    assert_eq!(selection.text().as_deref(), Some("one two\nmore"));
    cx.simulate_mouse_down(at(3., 0.), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at(3., 0.), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_down(at(2., 1.), MouseButton::Left, Modifiers::shift());
    assert_eq!(selection.text().as_deref(), Some(" two\nmo"));
}

#[gpui::test]
fn a_link_opens_on_a_click_and_not_after_a_drag(cx: &mut TestAppContext) {
    let opened = Rc::new(Cell::new(0));
    let mut content = text("see ");
    let (start, count) = (content.text().len(), opened.clone());
    content.push("the docs", gpui::font("test"), rgb(0x159994));
    content.link_from(start, "https://example.com".into(), Rc::new(move |_, _| count.set(count.get() + 1)));
    let (_, selection, cx) = open(cx, vec![vec![content]]);
    cx.simulate_click(at(1., 0.), Modifiers::none());
    assert_eq!(opened.get(), 0);
    cx.simulate_click(at(5., 0.), Modifiers::none());
    // It goes on in the second row.
    cx.simulate_click(at(1., 1.), Modifiers::none());
    assert_eq!(opened.get(), 2);
    drag(cx, at(4., 0.), at(7., 0.));
    cx.simulate_mouse_up(at(7., 0.), MouseButton::Left, Modifiers::none());
    assert_eq!((opened.get(), selection.text().as_deref()), (2, Some("the")));
}
