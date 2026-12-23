//! `Alt+F7` / `Cmd/Ctrl+F` file search window: query fields, live results
//! (이름 | 폴더 | 크기 | 수정일) and a stop button. The walk is
//! `crate::filesystem::search`, run on a thread this window owns; the app
//! acts on what the window reports ([`Event`]).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use eframe::egui::{self, Align2, Color32, Key, Modifiers, Rect, Sense, TextStyle, Vec2};

use super::buttons;
use super::glyphs::{self, Glyph};
use super::path_bar;
use super::theme::Palette;
use crate::config::{SEARCH_HISTORY_MAX, SavedSearch, SearchKind};
use crate::filesystem::listing::Entry;
use crate::filesystem::search::{self, Compiled, Hit, KindFilter, Query, Summary};
use crate::filesystem::{format, name, path_input};
use crate::platform;

/// What the window asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Show this entry in the active pane (its folder, cursor on it).
    Go(PathBuf),
    /// `F3` on a result file.
    Preview(PathBuf),
    /// `F4` on a result file.
    External(PathBuf),
    /// The results as a list in a new tab of the active pane.
    Feed,
}

/// The query fields as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    pub root: String,
    pub name: String,
    pub name_regex: bool,
    pub name_case: bool,
    pub content: String,
    pub content_regex: bool,
    pub content_case: bool,
    pub subfolders: bool,
    /// Empty: no limit.
    pub depth: String,
    pub hidden: bool,
    pub kind: KindFilter,
    pub min_size: String,
    pub max_size: String,
    pub after: String,
    pub before: String,
}

impl Form {
    pub fn new(root: &Path, hidden: bool) -> Self {
        Self {
            root: name::display(root.as_os_str()),
            name: String::new(),
            name_regex: false,
            name_case: false,
            content: String::new(),
            content_regex: false,
            content_case: false,
            subfolders: true,
            depth: String::new(),
            hidden,
            kind: KindFilter::Any,
            min_size: String::new(),
            max_size: String::new(),
            after: String::new(),
            before: String::new(),
        }
    }

    /// The query, or what is wrong with a field. `root` is the start
    /// folder as typed (kept as given: the path field is the only source).
    pub fn query(&self, root: PathBuf) -> Result<Compiled, String> {
        let depth = if !self.subfolders {
            Some(0)
        } else if self.depth.trim().is_empty() {
            None
        } else {
            Some(
                self.depth
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| "깊이는 0 이상의 정수로 쓰세요".to_string())?,
            )
        };
        let size =
            |t: &str| search::parse_size(t).map_err(|_| format!("크기를 읽을 수 없습니다: {t}"));
        let day = |t: &str, next| {
            search::parse_day(t, next).map_err(|_| format!("날짜는 YYYY-MM-DD로 쓰세요: {t}"))
        };
        let q = Query {
            root,
            name: self.name.clone(),
            name_regex: self.name_regex,
            name_case: self.name_case,
            content: self.content.clone(),
            content_regex: self.content_regex,
            content_case: self.content_case,
            depth,
            hidden: self.hidden,
            kind: self.kind,
            min_size: size(&self.min_size)?,
            max_size: size(&self.max_size)?,
            after: day(&self.after, false)?,
            before: day(&self.before, true)?,
        };
        Compiled::new(q).map_err(|e| e.to_string())
    }

    /// Short text for the result tab: what was searched for.
    /// The fields to keep in the history (not the start folder).
    pub fn saved(&self) -> SavedSearch {
        SavedSearch {
            name: self.name.clone(),
            name_regex: self.name_regex,
            name_case: self.name_case,
            content: self.content.clone(),
            content_regex: self.content_regex,
            content_case: self.content_case,
            subfolders: self.subfolders,
            depth: self.depth.clone(),
            hidden: self.hidden,
            kind: match self.kind {
                KindFilter::Any => SearchKind::Any,
                KindFilter::Files => SearchKind::Files,
                KindFilter::Folders => SearchKind::Folders,
            },
            min_size: self.min_size.clone(),
            max_size: self.max_size.clone(),
            after: self.after.clone(),
            before: self.before.clone(),
        }
    }

    /// Fills the fields from a kept search; the start folder stays.
    pub fn load(&mut self, s: &SavedSearch) {
        let root = std::mem::take(&mut self.root);
        *self = Self {
            root,
            name: s.name.clone(),
            name_regex: s.name_regex,
            name_case: s.name_case,
            content: s.content.clone(),
            content_regex: s.content_regex,
            content_case: s.content_case,
            subfolders: s.subfolders,
            depth: s.depth.clone(),
            hidden: s.hidden,
            kind: match s.kind {
                SearchKind::Any => KindFilter::Any,
                SearchKind::Files => KindFilter::Files,
                SearchKind::Folders => KindFilter::Folders,
            },
            min_size: s.min_size.clone(),
            max_size: s.max_size.clone(),
            after: s.after.clone(),
            before: s.before.clone(),
        };
    }

    pub fn label(&self) -> String {
        match (self.name.trim(), self.content.is_empty()) {
            ("", true) => "*".into(),
            ("", false) => format!("\"{}\"", self.content),
            (n, true) => n.into(),
            (n, false) => format!("{n} \"{}\"", self.content),
        }
    }
}

/// The left `done` part (0 to 1) of `field`; at least a sliver, so a
/// search that just started shows it runs.
fn progress_bar(field: Rect, done: f32) -> Rect {
    let w = (field.width() * done.clamp(0.0, 1.0))
        .max(4.0)
        .min(field.width());
    Rect::from_min_size(field.min, Vec2::new(w, field.height()))
}

/// Puts `s` first in `history` (newest first), without a copy further
/// down, keeping at most [`SEARCH_HISTORY_MAX`].
pub fn remember(history: &mut Vec<SavedSearch>, s: SavedSearch) {
    history.retain(|h| *h != s);
    history.insert(0, s);
    history.truncate(SEARCH_HISTORY_MAX);
}

/// The modifier's name in hints.
const ALT: &str = if super::IS_MAC { "Option" } else { "Alt" };

/// One line of the history list: the name and contents searched, and
/// "+ 조건" when other fields were set too.
fn history_label(s: &SavedSearch) -> String {
    let mut text = match (s.name.trim(), s.content.is_empty()) {
        ("", true) => "(모든 이름)".to_string(),
        ("", false) => format!("내용 \"{}\"", s.content),
        (n, true) => n.to_string(),
        (n, false) => format!("{n} · 내용 \"{}\"", s.content),
    };
    let plain = SavedSearch {
        name: s.name.clone(),
        content: s.content.clone(),
        hidden: s.hidden,
        ..SavedSearch::default()
    };
    if *s != plain {
        text.push_str(" + 조건");
    }
    text
}

enum Msg {
    Event(search::Event),
    Done(Summary),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Idle,
    /// In this folder now.
    Running(PathBuf),
    Done(Summary),
    /// The query could not start.
    Error(String),
}

pub struct SearchWindow {
    pub form: Form,
    /// Root and label of the shown results (the search that made them).
    pub root: PathBuf,
    pub label: String,
    pub hits: Vec<Hit>,
    /// The start folder the window opened with and its field text: a
    /// field still starting with that text resolves from the real path
    /// (names that do not survive display conversion stay exact).
    anchor: (String, PathBuf),
    /// The folders of the start folder that were selected when the window
    /// was asked for, and whether to search in them alone.
    scope: Vec<OsString>,
    scoped: bool,
    pub cursor: Option<usize>,
    pub state: State,
    cancel: Option<Arc<AtomicBool>>,
    rx: Option<Receiver<Msg>>,
    pub close: bool,
    pub focus: bool,
    /// Put the keyboard in the name field (on open).
    focus_name: bool,
    /// Put it in the contents field (`Alt+T`).
    focus_content: bool,
    /// The fields were filled from the history: carets go after the text.
    carets_to_end: bool,
    /// The history list is open, with this line chosen.
    history_list: Option<usize>,
    scroll_to_cursor: bool,
    viewport: egui::ViewportId,
    /// About how much of the tree a running search looked at, 0 to 1.
    done: f32,
    /// Last searches, newest first (the app keeps them in the settings).
    pub history: Vec<SavedSearch>,
    /// `history` changed since the app last took it.
    pub history_changed: bool,
}

impl SearchWindow {
    pub fn new(root: &Path, hidden: bool, history: Vec<SavedSearch>) -> Self {
        Self {
            form: Form::new(root, hidden),
            history,
            history_changed: false,
            anchor: (name::display(root.as_os_str()), root.to_path_buf()),
            scope: Vec::new(),
            scoped: false,
            root: root.to_path_buf(),
            label: String::new(),
            hits: Vec::new(),
            cursor: None,
            state: State::Idle,
            cancel: None,
            rx: None,
            close: false,
            focus: true,
            scroll_to_cursor: false,
            focus_name: true,
            focus_content: false,
            carets_to_end: false,
            history_list: None,
            viewport: egui::ViewportId::from_hash_of("file-search"),
            done: 0.0,
        }
    }

    /// `folders` of `root` were selected when the search was asked for:
    /// the start folder becomes `root` and only they are searched. With
    /// none selected an earlier scope is dropped and the field stays.
    pub fn scope_to(&mut self, root: &Path, folders: Vec<OsString>) {
        // Another scope is another search: the next `Enter` must start it,
        // not open the result under the cursor.
        self.focus_name |= !folders.is_empty() || !self.scope.is_empty();
        self.scoped = !folders.is_empty();
        if self.scoped {
            self.anchor = (name::display(root.as_os_str()), root.to_path_buf());
            self.form.root = self.anchor.0.clone();
        }
        self.scope = folders;
    }

    pub fn running(&self) -> bool {
        matches!(self.state, State::Running(_))
    }

    /// Starts a search with the form's query (stopping one running).
    pub fn start(&mut self, ctx: &egui::Context) {
        self.stop();
        let (text, path) = &self.anchor;
        let root = path_input::expand_anchored(
            &self.form.root,
            Some((text, path)),
            path,
            super::home_dir().as_deref(),
            super::env_var,
        );
        if !root.is_dir() {
            self.state = State::Error("시작 폴더가 없거나 폴더가 아닙니다".into());
            return;
        }
        // The scope is named from the folder the window was asked in: it
        // does not carry over to another start folder.
        let within = if self.scoped && self.form.root == self.anchor.0 {
            self.scope.clone()
        } else {
            Vec::new()
        };
        let compiled = match self.form.query(root.clone()) {
            Ok(c) => c.within(within),
            Err(e) => {
                self.state = State::Error(e);
                return;
            }
        };
        remember(&mut self.history, self.form.saved());
        self.history_changed = true;
        self.root = root.clone();
        self.label = self.form.label();
        self.hits.clear();
        self.cursor = None;
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let flag = cancel.clone();
        let ctx = ctx.clone();
        let spawned = thread::Builder::new()
            .name("file-search".into())
            .spawn(move || {
                let summary = search::search(&compiled, &flag, |e| {
                    let _ = tx.send(Msg::Event(e));
                    ctx.request_repaint();
                });
                let _ = tx.send(Msg::Done(summary));
                ctx.request_repaint();
            });
        if spawned.is_err() {
            self.state = State::Error("검색을 시작하지 못했습니다".into());
            return;
        }
        self.cancel = Some(cancel);
        self.rx = Some(rx);
        self.state = State::Running(root);
        self.done = 0.0;
    }

    /// Asks a running search to stop; its last message ends it.
    pub fn stop(&mut self) {
        if let Some(c) = &self.cancel {
            c.store(true, Ordering::Relaxed);
        }
        // A new search must not take the old one's messages.
        if self.running() {
            self.rx = None;
            self.cancel = None;
            self.state = State::Done(Summary {
                cancelled: true,
                ..Summary::default()
            });
        }
    }

    /// Takes what the search thread sent since the last frame.
    pub fn poll(&mut self) {
        let Some(rx) = &self.rx else {
            return;
        };
        let mut done = None;
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Msg::Event(search::Event::Hit(h)) => self.hits.push(h),
                Msg::Event(search::Event::Folder { dir, done }) => {
                    self.state = State::Running(dir);
                    self.done = done;
                }
                Msg::Done(s) => done = Some(s),
            }
        }
        if let Some(s) = done {
            self.state = State::Done(s);
            self.rx = None;
            self.cancel = None;
        }
    }

    pub fn hit_path(&self, i: usize) -> Option<PathBuf> {
        self.hits.get(i).map(|h| self.root.join(&h.rel))
    }

    /// The results as list entries named by their path from the root.
    pub fn entries(&self) -> Vec<Entry> {
        self.hits
            .iter()
            .map(|h| Entry {
                name: h.rel.clone().into_os_string(),
                ..h.entry.clone()
            })
            .collect()
    }

    pub fn show(&mut self, ctx: &egui::Context, pal: &Palette) -> Option<Event> {
        self.poll();
        if std::mem::take(&mut self.focus) {
            ctx.send_viewport_cmd_to(self.viewport, egui::ViewportCommand::Focus);
        }
        let title = "파일 검색";
        let builder = egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([900.0, 640.0])
            .with_min_inner_size([600.0, 400.0]);
        let mut event = None;
        ctx.show_viewport_immediate(self.viewport, builder, |ctx, class| {
            if class == egui::ViewportClass::Embedded {
                let mut open = true;
                egui::Window::new(title)
                    .id(egui::Id::new("file-search-embedded"))
                    .open(&mut open)
                    .default_size([780.0, 540.0])
                    .show(ctx, |ui| event = self.body(ui, pal));
                self.close |= !open;
                return;
            }
            if ctx.input(|i| i.viewport().close_requested()) {
                self.close = true;
            }
            let typing = ctx.memory(|m| m.focused().is_some());
            // `Esc` closes an open history list first, not the window.
            if !typing
                && self.history_list.is_none()
                && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
            {
                self.close = true;
            }
            egui::CentralPanel::default().show(ctx, |ui| event = self.body(ui, pal));
        });
        if self.close {
            self.stop();
        }
        event
    }

    fn body(&mut self, ui: &mut egui::Ui, pal: &Palette) -> Option<Event> {
        let (search, feed) = self.shortcuts(ui.ctx());
        let mut start = self.fields(ui, pal) || search;
        ui.separator();
        let mut event = None;
        ui.horizontal(|ui| {
            if self.running() {
                if ui.button("중지").clicked() {
                    self.stop();
                }
            } else if buttons::button(ui, "검색 (Enter)", buttons::Kind::Primary, pal)
                .on_hover_text(format!("Enter 또는 {ALT}+S"))
                .clicked()
            {
                start = true;
            }
            let can_feed = !self.running() && !self.hits.is_empty();
            let clicked = ui
                .add_enabled(can_feed, egui::Button::new("목록으로 (새 탭)"))
                .on_hover_text(format!(
                    "결과를 활성 pane의 새 탭에 목록으로 엽니다 ({ALT}+L)"
                ))
                .clicked();
            if clicked || (feed && can_feed) {
                event = Some(Event::Feed);
            }
            ui.label(self.status_text());
        });
        // `Enter` with no field and no result chosen searches too (on a
        // result it goes there). Not while one runs: it would start over.
        start |= !self.running()
            && self.cursor.is_none()
            && ui.ctx().memory(|m| m.focused().is_none())
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        if start {
            self.start(ui.ctx());
        }
        // The Enter that started the search (from a field) is not also a
        // result key: the field let go of focus this frame.
        let keys = if start { None } else { self.keys(ui) };
        if let Some(e) = keys {
            event = Some(e);
        }
        if let Some(e) = self.table(ui, pal) {
            event = Some(e);
        }
        event
    }

    fn status_text(&self) -> String {
        let n = self.hits.len();
        match &self.state {
            State::Idle => String::new(),
            State::Running(dir) => format!(
                "{n}개 찾음 · 약 {:.0}% — {}",
                self.done * 100.0,
                name::display(dir.as_os_str())
            ),
            State::Done(s) => {
                let mut t = if s.cancelled {
                    format!("중지됨: {n}개")
                } else {
                    format!("완료: {n}개 (폴더 {}개)", s.folders)
                };
                if s.unreadable > 0 {
                    t.push_str(&format!(", 읽지 못함 {}개", s.unreadable));
                }
                t
            }
            State::Error(e) => e.clone(),
        }
    }

    /// The `Alt` shortcuts and, while the history list is open, its keys,
    /// taken before the fields see them. Returns (search, feed).
    fn shortcuts(&mut self, ctx: &egui::Context) -> (bool, bool) {
        if let Some(selected) = self.history_list {
            self.history_keys(ctx, selected);
            return (false, false);
        }
        let take = |key| ctx.input_mut(|i| i.consume_key(Modifiers::ALT, key));
        let (name, content, list) = (take(Key::F), take(Key::T), take(Key::ArrowDown));
        let (feed, search) = (take(Key::L), take(Key::S));
        if name || content || list || feed || search {
            // `Option+letter` types a character on macOS (and Windows may
            // report one too): it must not go into the field.
            ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(_))));
        }
        self.focus_name |= name;
        self.focus_content |= content;
        if list && !self.history.is_empty() {
            self.open_history(ctx);
        }
        (search, feed)
    }

    fn open_history(&mut self, ctx: &egui::Context) {
        self.history_list = Some(0);
        // The arrows and `Enter` are the list's now, not a field's.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }

    /// `↑/↓` choose, `Enter` fills the fields, `Esc`/`Tab` close.
    fn history_keys(&mut self, ctx: &egui::Context, selected: usize) {
        let take = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let (down, up) = (take(Key::ArrowDown), take(Key::ArrowUp));
        let (enter, close) = (take(Key::Enter), take(Key::Escape) | take(Key::Tab));
        let n = self.history.len();
        if enter {
            self.recall(selected);
        } else if close || n == 0 {
            self.history_list = None;
            self.focus_name = true;
        } else if down {
            self.history_list = Some((selected + 1) % n);
        } else if up {
            self.history_list = Some((selected + n - 1) % n);
        }
    }

    /// Fills the fields with history line `i` and closes the list.
    fn recall(&mut self, i: usize) {
        if let Some(h) = self.history.get(i) {
            self.form.load(&h.clone());
            self.carets_to_end = true;
        }
        self.history_list = None;
        self.focus_name = true;
    }

    /// The history list under its button.
    fn history_popup(&mut self, ui: &egui::Ui, button: &egui::Response, pal: &Palette) {
        let Some(selected) = self.history_list else {
            return;
        };
        let mut picked = None;
        let area = egui::Area::new(egui::Id::new("search-history"))
            .order(egui::Order::Foreground)
            .fixed_pos(button.rect.left_bottom())
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    // One line per search, however long.
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    for (i, h) in self.history.iter().enumerate() {
                        let mut text = egui::RichText::new(history_label(h));
                        if i == selected {
                            text = text.color(pal.cursor_fg).background_color(pal.cursor_bg);
                        }
                        let line = egui::Label::new(text).sense(egui::Sense::CLICK);
                        if ui.add(line).clicked() {
                            picked = Some(i);
                        }
                    }
                });
            });
        if let Some(i) = picked {
            self.recall(i);
            ui.ctx().request_repaint();
        } else if !button.clicked() && area.response.clicked_elsewhere() {
            self.history_list = None;
        }
    }

    /// The fields; `true` when Enter was pressed in one.
    fn fields(&mut self, ui: &mut egui::Ui, pal: &Palette) -> bool {
        let mut enter = false;
        let focus_name = std::mem::take(&mut self.focus_name);
        let focus_content = std::mem::take(&mut self.focus_content);
        let carets_to_end = std::mem::take(&mut self.carets_to_end);
        let progress = self.running().then_some(self.done);
        let mut root_enter = false;
        let has_history = !self.history.is_empty();
        let mut history_button = None;
        let f = &mut self.form;
        let mut line = |ui: &mut egui::Ui, text: &mut String, width: f32, hint: &str| {
            let r = ui.add(
                egui::TextEdit::singleline(text)
                    .desired_width(width)
                    .hint_text(hint),
            );
            if carets_to_end {
                path_bar::caret_to_end(ui.ctx(), r.id, text);
            }
            enter |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            r
        };
        egui::Grid::new("file-search-fields")
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                ui.label("시작 폴더");
                // While searching: how far, as a bar behind the folder text
                // (batch 2 item 13). The field's own fill goes under it.
                let behind = ui.painter().add(egui::Shape::Noop);
                let mut field = egui::TextEdit::singleline(&mut f.root).desired_width(520.0);
                if progress.is_some() {
                    field = field.background_color(Color32::TRANSPARENT);
                }
                let r = ui.add(field);
                root_enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if let Some(done) = progress {
                    let v = ui.visuals();
                    let radius = v.widgets.inactive.corner_radius;
                    let bar = progress_bar(r.rect, done);
                    ui.painter().set(
                        behind,
                        egui::Shape::Vec(vec![
                            egui::Shape::rect_filled(r.rect, radius, v.text_edit_bg_color()),
                            egui::Shape::rect_filled(
                                bar,
                                radius,
                                v.selection.bg_fill.gamma_multiply(0.6),
                            ),
                        ]),
                    );
                }
                ui.end_row();

                if !self.scope.is_empty() {
                    ui.label("대상");
                    let applies = f.root == self.anchor.0;
                    let mut on = self.scoped && applies;
                    let text = format!("선택한 폴더 {}개에서만", self.scope.len());
                    let names: Vec<String> = self.scope.iter().map(|n| name::display(n)).collect();
                    if ui
                        .add_enabled(applies, egui::Checkbox::new(&mut on, text))
                        .on_hover_text(names.join("\n"))
                        .on_disabled_hover_text("시작 폴더를 바꾸면 적용하지 않습니다")
                        .changed()
                    {
                        self.scoped = on;
                    }
                    ui.end_row();
                }

                ui.label("이름");
                ui.horizontal(|ui| {
                    let r = line(
                        ui,
                        &mut f.name,
                        300.0,
                        "023 (포함) · *.rs;*.toml · 비우면 모두",
                    );
                    if focus_name {
                        r.request_focus();
                    }
                    // The last searches: picking one fills the fields.
                    // Painted arrow: `▾` is not in every font (E2E
                    // searchhistory: a box on Windows).
                    ui.add_enabled_ui(has_history, |ui| {
                        let side = ui.spacing().interact_size.y;
                        let button = egui::Button::new("")
                            .min_size(Vec2::splat(side))
                            .frame_when_inactive(false);
                        let response = ui
                            .add(button)
                            .on_hover_text(format!("최근 검색 ({ALT}+↓)"))
                            .on_disabled_hover_text("최근 검색 없음");
                        glyphs::paint(
                            ui.painter(),
                            response.rect.shrink(side * 0.22),
                            Glyph::Down,
                            pal.text_fg,
                        );
                        history_button = Some(response);
                    });
                    ui.checkbox(&mut f.name_regex, "정규식");
                    ui.checkbox(&mut f.name_case, "대소문자 구분");
                });
                ui.end_row();

                ui.label("내용");
                ui.horizontal(|ui| {
                    let r = line(ui, &mut f.content, 300.0, "파일 안의 글자 (비우면 안 찾음)");
                    if focus_content {
                        r.request_focus();
                    }
                    ui.checkbox(&mut f.content_regex, "정규식");
                    ui.checkbox(&mut f.content_case, "대소문자 구분");
                });
                ui.end_row();

                ui.label("범위");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut f.subfolders, "하위 폴더");
                    ui.add_enabled_ui(f.subfolders, |ui| {
                        ui.label("깊이");
                        line(ui, &mut f.depth, 40.0, "모두");
                    });
                    ui.checkbox(&mut f.hidden, "숨김 포함");
                    ui.separator();
                    ui.radio_value(&mut f.kind, KindFilter::Any, "모두");
                    ui.radio_value(&mut f.kind, KindFilter::Files, "파일만");
                    ui.radio_value(&mut f.kind, KindFilter::Folders, "폴더만");
                });
                ui.end_row();

                ui.label("크기");
                ui.horizontal(|ui| {
                    line(ui, &mut f.min_size, 80.0, "예: 10K");
                    ui.label("~");
                    line(ui, &mut f.max_size, 80.0, "예: 2M");
                    ui.separator();
                    ui.label("수정일");
                    line(ui, &mut f.after, 100.0, "YYYY-MM-DD");
                    ui.label("~");
                    line(ui, &mut f.before, 100.0, "YYYY-MM-DD");
                });
                ui.end_row();
            });
        if let Some(button) = history_button {
            if button.clicked() {
                match self.history_list {
                    Some(_) => self.history_list = None,
                    None => self.open_history(ui.ctx()),
                }
            }
            self.history_popup(ui, &button, pal);
        }
        enter || root_enter
    }

    /// Result keys while no field has focus.
    fn keys(&mut self, ui: &egui::Ui) -> Option<Event> {
        if ui.ctx().memory(|m| m.focused().is_some()) || self.hits.is_empty() {
            return None;
        }
        let last = self.hits.len() - 1;
        let (down, up, enter, f3, f4) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::F3),
                i.consume_key(Modifiers::NONE, Key::F4),
            )
        });
        if down || up {
            self.cursor = Some(match self.cursor {
                None => 0,
                Some(c) if down => (c + 1).min(last),
                Some(c) => c.saturating_sub(1),
            });
            self.scroll_to_cursor = true;
        }
        let c = self.cursor?;
        let path = self.hit_path(c)?;
        let is_dir = self.hits[c].entry.is_dir();
        if enter {
            Some(Event::Go(path))
        } else if (f3 || f4) && is_dir {
            None
        } else if f3 {
            Some(Event::Preview(path))
        } else if f4 {
            Some(Event::External(path))
        } else {
            None
        }
    }

    fn table(&mut self, ui: &mut egui::Ui, pal: &Palette) -> Option<Event> {
        let row_h = ui.text_style_height(&TextStyle::Body) + 6.0;
        let font = TextStyle::Body.resolve(ui.style());
        let width = ui.available_width();
        let cols = [width * 0.34, width * 0.36, width * 0.12, width * 0.18];
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
        ui.painter().rect_filled(rect, 0.0, pal.header_bg);
        let mut x = rect.left();
        for (w, label) in cols.iter().zip(["이름", "폴더", "크기", "수정일"]) {
            let cell = Rect::from_min_size(egui::pos2(x, rect.top()), Vec2::new(*w, row_h));
            cell_text(ui, cell, label, &font, pal.weak_fg, false);
            x += w;
        }
        // Under the header: after the scroll area there is no room left.
        if self.hits.is_empty() && matches!(self.state, State::Done(_)) {
            ui.add_space(6.0);
            ui.weak("찾은 항목이 없습니다");
            return None;
        }
        let mut event = None;
        let scroll_to = std::mem::take(&mut self.scroll_to_cursor)
            .then_some(self.cursor)
            .flatten();
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut area = egui::ScrollArea::vertical().auto_shrink(false);
        if let Some(c) = scroll_to {
            // Keep the cursor row in view: scroll so it is roughly in sight.
            let top = c as f32 * row_h;
            let view_h = ui.available_height().max(row_h);
            let offset = ui
                .ctx()
                .data(|d| d.get_temp::<f32>(ui.id().with("search-offset")))
                .unwrap_or(0.0);
            if top < offset || top + row_h > offset + view_h - row_h {
                area = area.vertical_scroll_offset((top - view_h / 2.0).max(0.0));
            }
        }
        let out = area.show_rows(ui, row_h, self.hits.len(), |ui, range| {
            for i in range {
                let h = &self.hits[i];
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::click());
                if self.cursor == Some(i) {
                    ui.painter().rect_filled(rect, 0.0, pal.cursor_bg);
                } else if i % 2 == 1 {
                    ui.painter().rect_filled(rect, 0.0, pal.stripe_bg);
                }
                let folder = h
                    .rel
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .map(|p| name::display(p.as_os_str()))
                    .unwrap_or_else(|| ".".into());
                let size = match h.entry.size {
                    _ if h.entry.is_dir() => "<DIR>".to_string(),
                    Some(s) => format::size(s, platform::SIZE_UNIT_BASE),
                    None => String::new(),
                };
                let date = h.entry.modified.map(format::modified).unwrap_or_default();
                let fg = if self.cursor == Some(i) {
                    pal.cursor_fg
                } else {
                    pal.text_fg
                };
                let texts = [name::display(&h.entry.name), folder, size, date];
                let mut x = rect.left();
                for (k, (w, text)) in cols.iter().zip(texts).enumerate() {
                    let cell = Rect::from_min_size(egui::pos2(x, rect.top()), Vec2::new(*w, row_h));
                    cell_text(ui, cell, &text, &font, fg, k == 2);
                    x += w;
                }
                let resp = match h.line {
                    Some(line) => resp.on_hover_text(format!("{line}번째 줄에서 찾음")),
                    None => resp,
                };
                if resp.clicked() {
                    self.cursor = Some(i);
                }
                if resp.double_clicked() {
                    event = Some(Event::Go(self.root.join(&h.rel)));
                }
            }
        });
        ui.ctx()
            .data_mut(|d| d.insert_temp(ui.id().with("search-offset"), out.state.offset.y));
        event
    }
}

fn cell_text(
    ui: &egui::Ui,
    cell: Rect,
    text: &str,
    font: &egui::FontId,
    color: Color32,
    right: bool,
) {
    let inner = cell.shrink2(Vec2::new(6.0, 0.0));
    let (pos, align) = if right {
        (inner.right_center(), Align2::RIGHT_CENTER)
    } else {
        (inner.left_center(), Align2::LEFT_CENTER)
    };
    ui.painter()
        .with_clip_rect(inner)
        .text(pos, align, text, font.clone(), color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn progress_bar_part_of_the_field() {
        let field = Rect::from_min_size(egui::pos2(10.0, 5.0), Vec2::new(200.0, 20.0));
        assert_eq!(progress_bar(field, 0.25).width(), 50.0);
        assert_eq!(progress_bar(field, 0.25).min, field.min);
        assert_eq!(progress_bar(field, 0.0).width(), 4.0, "a sliver");
        assert_eq!(progress_bar(field, 1.5).width(), 200.0);
        assert_eq!(progress_bar(field, f32::NAN).width(), 4.0);
        assert_eq!(progress_bar(field, 0.5).height(), 20.0);
    }

    #[test]
    fn history_newest_first_no_copies_at_most_ten() {
        let s = |n: &str| SavedSearch {
            name: n.into(),
            ..SavedSearch::default()
        };
        let mut h = Vec::new();
        for i in 0..12 {
            remember(&mut h, s(&i.to_string()));
        }
        assert_eq!(h.len(), SEARCH_HISTORY_MAX);
        assert_eq!((h[0].name.as_str(), h[9].name.as_str()), ("11", "2"));
        // The same search again moves up, not twice.
        remember(&mut h, s("5"));
        assert_eq!(h[0].name, "5");
        assert_eq!(h.iter().filter(|x| x.name == "5").count(), 1);
        assert_eq!(h.len(), SEARCH_HISTORY_MAX);
        // Same name, other options: another entry.
        remember(
            &mut h,
            SavedSearch {
                name_case: true,
                ..s("5")
            },
        );
        assert_eq!((h[0].name_case, h[1].name.as_str()), (true, "5"));
    }

    #[test]
    fn history_fills_the_form_but_not_the_folder() {
        let mut f = Form::new(Path::new("/start"), false);
        f.name = "023".into();
        f.content = "x".into();
        f.kind = KindFilter::Folders;
        f.subfolders = false;
        f.min_size = "1K".into();
        let kept = f.saved();
        let mut g = Form::new(Path::new("/other"), true);
        g.load(&kept);
        assert_eq!(g.root, "/other");
        assert_eq!(g.saved(), kept);
        assert_eq!(g.kind, KindFilter::Folders);
    }

    #[test]
    fn history_labels() {
        let s = SavedSearch::default();
        assert_eq!(history_label(&s), "(모든 이름)");
        let s = SavedSearch {
            name: "*.rs".into(),
            content: "fn".into(),
            hidden: true,
            ..SavedSearch::default()
        };
        assert_eq!(history_label(&s), "*.rs · 내용 \"fn\"");
        let s = SavedSearch {
            content: "fn".into(),
            min_size: "1K".into(),
            ..SavedSearch::default()
        };
        assert_eq!(history_label(&s), "내용 \"fn\" + 조건");
    }
    use std::time::{Duration, Instant};
    use tempfile::TempDir;

    #[test]
    fn form_checks_fields() {
        let mut f = Form::new(Path::new("/x"), false);
        assert!(f.query("/x".into()).is_ok());
        f.depth = "a".into();
        assert!(f.query("/x".into()).is_err());
        f.subfolders = false;
        // Depth is not used without subfolders.
        assert_eq!(f.query("/x".into()).unwrap().query().depth, Some(0));
        f.min_size = "zz".into();
        assert!(f.query("/x".into()).unwrap_err().contains("크기"));
        f.min_size.clear();
        f.before = "2026/1/1".into();
        assert!(f.query("/x".into()).unwrap_err().contains("날짜"));
        f.before.clear();
        f.name = "(".into();
        f.name_regex = true;
        assert!(f.query("/x".into()).unwrap_err().starts_with("이름"));
        f.name = "*.rs".into();
        f.name_regex = false;
        f.content = "fn".into();
        assert_eq!(f.label(), "*.rs \"fn\"");
    }

    /// A real search on a thread: results arrive, the window lists them
    /// as entries named by path, and every frame draws.
    #[test]
    fn search_runs_and_feeds() {
        let t = TempDir::new().unwrap();
        fs::create_dir(t.path().join("sub")).unwrap();
        fs::write(t.path().join("a.rs"), "x").unwrap();
        fs::write(t.path().join("sub/b.rs"), "x").unwrap();
        let ctx = egui::Context::default();
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let mut w = SearchWindow::new(t.path(), false, Vec::new());
        w.form.name = "*.rs".into();
        w.start(&ctx);
        // A started search is kept for the app to save.
        assert!(std::mem::take(&mut w.history_changed));
        assert_eq!(w.history.len(), 1);
        assert_eq!(w.history[0].name, "*.rs");
        let until = Instant::now() + Duration::from_secs(10);
        while w.running() && Instant::now() < until {
            w.poll();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(w.state, State::Done(Summary { folders: 2, .. })));
        let names: Vec<_> = w.entries().into_iter().map(|e| e.name).collect();
        assert_eq!(
            names,
            [
                PathBuf::from("a.rs").into_os_string(),
                Path::new("sub").join("b.rs").into_os_string()
            ]
        );
        assert_eq!(w.hit_path(1), Some(t.path().join("sub").join("b.rs")));
        w.cursor = Some(1);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert_eq!(w.body(ui, &pal), None);
            });
        });
        // A missing start folder is an error, not a search.
        w.form.root = t.path().join("none").to_string_lossy().into_owned();
        w.start(&ctx);
        assert!(matches!(w.state, State::Error(_)));
        // One that does not start is not kept.
        assert!(!w.history_changed);
        assert_eq!(w.history.len(), 1);
    }

    #[test]
    fn selected_folders_limit_the_search() {
        let t = TempDir::new().unwrap();
        for dir in ["in", "out"] {
            fs::create_dir(t.path().join(dir)).unwrap();
            fs::write(t.path().join(dir).join("a.rs"), "x").unwrap();
        }
        let ctx = egui::Context::default();
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let mut w = SearchWindow::new(Path::new("/elsewhere"), false, Vec::new());
        w.form.name = "*.rs".into();
        let found = |w: &mut SearchWindow| {
            w.start(&ctx);
            let until = Instant::now() + Duration::from_secs(10);
            while w.running() && Instant::now() < until {
                w.poll();
                thread::sleep(Duration::from_millis(5));
            }
            w.entries().len()
        };
        // Asked again with a selection: that folder, those folders only.
        w.scope_to(t.path(), vec!["in".into()]);
        assert_eq!(found(&mut w), 1);
        assert_eq!(w.hit_path(0), Some(t.path().join("in").join("a.rs")));
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                w.body(ui, &pal);
            });
        });
        // Another start folder: the scope does not apply to it.
        w.form.root.push(std::path::MAIN_SEPARATOR);
        assert_eq!(found(&mut w), 2);
        // Asked again with nothing selected: the scope is gone.
        w.scope_to(t.path(), vec!["in".into()]);
        w.scope_to(t.path(), Vec::new());
        assert_eq!(found(&mut w), 2);
    }

    /// Asked again while the keyboard is on a result: `Enter` searches the
    /// new scope instead of opening that result (E2E S4).
    #[test]
    fn enter_after_a_new_scope_searches() {
        let t = TempDir::new().unwrap();
        fs::create_dir(t.path().join("in")).unwrap();
        fs::write(t.path().join("in/a.rs"), "x").unwrap();
        fs::write(t.path().join("b.rs"), "x").unwrap();
        let ctx = egui::Context::default();
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let mut w = SearchWindow::new(t.path(), false, Vec::new());
        let frame = |w: &mut SearchWindow, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut event = None;
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| event = w.body(ui, &pal));
            });
            event
        };
        let wait = |w: &mut SearchWindow| {
            let until = Instant::now() + Duration::from_secs(10);
            while w.running() && Instant::now() < until {
                w.poll();
                thread::sleep(Duration::from_millis(5));
            }
        };
        let enter = || {
            vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]
        };
        w.start(&ctx);
        wait(&mut w);
        // The keyboard leaves the name field for a result.
        frame(&mut w, Vec::new());
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        w.cursor = Some(0);
        w.scope_to(t.path(), vec!["in".into()]);
        frame(&mut w, Vec::new());
        assert_eq!(frame(&mut w, enter()), None);
        wait(&mut w);
        assert_eq!(w.entries().len(), 1);
    }

    fn draw(ctx: &egui::Context, w: &mut SearchWindow, events: Vec<egui::Event>) -> Option<Event> {
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let mut event = None;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| event = w.body(ui, &pal));
        });
        event
    }

    fn press(key: Key, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn finish(w: &mut SearchWindow) {
        let until = Instant::now() + Duration::from_secs(10);
        while w.running() && Instant::now() < until {
            w.poll();
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// A window that has drawn a few frames: the name field has focus.
    fn shown(root: &Path, history: Vec<SavedSearch>) -> (egui::Context, SearchWindow) {
        let ctx = egui::Context::default();
        let mut w = SearchWindow::new(root, false, history);
        draw(&ctx, &mut w, Vec::new());
        draw(&ctx, &mut w, Vec::new());
        (ctx, w)
    }

    fn leave_fields(ctx: &egui::Context) {
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }

    /// `Option+letter` gives a character on macOS: it must not be typed.
    #[test]
    fn alt_f_and_alt_t_move_between_name_and_contents() {
        let t = TempDir::new().unwrap();
        let (ctx, mut w) = shown(t.path(), Vec::new());
        let text = |s: &str| egui::Event::Text(s.into());
        draw(&ctx, &mut w, vec![press(Key::T, Modifiers::ALT), text("†")]);
        draw(&ctx, &mut w, vec![text("body")]);
        assert_eq!(
            (w.form.name.as_str(), w.form.content.as_str()),
            ("", "body")
        );
        draw(&ctx, &mut w, vec![press(Key::F, Modifiers::ALT), text("ƒ")]);
        draw(&ctx, &mut w, vec![text("name")]);
        assert_eq!(w.form.name, "name");
        assert_eq!(w.form.content, "body");
    }

    #[test]
    fn alt_s_searches_and_alt_l_feeds() {
        let t = TempDir::new().unwrap();
        fs::write(t.path().join("a.rs"), "x").unwrap();
        let (ctx, mut w) = shown(t.path(), Vec::new());
        let feed = || vec![press(Key::L, Modifiers::ALT)];
        assert_eq!(draw(&ctx, &mut w, feed()), None, "nothing found yet");
        assert_eq!(w.state, State::Idle);
        draw(&ctx, &mut w, vec![press(Key::S, Modifiers::ALT)]);
        finish(&mut w);
        draw(&ctx, &mut w, Vec::new());
        assert_eq!(w.entries().len(), 1);
        assert_eq!(draw(&ctx, &mut w, feed()), Some(Event::Feed));
    }

    #[test]
    fn alt_down_lists_the_history_and_enter_fills_the_form() {
        let t = TempDir::new().unwrap();
        let s = |n: &str| SavedSearch {
            name: n.into(),
            ..SavedSearch::default()
        };
        let (ctx, mut w) = shown(t.path(), vec![s("first"), s("second")]);
        let open = || vec![press(Key::ArrowDown, Modifiers::ALT)];
        let key = |k| vec![press(k, Modifiers::NONE)];
        draw(&ctx, &mut w, open());
        assert_eq!(w.history_list, Some(0));
        for (k, at) in [(Key::ArrowDown, 1), (Key::ArrowDown, 0), (Key::ArrowUp, 1)] {
            draw(&ctx, &mut w, key(k));
            assert_eq!(w.history_list, Some(at), "{k:?}");
        }
        draw(&ctx, &mut w, key(Key::Enter));
        assert_eq!(w.history_list, None);
        assert_eq!(w.form.name, "second");
        assert_eq!(w.state, State::Idle, "picking does not search");
        draw(&ctx, &mut w, Vec::new());
        assert!(ctx.memory(|m| m.focused().is_some()), "back in the name");

        draw(&ctx, &mut w, open());
        draw(&ctx, &mut w, key(Key::Escape));
        assert_eq!(w.history_list, None);
        assert_eq!(w.form.name, "second");
    }

    /// Typing goes on after what the history filled in, in every field.
    #[test]
    fn the_carets_follow_a_recalled_search() {
        let t = TempDir::new().unwrap();
        let s = SavedSearch {
            name: "한글.txt".into(),
            content: "needle".into(),
            ..SavedSearch::default()
        };
        let (ctx, mut w) = shown(t.path(), vec![s]);
        let text = |s: &str| vec![egui::Event::Text(s.into())];
        let alt = |k| vec![press(k, Modifiers::ALT)];
        draw(&ctx, &mut w, text("ab"));
        draw(&ctx, &mut w, alt(Key::T));
        draw(&ctx, &mut w, text("cd"));
        assert_eq!((&*w.form.name, &*w.form.content), ("ab", "cd"));

        draw(&ctx, &mut w, alt(Key::ArrowDown));
        draw(&ctx, &mut w, vec![press(Key::Enter, Modifiers::NONE)]);
        draw(&ctx, &mut w, text("Y"));
        draw(&ctx, &mut w, alt(Key::T));
        draw(&ctx, &mut w, text("Z"));
        assert_eq!(w.form.name, "한글.txtY");
        assert_eq!(w.form.content, "needleZ");
    }

    /// The list is our own (not an egui menu): the mouse must still work.
    #[test]
    fn a_click_picks_from_the_history_list() {
        let t = TempDir::new().unwrap();
        let s = SavedSearch {
            name: "picked".into(),
            ..SavedSearch::default()
        };
        let (ctx, mut w) = shown(t.path(), vec![s]);
        draw(&ctx, &mut w, vec![press(Key::ArrowDown, Modifiers::ALT)]);
        draw(&ctx, &mut w, Vec::new());
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let full = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                w.body(ui, &pal);
            });
        });
        let at = full.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "picked" => Some(t.pos),
            _ => None,
        });
        let pos = at.expect("the list is drawn") + egui::vec2(3.0, 5.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let click = vec![egui::Event::PointerMoved(pos), button(true), button(false)];
        draw(&ctx, &mut w, click);
        assert_eq!(w.form.name, "picked");
        assert_eq!(w.history_list, None);
    }

    #[test]
    fn alt_down_without_history_opens_nothing() {
        let t = TempDir::new().unwrap();
        let (ctx, mut w) = shown(t.path(), Vec::new());
        draw(&ctx, &mut w, vec![press(Key::ArrowDown, Modifiers::ALT)]);
        assert_eq!(w.history_list, None);
    }

    /// With no field focused `Enter` searches, unless a result is chosen.
    #[test]
    fn enter_outside_the_fields_searches_or_goes_to_the_result() {
        let t = TempDir::new().unwrap();
        fs::write(t.path().join("a.rs"), "x").unwrap();
        let (ctx, mut w) = shown(t.path(), Vec::new());
        let enter = || vec![press(Key::Enter, Modifiers::NONE)];
        leave_fields(&ctx);
        draw(&ctx, &mut w, enter());
        finish(&mut w);
        draw(&ctx, &mut w, Vec::new());
        assert_eq!(w.entries().len(), 1);
        w.cursor = Some(0);
        leave_fields(&ctx);
        let go = draw(&ctx, &mut w, enter());
        assert_eq!(go, Some(Event::Go(w.hit_path(0).unwrap())));
    }
}
