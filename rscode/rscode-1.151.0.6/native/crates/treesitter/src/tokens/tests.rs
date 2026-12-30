use std::sync::Arc;

use tree_sitter::Point;

use super::*;
use crate::text::TextBuffer;

fn capture(name: &str, start_index: usize, end_index: usize) -> QueryCapture {
    QueryCapture {
        name: Arc::from(name),
        start_index,
        end_index,
        start_position: Point::new(0, start_index),
        end_position: Point::new(0, end_index),
        bracket_indices: bracket_indices(name, &vec![b'('; end_index - start_index]),
        encoded_language_id: 1,
    }
}

fn tokens(captures: &[QueryCapture], start: usize, end: usize) -> Vec<(usize, Vec<String>)> {
    create_tokens_from_captures(captures, start, end, true, &Arc::from("source.ts"), 1)
        .expect("tokens")
        .into_iter()
        .map(|token| {
            (
                token.end_offset,
                token.scopes.iter().map(|scope| scope.to_string()).collect(),
            )
        })
        .collect()
}

fn scopes(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn no_captures_give_one_token_with_a_tree_and_none_without() {
    let base = Arc::from("source.ts");
    assert_eq!(
        create_tokens_from_captures(&[], 3, 10, true, &base, 1).expect("tokens"),
        vec![EndOffsetAndScopes {
            end_offset: 7,
            scopes: Vec::new(),
            bracket: Vec::new(),
            encoded_language_id: 1
        }]
    );
    assert!(create_tokens_from_captures(&[], 3, 10, false, &base, 1).is_none());
}

#[test]
fn gaps_take_the_base_scope() {
    assert_eq!(
        tokens(&[capture("a", 2, 4)], 0, 6),
        vec![
            (2, scopes(&["source.ts"])),
            (4, scopes(&["source.ts", "a"])),
            (6, scopes(&["source.ts"]))
        ]
    );
}

#[test]
fn a_capture_of_the_same_span_adds_its_scope() {
    assert_eq!(
        tokens(&[capture("a", 0, 3), capture("b", 0, 3)], 0, 3),
        vec![(3, scopes(&["source.ts", "a", "b"]))]
    );
}

#[test]
fn a_nested_capture_splits_its_parent() {
    assert_eq!(
        tokens(&[capture("a", 0, 6), capture("b", 2, 4)], 0, 6),
        vec![
            (2, scopes(&["source.ts", "a"])),
            (4, scopes(&["source.ts", "a", "b"])),
            (6, scopes(&["source.ts", "a"]))
        ]
    );
}

#[test]
fn captures_are_cut_to_the_range() {
    assert_eq!(
        tokens(&[capture("a", 0, 10)], 4, 8),
        vec![(4, scopes(&["source.ts", "a"]))]
    );
}

#[test]
fn punctuation_captures_carry_their_brackets() {
    let tokens = create_tokens_from_captures(
        &[capture("punctuation.bracket", 2, 4)],
        0,
        4,
        true,
        &Arc::from("source.ts"),
        1,
    )
    .expect("tokens");
    assert_eq!(tokens[1].bracket, [2, 3]);
    assert!(bracket_indices("keyword", b"()").is_empty());
}

#[test]
fn range_tokens_become_store_updates() {
    let tokens = [
        EndOffsetToken {
            end_offset: 3,
            metadata: 1,
        },
        EndOffsetToken {
            end_offset: 5,
            metadata: 2,
        },
    ];
    assert_eq!(
        range_tokens_as_updates(10, &tokens, None),
        vec![
            TokenUpdate {
                start_offset_inclusive: 10,
                length: 3,
                token: 1
            },
            TokenUpdate {
                start_offset_inclusive: 13,
                length: 2,
                token: 2
            }
        ]
    );
    assert_eq!(
        range_tokens_as_updates(10, &tokens, Some(4)),
        vec![TokenUpdate {
            start_offset_inclusive: 14,
            length: 1,
            token: 2
        }]
    );
}

#[test]
fn likely_relevant_lines_are_the_less_indented_ones_above() {
    let text = TextBuffer::new("a\n\tb\n\n\t\t\n\t\tc");
    assert_eq!(
        find_likely_relevant_lines(&text, 4),
        vec!["a".to_owned(), "\tb".to_owned()]
    );
    assert!(find_likely_relevant_lines(&text, 0).is_empty());
}

#[test]
fn overlapping_changes_start_after_the_previous_chunk() {
    let text = TextBuffer::new("0123456789\n0123456789\n");
    let change = |start: usize, end: usize| RangeChange {
        new_range: TextRange::new(text.position_at(start), text.position_at(end)),
        new_range_start_offset: start,
        new_range_end_offset: end,
    };
    let chunks = chunk_range_changes(&[change(0, 10), change(5, 20)], &text);
    assert_eq!(
        chunks
            .iter()
            .map(|chunk| (chunk.start_offset, chunk.end_offset))
            .collect::<Vec<_>>(),
        vec![(0, 10), (11, 20)]
    );
    let chunks = chunk_range_changes(&[change(0, 4), change(2, 3)], &text);
    assert_eq!(chunks.len(), 1);
}

#[test]
fn long_changes_are_chunked() {
    let content = "x\n".repeat(2500);
    let text = TextBuffer::new(content.as_str());
    let change = RangeChange {
        new_range: TextRange::new(Point::new(0, 0), Point::new(2500, 0)),
        new_range_start_offset: 0,
        new_range_end_offset: content.len(),
    };
    let rows: Vec<_> = chunk_range_changes(&[change], &text)
        .iter()
        .map(|chunk| (chunk.range.start.row, chunk.range.end.row))
        .collect();
    assert_eq!(rows, vec![(0, 1000), (1001, 2000), (2001, 2500)]);
}

#[test]
fn edits_guess_tokens_until_the_next_tree() {
    let mut tokens = TreeSitterTokens::new(10, 1, 7);
    tokens.handle_content_changed(
        &[ContentChange {
            range: TextRange::new(Point::new(0, 5), Point::new(0, 5)),
            range_offset: 5,
            range_length: 0,
            text: "xy".to_owned(),
        }],
        2,
        12,
    );
    assert_eq!(tokens.guess_version, 2);
    assert_eq!(
        tokens.token_store.get_token_at(11),
        Some(TokenUpdate {
            start_offset_inclusive: 0,
            length: 12,
            token: 7
        })
    );
    assert!(!tokens.has_tokens(Some((0, 12))));
    assert!(tokens.has_tokens(None));

    tokens.handle_content_changed(
        &[ContentChange {
            range: TextRange::new(Point::new(0, 2), Point::new(0, 5)),
            range_offset: 2,
            range_length: 3,
            text: String::new(),
        }],
        3,
        9,
    );
    assert_eq!(tokens.get_tokens(0, 9), vec![2, 7, 9, 7]);

    tokens.update_tokens_in_store(
        3,
        &[TokensUpdate {
            old_range_length: None,
            new_tokens: vec![
                TokenUpdate {
                    start_offset_inclusive: 0,
                    length: 4,
                    token: 1,
                },
                TokenUpdate {
                    start_offset_inclusive: 4,
                    length: 5,
                    token: 2,
                },
            ],
        }],
        TokenQuality::Accurate,
    );
    assert_eq!(tokens.accurate_version, 3);
    assert_eq!(tokens.get_tokens(0, 9), vec![4, 1, 9, 2]);
    assert!(tokens.has_tokens(Some((0, 9))));
    assert!(tokens.range_has_tokens(0, 9, TokenQuality::Accurate));
    assert!(
        tokens.get_needs_refresh().is_empty()
            || needs_refresh_changes(&tokens.get_needs_refresh(), &TextBuffer::new("012345678"))
                .iter()
                .all(|change| change.new_range_end_offset <= 9)
    );
}

fn ranges(tokens: &TreeSitterTokens) -> Vec<(usize, usize)> {
    let needs_refresh = tokens.get_needs_refresh();
    needs_refresh.iter().map(|range| (range.start_offset, range.end_offset)).collect()
}

#[test]
fn a_range_marked_for_refresh_is_stale_until_tokens_replace_it() {
    let token = |start_offset_inclusive| TokenUpdate {
        start_offset_inclusive,
        length: 4,
        token: 1,
    };
    let accurate = |tokens: &mut TreeSitterTokens, version, new_tokens| {
        let update = TokensUpdate {
            old_range_length: None,
            new_tokens,
        };
        tokens.update_tokens_in_store(version, &[update], TokenQuality::Accurate);
    };
    let mut tokens = TreeSitterTokens::new(20, 1, 0);
    accurate(&mut tokens, 1, (0..5).map(|index| token(index * 4)).collect());
    assert_eq!(ranges(&tokens), []);

    // The range itself, not the three tokens it touches (4 to 16).
    tokens.mark_for_refresh(5, 14);
    assert_eq!(ranges(&tokens), [(5, 14)]);
    assert!(!tokens.range_has_tokens(13, 16, TokenQuality::ViewportGuess));
    assert!(tokens.range_has_tokens(14, 16, TokenQuality::Accurate));
    assert!(tokens.range_has_tokens(5, 14, TokenQuality::None));

    // Two bytes typed in the first token: it is an edit guess, and the stale range moves by two.
    tokens.handle_content_changed(
        &[ContentChange {
            range: TextRange::new(Point::new(0, 2), Point::new(0, 2)),
            range_offset: 2,
            range_length: 0,
            text: "xy".to_owned(),
        }],
        2,
        22,
    );
    assert_eq!(ranges(&tokens), [(0, 6), (7, 16)]);

    accurate(&mut tokens, 2, vec![token(10)]);
    assert_eq!(ranges(&tokens), [(0, 6), (7, 10), (14, 16)]);
    assert!(!tokens.range_has_tokens(8, 9, TokenQuality::Accurate));
    assert!(tokens.range_has_tokens(10, 14, TokenQuality::Accurate));
}
