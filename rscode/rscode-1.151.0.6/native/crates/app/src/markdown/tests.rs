use super::*;
use serde_json::json;

fn blocks(value: &str) -> Vec<Block> {
    parse(&MarkdownString { value, is_trusted: &Value::Null, support_theme_icons: true, support_html: false })
}

fn paragraph(block: &Block) -> &Inline {
    match block {
        Block::Paragraph(inline) => inline,
        other => panic!("not a paragraph: {other:?}"),
    }
}

#[test]
fn parses_a_typescript_hover() {
    let parsed = blocks("```typescript\nfunction main(): number\n```\nReturns the **answer** and `42`.");
    assert_eq!(parsed[0], Block::Code { language: "typescript".into(), text: "function main(): number".into() });
    let inline = paragraph(&parsed[1]);
    assert_eq!(inline.text, "Returns the answer and 42.");
    assert!(inline.spans.iter().any(|span| span.bold && &inline.text[span.range.clone()] == "answer"));
    assert!(inline.spans.iter().any(|span| span.code && &inline.text[span.range.clone()] == "42"));
}

#[test]
fn tight_list_items_keep_one_paragraph() {
    let parsed = blocks("- one *two*\n- three");
    let Block::List { start: None, items } = &parsed[0] else { panic!("{parsed:?}") };
    assert_eq!(items.len(), 2);
    assert_eq!(paragraph(&items[0][0]).text, "one two");
}

/// Every part of a link holds the one copy of its target, as each icon is a part.
#[test]
fn the_parts_of_a_link_share_its_target() {
    let parsed = parse(&MarkdownString { value: "[$(a) one **two** $(b)$(c)](https://example.com)", is_trusted: &Value::Null, support_theme_icons: true, support_html: false });
    let inline = paragraph(&parsed[0]);
    assert_eq!((inline.spans.len(), inline.icon_links.len()), (3, 3), "{inline:?}");
    let parts = inline.spans.iter().chain(inline.icon_links.iter().map(|(_, span)| span));
    let targets: std::collections::HashSet<_> = parts.map(|span| span.link.as_deref().unwrap().as_ptr()).collect();
    assert_eq!(targets.len(), 1);
}

/// An icon keeps its link alone: a copy of the style around it would repeat the color, of any length, per icon.
#[test]
fn a_links_icon_does_not_copy_the_style_around_it() {
    let value = "<span style=\"color:#ff0000;background-color:#00ff00;\">[$(a) **one** $(b)](https://example.com)</span>";
    let parsed = parse(&MarkdownString { value, is_trusted: &Value::Null, support_theme_icons: true, support_html: true });
    let inline = paragraph(&parsed[0]);
    assert!(inline.spans.iter().all(|span| span.html.color.as_deref() == Some("#ff0000")), "{inline:?}");
    assert_eq!(inline.icon_links.len(), 2);
    for (_, span) in &inline.icon_links {
        assert_eq!((span.link.as_deref(), span.link_index), (Some("https://example.com"), 1));
        assert_eq!(span.html, HtmlStyle::default());
    }
}

#[test]
fn drops_untrusted_command_links_and_html() {
    let parsed = blocks("[run](command:foo.bar) [web](https://example.com) <b>x</b>");
    let inline = paragraph(&parsed[0]);
    let links: Vec<_> = inline.spans.iter().filter_map(|span| span.link.as_deref()).collect();
    assert_eq!(links, ["https://example.com"]);
    let trusted = json!({ "enabledCommands": ["foo.bar"] });
    let parsed = parse(&MarkdownString { value: "[run](command:foo.bar?%5B1%5D)", is_trusted: &trusted, support_theme_icons: false, support_html: false });
    assert_eq!(paragraph(&parsed[0]).spans[0].link.as_deref(), Some("command:foo.bar?%5B1%5D"));
}

#[test]
fn theme_icons_split_the_text() {
    let parsed = blocks("$(error) failed $(sync~spin)");
    let inline = paragraph(&parsed[0]);
    assert_eq!(inline.text, " failed ");
    assert_eq!(inline.icons, [(0, "error".to_owned()), (8, "sync".to_owned())]);
    assert!(is_empty(&json!([{ "value": "" }, ""])));
    assert!(!is_empty(&json!([{ "value": "x" }])));
}

fn styled(value: &str, is_trusted: &Value, support_html: bool) -> Vec<(String, HtmlStyle)> {
    let parsed = parse(&MarkdownString { value, is_trusted, support_theme_icons: false, support_html });
    let inline = paragraph(&parsed[0]);
    inline.spans.iter().map(|span| (inline.text[span.range.clone()].to_owned(), span.html.clone())).collect()
}

fn color(color: &str) -> HtmlStyle {
    HtmlStyle { color: Some(color.to_owned()), ..HtmlStyle::default() }
}

/// markdownRenderer.ts `allowedMarkdownHtmlAttributes`: a span keeps its `style` only when the whole value is color,
/// background-color, display:inline-block and border-radius in that order, each optional, colors as `#hex` or
/// `var(--vscode-…)`.
#[test]
fn a_span_keeps_only_the_styles_the_sanitizer_allows() {
    let style = |attribute: &str| {
        let value = format!("<span style=\"{attribute}\">x</span>");
        styled(&value, &Value::Null, true)[0].1.clone()
    };
    assert_eq!(style("color:#81b88b;"), color("#81b88b"));
    assert_eq!(style("color:var(--vscode-scmGraph-historyItemHoverAdditionsForeground);"), color("var(--vscode-scmGraph-historyItemHoverAdditionsForeground)"));
    let label = HtmlStyle { color: Some("var(--vscode-panel-background)".into()), background_color: Some("#007ACC".into()), inline_block: true, border_radius: Some(10.) };
    assert_eq!(style("color:var(--vscode-panel-background);background-color:#007ACC;display:inline-block;border-radius:10px;"), label);
    assert_eq!(style("background-color:var(--vscode-badge-background);border-radius:10px;"), HtmlStyle { background_color: Some("var(--vscode-badge-background)".into()), border_radius: Some(10.), ..HtmlStyle::default() });
    for rejected in ["color: #fff;", "color:red;", "color:#fff", "color:#;", "color:var(--vscode-);", "color:var(--other-color);", "background-color:#fff;color:#000;", "border-radius:10%;", "border-radius:px;", "font-weight:bold;", "color:#fff;font-weight:bold;"] {
        assert_eq!(style(rejected), HtmlStyle::default(), "{rejected}");
    }
    // Single quotes and other attributes around it, as scmHistory.ts writes its labels.
    let value = "<span title=\"main\" style='color:#fff;'>x</span>";
    assert_eq!(styled(value, &Value::Null, true)[0].1, color("#fff"));
}

/// `renderer.html` without `supportHtml` keeps `<span …>` and `</span>` of a trusted string only; with it every span
/// counts. Nested spans take the innermost color, and a span left open ends with its paragraph.
#[test]
fn html_spans_count_with_support_html_or_in_trusted_strings() {
    let value = "a <span style=\"color:#00ff00;\">b <span style=\"color:#ff0000;\">c</span> d</span> e";
    let colors = |spans: Vec<(String, HtmlStyle)>| spans.into_iter().map(|(text, style)| (text, style.color)).collect::<Vec<_>>();
    let expected = [("a ", None), ("b ", Some("#00ff00")), ("c", Some("#ff0000")), (" d", Some("#00ff00")), (" e", None)].map(|(text, color)| (text.to_owned(), color.map(str::to_owned)));
    assert_eq!(colors(styled(value, &Value::Null, true)), expected);
    assert_eq!(colors(styled(value, &Value::Bool(true), false)), expected);
    assert_eq!(colors(styled(value, &json!({ "enabledCommands": [] }), false)), expected);
    // Untrusted without supportHtml: the tags render nothing, their text stays.
    let plain = expected.clone().map(|(text, _)| (text, None));
    assert_eq!(colors(styled(value, &Value::Null, false)), plain);
    assert_eq!(colors(styled(value, &Value::Bool(false), false)), plain);
    // Other tags render nothing either way; an unclosed span does not reach the next paragraph.
    let parsed = parse(&MarkdownString { value: "<b>x</b> <span style=\"color:#fff;\">y\n\nz", is_trusted: &Value::Null, support_theme_icons: false, support_html: true });
    let first = paragraph(&parsed[0]);
    let colors: Vec<_> = first.spans.iter().map(|span| (&first.text[span.range.clone()], span.html.color.as_deref())).collect();
    assert_eq!(colors, [("x", None), (" ", None), ("y", Some("#fff"))]);
    assert_eq!(paragraph(&parsed[1]).spans[0].html, HtmlStyle::default());
}

/// Each `<span>` with a background is a box of its own, numbered in the order the spans open, even next to one of the
/// same style; text in a span without a background inside it stays in its box. Spans the renderer drops make none.
#[test]
fn each_span_with_a_background_is_a_box() {
    let label = "<span style=\"color:#fff;background-color:#007acc;border-radius:10px;\">";
    let value = format!("{label}a <span style=\"color:#000;\">b</span></span>{label}c</span> d <span style=\"color:#fff;\">e</span>");
    let boxes = |is_trusted: &Value, support_html: bool| {
        let parsed = parse(&MarkdownString { value: &value, is_trusted, support_theme_icons: false, support_html });
        let inline = paragraph(&parsed[0]);
        inline.spans.iter().map(|span| (inline.text[span.range.clone()].to_owned(), span.html_box)).collect::<Vec<_>>()
    };
    let expected = [("a ", 1), ("b", 1), ("c", 3), (" d ", 0), ("e", 0)].map(|(text, number)| (text.to_owned(), number));
    assert_eq!(boxes(&Value::Null, true), expected);
    assert_eq!(boxes(&Value::Bool(true), false), expected);
    assert!(boxes(&Value::Null, false).iter().all(|(_, number)| *number == 0));
}
