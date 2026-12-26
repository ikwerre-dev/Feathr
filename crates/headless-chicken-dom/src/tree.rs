//! Headless Chicken's own DOM storage.
//!
//! Nodes live in one `Vec` and refer to each other by `u32` index, so a tree
//! is a few flat allocations instead of one per node. Text, comments and
//! attribute values produced by the parser are appended to a single string
//! buffer (the *arena*) and referenced by `(start, len)`, so parsing does not
//! allocate per text node and nothing is reference-counted. Values written
//! later (by scripts) are stored as owned strings instead, which keeps the
//! arena from growing while a page runs.

use html5ever::{LocalName, QualName, local_name, ns};

use crate::changes::Watch;
use crate::shadow::Shadows;

/// Identifies a node within its [`crate::Document`].
///
/// Ids stay valid for the document's lifetime; detached nodes keep theirs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(u32);

impl NodeId {
    /// The document itself, in every document.
    pub const DOCUMENT: NodeId = NodeId(0);

    pub(crate) const ROOT: NodeId = NodeId(0);

    /// A small number that no other node of the document has, for tables
    /// with an entry per node.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

const NIL: u32 = u32::MAX;

/// A string stored in the arena or owned by the node.
#[derive(Debug, Clone)]
pub(crate) enum Str {
    Arena { start: u32, len: u32 },
    Owned(Box<str>),
}

impl Str {
    pub(crate) fn owned(s: &str) -> Self {
        Self::Owned(s.into())
    }

    /// Bytes held outside the arena.
    pub(crate) fn heap_bytes(&self) -> usize {
        match self {
            Self::Arena { .. } => 0,
            Self::Owned(s) => s.len(),
        }
    }
}

/// An attribute: qualified name and value.
#[derive(Debug, Clone)]
pub(crate) struct Attr {
    pub(crate) name: QualName,
    pub(crate) value: Str,
}

/// An element's name and attributes.
#[derive(Debug, Clone)]
pub(crate) struct Element {
    pub(crate) name: QualName,
    pub(crate) attrs: Vec<Attr>,
}

impl Element {
    pub(crate) fn local(&self) -> &str {
        &self.name.local
    }

    pub(crate) fn is(&self, local: &LocalName) -> bool {
        self.name.local == *local
    }
}

/// What a node is.
#[derive(Debug, Clone)]
pub(crate) enum Data {
    Document,
    /// Template contents and other document fragments.
    Fragment,
    Doctype(Str),
    Text(Str),
    Comment(Str),
    Element(Element),
}

impl Data {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::Document | Self::Fragment => 0,
            Self::Doctype(s) | Self::Text(s) | Self::Comment(s) => s.heap_bytes(),
            Self::Element(el) => el
                .attrs
                .iter()
                .map(|a| size_of::<Attr>() + a.value.heap_bytes())
                .sum(),
        }
    }
}

#[derive(Debug, Clone)]
struct Node {
    parent: u32,
    first: u32,
    last: u32,
    prev: u32,
    next: u32,
    data: Data,
}

/// A step of [`Tree::traverse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Open(NodeId),
    Close(NodeId),
}

/// The arena: every node of a document plus the shared string buffer.
#[derive(Debug, Clone)]
pub(crate) struct Tree {
    nodes: Vec<Node>,
    text: String,
    /// Bytes held outside `nodes` and `text`: attribute lists and owned
    /// strings.
    heap: usize,
    /// Set while something keeps a copy of the document.
    pub(crate) watch: Option<Box<Watch>>,
    /// Set once an element has a shadow root.
    pub(crate) shadows: Option<Box<Shadows>>,
}

fn link(raw: u32) -> Option<NodeId> {
    (raw != NIL).then_some(NodeId(raw))
}

impl Tree {
    /// A tree holding only the document node, sized for `input_len` bytes
    /// of HTML.
    pub(crate) fn new(input_len: usize) -> Self {
        let mut tree = Self {
            nodes: Vec::with_capacity(input_len / 32 + 16),
            text: String::with_capacity(input_len / 2),
            heap: 0,
            watch: None,
            shadows: None,
        };
        tree.orphan(Data::Document);
        tree
    }

    fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.index())
    }

    fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id.index())
    }

    pub(crate) fn data(&self, id: NodeId) -> Option<&Data> {
        self.node(id).map(|n| &n.data)
    }

    pub(crate) fn data_mut(&mut self, id: NodeId) -> Option<&mut Data> {
        self.node_mut(id).map(|n| &mut n.data)
    }

    pub(crate) fn element(&self, id: NodeId) -> Option<&Element> {
        match self.data(id)? {
            Data::Element(el) => Some(el),
            _ => None,
        }
    }

    pub(crate) fn element_mut(&mut self, id: NodeId) -> Option<&mut Element> {
        match self.data_mut(id)? {
            Data::Element(el) => Some(el),
            _ => None,
        }
    }

    pub(crate) fn contains(&self, id: NodeId) -> bool {
        id.index() < self.nodes.len()
    }

    /// Approximate memory in use, in bytes.
    pub(crate) fn bytes(&self) -> usize {
        self.nodes.len() * size_of::<Node>() + self.text.len() + self.heap
    }

    /// Records that `added` bytes replaced `freed` outside the arena.
    pub(crate) fn account(&mut self, added: usize, freed: usize) {
        self.heap = (self.heap + added).saturating_sub(freed);
    }

    // --- strings -----------------------------------------------------------

    pub(crate) fn str<'a>(&'a self, s: &'a Str) -> &'a str {
        match s {
            Str::Arena { start, len } => {
                let start = *start as usize;
                self.text.get(start..start + *len as usize).unwrap_or("")
            }
            Str::Owned(s) => s,
        }
    }

    /// Stores parser output in the arena (owned if the arena is full).
    pub(crate) fn intern(&mut self, s: &str) -> Str {
        let start = self.text.len();
        if start + s.len() > u32::MAX as usize {
            return Str::owned(s);
        }
        self.text.push_str(s);
        Str::Arena {
            start: start as u32,
            len: s.len() as u32,
        }
    }

    /// Appends `more` to a text node's string (merging adjacent text, as the
    /// parser requires).
    pub(crate) fn extend_text(&mut self, id: NodeId, more: &str) {
        let Some(Data::Text(current)) = self.data(id) else {
            return;
        };
        let at_end = matches!(current, Str::Arena { start, len }
            if *start as usize + *len as usize == self.text.len());
        if at_end && self.text.len() + more.len() <= u32::MAX as usize {
            self.text.push_str(more);
            if let Some(Data::Text(Str::Arena { len, .. })) = self.data_mut(id) {
                *len += more.len() as u32;
            }
            return;
        }
        let mut joined = String::with_capacity(self.str(current).len() + more.len());
        joined.push_str(self.str(current));
        joined.push_str(more);
        let merged = self.intern(&joined);
        if let Some(Data::Text(s)) = self.data_mut(id) {
            *s = merged;
        }
    }

    // --- structure ---------------------------------------------------------

    /// Adds a detached node.
    pub(crate) fn orphan(&mut self, data: Data) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        self.heap += data.heap_bytes();
        self.nodes.push(Node {
            parent: NIL,
            first: NIL,
            last: NIL,
            prev: NIL,
            next: NIL,
            data,
        });
        id
    }

    pub(crate) fn parent(&self, id: NodeId) -> Option<NodeId> {
        link(self.node(id)?.parent)
    }

    pub(crate) fn first_child(&self, id: NodeId) -> Option<NodeId> {
        link(self.node(id)?.first)
    }

    pub(crate) fn last_child(&self, id: NodeId) -> Option<NodeId> {
        link(self.node(id)?.last)
    }

    pub(crate) fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        link(self.node(id)?.next)
    }

    pub(crate) fn prev_sibling(&self, id: NodeId) -> Option<NodeId> {
        link(self.node(id)?.prev)
    }

    pub(crate) fn children(&self, id: NodeId) -> Children<'_> {
        Children {
            tree: self,
            next: self.first_child(id),
        }
    }

    /// Unlinks a node from its parent and siblings; its subtree stays intact.
    pub(crate) fn detach(&mut self, id: NodeId) {
        let Some(node) = self.node(id) else { return };
        let (parent, prev, next) = (node.parent, node.prev, node.next);
        if parent == NIL {
            return;
        }
        self.leaving(id);
        match link(prev) {
            Some(p) => {
                if let Some(p) = self.node_mut(p) {
                    p.next = next;
                }
            }
            None => {
                if let Some(p) = self.node_mut(NodeId(parent)) {
                    p.first = next;
                }
            }
        }
        match link(next) {
            Some(n) => {
                if let Some(n) = self.node_mut(n) {
                    n.prev = prev;
                }
            }
            None => {
                if let Some(p) = self.node_mut(NodeId(parent)) {
                    p.last = prev;
                }
            }
        }
        if let Some(node) = self.node_mut(id) {
            node.parent = NIL;
            node.prev = NIL;
            node.next = NIL;
        }
    }

    /// Moves `child` to the end of `parent`'s children.
    pub(crate) fn append(&mut self, parent: NodeId, child: NodeId) {
        if !self.contains(parent) || !self.contains(child) || parent == child {
            return;
        }
        self.detach(child);
        self.children_changed(parent);
        let last = self.node(parent).map_or(NIL, |p| p.last);
        if let Some(c) = self.node_mut(child) {
            c.parent = parent.0;
            c.prev = last;
        }
        match link(last) {
            Some(l) => {
                if let Some(l) = self.node_mut(l) {
                    l.next = child.0;
                }
            }
            None => {
                if let Some(p) = self.node_mut(parent) {
                    p.first = child.0;
                }
            }
        }
        if let Some(p) = self.node_mut(parent) {
            p.last = child.0;
        }
    }

    /// Moves `child` directly before `sibling` (which must have a parent).
    pub(crate) fn insert_before(&mut self, sibling: NodeId, child: NodeId) {
        if sibling == child || !self.contains(child) {
            return;
        }
        self.detach(child);
        let Some(parent) = self.parent(sibling) else {
            return;
        };
        self.children_changed(parent);
        let prev = self.node(sibling).map_or(NIL, |s| s.prev);
        if let Some(c) = self.node_mut(child) {
            c.parent = parent.0;
            c.prev = prev;
            c.next = sibling.0;
        }
        if let Some(s) = self.node_mut(sibling) {
            s.prev = child.0;
        }
        match link(prev) {
            Some(p) => {
                if let Some(p) = self.node_mut(p) {
                    p.next = child.0;
                }
            }
            None => {
                if let Some(p) = self.node_mut(parent) {
                    p.first = child.0;
                }
            }
        }
    }

    /// Moves every child of `from` to the end of `to`.
    pub(crate) fn reparent_children(&mut self, from: NodeId, to: NodeId) {
        if from == to {
            return;
        }
        while let Some(child) = self.first_child(from) {
            self.append(to, child);
        }
    }

    /// Depth-first `Open`/`Close` events for `root` and its subtree, in
    /// document order. Iterative: no recursion on untrusted depth.
    pub(crate) fn traverse(&self, root: NodeId) -> Traverse<'_> {
        Traverse {
            tree: self,
            root,
            next: self.contains(root).then_some(Edge::Open(root)),
        }
    }

    /// Every node below `root` in document order (excluding `root`).
    pub(crate) fn descendants(&self, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.traverse(root).filter_map(move |e| match e {
            Edge::Open(id) if id != root => Some(id),
            _ => None,
        })
    }

    /// Every element below `root` in document order (excluding `root`).
    pub(crate) fn descendant_elements(
        &self,
        root: NodeId,
    ) -> impl Iterator<Item = (NodeId, &Element)> + '_ {
        self.descendants(root)
            .filter_map(move |id| self.element(id).map(|el| (id, el)))
    }

    /// Every element below `root` in document order, without those that wait
    /// in a `<template>`.
    pub(crate) fn live_descendants(&self, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut walk = self.traverse(root);
        std::iter::from_fn(move || {
            loop {
                let Edge::Open(id) = walk.next()? else {
                    continue;
                };
                match self.data(id) {
                    Some(Data::Fragment) if id != root => walk.leave_out(id),
                    Some(Data::Element(_)) if id != root => return Some(id),
                    _ => {}
                }
            }
        })
    }

    /// The text of every text node in the subtree, in order.
    pub(crate) fn subtree_text(&self, root: NodeId) -> impl Iterator<Item = &str> + '_ {
        self.descendants(root)
            .filter_map(move |id| match self.data(id) {
                Some(Data::Text(s)) => Some(self.str(s)),
                _ => None,
            })
    }

    /// Value of an attribute on an element, by interned local name. Cheaper
    /// than [`Tree::attr`]: names compare as integers.
    pub(crate) fn attr_named<'a>(&'a self, el: &'a Element, name: &LocalName) -> Option<&'a str> {
        el.attrs
            .iter()
            .find(|a| a.name.local == *name)
            .map(|a| self.str(&a.value))
    }

    /// Value of an attribute (by local name) on an element.
    pub(crate) fn attr<'a>(&'a self, el: &'a Element, name: &str) -> Option<&'a str> {
        el.attrs
            .iter()
            .find(|a| &*a.name.local == name)
            .map(|a| self.str(&a.value))
    }

    /// The first attached element whose local name is `local`.
    pub(crate) fn first_element_named(&self, local: &LocalName) -> Option<NodeId> {
        self.descendant_elements(NodeId::ROOT)
            .find(|(_, el)| el.is(local))
            .map(|(id, _)| id)
    }

    /// Whether text inside this element is written unescaped when serialized.
    pub(crate) fn is_raw_text_parent(&self, id: NodeId) -> bool {
        self.element(id).is_some_and(|el| {
            el.name.ns == ns!(html)
                && matches!(
                    el.name.local,
                    local_name!("style")
                        | local_name!("script")
                        | local_name!("xmp")
                        | local_name!("iframe")
                        | local_name!("noembed")
                        | local_name!("noframes")
                        | local_name!("plaintext")
                        | local_name!("noscript")
                )
        })
    }

    /// A node's data with every string converted to an owned string, so it
    /// can live outside the arena.
    pub(crate) fn owned_data(&self, id: NodeId) -> Option<Data> {
        let own = |s: &Str| Str::owned(self.str(s));
        Some(match self.data(id)? {
            Data::Document => Data::Document,
            Data::Fragment => Data::Fragment,
            Data::Doctype(s) => Data::Doctype(own(s)),
            Data::Text(s) => Data::Text(own(s)),
            Data::Comment(s) => Data::Comment(own(s)),
            Data::Element(el) => Data::Element(Element {
                name: el.name.clone(),
                attrs: el
                    .attrs
                    .iter()
                    .map(|a| Attr {
                        name: a.name.clone(),
                        value: own(&a.value),
                    })
                    .collect(),
            }),
        })
    }

    /// Copies `src` and its subtree from `from` (possibly this same tree)
    /// into this tree as a new detached node. Iterative.
    pub(crate) fn copy_subtree(&mut self, from: Option<&Tree>, src: NodeId) -> Option<NodeId> {
        // Collect first so copying within the same tree never observes the
        // nodes it is creating.
        let source = from.unwrap_or(self);
        let plan: Vec<(Edge, Option<Data>)> = source
            .traverse(src)
            .map(|edge| match edge {
                Edge::Open(id) => (edge, source.owned_data(id)),
                Edge::Close(_) => (edge, None),
            })
            .collect();
        let mut root = None;
        let mut stack: Vec<NodeId> = Vec::new();
        for (edge, data) in plan {
            match (edge, data) {
                (Edge::Open(_), Some(data)) => {
                    let copy = self.orphan(data);
                    match stack.last() {
                        Some(parent) => self.append(*parent, copy),
                        None => root = Some(copy),
                    }
                    stack.push(copy);
                }
                _ => {
                    stack.pop();
                }
            }
        }
        root
    }
}

/// Iterator over a node's children.
pub(crate) struct Children<'a> {
    tree: &'a Tree,
    next: Option<NodeId>,
}

impl Iterator for Children<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        let current = self.next?;
        self.next = self.tree.next_sibling(current);
        Some(current)
    }
}

/// See [`Tree::traverse`].
pub(crate) struct Traverse<'a> {
    tree: &'a Tree,
    root: NodeId,
    next: Option<Edge>,
}

impl Traverse<'_> {
    /// Leaves out what is in `id`, which was just opened.
    fn leave_out(&mut self, id: NodeId) {
        self.next = Some(Edge::Close(id));
    }
}

impl Iterator for Traverse<'_> {
    type Item = Edge;

    fn next(&mut self) -> Option<Edge> {
        let current = self.next?;
        self.next = match current {
            Edge::Open(id) => Some(match self.tree.first_child(id) {
                Some(child) => Edge::Open(child),
                None => Edge::Close(id),
            }),
            Edge::Close(id) if id == self.root => None,
            Edge::Close(id) => match self.tree.next_sibling(id) {
                Some(sibling) => Some(Edge::Open(sibling)),
                None => self.tree.parent(id).map(Edge::Close),
            },
        };
        Some(current)
    }
}
