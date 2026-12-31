// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Fills in the code that a code block leaves out by comparing the syntax trees of the block and the file.

use super::LOG;
use crate::ast::{Grammars, SyntaxNode, SyntaxTree};
use crate::edit::distance::{RelativeTo, within};
use crate::language_info;
use knox_types::{DiffLine, DiffLineType};
use knox_util::{i18n::t, js, line_diff, uri};
use std::ops::Range;

/// A diff that removes more than this part of its lines is likely wrong.
const MAX_REMOVED: f64 = 0.3;

/// A comment of the new code and the nodes of the old code that it stands for.
struct Replacement<'t> {
    lazy_block: Range<usize>,
    nodes: Vec<SyntaxNode<'t>>,
}

/// `None` when the result is not certain, so that the caller tries something else.
pub(super) fn apply(grammars: &Grammars, old_file: &str, code: &str, uri: &str) -> Option<Vec<DiffLine>> {
    let grammar = grammars.of_file(uri, old_file)?;
    let old_tree = SyntaxTree::parse(grammar.clone(), old_file)?;
    let new_tree = SyntaxTree::parse(grammar.clone(), code)?;

    let new_file = if contains_lazy_block(new_tree.root()) {
        fill_in(old_file, old_tree.root(), code, new_tree.root(), true)?
    } else if is_at_top_level(old_tree.root(), new_tree.root()) {
        match language_info::of_extension(&uri::extension(uri)) {
            Some(language) => {
                let comment = format!("{} ... existing code ...", language.line_comment);
                let code = format!("{comment}\n\n{code}\n\n{comment}");
                let new_tree = SyntaxTree::parse(grammar, &code)?;
                fill_in(old_file, old_tree.root(), &code, new_tree.root(), false)?
            }
            // Without a comment to write, the code counts as the whole file.
            None => code.to_owned(),
        }
    } else {
        replace_similar_node(old_file, old_tree.root(), code, new_tree.root())?
    };

    if new_file.split('\n').any(is_lazy_line) {
        return None;
    }
    let diff = line_diff::diff_lines(&line_diff::lines(old_file), &line_diff::lines(&new_file));
    let removed = diff.iter().filter(|line| line.kind == DiffLineType::Old).count();
    (diff.is_empty() || removed as f64 / diff.len() as f64 <= MAX_REMOVED).then_some(diff)
}

/// Whether the first statement of the new code is a changed statement of the file itself, not of something in it.
fn is_at_top_level(old_root: SyntaxNode, new_root: SyntaxNode) -> bool {
    let Some(first) = new_root.child_nodes().first().copied() else { return false };
    let similar = old_root.find(|node| are_similar(node, first), |_| true);
    similar.is_some_and(|node| node.parent().is_some_and(|parent| parent.id() == old_root.id()))
}

/// Replaces the one node of the old file, such as a method, that the new code rewrites.
fn replace_similar_node(old_file: &str, old_root: SyntaxNode, code: &str, new_root: SyntaxNode) -> Option<String> {
    let new_lines: Vec<&str> = new_root.text().split('\n').map(js::trim).collect();
    // The rewritten code is likely as long as the new one.
    let is_long_enough = |node: SyntaxNode| node.text().split('\n').count() >= new_lines.len();
    if let Some(node) = old_root.find(|node| is_rewrite_of(&new_lines, node.text()), is_long_enough) {
        return Some([&old_file[..node.start_byte()], new_root.text(), &old_file[node.end_byte()..]].concat());
    }
    let is_whole_file = code.split('\n').count() as f64 >= old_file.split('\n').count() as f64 * 0.5;
    if js::trim(code).is_empty() || js::trim(old_file).is_empty() || !is_whole_file {
        LOG.warn(t("noNodeMatchingLazyBlock"));
        return None;
    }
    Some(code.to_owned())
}

/// Compares lines, trimmed in `new_lines` (`programNodeIsSimilar`): the first old line is among the new ones, the last lines are
/// the same, and so is half of the lines.
fn is_rewrite_of(new_lines: &[&str], old: &str) -> bool {
    let old_lines: Vec<&str> = old.split('\n').map(js::trim).collect();
    let Some(start) = new_lines.iter().position(|line| *line == old_lines[0]) else { return false };
    // Without the end of the old code, it cannot stand for all of it.
    if new_lines.last() != old_lines.last() || new_lines.len() - start < old_lines.len().min(new_lines.len()) {
        return false;
    }
    let same = old_lines.iter().zip(&new_lines[start..]).filter(|(old, new)| old == new).count();
    let longer = new_lines.len().max(old_lines.len());
    same as f64 >= longer as f64 / 2.0
}

fn is_lazy_line(line: &str) -> bool {
    re!(r"\.{3}\s*(.+?)\s*\.{3}").is_match(line)
}

fn is_lazy_block(node: SyntaxNode) -> bool {
    // `{/* ... existing code ... */}`
    if node.kind() == "jsx_expression" && matches!(node.named_child_nodes().as_slice(), [child] if is_lazy_block(*child)) {
        return true;
    }
    node.kind().contains("comment") && is_lazy_line(node.text())
}

fn contains_lazy_block(node: SyntaxNode) -> bool {
    node.find(is_lazy_block, |_| true).is_some()
}

fn are_similar(a: SyntaxNode, b: SyntaxNode) -> bool {
    if a.kind() != b.kind() {
        return false;
    }
    fn first_named(node: SyntaxNode<'_>) -> Option<SyntaxNode<'_>> {
        node.named_child_nodes().first().copied()
    }
    fn second(node: SyntaxNode<'_>) -> Option<&str> {
        node.child_nodes().get(1).map(|node| node.text())
    }
    let (a_name, b_name) = (a.field("name"), b.field("name"));
    if a_name.is_some() && a_name.map(SyntaxNode::text) == b_name.map(SyntaxNode::text) {
        return true;
    }
    if first_named(a).map(SyntaxNode::text) == first_named(b).map(SyntaxNode::text) && second(a) == second(b) {
        return true;
    }
    // The first line of an element says little about it.
    let (a_tag, b_tag) = (first_named(a).and_then(second), first_named(b).and_then(second));
    if a.kind() == "jsx_element" && a_tag == b_tag && within(a.text(), b.text(), 0.3, RelativeTo::Shorter) {
        return true;
    }
    let first_line = |node: SyntaxNode<'_>| node.text().split('\n').next().unwrap_or_default().to_owned();
    within(&first_line(a), &first_line(b), 0.2, RelativeTo::Shorter)
}

/// The name that a declaration gives, also when it is exported, decorated or in a C declarator.
fn declared_name(mut node: SyntaxNode<'_>) -> Option<&str> {
    loop {
        if let Some(name) = node.field("name") {
            return Some(name.text());
        }
        if node.kind() == "identifier" {
            return Some(node.text());
        }
        let inner = ["declaration", "definition", "declarator"].into_iter().find_map(|field| node.field(field));
        node = inner.or_else(|| node.named_child_nodes().into_iter().find(|child| child.kind() == "variable_declarator"))?;
    }
}

fn fill_in(old_file: &str, old_root: SyntaxNode, code: &str, new_root: SyntaxNode, has_lazy_blocks: bool) -> Option<String> {
    let mut replacements = Vec::new();
    find_replacements(old_root, new_root, &mut replacements);
    if has_lazy_blocks && replacements.is_empty() {
        return None;
    }
    // From the end, so that the offsets before stay right.
    replacements.sort_by_key(|replacement| std::cmp::Reverse(replacement.lazy_block.start));
    let mut code = code.to_owned();
    for Replacement { lazy_block, nodes } in replacements {
        if let (Some(first), Some(last)) = (nodes.first(), nodes.last()) {
            code.replace_range(lazy_block, replacement_text(old_file, *first, *last));
        } else {
            code.replace_range(with_space_around(&code, lazy_block), "");
        }
    }
    Some(code)
}

/// The old code from `first` to `last`. Within one line it goes on for as many columns as `first` is indented, as in 2.x: this
/// keeps the `;` or the comment after a class field.
fn replacement_text<'a>(old_file: &'a str, first: SyntaxNode, last: SyntaxNode) -> &'a str {
    let text = &old_file[first.start_byte()..];
    if first.start_position().row != last.end_position().row {
        return &text[..last.end_byte() - first.start_byte()];
    }
    let line = text.split('\n').next().unwrap_or_default();
    js::truncate(line, last.range().end.character as usize)
}

/// A comment that stands for nothing goes with the space around it, up to two line breaks on each side.
fn with_space_around(code: &str, block: Range<usize>) -> Range<usize> {
    let mut start = block.start;
    let mut line_breaks = 0;
    while line_breaks < 2
        && let Some(space) = code[..start].chars().next_back().filter(|c| js::is_space(*c))
    {
        start -= space.len_utf8();
        line_breaks += usize::from(code[..start].ends_with('\n'));
    }
    let after = code[block.end..].bytes().take(2).take_while(|byte| *byte == b'\n').count();
    start..block.end + after
}

/// Walks through the children of both nodes like a diff. A lazy block takes all old nodes up to the next match.
fn find_replacements<'t>(old: SyntaxNode<'t>, new: SyntaxNode<'_>, replacements: &mut Vec<Replacement<'t>>) {
    if old.text() == new.text() || !contains_lazy_block(new) {
        return;
    }
    let (old_children, new_children) = (old.named_child_nodes(), new.named_child_nodes());
    let (mut old_children, mut new_children) = (old_children.as_slice(), new_children.as_slice());
    let mut lazy: Option<Replacement<'t>> = None;
    while let ([old, old_rest @ ..], [new, new_rest @ ..]) = (old_children, new_children) {
        if is_lazy_block(*new) {
            // Of two lazy blocks in a row the second one takes the nodes.
            let nodes = lazy.take().map(|lazy| lazy.nodes).unwrap_or_default();
            lazy = Some(Replacement { lazy_block: new.byte_range(), nodes });
            new_children = new_rest;
            continue;
        }
        // `function b() {` looks like `function a() {`, but if the file has a `b`, that is the one.
        let is_of_later = |node: SyntaxNode| {
            let name = declared_name(node);
            name.is_some() && name != declared_name(*old) && old_rest.iter().any(|old| old.kind() == node.kind() && declared_name(*old) == name)
        };
        if let Some(at) = new_children.iter().position(|node| are_similar(*old, *node) && !is_of_later(*node)) {
            find_replacements(*old, new_children[at], replacements);
            new_children = &new_children[at + 1..];
            replacements.extend(lazy.take());
        } else if let Some(lazy) = &mut lazy {
            lazy.nodes.push(*old);
        }
        old_children = old_rest;
    }
    if let Some(mut lazy) = lazy {
        lazy.nodes.extend(old_children);
        replacements.push(lazy);
    }
    let unused = new_children.iter().filter(|node| is_lazy_block(**node));
    replacements.extend(unused.map(|node| Replacement { lazy_block: node.byte_range(), nodes: Vec::new() }));
}
