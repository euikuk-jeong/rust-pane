//! UI state and screen composition.
//!
//! Keep file system work out of this module: call into `crate::filesystem`
//! so that logic stays testable without a GUI. Listings run on background
//! threads ([`loader`]) so slow drives never freeze the window.

mod keys;
mod loader;
pub mod pane;
mod theme;
mod view;

use std::ffi::OsString;
use std::path::PathBuf;

use eframe::egui;

use crate::filesystem::format;
use crate::platform;
use keys::{Action, Move};
use loader::{Loader, Target};
use pane::{LoadState, Pane};
use theme::Palette;
use view::PaneOutput;

const IS_MAC: bool = cfg!(target_os = "macos");

pub struct RustPaneApp {
    panes: [Pane; 2],
    /// Index into `panes` of the pane that receives keys.
    active: usize,
    show_hidden: bool,
    loader: Loader,
    /// Rows per page per pane, from the last frame's layout.
    page_rows: [usize; 2],
}

impl RustPaneApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let start = start_dir();
        let mut app = Self {
            panes: [Pane::new(&start), Pane::new(&start)],
            active: 0,
            show_hidden: false,
            loader: Loader::new(),
            page_rows: [1, 1],
        };
        for pane in 0..2 {
            app.navigate(&cc.egui_ctx, pane, start.clone(), None);
        }
        app
    }

    fn target(&self, pane: usize) -> Target {
        Target {
            pane,
            tab: self.panes[pane].active,
        }
    }

    fn navigate(
        &mut self,
        ctx: &egui::Context,
        pane: usize,
        path: PathBuf,
        focus: Option<OsString>,
    ) {
        let generation = self.loader.next_generation();
        let target = self.target(pane);
        self.panes[pane]
            .tab_mut()
            .navigate(path.clone(), focus, generation);
        self.loader.spawn(ctx, target, generation, path, false);
    }

    fn refresh(&mut self, ctx: &egui::Context, pane: usize) {
        let generation = self.loader.next_generation();
        let target = self.target(pane);
        let tab = self.panes[pane].tab_mut();
        tab.refresh(generation);
        let path = tab.path.clone();
        self.loader.spawn(ctx, target, generation, path, true);
    }

    fn receive_listings(&mut self) {
        while let Some(done) = self.loader.try_recv() {
            let Target { pane, tab } = done.target;
            if let Some(tab) = self.panes[pane].tabs.get_mut(tab) {
                tab.apply(done.generation, done.result, self.show_hidden);
            }
        }
    }

    fn set_show_hidden(&mut self, show: bool) {
        self.show_hidden = show;
        for tab in self.panes.iter_mut().flat_map(|p| p.tabs.iter_mut()) {
            tab.set_show_hidden(show);
        }
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        // A focused widget (text field later: path bar, dialogs) owns keys.
        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let actions: Vec<Action> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|ev| match ev {
                    egui::Event::Key {
                        key,
                        physical_key,
                        pressed: true,
                        modifiers,
                        ..
                    } => keys::action_for(*key, *physical_key, *modifiers, IS_MAC),
                    _ => None,
                })
                .collect()
        });
        for action in actions {
            self.apply_action(ctx, action);
        }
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
            Action::Enter => {
                // Files: open with the OS default app comes in M1-b.
                if let Some((path, focus)) = tab.enter_target() {
                    self.navigate(ctx, p, path, focus);
                }
            }
            Action::Parent => {
                if let Some((path, focus)) = tab.parent_target() {
                    self.navigate(ctx, p, path, focus);
                }
            }
            Action::SwitchPane => self.active = 1 - p,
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
        }
    }

    fn apply_pane_output(&mut self, ctx: &egui::Context, p: usize, out: PaneOutput) {
        self.page_rows[p] = out.page_rows;
        if out.interacted {
            self.active = p;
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
            // Files: open with the OS default app comes in M1-b.
            if let Some((path, focus)) = tab.enter_target() {
                self.navigate(ctx, p, path, focus);
            }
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
            match &tab.load {
                LoadState::Loading => {
                    ui.label(egui::RichText::new("불러오는 중…").color(pal.weak_fg));
                }
                LoadState::Failed { message, .. } => {
                    ui.label(egui::RichText::new(format!("오류: {message}")).color(pal.error_fg));
                }
                LoadState::Ready if tab.skipped > 0 => {
                    let text = format!("항목 {}개를 읽지 못했습니다", tab.skipped);
                    ui.label(egui::RichText::new(text).color(pal.warn_fg));
                }
                LoadState::Ready => {}
            }
            if self.show_hidden {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new("숨김 파일 표시").color(pal.weak_fg));
                });
            }
        });
    }
}

/// Home folder, else the current directory, else the file system root.
fn start_dir() -> PathBuf {
    directories::UserDirs::new()
        .map(|d| d.home_dir().to_path_buf())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from(std::path::MAIN_SEPARATOR_STR))
}

impl eframe::App for RustPaneApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive_listings();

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

        self.handle_keys(ctx);

        let pal = Palette::for_visuals(&ctx.style().visuals);
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| self.status_bar(ui, &pal));
        let mut outputs = Vec::with_capacity(2);
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.columns(2, |cols| {
                for (p, col) in cols.iter_mut().enumerate() {
                    let active = p == self.active;
                    let id = egui::Id::new(("pane", p));
                    let out = view::pane_ui(col, id, self.panes[p].tab_mut(), active, &pal);
                    outputs.push((p, out));
                }
            });
        });
        for (p, out) in outputs {
            self.apply_pane_output(ctx, p, out);
        }
    }
}
