//! Shadow roots: trees attached to an element and shown instead of its
//! children, which appear where the shadow tree has a `<slot>` for them.
//!
//! Scripts see both trees apart. Whatever shows or reads the page wants them
//! combined, as [`Document::flattened`] does.

use std::borrow::Cow;
use std::collections::HashMap;

use html5ever::local_name;

use crate::Document;
use crate::tree::{Data, Element, NodeId, Tree};

/// The attribute that marks the host of a shadow root in a combined tree, so
/// that the styles of the shadow root apply there only.
const HOST: &str = "data-shadow-host";

/// The shadow roots of a document.
#[derive(Debug, Clone, Default)]
pub(crate) struct Shadows {
    /// Shadow root by host.
    roots: HashMap<NodeId, NodeId>,
    /// Host by shadow root.
    hosts: HashMap<NodeId, NodeId>,
    /// `<style>` elements for style sheets made by scripts, by shadow root
    /// (or the document).
    adopted: HashMap<NodeId, NodeId>,
}

impl Tree {
    fn top(&self, id: NodeId) -> NodeId {
        std::iter::successors(Some(id), |&id| self.parent(id))
            .last()
            .unwrap_or(id)
    }

    /// Whether `id` is `outer` or somewhere in it, or in a shadow tree of
    /// something in it.
    pub(crate) fn is_within(&self, id: NodeId, outer: NodeId) -> bool {
        self.ancestry(id).any(|id| id == outer)
    }

    /// `id` and everything around it, from the inside out. The host comes
    /// after its shadow root.
    pub(crate) fn ancestry(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let shadows = self.shadows.as_ref();
        std::iter::successors(Some(id), move |&id| {
            self.parent(id)
                .or_else(|| shadows.and_then(|s| s.hosts.get(&id).copied()))
        })
    }

    /// The host of the shadow tree `id` is in.
    pub(crate) fn host_of(&self, id: NodeId) -> Option<NodeId> {
        let shadows = self.shadows.as_ref()?;
        shadows.hosts.get(&self.top(id)).copied()
    }

    pub(crate) fn shadow_root(&self, host: NodeId) -> Option<NodeId> {
        self.shadows.as_ref()?.roots.get(&host).copied()
    }

    pub(crate) fn is_slot(&self, id: NodeId) -> bool {
        self.element(id)
            .is_some_and(|el| el.is(&local_name!("slot")))
    }

    fn slot_name(&self, id: NodeId, attribute: &str) -> &str {
        let element = self.element(id);
        element
            .and_then(|el| self.attr(el, attribute))
            .unwrap_or("")
    }

    /// The children of its host that a slot shows.
    pub(crate) fn assigned(&self, slot: NodeId) -> Vec<NodeId> {
        let Some(host) = self.host_of(slot) else {
            return Vec::new();
        };
        let name = self.slot_name(slot, "name");
        self.children(host)
            .filter(|&child| match self.data(child) {
                Some(Data::Element(_)) => self.slot_name(child, "slot") == name,
                Some(Data::Text(_)) => name.is_empty(),
                _ => false,
            })
            .collect()
    }

    /// The children of a node in the combined tree.
    pub(crate) fn shown_children(&self, id: NodeId) -> Vec<NodeId> {
        let Some(shadows) = &self.shadows else {
            return self.children(id).collect();
        };
        let adopted = |root: NodeId| shadows.adopted.get(&root).copied();
        if let Some(&root) = shadows.roots.get(&id) {
            return adopted(root)
                .into_iter()
                .chain(self.children(root))
                .collect();
        }
        if self.is_slot(id) {
            let assigned = self.assigned(id);
            if !assigned.is_empty() {
                return assigned;
            }
        }
        let is_page = self
            .element(id)
            .is_some_and(|el| el.is(&local_name!("html")));
        self.children(id)
            .chain(is_page.then(|| adopted(NodeId::ROOT)).flatten())
            .collect()
    }

    /// The marker of a host.
    pub(crate) fn host_mark(&self, id: NodeId) -> Option<(String, String)> {
        self.shadow_root(id)?;
        Some((HOST.to_owned(), id.index().to_string()))
    }

    /// The text of a `<style>`, limited to its shadow tree.
    pub(crate) fn scoped_css(&self, style: NodeId) -> Option<String> {
        let shadows = self.shadows.as_ref()?;
        if !self.element(style)?.is(&local_name!("style")) {
            return None;
        }
        let top = self.top(style);
        let root = shadows.adopted.iter().find(|(_, s)| **s == top);
        let host = shadows.hosts.get(root.map_or(&top, |(root, _)| root))?;
        let css: String = self.subtree_text(style).collect();
        Some(scope(&css, host.index()))
    }

    /// Tells followers of the document that slots of `host` may show
    /// something else.
    pub(crate) fn slots_changed(&mut self, host: NodeId) {
        let Some(root) = self.shadow_root(host) else {
            return;
        };
        if self.watch.is_none() {
            return;
        }
        let slots: Vec<_> = self
            .descendants(root)
            .filter(|&id| self.is_slot(id))
            .collect();
        for slot in slots {
            self.children_changed(slot);
        }
    }
}

/// Splits CSS after each top-level rule or statement.
fn rules(css: &str) -> impl Iterator<Item = &str> {
    let mut rest = css;
    std::iter::from_fn(move || {
        if rest.trim().is_empty() {
            return None;
        }
        let bytes = rest.as_bytes();
        let (mut depth, mut at) = (0usize, 0usize);
        let mut quote = None;
        while at < bytes.len() {
            let byte = bytes[at];
            match (quote, byte) {
                (_, b'\\') => at += 1,
                (Some(open), _) if byte == open => quote = None,
                (Some(_), _) => {}
                (None, b'"' | b'\'') => quote = Some(byte),
                (None, b'/') if bytes.get(at + 1) == Some(&b'*') => {
                    at = rest[at + 2..]
                        .find("*/")
                        .map_or(bytes.len(), |end| at + end + 3);
                }
                (None, b'{') => depth += 1,
                (None, b'}') => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                (None, b';') if depth == 0 => break,
                _ => {}
            }
            at += 1;
        }
        // Quotes, braces and semicolons are never part of a longer character.
        let mut end = (at + 1).min(rest.len());
        while !rest.is_char_boundary(end) {
            end += 1;
        }
        let (rule, left) = rest.split_at(end);
        rest = left;
        Some(rule)
    })
}

/// Limits a style sheet to the shadow tree of `host`.
fn scope(css: &str, host: usize) -> String {
    let mut outside = String::new();
    let mut inside = String::with_capacity(css.len() + 64);
    for rule in rules(css) {
        let start = rule.trim_start();
        let global = [
            "@font-face",
            "@keyframes",
            "@-webkit-keyframes",
            "@property",
            "@import",
        ];
        if global.iter().any(|name| start.starts_with(name)) {
            outside.push_str(rule);
        } else if !start.starts_with("@charset") {
            inside.push_str(&plain_selectors(rule));
        }
    }
    format!("{outside}[{HOST}=\"{host}\"]{{{inside}}}")
}

/// Rewrites selectors that only exist in shadow trees for the combined one.
fn plain_selectors(css: &str) -> Cow<'_, str> {
    if !css.contains(":host") && !css.contains("::slotted(") {
        return Cow::Borrowed(css);
    }
    let mut out = String::with_capacity(css.len() + 16);
    let mut rest = css;
    while let Some(at) = rest.find(':') {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        if let Some(after) = from.strip_prefix("::slotted(") {
            let bare = !out.ends_with(|c: char| c.is_alphanumeric() || "-_]).#*".contains(c));
            out.push_str(if bare { "slot>:is(" } else { ">:is(" });
            rest = after;
        } else if let Some(after) = from.strip_prefix(":host-context(") {
            // Only what is outside the host decides.
            let end = after.find(')').unwrap_or(after.len());
            out.push_str(&format!(":is({}) &", &after[..end]));
            rest = after.get(end + 1..).unwrap_or("");
        } else if let Some(after) = from.strip_prefix(":host(") {
            out.push_str("&:is(");
            rest = after;
        } else if let Some(after) = from.strip_prefix(":host") {
            out.push('&');
            rest = after;
        } else {
            out.push(':');
            rest = &from[1..];
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

impl Document {
    /// Attaches `root`, which must be detached, as the shadow root of
    /// `host`. Returns false if `host` has one already.
    pub fn attach_shadow(&mut self, host: NodeId, root: NodeId) -> bool {
        let tree = &mut self.tree;
        if tree.element(host).is_none()
            || tree.element(root).is_none()
            || tree.parent(root).is_some()
            || tree.shadow_root(host).is_some()
            || tree.is_within(host, root)
        {
            return false;
        }
        for child in tree.children(host).collect::<Vec<_>>() {
            tree.leaving(child);
        }
        let shadows = tree.shadows.get_or_insert_default();
        shadows.roots.insert(host, root);
        shadows.hosts.insert(root, host);
        tree.children_changed(host);
        tree.content_changed(host);
        true
    }

    /// Whether a node is part of the page: in the document, or in the shadow
    /// tree of something that is. The contents of a `<template>` are not.
    pub fn is_connected(&self, id: NodeId) -> bool {
        let mut last = id;
        for id in self.tree.ancestry(id) {
            if matches!(self.tree.data(id), Some(Data::Fragment)) {
                return false;
            }
            last = id;
        }
        last == NodeId::ROOT
    }

    /// The custom elements at and below `id`, including those in shadow
    /// trees.
    pub fn custom_elements(&self, id: NodeId) -> Vec<NodeId> {
        let mut found = Vec::new();
        let mut roots = vec![id];
        while let Some(root) = roots.pop() {
            for id in std::iter::once(root).chain(self.tree.live_descendants(root)) {
                let Some(el) = self.tree.element(id) else {
                    continue;
                };
                if el.name.local.contains('-') && &*el.name.local != crate::FRAGMENT {
                    found.push(id);
                }
                roots.extend(self.tree.shadow_root(id));
            }
        }
        found
    }

    /// The node that holds what is in a `<template>`.
    pub fn template_contents(&mut self, template: NodeId) -> NodeId {
        let first = self.tree.first_child(template);
        if let Some(first) = first
            && matches!(self.tree.data(first), Some(Data::Fragment))
        {
            return first;
        }
        let contents = self.tree.orphan(Data::Fragment);
        for child in self.tree.children(template).collect::<Vec<_>>() {
            self.tree.append(contents, child);
        }
        self.tree.append(template, contents);
        contents
    }

    /// The shadow root of an element.
    pub fn shadow_root(&self, host: NodeId) -> Option<NodeId> {
        self.tree.shadow_root(host)
    }

    /// The element a shadow root is attached to.
    pub fn shadow_host(&self, root: NodeId) -> Option<NodeId> {
        self.tree.shadows.as_ref()?.hosts.get(&root).copied()
    }

    /// The nodes a `<slot>` shows, without its own fallback content.
    pub fn assigned_nodes(&self, slot: NodeId) -> Vec<NodeId> {
        self.tree.assigned(slot)
    }

    /// Sets the style sheets scripts made for a shadow root or the document,
    /// as one text.
    pub fn adopt_styles(&mut self, root: NodeId, css: &str) {
        let known = self
            .tree
            .shadows
            .as_ref()
            .and_then(|s| s.adopted.get(&root).copied());
        let style = match known {
            Some(style) => style,
            None if css.is_empty() => return,
            None => {
                let style = self.create_element("style");
                let shadows = self.tree.shadows.get_or_insert_default();
                shadows.adopted.insert(root, style);
                let shown_in = match shadows.hosts.get(&root) {
                    Some(&host) => Some(host),
                    None => self.special_element("html"),
                };
                if let Some(id) = shown_in {
                    self.tree.children_changed(id);
                }
                style
            }
        };
        self.set_text_content(style, css);
    }

    /// Makes the shadow roots written as `<template shadowrootmode>`.
    pub(crate) fn attach_declared_shadows(&mut self) {
        let templates: Vec<_> = self
            .elements_by_tag("template")
            .into_iter()
            .filter(|&id| self.attribute(id, "shadowrootmode").is_some())
            .collect();
        for template in templates {
            let Some(host) = self.parent(template) else {
                continue;
            };
            let root = self.create_element(crate::FRAGMENT);
            let contents = self.first_child(template).unwrap_or(template);
            self.tree.reparent_children(contents, root);
            self.detach(template);
            self.attach_shadow(host, root);
        }
    }

    /// See [`flattened`](Self::flattened).
    pub fn into_flattened(self) -> Self {
        match self.flattened() {
            Cow::Owned(flat) => flat,
            Cow::Borrowed(_) => self,
        }
    }

    /// The page with shadow trees in place of what they hide, as a reader
    /// sees it. The document itself if it has none.
    pub fn flattened(&self) -> Cow<'_, Document> {
        let Some(shadows) = &self.tree.shadows else {
            return Cow::Borrowed(self);
        };
        let mut flat = self.clone();
        flat.tree.shadows = None;
        flat.tree.watch = None;
        // Decided before anything moves.
        let mut moves = Vec::new();
        for (&host, &root) in &shadows.roots {
            moves.push((host, self.tree.shown_children(host)));
            for id in self.tree.descendants(root) {
                if self.tree.is_slot(id) && !self.tree.assigned(id).is_empty() {
                    moves.push((id, self.tree.assigned(id)));
                }
            }
            if let Some((name, value)) = self.tree.host_mark(host) {
                flat.set_attribute(host, &name, &value);
            }
        }
        if let (Some(&style), Some(html)) = (
            shadows.adopted.get(&NodeId::ROOT),
            self.special_element("html"),
        ) {
            flat.append_child(html, style);
        }
        let styles = shadows
            .hosts
            .keys()
            .flat_map(|&root| self.tree.descendants(root))
            .chain(shadows.adopted.values().copied());
        for style in styles {
            if let Some(css) = self.tree.scoped_css(style) {
                flat.set_text_content(style, &css);
            }
        }
        for (parent, _) in &moves {
            for child in flat.children(*parent) {
                flat.detach(child);
            }
        }
        for (parent, children) in moves {
            for child in children {
                flat.append_child(parent, child);
            }
        }
        Cow::Owned(flat)
    }
}

/// The attributes of an element in the combined tree.
pub(crate) fn marked(tree: &Tree, id: NodeId, el: &Element) -> Vec<(String, String)> {
    el.attrs
        .iter()
        .map(|a| (a.name.local.to_string(), tree.str(&a.value).to_owned()))
        .chain(tree.host_mark(id))
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const CARD: &str = "<body><p>before</p><x-card><b slot=title>Title</b>Text</x-card>\
        <x-empty></x-empty>";

    fn with_card() -> (Document, NodeId, NodeId) {
        let mut doc = Document::parse(CARD, None);
        let host = doc.elements_by_tag("x-card")[0];
        let root = doc.create_element(crate::FRAGMENT);
        doc.set_inner_html(
            root,
            "<style>:host{color:red}p{margin:0}</style><h2><slot name=title>None</slot></h2>\
             <p><slot></slot></p><i><slot name=other>Fallback</slot></i>",
        );
        assert!(doc.attach_shadow(host, root));
        (doc, host, root)
    }

    #[test]
    fn combined_trees_show_children_in_their_slots() {
        let (doc, host, root) = with_card();
        assert_eq!(doc.shadow_root(host), Some(root));
        assert_eq!(doc.shadow_host(root), Some(host));
        let flat = doc.flattened();
        assert_eq!(
            flat.inner_html(host).split_once("</style>").unwrap().1,
            "<h2><slot name=\"title\"><b slot=\"title\">Title</b></slot></h2>\
             <p><slot>Text</slot></p><i><slot name=\"other\">Fallback</slot></i>"
        );
        assert!(
            flat.text().contains("Title Text Fallback"),
            "{}",
            flat.text()
        );
        // Scripts still see them apart.
        assert_eq!(doc.children(host).len(), 2);
        assert!(doc.select("h2").unwrap().is_empty());
    }

    #[test]
    fn followers_see_the_combined_tree() {
        let limits = crate::Limits {
            depth: 64,
            nodes: 1000,
            text: 1000,
        };
        let (mut doc, host, root) = with_card();
        let names = |doc: &mut Document| {
            let mut names = Vec::new();
            for change in doc.take_changes() {
                match change {
                    crate::Change::Element { name, .. } => names.push(name),
                    crate::Change::Text { text, .. } => names.push(text),
                    crate::Change::Remove(_) => names.push("removed".into()),
                    _ => {}
                }
            }
            names
        };
        doc.watch(limits);
        let all = names(&mut doc);
        assert!(all.contains(&"h2".into()) && all.contains(&"Text".into()));
        assert!(!all.contains(&"None".into()));

        let title = doc.children(host)[0];
        doc.set_attribute(title, "slot", "other");
        let all = names(&mut doc);
        assert!(all.contains(&"None".into()), "{all:?}");
        assert_eq!(all.iter().filter(|n| *n == "removed").count(), 2);
        assert!(all.contains(&"b".into()), "{all:?}");

        let more = doc.create_text("more");
        doc.append_child(host, more);
        assert_eq!(names(&mut doc), ["more"]);
        doc.adopt_styles(root, "b{top:0}");
        assert_eq!(names(&mut doc).len(), 2);
    }

    #[test]
    fn hosts_cannot_move_into_their_own_shadow_tree() {
        let (mut doc, host, root) = with_card();
        let inside = doc.children(root)[1];
        assert!(!doc.append_child(inside, host));
        let own = doc.create_element(crate::FRAGMENT);
        let inner = doc.create_element("x-a");
        doc.append_child(own, inner);
        assert!(!doc.attach_shadow(inner, own));
    }

    #[test]
    fn declared_shadow_roots_are_attached() {
        let doc = Document::parse(
            "<div><template shadowrootmode=open><p>in <slot></slot></p></template>slotted</div>",
            None,
        );
        assert_eq!(doc.flattened().text(), "in slotted");
    }

    #[test]
    fn styles_stay_in_their_tree() {
        assert_eq!(
            scope(
                "@import 'a;b';:host(.x) b{c:d}/* } */::slotted(p),i::slotted(q){} \
                 @keyframes k{from{a:b}}:host-context(.d) u{}",
                7
            ),
            "@import 'a;b'; @keyframes k{from{a:b}}[data-shadow-host=\"7\"]{&:is(.x) b{c:d}\
             /* } */slot>:is(p),i>:is(q){}:is(.d) & u{}}"
        );
    }
}
