//! monospaceLineBreaksComputer.test.ts without the injected text cases (the port has no injected text). The
//! incremental cases compare `createLineBreaksFromPreviousLineBreaks` with a fresh computation; the port always
//! computes fresh, so they check both fresh results.

use super::*;
use crate::editor::{EditorGroup, TextDocument};

struct Case {
    before: &'static str,
    after: &'static str,
    tab_size: usize,
    columns_for_full_width_char: f64,
    two_cells: bool,
    indent: WrappingIndent,
    keep_all: bool,
    escaped: bool,
}

impl Case {
    fn new(before: &'static str, after: &'static str) -> Self {
        Case { before, after, tab_size: 4, columns_for_full_width_char: 2., two_cells: false, indent: WrappingIndent::None, keep_all: false, escaped: false }
    }

    fn defaults() -> Self {
        Case::new(BREAK_BEFORE, BREAK_AFTER)
    }

    fn indent(mut self, indent: WrappingIndent) -> Self {
        self.indent = indent;
        self
    }

    fn full_width(mut self, columns: f64, two_cells: bool) -> Self {
        (self.columns_for_full_width_char, self.two_cells) = (columns, two_cells);
        self
    }

    fn options(&self, column: usize) -> WrapOptions {
        WrapOptions {
            column,
            viewport_wrapping: false,
            tab_size: self.tab_size,
            indent: self.indent,
            keep_all: self.keep_all,
            wrap_on_escaped_line_feeds: self.escaped,
            columns_for_full_width_char: self.columns_for_full_width_char,
            two_cell_full_width: self.two_cells,
            break_before: self.before.into(),
            break_after: self.after.into(),
        }
    }

    fn breaks(&self, column: isize, text: &str) -> Option<LineBreaks> {
        if column == -1 {
            return None;
        }
        let options = self.options(column as usize);
        line_breaks(&Classifier::new(self.before, self.after), text, &options, &[])
    }

    fn annotated(&self, column: isize, text: &str) -> String {
        to_annotated(text, self.breaks(column, text).as_ref())
    }

    /// `assertLineBreaks`.
    fn check(&self, column: isize, annotated: &str) -> Option<LineBreaks> {
        let text = annotated.replace('|', "");
        assert_eq!(self.annotated(column, &text), annotated);
        self.breaks(column, &text)
    }

    /// `assertIncrementalLineBreaks`: both widths computed fresh.
    fn check_both(&self, text: &str, first: (isize, &str), second: (isize, &str)) {
        assert_eq!(first.1.replace('|', ""), text);
        assert_eq!(second.1.replace('|', ""), text);
        assert_eq!(self.annotated(first.0, text), first.1);
        assert_eq!(self.annotated(second.0, text), second.1);
    }
}

fn to_annotated(text: &str, breaks: Option<&LineBreaks>) -> String {
    let Some(breaks) = breaks else { return text.to_string() };
    let mut out = String::new();
    let mut previous = 0;
    for (i, c) in text.chars().enumerate() {
        let segment = breaks.segment_of(i);
        if segment != previous {
            previous = segment;
            out.push('|');
        }
        out.push(c);
    }
    out
}

#[test]
fn monospace_line_breaks_computer() {
    let case = Case::new("(", "\t).");
    case.check(5, "");
    case.check(5, "aaa");
    case.check(5, "aaaaa");
    case.check(-1, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    case.check(5, "aaaaa|a");
    case.check(5, "aaaaa|.");
    case.check(5, "aaaaa|a.|aaa.|aa");
    case.check(5, "aaaaa|a..|aaa.|aa");
    case.check(5, "aaaaa|a...|aaa.|aa");
    case.check(5, "aaaaa|a....|aaa.|aa");
    case.check(5, "\t");
    case.check(5, "\t|aaa");
    case.check(5, "\t|a\t|aa");
    case.check(5, "aa\ta");
    case.check(5, "aa\t|aa");
    case.check(5, "aaa.|aa");
    case.check(5, "aaa(.|aa");
    case.check(5, "aaa))|).aaa");
    case.check(5, "aaa))|).|aaaa");
    case.check(5, "aaa)|().|aaa");
    case.check(5, "aaa|(().|aaa");
    case.check(5, "aa.|(().|aaa");
    case.check(5, "aa.|(.).|aaa");
}

#[test]
fn incremental_1() {
    let case = Case::defaults();
    case.check_both("just some text and more", (10, "just some |text and |more"), (15, "just some text |and more"));
    case.check_both(
        "Cu scripserit suscipiantur eos, in affert pericula contentiones sed, cetero sanctus et pro. Ius vidit magna regione te, sit ei elaboraret liberavisse. Mundi verear eu mea, eam vero scriptorem in, vix in menandri assueverit. Natum definiebas cu vim. Vim doming vocibus efficiantur id. In indoctum deseruisse voluptatum vim, ad debitis verterem sed.",
        (47, "Cu scripserit suscipiantur eos, in affert |pericula contentiones sed, cetero sanctus et |pro. Ius vidit magna regione te, sit ei |elaboraret liberavisse. Mundi verear eu mea, |eam vero scriptorem in, vix in menandri |assueverit. Natum definiebas cu vim. Vim |doming vocibus efficiantur id. In indoctum |deseruisse voluptatum vim, ad debitis verterem |sed."),
        (142, "Cu scripserit suscipiantur eos, in affert pericula contentiones sed, cetero sanctus et pro. Ius vidit magna regione te, sit ei elaboraret |liberavisse. Mundi verear eu mea, eam vero scriptorem in, vix in menandri assueverit. Natum definiebas cu vim. Vim doming vocibus efficiantur |id. In indoctum deseruisse voluptatum vim, ad debitis verterem sed."),
    );
    case.check_both(
        "An his legere persecuti, oblique delicata efficiantur ex vix, vel at graecis officiis maluisset. Et per impedit voluptua, usu discere maiorum at. Ut assum ornatus temporibus vis, an sea melius pericula. Ea dicunt oblique phaedrum nam, eu duo movet nobis. His melius facilis eu, vim malorum temporibus ne. Nec no sale regione, meliore civibus placerat id eam. Mea alii fabulas definitionem te, agam volutpat ad vis, et per bonorum nonumes repudiandae.",
        (57, "An his legere persecuti, oblique delicata efficiantur ex |vix, vel at graecis officiis maluisset. Et per impedit |voluptua, usu discere maiorum at. Ut assum ornatus |temporibus vis, an sea melius pericula. Ea dicunt |oblique phaedrum nam, eu duo movet nobis. His melius |facilis eu, vim malorum temporibus ne. Nec no sale |regione, meliore civibus placerat id eam. Mea alii |fabulas definitionem te, agam volutpat ad vis, et per |bonorum nonumes repudiandae."),
        (58, "An his legere persecuti, oblique delicata efficiantur ex |vix, vel at graecis officiis maluisset. Et per impedit |voluptua, usu discere maiorum at. Ut assum ornatus |temporibus vis, an sea melius pericula. Ea dicunt oblique |phaedrum nam, eu duo movet nobis. His melius facilis eu, |vim malorum temporibus ne. Nec no sale regione, meliore |civibus placerat id eam. Mea alii fabulas definitionem |te, agam volutpat ad vis, et per bonorum nonumes |repudiandae."),
    );
    let same = Case::defaults().indent(WrappingIndent::Same);
    same.check_both("\t\t\"owner\": \"vscode\",", (14, "\t\t\"owner|\": |\"vscod|e\","), (16, "\t\t\"owner\":| |\"vscode\"|,"));
    same.check_both(
        "🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇&👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬",
        (51, "🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇&|👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬"),
        (50, "🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇|&|👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬"),
    );
    same.check_both("🐇👬&🌞🌖", (5, "🐇👬&|🌞🌖"), (4, "🐇👬|&|🌞🌖"));
    same.check_both(
        "\t\tfunc('🌞🏇🍼🌞🏇🍼🐇&👬🌖🌞👬🌖🌞🏇🍼🐇👬', WrappingIndent.Same);",
        (26, "\t\tfunc|('🌞🏇🍼🌞🏇🍼🐇&|👬🌖🌞👬🌖🌞🏇🍼🐇|👬', |WrappingIndent.|Same);"),
        (27, "\t\tfunc|('🌞🏇🍼🌞🏇🍼🐇&|👬🌖🌞👬🌖🌞🏇🍼🐇|👬', |WrappingIndent.|Same);"),
    );
    same.check_both(
        "factory, \"xtxtfunc(x\"🌞🏇🍼🌞🏇🍼🐇&👬🌖🌞👬🌖🌞🏇🍼🐇👬x\"",
        (16, "factory, |\"xtxtfunc|(x\"🌞🏇🍼🌞🏇🍼|🐇&|👬🌖🌞👬🌖🌞🏇🍼|🐇👬x\""),
        (17, "factory, |\"xtxtfunc|(x\"🌞🏇🍼🌞🏇🍼🐇|&👬🌖🌞👬🌖🌞🏇🍼|🐇👬x\""),
    );
}

#[test]
fn issue_95686_loop_forever() {
    let text = "\t\t\t\t\t\t<tr dmx-class:table-danger=\"(alt <= 50)\" dmx-class:table-warning=\"(alt <= 200)\" dmx-class:table-primary=\"(alt <= 400)\" dmx-class:table-info=\"(alt <= 800)\" dmx-class:table-success=\"(alt >= 400)\">";
    let one_per_char: String = text.chars().map(String::from).collect::<Vec<_>>().join("|");
    Case::defaults().indent(WrappingIndent::Same).check_both(
        text,
        (179, "\t\t\t\t\t\t<tr dmx-class:table-danger=\"(alt <= 50)\" dmx-class:table-warning=\"(alt <= 200)\" dmx-class:table-primary=\"(alt <= 400)\" dmx-class:table-info=\"(alt <= 800)\" |dmx-class:table-success=\"(alt >= 400)\">"),
        (1, &one_per_char),
    );
}

#[test]
fn issue_110392_resize_with_panel_on_the_right() {
    let text = "你好 **hello** **hello** **hello-world** hey there!";
    let one_per_char: String = text.chars().map(String::from).collect::<Vec<_>>().join("|");
    for two_cells in [false, true] {
        Case::defaults()
            .indent(WrappingIndent::Same)
            .full_width(1.6605405405405405, two_cells)
            .check_both(text, (15, "你好 **hello** |**hello** |**hello-world**| hey there!"), (1, &one_per_char));
    }
}

#[test]
fn cjk_and_kinsoku_shori() {
    let case = Case::new("(", "\t)");
    case.check(5, "aa \u{5b89}|\u{5b89}");
    case.check(5, "\u{3042} \u{5b89}|\u{5b89}");
    case.check(5, "\u{3042}\u{3042}|\u{5b89}\u{5b89}");
    case.check(5, "aa |\u{5b89})\u{5b89}|\u{5b89}");
    case.check(5, "aa \u{3042}|\u{5b89}\u{3042})|\u{5b89}");
    case.check(5, "aa |(\u{5b89}aa|\u{5b89}");
}

#[test]
fn two_cell_full_width_character_width() {
    let text = "\u{3042}".repeat(4);
    let wrap = |columns: f64, two_cells: bool| Case::new("(", "\t)").full_width(columns, two_cells).annotated(5, &text);
    assert_eq!(wrap(3., false), "\u{3042}|\u{3042}|\u{3042}|\u{3042}");
    assert_eq!(wrap(3., true), "\u{3042}\u{3042}|\u{3042}\u{3042}");
    assert_eq!(wrap(2., false), "\u{3042}\u{3042}|\u{3042}\u{3042}");
}

#[test]
fn two_cell_width_determines_whether_continuation_indentation_fits() {
    let text = "    \u{3042}\u{3042}\u{3042}";
    let indent = |column: isize, columns: f64, two_cells: bool| Case::new("(", "\t)").indent(WrappingIndent::Same).full_width(columns, two_cells).breaks(column, text).map(|breaks| breaks.wrapped_indent);
    assert_eq!(indent(6, 3., false), Some(0));
    assert_eq!(indent(6, 3., true), Some(4));
    assert_eq!(indent(5, 1., false), Some(4));
    assert_eq!(indent(5, 1., true), Some(0));
}

#[test]
fn two_cell_width_uses_shared_full_width_classification() {
    let wrap = |text: &str, two_cells: bool| Case::new("(", "\t)").full_width(3., two_cells).annotated(5, text);
    assert_eq!(wrap(&"\u{FF21}".repeat(4), false), "\u{FF21}|\u{FF21}|\u{FF21}|\u{FF21}");
    assert_eq!(wrap(&"\u{FF21}".repeat(4), true), "\u{FF21}\u{FF21}|\u{FF21}\u{FF21}");
    assert_eq!(wrap(&"\u{A500}".repeat(4), false), "\u{A500}|\u{A500}|\u{A500}|\u{A500}");
    assert_eq!(wrap(&"\u{A500}".repeat(4), true), "\u{A500}\u{A500}|\u{A500}\u{A500}");
}

#[test]
fn two_cell_width_preserves_natural_control_character_metrics() {
    for two_cells in [false, true] {
        let case = Case::new("(", "\t)").full_width(3., two_cells);
        assert_eq!(case.annotated(4, "\u{1}\u{1}"), "\u{1}|\u{1}");
        assert_eq!(case.breaks(3, "\u{1}\t").map(|breaks| breaks.visible_columns), Some(vec![3., 4.]));
    }
}

/// Intentional difference (`port/notes.md`): grapheme-protected `line_breaks` keeps a base character and its
/// combining mark together instead of splitting mid-cluster.
#[test]
fn two_cell_width_treats_combining_marks_independently() {
    assert_eq!(Case::new("(", "\t)").full_width(3., false).annotated(4, "\u{3042}\u{301}aa"), "\u{3042}\u{301}|aa");
    let two_cells = Case::new("(", "\t)").full_width(3., true);
    assert_eq!(two_cells.annotated(4, "\u{3042}\u{301}aa"), "\u{3042}\u{301}aa");
    assert_eq!(two_cells.annotated(3, "\u{3042}\u{301}aa"), "\u{3042}\u{301}|aa");
}

#[test]
fn two_cell_width_supports_incremental_line_breaks() {
    let case = Case::defaults().full_width(3., true);
    case.check_both("ああああああ", (5, "ああ|ああ|ああ"), (7, "あああ|あああ"));
    case.indent(WrappingIndent::Same).check_both("    ああああ", (8, "    ああ|ああ"), (10, "    あああ|あ"));
}

#[test]
fn issue_16332_scroll_bar_overlaying_on_top_of_text() {
    Case::new("", "\t ").indent(WrappingIndent::Indent).check(24, "a/ very/long/line/of/tex|t/that/expands/beyon|d/your/typical/line/|of/code/");
}

#[test]
fn issue_35162_wrapping_indent_not_consistently_working() {
    let breaks = Case::new("", "\t ").indent(WrappingIndent::Indent).check(24, "                t h i s |i s |a l |o n |g l |i n |e").unwrap();
    assert_eq!(breaks.wrapped_indent, 20);
}

#[test]
fn issue_75494_surrogate_pairs() {
    Case::new("\t", " ").indent(WrappingIndent::Same).check(49, "🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼|🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼🐇👬🌖🌞🏇🍼|🐇👬");
    Case::defaults().indent(WrappingIndent::Same).check(4, "🐇👬|&|🌞🌖");
    Case::defaults().indent(WrappingIndent::Same).check(17, "factory, |\"xtxtfunc|(x\"🌞🏇🍼🌞🏇🍼🐇|&👬🌖🌞👬🌖🌞🏇🍼|🐇👬x\"");
}

#[test]
fn wrapping_indent_deep_indent() {
    let breaks = Case::new("", "\t ").indent(WrappingIndent::DeepIndent).check(26, "        W e A r e T e s t |i n g D e |e p I n d |e n t a t |i o n").unwrap();
    assert_eq!(breaks.wrapped_indent, 16);
}

#[test]
fn issues_33366_152773_112382_punctuation_and_control_characters() {
    let same = Case::defaults().indent(WrappingIndent::Same);
    same.check(23, "this is a line of |text, text that sits |on a line");
    same.check(24, "this is a line of |(text), text that sits |on a line");
    same.check(6, "\u{6}\u{6}\u{6}|\u{6}\u{6}\u{6}");
}

#[test]
fn word_break_with_cjk_text() {
    Case::defaults().indent(WrappingIndent::Same).check(5, "你好|1111");
    let mut keep_all = Case::defaults().indent(WrappingIndent::Same);
    keep_all.keep_all = true;
    keep_all.check(8, "你好1111");
}

#[test]
fn issue_258022_wrap_on_escaped_line_feeds() {
    let mut case = Case::defaults();
    case.escaped = true;
    let text = "\"Short text with\\nescaped newline and an escaped\\\\nbackslash\"";
    assert!(case.annotated(30, text).contains("with\\n|"));
    assert!(case.annotated(35, text).contains("with\\n|"));
    assert!(!case.annotated(35, text).contains("\\\\n|"));
}

fn editor(text: &str, column: usize) -> EditorGroup {
    let languages = crate::languages::Languages::new(&[]);
    let document = TextDocument::from_bytes("file", std::path::Path::new("/a.txt"), text.as_bytes(), None, &languages, &crate::default_settings().lock().unwrap());
    let mut group = EditorGroup::default();
    group.open(document, false);
    let editor = group.active_mut().unwrap();
    let options = WrapOptions {
        column,
        viewport_wrapping: true,
        tab_size: 4,
        indent: WrappingIndent::Same,
        keep_all: false,
        wrap_on_escaped_line_feeds: false,
        columns_for_full_width_char: 2.,
        two_cell_full_width: false,
        break_before: BREAK_BEFORE.into(),
        break_after: BREAK_AFTER.into(),
    };
    let lines = editor.document().lines.clone();
    editor.word_wrap.configure(Some(options), &lines, &[]);
    group
}

/// viewLine.ts: "main" after "function " (column 9) at a 7.224px space width anchors at round(65.016) = 65.
#[test]
fn a_widget_anchor_sits_on_the_rounded_pixel_offset() {
    let mut group = editor("function main()", 80);
    let editor = group.active_mut().unwrap();
    assert_eq!(editor.segment_pixel_left(editor.segment(0), 9, 7.224), 65.);
}

/// viewLine.ts `_readPixelOffset` reads the DOM offset of a line that is not basic ASCII: no rounding.
#[test]
fn a_widget_anchor_on_a_non_ascii_line_keeps_the_fractional_offset() {
    let mut group = editor("function é()", 80);
    let editor = group.active_mut().unwrap();
    assert_eq!(editor.segment_pixel_left(editor.segment(0), 9, 7.224), 9. * 7.224);
}
/// monospaceLineBreaksComputer.ts breaks the line with its injected text applied: "ab |cccc |dddd|xy" breaks at the
/// space inside the 9 column injection before `x`, whose column stays on the first view line, before the injection.
#[test]
fn a_line_breaks_inside_its_injected_text() {
    let mut group = editor("ab xy", 10);
    let editor = group.active_mut().unwrap();
    let hint = crate::editor::injected_text::InjectedText {
        position: Position::new(0, 3),
        columns: 9.,
        content: "cccc dddd".into(),
        wrap: crate::editor::injected_text::WrapWidth::Chars,
        owner: crate::editor::injected_text::InjectionOwner::InlayHint,
        id: 0,
        at_range_start: true,
    };
    editor.set_injected_text(crate::editor::injected_text::InjectionOwner::InlayHint, vec![hint]);
    let segments = [editor.segment(0), editor.segment(1)];
    let edges = segments.map(|segment| (segment.start, segment.start_injected, segment.end, segment.end_injected));
    assert_eq!(edges, [(0, 0., 3, 5.), (3, 5., 5, 0.)]);
    assert_eq!((editor.position_view_line(Position::new(0, 3), false), editor.position_view_line(Position::new(0, 4), false)), (0, 1));
    // The second view line is "ddddxy": `y` 5 columns in.
    assert_eq!((editor.segment_visible_column(segments[1], 4), editor.wrapped_line_width(1)), (5., Some(6.)));
}

#[test]
fn view_lines_map_wrapped_and_folded_lines() {
    let mut group = editor("aaaa bbbb cccc\nx\n  yyy zzzz", 6);
    let editor = group.active_mut().unwrap();
    // "aaaa |bbbb |cccc", "x", "  yyy |  zzzz".
    assert_eq!(editor.view_line_count(), 6);
    assert_eq!((editor.view_line(1), editor.view_line(2)), (3, 4));
    assert_eq!((0..6).map(|line| editor.model_line(line)).collect::<Vec<_>>(), [0, 0, 0, 1, 2, 2]);
    let segment = editor.segment(5);
    assert_eq!((segment.start, segment.end, segment.indent, segment.first, segment.last), (6, 10, 2, false, true));
    assert_eq!(editor.position_view_line(Position::new(0, 5), false), 1);
    assert_eq!(editor.position_view_line(Position::new(0, 5), true), 0);
    // An edit breaks the changed lines again.
    editor.type_text("dddd ");
    assert_eq!(editor.view_line_count(), 7);
    editor.set_selections(vec![Selection::caret(Position::new(1, 1))]);
    editor.type_text(" wwwww");
    assert_eq!(editor.view_line_count(), 8);
    // Line 2 starts after the wrapped lines of lines 0 and 1.
    editor.set_selections(vec![Selection::caret(Position::new(2, 0))]);
    assert_eq!(editor.view_line(2), 6);
}

/// viewModelLines.ts `convertModelPositionToViewPosition` validates the position: an overview ruler mark past the last
/// line (rscode#1022) covers the rows of the last line instead of indexing past the line breaks.
#[test]
fn a_line_past_the_end_takes_the_last_view_lines() {
    let mut group = editor("x\naaaa bbbb cccc", 6);
    let editor = group.active_mut().unwrap();
    // "x", "aaaa |bbbb |cccc".
    assert_eq!((editor.view_line(2), editor.last_view_line(2)), (1, 3));
    assert_eq!(editor.view_lines_of(1, 7), (1, 3));
}

#[test]
fn cursor_moves_go_by_view_lines() {
    let mut group = editor("aaaa bbbb cccc\nxy", 6);
    let editor = group.active_mut().unwrap();
    editor.set_selections(vec![Selection::caret(Position::new(0, 2))]);
    editor.move_vertically(true, false, 1);
    assert_eq!(editor.selection().head, Position::new(0, 7));
    editor.move_vertically(true, false, 1);
    assert_eq!(editor.selection().head, Position::new(0, 12));
    editor.move_vertically(true, false, 1);
    assert_eq!(editor.selection().head, Position::new(1, 2));
    editor.move_vertically(false, false, 1);
    // The leftover column comes back on the longer view line.
    assert_eq!(editor.selection().head, Position::new(0, 12));
    // End stops at the view line's end, then goes to the model line's.
    editor.set_selections(vec![Selection::caret(Position::new(0, 1))]);
    editor.move_to_line_edge(true, false);
    assert_eq!(editor.selection().head, Position::new(0, 5));
    assert!(editor.head_at_row_end(0));
    assert_eq!(editor.head_view_line(0), 0);
    editor.move_to_line_edge(true, false);
    assert_eq!(editor.selection().head, Position::new(0, 14));
    // Home goes to the view line's start, then the model line's.
    editor.set_selections(vec![Selection::caret(Position::new(0, 7))]);
    editor.move_to_line_edge(false, false);
    assert_eq!(editor.selection().head, Position::new(0, 5));
    editor.move_to_line_edge(false, false);
    assert_eq!(editor.selection().head, Position::new(0, 0));
}

#[test]
fn page_moves_count_view_lines() {
    let mut group = editor("aaaa bbbb cccc\nxy", 6);
    let editor = group.active_mut().unwrap();
    editor.set_selections(vec![Selection::caret(Position::new(0, 2))]);
    editor.move_vertically(true, false, 2);
    assert_eq!(editor.selection().head, Position::new(0, 12));
    editor.move_vertically(true, false, 9);
    assert_eq!(editor.selection().head, Position::new(1, 2));
    editor.set_selections(vec![Selection::caret(Position::new(1, 1))]);
    editor.move_vertically(false, false, 2);
    assert_eq!(editor.selection().head, Position::new(0, 6));
    editor.move_vertically(false, false, 5);
    assert_eq!(editor.selection().head, Position::new(0, 0));
}

/// viewModelLines.ts `getViewLinesBracketGuides`: a wrapped line shows a pair's vertical guide only on its view lines
/// after the opening bracket's and up to the closing bracket's, and a horizontal line cut to each view line.
#[test]
fn bracket_pair_guides_skip_the_view_lines_past_a_wrap() {
    use crate::brackets::{BracketGuideOptions, DocumentBrackets, HorizontalGuides, LanguageBrackets, Span, bracket_guides};
    let text = "{aaa bbbb cccc\nx\naa}a bbbb cccc\n(aaa bbbb ccc)";
    let mut group = editor(text, 6);
    let editor = group.active_mut().unwrap();
    let lines = editor.document().lines.clone();
    let config = serde_json::json!({ "brackets": [["{", "}"], ["(", ")"]] });
    let languages = std::collections::HashMap::from([("test".to_string(), LanguageBrackets::new("test", &config))]);
    let style = textmate::Style { font_style: 0, foreground: 1, background: 2 };
    let span = |line: &String| Span { end: line.len(), language: "test", token_type: textmate::StandardTokenType::Other, balanced_brackets: true, style };
    let spans: Vec<_> = lines.iter().map(|line| (line.as_str(), vec![span(line)])).collect();
    let pairs = DocumentBrackets::new(&spans, &languages).pairs_in_lines(0..4);
    let options = BracketGuideOptions { include_inactive: true, highlight_active: false, horizontal: HorizontalGuides::Enabled };
    let guides = bracket_guides(&pairs, &lines, 4, 0..4, None, &options);
    // "{aaa |bbbb |cccc", "x", "aa}a |bbbb |cccc", "(aaa |bbbb |ccc)".
    assert_eq!(editor.view_line_count(), 10);
    let mut shown = Vec::new();
    for view_line in 0..10 {
        let line_guides = editor.view_bracket_guides(view_line, &guides[editor.model_line(view_line)]);
        shown.push(line_guides.into_iter().map(|guide| (guide.visible_column, guide.column, guide.horizontal)).collect::<Vec<_>>());
    }
    let vertical = (Some(1), 0, None);
    assert_eq!(
        shown,
        [
            vec![],
            vec![vertical],
            vec![vertical],
            vec![vertical],
            vec![vertical, (Some(1), 0, Some((false, 2)))],
            vec![],
            vec![],
            vec![(None, 1, Some((false, 5)))],
            vec![(None, 5, Some((false, 10)))],
            vec![(None, 10, Some((false, 13)))],
        ]
    );
}

#[test]
fn shaped_line_breaks_keep_combining_clusters_intact_and_measure_zero_width_marks() {
    let classifier = Classifier::new(BREAK_BEFORE, BREAK_AFTER);
    let options = Case::defaults().options(3);
    let shaped = [0., 1., 1., 1., 2., 2., 2., 3., 3., 3., 4., 4., 4.];
    let breaks = line_breaks_shaped(&classifier, "ที่ที่ที่ที่", &options, &[], Some(&shaped)).unwrap();
    assert_eq!(breaks.offsets, [9, 12]);

    let options_five = Case::defaults().options(5);
    let fallback = line_breaks_shaped(&classifier, "aaaa\u{0301} bbbb", &options_five, &[], None).unwrap();
    assert_eq!(fallback.offsets, [6, 10]);

    let emoji = "👨\u{200d}👩\u{200d}👧👍🏽";
    let emoji_line = format!("{emoji} aa");
    let emoji_options = Case::defaults().options(4);
    let emoji_breaks = line_breaks_shaped(&classifier, &emoji_line, &emoji_options, &[], None).unwrap();
    assert_eq!(emoji_breaks.offsets, [emoji.chars().count(), emoji_line.chars().count()]);
}

#[test]
fn rewrapping_a_line_above_the_viewport_keeps_the_scroll_anchor_stationary() {
    let mut group = editor("ที่นี่มีน้ำใสๆabc\n1\n2\n3\n4\n5\n6\n7\n8\n9", 4);
    let editor = group.active_mut().unwrap();
    let viewport = crate::editor::Viewport {
        width: 120.,
        height: 3. * crate::editor::LINE_HEIGHT,
        char_width: 10.,
        line_height: crate::editor::LINE_HEIGHT,
        ..Default::default()
    };
    assert_eq!(editor.view_line(1), 3);
    editor.set_scroll(2.5 * crate::editor::LINE_HEIGHT, 0., viewport);
    let old_offset = editor.line_top(editor.view_line(1), viewport) - editor.scroll.top;

    // Shaping line 0 shrinks it from 3 wrapped view lines to 1 above the anchor model line (line 1).
    let shaped: std::rc::Rc<[f32]> = std::rc::Rc::from([0., 0.35, 0.35, 0.35, 0.7, 0.7, 0.7, 1.05, 1.05, 1.4, 1.4, 1.4, 1.75, 2.1, 2.45, 2.8, 3.15, 3.5]);
    editor.set_shaped_context(1, None);
    editor.store_shaped_line(0, shaped);

    assert!(editor.sync_shaped_wraps_anchored(2..5, viewport));
    assert_eq!(editor.view_line(1), 1);
    let new_offset = editor.line_top(editor.view_line(1), viewport) - editor.scroll.top;
    assert!((new_offset - old_offset).abs() < 1e-4);
}

/// A tokenizer that stops early on a very long line leaves runs ending before a later wrapped segment: the segment
/// still needs a color run, or the minimap's `render_line` indexes an empty slice (rscode#1018).
#[test]
fn a_wrapped_segment_past_the_last_token_keeps_a_minimap_run() {
    let text = "x".repeat(30);
    let mut group = editor(&text, 10);
    let editor = group.active_mut().unwrap();
    let red = [200, 0, 0];
    let (shown, runs) = editor.view_line_minimap_data(2, vec![(8, red)], usize::MAX);
    assert_eq!(shown, "x".repeat(10));
    assert_eq!(runs, vec![(10, red)]);
}

#[test]
fn shaped_breaks_reuse_equal_counts_and_preserve_minimap_snapshots() {
    let mut group = editor(&"éééééé\n".repeat(400), 4);
    let editor = group.active_mut().unwrap();
    editor.set_shaped_context(1, None);
    let before = editor.view_starts();
    assert_eq!(before.count(128), 2);
    // The first break moves from column four to three, still two rows.
    editor.store_shaped_line(128, Rc::from([0., 1., 2., 4., 5., 6., 7.]));
    assert!(editor.sync_shaped_line_wrap(128));
    assert!(Rc::ptr_eq(&before, &editor.view_starts()));
    assert_eq!(editor.segment(256).end, 3);

    for line in [128, 0, 399, 127, 256] {
        editor.store_shaped_line(line, Rc::from([0., 0.5, 1., 1.5, 2., 2.5, 3.]));
        assert!(editor.sync_shaped_line_wrap(line));
        assert!(editor.word_wrap.starts.borrow().is_some());
        assert_eq!(before.count(line), 2);
        assert_eq!(editor.view_starts().count(line), 1);
    }
    assert_eq!(editor.view_line_count(), 796);
    for line in 0..401 {
        let start = editor.view_line(line);
        assert_eq!(editor.model_line(start), line);
        assert_eq!(editor.model_line(editor.last_view_line(line)), line);
    }
    editor.store_shaped_line(128, Rc::from([0., 2., 4., 6., 8., 10., 12.]));
    assert!(editor.sync_shaped_line_wrap(128));
    assert_eq!(editor.view_starts().count(128), 3);
    assert_eq!(editor.view_line_count(), 798);
}

#[test]
fn wrapped_mapping_skips_an_entire_hidden_chunk_after_shaping() {
    use folding::{FoldRange, FoldingRegions};

    let mut group = editor(&"éééééé\n".repeat(300), 4);
    let editor = group.active_mut().unwrap();
    // One-based fold header 128 leaves zero-based lines 128..256 hidden.
    editor.folding.update_post(FoldingRegions::new(vec![FoldRange { collapsed: true, ..FoldRange::new(128, 256) }]));
    editor.set_shaped_context(1, None);
    for after_fold in [256, 255] {
        assert_eq!(editor.view_line(127), 254);
        assert_eq!(editor.view_line(128), 254);
        assert_eq!(editor.view_line(255), 254);
        assert_eq!(editor.view_line(256), after_fold);
        assert_eq!(editor.model_line(after_fold - 1), 127);
        assert_eq!(editor.model_line(after_fold), 256);
        assert_eq!(editor.view_starts().count(128), 0);
        if after_fold == 256 {
            editor.store_shaped_line(127, Rc::from([0., 0.5, 1., 1.5, 2., 2.5, 3.]));
            assert!(editor.sync_shaped_line_wrap(127));
        }
    }
}
