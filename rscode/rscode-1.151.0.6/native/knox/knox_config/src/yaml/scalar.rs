// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The text of scalars: folding lines, escapes and the indentation of block scalars. Errors come with their offset in the source.

type Errors = Vec<(usize, String)>;

pub fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn json_string(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

pub fn is_blank(char: char) -> bool {
    matches!(char, ' ' | '\t')
}

pub fn plain(source: &str, errors: &mut Errors) -> String {
    let bad = match source.chars().next() {
        Some('\t') => Some("a tab character".to_string()),
        Some(',') => Some("flow indicator character ,".into()),
        Some('%') => Some("directive indicator character %".into()),
        Some(char @ ('|' | '>')) => Some(format!("block scalar indicator {char}")),
        Some(char @ ('@' | '`')) => Some(format!("reserved character {char}")),
        _ => None,
    };
    if let Some(bad) = bad {
        errors.push((0, format!("Plain value cannot start with {bad}")));
    }
    unfold_lines(source)
}

pub fn single_quoted(source: &str, errors: &mut Errors) -> String {
    if source.len() == 1 || !source.ends_with('\'') {
        errors.push((source.len(), "Missing closing 'quote".into()));
    }
    let mut inner = source.chars();
    inner.next();
    inner.next_back();
    unfold_lines(inner.as_str()).replace("''", "'")
}

/// One line end is a space; more are one line end less.
fn unfold_lines(source: &str) -> String {
    let Some((first, rest)) = source.split_once('\n') else { return source.to_string() };
    let without_return = |line: &str| line.strip_suffix('\r').unwrap_or(line).to_string();
    let mut result = without_return(first).trim_end_matches(is_blank).to_string();
    let mut separator = ' ';
    let (middle, last) = rest.rsplit_once('\n').map_or((None, rest), |(middle, last)| (Some(middle), last));
    for line in middle.into_iter().flat_map(|middle| middle.split('\n')) {
        let line = without_return(line);
        let line = line.trim_matches(is_blank);
        if !line.is_empty() {
            result.push(separator);
            result.push_str(line);
            separator = ' ';
        } else if separator == '\n' {
            result.push(separator);
        } else {
            separator = '\n';
        }
    }
    result.push(separator);
    result.push_str(last.trim_start_matches(is_blank));
    result
}

pub fn double_quoted(source: &str, errors: &mut Errors) -> String {
    let chars: Vec<(usize, char)> = source.char_indices().collect();
    let at = |index: usize| chars.get(index).map(|(_, char)| *char);
    let blank = |char: Option<char>| char.is_some_and(is_blank);
    // UTF-16, because two \u escapes can make one character.
    let mut result: Vec<u16> = Vec::new();
    let mut index = 1;
    while index + 1 < chars.len() {
        let char = chars[index].1;
        match char {
            '\r' if at(index + 1) == Some('\n') => {}
            '\n' => {
                let mut newlines = 0;
                while let Some(next @ (' ' | '\t' | '\n' | '\r')) = at(index + 1) {
                    if next == '\r' && at(index + 2) != Some('\n') {
                        break;
                    }
                    newlines += usize::from(next == '\n');
                    index += 1;
                }
                if newlines == 0 {
                    push(&mut result, ' ');
                }
                (0..newlines).for_each(|_| push(&mut result, '\n'));
            }
            '\\' => {
                index += 1;
                let escaped = at(index);
                if let Some(char) = escaped.and_then(escape_code) {
                    push(&mut result, char);
                } else if escaped == Some('\n') || (escaped == Some('\r') && at(index + 1) == Some('\n')) {
                    // An escaped line end adds nothing, but the next line is still trimmed.
                    index += usize::from(escaped == Some('\r'));
                    while blank(at(index + 1)) {
                        index += 1;
                    }
                } else if let Some(kind @ ('x' | 'u' | 'U')) = escaped {
                    let length = match kind {
                        'x' => 2,
                        'u' => 4,
                        _ => 8,
                    };
                    let digits: String = chars.iter().skip(index + 1).take(length).map(|(_, char)| char).collect();
                    let valid = digits.len() == length && digits.bytes().all(|byte| byte.is_ascii_hexdigit());
                    let code = u32::from_str_radix(&digits, 16).ok().filter(|code| valid && *code <= 0x10_ffff);
                    match code.map(|code| (char::from_u32(code), code)) {
                        Some((Some(char), _)) => push(&mut result, char),
                        Some((None, surrogate)) => {
                            // Half a character. The other half makes it whole.
                            result.push(surrogate as u16);
                        }
                        None => {
                            let raw: String = chars.iter().skip(index - 1).take(length + 2).map(|(_, char)| char).collect();
                            errors.push((chars[index - 1].0, format!("Invalid escape sequence {raw}")));
                            result.extend(raw.encode_utf16());
                        }
                    }
                    index += length;
                } else {
                    let raw: String = chars[index - 1..chars.len().min(index + 1)].iter().map(|(_, char)| char).collect();
                    errors.push((chars[index - 1].0, format!("Invalid escape sequence {raw}")));
                    result.extend(raw.encode_utf16());
                }
            }
            ' ' | '\t' => {
                let start = index;
                while blank(at(index + 1)) {
                    index += 1;
                }
                let ends_line = at(index + 1) == Some('\n') || (at(index + 1) == Some('\r') && at(index + 2) == Some('\n'));
                if !ends_line {
                    chars[start..=index].iter().for_each(|(_, char)| push(&mut result, *char));
                }
            }
            char => push(&mut result, char),
        }
        index += 1;
    }
    if source.len() == 1 || !source.ends_with('"') {
        errors.push((source.len(), "Missing closing \"quote".into()));
    }
    String::from_utf16_lossy(&result)
}

fn push(text: &mut Vec<u16>, char: char) {
    text.extend(char.encode_utf16(&mut [0; 2]).iter());
}

fn escape_code(char: char) -> Option<char> {
    Some(match char {
        '0' => '\0',
        'a' => '\u{7}',
        'b' => '\u{8}',
        'e' => '\u{1b}',
        'f' => '\u{c}',
        'n' => '\n',
        'r' => '\r',
        't' | '\t' => '\t',
        'v' => '\u{b}',
        'N' => '\u{85}',
        '_' => '\u{a0}',
        'L' => '\u{2028}',
        'P' => '\u{2029}',
        ' ' | '"' | '/' | '\\' => char,
        _ => return None,
    })
}

/// A block scalar, with what its header says.
pub struct Block {
    pub folded: bool,
    /// 0 when the header has none.
    pub indent: usize,
    pub chomp: Option<char>,
    pub parent_indent: usize,
    pub at_root: bool,
}

impl Block {
    pub fn value(&self, source: &str, errors: &mut Errors) -> String {
        if source.is_empty() {
            return String::new();
        }
        let lines: Vec<(usize, &str)> = source
            .split('\n')
            .map(|line| {
                let content = line.trim_start_matches(' ');
                (line.len() - content.len(), content)
            })
            .collect();
        let is_empty = |content: &str| matches!(content, "" | "\r");
        // Where the empty lines at the end start.
        let mut chomp_start = lines.iter().rposition(|(_, content)| !is_empty(content)).map_or(0, |index| index + 1);
        if chomp_start == 0 {
            return if self.chomp == Some('+') { "\n".repeat((lines.len() - 1).max(1)) } else { String::new() };
        }
        let mut trim = self.parent_indent + self.indent;
        let mut offset = 0;
        let mut content_start = 0;
        for (index, (indent, content)) in lines[..chomp_start].iter().enumerate() {
            if is_empty(content) {
                if self.indent == 0 && *indent > trim {
                    trim = *indent;
                }
            } else {
                if *indent < trim {
                    let message = "Block scalars with more-indented leading empty lines must use an explicit indentation indicator";
                    errors.push((offset + indent, message.into()));
                }
                if self.indent == 0 {
                    trim = *indent;
                }
                content_start = index;
                if trim == 0 && !self.at_root {
                    errors.push((offset, "Block scalar values in collections must be indented".into()));
                }
                break;
            }
            offset += indent + content.len() + 1;
        }
        // Empty lines at the end with more indent are content.
        if let Some(last) = lines.iter().rposition(|(indent, _)| *indent > trim).filter(|last| *last >= chomp_start) {
            chomp_start = last + 1;
        }
        let rest_of = |indent: usize| " ".repeat(indent.saturating_sub(trim));
        let mut value = String::new();
        for (indent, _) in &lines[..content_start] {
            value.push_str(&rest_of(*indent));
            value.push('\n');
        }
        let mut separator = "";
        let mut previous_more_indented = false;
        for (indent, content) in &lines[content_start..chomp_start] {
            offset += indent + content.len() + 1;
            let mut indent = *indent;
            let (content, return_length) = content.strip_suffix('\r').map_or((*content, 0), |content| (content, 1));
            if !content.is_empty() && indent < trim {
                let than = if self.indent > 0 { "explicit indentation indicator" } else { "first line" };
                let message = format!("Block scalar lines must not be less indented than their {than}");
                errors.push((offset - content.len() - return_length - 1, message));
                indent = 0;
            }
            if !self.folded {
                value.push_str(separator);
                value.push_str(&rest_of(indent));
                value.push_str(content);
                separator = "\n";
            } else if indent > trim || content.starts_with('\t') {
                if separator == " " {
                    separator = "\n";
                } else if !previous_more_indented && separator == "\n" {
                    separator = "\n\n";
                }
                value.push_str(separator);
                value.push_str(&rest_of(indent));
                value.push_str(content);
                separator = "\n";
                previous_more_indented = true;
            } else if content.is_empty() {
                if separator == "\n" {
                    value.push('\n');
                } else {
                    separator = "\n";
                }
            } else {
                value.push_str(separator);
                value.push_str(content);
                separator = " ";
                previous_more_indented = false;
            }
        }
        match self.chomp {
            Some('-') => {}
            Some(_) => {
                for (indent, _) in &lines[chomp_start..] {
                    value.push('\n');
                    value.push_str(&rest_of(*indent));
                }
                if !value.ends_with('\n') {
                    value.push('\n');
                }
            }
            None => value.push('\n'),
        }
        value
    }
}
