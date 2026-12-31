// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files of a checkpoint in their folders (`buildCheckpointPathTree` of `graph.ts`, `buildCheckpointFileTree` of
//! `diff.ts`), flat and in the order of the rows, so that a list can show a part of them.

use std::cmp::Ordering;
use std::collections::HashMap;

use knox_util::js;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    pub name: String,
    /// Relative, with `/`.
    pub path: String,
    pub depth: usize,
    /// Which of the paths this is. A folder has none.
    pub file: Option<usize>,
    /// Where the entries in this folder end.
    end: usize,
}

impl TreeEntry {
    pub fn is_folder(&self) -> bool {
        self.file.is_none()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    entries: Vec<TreeEntry>,
}

#[derive(Default)]
struct Node<'a> {
    name: &'a str,
    path: String,
    file: Option<usize>,
    children: Vec<usize>,
}

/// Folders come first. A name that is both a file and a folder is among the files.
fn order(left: &Node, right: &Node) -> Ordering {
    left.file.is_some().cmp(&right.file.is_some()).then_with(|| js::locale_compare(left.name, right.name))
}

impl Tree {
    pub fn new<P: AsRef<str>>(paths: &[P]) -> Self {
        let mut nodes = vec![Node::default()];
        let mut places: HashMap<(usize, &str), usize> = HashMap::new();
        for (file, path) in paths.iter().enumerate() {
            let mut at = 0;
            for name in path.as_ref().split('/').filter(|part| !part.is_empty()) {
                at = *places.entry((at, name)).or_insert_with(|| {
                    let path = if at == 0 { name.to_string() } else { format!("{}/{name}", nodes[at].path) };
                    nodes.push(Node { name, path, ..Node::default() });
                    let added = nodes.len() - 1;
                    nodes[at].children.push(added);
                    added
                });
            }
            if at != 0 {
                nodes[at].file = Some(file);
            }
        }
        for at in 0..nodes.len() {
            let mut children = std::mem::take(&mut nodes[at].children);
            children.sort_by(|a, b| order(&nodes[*a], &nodes[*b]));
            nodes[at].children = children;
        }
        let mut tree = Self::default();
        nodes[0].children.iter().for_each(|child| tree.add(&nodes, *child, 0));
        tree
    }

    fn add(&mut self, nodes: &[Node], at: usize, depth: usize) {
        let node = &nodes[at];
        let entry = |depth, file| TreeEntry { name: node.name.into(), path: node.path.clone(), depth, file, end: 0 };
        let start = self.entries.len();
        if node.children.is_empty() {
            self.entries.push(entry(depth, node.file));
        } else {
            self.entries.push(entry(depth, None));
            node.children.iter().for_each(|child| self.add(nodes, *child, depth + 1));
            // A file that a folder replaced: it is in the folder, after the rest.
            if node.file.is_some() {
                self.entries.push(TreeEntry { end: self.entries.len() + 1, ..entry(depth + 1, node.file) });
            }
        }
        self.entries[start].end = self.entries.len();
    }

    pub fn entries(&self) -> &[TreeEntry] {
        &self.entries
    }

    /// The indexes of the entries that show: all but those in folders that are closed.
    pub fn visible(&self, is_open: impl Fn(&str) -> bool) -> Vec<usize> {
        let (mut rows, mut at) = (Vec::new(), 0);
        while let Some(entry) = self.entries.get(at) {
            rows.push(at);
            at = if entry.is_folder() && !is_open(&entry.path) { entry.end } else { at + 1 };
        }
        rows
    }
}

/// The folders that a file is in, from the outermost.
pub fn folders_of(path: &str) -> Vec<String> {
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    (1..parts.len()).map(|end| parts[..end].join("/")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(tree: &Tree, is_open: impl Fn(&str) -> bool) -> Vec<String> {
        let row = |at: usize| format!("{}{}{}", " ".repeat(tree.entries[at].depth), tree.entries[at].name, if tree.entries[at].is_folder() { "/" } else { "" });
        tree.visible(is_open).into_iter().map(row).collect()
    }

    #[test]
    fn folders_come_first_and_can_be_closed() {
        let tree = Tree::new(&["src/b.ts", "readme.md", "src/lib/z.ts", "src/a.ts", "Docs/x.md", "docs/y.md", ""]);
        assert_eq!(shown(&tree, |_| true), ["docs/", " y.md", "Docs/", " x.md", "src/", " lib/", "  z.ts", " a.ts", " b.ts", "readme.md"]);
        assert_eq!(shown(&tree, |path| path != "src/lib"), ["docs/", " y.md", "Docs/", " x.md", "src/", " lib/", " a.ts", " b.ts", "readme.md"]);
        assert_eq!(shown(&tree, |_| false), ["docs/", "Docs/", "src/", "readme.md"]);
        assert_eq!(tree.entries()[6], TreeEntry { name: "z.ts".into(), path: "src/lib/z.ts".into(), depth: 2, file: Some(2), end: 7 });
    }

    #[test]
    fn a_file_that_became_a_folder_shows_twice() {
        for paths in [["a", "a/b"], ["a/b", "a"]] {
            assert_eq!(shown(&Tree::new(&paths), |_| true), ["a/", " b", " a"], "{paths:?}");
        }
    }

    #[test]
    fn the_folders_of_a_file() {
        assert_eq!(folders_of("src/lib/a.ts"), ["src", "src/lib"]);
        assert_eq!(folders_of("a.ts"), Vec::<String>::new());
    }
}
