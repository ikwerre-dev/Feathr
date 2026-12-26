//! Node-level reads and writes used by the JavaScript engine.
//!
//! Nodes are addressed by [`NodeId`]. Detached and newly created nodes live in
//! the same arena as the document but are unreachable from the root until
//! they are inserted, exactly like nodes in a browser DOM.

use html5ever::{LocalName, QualName, local_name, ns};
use selectors::matching::SelectorCaches;

use crate::select::Selector;
use crate::sink;
use crate::tree::{Attr, Data, Element, NodeId, Str};
use crate::{Document, DomError, MAX_DOM_BYTES, parse_selector};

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
    /// Approximate memory the page uses, in bytes. Removed nodes count too:
    /// scripts may still hold them. Callers that let untrusted code change
    /// a document should stop it at [`MAX_DOM_BYTES`].
    pub fn memory_used(&self) -> usize {
        self.tree.bytes()
    }

    /// The id of the document node (the tree root).
    pub fn document_id(&self) -> NodeId {
        NodeId::ROOT
    }

    /// The kind of a node, or `None` if the id is unknown.
    pub fn node_kind(&self, id: NodeId) -> Option<NodeKind> {
        Some(match self.tree.data(id)? {
            Data::Document => NodeKind::Document,
            Data::Fragment => NodeKind::Fragment,
            Data::Doctype(_) => NodeKind::Doctype,
            Data::Comment(_) => NodeKind::Comment,
            Data::Text(_) => NodeKind::Text,
            Data::Element(_) => NodeKind::Element,
        })
    }

    /// Lower-case tag name of an element.
    pub fn tag_name(&self, id: NodeId) -> Option<&str> {
        self.tree.element(id).map(Element::local)
    }

    /// Parent of a node.
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.tree.parent(id)
    }

    /// First child node.
    pub fn first_child(&self, id: NodeId) -> Option<NodeId> {
        self.tree.first_child(id)
    }

    /// Last child node.
    pub fn last_child(&self, id: NodeId) -> Option<NodeId> {
        self.tree.last_child(id)
    }

    /// The node after this one with the same parent.
    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.tree.next_sibling(id)
    }

    /// The node before this one with the same parent.
    pub fn previous_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.tree.prev_sibling(id)
    }

    /// All child nodes, in order.
    pub fn children(&self, id: NodeId) -> Vec<NodeId> {
        self.tree.children(id).collect()
    }

    /// True when `id` is `ancestor` or one of its descendants.
    pub fn is_inclusive_descendant(&self, id: NodeId, ancestor: NodeId) -> bool {
        let mut current = Some(id);
        while let Some(node) = current {
            if node == ancestor {
                return true;
            }
            current = self.tree.parent(node);
        }
        false
    }

    /// Text of a text/comment node, or the concatenated descendant text of
    /// an element (the DOM `textContent`).
    pub fn text_content(&self, id: NodeId) -> String {
        match self.tree.data(id) {
            Some(Data::Text(s) | Data::Comment(s)) => self.tree.str(s).to_owned(),
            Some(_) => self.tree.subtree_text(id).collect(),
            None => String::new(),
        }
    }

    /// Replaces a node's content: the data of a text/comment node, or all
    /// children of an element with a single text node.
    pub fn set_text_content(&mut self, id: NodeId, text: &str) {
        match self.tree.data_mut(id) {
            Some(Data::Text(s) | Data::Comment(s)) => {
                let freed = s.heap_bytes();
                *s = Str::owned(text);
                self.tree.account(text.len(), freed);
                self.tree.content_changed(id);
                return;
            }
            Some(_) => {}
            None => return,
        }
        self.remove_children(id);
        if !text.is_empty() {
            let text_id = self.create_text(text);
            self.tree.append(id, text_id);
        }
    }

    /// An attribute value.
    pub fn attribute(&self, id: NodeId, name: &str) -> Option<&str> {
        let el = self.tree.element(id)?;
        self.tree.attr(el, name)
    }

    /// All attribute names of an element, in order.
    pub fn attribute_names(&self, id: NodeId) -> Vec<String> {
        self.tree
            .element(id)
            .map(|el| el.attrs.iter().map(|a| a.name.local.to_string()).collect())
            .unwrap_or_default()
    }

    /// Sets (or adds) an attribute.
    pub fn set_attribute(&mut self, id: NodeId, name: &str, value: &str) {
        let name = name.to_ascii_lowercase();
        self.slot_changes(id, &name);
        let Some(el) = self.tree.element_mut(id) else {
            return;
        };
        let (added, freed) = match el.attrs.iter_mut().find(|a| *a.name.local == *name) {
            Some(attr) => {
                let old = std::mem::replace(&mut attr.value, Str::owned(value));
                (value.len(), old.heap_bytes())
            }
            None => {
                el.attrs.push(Attr {
                    name: QualName::new(None, ns!(), LocalName::from(name)),
                    value: Str::owned(value),
                });
                (size_of::<Attr>() + value.len(), 0)
            }
        };
        self.tree.account(added, freed);
        self.tree.content_changed(id);
    }

    /// An attribute that decides which slot an element shows in changes.
    fn slot_changes(&mut self, id: NodeId, attribute: &str) {
        if self.tree.shadows.is_none() || !matches!(attribute, "slot" | "name") {
            return;
        }
        let host = match attribute {
            "slot" => self.tree.parent(id),
            _ => self.tree.host_of(id),
        };
        if let Some(host) = host.filter(|&host| self.tree.shadow_root(host).is_some()) {
            let moved = if attribute == "slot" {
                vec![id]
            } else {
                self.tree.assigned(id)
            };
            for id in moved {
                self.tree.leaving(id);
            }
            self.tree.slots_changed(host);
        }
    }

    /// Removes an attribute.
    pub fn remove_attribute(&mut self, id: NodeId, name: &str) {
        let name = name.to_ascii_lowercase();
        self.slot_changes(id, &name);
        if let Some(el) = self.tree.element_mut(id) {
            el.attrs.retain(|a| *a.name.local != *name);
            self.tree.content_changed(id);
        }
    }

    /// Creates a detached element.
    pub fn create_element(&mut self, tag: &str) -> NodeId {
        let name = QualName::new(None, ns!(html), LocalName::from(tag.to_ascii_lowercase()));
        self.tree.orphan(Data::Element(Element {
            name,
            attrs: Vec::new(),
        }))
    }

    /// Creates a detached text node.
    pub fn create_text(&mut self, text: &str) -> NodeId {
        self.tree.orphan(Data::Text(Str::owned(text)))
    }

    /// Creates a detached comment.
    pub fn create_comment(&mut self, text: &str) -> NodeId {
        self.tree.orphan(Data::Comment(Str::owned(text)))
    }

    /// Moves `child` to the end of `parent`'s children. Refuses to create a
    /// cycle (inserting a node into its own subtree).
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> bool {
        if parent == child
            || !self.tree.contains(parent)
            || !self.tree.contains(child)
            || self.tree.is_within(parent, child)
        {
            return false;
        }
        self.tree.append(parent, child);
        true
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
        if self.tree.parent(reference) != Some(parent)
            || !self.tree.contains(child)
            || self.tree.is_within(parent, child)
        {
            return false;
        }
        self.tree.insert_before(reference, child);
        true
    }

    /// Detaches a node from its parent (it stays alive and can be reinserted).
    pub fn detach(&mut self, id: NodeId) {
        self.tree.detach(id);
    }

    fn remove_children(&mut self, id: NodeId) {
        while let Some(child) = self.tree.first_child(id) {
            self.tree.detach(child);
        }
    }

    /// Deep- or shallow-copies a node; the copy is detached.
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> Option<NodeId> {
        if deep {
            return self.tree.copy_subtree(None, id);
        }
        let data = self.tree.owned_data(id)?;
        Some(self.tree.orphan(data))
    }

    /// Serialized HTML of an element's children.
    pub fn inner_html(&self, id: NodeId) -> String {
        if self.tree.element(id).is_none() {
            return String::new();
        }
        crate::serialize::serialize(&self.tree, id, false)
    }

    /// Serialized HTML of an element including itself.
    pub fn outer_html(&self, id: NodeId) -> String {
        if self.tree.element(id).is_none() {
            return String::new();
        }
        crate::serialize::serialize(&self.tree, id, true)
    }

    /// Replaces an element's children with parsed HTML.
    pub fn set_inner_html(&mut self, id: NodeId, html: &str) {
        let Some(context) = self.tree.element(id).map(|el| el.name.clone()) else {
            return;
        };
        let id = match context.local {
            local_name!("template") => self.template_contents(id),
            _ => id,
        };
        self.remove_children(id);
        let context = if context.local == local_name!("") {
            QualName::new(None, ns!(html), local_name!("body"))
        } else {
            context
        };
        // Its nodes are held twice while they are copied over.
        let room = MAX_DOM_BYTES.saturating_sub(self.tree.bytes()) / 2;
        let (fragment, holder) = sink::parse_fragment(html, context, room);
        let Some(holder) = holder else { return };
        for child in fragment.children(holder).collect::<Vec<_>>() {
            if let Some(copy) = self.tree.copy_subtree(Some(&fragment), child) {
                self.tree.append(id, copy);
            }
        }
    }

    /// Parses `html` as a document of its own, kept in a detached element
    /// next to this one.
    pub fn parse_beside(&mut self, html: &str) -> NodeId {
        let holder = self.create_element(crate::FRAGMENT);
        if html.len() <= MAX_DOM_BYTES.saturating_sub(self.tree.bytes()) / 2 {
            let other = sink::parse_document(html);
            for child in other.children(NodeId::ROOT).collect::<Vec<_>>() {
                if let Some(copy) = self.tree.copy_subtree(Some(&other), child) {
                    self.tree.append(holder, copy);
                }
            }
        }
        holder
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
        let scope = (root != NodeId::ROOT).then_some(root);
        if !matches!(
            self.tree.data(root),
            Some(Data::Element(_) | Data::Fragment | Data::Document)
        ) {
            // Text nodes and other non-elements have no descendants to match.
            return Ok(Vec::new());
        }
        Ok(self.matching(&selector, root, scope, first_only))
    }

    pub(crate) fn matching(
        &self,
        selector: &Selector,
        root: NodeId,
        scope: Option<NodeId>,
        first_only: bool,
    ) -> Vec<NodeId> {
        let mut caches = SelectorCaches::default();
        let mut found = Vec::new();
        for id in self.tree.live_descendants(root) {
            if selector.matches(&self.tree, id, scope, &mut caches) {
                found.push(id);
                if first_only {
                    break;
                }
            }
        }
        found
    }

    /// Whether an element matches a selector.
    pub fn matches(&self, id: NodeId, css: &str) -> Result<bool, DomError> {
        let selector = parse_selector(css)?;
        Ok(selector.matches(&self.tree, id, None, &mut SelectorCaches::default()))
    }

    /// The first attached element with the given `id` attribute.
    pub fn element_by_id(&self, wanted: &str) -> Option<NodeId> {
        self.tree.live_descendants(NodeId::ROOT).find(|&id| {
            let el = self.tree.element(id);
            el.and_then(|el| self.tree.attr_named(el, &local_name!("id"))) == Some(wanted)
        })
    }

    /// Every attached element whose tag name is `tag`, in document order.
    /// Much cheaper than [`Document::query`] with a type selector.
    pub fn elements_by_tag(&self, tag: &str) -> Vec<NodeId> {
        let local = LocalName::from(tag);
        self.tree
            .descendant_elements(NodeId::ROOT)
            .filter(|(_, el)| el.is(&local))
            .map(|(id, _)| id)
            .collect()
    }

    /// The `<head>`, `<body>` or `<html>` element.
    pub fn special_element(&self, tag: &str) -> Option<NodeId> {
        self.tree.first_element_named(&LocalName::from(tag))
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
