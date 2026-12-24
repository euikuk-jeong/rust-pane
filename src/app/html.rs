//! HTML for the `F3` preview: the document's text and structure as the
//! blocks of [`super::markdown`], which draws them. No CSS, no scripts,
//! no forms, nothing fetched (images show as `[이미지: alt]`).
//!
//! `html5gum` splits the tags; the tree is built here, forgiving about
//! missing and stray end tags in the ways that matter for reading.

use html5gum::{DefaultEmitter, Token, Tokenizer};

use super::markdown::{Block, Item, Span};

/// Text (plus [`PIECE`] per block and cell) past this is not drawn: the
/// whole document is laid out every frame. The same limit as Markdown.
const MAX_TEXT: usize = 1024 * 1024;
const PIECE: usize = 16;
/// Elements nested deeper become part of the one at this depth.
const MAX_DEPTH: usize = 200;
/// Quotes and lists nested deeper are drawn at this level (drawing nests
/// too, and Windows gives the UI thread 1 MB of stack).
const MAX_INDENT: u32 = 12;
/// Columns and rows one cell may span.
const MAX_SPAN: usize = 50;

#[derive(Debug, PartialEq, Eq)]
pub enum Unreadable {
    /// No text in the body (a page built by scripts).
    Empty,
    TooLarge,
}

pub fn parse(html: &str) -> Result<Vec<Block>, Unreadable> {
    let nodes = tree(html);
    let mut w = Walker {
        nodes: &nodes,
        size: 0,
        indent: 0,
    };
    let mut out = Out::default();
    w.children(0, &Style::default(), &mut out);
    let blocks = out.finish();
    if w.size > MAX_TEXT {
        Err(Unreadable::TooLarge)
    } else if blocks.is_empty() {
        Err(Unreadable::Empty)
    } else {
        Ok(blocks)
    }
}

enum Node {
    Text(String),
    Element(Element),
}

#[derive(Default)]
struct Element {
    name: String,
    attributes: Vec<(String, String)>,
    children: Vec<usize>,
}

impl Element {
    fn attribute(&self, name: &str) -> Option<&str> {
        let found = self.attributes.iter().find(|(n, _)| n == name);
        found.map(|(_, v)| v.as_str())
    }

    fn hidden(&self) -> bool {
        self.attribute("hidden").is_some()
            || self.attribute("style").is_some_and(|s| {
                let s: String = s.split_whitespace().collect();
                s.to_ascii_lowercase().contains("display:none")
            })
    }

    fn span(&self, name: &str) -> usize {
        let n = self.attribute(name).and_then(|v| v.trim().parse().ok());
        n.unwrap_or(1).clamp(1, MAX_SPAN)
    }
}

/// Attributes the walk uses.
const ATTRIBUTES: &[&str] = &[
    "href", "alt", "start", "hidden", "style", "colspan", "rowspan", "role",
];

/// Elements without content.
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Elements whose content is not shown.
const SKIPPED: &[&str] = &[
    "audio", "canvas", "datalist", "embed", "head", "iframe", "input", "link", "math", "meta",
    "noembed", "noscript", "object", "script", "select", "style", "svg", "template", "textarea",
    "title", "video",
];

/// Elements that may stay inside an open `<head>`.
const IN_HEAD: &[&str] = &[
    "base", "link", "meta", "noscript", "script", "style", "template", "title",
];

/// Elements on their own lines. An open `<p>` ends before them.
const BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "caption",
    "center",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "legend",
    "li",
    "listing",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "search",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
    "xmp",
];

/// The document as nodes; node 0 is the root.
fn tree(html: &str) -> Vec<Node> {
    let mut emitter = DefaultEmitter::default();
    // `<script>`, `<style>` and the like hold text, not tags.
    emitter.naively_switch_states(true);
    let mut t = TreeBuilder {
        nodes: vec![Node::Element(Element::default())],
        open: vec![0],
    };
    let text = |s: &[u8]| String::from_utf8_lossy(s).into_owned();
    for token in Tokenizer::new_with_emitter(html, emitter) {
        let Ok(token) = token;
        match token {
            Token::StartTag(tag) => {
                let attributes = tag
                    .attributes
                    .iter()
                    .map(|(name, value)| (text(name), text(value)))
                    .filter(|(name, _)| ATTRIBUTES.contains(&name.as_str()))
                    .collect();
                t.start(text(&tag.name), attributes);
            }
            Token::EndTag(tag) => t.end(&text(&tag.name)),
            Token::String(s) => {
                t.add(Node::Text(text(&s)));
            }
            _ => {}
        }
    }
    t.nodes
}

struct TreeBuilder {
    nodes: Vec<Node>,
    /// The root and the elements not closed yet.
    open: Vec<usize>,
}

impl TreeBuilder {
    fn add(&mut self, node: Node) -> usize {
        let id = self.nodes.len();
        self.nodes.push(node);
        let parent = *self.open.last().expect("the root stays open");
        if let Node::Element(e) = &mut self.nodes[parent] {
            e.children.push(id);
        }
        id
    }

    /// Closes the innermost open element of `names` with everything in
    /// it, looking no further out than an element of `limits`.
    fn close(&mut self, names: &[&str], limits: &[&str]) {
        for at in (1..self.open.len()).rev() {
            let Node::Element(e) = &self.nodes[self.open[at]] else {
                continue;
            };
            if names.contains(&e.name.as_str()) {
                self.open.truncate(at);
                return;
            }
            if limits.contains(&e.name.as_str()) {
                return;
            }
        }
    }

    fn start(&mut self, name: String, attributes: Vec<(String, String)>) {
        let n = name.as_str();
        if !IN_HEAD.contains(&n) {
            self.close(&["head"], &["body"]);
        }
        if BLOCKS.contains(&n) {
            self.close(&["p"], &["table", "td", "th", "caption", "button"]);
        }
        // End tags that may be left out.
        match n {
            "li" => self.close(&["li"], &["ul", "ol", "menu", "dir", "table"]),
            "dt" | "dd" => self.close(&["dt", "dd"], &["dl", "table"]),
            "td" | "th" => self.close(&["td", "th"], &["tr", "table"]),
            "tr" => self.close(&["tr"], &["table"]),
            "thead" | "tbody" | "tfoot" => {
                self.close(&["thead", "tbody", "tfoot"], &["table"]);
            }
            _ => {}
        }
        let leaf = VOID.contains(&n);
        let id = self.add(Node::Element(Element {
            name,
            attributes,
            children: Vec::new(),
        }));
        if !leaf && self.open.len() < MAX_DEPTH {
            self.open.push(id);
        }
    }

    /// A stray end tag closes nothing, in a cell nothing outside it.
    fn end(&mut self, name: &str) {
        let limits: &[&str] = match name {
            "table" => &[],
            "caption" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => &["table"],
            _ => &["caption", "table", "td", "th"],
        };
        self.close(&[name], limits);
    }
}

#[derive(Clone, Default)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: Option<String>,
}

/// Finished blocks and the paragraph being filled.
#[derive(Default)]
struct Out {
    blocks: Vec<Block>,
    spans: Vec<Span>,
}

impl Out {
    fn push(&mut self, text: String, style: &Style) {
        let span = Span {
            text,
            bold: style.bold,
            italic: style.italic,
            strike: style.strike,
            code: style.code,
            link: style.link.clone(),
        };
        match self.spans.last_mut() {
            Some(last) if last.same_style(&span) => last.text.push_str(&span.text),
            _ => self.spans.push(span),
        }
    }

    /// Text with runs of white space as one space, none at the start of
    /// a line. A no-break space is a space that stays.
    fn text(&mut self, text: &str, style: &Style) {
        let last = self.spans.last().and_then(|s| s.text.chars().last());
        let mut after_space = last.is_none_or(|c| c == ' ' || c == '\n');
        let mut out = String::new();
        for c in text.chars() {
            let space = c.is_ascii_whitespace();
            if !(space && after_space) {
                out.push(if space || c == '\u{a0}' { ' ' } else { c });
            }
            after_space = space;
        }
        if !out.is_empty() {
            self.push(out, style);
        }
    }

    /// Ends the paragraph; returns its text without space at both ends.
    fn take_spans(&mut self) -> Vec<Span> {
        let mut spans = std::mem::take(&mut self.spans);
        while let Some(last) = spans.last_mut() {
            last.text.truncate(last.text.trim_end().len());
            if !last.text.is_empty() {
                break;
            }
            spans.pop();
        }
        let blank = spans.iter().take_while(|s| s.text.trim().is_empty());
        spans.drain(..blank.count());
        if let Some(first) = spans.first_mut() {
            first.text = first.text.trim_start().to_string();
        }
        spans
    }

    fn end_paragraph(&mut self) {
        let spans = self.take_spans();
        if !spans.is_empty() {
            self.blocks.push(Block::Paragraph(spans));
        }
    }

    fn block(&mut self, block: Block) {
        self.end_paragraph();
        self.blocks.push(block);
    }

    fn finish(mut self) -> Vec<Block> {
        self.end_paragraph();
        self.blocks
    }
}

struct Walker<'a> {
    nodes: &'a [Node],
    /// Text so far, see [`MAX_TEXT`].
    size: usize,
    /// Open quotes and lists.
    indent: u32,
}

impl<'a> Walker<'a> {
    fn element(&self, id: usize) -> Option<&'a Element> {
        match &self.nodes[id] {
            Node::Element(e) => Some(e),
            Node::Text(_) => None,
        }
    }

    fn children(&mut self, id: usize, style: &Style, out: &mut Out) {
        let nodes = self.nodes;
        let Node::Element(e) = &nodes[id] else {
            return;
        };
        for &child in &e.children {
            // Too large already: the result is thrown away.
            if self.size > MAX_TEXT {
                return;
            }
            self.node(child, style, out);
        }
    }

    fn node(&mut self, id: usize, style: &Style, out: &mut Out) {
        let nodes = self.nodes;
        let e = match &nodes[id] {
            Node::Text(t) => {
                self.size += t.len();
                return out.text(t, style);
            }
            Node::Element(e) => e,
        };
        let name = e.name.as_str();
        if SKIPPED.contains(&name) || e.hidden() {
            return;
        }
        let mut style = style.clone();
        match name {
            "br" => out.push("\n".into(), &Style::default()),
            "img" => match e.attribute("alt").map(str::trim) {
                // An empty `alt` marks decoration.
                Some("") => {}
                Some(alt) => out.push(format!("[이미지: {alt}]"), &style),
                None => out.push("[이미지]".into(), &style),
            },
            "hr" => out.block(Block::Rule),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let spans = self.inline(id, &style);
                if !spans.is_empty() {
                    out.block(Block::Heading(name.as_bytes()[1] - b'0', spans));
                }
            }
            "pre" | "listing" | "xmp" => {
                let mut code = String::new();
                self.raw(id, &mut code);
                let code = code.strip_prefix('\n').unwrap_or(&code).trim_end();
                if !code.is_empty() {
                    self.size += code.len() + PIECE;
                    out.block(Block::Code(code.to_string()));
                }
            }
            "blockquote" if self.indent < MAX_INDENT => {
                let blocks = self.nested(id, &style);
                if !blocks.is_empty() {
                    out.block(Block::Quote(blocks));
                }
            }
            "ul" | "ol" | "menu" | "dir" if self.indent < MAX_INDENT => {
                self.list(e, &style, out);
            }
            "table" => self.table(id, &style, out),
            "q" => {
                out.push("“".into(), &style);
                self.children(id, &style, out);
                out.push("”".into(), &style);
            }
            _ => {
                match name {
                    "b" | "strong" | "dt" | "summary" | "legend" | "caption" | "th" => {
                        style.bold = true;
                    }
                    "i" | "em" | "cite" | "dfn" | "var" => style.italic = true,
                    "s" | "strike" | "del" => style.strike = true,
                    "code" | "kbd" | "samp" | "tt" => style.code = true,
                    "a" => style.link = e.attribute("href").map(|h| h.trim().to_string()),
                    _ => {}
                }
                let block = BLOCKS.contains(&name);
                if block {
                    self.size += PIECE;
                    out.end_paragraph();
                }
                self.children(id, &style, out);
                if block {
                    out.end_paragraph();
                }
            }
        }
    }

    /// Blocks inside a quote or a list item.
    fn nested(&mut self, id: usize, style: &Style) -> Vec<Block> {
        self.size += PIECE;
        self.indent += 1;
        let mut out = Out::default();
        self.children(id, style, &mut out);
        self.indent -= 1;
        out.finish()
    }

    fn list(&mut self, list: &Element, style: &Style, out: &mut Out) {
        let mut items: Vec<Item> = Vec::new();
        for &child in &list.children {
            let Some(e) = self.element(child) else {
                continue;
            };
            if SKIPPED.contains(&e.name.as_str()) || e.hidden() {
                continue;
            }
            if e.name == "li" {
                let blocks = self.nested(child, style);
                if !blocks.is_empty() {
                    items.push(Item { task: None, blocks });
                }
                continue;
            }
            // A list right in a list belongs to the item before it.
            self.indent += 1;
            let mut inner = Out::default();
            self.node(child, style, &mut inner);
            self.indent -= 1;
            let blocks = inner.finish();
            match items.last_mut() {
                Some(last) => last.blocks.extend(blocks),
                None if blocks.is_empty() => {}
                None => items.push(Item { task: None, blocks }),
            }
        }
        if !items.is_empty() {
            let first = list.attribute("start").and_then(|s| s.trim().parse().ok());
            let start = (list.name == "ol").then(|| first.unwrap_or(1));
            out.block(Block::List { start, items });
        }
    }

    /// The rows of a table and whether each is in its head; other content
    /// (captions, misplaced text) goes to `out`.
    fn rows(&mut self, id: usize, head: bool, style: &Style, out: &mut Out) -> Vec<(usize, bool)> {
        let mut rows = Vec::new();
        let Some(e) = self.element(id) else {
            return rows;
        };
        for &child in &e.children {
            match self.element(child) {
                Some(c) if c.hidden() => {}
                Some(c) => match c.name.as_str() {
                    "tr" => rows.push((child, head)),
                    "thead" => rows.extend(self.rows(child, true, style, out)),
                    "tbody" | "tfoot" => rows.extend(self.rows(child, false, style, out)),
                    _ => self.node(child, style, out),
                },
                None => self.node(child, style, out),
            }
        }
        rows
    }

    fn cells(&self, row: usize) -> Vec<usize> {
        let children = self.element(row).map_or(&[][..], |e| &e.children);
        let is_cell = |&&c: &&usize| {
            self.element(c)
                .is_some_and(|e| matches!(e.name.as_str(), "td" | "th") && !e.hidden())
        };
        children.iter().filter(is_cell).copied().collect()
    }

    fn holds_table(&self, id: usize) -> bool {
        self.element(id).is_some_and(|e| {
            let mut children = e.children.iter();
            children
                .any(|&c| self.element(c).is_some_and(|e| e.name == "table") || self.holds_table(c))
        })
    }

    fn table(&mut self, id: usize, style: &Style, out: &mut Out) {
        out.end_paragraph();
        let rows = self.rows(id, false, style, out);
        out.end_paragraph();
        let cells: Vec<Vec<usize>> = rows.iter().map(|&(r, _)| self.cells(r)).collect();
        // Tables that only place things (mails, old pages): one cell
        // after the other.
        let role = self.element(id).and_then(|e| e.attribute("role"));
        let layout = matches!(role, Some("presentation" | "none"))
            || cells.iter().all(|c| c.len() <= 1)
            || self.holds_table(id);
        if layout {
            for cell in cells.into_iter().flatten() {
                self.size += PIECE;
                self.children(cell, style, out);
                out.end_paragraph();
            }
            return;
        }

        let mut head = Vec::new();
        let mut body: Vec<Vec<Vec<Span>>> = Vec::new();
        // Rows each column is still covered by a cell from above.
        let mut covered: Vec<usize> = Vec::new();
        for (&(_, in_head), cells) in rows.iter().zip(&cells) {
            let mut row: Vec<Vec<Span>> = Vec::new();
            let fill = |row: &mut Vec<Vec<Span>>, covered: &mut Vec<usize>| {
                while covered.get(row.len()).is_some_and(|&n| n > 0) {
                    covered[row.len()] -= 1;
                    row.push(Vec::new());
                }
            };
            let mut all_head = true;
            for &cell in cells {
                if self.size > MAX_TEXT {
                    return;
                }
                let Some(e) = self.element(cell) else {
                    continue;
                };
                all_head &= e.name == "th";
                fill(&mut row, &mut covered);
                let cell_style = Style {
                    bold: style.bold || e.name == "th",
                    ..style.clone()
                };
                let mut spans = self.inline(cell, &cell_style);
                for _ in 0..e.span("colspan") {
                    self.size += PIECE;
                    if covered.len() <= row.len() {
                        covered.resize(row.len() + 1, 0);
                    }
                    covered[row.len()] = e.span("rowspan") - 1;
                    row.push(std::mem::take(&mut spans));
                }
            }
            fill(&mut row, &mut covered);
            if row.iter().all(Vec::is_empty) {
                continue;
            }
            if head.is_empty() && body.is_empty() && (in_head || all_head) {
                head = row;
            } else {
                body.push(row);
            }
        }
        if !head.is_empty() || !body.is_empty() {
            out.block(Block::Table { head, rows: body });
        }
    }

    /// Everything in `id` as one text (headings, cells); blocks become
    /// lines.
    fn inline(&mut self, id: usize, style: &Style) -> Vec<Span> {
        self.size += PIECE;
        let mut out = Out::default();
        self.children(id, style, &mut out);
        let mut flat = Out::default();
        flatten(out.finish(), &mut flat);
        flat.take_spans()
    }

    /// Text as written (`<pre>`).
    fn raw(&self, id: usize, out: &mut String) {
        match &self.nodes[id] {
            Node::Text(t) => out.push_str(t),
            Node::Element(e) if e.name == "br" => out.push('\n'),
            Node::Element(e) if SKIPPED.contains(&e.name.as_str()) || e.hidden() => {}
            Node::Element(e) => e.children.iter().for_each(|&c| self.raw(c, out)),
        }
    }
}

fn flatten(blocks: Vec<Block>, out: &mut Out) {
    let plain = Style::default();
    for block in blocks {
        if out.spans.last().is_some_and(|s| !s.text.ends_with('\n')) {
            out.push("\n".into(), &plain);
        }
        match block {
            Block::Heading(_, spans) | Block::Paragraph(spans) => out.spans.extend(spans),
            Block::Code(code) => out.push(
                code,
                &Style {
                    code: true,
                    ..Style::default()
                },
            ),
            Block::Quote(blocks) => flatten(blocks, out),
            Block::List { start, items } => {
                for (i, item) in items.into_iter().enumerate() {
                    if out.spans.last().is_some_and(|s| !s.text.ends_with('\n')) {
                        out.push("\n".into(), &plain);
                    }
                    let marker = match start {
                        Some(n) => format!("{}. ", n + i as u64),
                        None => "• ".to_string(),
                    };
                    // `flatten` starts a new line after other text.
                    let mut inner = Out::default();
                    flatten(item.blocks, &mut inner);
                    out.push(marker, &plain);
                    out.spans.extend(inner.spans);
                }
            }
            Block::Table { head, rows } => {
                for row in std::iter::once(head).chain(rows) {
                    for cell in row {
                        out.spans.extend(cell);
                        out.push(" ".into(), &plain);
                    }
                    out.push("\n".into(), &plain);
                }
            }
            Block::Rule => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(spans: &[Span]) -> String {
        spans.iter().map(|s| s.text.as_str()).collect()
    }

    /// Blocks in short form, one line each.
    fn outline(blocks: &[Block]) -> Vec<String> {
        blocks
            .iter()
            .map(|b| match b {
                Block::Heading(n, s) => format!("h{n} {}", plain(s)),
                Block::Paragraph(s) => format!("p {}", plain(s)),
                Block::Code(c) => format!("code {c}"),
                Block::Quote(b) => format!("quote [{}]", outline(b).join("; ")),
                Block::List { start, items } => {
                    let items: Vec<String> = items
                        .iter()
                        .map(|i| outline(&i.blocks).join("; "))
                        .collect();
                    let n = start.map(|n| n.to_string()).unwrap_or_default();
                    format!("list{n} [{}]", items.join(" | "))
                }
                Block::Table { head, rows } => {
                    let line = |r: &Vec<Vec<Span>>| {
                        r.iter().map(|c| plain(c)).collect::<Vec<_>>().join(",")
                    };
                    let rows: Vec<String> = rows.iter().map(line).collect();
                    format!("table ({}) {}", line(head), rows.join(" / "))
                }
                Block::Rule => "rule".into(),
            })
            .collect()
    }

    fn read(html: &str) -> Vec<String> {
        outline(&parse(html).unwrap())
    }

    #[test]
    fn a_page() {
        let html = "<!DOCTYPE html>\n<html><head><meta charset=utf-8><title>숨김</title>\
            <style>p { color: red }</style></head>\n<body>\n  <h1>제목  하나</h1>\n\
            <p>첫\n   문단 &amp; &copy;<br>둘째 줄</p>\n<hr>\n<!-- 주석 -->\
            <script>if (a < b) document.write('<p>x</p>')</script>\
            <pre>\n  a\n    b\n</pre><blockquote><p>인용</p></blockquote></body></html>";
        assert_eq!(
            read(html),
            [
                "h1 제목 하나",
                "p 첫 문단 & ©\n둘째 줄",
                "rule",
                "code   a\n    b",
                "quote [p 인용]",
            ]
        );
    }

    #[test]
    fn inline_styles_and_links() {
        let blocks = parse(
            "<p>a <b>b</b> <em>c</em> <del>d</del> <code>e</code> <a href=' https://x '>f</a>",
        )
        .unwrap();
        let Block::Paragraph(s) = &blocks[0] else {
            panic!("{blocks:?}");
        };
        let of = |t: &str| s.iter().find(|s| s.text == t).unwrap();
        assert!(of("b").bold && of("c").italic && of("d").strike && of("e").code);
        assert_eq!(of("f").link.as_deref(), Some("https://x"));
        assert_eq!(plain(s), "a b c d e f");
    }

    #[test]
    fn lists_with_and_without_end_tags() {
        assert_eq!(
            read("<ul><li>a<li>b<ol start=3><li>x<li>y</ol><li>c</ul>"),
            ["list [p a | p b; list3 [p x | p y] | p c]"]
        );
        // A list directly in a list goes to the item before it.
        assert_eq!(
            read("<ul><li>a</li><ul><li>b</li></ul></ul>"),
            ["list [p a; list [p b]]"]
        );
        assert_eq!(read("<dl><dt>용어<dd>설명</dl>"), ["p 용어", "p 설명"]);
    }

    #[test]
    fn data_tables() {
        assert_eq!(
            read(
                "<table><caption>표</caption><tr><th>이름<th>값<tr><td>가<td>1\
                 <tr><td><ul><li>x<li>y</ul><td><p>2</p><p>3</p></table>"
            ),
            ["p 표", "table (이름,값) 가,1 / • x\n• y,2\n3"]
        );
        assert_eq!(
            read("<table><tr><td>a<td>b<tr><td>c<td>d</table>"),
            ["table () a,b / c,d"]
        );
        // Spans keep the columns in place.
        assert_eq!(
            read(
                "<table><tr><td rowspan=2>a<td>b<td>c<tr><td colspan=2>d<tr><td>e<td>f<td>g\
                 </table>"
            ),
            ["table () a,b,c / ,d, / e,f,g"]
        );
    }

    #[test]
    fn layout_tables_are_plain_blocks() {
        assert_eq!(
            read("<table><tr><td><table><tr><td>a<td>b</table><td><h2>c</h2></table>"),
            ["table () a,b", "h2 c"]
        );
        assert_eq!(read("<table><tr><td><p>a<p>b</table>"), ["p a", "p b"]);
        assert_eq!(
            read("<table role=presentation><tr><td>a<td>b</table>"),
            ["p a", "p b"]
        );
    }

    #[test]
    fn stray_and_missing_tags() {
        assert_eq!(read("a</div></b> b<p>c<div>d"), ["p a b", "p c", "p d"]);
        // A stray end tag in a cell does not close the table's parent.
        assert_eq!(
            read("<div><table><tr><td>a</div></td><td>b</td></tr></table>c</div>"),
            ["table () a,b", "p c"]
        );
        assert_eq!(read("<title>t</title><p>본문"), ["p 본문"]);
        assert_eq!(read("<head><title>t</title><p>본문"), ["p 본문"]);
    }

    #[test]
    fn hidden_parts_and_images() {
        assert_eq!(
            read(
                "<div hidden>x</div><p style='Display: None'>y</p><svg><text>z</text></svg>\
                 <img src=a.png alt='그림'><img src=dot.gif alt=''><img src=b.png>"
            ),
            ["p [이미지: 그림][이미지]"]
        );
    }

    #[test]
    fn nothing_to_show() {
        for t in [
            "",
            "  \n",
            "<div id=app></div><script>x()</script>",
            "<br><br>",
        ] {
            assert_eq!(parse(t), Err(Unreadable::Empty), "{t}");
        }
    }

    #[test]
    fn limits() {
        let big = format!("<p>{}</p>", "x".repeat(MAX_TEXT + 1));
        assert_eq!(parse(&big), Err(Unreadable::TooLarge));
        // Many tiny pieces count too.
        let cells = format!(
            "<table>{}</table>",
            "<tr><td><td>".repeat(MAX_TEXT / PIECE / 2)
        );
        assert_eq!(parse(&cells), Err(Unreadable::TooLarge));
        // A large script does not count as text.
        let script = format!("<script>{}</script><p>a", "x".repeat(MAX_TEXT + 1));
        assert_eq!(read(&script), ["p a"]);
    }

    /// Deep nesting neither overflows the stack nor loses the text.
    #[test]
    fn deep_nesting() {
        for tag in ["div", "blockquote", "ul><li", "b", "table><tr><td"] {
            let html = format!("<{tag}>").repeat(3_000) + "끝";
            let blocks = parse(&html).unwrap();
            assert!(format!("{blocks:?}").contains("끝"), "{tag}");
        }
    }
}
