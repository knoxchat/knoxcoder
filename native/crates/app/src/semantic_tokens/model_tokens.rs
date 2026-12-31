//! sparseMultilineTokens.ts and the semantic part of tokenizationTextModelPart.ts: the semantic tokens a text model
//! keeps, moved by its edits.

use super::TokenStyle;
use crate::editor::ContentChange;

/// A styled token: 0-based line, UTF-16 columns.
#[derive(Clone, Debug, PartialEq)]
pub struct SemanticToken {
    pub line: usize,
    pub start: u32,
    pub end: u32,
    pub style: TokenStyle,
}

/// `tokenization.setSemanticTokens` and `hasCompleteSemanticTokens` of one model.
#[derive(Debug, Default)]
pub struct ModelSemanticTokens {
    /// Sorted by line, then start.
    pub tokens: Vec<SemanticToken>,
    pub complete: bool,
    /// The changes since the model's document request went out (`_fetchDocumentSemanticTokensNow`'s content
    /// change listener); `None` while no request runs.
    pub pending_changes: Option<Vec<ContentChange>>,
}

impl ModelSemanticTokens {
    pub fn set(&mut self, tokens: Vec<SemanticToken>, complete: bool) {
        self.tokens = tokens;
        self.complete = complete;
    }

    /// `acceptEdit` of the model's content change.
    pub fn accept_edit(&mut self, change: &ContentChange) {
        apply_content_change(&mut self.tokens, change);
        if let Some(pending) = &mut self.pending_changes {
            pending.push(change.clone());
        }
    }
}

/// `SparseMultilineTokens.acceptEdit`: the delete, then the insert of one change, on 0-based lines.
pub fn apply_content_change(tokens: &mut Vec<SemanticToken>, change: &ContentChange) {
    let (start_line, end_line) = (change.start_line - 1, change.end_line - 1);
    let (start, end) = (change.start_column as i64 - 1, change.end_column as i64 - 1);
    if start_line != end_line || start != end {
        accept_delete_range(tokens, start_line, start, end_line, end);
    }
    let text = change.text.replace("\r\n", "\n").replace('\r', "\n");
    let eol_count = text.matches('\n').count();
    let first_line_length = text.split('\n').next().map_or(0, |line| line.encode_utf16().count()) as i64;
    let last_line_length = text.rsplit('\n').next().map_or(0, |line| line.encode_utf16().count()) as i64;
    if eol_count == 0 && first_line_length == 0 {
        return;
    }
    let one_word_character = eol_count == 0 && first_line_length == 1 && text.starts_with(|c: char| c.is_ascii_alphanumeric());
    accept_insert_text(tokens, start_line, start, eol_count, first_line_length, last_line_length, one_word_character);
}

/// `SparseMultilineTokensStorage.acceptDeleteRange`
fn accept_delete_range(tokens: &mut Vec<SemanticToken>, start_line: usize, start: i64, end_line: usize, end: i64) {
    let deleted_lines = end_line - start_line;
    tokens.retain_mut(|token| {
        let (token_start, token_end) = (token.start as i64, token.end as i64);
        if token.line < start_line || (token.line == start_line && token_end <= start) {
            return true;
        }
        let ends_after = token.line == end_line && token_end > end;
        if token.line == start_line && token_start < start {
            token.end = if ends_after { (token_end - (end - start)) as u32 } else { start as u32 };
        } else if token.line == start_line && token_start == start {
            if !ends_after {
                return false;
            }
            token.end = (token_end - (end - start)) as u32;
        } else if token.line < end_line || (token.line == end_line && token_start < end) {
            if !ends_after {
                return false;
            }
            (token.line, token.start, token.end) = (start_line, start as u32, (start + token_end - end) as u32);
        } else if token.line > end_line {
            token.line -= deleted_lines;
        } else {
            token.line -= deleted_lines;
            (token.start, token.end) = ((token_start - (end - start)) as u32, (token_end - (end - start)) as u32);
        }
        true
    });
}

/// `SparseMultilineTokensStorage.acceptInsertText`: a token grows by one typed word character at its edges.
fn accept_insert_text(tokens: &mut [SemanticToken], line: usize, character: i64, eol_count: usize, first_line_length: i64, last_line_length: i64, one_word_character: bool) {
    for token in tokens {
        let (start, end) = (token.start as i64, token.end as i64);
        if token.line < line || (token.line == line && end < character) {
            continue;
        }
        if token.line == line && end == character {
            if one_word_character {
                token.end += 1;
            }
            continue;
        }
        if token.line == line && start < character && character < end {
            token.end = if eol_count == 0 { (end + first_line_length) as u32 } else { character as u32 };
            continue;
        }
        if token.line == line && start == character && one_word_character {
            continue;
        }
        if token.line != line {
            token.line += eol_count;
            continue;
        }
        token.line += eol_count;
        if eol_count == 0 {
            (token.start, token.end) = ((start + first_line_length) as u32, (end + first_line_length) as u32);
        } else {
            let new_start = last_line_length + (start - character);
            (token.start, token.end) = (new_start as u32, (new_start + end - start) as u32);
        }
    }
}
