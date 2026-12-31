// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Makes documents from the syntax tree: resolves scalars, tags and anchors, and reports what is not valid.

use super::node::{Content, Document, Node, NumberFormat, Pair, Scalar, ScalarValue, Style};
use super::parser::{Block, BlockScalar, DocumentTree, Flow, FlowScalar, Item, Kind, SyntaxError, Token, Tree};
use super::{Error, scalar};
use knox_util::js;

const DEFAULT_PREFIX: &str = "tag:yaml.org,2002:";

/// Where an error is: a range, or one character.
#[derive(Clone, Copy)]
pub enum At {
    Range(usize, usize),
    Point(usize),
}

impl From<usize> for At {
    fn from(offset: usize) -> Self {
        Self::Point(offset)
    }
}

impl From<&Token<'_>> for At {
    fn from(token: &Token) -> Self {
        Self::Range(token.offset, token.end())
    }
}

impl From<&Node> for At {
    fn from(node: &Node) -> Self {
        Self::Range(node.range[0], node.range[1])
    }
}

impl From<&SyntaxError<'_>> for At {
    fn from(error: &SyntaxError) -> Self {
        Self::Range(error.offset, error.offset + error.source.len())
    }
}

impl From<&Tree<'_>> for At {
    fn from(tree: &Tree) -> Self {
        match tree {
            Tree::Scalar(scalar) => (&scalar.token).into(),
            Tree::BlockScalar(scalar) => Self::Range(scalar.offset, scalar.offset + scalar.source.len()),
            Tree::Block(block) => block.offset.into(),
            Tree::Flow(flow) => flow.offset.into(),
            Tree::Document(document) => document.offset.into(),
            Tree::DocEnd { token, .. } | Tree::Token(token) => token.into(),
            Tree::Error(error) => error.into(),
            Tree::TooDeep { offset } => (*offset).into(),
        }
    }
}

/// What the tokens before a node say about it.
struct Props<'a> {
    comma: Option<Token<'a>>,
    found: Option<Token<'a>>,
    space_before: bool,
    comment: String,
    has_newline: bool,
    anchor: Option<Token<'a>>,
    tag: Option<Token<'a>>,
    newline_after_prop: Option<Token<'a>>,
    end: usize,
    start: usize,
}

struct PropsContext<'p> {
    flow: Option<&'p str>,
    indicator: Kind,
    next: Option<Next>,
    offset: usize,
    parent_indent: usize,
    start_on_newline: bool,
}

/// The token or value after the tokens.
#[derive(Clone, Copy)]
struct Next {
    offset: usize,
    is_block: bool,
    is_flow: bool,
    /// White space, a comma or an empty scalar, before which a tag or an anchor may end.
    separates: bool,
}

impl From<&Tree<'_>> for Next {
    fn from(tree: &Tree) -> Self {
        let (offset, separates) = match tree {
            Tree::Scalar(scalar) => (scalar.token.offset, scalar.token.kind == Kind::Scalar && scalar.token.source.is_empty()),
            Tree::BlockScalar(scalar) => (scalar.offset, false),
            Tree::Block(block) => (block.offset, false),
            Tree::Flow(flow) => (flow.offset, false),
            Tree::Error(error) => (error.offset, false),
            _ => (0, false),
        };
        Self { offset, is_block: matches!(tree, Tree::Block(_)), is_flow: matches!(tree, Tree::Flow(_)), separates }
    }
}

impl From<&Token<'_>> for Next {
    fn from(token: &Token) -> Self {
        let separates = matches!(token.kind, Kind::Space | Kind::Newline | Kind::Comma);
        Self { offset: token.offset, is_block: false, is_flow: false, separates }
    }
}

const SEPARATE_TAGS: &str = "Tags and anchors must be separated from the next token by white space";
const SEPARATE_COMMENTS: &str = "Comments must be separated from other tokens by white space characters";
const TABS: &str = "Tabs are not allowed as indentation";
const SAME_COLUMN: &str = "All mapping items must start at the same column";
const BLOCK_IN_FLOW: &str = "Block collections are not allowed within flow collections";

fn comment_text<'a>(token: &Token<'a>) -> &'a str {
    match &token.source[1..] {
        "" => " ",
        text => text,
    }
}

fn join_comment(comment: &mut Option<String>, more: &str) {
    match comment {
        Some(comment) => {
            comment.push('\n');
            comment.push_str(more);
        }
        None => *comment = Some(more.to_string()),
    }
}

/// The %TAG and %YAML lines before a document.
#[derive(Clone)]
struct Directives {
    tags: Vec<(String, String)>,
    version: Option<String>,
}

impl Default for Directives {
    fn default() -> Self {
        Self { tags: vec![("!!".into(), DEFAULT_PREFIX.into())], version: None }
    }
}

#[derive(Default)]
struct Composer<'a> {
    directives: Directives,
    at_directives: bool,
    /// The comments, empty lines and directives before the next document.
    prelude: Vec<&'a str>,
    errors: Vec<Error>,
    warnings: Vec<Error>,
    at_root: bool,
    documents: Vec<Document>,
}

/// The documents of a text; one empty document for a text without any.
pub fn compose(trees: Vec<Tree>, length: usize) -> Vec<Document> {
    let mut composer = Composer::default();
    for tree in &trees {
        composer.next(tree);
    }
    if composer.documents.is_empty() {
        if composer.at_directives {
            composer.error(length, "Missing directives-end indicator line");
        }
        let document = Document { range: [0, length, length], ..composer.new_document() };
        composer.decorate_new(document);
    } else {
        composer.decorate_last();
    }
    composer.documents
}

impl<'a> Composer<'a> {
    fn error(&mut self, at: impl Into<At>, message: impl Into<String>) {
        self.errors.push(Error::new(at.into(), message));
    }

    fn warning(&mut self, at: impl Into<At>, message: impl Into<String>) {
        self.warnings.push(Error::new(at.into(), message));
    }

    fn new_document(&self) -> Document {
        Document { tags: self.directives.tags.clone(), version: self.directives.version.clone(), ..Document::default() }
    }

    fn next(&mut self, tree: &Tree<'a>) {
        match tree {
            Tree::Token(token) => match token.kind {
                Kind::Directive => {
                    self.directive(token);
                    self.prelude.push(token.source);
                    self.at_directives = true;
                }
                Kind::Comment | Kind::Newline => self.prelude.push(token.source),
                _ => {}
            },
            Tree::Document(document) => {
                let composed = self.document(document);
                if self.at_directives && !composed.doc_start {
                    self.error(tree, "Missing directives-end/doc-start indicator line");
                }
                self.decorate_new(composed);
                self.at_directives = false;
            }
            Tree::Error(error) => {
                let message = if error.source.is_empty() { error.message.clone() } else { format!("{}: {}", error.message, scalar::json_string(error.source)) };
                let error = Error::new(error.into(), message);
                match self.documents.last_mut() {
                    Some(document) if !self.at_directives => document.errors.push(error),
                    _ => self.errors.push(error),
                }
            }
            Tree::DocEnd { token, end } => {
                if self.documents.is_empty() {
                    self.error(token, "Unexpected doc-end without preceding document");
                    return;
                }
                let (comment, offset) = self.resolve_end(end.as_deref().unwrap_or_default(), token.end(), true);
                self.decorate_last();
                if let Some(document) = self.documents.last_mut() {
                    document.doc_end = true;
                    document.range[2] = offset;
                    if let Some(comment) = comment {
                        join_comment(&mut document.comment, &comment);
                    }
                }
            }
            Tree::TooDeep { offset } => self.error(*offset, format!("Collections are nested more than {} levels deep", super::parser::MAX_DEPTH)),
            Tree::Scalar(_) | Tree::BlockScalar(_) | Tree::Block(_) | Tree::Flow(_) => self.error(tree, "Unsupported token"),
        }
    }

    fn directive(&mut self, token: &Token<'a>) {
        let line = js::trim(token.source);
        let mut parts = line.split([' ', '\t']).filter(|part| !part.is_empty());
        let name = parts.next().unwrap_or_default();
        let parts: Vec<&str> = parts.collect();
        match name {
            "%TAG" => {
                if parts.len() != 2 {
                    self.error(token, "%TAG directive should contain exactly two parts");
                }
                if let [handle, prefix, ..] = parts[..] {
                    match self.directives.tags.iter_mut().find(|(known, _)| known == handle) {
                        Some(tag) => tag.1 = prefix.to_string(),
                        None => self.directives.tags.push((handle.to_string(), prefix.to_string())),
                    }
                }
            }
            "%YAML" => match parts[..] {
                [version @ ("1.1" | "1.2")] => self.directives.version = Some(version.to_string()),
                [version] => {
                    self.directives.version.get_or_insert_with(|| "1.2".into());
                    let at = At::Range(token.offset + 6, token.end());
                    let message = format!("Unsupported YAML version {version}");
                    let is_number = version.split_once('.').is_some_and(|(major, minor)| scalar::is_digits(major) && scalar::is_digits(minor));
                    if is_number { self.warning(at, message) } else { self.error(at, message) }
                }
                _ => self.error(token, "%YAML directive should contain exactly one part"),
            },
            _ => self.warning(token, format!("Unknown directive {name}")),
        }
    }

    /// The comment of the prelude, and whether an empty line follows it.
    fn take_prelude(&mut self) -> (Option<String>, bool) {
        let mut comment = String::new();
        let mut at_comment = false;
        let mut after_empty_line = false;
        let prelude = std::mem::take(&mut self.prelude);
        let mut index = 0;
        while let Some(source) = prelude.get(index) {
            match source.as_bytes().first() {
                Some(b'#') => {
                    if !comment.is_empty() {
                        comment.push_str(if after_empty_line { "\n\n" } else { "\n" });
                    }
                    comment.push_str(if source.len() > 1 { &source[1..] } else { " " });
                    at_comment = true;
                    after_empty_line = false;
                }
                Some(b'%') => {
                    if !prelude.get(index + 1).is_some_and(|next| next.starts_with('#')) {
                        index += 1;
                    }
                    at_comment = false;
                }
                _ => {
                    after_empty_line |= !at_comment;
                    at_comment = false;
                }
            }
            index += 1;
        }
        ((!comment.is_empty()).then_some(comment), after_empty_line)
    }

    /// Adds the comments before a document to it, and the document to the list.
    fn decorate_new(&mut self, mut document: Document) {
        let (comment, after_empty_line) = self.take_prelude();
        if let Some(comment) = comment {
            let put_first = |target: &mut Option<String>| {
                *target = Some(match target.take() {
                    Some(old) => format!("{comment}\n{old}"),
                    None => comment.clone(),
                });
            };
            match &mut document.contents {
                Some(node) if !after_empty_line && !document.doc_start => match &mut node.content {
                    Content::Map { pairs, flow: false } if !pairs.is_empty() => put_first(&mut pairs[0].key.comment_before),
                    Content::Seq { items, flow: false } if !items.is_empty() => put_first(&mut items[0].comment_before),
                    _ => put_first(&mut node.comment_before),
                },
                _ => document.comment_before = Some(comment),
            }
        }
        document.errors = std::mem::take(&mut self.errors);
        document.warnings = std::mem::take(&mut self.warnings);
        self.documents.push(document);
        // Directives count for one document.
        self.directives = Directives::default();
    }

    /// Adds the comments and errors after a document to it.
    fn decorate_last(&mut self) {
        let (comment, _) = self.take_prelude();
        let (errors, warnings) = (std::mem::take(&mut self.errors), std::mem::take(&mut self.warnings));
        if let Some(document) = self.documents.last_mut() {
            if let Some(comment) = comment {
                join_comment(&mut document.comment, &comment);
            }
            document.errors.extend(errors);
            document.warnings.extend(warnings);
        }
    }

    fn document(&mut self, tree: &DocumentTree<'a>) -> Document {
        self.at_root = true;
        let mut document = self.new_document();
        let end = tree.end.as_deref().unwrap_or_default();
        let next = tree.value.as_deref().map(Next::from).or_else(|| end.first().map(Next::from));
        let context = PropsContext { flow: None, indicator: Kind::DocStart, next, offset: tree.offset, parent_indent: 0, start_on_newline: true };
        let props = self.props(&tree.start, context);
        if props.found.is_some() {
            document.doc_start = true;
            if matches!(tree.value.as_deref(), Some(Tree::Block(_))) && !props.has_newline {
                self.error(props.end, "Block collection cannot start on same line with directives-end marker");
            }
        }
        let contents = match &tree.value {
            Some(value) => self.node(value, &props),
            None => self.empty_node(props.end, &tree.start, &props),
        };
        let content_end = contents.range[2];
        let (comment, offset) = self.resolve_end(end, content_end, false);
        document.comment = comment;
        document.contents = Some(contents);
        document.range = [tree.offset, content_end, offset];
        document
    }

    /// The comment in the tokens after a node, and where they end.
    fn resolve_end(&mut self, tokens: &[Token], mut offset: usize, needs_space: bool) -> (Option<String>, usize) {
        let mut comment = String::new();
        let mut has_space = false;
        let mut separator = String::new();
        for token in tokens {
            match token.kind {
                Kind::Space => has_space = true,
                Kind::Comment => {
                    if needs_space && !has_space {
                        self.error(token, SEPARATE_COMMENTS);
                    }
                    if !comment.is_empty() {
                        comment.push_str(&separator);
                    }
                    comment.push_str(comment_text(token));
                    separator.clear();
                }
                Kind::Newline => {
                    if !comment.is_empty() {
                        separator.push_str(token.source);
                    }
                    has_space = true;
                }
                kind => self.error(token, format!("Unexpected {} at node end", kind.name())),
            }
            offset += token.source.len();
        }
        ((!comment.is_empty()).then_some(comment), offset)
    }

    fn props(&mut self, tokens: &[Token<'a>], context: PropsContext) -> Props<'a> {
        let PropsContext { flow, indicator, next, offset, parent_indent, start_on_newline } = context;
        let mut at_newline = start_on_newline;
        let mut has_space = start_on_newline;
        let mut comment_separator = String::new();
        let mut needs_space = false;
        let mut tab: Option<&Token> = None;
        let mut start = None;
        let mut props = Props {
            comma: None,
            found: None,
            space_before: false,
            comment: String::new(),
            has_newline: false,
            anchor: None,
            tag: None,
            newline_after_prop: None,
            end: tokens.last().map_or(offset, Token::end),
            start: 0,
        };
        for token in tokens {
            if needs_space {
                if !Next::from(token).separates {
                    self.error(token.offset, SEPARATE_TAGS);
                }
                needs_space = false;
            }
            if let Some(tab) = tab.take()
                && at_newline
                && !matches!(token.kind, Kind::Comment | Kind::Newline)
            {
                self.error(tab, TABS);
            }
            match token.kind {
                Kind::Space => {
                    // At the start of a document tabs may be white space, and in a flow collection only the parser looks at indentation.
                    let may_indent = flow.is_none() && (indicator != Kind::DocStart || !next.is_some_and(|next| next.is_flow));
                    if may_indent && token.source.contains('\t') {
                        tab = Some(token);
                    }
                    has_space = true;
                }
                Kind::Comment => {
                    if !has_space {
                        self.error(token, SEPARATE_COMMENTS);
                    }
                    if !props.comment.is_empty() {
                        props.comment.push_str(&comment_separator);
                    }
                    props.comment.push_str(comment_text(token));
                    comment_separator.clear();
                    at_newline = false;
                }
                Kind::Newline => {
                    if !at_newline {
                        comment_separator.push_str(token.source);
                    } else if !props.comment.is_empty() {
                        props.comment.push_str(token.source);
                    } else if props.found.is_none() || indicator != Kind::SeqItem {
                        props.space_before = true;
                    }
                    at_newline = true;
                    props.has_newline = true;
                    if props.anchor.is_some() || props.tag.is_some() {
                        props.newline_after_prop = Some(*token);
                    }
                    has_space = true;
                }
                Kind::Anchor | Kind::Tag => {
                    if token.kind == Kind::Anchor {
                        if props.anchor.is_some() {
                            self.error(token, "A node can have at most one anchor");
                        }
                        if token.source.ends_with(':') {
                            self.warning(token.end() - 1, "Anchor ending in : is ambiguous");
                        }
                        props.anchor = Some(*token);
                    } else {
                        if props.tag.is_some() {
                            self.error(token, "A node can have at most one tag");
                        }
                        props.tag = Some(*token);
                    }
                    start.get_or_insert(token.offset);
                    at_newline = false;
                    has_space = false;
                    needs_space = true;
                }
                kind if kind == indicator => {
                    if props.anchor.is_some() || props.tag.is_some() {
                        self.error(token, format!("Anchors and tags must be after the {} indicator", token.source));
                    }
                    if props.found.is_some() {
                        self.error(token, format!("Unexpected {} in {}", token.source, flow.unwrap_or("collection")));
                    }
                    props.found = Some(*token);
                    at_newline = matches!(indicator, Kind::SeqItem | Kind::ExplicitKey);
                    has_space = false;
                }
                Kind::Comma if flow.is_some() => {
                    if props.comma.is_some() {
                        self.error(token, format!("Unexpected , in {}", flow.unwrap_or_default()));
                    }
                    props.comma = Some(*token);
                    at_newline = false;
                    has_space = false;
                }
                kind => {
                    self.error(token, format!("Unexpected {} token", kind.name()));
                    at_newline = false;
                    has_space = false;
                }
            }
        }
        if let Some(next) = next
            && needs_space
            && !next.separates
        {
            self.error(next.offset, SEPARATE_TAGS);
        }
        if let Some(tab) = tab
            && ((at_newline && tab.indent <= parent_indent) || next.is_some_and(|next| next.is_block))
        {
            self.error(tab, TABS);
        }
        props.start = start.unwrap_or(props.end);
        props
    }

    fn node(&mut self, tree: &Tree<'a>, props: &Props<'a>) -> Node {
        let mut node = match tree {
            Tree::Scalar(scalar) if scalar.token.kind == Kind::Alias => {
                let node = self.alias(scalar);
                if props.anchor.is_some() || props.tag.is_some() {
                    self.error(tree, "An alias node must not specify any properties");
                }
                node
            }
            Tree::Scalar(scalar) => {
                let (value, style) = self.flow_value(scalar);
                let end = scalar.token.end();
                let (comment, comment_end) = self.resolve_end(scalar.end.as_deref().unwrap_or_default(), end, true);
                let node = self.scalar(value, Some(style), props.tag, &(&scalar.token).into());
                Node { comment, range: [scalar.token.offset, end, comment_end], ..node }
            }
            Tree::BlockScalar(scalar) => self.block_scalar(scalar, props),
            Tree::Block(block) => {
                let tag = self.collection_tag(props, block.is_map);
                let last_prop = props.anchor.iter().chain(&props.tag).max_by_key(|token| token.offset);
                if let Some(last) = last_prop
                    && !block.is_map
                    && props.newline_after_prop.is_none_or(|newline| newline.offset < last.offset)
                {
                    self.error(last, "Missing newline after block sequence props");
                }
                let node = if block.is_map { self.block_map(block) } else { self.block_sequence(block) };
                Node { tag, ..node }
            }
            Tree::Flow(flow) => {
                let tag = self.collection_tag(props, flow.start.kind == Kind::FlowMapStart);
                Node { tag, ..self.flow_collection(flow) }
            }
            Tree::Error(error) => {
                self.error(error, error.message.clone());
                self.empty_node(error.offset, &[], props)
            }
            _ => {
                self.error(tree, "Unsupported token");
                self.empty_node(0, &[], props)
            }
        };
        if !matches!(node.content, Content::Alias(_)) {
            self.set_anchor(&mut node, props);
        }
        node.space_before |= props.space_before;
        if !props.comment.is_empty() {
            if matches!(tree, Tree::Scalar(scalar) if scalar.token.kind == Kind::Scalar && scalar.token.source.is_empty()) {
                node.comment = Some(props.comment.clone());
            } else {
                node.comment_before = Some(props.comment.clone());
            }
        }
        node
    }

    fn set_anchor(&mut self, node: &mut Node, props: &Props) {
        if let Some(anchor) = &props.anchor {
            if anchor.source.len() == 1 {
                self.error(anchor, "Anchor cannot be an empty string");
            }
            node.anchor = Some(anchor.source[1..].to_string());
        }
    }

    /// The node for a value that is not there. It lies after the last token that is not empty.
    fn empty_node(&mut self, mut offset: usize, before: &[Token], props: &Props<'a>) -> Node {
        for (index, token) in before.iter().enumerate().rev() {
            if matches!(token.kind, Kind::Space | Kind::Comment | Kind::Newline) {
                offset -= token.source.len();
                continue;
            }
            offset += before[index + 1..].iter().take_while(|token| token.kind == Kind::Space).map(|token| token.source.len()).sum::<usize>();
            break;
        }
        let node = self.scalar(String::new(), Some(Style::Plain), props.tag, &offset.into());
        let mut node = Node { space_before: props.space_before, range: [offset; 3], ..node };
        self.set_anchor(&mut node, props);
        if !props.comment.is_empty() {
            node.comment = Some(props.comment.clone());
            node.range[2] = props.end;
        }
        node
    }

    fn alias(&mut self, scalar: &FlowScalar) -> Node {
        let Token { offset, source, .. } = scalar.token;
        let name = source[1..].to_string();
        if name.is_empty() {
            self.error(offset, "Alias cannot be an empty string");
        }
        if name.ends_with(':') {
            self.warning(offset + source.len() - 1, "Alias ending in : is ambiguous");
        }
        let end = scalar.token.end();
        let (comment, comment_end) = self.resolve_end(scalar.end.as_deref().unwrap_or_default(), end, true);
        Node { comment, range: [offset, end, comment_end], ..Node::new(Content::Alias(name)) }
    }

    fn flow_value(&mut self, scalar: &FlowScalar) -> (String, Style) {
        let Token { kind, offset, source, .. } = scalar.token;
        let mut errors = Vec::new();
        let (value, style) = match kind {
            Kind::SingleQuoted => (scalar::single_quoted(source, &mut errors), Style::SingleQuoted),
            Kind::DoubleQuoted => (scalar::double_quoted(source, &mut errors), Style::DoubleQuoted),
            _ => (scalar::plain(source, &mut errors), Style::Plain),
        };
        for (at, message) in errors {
            self.error(offset + at, message);
        }
        (value, style)
    }

    /// The value of a scalar with its tag, or with the type its text has.
    fn scalar(&mut self, text: String, style: Option<Style>, tag: Option<Token<'a>>, at: &At) -> Node {
        let tag_name = tag.and_then(|tag| self.tag_name(&tag));
        let value = match &tag_name {
            Some(name) => self.tagged(&text, name, tag.map_or(*at, |tag| (&tag).into())),
            None if style == Some(Style::Plain) => ScalarValue::of_plain(&text),
            None => ScalarValue::String(text.clone()),
        };
        Node { tag: tag_name, ..Node::new(Content::Scalar(Scalar { value, source: Some(text), style })) }
    }

    fn tagged(&mut self, text: &str, tag: &str, at: At) -> ScalarValue {
        let plain = ScalarValue::of_plain(text);
        let matches = match (tag.strip_prefix(DEFAULT_PREFIX), &plain) {
            (_, _) if tag == "!" => false,
            (Some("str"), _) => false,
            (Some("null"), ScalarValue::Null) | (Some("bool"), ScalarValue::Bool(_)) => true,
            (Some("int"), ScalarValue::Number { format: NumberFormat::Integer | NumberFormat::Octal | NumberFormat::Hexadecimal, .. }) => true,
            (Some("float"), ScalarValue::Number { format: NumberFormat::Float { .. } | NumberFormat::Exponent, .. }) => true,
            _ => {
                self.warning(at, format!("Unresolved tag: {tag}"));
                false
            }
        };
        if matches { plain } else { ScalarValue::String(text.to_string()) }
    }

    fn collection_tag(&mut self, props: &Props<'a>, is_map: bool) -> Option<String> {
        let token = props.tag?;
        let kind = if is_map { "map" } else { "seq" };
        let default = format!("{DEFAULT_PREFIX}{kind}");
        let name = self.tag_name(&token)?;
        if name == "!" {
            return Some(default);
        }
        if name != default {
            self.warning(&token, format!("Unresolved tag: {name}"));
        }
        Some(name)
    }

    fn tag_name(&mut self, token: &Token) -> Option<String> {
        let source = token.source;
        if source == "!" {
            return Some("!".into());
        }
        if let Some(rest) = source.strip_prefix("!<") {
            let verbatim = &rest[..rest.len() - rest.chars().next_back().map_or(0, char::len_utf8)];
            if verbatim == "!" || verbatim == "!!" {
                self.error(token, format!("Verbatim tags aren't resolved, so {source} is invalid."));
                return None;
            }
            if !source.ends_with('>') {
                self.error(token, "Verbatim tags must end with a >");
            }
            return Some(verbatim.to_string()).filter(|tag| !tag.is_empty());
        }
        let (handle, suffix) = source.split_at(source.rfind('!').map_or(0, |index| index + 1));
        if suffix.is_empty() {
            self.error(token, format!("The {source} tag has no suffix"));
        }
        if let Some((_, prefix)) = self.directives.tags.iter().find(|(known, _)| known == handle) {
            return match js::decode_uri_component(suffix) {
                Some(suffix) => Some(format!("{prefix}{suffix}")),
                None => {
                    self.error(token, "URIError: URI malformed");
                    None
                }
            };
        }
        if handle == "!" {
            return Some(source.to_string());
        }
        self.error(token, format!("Could not resolve tag: {source}"));
        None
    }

    fn block_scalar(&mut self, scalar: &BlockScalar<'a>, props: &Props<'a>) -> Node {
        let source = scalar.header.source;
        let folded = source.starts_with('>');
        let mut indent = 0;
        let mut chomp = None;
        let mut extra = None;
        for (index, char) in source.char_indices().skip(1) {
            match char {
                '-' | '+' if chomp.is_none() => chomp = Some(char),
                '1'..='9' if indent == 0 => indent = char as usize - '0' as usize,
                _ => extra = extra.or(Some(scalar.header.offset + index)),
            }
        }
        if let Some(at) = extra {
            self.error(at, format!("Block scalar header includes extra characters: {source}"));
        }
        let mut header_length = source.len();
        let mut has_space = false;
        let mut comment = String::new();
        for prop in &scalar.props {
            match prop {
                Ok(token) => {
                    match token.kind {
                        Kind::Space => has_space = true,
                        Kind::Comment => {
                            if !has_space {
                                self.error(token, SEPARATE_COMMENTS);
                            }
                            comment = token.source[1..].to_string();
                        }
                        _ => {}
                    }
                    header_length += token.source.len();
                }
                Err(error) => {
                    self.error(error, error.message.clone());
                    header_length += error.source.len();
                }
            }
        }
        let content_start = scalar.offset + header_length;
        let mut errors = Vec::new();
        let block = scalar::Block { folded, indent, chomp, parent_indent: scalar.indent, at_root: self.at_root };
        let value = block.value(scalar.source, &mut errors);
        for (at, message) in errors {
            self.error(content_start + at, message);
        }
        let style = if folded { Style::Folded } else { Style::Literal };
        let end = content_start + scalar.source.len();
        let node = self.scalar(value, Some(style), props.tag, &At::Range(scalar.offset, scalar.offset + scalar.source.len()));
        Node { comment: (!comment.is_empty()).then_some(comment), range: [scalar.offset, end, end], ..node }
    }

    fn block_map(&mut self, block: &Block<'a>) -> Node {
        self.at_root = false;
        let mut pairs: Vec<Pair> = Vec::new();
        let mut comment = None;
        let mut comment_end = None;
        let mut offset = block.offset;
        for Item { start, key, sep, value, .. } in &block.items {
            let next = key.as_ref().map(Next::from).or_else(|| sep.as_ref()?.first().map(Next::from));
            let context = PropsContext { flow: None, indicator: Kind::ExplicitKey, next, offset, parent_indent: block.indent, start_on_newline: true };
            let key_props = self.props(start, context);
            if let Some(found) = key_props.found {
                if found.indent != block.indent {
                    self.error(offset, SAME_COLUMN);
                }
            } else {
                match key {
                    Some(Tree::Block(key)) if !key.is_map => self.error(offset, "A block sequence may not be used as an implicit map key"),
                    Some(Tree::Error(_)) | None => {}
                    Some(key) if indent_of(key) != block.indent => self.error(offset, SAME_COLUMN),
                    _ => {}
                }
                if key_props.anchor.is_none() && key_props.tag.is_none() && sep.is_none() {
                    comment_end = Some(key_props.end);
                    if !key_props.comment.is_empty() {
                        join_comment(&mut comment, &key_props.comment);
                    }
                    continue;
                }
                if key_props.newline_after_prop.is_some() || contains_newline(key.as_ref()) {
                    let at = key.as_ref().map(At::from).or_else(|| start.last().map(At::from)).unwrap_or(offset.into());
                    self.error(at, "Implicit keys need to be on a single line");
                }
            }
            let key_node = match key {
                Some(key) => self.node(key, &key_props),
                None => self.empty_node(key_props.end, start, &key_props),
            };
            if includes_key(&pairs, &key_node) {
                self.error(key_props.end, "Map keys must be unique");
            }
            let context = PropsContext {
                flow: None,
                indicator: Kind::MapValue,
                next: value.as_ref().map(Next::from),
                offset: key_node.range[2],
                parent_indent: block.indent,
                start_on_newline: matches!(key, None | Some(Tree::BlockScalar(_))),
            };
            let sep = sep.as_deref().unwrap_or_default();
            let value_props = self.props(sep, context);
            offset = value_props.end;
            if let Some(found) = value_props.found {
                if key_props.found.is_none() {
                    if matches!(value, Some(Tree::Block(value)) if value.is_map) && !value_props.has_newline {
                        self.error(offset, "Nested mappings are not allowed in compact mappings");
                    }
                    if key_props.start + 1024 < found.offset {
                        let message = "The : indicator must be at most 1024 chars after the start of an implicit block mapping key";
                        self.error(&key_node, message);
                    }
                }
                let value_node = match value {
                    Some(value) => self.node(value, &value_props),
                    None => self.empty_node(offset, sep, &value_props),
                };
                offset = value_node.range[2];
                pairs.push(Pair { key: key_node, value: Some(value_node) });
            } else {
                if key_props.found.is_none() {
                    self.error(&key_node, "Implicit map keys need to be followed by map values");
                }
                let mut key_node = key_node;
                if !value_props.comment.is_empty() {
                    join_comment(&mut key_node.comment, &value_props.comment);
                }
                pairs.push(Pair { key: key_node, value: None });
            }
        }
        if let Some(end) = comment_end.filter(|end| *end > 0 && *end < offset) {
            self.error(end, "Map comment with trailing content");
        }
        let range = [block.offset, offset, comment_end.unwrap_or(offset)];
        Node { comment, range, ..Node::new(Content::Map { pairs, flow: false }) }
    }

    fn block_sequence(&mut self, block: &Block<'a>) -> Node {
        self.at_root = false;
        let mut items: Vec<Node> = Vec::new();
        let mut comment = None;
        let mut comment_end = None;
        let mut offset = block.offset;
        for Item { start, value, .. } in &block.items {
            let next = value.as_ref().map(Next::from);
            let context = PropsContext { flow: None, indicator: Kind::SeqItem, next, offset, parent_indent: block.indent, start_on_newline: true };
            let props = self.props(start, context);
            if props.found.is_none() {
                if props.anchor.is_none() && props.tag.is_none() && value.is_none() {
                    comment_end = Some(props.end);
                    if !props.comment.is_empty() {
                        comment = Some(props.comment);
                    }
                    continue;
                }
                if matches!(value, Some(Tree::Block(value)) if !value.is_map) {
                    self.error(props.end, "All sequence items must start at the same column");
                } else {
                    self.error(offset, "Sequence item without - indicator");
                }
            }
            let node = match value {
                Some(value) => self.node(value, &props),
                None => self.empty_node(props.end, start, &props),
            };
            offset = node.range[2];
            items.push(node);
        }
        let range = [block.offset, offset, comment_end.unwrap_or(offset)];
        Node { comment, range, ..Node::new(Content::Seq { items, flow: false }) }
    }

    fn flow_collection(&mut self, tree: &Flow<'a>) -> Node {
        let is_map = tree.start.kind == Kind::FlowMapStart;
        let name = if is_map { "flow map" } else { "flow sequence" };
        let at_root = std::mem::replace(&mut self.at_root, false);
        // A map has pairs, a sequence items; both keep the order.
        let mut pairs: Vec<Pair> = Vec::new();
        let mut items: Vec<Node> = Vec::new();
        let mut comment = None;
        let mut offset = tree.offset + tree.start.source.len();
        let count = tree.items.len();
        let context = |indicator, next, offset| PropsContext { flow: Some(name), indicator, next, offset, parent_indent: tree.indent, start_on_newline: false };
        for (index, Item { start, key, sep, value, .. }) in tree.items.iter().enumerate() {
            let next = key.as_ref().map(Next::from).or_else(|| sep.as_ref()?.first().map(Next::from));
            let mut props = self.props(start, context(Kind::ExplicitKey, next, offset));
            if props.found.is_none() {
                if props.anchor.is_none() && props.tag.is_none() && sep.is_none() && value.is_none() {
                    match &props.comma {
                        Some(comma) if index == 0 => self.error(comma, format!("Unexpected , in {name}")),
                        _ if index + 1 < count => self.error(props.start, format!("Unexpected empty item in {name}")),
                        _ => {}
                    }
                    if !props.comment.is_empty() {
                        join_comment(&mut comment, &props.comment);
                    }
                    offset = props.end;
                    continue;
                }
                if let Some(key) = key.as_ref().filter(|key| !is_map && contains_newline(Some(key))) {
                    self.error(key, "Implicit keys of flow sequence pairs need to be on a single line");
                }
            }
            if index == 0 {
                if let Some(comma) = &props.comma {
                    self.error(comma, format!("Unexpected , in {name}"));
                }
            } else {
                if props.comma.is_none() {
                    self.error(props.start, format!("Missing , between {name} items"));
                }
                // A comment on the line of the comma belongs to the item before it.
                let first = start.iter().find(|token| !matches!(token.kind, Kind::Comma | Kind::Space));
                if let Some(of_previous) = first.filter(|token| token.kind == Kind::Comment && token.source.len() > 1) {
                    let text = &of_previous.source[1..];
                    let previous = match pairs.last_mut() {
                        Some(Pair { value: Some(value), .. }) => Some(value),
                        Some(pair) => Some(&mut pair.key),
                        None => items.last_mut(),
                    };
                    if let Some(previous) = previous {
                        join_comment(&mut previous.comment, text);
                    }
                    props.comment = props.comment.get(text.len() + 1..).unwrap_or_default().to_string();
                }
            }
            if !is_map && sep.is_none() && props.found.is_none() {
                let node = match value {
                    Some(value) => self.node(value, &props),
                    None => self.empty_node(props.end, &[], &props),
                };
                offset = node.range[2];
                if matches!(value, Some(Tree::Block(_))) {
                    self.error(&node, BLOCK_IN_FLOW);
                }
                items.push(node);
                continue;
            }
            let mut key_node = match key {
                Some(key) => self.node(key, &props),
                None => self.empty_node(props.end, start, &props),
            };
            if matches!(key, Some(Tree::Block(_))) {
                self.error(&key_node, BLOCK_IN_FLOW);
            }
            let sep = sep.as_deref().unwrap_or_default();
            let value_props = self.props(sep, context(Kind::MapValue, value.as_ref().map(Next::from), key_node.range[2]));
            if let Some(found) = &value_props.found {
                if !is_map && props.found.is_none() {
                    if let Some(newline) = sep.iter().take_while(|token| *token != found).find(|token| token.kind == Kind::Newline) {
                        self.error(newline, "Implicit keys of flow sequence pairs need to be on a single line");
                    }
                    if props.start + 1024 < found.offset {
                        self.error(found, "The : indicator must be at most 1024 chars after the start of an implicit flow sequence key");
                    }
                }
            } else if let Some(value) = value {
                let source = match value {
                    Tree::Scalar(scalar) => scalar.token.source,
                    Tree::BlockScalar(scalar) => scalar.source,
                    Tree::Error(error) => error.source,
                    _ => "",
                };
                if source.starts_with(':') {
                    self.error(value, format!("Missing space after : in {name}"));
                } else {
                    self.error(value_props.start, format!("Missing , or : between {name} items"));
                }
            }
            let value_node = match value {
                Some(value) => Some(self.node(value, &value_props)),
                None => value_props.found.is_some().then(|| self.empty_node(value_props.end, sep, &value_props)),
            };
            if let Some(node) = &value_node {
                if matches!(value, Some(Tree::Block(_))) {
                    self.error(node, BLOCK_IN_FLOW);
                }
            } else if !value_props.comment.is_empty() {
                join_comment(&mut key_node.comment, &value_props.comment);
            }
            offset = value_node.as_ref().map_or(value_props.end, |node| node.range[2]);
            if is_map && includes_key(&pairs, &key_node) {
                self.error(props.end, "Map keys must be unique");
            }
            let end = value_node.as_ref().unwrap_or(&key_node).range;
            let range = [key_node.range[0], end[1], end[2]];
            let pair = Pair { key: key_node, value: value_node };
            if is_map {
                pairs.push(pair);
            } else {
                items.push(Node { range, ..Node::new(Content::Map { pairs: vec![pair], flow: true }) });
            }
        }
        let close = if is_map { "}" } else { "]" };
        let mut end = tree.end.as_slice();
        let mut close_end = offset;
        if let Some(token) = end.first().filter(|token| token.source == close) {
            close_end = token.end();
            end = &end[1..];
        } else {
            let name = if is_map { "Flow map" } else { "Flow sequence" };
            self.error(
                offset,
                if at_root {
                    format!("{name} must end with a {close}")
                } else {
                    format!("{name} in block collection must be sufficiently indented and end with a {close}")
                },
            );
            if end.first().is_some_and(|token| js::len(token.source) == 1) {
                end = &end[1..];
            }
        }
        let (end_comment, comment_end) = self.resolve_end(end, close_end, true);
        if let Some(end_comment) = end_comment {
            join_comment(&mut comment, &end_comment);
        }
        let content = if is_map { Content::Map { pairs, flow: true } } else { Content::Seq { items, flow: true } };
        Node { comment, range: [tree.offset, close_end, comment_end], ..Node::new(content) }
    }
}

fn indent_of(tree: &Tree) -> usize {
    match tree {
        Tree::Scalar(scalar) => scalar.token.indent,
        Tree::BlockScalar(scalar) => scalar.indent,
        Tree::Block(block) => block.indent,
        Tree::Flow(flow) => flow.indent,
        _ => 0,
    }
}

fn includes_key(pairs: &[Pair], key: &Node) -> bool {
    let Content::Scalar(key) = &key.content else { return false };
    pairs.iter().any(|pair| matches!(&pair.key.content, Content::Scalar(other) if other.value.equals(&key.value)))
}

fn contains_newline(key: Option<&Tree>) -> bool {
    let has_newline = |tokens: &[Token]| tokens.iter().any(|token| token.kind == Kind::Newline);
    match key {
        None => false,
        Some(Tree::Scalar(scalar)) => scalar.token.source.contains('\n') || scalar.end.as_deref().is_some_and(has_newline),
        Some(Tree::Flow(flow)) => flow.items.iter().any(|item| {
            has_newline(&item.start)
                || item.sep.as_deref().is_some_and(has_newline)
                || contains_newline(item.key.as_ref())
                || contains_newline(item.value.as_ref())
        }),
        Some(_) => true,
    }
}
