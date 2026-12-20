//! `F3` preview windows (M3): one OS window per file (egui immediate
//! viewport) showing text or an image. `Esc` or the window's close button
//! closes it. The file is read on a background thread
//! ([`crate::filesystem::preview`]); this module only shows it.
//!
//! Markdown files (`.md`, `.markdown`) open rendered (headings, lists,
//! tables, code, links); `M` switches to the source text and back.
//!
//! Text is drawn row by row (only the rows on screen), so a 10 MB log
//! scrolls as fast as a short file. Wrapping splits lines into rows by
//! glyph width, recomputed when the window width changes.

use std::collections::HashMap;
use std::io;
use std::ops::Range;
use std::path::PathBuf;

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Color32, FontId, Key, Modifiers, RichText, ScrollArea, Sense, TextStyle, Vec2,
};

use super::theme::Palette;
use crate::filesystem::preview::{self as file_preview, Content, Image, Text};
use crate::filesystem::{format, name};

/// Largest image texture side, even where the GPU allows more (an 8K
/// RGBA texture is already 256 MB).
pub const MAX_IMAGE_SIDE: usize = 8192;
const ZOOM_RANGE: (f32, f32) = (0.05, 16.0);
const ZOOM_STEP: f32 = 1.25;
/// A tab is drawn as this many spaces.
const TAB: &str = "    ";
/// Larger Markdown files open as source text: the renderer lays out the
/// whole document every frame.
const MAX_RENDERED_MARKDOWN: usize = 1024 * 1024;
const MARKDOWN_EXTENSIONS: &[&str] = &["md", "markdown", "mdown", "mkd", "mkdn"];

/// Whether `path` is a Markdown file by its extension (case ignored).
pub fn is_markdown_name(path: &std::path::Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        MARKDOWN_EXTENSIONS
            .iter()
            .any(|m| m.eq_ignore_ascii_case(e))
    })
}

/// `md` with each image (`![alt](url)`, reference images too) replaced
/// by `[이미지: alt]` as plain text: the app has no image loaders (and
/// must not fetch web images), so egui would draw an error mark.
fn without_images(md: &str) -> String {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_DEFINITION_LIST
        | Options::ENABLE_MATH;
    let mut out = String::with_capacity(md.len());
    let mut copied = 0;
    // The outermost image: where it starts and its alt text so far.
    let mut image: Option<(Range<usize>, String)> = None;
    let mut depth = 0;
    for (event, range) in Parser::new_ext(md, options).into_offset_iter() {
        match event {
            Event::Start(Tag::Image { .. }) => {
                if depth == 0 {
                    image = Some((range, String::new()));
                }
                depth += 1;
            }
            Event::End(TagEnd::Image) => {
                depth -= 1;
                if depth > 0 {
                    continue;
                }
                let Some((range, alt)) = image.take() else {
                    continue;
                };
                if range.start < copied {
                    continue;
                }
                out.push_str(&md[copied..range.start]);
                // Backslash-escape punctuation so the alt text stays text.
                let mut escaped = String::new();
                for c in alt.trim().chars() {
                    if c.is_ascii_punctuation() {
                        escaped.push('\\');
                    }
                    escaped.push(c);
                }
                if escaped.is_empty() {
                    out.push_str("\\[이미지\\]");
                } else {
                    out.push_str(&format!("\\[이미지: {escaped}\\]"));
                }
                copied = range.end;
            }
            Event::Text(t) | Event::Code(t) if depth > 0 => {
                if let Some((_, alt)) = image.as_mut() {
                    alt.push_str(&t);
                }
            }
            _ => {}
        }
    }
    out.push_str(&md[copied..]);
    out
}

/// Links a rendered Markdown file may open (in the browser). Others
/// (relative paths, `file:`, other schemes) are dropped: a document must
/// not run local files.
fn is_web_link(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|p| lower.starts_with(p))
}

/// What the background job hands over.
pub enum Loaded {
    Text(TextDoc),
    Image(Image),
    Binary,
}

impl Loaded {
    /// Runs on the job thread: text is prepared there too.
    pub fn from_content(content: Content) -> Self {
        match content {
            Content::Text(t) => Loaded::Text(TextDoc::new(t)),
            Content::Image(i) => Loaded::Image(i),
            Content::Binary => Loaded::Binary,
        }
    }
}

/// Text ready to draw: line endings unified, tabs spaced out.
pub struct TextDoc {
    text: String,
    /// Byte ranges of the lines in `text`, without line endings.
    lines: Vec<Range<usize>>,
    encoding: &'static str,
    truncated: bool,
    size: u64,
}

impl TextDoc {
    pub fn new(t: Text) -> Self {
        let text = normalize(&t.text);
        let lines = line_ranges(&text);
        Self {
            text,
            lines,
            encoding: t.encoding,
            truncated: t.truncated,
            size: t.size,
        }
    }
}

/// `\r\n` and lone `\r` become `\n`; tabs become spaces.
fn normalize(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', TAB)
}

/// Lines of `s` split at `\n`. A final `\n` ends the last line (no empty
/// line after it); empty text is one empty line.
fn line_ranges(s: &str) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (i, b) in s.bytes().enumerate() {
        if b == b'\n' {
            lines.push(start..i);
            start = i + 1;
        }
    }
    if start < s.len() || lines.is_empty() {
        lines.push(start..s.len());
    }
    lines
}

/// Rows of `lines` no wider than `max_width` (at least one character per
/// row). An empty line is one empty row.
fn wrap_rows(
    text: &str,
    lines: &[Range<usize>],
    max_width: f32,
    mut width_of: impl FnMut(char) -> f32,
) -> Vec<Range<usize>> {
    let mut rows = Vec::with_capacity(lines.len());
    for line in lines {
        let mut start = line.start;
        let mut width = 0.0;
        for (i, c) in text[line.clone()].char_indices() {
            let at = line.start + i;
            let w = width_of(c);
            if width + w > max_width && at > start {
                rows.push(start..at);
                start = at;
                width = 0.0;
            }
            width += w;
        }
        rows.push(start..line.end);
    }
    rows
}

/// Byte offset of `query` in `text`, ASCII case ignored. Forward: the
/// first match at or after `from`, else from the top. Backward: the last
/// match before `from`, else from the end. Matches start and end on
/// character boundaries (the query is whole characters).
pub fn find(text: &str, query: &str, from: usize, forward: bool) -> Option<usize> {
    let (h, q) = (text.as_bytes(), query.as_bytes());
    if q.is_empty() || q.len() > h.len() {
        return None;
    }
    let last = h.len() - q.len();
    let from = from.min(last + 1);
    let hit = |&i: &usize| h[i..i + q.len()].eq_ignore_ascii_case(q);
    if forward {
        (from..=last).chain(0..from).find(hit)
    } else {
        (0..from).rev().chain((from..=last).rev()).find(hit)
    }
}

/// Index of the row holding byte `at` (rows sorted, covering the text).
fn row_of(rows: &[Range<usize>], at: usize) -> usize {
    rows.partition_point(|r| r.start <= at).saturating_sub(1)
}

/// Image command from the keys or the toolbar.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Zoom {
    In,
    Out,
    Fit,
    Actual,
    /// `Cmd/Ctrl+wheel`: multiply.
    By(f32),
}

pub enum State {
    Loading,
    Text(TextDoc),
    Image {
        texture: egui::TextureHandle,
        width: u32,
        height: u32,
    },
    Binary,
    Failed(String),
}

struct FindBar {
    query: String,
    /// Give the field the keyboard next frame.
    focus: bool,
    /// Byte range of the current match.
    hit: Option<Range<usize>>,
    /// Scroll the match into view next frame.
    scroll: bool,
    not_found: bool,
}

pub struct PreviewWindow {
    /// Also the job generation of its load.
    pub id: u64,
    pub path: PathBuf,
    title: String,
    viewport: egui::ViewportId,
    pub state: State,
    /// Bring the window to the front next frame.
    pub focus: bool,
    /// Closed: the app drops it.
    pub close: bool,
    wrap: bool,
    /// Rows for wrapping and the width they were made for.
    wrapped: Option<(f32, Vec<Range<usize>>)>,
    find: Option<FindBar>,
    fit: bool,
    zoom: f32,
    zoom_cmd: Option<Zoom>,
    /// A Markdown file no larger than [`MAX_RENDERED_MARKDOWN`]: whether
    /// it is shown rendered (`M` toggles).
    markdown: Option<bool>,
    /// The text the renderer gets ([`without_images`]).
    md_source: String,
    /// A Markdown file over the limit: source text only.
    md_too_large: bool,
    md_cache: egui_commonmark::CommonMarkCache,
}

impl PreviewWindow {
    pub fn new(id: u64, path: PathBuf) -> Self {
        let file = path.file_name().map(name::display).unwrap_or_default();
        Self {
            id,
            title: format!("{file} — 미리보기"),
            viewport: egui::ViewportId::from_hash_of(("preview", id)),
            path,
            state: State::Loading,
            focus: false,
            close: false,
            wrap: false,
            wrapped: None,
            find: None,
            fit: true,
            zoom: 1.0,
            zoom_cmd: None,
            markdown: None,
            md_source: String::new(),
            md_too_large: false,
            md_cache: Default::default(),
        }
    }

    /// Shown rendered as Markdown now.
    fn rendered(&self) -> bool {
        self.markdown == Some(true) && matches!(self.state, State::Text(_))
    }

    /// The job's result. Images become a texture here (UI thread).
    pub fn set_loaded(&mut self, ctx: &egui::Context, result: io::Result<Loaded>) {
        self.state = match result {
            Ok(Loaded::Text(doc)) => {
                if is_markdown_name(&self.path) {
                    if doc.text.len() <= MAX_RENDERED_MARKDOWN {
                        self.md_source = without_images(&doc.text);
                        self.markdown = Some(true);
                    } else {
                        self.md_too_large = true;
                    }
                }
                State::Text(doc)
            }
            Ok(Loaded::Binary) => State::Binary,
            Ok(Loaded::Image(img)) => {
                let pixels = egui::ColorImage::from_rgba_unmultiplied(img.pixels_size, &img.rgba);
                let texture = ctx.load_texture(
                    format!("preview-{}", self.id),
                    pixels,
                    egui::TextureOptions::LINEAR,
                );
                State::Image {
                    texture,
                    width: img.width,
                    height: img.height,
                }
            }
            Err(e) if file_preview::is_image_name(&self.path) => {
                State::Failed(format!("이미지를 읽을 수 없습니다 ({e})"))
            }
            Err(e) => State::Failed(format!("파일을 읽을 수 없습니다 ({e})")),
        };
    }

    /// Draws the window (its own OS window where the backend has them).
    pub fn show(&mut self, ctx: &egui::Context, pal: &Palette) {
        if std::mem::take(&mut self.focus) {
            ctx.send_viewport_cmd_to(self.viewport, egui::ViewportCommand::Focus);
        }
        let builder = egui::ViewportBuilder::default()
            .with_title(&self.title)
            .with_inner_size([820.0, 620.0])
            .with_min_inner_size([320.0, 200.0]);
        let viewport = self.viewport;
        ctx.show_viewport_immediate(viewport, builder, |ctx, class| {
            if class == egui::ViewportClass::Embedded {
                // No multi-window support: an egui window, no keys (they
                // belong to the list behind it).
                let mut open = true;
                egui::Window::new(self.title.clone())
                    .id(egui::Id::new(("preview-embedded", self.id)))
                    .open(&mut open)
                    .default_size([640.0, 480.0])
                    .show(ctx, |ui| self.body(ui, pal));
                self.close |= !open;
                return;
            }
            if ctx.input(|i| i.viewport().close_requested()) {
                self.close = true;
            }
            self.keys(ctx);
            egui::CentralPanel::default()
                .frame(egui::Frame::central_panel(&ctx.style()).fill(pal.list_bg))
                .show(ctx, |ui| self.body(ui, pal));
        });
    }

    /// Window keys. A focused field (find) keeps its own keys.
    fn keys(&mut self, ctx: &egui::Context) {
        let is_text = matches!(self.state, State::Text(_));
        let typing = ctx.memory(|m| m.focused().is_some());
        ctx.input_mut(|i| {
            if is_text && i.consume_key(Modifiers::COMMAND, Key::F) {
                // Find works on the source text.
                if let Some(m) = self.markdown.as_mut() {
                    *m = false;
                }
                Self::open_find(&mut self.find);
            }
            if typing {
                return;
            }
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                if self.find.is_some() {
                    self.find = None;
                } else {
                    self.close = true;
                }
            }
            if is_text && i.consume_key(Modifiers::NONE, Key::W) {
                self.wrap = !self.wrap;
            }
            if is_text && i.consume_key(Modifiers::NONE, Key::M) {
                if let Some(m) = self.markdown.as_mut() {
                    *m = !*m;
                    if *m {
                        self.find = None;
                    }
                }
            }
            if matches!(self.state, State::Image { .. }) {
                let cmds = [
                    (Key::Plus, Zoom::In),
                    (Key::Equals, Zoom::In),
                    (Key::Minus, Zoom::Out),
                    (Key::Num0, Zoom::Fit),
                    (Key::Num1, Zoom::Actual),
                ];
                for (key, cmd) in cmds {
                    if i.consume_key(Modifiers::NONE, key) {
                        self.zoom_cmd = Some(cmd);
                    }
                }
                let z = i.zoom_delta();
                if z != 1.0 {
                    self.zoom_cmd = Some(Zoom::By(z));
                }
            }
        });
    }

    fn open_find(find: &mut Option<FindBar>) {
        let bar = find.get_or_insert_with(|| FindBar {
            query: String::new(),
            focus: true,
            hit: None,
            scroll: false,
            not_found: false,
        });
        bar.focus = true;
    }

    fn body(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let id = self.id;
        egui::TopBottomPanel::bottom(egui::Id::new(("preview-status", id))).show_inside(ui, |ui| {
            ui.label(RichText::new(self.status()).color(pal.weak_fg));
        });
        match &self.state {
            State::Text(_) => {
                egui::TopBottomPanel::top(egui::Id::new(("preview-tools", id)))
                    .show_inside(ui, |ui| self.text_tools(ui, pal));
                if self.rendered() {
                    self.markdown_view(ui);
                } else {
                    self.text_view(ui, pal);
                }
            }
            State::Image { .. } => {
                egui::TopBottomPanel::top(egui::Id::new(("preview-tools", id)))
                    .show_inside(ui, |ui| self.image_tools(ui));
                self.image_view(ui);
            }
            State::Loading => {
                ui.centered_and_justified(|ui| ui.spinner());
            }
            State::Binary => {
                ui.centered_and_justified(|ui| {
                    ui.label("미리볼 수 없는 파일입니다 (텍스트나 이미지가 아님)")
                });
            }
            State::Failed(msg) => {
                let msg = RichText::new(msg.as_str()).color(pal.error_fg);
                ui.centered_and_justified(|ui| ui.label(msg));
            }
        }
    }

    fn status(&self) -> String {
        match &self.state {
            State::Text(d) => {
                let encoding = match d.encoding {
                    "EUC-KR" => "CP949",
                    e => e,
                };
                let mut s = format!(
                    "{encoding} · {}줄 · {}",
                    d.lines.len(),
                    format::size(d.size, crate::platform::SIZE_UNIT_BASE)
                );
                if d.truncated {
                    s += " · 앞 10 MB만 표시";
                }
                match self.markdown {
                    Some(true) => s += " · Markdown 서식",
                    Some(false) => s += " · Markdown 원문",
                    None if self.md_too_large => s += " · Markdown (1 MB 초과: 원문만)",
                    None => {}
                }
                s
            }
            State::Image { width, height, .. } => {
                let mode = if self.fit { " (창 맞춤)" } else { "" };
                format!("{width} × {height}{mode}")
            }
            State::Loading => "읽는 중…".into(),
            State::Binary | State::Failed(_) => String::new(),
        }
    }

    fn text_tools(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let id = self.id;
        let State::Text(doc) = &self.state else {
            return;
        };
        ui.horizontal(|ui| {
            if let Some(m) = self.markdown.as_mut() {
                if ui.checkbox(m, "서식 보기 (M)").changed() && *m {
                    self.find = None;
                }
                if *m {
                    return;
                }
            }
            ui.checkbox(&mut self.wrap, "줄바꿈 (W)");
            let find_key = if cfg!(target_os = "macos") {
                "찾기 (Cmd+F)"
            } else {
                "찾기 (Ctrl+F)"
            };
            if self.find.is_none() && ui.button(find_key).clicked() {
                Self::open_find(&mut self.find);
            }
            let Some(bar) = self.find.as_mut() else {
                return;
            };
            ui.separator();
            let field = egui::TextEdit::singleline(&mut bar.query)
                .id_salt(("preview-find", id))
                .hint_text("찾을 문자열")
                .desired_width(220.0);
            let resp = ui.add(field);
            if std::mem::take(&mut bar.focus) {
                resp.request_focus();
            }
            let (enter, shift, esc) = ui.input(|i| {
                (
                    i.key_pressed(Key::Enter),
                    i.modifiers.shift,
                    i.key_pressed(Key::Escape),
                )
            });
            let mut step = None;
            if resp.changed() {
                // Typing: search again from the current match.
                let from = bar.hit.as_ref().map_or(0, |h| h.start);
                step = Some((from, true));
            }
            if resp.lost_focus() && enter {
                step = Some(next_from(bar, !shift));
                resp.request_focus();
            }
            if ui.button("▲").on_hover_text("이전 (Shift+Enter)").clicked() {
                step = Some(next_from(bar, false));
            }
            if ui.button("▼").on_hover_text("다음 (Enter)").clicked() {
                step = Some(next_from(bar, true));
            }
            if let Some((from, forward)) = step {
                let found = find(&doc.text, &bar.query, from, forward);
                bar.hit = found.map(|s| s..s + bar.query.len());
                bar.not_found = found.is_none() && !bar.query.is_empty();
                bar.scroll = found.is_some();
            }
            if bar.not_found {
                ui.label(RichText::new("없음").color(pal.error_fg));
            }
            // `×` (U+00D7): every UI font has it; `✕` showed as a box.
            let close = ui.button("×").on_hover_text("닫기 (Esc)").clicked();
            if close || (resp.lost_focus() && esc) {
                self.find = None;
            }
        });
    }

    fn text_view(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let id = self.id;
        let State::Text(doc) = &self.state else {
            return;
        };
        let font = TextStyle::Monospace.resolve(ui.style());
        let row_height = ui.fonts(|f| f.row_height(&font));
        let rows: &[Range<usize>] = if self.wrap {
            // Leave room for the scroll bar.
            let width = (ui.available_width() - 16.0).max(40.0);
            let stale = self
                .wrapped
                .as_ref()
                .is_none_or(|(w, _)| (w - width).abs() > 0.5);
            if stale {
                let rows = ui.fonts(|f| wrapped_rows(f, &font, doc, width));
                self.wrapped = Some((width, rows));
            }
            &self.wrapped.as_ref().expect("just set").1
        } else {
            &doc.lines
        };
        let hit = self.find.as_ref().and_then(|b| b.hit.clone());
        let mut scroll_to = None;
        if let Some(b) = self.find.as_mut() {
            if std::mem::take(&mut b.scroll) {
                scroll_to = b.hit.as_ref().map(|h| row_of(rows, h.start));
            }
        }
        let mut area = if self.wrap {
            ScrollArea::vertical()
        } else {
            ScrollArea::both()
        }
        .id_salt(("preview-text", id))
        .auto_shrink(false);
        if let Some(row) = scroll_to {
            // A third down from the top, like an editor's find.
            let top = row as f32 * row_height - ui.available_height() / 3.0;
            area = area.vertical_scroll_offset(top.max(0.0));
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        let colors = (pal.text_fg, pal.selected_bg);
        area.show_rows(ui, row_height, rows.len(), |ui, range| {
            for r in range {
                let job = row_job(&doc.text, rows[r].clone(), hit.as_ref(), &font, colors);
                ui.add(egui::Label::new(job).extend());
            }
        });
    }

    /// Rendered Markdown; only web links open (see [`is_web_link`]).
    fn markdown_view(&mut self, ui: &mut egui::Ui) {
        ScrollArea::vertical()
            .id_salt(("preview-markdown", self.id))
            .auto_shrink(false)
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        egui_commonmark::CommonMarkViewer::new().show(
                            ui,
                            &mut self.md_cache,
                            &self.md_source,
                        );
                    });
            });
        ui.ctx().output_mut(|o| {
            o.commands.retain(|c| match c {
                egui::OutputCommand::OpenUrl(u) => is_web_link(&u.url),
                _ => true,
            })
        });
    }

    fn image_tools(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.selectable_label(self.fit, "창 맞춤 (0)").clicked() {
                self.zoom_cmd = Some(Zoom::Fit);
            }
            if ui.button("100% (1)").clicked() {
                self.zoom_cmd = Some(Zoom::Actual);
            }
            if ui.button("−").on_hover_text("축소 (-)").clicked() {
                self.zoom_cmd = Some(Zoom::Out);
            }
            if ui.button("+").on_hover_text("확대 (+)").clicked() {
                self.zoom_cmd = Some(Zoom::In);
            }
            if !self.fit {
                ui.label(format!("{:.0}%", self.zoom * 100.0));
            }
        });
    }

    fn image_view(&mut self, ui: &mut egui::Ui) {
        let State::Image {
            texture,
            width,
            height,
        } = &self.state
        else {
            return;
        };
        // 100% = one image pixel per screen pixel.
        let ppp = ui.ctx().pixels_per_point();
        let natural = egui::vec2(*width as f32, *height as f32) / ppp;
        let avail = ui.available_size();
        let fit_scale = fit_scale(natural, avail);
        let current = if self.fit { fit_scale } else { self.zoom };
        if let Some(cmd) = self.zoom_cmd.take() {
            let (lo, hi) = ZOOM_RANGE;
            let zoom = match cmd {
                Zoom::In => Some(current * ZOOM_STEP),
                Zoom::Out => Some(current / ZOOM_STEP),
                Zoom::By(z) => Some(current * z),
                Zoom::Actual => Some(1.0),
                Zoom::Fit => None,
            };
            self.fit = zoom.is_none();
            if let Some(z) = zoom {
                self.zoom = z.clamp(lo, hi);
            }
        }
        let scale = if self.fit { fit_scale } else { self.zoom };
        let size = natural * scale;
        ScrollArea::both()
            .id_salt(("preview-image", self.id))
            .auto_shrink(false)
            .show(ui, |ui| {
                let (rect, _) = ui.allocate_exact_size(size.max(avail), Sense::hover());
                let at = egui::Rect::from_center_size(rect.center(), size);
                egui::Image::new(texture).paint_at(ui, at);
            });
    }
}

/// `Enter` / `Shift+Enter` in the find bar: where to search from.
fn next_from(bar: &FindBar, forward: bool) -> (usize, bool) {
    match (&bar.hit, forward) {
        (Some(h), true) => (h.start + 1, true),
        (Some(h), false) => (h.start, false),
        (None, _) => (0, forward),
    }
}

/// Wrapped rows of `doc` at `width`, measured with `font`. Glyph widths
/// are cached: the font lookup takes a lock per call.
fn wrapped_rows(
    fonts: &egui::epaint::Fonts,
    font: &FontId,
    doc: &TextDoc,
    width: f32,
) -> Vec<Range<usize>> {
    let ascii: Vec<f32> = (0..128u8)
        .map(|b| fonts.glyph_width(font, b as char))
        .collect();
    let mut other: HashMap<char, f32> = HashMap::new();
    wrap_rows(&doc.text, &doc.lines, width, |c| {
        if c.is_ascii() {
            ascii[c as usize]
        } else {
            *other.entry(c).or_insert_with(|| fonts.glyph_width(font, c))
        }
    })
}

/// One row as text, with the part inside `hit` on a highlight.
fn row_job(
    text: &str,
    row: Range<usize>,
    hit: Option<&Range<usize>>,
    font: &FontId,
    (fg, hit_bg): (Color32, Color32),
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let plain = TextFormat::simple(font.clone(), fg);
    let marked = TextFormat {
        background: hit_bg,
        ..plain.clone()
    };
    let mut put = |r: Range<usize>, format: &TextFormat| {
        if !r.is_empty() {
            job.append(&text[r], 0.0, format.clone());
        }
    };
    let inside = hit
        .map(|h| h.start.max(row.start)..h.end.min(row.end))
        .filter(|h| !h.is_empty());
    match inside {
        Some(h) => {
            put(row.start..h.start, &plain);
            put(h.clone(), &marked);
            put(h.end..row.end, &plain);
        }
        None => put(row, &plain),
    }
    if job.is_empty() {
        // An empty line still takes a row.
        job.append(" ", 0.0, plain);
    }
    job.wrap.max_width = f32::INFINITY;
    job
}

/// Scale that fits `natural` into `avail`, never above 100%.
fn fit_scale(natural: Vec2, avail: Vec2) -> f32 {
    (avail.x / natural.x).min(avail.y / natural.y).min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_names() {
        use std::path::Path;
        assert!(is_markdown_name(Path::new("README.md")));
        assert!(is_markdown_name(Path::new("notes.MarkDown")));
        assert!(!is_markdown_name(Path::new("md")));
        assert!(!is_markdown_name(Path::new("a.txt")));
    }

    fn text(s: &str) -> Loaded {
        Loaded::Text(TextDoc::new(Text {
            text: s.into(),
            encoding: "UTF-8",
            truncated: false,
            size: s.len() as u64,
        }))
    }

    /// A Markdown file opens rendered, `M` goes to the source and back,
    /// and `Cmd/Ctrl+F` switches to the source to search it.
    #[test]
    fn markdown_opens_rendered_and_toggles() {
        let ctx = egui::Context::default();
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let md = "# 제목\n\n- a\n- b\n\n| x | y |\n|---|---|\n| 1 | 2 |\n\n```\ncode\n```\n[web](https://example.com) [local](other.md)\n";
        let mut w = PreviewWindow::new(1, PathBuf::from("/x/README.md"));
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let frame = |w: &mut PreviewWindow, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                w.keys(ctx);
                egui::CentralPanel::default().show(ctx, |ui| w.body(ui, &pal));
            });
        };
        frame(&mut w, vec![]);
        w.set_loaded(&ctx, Ok(text(md)));
        assert!(w.rendered());
        frame(&mut w, vec![]);
        assert!(w.status().contains("Markdown 서식"));
        frame(&mut w, vec![key(Key::M, Modifiers::NONE)]);
        assert!(!w.rendered());
        frame(&mut w, vec![key(Key::M, Modifiers::NONE)]);
        assert!(w.rendered());
        frame(&mut w, vec![key(Key::F, Modifiers::COMMAND)]);
        assert!(!w.rendered(), "find shows the source");
        assert!(w.find.is_some());

        // Not Markdown: no toggle.
        let mut t = PreviewWindow::new(2, PathBuf::from("/x/a.txt"));
        t.set_loaded(&ctx, Ok(text(md)));
        assert!(!t.rendered());
        assert_eq!(t.markdown, None);
    }

    /// Past the limit a Markdown file opens as source text.
    #[test]
    fn large_markdown_opens_as_source() {
        let ctx = egui::Context::default();
        let mut w = PreviewWindow::new(1, PathBuf::from("big.md"));
        let big = "x".repeat(MAX_RENDERED_MARKDOWN + 1);
        w.set_loaded(&ctx, Ok(text(&big)));
        assert_eq!(w.markdown, None, "no way to turn rendering on");
        assert!(w.status().contains("1 MB 초과"));
    }

    #[test]
    fn images_become_alt_text() {
        assert_eq!(
            without_images("a ![CI](https://x/badge.svg) b"),
            "a \\[이미지: CI\\] b"
        );
        // A badge inside a link stays a link.
        assert_eq!(
            without_images("[![CI](b.svg)](https://x)"),
            "[\\[이미지: CI\\]](https://x)"
        );
        assert_eq!(without_images("![](a.png)"), "\\[이미지\\]");
        assert_eq!(
            without_images("![a*b][r]\n\n[r]: x.png"),
            "\\[이미지: a\\*b\\]\n\n[r]: x.png"
        );
        // Code is left alone.
        let code = "```\n![x](y.png)\n```\n";
        assert_eq!(without_images(code), code);
        assert_eq!(without_images("plain"), "plain");
    }

    #[test]
    fn only_web_links_open() {
        assert!(is_web_link("https://example.com"));
        assert!(is_web_link("HTTP://x"));
        assert!(is_web_link("mailto:a@b.c"));
        assert!(!is_web_link("other.md"));
        assert!(!is_web_link("file:///C:/Windows/System32/calc.exe"));
        assert!(!is_web_link("C:\\x.exe"));
        assert!(!is_web_link("#section"));
    }

    fn doc(s: &str) -> TextDoc {
        TextDoc::new(Text {
            text: s.into(),
            encoding: "UTF-8",
            truncated: false,
            size: s.len() as u64,
        })
    }

    fn texts<'a>(text: &'a str, rows: &[Range<usize>]) -> Vec<&'a str> {
        rows.iter().map(|r| &text[r.clone()]).collect()
    }

    #[test]
    fn line_endings_and_tabs() {
        let d = doc("a\r\nb\rc\n\td\n");
        assert_eq!(texts(&d.text, &d.lines), ["a", "b", "c", "    d"]);
        assert_eq!(doc("").lines, vec![0..0; 1]);
        assert_eq!(
            texts(&doc("x\n\ny").text, &doc("x\n\ny").lines),
            ["x", "", "y"]
        );
    }

    #[test]
    fn wrap_by_width() {
        // Every char 1 wide, Hangul 2 wide; rows at most 4 wide.
        let d = doc("abcdefghij\n\n한글한글x\nab");
        let width = |c: char| if c.is_ascii() { 1.0 } else { 2.0 };
        let rows = wrap_rows(&d.text, &d.lines, 4.0, width);
        assert_eq!(
            texts(&d.text, &rows),
            ["abcd", "efgh", "ij", "", "한글", "한글", "x", "ab"]
        );
        // Narrower than one char: still one char per row.
        let rows = wrap_rows(&d.text, &d.lines[2..3], 1.0, width);
        assert_eq!(texts(&d.text, &rows), ["한", "글", "한", "글", "x"]);
    }

    #[test]
    fn find_wraps_both_ways_ignoring_ascii_case() {
        let t = "Foo bar foo 한글 FOO";
        assert_eq!(find(t, "foo", 0, true), Some(0));
        assert_eq!(find(t, "foo", 1, true), Some(8));
        let last = t.rfind("FOO").unwrap();
        assert_eq!(find(t, "foo", 9, true), Some(last));
        assert_eq!(find(t, "foo", last + 1, true), Some(0), "wraps to top");
        assert_eq!(find(t, "foo", 8, false), Some(0));
        assert_eq!(find(t, "foo", 0, false), Some(last), "wraps to end");
        assert_eq!(find(t, "한글", 0, true), t.find("한글"));
        assert_eq!(find(t, "없음", 0, true), None);
        assert_eq!(find(t, "", 0, true), None);
        assert_eq!(find("ab", "abc", 0, true), None);
    }

    #[test]
    fn find_steps_through_matches() {
        let t = "aa aa aa";
        let mut bar = FindBar {
            query: "aa".into(),
            focus: false,
            hit: None,
            scroll: false,
            not_found: false,
        };
        let mut seen = Vec::new();
        for _ in 0..4 {
            let (from, fwd) = next_from(&bar, true);
            let s = find(t, &bar.query, from, fwd).unwrap();
            bar.hit = Some(s..s + 2);
            seen.push(s);
        }
        assert_eq!(seen, [0, 3, 6, 0]);
        let (from, fwd) = next_from(&bar, false);
        assert_eq!(find(t, "aa", from, fwd), Some(6));
    }

    #[test]
    fn row_of_byte() {
        let rows = [0..3, 4..4, 5..9, 9..12];
        assert_eq!(row_of(&rows, 0), 0);
        assert_eq!(row_of(&rows, 2), 0);
        assert_eq!(row_of(&rows, 5), 2);
        assert_eq!(row_of(&rows, 9), 3);
        assert_eq!(row_of(&rows, 11), 3);
    }

    #[test]
    fn row_highlight_is_cut_to_the_row() {
        let font = FontId::monospace(12.0);
        let colors = (Color32::WHITE, Color32::RED);
        let t = "abcdef";
        let job = row_job(t, 0..4, Some(&(2..6)), &font, colors);
        assert_eq!(job.text, "abcd");
        assert_eq!(job.sections.len(), 2);
        assert_eq!(job.sections[1].byte_range, 2..4);
        assert_eq!(job.sections[1].format.background, Color32::RED);
        let job = row_job(t, 4..6, Some(&(0..2)), &font, colors);
        assert_eq!(job.sections.len(), 1);
        assert_eq!(row_job(t, 3..3, None, &font, colors).text, " ");
    }

    #[test]
    fn fit_never_enlarges() {
        let small = egui::vec2(100.0, 50.0);
        assert_eq!(fit_scale(small, egui::vec2(800.0, 600.0)), 1.0);
        let big = egui::vec2(1600.0, 600.0);
        assert_eq!(fit_scale(big, egui::vec2(800.0, 600.0)), 0.5);
    }

    /// The window's keys and drawing in a headless frame: text loads,
    /// `Esc` closes. A headless context has no second window, so the
    /// frame calls what the window's own viewport runs.
    #[test]
    fn esc_closes_and_text_draws() {
        let ctx = egui::Context::default();
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let mut w = PreviewWindow::new(1, PathBuf::from("/d/a.txt"));
        let loaded = Loaded::from_content(Content::Text(Text {
            text: "hello\nworld".into(),
            encoding: "UTF-8",
            truncated: false,
            size: 11,
        }));
        w.set_loaded(&ctx, Ok(loaded));
        let frame = |w: &mut PreviewWindow, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                w.keys(ctx);
                egui::CentralPanel::default().show(ctx, |ui| w.body(ui, &pal));
            });
        };
        frame(&mut w, Vec::new());
        assert!(!w.close);
        assert_eq!(w.status(), "UTF-8 · 2줄 · 11 B");
        let esc = egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        frame(&mut w, vec![esc]);
        assert!(w.close);
    }
}
