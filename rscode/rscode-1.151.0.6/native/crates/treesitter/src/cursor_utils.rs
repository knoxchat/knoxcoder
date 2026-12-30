//! Two cursors walked in step over a tree and its edited copy, ported from cursorUtils.ts. A step that one
//! cursor can take and the other cannot means the trees are out of sync, an `Err`.

use tree_sitter::{Node, Tree, TreeCursor};

#[derive(Debug)]
pub struct OutOfSync;

/// Moves both cursors with `go`: whether they moved, an error when only one did.
fn step(
    new_cursor: &mut TreeCursor,
    old_cursor: &mut TreeCursor,
    go: impl Fn(&mut TreeCursor) -> bool,
) -> Result<bool, OutOfSync> {
    let moved = go(new_cursor);
    if moved != go(old_cursor) {
        return Err(OutOfSync);
    }
    Ok(moved)
}

pub fn goto_parent(new_cursor: &mut TreeCursor, old_cursor: &mut TreeCursor) -> Result<bool, OutOfSync> {
    step(new_cursor, old_cursor, |cursor| cursor.goto_parent())
}

pub fn goto_nth_child(
    new_cursor: &mut TreeCursor,
    old_cursor: &mut TreeCursor,
    index: usize,
) -> Result<bool, OutOfSync> {
    if !step(new_cursor, old_cursor, |cursor| cursor.goto_first_child())? {
        return Ok(false);
    }
    for _ in 0..index {
        if !step(new_cursor, old_cursor, |cursor| cursor.goto_next_sibling())? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn next_sibling_or_parent_sibling(
    new_cursor: &mut TreeCursor,
    old_cursor: &mut TreeCursor,
) -> Result<bool, OutOfSync> {
    // The cursor answers from its own path; `Node::next_sibling` and `Node::parent` search from the root. Only a
    // move the new cursor made is asked of the old one, as upstream asks `currentNode` first.
    loop {
        if new_cursor.goto_next_sibling() {
            return if old_cursor.goto_next_sibling() { Ok(true) } else { Err(OutOfSync) };
        }
        if !new_cursor.goto_parent() {
            return Ok(false);
        }
        if !old_cursor.goto_parent() {
            return Err(OutOfSync);
        }
    }
}

/// The nearest node before the cursor's node that ends at or before it starts.
pub fn get_closest_previous_nodes<'tree>(
    cursor: &TreeCursor<'tree>,
    tree: &'tree Tree,
) -> Option<Node<'tree>> {
    let mut find_prev = tree.walk();
    find_prev.reset_to(cursor);

    let starting_node = cursor.node();
    loop {
        let current = find_prev.node();
        if current.prev_sibling().is_some() && current.end_byte() != current.start_byte() {
            find_prev.goto_previous_sibling();
        } else {
            while find_prev.node().prev_sibling().is_none() && find_prev.node().parent().is_some() {
                find_prev.goto_parent();
            }
            find_prev.goto_previous_sibling();
        }
        let current = find_prev.node();
        if !(current.end_byte() > starting_node.start_byte()
            && (current.parent().is_some() || current.prev_sibling().is_some())
            && current.id() != starting_node.id())
        {
            break;
        }
    }

    let current = find_prev.node();
    (current.id() != starting_node.id() && current.end_byte() <= starting_node.start_byte())
        .then_some(current)
}
