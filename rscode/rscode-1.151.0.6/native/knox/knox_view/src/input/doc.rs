// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The composer's document: paragraphs of text and chips, code blocks, and the caret (`knoxGuiInput/doc.ts`). Its JSON is
//! in saved sessions (`editorState`), drafts and the input history.

use std::borrow::Cow;
use std::ops::{Deref, DerefMut};
use std::sync::LazyLock;

use knox_util::js;
use regex::Regex;
use serde::{Deserialize, Serialize};

/// What a chip or a picker row stands for. A row of a context provider's submenu has the provider's title.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum ItemKind {
    ContextProvider,
    File,
    Folder,
    SlashCommand,
    Action,
    Provider(String),
}

impl From<String> for ItemKind {
    fn from(text: String) -> Self {
        match text.as_str() {
            "contextProvider" => Self::ContextProvider,
            "file" => Self::File,
            "folder" => Self::Folder,
            "slashCommand" => Self::SlashCommand,
            "action" => Self::Action,
            _ => Self::Provider(text),
        }
    }
}

impl From<ItemKind> for String {
    fn from(kind: ItemKind) -> Self {
        match kind {
            ItemKind::ContextProvider => "contextProvider".into(),
            ItemKind::File => "file".into(),
            ItemKind::Folder => "folder".into(),
            ItemKind::SlashCommand => "slashCommand".into(),
            ItemKind::Action => "action".into(),
            ItemKind::Provider(title) => title,
        }
    }
}

#[serde_with::skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mention {
    pub id: String,
    pub label: String,
    pub item_type: Option<ItemKind>,
    pub query: Option<String>,
    pub render_inline_as: Option<String>,
    pub description: Option<String>,
    pub icon: Option<String>,
}

impl Mention {
    /// The text of the chip.
    pub fn chip_label(&self) -> Cow<'_, str> {
        match self.render_inline_as.as_deref() {
            Some(text) if !text.is_empty() => text.into(),
            _ => format!("@{}", self.label).into(),
        }
    }

    pub fn provider_name(&self) -> &str {
        match &self.item_type {
            Some(ItemKind::File | ItemKind::Folder) => "file",
            Some(ItemKind::ContextProvider) | None => &self.id,
            Some(ItemKind::SlashCommand) => "slashCommand",
            Some(ItemKind::Action) => "action",
            Some(ItemKind::Provider(title)) => title,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Inline {
    Text {
        text: String,
    },
    Mention(Mention),
    Slash {
        id: String,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
}

impl Inline {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    /// Bytes of text; a chip counts as one.
    pub fn len(&self) -> usize {
        if let Self::Text { text } = self { text.len() } else { 1 }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 0-based lines of a highlighted selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRange {
    pub start: u32,
    pub end: u32,
}

#[serde_with::skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeBlock {
    pub language: Option<String>,
    pub filepath: Option<String>,
    pub code: String,
    pub item_name: Option<String>,
    pub range: Option<LineRange>,
}

/// What a click on a code block's title opens.
#[derive(Clone, Debug, PartialEq)]
pub enum OpenAction {
    /// 0-based lines.
    Lines {
        uri: String,
        start: u32,
        end: u32,
    },
    File {
        uri: String,
    },
    Virtual {
        name: String,
        content: String,
    },
}

/// The last part of a path or URI.
pub(crate) fn base_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// `^[a-z][a-z0-9+.-]*://`
pub(crate) fn has_scheme(path: &str) -> bool {
    path.split_once("://").is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    })
}

impl CodeBlock {
    /// `basename (start-end)` with 1-based lines.
    pub fn title(&self) -> String {
        let source = self.filepath.as_deref().or(self.item_name.as_deref()).unwrap_or_default();
        let name = [base_name(source), source, "code"].into_iter().find(|name| !name.is_empty()).unwrap_or_default();
        self.range.map_or_else(|| name.to_string(), |range| format!("{name} ({}-{})", range.start + 1, range.end + 1))
    }

    pub fn open_action(&self) -> OpenAction {
        match (self.filepath.as_deref().filter(|path| !path.is_empty()), self.range) {
            (Some(path), Some(range)) => OpenAction::Lines { uri: path.into(), start: range.start, end: range.end },
            (Some(path), None) if has_scheme(path) => OpenAction::File { uri: path.into() },
            _ => OpenAction::Virtual { name: self.title(), content: self.code.clone() },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Block {
    Paragraph { content: Vec<Inline> },
    CodeBlock(CodeBlock),
}

/// A place in the document: a block, and an offset in bytes where each chip counts as one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caret {
    pub block: usize,
    pub offset: usize,
}

/// Stands for a chip where a paragraph is read as text.
pub const CHIP_CHAR: char = '\u{fffc}';

pub fn paragraph_len(content: &[Inline]) -> usize {
    content.iter().map(Inline::len).sum()
}

pub fn text_before(content: &[Inline], offset: usize) -> String {
    let mut text = String::new();
    let mut remaining = offset;
    for node in content {
        if remaining == 0 {
            break;
        }
        match node {
            Inline::Text { text: node } => text.push_str(&node[..node.floor_char_boundary(remaining)]),
            _ => text.push(CHIP_CHAR),
        }
        remaining = remaining.saturating_sub(node.len());
    }
    text
}

/// `slashCommandBareName`: without the slash.
pub fn bare_command(name: &str) -> &str {
    let name = js::trim(name);
    js::trim(name.strip_prefix('/').unwrap_or(name))
}

/// With the slash.
pub fn command_title(name: &str) -> String {
    format!("/{}", bare_command(name))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Doc(pub Vec<Block>);

impl Default for Doc {
    fn default() -> Self {
        Self(vec![Block::Paragraph { content: Vec::new() }])
    }
}

impl Deref for Doc {
    type Target = Vec<Block>;
    fn deref(&self) -> &Vec<Block> {
        &self.0
    }
}

impl DerefMut for Doc {
    fn deref_mut(&mut self) -> &mut Vec<Block> {
        &mut self.0
    }
}

impl Doc {
    pub fn from_text(text: &str) -> Self {
        static FENCE: LazyLock<Regex> = LazyLock::new(|| js::regex(r"```([^\n]*)\n([\s\S]*?)```"));
        let mut blocks = Vec::new();
        let mut last = 0;
        for found in FENCE.captures_iter(text) {
            let Some(whole) = found.get(0) else { continue };
            if whole.start() > last {
                push_paragraphs(&mut blocks, &text[last..whole.start()]);
            }
            let mut words = found[1].split(js::is_space).filter(|word| !word.is_empty());
            let language = words.next().map(str::to_string);
            let path = words.collect::<Vec<_>>().join(" ");
            blocks.push(Block::CodeBlock(CodeBlock {
                language,
                filepath: Some(path).filter(|path| !path.is_empty()),
                code: found[2].strip_suffix('\n').unwrap_or(&found[2]).to_string(),
                ..Default::default()
            }));
            last = whole.end();
        }
        if last < text.len() || blocks.is_empty() {
            push_paragraphs(&mut blocks, &text[last..]);
        }
        Self(blocks)
    }

    pub fn to_text(&self) -> String {
        let block_text = |block: &Block| match block {
            Block::CodeBlock(block) => {
                let path = block.filepath.as_deref().or(block.item_name.as_deref());
                let meta: Vec<&str> = [block.language.as_deref(), path].into_iter().flatten().filter(|part| !part.is_empty()).collect();
                format!("```{}\n{}\n```", meta.join(" "), block.code)
            }
            Block::Paragraph { content } => content
                .iter()
                .map(|node| match node {
                    Inline::Text { text } => Cow::Borrowed(text.as_str()),
                    Inline::Mention(mention) => mention.chip_label(),
                    Inline::Slash { id, label, .. } => command_title(if id.is_empty() { label } else { id }).into(),
                })
                .collect(),
        };
        self.iter().map(block_text).collect::<Vec<_>>().join("\n")
    }

    /// Nothing to send. Not [`Vec::is_empty`]: a document always has a block.
    pub fn is_blank(&self) -> bool {
        js::trim(&self.to_text()).is_empty()
    }

    fn inlines(&self) -> impl Iterator<Item = &Inline> {
        self.iter().filter_map(|block| if let Block::Paragraph { content } = block { Some(content) } else { None }).flatten()
    }

    pub fn mentions(&self) -> impl Iterator<Item = &Mention> {
        self.inlines().filter_map(|node| if let Inline::Mention(mention) = node { Some(mention) } else { None })
    }

    /// The bare name of the first slash command chip.
    pub fn slash(&self) -> Option<&str> {
        self.inlines()
            .find_map(|node| if let Inline::Slash { id, label, .. } = node { Some(bare_command(if id.is_empty() { label } else { id })) } else { None })
    }

    pub fn paragraph(&self, block: usize) -> Option<&Vec<Inline>> {
        if let Some(Block::Paragraph { content }) = self.get(block) { Some(content) } else { None }
    }

    /// The end of the last paragraph.
    pub fn end(&self) -> Caret {
        let last = (0..self.len()).rev().find_map(|block| Some(Caret { block, offset: paragraph_len(self.paragraph(block)?) }));
        last.unwrap_or(Caret { block: self.len(), offset: 0 })
    }

    /// The code block that starts expanded: only the newest one.
    pub fn newest_code_block(&self) -> Option<usize> {
        self.iter().rposition(|block| matches!(block, Block::CodeBlock(_)))
    }
}

fn push_paragraphs(blocks: &mut Vec<Block>, text: &str) {
    let text = text.replace("\r\n", "\n");
    let text = text.trim_matches('\n');
    if text.is_empty() && !blocks.is_empty() {
        return;
    }
    blocks.extend(text.split('\n').map(|line| Block::Paragraph { content: if line.is_empty() { Vec::new() } else { vec![Inline::text(line)] } }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_document_round_trips_through_text() {
        let text = "look at\n```ts src/a file.ts\nlet a = 1;\n```\nthis";
        let doc = Doc::from_text(text);
        assert_eq!(doc.len(), 3);
        assert!(
            matches!(&doc[1], Block::CodeBlock(block) if block.language.as_deref() == Some("ts") && block.filepath.as_deref() == Some("src/a file.ts") && block.code == "let a = 1;")
        );
        assert_eq!(doc.to_text(), text);
        assert_eq!(Doc::from_text(""), Doc::default());
        assert_eq!(Doc::from_text("a\r\n\r\nb").len(), 3);
        assert!(Doc::from_text(" \n ").is_blank());
        assert_eq!(doc.newest_code_block(), Some(1));
    }

    #[test]
    fn the_json_is_the_one_of_2x() {
        let json = json!([
            {"type": "paragraph", "content": [
                {"type": "slash", "id": "/review", "label": "/review"},
                {"type": "text", "text": " "},
                {"type": "mention", "id": "file:///w/a.ts", "label": "a.ts", "itemType": "file", "query": "file:///w/a.ts", "icon": "file"},
                {"type": "mention", "id": "diff", "label": "Git Diff", "itemType": "contextProvider", "renderInlineAs": ""},
                {"type": "mention", "id": "x.prompt", "label": "x", "itemType": "prompt-files"}
            ]},
            {"type": "codeBlock", "filepath": "file:///w/b.ts", "code": "b", "range": {"start": 2, "end": 4}}
        ]);
        let doc: Doc = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&doc).unwrap(), json);
        assert_eq!(doc.slash(), Some("review"));
        assert_eq!(doc.mentions().map(Mention::provider_name).collect::<Vec<_>>(), ["file", "diff", "prompt-files"]);
        assert_eq!(doc.to_text(), "/review @a.ts@Git Diff@x\n```file:///w/b.ts\nb\n```");
        assert_eq!(doc.end(), Caret { block: 0, offset: 5 });
    }

    #[test]
    fn a_code_block_is_named_and_opened() {
        let block =
            CodeBlock { filepath: Some("file:///w/src/a.ts".into()), code: "x".into(), range: Some(LineRange { start: 4, end: 9 }), ..Default::default() };
        assert_eq!(block.title(), "a.ts (5-10)");
        assert_eq!(block.open_action(), OpenAction::Lines { uri: "file:///w/src/a.ts".into(), start: 4, end: 9 });
        let whole = CodeBlock { range: None, ..block };
        assert_eq!(whole.open_action(), OpenAction::File { uri: "file:///w/src/a.ts".into() });
        let pasted = CodeBlock { filepath: Some("a.ts".into()), ..whole };
        assert_eq!(pasted.open_action(), OpenAction::Virtual { name: "a.ts".into(), content: "x".into() });
        assert_eq!(CodeBlock::default().title(), "code");
    }
}
