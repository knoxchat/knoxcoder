use super::*;

fn term(cols: u16, rows: u16) -> Term {
    Term::new(cols, rows, Config::default())
}

fn text(term: &Term, line: i32) -> String {
    term.row(Line(line)).iter().map(|cell| cell.c).collect::<String>().trim_end().to_owned()
}

fn viewport_text(term: &Term, row: usize) -> String {
    term.viewport_rows()[row].iter().map(|cell| cell.c).collect::<String>().trim_end().to_owned()
}

#[test]
fn printed_text_and_sgr_reach_the_cells() {
    let mut term = term(10, 3);
    term.advance(b"a\x1b[1;31;48;2;1;2;3mb\x1b[4:3;58;5;9mc\x1b[0m");
    assert_eq!(text(&term, 0), "abc");
    let b = term.cell(Point::new(Line(0), Column(1)));
    assert_eq!((b.fg, b.bg), (Color::Indexed(1), Color::Spec(Rgb { r: 1, g: 2, b: 3 })));
    assert!(b.flags.contains(Flags::BOLD));
    let c = term.cell(Point::new(Line(0), Column(2)));
    assert!(c.flags.contains(Flags::UNDERCURL));
    assert_eq!(c.underline_color, Some(Color::Indexed(9)));
    let blank = term.cell(Point::new(Line(0), Column(5)));
    assert_eq!(blank, Cell::default());
}

#[test]
fn wide_characters_and_combining_marks_keep_their_cells() {
    let mut term = term(10, 2);
    term.advance("界e\u{301}".as_bytes());
    let row = term.row(Line(0));
    assert!(row[Column(0)].flags.contains(Flags::WIDE_CHAR));
    assert!(row[Column(1)].flags.contains(Flags::WIDE_CHAR_SPACER));
    assert_eq!((row[Column(2)].c, row[Column(2)].zerowidth.as_slice()), ('e', &['\u{301}'][..]));
}

#[test]
fn the_viewport_rows_match_the_rows_read_one_cell_at_a_time() {
    let mut term = term(10, 4);
    for _ in 0..6 {
        term.advance(b"\x1b[4:3;58;5;9mscroll\x1b[0m\r\n");
    }
    term.advance("\x1b[1;31ma\x1b[32mb\x1b[1;31mc\x1b[0m 界e\u{301}\r\n\x1b[44m\x1b[K\x1b[48;2;1;2;3mx\x1b[K\x1b[0m\r\n0123456789wrap\r\n".as_bytes());
    term.scroll_display(Scroll::Delta(2));
    let rows: Vec<Row> = (0..4).map(|line| term.row(Line(line - 2))).collect();
    assert!(rows[3][Column(9)].flags.contains(Flags::WRAPLINE));
    assert_eq!(term.viewport_rows(), rows);
}

#[test]
fn a_variation_selector_stays_with_its_emoji() {
    let mut term = term(10, 2);
    term.advance("✌\u{fe0f}👍".as_bytes());
    let row = term.row(Line(0));
    assert_eq!((row[Column(0)].c, row[Column(0)].zerowidth.as_slice(), row[Column(0)].flags), ('✌', &['\u{fe0f}'][..], Flags::empty()));
    assert_eq!(row[Column(1)].c, '👍');
}

#[test]
fn a_soft_wrap_marks_the_last_column_and_scrollback_keeps_lines() {
    let mut term = term(4, 2);
    term.advance(b"abcdef\r\n1\r\n2");
    assert_eq!(term.history_size(), 2);
    assert_eq!(text(&term, -2), "abcd");
    assert!(term.wraps(Line(-2)));
    assert!(term.cell(Point::new(Line(-2), Column(3))).flags.contains(Flags::WRAPLINE));
    assert!(!term.wraps(Line(-1)));
    assert_eq!(term.row(Line(-2)).line_length(), Column(4));
}

#[test]
fn the_scrollback_limit_hides_older_lines() {
    let mut term = Term::new(4, 2, Config { scrolling_history: 3, ..Config::default() });
    for line in 0..20 {
        term.advance(format!("{line}\r\n").as_bytes());
    }
    assert_eq!(term.history_size(), 3);
    assert_eq!(text(&term, -3), "16");
    term.scroll_display(Scroll::Top);
    assert_eq!(term.display_offset(), 3);
    term.scroll_display(Scroll::Delta(100));
    assert_eq!(term.display_offset(), 3);
    term.scroll_display(Scroll::Bottom);
    assert_eq!(term.display_offset(), 0);
}

#[test]
fn queries_get_xterm_js_replies() {
    let mut term = term(80, 24);
    term.set_cell_size(8, 16);
    term.advance(b"\x1b[c\x1b[>c\x1b[>q\x1b[6n\x1b[14t");
    let reply = String::from_utf8(term.take_effects().pty_write).unwrap();
    assert_eq!(reply, "\x1b[?1;2c\x1b[>0;276;0c\x1bP>|xterm.js(6.1.0-beta.337)\x1b\\\x1b[1;1R\x1b[4;384;640t");
}

/// InputHandler.ts `kittyKeyboardPush`, `kittyKeyboardQuery` and `kittyKeyboardPop`, and the flags per screen.
#[test]
fn kitty_keyboard_flags_follow_the_program_and_the_option() {
    let mut term = term(80, 24);
    assert_eq!(term.kitty_keyboard_flags(), 0);
    term.advance(b"\x1b[>5u\x1b[?u");
    assert_eq!((term.kitty_keyboard_flags(), term.take_effects().pty_write), (5, b"\x1b[?5u".to_vec()));
    term.advance(b"\x1b[?1049h");
    assert_eq!(term.kitty_keyboard_flags(), 0, "the alternate screen has its own flags");
    term.advance(b"\x1b[?1049l");
    assert_eq!(term.kitty_keyboard_flags(), 5);
    term.set_options(Config { kitty_keyboard: false, ..Config::default() });
    term.advance(b"\x1b[?u\x1b[?25$p");
    assert_eq!((term.kitty_keyboard_flags(), term.take_effects().pty_write), (0, b"\x1b[?25;1$y".to_vec()), "only the kitty query goes unanswered");
    term.set_options(Config::default());
    term.advance(b"\x1b[<u");
    assert_eq!(term.kitty_keyboard_flags(), 0);
    term.set_options(Config { kitty_keyboard: false, ..Config::default() });
    term.advance(b"\x1b[>1u");
    assert_eq!(term.kitty_keyboard_flags(), 0);
    term.set_options(Config::default());
    assert_eq!(term.kitty_keyboard_flags(), 1, "turned on, what the running program asked for applies");
}

#[test]
fn bell_title_and_modes_are_reported() {
    let mut term = term(10, 2);
    term.advance(b"\x07\x1b]0;hi\x07\x1b[?1h\x1b[?2004h\x1b[?1049h");
    let effects = term.take_effects();
    assert!(effects.bell);
    assert_eq!(effects.title.as_deref(), Some("hi"));
    let mode = term.mode();
    assert!(mode.contains(TermMode::APP_CURSOR | TermMode::BRACKETED_PASTE | TermMode::ALT_SCREEN));
    assert!(!mode.intersects(TermMode::MOUSE_MODE));
}

#[test]
fn a_selection_reads_text_and_follows_scrolled_output() {
    let mut term = term(5, 2);
    term.advance(b"ab cd\r\nef");
    term.start_selection(SelectionType::Simple, Point::new(Line(0), Column(0)), Side::Left);
    term.update_selection(Point::new(Line(1), Column(1)), Side::Right);
    assert_eq!(term.selection_to_string().as_deref(), Some("ab cd\nef"));
    term.advance(b"\r\n\r\n");
    assert_eq!(term.selection_range().map(|range| range.start.line), Some(Line(-2)));
    term.start_selection(SelectionType::Semantic, Point::new(Line(-2), Column(4)), Side::Left);
    assert_eq!(term.selection_to_string().as_deref(), Some("cd"));
    term.resize(6, 2);
    assert!(!term.has_selection());
}

#[test]
fn osc_colors_override_the_defaults() {
    let mut term = term(5, 2);
    let colors = DefaultColors { palette: [Rgb::default(); 256], foreground: Rgb { r: 1, g: 1, b: 1 }, background: Rgb::default(), cursor: Rgb::default() };
    term.set_default_colors(colors);
    term.advance(b"\x1b]4;1;rgb:ff/00/00\x07\x1b]10;?\x07");
    let overrides = term.color_overrides();
    assert_eq!(overrides[1], Some(Rgb { r: 255, g: 0, b: 0 }));
    assert_eq!(overrides[256], None);
    assert!(String::from_utf8(term.take_effects().pty_write).unwrap().starts_with("\x1b]10;rgb:0101/0101/0101"));
}

#[test]
fn synchronized_output_holds_painted_colors_while_queries_see_live_colors() {
    let mut term = term(8, 2);
    term.advance(b"\x1b]4;1;#ff0000\x07\x1b[31mred\x1b[?2026h");
    term.advance(b"\x1b]4;1;#00ff00\x07\x1b]4;1;?\x07");
    let reply = String::from_utf8(term.take_effects().pty_write).unwrap();
    assert!(reply.starts_with("\x1b]4;1;rgb:0000/ffff/0000"), "{reply:?}");
    assert_eq!(term.color_overrides()[1], Some(Rgb { r: 255, g: 0, b: 0 }));
    term.advance(b"\x1b[?2026l");
    assert_eq!(term.color_overrides()[1], Some(Rgb { r: 0, g: 255, b: 0 }));
}

#[test]
fn synchronized_output_holds_previous_frame_and_cursor_until_end_marker() {
    let mut term = term(20, 3);
    term.advance(b"frame1\x1b[?2026$p");
    assert_eq!(String::from_utf8(term.take_effects().pty_write).unwrap(), "\x1b[?2026;2$y");
    assert!(!term.is_render_held());
    assert_eq!(viewport_text(&term, 0), "frame1");

    // Begin synchronized output, hide the cursor, clear the screen and write a partial frame.
    term.advance(b"\x1b[?2026h\x1b[?25l\x1b[2J\x1b[Hpartial\x1b[?2026$p");
    let effects = term.take_effects();
    assert_eq!(String::from_utf8(effects.pty_write).unwrap(), "\x1b[?2026;1$y");
    assert!(!effects.render_hold_released);
    assert!(term.is_render_held());
    assert!(term.mode().contains(TermMode::SYNCHRONIZED_OUTPUT));
    assert_eq!(viewport_text(&term, 0), "frame1");
    assert_eq!(term.cursor().point, Point::new(Line(0), Column(7)));
    assert_eq!(term.render_cursor().point, Point::new(Line(0), Column(6)));
    assert_eq!(term.cursor_style().shape, CursorShape::Block);

    // Finish the frame and end synchronized output.
    term.advance(b" frame2\x1b[?25h\x1b[?2026l");
    let effects = term.take_effects();
    assert!(effects.render_hold_released);
    assert!(!term.is_render_held());
    assert!(!term.mode().contains(TermMode::SYNCHRONIZED_OUTPUT));
    assert_eq!(viewport_text(&term, 0), "partial frame2");
    assert_eq!(term.render_cursor().point, Point::new(Line(0), Column(14)));
    assert_eq!(term.cursor_style().shape, CursorShape::Block);
}

#[test]
fn synchronized_output_back_to_back_frames_latch_the_completed_frame() {
    let mut term = term(20, 3);
    term.advance(b"f1");
    let _ = term.take_effects();

    // Frame 2 finishes and frame 3 immediately begins in the same read chunk.
    term.advance(b"\x1b[?2026h\x1b[2J\x1b[Hf2\x1b[?2026l\x1b[?2026h\x1b[2J\x1b[Hhalf");
    let effects = term.take_effects();
    assert!(effects.render_hold_released);
    assert!(term.is_render_held());
    assert_eq!(viewport_text(&term, 0), "f2");
    assert_eq!(term.render_cursor().point, Point::new(Line(0), Column(2)));
}

#[test]
fn synchronized_output_release_scrollback_resize_and_reset() {
    let mut term = term(20, 2);
    term.advance(b"line0\r\nline1\r\nline2");
    term.advance(b"\x1b[?2026h\x1b[2J\x1b[Hpartial");
    assert!(term.is_render_held());
    assert_eq!(viewport_text(&term, 0), "line1");
    assert_eq!(viewport_text(&term, 1), "line2");

    // Scrolling into scrollback while held reads the scrolled viewport, and returning restores the held frame.
    term.scroll_display(Scroll::Delta(1));
    assert_eq!(viewport_text(&term, 0), "line0");
    term.scroll_display(Scroll::Bottom);
    assert_eq!(viewport_text(&term, 0), "line1");

    // Timeout fallback releases the hold and clears mode 2026 so a later ?2026h holds again.
    assert!(term.release_render_hold());
    assert!(!term.release_render_hold());
    assert!(!term.is_render_held());
    assert!(!term.mode().contains(TermMode::SYNCHRONIZED_OUTPUT));
    assert_eq!(viewport_text(&term, 0), "partial");

    term.advance(b"\x1b[?2026h\x1b[2J\x1b[Hnext");
    assert!(term.is_render_held());
    assert_eq!(viewport_text(&term, 0), "partial");
    term.resize(24, 2);
    assert!(!term.is_render_held());
    assert_eq!(viewport_text(&term, 0), "next");

    term.advance(b"\x1b[?2026h\x1b[2J\x1b[Hafter");
    assert!(term.is_render_held());
    term.reset();
    assert!(!term.is_render_held());
}
