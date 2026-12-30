use super::*;

fn t(start_offset_inclusive: usize, length: usize, token: u32) -> TokenUpdate {
    TokenUpdate {
        start_offset_inclusive,
        length,
        token,
    }
}

#[test]
fn a_node_is_16_bytes_and_a_list_64() {
    assert_eq!(std::mem::size_of::<Node>(), 16);
    assert_eq!(std::mem::size_of::<ListNode>(), 64);
}

#[test]
fn creates_balanced_tree_structure() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[t(0, 2, 1), t(2, 2, 2), t(4, 2, 3), t(6, 2, 4)],
        TokenQuality::Accurate,
    );

    let root = store.root();
    assert_eq!(root.children().len(), 2);
    assert_eq!(root.children()[0].length(), 4);
    assert_eq!(root.children()[1].length(), 4);
}

#[test]
fn creates_deep_tree_structure() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[
            t(0, 1, 1),
            t(1, 1, 2),
            t(2, 1, 3),
            t(3, 1, 4),
            t(4, 1, 5),
            t(5, 1, 6),
            t(6, 1, 7),
            t(7, 1, 8),
        ],
        TokenQuality::Accurate,
    );

    // Upstream's append-built tree is 2 x 2 x 2; the bottom-up build fills lists of 3.
    let root = store.root();
    assert_eq!(root.height(), 2);
    assert_eq!(root.children().len(), 3);
    assert_eq!(root.children()[0].children().len(), 3);
    assert_eq!(root.children()[2].children().len(), 2);
}

#[test]
fn updates_single_token_in_middle() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[t(0, 3, 1), t(3, 3, 2), t(6, 3, 3)],
        TokenQuality::Accurate,
    );

    store.update(3, &[t(3, 3, 4)], TokenQuality::Accurate);

    let tokens = store.root();
    assert_eq!(tokens.children()[0].as_leaf().unwrap().token, 1);
    assert_eq!(tokens.children()[1].as_leaf().unwrap().token, 4);
    assert_eq!(tokens.children()[2].as_leaf().unwrap().token, 3);
}

#[test]
fn updates_multiple_consecutive_tokens() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[t(0, 3, 1), t(3, 3, 2), t(6, 3, 3)],
        TokenQuality::Accurate,
    );

    store.update(6, &[t(3, 3, 4), t(6, 3, 5)], TokenQuality::Accurate);

    let tokens = store.root();
    assert_eq!(tokens.children()[0].as_leaf().unwrap().token, 1);
    assert_eq!(tokens.children()[1].as_leaf().unwrap().token, 4);
    assert_eq!(tokens.children()[2].as_leaf().unwrap().token, 5);
}

#[test]
fn updates_tokens_at_start_of_document() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[t(0, 3, 1), t(3, 3, 2), t(6, 3, 3)],
        TokenQuality::Accurate,
    );

    store.update(3, &[t(0, 3, 4)], TokenQuality::Accurate);

    let tokens = store.root();
    assert_eq!(tokens.children()[0].as_leaf().unwrap().token, 4);
    assert_eq!(tokens.children()[1].as_leaf().unwrap().token, 2);
    assert_eq!(tokens.children()[2].as_leaf().unwrap().token, 3);
}

#[test]
fn updates_tokens_at_end_of_document() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[t(0, 3, 1), t(3, 3, 2), t(6, 3, 3)],
        TokenQuality::Accurate,
    );

    store.update(3, &[t(6, 3, 4)], TokenQuality::Accurate);

    let tokens = store.root();
    assert_eq!(tokens.children()[0].as_leaf().unwrap().token, 1);
    assert_eq!(tokens.children()[1].as_leaf().unwrap().token, 2);
    assert_eq!(tokens.children()[2].as_leaf().unwrap().token, 4);
}

#[test]
fn updates_length_of_tokens() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[t(0, 3, 1), t(3, 3, 2), t(6, 3, 3)],
        TokenQuality::Accurate,
    );

    store.update(6, &[t(3, 5, 4)], TokenQuality::Accurate);

    let tokens = store.root();
    assert_eq!(tokens.children()[0].as_leaf().unwrap().token, 1);
    assert_eq!(tokens.children()[0].length(), 3);
    assert_eq!(tokens.children()[1].as_leaf().unwrap().token, 4);
    assert_eq!(tokens.children()[1].length(), 5);
}

#[test]
fn update_deeply_nested_tree_with_new_token_length_in_the_middle() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[
            t(0, 1, 1),
            t(1, 1, 2),
            t(2, 1, 3),
            t(3, 1, 4),
            t(4, 1, 5),
            t(5, 1, 6),
            t(6, 1, 7),
            t(7, 1, 8),
        ],
        TokenQuality::Accurate,
    );

    store.update(3, &[t(3, 3, 9)], TokenQuality::Accurate);

    let root = store.root();
    assert_eq!(root.children().len(), 3);
    assert_eq!(root.children()[0].children().len(), 2);

    assert_eq!(root.children()[0].length(), 2);
    assert_eq!(root.children()[1].length(), 4);
    assert_eq!(root.children()[2].length(), 2);
}

#[test]
fn update_deeply_nested_tree_with_a_range_of_tokens_that_causes_tokens_to_split() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[
            t(0, 3, 1),
            t(3, 3, 2),
            t(6, 4, 3),
            t(10, 5, 4),
            t(15, 4, 5),
            t(19, 3, 6),
            t(22, 5, 7),
            t(27, 3, 8),
        ],
        TokenQuality::Accurate,
    );

    store.update(8, &[t(12, 4, 9), t(16, 4, 10)], TokenQuality::Accurate);

    let root = store.root();
    assert_eq!(root.children().len(), 2);
    assert_eq!(root.children()[0].children().len(), 2);

    assert_eq!(root.children()[0].length(), 12);
    assert_eq!(root.children()[1].length(), 18);
}

#[test]
fn get_tokens_in_range_returns_tokens_in_middle_of_document() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[t(0, 3, 1), t(3, 3, 2), t(6, 3, 3)],
        TokenQuality::Accurate,
    );

    let tokens = store.get_tokens_in_range(3, 6);
    assert_eq!(tokens, vec![t(3, 3, 2)]);
}

#[test]
fn get_tokens_in_range_returns_tokens_at_start_of_document() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[t(0, 3, 1), t(3, 3, 2), t(6, 3, 3)],
        TokenQuality::Accurate,
    );

    let tokens = store.get_tokens_in_range(0, 3);
    assert_eq!(tokens, vec![t(0, 3, 1)]);
}

#[test]
fn get_tokens_in_range_returns_tokens_at_end_of_document() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[t(0, 3, 1), t(3, 3, 2), t(6, 3, 3)],
        TokenQuality::Accurate,
    );

    let tokens = store.get_tokens_in_range(6, 9);
    assert_eq!(tokens, vec![t(6, 3, 3)]);
}

#[test]
fn get_tokens_in_range_returns_multiple_tokens_across_nodes() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[
            t(0, 1, 1),
            t(1, 1, 2),
            t(2, 1, 3),
            t(3, 1, 4),
            t(4, 1, 5),
            t(5, 1, 6),
        ],
        TokenQuality::Accurate,
    );

    let tokens = store.get_tokens_in_range(2, 5);
    assert_eq!(tokens, vec![t(2, 1, 3), t(3, 1, 4), t(4, 1, 5)]);
}

#[test]
fn realistic_scenario_two() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[
            t(0, 5, 196676),
            t(5, 1, 32836),
            t(6, 1, 557124),
            t(7, 4, 32836),
            t(11, 3, 32836),
            t(14, 3, 32836),
            t(17, 5, 196676),
            t(22, 1, 32836),
            t(23, 1, 557124),
            t(24, 4, 32836),
            t(28, 2, 32836),
            t(30, 1, 32836),
        ],
        TokenQuality::Accurate,
    );
    let tokens0 = store.get_tokens_in_range(0, 16);
    assert_eq!(
        tokens0,
        vec![
            t(0, 5, 196676),
            t(5, 1, 32836),
            t(6, 1, 557124),
            t(7, 4, 32836),
            t(11, 3, 32836),
            t(14, 2, 32836)
        ]
    );

    store.update(
        14,
        &[
            t(0, 5, 196676),
            t(5, 1, 32836),
            t(6, 1, 557124),
            t(7, 4, 32836),
            t(11, 2, 32836),
            t(13, 3, 32836),
        ],
        TokenQuality::Accurate,
    );

    let tokens = store.get_tokens_in_range(0, 16);
    assert_eq!(
        tokens,
        vec![
            t(0, 5, 196676),
            t(5, 1, 32836),
            t(6, 1, 557124),
            t(7, 4, 32836),
            t(11, 2, 32836),
            t(13, 3, 32836)
        ]
    );
}

#[test]
fn realistic_scenario_three() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[
            t(0, 5, 164164),
            t(5, 1, 32836),
            t(6, 5, 164164),
            t(11, 2, 32836),
            t(13, 5, 196676),
            t(18, 1, 32836),
            t(19, 12, 557124),
            t(31, 4, 32836),
            t(35, 1, 32836),
            t(36, 11, 196676),
            t(47, 3, 32836),
            t(50, 2, 32836),
            t(52, 7, 327748),
            t(59, 1, 98372),
            t(60, 1, 32836),
            t(61, 19, 557124),
            t(80, 1, 32836),
            t(81, 2, 32836),
            t(83, 6, 32836),
            t(89, 4, 32836),
            t(93, 3, 32836),
        ],
        TokenQuality::Accurate,
    );
    let tokens0 = store.get_tokens_in_range(36, 59);
    assert_eq!(
        tokens0,
        vec![
            t(36, 11, 196676),
            t(47, 3, 32836),
            t(50, 2, 32836),
            t(52, 7, 327748)
        ]
    );

    store.update(
        82,
        &[
            t(13, 5, 196676),
            t(18, 1, 32836),
            t(19, 12, 557124),
            t(31, 4, 32836),
            t(35, 1, 32836),
            t(36, 11, 196676),
            t(47, 3, 32836),
            t(50, 2, 32836),
            t(52, 7, 327748),
            t(59, 1, 98372),
            t(60, 1, 32836),
            t(61, 19, 557124),
            t(80, 1, 32836),
            t(81, 2, 32836),
            t(83, 7, 32836),
            t(90, 4, 32836),
            t(94, 3, 32836),
        ],
        TokenQuality::Accurate,
    );

    let tokens = store.get_tokens_in_range(36, 59);
    assert_eq!(
        tokens,
        vec![
            t(36, 11, 196676),
            t(47, 3, 32836),
            t(50, 2, 32836),
            t(52, 7, 327748)
        ]
    );
}

#[test]
fn realistic_scenario_four() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[
            t(0, 8, 196676),
            t(8, 1, 32836),
            t(9, 1, 524356),
            t(10, 6, 32836),
            t(16, 1, 32836),
            t(17, 6, 589892),
            t(23, 1, 32836),
            t(24, 4, 196676),
            t(28, 1, 32836),
            t(29, 2, 32836),
            t(31, 3, 32836),
            t(34, 2, 32836),
            t(36, 5, 196676),
            t(41, 1, 32836),
            t(42, 1, 557124),
            t(43, 4, 32836),
            t(47, 1, 32836),
            t(48, 7, 196676),
            t(55, 1, 32836),
            t(56, 1, 327748),
            t(57, 1, 32836),
            t(58, 1, 98372),
            t(59, 1, 32836),
            t(60, 5, 196676),
            t(65, 1, 32836),
            t(66, 2, 32836),
            t(68, 1, 32836),
        ],
        TokenQuality::Accurate,
    );
    let tokens0 = store.get_tokens_in_range(36, 59);
    assert_eq!(
        tokens0,
        vec![
            t(36, 5, 196676),
            t(41, 1, 32836),
            t(42, 1, 557124),
            t(43, 4, 32836),
            t(47, 1, 32836),
            t(48, 7, 196676),
            t(55, 1, 32836),
            t(56, 1, 327748),
            t(57, 1, 32836),
            t(58, 1, 98372)
        ]
    );

    store.update(
        32,
        &[
            t(0, 8, 196676),
            t(8, 1, 32836),
            t(9, 1, 524356),
            t(10, 6, 32836),
            t(16, 1, 32836),
            t(17, 6, 589892),
            t(23, 1, 32836),
            t(24, 4, 196676),
            t(28, 1, 32836),
            t(29, 2, 32836),
            t(31, 3, 32836),
            t(34, 2, 32836),
        ],
        TokenQuality::Accurate,
    );

    let tokens1 = store.get_tokens_in_range(36, 59);
    assert_eq!(
        tokens1,
        vec![
            t(36, 2, 32836),
            t(38, 2, 32836),
            t(40, 5, 196676),
            t(45, 1, 32836),
            t(46, 1, 557124),
            t(47, 4, 32836),
            t(51, 1, 32836),
            t(52, 7, 196676)
        ]
    );

    store.update(
        37,
        &[
            t(0, 8, 196676),
            t(8, 1, 32836),
            t(9, 1, 524356),
            t(10, 6, 32836),
            t(16, 1, 32836),
            t(17, 6, 589892),
            t(23, 1, 32836),
            t(24, 4, 196676),
            t(28, 1, 32836),
            t(29, 2, 32836),
            t(31, 2, 32836),
            t(33, 3, 32836),
        ],
        TokenQuality::Accurate,
    );

    let tokens2 = store.get_tokens_in_range(36, 59);
    assert_eq!(
        tokens2,
        vec![
            t(36, 1, 32836),
            t(37, 2, 32836),
            t(39, 5, 196676),
            t(44, 1, 32836),
            t(45, 1, 557124),
            t(46, 4, 32836),
            t(50, 1, 32836),
            t(51, 7, 196676),
            t(58, 1, 32836)
        ]
    );
}

#[test]
fn insert_new_line_and_remove_tabs_split_tokens() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[
            t(0, 5, 196676),
            t(5, 1, 32836),
            t(6, 1, 557124),
            t(7, 3, 32836),
            t(10, 1, 32836),
            t(11, 1, 524356),
            t(12, 5, 32836),
            t(17, 3, 32836),
            t(20, 2, 32836),
            t(22, 1, 32836),
            t(23, 9, 196676),
            t(32, 1, 32836),
            t(33, 1, 557124),
            t(34, 3, 32836),
            t(37, 1, 32836),
            t(38, 1, 32836),
        ],
        TokenQuality::Accurate,
    );

    let tokens0 = store.get_tokens_in_range(23, 39);
    assert_eq!(
        tokens0,
        vec![
            t(23, 9, 196676),
            t(32, 1, 32836),
            t(33, 1, 557124),
            t(34, 3, 32836),
            t(37, 1, 32836),
            t(38, 1, 32836)
        ]
    );

    store.update(
        21,
        &[
            t(0, 5, 196676),
            t(5, 1, 32836),
            t(6, 1, 557124),
            t(7, 3, 32836),
            t(10, 1, 32836),
            t(11, 1, 524356),
            t(12, 5, 32836),
            t(17, 3, 32836),
            t(20, 3, 32836),
            t(23, 1, 32836),
        ],
        TokenQuality::Accurate,
    );

    let tokens1 = store.get_tokens_in_range(26, 42);
    assert_eq!(
        tokens1,
        vec![
            t(26, 9, 196676),
            t(35, 1, 32836),
            t(36, 1, 557124),
            t(37, 3, 32836),
            t(40, 1, 32836),
            t(41, 1, 32836)
        ]
    );

    store.update(
        24,
        &[
            t(0, 5, 196676),
            t(5, 1, 32836),
            t(6, 1, 557124),
            t(7, 3, 32836),
            t(10, 1, 32836),
            t(11, 1, 524356),
            t(12, 5, 32836),
            t(17, 3, 32836),
            t(20, 1, 32836),
            t(21, 2, 32836),
            t(23, 1, 32836),
        ],
        TokenQuality::Accurate,
    );

    let tokens2 = store.get_tokens_in_range(26, 42);
    assert_eq!(
        tokens2,
        vec![
            t(26, 9, 196676),
            t(35, 1, 32836),
            t(36, 1, 557124),
            t(37, 3, 32836),
            t(40, 1, 32836),
            t(41, 1, 32836)
        ]
    );
}

#[test]
fn delete_removes_tokens_in_the_middle() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[t(0, 3, 1), t(3, 3, 2), t(6, 3, 3)],
        TokenQuality::Accurate,
    );
    store.delete(3, 3);
    let tokens = store.get_tokens_in_range(0, 9);
    assert_eq!(tokens, vec![t(0, 3, 1), t(3, 3, 3)]);
}

#[test]
fn delete_merges_partially_affected_token() {
    let mut store = TokenStore::new(11);
    store.build_store(&[t(0, 5, 1), t(5, 5, 2)], TokenQuality::Accurate);
    store.delete(3, 4);
    let tokens = store.get_tokens_in_range(0, 10);
    assert_eq!(tokens, vec![t(0, 4, 1), t(4, 3, 2)]);
}

#[test]
fn replace_a_token_with_a_slightly_larger_token() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[
            t(0, 5, 1),
            t(5, 1, 2),
            t(6, 1, 2),
            t(7, 17, 2),
            t(24, 1, 2),
            t(25, 5, 2),
            t(30, 1, 2),
            t(31, 1, 2),
            t(32, 5, 2),
        ],
        TokenQuality::Accurate,
    );
    store.update(17, &[t(7, 19, 0)], TokenQuality::Accurate);
    let tokens = store.get_tokens_in_range(0, 39);
    assert_eq!(
        tokens,
        vec![
            t(0, 5, 1),
            t(5, 1, 2),
            t(6, 1, 2),
            t(7, 19, 0),
            t(26, 1, 2),
            t(27, 5, 2),
            t(32, 1, 2),
            t(33, 1, 2),
            t(34, 5, 2)
        ]
    );
}

#[test]
fn replace_a_character_from_a_large_token() {
    let mut store = TokenStore::new(11);
    store.build_store(
        &[t(0, 2, 1), t(2, 5, 2), t(7, 1, 3)],
        TokenQuality::Accurate,
    );
    store.delete(1, 3);
    let tokens = store.get_tokens_in_range(0, 7);
    assert_eq!(tokens, vec![t(0, 2, 1), t(2, 1, 2), t(3, 3, 2), t(6, 1, 3)]);
}

/// The leaves that are not accurate, found by visiting every leaf.
fn every_leaf_needing_refresh(store: &TokenStore) -> Vec<OffsetRange> {
    let mut result: Vec<OffsetRange> = Vec::new();
    let mut offset = 0;
    let mut stack = vec![store.root()];
    while let Some(node) = stack.pop() {
        match node {
            Node::Leaf(leaf) => {
                if leaf.token_quality != TokenQuality::Accurate && leaf.length > 0 {
                    match result.last_mut() {
                        Some(last) if last.end_offset == offset => last.end_offset += leaf.length,
                        _ => result.push(OffsetRange {
                            start_offset: offset,
                            end_offset: offset + leaf.length,
                        }),
                    }
                }
                offset += leaf.length;
            }
            Node::List(_) => stack.extend(node.children().iter().rev()),
        }
    }
    result
}

#[test]
fn needs_refresh_skips_accurate_subtrees_and_finds_every_other_leaf() {
    let tokens: Vec<TokenUpdate> = (0..200)
        .map(|index| t(index * 3, 3, index as u32))
        .collect();
    let mut store = TokenStore::new(600);
    store.build_store(&tokens, TokenQuality::Accurate);
    assert!(store.get_needs_refresh().is_empty());
    store.mark_for_refresh(31, 40);
    store.update(6, &[t(300, 2, 7), t(302, 4, 8)], TokenQuality::EditGuess);
    store.delete(5, 450);
    store.mark_for_refresh(590, 600);
    store.update(3, &[t(33, 3, 9)], TokenQuality::Accurate);
    assert!(!store.get_needs_refresh().is_empty());
    assert_eq!(
        store.get_needs_refresh(),
        every_leaf_needing_refresh(&store)
    );
    assert_eq!(store.root().min_quality(), TokenQuality::None);
}
