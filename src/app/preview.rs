//! `F3` preview windows (M3): one OS window per file (egui immediate
//! viewport) showing text or an image. `Esc` or the window's close button
//! closes it. The file is read on a background thread
//! ([`crate::filesystem::preview`]); this module only shows it.
//!
//! Markdown and HTML files open rendered (headings, lists, tables, code,
//! links), JSON files as a tree; `M` switches to the source text and back.
//!
//! Text is drawn row by row (only the rows on screen), so a 10 MB log
//! scrolls as fast as a short file. Wrapping splits lines into rows by
//! glyph width, recomputed when the window width changes.

use std::collections::HashMap;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

use eframe::egui::emath::GuiRounding;
use eframe::egui::epaint::Fonts;
use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{self, Color32, FontId, Key, Modifiers, RichText, ScrollArea, Sense, Vec2};

use super::glyphs::{self, Glyph};
use super::theme::Palette;
use super::{html, json, markdown};
use crate::filesystem::preview::{self as file_preview, Content, Image, Text};
use crate::filesystem::{format, name};

/// Largest image texture side, even where the GPU allows more (an 8K
/// RGBA texture is already 256 MB).
pub const MAX_IMAGE_SIDE: usize = 8192;
const ZOOM_RANGE: (f32, f32) = (0.05, 16.0);
const ZOOM_STEP: f32 = 1.25;
/// Space on both sides of the line numbers.
const GUTTER_PAD: f32 = 8.0;
/// A tab is drawn as this many spaces.
const TAB: &str = "    ";
/// Larger Markdown files open as source text: the renderer lays out the
/// whole document every frame.
const MAX_RENDERED_MARKDOWN: usize = 1024 * 1024;
const MARKDOWN_EXTENSIONS: &[&str] = &["md", "markdown", "mdown", "mkd", "mkdn"];
const HTML_EXTENSIONS: &[&str] = &["html", "htm"];
const JSON_EXTENSIONS: &[&str] = &["json", "geojson"];

/// Text size of the preview: a little larger than the app's lists (13),
/// it is for reading.
pub const TEXT_SIZE: f32 = 14.0;
/// Row height as a multiple of the font's own.
const LINE_SCALE: f32 = 1.15;
/// Added after every character, in points.
const LETTER_SPACING: f32 = 0.25;

/// Row height of preview text in `font`, in whole pixels (rows are placed
/// by multiplying it).
pub fn row_height(fonts: &Fonts, font: &FontId) -> f32 {
    let ppp = fonts.pixels_per_point();
    // `round_ui`: egui rounds sizes to 1/32 point, off by a little from
    // whole pixels at 125%; over many rows that would add up.
    ((fonts.row_height(font) * LINE_SCALE * ppp).ceil() / ppp).round_ui()
}

/// Preview text in `font` with the preview's line and letter spacing.
pub fn spaced(fonts: &Fonts, font: &FontId, color: Color32) -> TextFormat {
    TextFormat {
        extra_letter_spacing: LETTER_SPACING,
        line_height: Some(row_height(fonts, font)),
        ..TextFormat::simple(font.clone(), color)
    }
}

/// How far `c` moves the next character in a [`spaced`] row. egui rounds
/// the position to whole pixels after every character, so the sum of the
/// plain widths would drift from the drawn row, by up to half a pixel per
/// character.
fn char_step(fonts: &Fonts, font: &FontId, c: char) -> f32 {
    let ppp = fonts.pixels_per_point();
    ((fonts.glyph_width(font, c) + LETTER_SPACING) * ppp).round() / ppp
}

/// Text files with a view of their own, by extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Markdown,
    Html,
    Json,
}

impl Format {
    fn of(path: &Path) -> Option<Self> {
        let e = path.extension()?.to_str()?;
        [
            (Self::Markdown, MARKDOWN_EXTENSIONS),
            (Self::Html, HTML_EXTENSIONS),
            (Self::Json, JSON_EXTENSIONS),
        ]
        .into_iter()
        .find(|(_, list)| list.iter().any(|x| x.eq_ignore_ascii_case(e)))
        .map(|(format, _)| format)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown",
            Self::Html => "HTML",
            Self::Json => "JSON",
        }
    }

    /// What its view is called.
    fn view(self) -> &'static str {
        match self {
            Self::Markdown | Self::Html => "서식",
            Self::Json => "트리",
        }
    }

    /// Reads `text`, or says why only the source can be shown.
    fn read(self, text: &str, truncated: bool) -> Result<Rich, String> {
        match self {
            Self::Markdown if text.len() > MAX_RENDERED_MARKDOWN => Err("1 MB 초과".into()),
            Self::Markdown => Ok(Rich::Blocks(markdown::parse(text))),
            Self::Html => match html::parse(text) {
                Ok(blocks) => Ok(Rich::Blocks(blocks)),
                Err(html::Unreadable::Empty) => Err("표시할 본문 없음".into()),
                Err(html::Unreadable::TooLarge) => Err("본문 1 MB 초과".into()),
            },
            Self::Json if truncated => Err("10 MB 초과".into()),
            Self::Json => match json::parse(text) {
                Ok(tree) => Ok(Rich::Tree(tree)),
                Err(json::ParseError::TooMany) => Err("항목이 너무 많음".into()),
                Err(json::ParseError::Syntax(at)) => {
                    let before = &text.as_bytes()[..at];
                    let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
                    Err(format!("{line}줄에서 형식 오류"))
                }
            },
        }
    }
}

/// A file read for its own view (drawn every frame).
enum Rich {
    Blocks(Vec<markdown::Block>),
    Tree(json::Tree),
}

/// Links a rendered file may open (in the browser). Others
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
    pub fn from_content(content: Content, path: &Path) -> Self {
        match content {
            Content::Text(t) => Loaded::Text(TextDoc::new(t, path)),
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
    /// A file with its own view: the view, or why there is only source.
    format: Option<(Format, Result<Rich, String>)>,
}

impl TextDoc {
    pub fn new(t: Text, path: &Path) -> Self {
        let text = normalize(&t.text);
        let lines = line_ranges(&text);
        let format = Format::of(path).map(|f| (f, f.read(&text, t.truncated)));
        Self {
            text,
            lines,
            encoding: t.encoding,
            truncated: t.truncated,
            size: t.size,
            format,
        }
    }

    /// Whether `M` can switch views.
    fn has_view(&self) -> bool {
        matches!(self.format, Some((_, Ok(_))))
    }

    /// The number of the source line that starts at byte `at`: none for
    /// the further rows of a wrapped line.
    fn line_number(&self, at: usize) -> Option<usize> {
        let line = self.lines.binary_search_by_key(&at, |l| l.start);
        line.ok().map(|i| i + 1)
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
    /// Rows for wrapping, and the width and pixels per point they were
    /// made for (characters step in whole pixels, see [`char_step`]).
    wrapped: Option<(f32, f32, Vec<Range<usize>>)>,
    find: Option<FindBar>,
    fit: bool,
    zoom: f32,
    zoom_cmd: Option<Zoom>,
    /// Show the file's own view, if it has one (`M` toggles).
    rich: bool,
    /// Line numbers beside source text (`L`). The app keeps the setting.
    pub line_numbers: bool,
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
            rich: true,
            line_numbers: false,
        }
    }

    /// Shown in the file's own view now, not as source.
    fn rendered(&self) -> bool {
        self.rich && matches!(&self.state, State::Text(d) if d.has_view())
    }

    /// The job's result. Images become a texture here (UI thread).
    pub fn set_loaded(&mut self, ctx: &egui::Context, result: io::Result<Loaded>) {
        self.state = match result {
            Ok(Loaded::Text(doc)) => State::Text(doc),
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
                self.rich = false;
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
            if is_text && i.consume_key(Modifiers::NONE, Key::L) {
                self.line_numbers = !self.line_numbers;
            }
            if is_text && i.consume_key(Modifiers::NONE, Key::M) {
                self.rich = !self.rich;
                if self.rendered() {
                    self.find = None;
                }
            }
            if let Some(tree) = self.tree() {
                let acts = [
                    (Key::ArrowUp, json::Act::Up),
                    (Key::ArrowDown, json::Act::Down),
                    (Key::ArrowRight, json::Act::In),
                    (Key::ArrowLeft, json::Act::Out),
                    (Key::PageUp, json::Act::PageUp),
                    (Key::PageDown, json::Act::PageDown),
                    (Key::Home, json::Act::First),
                    (Key::End, json::Act::Last),
                    (Key::Enter, json::Act::Toggle),
                    (Key::Space, json::Act::Toggle),
                    (Key::Plus, json::Act::UnfoldAll),
                    (Key::Equals, json::Act::UnfoldAll),
                    (Key::Minus, json::Act::FoldAll),
                ];
                for (key, act) in acts {
                    // Several presses can arrive in one slow frame.
                    for _ in 0..i.count_and_consume_key(Modifiers::NONE, key) {
                        tree.act(act);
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

    /// The JSON tree, while it is shown.
    fn tree(&mut self) -> Option<&mut json::Tree> {
        match &mut self.state {
            State::Text(TextDoc {
                format: Some((_, Ok(Rich::Tree(tree)))),
                ..
            }) if self.rich => Some(tree),
            _ => None,
        }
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
                    self.rich_view(ui, pal);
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
                match &d.format {
                    Some((f, Ok(_))) => {
                        let shown = if self.rich { f.view() } else { "원문" };
                        s += &format!(" · {} {shown}", f.name());
                    }
                    Some((f, Err(why))) => s += &format!(" · {} ({why}: 원문만)", f.name()),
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
        let State::Text(doc) = &mut self.state else {
            return;
        };
        ui.horizontal(|ui| {
            if let Some((format, Ok(rich))) = &mut doc.format {
                let label = format!("{} 보기 (M)", format.view());
                if ui.checkbox(&mut self.rich, label).changed() && self.rich {
                    self.find = None;
                }
                if self.rich {
                    if let Rich::Tree(tree) = rich {
                        ui.separator();
                        if ui.button("모두 펼치기 (+)").clicked() {
                            tree.act(json::Act::UnfoldAll);
                        }
                        if ui.button("모두 접기 (-)").clicked() {
                            tree.act(json::Act::FoldAll);
                        }
                    }
                    return;
                }
            }
            ui.checkbox(&mut self.wrap, "줄바꿈 (W)");
            ui.checkbox(&mut self.line_numbers, "줄 번호 (L)");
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
            if glyphs::button(ui, Glyph::Up, pal)
                .on_hover_text("이전 (Shift+Enter)")
                .clicked()
            {
                step = Some(next_from(bar, false));
            }
            if glyphs::button(ui, Glyph::Down, pal)
                .on_hover_text("다음 (Enter)")
                .clicked()
            {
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
        let font = FontId::monospace(TEXT_SIZE);
        let (row_height, plain, digit) = ui.fonts(|f| {
            let plain = spaced(f, &font, pal.text_fg);
            let digit = char_step(f, &font, '0');
            (row_height(f, &font), plain, digit)
        });
        // Column of the line numbers, at least three digits wide.
        let gutter = if self.line_numbers {
            let digits = doc.lines.len().to_string().len().max(3);
            (digits as f32 * digit + 2.0 * GUTTER_PAD).ceil()
        } else {
            0.0
        };
        let rows: &[Range<usize>] = if self.wrap {
            // Leave room for the scroll bar.
            let width = (ui.available_width() - 16.0 - gutter).max(40.0);
            let ppp = ui.pixels_per_point();
            let stale = self
                .wrapped
                .as_ref()
                .is_none_or(|(w, p, _)| (w - width).abs() > 0.5 || *p != ppp);
            if stale {
                let rows = ui.fonts(|f| wrapped_rows(f, &font, doc, width));
                self.wrapped = Some((width, ppp, rows));
            }
            &self.wrapped.as_ref().expect("just set").2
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
        let view = ui.available_rect_before_wrap();
        area.show_rows(ui, row_height, rows.len(), |ui, range| {
            // The scroll area lets its content draw a little outside
            // `view`, over the lines above and below it.
            ui.set_clip_rect(ui.clip_rect().intersect(view));
            let top = ui.max_rect().top();
            let first = range.start;
            let margin = egui::Margin {
                left: gutter as i8,
                ..Default::default()
            };
            egui::Frame::new().inner_margin(margin).show(ui, |ui| {
                for r in range.clone() {
                    let row = rows[r].clone();
                    let job = row_job(&doc.text, row, hit.as_ref(), &plain, pal.selected_bg);
                    ui.add(egui::Label::new(job).extend());
                }
            });
            if gutter == 0.0 {
                return;
            }
            // Over the text, at the window's edge: the numbers stay when
            // long lines scroll sideways.
            let clip = ui.clip_rect();
            let right = view.left() + gutter;
            let column = clip.with_max_x(right - GUTTER_PAD * 0.5);
            ui.painter().rect_filled(column, 0.0, pal.band_bg);
            let gap = clip.with_min_x(column.right()).with_max_x(right);
            ui.painter().rect_filled(gap, 0.0, pal.list_bg);
            for r in range {
                let Some(number) = doc.line_number(rows[r].start) else {
                    continue;
                };
                let format = TextFormat {
                    color: pal.weak_fg,
                    ..plain.clone()
                };
                let job = LayoutJob::single_section(number.to_string(), format);
                let galley = ui.fonts(|f| f.layout_job(job));
                let x = column.right() - GUTTER_PAD - galley.size().x;
                let y = top + (r - first) as f32 * row_height;
                ui.painter().galley(egui::pos2(x, y), galley, pal.weak_fg);
            }
        });
    }

    /// The file's own view. In rendered text only web links open (see
    /// [`is_web_link`]).
    fn rich_view(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let State::Text(doc) = &mut self.state else {
            return;
        };
        let blocks = match &mut doc.format {
            Some((_, Ok(Rich::Blocks(blocks)))) => blocks,
            Some((_, Ok(Rich::Tree(tree)))) => {
                return json::show(ui, self.id, &doc.text, tree, pal);
            }
            _ => return,
        };
        let visuals = ui.visuals();
        let look = markdown::Look {
            text: pal.text_fg,
            strong: visuals.strong_text_color(),
            weak: pal.weak_fg,
            link: visuals.hyperlink_color,
            code_bg: visuals.code_bg_color,
            body: TEXT_SIZE,
        };
        let mut clicked = None;
        ScrollArea::vertical()
            .id_salt(("preview-markdown", self.id))
            .auto_shrink(false)
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        clicked = markdown::show(ui, blocks, &look);
                    });
            });
        if let Some(url) = clicked.filter(|u| is_web_link(u)) {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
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
    let measure = |c| char_step(fonts, font, c);
    let ascii: Vec<f32> = (0..128u8).map(|b| measure(b as char)).collect();
    let mut other: HashMap<char, f32> = HashMap::new();
    wrap_rows(&doc.text, &doc.lines, width, |c| {
        if c.is_ascii() {
            ascii[c as usize]
        } else {
            *other.entry(c).or_insert_with(|| measure(c))
        }
    })
}

/// One row as text, with the part inside `hit` on a highlight.
fn row_job(
    text: &str,
    row: Range<usize>,
    hit: Option<&Range<usize>>,
    plain: &TextFormat,
    hit_bg: Color32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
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
            put(row.start..h.start, plain);
            put(h.clone(), &marked);
            put(h.end..row.end, plain);
        }
        None => put(row, plain),
    }
    if job.is_empty() {
        // An empty line still takes a row.
        job.append(" ", 0.0, plain.clone());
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
    fn formats_by_name() {
        for (name, format) in [
            ("README.md", Some(Format::Markdown)),
            ("notes.MarkDown", Some(Format::Markdown)),
            ("a.HTML", Some(Format::Html)),
            ("a.htm", Some(Format::Html)),
            ("a.Json", Some(Format::Json)),
            ("md", None),
            ("json", None),
            ("a.txt", None),
        ] {
            assert_eq!(Format::of(Path::new(name)), format, "{name}");
        }
    }

    fn text(s: &str, name: &str) -> Loaded {
        let text = Text {
            text: s.into(),
            encoding: "UTF-8",
            truncated: false,
            size: s.len() as u64,
        };
        Loaded::from_content(Content::Text(text), Path::new(name))
    }

    /// A window showing `s` as the file `name`.
    fn window(ctx: &egui::Context, s: &str, name: &str) -> PreviewWindow {
        let mut w = PreviewWindow::new(1, PathBuf::from(name));
        w.set_loaded(ctx, Ok(text(s, name)));
        w
    }

    fn frame(ctx: &egui::Context, w: &mut PreviewWindow, keys: &[(Key, Modifiers)]) {
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let events = keys.iter().map(|&(key, modifiers)| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
        let input = egui::RawInput {
            events: events.collect(),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            w.keys(ctx);
            egui::CentralPanel::default().show(ctx, |ui| w.body(ui, &pal));
        });
    }

    /// A Markdown file opens rendered, `M` goes to the source and back,
    /// and `Cmd/Ctrl+F` switches to the source to search it.
    #[test]
    fn markdown_opens_rendered_and_toggles() {
        let ctx = egui::Context::default();
        let md = "# 제목\n\n- a\n- b\n\n| x | y |\n|---|---|\n| 1 | 2 |\n\n```\ncode\n```\n[web](https://example.com) [local](other.md)\n";
        let mut w = PreviewWindow::new(1, PathBuf::from("/x/README.md"));
        frame(&ctx, &mut w, &[]);
        w.set_loaded(&ctx, Ok(text(md, "/x/README.md")));
        assert!(w.rendered());
        frame(&ctx, &mut w, &[]);
        assert!(w.status().contains("Markdown 서식"));
        frame(&ctx, &mut w, &[(Key::M, Modifiers::NONE)]);
        assert!(!w.rendered());
        assert!(w.status().contains("Markdown 원문"));
        frame(&ctx, &mut w, &[(Key::M, Modifiers::NONE)]);
        assert!(w.rendered());
        frame(&ctx, &mut w, &[(Key::F, Modifiers::COMMAND)]);
        assert!(!w.rendered(), "find shows the source");
        assert!(w.find.is_some());

        // Not Markdown: no other view.
        let mut t = window(&ctx, md, "/x/a.txt");
        assert!(!t.rendered());
        frame(&ctx, &mut t, &[(Key::M, Modifiers::NONE)]);
        assert!(!t.rendered());
        assert!(!t.status().contains("원문"));
    }

    /// Files that cannot have their view open as source and say why.
    #[test]
    fn source_only_files_say_why() {
        let ctx = egui::Context::default();
        let big = "x\n".repeat(MAX_RENDERED_MARKDOWN / 2 + 1);
        for (name, s, why) in [
            ("a.md", big.as_str(), "Markdown (1 MB 초과: 원문만)"),
            (
                "a.html",
                "<script>x</script>",
                "HTML (표시할 본문 없음: 원문만)",
            ),
            (
                "a.json",
                "{\n \"a\": 1,\n}",
                "JSON (3줄에서 형식 오류: 원문만)",
            ),
        ] {
            let mut w = window(&ctx, s, name);
            for _ in 0..2 {
                assert!(!w.rendered(), "{name}");
                assert!(w.status().ends_with(why), "{}", w.status());
                frame(&ctx, &mut w, &[(Key::M, Modifiers::NONE)]);
            }
        }
        // Cut at 10 MB: the rest of the JSON is missing.
        assert_eq!(Format::Json.read("[1", true).err().unwrap(), "10 MB 초과");
    }

    #[test]
    fn html_and_json_open_in_their_view() {
        let ctx = egui::Context::default();
        let html = "<h1>제목</h1><ul><li>a</ul><table><tr><td>1<td>2</table>";
        let mut w = window(&ctx, html, "a.html");
        frame(&ctx, &mut w, &[]);
        assert!(w.status().ends_with("HTML 서식"));

        let mut w = window(&ctx, "{\"a\": [1, 2], \"b\": {}}", "a.json");
        frame(&ctx, &mut w, &[]);
        assert!(w.status().ends_with("JSON 트리"));
        // The keys reach the tree (its own tests cover what they do).
        let before = format!("{:?}", w.tree().unwrap());
        frame(
            &ctx,
            &mut w,
            &[
                (Key::ArrowDown, Modifiers::NONE),
                (Key::ArrowLeft, Modifiers::NONE),
            ],
        );
        assert_ne!(format!("{:?}", w.tree().unwrap()), before);
        frame(&ctx, &mut w, &[(Key::M, Modifiers::NONE)]);
        assert!(w.tree().is_none(), "the source has no tree keys");
        assert!(w.status().ends_with("JSON 원문"));
    }

    /// `L` shows the numbers; a wrapped line has one on its first row.
    #[test]
    fn line_numbers() {
        let ctx = egui::Context::default();
        let mut w = window(&ctx, "ab\n\ncdef\n", "a.txt");
        assert!(!w.line_numbers, "off at first");
        frame(&ctx, &mut w, &[(Key::L, Modifiers::NONE)]);
        assert!(w.line_numbers);
        frame(&ctx, &mut w, &[(Key::W, Modifiers::NONE)]);

        let d = doc("ab\n\ncdef\n");
        let rows = wrap_rows(&d.text, &d.lines, 2.0, |_| 1.0);
        let numbers: Vec<_> = rows.iter().map(|r| d.line_number(r.start)).collect();
        assert_eq!(numbers, [Some(1), Some(2), Some(3), None]);
    }

    /// Rows are placed by multiplying the row height: a drawn row must be
    /// exactly that high, also on screens with fractional scaling.
    #[test]
    fn rows_are_as_high_as_planned() {
        for ppp in [1.0, 1.25, 1.5, 2.0] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(ppp);
            for _ in 0..2 {
                let _ = ctx.run(Default::default(), |ctx| {
                    let font = FontId::monospace(TEXT_SIZE);
                    ctx.fonts(|f| {
                        let format = spaced(f, &font, Color32::WHITE);
                        let job = row_job("한a", 0..4, None, &format, Color32::RED);
                        let drawn = f.layout_job(job).size().y;
                        let planned = row_height(f, &font);
                        assert!((drawn - planned).abs() < 0.01, "{ppp}: {drawn} {planned}");
                        assert!(planned > f.row_height(&font));
                    });
                });
            }
        }
    }

    /// A wrapped row as drawn is no wider than the width it was wrapped
    /// at, with this system's fonts (E2E T5: the last characters of long
    /// Hangul rows were cut off at 100%).
    #[test]
    fn wrapped_rows_fit_as_drawn() {
        let line = "한글 2 번째 줄입니다. 창 너비보다 긴 줄 value = 0123, WAVE To. ".repeat(12);
        let d = doc(&line);
        for ppp in [1.0, 1.25, 1.5, 2.0] {
            let ctx = egui::Context::default();
            crate::app::fonts::install(&ctx);
            ctx.set_pixels_per_point(ppp);
            for _ in 0..2 {
                let _ = ctx.run(Default::default(), |ctx| {
                    let font = FontId::monospace(TEXT_SIZE);
                    ctx.fonts(|f| {
                        let format = spaced(f, &font, Color32::WHITE);
                        for width in [300.0, 820.0, 930.0] {
                            for row in wrapped_rows(f, &font, &d, width) {
                                let job = row_job(&d.text, row, None, &format, Color32::RED);
                                let drawn = f.layout_job(job).size().x;
                                assert!(drawn <= width, "{ppp}: {drawn} > {width}");
                            }
                        }
                    });
                });
            }
        }
    }

    /// The number column covers all the scroll area draws on at its left
    /// (E2E T3: bits of the text showed beside it) and stays off the lines
    /// above and below the text (PR #86 retest).
    #[test]
    fn number_column_fills_the_view_only() {
        let ctx = egui::Context::default();
        let mut w = window(&ctx, "ab\ncd\n", "a.txt");
        w.line_numbers = true;
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| w.body(ui, &pal));
        });
        let column = out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.fill == pal.band_bg => Some((r.rect, s.clip_rect)),
            _ => None,
        });
        let (rect, clip) = column.expect("the column is drawn");
        assert!(rect.left() <= clip.left(), "{rect:?} {clip:?}");
        assert!(rect.top() <= clip.top() && rect.bottom() >= clip.bottom());
        let drawn = rect.intersect(clip);
        let lines: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::LineSegment { points, .. } if points[0].y == points[1].y => {
                    Some(points[0])
                }
                _ => None,
            })
            .collect();
        assert_eq!(lines.len(), 2, "above and below the text");
        for line in lines {
            assert!(drawn.left() >= line.x, "{drawn:?} {line:?}");
            assert!(!drawn.y_range().contains(line.y), "{drawn:?} {line:?}");
        }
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
        let text = Text {
            text: s.into(),
            encoding: "UTF-8",
            truncated: false,
            size: s.len() as u64,
        };
        TextDoc::new(text, Path::new("a.txt"))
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
        let plain = TextFormat::simple(FontId::monospace(12.0), Color32::WHITE);
        let red = Color32::RED;
        let t = "abcdef";
        let job = row_job(t, 0..4, Some(&(2..6)), &plain, red);
        assert_eq!(job.text, "abcd");
        assert_eq!(job.sections.len(), 2);
        assert_eq!(job.sections[1].byte_range, 2..4);
        assert_eq!(job.sections[1].format.background, Color32::RED);
        let job = row_job(t, 4..6, Some(&(0..2)), &plain, red);
        assert_eq!(job.sections.len(), 1);
        assert_eq!(row_job(t, 3..3, None, &plain, red).text, " ");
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
        let mut w = window(&ctx, "hello\nworld", "/d/a.txt");
        frame(&ctx, &mut w, &[]);
        assert!(!w.close);
        assert_eq!(w.status(), "UTF-8 · 2줄 · 11 B");
        frame(&ctx, &mut w, &[(Key::Escape, Modifiers::NONE)]);
        assert!(w.close);
    }
}
