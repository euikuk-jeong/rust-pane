//! JSON for the `F3` preview: a tree whose objects and arrays fold.
//!
//! Own parser instead of `serde_json`: the preview shows what the file
//! says (key order, duplicate keys, numbers as written), so a node only
//! keeps where its key and value are in the text. Parsing and folding use
//! no recursion: a file of a million `[` must not overflow the stack.

use std::ops::Range;

use eframe::egui::text::LayoutJob;
use eframe::egui::{self, Color32, FontId, Rect, ScrollArea, Sense, Vec2};

use super::glyphs::{self, Glyph};
use super::preview::{TEXT_SIZE, row_height, spaced};
use super::theme::Palette;

/// More values than this open as source text (40 bytes each). 10 MB of
/// small records has about 1.3 million.
pub const MAX_NODES: usize = 2_000_000;
/// Up to this many values start fully unfolded.
const UNFOLDED_NODES: usize = 300;
/// Longer strings are cut in their row (the source has them whole).
const MAX_SHOWN: usize = 500;
const INDENT: f32 = 18.0;
/// Deeper levels are drawn at this level's indent.
const MAX_INDENT_LEVEL: u32 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Object,
    Array,
    String,
    Number,
    /// `true`, `false`, `null`.
    Word,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Root,
    /// Bytes of the key in the text, without the quotes.
    Name(u32, u32),
    Index(u32),
}

/// A value; its children follow it directly, up to `end`.
#[derive(Debug, Clone)]
struct Node {
    key: Key,
    kind: Kind,
    /// Bytes of the value in the text.
    start: u32,
    stop: u32,
    /// Direct children.
    count: u32,
    /// Index after the last descendant.
    end: u32,
    depth: u32,
    parent: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    /// Not JSON at this byte.
    Syntax(usize),
    TooMany,
}

#[derive(Debug)]
pub struct Tree {
    nodes: Vec<Node>,
    open: Vec<bool>,
    /// Nodes on screen (no folded parent), ascending.
    rows: Vec<u32>,
    /// Index in `rows`.
    cursor: usize,
    /// Scroll the cursor into view next frame.
    reveal: bool,
    /// Scroll offset and height of the last frame.
    view: (f32, f32),
}

/// A keyboard command (see [`Tree::act`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Up,
    Down,
    PageUp,
    PageDown,
    First,
    Last,
    /// Unfold, or go to the first child.
    In,
    /// Fold, or go to the parent.
    Out,
    Toggle,
    UnfoldAll,
    FoldAll,
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn error<T>(&self) -> Result<T, ParseError> {
        Err(ParseError::Syntax(self.at))
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.at += 1;
        }
    }

    /// A whole string, number or word; only the bracket of a container.
    fn value(&mut self) -> Result<Kind, ParseError> {
        match self.peek() {
            Some(b'{') => {
                self.at += 1;
                Ok(Kind::Object)
            }
            Some(b'[') => {
                self.at += 1;
                Ok(Kind::Array)
            }
            Some(b'"') => self.string().map(|_| Kind::String),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => {
                let rest = &self.bytes[self.at..];
                let word = ["true", "false", "null"]
                    .into_iter()
                    .find(|w| rest.starts_with(w.as_bytes()));
                let Some(word) = word else {
                    return self.error();
                };
                self.at += word.len();
                Ok(Kind::Word)
            }
        }
    }

    /// A quoted string; returns the bytes between the quotes.
    fn string(&mut self) -> Result<Range<usize>, ParseError> {
        if self.peek() != Some(b'"') {
            return self.error();
        }
        self.at += 1;
        let start = self.at;
        loop {
            match self.peek() {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(start..self.at - 1);
                }
                Some(b'\\') => {
                    self.at += 1;
                    match self.peek() {
                        Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => {
                            self.at += 1;
                        }
                        Some(b'u') => {
                            self.at += 1;
                            for _ in 0..4 {
                                if !self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                                    return self.error();
                                }
                                self.at += 1;
                            }
                        }
                        _ => return self.error(),
                    }
                }
                Some(c) if c >= 0x20 => self.at += 1,
                _ => return self.error(),
            }
        }
    }

    fn digits(&mut self) -> Result<(), ParseError> {
        if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
            return self.error();
        }
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        Ok(())
    }

    fn number(&mut self) -> Result<Kind, ParseError> {
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        if self.peek() == Some(b'0') {
            self.at += 1;
        } else {
            self.digits()?;
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            self.digits()?;
        }
        Ok(Kind::Number)
    }

    /// `"name" :`
    fn key(&mut self) -> Result<Key, ParseError> {
        let name = self.string()?;
        self.skip_space();
        if self.peek() != Some(b':') {
            return self.error();
        }
        self.at += 1;
        Ok(Key::Name(name.start as u32, name.end as u32))
    }
}

/// Parses `text` (at most 4 GB: the preview reads 10 MB).
pub fn parse(text: &str) -> Result<Tree, ParseError> {
    let mut p = Parser {
        bytes: text.as_bytes(),
        at: 0,
    };
    let mut nodes: Vec<Node> = Vec::new();
    // Containers not closed yet.
    let mut stack: Vec<u32> = Vec::new();
    let mut key = Key::Root;
    loop {
        p.skip_space();
        if nodes.len() >= MAX_NODES {
            return Err(ParseError::TooMany);
        }
        let start = p.at;
        let kind = p.value()?;
        let id = nodes.len() as u32;
        let parent = stack.last().copied().unwrap_or(0);
        if !stack.is_empty() {
            nodes[parent as usize].count += 1;
        }
        nodes.push(Node {
            key,
            kind,
            start: start as u32,
            stop: p.at as u32,
            count: 0,
            end: id + 1,
            depth: stack.len() as u32,
            parent,
        });
        // Just after an opening bracket: no comma before the next value.
        let mut opened = matches!(kind, Kind::Object | Kind::Array);
        if opened {
            stack.push(id);
        }
        // Closing brackets, then where the next value starts.
        loop {
            p.skip_space();
            let Some(&top) = stack.last() else {
                if p.at < p.bytes.len() {
                    return p.error();
                }
                return Ok(Tree::new(nodes));
            };
            let next = nodes.len() as u32;
            let container = &mut nodes[top as usize];
            let object = container.kind == Kind::Object;
            match p.peek() {
                Some(c) if c == if object { b'}' } else { b']' } => {
                    p.at += 1;
                    container.stop = p.at as u32;
                    container.end = next;
                    stack.pop();
                    opened = false;
                    continue;
                }
                Some(b',') if !opened => {
                    p.at += 1;
                    p.skip_space();
                }
                Some(_) if opened => {}
                _ => return p.error(),
            }
            key = if object {
                p.key()?
            } else {
                Key::Index(container.count)
            };
            break;
        }
    }
}

impl Tree {
    fn new(nodes: Vec<Node>) -> Self {
        let mut open = vec![nodes.len() <= UNFOLDED_NODES; nodes.len()];
        // A large file: its first level, going down through single
        // children (`{"items": [...]}` shows the items).
        let mut at = 0;
        loop {
            open[at] = true;
            if nodes[at].count != 1 {
                break;
            }
            at += 1;
        }
        let mut tree = Self {
            nodes,
            open,
            rows: Vec::new(),
            cursor: 0,
            reveal: false,
            view: (0.0, 0.0),
        };
        tree.fill_rows();
        tree
    }

    fn fill_rows(&mut self) {
        self.rows.clear();
        let mut at = 0;
        while at < self.nodes.len() {
            self.rows.push(at as u32);
            at = if self.open[at] {
                at + 1
            } else {
                self.nodes[at].end as usize
            };
        }
    }

    /// Changes the folding; the cursor stays on its value, or goes to the
    /// folded parent that hides it.
    fn refold(&mut self, change: impl FnOnce(&mut Self)) {
        let node = self.rows[self.cursor];
        change(self);
        self.fill_rows();
        self.cursor = self.rows.partition_point(|&r| r <= node) - 1;
    }

    fn set_open(&mut self, node: usize, open: bool) {
        if self.nodes[node].count > 0 {
            self.refold(|t| t.open[node] = open);
        }
    }

    pub fn act(&mut self, act: Act) {
        let node = self.rows[self.cursor] as usize;
        let last = self.rows.len() - 1;
        let page = ((self.view.1 / self.row_step()) as usize).max(2) - 1;
        let unfolded = self.open[node] && self.nodes[node].count > 0;
        match act {
            Act::Up => self.cursor = self.cursor.saturating_sub(1),
            Act::Down => self.cursor = (self.cursor + 1).min(last),
            Act::PageUp => self.cursor = self.cursor.saturating_sub(page),
            Act::PageDown => self.cursor = (self.cursor + page).min(last),
            Act::First => self.cursor = 0,
            Act::Last => self.cursor = last,
            Act::In if unfolded => self.cursor += 1,
            Act::In => self.set_open(node, true),
            Act::Out if unfolded => self.set_open(node, false),
            Act::Out => {
                let parent = self.nodes[node].parent;
                self.cursor = self.rows.partition_point(|&r| r < parent);
            }
            Act::Toggle => self.set_open(node, !self.open[node]),
            Act::UnfoldAll => self.refold(|t| t.open.fill(true)),
            Act::FoldAll => self.refold(|t| {
                t.open.fill(false);
                t.open[0] = true;
            }),
        }
        self.reveal = true;
    }

    /// Row height for paging; close enough before the first frame.
    fn row_step(&self) -> f32 {
        TEXT_SIZE * 1.5
    }

    /// Text of row `row`: key, separator, value.
    fn label<'a>(&self, text: &'a str, node: &Node) -> (String, String) {
        let part = |a: u32, b: u32| -> &'a str { &text[a as usize..b as usize] };
        let key = match node.key {
            Key::Root => String::new(),
            Key::Name(a, b) => shown(part(a, b)),
            Key::Index(i) => i.to_string(),
        };
        let value = match node.kind {
            Kind::Object => format!("{{ }} {}개", node.count),
            Kind::Array => format!("[ ] {}개", node.count),
            _ => shown(part(node.start, node.stop)),
        };
        (key, value)
    }
}

/// String content for a row: `\uXXXX` of visible characters and `\/` are
/// decoded (Hangul is often written that way), other escapes stay as
/// written so a row stays one line. Cut at [`MAX_SHOWN`] characters.
fn shown(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    for _ in 0..MAX_SHOWN {
        let Some(c) = rest.chars().next() else {
            return out;
        };
        let (add, len) = if c != '\\' {
            (Some(c), c.len_utf8())
        } else if rest[1..].starts_with('/') {
            (Some('/'), 2)
        } else {
            match decoded(rest) {
                Some((c, len)) if !c.is_control() && !c.is_whitespace() => (Some(c), len),
                _ => (None, 2),
            }
        };
        match add {
            Some(c) => out.push(c),
            None => out.push_str(&rest[..len]),
        }
        rest = &rest[len..];
    }
    if !rest.is_empty() {
        out.push('…');
    }
    out
}

/// The character of the `\uXXXX` (or surrogate pair) `s` starts with, and
/// its length in `s`.
fn decoded(s: &str) -> Option<(char, usize)> {
    let unit = |s: &str| u16::from_str_radix(s.strip_prefix("\\u")?.get(..4)?, 16).ok();
    let first = unit(s)?;
    if let Some(c) = char::from_u32(first.into()) {
        return Some((c, 6));
    }
    let pair = [first, unit(s.get(6..)?)?];
    let c = char::decode_utf16(pair).next()?.ok()?;
    Some((c, 12))
}

struct Colors {
    key: Color32,
    string: Color32,
    number: Color32,
    word: Color32,
    weak: Color32,
}

impl Colors {
    /// At least 4.5:1 on the list background and on the cursor row.
    fn of(dark: bool, pal: &Palette) -> Self {
        let rgb = Color32::from_rgb;
        if dark {
            Self {
                key: rgb(0x9C, 0xC4, 0xFF),
                string: rgb(0x7E, 0xE7, 0x87),
                number: rgb(0xFB, 0xBF, 0x24),
                word: rgb(0xD2, 0xA8, 0xFF),
                weak: pal.weak_fg,
            }
        } else {
            Self {
                key: rgb(0x0B, 0x3D, 0x91),
                string: rgb(0x11, 0x63, 0x29),
                number: rgb(0x95, 0x38, 0x00),
                word: rgb(0x66, 0x39, 0xBA),
                weak: pal.weak_fg,
            }
        }
    }
}

/// Draws the rows on screen. A click moves the cursor there and folds or
/// unfolds an object or array.
pub fn show(ui: &mut egui::Ui, id: u64, text: &str, tree: &mut Tree, pal: &Palette) {
    let font = FontId::monospace(TEXT_SIZE);
    let height = ui.fonts(|f| row_height(f, &font));
    let colors = Colors::of(ui.visuals().dark_mode, pal);
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut area = ScrollArea::both()
        .id_salt(("preview-json", id))
        .auto_shrink(false);
    if std::mem::take(&mut tree.reveal) {
        let top = tree.cursor as f32 * height;
        let (offset, view) = tree.view;
        if top < offset {
            area = area.vertical_scroll_offset(top);
        } else if top + height > offset + view {
            area = area.vertical_scroll_offset(top + height - view);
        }
    }
    let mut clicked = None;
    let out = area.show_rows(ui, height, tree.rows.len(), |ui, range| {
        for row in range {
            let node = &tree.nodes[tree.rows[row] as usize];
            let (key, value) = tree.label(text, node);
            let color = match node.kind {
                Kind::Object | Kind::Array => colors.weak,
                Kind::String => colors.string,
                Kind::Number => colors.number,
                Kind::Word => colors.word,
            };
            let galley = ui.fonts(|f| {
                let mut job = LayoutJob::default();
                job.wrap.max_width = f32::INFINITY;
                if node.key != Key::Root {
                    let key_color = match node.key {
                        Key::Index(_) => colors.weak,
                        _ => colors.key,
                    };
                    job.append(&key, 0.0, spaced(f, &font, key_color));
                    job.append(": ", 0.0, spaced(f, &font, colors.weak));
                }
                job.append(&value, 0.0, spaced(f, &font, color));
                f.layout_job(job)
            });
            let indent = node.depth.min(MAX_INDENT_LEVEL) as f32 * INDENT;
            let left = indent + height;
            let width = (left + galley.size().x + 8.0).max(ui.available_width());
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::CLICK);
            if row == tree.cursor {
                ui.painter().rect_filled(rect, 3.0, pal.selected_bg);
            }
            if node.count > 0 {
                let glyph = if tree.open[tree.rows[row] as usize] {
                    Glyph::Down
                } else {
                    Glyph::Right
                };
                let square =
                    Rect::from_min_size(rect.min + Vec2::new(indent, 0.0), Vec2::splat(height));
                glyphs::paint(
                    ui.painter(),
                    square.shrink(height * 0.2),
                    glyph,
                    pal.text_fg,
                );
            }
            let at = rect.min + Vec2::new(left, 0.0);
            ui.painter().galley(at, galley, pal.text_fg);
            if resp.clicked() {
                clicked = Some(row);
            }
        }
    });
    tree.view = (out.state.offset.y, out.inner_rect.height());
    if let Some(row) = clicked {
        tree.cursor = row;
        let node = tree.rows[row] as usize;
        tree.set_open(node, !tree.open[node]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str, tree: &Tree) -> Vec<String> {
        tree.rows
            .iter()
            .map(|&r| {
                let node = &tree.nodes[r as usize];
                let (k, v) = tree.label(text, node);
                format!("{}{k}={v}", " ".repeat(node.depth as usize))
            })
            .collect()
    }

    #[test]
    fn keeps_order_duplicates_and_numbers() {
        let t = r#" {"b": 1.0, "a": [true, null, {}], "b": 12345678901234567890, "s": "x"} "#;
        let tree = parse(t).unwrap();
        assert_eq!(
            rows(t, &tree),
            [
                "={ } 4개",
                " b=1.0",
                " a=[ ] 3개",
                "  0=true",
                "  1=null",
                "  2={ } 0개",
                " b=12345678901234567890",
                " s=\"x\"",
            ]
        );
        assert_eq!(rows("7", &parse("7").unwrap()), ["=7"]);
    }

    #[test]
    fn errors_name_the_place() {
        for (t, at) in [
            ("", 0),
            ("{", 1),
            ("[1,]", 3),
            ("{\"a\":1,}", 7),
            ("[1 2]", 3),
            ("[,1]", 1),
            ("{\"a\" 1}", 5),
            ("{a:1}", 1),
            ("[1]x", 3),
            ("[1}", 2),
            ("// c\n{}", 0),
            ("\"a\nb\"", 2),
            ("\"\\x\"", 2),
            ("\"\\u12g4\"", 5),
            ("01", 1),
            ("1.", 2),
            ("-", 1),
            ("tru", 0),
        ] {
            assert_eq!(parse(t).unwrap_err(), ParseError::Syntax(at), "{t}");
        }
        for t in ["-0.5e+10", "[]", "{}", "\"\\u00e9\\n\"", "[[],[]]"] {
            assert!(parse(t).is_ok(), "{t}");
        }
    }

    /// No recursion: deep nesting parses, folds and unfolds.
    #[test]
    fn deep_nesting() {
        let n = 200_000;
        let t = "[".repeat(n) + &"]".repeat(n);
        let mut tree = parse(&t).unwrap();
        tree.act(Act::UnfoldAll);
        assert_eq!(tree.rows.len(), n);
        tree.act(Act::FoldAll);
        assert_eq!(tree.rows.len(), 2);
        assert_eq!(
            parse(&"[".repeat(n)).unwrap_err(),
            ParseError::Syntax(n),
            "not closed"
        );
    }

    #[test]
    fn too_many_values() {
        let t = format!("[{}0]", "0,".repeat(MAX_NODES));
        assert_eq!(parse(&t).unwrap_err(), ParseError::TooMany);
    }

    #[test]
    fn large_files_start_folded() {
        let items: Vec<String> = (0..400).map(|i| format!("{{\"id\": {i}}}")).collect();
        let t = format!("{{\"items\": [{}]}}", items.join(","));
        let tree = parse(&t).unwrap();
        // Root, `items`, and its 400 folded objects.
        assert_eq!(tree.rows.len(), 402);
    }

    #[test]
    fn keys_fold_and_move() {
        let t = r#"{"a": {"b": 1, "c": 2}, "d": 3}"#;
        let mut tree = parse(t).unwrap();
        assert_eq!(tree.rows, [0, 1, 2, 3, 4]);
        tree.act(Act::Up);
        assert_eq!(tree.cursor, 0, "stays at the top");
        tree.act(Act::Down);
        tree.act(Act::In);
        assert_eq!(tree.cursor, 2, "already open: first child");
        tree.act(Act::Out);
        assert_eq!(tree.cursor, 1, "back to the parent");
        tree.act(Act::Out);
        assert_eq!(tree.rows, [0, 1, 4], "folded");
        tree.act(Act::In);
        assert_eq!(tree.rows.len(), 5);
        tree.act(Act::Last);
        assert_eq!(tree.cursor, 4);
        tree.act(Act::Toggle);
        assert_eq!(tree.rows.len(), 5, "a number does not fold");
        // The cursor's value is hidden: the cursor goes to its parent.
        tree.cursor = 3;
        tree.act(Act::FoldAll);
        assert_eq!(
            (tree.rows.as_slice(), tree.cursor),
            ([0, 1, 4].as_slice(), 1)
        );
        tree.act(Act::UnfoldAll);
        assert_eq!((tree.rows.len(), tree.cursor), (5, 1));
        tree.act(Act::First);
        tree.act(Act::Out);
        assert_eq!(tree.rows, [0]);
        tree.act(Act::Out);
        assert_eq!(tree.cursor, 0);
    }

    #[test]
    fn escapes_for_display() {
        assert_eq!(shown(r"\ud55c\uAE00"), "한글");
        assert_eq!(shown(r"\ud83d\ude00!"), "😀!");
        assert_eq!(shown(r"a\/b\n\t\u000a\\u"), r"a/b\n\t\u000a\\u");
        // A lone surrogate stays as written.
        assert_eq!(shown(r"\ud83dx"), r"\ud83dx");
        assert_eq!(shown(r"\ud83d한"), r"\ud83d한");
        let long = shown(&"가".repeat(MAX_SHOWN + 1));
        assert_eq!(long.chars().count(), MAX_SHOWN + 1);
        assert!(long.ends_with('…'));
        assert!(!shown(&"a".repeat(MAX_SHOWN)).ends_with('…'));
    }
}
