//! Data that pages carry in a form of its own: tables and metadata.

use std::collections::BTreeMap;

use html5ever::local_name;
use serde::{Deserialize, Serialize};

use crate::tree::{Data, Edge, Element, NodeId};
use crate::{Document, collapse_whitespace, is_invisible, push_words};

/// How many structured data blocks are kept, and how large each may be.
const MAX_STRUCTURED: usize = 50;
const MAX_STRUCTURED_BYTES: usize = 256 * 1024;

/// A table of the page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Table {
    /// The caption, if there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    /// The first row, if all its cells are headers.
    pub headers: Vec<String>,
    /// All other rows. Text of tables inside a cell is in those tables.
    pub rows: Vec<Vec<String>>,
}

/// What a page says about itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Metadata {
    /// The title of the document.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The `lang` attribute of the document.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// The address the page wants to be known by.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canonical: Option<String>,
    /// `<meta>` elements by name or property, such as `description` and
    /// `og:image`. The first of each counts.
    pub meta: BTreeMap<String, String>,
    /// Icons, feeds and versions in other languages, by `rel`.
    pub links: BTreeMap<String, Vec<String>>,
    /// Structured data (JSON-LD), as it is written in the page.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub structured: Vec<String>,
}

#[derive(Default)]
struct OpenTable {
    id: Option<NodeId>,
    table: Table,
    all_headers: bool,
    in_caption: bool,
    in_cell: bool,
}

impl Document {
    /// Every table, in the order they start.
    pub fn tables(&self) -> Vec<Table> {
        let mut done: Vec<Table> = Vec::new();
        let mut open: Vec<(usize, OpenTable)> = Vec::new();
        let mut hidden: Option<NodeId> = None;
        for edge in self.tree.traverse(NodeId::ROOT) {
            match edge {
                Edge::Open(_) if hidden.is_some() => {}
                Edge::Open(id) => match self.tree.data(id) {
                    Some(Data::Element(el)) if is_invisible(el) => hidden = Some(id),
                    Some(Data::Element(el)) if el.local() == "table" => {
                        open.push((
                            done.len(),
                            OpenTable {
                                id: Some(id),
                                ..OpenTable::default()
                            },
                        ));
                        done.push(Table::default());
                    }
                    Some(Data::Element(el)) => {
                        if let Some((_, table)) = open.last_mut() {
                            table.open(el);
                        }
                    }
                    Some(Data::Text(text)) => {
                        if let Some((_, table)) = open.last_mut() {
                            table.text(self.tree.str(text));
                        }
                    }
                    _ => {}
                },
                Edge::Close(id) => {
                    if hidden.is_some() {
                        if hidden == Some(id) {
                            hidden = None;
                        }
                    } else if open.last().is_some_and(|(_, t)| t.id == Some(id)) {
                        if let Some((at, table)) = open.pop() {
                            done[at] = table.finish();
                        }
                    } else if let (Some((_, table)), Some(el)) =
                        (open.last_mut(), self.tree.element(id))
                    {
                        match el.local() {
                            "td" | "th" => table.in_cell = false,
                            "caption" => table.in_caption = false,
                            _ => {}
                        }
                    }
                }
            }
        }
        done.retain(|table| !table.headers.is_empty() || !table.rows.is_empty());
        done
    }

    /// Title, description, social media cards, icons, structured data.
    pub fn metadata(&self) -> Metadata {
        let mut found = Metadata {
            title: self.title(),
            ..Metadata::default()
        };
        let attr = |el, name| {
            self.tree
                .attr_named(el, &name)
                .map(str::trim)
                .filter(|v| !v.is_empty())
        };
        for (id, el) in self.tree.descendant_elements(NodeId::ROOT) {
            match el.local() {
                "html" => found.language = attr(el, local_name!("lang")).map(str::to_owned),
                "meta" => {
                    let name = attr(el, local_name!("name"))
                        .or_else(|| attr(el, local_name!("property")))
                        .or_else(|| attr(el, local_name!("http-equiv")));
                    if let (Some(name), Some(content)) = (name, attr(el, local_name!("content"))) {
                        found
                            .meta
                            .entry(name.to_ascii_lowercase())
                            .or_insert_with(|| content.to_owned());
                    }
                }
                "link" => {
                    let (Some(rel), Some(href)) =
                        (attr(el, local_name!("rel")), attr(el, local_name!("href")))
                    else {
                        continue;
                    };
                    let rel = rel.to_ascii_lowercase();
                    let href = match self.base_url() {
                        Some(base) => base.join(href).map_or_else(|_| href.into(), String::from),
                        None => href.to_owned(),
                    };
                    match rel.as_str() {
                        "canonical" => drop(found.canonical.get_or_insert(href)),
                        "icon" | "shortcut icon" | "apple-touch-icon" | "alternate"
                        | "manifest" | "author" | "license" | "next" | "prev" => {
                            found.links.entry(rel).or_default().push(href);
                        }
                        _ => {}
                    }
                }
                "script"
                    if attr(el, local_name!("type"))
                        .is_some_and(|t| t.eq_ignore_ascii_case("application/ld+json"))
                        && found.structured.len() < MAX_STRUCTURED =>
                {
                    let text: String = self.tree.subtree_text(id).collect();
                    if text.len() <= MAX_STRUCTURED_BYTES {
                        found.structured.push(text.trim().to_owned());
                    }
                }
                _ => {}
            }
        }
        found
    }
}

impl OpenTable {
    fn open(&mut self, el: &Element) {
        match el.local() {
            "tr" => {
                self.end_row();
                self.table.rows.push(Vec::new());
                self.all_headers = true;
            }
            name @ ("td" | "th") => {
                if let Some(row) = self.table.rows.last_mut() {
                    row.push(String::new());
                    self.in_cell = true;
                    self.all_headers &= name == "th";
                }
            }
            "caption" => {
                self.in_caption = true;
                self.table.caption = Some(String::new());
            }
            _ => {}
        }
    }

    fn text(&mut self, text: &str) {
        if self.in_caption {
            push_words(self.table.caption.get_or_insert_default(), text);
        } else if self.in_cell {
            if let Some(cell) = self.table.rows.last_mut().and_then(|row| row.last_mut()) {
                push_words(cell, text);
            }
        }
    }

    /// Makes the row before the headers, if it is the first and has only
    /// header cells; drops it if it is empty.
    fn end_row(&mut self) {
        let rows = &mut self.table.rows;
        if rows.last().is_some_and(Vec::is_empty) {
            rows.pop();
        } else if rows.len() == 1 && self.all_headers && self.table.headers.is_empty() {
            self.table.headers = rows.pop().unwrap_or_default();
        }
    }

    fn finish(mut self) -> Table {
        self.end_row();
        let blank = |text: &String| collapse_whitespace(std::iter::once(text.as_str())).is_empty();
        self.table.caption = self.table.caption.filter(|text| !blank(text));
        self.table
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use url::Url;

    use crate::Document;

    #[test]
    fn reads_tables() {
        let doc = Document::parse(
            "<table><caption> Prices </caption><tr><th>Name<th>Price<tr><td>Egg <b>big</b><td>2
             <tr><tr><td><table><tr><td>in</td></tr></table>out</table><table></table>",
            None,
        );
        let tables = doc.tables();
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[0].caption.as_deref(), Some("Prices"));
        assert_eq!(tables[0].headers, ["Name", "Price"]);
        assert_eq!(tables[0].rows, [vec!["Egg big", "2"], vec!["out"]]);
        assert_eq!(tables[1].rows, [["in"]]);
    }

    #[test]
    fn reads_metadata() {
        let base = Url::parse("https://headless-chicken.test/a").unwrap();
        let doc = Document::parse(
            r#"<html lang="en"><title>T</title><meta name="Description" content="D">
            <meta property="og:image" content="/i.png"><meta name=description content=later>
            <link rel=canonical href="/c"><link rel="icon" href="f.ico">
            <script type="application/ld+json"> {"@type":"Thing"} </script>"#,
            Some(&base),
        );
        let about = doc.metadata();
        assert_eq!(about.title.as_deref(), Some("T"));
        assert_eq!(about.language.as_deref(), Some("en"));
        assert_eq!(
            about.canonical.as_deref(),
            Some("https://headless-chicken.test/c")
        );
        assert_eq!(about.meta["description"], "D");
        assert_eq!(about.meta["og:image"], "/i.png");
        assert_eq!(about.links["icon"], ["https://headless-chicken.test/f.ico"]);
        assert_eq!(about.structured, [r#"{"@type":"Thing"}"#]);
    }
}
