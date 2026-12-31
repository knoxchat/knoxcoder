// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What there is to read on a web page. 2.x had Mozilla's Readability guess the article; this takes what the page itself marks as its main
//! part, and otherwise leaves out what is around the text.

use anyhow::Result;
use htmd::element_handler::{Context, Element, HandlerResult, Handlers};
use htmd::node::Node;
use htmd::options::{BulletListMarker, NestingDepthLimit, Options};
use htmd::{HtmlToMarkdown, HtmlToMarkdownBuilder};
use knox_util::js;
use url::Url;

/// Deeper elements are left out, so that a page cannot exhaust the stack.
const MAX_DEPTH: usize = 256;

/// Browsers stop at this depth as well. The parser looks through all open elements for each new one, so a page of nothing but `<div>` would
/// keep it busy for minutes.
const MAX_OPEN: usize = 512;

/// Elements that have no end tag, or that the next one ends.
const NEVER_NESTED: &[&str] = &[
    "a", "area", "base", "body", "br", "col", "colgroup", "dd", "dt", "embed", "head", "hr", "html", "img", "input", "li", "link", "meta", "optgroup",
    "option", "p", "param", "path", "rp", "rt", "source", "tbody", "td", "tfoot", "th", "thead", "tr", "track", "wbr",
];

/// A main part with less text than this is probably an empty frame that a script fills in.
const MIN_MAIN_CHARS: usize = 200;

const SKIPPED: &[&str] = &[
    "head", "script", "style", "noscript", "template", "nav", "footer", "aside", "iframe", "svg", "canvas", "button", "input", "select", "textarea", "dialog",
];

/// The page up to the place where too many elements are open.
fn up_to_max_open(html: &str) -> &str {
    let mut open = 0usize;
    for tag in re!(r"<(/?)([a-zA-Z][a-zA-Z0-9]*)").captures_iter(html) {
        let name = tag[2].to_ascii_lowercase();
        if NEVER_NESTED.contains(&name.as_str()) {
            continue;
        }
        open = if tag[1].is_empty() { open + 1 } else { open.saturating_sub(1) };
        if open > MAX_OPEN {
            return tag.get(0).map_or(html, |tag| &html[..tag.start()]);
        }
    }
    html
}

/// The title and the text as Markdown. Links and pictures get full addresses.
pub(super) fn read(html: &str, base: Url) -> Result<(Option<String>, String)> {
    let converter = converter(base);
    let tree = converter.html_to_tree(up_to_max_open(html))?;
    let mut parts = Parts { converter: &converter, title: None, main: Vec::new(), articles: Vec::new() };
    parts.collect(&tree.root(), 0)?;
    // A list of posts is many articles.
    let main = parts.main.into_iter().next().or_else(|| parts.articles.pop().filter(|_| parts.articles.is_empty()));
    let text = match main.filter(|text| js::len(text) >= MIN_MAIN_CHARS) {
        Some(text) => text,
        None => converter.convert(&tree)?,
    };
    Ok((parts.title, text))
}

fn converter(base: Url) -> HtmlToMarkdown {
    let options = Options {
        bullet_list_marker: BulletListMarker::Asterisk,
        ul_bullet_spacing: 1,
        ol_number_spacing: 1,
        pad_table_cells: false,
        bare_pre_as_code_block: true,
        nesting_depth_limit: NestingDepthLimit::Omit(MAX_DEPTH),
        ..Options::default()
    };
    let images = base.clone();
    HtmlToMarkdownBuilder::new()
        .options(options)
        .skip_tags(SKIPPED.to_vec())
        // The one of an article has its heading.
        .add_handler(vec!["header"], |handlers: &dyn Handlers, element: &Element| {
            is_inside(element.node, &["main", "article"]).then(|| handlers.walk_children(element.node, element.context))
        })
        .add_handler(vec!["a"], move |handlers: &dyn Handlers, element: &Element| {
            let text = handlers.walk_children(element.node, Context::INLINE).content;
            let target = element.node.attr("href").and_then(|href| address(&base, &href));
            Some(HandlerResult::from(match target {
                Some(target) if !js::trim(&text).is_empty() => format!("[{}]({target})", js::trim(&text)),
                _ => text,
            }))
        })
        .add_handler(vec!["img"], move |_: &dyn Handlers, element: &Element| {
            let source = element.node.attr("src").and_then(|source| address(&images, &source))?;
            let text = element.node.attr("alt").map(|text| text.replace(['[', ']', '\n'], " ")).unwrap_or_default();
            Some(HandlerResult::from(format!("![{}]({source})", js::trim(&text))))
        })
        .build()
}

/// The full address; `None` for a place on the same page, a script or data.
fn address(base: &Url, target: &str) -> Option<String> {
    let target = js::trim(target);
    if target.is_empty() || target.starts_with('#') {
        return None;
    }
    let url = base.join(target).ok()?;
    matches!(url.scheme(), "http" | "https" | "mailto").then(|| url.as_str().replace('(', "%28").replace(')', "%29"))
}

fn is_inside(node: &Node, tags: &[&str]) -> bool {
    std::iter::successors(node.parent(), Node::parent).any(|parent| parent.tag_name().is_some_and(|tag| tags.contains(&tag)))
}

struct Parts<'a> {
    converter: &'a HtmlToMarkdown,
    title: Option<String>,
    main: Vec<String>,
    articles: Vec<String>,
}

impl Parts<'_> {
    fn collect(&mut self, node: &Node, depth: usize) -> Result<()> {
        if depth > MAX_DEPTH {
            return Ok(());
        }
        match node.tag_name() {
            Some("title") if self.title.is_none() => {
                let text: String = node.children().iter().filter_map(|child| child.text().map(|text| text.to_string())).collect();
                self.title = Some(text.split(js::is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")).filter(|title| !title.is_empty());
                return Ok(());
            }
            // Pictures have titles, too.
            Some("svg") => return Ok(()),
            Some("article") => {
                self.articles.push(self.converter.convert(node)?);
                return Ok(());
            }
            tag if tag == Some("main") || node.attr("role").is_some_and(|role| &*role == "main") => {
                self.main.push(self.converter.convert(node)?);
                return Ok(());
            }
            _ => {}
        }
        for child in &node.children() {
            self.collect(&child, depth + 1)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn markdown(html: &str) -> (Option<String>, String) {
        read(html, Url::parse("https://example.com/docs/page").unwrap()).unwrap()
    }

    #[test]
    fn the_main_part_is_read() {
        let text = "Words that say something. ".repeat(10);
        let html = format!(
            "<html><head><title>Hello\n  Doc</title><style>a{{}}</style></head><body><header>Site</header><nav><a href='/'>Home</a></nav>
            <main><header><h1>Hello Doc</h1></header><p>This is <b>bold</b>, <a href='../a_b?x=(1)'>a link</a> and <a href='#top'>a jump</a>.</p>
            <p>{text}</p><ul><li>one</li><li>two <code>x*y</code></li></ul><pre><code class='language-rust'>fn main() {{
    // &lt;ok&gt;
}}</code></pre><img src='i.png' alt='A [picture]'><img src='data:image/png;base64,xx'><table><tr><th>a</th><th>b</th></tr><tr><td>1</td><td>2</td></tr></table></main>
            <aside>Ads</aside><footer>Imprint</footer><script>alert(1)</script></body></html>"
        );
        let (title, found) = markdown(&html);
        assert_eq!(title.as_deref(), Some("Hello Doc"));
        let expected = format!(
            "# Hello Doc\n\nThis is **bold**, [a link](https://example.com/a_b?x=%281%29) and a jump.\n\n{}\n\n* one\n* two `x*y`\n\n```rust\nfn main() {{\n    // <ok>\n}}\n```\n\n![A  picture](https://example.com/docs/i.png)\n\n| a | b |\n| - | - |\n| 1 | 2 |",
            text
        );
        assert_eq!(found, expected);
    }

    #[test]
    fn a_page_without_a_main_part_is_read_whole() {
        let page = |body: &str| markdown(&format!("<body><nav>menu</nav>{body}<footer>end</footer></body>")).1;
        assert_eq!(page("<div><p>one</p><p>two</p></div>"), "one\n\ntwo");
        assert_eq!(page("<article>First post</article><article>Second post</article>"), "First post\n\nSecond post");
        assert_eq!(page("<p>before</p><main><div id=root></div></main>"), "before", "an empty frame");
        assert_eq!(markdown("no tags at all"), (None, "no tags at all".to_string()));
        assert_eq!(markdown(""), (None, String::new()));
    }

    #[test]
    fn a_hostile_page_is_survived() {
        let deep = format!("{}text{}", "<div>".repeat(100_000), "</div>".repeat(100_000));
        assert_eq!(markdown(&format!("<p>top</p>{deep}")).1, "top");
        let page = "<div><p>one<p>two<ul><li>three<li>four</ul><br></div>".repeat(1_000);
        assert_eq!(up_to_max_open(&page).len(), page.len());
        let (_, found) = markdown("<a href='javascript:alert(1)'>click</a> <img src='file:///etc/passwd' alt=x>");
        assert_eq!(found, "click");
    }
}
