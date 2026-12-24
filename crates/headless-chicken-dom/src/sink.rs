//! Connects html5ever's spec-compliant tree builder to [`Tree`].

use std::borrow::Cow;
use std::cell::{Cell, Ref, RefCell};
use std::sync::LazyLock;

use html5ever::tendril::StrTendril;
use html5ever::tree_builder::{
    ElementFlags, NodeOrText, QuirksMode, TreeBuilder, TreeBuilderOpts, TreeSink, create_element,
};
use html5ever::{Attribute, QualName, expanded_name, local_name, ns};

use crate::MAX_DOM_BYTES;
use crate::tokenizer::{self, Start};
use crate::tree::{Attr, Data, Element, NodeId, Tree};

/// Returned by `elem_name` for a non-element; the tree builder never asks.
static NO_NAME: LazyLock<QualName> = LazyLock::new(|| QualName::new(None, ns!(), local_name!("")));

/// Collects the tree, within a budget.
///
/// For most tags the tree builder searches its stack of open elements, so a
/// page that never closes any costs time quadratic in its length. Counting
/// what those searches look at bounds the time without limiting the depth of
/// ordinary pages. Once a budget is used up the rest of the input is ignored.
pub(crate) struct Sink {
    tree: RefCell<Tree>,
    /// Elements looked at so far.
    work: Cell<usize>,
    max_work: usize,
    max_bytes: usize,
}

impl Sink {
    fn new(input_len: usize, max_bytes: usize) -> Self {
        Self {
            // The estimate of a hostile page must not exceed the limit either.
            tree: RefCell::new(Tree::new(input_len.min(max_bytes))),
            work: Cell::new(0),
            max_work: 50_000_000 + input_len.saturating_mul(50),
            max_bytes,
        }
    }

    fn look(&self) {
        self.work.set(self.work.get() + 1);
    }

    fn exhausted(&self) -> bool {
        self.work.get() > self.max_work || self.tree.borrow().bytes() > self.max_bytes
    }
}

/// Parses a complete document.
pub(crate) fn parse_document(html: &str) -> Tree {
    let sink = Sink::new(html.len(), MAX_DOM_BYTES);
    let builder = TreeBuilder::new(sink, TreeBuilderOpts::default());
    tokenizer::tokenize(&builder, html, Start::Data, || builder.sink.exhausted());
    builder.sink.finish()
}

/// Parses `html` as the children of an element named `context`, using about
/// `max_bytes` at most. Returns the tree and the node holding the parsed
/// children.
pub(crate) fn parse_fragment(
    html: &str,
    context: QualName,
    max_bytes: usize,
) -> (Tree, Option<NodeId>) {
    let sink = Sink::new(html.len(), max_bytes);
    let context = create_element(&sink, context, Vec::new());
    let builder = TreeBuilder::new_for_fragment(sink, context, None, TreeBuilderOpts::default());
    let start = Start::from_html5ever(builder.tokenizer_state_for_context_elem(false));
    tokenizer::tokenize(&builder, html, start, || builder.sink.exhausted());
    let tree = builder.sink.finish();
    // The fragment parser puts its results under an `html` element at the root.
    let holder = tree.first_child(NodeId::ROOT);
    (tree, holder)
}

fn convert_attrs(tree: &mut Tree, attrs: Vec<Attribute>) -> Vec<Attr> {
    attrs
        .into_iter()
        .map(|a| Attr {
            value: tree.intern(&a.value),
            name: a.name,
        })
        .collect()
}

impl Sink {
    fn insert_text_or_node(
        &self,
        child: NodeOrText<NodeId>,
        place: impl FnOnce(&mut Tree, NodeId),
        merge_with: Option<NodeId>,
    ) {
        let mut tree = self.tree.borrow_mut();
        match child {
            NodeOrText::AppendNode(id) => place(&mut tree, id),
            NodeOrText::AppendText(text) => {
                if let Some(prev) = merge_with
                    && matches!(tree.data(prev), Some(Data::Text(_)))
                {
                    tree.extend_text(prev, &text);
                    return;
                }
                let s = tree.intern(&text);
                let id = tree.orphan(Data::Text(s));
                place(&mut tree, id);
            }
        }
    }
}

impl TreeSink for Sink {
    type Handle = NodeId;
    type Output = Tree;
    type ElemName<'a> = Ref<'a, QualName>;

    fn finish(self) -> Tree {
        self.tree.into_inner()
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> NodeId {
        NodeId::ROOT
    }

    fn elem_name<'a>(&'a self, target: &'a NodeId) -> Ref<'a, QualName> {
        self.look();
        Ref::map(self.tree.borrow(), |tree| match tree.element(*target) {
            Some(el) => &el.name,
            None => &*NO_NAME,
        })
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        _flags: ElementFlags,
    ) -> NodeId {
        let template = name.expanded() == expanded_name!(html "template");
        let mut tree = self.tree.borrow_mut();
        let attrs = convert_attrs(&mut tree, attrs);
        let id = tree.orphan(Data::Element(Element { name, attrs }));
        if template {
            let contents = tree.orphan(Data::Fragment);
            tree.append(id, contents);
        }
        id
    }

    fn create_comment(&self, text: StrTendril) -> NodeId {
        let mut tree = self.tree.borrow_mut();
        let s = tree.intern(&text);
        tree.orphan(Data::Comment(s))
    }

    fn create_pi(&self, _target: StrTendril, data: StrTendril) -> NodeId {
        // Processing instructions only occur in XML; keep the data as a comment.
        self.create_comment(data)
    }

    fn append(&self, parent: &NodeId, child: NodeOrText<NodeId>) {
        let last = self.tree.borrow().last_child(*parent);
        let parent = *parent;
        self.insert_text_or_node(child, |tree, id| tree.append(parent, id), last);
    }

    fn append_based_on_parent_node(
        &self,
        element: &NodeId,
        prev_element: &NodeId,
        child: NodeOrText<NodeId>,
    ) {
        if self.tree.borrow().parent(*element).is_some() {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
        let mut tree = self.tree.borrow_mut();
        let s = tree.intern(&name);
        let id = tree.orphan(Data::Doctype(s));
        tree.append(NodeId::ROOT, id);
    }

    fn get_template_contents(&self, target: &NodeId) -> NodeId {
        self.tree.borrow().first_child(*target).unwrap_or(*target)
    }

    fn same_node(&self, x: &NodeId, y: &NodeId) -> bool {
        self.look();
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &NodeId, child: NodeOrText<NodeId>) {
        let (has_parent, prev) = {
            let tree = self.tree.borrow();
            (tree.parent(*sibling).is_some(), tree.prev_sibling(*sibling))
        };
        if !has_parent {
            return;
        }
        let sibling = *sibling;
        self.insert_text_or_node(child, |tree, id| tree.insert_before(sibling, id), prev);
    }

    fn add_attrs_if_missing(&self, target: &NodeId, attrs: Vec<Attribute>) {
        let mut tree = self.tree.borrow_mut();
        let Some(existing) = tree
            .element(*target)
            .map(|el| el.attrs.iter().map(|a| a.name.clone()).collect::<Vec<_>>())
        else {
            return;
        };
        let missing: Vec<Attribute> = attrs
            .into_iter()
            .filter(|a| !existing.contains(&a.name))
            .collect();
        let converted = convert_attrs(&mut tree, missing);
        if let Some(el) = tree.element_mut(*target) {
            el.attrs.extend(converted);
        }
    }

    fn remove_from_parent(&self, target: &NodeId) {
        self.tree.borrow_mut().detach(*target);
    }

    fn reparent_children(&self, node: &NodeId, new_parent: &NodeId) {
        self.tree.borrow_mut().reparent_children(*node, *new_parent);
    }
}

/// html5ever's own tokenizer, kept as the reference the tests compare
/// Headless Chicken's tokenizer against.
#[cfg(test)]
pub(crate) mod reference {
    use html5ever::tendril::TendrilSink;
    use html5ever::{ParseOpts, QualName};

    use super::Sink;
    use crate::tree::{NodeId, Tree};

    pub(crate) fn parse_document(html: &str) -> Tree {
        html5ever::parse_document(Sink::new(html.len(), usize::MAX), ParseOpts::default()).one(html)
    }

    pub(crate) fn parse_fragment(html: &str, context: QualName) -> (Tree, Option<NodeId>) {
        let tree = html5ever::parse_fragment(
            Sink::new(html.len(), usize::MAX),
            ParseOpts::default(),
            context,
            Vec::new(),
            false,
        )
        .one(html);
        let holder = tree.first_child(NodeId::ROOT);
        (tree, holder)
    }
}
