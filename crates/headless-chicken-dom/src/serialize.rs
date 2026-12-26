//! HTML serialization (the HTML fragment serialization algorithm), iterative.

use std::collections::HashMap;
use std::sync::Arc;

use html5ever::ns;

use crate::tree::{Data, Edge, Element, NodeId, Tree};

/// Elements that never have an end tag.
fn is_void(local: &str) -> bool {
    matches!(
        local,
        "area"
            | "base"
            | "basefont"
            | "bgsound"
            | "br"
            | "col"
            | "embed"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "keygen"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn escape(out: &mut String, text: &str, attribute: bool) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '"' if attribute => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

/// How much of a document to serialize for something that, unlike this
/// crate, works recursively and spends a lot of memory on every node.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Deepest element kept. The text of deeper ones moves up to it.
    pub depth: usize,
    /// Most nodes kept, in document order. Elements inside formatting
    /// elements (`<b>`, `<a>`, …) count once more for each of those, since
    /// parsing the result may have to repeat them.
    pub nodes: usize,
    /// Most text kept, in bytes.
    pub text: usize,
}

/// Elements the HTML parser reopens after they were closed out of order.
fn is_formatting(local: &str) -> bool {
    matches!(
        local,
        "a" | "b"
            | "big"
            | "code"
            | "em"
            | "font"
            | "i"
            | "nobr"
            | "s"
            | "small"
            | "strike"
            | "strong"
            | "tt"
            | "u"
    )
}

/// The document as HTML, cut to `limits` and without scripts and comments,
/// which are never drawn.
pub(crate) fn serialize_for_drawing(
    tree: &Tree,
    pictures: &HashMap<NodeId, Arc<str>>,
    limits: Limits,
) -> String {
    let mut out = String::with_capacity(4096);
    let (mut depth, mut formatting) = (0usize, 0usize);
    let (mut nodes, mut text) = (0usize, 0usize);
    // Elements whose start tag was written and that are still open.
    let mut open: Vec<NodeId> = Vec::new();
    for edge in tree.traverse(NodeId::ROOT) {
        match edge {
            Edge::Open(id) => match tree.data(id) {
                Some(Data::Element(el)) => {
                    depth += 1;
                    nodes += 1 + formatting;
                    if depth <= limits.depth && nodes <= limits.nodes {
                        open_tag(&mut out, tree, el, pictures.get(&id).map(|css| &**css));
                        open.push(id);
                        formatting += usize::from(is_formatting(el.local()));
                    }
                }
                Some(Data::Text(s)) => {
                    let parent = tree.parent(id);
                    let raw = parent.is_some_and(|p| tree.is_raw_text_parent(p));
                    if raw {
                        // Style sheets matter; scripts don't, and neither
                        // does raw text whose element was left out.
                        let kept = parent == open.last().copied();
                        let script = parent
                            .and_then(|p| tree.element(p))
                            .is_some_and(|el| el.local() == "script");
                        if kept && !script {
                            out.push_str(tree.str(s));
                        }
                        continue;
                    }
                    let s = tree.str(s);
                    nodes += 1;
                    if nodes <= limits.nodes && text < limits.text {
                        let mut end = s.len().min(limits.text - text);
                        while !s.is_char_boundary(end) {
                            end -= 1;
                        }
                        text += s.len();
                        escape(&mut out, &s[..end], false);
                    }
                }
                Some(Data::Doctype(s)) => {
                    out.push_str("<!DOCTYPE ");
                    out.push_str(tree.str(s));
                    out.push('>');
                }
                Some(Data::Comment(_) | Data::Document | Data::Fragment) | None => {}
            },
            Edge::Close(id) => {
                if let Some(el) = tree.element(id) {
                    depth -= 1;
                    if open.last() == Some(&id) {
                        open.pop();
                        formatting -= usize::from(is_formatting(el.local()));
                        close_tag(&mut out, el);
                    }
                }
            }
        }
    }
    out
}

/// Writes a start tag, with `css` added to its style.
fn open_tag(out: &mut String, tree: &Tree, el: &Element, css: Option<&str>) {
    out.push('<');
    out.push_str(el.local());
    if let Some(css) = css {
        // Only the first of two attributes with a name counts.
        out.push_str(" style=\"");
        escape(out, tree.attr(el, "style").unwrap_or(""), true);
        out.push(';');
        escape(out, css, true);
        out.push('"');
    }
    for attr in &el.attrs {
        out.push(' ');
        // The parser gives `xmlns` an empty prefix.
        if let Some(prefix) = attr.name.prefix.as_ref().filter(|p| !p.is_empty()) {
            out.push_str(prefix);
            out.push(':');
        }
        out.push_str(&attr.name.local);
        out.push_str("=\"");
        escape(out, tree.str(&attr.value), true);
        out.push('"');
    }
    out.push('>');
}

fn close_tag(out: &mut String, el: &Element) {
    let void = el.name.ns == ns!(html) && is_void(el.local());
    if !void {
        out.push_str("</");
        out.push_str(el.local());
        out.push('>');
    }
}

/// Serializes `root` itself (when `include_root`) and its subtree.
pub(crate) fn serialize(tree: &Tree, root: NodeId, include_root: bool) -> String {
    let mut out = String::with_capacity(4096);
    for edge in tree.traverse(root) {
        match edge {
            Edge::Open(id) if id == root && !include_root => {}
            Edge::Close(id) if id == root && !include_root => {}
            Edge::Open(id) => match tree.data(id) {
                Some(Data::Element(el)) => open_tag(&mut out, tree, el, None),
                Some(Data::Text(s)) => {
                    let raw = tree.parent(id).is_some_and(|p| tree.is_raw_text_parent(p));
                    if raw {
                        out.push_str(tree.str(s));
                    } else {
                        escape(&mut out, tree.str(s), false);
                    }
                }
                Some(Data::Comment(s)) => {
                    out.push_str("<!--");
                    out.push_str(tree.str(s));
                    out.push_str("-->");
                }
                Some(Data::Doctype(s)) => {
                    out.push_str("<!DOCTYPE ");
                    out.push_str(tree.str(s));
                    out.push('>');
                }
                Some(Data::Document | Data::Fragment) | None => {}
            },
            Edge::Close(id) => {
                if let Some(el) = tree.element(id) {
                    close_tag(&mut out, el);
                }
            }
        }
    }
    out
}
