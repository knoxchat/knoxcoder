use super::*;

/// editStack.test.ts `issue #118041: unicode character undo bug`: a change's text counts in UTF-16 code units, so
/// the BOM removed at offset 428 is one unit (2 bytes), not its 3 UTF-8 bytes.
#[test]
fn issue_118041_unicode_character_counts_in_utf16() {
    let mut element = SingleModelEditStackElement::new(ModelResource::new("file:///a.txt".into(), "file", PathBuf::from("/a.txt")), 1, "\n", vec![Selection::caret(Position::new(9, 1))]);
    let change = AppliedEdit { start: Position::new(0, 428), removed: "\u{feff}".into(), inserted: String::new() };
    element.append(vec![change], "\n", 2, vec![Selection::caret(Position::new(9, 0))]);
    assert_eq!(element.heap_size(), 4 + 4 + 1 + 1 + 20 + 20 + 4 + (4 + 4 + 4 + 2 + 4) + 168);
}
