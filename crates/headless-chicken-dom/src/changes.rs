//! What changed in a document, for something that keeps a copy of it: the
//! layout engine that answers scripts asking where an element is.
//!
//! Only what matters for layout is copied: no comments, scripts or insides of
//! drawings. Only nodes the copy has are followed, so building and changing detached
//! trees costs nothing. A node that leaves the document is removed from the
//! copy with everything below it, and is new again if it comes back.

use html5ever::local_name;

use crate::Document;
use crate::serialize::Limits;
use crate::shadow::marked;
use crate::tree::{Data, Element, NodeId, Tree};

/// One step that brings a copy of a document up to date. Steps have to be
/// applied in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// The node is gone, with everything below it.
    Remove(NodeId),
    /// A new element, not in the document yet.
    Element {
        /// Its id.
        id: NodeId,
        /// Lower-case tag name.
        name: String,
        /// Attribute names and values.
        attributes: Vec<(String, String)>,
    },
    /// A new text node, not in the document yet, or the new content of one.
    Text {
        /// Its id.
        id: NodeId,
        /// The text.
        text: String,
    },
    /// All attributes of an element, as they are now.
    Attributes {
        /// The element.
        id: NodeId,
        /// Attribute names and values.
        attributes: Vec<(String, String)>,
    },
    /// All children of a node, as they are now. Those it had are kept,
    /// moved or were removed before.
    Children {
        /// The node.
        id: NodeId,
        /// Its children in order.
        children: Vec<NodeId>,
    },
}

/// Where an element is and how large, in CSS pixels.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Geometry {
    /// Left, top, width and height of its box as seen in the viewport, with
    /// transforms.
    pub bounds: [f64; 4],
    /// The same for each line it takes up, for text that wraps.
    pub lines: Vec<[f64; 4]>,
    /// Position in its offset parent, and size without transforms.
    pub offset: [f64; 4],
    /// The element `offset` is relative to.
    pub offset_parent: Option<NodeId>,
    /// Border widths on the left and top, and the size inside the borders.
    pub client: [f64; 4],
    /// How far its content is scrolled, and the size of that content.
    pub scroll: [f64; 4],
}

const COPIED: u8 = 1;
const CONTENT: u8 = 2;
const CHILDREN: u8 = 4;

/// Remembers what a copy has and what it has not heard about yet.
#[derive(Debug, Clone)]
pub(crate) struct Watch {
    limits: Limits,
    /// Flags by node index.
    marks: Vec<u8>,
    copied: usize,
    changed: Vec<NodeId>,
    removed: Vec<NodeId>,
}

impl Watch {
    fn new(limits: Limits) -> Self {
        Self {
            limits,
            marks: vec![COPIED],
            copied: 1,
            changed: Vec::new(),
            removed: Vec::new(),
        }
    }

    fn has(&self, id: NodeId, mark: u8) -> bool {
        self.marks.get(id.index()).is_some_and(|m| m & mark != 0)
    }

    fn mark(&mut self, id: NodeId, mark: u8) {
        if !self.has(id, COPIED) || self.has(id, mark) {
            return;
        }
        if !self.has(id, CONTENT | CHILDREN) {
            self.changed.push(id);
        }
        if let Some(marks) = self.marks.get_mut(id.index()) {
            *marks |= mark;
        }
    }

    fn copy(&mut self, id: NodeId) {
        if self.marks.len() <= id.index() {
            self.marks.resize(id.index() + 1, 0);
        }
        if let Some(marks) = self.marks.get_mut(id.index()) {
            *marks = COPIED;
            self.copied += 1;
        }
    }

    fn forget(&mut self, id: NodeId) -> bool {
        match self.marks.get_mut(id.index()) {
            Some(marks) if *marks != 0 => {
                *marks = 0;
                self.copied -= 1;
                true
            }
            _ => false,
        }
    }
}

impl Tree {
    pub(crate) fn content_changed(&mut self, id: NodeId) {
        if let Some(watch) = &mut self.watch {
            watch.mark(id, CONTENT);
        }
    }

    pub(crate) fn children_changed(&mut self, id: NodeId) {
        let Some(watch) = &mut self.watch else { return };
        watch.mark(id, CHILDREN);
        if self.shadows.is_some() {
            // Children of a host show in its slots, those of a shadow root
            // in its host.
            self.slots_changed(id);
            if self.parent(id).is_none()
                && let Some(host) = self.host_of(id)
            {
                self.children_changed(host);
            }
        }
    }

    /// Call before a node leaves its parent.
    pub(crate) fn leaving(&mut self, id: NodeId) {
        let Some(mut watch) = self.watch.take() else {
            return;
        };
        if watch.has(id, COPIED) {
            watch.removed.push(id);
            self.forget(&mut watch, id);
        }
        self.watch = Some(watch);
    }

    fn forget(&self, watch: &mut Watch, id: NodeId) {
        let mut left = vec![id];
        while let Some(id) = left.pop() {
            if watch.forget(id) {
                left.extend(self.drawn_children(id));
            }
        }
    }

    /// The children of a node that are laid out.
    fn drawn_children(&self, id: NodeId) -> Vec<NodeId> {
        let silent = |el: &Element| {
            matches!(
                el.name.local,
                local_name!("script")
                    | local_name!("template")
                    | local_name!("noscript")
                    | local_name!("iframe")
                    // Its size does not depend on what it shows.
                    | local_name!("svg")
            )
        };
        if self.element(id).is_some_and(silent) {
            return Vec::new();
        }
        self.shown_children(id)
            .into_iter()
            .filter(|&child| matches!(self.data(child), Some(Data::Element(_) | Data::Text(_))))
            .collect()
    }

    fn depth(&self, id: NodeId) -> usize {
        self.ancestry(id).count()
    }

    /// The change that makes `id`, or updates it if `made`.
    fn describe(&self, id: NodeId, made: bool) -> Option<Change> {
        Some(match self.data(id)? {
            Data::Text(text) => Change::Text {
                id,
                text: self
                    .parent(id)
                    .and_then(|parent| self.scoped_css(parent))
                    .unwrap_or_else(|| self.str(text).to_owned()),
            },
            Data::Element(el) if made => Change::Attributes {
                id,
                attributes: marked(self, id, el),
            },
            Data::Element(el) => Change::Element {
                id,
                name: el.local().to_owned(),
                attributes: marked(self, id, el),
            },
            _ => return None,
        })
    }

    fn take_changes(&mut self) -> Vec<Change> {
        let Some(mut watch) = self.watch.take() else {
            return Vec::new();
        };
        let mut out: Vec<_> = watch.removed.drain(..).map(Change::Remove).collect();
        for id in std::mem::take(&mut watch.changed) {
            let Some(marks) = watch.marks.get_mut(id.index()) else {
                continue;
            };
            let changed = std::mem::replace(marks, *marks & COPIED);
            if changed & COPIED == 0 {
                continue;
            }
            if changed & CONTENT != 0 {
                out.extend(self.describe(id, true));
            }
            if changed & CHILDREN != 0 {
                self.copy_children(&mut watch, id, &mut out);
            }
        }
        self.watch = Some(watch);
        out
    }

    /// Creates the children of `parent` that are new, with all they contain.
    fn copy_children(&self, watch: &mut Watch, parent: NodeId, out: &mut Vec<Change>) {
        let mut attach = Vec::new();
        let mut todo = vec![(parent, self.depth(parent))];
        while let Some((parent, depth)) = todo.pop() {
            let mut children = Vec::new();
            let drawn = self.drawn_children(parent);
            if self.shadows.is_some() && self.is_slot(parent) {
                // What a slot showed until something was put in it.
                for old in self.children(parent) {
                    if watch.has(old, COPIED) && !drawn.contains(&old) {
                        self.forget(watch, old);
                        out.push(Change::Remove(old));
                    }
                }
            }
            for child in drawn {
                if !watch.has(child, COPIED) {
                    if watch.copied >= watch.limits.nodes || depth >= watch.limits.depth {
                        continue;
                    }
                    let Some(change) = self.describe(child, false) else {
                        continue;
                    };
                    watch.copy(child);
                    if matches!(change, Change::Element { .. }) {
                        todo.push((child, depth + 1));
                    }
                    out.push(change);
                }
                children.push(child);
            }
            if !children.is_empty() {
                attach.push(Change::Children {
                    id: parent,
                    children,
                });
            }
        }
        // From the inside out, so that each subtree enters the document once
        // it is complete.
        out.extend(attach.into_iter().rev());
    }
}

impl Document {
    /// Starts recording changes, for a copy that has nothing but the
    /// document node and stays within `limits`.
    pub fn watch(&mut self, limits: Limits) {
        self.tree.watch = Some(Box::new(Watch::new(limits)));
        self.tree.children_changed(NodeId::ROOT);
    }

    /// What changed since the last call, or since [`watch`](Self::watch).
    /// Empty when nothing that is laid out did.
    pub fn take_changes(&mut self) -> Vec<Change> {
        self.tree.take_changes()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::HashMap;

    use super::*;

    const LIMITS: Limits = Limits {
        depth: 64,
        nodes: 100,
        text: 1000,
    };

    /// A copy that only knows its structure.
    #[derive(Default)]
    struct Copy {
        names: HashMap<NodeId, String>,
        children: HashMap<NodeId, Vec<NodeId>>,
    }

    impl Copy {
        fn apply(&mut self, doc: &mut Document) -> usize {
            let changes = doc.take_changes();
            let count = changes.len();
            for change in changes {
                match change {
                    Change::Remove(id) => {
                        assert!(self.names.remove(&id).is_some(), "removed twice");
                        for children in self.children.values_mut() {
                            children.retain(|c| *c != id);
                        }
                    }
                    Change::Element {
                        id,
                        name,
                        attributes,
                        ..
                    } => {
                        self.names.insert(id, format!("<{name} {attributes:?}>"));
                        self.children.remove(&id);
                    }
                    Change::Text { id, text, .. } => {
                        self.names.insert(id, text);
                    }
                    Change::Attributes { id, attributes } => {
                        let old = self.names.get_mut(&id).unwrap();
                        let name = old[1..].split(' ').next().unwrap();
                        *old = format!("<{name} {attributes:?}>");
                    }
                    Change::Children { id, children } => {
                        assert!(children.iter().all(|c| self.names.contains_key(c)));
                        self.children.insert(id, children);
                    }
                }
            }
            count
        }

        fn text(&self, id: NodeId) -> String {
            let children = self.children.get(&id).into_iter().flatten();
            let inside: String = children.map(|&c| self.text(c)).collect();
            self.names.get(&id).cloned().unwrap_or_default() + &inside
        }
    }

    fn assert_in_step(copy: &mut Copy, doc: &mut Document) {
        copy.apply(doc);
        let mut fresh = Copy::default();
        let mut twin = doc.clone();
        twin.watch(LIMITS);
        fresh.apply(&mut twin);
        assert_eq!(copy.text(NodeId::ROOT), fresh.text(NodeId::ROOT));
    }

    #[test]
    fn a_copy_stays_in_step() {
        let mut doc = Document::parse(
            "<body><ul id=a><li>1<li>2</ul><div id=b><p>x</p></div><!-- c --><script>s</script>",
            None,
        );
        doc.watch(LIMITS);
        let mut copy = Copy::default();
        assert_in_step(&mut copy, &mut doc);
        assert_eq!(copy.apply(&mut doc), 0, "nothing changed");

        let (a, b) = (
            doc.element_by_id("a").unwrap(),
            doc.element_by_id("b").unwrap(),
        );
        let first = doc.children(a)[0];
        doc.append_child(a, first);
        doc.set_attribute(b, "class", "wide");
        assert_in_step(&mut copy, &mut doc);

        // Taken apart, moved around and put back between two looks.
        let p = doc.children(b)[0];
        doc.detach(b);
        doc.detach(p);
        doc.insert_before(a, p, Some(first));
        doc.set_text_content(p, "moved");
        doc.append_child(a, b);
        doc.set_inner_html(b, "<i>new</i>");
        assert_in_step(&mut copy, &mut doc);

        let text = doc.first_child(p).unwrap();
        doc.set_text_content(text, "typed");
        doc.detach(b);
        assert_in_step(&mut copy, &mut doc);
        assert!(copy.text(NodeId::ROOT).contains("typed"));
    }

    #[test]
    fn detached_nodes_are_not_followed() {
        let mut doc = Document::parse("<body>", None);
        doc.watch(LIMITS);
        doc.take_changes();
        let el = doc.create_element("p");
        doc.set_text_content(el, "x");
        doc.set_attribute(el, "id", "x");
        assert_eq!(doc.take_changes(), []);
    }

    #[test]
    fn copies_have_a_limit() {
        let mut doc = Document::parse("<body>", None);
        let body = doc.special_element("body").unwrap();
        doc.watch(LIMITS);
        let mut inner = body;
        for _ in 0..200 {
            let next = doc.create_element("b");
            doc.append_child(inner, next);
            inner = next;
        }
        let mut copy = Copy::default();
        copy.apply(&mut doc);
        assert!(copy.names.len() <= LIMITS.depth, "{}", copy.names.len());
        for _ in 0..200 {
            let next = doc.create_element("b");
            doc.append_child(body, next);
        }
        copy.apply(&mut doc);
        assert!(copy.names.len() < LIMITS.nodes);
    }
}
