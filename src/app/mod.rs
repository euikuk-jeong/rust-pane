//! UI state and screen composition.
//!
//! Keep file system work out of this module: call into `crate::filesystem`
//! so that logic stays testable without a GUI. Listings ([`loader`]) and
//! every other disk access ([`jobs`]) run on background threads so slow
//! drives never freeze the window.

mod history;
mod jobs;
mod keys;
mod loader;
pub mod pane;
mod path_bar;
mod quick_search;
mod theme;
mod view;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

use eframe::egui;

use crate::filesystem::matcher::PatternSet;
use crate::filesystem::path_input::{self, Resolved};
use crate::filesystem::{format, listing, name};
use crate::platform;
use jobs::{JobResult, Jobs};
use keys::{Action, Move};
use loader::{Loader, Target};
use pane::{LoadState, Pane};
use path_bar::{PathBarEvent, PathEdit};
use quick_search::QuickSearch;
use theme::Palette;
use view::PaneOutput;

const IS_MAC: bool = cfg!(target_os = "macos");
const IS_WINDOWS: bool = cfg!(windows);
/// Path bar suggestions shown at most.
const MAX_COMPLETIONS: usize = 50;

/// Temporary status bar message; cleared by the next key or click.
struct Notice {
    text: String,
    error: bool,
}

/// `Alt+↓` popup for one pane.
struct RecentPopup {
    pane: usize,
    /// Path and whether it still exists; `None` while being checked.
    items: Vec<(PathBuf, Option<bool>)>,
    selected: usize,
    /// Id of this popup's existence checks.
    generation: u64,
}

/// How [`RustPaneApp::search_key`] used a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchKey {
    /// Not a search key: normal key handling.
    Ignored,
    /// Used by the search; its text (if any) is dropped too.
    Used,
    /// No action for this key, but its text goes to the search (`-`, `+`).
    TextOnly,
}

/// `Num+`/`Num-` dialog.
struct PatternDialog {
    select: bool,
    text: String,
    just_opened: bool,
}

pub struct RustPaneApp {
    panes: [Pane; 2],
    /// Index into `panes` of the pane that receives keys.
    active: usize,
    show_hidden: bool,
    loader: Loader,
    jobs: Jobs,
    /// Rows per page per pane, from the last frame's layout.
    page_rows: [usize; 2],
    path_edit: [Option<PathEdit>; 2],
    path_bar_rect: [egui::Rect; 2],
    list_rect: [egui::Rect; 2],
    quick_search: QuickSearch,
    recent_popup: Option<RecentPopup>,
    pattern_dialog: Option<PatternDialog>,
    notice: Option<Notice>,
    /// Errors from background work (opening files).
    notice_tx: Sender<String>,
    notice_rx: Receiver<String>,
}

impl RustPaneApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let start = start_dir();
        let (notice_tx, notice_rx) = channel();
        let mut app = Self {
            panes: [Pane::new(&start), Pane::new(&start)],
            active: 0,
            show_hidden: false,
            loader: Loader::new(),
            jobs: Jobs::new(),
            page_rows: [1, 1],
            path_edit: [None, None],
            path_bar_rect: [egui::Rect::NOTHING; 2],
            list_rect: [egui::Rect::NOTHING; 2],
            quick_search: QuickSearch::default(),
            recent_popup: None,
            pattern_dialog: None,
            notice: None,
            notice_tx,
            notice_rx,
        };
        for pane in 0..2 {
            app.load(&cc.egui_ctx, pane, start.clone(), None, false);
        }
        app
    }

    fn target(&self, pane: usize) -> Target {
        Target {
            pane,
            tab: self.panes[pane].active,
        }
    }

    /// Starts listing `path` in `pane` without touching history.
    /// `fallback_up`: a missing folder lists its nearest existing ancestor.
    fn load(
        &mut self,
        ctx: &egui::Context,
        pane: usize,
        path: PathBuf,
        focus: Option<OsString>,
        fallback_up: bool,
    ) {
        let generation = self.loader.next_generation();
        let target = self.target(pane);
        self.panes[pane]
            .tab_mut()
            .navigate(path.clone(), focus, generation);
        self.loader
            .spawn(ctx, target, generation, path, fallback_up);
    }

    /// A user move to a new folder: recorded in history.
    fn go(&mut self, ctx: &egui::Context, pane: usize, path: PathBuf, focus: Option<OsString>) {
        let from = self.panes[pane].tab().path.clone();
        self.panes[pane].history.visit(&from, &path);
        self.load(ctx, pane, path, focus, false);
    }

    fn refresh(&mut self, ctx: &egui::Context, pane: usize) {
        let generation = self.loader.next_generation();
        let target = self.target(pane);
        let tab = self.panes[pane].tab_mut();
        tab.refresh(generation);
        let path = tab.path.clone();
        self.loader.spawn(ctx, target, generation, path, true);
    }

    fn receive_background(&mut self, ctx: &egui::Context) {
        while let Some(done) = self.loader.try_recv() {
            let Target { pane, tab } = done.target;
            if let Some(tab) = self.panes[pane].tabs.get_mut(tab) {
                tab.apply(done.generation, done.result, self.show_hidden);
            }
        }
        while let Ok(text) = self.notice_rx.try_recv() {
            self.notice = Some(Notice { text, error: true });
        }
        while let Some(result) = self.jobs.try_recv() {
            self.apply_job(ctx, result);
        }
    }

    /// A background check finished; dropped if what asked for it is gone
    /// or has asked again since.
    fn apply_job(&mut self, ctx: &egui::Context, result: JobResult) {
        match result {
            JobResult::Completions {
                pane,
                generation,
                paths,
            } => {
                if let Some(edit) = self.path_edit[pane].as_mut() {
                    if edit.pending_completions == Some(generation) {
                        edit.set_completions(paths);
                    }
                }
            }
            JobResult::Resolved {
                pane,
                generation,
                resolved,
            } => {
                let current = self.path_edit[pane]
                    .as_ref()
                    .is_some_and(|e| e.pending_commit == Some(generation));
                if current {
                    self.finish_commit(ctx, pane, resolved);
                }
            }
            JobResult::RecentExists {
                generation,
                index,
                exists,
            } => {
                if let Some(popup) = self.recent_popup.as_mut() {
                    if popup.generation == generation {
                        if let Some(item) = popup.items.get_mut(index) {
                            item.1 = Some(exists);
                        }
                    }
                }
            }
        }
    }

    fn set_show_hidden(&mut self, show: bool) {
        self.show_hidden = show;
        for tab in self.panes.iter_mut().flat_map(|p| p.tabs.iter_mut()) {
            tab.set_show_hidden(show);
        }
    }

    fn set_active(&mut self, pane: usize) {
        if self.active != pane {
            self.quick_search.end();
        }
        self.active = pane;
    }

    /// Opens a file with the OS default app, off the UI thread.
    fn open_file(&self, ctx: &egui::Context, path: PathBuf) {
        let tx = self.notice_tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Err(e) = platform::open_with_default_app(&path) {
                let shown = path.file_name().map(name::display).unwrap_or_default();
                let _ = tx.send(format!("열 수 없습니다: {shown} ({e})"));
                ctx.request_repaint();
            }
        });
    }

    /// `Enter` / double-click on the cursor row.
    fn enter(&mut self, ctx: &egui::Context, p: usize) {
        let tab = self.panes[p].tab();
        if let Some(file) = tab.cursor_file() {
            self.open_file(ctx, file);
        } else if let Some((path, focus)) = tab.enter_target() {
            self.go(ctx, p, path, focus);
        }
    }

    fn handle_input(&mut self, ctx: &egui::Context) {
        // A focused widget (path field, dialog field) owns the keyboard.
        // An open path field does too even when egui has just taken its
        // focus away (Esc, a press on its suggestion list): that key or
        // click belongs to the field, which settles it while drawn.
        if ctx.memory(|m| m.focused().is_some()) || self.path_edit.iter().any(Option::is_some) {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        if self.recent_popup.is_some() {
            self.handle_popup_keys(ctx, &events);
            return;
        }
        let now = Instant::now();
        // The text a key produces arrives right after its key event; drop
        // it when the key already did something (`Num+` → no `+` search).
        let mut skip_text = false;
        let mut text_mods = egui::Modifiers::NONE;
        for ev in &events {
            match ev {
                egui::Event::Key {
                    key,
                    physical_key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    skip_text = false;
                    text_mods = *modifiers;
                    match self.search_key(*key, *modifiers, now) {
                        SearchKey::Used => {
                            skip_text = true;
                            continue;
                        }
                        SearchKey::TextOnly => continue,
                        SearchKey::Ignored => {}
                    }
                    if let Some(action) = keys::action_for(*key, *physical_key, *modifiers, IS_MAC)
                    {
                        self.quick_search.end();
                        self.notice = None;
                        self.apply_action(ctx, action);
                        skip_text = true;
                    }
                }
                egui::Event::Text(text) => {
                    if std::mem::take(&mut skip_text) {
                        continue;
                    }
                    if !keys::is_search_text(text_mods, IS_WINDOWS) {
                        continue;
                    }
                    if text.trim().is_empty() || text.chars().any(char::is_control) {
                        continue;
                    }
                    self.type_search(text, now);
                }
                egui::Event::Ime(egui::ImeEvent::Preedit(text)) => {
                    let tab = self.panes[self.active].tab_mut();
                    self.quick_search.compose(tab, text, now);
                    self.after_search_input();
                }
                egui::Event::Ime(egui::ImeEvent::Commit(text)) if !text.is_empty() => {
                    self.type_search(text, now);
                }
                // winit reports a cleared composition (IME Backspace to
                // nothing, Esc) as an empty preedit, which egui-winit turns
                // into `Disabled`. After a commit there is nothing to clear.
                egui::Event::Ime(egui::ImeEvent::Disabled) if self.quick_search.is_composing() => {
                    let tab = self.panes[self.active].tab_mut();
                    self.quick_search.compose(tab, "", now);
                    self.after_search_input();
                }
                _ => {}
            }
        }
    }

    fn type_search(&mut self, text: &str, now: Instant) {
        let tab = self.panes[self.active].tab_mut();
        self.quick_search.type_text(tab, text, now);
        self.after_search_input();
    }

    fn after_search_input(&mut self) {
        self.notice = self.quick_search.failed.then(|| Notice {
            text: "일치 없음".into(),
            error: true,
        });
    }

    /// Keys that mean something else while quick search is active.
    fn search_key(&mut self, key: egui::Key, m: egui::Modifiers, now: Instant) -> SearchKey {
        use egui::Key;
        if !self.quick_search.is_active() || !m.is_none() {
            return SearchKey::Ignored;
        }
        let tab = self.panes[self.active].tab_mut();
        match key {
            Key::Backspace => {
                // While composing, the IME edits its own text.
                if !self.quick_search.is_composing() {
                    self.quick_search.backspace(now);
                }
                self.notice = None;
                SearchKey::Used
            }
            Key::ArrowUp | Key::ArrowDown => {
                self.quick_search.step(tab, key == Key::ArrowDown, now);
                SearchKey::Used
            }
            Key::Escape => {
                self.quick_search.end();
                self.notice = None;
                SearchKey::Used
            }
            // Part of names (`my-file`), not pattern selection, here.
            Key::Minus | Key::Plus => SearchKey::TextOnly,
            _ => SearchKey::Ignored,
        }
    }

    fn handle_popup_keys(&mut self, ctx: &egui::Context, events: &[egui::Event]) {
        use egui::Key;
        for ev in events {
            let egui::Event::Key {
                key, pressed: true, ..
            } = ev
            else {
                continue;
            };
            let Some(popup) = self.recent_popup.as_mut() else {
                return;
            };
            let n = popup.items.len();
            let digit = [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
                Key::Num7,
                Key::Num8,
                Key::Num9,
            ]
            .iter()
            .position(|k| k == key);
            match key {
                Key::ArrowDown if n > 0 => popup.selected = (popup.selected + 1) % n,
                Key::ArrowUp if n > 0 => popup.selected = (popup.selected + n - 1) % n,
                Key::Enter => {
                    let i = popup.selected;
                    self.open_recent(ctx, i);
                }
                _ if digit.is_some() => {
                    let i = digit.unwrap_or_default();
                    if i < n {
                        self.open_recent(ctx, i);
                    }
                }
                _ => self.recent_popup = None,
            }
        }
    }

    fn open_recent(&mut self, ctx: &egui::Context, index: usize) {
        let Some(popup) = self.recent_popup.take() else {
            return;
        };
        let Some((path, _)) = popup.items.into_iter().nth(index) else {
            return;
        };
        let p = popup.pane;
        let from = self.panes[p].tab().path.clone();
        self.panes[p].history.visit(&from, &path);
        // Missing folders fall back to the nearest existing ancestor.
        self.load(ctx, p, path, None, true);
    }

    fn apply_action(&mut self, ctx: &egui::Context, action: Action) {
        let p = self.active;
        let page = self.page_rows[p] as isize;
        let show_hidden = self.show_hidden;
        let tab = self.panes[p].tab_mut();
        match action {
            Action::Move { to, extend } => {
                let cur = tab.cursor() as isize;
                let last = tab.row_count().saturating_sub(1) as isize;
                let target = match to {
                    Move::Up => cur - 1,
                    Move::Down => cur + 1,
                    Move::PageUp => cur - page,
                    Move::PageDown => cur + page,
                    Move::Home => 0,
                    Move::End => last,
                }
                .clamp(0, last.max(0)) as usize;
                if extend {
                    tab.extend_to(target);
                } else {
                    tab.set_cursor(target);
                }
            }
            Action::Enter => self.enter(ctx, p),
            Action::Parent => {
                if let Some((path, focus)) = tab.parent_target() {
                    self.go(ctx, p, path, focus);
                }
            }
            Action::SwitchPane => self.set_active(1 - p),
            Action::ToggleSelect => tab.toggle_cursor(),
            Action::ToggleSelectDown => {
                tab.toggle_cursor();
                tab.move_cursor(1);
            }
            Action::SelectAll => tab.select_all(),
            Action::ClearSelection => tab.clear_selection(),
            Action::Sort(key) => tab.select_sort_key(key, show_hidden),
            Action::ToggleHidden => self.set_show_hidden(!show_hidden),
            Action::Refresh => self.refresh(ctx, p),
            Action::Back | Action::Forward => {
                let current = tab.path.clone();
                let history = &mut self.panes[p].history;
                let target = if action == Action::Back {
                    history.back(&current)
                } else {
                    history.forward(&current)
                };
                if let Some(path) = target {
                    self.load(ctx, p, path, None, true);
                }
            }
            Action::RecentList => {
                let items: Vec<_> = self.panes[p]
                    .history
                    .recent()
                    .map(|path| (path.clone(), None))
                    .collect();
                // One check per folder: an unreachable one does not hold up
                // the others.
                let generation = self.jobs.next_generation();
                for (index, (path, _)) in items.iter().enumerate() {
                    let path = path.clone();
                    self.jobs.spawn(ctx, move || JobResult::RecentExists {
                        generation,
                        index,
                        exists: listing::is_existing_dir(&path),
                    });
                }
                self.recent_popup = Some(RecentPopup {
                    pane: p,
                    items,
                    selected: 0,
                    generation,
                });
            }
            Action::EditPath => self.path_edit[p] = Some(PathEdit::new(&tab.path)),
            Action::PatternSelect | Action::PatternDeselect => {
                self.pattern_dialog = Some(PatternDialog {
                    select: action == Action::PatternSelect,
                    text: "*.*".into(),
                    just_opened: true,
                });
            }
        }
    }

    fn apply_pane_output(&mut self, ctx: &egui::Context, p: usize, out: PaneOutput) {
        self.page_rows[p] = out.page_rows;
        self.path_bar_rect[p] = out.path_bar_rect;
        self.list_rect[p] = out.list_rect;
        if out.interacted {
            self.set_active(p);
            self.quick_search.end();
            self.notice = None;
        }
        for event in out.path_events {
            self.apply_path_event(ctx, p, event);
        }
        let show_hidden = self.show_hidden;
        let tab = self.panes[p].tab_mut();
        if let Some(key) = out.sort_clicked {
            tab.select_sort_key(key, show_hidden);
        }
        if let Some((row, mods)) = out.clicked_row {
            if mods.command {
                tab.toggle_row(row);
            } else if mods.shift {
                tab.extend_to(row);
            } else {
                tab.set_cursor(row);
            }
        }
        if out.clicked_empty {
            tab.clear_selection();
        }
        if let Some(row) = out.double_clicked_row {
            tab.set_cursor(row);
            self.enter(ctx, p);
        }
    }

    fn apply_path_event(&mut self, ctx: &egui::Context, p: usize, event: PathBarEvent) {
        match event {
            PathBarEvent::Navigate(path) => self.go(ctx, p, path, None),
            PathBarEvent::BeginEdit => {
                self.path_edit[p] = Some(PathEdit::new(&self.panes[p].tab().path));
            }
            PathBarEvent::Cancel => self.close_path_edit(ctx, p),
            PathBarEvent::CopyPath => {
                ctx.copy_text(name::display(self.panes[p].tab().path.as_os_str()));
                self.notice = Some(Notice {
                    text: "경로를 복사했습니다".into(),
                    error: false,
                });
            }
            PathBarEvent::Commit(text) => self.commit_path(ctx, p, &text),
            PathBarEvent::RequestCompletions => {
                let cwd = self.panes[p].tab().path.clone();
                let show_hidden = self.show_hidden;
                let generation = self.jobs.next_generation();
                let Some(edit) = self.path_edit[p].as_mut() else {
                    return;
                };
                edit.pending_completions = Some(generation);
                let text = edit.text.clone();
                let anchor = edit.anchor().map(|(t, a)| (t.to_owned(), a.to_path_buf()));
                self.jobs.spawn(ctx, move || {
                    let anchor = anchor.as_ref().map(|(t, a)| (t.as_str(), a.as_path()));
                    let home = home_dir();
                    JobResult::Completions {
                        pane: p,
                        generation,
                        paths: path_input::complete(
                            &text,
                            anchor,
                            &cwd,
                            home.as_deref(),
                            env_var,
                            show_hidden,
                            MAX_COMPLETIONS,
                        ),
                    }
                });
            }
            PathBarEvent::Activated => {}
        }
    }

    /// Leaves path editing and gives the keyboard back to the list.
    fn close_path_edit(&mut self, ctx: &egui::Context, p: usize) {
        self.path_edit[p] = None;
        let field = egui::Id::new(("pane", p)).with("edit");
        ctx.memory_mut(|m| m.surrender_focus(field));
    }

    /// `Enter` in the path field: expands the text and checks it in the
    /// background; [`Self::finish_commit`] acts on the answer.
    fn commit_path(&mut self, ctx: &egui::Context, p: usize, text: &str) {
        let cwd = self.panes[p].tab().path.clone();
        let generation = self.jobs.next_generation();
        let Some(edit) = self.path_edit[p].as_mut() else {
            return;
        };
        edit.pending_commit = Some(generation);
        let path =
            path_input::expand_anchored(text, edit.anchor(), &cwd, home_dir().as_deref(), env_var);
        self.jobs.spawn(ctx, move || JobResult::Resolved {
            pane: p,
            generation,
            resolved: path_input::resolve(path),
        });
    }

    /// Folder → go there; file → its folder with the cursor on it;
    /// missing → red field + error, keep editing.
    fn finish_commit(&mut self, ctx: &egui::Context, p: usize, resolved: Resolved) {
        match resolved {
            Resolved::Dir(dir) => {
                self.close_path_edit(ctx, p);
                self.go(ctx, p, dir, None);
            }
            Resolved::File { dir, name } => {
                self.close_path_edit(ctx, p);
                self.go(ctx, p, dir, Some(name));
            }
            Resolved::Missing(missing) => {
                if let Some(edit) = self.path_edit[p].as_mut() {
                    edit.error = true;
                    edit.pending_commit = None;
                }
                self.notice = Some(Notice {
                    text: format!("경로가 없습니다: {}", name::display(missing.as_os_str())),
                    error: true,
                });
            }
        }
    }

    fn pattern_dialog_ui(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.pattern_dialog.as_mut() else {
            return;
        };
        let field_id = egui::Id::new("pattern-field");
        let mut apply = false;
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("pattern-dialog")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.heading(if dialog.select {
                "패턴으로 선택"
            } else {
                "패턴으로 선택 해제"
            });
            ui.label("예: *.txt;*.rs  (폴더는 끝에 /)");
            let focused = ui.memory(|m| m.has_focus(field_id));
            if focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                apply = true;
            }
            let output = egui::TextEdit::singleline(&mut dialog.text)
                .id(field_id)
                .desired_width(f32::INFINITY)
                .show(ui);
            // Selected, so typing `*.txt` replaces the default `*.*`.
            if std::mem::take(&mut dialog.just_opened) {
                path_bar::focus_select_all(ui.ctx(), &output, field_id, &dialog.text);
            }
            ui.horizontal(|ui| {
                if ui.button("적용").clicked() {
                    apply = true;
                }
                if ui.button("취소").clicked() {
                    close = true;
                }
            });
        });
        if modal.should_close() {
            close = true;
        }
        if apply {
            let patterns = PatternSet::parse(&dialog.text);
            let select = dialog.select;
            self.panes[self.active]
                .tab_mut()
                .select_pattern(&patterns, select);
            close = true;
        }
        if close {
            self.pattern_dialog = None;
            ctx.memory_mut(|m| m.surrender_focus(field_id));
        }
    }

    fn recent_popup_ui(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(popup) = self.recent_popup.as_ref() else {
            return;
        };
        let anchor = self.path_bar_rect[popup.pane];
        let mut clicked = None;
        let area = egui::Area::new(egui::Id::new("recent-popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor.left_bottom())
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(anchor.width() - 12.0);
                    if popup.items.is_empty() {
                        ui.label(egui::RichText::new("이력 없음").color(pal.weak_fg));
                    }
                    for (i, (path, exists)) in popup.items.iter().enumerate() {
                        let key = if i < 9 {
                            format!("{} ", i + 1)
                        } else {
                            "  ".into()
                        };
                        let mut text = format!("{key}{}", name::display(path.as_os_str()));
                        // Unknown until checked: shown as present.
                        let missing = *exists == Some(false);
                        if missing {
                            text.push_str("  (없음)");
                        }
                        let mut rich = egui::RichText::new(text);
                        rich = if i == popup.selected {
                            rich.color(pal.cursor_fg).background_color(pal.cursor_bg)
                        } else if missing {
                            rich.color(pal.hidden_fg).italics()
                        } else {
                            rich.color(pal.text_fg)
                        };
                        let resp = ui.add(egui::Label::new(rich).sense(egui::Sense::CLICK));
                        if resp.clicked() {
                            clicked = Some(i);
                        }
                    }
                });
            });
        if let Some(i) = clicked {
            self.open_recent(ctx, i);
        } else if area.response.clicked_elsewhere() {
            self.recent_popup = None;
        }
    }

    fn status_bar(&self, ui: &mut egui::Ui, pal: &Palette) {
        let tab = self.panes[self.active].tab();
        ui.horizontal(|ui| {
            let mut info = format!("항목 {}개", tab.entry_count());
            if tab.selection_len() > 0 {
                let size = format::size(tab.selection_size(), platform::SIZE_UNIT_BASE);
                info.push_str(&format!(" · 선택 {}개 ({size})", tab.selection_len()));
            }
            ui.label(info);
            ui.separator();
            // Priority: quick search > notice (error/info) > listing state.
            if self.quick_search.is_active() || self.quick_search.failed {
                ui.label(format!("검색: {}▏", self.quick_search.text()));
            }
            if let Some(n) = &self.notice {
                let color = if n.error { pal.error_fg } else { pal.weak_fg };
                ui.label(egui::RichText::new(&n.text).color(color));
            } else if !self.quick_search.is_active() {
                match &tab.load {
                    LoadState::Loading => {
                        ui.label(egui::RichText::new("불러오는 중…").color(pal.weak_fg));
                    }
                    LoadState::Failed { message, .. } => {
                        ui.label(
                            egui::RichText::new(format!("오류: {message}")).color(pal.error_fg),
                        );
                    }
                    LoadState::Ready if tab.skipped > 0 => {
                        let text = format!("항목 {}개를 읽지 못했습니다", tab.skipped);
                        ui.label(egui::RichText::new(text).color(pal.warn_fg));
                    }
                    LoadState::Ready => {}
                }
            }
            if self.show_hidden {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new("숨김 파일 표시").color(pal.weak_fg));
                });
            }
        });
    }
}

fn env_var(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

fn home_dir() -> Option<PathBuf> {
    directories::UserDirs::new().map(|d| d.home_dir().to_path_buf())
}

/// Home folder, else the current directory, else the file system root.
fn start_dir() -> PathBuf {
    home_dir()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| Path::new(std::path::MAIN_SEPARATOR_STR).to_path_buf())
}

impl eframe::App for RustPaneApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive_background(ctx);

        // External changes: re-read both panes when the window comes back.
        let regained_focus = ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::WindowFocused(true)))
        });
        if regained_focus {
            for p in 0..2 {
                self.refresh(ctx, p);
            }
        }

        if self.pattern_dialog.is_none() {
            self.handle_input(ctx);
        }
        if let Some(wait) = self.quick_search.tick(Instant::now()) {
            ctx.request_repaint_after(wait);
        }

        let pal = Palette::for_visuals(&ctx.style().visuals);
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| self.status_bar(ui, &pal));
        let mut outputs = Vec::with_capacity(2);
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.columns(2, |cols| {
                for (p, col) in cols.iter_mut().enumerate() {
                    let active = p == self.active;
                    let id = egui::Id::new(("pane", p));
                    let edit = self.path_edit[p].as_mut();
                    let out = view::pane_ui(col, id, self.panes[p].tab_mut(), edit, active, &pal);
                    outputs.push((p, out));
                }
            });
        });
        for (p, out) in outputs {
            self.apply_pane_output(ctx, p, out);
        }
        self.recent_popup_ui(ctx, &pal);
        self.pattern_dialog_ui(ctx);

        // Let the IME compose for quick search while the list has the
        // keyboard (no text field focused). Candidate window by the list.
        if ctx.memory(|m| m.focused().is_none()) && self.pattern_dialog.is_none() {
            let list = self.list_rect[self.active];
            ctx.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    rect: list,
                    cursor_rect: egui::Rect::from_min_size(
                        list.left_bottom(),
                        egui::vec2(1.0, 1.0),
                    ),
                })
            });
        }
    }
}
