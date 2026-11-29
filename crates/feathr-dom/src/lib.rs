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

use std::collections::BTreeMap;

use ego_tree::iter::Edge;
use scraper::{ElementRef, Html, Node, Selector};
use serde::{Deserialize, Serialize};
use url::Url;

pub use ego_tree::NodeId;
pub use mutate::NodeKind;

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
#[derive(Debug, Clone)]
pub struct Document {
    html: Html,
    base_url: Option<Url>,
}

impl Document {
    /// Parses an HTML document. `base_url` is used to resolve relative links.
    ///
    /// Parsing never fails: like every browser, malformed markup is repaired
    /// according to the HTML5 specification.
    pub fn parse(html: &str, base_url: Option<&Url>) -> Self {
        Self {
            html: Html::parse_document(html),
            base_url: base_url.cloned(),
        }
    }

    /// Serializes the whole document (including changes made by scripts).
    pub fn to_html(&self) -> String {
        self.html.html()
    }

    /// The base URL links are resolved against, if any.
    pub fn base_url(&self) -> Option<&Url> {
        self.base_url.as_ref()
    }

    /// The trimmed contents of the first `<title>` element.
    pub fn title(&self) -> Option<String> {
        let selector = Selector::parse("title").ok()?;
        let title = self.html.select(&selector).next()?;
        let text = collapse_whitespace(title.text());
        (!text.is_empty()).then_some(text)
    }

    /// Returns every element matching a CSS selector, in document order.
    pub fn select(&self, css: &str) -> Result<Vec<ElementData>, DomError> {
        let selector = parse_selector(css)?;
        Ok(self.html.select(&selector).map(element_data).collect())
    }

    /// Returns the first element matching a CSS selector.
    pub fn select_first(&self, css: &str) -> Result<Option<ElementData>, DomError> {
        let selector = parse_selector(css)?;
        Ok(self.html.select(&selector).next().map(element_data))
    }

    /// Counts the elements matching a CSS selector without materializing them.
    pub fn count(&self, css: &str) -> Result<usize, DomError> {
        let selector = parse_selector(css)?;
        Ok(self.html.select(&selector).count())
    }

    /// Every `<a href>` in the document, resolved against the base URL.
    pub fn links(&self) -> Vec<Link> {
        let Ok(selector) = Selector::parse("a[href]") else {
            return Vec::new();
        };
        self.html
            .select(&selector)
            .filter_map(|a| {
                let raw = a.value().attr("href")?.trim();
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
                    text: collapse_whitespace(a.text()),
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
        self.html
            .tree
            .root()
            .descendants()
            .filter(|n| n.value().is_element())
            .count()
    }

    /// Walks the tree depth-first in document order.
    ///
    /// Invisible subtrees (see [`Document::text`]) still report their elements
    /// but never their text. The walk is iterative, so arbitrarily deep
    /// documents cannot overflow the stack.
    pub fn walk<'a>(&'a self, mut visit: impl FnMut(Visit<'a>)) {
        let mut depth = 0usize;
        // Depth at which we entered an invisible subtree, if inside one.
        let mut hidden_from: Option<usize> = None;

        for edge in self.html.tree.root().traverse() {
            match edge {
                Edge::Open(node) => match node.value() {
                    Node::Element(el) => {
                        depth += 1;
                        let tag = el.name();
                        if hidden_from.is_none() && INVISIBLE_TAGS.contains(&tag) {
                            hidden_from = Some(depth);
                        }
                        visit(Visit::Element {
                            tag,
                            depth,
                            id: el.id(),
                            role: el.attr("role"),
                        });
                    }
                    Node::Text(text) if hidden_from.is_none() && !text.trim().is_empty() => {
                        visit(Visit::Text {
                            text,
                            depth: depth + 1,
                        });
                    }
                    _ => {}
                },
                Edge::Close(node) => {
                    if node.value().is_element() {
                        if hidden_from == Some(depth) {
                            hidden_from = None;
                        }
                        depth -= 1;
                    }
                }
            }
        }
    }
}

fn parse_selector(css: &str) -> Result<Selector, DomError> {
    Selector::parse(css).map_err(|err| DomError::InvalidSelector {
        selector: css.to_owned(),
        reason: err.to_string(),
    })
}

fn element_data(el: ElementRef<'_>) -> ElementData {
    ElementData {
        tag: el.value().name().to_owned(),
        text: collapse_whitespace(el.text()),
        attrs: el
            .value()
            .attrs()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
    }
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
