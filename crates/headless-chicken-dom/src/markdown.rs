//! Documents as Markdown, for programs and models that read text.
//!
//! One walk over the tree, without recursion. Blocks ask for line breaks
//! that are written only when more text follows, so there are never stray
//! blank lines.

use html5ever::local_name;
use url::Url;

use crate::tree::{Data, Edge, Element, NodeId};
use crate::{Document, is_invisible};

/// Quotes and lists nested deeper than this are not indented further.
const MAX_INDENT: usize = 12;

/// What an open element does when it closes.
enum Close {
    /// Ends a paragraph or another block.
    Block(u8),
    Heading,
    Quote,
    List,
    Item,
    Pre,
    /// Wraps what was written since a position in a mark such as `**`.
    Mark(&'static str, usize),
    Link(String, usize),
    Cell(usize),
    Row,
    Table,
}

#[derive(Default)]
struct Table {
    rows: Vec<Vec<String>>,
}

#[derive(Default)]
struct Writer<'a> {
    out: String,
    base: Option<&'a Url>,
    /// Line breaks to write before the next text.
    breaks: u8,
    space: bool,
    /// What every line starts with.
    indent: Vec<&'static str>,
    /// The next number of each open list, or none for bullets.
    lists: Vec<Option<u32>>,
    pre: usize,
    /// Where line breaks are spaces: headings and cells.
    flat: usize,
    table: Option<Table>,
    marks: Vec<&'static str>,
    /// Where the text of the current line starts, after what every line
    /// starts with and the marker of a list item.
    line: usize,
    /// Whether the line starts with the marker of a list item.
    marked: bool,
    /// How much of `indent` blank lines before the next text get: what was
    /// open all the way from the text before.
    kept: Option<usize>,
}

impl Document {
    /// The visible contents as Markdown: headings, lists, links with
    /// absolute addresses, images, tables, quotes and code.
    pub fn to_markdown(&self) -> String {
        let mut w = Writer {
            base: self.base_url(),
            ..Writer::default()
        };
        // What to do when an element closes, by element.
        let mut open: Vec<(NodeId, Vec<Close>)> = Vec::new();
        let mut hidden: Option<NodeId> = None;
        for edge in self.tree.traverse(NodeId::ROOT) {
            match edge {
                Edge::Open(id) => {
                    if hidden.is_some() {
                        continue;
                    }
                    match self.tree.data(id) {
                        Some(Data::Element(el)) => {
                            if is_invisible(el) || self.is_hidden(el) {
                                hidden = Some(id);
                                continue;
                            }
                            let close = w.open(self, id, el);
                            if !close.is_empty() {
                                open.push((id, close));
                            }
                        }
                        Some(Data::Text(text)) => w.text(self.tree.str(text)),
                        _ => {}
                    }
                }
                Edge::Close(id) => {
                    if hidden.is_some() {
                        if hidden == Some(id) {
                            hidden = None;
                        }
                        continue;
                    }
                    if open.last().is_some_and(|(last, _)| *last == id) {
                        for close in open
                            .pop()
                            .into_iter()
                            .flat_map(|(_, c)| c.into_iter().rev())
                        {
                            w.close(close);
                        }
                    }
                }
            }
        }
        let mut out = w.out;
        out.truncate(out.trim_end().len());
        if !out.is_empty() {
            out.push('\n');
        }
        out
    }

    fn is_hidden(&self, el: &Element) -> bool {
        matches!(
            el.local(),
            "svg" | "math" | "select" | "datalist" | "iframe"
        ) || self.tree.attr_named(el, &local_name!("hidden")).is_some()
            || self.tree.attr_named(el, &local_name!("aria-hidden")) == Some("true")
    }
}

impl Writer<'_> {
    fn open(&mut self, doc: &Document, id: NodeId, el: &Element) -> Vec<Close> {
        let tree = &doc.tree;
        let attr = |name| tree.attr_named(el, &name).map(str::trim);
        let tag = el.local();
        match tag {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if self.flat == 0 => {
                self.block(2);
                self.begin();
                let level = usize::from(tag.as_bytes()[1] - b'0');
                self.out.push_str(&"######"[..level]);
                self.space = true;
                self.flat += 1;
                vec![Close::Heading]
            }
            "br" => {
                if self.pre > 0 {
                    self.text("\n");
                } else if self.flat > 0 {
                    self.space = true;
                } else if !self.at_start() && self.breaks == 0 {
                    self.out.push_str("  ");
                    self.breaks = 1;
                }
                Vec::new()
            }
            "hr" => {
                self.block(2);
                if self.flat == 0 {
                    self.begin();
                    self.out.push_str("---");
                    self.block(2);
                }
                Vec::new()
            }
            "blockquote" => {
                self.block(2);
                self.indent.push("> ");
                vec![Close::Quote]
            }
            "ul" | "ol" | "menu" => {
                self.block(if self.lists.is_empty() { 2 } else { 1 });
                let first = attr(local_name!("start")).and_then(|s| s.parse().ok());
                self.lists.push((tag == "ol").then(|| first.unwrap_or(1)));
                vec![Close::List]
            }
            "li" => {
                self.block(1);
                if self.flat > 0 {
                    return Vec::new();
                }
                // The item before may have been empty.
                self.marked = false;
                self.begin();
                let (marker, indent) = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let marker = format!("{n}. ");
                        *n = n.saturating_add(1);
                        (marker, "   ")
                    }
                    _ => ("- ".to_owned(), "  "),
                };
                self.out.push_str(&marker);
                self.line = self.out.len();
                self.marked = true;
                self.indent.push(indent);
                vec![Close::Item]
            }
            "pre" if self.flat == 0 => {
                self.block(2);
                self.begin();
                self.out.push_str("```");
                let class = |id| {
                    let el = tree.element(id)?;
                    tree.attr_named(el, &local_name!("class"))?
                        .split_ascii_whitespace()
                        .find_map(|c| c.strip_prefix("language-").or(c.strip_prefix("lang-")))
                };
                let child = tree.children(id).next();
                if let Some(language) = class(id).or_else(|| child.and_then(class)) {
                    self.out.extend(
                        language
                            .chars()
                            .filter(|c| c.is_alphanumeric() || "+#-_".contains(*c))
                            .take(30),
                    );
                }
                self.pre += 1;
                self.new_line();
                vec![Close::Pre]
            }
            "table" if self.table.is_none() && self.flat == 0 => {
                self.block(2);
                self.table = Some(Table::default());
                vec![Close::Table]
            }
            "tr" => {
                if let (Some(table), 0) = (&mut self.table, self.flat) {
                    table.rows.push(Vec::new());
                    return vec![Close::Row];
                }
                self.block(1);
                Vec::new()
            }
            "td" | "th" => {
                if self.table.as_ref().is_some_and(|t| !t.rows.is_empty()) && self.flat == 0 {
                    self.flat += 1;
                    self.space = false;
                    // The whole table comes after them.
                    self.breaks = 0;
                    self.line = usize::MAX;
                    return vec![Close::Cell(self.out.len())];
                }
                self.space = true;
                Vec::new()
            }
            "img" => {
                let alt = attr(local_name!("alt")).unwrap_or("");
                if let Some(src) = attr(local_name!("src")).and_then(|src| self.address(src)) {
                    if self.pre == 0 && !alt.is_empty() {
                        self.begin();
                        self.out.push_str("![");
                        self.escaped(alt);
                        self.out.push_str("](");
                        self.out.push_str(&src);
                        self.out.push(')');
                    }
                }
                Vec::new()
            }
            "a" => {
                let href = attr(local_name!("href")).filter(|h| !h.starts_with('#'));
                match href.and_then(|href| self.address(href)) {
                    Some(href) if self.pre == 0 => {
                        self.begin();
                        self.out.push('[');
                        vec![Close::Link(href, self.out.len())]
                    }
                    _ => Vec::new(),
                }
            }
            "strong" | "b" => self.mark("**"),
            "em" | "i" => self.mark("*"),
            "del" | "s" | "strike" => self.mark("~~"),
            "code" | "kbd" | "samp" | "tt" => self.mark("`"),
            "p" | "dl" | "figure" | "details" => {
                self.block(2);
                vec![Close::Block(2)]
            }
            "address" | "article" | "aside" | "body" | "center" | "dd" | "div" | "dt"
            | "fieldset" | "figcaption" | "footer" | "form" | "header" | "legend" | "main"
            | "nav" | "option" | "section" | "summary" | "caption" | "table" | "h1" | "h2"
            | "h3" | "h4" | "h5" | "h6" => {
                self.block(1);
                vec![Close::Block(1)]
            }
            _ => Vec::new(),
        }
    }

    fn mark(&mut self, mark: &'static str) -> Vec<Close> {
        // Marks do not nest in themselves, and mean nothing inside code.
        if self.pre > 0 || self.marks.contains(&mark) || self.marks.contains(&"`") {
            return Vec::new();
        }
        self.begin();
        self.out.push_str(mark);
        self.marks.push(mark);
        vec![Close::Mark(mark, self.out.len())]
    }

    fn close(&mut self, close: Close) {
        match close {
            Close::Block(breaks) => self.block(breaks),
            Close::Heading => {
                self.flat -= 1;
                self.block(2);
            }
            Close::Quote => {
                self.indent.pop();
                self.block(2);
            }
            Close::List => {
                self.lists.pop();
                self.block(if self.lists.is_empty() { 2 } else { 1 });
            }
            Close::Item => {
                self.indent.pop();
                // Paragraphs in items do not space the list out.
                self.breaks = 0;
                self.block(1);
            }
            Close::Pre => {
                if !self.out.ends_with('\n') && !self.at_start() {
                    self.new_line();
                }
                self.pre -= 1;
                self.out.push_str("```");
                self.block(2);
            }
            Close::Mark(mark, from) => {
                self.marks.pop();
                if self.out.len() <= from {
                    self.out.truncate(from.saturating_sub(mark.len()));
                } else {
                    self.out.push_str(mark);
                }
            }
            Close::Link(href, from) => {
                if self.out[from.min(self.out.len())..].trim().is_empty() {
                    self.out.truncate(from - 1);
                    return;
                }
                // A link is one line, whatever is in it.
                if self.out[from..].contains('\n') {
                    let text = self.out.split_off(from);
                    crate::push_words(&mut self.out, &text);
                    // `push_words` puts a space before the first word.
                    if self.out[from..].starts_with(' ') {
                        self.out.remove(from);
                    }
                }
                self.out.push_str("](");
                self.out.push_str(&href);
                self.out.push(')');
            }
            Close::Cell(from) => {
                self.flat -= 1;
                self.space = false;
                let cell = self.out.split_off(from).trim().replace('|', "\\|");
                if let Some(row) = self.table.as_mut().and_then(|t| t.rows.last_mut()) {
                    row.push(cell);
                }
            }
            Close::Row => self.space = false,
            Close::Table => self.end_table(),
        }
    }

    fn end_table(&mut self) {
        let mut rows = self.table.take().unwrap_or_default().rows;
        rows.retain(|row| row.iter().any(|cell| !cell.is_empty()));
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        self.block(2);
        for (i, row) in rows.iter().enumerate() {
            self.begin();
            // Tables of one column are there for the layout.
            if columns < 2 {
                self.out.push_str(&row.concat());
                self.block(2);
                continue;
            }
            self.out.push_str("| ");
            self.out.push_str(&row.join(" | "));
            self.out.push_str(" |");
            if i == 0 {
                for _ in row.len()..columns {
                    self.out.push_str(" |");
                }
                self.new_line();
                self.out.push('|');
                self.out.push_str(&" --- |".repeat(columns));
            }
            self.block(1);
        }
        self.block(2);
    }

    /// An address for a link, or none if it leads nowhere useful.
    fn address(&self, raw: &str) -> Option<String> {
        let lower = raw.get(..11).unwrap_or(raw).to_ascii_lowercase();
        if raw.is_empty() || lower.starts_with("javascript:") || lower.starts_with("data:") {
            return None;
        }
        let url = match self.base {
            Some(base) => base.join(raw).map_or_else(|_| raw.to_owned(), String::from),
            None => raw.to_owned(),
        };
        Some(
            url.replace(' ', "%20")
                .replace('(', "%28")
                .replace(')', "%29"),
        )
    }

    fn at_start(&self) -> bool {
        self.out.is_empty()
    }

    /// Asks for `breaks` line breaks before more text.
    fn block(&mut self, breaks: u8) {
        if self.flat > 0 || self.pre > 0 {
            self.space = true;
        } else {
            self.breaks = self.breaks.max(breaks);
            let depth = self.indent.len();
            self.kept = Some(self.kept.map_or(depth, |kept| kept.min(depth)));
            self.space = false;
        }
    }

    fn new_line(&mut self) {
        self.out.push('\n');
        for part in self.indent.iter().take(MAX_INDENT) {
            self.out.push_str(part);
        }
        self.line = self.out.len();
        self.marked = false;
    }

    /// Writes the line breaks and the space that were asked for.
    fn begin(&mut self) {
        let breaks = std::mem::take(&mut self.breaks);
        let space = std::mem::take(&mut self.space);
        let kept = self.kept.take().unwrap_or(MAX_INDENT).min(MAX_INDENT);
        if self.at_start() {
            // Quotes at the very start.
            for part in self.indent.iter().take(MAX_INDENT) {
                self.out.push_str(part);
            }
            self.line = self.out.len();
            return;
        }
        // Right after the marker of a list item.
        if breaks > 0 && !(self.marked && self.line == self.out.len()) {
            for _ in 1..breaks {
                self.out.push('\n');
                for part in self.indent.iter().take(kept) {
                    self.out.push_str(part);
                }
                self.out.truncate(self.out.trim_end_matches(' ').len());
            }
            self.new_line();
        } else if space && !self.out.ends_with([' ', '\n', '[']) {
            self.out.push(' ');
        }
    }

    fn text(&mut self, text: &str) {
        if self.pre > 0 {
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    self.new_line();
                }
                self.out.push_str(line.trim_end_matches('\r'));
            }
            return;
        }
        let is_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
        if text.starts_with(is_space) {
            self.space = true;
        }
        for word in text.split(is_space).filter(|w| !w.is_empty()) {
            self.begin();
            self.escaped(word);
            self.space = true;
        }
        if !text.ends_with(is_space) && !text.is_empty() {
            self.space = false;
        }
    }

    /// Text without the characters that would mean something in Markdown.
    fn escaped(&mut self, word: &str) {
        if self.marks.contains(&"`") {
            self.out.extend(word.chars().filter(|&c| c != '`'));
            return;
        }
        // What starts a heading, a list or a quote does so at the start of a
        // line only.
        if self.line == self.out.len() {
            let digits = word.trim_end_matches(['.', ')']);
            if matches!(word, "-" | "+") || word.starts_with(['#', '>']) {
                self.out.push('\\');
            } else if digits.len() + 1 == word.len() && digits.bytes().all(|b| b.is_ascii_digit()) {
                self.out.push_str(digits);
                self.out.push('\\');
                self.out.push_str(&word[digits.len()..]);
                return;
            }
        }
        let mut before = ' ';
        let mut rest = word.chars().peekable();
        while let Some(c) = rest.next() {
            let inside =
                before.is_alphanumeric() && rest.peek().is_some_and(|c| c.is_alphanumeric());
            if matches!(c, '\\' | '*' | '`' | '[' | ']' | '<') || (c == '_' && !inside) {
                self.out.push('\\');
            }
            self.out.push(c);
            before = c;
        }
    }
}

#[cfg(test)]
mod tests {
    use url::Url;

    use crate::Document;

    fn markdown(html: &str) -> String {
        let base = Url::parse("https://headless-chicken.test/a/b").ok();
        Document::parse(html, base.as_ref()).to_markdown()
    }

    #[test]
    fn writes_blocks_and_marks() {
        let html = r##"<title>T</title><style>x</style><h1>Big  <em>news</em></h1>
            <p>One <b>bold </b>and <a href="/c d(1)">a <i>link</i></a>,<br>next&nbsp;line.
            <p>Some <code>co`de</code><b></b> <a href="#x">anchor</a> <a href="javascript:x">no</a>
            <div hidden>gone</div><div>block</div>plain
            <hr><img src="pic.png" alt="A pic"><img src="none.png">
            <pre><code class="language-rs">fn a() {
    b*c
}</code></pre>"##;
        assert_eq!(
            markdown(html),
            "# Big *news*\n\nOne **bold** and [a *link*](https://headless-chicken.test/c%20d%281%29),  \n\
             next\u{a0}line.\n\nSome `code` anchor no\n\nblock\nplain\n\n---\n\n\
             ![A pic](https://headless-chicken.test/a/pic.png)\n\n```rs\nfn a() {\n    b*c\n}\n```\n"
        );
    }

    #[test]
    fn writes_lists_quotes_and_tables() {
        let html = "<ul><li>a<ul><li><p>b</p></li><li>c</li></ul></li><li></li><li>d</li></ul>
            <ol start=3><li>x</li><li>y</li></ol>
            <blockquote><p>q</p><p>r</p><ul><li>s</li></ul></blockquote>
            <table><tr><th>N|</th><th>V</th></tr><tr><td>1</td><td><p>two</p><p>lines</p></td></tr></table>
            <table><tr><td>only</td></tr></table>";
        assert_eq!(
            markdown(html),
            "- a\n  - b\n  - c\n- \n- d\n\n3. x\n4. y\n\n> q\n>\n> r\n>\n> - s\n\n\
             | N\\| | V |\n| --- | --- |\n| 1 | two lines |\n\nonly\n"
        );
    }

    #[test]
    fn escapes_what_would_be_markdown() {
        assert_eq!(
            markdown("<p># no</p><p>- no</p><p>1. no</p><p>*a* snake_case _b_ [c] 2 &lt; 3</p>"),
            "\\# no\n\n\\- no\n\n1\\. no\n\n\\*a\\* snake_case \\_b\\_ \\[c\\] 2 \\< 3\n"
        );
    }

    #[test]
    fn deep_documents_stay_small() {
        let html = "<ul><li>x".repeat(20_000) + &"<blockquote>y".repeat(5_000);
        assert!(markdown(&html).len() < 60 * 25_000);
        let table = format!("<table>{}</table>", "<tr><td>a<td>b".repeat(5_000));
        assert_eq!(markdown(&table).lines().count(), 5_001);
    }
}
