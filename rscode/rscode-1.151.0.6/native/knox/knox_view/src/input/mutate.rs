// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Finds the `@`, `/` and `#` triggers and inserts chips, text and code blocks (`knoxGuiInput/mutate.ts`).

use knox_util::js;

use super::doc::{Block, CHIP_CHAR, Caret, CodeBlock, Doc, Inline, Mention, command_title, paragraph_len, text_before};
use super::mentions::SuggestItem;
use crate::state::ChatMode;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trigger {
    Mention(String),
    Slash(String),
    /// `#` in edit mode picks files to edit.
    CodeToEdit(String),
}

/// `caret` inside the paragraph it names, else the end of the last paragraph.
fn resolve(doc: &Doc, caret: Option<Caret>) -> Option<Caret> {
    if let Some(caret) = caret
        && let Some(content) = doc.paragraph(caret.block)
    {
        return Some(Caret { block: caret.block, offset: caret.offset.min(paragraph_len(content)) });
    }
    Some(doc.end()).filter(|end| doc.paragraph(end.block).is_some())
}

fn split_at(content: &[Inline], offset: usize) -> (Vec<Inline>, Vec<Inline>) {
    let (mut before, mut after) = (Vec::new(), Vec::new());
    let mut remaining = offset;
    for node in content {
        if remaining == 0 {
            after.push(node.clone());
            continue;
        }
        match node {
            Inline::Text { text } if remaining < text.len() => {
                let (head, tail) = text.split_at(text.floor_char_boundary(remaining));
                before.push(Inline::text(head));
                after.push(Inline::text(tail));
            }
            _ => before.push(node.clone()),
        }
        remaining = remaining.saturating_sub(node.len());
    }
    (before, after)
}

fn ends_word(c: char) -> bool {
    js::is_space(c) || c == CHIP_CHAR
}

/// The trigger the caret is behind: `@` after white space, `/` at the start of a line, and `#` in edit mode only.
pub fn detect_trigger(doc: &Doc, caret: Option<Caret>, mode: ChatMode) -> Option<Trigger> {
    let at = resolve(doc, caret)?;
    let before = text_before(doc.paragraph(at.block)?, at.offset);
    let word_start = before.rfind(ends_word).map_or(0, |at| at + before[at..].chars().next().map_or(0, char::len_utf8));
    let word = &before[word_start..];
    let after_chip = before[..word_start].ends_with(CHIP_CHAR);
    if !after_chip && let Some(query) = word.strip_prefix('@') {
        return Some(Trigger::Mention(query.into()));
    }
    if mode == ChatMode::Edit {
        return word.strip_prefix('#').filter(|_| !after_chip).map(|query| Trigger::CodeToEdit(query.into()));
    }
    let line = before.rsplit('\n').next()?;
    line.strip_prefix('/').filter(|query| !query.contains(ends_word)).map(|query| Trigger::Slash(query.into()))
}

/// The last paragraph, behind the other blocks when there is none yet.
fn last_paragraph(doc: &mut Doc) -> &mut Vec<Inline> {
    let index = doc.iter().rposition(|block| matches!(block, Block::Paragraph { .. })).unwrap_or(doc.len());
    if index == doc.len() {
        doc.push(Block::Paragraph { content: Vec::new() });
    }
    match &mut doc[index] {
        Block::Paragraph { content } => content,
        Block::CodeBlock(_) => unreachable!("the block at `index` is a paragraph"),
    }
}

/// Where to insert, in a document that has a paragraph for it.
fn insertion_point(doc: &mut Doc, caret: Option<Caret>) -> Caret {
    if let Some(at) = resolve(doc, caret) {
        return at;
    }
    last_paragraph(doc);
    doc.end()
}

fn merge_text(content: Vec<Inline>) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::with_capacity(content.len());
    for node in content {
        match (out.last_mut(), node) {
            (Some(Inline::Text { text }), Inline::Text { text: more }) => text.push_str(&more),
            (_, node) => out.push(node),
        }
    }
    out
}

/// Replaces the trigger word that ends at `caret` with `nodes`. The caret comes back just behind them.
fn replace_trigger(doc: &Doc, caret: Option<Caret>, trigger: char, nodes: Vec<Inline>) -> (Doc, Caret) {
    let mut next = doc.clone();
    let at = insertion_point(&mut next, caret);
    let Some(content) = next.paragraph(at.block) else { return (next, at) };
    let text = text_before(content, at.offset);
    // The word can hold several triggers; the last one counts, unless white space or a chip follows it.
    let start = text.rfind(trigger).filter(|start| !text[start + trigger.len_utf8()..].contains(ends_word));
    // `text` has three bytes for a chip that counts as one.
    let start = start.map(|start| start - text[..start].matches(CHIP_CHAR).count() * (CHIP_CHAR.len_utf8() - 1));
    let (head, _) = split_at(content, start.unwrap_or(at.offset));
    let (_, mut tail) = split_at(content, at.offset);
    if let (Some(Inline::Text { text: inserted }), Some(Inline::Text { text: following })) = (nodes.last(), tail.first_mut())
        && inserted.ends_with(' ')
        && following.starts_with(' ')
    {
        following.remove(0);
    }
    let offset = paragraph_len(&head) + paragraph_len(&nodes);
    let content = head.into_iter().chain(nodes).chain(tail).filter(|node| !matches!(node, Inline::Text { text } if text.is_empty())).collect();
    next[at.block] = Block::Paragraph { content: merge_text(content) };
    (next, Caret { block: at.block, offset })
}

pub fn append_text(doc: &mut Doc, text: &str) {
    if text.is_empty() {
        return;
    }
    let content = last_paragraph(doc);
    if let Some(Inline::Text { text: last }) = content.last_mut() {
        last.push_str(text);
    } else {
        content.push(Inline::text(text));
    }
}

/// Inserts `text` at the caret, or at the end when there is none.
pub fn insert_text(doc: &Doc, caret: Option<Caret>, text: &str) -> (Doc, Caret) {
    let mut next = doc.clone();
    let at = insertion_point(&mut next, caret);
    if text.is_empty() {
        return (doc.clone(), at);
    }
    let (mut content, tail) = split_at(next.paragraph(at.block).map_or(&[], Vec::as_slice), at.offset);
    content.push(Inline::text(text));
    content.extend(tail);
    next[at.block] = Block::Paragraph { content: merge_text(content) };
    (next, Caret { block: at.block, offset: at.offset + text.len() })
}

/// Puts the picked context item in place of `@query`.
pub fn apply_mention(doc: &Doc, item: &SuggestItem, caret: Option<Caret>) -> (Doc, Caret) {
    let chip = Mention {
        id: item.id.clone(),
        label: item.label.clone(),
        item_type: item.kind.clone(),
        query: item.query.clone(),
        render_inline_as: item.render_inline_as.clone(),
        description: item.description.clone(),
        icon: item.icon.clone(),
    };
    replace_trigger(doc, caret, '@', vec![Inline::Mention(chip), Inline::text(" ")])
}

/// Puts the picked command in place of `/query`.
pub fn apply_slash(doc: &Doc, item: &SuggestItem, caret: Option<Caret>) -> (Doc, Caret) {
    let id = command_title(if item.id.is_empty() { &item.label } else { &item.id });
    replace_trigger(doc, caret, '/', vec![Inline::Slash { label: id.clone(), id, description: item.description.clone() }, Inline::text(" ")])
}

/// Types `trigger` at the end, behind a space when there is text.
pub fn append_trigger(doc: &mut Doc, trigger: char) {
    let content = last_paragraph(doc);
    if let Some(Inline::Text { text }) = content.last_mut() {
        if text.ends_with(trigger) {
            return;
        }
        if !text.is_empty() && !text.ends_with(js::is_space) {
            text.push(' ');
        }
        text.push(trigger);
    } else {
        content.push(Inline::text(trigger));
    }
}

/// Shortens `@query` to `@`, when a submenu opens.
pub fn clear_mention_query(doc: &Doc, caret: Option<Caret>) -> (Doc, Caret) {
    replace_trigger(doc, caret, '@', vec![Inline::text("@")])
}

/// Drops `#query` when a file is picked to edit.
pub fn remove_code_to_edit_trigger(doc: &Doc, caret: Option<Caret>) -> (Doc, Caret) {
    replace_trigger(doc, caret, '#', Vec::new())
}

/// Adds a code block below the ones at the top, unless it is there already.
pub fn insert_code_block(doc: &mut Doc, block: CodeBlock) {
    let same = |other: &Block| matches!(other, Block::CodeBlock(other) if other.item_name == block.item_name);
    if block.item_name.as_deref().is_some_and(|name| !name.is_empty()) && doc.iter().any(same) {
        return;
    }
    let at = doc.iter().take_while(|block| matches!(block, Block::CodeBlock(_))).count();
    doc.insert(at, Block::CodeBlock(block));
}

pub fn append_mention(doc: &mut Doc, item: &SuggestItem) {
    last_paragraph(doc).push(Inline::Mention(Mention {
        id: item.id.clone(),
        label: item.label.clone(),
        item_type: item.kind.clone(),
        query: item.query.clone().or_else(|| Some(item.id.clone())),
        description: item.description.clone(),
        ..Default::default()
    }));
}

/// Removes the code block that is the `index`th of the code blocks.
pub fn remove_code_block(doc: &mut Doc, index: usize) {
    let at = doc.iter().enumerate().filter(|(_, block)| matches!(block, Block::CodeBlock(_))).nth(index).map(|(at, _)| at);
    if let Some(at) = at {
        doc.remove(at);
    }
    if doc.is_empty() {
        *doc = Doc::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::ItemKind;

    fn file(name: &str) -> SuggestItem {
        SuggestItem {
            id: format!("file:///w/{name}"),
            label: name.into(),
            kind: Some(ItemKind::File),
            query: Some(format!("file:///w/{name}")),
            ..Default::default()
        }
    }

    #[test]
    fn triggers_are_found_at_the_caret() {
        let detect = |text: &str, offset: Option<usize>, mode| detect_trigger(&Doc::from_text(text), offset.map(|offset| Caret { block: 0, offset }), mode);
        for (text, offset, mode, expected) in [
            ("hi @fo", None, ChatMode::Agent, Some(Trigger::Mention("fo".into()))),
            ("hi @fo bar", Some(6), ChatMode::Agent, Some(Trigger::Mention("fo".into()))),
            ("mail a@b", None, ChatMode::Agent, None),
            ("@a b", None, ChatMode::Agent, None),
            ("/rev", None, ChatMode::Agent, Some(Trigger::Slash("rev".into()))),
            ("say /rev", None, ChatMode::Agent, None),
            ("/rev x", None, ChatMode::Agent, None),
            ("#ma", None, ChatMode::Agent, None),
            ("in #ma", None, ChatMode::Edit, Some(Trigger::CodeToEdit("ma".into()))),
            ("/rev", None, ChatMode::Edit, None),
            ("", None, ChatMode::Agent, None),
        ] {
            assert_eq!(detect(text, offset, mode), expected, "{text}");
        }
        // The second line counts as a start for `/`, a chip in front of `@` does not.
        assert_eq!(detect_trigger(&Doc::from_text("hello\n/co"), None, ChatMode::Agent), Some(Trigger::Slash("co".into())));
        let (mut doc, _) = apply_mention(&Doc::from_text("@a"), &file("a.ts"), None);
        doc[0] = Block::Paragraph { content: vec![doc.paragraph(0).unwrap()[0].clone(), Inline::text("@b")] };
        assert_eq!(detect_trigger(&doc, None, ChatMode::Agent), None);
    }

    #[test]
    fn a_pick_replaces_the_trigger_at_the_caret() {
        let (doc, caret) = apply_mention(&Doc::from_text("see é @ma and more"), &file("main.rs"), Some(Caret { block: 0, offset: 10 }));
        assert_eq!(doc.to_text(), "see é @main.rs and more");
        assert_eq!(caret, Caret { block: 0, offset: 7 + 1 + 1 });
        // A second pick behind the first chip.
        let (typed, caret) = insert_text(&doc, Some(caret), "@x");
        let (doc, _) = apply_mention(&typed, &file("x.rs"), Some(caret));
        assert_eq!(doc.to_text(), "see é @main.rs @x.rs and more");
        let command = SuggestItem { id: "/review".into(), label: "/review".into(), ..Default::default() };
        let (doc, _) = apply_slash(&Doc::from_text("/re"), &command, None);
        assert_eq!((doc.slash(), doc.to_text().as_str()), (Some("review"), "/review "));
    }

    #[test]
    fn text_and_triggers_are_added() {
        let mut doc = Doc::default();
        append_trigger(&mut doc, '@');
        append_trigger(&mut doc, '@');
        assert_eq!(doc.to_text(), "@");
        let mut doc = Doc::from_text("hello");
        append_trigger(&mut doc, '/');
        append_text(&mut doc, "x");
        assert_eq!(doc.to_text(), "hello /x");
        assert_eq!(clear_mention_query(&Doc::from_text("a @foo"), None).0.to_text(), "a @");
        assert_eq!(remove_code_to_edit_trigger(&Doc::from_text("a #foo"), None).0.to_text(), "a ");
        let (doc, caret) = insert_text(&Doc::from_text("ab"), Some(Caret { block: 0, offset: 1 }), "X");
        assert_eq!((doc.to_text().as_str(), caret.offset), ("aXb", 2));
    }

    #[test]
    fn code_blocks_stay_on_top_and_unique() {
        let block = |name: &str| CodeBlock { item_name: Some(name.into()), code: name.into(), ..Default::default() };
        let mut doc = Doc::from_text("why?");
        for name in ["a (1-2)", "b (1-2)", "a (1-2)"] {
            insert_code_block(&mut doc, block(name));
        }
        assert_eq!(doc.to_text(), "```a (1-2)\na (1-2)\n```\n```b (1-2)\nb (1-2)\n```\nwhy?");
        remove_code_block(&mut doc, 0);
        assert_eq!(doc.to_text(), "```b (1-2)\nb (1-2)\n```\nwhy?");
    }
}
