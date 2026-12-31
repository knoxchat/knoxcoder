// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A message as the text field has it, and back. The code blocks at its top show as cards above the text. One further down is in the
//! text as Markdown writes it, so that it stays between the paragraphs that it was between.

use std::rc::Rc;

use knox_view::input::doc::{Block, command_title};
use knox_view::input::{Caret, CodeBlock, Doc, Inline};

use crate::field::{Buffer, Chip, Content};
use crate::rich_text::PICTURE_SPACE;

/// The code blocks above the first paragraph.
fn top_blocks(doc: &Doc) -> impl Iterator<Item = &CodeBlock> {
    doc.iter().map_while(|block| if let Block::CodeBlock(code) = block { Some(code) } else { None })
}

fn chip_text(chip: &Inline) -> String {
    let label = match chip {
        Inline::Text { text } => return text.clone(),
        Inline::Mention(mention) => mention.chip_label().into_owned(),
        Inline::Slash { id, label, .. } => command_title(if id.is_empty() { label } else { id }),
    };
    format!("{PICTURE_SPACE}{}", label.replace(['\r', '\n'], " "))
}

/// `caret`: `None` is the end.
pub fn to_field(doc: &Doc, caret: Option<Caret>) -> Content {
    let mut content = Content { cards: Rc::new(top_blocks(doc).cloned().collect()), ..Content::default() };
    let mut place = None;
    let first = content.cards.len();
    for (index, block) in doc.iter().enumerate().skip(first) {
        if index > first {
            content.text.push('\n');
        }
        let mut before = caret.filter(|caret| caret.block == index).map(|caret| caret.offset);
        let start = content.text.len();
        match block {
            Block::CodeBlock(_) => content.text.push_str(&Doc(vec![block.clone()]).to_text()),
            Block::Paragraph { content: inlines } => {
                for inline in inlines {
                    let start = content.text.len();
                    let text = chip_text(inline);
                    content.text.push_str(&text);
                    if !matches!(inline, Inline::Text { .. }) {
                        content.chips.push(Chip { range: start..content.text.len(), value: inline.clone() });
                    }
                    if let Some(left) = before {
                        let is_text = matches!(inline, Inline::Text { .. });
                        if left <= inline.len() && place.is_none() {
                            place = Some(if is_text {
                                start + text.floor_char_boundary(left)
                            } else if left == 0 {
                                start
                            } else {
                                content.text.len()
                            });
                        }
                        before = Some(left.saturating_sub(inline.len()));
                    }
                }
            }
        }
        if caret.is_some_and(|caret| caret.block == index) && place.is_none() {
            place = Some(if matches!(block, Block::CodeBlock(_)) { start } else { content.text.len() });
        }
    }
    let is_above = caret.is_some_and(|caret| caret.block < first);
    content.caret = if is_above { 0 } else { place.unwrap_or(content.text.len()) };
    content
}

/// The message in a field, and where the caret is in it.
pub fn to_doc(buffer: &Buffer) -> (Doc, Caret) {
    let mut blocks: Vec<Block> = buffer.cards().iter().cloned().map(Block::CodeBlock).collect();
    let text = buffer.text();
    let mut chips = buffer.chips().iter().peekable();
    let mut caret = Caret::default();
    let mut start = 0;
    for line in text.split('\n') {
        let end = start + line.len();
        let (mut content, mut at) = (Vec::new(), start);
        let mut offset = None;
        // The caret counts a chip as one.
        let mut length = 0;
        let mut push_text = |content: &mut Vec<Inline>, from: usize, to: usize, length: &mut usize| {
            if (from..=to).contains(&buffer.head()) && offset.is_none() {
                offset = Some(*length + buffer.head() - from);
            }
            if from < to {
                content.push(Inline::text(&text[from..to]));
                *length += to - from;
            }
        };
        while let Some(chip) = chips.next_if(|chip| chip.range.start < end) {
            push_text(&mut content, at, chip.range.start, &mut length);
            content.push(chip.value.clone());
            length += 1;
            at = chip.range.end;
        }
        push_text(&mut content, at, end, &mut length);
        if let Some(offset) = offset {
            caret = Caret { block: blocks.len(), offset };
        }
        blocks.push(Block::Paragraph { content });
        start = end + 1;
    }
    (Doc(blocks), caret)
}

#[cfg(test)]
mod tests {
    use knox_view::input::doc::Mention;

    use super::*;

    fn mention(label: &str) -> Inline {
        Inline::Mention(Mention { id: format!("file:///tmp/knox-fixture/{label}"), label: label.into(), ..Mention::default() })
    }

    fn paragraph(content: Vec<Inline>) -> Block {
        Block::Paragraph { content }
    }

    fn code(code: &str) -> CodeBlock {
        CodeBlock { language: Some("rs".into()), code: code.into(), ..CodeBlock::default() }
    }

    fn back(doc: &Doc, caret: Option<Caret>) -> (Doc, Caret) {
        let content = to_field(doc, caret);
        let mut buffer = Buffer::default();
        buffer.replace_all(content.text, content.chips, content.cards, content.caret);
        to_doc(&buffer)
    }

    #[test]
    fn a_message_comes_back_as_it_was() {
        let slash = Inline::Slash { id: "review".into(), label: "/review".into(), description: Some("Reviews".into()) };
        let doc = Doc(vec![
            Block::CodeBlock(code("one")),
            Block::CodeBlock(code("two")),
            paragraph(vec![slash, Inline::text(" see é "), mention("main.rs"), mention("lib.rs")]),
            paragraph(Vec::new()),
            paragraph(vec![Inline::text("end")]),
        ]);
        let content = to_field(&doc, None);
        assert_eq!(content.text.replace(PICTURE_SPACE, "*"), "*/review see é *@main.rs*@lib.rs\n\nend");
        assert_eq!(content.caret, content.text.len());
        assert_eq!(back(&doc, None).0, doc);
        assert_eq!(back(&Doc::default(), None), (Doc::default(), Caret::default()));
        // The caret keeps its place at each offset of each paragraph.
        for (block, length) in [(2, 1 + " see é ".len() + 2), (3, 0), (4, 3)] {
            for offset in (0..=length).filter(|offset| block != 2 || " see é ".is_char_boundary(offset.saturating_sub(1).min(8))) {
                let caret = Caret { block, offset };
                assert_eq!(back(&doc, Some(caret)).1, caret);
            }
        }
        assert_eq!(to_field(&doc, Some(Caret::default())).caret, 0, "in a card is before the text");
    }

    #[test]
    fn code_between_paragraphs_stays_there() {
        let doc = Doc::from_text("look at\n```rs\nfn a() {}\n```\nand fix it");
        assert_eq!(doc.len(), 3);
        let content = to_field(&doc, None);
        assert_eq!(content.text, "look at\n```rs\nfn a() {}\n```\nand fix it");
        let (edited, _) = back(&doc, None);
        assert_eq!(edited.to_text(), doc.to_text(), "the model reads the same");
    }
}
