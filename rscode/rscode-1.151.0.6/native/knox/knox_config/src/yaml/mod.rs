// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! YAML as the npm package `yaml` 2.9 reads and writes it: YAML 1.2 with the core schema, the same values, the same text and the same
//! error messages. 2.x windows read and write the same files, and people see the messages.
//!
//! The port of <https://github.com/eemeli/yaml> (ISC licence) leaves out YAML 1.1, the tags `!!binary`, `!!omap`, `!!pairs`, `!!set` and
//! `!!timestamp`, and options nothing uses.

mod compose;
mod lexer;
mod node;
mod parser;
mod scalar;
mod stringify;
#[cfg(test)]
mod tests;

pub use node::{Content, Document, Node, NumberFormat, Pair, Scalar, ScalarValue, Style};
pub use stringify::Options;

use anyhow::Result;
use compose::At;
use knox_util::js;
use serde_json::Value;

/// How often an anchor may be used, counting the aliases in aliases.
pub const MAX_ALIAS_COUNT: usize = 100;

/// Something that is not valid in a document.
#[derive(Clone, Debug)]
pub struct Error {
    pub message: String,
    at: (usize, usize),
    /// One character from `at.0`.
    is_point: bool,
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl Error {
    fn new(at: At, message: impl Into<String>) -> Self {
        let (at, is_point) = match at {
            At::Range(start, end) => ((start, end), false),
            At::Point(start) => ((start, start), true),
        };
        Self { message: message.into(), at, is_point }
    }

    /// Adds the place in `source` and shows the line.
    fn show_in(&mut self, source: &str) {
        let boundary = |offset: usize| source.floor_char_boundary(offset);
        // The line of an offset and the column in UTF-16 units, both from 1.
        let position = |offset: usize| {
            let before = &source[..boundary(offset)];
            let start = before.rfind('\n').map_or(0, |index| index + 1);
            (before.matches('\n').count() + 1, js::len(&before[start..]) + 1, start)
        };
        let (line, column, line_start) = position(self.at.0);
        self.message.push_str(&format!(" at line {line}, column {column}"));
        let line_at = |start: usize| source[start..].split_inclusive('\n').next().unwrap_or_default();
        let mut text = line_at(line_start).trim_end_matches(['\n', '\r']).to_string();
        let mut pointer = column - 1;
        if pointer >= 60 && js::len(&text) > 80 {
            let start = (pointer - 39).min(js::len(&text) - 79);
            text = format!("…{}", js::slice(&text, start as isize, None));
            pointer -= start - 1;
        }
        if js::len(&text) > 80 {
            text = format!("{}…", js::truncate(&text, 79));
        }
        if line > 1 && js::truncate(&text, pointer).chars().all(|char| char == ' ') {
            // The error is at the start of its line: the line before it helps.
            let previous = line_at(source[..line_start - 1].rfind('\n').map_or(0, |index| index + 1));
            let previous = if js::len(previous) > 80 { format!("{}…\n", js::truncate(previous, 79)) } else { previous.to_string() };
            text.insert_str(0, &previous);
        }
        if text.chars().all(|char| char == ' ') {
            return;
        }
        let mut count = 1;
        if !self.is_point {
            let (end_line, end_column, _) = position(self.at.1);
            if end_line == line && end_column > column {
                count = (end_column - column).min(80_usize.saturating_sub(pointer)).max(1);
            }
        }
        self.message.push_str(&format!(":\n\n{text}\n{}{}\n", " ".repeat(pointer), "^".repeat(count)));
    }
}

impl Document {
    /// Reads one document. Errors are in the document, and their messages do not say where.
    pub fn parse(source: &str) -> Self {
        let mut documents = compose::compose(parser::parse(source), source.len());
        let second = documents.get(1).map(|second| second.range);
        let mut first = documents.swap_remove(0);
        if let Some(range) = second {
            let message = "Source contains multiple documents; please use YAML.parseAllDocuments()";
            first.errors.push(Error::new(At::Range(range[0], range[1]), message));
        }
        first
    }

    /// Reads one document. The messages of its errors show the line.
    pub fn parse_pretty(source: &str) -> Self {
        let mut document = Self::parse(source);
        document.errors.iter_mut().chain(&mut document.warnings).for_each(|error| error.show_in(source));
        document
    }
}

/// The value of a YAML text, or its first error.
pub fn parse(source: &str) -> Result<Value> {
    let mut document = Document::parse(source);
    if !document.errors.is_empty() {
        let mut error = document.errors.swap_remove(0);
        error.show_in(source);
        return Err(error.into());
    }
    document.to_value(MAX_ALIAS_COUNT)
}

/// `value` as a YAML text.
pub fn stringify(value: &Value) -> String {
    stringify_with(value, &Options::default())
}

pub fn stringify_with(value: &Value, options: &Options) -> String {
    stringify::document(&Document::new(value), options)
}
