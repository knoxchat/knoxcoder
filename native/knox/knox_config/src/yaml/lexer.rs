// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Splits YAML text into lexemes: slices of the text, and the three marks below.

/// A document starts with the next lexeme.
pub const DOCUMENT: &str = "\u{2}";
/// A flow collection ended where it should not.
pub const FLOW_END: &str = "\u{18}";
/// The next lexeme is a scalar.
pub const SCALAR: &str = "\u{1f}";
pub const BOM: &str = "\u{feff}";

#[derive(Clone, Copy)]
enum State {
    Stream,
    BlockStart,
    Document,
    Flow,
}

struct Lexer<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    /// The indent a block scalar's header asks for, less one.
    block_scalar_indent: Option<usize>,
    /// The header has `+`: trailing empty lines belong to the scalar.
    block_scalar_keep: bool,
    /// A `:` may follow this node in a flow collection without a space.
    flow_key: bool,
    flow_level: usize,
    /// The indent the next lines need to belong to the current scalar.
    indent_next: usize,
    indent_value: usize,
    /// Where the current line ends, or a line before it.
    line_end: usize,
    out: Vec<&'a str>,
}

pub fn lex(text: &str) -> Vec<&str> {
    let mut lexer = Lexer {
        text,
        bytes: text.as_bytes(),
        pos: 0,
        block_scalar_indent: None,
        block_scalar_keep: false,
        flow_key: false,
        flow_level: 0,
        indent_next: 0,
        indent_value: 0,
        line_end: 0,
        out: Vec::new(),
    };
    let mut state = State::Stream;
    while lexer.pos < text.len() {
        state = match state {
            State::Stream => lexer.stream(),
            State::BlockStart => lexer.block_start(),
            State::Document => lexer.document(),
            State::Flow => lexer.flow_collection(),
        };
    }
    lexer.out
}

fn is_empty(byte: Option<u8>) -> bool {
    matches!(byte, None | Some(b' ' | b'\n' | b'\r' | b'\t'))
}

fn is_blank(byte: Option<u8>) -> bool {
    matches!(byte, Some(b' ' | b'\t'))
}

fn is_flow_indicator(byte: Option<u8>) -> bool {
    matches!(byte, Some(b',' | b'[' | b']' | b'{' | b'}'))
}

fn ends_anchor(byte: Option<u8>) -> bool {
    is_empty(byte) || is_flow_indicator(byte)
}

impl<'a> Lexer<'a> {
    fn at(&self, index: usize) -> Option<u8> {
        self.bytes.get(index).copied()
    }

    /// Like [`Self::at`] for an index that may lie before the text.
    fn at_signed(&self, index: isize) -> Option<u8> {
        usize::try_from(index).ok().and_then(|index| self.at(index))
    }

    fn find(&self, byte: u8, from: usize) -> Option<usize> {
        self.bytes.get(from..)?.iter().position(|b| *b == byte).map(|index| from + index)
    }

    fn is_document_marker(&self, at: usize) -> bool {
        matches!(self.bytes.get(at..at + 3), Some(b"---" | b"...")) && is_empty(self.at(at + 3))
    }

    fn at_line_end(&self) -> bool {
        let mut index = self.pos;
        while is_blank(self.at(index)) {
            index += 1;
        }
        match self.at(index) {
            None | Some(b'#' | b'\n') => true,
            Some(b'\r') => self.at(index + 1) == Some(b'\n'),
            _ => false,
        }
    }

    /// Where the scalar goes on in the line at `offset`, when it does.
    fn continue_scalar(&self, offset: usize) -> Option<usize> {
        if self.indent_next > 0 {
            let mut indent = 0;
            while self.at(offset + indent) == Some(b' ') {
                indent += 1;
            }
            let byte = self.at(offset + indent);
            if byte == Some(b'\r') && self.at(offset + indent + 1) == Some(b'\n') {
                return Some(offset + indent + 1);
            }
            return (byte == Some(b'\n') || indent >= self.indent_next).then_some(offset + indent);
        }
        (!self.is_document_marker(offset)).then_some(offset)
    }

    /// The rest of the line, without its end.
    fn line(&mut self) -> &'a str {
        if self.line_end <= self.pos {
            self.line_end = self.find(b'\n', self.pos).unwrap_or(self.bytes.len());
        }
        let line = &self.text[self.pos..self.line_end];
        if self.line_end < self.bytes.len() { line.strip_suffix('\r').unwrap_or(line) } else { line }
    }

    fn stream(&mut self) -> State {
        let mut line = self.line();
        if let Some(rest) = line.strip_prefix(BOM) {
            self.push_count(BOM.len());
            line = rest;
        }
        if line.starts_with('%') {
            let bytes = line.as_bytes();
            let mut end = (1..bytes.len()).find(|i| bytes[*i] == b'#' && matches!(bytes[i - 1], b' ' | b'\t')).map_or(line.len(), |i| i - 1);
            while end > 0 && matches!(bytes[end - 1], b' ' | b'\t') {
                end -= 1;
            }
            let count = self.push_count(end) + self.push_spaces(true);
            self.push_count(line.len() - count);
            return State::Stream;
        }
        if self.at_line_end() {
            let spaces = self.push_spaces(true);
            self.push_count(line.len().saturating_sub(spaces));
            self.push_newline();
            return State::Stream;
        }
        self.out.push(DOCUMENT);
        self.line_start()
    }

    fn line_start(&mut self) -> State {
        if self.is_document_marker(self.pos) {
            let starts = self.at(self.pos) == Some(b'-');
            self.push_count(3);
            self.indent_value = 0;
            self.indent_next = 0;
            return if starts { State::Document } else { State::Stream };
        }
        self.indent_value = self.push_spaces(false);
        // The original looks at the second UTF-16 unit here, whatever the first is.
        let second = match self.at(self.pos) {
            Some(0xc0..=0xdf) => 2,
            Some(0xe0..=0xef) => 3,
            _ => 1,
        };
        if self.indent_next > self.indent_value && !is_empty(self.at(self.pos + second)) {
            self.indent_next = self.indent_value;
        }
        self.block_start()
    }

    fn block_start(&mut self) -> State {
        if matches!(self.at(self.pos), Some(b'-' | b'?' | b':')) && is_empty(self.at(self.pos + 1)) {
            let count = self.push_count(1) + self.push_spaces(true);
            self.indent_next = self.indent_value + 1;
            self.indent_value += count;
            return State::BlockStart;
        }
        State::Document
    }

    fn document(&mut self) -> State {
        self.push_spaces(true);
        let line = self.line();
        let count = self.push_indicators();
        match line.as_bytes().get(count) {
            None => {
                self.push_newline();
                self.line_start()
            }
            Some(b'#') => {
                self.push_count(line.len() - count);
                self.push_newline();
                self.line_start()
            }
            Some(b'{' | b'[') => {
                self.push_count(1);
                self.flow_key = false;
                self.flow_level = 1;
                State::Flow
            }
            // An error, which the parser reports.
            Some(b'}' | b']') => {
                self.push_count(1);
                State::Document
            }
            Some(b'*') => {
                self.push_until(ends_anchor);
                State::Document
            }
            Some(b'"' | b'\'') => self.quoted_scalar(),
            Some(b'|' | b'>') => {
                let count = count + self.block_scalar_header() + self.push_spaces(true);
                self.push_count(line.len() - count);
                self.push_newline();
                self.block_scalar()
            }
            Some(_) => self.plain_scalar(),
        }
    }

    fn flow_collection(&mut self) -> State {
        let mut indent = None;
        loop {
            let newline = self.push_newline();
            let mut spaces = 0;
            if newline > 0 {
                spaces = self.push_spaces(false);
                self.indent_value = spaces;
                indent = Some(spaces);
            }
            spaces += self.push_spaces(true);
            if newline + spaces == 0 {
                break;
            }
        }
        let line = self.line().as_bytes();
        let first = line.first().copied();
        let unindented = indent.is_some_and(|indent| indent < self.indent_next) && first != Some(b'#');
        if unindented || (indent == Some(0) && self.is_document_marker(self.pos)) {
            // A final ] or } at the indent of the first [ or { is not valid, but failing here would surprise people.
            let at_end = indent.map(|indent| indent + 1) == Some(self.indent_next) && self.flow_level == 1 && matches!(first, Some(b']' | b'}'));
            if !at_end {
                self.flow_level = 0;
                self.out.push(FLOW_END);
                return self.line_start();
            }
        }
        let mut count = 0;
        while line.get(count) == Some(&b',') {
            count += self.push_count(1);
            count += self.push_spaces(true);
            self.flow_key = false;
        }
        count += self.push_indicators();
        match line.get(count) {
            None => State::Flow,
            Some(b'#') => {
                self.push_count(line.len() - count);
                State::Flow
            }
            Some(b'{' | b'[') => {
                self.push_count(1);
                self.flow_key = false;
                self.flow_level += 1;
                State::Flow
            }
            Some(b'}' | b']') => {
                self.push_count(1);
                self.flow_key = true;
                self.flow_level -= 1;
                self.after_scalar()
            }
            Some(b'*') => {
                self.push_until(ends_anchor);
                State::Flow
            }
            Some(b'"' | b'\'') => {
                self.flow_key = true;
                self.quoted_scalar()
            }
            Some(b':') if self.flow_key || is_empty(self.at(self.pos + 1)) || self.at(self.pos + 1) == Some(b',') => {
                self.flow_key = false;
                self.push_count(1);
                self.push_spaces(true);
                State::Flow
            }
            Some(_) => {
                self.flow_key = false;
                self.plain_scalar()
            }
        }
    }

    fn after_scalar(&self) -> State {
        if self.flow_level > 0 { State::Flow } else { State::Document }
    }

    fn quoted_scalar(&mut self) -> State {
        let quote = self.bytes[self.pos];
        let mut end = self.find(quote, self.pos + 1);
        while let Some(at) = end {
            if quote == b'\'' {
                if self.at(at + 1) != Some(b'\'') {
                    break;
                }
                end = self.find(quote, at + 2);
            } else {
                let escapes = self.bytes[..at].iter().rev().take_while(|b| **b == b'\\').count();
                if escapes % 2 == 0 {
                    break;
                }
                end = self.find(quote, at + 1);
            }
        }
        if let Some(close) = end {
            // A line with too little indent ends the scalar, which is an error.
            let mut newline = self.find(b'\n', self.pos).filter(|at| *at < close);
            while let Some(at) = newline {
                let Some(next) = self.continue_scalar(at + 1) else {
                    end = Some(at - if self.bytes[at - 1] == b'\r' { 2 } else { 1 });
                    break;
                };
                newline = self.find(b'\n', next).filter(|at| *at < close);
            }
        }
        self.push_to(end.unwrap_or(self.bytes.len()) + 1, false);
        self.after_scalar()
    }

    fn block_scalar_header(&mut self) -> usize {
        self.block_scalar_indent = None;
        self.block_scalar_keep = false;
        let mut index = self.pos + 1;
        loop {
            match self.at(index) {
                Some(b'+') => self.block_scalar_keep = true,
                Some(digit @ b'1'..=b'9') => self.block_scalar_indent = Some(usize::from(digit - b'1')),
                Some(b'-') => {}
                _ => break,
            }
            index += 1;
        }
        self.push_until(|byte| is_empty(byte) || byte == Some(b'#'))
    }

    fn block_scalar(&mut self) -> State {
        // The newline the scalar ends with, which may lie before the text.
        let mut newline = self.pos as isize - 1;
        let mut indent = 0;
        let mut index = self.pos;
        loop {
            match self.at(index) {
                Some(b' ') => indent += 1,
                Some(b'\n') => {
                    newline = index as isize;
                    indent = 0;
                }
                Some(b'\r') if self.at(index + 1) == Some(b'\n') => {}
                _ => break,
            }
            index += 1;
        }
        if indent >= self.indent_next {
            self.indent_next = match self.block_scalar_indent {
                None => indent,
                Some(explicit) => explicit + self.indent_next.max(1),
            };
            while let Some(start) = self.continue_scalar((newline + 1) as usize) {
                match self.find(b'\n', start) {
                    Some(at) => newline = at as isize,
                    None => {
                        newline = self.bytes.len() as isize;
                        break;
                    }
                }
            }
        }
        // Tabs that follow with too little indent are not valid. They are part of the value here, so that parsing sees them.
        let mut index = newline + 1;
        while self.at_signed(index) == Some(b' ') {
            index += 1;
        }
        if self.at_signed(index) == Some(b'\t') {
            while matches!(self.at_signed(index), Some(b'\t' | b' ' | b'\r' | b'\n')) {
                index += 1;
            }
            newline = index - 1;
        } else if !self.block_scalar_keep {
            loop {
                let mut index = newline - 1;
                if self.at_signed(index) == Some(b'\r') {
                    index -= 1;
                }
                let last = index;
                while self.at_signed(index) == Some(b' ') {
                    index -= 1;
                }
                if self.at_signed(index) == Some(b'\n') && index >= self.pos as isize && index + 1 + indent as isize > last {
                    newline = index;
                } else {
                    break;
                }
            }
        }
        self.out.push(SCALAR);
        self.push_to((newline + 1) as usize, true);
        self.line_start()
    }

    fn plain_scalar(&mut self) -> State {
        let in_flow = self.flow_level > 0;
        // One past the last character of the scalar.
        let mut end = self.pos;
        let mut index = self.pos;
        while let Some(mut byte) = self.at(index) {
            if byte == b':' {
                let next = self.at(index + 1);
                if is_empty(next) || (in_flow && is_flow_indicator(next)) {
                    break;
                }
                end = index + 1;
            } else if is_empty(Some(byte)) {
                let mut next = self.at(index + 1);
                if byte == b'\r' {
                    if next == Some(b'\n') {
                        index += 1;
                        byte = b'\n';
                        next = self.at(index + 1);
                    } else {
                        end = index + 1;
                    }
                }
                if next == Some(b'#') || (in_flow && is_flow_indicator(next)) {
                    break;
                }
                if byte == b'\n' {
                    let Some(start) = self.continue_scalar(index + 1) else { break };
                    // Goes on, and still sees ` #`.
                    index = index.max(start.saturating_sub(2));
                }
            } else {
                if in_flow && is_flow_indicator(Some(byte)) {
                    break;
                }
                end = index + 1;
            }
            index += 1;
        }
        self.out.push(SCALAR);
        self.push_to(end, true);
        self.after_scalar()
    }

    fn push_count(&mut self, count: usize) -> usize {
        if count > 0 {
            self.out.push(&self.text[self.pos..self.pos + count]);
            self.pos += count;
        }
        count
    }

    fn push_to(&mut self, end: usize, allow_empty: bool) -> usize {
        let end = end.min(self.bytes.len());
        if end > self.pos {
            return self.push_count(end - self.pos);
        }
        if allow_empty {
            self.out.push("");
        }
        0
    }

    fn push_indicators(&mut self) -> usize {
        let mut count = 0;
        loop {
            match self.at(self.pos) {
                Some(b'!') => count += self.push_tag(),
                Some(b'&') => count += self.push_until(ends_anchor),
                Some(b'-' | b'?' | b':') => {
                    let in_flow = self.flow_level > 0;
                    let next = self.at(self.pos + 1);
                    if !is_empty(next) && !(in_flow && is_flow_indicator(next)) {
                        return count;
                    }
                    if in_flow {
                        self.flow_key = false;
                    } else {
                        self.indent_next = self.indent_value + 1;
                    }
                    count += self.push_count(1);
                }
                _ => return count,
            }
            count += self.push_spaces(true);
        }
    }

    fn push_tag(&mut self) -> usize {
        if self.at(self.pos + 1) == Some(b'<') {
            let mut index = self.pos + 2;
            while !is_empty(self.at(index)) && self.at(index) != Some(b'>') {
                index += 1;
            }
            let closed = self.at(index) == Some(b'>');
            return self.push_to(index + usize::from(closed), false);
        }
        let mut index = self.pos + 1;
        while let Some(byte) = self.at(index) {
            let is_hex = |byte: Option<u8>| byte.is_some_and(|byte| byte.is_ascii_hexdigit());
            if byte.is_ascii_alphanumeric() || b"-#;/?:@&=+$_.!~*'()".contains(&byte) {
                index += 1;
            } else if byte == b'%' && is_hex(self.at(index + 1)) && is_hex(self.at(index + 2)) {
                index += 3;
            } else {
                break;
            }
        }
        self.push_to(index, false)
    }

    fn push_newline(&mut self) -> usize {
        match (self.at(self.pos), self.at(self.pos + 1)) {
            (Some(b'\n'), _) => self.push_count(1),
            (Some(b'\r'), Some(b'\n')) => self.push_count(2),
            _ => 0,
        }
    }

    fn push_spaces(&mut self, allow_tabs: bool) -> usize {
        let count = self.bytes[self.pos..].iter().take_while(|b| **b == b' ' || (allow_tabs && **b == b'\t')).count();
        self.push_count(count)
    }

    fn push_until(&mut self, ends: fn(Option<u8>) -> bool) -> usize {
        let mut index = self.pos;
        while !ends(self.at(index)) {
            index += 1;
        }
        self.push_to(index, false)
    }
}
