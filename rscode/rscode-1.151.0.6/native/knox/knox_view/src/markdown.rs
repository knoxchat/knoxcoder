// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Markdown of a reply, split so that a finished part does not change while the rest streams.

use std::borrow::Cow;

use knox_util::js;

/// A code block of a reply: ```` ```ts src/app.ts L10-20 ````.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fence {
    pub language: String,
    pub filepath: Option<String>,
    pub range: Option<String>,
    pub code: String,
    /// `false` while its end has not arrived.
    pub closed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Text(String),
    Fence(Fence),
}

/// The marks at the start of a line that opens or closes a code block, and what follows them.
fn fence_marks(line: &str) -> Option<(char, usize, &str)> {
    let line = js::trim(line);
    let marker = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let rest = line.trim_start_matches(marker);
    let count = line.len() - rest.len();
    (count >= 3).then_some((marker, count, rest))
}

/// Gives a code block that contains others, like a Markdown file with samples, more marks than they have, so that it ends
/// where it should.
fn widen_nested(source: &str) -> Cow<'_, str> {
    if source.matches("```").count() < 4 {
        return source.into();
    }
    struct Open {
        line: usize,
        marks: usize,
        has_nested: bool,
    }
    let lines: Vec<_> = source.split('\n').collect();
    let marks: Vec<_> = lines.iter().map(|line| fence_marks(line).filter(|(marker, ..)| *marker == '`')).collect();
    let mut open: Vec<Open> = Vec::new();
    let mut nested = Vec::new();
    for (at, found) in marks.iter().enumerate() {
        let Some((_, count, rest)) = *found else { continue };
        let (is_close, has_language) = (rest.is_empty(), rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'));
        let Some(current) = open.last().map(|current| current.marks) else {
            open.push(Open { line: at, marks: count, has_nested: false });
            continue;
        };
        if is_close {
            // The newest block with as many marks ends, and with it those inside.
            if let Some(index) = open.iter().rposition(|block| block.marks == count) {
                let closed = open.split_off(index);
                nested.extend(closed.first().filter(|block| index == 0 && block.has_nested).map(|block| (block.line, at)));
            }
        } else if has_language || count > current {
            open[0].has_nested = true;
            open.push(Open { line: at, marks: count, has_nested: false });
        }
    }
    if nested.is_empty() {
        return source.into();
    }
    let mut lines: Vec<Cow<str>> = lines.into_iter().map(Cow::Borrowed).collect();
    for (first, last) in nested {
        let inner = marks[first + 1..last].iter().flatten().map(|(_, count, _)| *count).max().unwrap_or(0).max(3);
        for at in [first, last] {
            let indent = lines[at].len() - lines[at].trim_start_matches(js::is_space).len();
            let (indent, rest) = lines[at].split_at(indent);
            lines[at] = format!("{indent}{}{}", "`".repeat(inner + 1), rest.trim_start_matches('`')).into();
        }
    }
    lines.join("\n").into()
}

/// Splits a reply into text and code blocks.
pub fn blocks(markdown: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut text = String::new();
    let mut open: Option<(char, usize, Fence)> = None;
    let push_text = |blocks: &mut Vec<Block>, text: &mut String| {
        if !js::trim(text).is_empty() {
            blocks.push(Block::Text(std::mem::take(text)));
        }
        text.clear();
    };
    let source = widen_nested(markdown);
    for (at, line) in source.split('\n').enumerate() {
        let marks = fence_marks(line);
        if let Some((marker, count, fence)) = &mut open {
            if marks.is_some_and(|(mark, marks, rest)| mark == *marker && marks >= *count && rest.is_empty()) {
                fence.closed = true;
                fence.code.pop();
                blocks.push(Block::Fence(std::mem::take(fence)));
                open = None;
            } else {
                fence.code.push_str(line);
                fence.code.push('\n');
            }
        } else if let Some((marker, count, meta)) = marks {
            push_text(&mut blocks, &mut text);
            let mut words = meta.split(js::is_space).filter(|word| !word.is_empty()).map(str::to_string);
            let fence = Fence { language: words.next().unwrap_or_default(), filepath: words.next(), range: words.next(), ..Fence::default() };
            open = Some((marker, count, fence));
        } else {
            if at > 0 && !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(line);
            text.push('\n');
        }
    }
    if let Some((_, _, mut fence)) = open {
        fence.code.pop();
        blocks.push(Block::Fence(fence));
    }
    if text.ends_with('\n') {
        text.pop();
    }
    push_text(&mut blocks, &mut text);
    blocks
}

/// Splits text without code blocks where one block ends: at a blank line unless the next line is indented or goes on with
/// a list, and around headings, tables and rules.
pub fn paragraphs(text: &str) -> Vec<String> {
    let is_list = |line: &str| re!(r"^\s*([-*+]|\d+[.)])\s").is_match(line);
    let is_table = |line: &str| line.trim_start_matches(js::is_space).starts_with('|');
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    let mut blanks = Vec::new();
    for line in text.split('\n') {
        if js::trim(line).is_empty() {
            blanks.push(line);
            continue;
        }
        let stands_alone = re!(r"^#{1,6}\s").is_match(line) || re!(r"^(\s*[-*_]){3,}\s*$").is_match(line);
        let continues = |block: &[&str]| {
            is_table(line) == is_table(block[0]) && (blanks.is_empty() || line.starts_with(js::is_space) || (is_list(line) && is_list(block[0])))
        };
        match blocks.last_mut().filter(|block| !stands_alone && continues(block)) {
            Some(block) => block.extend(blanks.drain(..).chain([line])),
            None => blocks.push(vec![line]),
        }
        blanks.clear();
    }
    blocks.into_iter().map(|lines| lines.join("\n")).collect()
}

/// Closes the code, emphasis and strikethrough that are open at the end of a text that streams, drops marks with nothing
/// after them, and shows an unfinished link as its label.
pub fn heal(source: &str) -> String {
    let link = re!(r"(!?)\[([^\]\n]*)\]\([^)\s]*$");
    let mut text = link.replace(source, |found: &regex::Captures| if found[1].is_empty() { found[2].to_string() } else { String::new() }).into_owned();
    if text.matches('`').count() % 2 == 1
        && let Some(at) = text.rfind('`')
    {
        if js::trim(&text[at + 1..]).is_empty() {
            text.remove(at);
        } else {
            text.truncate(text.trim_end_matches(js::is_space).len());
            text.push('`');
        }
        return text;
    }
    // Code hides its marks; offsets stay.
    let plain = re!("`[^`]*`").replace_all(&text, |found: &regex::Captures| " ".repeat(found[0].len())).into_owned();
    let mut open: Vec<(usize, &str)> = Vec::new();
    let mut add_odd = |marks: Vec<usize>, marker| open.extend(marks.last().filter(|_| marks.len() % 2 == 1).map(|at| (*at, marker)));
    for marker in ["~~", "**", "__"] {
        add_odd(plain.match_indices(marker).map(|(at, _)| at).collect(), marker);
    }
    let around = |text: &str, at: usize| (text[..at].chars().next_back(), text[at + 1..].chars().next());
    let singles = plain.replace("**", "  ");
    let is_bullet = |at: usize| js::trim(singles[..at].rsplit('\n').next().unwrap_or_default()).is_empty() && around(&singles, at).1 == Some(' ');
    add_odd(singles.match_indices('*').map(|(at, _)| at).filter(|at| !is_bullet(*at)).collect(), "*");
    let singles = plain.replace("__", "  ");
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    let is_in_word = |at: usize| is_word(around(&singles, at).0) && is_word(around(&singles, at).1);
    add_odd(singles.match_indices('_').map(|(at, _)| at).filter(|at| !is_in_word(*at)).collect(), "_");
    open.sort_unstable_by_key(|(at, _)| std::cmp::Reverse(*at));
    let mut closers = String::new();
    for (at, marker) in open {
        if text[at + marker.len()..].chars().all(|c| js::is_space(c) || matches!(c, '*' | '~' | '_')) {
            text.replace_range(at..at + marker.len(), "");
        } else {
            closers.push_str(marker);
        }
    }
    if !closers.is_empty() {
        text.truncate(text.trim_end_matches(js::is_space).len());
    }
    text + &closers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Block {
        Block::Text(text.into())
    }

    fn fence(meta: [&str; 3], code: &str, closed: bool) -> Block {
        let optional = |text: &str| Some(text.to_string()).filter(|text| !text.is_empty());
        Block::Fence(Fence { language: meta[0].into(), filepath: optional(meta[1]), range: optional(meta[2]), code: code.into(), closed })
    }

    #[test]
    fn code_blocks() {
        for (source, expected) in [
            ("", vec![]),
            ("only\ntext", vec![text("only\ntext")]),
            ("intro\n```ts app.ts\nconst x = 1;\n```\noutro", vec![text("intro\n"), fence(["ts", "app.ts", ""], "const x = 1;", true), text("outro")]),
            ("```ts src/main.rs L10-20\nfn main() {}\n```", vec![fence(["ts", "src/main.rs", "L10-20"], "fn main() {}", true)]),
            ("```ts app.ts\nconst x = 1;", vec![fence(["ts", "app.ts", ""], "const x = 1;", false)]),
            ("a\n```ts\nconst x", vec![text("a\n"), fence(["ts", "", ""], "const x", false)]),
            ("intro\n~~~ts\nconst x = 1;", vec![text("intro\n"), fence(["ts", "", ""], "const x = 1;", false)]),
            ("````\n```\n````", vec![fence(["", "", ""], "```", true)]),
            ("```\n\na\n\n```", vec![fence(["", "", ""], "\na\n", true)]),
            ("a\n\nb\n", vec![text("a\n\nb\n")]),
            (
                "Here:\n```markdown SETUP.md\n# Setup\n\n```bash\nnpm i\n```\n```\nDone",
                vec![text("Here:\n"), fence(["markdown", "SETUP.md", ""], "# Setup\n\n```bash\nnpm i\n```", true), text("Done")],
            ),
            ("```a\n1\n```\n```b\n2\n```", vec![fence(["a", "", ""], "1", true), fence(["b", "", ""], "2", true)]),
        ] {
            assert_eq!(blocks(source), expected, "{source}");
        }
    }

    #[test]
    fn finished_paragraphs() {
        for (source, expected) in [
            (
                "# Title\n\npara one\nstill one\n\n- a\n\n- b\n  more\n\n    indented\n\ntail",
                &["# Title", "para one\nstill one", "- a\n\n- b\n  more\n\n    indented", "tail"][..],
            ),
            ("\n\n", &[]),
            ("Hello\n## Title", &["Hello", "## Title"]),
            ("a\n| x |\n| - |\nb", &["a", "| x |\n| - |", "b"]),
        ] {
            assert_eq!(paragraphs(source), expected, "{source}");
        }
    }

    #[test]
    fn open_marks_are_closed() {
        for (source, expected) in [
            ("some **bold", "some **bold**"),
            ("some **bold ", "some **bold**"),
            ("call `foo", "call `foo`"),
            ("call `", "call "),
            ("an *em and ~~gone", "an *em and ~~gone~~*"),
            ("dangling **", "dangling "),
            ("see [docs](https://exa", "see docs"),
            ("see ![x](https://exa", "see "),
            ("* item one\n* item **two", "* item one\n* item **two**"),
            ("done **ok** and `x`", "done **ok** and `x`"),
            ("an _em", "an _em_"),
            ("snake_case stays", "snake_case stays"),
            ("`é` und **groß", "`é` und **groß**"),
        ] {
            assert_eq!(heal(source), expected, "{source}");
        }
    }
}
