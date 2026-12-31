// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Text rules of the brain: what is a word, a date, a passage, a duplicate, a threat. Lexical only: no embeddings.

pub mod cjk;
pub mod ident;
pub mod minhash;
pub mod passage;
pub mod sanitize;
pub mod sketch;
pub mod valence;
pub mod when;
pub mod words;

use knox_util::js;

/// A text on one line, cut to `max` characters with an ellipsis.
pub fn flat(text: &str, max: usize) -> String {
    let words: Vec<&str> = text.split(js::is_space).filter(|word| !word.is_empty()).collect();
    let line = words.join(" ");
    if js::len(&line) <= max { line } else { format!("{}…", js::truncate(&line, max.saturating_sub(1))) }
}

/// `text.split(/(?<=[.!?。！？])\s+/)`, with line breaks as another separator when `lines` is set.
pub(crate) fn split_sentences(text: &str, lines: bool) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut ended) = (0, false);
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let separates: Option<fn(char) -> bool> = match c {
            _ if ended && js::is_space(c) => Some(js::is_space),
            '\n' if lines => Some(|c| c == '\n'),
            _ => None,
        };
        ended = matches!(c, '.' | '!' | '?' | '。' | '！' | '？');
        let Some(separates) = separates else { continue };
        while chars.next_if(|(_, next)| separates(*next)).is_some() {}
        parts.push(&text[start..at]);
        start = chars.peek().map_or(text.len(), |(next, _)| *next);
    }
    parts.push(&text[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::split_sentences;

    #[test]
    fn sentences() {
        assert_eq!(split_sentences("One. Two! 三。四 1.5 x", false), ["One.", "Two!", "三。四 1.5 x"]);
        assert_eq!(split_sentences("A.\n\n B\nC", false), ["A.", "B\nC"]);
        assert_eq!(split_sentences("A.\n\n B\n\nC", true), ["A.", "B", "C"]);
        assert_eq!(split_sentences("A. ", true), ["A.", ""]);
        assert_eq!(split_sentences("", true), [""]);
    }
}
