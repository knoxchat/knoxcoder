// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Builds the syntax tree of a YAML text from its lexemes. The tree keeps every character of the text and marks errors instead of stopping.

use super::lexer;

/// Deeper collections are an error: the later steps recurse.
pub const MAX_DEPTH: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Space,
    Comment,
    Newline,
    Anchor,
    Tag,
    DocStart,
    DocEnd,
    ExplicitKey,
    MapValue,
    SeqItem,
    FlowMapStart,
    FlowMapEnd,
    FlowSeqStart,
    FlowSeqEnd,
    Comma,
    BlockScalarHeader,
    Alias,
    Scalar,
    SingleQuoted,
    DoubleQuoted,
    Directive,
    ByteOrderMark,
    DocMode,
    FlowErrorEnd,
}

impl Kind {
    /// The name the npm package `yaml` has for it, which its messages show.
    pub fn name(self) -> &'static str {
        match self {
            Self::Space => "space",
            Self::Comment => "comment",
            Self::Newline => "newline",
            Self::Anchor => "anchor",
            Self::Tag => "tag",
            Self::DocStart => "doc-start",
            Self::DocEnd => "doc-end",
            Self::ExplicitKey => "explicit-key-ind",
            Self::MapValue => "map-value-ind",
            Self::SeqItem => "seq-item-ind",
            Self::FlowMapStart => "flow-map-start",
            Self::FlowMapEnd => "flow-map-end",
            Self::FlowSeqStart => "flow-seq-start",
            Self::FlowSeqEnd => "flow-seq-end",
            Self::Comma => "comma",
            Self::BlockScalarHeader => "block-scalar-header",
            Self::Alias => "alias",
            Self::Scalar => "scalar",
            Self::SingleQuoted => "single-quoted-scalar",
            Self::DoubleQuoted => "double-quoted-scalar",
            Self::Directive => "directive-line",
            Self::ByteOrderMark => "byte-order-mark",
            Self::DocMode => "doc-mode",
            Self::FlowErrorEnd => "flow-error-end",
        }
    }

    fn of(lexeme: &str) -> Option<Self> {
        Some(match lexeme {
            lexer::BOM => Self::ByteOrderMark,
            lexer::DOCUMENT => Self::DocMode,
            lexer::FLOW_END => Self::FlowErrorEnd,
            lexer::SCALAR => Self::Scalar,
            "---" => Self::DocStart,
            "..." => Self::DocEnd,
            "" | "\n" | "\r\n" => Self::Newline,
            "-" => Self::SeqItem,
            "?" => Self::ExplicitKey,
            ":" => Self::MapValue,
            "{" => Self::FlowMapStart,
            "}" => Self::FlowMapEnd,
            "[" => Self::FlowSeqStart,
            "]" => Self::FlowSeqEnd,
            "," => Self::Comma,
            _ => match lexeme.as_bytes()[0] {
                b' ' | b'\t' => Self::Space,
                b'#' => Self::Comment,
                b'%' => Self::Directive,
                b'*' => Self::Alias,
                b'&' => Self::Anchor,
                b'!' => Self::Tag,
                b'\'' => Self::SingleQuoted,
                b'"' => Self::DoubleQuoted,
                b'|' | b'>' => Self::BlockScalarHeader,
                _ => return None,
            },
        })
    }

    fn is_empty(self) -> bool {
        matches!(self, Self::Space | Self::Comment | Self::Newline)
    }
}

/// A lexeme and where it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Token<'a> {
    pub kind: Kind,
    pub offset: usize,
    pub indent: usize,
    pub source: &'a str,
}

impl Token<'_> {
    pub fn end(&self) -> usize {
        self.offset + self.source.len()
    }
}

#[derive(Debug)]
pub struct SyntaxError<'a> {
    pub offset: usize,
    pub message: String,
    pub source: &'a str,
}

#[derive(Debug, Default)]
pub struct Item<'a> {
    pub start: Vec<Token<'a>>,
    pub explicit_key: bool,
    pub key: Option<Tree<'a>>,
    pub sep: Option<Vec<Token<'a>>>,
    pub value: Option<Tree<'a>>,
}

impl<'a> Item<'a> {
    fn starting(start: Vec<Token<'a>>) -> Self {
        Self { start, ..Self::default() }
    }

    fn keyed(start: Vec<Token<'a>>, key: Option<Tree<'a>>, sep: Vec<Token<'a>>) -> Self {
        Self { start, key, sep: Some(sep), ..Self::default() }
    }

    fn set_key(&mut self, key: Option<Tree<'a>>, sep: Vec<Token<'a>>) {
        self.key = key;
        self.sep = Some(sep);
    }

    /// The tokens the next one joins while the item has no value.
    fn tail(&mut self) -> &mut Vec<Token<'a>> {
        self.sep.as_mut().unwrap_or(&mut self.start)
    }
}

/// An alias, or a scalar in one of its flow styles.
#[derive(Debug)]
pub struct FlowScalar<'a> {
    pub token: Token<'a>,
    pub end: Option<Vec<Token<'a>>>,
}

#[derive(Debug)]
pub struct BlockScalar<'a> {
    pub offset: usize,
    pub indent: usize,
    pub header: Token<'a>,
    pub props: Vec<Result<Token<'a>, SyntaxError<'a>>>,
    pub source: &'a str,
}

/// A block map or sequence.
#[derive(Debug)]
pub struct Block<'a> {
    pub is_map: bool,
    pub offset: usize,
    pub indent: usize,
    pub items: Vec<Item<'a>>,
}

#[derive(Debug)]
pub struct Flow<'a> {
    pub offset: usize,
    pub indent: usize,
    pub start: Token<'a>,
    pub items: Vec<Item<'a>>,
    pub end: Vec<Token<'a>>,
}

#[derive(Debug)]
pub struct DocumentTree<'a> {
    pub offset: usize,
    pub start: Vec<Token<'a>>,
    pub value: Option<Box<Tree<'a>>>,
    pub end: Option<Vec<Token<'a>>>,
}

#[derive(Debug)]
pub enum Tree<'a> {
    Scalar(FlowScalar<'a>),
    BlockScalar(BlockScalar<'a>),
    Block(Block<'a>),
    Flow(Flow<'a>),
    Document(DocumentTree<'a>),
    DocEnd {
        token: Token<'a>,
        end: Option<Vec<Token<'a>>>,
    },
    Error(SyntaxError<'a>),
    /// A comment, a newline, a directive or white space between documents.
    Token(Token<'a>),
    TooDeep {
        offset: usize,
    },
}

impl<'a> Tree<'a> {
    /// Whether it is an alias, a scalar on a line, or a flow collection.
    fn is_flow(&self) -> bool {
        matches!(self, Self::Scalar(_) | Self::Flow(_))
    }

    fn indent(&self) -> usize {
        match self {
            Self::Block(block) => block.indent,
            Self::Flow(flow) => flow.indent,
            Self::BlockScalar(scalar) => scalar.indent,
            Self::Scalar(scalar) => scalar.token.indent,
            _ => 0,
        }
    }

    fn end_mut(&mut self) -> Option<&mut Vec<Token<'a>>> {
        match self {
            Self::Scalar(scalar) => scalar.end.as_mut(),
            Self::Flow(flow) => Some(&mut flow.end),
            _ => None,
        }
    }

    fn push_end(&mut self, token: Token<'a>) {
        match self {
            Self::Scalar(scalar) => scalar.end.get_or_insert_default().push(token),
            Self::Flow(flow) => flow.end.push(token),
            Self::Document(document) => document.end.get_or_insert_default().push(token),
            Self::DocEnd { end, .. } => end.get_or_insert_default().push(token),
            _ => {}
        }
    }

    /// The tokens before the value that comes next in this parent.
    fn previous_props(&mut self) -> Option<&mut Vec<Token<'a>>> {
        match self {
            Self::Document(document) => Some(&mut document.start),
            Self::Block(Block { is_map, items, .. }) => items.last_mut().map(|item| if *is_map { item.tail() } else { &mut item.start }),
            _ => None,
        }
    }
}

fn includes(tokens: &[Token], kind: Kind) -> bool {
    tokens.iter().any(|token| token.kind == kind)
}

fn all_empty(tokens: &[Token]) -> bool {
    tokens.iter().all(|token| token.kind.is_empty())
}

/// Takes the tokens that belong to the first key of a map from the end of `props`.
fn take_first_key_props<'a>(props: &mut Vec<Token<'a>>) -> Vec<Token<'a>> {
    let before = [Kind::DocStart, Kind::ExplicitKey, Kind::MapValue, Kind::SeqItem, Kind::Newline];
    let mut start = props.iter().rposition(|token| before.contains(&token.kind)).map_or(0, |index| index + 1);
    while props.get(start).is_some_and(|token| token.kind == Kind::Space) {
        start += 1;
    }
    props.split_off(start)
}

/// An item of a flow sequence without `:` was read as a key; it is a value.
fn fix_flow_sequence(flow: &mut Flow) {
    if flow.start.kind != Kind::FlowSeqStart {
        return;
    }
    for item in &mut flow.items {
        let is_value = |sep: &mut Vec<Token>| item.value.is_none() && !includes(&item.start, Kind::ExplicitKey) && !includes(sep, Kind::MapValue);
        let Some(sep) = item.sep.take_if(is_value) else { continue };
        item.value = item.key.take();
        match &mut item.value {
            Some(Tree::Scalar(scalar)) => scalar.end.get_or_insert_default().extend(sep),
            Some(Tree::Flow(flow)) => flow.end.extend(sep),
            _ => item.start.extend(sep),
        }
    }
}

#[derive(Default)]
struct Parser<'a> {
    /// Space and sequence indicators count as indentation.
    at_new_line: bool,
    /// The next lexeme is a scalar.
    at_scalar: bool,
    indent: usize,
    offset: usize,
    /// On the line of a block map key.
    on_key_line: bool,
    /// The collections being built, the innermost last.
    stack: Vec<Tree<'a>>,
    token: Option<Token<'a>>,
    out: Vec<Tree<'a>>,
}

/// The documents of `text` and what stands between them.
pub fn parse(text: &str) -> Vec<Tree<'_>> {
    let mut parser = Parser { at_new_line: true, ..Parser::default() };
    for lexeme in lexer::lex(text) {
        parser.next(lexeme);
        if parser.stack.len() > MAX_DEPTH {
            return vec![Tree::TooDeep { offset: parser.offset }];
        }
    }
    while !parser.stack.is_empty() {
        parser.pop();
    }
    parser.out
}

impl<'a> Parser<'a> {
    fn next(&mut self, source: &'a str) {
        let at = |parser: &Self, kind| Token { kind, offset: parser.offset, indent: parser.indent, source };
        if self.at_scalar {
            self.at_scalar = false;
            self.step(at(self, Kind::Scalar));
            self.offset += source.len();
            return;
        }
        let Some(kind) = Kind::of(source) else {
            self.pop_error(format!("Not a YAML token: {source}"), source);
            self.offset += source.len();
            return;
        };
        if kind == Kind::Scalar {
            self.at_new_line = false;
            self.at_scalar = true;
            return;
        }
        self.step(at(self, kind));
        match kind {
            Kind::Newline => {
                self.at_new_line = true;
                self.indent = 0;
            }
            Kind::Space => {
                if self.at_new_line && source.starts_with(' ') {
                    self.indent += source.len();
                }
            }
            Kind::ExplicitKey | Kind::MapValue | Kind::SeqItem => {
                if self.at_new_line {
                    self.indent += source.len();
                }
            }
            // Marks of the lexer, which are not in the text.
            Kind::DocMode | Kind::FlowErrorEnd => return,
            _ => self.at_new_line = false,
        }
        self.offset += source.len();
    }

    fn step(&mut self, token: Token<'a>) {
        self.token = Some(token);
        if token.kind == Kind::DocEnd && !matches!(self.stack.last(), Some(Tree::DocEnd { .. })) {
            while !self.stack.is_empty() {
                self.pop();
            }
            self.stack.push(Tree::DocEnd { token, end: None });
            return;
        }
        // Each call that returns true closed the innermost collection, and its parent gets the token.
        while match self.stack.last() {
            None => self.stream(token),
            Some(Tree::Document(_)) => self.document(token),
            Some(Tree::Scalar(_)) => self.scalar(token),
            Some(Tree::BlockScalar(_)) => self.block_scalar(token),
            Some(Tree::Block(block)) if block.is_map => self.block_map(token),
            Some(Tree::Block(_)) => self.block_sequence(token),
            Some(Tree::Flow(_)) => self.flow_collection(token),
            Some(Tree::DocEnd { .. }) => self.document_end(token),
            Some(Tree::Error(_) | Tree::Token(_) | Tree::TooDeep { .. }) => {
                self.pop();
                false
            }
        } {}
    }

    fn pop(&mut self) {
        if let Some(tree) = self.stack.pop() {
            self.place(tree);
        }
    }

    fn pop_error(&mut self, message: String, source: &'a str) {
        self.place(Tree::Error(SyntaxError { offset: self.offset, message, source }));
    }

    /// Puts a finished part into the innermost collection.
    fn place(&mut self, mut tree: Tree<'a>) {
        let Some(top) = self.stack.last_mut() else {
            self.out.push(tree);
            return;
        };
        match &mut tree {
            // Block scalars use the indent of their parent, not of their header.
            Tree::BlockScalar(scalar) => scalar.indent = top.indent(),
            Tree::Flow(flow) => {
                if matches!(top, Tree::Document(_)) {
                    flow.indent = 0;
                }
                fix_flow_sequence(flow);
            }
            _ => {}
        }
        match top {
            Tree::Document(document) => {
                let rest = take_empty_last_item(&mut tree);
                document.value = Some(Box::new(tree));
                if rest.is_some() {
                    document.end = rest;
                }
            }
            Tree::BlockScalar(scalar) => {
                if let Tree::Error(error) = tree {
                    scalar.props.push(Err(error));
                }
            }
            Tree::Block(block) if block.is_map => {
                let Some(item) = block.items.last_mut() else { return };
                if item.value.is_some() {
                    block.items.push(Item::keyed(Vec::new(), Some(tree), Vec::new()));
                    self.on_key_line = true;
                } else if item.sep.is_some() {
                    let rest = take_empty_last_item(&mut tree);
                    item.value = Some(tree);
                    block.items.extend(rest.map(Item::starting));
                } else {
                    item.set_key(Some(tree), Vec::new());
                    self.on_key_line = !item.explicit_key;
                }
            }
            Tree::Block(block) => {
                let rest = take_empty_last_item(&mut tree);
                match block.items.last_mut() {
                    Some(item) if item.value.is_none() => item.value = Some(tree),
                    _ => block.items.push(Item { value: Some(tree), ..Item::default() }),
                }
                block.items.extend(rest.map(Item::starting));
            }
            Tree::Flow(flow) => match flow.items.last_mut() {
                Some(item) if item.value.is_none() && item.sep.is_some() => item.value = Some(tree),
                Some(item) if item.value.is_none() => item.set_key(Some(tree), Vec::new()),
                _ => flow.items.push(Item::keyed(Vec::new(), Some(tree), Vec::new())),
            },
            _ => {
                self.pop();
                self.place(tree);
            }
        }
    }

    fn stream(&mut self, token: Token<'a>) -> bool {
        match token.kind {
            Kind::Directive | Kind::ByteOrderMark | Kind::Space | Kind::Comment | Kind::Newline => self.out.push(Tree::Token(token)),
            Kind::DocMode | Kind::DocStart => {
                let start = if token.kind == Kind::DocStart { vec![token] } else { Vec::new() };
                self.stack.push(Tree::Document(DocumentTree { offset: self.offset, start, value: None, end: None }));
            }
            _ => self.out.push(self.unexpected(token, "stream")),
        }
        false
    }

    fn unexpected(&self, token: Token<'a>, place: &str) -> Tree<'a> {
        Tree::Error(SyntaxError { offset: self.offset, message: format!("Unexpected {} token in YAML {place}", token.kind.name()), source: token.source })
    }

    fn document(&mut self, token: Token<'a>) -> bool {
        let Some(Tree::Document(document)) = self.stack.last_mut() else { return false };
        if document.value.is_some() {
            return self.line_end(token);
        }
        match token.kind {
            Kind::DocStart if !all_empty(&document.start) => {
                self.pop();
                return true;
            }
            Kind::DocStart | Kind::Anchor | Kind::Tag | Kind::Space | Kind::Comment | Kind::Newline => document.start.push(token),
            _ => match self.start_block_value(token) {
                Some(value) => self.stack.push(value),
                None => self.out.push(self.unexpected(token, "document")),
            },
        }
        false
    }

    fn scalar(&mut self, token: Token<'a>) -> bool {
        if token.kind != Kind::MapValue {
            return self.line_end(token);
        }
        // The scalar is the first key of a map.
        let Some(Tree::Scalar(mut scalar)) = self.stack.pop() else { return false };
        let start = self.first_key_props();
        let mut sep = scalar.end.take().unwrap_or_default();
        sep.push(token);
        let (offset, indent) = (scalar.token.offset, scalar.token.indent);
        self.on_key_line = true;
        self.push_map(offset, indent, Item::keyed(start, Some(Tree::Scalar(scalar)), sep));
        false
    }

    fn first_key_props(&mut self) -> Vec<Token<'a>> {
        self.stack.last_mut().and_then(Tree::previous_props).map(take_first_key_props).unwrap_or_default()
    }

    fn push_map(&mut self, offset: usize, indent: usize, item: Item<'a>) {
        self.stack.push(Tree::Block(Block { is_map: true, offset, indent, items: vec![item] }));
    }

    fn block_scalar(&mut self, token: Token<'a>) -> bool {
        let Some(Tree::BlockScalar(scalar)) = self.stack.last_mut() else { return false };
        match token.kind {
            Kind::Space | Kind::Comment | Kind::Newline => {
                scalar.props.push(Ok(token));
                return false;
            }
            Kind::Scalar => {
                scalar.source = token.source;
                // The text includes the last newline.
                self.at_new_line = true;
                self.indent = 0;
                self.pop();
                false
            }
            _ => {
                self.pop();
                true
            }
        }
    }

    /// Adds white space or a comment after a finished value to the end of that value, when it belongs there.
    fn join_indented_comment(token: Token<'a>, block: &mut Block<'a>) -> bool {
        let is_indented = |item: &Item| {
            token.kind == Kind::Comment && token.indent > block.indent && item.start.iter().all(|t| matches!(t.kind, Kind::Newline | Kind::Space))
        };
        let count = block.items.len();
        if count < 2 || !is_indented(&block.items[count - 1]) {
            return false;
        }
        let Some(item) = block.items.pop() else { return false };
        match block.items.last_mut().and_then(|previous| previous.value.as_mut()).and_then(Tree::end_mut) {
            Some(end) => {
                end.extend(item.start);
                end.push(token);
                true
            }
            None => {
                block.items.push(item);
                false
            }
        }
    }

    fn newline_after_value(token: Token<'a>, block: &mut Block<'a>) {
        let value = block.items.last_mut().and_then(|item| item.value.as_mut());
        match value.and_then(Tree::end_mut) {
            Some(end) if end.last().is_some_and(|last| last.kind == Kind::Comment) => end.push(token),
            _ => block.items.push(Item::starting(vec![token])),
        }
    }

    fn block_map(&mut self, token: Token<'a>) -> bool {
        let Some(Tree::Block(map)) = self.stack.last_mut() else { return false };
        let Some(item) = map.items.last_mut() else { return false };
        let has_value = item.value.is_some();
        match token.kind {
            Kind::Newline => {
                self.on_key_line = false;
                if has_value {
                    Self::newline_after_value(token, map);
                } else {
                    item.tail().push(token);
                }
                return false;
            }
            Kind::Space | Kind::Comment => {
                if has_value {
                    map.items.push(Item::starting(vec![token]));
                } else if item.sep.is_some() || !Self::join_indented_comment(token, map) {
                    if let Some(item) = map.items.last_mut() {
                        item.tail().push(token);
                    }
                }
                return false;
            }
            _ => {}
        }
        if self.indent < map.indent {
            self.pop();
            return true;
        }
        let at_map_indent = !self.on_key_line && self.indent == map.indent;
        let at_next_item = at_map_indent && (item.sep.is_some() || item.explicit_key) && token.kind != Kind::SeqItem;
        // Tokens after an empty line that are not indented belong to the next item, not to this empty value.
        let mut start = Vec::new();
        if at_next_item
            && !has_value
            && let Some(sep) = &mut item.sep
        {
            let mut newlines = Vec::new();
            for (index, token) in sep.iter().enumerate() {
                match token.kind {
                    Kind::Newline => newlines.push(index),
                    Kind::Space => {}
                    Kind::Comment if token.indent <= map.indent => {}
                    _ => newlines.clear(),
                }
            }
            if let Some(second) = newlines.get(1) {
                start = sep.split_off(*second);
            }
        }
        match token.kind {
            Kind::Anchor | Kind::Tag => {
                if at_next_item || has_value {
                    start.push(token);
                    map.items.push(Item::starting(start));
                    self.on_key_line = true;
                } else {
                    item.tail().push(token);
                }
            }
            Kind::ExplicitKey => {
                if item.sep.is_none() && !item.explicit_key {
                    item.start.push(token);
                    item.explicit_key = true;
                } else if at_next_item || has_value {
                    start.push(token);
                    map.items.push(Item { start, explicit_key: true, ..Item::default() });
                } else {
                    self.push_map(self.offset, self.indent, Item { start: vec![token], explicit_key: true, ..Item::default() });
                }
                self.on_key_line = true;
            }
            Kind::MapValue => {
                self.on_key_line = true;
                self.map_value(token, start, at_next_item);
            }
            Kind::Alias | Kind::Scalar | Kind::SingleQuoted | Kind::DoubleQuoted => {
                let scalar = Tree::Scalar(FlowScalar { token, end: None });
                if at_next_item || has_value {
                    map.items.push(Item::keyed(start, Some(scalar), Vec::new()));
                    self.on_key_line = true;
                } else if item.sep.is_some() {
                    self.stack.push(scalar);
                } else {
                    item.set_key(Some(scalar), Vec::new());
                    self.on_key_line = true;
                }
            }
            _ => {
                let on_line_with_key = !item.explicit_key && item.sep.as_ref().is_some_and(|sep| !includes(sep, Kind::Newline));
                let Some(value) = self.start_block_value(token) else {
                    self.pop();
                    return true;
                };
                if matches!(&value, Tree::Block(block) if !block.is_map) {
                    if on_line_with_key {
                        self.pop_error("Unexpected block-seq-ind on same line with key".into(), token.source);
                        return false;
                    }
                } else if at_map_indent && let Some(Tree::Block(map)) = self.stack.last_mut() {
                    map.items.push(Item::starting(start));
                }
                self.stack.push(value);
            }
        }
        false
    }

    /// A `:` in a block map.
    fn map_value(&mut self, token: Token<'a>, start: Vec<Token<'a>>, at_next_item: bool) {
        let Some(Tree::Block(map)) = self.stack.last_mut() else { return };
        let Some(item) = map.items.last_mut() else { return };
        let has_value = item.value.is_some();
        let nested = if item.explicit_key {
            match &mut item.sep {
                None if includes(&item.start, Kind::Newline) => {
                    item.set_key(None, vec![token]);
                    return;
                }
                None => Item::keyed(take_first_key_props(&mut item.start), None, vec![token]),
                Some(_) if has_value => {
                    map.items.push(Item::keyed(Vec::new(), None, vec![token]));
                    return;
                }
                Some(sep) if includes(sep, Kind::MapValue) => Item::keyed(start, None, vec![token]),
                Some(sep) if item.key.as_ref().is_some_and(Tree::is_flow) && !includes(sep, Kind::Newline) => {
                    let start = take_first_key_props(&mut item.start);
                    let mut sep = item.sep.take().unwrap_or_default();
                    sep.push(token);
                    Item::keyed(start, item.key.take(), sep)
                }
                // `start` is empty, or this is not the next item after all.
                Some(sep) => {
                    sep.extend(start);
                    sep.push(token);
                    return;
                }
            }
        } else {
            match &mut item.sep {
                None => {
                    item.set_key(None, vec![token]);
                    return;
                }
                Some(_) if has_value || at_next_item => {
                    map.items.push(Item::keyed(start, None, vec![token]));
                    return;
                }
                Some(sep) if includes(sep, Kind::MapValue) => Item::keyed(Vec::new(), None, vec![token]),
                Some(sep) => {
                    sep.push(token);
                    return;
                }
            }
        };
        self.push_map(self.offset, self.indent, nested);
    }

    fn block_sequence(&mut self, token: Token<'a>) -> bool {
        let Some(Tree::Block(sequence)) = self.stack.last_mut() else { return false };
        let Some(item) = sequence.items.last_mut() else { return false };
        let has_value = item.value.is_some();
        match token.kind {
            Kind::Newline if has_value => {
                Self::newline_after_value(token, sequence);
                return false;
            }
            Kind::Newline => {
                item.start.push(token);
                return false;
            }
            Kind::Space | Kind::Comment => {
                if has_value {
                    sequence.items.push(Item::starting(vec![token]));
                } else if !Self::join_indented_comment(token, sequence)
                    && let Some(item) = sequence.items.last_mut()
                {
                    item.start.push(token);
                }
                return false;
            }
            Kind::Anchor | Kind::Tag if !has_value && self.indent > sequence.indent => {
                item.start.push(token);
                return false;
            }
            Kind::SeqItem if self.indent == sequence.indent => {
                if has_value || includes(&item.start, Kind::SeqItem) {
                    sequence.items.push(Item::starting(vec![token]));
                } else {
                    item.start.push(token);
                }
                return false;
            }
            _ => {}
        }
        if self.indent > sequence.indent
            && let Some(value) = self.start_block_value(token)
        {
            self.stack.push(value);
            return false;
        }
        self.pop();
        true
    }

    fn flow_collection(&mut self, token: Token<'a>) -> bool {
        if token.kind == Kind::FlowErrorEnd {
            loop {
                self.pop();
                if !matches!(self.stack.last(), Some(Tree::Flow(_))) {
                    return false;
                }
            }
        }
        let Some(Tree::Flow(flow)) = self.stack.last_mut() else { return false };
        if !flow.end.is_empty() {
            return self.after_flow_collection(token);
        }
        let open = flow.items.last_mut().filter(|item| item.value.is_none());
        match token.kind {
            Kind::Comma | Kind::ExplicitKey => match flow.items.last_mut().filter(|item| item.sep.is_none()) {
                Some(item) => item.start.push(token),
                None => flow.items.push(Item::starting(vec![token])),
            },
            Kind::MapValue => match open {
                None => flow.items.push(Item::keyed(Vec::new(), None, vec![token])),
                Some(Item { sep: Some(sep), .. }) => sep.push(token),
                Some(item) => item.set_key(None, vec![token]),
            },
            Kind::Space | Kind::Comment | Kind::Newline | Kind::Anchor | Kind::Tag => match open {
                None => flow.items.push(Item::starting(vec![token])),
                Some(item) => item.tail().push(token),
            },
            Kind::Alias | Kind::Scalar | Kind::SingleQuoted | Kind::DoubleQuoted => {
                let scalar = Tree::Scalar(FlowScalar { token, end: None });
                match open {
                    None => flow.items.push(Item::keyed(Vec::new(), Some(scalar), Vec::new())),
                    Some(item) if item.sep.is_some() => self.stack.push(scalar),
                    Some(item) => item.set_key(Some(scalar), Vec::new()),
                }
            }
            Kind::FlowMapEnd | Kind::FlowSeqEnd => flow.end.push(token),
            _ => match self.start_block_value(token) {
                Some(value) => self.stack.push(value),
                None => {
                    self.pop();
                    return true;
                }
            },
        }
        false
    }

    fn after_flow_collection(&mut self, token: Token<'a>) -> bool {
        let count = self.stack.len();
        let Some(Tree::Flow(flow)) = self.stack.last() else { return false };
        let parent = count.checked_sub(2).and_then(|index| self.stack.get(index));
        let ends = match parent {
            Some(Tree::Block(block)) if block.is_map => match token.kind {
                Kind::MapValue => block.indent == flow.indent,
                Kind::Newline => block.items.last().is_some_and(|item| item.sep.is_none()),
                _ => false,
            },
            _ => false,
        };
        if ends {
            self.pop();
            return true;
        }
        if token.kind != Kind::MapValue || matches!(parent, Some(Tree::Flow(_))) {
            return self.line_end(token);
        }
        // The collection is the first key of a map.
        let Some(Tree::Flow(mut flow)) = self.stack.pop() else { return false };
        let start = self.first_key_props();
        fix_flow_sequence(&mut flow);
        let mut sep = flow.end.split_off(1);
        sep.push(token);
        self.on_key_line = true;
        self.push_map(flow.offset, flow.indent, Item::keyed(start, Some(Tree::Flow(flow)), sep));
        false
    }

    /// The value `token` starts in the innermost collection.
    fn start_block_value(&mut self, token: Token<'a>) -> Option<Tree<'a>> {
        let (offset, indent) = (self.offset, self.indent);
        let block = |is_map, item| Tree::Block(Block { is_map, offset, indent, items: vec![item] });
        Some(match token.kind {
            Kind::Alias | Kind::Scalar | Kind::SingleQuoted | Kind::DoubleQuoted => Tree::Scalar(FlowScalar { token, end: None }),
            Kind::BlockScalarHeader => Tree::BlockScalar(BlockScalar { offset, indent, header: token, props: Vec::new(), source: "" }),
            Kind::FlowMapStart | Kind::FlowSeqStart => Tree::Flow(Flow { offset, indent, start: token, items: Vec::new(), end: Vec::new() }),
            Kind::SeqItem => block(false, Item::starting(vec![token])),
            Kind::ExplicitKey => {
                self.on_key_line = true;
                let mut start = self.first_key_props();
                start.push(token);
                block(true, Item { start, explicit_key: true, ..Item::default() })
            }
            Kind::MapValue => {
                self.on_key_line = true;
                block(true, Item::keyed(self.first_key_props(), None, vec![token]))
            }
            _ => return None,
        })
    }

    fn document_end(&mut self, token: Token<'a>) -> bool {
        if token.kind != Kind::DocMode {
            if let Some(end) = self.stack.last_mut() {
                end.push_end(token);
            }
            if token.kind == Kind::Newline {
                self.pop();
            }
        }
        false
    }

    /// A token after a finished value.
    fn line_end(&mut self, token: Token<'a>) -> bool {
        match token.kind {
            Kind::Comma | Kind::DocStart | Kind::DocEnd | Kind::FlowSeqEnd | Kind::FlowMapEnd | Kind::MapValue => {
                self.pop();
                return true;
            }
            Kind::Newline => self.on_key_line = false,
            _ => {}
        }
        // Anything but white space and comments is an error, which the next step reports.
        if let Some(value) = self.stack.last_mut() {
            value.push_end(token);
        }
        if token.kind == Kind::Newline {
            self.pop();
        }
        false
    }
}

/// Takes the last item from a block that has only white space and comments in it: they belong after the block.
fn take_empty_last_item<'a>(tree: &mut Tree<'a>) -> Option<Vec<Token<'a>>> {
    let Tree::Block(block) = tree else { return None };
    let last = block.items.last()?;
    let belongs_after = last.sep.is_none()
        && last.value.is_none()
        && !last.start.is_empty()
        && all_empty(&last.start)
        && (block.indent == 0 || last.start.iter().all(|token| token.kind != Kind::Comment || token.indent < block.indent));
    if !belongs_after {
        return None;
    }
    block.items.pop().map(|item| item.start)
}
