//! HTML parsing, CSS-selector queries and tree walking for Feathr.
//!
//! The DOM is parsed once with a spec-compliant HTML5 parser and kept in an
//! arena-backed tree. Every query returns plain owned data ([`ElementData`],
//! [`Link`]) so results can be sent across threads and serialized directly.
//!
//! ```
//! use feathr_dom::Document;
//!
//! let doc = Document::parse("<title>Hi</title><p class=a>one</p><p>two</p>", None);
//! assert_eq!(doc.title().as_deref(), Some("Hi"));
//! assert_eq!(doc.select("p.a").unwrap()[0].text, "one");
//! ```

mod mutate;
mod select;
mod serialize;
mod sink;
mod tokenizer;
mod tree;

use std::collections::BTreeMap;

use html5ever::local_name;
use selectors::matching::SelectorCaches;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::select::Selector;
use crate::tree::{Data, Edge, Tree};

pub use mutate::NodeKind;
pub use tree::NodeId;

/// Elements whose text content is never visible to a user.
const INVISIBLE_TAGS: &[&str] = &["script", "style", "noscript", "template", "head"];

/// Errors produced by DOM queries.
#[derive(Debug, thiserror::Error)]
pub enum DomError {
    /// The CSS selector could not be parsed.
    #[error("invalid CSS selector `{selector}`: {reason}")]
    InvalidSelector {
        /// The selector as given by the caller.
        selector: String,
        /// Human-readable parser message.
        reason: String,
    },
}

/// An element matched by a query, detached from the tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementData {
    /// Lower-case tag name, e.g. `a` or `div`.
    pub tag: String,
    /// Text content with whitespace collapsed to single spaces.
    pub text: String,
    /// All attributes, sorted by name for stable output.
    pub attrs: BTreeMap<String, String>,
}

/// A hyperlink found in the document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// Link text with whitespace collapsed.
    pub text: String,
    /// Absolute URL when a base URL is known, otherwise the raw `href`.
    pub href: String,
}

/// A single step of a depth-first walk over the document, see [`Document::walk`].
#[derive(Debug, Clone, Copy)]
pub enum Visit<'a> {
    /// Entering an element.
    Element {
        /// Lower-case tag name.
        tag: &'a str,
        /// Depth from the root (the `<html>` element is depth 1).
        depth: usize,
        /// Value of the `id` attribute, if any.
        id: Option<&'a str>,
        /// Value of the `role` attribute, if any.
        role: Option<&'a str>,
    },
    /// A visible, non-empty text node.
    Text {
        /// Raw text (not trimmed).
        text: &'a str,
        /// Depth of the text node.
        depth: usize,
    },
}

/// A parsed HTML document.
///
/// Backed by Feathr's own arena DOM: html5ever builds the tree (so parsing
/// follows the HTML5 specification), and nodes, text and attributes are
/// stored in flat buffers without per-node allocation or reference counting.
#[derive(Debug, Clone)]
pub struct Document {
    tree: Tree,
    base_url: Option<Url>,
}

impl Document {
    /// Parses an HTML document. `base_url` is used to resolve relative links.
    ///
    /// Parsing never fails: like every browser, malformed markup is repaired
    /// according to the HTML5 specification.
    pub fn parse(html: &str, base_url: Option<&Url>) -> Self {
        Self {
            tree: sink::parse_document(html),
            base_url: base_url.cloned(),
        }
    }

    /// Serializes the whole document (including changes made by scripts).
    pub fn to_html(&self) -> String {
        serialize::serialize(&self.tree, NodeId::ROOT, false)
    }

    /// The base URL links are resolved against, if any.
    pub fn base_url(&self) -> Option<&Url> {
        self.base_url.as_ref()
    }

    /// The trimmed contents of the first `<title>` element.
    pub fn title(&self) -> Option<String> {
        let title = self.tree.first_element_named(&local_name!("title"))?;
        let text = collapse_whitespace(self.tree.subtree_text(title));
        (!text.is_empty()).then_some(text)
    }

    /// Returns every element matching a CSS selector, in document order.
    pub fn select(&self, css: &str) -> Result<Vec<ElementData>, DomError> {
        let selector = parse_selector(css)?;
        Ok(self
            .matching(&selector, NodeId::ROOT, None, false)
            .into_iter()
            .map(|id| self.element_data(id))
            .collect())
    }

    /// Returns the first element matching a CSS selector.
    pub fn select_first(&self, css: &str) -> Result<Option<ElementData>, DomError> {
        let selector = parse_selector(css)?;
        Ok(self
            .matching(&selector, NodeId::ROOT, None, true)
            .first()
            .map(|id| self.element_data(*id)))
    }

    /// Counts the elements matching a CSS selector without materializing them.
    pub fn count(&self, css: &str) -> Result<usize, DomError> {
        let selector = parse_selector(css)?;
        let mut caches = SelectorCaches::default();
        Ok(self
            .tree
            .descendant_elements(NodeId::ROOT)
            .filter(|(id, _)| selector.matches(&self.tree, *id, None, &mut caches))
            .count())
    }

    /// Every `<a href>` in the document, resolved against the base URL.
    pub fn links(&self) -> Vec<Link> {
        self.tree
            .descendant_elements(NodeId::ROOT)
            .filter(|(_, el)| el.is(&local_name!("a")))
            .filter_map(|(id, el)| {
                let raw = self.tree.attr(el, "href")?.trim();
                if raw.is_empty() || raw.starts_with("javascript:") {
                    return None;
                }
                let href = match &self.base_url {
                    Some(base) => base
                        .join(raw)
                        .map(String::from)
                        .unwrap_or_else(|_| raw.into()),
                    None => raw.to_owned(),
                };
                Some(Link {
                    text: collapse_whitespace(self.tree.subtree_text(id)),
                    href,
                })
            })
            .collect()
    }

    /// The visible text of the document with whitespace collapsed.
    ///
    /// Text inside `<script>`, `<style>`, `<noscript>`, `<template>` and
    /// `<head>` is skipped.
    pub fn text(&self) -> String {
        let mut parts = Vec::new();
        self.walk(|visit| {
            if let Visit::Text { text, .. } = visit {
                parts.push(text);
            }
        });
        collapse_whitespace(parts.into_iter())
    }

    /// Number of element nodes attached to the document.
    pub fn element_count(&self) -> usize {
        self.tree.descendant_elements(NodeId::ROOT).count()
    }

    /// Walks the tree depth-first in document order.
    ///
    /// Invisible subtrees (see [`Document::text`]) still report their elements
    /// but never their text. The walk is iterative, so arbitrarily deep
    /// documents cannot overflow the stack.
    pub fn walk<'a>(&'a self, mut visit: impl FnMut(Visit<'a>)) {
        let tree = &self.tree;
        let mut depth = 0usize;
        // Depth at which we entered an invisible subtree, if inside one.
        let mut hidden_from: Option<usize> = None;

        for edge in tree.traverse(NodeId::ROOT) {
            match edge {
                Edge::Open(id) => match tree.data(id) {
                    Some(Data::Element(el)) => {
                        depth += 1;
                        let tag = el.local();
                        if hidden_from.is_none() && INVISIBLE_TAGS.contains(&tag) {
                            hidden_from = Some(depth);
                        }
                        visit(Visit::Element {
                            tag,
                            depth,
                            id: tree.attr(el, "id"),
                            role: tree.attr(el, "role"),
                        });
                    }
                    Some(Data::Text(s)) if hidden_from.is_none() => {
                        let text = tree.str(s);
                        if !text.trim().is_empty() {
                            visit(Visit::Text {
                                text,
                                depth: depth + 1,
                            });
                        }
                    }
                    _ => {}
                },
                Edge::Close(id) => {
                    if tree.element(id).is_some() {
                        if hidden_from == Some(depth) {
                            hidden_from = None;
                        }
                        depth -= 1;
                    }
                }
            }
        }
    }

    fn element_data(&self, id: NodeId) -> ElementData {
        let Some(el) = self.tree.element(id) else {
            return ElementData {
                tag: String::new(),
                text: String::new(),
                attrs: BTreeMap::new(),
            };
        };
        ElementData {
            tag: el.local().to_owned(),
            text: collapse_whitespace(self.tree.subtree_text(id)),
            attrs: el
                .attrs
                .iter()
                .map(|a| (a.name.local.to_string(), self.tree.str(&a.value).to_owned()))
                .collect(),
        }
    }
}

fn parse_selector(css: &str) -> Result<Selector, DomError> {
    Selector::parse(css).map_err(|reason| DomError::InvalidSelector {
        selector: css.to_owned(),
        reason,
    })
}

/// Joins text fragments, collapsing every run of whitespace into one space.
fn collapse_whitespace<'a>(parts: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for word in parts.flat_map(str::split_whitespace) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const PAGE: &str = r#"<!doctype html>
        <html><head><title>  Feathr
        test </title><style>.x{}</style></head>
        <body>
          <nav role="navigation"><a href="/docs">Docs</a> <a href="https://ex.org/x">Ext</a>
               <a href="javascript:void(0)">Nope</a></nav>
          <main id="content">
            <h1 class="hero">Hello,   world</h1>
            <p data-k="v">First <b>bold</b> para.</p>
            <script>var hidden = "do not show";</script>
          </main>
        </body></html>"#;

    fn doc() -> Document {
        Document::parse(
            PAGE,
            Some(&Url::parse("https://feathr.dev/start/").unwrap()),
        )
    }

    #[test]
    fn title_is_trimmed_and_collapsed() {
        assert_eq!(doc().title().as_deref(), Some("Feathr test"));
    }

    #[test]
    fn missing_title_is_none() {
        assert_eq!(Document::parse("<p>x</p>", None).title(), None);
    }

    #[test]
    fn select_returns_text_and_attrs() {
        let found = doc().select("p[data-k]").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].tag, "p");
        assert_eq!(found[0].text, "First bold para.");
        assert_eq!(found[0].attrs.get("data-k").map(String::as_str), Some("v"));
    }

    #[test]
    fn select_first_and_count() {
        let d = doc();
        assert_eq!(
            d.select_first("h1.hero").unwrap().unwrap().text,
            "Hello, world"
        );
        assert_eq!(d.select_first("table").unwrap(), None);
        assert_eq!(d.count("a").unwrap(), 3);
    }

    #[test]
    fn invalid_selector_is_an_error() {
        let err = doc().select("p[[").unwrap_err();
        assert!(matches!(err, DomError::InvalidSelector { .. }));
        assert!(err.to_string().contains("p[["));
    }

    #[test]
    fn links_are_absolute_and_skip_javascript() {
        let links = doc().links();
        let hrefs: Vec<_> = links.iter().map(|l| l.href.as_str()).collect();
        assert_eq!(hrefs, ["https://feathr.dev/docs", "https://ex.org/x"]);
        assert_eq!(links[0].text, "Docs");
    }

    #[test]
    fn text_skips_invisible_content() {
        let text = doc().text();
        assert!(text.contains("Hello, world"));
        assert!(text.contains("First bold para."));
        assert!(!text.contains("do not show"));
        assert!(!text.contains(".x{}"));
        assert!(!text.contains("Feathr test"), "head text is invisible");
    }

    #[test]
    fn walk_reports_depth_ids_and_roles() {
        let mut seen = Vec::new();
        doc().walk(|v| {
            if let Visit::Element {
                tag,
                depth,
                id,
                role,
            } = v
            {
                seen.push((
                    tag.to_owned(),
                    depth,
                    id.map(str::to_owned),
                    role.map(str::to_owned),
                ));
            }
        });
        assert_eq!(seen[0], ("html".into(), 1, None, None));
        assert!(seen.contains(&("main".into(), 3, Some("content".into()), None)));
        assert!(seen.contains(&("nav".into(), 3, None, Some("navigation".into()))));
    }

    #[test]
    fn deep_documents_do_not_overflow() {
        let html = "<div>".repeat(5_000) + "deep" + &"</div>".repeat(5_000);
        let d = Document::parse(&html, None);
        assert!(d.text().contains("deep"));
    }

    #[test]
    fn element_count_counts_elements_only() {
        let d = Document::parse("<p>a</p><p>b</p>", None);
        // html, head, body, p, p
        assert_eq!(d.element_count(), 5);
    }
}
