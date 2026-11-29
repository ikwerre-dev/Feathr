//! Node-level reads and writes used by the JavaScript engine.
//!
//! Nodes are addressed by [`NodeId`]. Detached and newly created nodes live in
//! the same arena as the document but are unreachable from the root until
//! they are inserted, exactly like nodes in a browser DOM.

use ego_tree::NodeId;
use ego_tree::iter::Edge;
use html5ever::tendril::StrTendril;
use html5ever::{Attribute, LocalName, QualName, ns};
use scraper::node::{Comment, Element, Text};
use scraper::{ElementRef, Html, Node, Selector};

use crate::{Document, DomError, parse_selector};

/// The DOM `nodeType` of a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum NodeKind {
    /// An element (`1`).
    Element = 1,
    /// A text node (`3`).
    Text = 3,
    /// A comment (`8`).
    Comment = 8,
    /// The document (`9`).
    Document = 9,
    /// A doctype (`10`).
    Doctype = 10,
    /// A document fragment (`11`).
    Fragment = 11,
}

impl Document {
    /// The id of the document node (the tree root).
    pub fn document_id(&self) -> NodeId {
        self.html.tree.root().id()
    }

    /// The kind of a node, or `None` if the id is unknown.
    pub fn node_kind(&self, id: NodeId) -> Option<NodeKind> {
        Some(match self.html.tree.get(id)?.value() {
            Node::Document => NodeKind::Document,
            Node::Fragment => NodeKind::Fragment,
            Node::Doctype(_) => NodeKind::Doctype,
            Node::Comment(_) => NodeKind::Comment,
            Node::Text(_) => NodeKind::Text,
            Node::Element(_) => NodeKind::Element,
            Node::ProcessingInstruction(_) => NodeKind::Comment,
        })
    }

    /// Lower-case tag name of an element.
    pub fn tag_name(&self, id: NodeId) -> Option<&str> {
        self.html
            .tree
            .get(id)?
            .value()
            .as_element()
            .map(Element::name)
    }

    /// Parent of a node.
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.html.tree.get(id)?.parent().map(|p| p.id())
    }

    /// All child nodes, in order.
    pub fn children(&self, id: NodeId) -> Vec<NodeId> {
        self.html
            .tree
            .get(id)
            .map(|n| n.children().map(|c| c.id()).collect())
            .unwrap_or_default()
    }

    /// True when `id` is `ancestor` or one of its descendants.
    pub fn is_inclusive_descendant(&self, id: NodeId, ancestor: NodeId) -> bool {
        let mut current = self.html.tree.get(id);
        while let Some(node) = current {
            if node.id() == ancestor {
                return true;
            }
            current = node.parent();
        }
        false
    }

    /// Text of a text/comment node, or the concatenated descendant text of
    /// an element (the DOM `textContent`).
    pub fn text_content(&self, id: NodeId) -> String {
        let Some(node) = self.html.tree.get(id) else {
            return String::new();
        };
        match node.value() {
            Node::Text(t) => return t.text.to_string(),
            Node::Comment(c) => return c.comment.to_string(),
            _ => {}
        }
        let mut out = String::new();
        for edge in node.traverse() {
            if let Edge::Open(n) = edge
                && let Node::Text(t) = n.value()
            {
                out.push_str(&t.text);
            }
        }
        out
    }

    /// Replaces a node's content: the data of a text/comment node, or all
    /// children of an element with a single text node.
    pub fn set_text_content(&mut self, id: NodeId, text: &str) {
        let Some(mut node) = self.html.tree.get_mut(id) else {
            return;
        };
        match node.value() {
            Node::Text(t) => {
                t.text = scraper::StrTendril::from(text);
                return;
            }
            Node::Comment(c) => {
                c.comment = scraper::StrTendril::from(text);
                return;
            }
            _ => {}
        }
        self.remove_children(id);
        if !text.is_empty() {
            let text_id = self.create_text(text);
            self.append_child(id, text_id);
        }
    }

    /// An attribute value.
    pub fn attribute(&self, id: NodeId, name: &str) -> Option<&str> {
        self.html.tree.get(id)?.value().as_element()?.attr(name)
    }

    /// All attribute names of an element, in order.
    pub fn attribute_names(&self, id: NodeId) -> Vec<String> {
        self.html
            .tree
            .get(id)
            .and_then(|n| n.value().as_element())
            .map(|el| el.attrs().map(|(k, _)| k.to_owned()).collect())
            .unwrap_or_default()
    }

    /// Sets (or adds) an attribute.
    pub fn set_attribute(&mut self, id: NodeId, name: &str, value: &str) {
        self.rewrite_attributes(id, |attrs| {
            let name = name.to_ascii_lowercase();
            match attrs.iter_mut().find(|a| *a.name.local == *name) {
                Some(attr) => attr.value = StrTendril::from(value),
                None => attrs.push(Attribute {
                    name: QualName::new(None, ns!(), LocalName::from(name)),
                    value: StrTendril::from(value),
                }),
            }
        });
    }

    /// Removes an attribute.
    pub fn remove_attribute(&mut self, id: NodeId, name: &str) {
        let name = name.to_ascii_lowercase();
        self.rewrite_attributes(id, |attrs| attrs.retain(|a| *a.name.local != *name));
    }

    // Elements cache their id and classes, so attribute changes rebuild the
    // element value to keep selector matching correct.
    fn rewrite_attributes(&mut self, id: NodeId, edit: impl FnOnce(&mut Vec<Attribute>)) {
        let Some(mut node) = self.html.tree.get_mut(id) else {
            return;
        };
        let Node::Element(el) = node.value() else {
            return;
        };
        let mut attrs: Vec<Attribute> = el
            .attrs
            .iter()
            .map(|(name, value)| Attribute {
                name: name.clone(),
                value: StrTendril::from(&**value),
            })
            .collect();
        edit(&mut attrs);
        let name = el.name.clone();
        *node.value() = Node::Element(Element::new(name, attrs));
    }

    /// Creates a detached element.
    pub fn create_element(&mut self, tag: &str) -> NodeId {
        let name = QualName::new(None, ns!(html), LocalName::from(tag.to_ascii_lowercase()));
        self.html
            .tree
            .orphan(Node::Element(Element::new(name, Vec::new())))
            .id()
    }

    /// Creates a detached text node.
    pub fn create_text(&mut self, text: &str) -> NodeId {
        self.html
            .tree
            .orphan(Node::Text(Text {
                text: scraper::StrTendril::from(text),
            }))
            .id()
    }

    /// Creates a detached comment.
    pub fn create_comment(&mut self, text: &str) -> NodeId {
        self.html
            .tree
            .orphan(Node::Comment(Comment {
                comment: scraper::StrTendril::from(text),
            }))
            .id()
    }

    /// Moves `child` to the end of `parent`'s children. Refuses to create a
    /// cycle (inserting a node into its own subtree).
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> bool {
        if parent == child || self.is_inclusive_descendant(parent, child) {
            return false;
        }
        match self.html.tree.get_mut(parent) {
            Some(mut p) => {
                p.append_id(child);
                true
            }
            None => false,
        }
    }

    /// Moves `child` before `reference` (which must be a child of `parent`);
    /// appends when `reference` is `None`.
    pub fn insert_before(
        &mut self,
        parent: NodeId,
        child: NodeId,
        reference: Option<NodeId>,
    ) -> bool {
        let Some(reference) = reference else {
            return self.append_child(parent, child);
        };
        if child == reference {
            return true;
        }
        if self.parent(reference) != Some(parent) || self.is_inclusive_descendant(parent, child) {
            return false;
        }
        match self.html.tree.get_mut(reference) {
            Some(mut r) => {
                r.insert_id_before(child);
                true
            }
            None => false,
        }
    }

    /// Detaches a node from its parent (it stays alive and can be reinserted).
    pub fn detach(&mut self, id: NodeId) {
        if let Some(mut node) = self.html.tree.get_mut(id) {
            node.detach();
        }
    }

    fn remove_children(&mut self, id: NodeId) {
        for child in self.children(id) {
            self.detach(child);
        }
    }

    /// Deep- or shallow-copies a node; the copy is detached.
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> Option<NodeId> {
        let value = self.html.tree.get(id)?.value().clone();
        let copy = self.html.tree.orphan(value).id();
        if deep {
            self.copy_children(id, copy);
        }
        Some(copy)
    }

    // Iteratively copies the children of `from` under `to` (same tree).
    fn copy_children(&mut self, from: NodeId, to: NodeId) {
        let mut stack = vec![(from, to)];
        while let Some((src, dst)) = stack.pop() {
            for child in self.children(src) {
                let Some(value) = self.html.tree.get(child).map(|n| n.value().clone()) else {
                    continue;
                };
                let new = self.html.tree.orphan(value).id();
                if let Some(mut d) = self.html.tree.get_mut(dst) {
                    d.append_id(new);
                }
                stack.push((child, new));
            }
        }
    }

    /// Serialized HTML of an element's children.
    pub fn inner_html(&self, id: NodeId) -> String {
        self.html
            .tree
            .get(id)
            .and_then(ElementRef::wrap)
            .map(|el| el.inner_html())
            .unwrap_or_default()
    }

    /// Serialized HTML of an element including itself.
    pub fn outer_html(&self, id: NodeId) -> String {
        self.html
            .tree
            .get(id)
            .and_then(ElementRef::wrap)
            .map(|el| el.html())
            .unwrap_or_default()
    }

    /// Replaces an element's children with parsed HTML.
    pub fn set_inner_html(&mut self, id: NodeId, html: &str) {
        self.remove_children(id);
        let fragment = Html::parse_fragment(html);
        // A parsed fragment is `#fragment > html > ...nodes`.
        let Some(container) = fragment.tree.root().first_child() else {
            return;
        };
        let mut stack: Vec<(NodeId, NodeId)> = container.children().map(|c| (c.id(), id)).collect();
        stack.reverse();
        // Copy depth-first, preserving order: process a node, then push its
        // children in reverse so the first child is handled next.
        while let Some((src, dst_parent)) = stack.pop() {
            let Some(node) = fragment.tree.get(src) else {
                continue;
            };
            let new = self.html.tree.orphan(node.value().clone()).id();
            if let Some(mut parent) = self.html.tree.get_mut(dst_parent) {
                parent.append_id(new);
            }
            let mut kids: Vec<(NodeId, NodeId)> = node.children().map(|c| (c.id(), new)).collect();
            kids.reverse();
            stack.extend(kids);
        }
    }

    /// Elements matching a selector inside `root` (or the whole document when
    /// `root` is the document), in document order.
    pub fn query(
        &self,
        root: NodeId,
        css: &str,
        first_only: bool,
    ) -> Result<Vec<NodeId>, DomError> {
        let selector = parse_selector(css)?;
        let take = if first_only { 1 } else { usize::MAX };
        if root == self.document_id() {
            return Ok(self
                .html
                .select(&selector)
                .take(take)
                .map(|e| e.id())
                .collect());
        }
        let Some(el) = self.html.tree.get(root).and_then(ElementRef::wrap) else {
            // Text nodes and detached non-elements have no descendants to match.
            return Ok(Vec::new());
        };
        Ok(el.select(&selector).take(take).map(|e| e.id()).collect())
    }

    /// Whether an element matches a selector.
    pub fn matches(&self, id: NodeId, css: &str) -> Result<bool, DomError> {
        let selector: Selector = parse_selector(css)?;
        Ok(self
            .html
            .tree
            .get(id)
            .and_then(ElementRef::wrap)
            .is_some_and(|el| selector.matches(&el)))
    }

    /// The first attached element with the given `id` attribute.
    pub fn element_by_id(&self, wanted: &str) -> Option<NodeId> {
        self.html
            .tree
            .root()
            .descendants()
            .find_map(|n| (n.value().as_element()?.id()? == wanted).then(|| n.id()))
    }

    /// The `<head>`, `<body>` or `<html>` element.
    pub fn special_element(&self, tag: &str) -> Option<NodeId> {
        self.html
            .tree
            .root()
            .descendants()
            .find_map(|n| (n.value().as_element()?.name() == tag).then(|| n.id()))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn doc() -> Document {
        Document::parse(
            "<html><body><ul id=list><li class=a>one</li></ul><p>x</p></body></html>",
            None,
        )
    }

    #[test]
    fn create_append_and_query() {
        let mut d = doc();
        let list = d.element_by_id("list").unwrap();
        let li = d.create_element("LI");
        d.set_attribute(li, "class", "b");
        d.set_text_content(li, "two");
        assert!(
            d.query(d.document_id(), "li.b", false).unwrap().is_empty(),
            "detached"
        );
        assert!(d.append_child(list, li));
        let found = d.query(d.document_id(), "li.b", false).unwrap();
        assert_eq!(found, vec![li]);
        assert_eq!(d.select("li").unwrap().len(), 2);
        assert!(d.text().contains("one two"));
    }

    #[test]
    fn attributes_update_selector_matching() {
        let mut d = doc();
        let li = d.query(d.document_id(), "li", true).unwrap()[0];
        d.set_attribute(li, "id", "first");
        assert_eq!(d.element_by_id("first"), Some(li));
        assert!(d.matches(li, "#first.a").unwrap());
        d.remove_attribute(li, "class");
        assert!(!d.matches(li, ".a").unwrap());
        assert_eq!(d.attribute_names(li), vec!["id"]);
    }

    #[test]
    fn inner_html_round_trip() {
        let mut d = doc();
        let list = d.element_by_id("list").unwrap();
        d.set_inner_html(list, "<li>a</li><li>b <b>c</b></li>");
        assert_eq!(d.inner_html(list), "<li>a</li><li>b <b>c</b></li>");
        assert_eq!(d.text_content(list), "ab c");
        assert_eq!(d.select("ul li").unwrap().len(), 2);
    }

    #[test]
    fn insert_before_and_detach() {
        let mut d = doc();
        let list = d.element_by_id("list").unwrap();
        let first = d.children(list)[0];
        let zero = d.create_element("li");
        d.set_text_content(zero, "zero");
        assert!(d.insert_before(list, zero, Some(first)));
        assert_eq!(d.text_content(list), "zeroone");
        d.detach(first);
        assert_eq!(d.text_content(list), "zero");
        assert_eq!(d.parent(first), None);
    }

    #[test]
    fn refuses_cycles() {
        let mut d = doc();
        let list = d.element_by_id("list").unwrap();
        let li = d.children(list)[0];
        assert!(!d.append_child(li, list));
        assert!(!d.append_child(list, list));
    }

    #[test]
    fn clone_is_deep_and_detached() {
        let mut d = doc();
        let list = d.element_by_id("list").unwrap();
        let copy = d.clone_node(list, true).unwrap();
        assert_eq!(d.parent(copy), None);
        assert_eq!(d.text_content(copy), "one");
        let body = d.special_element("body").unwrap();
        d.append_child(body, copy);
        assert_eq!(d.select("ul").unwrap().len(), 2);
    }

    #[test]
    fn node_kinds() {
        let mut d = doc();
        assert_eq!(d.node_kind(d.document_id()), Some(NodeKind::Document));
        let t = d.create_text("hi");
        assert_eq!(d.node_kind(t), Some(NodeKind::Text));
        d.set_text_content(t, "bye");
        assert_eq!(d.text_content(t), "bye");
    }
}
