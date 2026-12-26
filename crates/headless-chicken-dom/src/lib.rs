//! HTML parsing, CSS-selector queries and tree walking for Headless Chicken.
//!
//! The DOM is parsed once with a spec-compliant HTML5 parser and kept in an
//! arena-backed tree. Every query returns plain owned data ([`ElementData`],
//! [`Link`]) so results can be sent across threads and serialized directly.
//!
//! ```
//! use headless_chicken_dom::Document;
//!
//! let doc = Document::parse("<title>Hi</title><p class=a>one</p><p>two</p>", None);
//! assert_eq!(doc.title().as_deref(), Some("Hi"));
//! assert_eq!(doc.select("p.a").unwrap()[0].text, "one");
//! ```

mod changes;
mod extract;
mod markdown;
mod mutate;
mod select;
mod serialize;
mod shadow;
mod sink;
mod tokenizer;
mod tree;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use html5ever::local_name;
use selectors::matching::SelectorCaches;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::select::Selector;
use crate::tree::{Data, Edge, Element, Tree};

pub use changes::{Change, Geometry};
pub use extract::{Metadata, Table};
pub use mutate::NodeKind;
pub use serialize::Limits;
pub use tree::NodeId;

/// Most memory one document may use, in bytes. The rest of a page that
/// parses to more is ignored, and scripts that build more are stopped.
pub const MAX_DOM_BYTES: usize = 128 * 1024 * 1024;

/// Most text [`Document::select`] goes through, in bytes. Elements inside each
/// other repeat their text, so a match can be far larger than the page.
pub const MAX_SELECTED_BYTES: usize = 32 * 1024 * 1024;

/// Elements whose text is never visible.
fn is_invisible(el: &Element) -> bool {
    matches!(
        el.name.local,
        local_name!("script")
            | local_name!("style")
            | local_name!("noscript")
            | local_name!("template")
            | local_name!("head")
    )
}

/// `text.trim().is_empty()`, with a fast path for ASCII.
fn is_blank(text: &str) -> bool {
    for (i, b) in text.bytes().enumerate() {
        match b {
            b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ' => {}
            0..=0x7f => return false,
            // `i` is the first non-ASCII byte, so a character boundary.
            _ => return text[i..].trim_start().is_empty(),
        }
    }
    true
}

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
    /// The matching elements have more text together than
    /// [`MAX_SELECTED_BYTES`].
    #[error("the elements matching `{0}` are too large together; use a narrower selector")]
    TooLarge(String),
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

/// Tag name of elements that stand for a document fragment made by a script.
pub const FRAGMENT: &str = "headless-chicken-fragment";

/// A parsed HTML document.
///
/// Backed by Headless Chicken's own arena DOM: html5ever builds the tree (so parsing
/// follows the HTML5 specification), and nodes, text and attributes are
/// stored in flat buffers without per-node allocation or reference counting.
#[derive(Debug, Clone)]
pub struct Document {
    tree: Tree,
    base_url: Option<Url>,
    /// What canvases show, as a CSS declaration.
    pictures: HashMap<NodeId, Arc<str>>,
}

impl Document {
    /// Parses an HTML document. `base_url` is used to resolve relative links.
    ///
    /// Parsing never fails: like every browser, malformed markup is repaired
    /// according to the HTML5 specification.
    pub fn parse(html: &str, base_url: Option<&Url>) -> Self {
        let mut doc = Self {
            tree: sink::parse_document(html),
            base_url: base_url.cloned(),
            pictures: HashMap::new(),
        };
        if html.contains("shadowrootmode") {
            doc.attach_declared_shadows();
        }
        doc
    }

    /// Serializes the whole document (including changes made by scripts).
    pub fn to_html(&self) -> String {
        serialize::serialize(&self.tree, NodeId::ROOT, false)
    }

    /// The document as HTML to draw: cut to `limits`, without scripts and
    /// comments.
    pub fn to_drawable_html(&self, limits: Limits) -> String {
        serialize::serialize_for_drawing(&self.tree, &self.pictures, limits)
    }

    /// Shows a PNG file on an element, such as a canvas, when it is drawn.
    /// The document itself stays as it is.
    pub fn draw_as(&mut self, id: NodeId, png: &[u8]) {
        let data = BASE64.encode(png);
        let css = format!(
            "background:url(data:image/png;base64,{data}) 0 0/100% 100% no-repeat content-box"
        );
        self.pictures.insert(id, css.into());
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
        let mut size = 0;
        self.matching(&selector, NodeId::ROOT, None, false)
            .into_iter()
            .map(|id| {
                let element = self.element_data(id, &mut size);
                if size > MAX_SELECTED_BYTES {
                    return Err(DomError::TooLarge(css.to_owned()));
                }
                Ok(element)
            })
            .collect()
    }

    /// Returns the first element matching a CSS selector.
    pub fn select_first(&self, css: &str) -> Result<Option<ElementData>, DomError> {
        let selector = parse_selector(css)?;
        Ok(self
            .matching(&selector, NodeId::ROOT, None, true)
            .first()
            .map(|id| self.element_data(*id, &mut 0)))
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
                let raw = self.tree.attr_named(el, &local_name!("href"))?.trim();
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
                        if hidden_from.is_none() && is_invisible(el) {
                            hidden_from = Some(depth);
                        }
                        visit(Visit::Element {
                            tag: el.local(),
                            depth,
                            id: tree.attr_named(el, &local_name!("id")),
                            role: tree.attr_named(el, &local_name!("role")),
                        });
                    }
                    Some(Data::Text(s)) if hidden_from.is_none() => {
                        let text = tree.str(s);
                        if !is_blank(text) {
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

    /// Adds the bytes it went through to `size`.
    fn element_data(&self, id: NodeId, size: &mut usize) -> ElementData {
        let Some(el) = self.tree.element(id) else {
            return ElementData {
                tag: String::new(),
                text: String::new(),
                attrs: BTreeMap::new(),
            };
        };
        *size += el
            .attrs
            .iter()
            .map(|a| self.tree.str(&a.value).len())
            .sum::<usize>();
        let text = self
            .tree
            .subtree_text(id)
            .inspect(|text| *size += text.len());
        ElementData {
            tag: el.local().to_owned(),
            text: collapse_whitespace(text),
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
    for part in parts {
        push_words(&mut out, part);
    }
    out
}

/// Appends the whitespace-separated words of `text` to `out`, each preceded
/// by a space unless `out` is empty: the same result as joining
/// `str::split_whitespace` with spaces, but ASCII text is copied in whole
/// stretches of single-spaced words (usually one copy per text node).
pub fn push_words(out: &mut String, text: &str) {
    if !text.is_ascii() {
        for word in text.split_whitespace() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
        return;
    }
    // The ASCII characters with Unicode's White_Space property.
    let is_space = |b: u8| matches!(b, b'\t'..=b'\r' | b' ');
    let bytes = text.as_bytes();
    let mut i = 0;
    loop {
        while i < bytes.len() && is_space(bytes[i]) {
            i += 1;
        }
        if i == bytes.len() {
            return;
        }
        let start = i;
        loop {
            while i < bytes.len() && !is_space(bytes[i]) {
                i += 1;
            }
            // A single space followed by a word stays inside the stretch.
            if bytes.get(i) == Some(&b' ') && bytes.get(i + 1).is_some_and(|&b| !is_space(b)) {
                i += 1;
            } else {
                break;
            }
        }
        if !out.is_empty() {
            out.push(' ');
        }
        // `text` is ASCII, so every index is a character boundary.
        out.push_str(&text[start..i]);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const PAGE: &str = r#"<!doctype html>
        <html><head><title>  Headless Chicken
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
            Some(&Url::parse("https://headless-chicken.dev/start/").unwrap()),
        )
    }

    #[test]
    fn title_is_trimmed_and_collapsed() {
        assert_eq!(doc().title().as_deref(), Some("Headless Chicken test"));
    }

    #[test]
    fn push_words_matches_split_whitespace() {
        let texts = [
            "",
            " ",
            "a",
            " a ",
            "one two  three\tfour\n\nfive\u{b}six\x0csev\ren ",
            "  lead and trail  ",
            "x \u{a0}y\u{2003}z é",
            "\u{1c}not\u{1f}space",
        ];
        for prefix in ["", "existing"] {
            for text in texts {
                let mut fast = prefix.to_owned();
                push_words(&mut fast, text);
                let mut slow = prefix.to_owned();
                for word in text.split_whitespace() {
                    if !slow.is_empty() {
                        slow.push(' ');
                    }
                    slow.push_str(word);
                }
                assert_eq!(fast, slow, "{text:?} after {prefix:?}");
            }
        }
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
    fn select_by_state() {
        let d = Document::parse(
            "<a href=/>l</a><a>n</a><input checked><input disabled>\
             <fieldset disabled><select><option selected>o</option></select></fieldset>",
            None,
        );
        for (css, count) in [
            (":checked", 2),
            ("input:disabled", 1),
            ("select:DISABLED", 1),
            ("input:enabled", 1),
            ("a:link", 1),
            ("a:hover, :target, :focus-visible", 0),
            ("a:not(:hover)", 2),
        ] {
            assert_eq!(d.count(css).unwrap(), count, "{css}");
        }
        assert!(d.count(":nonsense").is_err());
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
        assert_eq!(
            hrefs,
            ["https://headless-chicken.dev/docs", "https://ex.org/x"]
        );
        assert_eq!(links[0].text, "Docs");
    }

    #[test]
    fn text_skips_invisible_content() {
        let text = doc().text();
        assert!(text.contains("Hello, world"));
        assert!(text.contains("First bold para."));
        assert!(!text.contains("do not show"));
        assert!(!text.contains(".x{}"));
        assert!(
            !text.contains("Headless Chicken test"),
            "head text is invisible"
        );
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

    #[test]
    fn hostile_documents_are_cut_instead_of_taking_forever() {
        // Never closed: without a budget this takes time quadratic in depth.
        let deep = Document::parse(&"<div>".repeat(300_000), None);
        assert!(deep.element_count() > 1_000);
        let wide = Document::parse(&"<p>".repeat(3_000_000), None);
        assert!(wide.memory_used() < MAX_DOM_BYTES + 1024 * 1024);
        assert!(wide.element_count() > 100_000);
        let attrs: String = (0..50_000).map(|i| format!(" a{i}=1")).collect();
        let doc = Document::parse(&format!("<p{attrs}>text</p><i>after</i>"), None);
        assert_eq!(doc.select("p").unwrap()[0].attrs.len(), 4096);
        assert_eq!(doc.count("i").unwrap(), 1);
    }

    #[test]
    fn nested_matches_cannot_multiply_a_page_without_limit() {
        let html = "<div>".repeat(2_000) + &"x".repeat(100_000);
        let doc = Document::parse(&html, None);
        assert!(matches!(doc.select("div"), Err(DomError::TooLarge(_))));
        assert_eq!(
            doc.select_first("div").unwrap().unwrap().text.len(),
            100_000
        );
    }

    #[test]
    fn drawable_html_is_bounded_and_keeps_what_shows() {
        let limits = Limits {
            depth: 5,
            nodes: 12,
            text: 20,
        };
        let page = Document::parse(
            "<style>p{color:red}</style><script>secret()</script><!--note-->\
             <div><div><div><div>deep</div></div></div></div><p>last é</p>",
            None,
        );
        let html = page.to_drawable_html(limits);
        assert!(html.contains("p{color:red}") && html.contains("<script></script>"));
        assert!(!html.contains("secret") && !html.contains("note"));
        assert!(html.contains("<div><div><div>deep</div></div></div>"));
        let long = Document::parse(&format!("<p>{}</p>", "é".repeat(50)), None);
        assert!(long.to_drawable_html(limits).contains("<p>éééééééééé</p>"));
        let many = Document::parse(&"<b><i>x</i></b>".repeat(9), None);
        // Elements inside formatting elements count more than once.
        assert_eq!(many.to_drawable_html(limits).matches("<b>").count(), 3);
    }
}
