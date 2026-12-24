//! Markdown for the `F3` preview: parsed once into blocks
//! (`pulldown-cmark`), drawn with egui every frame.
//!
//! Own renderer instead of a viewer crate: bold needs a bold font (egui's
//! "strong" text only changes the color), headings need clearly different
//! sizes, links must be limited to web links, and images must not be
//! fetched (they show as `[이미지: alt]`).

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{self, Color32, FontFamily, FontId, Sense, Stroke};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use super::preview::spaced;

/// Font family with the OS bold fonts (see `fonts::install`). Without it
/// (tests, systems without a bold font) bold text is drawn in the
/// regular font and the strong color.
pub const BOLD_FAMILY: &str = "bold";

const OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_STRIKETHROUGH);

/// A run of text with one style.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
}

impl Span {
    pub(super) fn same_style(&self, other: &Span) -> bool {
        (self.bold, self.italic, self.strike, self.code, &self.link)
            == (
                other.bold,
                other.italic,
                other.strike,
                other.code,
                &other.link,
            )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// Level 1..=6.
    Heading(u8, Vec<Span>),
    Paragraph(Vec<Span>),
    Code(String),
    Quote(Vec<Block>),
    List {
        /// The first number of an ordered list.
        start: Option<u64>,
        items: Vec<Item>,
    },
    Table {
        /// Empty: no head row (HTML).
        head: Vec<Vec<Span>>,
        rows: Vec<Vec<Vec<Span>>>,
    },
    Rule,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// A task list item: checked or not.
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

/// Parses `md` into blocks. Images become `[이미지: alt]` text (inside a
/// link they stay that link); HTML shows as code text.
pub fn parse(md: &str) -> Vec<Block> {
    let mut b = Builder::default();
    for event in Parser::new_ext(md, OPTIONS) {
        b.event(event);
    }
    b.finish()
}

enum Frame {
    Quote(Vec<Block>),
    List(Option<u64>, Vec<Item>),
    Item(Option<bool>, Vec<Block>),
}

#[derive(Default)]
struct TableBuild {
    head: Vec<Vec<Span>>,
    rows: Vec<Vec<Vec<Span>>>,
    row: Vec<Vec<Span>>,
}

#[derive(Default)]
struct Builder {
    root: Vec<Block>,
    frames: Vec<Frame>,
    /// The open paragraph, heading or table cell.
    spans: Option<Vec<Span>>,
    heading: Option<u8>,
    bold: u32,
    italic: u32,
    strike: u32,
    link: Option<String>,
    /// Image nesting, and the alt text of the outermost one.
    image_depth: u32,
    alt: String,
    /// An open code or HTML block.
    code: Option<String>,
    table: Option<TableBuild>,
    /// Inside an inline `<!-- ... -->` that spans lines.
    in_comment: bool,
}

impl Builder {
    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) if self.in_comment => {
                if t.contains("-->") {
                    self.in_comment = false;
                }
            }
            Event::Text(t) => {
                if let Some(code) = self.code.as_mut() {
                    code.push_str(&t);
                } else if self.image_depth > 0 {
                    self.alt.push_str(&t);
                } else {
                    self.text(&t, false);
                }
            }
            Event::Code(t) => {
                if self.image_depth > 0 {
                    self.alt.push_str(&t);
                } else {
                    self.text(&t, true);
                }
            }
            Event::Html(t) => {
                if let Some(code) = self.code.as_mut() {
                    code.push_str(&t);
                }
            }
            // GitHub hides comments and breaks at `<br>`; other inline
            // tags show as written.
            Event::InlineHtml(t) => {
                let tag = t.trim().to_ascii_lowercase();
                if self.in_comment || tag.starts_with("<!--") {
                    self.in_comment = !tag.contains("-->");
                } else if matches!(tag.as_str(), "<br>" | "<br/>" | "<br />") {
                    self.text("\n", false);
                } else {
                    self.text(&t, false);
                }
            }
            Event::SoftBreak if self.in_comment => {}
            Event::SoftBreak => self.text(" ", false),
            Event::HardBreak => self.text("\n", false),
            Event::Rule => {
                self.close_inline();
                self.push_block(Block::Rule);
            }
            Event::TaskListMarker(checked) => {
                if let Some(Frame::Item(task, _)) = self.frames.last_mut() {
                    *task = Some(checked);
                }
            }
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {
                self.close_inline();
                self.spans = Some(Vec::new());
            }
            Tag::Heading { level, .. } => {
                self.close_inline();
                self.heading = Some(heading_number(level));
                self.spans = Some(Vec::new());
            }
            Tag::BlockQuote(_) => {
                self.close_inline();
                self.frames.push(Frame::Quote(Vec::new()));
            }
            Tag::CodeBlock(_) | Tag::HtmlBlock => {
                self.close_inline();
                self.code = Some(String::new());
            }
            Tag::List(start) => {
                self.close_inline();
                self.frames.push(Frame::List(start, Vec::new()));
            }
            Tag::Item => {
                self.close_inline();
                self.frames.push(Frame::Item(None, Vec::new()));
            }
            Tag::Table(_) => {
                self.close_inline();
                self.table = Some(TableBuild::default());
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(t) = self.table.as_mut() {
                    t.row.clear();
                }
            }
            Tag::TableCell => self.spans = Some(Vec::new()),
            Tag::Emphasis => self.italic += 1,
            Tag::Strong => self.bold += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Link { dest_url, .. } => self.link = Some(dest_url.into_string()),
            Tag::Image { .. } => {
                if self.image_depth == 0 {
                    self.alt.clear();
                }
                self.image_depth += 1;
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) => self.close_inline(),
            TagEnd::BlockQuote(_) => {
                self.close_inline();
                if let Some(Frame::Quote(blocks)) = self.frames.pop() {
                    self.push_block(Block::Quote(blocks));
                }
            }
            TagEnd::CodeBlock => {
                if let Some(code) = self.code.take() {
                    let code = code.trim_end_matches('\n').to_string();
                    self.push_block(Block::Code(code));
                }
            }
            // HTML blocks show as code, without their comments; one that
            // is only comments shows nothing (as on GitHub).
            TagEnd::HtmlBlock => {
                if let Some(html) = self.code.take() {
                    let html = without_comments(&html);
                    let html = html.trim_matches('\n');
                    if !html.trim().is_empty() {
                        self.push_block(Block::Code(html.to_string()));
                    }
                }
            }
            TagEnd::List(_) => {
                self.close_inline();
                if let Some(Frame::List(start, items)) = self.frames.pop() {
                    self.push_block(Block::List { start, items });
                }
            }
            TagEnd::Item => {
                self.close_inline();
                if let Some(Frame::Item(task, blocks)) = self.frames.pop() {
                    if let Some(Frame::List(_, items)) = self.frames.last_mut() {
                        items.push(Item { task, blocks });
                    }
                }
            }
            TagEnd::TableCell => {
                let cell = self.spans.take().unwrap_or_default();
                if let Some(t) = self.table.as_mut() {
                    t.row.push(cell);
                }
            }
            TagEnd::TableHead => {
                if let Some(t) = self.table.as_mut() {
                    t.head = std::mem::take(&mut t.row);
                }
            }
            TagEnd::TableRow => {
                if let Some(t) = self.table.as_mut() {
                    let row = std::mem::take(&mut t.row);
                    t.rows.push(row);
                }
            }
            TagEnd::Table => {
                if let Some(t) = self.table.take() {
                    self.push_block(Block::Table {
                        head: t.head,
                        rows: t.rows,
                    });
                }
            }
            TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
            TagEnd::Link => self.link = None,
            TagEnd::Image => {
                self.image_depth = self.image_depth.saturating_sub(1);
                if self.image_depth == 0 {
                    let alt = std::mem::take(&mut self.alt);
                    let label = match alt.trim() {
                        "" => "[이미지]".to_string(),
                        a => format!("[이미지: {a}]"),
                    };
                    self.text(&label, false);
                }
            }
            _ => {}
        }
    }

    /// Adds text in the current style; text outside a paragraph (a tight
    /// list item) opens one.
    fn text(&mut self, text: &str, code: bool) {
        let span = Span {
            text: text.to_string(),
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code,
            link: self.link.clone(),
        };
        let spans = self.spans.get_or_insert_with(Vec::new);
        match spans.last_mut() {
            Some(last) if last.same_style(&span) => last.text.push_str(&span.text),
            _ => spans.push(span),
        }
    }

    /// Ends the open paragraph or heading (not a table cell: cells end
    /// with their own event).
    fn close_inline(&mut self) {
        if self.table.is_some() {
            return;
        }
        let Some(spans) = self.spans.take() else {
            return;
        };
        match self.heading.take() {
            Some(level) => self.push_block(Block::Heading(level, spans)),
            None if !spans.is_empty() => self.push_block(Block::Paragraph(spans)),
            None => {}
        }
    }

    fn push_block(&mut self, block: Block) {
        match self.frames.last_mut() {
            Some(Frame::Quote(blocks) | Frame::Item(_, blocks)) => blocks.push(block),
            // Lists hold items only; a stray block goes to the top.
            Some(Frame::List(..)) | None => self.root.push(block),
        }
    }

    fn finish(mut self) -> Vec<Block> {
        self.close_inline();
        while let Some(frame) = self.frames.pop() {
            match frame {
                Frame::Quote(blocks) => self.push_block(Block::Quote(blocks)),
                Frame::List(start, items) => self.push_block(Block::List { start, items }),
                Frame::Item(task, blocks) => {
                    if let Some(Frame::List(_, items)) = self.frames.last_mut() {
                        items.push(Item { task, blocks });
                    }
                }
            }
        }
        self.root
    }
}

/// `html` without `<!-- ... -->` comments (an unclosed one runs to the
/// end).
fn without_comments(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        rest = match rest[start + 4..].find("-->") {
            Some(end) => &rest[start + 4 + end + 3..],
            None => "",
        };
    }
    out.push_str(rest);
    out
}

fn heading_number(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// Heading size as a multiple of the body size.
pub fn heading_scale(level: u8) -> f32 {
    match level {
        1 => 2.0,
        2 => 1.6,
        3 => 1.3,
        4 => 1.15,
        _ => 1.0,
    }
}

/// Colors and the body size.
pub struct Look {
    pub text: Color32,
    pub strong: Color32,
    pub weak: Color32,
    pub link: Color32,
    pub code_bg: Color32,
    pub body: f32,
}

/// Draws `blocks`; returns the link clicked this frame, if any.
pub fn show(ui: &mut egui::Ui, blocks: &[Block], look: &Look) -> Option<String> {
    let bold = FontFamily::Name(BOLD_FAMILY.into());
    let has_bold = ui.fonts(|f| f.families().contains(&bold));
    let mut ctx = Draw {
        look,
        has_bold,
        clicked: None,
        tables: 0,
        #[cfg(test)]
        widest: 0.0,
    };
    ctx.blocks(ui, blocks);
    ctx.clicked
}

struct Draw<'a> {
    look: &'a Look,
    has_bold: bool,
    clicked: Option<String>,
    /// Tables drawn so far: each table's ids (grid, scroll) are unique
    /// in the document, wherever it is nested.
    tables: usize,
    /// Widest text laid out (tests: cells must wrap).
    #[cfg(test)]
    widest: f32,
}

impl Draw<'_> {
    fn blocks(&mut self, ui: &mut egui::Ui, blocks: &[Block]) {
        for (i, block) in blocks.iter().enumerate() {
            if i > 0 {
                ui.add_space(self.look.body * 0.7);
            }
            self.block(ui, block, i);
        }
    }

    fn block(&mut self, ui: &mut egui::Ui, block: &Block, index: usize) {
        let look = self.look;
        match block {
            Block::Heading(level, spans) => {
                if index > 0 {
                    ui.add_space(look.body * 0.4);
                }
                let size = look.body * heading_scale(*level);
                self.inline(ui, spans, size, true, None);
                if *level <= 2 {
                    ui.separator();
                }
            }
            Block::Paragraph(spans) => self.inline(ui, spans, look.body, false, None),
            Block::Code(code) => {
                egui::Frame::new()
                    .fill(look.code_bg)
                    .corner_radius(4)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let font = FontId::monospace(look.body);
                        let format = ui.fonts(|f| spaced(f, &font, look.text));
                        let job = LayoutJob::single_section(code.clone(), format);
                        ui.add(egui::Label::new(job).wrap());
                    });
            }
            Block::Quote(blocks) => {
                let resp = egui::Frame::new()
                    .inner_margin(egui::Margin {
                        left: 12,
                        ..Default::default()
                    })
                    .show(ui, |ui| self.blocks(ui, blocks));
                let rect = resp.response.rect;
                ui.painter().vline(
                    rect.left() + 3.0,
                    rect.y_range(),
                    Stroke::new(3.0_f32, look.weak.gamma_multiply(0.6)),
                );
            }
            Block::List { start, items } => {
                for (i, item) in items.iter().enumerate() {
                    let marker = match (item.task, start) {
                        (Some(true), _) => "[x]".to_string(),
                        (Some(false), _) => "[ ]".to_string(),
                        (None, Some(n)) => format!("{}.", n + i as u64),
                        (None, None) => "•".to_string(),
                    };
                    ui.horizontal_top(|ui| {
                        let w = look.body * 1.8;
                        ui.allocate_ui_with_layout(
                            egui::vec2(w, look.body),
                            egui::Layout::right_to_left(egui::Align::Min),
                            |ui| {
                                ui.set_width(w);
                                // The same line height as the item's text.
                                let font = FontId::proportional(look.body);
                                let format = ui.fonts(|f| spaced(f, &font, look.text));
                                ui.label(LayoutJob::single_section(marker, format));
                            },
                        );
                        ui.vertical(|ui| self.blocks(ui, &item.blocks));
                    });
                }
            }
            Block::Table { head, rows } => {
                self.tables += 1;
                let id = egui::Id::new(("md-table", self.tables));
                // Cells wrap at an equal share of the width (at least
                // 120 points); a table still too wide scrolls sideways.
                let widest = rows.iter().map(Vec::len).max().unwrap_or(0);
                let columns = head.len().max(widest).max(1) as f32;
                let cell_w = ((ui.available_width() - 16.0 * columns) / columns).max(120.0);
                egui::ScrollArea::horizontal()
                    .id_salt(id.with("scroll"))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                            .inner_margin(egui::Margin::symmetric(6, 4))
                            .show(ui, |ui| {
                                egui::Grid::new(id).striped(true).spacing([16.0, 6.0]).show(
                                    ui,
                                    |ui| {
                                        for cell in head {
                                            self.inline(ui, cell, look.body, true, Some(cell_w));
                                        }
                                        if !head.is_empty() {
                                            ui.end_row();
                                        }
                                        for row in rows {
                                            for cell in row {
                                                self.inline(
                                                    ui,
                                                    cell,
                                                    look.body,
                                                    false,
                                                    Some(cell_w),
                                                );
                                            }
                                            ui.end_row();
                                        }
                                    },
                                );
                            });
                    });
            }
            Block::Rule => {
                ui.separator();
            }
        }
    }

    /// One paragraph (or heading, or cell) as one wrapped text; a click
    /// on a link's characters reports its target.
    /// `wrap`: the wrap width (table cells); else the available width.
    fn inline(
        &mut self,
        ui: &mut egui::Ui,
        spans: &[Span],
        size: f32,
        all_bold: bool,
        wrap: Option<f32>,
    ) {
        let look = self.look;
        let mut job = LayoutJob::default();
        job.wrap.max_width = wrap.unwrap_or_else(|| ui.available_width());
        // Character ranges of the links in the text.
        let mut links: Vec<(std::ops::Range<usize>, &str)> = Vec::new();
        let mut chars = 0;
        for span in spans {
            let bold = all_bold || span.bold;
            let family = if span.code {
                FontFamily::Monospace
            } else if bold && self.has_bold {
                FontFamily::Name(BOLD_FAMILY.into())
            } else {
                FontFamily::Proportional
            };
            let color = if span.link.is_some() {
                look.link
            } else if bold {
                look.strong
            } else {
                look.text
            };
            let font = FontId::new(if span.code { size * 0.92 } else { size }, family);
            let format = TextFormat {
                italics: span.italic,
                background: if span.code {
                    look.code_bg
                } else {
                    Color32::TRANSPARENT
                },
                strikethrough: if span.strike {
                    Stroke::new(1.0_f32, color)
                } else {
                    Stroke::NONE
                },
                underline: if span.link.is_some() {
                    Stroke::new(1.0_f32, color)
                } else {
                    Stroke::NONE
                },
                ..ui.fonts(|f| spaced(f, &font, color))
            };
            let n = span.text.chars().count();
            if let Some(url) = span.link.as_deref() {
                links.push((chars..chars + n, url));
            }
            chars += n;
            job.append(&span.text, 0.0, format);
        }
        // Laid out here: a Label in a horizontal layout (a Grid cell)
        // would drop the wrap width and stretch the cell to one line.
        let galley = ui.fonts(|f| f.layout_job(job));
        let label = egui::Label::new(galley)
            .selectable(false)
            .sense(if links.is_empty() {
                Sense::hover()
            } else {
                Sense::click()
            });
        let (pos, galley, resp) = label.layout_in_ui(ui);
        #[cfg(test)]
        {
            self.widest = self.widest.max(galley.size().x);
        }
        ui.painter().galley(pos, galley.clone(), look.text);
        if links.is_empty() {
            return;
        }
        let Some(pointer) = resp.hover_pos() else {
            return;
        };
        let local = pointer - pos;
        let on_text = galley
            .rows
            .iter()
            .any(|r| r.rect().contains(egui::pos2(local.x, local.y)));
        if !on_text {
            return;
        }
        let at = galley.cursor_from_pos(local).index;
        let Some((_, url)) = links.iter().find(|(r, _)| r.contains(&at)) else {
            return;
        };
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            self.clicked = Some(url.to_string());
        }
        resp.on_hover_text(*url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Span {
        Span {
            text: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn inline_styles() {
        let blocks = parse("a **b** *c* ~~d~~ `e` [f](https://x)");
        let Block::Paragraph(spans) = &blocks[0] else {
            panic!("{blocks:?}");
        };
        let styled: Vec<_> = spans
            .iter()
            .map(|s| (s.text.as_str(), s.bold, s.italic, s.strike, s.code))
            .collect();
        assert_eq!(
            styled,
            vec![
                ("a ", false, false, false, false),
                ("b", true, false, false, false),
                (" ", false, false, false, false),
                ("c", false, true, false, false),
                (" ", false, false, false, false),
                ("d", false, false, true, false),
                (" ", false, false, false, false),
                ("e", false, false, false, true),
                (" ", false, false, false, false),
                ("f", false, false, false, false),
            ]
        );
        assert_eq!(spans.last().unwrap().link.as_deref(), Some("https://x"));
    }

    #[test]
    fn blocks_and_nesting() {
        let md = "# 제목\n\n## 둘\n\n- a\n- b\n  1. x\n  2. y\n\n> 인용\n\n```\ncode\n```\n\n---\n\n- [x] done\n- [ ] todo\n";
        let blocks = parse(md);
        assert_eq!(blocks[0], Block::Heading(1, vec![plain("제목")]));
        assert_eq!(blocks[1], Block::Heading(2, vec![plain("둘")]));
        let Block::List { start: None, items } = &blocks[2] else {
            panic!("{:?}", blocks[2]);
        };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].blocks, vec![Block::Paragraph(vec![plain("a")])]);
        let Block::List {
            start: Some(1),
            items: inner,
        } = &items[1].blocks[1]
        else {
            panic!("{:?}", items[1]);
        };
        assert_eq!(inner.len(), 2);
        assert_eq!(
            blocks[3],
            Block::Quote(vec![Block::Paragraph(vec![plain("인용")])])
        );
        assert_eq!(blocks[4], Block::Code("code".into()));
        assert_eq!(blocks[5], Block::Rule);
        let Block::List { items, .. } = &blocks[6] else {
            panic!("{:?}", blocks[6]);
        };
        assert_eq!(items[0].task, Some(true));
        assert_eq!(items[1].task, Some(false));
    }

    #[test]
    fn tables() {
        let blocks = parse("| 이름 | 값 |\n|---|---|\n| 가 | 1 |\n| 나 | **2** |\n");
        let Block::Table { head, rows } = &blocks[0] else {
            panic!("{blocks:?}");
        };
        assert_eq!(head, &vec![vec![plain("이름")], vec![plain("값")]]);
        assert_eq!(rows.len(), 2);
        assert!(rows[1][1][0].bold);
    }

    #[test]
    fn images_become_alt_text() {
        let blocks = parse("a ![CI](https://x/b.svg) [![배지](b.png)](https://y) ![](c.png)");
        let Block::Paragraph(spans) = &blocks[0] else {
            panic!("{blocks:?}");
        };
        let text: String = spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(text, "a [이미지: CI] [이미지: 배지] [이미지]");
        let linked = spans.iter().find(|s| s.text == "[이미지: 배지]").unwrap();
        assert_eq!(linked.link.as_deref(), Some("https://y"));
        // Image syntax in code stays as written.
        assert_eq!(
            parse("```\n![x](y.png)\n```"),
            vec![Block::Code("![x](y.png)".into())]
        );
    }

    #[test]
    fn breaks_and_html() {
        let blocks = parse("a\nb  \nc\n\n<div>x</div>\n");
        assert_eq!(blocks[0], Block::Paragraph(vec![plain("a b\nc")]));
        assert_eq!(blocks[1], Block::Code("<div>x</div>".into()));
    }

    #[test]
    fn comments_hidden_and_br_breaks() {
        assert_eq!(
            parse("앞 <!-- 안 --> 뒤"),
            vec![Block::Paragraph(vec![plain("앞  뒤")])]
        );
        assert_eq!(
            parse("앞 <!-- 여러\n줄 --> 뒤"),
            vec![Block::Paragraph(vec![plain("앞  뒤")])]
        );
        assert_eq!(
            parse("<!--\n블록\n주석\n-->\n\n본문"),
            vec![Block::Paragraph(vec![plain("본문")])]
        );
        assert_eq!(
            parse("<div>x</div><!-- c -->\n"),
            vec![Block::Code("<div>x</div>".into())]
        );
        assert_eq!(
            parse("a<br>b<BR/>c"),
            vec![Block::Paragraph(vec![plain("a\nb\nc")])]
        );
        assert_eq!(without_comments("a<!-- x"), "a");
    }

    #[test]
    fn headings_get_clearly_bigger() {
        let sizes: Vec<f32> = (1..=6).map(heading_scale).collect();
        assert!(sizes.windows(2).take(4).all(|w| w[0] - w[1] > 0.1));
    }

    /// Tables in sibling list items get their own ids (numbered across
    /// the document); a long cell draws without trouble.
    #[test]
    fn nested_tables_and_long_cells() {
        let ctx = egui::Context::default();
        let long = "가나다 ".repeat(60);
        let md = format!(
            "- | a |\n  |---|\n  | 1 |\n- | b |\n  |---|\n  | 2 |\n\n| 설명 | 값 |\n|---|---|\n| {long} | 끝 |\n"
        );
        let blocks = parse(&md);
        let look = Look {
            text: Color32::BLACK,
            strong: Color32::BLACK,
            weak: Color32::GRAY,
            link: Color32::BLUE,
            code_bg: Color32::LIGHT_GRAY,
            body: 13.0,
        };
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 800.0),
            )),
            ..Default::default()
        };
        let mut drawn = 0;
        let mut widest = 0.0;
        for _ in 0..2 {
            let _ = ctx.run(input(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut d = Draw {
                        look: &look,
                        has_bold: false,
                        clicked: None,
                        tables: 0,
                        widest: 0.0,
                    };
                    d.blocks(ui, &blocks);
                    drawn = d.tables;
                    widest = d.widest;
                });
            });
        }
        assert_eq!(drawn, 3);
        // The long cell wraps at its share of the 600-point window (E2E
        // retest R6: it stayed one line and pushed column 2 out).
        assert!(widest < 300.0, "{widest}");
    }

    /// Drawing runs without the bold family (tests) and reports nothing
    /// without a click.
    #[test]
    fn draws_without_bold_font() {
        let ctx = egui::Context::default();
        let blocks = parse("# t\n\n**b** [l](https://x)\n\n| a |\n|---|\n| 1 |\n\n- [x] t\n");
        let look = Look {
            text: Color32::BLACK,
            strong: Color32::BLACK,
            weak: Color32::GRAY,
            link: Color32::BLUE,
            code_bg: Color32::LIGHT_GRAY,
            body: 13.0,
        };
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert_eq!(show(ui, &blocks, &look), None);
                });
            });
        }
    }
}
