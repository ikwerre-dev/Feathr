//! Connects html5ever's spec-compliant tree builder to [`Tree`].

use std::borrow::Cow;
use std::cell::{Ref, RefCell};
use std::sync::LazyLock;

use html5ever::tendril::StrTendril;
use html5ever::tree_builder::{
    ElementFlags, NodeOrText, QuirksMode, TreeBuilder, TreeBuilderOpts, TreeSink, create_element,
};
use html5ever::{Attribute, QualName, expanded_name, local_name, ns};

use crate::tokenizer::{self, Start};
use crate::tree::{Attr, Data, Element, NodeId, Tree};

/// Returned by `elem_name` for a non-element; the tree builder never asks.
static NO_NAME: LazyLock<QualName> = LazyLock::new(|| QualName::new(None, ns!(), local_name!("")));

pub(crate) struct Sink(RefCell<Tree>);

impl Sink {
    fn new(input_len: usize) -> Self {
        Self(RefCell::new(Tree::new(input_len)))
    }
}

/// Parses a complete document.
pub(crate) fn parse_document(html: &str) -> Tree {
    let builder = TreeBuilder::new(Sink::new(html.len()), TreeBuilderOpts::default());
    tokenizer::tokenize(&builder, html, Start::Data);
    builder.sink.finish()
}

/// Parses `html` as the children of an element named `context`. Returns the
/// tree and the node holding the parsed children.
pub(crate) fn parse_fragment(html: &str, context: QualName) -> (Tree, Option<NodeId>) {
    let sink = Sink::new(html.len());
    let context = create_element(&sink, context, Vec::new());
    let builder = TreeBuilder::new_for_fragment(sink, context, None, TreeBuilderOpts::default());
    let start = Start::from_html5ever(builder.tokenizer_state_for_context_elem(false));
    tokenizer::tokenize(&builder, html, start);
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
        let mut tree = self.0.borrow_mut();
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
        self.0.into_inner()
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> NodeId {
        NodeId::ROOT
    }

    fn elem_name<'a>(&'a self, target: &'a NodeId) -> Ref<'a, QualName> {
        Ref::map(self.0.borrow(), |tree| match tree.element(*target) {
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
        let mut tree = self.0.borrow_mut();
        let attrs = convert_attrs(&mut tree, attrs);
        let id = tree.orphan(Data::Element(Element { name, attrs }));
        if template {
            let contents = tree.orphan(Data::Fragment);
            tree.append(id, contents);
        }
        id
    }

    fn create_comment(&self, text: StrTendril) -> NodeId {
        let mut tree = self.0.borrow_mut();
        let s = tree.intern(&text);
        tree.orphan(Data::Comment(s))
    }

    fn create_pi(&self, _target: StrTendril, data: StrTendril) -> NodeId {
        // Processing instructions only occur in XML; keep the data as a comment.
        self.create_comment(data)
    }

    fn append(&self, parent: &NodeId, child: NodeOrText<NodeId>) {
        let last = self.0.borrow().last_child(*parent);
        let parent = *parent;
        self.insert_text_or_node(child, |tree, id| tree.append(parent, id), last);
    }

    fn append_based_on_parent_node(
        &self,
        element: &NodeId,
        prev_element: &NodeId,
        child: NodeOrText<NodeId>,
    ) {
        if self.0.borrow().parent(*element).is_some() {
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
        let mut tree = self.0.borrow_mut();
        let s = tree.intern(&name);
        let id = tree.orphan(Data::Doctype(s));
        tree.append(NodeId::ROOT, id);
    }

    fn get_template_contents(&self, target: &NodeId) -> NodeId {
        self.0.borrow().first_child(*target).unwrap_or(*target)
    }

    fn same_node(&self, x: &NodeId, y: &NodeId) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &NodeId, child: NodeOrText<NodeId>) {
        let (has_parent, prev) = {
            let tree = self.0.borrow();
            (tree.parent(*sibling).is_some(), tree.prev_sibling(*sibling))
        };
        if !has_parent {
            return;
        }
        let sibling = *sibling;
        self.insert_text_or_node(child, |tree, id| tree.insert_before(sibling, id), prev);
    }

    fn add_attrs_if_missing(&self, target: &NodeId, attrs: Vec<Attribute>) {
        let mut tree = self.0.borrow_mut();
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
        self.0.borrow_mut().detach(*target);
    }

    fn reparent_children(&self, node: &NodeId, new_parent: &NodeId) {
        self.0.borrow_mut().reparent_children(*node, *new_parent);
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
        html5ever::parse_document(Sink::new(html.len()), ParseOpts::default()).one(html)
    }

    pub(crate) fn parse_fragment(html: &str, context: QualName) -> (Tree, Option<NodeId>) {
        let tree = html5ever::parse_fragment(
            Sink::new(html.len()),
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
