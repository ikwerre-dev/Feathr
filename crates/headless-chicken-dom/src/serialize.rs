//! HTML serialization (the HTML fragment serialization algorithm), iterative.

use html5ever::ns;

use crate::tree::{Data, Edge, NodeId, Tree};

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

/// Serializes `root` itself (when `include_root`) and its subtree.
pub(crate) fn serialize(tree: &Tree, root: NodeId, include_root: bool) -> String {
    let mut out = String::with_capacity(4096);
    for edge in tree.traverse(root) {
        match edge {
            Edge::Open(id) if id == root && !include_root => {}
            Edge::Close(id) if id == root && !include_root => {}
            Edge::Open(id) => match tree.data(id) {
                Some(Data::Element(el)) => {
                    out.push('<');
                    out.push_str(el.local());
                    for attr in &el.attrs {
                        out.push(' ');
                        // The parser gives `xmlns` an empty prefix.
                        if let Some(prefix) = attr.name.prefix.as_ref().filter(|p| !p.is_empty()) {
                            out.push_str(prefix);
                            out.push(':');
                        }
                        out.push_str(&attr.name.local);
                        out.push_str("=\"");
                        escape(&mut out, tree.str(&attr.value), true);
                        out.push('"');
                    }
                    out.push('>');
                }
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
                    let void = el.name.ns == ns!(html) && is_void(el.local());
                    if !void {
                        out.push_str("</");
                        out.push_str(el.local());
                        out.push('>');
                    }
                }
            }
        }
    }
    out
}
