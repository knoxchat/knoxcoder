//! The tree-sitter token store: a 2-3 tree of token leaves over document offsets, each leaf with the quality
//! of its token. Ported from tokenStore.ts.

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum TokenQuality {
    None = 0,
    ViewportGuess = 1,
    EditGuess = 2,
    Accurate = 3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TokenUpdate {
    pub start_offset_inclusive: usize,
    pub length: usize,
    pub token: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OffsetRange {
    pub start_offset: usize,
    pub end_offset: usize,
}

#[derive(Clone, Debug)]
pub struct LeafNode {
    pub length: usize,
    pub token: u32,
    pub token_quality: TokenQuality,
}

#[derive(Clone, Debug)]
pub struct ListNode {
    length: usize,
    // Children inline behind one box: 64 bytes a list, where a `Vec` of them cost 48 inline plus 144 on the heap.
    slots: [Node; 3],
    len: u8,
    height: u8,
    /// The lowest quality of the leaves below, so a search for tokens to refresh skips settled subtrees.
    min_quality: TokenQuality,
}

#[derive(Clone, Debug)]
pub enum Node {
    Leaf(LeafNode),
    List(Box<ListNode>),
}

impl Node {
    fn leaf(length: usize, token: u32, token_quality: TokenQuality) -> Self {
        Node::Leaf(LeafNode {
            length,
            token,
            token_quality,
        })
    }

    pub fn length(&self) -> usize {
        match self {
            Node::Leaf(leaf) => leaf.length,
            Node::List(list) => list.length,
        }
    }

    pub fn height(&self) -> usize {
        match self {
            Node::Leaf(_) => 0,
            Node::List(list) => usize::from(list.height),
        }
    }

    /// The lowest token quality of the node's leaves.
    pub fn min_quality(&self) -> TokenQuality {
        match self {
            Node::Leaf(leaf) => leaf.token_quality,
            Node::List(list) => list.min_quality,
        }
    }

    #[cfg(test)]
    pub fn children(&self) -> &[Node] {
        match self {
            Node::Leaf(_) => &[],
            Node::List(list) => list.children(),
        }
    }

    #[cfg(test)]
    pub fn as_leaf(&self) -> Option<&LeafNode> {
        match self {
            Node::Leaf(leaf) => Some(leaf),
            Node::List(_) => None,
        }
    }
}

const EMPTY_SLOT: Node = Node::Leaf(LeafNode {
    length: 0,
    token: 0,
    token_quality: TokenQuality::None,
});

impl ListNode {
    fn children(&self) -> &[Node] {
        &self.slots[..usize::from(self.len)]
    }

    fn children_mut(&mut self) -> &mut [Node] {
        &mut self.slots[..usize::from(self.len)]
    }

    fn into_children(self) -> impl DoubleEndedIterator<Item = Node> {
        self.slots.into_iter().take(usize::from(self.len))
    }

    fn new(height: usize) -> Self {
        ListNode {
            length: 0,
            slots: [EMPTY_SLOT; 3],
            len: 0,
            height: u8::try_from(height).expect("a 2-3 tree of usize leaves is under 255 levels"),
            min_quality: TokenQuality::Accurate,
        }
    }

    fn create(node1: Node, node2: Node) -> Node {
        let mut list = ListNode::new(node1.height() + 1);
        list.append_child(node1);
        list.append_child(node2);
        Node::List(Box::new(list))
    }

    fn can_append_child(&self) -> bool {
        self.len < 3
    }

    fn append_child(&mut self, node: Node) {
        assert!(
            self.can_append_child(),
            "Cannot insert more than 3 children in a ListNode"
        );
        self.length += node.length();
        self.min_quality = self.min_quality.min(node.min_quality());
        self.slots[usize::from(self.len)] = node;
        self.len += 1;
    }

    fn unappend_child(&mut self) -> Node {
        self.len -= 1;
        let child = std::mem::replace(&mut self.slots[usize::from(self.len)], EMPTY_SLOT);
        self.update_summary();
        child
    }

    fn prepend_child(&mut self, node: Node) {
        assert!(
            self.can_append_child(),
            "Cannot prepend more than 3 children in a ListNode"
        );
        self.length += node.length();
        self.min_quality = self.min_quality.min(node.min_quality());
        self.slots[..=usize::from(self.len)].rotate_right(1);
        self.slots[0] = node;
        self.len += 1;
    }

    fn unprepend_child(&mut self) -> Node {
        let child = std::mem::replace(&mut self.slots[0], EMPTY_SLOT);
        self.slots[..usize::from(self.len)].rotate_left(1);
        self.len -= 1;
        self.update_summary();
        child
    }

    /// The length and lowest quality of the children, after one of them changed.
    fn update_summary(&mut self) {
        self.length = self.children().iter().map(Node::length).sum();
        self.min_quality = self
            .children()
            .iter()
            .map(Node::min_quality)
            .min()
            .unwrap_or(TokenQuality::Accurate);
    }
}

fn append(mut node: Node, node_to_append: Node) -> Node {
    match append_at_height(&mut node, node_to_append) {
        Some(overflow) => ListNode::create(node, overflow),
        None => node,
    }
}

fn append_at_height(node: &mut Node, node_to_append: Node) -> Option<Node> {
    if node_to_append.height() == node.height() {
        return Some(node_to_append);
    }
    let Node::List(parent) = node else {
        panic!("a node taller than the one to append is a list");
    };
    let overflow = append_at_height(
        parent
            .children_mut()
            .last_mut()
            .expect("a list node has children"),
        node_to_append,
    );
    parent.update_summary();
    let overflow = overflow?;
    if !parent.can_append_child() {
        Some(ListNode::create(parent.unappend_child(), overflow))
    } else {
        parent.append_child(overflow);
        None
    }
}

fn prepend(mut list: Node, node_to_prepend: Node) -> Node {
    match prepend_at_height(&mut list, node_to_prepend) {
        Some(overflow) => ListNode::create(overflow, list),
        None => list,
    }
}

fn prepend_at_height(node: &mut Node, node_to_prepend: Node) -> Option<Node> {
    if node_to_prepend.height() == node.height() {
        return Some(node_to_prepend);
    }
    let Node::List(parent) = node else {
        panic!("a node taller than the one to prepend is a list");
    };
    let overflow = prepend_at_height(&mut parent.children_mut()[0], node_to_prepend);
    parent.update_summary();
    let overflow = overflow?;
    if !parent.can_append_child() {
        Some(ListNode::create(overflow, parent.unprepend_child()))
    } else {
        parent.prepend_child(overflow);
        None
    }
}

fn concat(node1: Node, node2: Node) -> Node {
    if node1.height() == node2.height() {
        ListNode::create(node1, node2)
    } else if node1.height() > node2.height() {
        append(node1, node2)
    } else {
        prepend(node2, node1)
    }
}

/// One level up: lists of 3 nodes, the last two lists of 2 where 3 would leave one node alone.
fn group_into_lists(nodes: Vec<Node>) -> Vec<Node> {
    let height = nodes[0].height() + 1;
    let mut remaining = nodes.len();
    let mut lists = Vec::with_capacity(remaining.div_ceil(3));
    let mut nodes = nodes.into_iter();
    while remaining > 0 {
        let size = if remaining == 2 || remaining == 4 { 2 } else { 3 };
        let mut list = ListNode::new(height);
        for node in nodes.by_ref().take(size) {
            list.append_child(node);
        }
        lists.push(Node::List(Box::new(list)));
        remaining -= size;
    }
    lists
}

#[derive(Clone, Debug)]
pub struct TokenStore {
    root: Node,
    text_length: usize,
}

impl TokenStore {
    pub fn new(text_length: usize) -> Self {
        TokenStore {
            root: Self::empty_root(text_length),
            text_length,
        }
    }

    #[cfg(test)]
    pub fn root(&self) -> &Node {
        &self.root
    }

    /// The model's `getValueLength`, which the store reads where upstream asks the text model.
    pub fn set_text_length(&mut self, text_length: usize) {
        self.text_length = text_length;
    }

    fn empty_root(text_length: usize) -> Node {
        Node::leaf(text_length, 0, TokenQuality::None)
    }

    pub fn build_store(&mut self, tokens: &[TokenUpdate], token_quality: TokenQuality) {
        self.root = self.create_from_updates(tokens, token_quality);
    }

    fn create_from_updates(&self, tokens: &[TokenUpdate], token_quality: TokenQuality) -> Node {
        if tokens.is_empty() {
            return Self::empty_root(self.text_length);
        }
        // Lists of 3 from the bottom up, where upstream appends leaf by leaf and leaves lists of 2: half the lists
        // (about 258k fewer on a 52k-line file).
        let mut level: Vec<Node> = tokens
            .iter()
            .map(|token| Node::leaf(token.length, token.token, token_quality))
            .collect();
        while level.len() > 1 {
            level = group_into_lists(level);
        }
        level.pop().expect("one root remains")
    }

    pub fn update(&mut self, length: usize, tokens: &[TokenUpdate], token_quality: TokenQuality) {
        let Some(first) = tokens.first() else {
            return;
        };
        self.replace(length, first.start_offset_inclusive, tokens, token_quality);
    }

    pub fn delete(&mut self, length: usize, start_offset: usize) {
        self.replace(length, start_offset, &[], TokenQuality::EditGuess);
    }

    fn replace(
        &mut self,
        length: usize,
        update_offset_start: usize,
        tokens: &[TokenUpdate],
        token_quality: TokenQuality,
    ) {
        let first_unchanged_offset_after_update = update_offset_start + length;
        let mut preceding_nodes: Vec<Node> = Vec::new();
        let mut postceding_nodes: Vec<Node> = Vec::new();
        let root = std::mem::replace(&mut self.root, Node::leaf(0, 0, TokenQuality::None));
        let mut stack: Vec<(Node, usize)> = vec![(root, 0)];

        while let Some((node, current_offset)) = stack.pop() {
            let node_length = node.length();
            if current_offset < update_offset_start
                && current_offset + node_length <= update_offset_start
            {
                preceding_nodes.push(node);
                continue;
            } else if let Node::Leaf(leaf) = &node
                && current_offset < update_offset_start
            {
                preceding_nodes.push(Node::leaf(
                    update_offset_start - current_offset,
                    leaf.token,
                    leaf.token_quality,
                ));
            }

            if update_offset_start <= current_offset
                && current_offset + node_length <= first_unchanged_offset_after_update
            {
                continue;
            }

            if current_offset >= first_unchanged_offset_after_update {
                postceding_nodes.push(node);
                continue;
            } else if let Node::Leaf(leaf) = &node
                && current_offset + node_length > first_unchanged_offset_after_update
            {
                postceding_nodes.push(Node::leaf(
                    current_offset + node_length - first_unchanged_offset_after_update,
                    leaf.token,
                    leaf.token_quality,
                ));
                continue;
            }

            if let Node::List(list) = node {
                let mut child_offset = current_offset + list.length;
                for child in list.into_children().rev() {
                    child_offset -= child.length();
                    stack.push((child, child_offset));
                }
            }
        }

        let mut all_nodes = preceding_nodes;
        if !tokens.is_empty() {
            all_nodes.push(self.create_from_updates(tokens, token_quality));
        }
        all_nodes.extend(postceding_nodes);
        let mut nodes = all_nodes.into_iter();
        self.root = match nodes.next() {
            Some(first) => nodes.fold(first, concat),
            None => Self::empty_root(self.text_length),
        };
    }

    /// Visits the nodes that overlap the range in order; the visitor returns true to stop.
    fn traverse_in_order_in_range(
        &self,
        start_offset_inclusive: usize,
        end_offset_exclusive: usize,
        mut visitor: impl FnMut(&Node, usize) -> bool,
    ) {
        let mut stack: Vec<(&Node, usize)> = vec![(&self.root, 0)];
        while let Some((node, offset)) = stack.pop() {
            let node_end = offset + node.length();
            if node_end <= start_offset_inclusive || offset >= end_offset_exclusive {
                continue;
            }
            if visitor(node, offset) {
                return;
            }
            if let Node::List(list) = node {
                let mut child_offset = offset + list.length;
                for child in list.children().iter().rev() {
                    child_offset -= child.length();
                    stack.push((child, child_offset));
                }
            }
        }
    }

    fn for_each_leaf_in_range_mut(
        node: &mut Node,
        offset: usize,
        start_offset_inclusive: usize,
        end_offset_exclusive: usize,
        visitor: &mut impl FnMut(&mut LeafNode),
    ) {
        let node_end = offset + node.length();
        if node_end <= start_offset_inclusive || offset >= end_offset_exclusive {
            return;
        }
        match node {
            Node::Leaf(leaf) => visitor(leaf),
            Node::List(list) => {
                let mut child_offset = offset;
                for child in list.children_mut() {
                    let length = child.length();
                    Self::for_each_leaf_in_range_mut(
                        child,
                        child_offset,
                        start_offset_inclusive,
                        end_offset_exclusive,
                        visitor,
                    );
                    child_offset += length;
                }
                list.update_summary();
            }
        }
    }

    pub fn get_token_at(&self, offset: usize) -> Option<TokenUpdate> {
        let mut result = None;
        self.traverse_in_order_in_range(offset, self.root.length(), |node, offset| {
            if let Node::Leaf(leaf) = node {
                result = Some(TokenUpdate {
                    start_offset_inclusive: offset,
                    length: leaf.length,
                    token: leaf.token,
                });
                return true;
            }
            false
        });
        result
    }

    pub fn get_tokens_in_range(
        &self,
        start_offset_inclusive: usize,
        end_offset_exclusive: usize,
    ) -> Vec<TokenUpdate> {
        let mut result = Vec::new();
        self.traverse_in_order_in_range(
            start_offset_inclusive,
            end_offset_exclusive,
            |node, offset| {
                if let Node::Leaf(leaf) = node {
                    let mut clipped_length = leaf.length;
                    let mut clipped_offset = offset;
                    if offset < start_offset_inclusive
                        && offset + leaf.length > end_offset_exclusive
                    {
                        clipped_offset = start_offset_inclusive;
                        clipped_length = end_offset_exclusive - start_offset_inclusive;
                    } else if offset < start_offset_inclusive {
                        clipped_length -= start_offset_inclusive - offset;
                        clipped_offset = start_offset_inclusive;
                    } else if offset + leaf.length > end_offset_exclusive {
                        clipped_length -= offset + leaf.length - end_offset_exclusive;
                    }
                    result.push(TokenUpdate {
                        start_offset_inclusive: clipped_offset,
                        length: clipped_length,
                        token: leaf.token,
                    });
                }
                false
            },
        );
        result
    }

    pub fn mark_for_refresh(&mut self, start_offset_inclusive: usize, end_offset_exclusive: usize) {
        Self::for_each_leaf_in_range_mut(
            &mut self.root,
            0,
            start_offset_inclusive,
            end_offset_exclusive,
            &mut |leaf| leaf.token_quality = TokenQuality::None,
        );
    }

    pub fn range_has_tokens(
        &self,
        start_offset_inclusive: usize,
        end_offset_exclusive: usize,
        minimum_token_quality: TokenQuality,
    ) -> bool {
        let mut has_any = true;
        self.traverse_in_order_in_range(start_offset_inclusive, end_offset_exclusive, |node, _| {
            if let Node::Leaf(leaf) = node
                && leaf.token_quality < minimum_token_quality
            {
                has_any = false;
            }
            !has_any
        });
        has_any
    }

    /// The ranges of the leaves that are not accurate, neighbors merged; subtrees whose leaves all are accurate
    /// are not visited.
    pub fn get_needs_refresh(&self) -> Vec<OffsetRange> {
        let mut result: Vec<OffsetRange> = Vec::new();
        let mut stack: Vec<(&Node, usize)> = vec![(&self.root, 0)];
        while let Some((node, offset)) = stack.pop() {
            if offset + node.length() == 0
                || offset >= self.text_length
                || node.min_quality() == TokenQuality::Accurate
            {
                continue;
            }
            match node {
                Node::Leaf(leaf) => match result.last_mut() {
                    Some(last) if last.end_offset == offset => last.end_offset += leaf.length,
                    _ => result.push(OffsetRange {
                        start_offset: offset,
                        end_offset: offset + leaf.length,
                    }),
                },
                Node::List(list) => {
                    let mut child_offset = offset + list.length;
                    for child in list.children().iter().rev() {
                        child_offset -= child.length();
                        stack.push((child, child_offset));
                    }
                }
            }
        }
        result
    }

}

#[cfg(test)]
mod tests;
