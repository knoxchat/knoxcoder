// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Writes documents the way the npm package `yaml` does, so that a file edited here and in 2.x stays the same.

use super::node::{Content, Document, Node, NumberFormat, Pair, Scalar, ScalarValue, Style};
use super::scalar::json_string;
use knox_util::js;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Longer lines are folded; 0 for never.
    pub line_width: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self { line_width: 80 }
    }
}

const INDENT_STEP: &str = "  ";
const MIN_CONTENT_WIDTH: usize = 20;

#[derive(Clone, Default)]
struct Context {
    indent: String,
    /// How much of the first line is taken.
    indent_at_start: Option<usize>,
    in_flow: bool,
    implicit_key: bool,
    /// No pair of the map has a value.
    all_null_values: bool,
    force_block_indent: bool,
}

/// What a node did with its surroundings.
#[derive(Default)]
struct Written {
    /// It wrote its comment itself.
    comment: bool,
    /// It ends with empty lines that must stay.
    chomp_keep: bool,
}

struct Writer<'d> {
    document: &'d Document,
    line_width: usize,
}

pub fn document(document: &Document, options: &Options) -> String {
    Writer { document, line_width: options.line_width }.document()
}

/// A collection used as a key of a JavaScript object. Its own anchor and tag are not part of the key.
pub fn key(document: &Document, node: &Node) -> String {
    let writer = Writer { document, line_width: 80 };
    writer.collection(node, &Context { in_flow: true, ..Context::default() }, &mut Written::default())
}

fn is_line_end(char: char) -> bool {
    matches!(char, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// Calls `line` with each line of `text` and joins what it returns with the line ends of `text`.
fn map_lines(text: &str, mut line: impl FnMut(&str) -> String) -> String {
    let mut result = String::with_capacity(text.len() + 16);
    for part in text.split_inclusive(is_line_end) {
        let content = part.trim_end_matches(is_line_end);
        result.push_str(&line(content));
        result.push_str(&part[content.len()..]);
    }
    result
}

fn comment_string(comment: &str) -> String {
    map_lines(comment, |line| match line {
        "" => String::new(),
        " " => "#".into(),
        line => format!("#{line}"),
    })
}

fn indent_comment(comment: &str, indent: &str) -> String {
    if !comment.is_empty() && comment.chars().all(|char| char == '\n') {
        return comment[1..].to_string();
    }
    if indent.is_empty() {
        return comment.to_string();
    }
    map_lines(comment, |line| if line.chars().all(|char| char == ' ') { line.to_string() } else { format!("{indent}{line}") })
}

/// `comment` after `text`, on its line when it has one line.
fn line_comment(text: &str, indent: &str, comment: &str) -> String {
    if text.ends_with('\n') {
        indent_comment(comment, indent)
    } else if comment.contains('\n') {
        format!("\n{}", indent_comment(comment, indent))
    } else {
        format!("{}{comment}", if text.ends_with(' ') { "" } else { " " })
    }
}

/// Replaces each run of newlines with what `with` returns for it.
fn replace_newlines(text: &str, with: impl Fn(&str) -> String) -> String {
    let mut result = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(start) = rest.find('\n') {
        result.push_str(&rest[..start]);
        let run = &rest[start..];
        let length = run.len() - run.trim_start_matches('\n').len();
        result.push_str(&with(&run[..length]));
        rest = &run[length..];
    }
    result.push_str(rest);
    result
}

/// A line starts with `---`, `...` or `%`, which YAML may take for the start of a document.
fn contains_document_marker(text: &str) -> bool {
    text.split(is_line_end).any(|line| line.starts_with(['%']) || line.starts_with("---") || line.starts_with("..."))
}

impl Writer<'_> {
    fn document(&self) -> String {
        let document = self.document;
        let mut lines = self.directives();
        let has_directives = !lines.is_empty() || document.doc_start;
        if has_directives {
            lines.push("---".into());
        }
        if let Some(comment) = &document.comment_before {
            if lines.len() != 1 {
                lines.insert(0, String::new());
            }
            lines.insert(0, indent_comment(&comment_string(comment), ""));
        }
        let mut chomp_keep = false;
        let mut has_content_comment = false;
        let mut context = Context::default();
        if let Some(contents) = &document.contents {
            if contents.space_before && has_directives {
                lines.push(String::new());
            }
            if let Some(comment) = &contents.comment_before {
                lines.push(indent_comment(&comment_string(comment), ""));
            }
            // A block scalar at the top needs indentation when a comment follows it.
            context.force_block_indent = document.comment.is_some();
            let mut written = Written::default();
            let mut body = self.node(contents, &mut context, &mut written);
            if contents.comment.is_none() {
                chomp_keep = written.chomp_keep;
            }
            if let Some(comment) = contents.comment.as_ref().filter(|_| !written.comment) {
                has_content_comment = true;
                body.push_str(&line_comment(&body, "", &comment_string(comment)));
            }
            match lines.last_mut() {
                Some(last) if body.starts_with(['|', '>']) && last == "---" => *last = format!("--- {body}"),
                _ => lines.push(body),
            }
        } else {
            lines.push("null".into());
        }
        if document.doc_end {
            match document.comment.as_deref().map(comment_string) {
                Some(comment) if comment.contains('\n') => {
                    lines.push("...".into());
                    lines.push(indent_comment(&comment, ""));
                }
                Some(comment) => lines.push(format!("... {comment}")),
                None => lines.push("...".into()),
            }
        } else if let Some(comment) = &document.comment {
            let comment = if chomp_keep { comment.trim_start_matches('\n') } else { comment };
            if !comment.is_empty() {
                if (!chomp_keep || has_content_comment) && lines.last().is_some_and(|last| !last.is_empty()) {
                    lines.push(String::new());
                }
                lines.push(indent_comment(&comment_string(comment), ""));
            }
        }
        lines.join("\n") + "\n"
    }

    fn directives(&self) -> Vec<String> {
        let mut tags = HashSet::new();
        if let Some(contents) = &self.document.contents {
            collect_tags(contents, &mut tags);
        }
        let version = self.document.version.iter().map(|version| format!("%YAML {version}"));
        let used = self
            .document
            .tags
            .iter()
            .filter(|(handle, prefix)| !(handle == "!!" && prefix == "tag:yaml.org,2002:") && tags.iter().any(|tag| tag.starts_with(prefix.as_str())));
        let lines: Vec<String> = version.chain(used.map(|(handle, prefix)| format!("%TAG {handle} {prefix}"))).collect();
        if lines.is_empty() { lines } else { vec![lines.join("\n")] }
    }

    fn tag(&self, tag: &str) -> String {
        for (handle, prefix) in &self.document.tags {
            if let Some(rest) = tag.strip_prefix(prefix.as_str()) {
                let escaped: String =
                    rest.chars().map(|char| if "!,[]{}".contains(char) { format!("%{:02X}", char as u32) } else { char.to_string() }).collect();
                return format!("{handle}{escaped}");
            }
        }
        if tag.starts_with('!') { tag.to_string() } else { format!("!<{tag}>") }
    }

    fn node(&self, node: &Node, context: &mut Context, written: &mut Written) -> String {
        if let Content::Alias(name) = &node.content {
            return format!("*{name}{}", if context.implicit_key { " " } else { "" });
        }
        let anchor = node.anchor.iter().map(|anchor| format!("&{anchor}"));
        let props = anchor.chain(node.tag.iter().map(|tag| self.tag(tag))).collect::<Vec<_>>().join(" ");
        if !props.is_empty() {
            context.indent_at_start = Some(context.indent_at_start.unwrap_or(0) + js::len(&props) + 1);
        }
        let (text, is_scalar) = match &node.content {
            Content::Scalar(scalar) => (self.scalar(scalar, node.comment.as_deref(), context, written), true),
            Content::Map { .. } | Content::Seq { .. } | Content::Alias(_) => (self.collection(node, context, written), false),
        };
        if props.is_empty() {
            text
        } else if is_scalar || text.starts_with(['{', '[']) {
            format!("{props} {text}")
        } else {
            format!("{props}\n{}{text}", context.indent)
        }
    }

    fn collection(&self, node: &Node, context: &Context, written: &mut Written) -> String {
        let mut context = context.clone();
        let (entries, is_map, flow) = match &node.content {
            Content::Map { pairs, flow } => {
                context.all_null_values |= pairs.iter().all(|pair| pair.value.is_none());
                (pairs.iter().map(Entry::Pair).collect::<Vec<_>>(), true, *flow)
            }
            Content::Seq { items, flow } => (items.iter().map(Entry::Node).collect(), false, *flow),
            _ => return String::new(),
        };
        if context.in_flow || flow {
            return self.flow_collection(&entries, is_map, &context);
        }
        let item_context = Context { indent: format!("{}{}", context.indent, if is_map { "" } else { "  " }), ..context.clone() };
        self.block_collection(&entries, is_map, node.comment.as_deref(), &context.indent, item_context, written)
    }

    fn entry(&self, entry: &Entry, context: &mut Context, written: &mut Written) -> String {
        match entry {
            Entry::Node(node) => self.node(node, context, written),
            Entry::Pair(pair) => self.pair(pair, context, written),
        }
    }

    fn block_collection(&self, entries: &[Entry], is_map: bool, comment: Option<&str>, indent: &str, mut context: Context, written: &mut Written) -> String {
        let mut chomp_keep = false;
        let mut lines: Vec<String> = Vec::new();
        for entry in entries {
            let first = entry.first_node();
            if !chomp_keep && first.space_before {
                lines.push(String::new());
            }
            push_comment_before(&mut lines, first, indent, chomp_keep);
            let mut item = Written::default();
            let mut text = self.entry(entry, &mut context, &mut item);
            chomp_keep = item.chomp_keep;
            if let Entry::Node(Node { comment: Some(comment), .. }) = entry
                && !item.comment
            {
                text.push_str(&line_comment(&text, &context.indent, &comment_string(comment)));
                chomp_keep = false;
            }
            lines.push(format!("{}{text}", if is_map { "" } else { "- " }));
        }
        let mut lines = lines.into_iter();
        let mut text = lines.next().unwrap_or_else(|| if is_map { "{}" } else { "[]" }.into());
        for line in lines {
            text.push('\n');
            if !line.is_empty() {
                text.push_str(indent);
                text.push_str(&line);
            }
        }
        if let Some(comment) = comment {
            text.push('\n');
            text.push_str(&indent_comment(&comment_string(comment), indent));
            written.comment = true;
        } else {
            written.chomp_keep |= chomp_keep;
        }
        text
    }

    fn flow_collection(&self, entries: &[Entry], is_map: bool, context: &Context) -> String {
        let (start, end) = if is_map { ("{", "}") } else { ("[", "]") };
        if entries.is_empty() {
            return format!("{start}{end}");
        }
        let indent = &context.indent;
        let item_indent = format!("{indent}{}{INDENT_STEP}", if is_map { "" } else { "  " });
        let mut item_context = Context { indent: item_indent.clone(), in_flow: true, ..context.clone() };
        let mut needs_newline = false;
        let mut lines: Vec<String> = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            let count = lines.len();
            let first = entry.first_node();
            if first.space_before {
                lines.push(String::new());
            }
            push_comment_before(&mut lines, first, indent, false);
            let mut comment = match entry {
                Entry::Node(node) => node.comment.as_deref(),
                Entry::Pair(Pair { key, value }) => {
                    needs_newline |= key.comment.is_some() || value.as_ref().is_some_and(|value| value.comment_before.is_some());
                    value.as_ref().map_or(&key.comment, |value| &value.comment).as_deref()
                }
            };
            needs_newline |= comment.is_some();
            let mut item = Written::default();
            let mut text = self.entry(entry, &mut item_context, &mut item);
            if item.comment {
                comment = None;
            }
            needs_newline |= lines.len() > count || text.contains('\n');
            if index + 1 < entries.len() {
                text.push(',');
            }
            if let Some(comment) = comment {
                text.push_str(&line_comment(&text, &item_indent, &comment_string(comment)));
            }
            lines.push(text);
        }
        let length = lines.iter().map(|line| js::len(line) + 2).sum::<usize>() + 2;
        if !needs_newline && (self.line_width == 0 || length <= self.line_width) {
            return format!("{start} {} {end}", lines.join(" "));
        }
        let mut text = start.to_string();
        for line in &lines {
            text.push('\n');
            if !line.is_empty() {
                text.push_str(INDENT_STEP);
                text.push_str(indent);
                text.push_str(line);
            }
        }
        format!("{text}\n{indent}{end}")
    }

    fn pair(&self, Pair { key, value }: &Pair, outer: &Context, written: &mut Written) -> String {
        let Context { all_null_values, in_flow, .. } = *outer;
        let is_block_scalar = |node: &Node| matches!(&node.content, Content::Scalar(Scalar { style: Some(Style::Literal | Style::Folded), .. }));
        let is_scalar = matches!(key.content, Content::Scalar(_));
        let mut explicit = (key.comment.is_some() && value.is_none() && !in_flow) || !is_scalar || is_block_scalar(key);
        let mut context =
            Context { indent: format!("{}{INDENT_STEP}", outer.indent), all_null_values: false, implicit_key: !explicit && !all_null_values, ..outer.clone() };
        let mut key_written = Written::default();
        let mut text = self.node(key, &mut context, &mut key_written);
        explicit |= !in_flow && js::len(&text) > 1024;
        if in_flow {
            if all_null_values || value.is_none() {
                written.comment |= key_written.comment;
                return match (text.is_empty(), explicit) {
                    (true, _) => "?".into(),
                    (false, true) => format!("? {text}"),
                    (false, false) => text,
                };
            }
        } else if all_null_values || (value.is_none() && explicit) {
            text.insert_str(0, "? ");
            match &key.comment {
                Some(comment) if !key_written.comment => text.push_str(&line_comment(&text, &context.indent, &comment_string(comment))),
                _ => written.chomp_keep |= key_written.chomp_keep,
            }
            return text;
        }
        let key_comment = key.comment.as_ref().filter(|_| !key_written.comment).map(|comment| comment_string(comment));
        if explicit {
            if let Some(comment) = &key_comment {
                text.push_str(&line_comment(&text, &context.indent, comment));
            }
            text = format!("? {text}\n{}:", outer.indent);
        } else {
            text.push(':');
            if let Some(comment) = &key_comment {
                text.push_str(&line_comment(&text, &context.indent, comment));
            }
        }
        context.implicit_key = false;
        let is_scalar = value.as_ref().is_some_and(|value| matches!(value.content, Content::Scalar(_)));
        if !explicit && key_comment.is_none() && is_scalar {
            context.indent_at_start = Some(js::len(&text) + 1);
        }
        let mut value_written = Written::default();
        let value_text = value.as_ref().map_or_else(|| "null".into(), |value| self.node(value, &mut context, &mut value_written));
        let space_before = value.as_ref().is_some_and(|value| value.space_before);
        let comment_before = value.as_ref().and_then(|value| value.comment_before.as_deref());
        let value_comment = value.as_ref().and_then(|value| value.comment.as_deref());
        let mut space = " ".to_string();
        if key_comment.is_some() || space_before || comment_before.is_some() {
            space = if space_before { "\n".into() } else { String::new() };
            if let Some(comment) = comment_before {
                space.push('\n');
                space.push_str(&indent_comment(&comment_string(comment), &context.indent));
            }
            if !value_text.is_empty() || in_flow {
                space.push('\n');
                space.push_str(&context.indent);
            } else if space == "\n" && value_comment.is_some() {
                space.push('\n');
            }
        } else if let Some(Content::Map { flow, .. } | Content::Seq { flow, .. }) = value.as_ref().map(|value| &value.content)
            && !explicit
        {
            let is_empty = match value.as_ref().map(|value| &value.content) {
                Some(Content::Map { pairs, .. }) => pairs.is_empty(),
                Some(Content::Seq { items, .. }) => items.is_empty(),
                _ => true,
            };
            let newline = value_text.find('\n');
            if newline.is_some() || !(in_flow || *flow || is_empty) {
                // An anchor and a tag stay on the line of the key.
                let has_props_line = newline.is_some_and(|newline| {
                    let first = &value_text[..newline];
                    let props = if first.starts_with('&') {
                        first.split_once(' ').map_or(first, |(_, rest)| if rest.starts_with('!') { rest } else { first })
                    } else {
                        first
                    };
                    first.starts_with(['&', '!']) && !props.contains(' ')
                });
                if !has_props_line {
                    space = format!("\n{}", context.indent);
                }
            }
        } else if value_text.is_empty() || value_text.starts_with('\n') {
            space.clear();
        }
        text.push_str(&space);
        text.push_str(&value_text);
        if in_flow {
            written.comment |= value_written.comment;
        } else if let Some(comment) = value_comment.filter(|_| !value_written.comment) {
            text.push_str(&line_comment(&text, &context.indent, &comment_string(comment)));
        } else {
            written.chomp_keep |= value_written.chomp_keep;
        }
        text
    }

    fn scalar(&self, scalar: &Scalar, comment: Option<&str>, context: &Context, written: &mut Written) -> String {
        let source = scalar.source.as_deref();
        match &scalar.value {
            ScalarValue::Null => source.filter(|source| ScalarValue::of_plain(source) == ScalarValue::Null).unwrap_or("null").into(),
            ScalarValue::Bool(value) => match source {
                Some(source) if ScalarValue::of_plain(source) == ScalarValue::Bool(*value) => source.into(),
                _ => value.to_string(),
            },
            ScalarValue::Number { value, format } => number_text(*value, *format),
            ScalarValue::String(value) => self.string(value, scalar.style, comment, context, written),
        }
    }

    fn string(&self, value: &str, style: Option<Style>, comment: Option<&str>, context: &Context, written: &mut Written) -> String {
        let is_control = |char: char| matches!(char, '\0'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{9f}');
        if value.chars().any(is_control) {
            return self.double_quoted(value, context);
        }
        match style {
            Some(Style::Literal | Style::Folded) if context.implicit_key || context.in_flow => self.quoted(value, context),
            Some(Style::Literal | Style::Folded) => self.block(value, style, comment, context, written),
            Some(Style::DoubleQuoted) => self.double_quoted(value, context),
            Some(Style::SingleQuoted) => self.single_quoted(value, context),
            Some(Style::Plain) | None => self.plain(value, style, comment, context, written),
        }
    }

    fn plain(&self, value: &str, style: Option<Style>, comment: Option<&str>, context: &Context, written: &mut Written) -> String {
        let has_newline = value.contains('\n');
        if (context.implicit_key && has_newline) || (context.in_flow && value.contains(['[', ']', '{', '}', ','])) {
            return self.quoted(value, context);
        }
        if !may_be_plain(value) {
            return if context.implicit_key || context.in_flow || !has_newline {
                self.quoted(value, context)
            } else {
                self.block(value, style, comment, context, written)
            };
        }
        if !context.implicit_key && !context.in_flow && style != Some(Style::Plain) && has_newline {
            return self.block(value, style, comment, context, written);
        }
        if contains_document_marker(value) {
            if context.indent.is_empty() {
                let context = Context { force_block_indent: true, ..context.clone() };
                return self.block(value, style, comment, &context, written);
            }
            if context.implicit_key && context.indent == INDENT_STEP {
                return self.quoted(value, context);
            }
        }
        let text = replace_newlines(value, |run| format!("{run}\n{}", context.indent));
        // It would be read as a number, a boolean or null.
        if !matches!(ScalarValue::of_plain(&text), ScalarValue::String(_)) {
            return self.quoted(value, context);
        }
        if context.implicit_key { text } else { self.fold(&text, &context.indent, Fold::Flow, context.indent_at_start).0 }
    }

    fn quoted(&self, value: &str, context: &Context) -> String {
        if value.contains('"') && !value.contains('\'') { self.single_quoted(value, context) } else { self.double_quoted(value, context) }
    }

    fn single_quoted(&self, value: &str, context: &Context) -> String {
        let space_at_newline = ["\n ", "\n\t", " \n", "\t\n"].iter().any(|pattern| value.contains(pattern));
        if (context.implicit_key && value.contains('\n')) || space_at_newline {
            return self.double_quoted(value, context);
        }
        let indent = quoted_indent(value, context);
        let text = format!("'{}'", replace_newlines(&value.replace('\'', "''"), |run| format!("{run}\n{indent}")));
        if context.implicit_key { text } else { self.fold(&text, indent, Fold::Flow, context.indent_at_start).0 }
    }

    fn double_quoted(&self, value: &str, context: &Context) -> String {
        let json: Vec<char> = json_string(value).chars().collect();
        let is_short = json.iter().map(|char| char.len_utf16()).sum::<usize>() < 40;
        let indent = quoted_indent(value, context);
        let at = |index: usize| json.get(index).copied();
        let mut text = String::new();
        let mut index = 0;
        while let Some(char) = at(index) {
            // A space before a line end is escaped, or folding would drop it.
            if char == ' ' && at(index + 1) == Some('\\') && at(index + 2) == Some('n') {
                text.push_str("\\ ");
                index += 1;
            } else if char != '\\' {
                text.push(char);
                index += 1;
                continue;
            }
            match at(index + 1) {
                Some('u') => {
                    let code: String = json[index + 2..index + 6].iter().collect();
                    text.push_str(match code.as_str() {
                        "0000" => "\\0",
                        "0007" => "\\a",
                        "000b" => "\\v",
                        "001b" => "\\e",
                        _ => "",
                    });
                    if !matches!(code.as_str(), "0000" | "0007" | "000b" | "001b") {
                        text.push_str("\\x");
                        text.push_str(&code[2..]);
                    }
                    index += 6;
                }
                Some('n') if !context.implicit_key && at(index + 2) != Some('"') && !is_short => {
                    // Folding drops the first line end.
                    text.push_str("\n\n");
                    while at(index + 2) == Some('\\') && at(index + 3) == Some('n') && at(index + 4) != Some('"') {
                        text.push('\n');
                        index += 2;
                    }
                    text.push_str(indent);
                    if at(index + 2) == Some(' ') {
                        text.push('\\');
                    }
                    index += 2;
                }
                escaped => {
                    text.push('\\');
                    text.extend(escaped);
                    index += 2;
                }
            }
        }
        if context.implicit_key { text } else { self.fold(&text, indent, Fold::Quoted, context.indent_at_start).0 }
    }

    fn block(&self, value: &str, style: Option<Style>, comment: Option<&str>, context: &Context, written: &mut Written) -> String {
        let last_line = value.rsplit('\n').next().unwrap_or_default();
        if value.contains('\n') && !last_line.is_empty() && last_line.chars().all(super::scalar::is_blank) {
            // Only quotes can say that the last line is white space.
            return self.quoted(value, context);
        }
        let indent = match context.indent.as_str() {
            "" if context.force_block_indent || contains_document_marker(value) => "  ",
            indent => indent,
        };
        let literal = match style {
            Some(Style::Folded) => false,
            Some(Style::Literal) => true,
            _ => !self.has_long_line(value, indent.len()),
        };
        if value.is_empty() {
            return if literal { "|\n" } else { ">\n" }.into();
        }
        let content = value.trim_end_matches(['\n', '\t', ' ']);
        let mut end = &value[content.len()..];
        let chomp = match end.find('\n') {
            None => "-",
            Some(index) if content.is_empty() || index + 1 != end.len() => {
                written.chomp_keep = true;
                "+"
            }
            Some(_) => "",
        };
        end = end.strip_suffix('\n').unwrap_or(end);
        let end = {
            let without_newlines = end.trim_end_matches('\n');
            format!("{}{}", replace_newlines(without_newlines, |run| format!("{run}{indent}")), &end[without_newlines.len()..])
        };
        // Empty lines at the start, and an indicator when the text starts with a space.
        let blank = content.len() - content.trim_start_matches([' ', '\n']).len();
        let starts_with_space = content[..blank].contains(' ');
        let start = &content[..content[..blank].rfind('\n').map_or(0, |index| index + 1)];
        let content = &content[start.len()..];
        let start = replace_newlines(start, |run| format!("{run}{indent}"));
        let mut header = String::new();
        if starts_with_space {
            header.push(if indent.is_empty() { '1' } else { '2' });
        }
        header.push_str(chomp);
        if let Some(comment) = comment {
            header.push(' ');
            header.push_str(&comment_string(&re!(r" ?[\r\n]+").replace_all(comment, " ")));
            written.comment = true;
        }
        if !literal {
            let folded = replace_newlines(&keep_indented_lines(&replace_newlines(content, |run| format!("\n{run}"))), |run| format!("{run}{indent}"));
            let (body, overflow) = self.fold(&format!("{start}{folded}{end}"), indent, Fold::Block, Some(indent_length(context)));
            if !overflow || style == Some(Style::Folded) {
                return format!(">{header}\n{indent}{body}");
            }
        }
        let content = replace_newlines(content, |run| format!("{run}{indent}"));
        format!("|{header}\n{indent}{start}{content}{end}")
    }

    fn has_long_line(&self, text: &str, indent: usize) -> bool {
        self.line_width > 0 && text.split('\n').any(|line| js::len(line) + indent > self.line_width)
    }

    /// Folds lines at spaces to the line width. Also returns whether a line stayed too long.
    fn fold(&self, text: &str, indent: &str, mode: Fold, indent_at_start: Option<usize>) -> (String, bool) {
        let unchanged = |overflow| (text.to_string(), overflow);
        let line_width = self.line_width as isize;
        if line_width == 0 {
            return unchanged(false);
        }
        let min_content_width = if self.line_width < MIN_CONTENT_WIDTH { 0 } else { MIN_CONTENT_WIDTH as isize };
        let indent_length = indent.len() as isize;
        let end_step = (1 + min_content_width).max(1 + line_width - indent_length);
        let units: Vec<u16> = text.encode_utf16().collect();
        if units.len() as isize <= end_step {
            return unchanged(false);
        }
        let at = |index: isize| {
            usize::try_from(index).ok().and_then(|index| units.get(index)).copied().and_then(|unit| char::from_u32(u32::from(unit)).or(Some('\u{fffd}')))
        };
        let mut folds: Vec<isize> = Vec::new();
        let mut escaped_folds: HashSet<isize> = HashSet::new();
        let mut end = line_width - indent_length;
        if let Some(taken) = indent_at_start.map(|taken| taken as isize) {
            if taken > line_width - min_content_width.max(2) {
                folds.push(0);
            } else {
                end = line_width - taken;
            }
        }
        let mut split = None;
        let mut previous: Option<char> = None;
        let mut overflow = false;
        let mut index = -1;
        let (mut escape_start, mut escape_end) = (-1, -1);
        if mode == Fold::Block {
            index = skip_indented_lines(&at, index, indent_length);
            if index != -1 {
                end = index + end_step;
            }
        }
        loop {
            index += 1;
            let Some(mut char) = at(index) else { break };
            if mode == Fold::Quoted && char == '\\' {
                escape_start = index;
                index += match at(index + 1) {
                    Some('x') => 3,
                    Some('u') => 5,
                    Some('U') => 9,
                    _ => 1,
                };
                escape_end = index;
            }
            if char == '\n' {
                if mode == Fold::Block {
                    index = skip_indented_lines(&at, index, indent_length);
                }
                end = index + indent_length + end_step;
                split = None;
            } else {
                let is_space = |char: Option<char>| matches!(char, None | Some(' ' | '\n' | '\t'));
                if char == ' ' && !is_space(previous) && !is_space(at(index + 1)) {
                    split = Some(index);
                }
                if index >= end {
                    if let Some(at) = split.take() {
                        folds.push(at);
                        end = at + end_step;
                    } else if mode == Fold::Quoted {
                        // White space at the end may go past the line width.
                        while matches!(previous, Some(' ' | '\t')) {
                            previous = Some(char);
                            index += 1;
                            overflow = true;
                            match at(index) {
                                Some(next) => char = next,
                                None => break,
                            }
                        }
                        // Room for the escape of the line end, without breaking an escape before it.
                        let fold = if index > escape_end + 1 { index - 2 } else { escape_start - 1 };
                        if !escaped_folds.insert(fold) {
                            return unchanged(overflow);
                        }
                        folds.push(fold);
                        end = fold + end_step;
                    } else {
                        overflow = true;
                    }
                }
            }
            previous = Some(char);
        }
        if folds.is_empty() {
            return unchanged(overflow);
        }
        let slice = |from: isize, to: isize| {
            let clamp = |index: isize| (index.max(0) as usize).min(units.len());
            String::from_utf16_lossy(&units[clamp(from)..clamp(to).max(clamp(from))])
        };
        let mut result = slice(0, folds[0]);
        for (position, fold) in folds.iter().copied().enumerate() {
            let end = folds.get(position + 1).copied().unwrap_or(units.len() as isize);
            if fold == 0 {
                result = format!("\n{indent}{}", slice(0, end));
            } else {
                if mode == Fold::Quoted && escaped_folds.contains(&fold) {
                    result.push_str(&slice(fold, fold + 1));
                    result.push('\\');
                }
                result.push('\n');
                result.push_str(indent);
                result.push_str(&slice(fold + 1, end));
            }
        }
        (result, overflow)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Fold {
    Flow,
    Block,
    Quoted,
}

enum Entry<'a> {
    Node(&'a Node),
    Pair(&'a Pair),
}

impl<'a> Entry<'a> {
    fn first_node(&self) -> &'a Node {
        match self {
            Self::Node(node) => node,
            Self::Pair(pair) => &pair.key,
        }
    }
}

fn push_comment_before(lines: &mut Vec<String>, node: &Node, indent: &str, chomp_keep: bool) {
    let Some(comment) = &node.comment_before else { return };
    let comment = if chomp_keep { comment.trim_start_matches('\n') } else { comment };
    if !comment.is_empty() {
        // The first line gets its indent with the item.
        lines.push(indent_comment(&comment_string(comment), indent).trim_start_matches(js::is_space).to_string());
    }
}

fn collect_tags<'a>(node: &'a Node, tags: &mut HashSet<&'a str>) {
    tags.extend(node.tag.as_deref());
    match &node.content {
        Content::Map { pairs, .. } => {
            for pair in pairs {
                collect_tags(&pair.key, tags);
                pair.value.iter().for_each(|value| collect_tags(value, tags));
            }
        }
        Content::Seq { items, .. } => items.iter().for_each(|item| collect_tags(item, tags)),
        _ => {}
    }
}

fn indent_length(context: &Context) -> usize {
    context.indent.len()
}

fn quoted_indent<'c>(value: &str, context: &'c Context) -> &'c str {
    if context.indent.is_empty() && contains_document_marker(value) { "  " } else { &context.indent }
}

fn number_text(value: f64, format: NumberFormat) -> String {
    if value.is_nan() {
        return ".nan".into();
    }
    if value.is_infinite() {
        return if value < 0.0 { "-.inf" } else { ".inf" }.into();
    }
    match format {
        NumberFormat::Octal if value >= 0.0 => return format!("0o{:o}", value as u128),
        NumberFormat::Hexadecimal if value >= 0.0 => return format!("0x{:x}", value as u128),
        NumberFormat::Exponent => {
            let text = format!("{value:e}");
            return if text.contains("e-") { text } else { text.replace('e', "e+") };
        }
        _ => {}
    }
    let mut text = if value == 0.0 && value.is_sign_negative() { "-0".into() } else { js::number_to_string(value) };
    if let NumberFormat::Float { digits } = format
        && digits > 0
        && !text.contains('e')
    {
        let point = text.find('.').unwrap_or_else(|| {
            text.push('.');
            text.len() - 1
        });
        let missing = digits.saturating_sub(text.len() - point - 1);
        text.push_str(&"0".repeat(missing));
    }
    text
}

/// Whether the text can stand without quotes, as far as its characters go.
fn may_be_plain(value: &str) -> bool {
    !re!(r##"^[\n\t ,[\]{}#&*!|>'"%@`]|^[?-]$|^[?-][ \t]|[\n:][ \t]|[ \t]\n|[\n\t ]#|[\n\t :]$"##).is_match(value)
}

/// Undoes the added line end around lines with more indent, which folding leaves alone.
fn keep_indented_lines(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut result = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        let start = if index == 0 && super::scalar::is_blank(bytes[0] as char) { 0 } else { index + 1 };
        let begins = (start == 0 || bytes[index] == b'\n') && bytes.get(start).is_some_and(|byte| matches!(byte, b' ' | b'\t'));
        if !begins {
            let length = text[index..].chars().next().map_or(1, char::len_utf8);
            result.push_str(&text[index..index + length]);
            index += length;
            continue;
        }
        let line_end = text[start..].find(is_line_end).map_or(text.len(), |length| start + length);
        result.push_str(&text[start..line_end]);
        let after = &text[line_end..];
        let empty = &after[..after.len() - after.trim_start_matches(['\n', '\t', ' ']).len()];
        match empty.strip_suffix('\n') {
            Some(kept) => {
                result.push_str(kept);
                index = line_end + empty.len();
            }
            None => index = line_end,
        }
    }
    result
}

/// The last newline of the lines with more indent after `index`, the end of a line.
fn skip_indented_lines(at: &impl Fn(isize) -> Option<char>, mut index: isize, indent: isize) -> isize {
    let mut end = index;
    let mut start = index + 1;
    let mut char = at(start);
    while matches!(char, Some(' ' | '\t')) {
        if index < start + indent {
            index += 1;
            char = at(index);
        } else {
            loop {
                index += 1;
                if matches!(at(index), None | Some('\n')) {
                    break;
                }
            }
            end = index;
            start = index + 1;
            char = at(start);
        }
    }
    end
}
