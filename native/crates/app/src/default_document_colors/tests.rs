//! defaultDocumentColorsComputer.test.ts, and the presentations of defaultDocumentColorProvider.ts.

use super::*;

fn colors(text: &str) -> Vec<ColorInformation> {
    compute_default_document_colors(&text.split('\n').map(String::from).collect::<Vec<_>>())
}

#[test]
fn hex_colors_in_strings_are_found() {
    let found = colors("const color = '#ff0000';");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].color, [1., 0., 0., 1.]);
    assert_eq!((found[0].start, found[0].end), (Position::new(0, 15), Position::new(0, 22)));
    assert_eq!(colors("const color = \"#00ff00\";")[0].color, [0., 1., 0., 1.]);
    let three = colors("const colors = ['#ff0000', '#00ff00', '#0000ff'];");
    assert_eq!(three.iter().map(|color| color.color).collect::<Vec<_>>(), [[1., 0., 0., 1.], [0., 1., 0., 1.], [0., 0., 1., 1.]]);
}

#[test]
fn hex_like_identifiers_are_not_colors() {
    let none = ["class MyClass {\n\t#add() {}\n}", "#add-mailbox", "const color = ' #add(';", "  #ffffff-suffix", "#add.call()", "#add:"];
    assert_eq!(none.map(|text| colors(text).len()), [0; 6]);
    let one = ["#add", "#add;", "#add)", "#add,", "#add }", "'#add'", "\"#add\"", "#add\nnext"];
    assert_eq!(one.map(|text| colors(text).len()), [1; 8]);
}

#[test]
fn existing_functionality_still_works() {
    for text in ["const color = ' #ff0000';", "#ff0000", "  #ff0000"] {
        assert_eq!(colors(text).len(), 1, "{text}");
    }
    assert_eq!(colors("const color = '#ff0000ff';")[0].color, [1., 0., 0., 1.]);
    // Not after a word char: no color.
    assert!(colors("a#ff0000").is_empty());
}

#[test]
fn hsl_and_hsla_with_decimals_and_level_4_syntax_are_found() {
    for text in [
        "hsl(253, 100.00%, 47.10%)",
        "hsl(253, 100%, 47.10%)",
        "hsl(0, 83.60%, 47.80%)",
        "hsl(253.5, 100%, 50%)",
        "hsl(360.0, 50%, 50%)",
        "hsl(100.5, 50.5%, 50.5%)",
        "hsl(0.5, 50%, 50%)",
        "hsl(359.9, 100%, 50%)",
        "hsla(253.5, 100%, 50%, 0.5)",
        "hsla(360.0, 50.5%, 50.5%, 1)",
        "hsla(0.5, 50%, 50%, 0.25)",
        "hsl(253 100% 50%)",
        "hsl(253.5 100% 50%)",
        "hsla(253 100% 50% / 0.5)",
        "hsla(253.5 100% 50% / 0.5)",
        "hsla(253 100% 50% / 1)",
    ] {
        assert_eq!(colors(&format!("const color = {text};")).len(), 1, "{text}");
    }
}

#[test]
fn rgb_and_rgba_in_both_syntaxes_are_found() {
    for text in ["rgb(255 0 0)", "rgb(128 128 128)", "rgba(255 0 0 / 0.5)", "rgba(128 128 128 / 0.8)", "rgba(255 0 0 / 1)", "rgb(255, 0, 0)", "rgba(255, 0, 0, 0.5)"] {
        assert_eq!(colors(&format!("const color = {text};")).len(), 1, "{text}");
    }
    assert_eq!(colors("x\n  rgba(255, 0, 0, 0.5)")[0].start, Position::new(1, 2));
    assert_eq!(colors("rgba(255, 0, 0, 0.5)")[0].color, [1., 0., 0., 0.5]);
    assert!(colors("rgb(256, 0, 0)").is_empty());
}

#[test]
fn presentations_are_rgb_hsl_and_hex() {
    assert_eq!(default_color_presentations([1., 0., 0., 1.]), ["rgb(255, 0, 0)", "hsl(0, 100%, 50%)", "#ff0000"]);
    assert_eq!(default_color_presentations([1., 0., 0., 0.5]), ["rgba(255, 0, 0, 0.5)", "hsla(0, 100%, 50%, 0.50)", "#ff000080"]);
}

/// Positions carried from match to match are the ones counted from the text's start, also after multi-byte chars and
/// for a match across a line break.
#[test]
fn many_colors_take_their_positions_in_one_pass() {
    let lines: Vec<String> = (0..20_000)
        .map(|line| match line % 4 {
            0 => format!("a: '#ff00{:02x}', b: rgb(1, 2, {})", line % 256, line % 200),
            1 => format!("\u{e9}\u{1F600} \"#0f0\" x"),
            2 => "rgb(1,".to_string(),
            _ => " 2, 3) plain".to_string(),
        })
        .collect();
    let found = compute_default_document_colors(&lines);
    let text = lines.join("\n");
    let mut line_starts = vec![0];
    for line in &lines {
        line_starts.push(line_starts.last().unwrap() + line.len() + 1);
    }
    let naive = |line: usize, column: usize| {
        let byte = line_starts[line] + lines[line].char_indices().nth(column).map_or(lines[line].len(), |(byte, _)| byte);
        assert!(text.is_char_boundary(byte));
        byte
    };
    assert_eq!(found.len(), 20_000, "two on each first line, one on each second, one across each third and fourth");
    for color in &found {
        let byte = naive(color.start.line, color.start.column);
        let matched = &text[byte..];
        assert!(matched.starts_with('#') || matched.starts_with("rgb("), "{:?} at {byte}", color.start);
    }
    assert_eq!(found[2].start, Position::new(1, 4), "after two multi-byte chars, a space and a quote");
    assert_eq!(found[3].start, Position::new(2, 0), "an rgb() across a line break starts on its first line");
}

/// A minified stylesheet: thousands of colors on one line take the columns counted from the line's start, also after
/// multi-byte chars between them.
#[test]
fn many_colors_on_one_line_take_their_columns_in_one_pass() {
    let line = "a{color: #f00;b:rgb(1, 2, 3)}\u{e9}\u{1F600} ".repeat(2_500);
    let found = compute_default_document_colors(std::slice::from_ref(&line));
    assert_eq!(found.len(), 5_000);
    let chars: Vec<char> = line.chars().collect();
    for color in &found {
        assert_eq!(color.start.line, 0);
        let rest: String = chars[color.start.column..].iter().take(4).collect();
        assert!(rest.starts_with('#') || rest.starts_with("rgb("), "{rest:?} at column {}", color.start.column);
        assert_eq!(color.end.column - color.start.column, if rest.starts_with('#') { 4 } else { 12 });
    }
    assert_eq!((found[2].start.column, found[3].start.column), (41, 48), "after the first group's 32 chars");
}
