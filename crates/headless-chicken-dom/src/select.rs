//! CSS selector matching on [`Tree`], using Servo's `selectors` engine.

use std::fmt;

use cssparser::{ParseError, ToCss, match_ignore_ascii_case};
use html5ever::{LocalName, Namespace, local_name, ns};
use precomputed_hash::PrecomputedHash;
use selectors::attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint};
use selectors::bloom::BloomFilter;
use selectors::matching::{self, ElementSelectorFlags, MatchingContext, SelectorCaches};
use selectors::parser::{self, ParseRelative, SelectorList, SelectorParseErrorKind};
use selectors::{Element as SelectorsElement, OpaqueElement};

use crate::tree::{Data, NodeId, Tree};

/// A parsed selector list.
#[derive(Debug, Clone)]
pub(crate) struct Selector(SelectorList<Simple>);

impl Selector {
    pub(crate) fn parse(css: &str) -> Result<Self, String> {
        let mut parser = cssparser::Parser::new(css);
        SelectorList::parse(&Parser, &mut parser, ParseRelative::No)
            .map(Self)
            .map_err(|e| format!("{:?}", e.kind))
    }

    /// Whether `id` matches. `scope` is the element `:scope` refers to.
    pub(crate) fn matches(
        &self,
        tree: &Tree,
        id: NodeId,
        scope: Option<NodeId>,
        caches: &mut SelectorCaches,
    ) -> bool {
        if tree.element(id).is_none() {
            return false;
        }
        let el = El { tree, id };
        let mut context = MatchingContext::new(
            matching::MatchingMode::Normal,
            None,
            caches,
            matching::QuirksMode::NoQuirks,
            matching::NeedsSelectorFlags::No,
            matching::MatchingForInvalidation::No,
        );
        context.scope_element = scope.map(|s| El { tree, id: s }.opaque());
        self.0
            .slice()
            .iter()
            .any(|s| matching::matches_selector(s, 0, None, el, &mut context))
    }
}

#[derive(Clone, Copy, Debug)]
struct Parser;

impl<'i> parser::Parser<'i> for Parser {
    type Impl = Simple;
    type Error = SelectorParseErrorKind;

    fn parse_is_and_where(&self) -> bool {
        true
    }

    fn parse_has(&self) -> bool {
        true
    }

    fn parse_non_ts_pseudo_class(
        &self,
        name: &str,
    ) -> Result<NonTSPseudoClass, ParseError<Self::Error>> {
        Ok(match_ignore_ascii_case! { &name,
            "checked" => NonTSPseudoClass::Checked,
            "disabled" => NonTSPseudoClass::Disabled,
            "enabled" => NonTSPseudoClass::Enabled,
            "link" | "any-link" => NonTSPseudoClass::Link,
            "hover" | "active" | "focus" | "focus-within" | "focus-visible"
            | "visited" | "target" => NonTSPseudoClass::Never,
            _ => return Err(ParseError::custom(
                SelectorParseErrorKind::UnsupportedPseudoClassOrElement,
            )),
        })
    }
}

/// Selector implementation without pseudo-classes that need styling state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Simple;

impl parser::SelectorImpl for Simple {
    type AttrValue = CssString;
    type Identifier = CssLocalName;
    type LocalName = CssLocalName;
    type NamespacePrefix = CssLocalName;
    type NamespaceUrl = Namespace;
    type BorrowedNamespaceUrl = Namespace;
    type BorrowedLocalName = CssLocalName;
    type NonTSPseudoClass = NonTSPseudoClass;
    type PseudoElement = PseudoElement;
    type ExtraMatchingData<'a> = ();
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CssString(String);

impl<'a> From<&'a str> for CssString {
    fn from(s: &'a str) -> Self {
        Self(s.to_owned())
    }
}

impl AsRef<str> for CssString {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl ToCss for CssString {
    fn to_css<W: fmt::Write>(&self, dest: &mut W) -> fmt::Result {
        cssparser::serialize_string(&self.0, dest)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct CssLocalName(LocalName);

impl<'a> From<&'a str> for CssLocalName {
    fn from(s: &'a str) -> Self {
        Self(s.into())
    }
}

impl ToCss for CssLocalName {
    fn to_css<W: fmt::Write>(&self, dest: &mut W) -> fmt::Result {
        dest.write_str(&self.0)
    }
}

impl PrecomputedHash for CssLocalName {
    fn precomputed_hash(&self) -> u32 {
        self.0.precomputed_hash()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NonTSPseudoClass {
    /// A ticked box or a chosen option, as far as the attributes tell.
    Checked,
    Disabled,
    Enabled,
    Link,
    /// Depends on the pointer, the focus or the address: never matches.
    Never,
}

impl parser::NonTSPseudoClass for NonTSPseudoClass {
    fn is_active_or_hover(&self) -> bool {
        false
    }

    fn is_user_action_state(&self) -> bool {
        false
    }
}

impl ToCss for NonTSPseudoClass {
    fn to_css<W: fmt::Write>(&self, _dest: &mut W) -> fmt::Result {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PseudoElement {}

impl parser::PseudoElement for PseudoElement {}

impl ToCss for PseudoElement {
    fn to_css<W: fmt::Write>(&self, _dest: &mut W) -> fmt::Result {
        Ok(())
    }
}

/// An element as seen by the selector engine.
#[derive(Clone, Copy)]
struct El<'a> {
    tree: &'a Tree,
    id: NodeId,
}

impl fmt::Debug for El<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "El({:?})", self.id)
    }
}

impl<'a> El<'a> {
    fn wrap(tree: &'a Tree, id: Option<NodeId>) -> Option<Self> {
        let id = id?;
        tree.element(id).map(|_| Self { tree, id })
    }

    fn element(&self) -> Option<&'a crate::tree::Element> {
        self.tree.element(self.id)
    }

    fn is_control(&self) -> bool {
        self.element().is_some_and(|el| {
            matches!(
                el.local(),
                "button" | "input" | "select" | "textarea" | "option" | "optgroup" | "fieldset"
            )
        })
    }

    /// Whether a control or a fieldset around it is disabled.
    fn is_disabled(&self) -> bool {
        let mut current = Some(*self);
        while let Some(at) = current {
            if (at.id == self.id || at.element().is_some_and(|el| el.local() == "fieldset"))
                && at
                    .element()
                    .is_some_and(|el| at.tree.attr_named(el, &local_name!("disabled")).is_some())
            {
                return true;
            }
            current = El::wrap(at.tree, at.tree.parent(at.id));
        }
        false
    }

    fn sibling_element(&self, mut next: impl FnMut(NodeId) -> Option<NodeId>) -> Option<Self> {
        let mut current = next(self.id);
        while let Some(id) = current {
            if self.tree.element(id).is_some() {
                return Some(Self {
                    tree: self.tree,
                    id,
                });
            }
            current = next(id);
        }
        None
    }
}

impl SelectorsElement for El<'_> {
    type Impl = Simple;

    fn opaque(&self) -> OpaqueElement {
        // Node ids are unique per tree, so their address in a stable list
        // would work too; a boxed-free identity is the element reference.
        match self.element() {
            Some(el) => OpaqueElement::new(el),
            None => OpaqueElement::new(self.tree),
        }
    }

    fn parent_element(&self) -> Option<Self> {
        El::wrap(self.tree, self.tree.parent(self.id))
    }

    fn parent_node_is_shadow_root(&self) -> bool {
        false
    }

    fn containing_shadow_host(&self) -> Option<Self> {
        None
    }

    fn is_pseudo_element(&self) -> bool {
        false
    }

    fn is_part(&self, _name: &CssLocalName) -> bool {
        false
    }

    fn is_same_type(&self, other: &Self) -> bool {
        match (self.element(), other.element()) {
            (Some(a), Some(b)) => a.name == b.name,
            _ => false,
        }
    }

    fn imported_part(&self, _name: &CssLocalName) -> Option<CssLocalName> {
        None
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        let tree = self.tree;
        self.sibling_element(|id| tree.prev_sibling(id))
    }

    fn next_sibling_element(&self) -> Option<Self> {
        let tree = self.tree;
        self.sibling_element(|id| tree.next_sibling(id))
    }

    fn first_element_child(&self) -> Option<Self> {
        let tree = self.tree;
        let first = tree.first_child(self.id)?;
        if tree.element(first).is_some() {
            return Some(Self { tree, id: first });
        }
        Self { tree, id: first }.sibling_element(|id| tree.next_sibling(id))
    }

    fn is_html_element_in_html_document(&self) -> bool {
        self.element().is_some_and(|el| el.name.ns == ns!(html))
    }

    fn has_local_name(&self, name: &CssLocalName) -> bool {
        self.element().is_some_and(|el| el.name.local == name.0)
    }

    fn has_namespace(&self, namespace: &Namespace) -> bool {
        self.element().is_some_and(|el| el.name.ns == *namespace)
    }

    fn attr_matches(
        &self,
        ns: &NamespaceConstraint<&Namespace>,
        local_name: &CssLocalName,
        operation: &AttrSelectorOperation<&CssString>,
    ) -> bool {
        let Some(el) = self.element() else {
            return false;
        };
        el.attrs.iter().any(|a| {
            !matches!(*ns, NamespaceConstraint::Specific(url) if *url != a.name.ns)
                && a.name.local == local_name.0
                && operation.eval_str(self.tree.str(&a.value))
        })
    }

    fn match_non_ts_pseudo_class(
        &self,
        pc: &NonTSPseudoClass,
        _context: &mut MatchingContext<'_, Simple>,
    ) -> bool {
        let Some(el) = self.element() else {
            return false;
        };
        let has = |name| self.tree.attr_named(el, &name).is_some();
        match pc {
            NonTSPseudoClass::Checked => match el.local() {
                "input" => has(local_name!("checked")),
                "option" => has(local_name!("selected")),
                _ => false,
            },
            NonTSPseudoClass::Disabled => self.is_control() && self.is_disabled(),
            NonTSPseudoClass::Enabled => self.is_control() && !self.is_disabled(),
            NonTSPseudoClass::Link => {
                matches!(el.local(), "a" | "area") && has(local_name!("href"))
            }
            NonTSPseudoClass::Never => false,
        }
    }

    fn match_pseudo_element(
        &self,
        _pe: &PseudoElement,
        _context: &mut MatchingContext<'_, Simple>,
    ) -> bool {
        false
    }

    fn is_link(&self) -> bool {
        self.element().is_some_and(|el| el.local() == "link")
    }

    fn is_html_slot_element(&self) -> bool {
        self.element().is_some_and(|el| el.local() == "slot")
    }

    fn has_id(&self, id: &CssLocalName, case_sensitivity: CaseSensitivity) -> bool {
        self.element()
            .and_then(|el| self.tree.attr_named(el, &local_name!("id")))
            .is_some_and(|value| case_sensitivity.eq(id.0.as_bytes(), value.as_bytes()))
    }

    fn has_class(&self, name: &CssLocalName, case_sensitivity: CaseSensitivity) -> bool {
        self.element()
            .and_then(|el| self.tree.attr_named(el, &local_name!("class")))
            .is_some_and(|classes| {
                classes
                    .split_ascii_whitespace()
                    .any(|c| case_sensitivity.eq(name.0.as_bytes(), c.as_bytes()))
            })
    }

    fn has_custom_state(&self, _name: &CssLocalName) -> bool {
        false
    }

    fn is_empty(&self) -> bool {
        !self
            .tree
            .children(self.id)
            .any(|c| matches!(self.tree.data(c), Some(Data::Element(_) | Data::Text(_))))
    }

    fn is_root(&self) -> bool {
        self.tree
            .parent(self.id)
            .is_some_and(|p| matches!(self.tree.data(p), Some(Data::Document)))
    }

    fn apply_selector_flags(&self, _flags: ElementSelectorFlags) {}

    fn add_element_unique_hashes(&self, _filter: &mut BloomFilter) -> bool {
        false
    }
}
