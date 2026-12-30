//! The document text the parser and the queries read: a snapshot of one version of a text model, addressed in
//! UTF-8 bytes and tree-sitter points (row, byte column), the coordinates the tree itself uses.

use tree_sitter::Point;

use crate::tokens::ContentChange;

/// One version of a document. The tree reads it on whatever thread parses, so an implementation is an immutable
/// snapshot, not the live model.
pub trait TextSource {
    /// `getValueLength`, in bytes.
    fn len(&self) -> usize;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn line_count(&self) -> usize;

    /// The line's length in bytes, without its line break.
    fn line_length(&self, row: usize) -> usize;

    fn line_content(&self, row: usize) -> &str;

    fn offset_at(&self, position: Point) -> usize;

    fn position_at(&self, offset: usize) -> Point;

    /// `getNearestChunk`: the bytes from `offset` to the end of the chunk that holds it, empty at the end.
    fn chunk_at(&self, offset: usize) -> &[u8];

    fn eol(&self) -> &str;

    fn text_in_range(&self, start_offset: usize, end_offset: usize) -> String {
        let mut bytes = Vec::with_capacity(end_offset.saturating_sub(start_offset));
        let mut offset = start_offset;
        while offset < end_offset {
            let chunk = self.chunk_at(offset);
            if chunk.is_empty() {
                break;
            }
            let take = chunk.len().min(end_offset - offset);
            bytes.extend_from_slice(&chunk[..take]);
            offset += take;
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// A whole document in one string, with the line starts indexed.
#[derive(Clone, Debug)]
pub struct TextBuffer {
    text: String,
    eol: String,
    line_starts: Vec<usize>,
}

impl TextBuffer {
    /// The text as it is, its line breaks taken from the first break in it (`\n` without one).
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let eol = match text.find('\n') {
            Some(index) if index > 0 && text.as_bytes()[index - 1] == b'\r' => "\r\n",
            _ => "\n",
        };
        let mut line_starts = vec![0];
        line_starts.extend(text.match_indices('\n').map(|(index, _)| index + 1));
        TextBuffer {
            text,
            eol: eol.into(),
            line_starts,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// `ContentChange` applied to the text, as mirrorTextModel.ts `_acceptDeleteRange` and `_acceptInsertText` do:
    /// the line starts after the change move, the ones inside it are replaced.
    pub fn apply(&mut self, change: &ContentChange) {
        let start = change.range_offset;
        let end = start + change.range_length;
        self.text.replace_range(start..end, &change.text);
        let first = self.line_starts.partition_point(|&line_start| line_start <= start);
        let last = self.line_starts.partition_point(|&line_start| line_start <= end);
        let inserted = change.text.match_indices('\n').map(|(index, _)| start + index + 1);
        let inserted_count = change.text.matches('\n').count();
        self.line_starts.splice(first..last, inserted);
        for line_start in &mut self.line_starts[first + inserted_count..] {
            *line_start = *line_start + change.text.len() - change.range_length;
        }
    }

    fn line_end(&self, row: usize) -> usize {
        match self.line_starts.get(row + 1) {
            Some(&next) => {
                let mut end = next - 1;
                if end > self.line_starts[row] && self.text.as_bytes()[end - 1] == b'\r' {
                    end -= 1;
                }
                end
            }
            None => self.text.len(),
        }
    }
}

impl TextSource for TextBuffer {
    fn len(&self) -> usize {
        self.text.len()
    }

    fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    fn line_length(&self, row: usize) -> usize {
        self.line_end(row) - self.line_starts[row]
    }

    fn line_content(&self, row: usize) -> &str {
        &self.text[self.line_starts[row]..self.line_end(row)]
    }

    fn offset_at(&self, position: Point) -> usize {
        let row = position.row.min(self.line_starts.len() - 1);
        (self.line_starts[row] + position.column).min(self.line_end(row))
    }

    fn position_at(&self, offset: usize) -> Point {
        let offset = offset.min(self.text.len());
        let row = self.line_starts.partition_point(|&start| start <= offset) - 1;
        Point::new(row, offset - self.line_starts[row])
    }

    fn chunk_at(&self, offset: usize) -> &[u8] {
        self.text.as_bytes().get(offset..).unwrap_or_default()
    }

    fn eol(&self) -> &str {
        &self.eol
    }
}
