//! UI state and screen composition.
//!
//! Keep file system work out of this module: call into `crate::filesystem`
//! so that logic stays testable without a GUI. Listings ([`loader`]) and
//! every other disk access ([`jobs`]) run on background threads so slow
//! drives never freeze the window.

mod about;
mod buttons;
mod clipboard;
mod command_line;
mod context_menu;
mod dialogs;
mod drop;
mod elide;
mod external_apps;
mod fonts;
mod glyphs;
mod grid;
mod help;
mod history;
mod html;
mod icons;
mod jobs;
mod jobs_window;
mod json;
mod keys;
mod layers;
mod layout;
mod loader;
mod markdown;
mod multi_rename;
pub mod pane;
mod path_bar;
mod preview;
mod properties;
mod quick_search;
mod rename;
mod saver;
mod search;
mod sidebar;
mod status;
mod tab_bar;
mod tabs;
mod tasks;
mod theme;
mod thumbs;
mod view;
mod window_state;

pub use about::window_title;

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::config::{
    self, Accent, ColumnWidths, PaneSettings, Settings, TabLock, TabSettings, Theme,
};
use crate::filesystem::external::{self, Launch};
use crate::filesystem::matcher::PatternSet;
use crate::filesystem::ops::delete::Mode;
use crate::filesystem::ops::dest;
use crate::filesystem::ops::queue::{JobId, JobSpec, Queue};
use crate::filesystem::ops::size::{FolderSize, folder_size};
use crate::filesystem::ops::transfer::{Answer, Choice, Kind, Policy};
use crate::filesystem::ops::{self, OpError};
use crate::filesystem::path_input::{self, Resolved};
use crate::filesystem::sort::SortOrder;
use crate::filesystem::{self, format, listing, name};
use crate::platform;
use crate::platform::file_clipboard::{self, Pathless};
use crate::platform::shell::{self, Picked, ShellTarget};
use clipboard::FileClip;
use command_line::{CommandEvent, CommandLine};
use context_menu::{BgPick, Command, ContextMenu, Facts, MenuEvent, Target as MenuTarget};
use dialogs::{
    CloseTabAsk, Confirm, ConflictOutcome, DeleteConfirm, ExternalAsk, ImportAsk, NewFolder,
    Outcome, PanelAction, RenameLockAsk, TrashFailed,
};
use history::History;
use jobs::{JobResult, Jobs};
use keys::Action;
use layers::Layer;
use loader::{Loader, Target};
use pane::{Lock, Pane, TabState};
use path_bar::{PathBarEvent, PathEdit};
use properties::Properties;
use quick_search::QuickSearch;
use rename::RenameEdit;
use saver::Saver;
use sidebar::{Places, SidebarOutput};
use status::{Notice, ViewPrefs};
use tab_bar::{TabEvent, TabInfo};
use tabs::{Close, LockKind};
use tasks::{PaneStamp, Task, TaskKind, Tasks};
use theme::Palette;
use view::{DragFiles, PaneOutput, RenameEvent};
use window_state::{Place, WindowState};

const IS_MAC: bool = cfg!(target_os = "macos");
/// Second re-read after a Windows shell menu command.
const SHELL_REFRESH_DELAY: Duration = Duration::from_millis(1500);
/// After a Windows shell menu, how long and how often to give egui its
/// pointer position back (E2E retest 4: a nudge sent 100 ms or more after
/// the menu closed worked 20/20).
const POINTER_NUDGE_FOR: Duration = Duration::from_millis(1500);
const POINTER_NUDGE_EVERY: Duration = Duration::from_millis(100);
const IS_WINDOWS: bool = cfg!(windows);
/// Path bar suggestions shown at most.
const MAX_COMPLETIONS: usize = 50;
/// How often changed settings are written while running (also on exit).
const SAVE_INTERVAL: Duration = Duration::from_secs(2);
/// `F4` on more files than this asks first.
const EXTERNAL_ASK_OVER: usize = 20;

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
    /// How the arrow and page keys move per pane, from the last frame's
    /// layout (rows, list columns, thumbnail grid).
    steps: [grid::Steps; 2],
    /// Thumbnails of both panes' thumbnail views.
    thumbs: thumbs::Thumbs,
    icons: icons::Icons,
    /// Thumbnail side in points (settings).
    thumbnail_size: f32,
    thumbnails_on_network: bool,
    /// Line numbers in every text preview (settings).
    preview_line_numbers: bool,
    path_edit: [Option<PathEdit>; 2],
    command_line: [CommandLine; 2],
    path_bar_rect: [egui::Rect; 2],
    list_rect: [egui::Rect; 2],
    quick_search: QuickSearch,
    recent_popup: Option<RecentPopup>,
    pattern_dialog: Option<PatternDialog>,
    notice: Option<Notice>,
    /// Errors from background work (opening files).
    notice_tx: Sender<String>,
    notice_rx: Receiver<String>,
    help_open: bool,
    /// While rows are dragged: the folder a drop would go into now, set
    /// by the place under the pointer each frame.
    drop_hover: Option<PathBuf>,
    /// The pointer hint's kind for (folder, keys), `None` = refused there:
    /// saves disk looks every frame.
    drop_kind_memo: Option<(PathBuf, drop::Keys, Option<Kind>)>,
    /// ⚙ "정보…" window.
    about: Option<about::About>,
    /// ⚙ "F4 연결 앱…".
    apps_editor: Option<external_apps::Editor>,

    // File operations.
    /// `None` if the worker thread could not start (shown at startup).
    queue: Option<Queue>,
    tasks: Tasks,
    /// Jobs window shown (when there are jobs). Opens on each new job.
    panel_open: bool,
    jobs_window: jobs_window::JobsWindow,
    confirm: Option<Confirm>,
    new_folder: Option<NewFolder>,
    rename: Option<RenameEdit>,
    /// The conflict dialog is shown: opened by the user (badge,
    /// `Cmd/Ctrl+J`) or by itself when nothing else is going on
    /// ([`layers::may_auto_open`]).
    conflict_open: bool,
    /// The question last shown (job, ask): hidden with `Esc`, it does not
    /// open by itself again; the next question does.
    conflict_shown: Option<(JobId, u64)>,
    /// Last key or text input, for the auto-open quiet time.
    last_key: Instant,
    conflict_apply_rest: bool,
    delete: Option<DeleteConfirm>,
    /// "Close the locked tab?"
    close_tab_ask: Option<CloseTabAsk>,
    /// Tab menu "이름 바꾸기/잠금…".
    rename_lock_ask: Option<RenameLockAsk>,
    /// Right-click (or `Shift+F10`) menu of a pane's list.
    context_menu: Option<ContextMenu>,
    /// The main window's Windows `HWND`, for the shell menu (set every
    /// frame; `None` on other systems).
    hwnd: Option<isize>,
    /// When to re-read both panes after a Windows shell menu command.
    shell_refresh_at: Option<Instant>,
    /// The Windows shell menu that is up (its outcome comes later).
    shell_pending: Option<ShellPending>,
    /// After the shell menu: until when to give egui its pointer position
    /// back, and when to look next (see [`Self::pointer_nudge`]).
    pointer_nudge: Option<(Instant, Instant)>,
    /// Properties window.
    properties: Option<Properties>,
    /// `F3` windows, each its own OS window.
    previews: Vec<preview::PreviewWindow>,
    /// `F4` on many files, waiting for an answer.
    external_ask: Option<ExternalAsk>,
    /// ⚙ "설정 가져오기…": the picked file, waiting for an answer.
    import_ask: Option<ImportAsk>,
    /// `Ctrl+M` window (one at a time).
    rename_window: Option<multi_rename::RenameWindow>,
    /// `Alt+F7` file search window (one).
    search_window: Option<search::SearchWindow>,
    /// Steps of the last multi rename, for its undo (this run only).
    last_rename: Option<Vec<filesystem::multi_rename::Step>>,
    /// Cursor row on screen per pane, from the last frame.
    cursor_rect: [Option<egui::Rect>; 2],
    /// Asked after a trash job, when no other dialog or edit is open.
    trash_failed: Option<TrashFailed>,
    /// Later failures while one question is on screen, asked after it.
    trash_failed_next: VecDeque<TrashFailed>,
    /// Items on the app's own clipboard (`Cmd/Ctrl+C`/`X`).
    clipboard: Option<FileClip>,
    /// Clipboard shortcut presses and releases (see [`keys::ClipKeys`]).
    clip_keys: keys::ClipKeys,
    /// Folder size count running: generation, pane, cancel flag.
    size_job: Option<(u64, usize, Arc<AtomicBool>)>,

    // Settings (written to the file; see `snapshot`).
    theme: Theme,
    accent: Accent,
    show_sidebar: bool,
    show_drive_tabs: bool,
    show_tab_bar_always: bool,
    confirm_trash: bool,
    right_click_shell_menu: bool,
    sidebar_width: f32,
    split: f32,
    columns: ColumnWidths,
    zoom: f32,
    favorites: Vec<PathBuf>,
    /// Last normal (not maximized) window size and position.
    window: WindowState,
    /// `F4` apps (⚙ "F4 연결 앱…").
    external_apps: config::ExternalApps,
    /// `Ctrl+M` last rules and presets.
    multi_rename: config::MultiRenameSettings,
    /// `Alt+F7` searches, newest first (saved).
    search_history: Vec<config::SavedSearch>,
    /// Commands run from the command fields, newest first (saved).
    command_history: Vec<String>,
    /// `None`: do not write (no config folder, or a file we must not
    /// overwrite: unreadable, or from a newer version).
    saver: Option<Saver>,
    /// The settings file; `None` when there is no config folder.
    settings_path: Option<PathBuf>,
    /// What was last queued; `None` after a failed write (retry).
    last_saved: Option<Settings>,
    last_save_check: Instant,
    /// Last write error shown, so a retry loop does not repeat it.
    save_error: Option<String>,

    home: Option<PathBuf>,
    volumes: Vec<PathBuf>,
    volumes_generation: u64,
    /// Kind and space of `volumes`, as far as known.
    volume_info: HashMap<PathBuf, platform::volumes::Info>,
    /// Volumes asked and not answered yet: a dead network drive is not
    /// asked again while a thread waits on it.
    volumes_asked: HashSet<PathBuf>,
}

impl RustPaneApp {
    /// `settings_path`: where to save; `None` disables saving.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        startup: config::Startup,
        settings_path: Option<PathBuf>,
    ) -> Self {
        let ctx = &cc.egui_ctx;
        let mut warnings = Vec::new();
        if let Some(w) = fonts::install(ctx) {
            warnings.push(w);
        }
        theme::install_style(ctx, startup.settings.accent);
        // Never overwrite a file we could not read, or one with keys we do
        // not know or could not parse (newer version, hand edits): saving
        // would drop them.
        let unreadable = startup.warning.is_some() && startup.moved_broken_to.is_none();
        let foreign = !startup.unknown_keys.is_empty()
            || !startup.invalid_keys.is_empty()
            || startup.settings.version > config::CURRENT_VERSION;
        if !startup.invalid_keys.is_empty() {
            warnings.push(format!(
                "설정 파일의 다음 항목은 형식이 잘못되어 무시합니다: {}",
                startup.invalid_keys.join(", ")
            ));
        }
        if let Some(w) = &startup.warning {
            warnings.push(w.clone());
        }
        if !startup.unknown_keys.is_empty() {
            warnings.push(format!(
                "설정 파일에 알 수 없는 항목이 있습니다: {}",
                startup.unknown_keys.join(", ")
            ));
        } else if startup.settings.version > config::CURRENT_VERSION {
            warnings.push("새 버전의 설정 파일입니다".into());
        }
        if unreadable || foreign {
            warnings.push("이번 실행에서는 설정을 저장하지 않습니다".into());
        }
        let saver = settings_path
            .clone()
            .filter(|_| !(unreadable || foreign))
            .map(|path| Saver::new(ctx, path));
        let wake = ctx.clone();
        let queue = match Queue::new(move || wake.request_repaint()) {
            Ok(q) => Some(q),
            Err(e) => {
                warnings.push(format!("파일 작업을 시작하지 못했습니다: {e}"));
                None
            }
        };

        let s = startup.settings;
        if s.window.is_some_and(|w| w.maximized) {
            start_zoomed(cc);
        }
        ctx.set_theme(theme_preference(s.theme));
        ctx.set_zoom_factor(s.zoom);
        let home = home_dir();
        let start = start_dir();
        let panes = [0, 1].map(|i| restore_pane(s.panes.get(i), &start));
        let (notice_tx, notice_rx) = channel();
        let mut app = Self {
            panes,
            active: s.active_pane.min(1),
            show_hidden: s.show_hidden,
            loader: Loader::new(home.clone()),
            jobs: Jobs::new(),
            steps: [grid::Steps::default(); 2],
            thumbs: thumbs::Thumbs::new(s.thumbnails_on_network),
            icons: icons::Icons::new(),
            thumbnail_size: s.thumbnail_size,
            thumbnails_on_network: s.thumbnails_on_network,
            preview_line_numbers: s.preview_line_numbers,
            path_edit: [None, None],
            command_line: Default::default(),
            path_bar_rect: [egui::Rect::NOTHING; 2],
            list_rect: [egui::Rect::NOTHING; 2],
            quick_search: QuickSearch::default(),
            recent_popup: None,
            pattern_dialog: None,
            notice: (!warnings.is_empty()).then(|| Notice {
                text: warnings.join(" · "),
                error: true,
            }),
            notice_tx,
            notice_rx,
            help_open: false,
            drop_hover: None,
            drop_kind_memo: None,
            queue,
            tasks: Tasks::default(),
            panel_open: false,
            jobs_window: jobs_window::JobsWindow::new(),
            confirm: None,
            new_folder: None,
            rename: None,
            conflict_open: false,
            conflict_shown: None,
            last_key: Instant::now(),
            conflict_apply_rest: false,
            delete: None,
            close_tab_ask: None,
            rename_lock_ask: None,
            context_menu: None,
            hwnd: None,
            shell_refresh_at: None,
            shell_pending: None,
            pointer_nudge: None,
            properties: None,
            previews: Vec::new(),
            external_ask: None,
            import_ask: None,
            about: None,
            apps_editor: None,
            rename_window: None,
            search_window: None,
            last_rename: None,
            cursor_rect: [None, None],
            trash_failed: None,
            trash_failed_next: VecDeque::new(),
            clipboard: None,
            clip_keys: keys::ClipKeys::default(),
            size_job: None,
            theme: s.theme,
            accent: s.accent,
            show_sidebar: s.show_sidebar,
            show_drive_tabs: s.show_drive_tabs,
            show_tab_bar_always: s.show_tab_bar_always,
            confirm_trash: s.confirm_trash,
            right_click_shell_menu: s.right_click_shell_menu,
            sidebar_width: s.sidebar_width,
            split: s.split,
            columns: s.columns,
            zoom: s.zoom,
            favorites: s.favorites.clone(),
            window: WindowState::new(s.window),
            external_apps: s.external_apps.clone(),
            multi_rename: s.multi_rename.clone(),
            search_history: {
                let mut h = s.search_history.clone();
                h.truncate(config::SEARCH_HISTORY_MAX);
                h
            },
            command_history: {
                let mut h = s.command_history.clone();
                h.truncate(config::COMMAND_HISTORY_MAX);
                h
            },
            saver,
            settings_path,
            last_saved: Some(s),
            last_save_check: Instant::now(),
            save_error: None,
            home,
            volumes: Vec::new(),
            volumes_generation: 0,
            volume_info: HashMap::new(),
            volumes_asked: HashSet::new(),
        };
        for pane in 0..2 {
            let path = app.panes[pane].tab().path.clone();
            // A folder gone since last run: nearest ancestor, else home.
            app.load(ctx, pane, path, None, true);
        }
        app.refresh_volumes(ctx);
        app
    }

    /// Current state as the settings file stores it.
    fn snapshot(&self) -> Settings {
        Settings {
            version: config::CURRENT_VERSION,
            theme: self.theme,
            accent: self.accent,
            show_hidden: self.show_hidden,
            show_sidebar: self.show_sidebar,
            show_drive_tabs: self.show_drive_tabs,
            show_tab_bar_always: self.show_tab_bar_always,
            confirm_trash: self.confirm_trash,
            right_click_shell_menu: self.right_click_shell_menu,
            zoom: self.zoom,
            sidebar_width: self.sidebar_width,
            split: self.split,
            active_pane: self.active,
            thumbnail_size: self.thumbnail_size,
            thumbnails_on_network: self.thumbnails_on_network,
            preview_line_numbers: self.preview_line_numbers,
            favorites: self.favorites.clone(),
            columns: self.columns,
            window: self.window.geometry(),
            external_apps: self.external_apps.clone(),
            multi_rename: self.multi_rename.clone(),
            search_history: self.search_history.clone(),
            command_history: self.command_history.clone(),
            panes: self
                .panes
                .iter()
                .map(|p| {
                    let (back, forward, recent) = p.history.to_saved();
                    PaneSettings {
                        path: Some(p.tab().path.clone()),
                        sort: p.tab().sort,
                        back,
                        forward,
                        recent,
                        active_tab: p.active,
                        tabs: p.tabs.iter().map(tab_settings).collect(),
                    }
                })
                .collect(),
        }
    }

    /// The snapshot to write, if it differs from what was last queued.
    fn changed_snapshot(&self) -> Option<Settings> {
        let snap = self.snapshot();
        (self.last_saved.as_ref() != Some(&snap)).then_some(snap)
    }

    /// Queues a write (background thread) when the settings changed, at
    /// most once per [`SAVE_INTERVAL`]. A failed write is retried at the
    /// next interval; its error is shown once.
    fn save_settings(&mut self) {
        let Some(saver) = self.saver.as_ref() else {
            return;
        };
        if let Some(e) = saver.try_error() {
            self.last_saved = None;
            if self.save_error.as_ref() != Some(&e) {
                self.notice = Some(Notice {
                    text: format!("설정을 저장하지 못했습니다: {e}"),
                    error: true,
                });
                self.save_error = Some(e);
            }
        }
        if self.last_save_check.elapsed() < SAVE_INTERVAL {
            return;
        }
        self.last_save_check = Instant::now();
        if let Some(snap) = self.changed_snapshot() {
            if saver.save(snap.clone()) {
                self.last_saved = Some(snap);
            }
        }
    }

    /// Records window size and position (OS logical points) while it is
    /// in its normal state, so maximizing keeps the size to return to.
    fn track_window(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let zoom = ctx.zoom_factor();
        self.zoom = zoom;
        let (inner, outer, maximized, other) = ctx.input(|i| {
            let vp = i.viewport();
            (
                vp.inner_rect,
                vp.outer_rect,
                // macOS: egui knows it only as it was at the start.
                window_zoomed(frame).unwrap_or(vp.maximized.unwrap_or(false)),
                vp.minimized == Some(true) || vp.fullscreen == Some(true),
            )
        });
        if other {
            self.window.away();
            return;
        }
        // egui rects are in zoomed UI points; the OS wants unzoomed.
        let place = Place {
            size: inner.map(|r| [r.width() * zoom, r.height() * zoom]),
            pos: outer.map(|r| [r.min.x * zoom, r.min.y * zoom]),
        };
        if let Some(wait) = self.window.seen(place, maximized, Instant::now()) {
            ctx.request_repaint_after(wait);
        }
    }

    fn refresh_volumes(&mut self, ctx: &egui::Context) {
        let generation = self.jobs.next_generation();
        self.volumes_generation = generation;
        self.jobs.spawn(ctx, move || JobResult::Volumes {
            generation,
            list: platform::volumes::list(),
        });
    }

    /// Kind and space of every volume again, each on its own thread. The
    /// old numbers stay until the new ones come.
    fn refresh_volume_info(&mut self, ctx: &egui::Context) {
        for path in &self.volumes {
            if self.volumes_asked.contains(path) {
                continue;
            }
            let asked = path.clone();
            let started = self.jobs.spawn(ctx, move || JobResult::VolumeInfo {
                info: platform::volumes::info(&asked),
                path: asked,
            });
            if started {
                self.volumes_asked.insert(path.clone());
            }
        }
    }

    /// Drive tabs: volumes, plus home on macOS/Linux (`~`).
    fn drive_tabs(&self) -> Vec<view::DriveTab> {
        let info = |p: &PathBuf| self.volume_info.get(p).copied().unwrap_or_default();
        let volume = |p: &PathBuf| view::DriveTab {
            path: p.clone(),
            label: sidebar::place_label(p),
            info: info(p),
        };
        let mut v: Vec<view::DriveTab> = self.volumes.iter().map(volume).collect();
        if !IS_WINDOWS {
            if let Some(home) = &self.home {
                // The space of the volume home is on.
                let on = layout::best_match(&self.volumes, home);
                v.push(view::DriveTab {
                    path: home.clone(),
                    label: "~".into(),
                    info: on.map(|i| info(&self.volumes[i])).unwrap_or_default(),
                });
            }
        }
        v
    }

    fn prefs(&self) -> ViewPrefs {
        ViewPrefs {
            theme: self.theme,
            accent: self.accent,
            show_hidden: self.show_hidden,
            show_sidebar: self.show_sidebar,
            show_drive_tabs: self.show_drive_tabs,
            show_tab_bar_always: self.show_tab_bar_always,
            confirm_trash: self.confirm_trash,
            right_click_shell_menu: self.right_click_shell_menu,
        }
    }

    fn apply_prefs(&mut self, ctx: &egui::Context, prefs: ViewPrefs) {
        if prefs.theme != self.theme {
            self.theme = prefs.theme;
            ctx.set_theme(theme_preference(prefs.theme));
        }
        if prefs.accent != self.accent {
            self.accent = prefs.accent;
            theme::install_style(ctx, prefs.accent);
            // This frame is partly drawn in the old color.
            ctx.request_repaint();
        }
        if prefs.show_hidden != self.show_hidden {
            self.set_show_hidden(prefs.show_hidden);
        }
        self.show_sidebar = prefs.show_sidebar;
        self.show_drive_tabs = prefs.show_drive_tabs;
        self.show_tab_bar_always = prefs.show_tab_bar_always;
        self.confirm_trash = prefs.confirm_trash;
        self.right_click_shell_menu = prefs.right_click_shell_menu;
    }

    fn apply_sidebar_output(&mut self, ctx: &egui::Context, out: SidebarOutput) {
        let p = self.active;
        if out.drop_hover.is_some() {
            self.drop_hover = out.drop_hover;
        }
        if let Some((files, dest)) = out.dropped {
            self.drop_files(ctx, files, dest, None);
        }
        if let Some(path) = out.navigate {
            self.quick_search.end();
            self.notice = None;
            self.go(ctx, p, path, None);
        }
        if out.add_favorite {
            let path = self.panes[p].tab().path.clone();
            if !self.favorites.contains(&path) {
                self.favorites.push(path);
            }
        }
        if let Some(i) = out.remove_favorite {
            if i < self.favorites.len() {
                self.favorites.remove(i);
            }
        }
        if out.collapse {
            self.show_sidebar = false;
        }
    }

    fn target(&self, pane: usize) -> Target {
        Target {
            pane,
            tab: self.panes[pane].tab().id,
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
        // A count for the folder being left is of no use any more.
        if self.size_job.as_ref().is_some_and(|(_, p, _)| *p == pane) {
            self.cancel_size_job();
            self.notice = None;
        }
        // One spelling per folder: `C:\Users\EKJEON~1` (often from
        // `%TEMP%`) would not match the sidebar's home.
        let path = platform::long_path(&path);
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
        let path = platform::long_path(&path);
        let from = self.panes[pane].tab().path.clone();
        self.panes[pane].history.visit(&from, &path);
        self.tab_for_move(ctx, pane, &path);
        self.load(ctx, pane, path, focus, false);
    }

    /// Before a user move of `pane` to `path`: a fixed-locked tab stays
    /// where it is, and the move happens in a new tab right of it.
    fn tab_for_move(&mut self, ctx: &egui::Context, pane: usize, path: &Path) {
        if self.panes[pane].redirects(path) {
            self.leave_tab(ctx, pane);
            let sort = self.panes[pane].tab().sort;
            self.panes[pane].open_tab(path.to_path_buf(), sort);
        }
    }

    /// The active tab of `pane` is about to be hidden: what belongs to it
    /// on screen ends (path field, rename, quick search, size count).
    fn leave_tab(&mut self, ctx: &egui::Context, pane: usize) {
        if self.path_edit[pane].is_some() {
            self.close_path_edit(ctx, pane);
        }
        if self.rename.as_ref().is_some_and(|r| r.pane == pane) {
            self.end_rename(ctx);
        }
        if pane == self.active {
            self.quick_search.end();
        }
        if self.size_job.as_ref().is_some_and(|(_, p, _)| *p == pane) {
            self.cancel_size_job();
        }
    }

    /// A tab of `pane` became active: listed the first time it shows,
    /// re-read after that (it may be stale).
    fn show_tab(&mut self, ctx: &egui::Context, pane: usize) {
        // A free-locked tab comes back at its locked folder (items 8·9).
        if let Some(home) = self.panes[pane].tab().home_to_return() {
            self.go(ctx, pane, home, None);
            return;
        }
        let tab = self.panes[pane].tab();
        if tab.unlisted() {
            let path = tab.path.clone();
            self.load(ctx, pane, path, None, true);
        } else {
            self.refresh(ctx, pane);
        }
    }

    /// Switches `pane` to tab `index`.
    fn activate_tab(&mut self, ctx: &egui::Context, pane: usize, index: usize) {
        if index == self.panes[pane].active || index >= self.panes[pane].tabs.len() {
            return;
        }
        self.leave_tab(ctx, pane);
        self.panes[pane].active = index;
        self.show_tab(ctx, pane);
    }

    /// `Cmd/Ctrl+T`, `+`: a new tab with `path` (the current folder).
    fn new_tab(&mut self, ctx: &egui::Context, pane: usize, path: PathBuf) {
        self.leave_tab(ctx, pane);
        let sort = self.panes[pane].tab().sort;
        self.panes[pane].open_tab(path, sort);
        self.show_tab(ctx, pane);
    }

    fn cycle_tab(&mut self, ctx: &egui::Context, pane: usize, forward: bool) {
        if self.panes[pane].tabs.len() < 2 {
            return;
        }
        self.leave_tab(ctx, pane);
        self.panes[pane].cycle(forward);
        self.show_tab(ctx, pane);
    }

    /// Close request (`Cmd/Ctrl+W`, `×`, middle click, menu): the lock
    /// rules decide.
    fn request_close_tab(&mut self, ctx: &egui::Context, pane: usize, index: usize) {
        match self.panes[pane].close_check(index) {
            Close::Yes => self.close_tab(ctx, pane, index),
            Close::Last => {}
            Close::Pinned => {
                self.notice = Some(Notice {
                    text: "경로 변경 허용 잠금 탭은 닫을 수 없습니다. 잠금을 먼저 푸세요".into(),
                    error: false,
                });
            }
            Close::Ask => {
                let tab = &self.panes[pane].tabs[index];
                self.close_tab_ask = Some(CloseTabAsk {
                    pane,
                    tab: tab.id,
                    title: tab.title(),
                    just_opened: true,
                });
            }
        }
    }

    fn close_tab(&mut self, ctx: &egui::Context, pane: usize, index: usize) {
        if index == self.panes[pane].active {
            self.leave_tab(ctx, pane);
        }
        if self.panes[pane].close_tab(index) {
            self.show_tab(ctx, pane);
        }
    }

    fn close_tab_dialog(&mut self, ctx: &egui::Context) {
        let Some(ask) = self.close_tab_ask.as_mut() else {
            return;
        };
        let pal = Palette::for_visuals(&ctx.style().visuals);
        match dialogs::close_tab_ui(ctx, ask, &pal) {
            Outcome::Open => {}
            Outcome::Cancel => self.close_tab_ask = None,
            Outcome::Run => {
                let Some(ask) = self.close_tab_ask.take() else {
                    return;
                };
                // The tab may be gone or moved since the question.
                if let Some(index) = self.panes[ask.pane].index_of(ask.tab) {
                    if self.panes[ask.pane].tabs.len() > 1 {
                        self.close_tab(ctx, ask.pane, index);
                    }
                }
            }
        }
    }

    fn rename_lock_dialog(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(ask) = self.rename_lock_ask.as_mut() else {
            return;
        };
        let outcome = dialogs::rename_lock_ui(ctx, ask, pal);
        if outcome == Outcome::Open {
            return;
        }
        let Some(ask) = self.rename_lock_ask.take() else {
            return;
        };
        ctx.memory_mut(|m| m.surrender_focus(egui::Id::new(dialogs::TAB_NAME_FIELD)));
        if outcome == Outcome::Run {
            // The tab may be gone or moved since the dialog opened.
            if let Some(index) = self.panes[ask.pane].index_of(ask.tab) {
                self.panes[ask.pane].rename_lock(index, &ask.text, ask.lock);
            }
        }
    }

    /// win `Ctrl+↑`, mac `Cmd+Enter`, middle click on a row: the cursor
    /// folder (else the current one) in a new tab.
    fn open_in_new_tab(&mut self, ctx: &egui::Context, pane: usize) {
        let tab = self.panes[pane].tab();
        let path = tab
            .cursor_entry()
            .filter(|e| e.is_dir())
            .map(|e| tab.path.join(&e.name))
            .unwrap_or_else(|| tab.path.clone());
        self.new_tab(ctx, pane, path);
    }

    fn apply_tab_events(&mut self, ctx: &egui::Context, p: usize, events: Vec<TabEvent>) {
        for event in events {
            match event {
                TabEvent::Activate(i) => self.activate_tab(ctx, p, i),
                TabEvent::Close(i) => self.request_close_tab(ctx, p, i),
                TabEvent::New => {
                    let path = self.panes[p].tab().path.clone();
                    self.new_tab(ctx, p, path);
                }
                TabEvent::Move { from, to } => self.panes[p].move_tab(from, to),
                TabEvent::DropHover(i) => {
                    self.drop_hover = self.panes[p].tabs.get(i).map(|t| t.path.clone());
                }
                TabEvent::DropFiles(i, files) => {
                    if let Some(dest) = self.panes[p].tabs.get(i).map(|t| t.path.clone()) {
                        self.drop_files(ctx, files, dest, None);
                    }
                }
                TabEvent::SetLock(i, kind) => self.panes[p].set_lock(i, kind),
                TabEvent::CloseOthers(keep) => {
                    let active_id = self.panes[p].tab().id;
                    let keeps_active = self.panes[p].tabs.get(keep).map(|t| t.id)
                        == Some(active_id)
                        || self.panes[p].tab().lock.is_locked();
                    if !keeps_active {
                        self.leave_tab(ctx, p);
                    }
                    if self.panes[p].close_others(keep) {
                        self.show_tab(ctx, p);
                    }
                }
                TabEvent::CopyToOther(i) => {
                    if let Some(tab) = self.panes[p].tabs.get(i) {
                        let copy = tabs::copy_of(tab);
                        self.panes[1 - p].add_tab(copy);
                    }
                }
                TabEvent::Duplicate(i) => {
                    if i < self.panes[p].tabs.len() {
                        self.leave_tab(ctx, p);
                        self.panes[p].duplicate_tab(i);
                        self.show_tab(ctx, p);
                    }
                }
                TabEvent::RenameLock(i) => {
                    if let Some(tab) = self.panes[p].tabs.get(i) {
                        let lock = match LockKind::of(&tab.lock) {
                            LockKind::None => LockKind::Fixed,
                            kind => kind,
                        };
                        self.rename_lock_ask = Some(RenameLockAsk {
                            pane: p,
                            tab: tab.id,
                            text: tab.title(),
                            lock,
                            just_opened: true,
                        });
                    }
                }
                TabEvent::CloseAll => {
                    // The active tab stays: no tab switch.
                    self.panes[p].close_all();
                }
                TabEvent::CloseDuplicates => {
                    self.panes[p].close_duplicates();
                }
                TabEvent::GoHome(i) => {
                    self.activate_tab(ctx, p, i);
                    if let Lock::Free { home } = self.panes[p].tab().lock.clone() {
                        if self.panes[p].tab().path != home {
                            self.go(ctx, p, home, None);
                        }
                    }
                }
            }
        }
    }

    /// What the tab bar of `pane` shows, if it shows.
    fn tab_infos(&self, pane: usize) -> Option<Vec<TabInfo>> {
        let p = &self.panes[pane];
        p.shows_tab_bar(self.show_tab_bar_always).then(|| {
            p.tabs
                .iter()
                .map(|t| TabInfo {
                    title: t.title(),
                    tooltip: name::display(t.path.as_os_str()),
                    lock: LockKind::of(&t.lock),
                    results: t.results.is_some(),
                    alone: p.tabs.len() == 1,
                })
                .collect()
        })
    }

    fn refresh(&mut self, ctx: &egui::Context, pane: usize) {
        let generation = self.loader.next_generation();
        let target = self.target(pane);
        let tab = self.panes[pane].tab_mut();
        tab.refresh(generation);
        let path = tab.path.clone();
        if tab.is_results() {
            // Its entries again; files new in those folders stay out.
            let names = tab.result_names();
            self.loader.spawn_list(ctx, target, generation, path, names);
        } else {
            self.loader.spawn(ctx, target, generation, path, true);
        }
    }

    fn receive_background(&mut self, ctx: &egui::Context) {
        while let Some(done) = self.loader.try_recv() {
            let Target { pane, tab } = done.target;
            if let Some(tab) = self.panes[pane].tab_by_id_mut(tab) {
                tab.apply(done.generation, done.result, self.show_hidden);
            }
        }
        while let Ok(text) = self.notice_rx.try_recv() {
            self.notice = Some(Notice { text, error: true });
        }
        while let Some(result) = self.jobs.try_recv() {
            self.apply_job(ctx, result);
        }
        while let Some(event) = self.queue.as_mut().and_then(Queue::try_recv) {
            if let Some(task) = self.tasks.apply(event) {
                self.finish_task(ctx, task);
            }
        }
    }

    /// A copy or move ended: message, then the cursor rules on the source
    /// pane (only if the user stayed put), then fresh listings.
    fn finish_task(&mut self, ctx: &egui::Context, task: Task) {
        let (text, error) = tasks::result_text(&task);
        self.notice = Some(Notice { text, error });
        // Copies and deletes change the free space.
        self.refresh_volume_info(ctx);
        if let (Some(stamp), Some(report)) = (&task.stamp, &task.report) {
            let tab = self.panes[stamp.pane].tab_by_id_mut(stamp.tab);
            if let Some(tab) = tab.filter(|t| t.path == stamp.path && t.moves() == stamp.moves) {
                tab.deselect_under(&report.done);
                // A result list keeps moved rows (under their new path).
                let stays = tab.is_results() && !report.moved.is_empty();
                if task.kind.removes_sources() && !stays {
                    // Moved-out and deleted rows vanish: the cursor goes
                    // to the next row that stays.
                    let gone: HashSet<OsString> = report
                        .done
                        .iter()
                        // As the list names them: a search result list by
                        // the path from its root.
                        .map(|p| pane::name_under(&stamp.path, p))
                        .collect();
                    let focus = tab.focus_after_removal(&gone);
                    tab.set_focus_after_load(focus);
                }
            }
        }
        if let Some(report) = &task.report {
            let moved: HashMap<&Path, &Path> = report
                .moved
                .iter()
                .map(|(from, to)| (from.as_path(), to.as_path()))
                .collect();
            self.follow_moves(&moved);
        }
        let offer = task.trash_failures();
        if !offer.is_empty() {
            let ask = TrashFailed {
                paths: offer,
                jobs: vec![task.id],
                stamp: task.stamp.clone(),
                just_opened: true,
            };
            match self.trash_failed.as_mut() {
                // Not shown yet: one question for both.
                Some(t) if t.just_opened => {
                    t.paths.extend(ask.paths);
                    t.jobs.extend(ask.jobs);
                }
                // On screen: its list must not change under the user.
                Some(_) => self.trash_failed_next.push_back(ask),
                None => self.trash_failed = Some(ask),
            }
        }
        if self.tasks.waiting().is_none() {
            self.conflict_open = false;
            self.conflict_apply_rest = false;
        }
        for p in 0..2 {
            self.refresh(ctx, p);
        }
    }

    /// Search result lists in any tab follow moved and renamed files.
    fn follow_moves(&mut self, moved: &HashMap<&Path, &Path>) {
        for tab in self.panes.iter_mut().flat_map(|p| p.tabs.iter_mut()) {
            tab.follow_moves(moved);
        }
    }

    /// After `F7`/`F2`: re-read the panes showing `dir` (or a result list,
    /// which may hold its files); the cursor in `pane` goes to `name`. In
    /// a result list it already followed ([`Self::follow_moves`]).
    fn refresh_after_change(
        &mut self,
        ctx: &egui::Context,
        pane: usize,
        dir: &Path,
        name: OsString,
    ) {
        for p in 0..2 {
            let tab = self.panes[p].tab_mut();
            let results = tab.is_results();
            if results || tab.path == dir {
                if p == pane && !results {
                    tab.set_focus_after_load(Some(name.clone()));
                }
                self.refresh(ctx, p);
            }
        }
    }

    fn apply_change(
        &mut self,
        ctx: &egui::Context,
        pane: usize,
        result: Result<PathBuf, OpError>,
        failed: &str,
    ) {
        match result {
            Ok(path) => {
                let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
                    return;
                };
                self.refresh_after_change(ctx, pane, dir, name.to_os_string());
            }
            Err(e) => {
                self.notice = Some(Notice {
                    text: format!("{failed}: {}", tasks::describe(&e)),
                    error: true,
                });
            }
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
            JobResult::Cd {
                pane,
                from,
                command,
                resolved,
            } => match resolved {
                // Not if the pane went elsewhere meanwhile.
                Resolved::Dir(dir) if self.panes[pane].tab().path == from => {
                    self.go(ctx, pane, dir, None);
                }
                Resolved::Dir(_) => {}
                // No such folder: the shell says why (or `cd a && b` runs).
                _ => self.run_in_terminal(ctx, from, command),
            },
            JobResult::Volumes { generation, list } => {
                if generation == self.volumes_generation {
                    self.volumes = list;
                    let volumes = &self.volumes;
                    self.volume_info.retain(|p, _| volumes.contains(p));
                    self.refresh_volume_info(ctx);
                }
            }
            JobResult::VolumeInfo { path, info } => {
                self.volumes_asked.remove(&path);
                if self.volumes.contains(&path) {
                    self.volume_info.insert(path, info);
                }
            }
            JobResult::Created { pane, result } => {
                self.apply_change(ctx, pane, result, "폴더를 만들지 못했습니다");
            }
            JobResult::Renamed { pane, from, result } => {
                if let Ok(to) = &result {
                    self.follow_moves(&HashMap::from([(&*from, &**to)]));
                }
                self.apply_change(ctx, pane, result, "이름을 바꾸지 못했습니다");
            }
            JobResult::FolderSizes {
                pane,
                generation,
                dir,
                sizes,
            } => self.apply_folder_sizes(pane, generation, dir, sizes),
            JobResult::DestChecked { generation, dest } => {
                if let Some(c) = self.confirm.as_mut() {
                    if c.check_done(generation, dest) {
                        self.run_confirm(ctx);
                    }
                }
            }
            JobResult::Properties {
                generation,
                info,
                total,
            } => {
                if let Some(p) = self.properties.as_mut() {
                    if p.generation == generation {
                        p.info = info;
                        p.total = total;
                    }
                }
            }
            // Dropped if the window was closed meanwhile.
            JobResult::Preview { id, result } => {
                if let Some(w) = self.previews.iter_mut().find(|w| w.id == id) {
                    w.set_loaded(ctx, result);
                }
            }
            JobResult::RenameItems {
                dir,
                items,
                existing,
            } => self.show_multi_rename(dir, items, existing),
            JobResult::MultiRenamed(run) => self.multi_renamed(ctx, run),
            JobResult::RenameUndone(undone) => self.rename_undone(ctx, undone),
            JobResult::CutChecked { seq, gone } => {
                let clip = self.clipboard.as_ref();
                let ours = clip.and_then(|c| c.system_seq) == Some(seq);
                let shared = clip.is_some_and(|c| c.shared);
                if gone && ours {
                    // Moved elsewhere: nothing left to paste, here or in
                    // Explorer; the lists drop them.
                    self.forget_clip();
                    let there = shared && file_clipboard::sequence() == seq;
                    if let (true, Some(hwnd)) = (there, self.hwnd) {
                        file_clipboard::clear(hwnd);
                    }
                    for p in 0..2 {
                        self.refresh(ctx, p);
                    }
                }
            }
        }
    }

    /// `F6`/`Shift+F6`: confirm dialog for the selection (or cursor entry) of
    /// the active pane into the other pane's folder.
    /// A search result list is no folder to put files in: `true` (with a
    /// notice) when `pane` shows one.
    fn refuse_into_results(&mut self, pane: usize) -> bool {
        let refuse = self.panes[pane].tab().is_results();
        if refuse {
            self.notice = Some(Notice {
                text: "검색 결과 목록에는 넣을 수 없습니다 (폴더로 가서 하세요)".into(),
                error: true,
            });
        }
        refuse
    }

    /// Sources that would land on one name in the target (items of a
    /// search result list from different folders): `true` with a notice.
    fn refuse_clash(&mut self, sources: &[PathBuf]) -> bool {
        let Some(clash) = pane::clashing_name(sources) else {
            return false;
        };
        self.notice = Some(Notice {
            text: format!(
                "같은 이름이 둘 이상입니다: {} (한 폴더에 넣을 수 없습니다)",
                name::display(&clash)
            ),
            error: true,
        });
        true
    }

    fn begin_transfer(&mut self, kind: Kind) {
        let p = self.active;
        if self.refuse_into_results(1 - p) {
            return;
        }
        let tab = self.panes[p].tab();
        let names = tab.operation_names();
        if names.is_empty() {
            return;
        }
        let sources: Vec<PathBuf> = names.iter().map(|n| tab.path.join(n)).collect();
        if self.refuse_clash(&sources) {
            return;
        }
        let dest = self.panes[1 - p].tab().path.clone();
        let mut confirm = Confirm::new(kind, sources, Some(self.stamp(p)), dest);
        confirm.is_dir = self.panes[p].tab().kinds_and_size(&names).0 == [true];
        self.confirm = Some(confirm);
    }

    fn stamp(&self, pane: usize) -> PaneStamp {
        let tab = self.panes[pane].tab();
        PaneStamp {
            pane,
            tab: tab.id,
            path: tab.path.clone(),
            moves: tab.moves(),
        }
    }

    /// Rows dropped into folder `dest` (a pane's list or folder row, a
    /// tab, a sidebar place): the copy/move dialog, the kind as Explorer
    /// picks it ([`drop::kind`]). `list_of`: dropped on that pane's list
    /// itself (a result list has no folder to take them).
    fn drop_files(
        &mut self,
        ctx: &egui::Context,
        files: DragFiles,
        dest: PathBuf,
        list_of: Option<usize>,
    ) {
        if list_of.is_some_and(|p| self.refuse_into_results(p)) {
            return;
        }
        if let Some(why) = drop::refusal(&files.paths, &dest) {
            self.notice = Some(Notice {
                text: why.into(),
                error: true,
            });
            return;
        }
        if self.refuse_clash(&files.paths) {
            return;
        }
        let from = (0..2).find(|&q| egui::Id::new(("pane", q)) == files.from);
        let keys = drop::Keys::from(&ctx.input(|i| i.modifiers), IS_MAC);
        let kind = drop::kind(&files.paths, &dest, keys);
        let stamp = from.map(|q| self.stamp(q));
        let is_dir = match (from, files.paths.as_slice()) {
            (Some(q), [one]) => one.file_name().is_some_and(|n| {
                self.panes[q].tab().kinds_and_size(&[n.to_os_string()]).0 == [true]
            }),
            _ => false,
        };
        let mut confirm = Confirm::new(kind, files.paths, stamp, dest);
        confirm.is_dir = is_dir;
        self.confirm = Some(confirm);
    }

    /// Files dropped from Explorer/Finder: into the pane under the pointer
    /// (the OS does not tell the modifiers: move on the same volume, else
    /// copy).
    fn drop_os_files(&mut self, ctx: &egui::Context) {
        let (paths, pos) = ctx.input(|i| {
            let paths: Vec<PathBuf> = i
                .raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect();
            (paths, i.pointer.latest_pos())
        });
        if paths.is_empty() {
            return;
        }
        // Another dialog or an edit field is open: a second modal there
        // could take the Enter meant for the visible one.
        let layer = layers::top(&self.open_layers(ctx));
        if !matches!(layer, Layer::List | Layer::QuickSearch | Layer::CommandLine) {
            self.notice = Some(Notice {
                text: "열린 창을 닫은 뒤 다시 끌어다 놓으세요".into(),
                error: true,
            });
            return;
        }
        // The OS cursor first: after a drag out and back in, egui's pointer
        // is where the drag left the window.
        let ppp = ctx.pixels_per_point();
        let pos = self
            .hwnd
            .and_then(shell::cursor_in)
            .map(|(x, y)| egui::pos2(x as f32 / ppp, y as f32 / ppp))
            .or(pos);
        let pane = pos
            .and_then(|pos| (0..2).find(|&q| self.list_rect[q].contains(pos)))
            .unwrap_or(self.active);
        if self.refuse_into_results(pane) {
            return;
        }
        let dest = self.panes[pane].tab().path.clone();
        // Also rows dragged out and back in (the drag went to Windows).
        if let Some(why) = drop::refusal(&paths, &dest) {
            self.notice = Some(Notice {
                text: why.into(),
                error: true,
            });
            return;
        }
        // The OS does not tell the keys: by volume only.
        let kind = drop::kind(&paths, &dest, drop::Keys::default());
        self.confirm = Some(Confirm::new(kind, paths, None, dest));
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(confirm) = self.confirm.as_mut() else {
            return;
        };
        if confirm.needs_check() {
            let generation = self.jobs.next_generation();
            confirm.start_check(generation);
            let path = confirm_dest(confirm);
            let started = self.jobs.spawn(ctx, move || JobResult::DestChecked {
                generation,
                dest: dest::check(&path),
            });
            // No thread for the check: run as before D2 (the job reports
            // a missing target) rather than wait for nothing.
            if !started && confirm.check_done(generation, dest::Dest::Unknown) {
                self.run_confirm(ctx);
                return;
            }
        }
        let Some(confirm) = self.confirm.as_mut() else {
            return;
        };
        match dialogs::confirm_ui(ctx, confirm, pal) {
            Outcome::Open => {}
            Outcome::Cancel => self.close_dialog_field(ctx, dialogs::CONFIRM_FIELD),
            Outcome::Run => self.run_confirm(ctx),
        }
    }

    fn run_confirm(&mut self, ctx: &egui::Context) {
        let Some(c) = self.confirm.take() else {
            return;
        };
        self.close_dialog_field(ctx, dialogs::CONFIRM_FIELD);
        self.submit(c);
    }

    fn submit(&mut self, c: Confirm) {
        let dest = confirm_dest(&c);
        let count = c.sources.len();
        let create = c.create();
        // Checked before it runs (the run is refused while not a name).
        let name = c.new_name().ok().flatten();
        let spec = JobSpec::Transfer {
            kind: c.kind,
            sources: c.sources,
            dest: dest.clone(),
            policy: c.policy,
            create,
            name,
        };
        self.submit_job(spec, c.kind.into(), count, Some(dest), c.stamp);
    }

    /// Queues a job and lists it in the job panel (which opens).
    fn submit_job(
        &mut self,
        spec: JobSpec,
        kind: TaskKind,
        count: usize,
        dest: Option<PathBuf>,
        stamp: Option<PaneStamp>,
    ) {
        let Some(queue) = self.queue.as_mut() else {
            self.notice = Some(Notice {
                text: "파일 작업을 시작할 수 없습니다".into(),
                error: true,
            });
            return;
        };
        let id = queue.submit(spec);
        self.tasks.add(Task {
            id,
            kind,
            count,
            dest,
            stamp,
            started: false,
            progress: Default::default(),
            ask: None,
            cancelling: false,
            report: None,
        });
        self.panel_open = true;
    }

    /// Closes a dialog and gives the keyboard back to the list.
    fn close_dialog_field(&mut self, ctx: &egui::Context, field: &str) {
        if field == dialogs::CONFIRM_FIELD {
            self.confirm = None;
        } else {
            self.new_folder = None;
        }
        let id = egui::Id::new(field);
        ctx.memory_mut(|m| m.surrender_focus(id));
    }

    fn new_folder_dialog(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(d) = self.new_folder.as_mut() else {
            return;
        };
        match dialogs::new_folder_ui(ctx, d, pal) {
            Outcome::Open => {}
            Outcome::Cancel => self.close_dialog_field(ctx, dialogs::NEW_FOLDER_FIELD),
            Outcome::Run => {
                let pane = d.pane;
                let name = OsString::from(&d.text);
                let parent = self.panes[pane].tab().path.clone();
                self.close_dialog_field(ctx, dialogs::NEW_FOLDER_FIELD);
                self.jobs.spawn(ctx, move || JobResult::Created {
                    pane,
                    result: ops::create_dir(&parent, &name),
                });
            }
        }
    }

    /// Opens a newly waiting conflict question when the user is not busy;
    /// otherwise looks again once the keyboard has rested.
    fn auto_open_conflict(&mut self, ctx: &egui::Context) {
        let Some(key) = self
            .tasks
            .waiting()
            .and_then(|t| t.ask.as_ref().map(|(ask, _)| (t.id, *ask)))
        else {
            return;
        };
        if self.conflict_open || self.conflict_shown == Some(key) {
            return;
        }
        let busy = ctx.wants_keyboard_input()
            || ctx.input(|i| i.pointer.any_down())
            || self.search_window.is_some()
            || self.rename_window.is_some();
        let rested = self.last_key.elapsed();
        let quiet = rested >= layers::AUTO_OPEN_QUIET;
        if layers::may_auto_open(&self.open_layers(ctx), busy, quiet) {
            self.conflict_open = true;
        } else {
            // Nothing else may repaint: look again later.
            ctx.request_repaint_after(
                layers::AUTO_OPEN_QUIET
                    .saturating_sub(rested)
                    .max(Duration::from_millis(200)),
            );
        }
    }

    /// Notes a key or text input for the auto-open quiet time. Called at
    /// the start of the frame: widgets consume the keys they use (the copy
    /// dialog's `Enter`), so later in the frame they are gone (E2E
    /// conflictauto C3).
    fn note_keys(&mut self, ctx: &egui::Context) {
        let typed = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key { pressed: true, .. } | egui::Event::Text(_)
                )
            })
        });
        if typed {
            self.last_key = Instant::now();
        }
    }

    fn conflict_dialog(&mut self, ctx: &egui::Context, pal: &Palette) {
        if !self.conflict_open {
            return;
        }
        let Some((id, ask, conflict)) = self
            .tasks
            .waiting()
            .and_then(|t| t.ask.clone().map(|(ask, c)| (t.id, ask, c)))
        else {
            return;
        };
        self.conflict_shown = Some((id, ask));
        match dialogs::conflict_ui(ctx, &conflict, &mut self.conflict_apply_rest, pal) {
            None => {}
            Some(ConflictOutcome::Hide) => self.conflict_open = false,
            Some(ConflictOutcome::Answer(choice)) => {
                let answer = Answer {
                    choice,
                    apply_to_rest: self.conflict_apply_rest,
                };
                if let Some(queue) = &self.queue {
                    queue.answer(ask, answer);
                }
                self.tasks.answered(id);
                if choice == Choice::Cancel {
                    self.tasks.mark_cancelling(id);
                }
                if answer.apply_to_rest {
                    self.conflict_apply_rest = false;
                }
            }
        }
    }

    fn delete_dialog(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(d) = self.delete.as_mut() else {
            return;
        };
        match dialogs::delete_ui(ctx, d, pal) {
            Outcome::Open => {}
            Outcome::Cancel => {
                self.delete = None;
                release_focus(ctx);
            }
            Outcome::Run => {
                let Some(d) = self.delete.take() else {
                    return;
                };
                release_focus(ctx);
                self.submit_delete(d.mode, d.sources, d.stamp);
            }
        }
    }

    /// Opens only over the plain list (no focus taken from an open dialog
    /// or edit field); waits otherwise.
    fn trash_failed_dialog(&mut self, ctx: &egui::Context, pal: &Palette) {
        if self.trash_failed.is_none() {
            return;
        }
        let shown = self.trash_failed.as_ref().is_some_and(|t| !t.just_opened);
        if !shown && !matches!(layers::top(&self.open_layers(ctx)), Layer::List) {
            return;
        }
        let Some(t) = self.trash_failed.as_mut() else {
            return;
        };
        match dialogs::trash_failed_ui(ctx, t, pal) {
            Outcome::Open => {}
            Outcome::Cancel => {
                let Some(t) = self.trash_failed.take() else {
                    return;
                };
                self.trash_failed = self.trash_failed_next.pop_front();
                release_focus(ctx);
                // Kept on purpose: no longer a failure to show.
                for id in &t.jobs {
                    self.tasks.resolve(*id, &t.paths);
                }
            }
            Outcome::Run => {
                let Some(t) = self.trash_failed.take() else {
                    return;
                };
                self.trash_failed = self.trash_failed_next.pop_front();
                release_focus(ctx);
                // Answered by the permanent delete job, which reports
                // its own failures.
                for id in &t.jobs {
                    self.tasks.resolve(*id, &t.paths);
                }
                self.submit_delete(Mode::Permanent, t.paths, t.stamp);
            }
        }
    }

    fn apply_panel_actions(&mut self, ctx: &egui::Context, actions: Vec<PanelAction>) {
        for action in actions {
            match action {
                PanelAction::Cancel(id) => {
                    if let Some(queue) = self.queue.as_mut() {
                        queue.cancel(id);
                    }
                    self.tasks.mark_cancelling(id);
                    // A waiting job is over at once: its end is read in
                    // the next frame.
                    ctx.request_repaint();
                }
                PanelAction::Dismiss(id) => self.tasks.dismiss(id),
                PanelAction::OpenConflict => {
                    // The question is asked in the main window.
                    self.conflict_open = true;
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
                }
                PanelAction::Hide => self.panel_open = false,
            }
        }
    }

    /// `F2`: edit the cursor entry's name in its row.
    fn begin_rename(&mut self, p: usize) {
        let Some(entry) = self.panes[p].tab().cursor_entry() else {
            return;
        };
        self.rename = Some(RenameEdit::new(p, &entry.name, entry.is_dir()));
        self.quick_search.end();
        // The row must be on screen for its field to be drawn.
        self.panes[p].tab_mut().scroll_to_cursor = true;
    }

    fn end_rename(&mut self, ctx: &egui::Context) {
        if let Some(edit) = self.rename.take() {
            let field = view::rename_field_id(egui::Id::new(("pane", edit.pane)));
            ctx.memory_mut(|m| m.surrender_focus(field));
        }
    }

    /// `Enter` in the rename field: a bad name keeps editing with the
    /// reason shown; an unchanged one just closes.
    fn commit_rename(&mut self, ctx: &egui::Context) {
        let Some(edit) = self.rename.as_mut() else {
            return;
        };
        if let Some(problem) = edit.problem() {
            edit.error = Some(problem);
            return;
        }
        let Some(new_name) = edit.new_name() else {
            self.end_rename(ctx);
            return;
        };
        let pane = edit.pane;
        let from = edit.path(&self.panes[pane].tab().path);
        self.end_rename(ctx);
        self.jobs.spawn(ctx, move || JobResult::Renamed {
            pane,
            result: ops::rename(&from, &new_name),
            from,
        });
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
            // A Windows shortcut to a folder: go there in this pane, as
            // Total Commander does (the shell would open Explorer).
            if let Some(folder) = platform::shell::shortcut_folder(&file) {
                self.go(ctx, p, folder, None);
                return;
            }
            self.open_file(ctx, file);
        } else if let Some((path, focus)) = tab.enter_target() {
            self.go(ctx, p, path, focus);
        }
    }

    /// What is open, for [`layers::top`]. An open path field counts even
    /// when egui has just taken its focus away (Esc, a press on its
    /// suggestion list): that key or click belongs to the field, which
    /// settles it while drawn.
    fn open_layers(&self, ctx: &egui::Context) -> layers::Open {
        layers::Open {
            help: self.help_open,
            dialog: self.pattern_dialog.is_some()
                || self.confirm.is_some()
                || self.new_folder.is_some()
                || self.delete.is_some()
                || self.close_tab_ask.is_some()
                || self.rename_lock_ask.is_some()
                || self.properties.is_some()
                || self.external_ask.is_some()
                || self.import_ask.is_some()
                || self.about.is_some()
                || self.apps_editor.is_some()
                || self.trash_failed.as_ref().is_some_and(|t| !t.just_opened)
                || (self.conflict_open && self.tasks.waiting().is_some()),
            menu: egui::Popup::is_any_open(ctx) || self.context_menu.is_some(),
            recent_popup: self.recent_popup.is_some(),
            path_completions: self
                .path_edit
                .iter()
                .flatten()
                .any(|e| !e.completions.is_empty()),
            path_edit: self.path_edit.iter().any(Option::is_some),
            rename: self.rename.is_some(),
            command_line: (0..2).any(|p| ctx.memory(|m| m.has_focus(command_field_id(p)))),
            quick_search: self.quick_search.is_active(),
        }
    }

    /// Keys for the list (and quick search on it).
    fn handle_input(&mut self, ctx: &egui::Context, clip: keys::ClipFrame) {
        // `Shift` up: every tab chooses select/deselect again at its next
        // `Shift+arrow` (a pane switched to while `Shift` was down too).
        if !ctx.input(|i| i.modifiers.shift) {
            for pane in &mut self.panes {
                pane.tabs.iter_mut().for_each(TabState::end_shift);
            }
        }
        // A focused text field owns the keyboard.
        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        // Clipboard shortcuts come as their own events (see `ClipKeys`).
        let m = ctx.input(|i| i.modifiers);
        let clip_action = match clip.clip {
            Some(c) => keys::clip_action(c, m, IS_WINDOWS),
            None => clip.silent_paste.then_some(Action::ClipPaste),
        };
        if let Some(action) = clip_action {
            self.quick_search.end();
            self.notice = None;
            self.apply_action(ctx, action);
        }
        let events = ctx.input(|i| i.events.clone());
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
                    repeat,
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
                        skip_text = true;
                        // A held `←/→` stops at the list's edge.
                        if *repeat && (action.once_per_press() || self.enters_command_line(action))
                        {
                            continue;
                        }
                        self.quick_search.end();
                        self.notice = None;
                        self.apply_action(ctx, action);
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

    /// Whether `action` is an `←/→` that goes to the command field.
    fn enters_command_line(&self, action: Action) -> bool {
        let Action::Move { to, extend } = action else {
            return false;
        };
        let tab = self.panes[self.active].tab();
        let steps = self.steps[self.active];
        command_line::enters(to, extend, tab.cursor(), tab.row_count(), steps)
    }

    fn apply_command_event(&mut self, ctx: &egui::Context, p: usize, event: CommandEvent) {
        let leave = |ctx: &egui::Context| {
            ctx.memory_mut(|m| m.surrender_focus(command_field_id(p)));
        };
        match event {
            CommandEvent::Run(command) => {
                leave(ctx);
                self.command_line[p].text.clear();
                command_line::remember(&mut self.command_history, &command);
                self.run_command(ctx, p, command);
            }
            CommandEvent::Leave { switch } => {
                leave(ctx);
                if switch {
                    self.set_active(1 - p);
                }
            }
            CommandEvent::Activated => {}
        }
    }

    /// A command from pane `p`'s field: `cd` to a folder moves the pane,
    /// anything else runs in a terminal in the pane's folder.
    fn run_command(&mut self, ctx: &egui::Context, p: usize, command: String) {
        let from = self.panes[p].tab().path.clone();
        let Some(folder) = command_line::cd_argument(&command, IS_WINDOWS) else {
            self.run_in_terminal(ctx, from, command);
            return;
        };
        let path = path_input::expand(folder, &from, home_dir().as_deref(), env_var);
        self.jobs.spawn(ctx, move || JobResult::Cd {
            pane: p,
            from,
            command,
            resolved: path_input::resolve(path),
        });
    }

    /// Off the UI thread; a failure becomes a notice.
    fn run_in_terminal(&self, ctx: &egui::Context, dir: PathBuf, command: String) {
        let tx = self.notice_tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Err(e) = platform::terminal::run(&dir, &command) {
                let _ = tx.send(format!("명령을 실행하지 못했습니다 ({e})"));
                ctx.request_repaint();
            }
        });
    }

    fn type_search(&mut self, text: &str, now: Instant) {
        let tab = self.panes[self.active].tab_mut();
        self.quick_search.type_text(tab, text, now);
        self.after_search_input();
    }

    /// Typing replaces any message; a failed search shows in the status
    /// bar's search text.
    fn after_search_input(&mut self) {
        self.notice = None;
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
        self.tab_for_move(ctx, p, &path);
        // Missing folders fall back to the nearest existing ancestor.
        self.load(ctx, p, path, None, true);
    }

    fn apply_action(&mut self, ctx: &egui::Context, action: Action) {
        let p = self.active;
        let steps = self.steps[p];
        let show_hidden = self.show_hidden;
        let tab = self.panes[p].tab_mut();
        match action {
            Action::Move { to, extend } => {
                if command_line::enters(to, extend, tab.cursor(), tab.row_count(), steps) {
                    self.command_line[p].grab_focus = true;
                } else {
                    tab.move_by(to, extend, steps);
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
                    self.tab_for_move(ctx, p, &path);
                    self.load(ctx, p, path, None, true);
                }
            }
            Action::NewTab => {
                let path = tab.path.clone();
                self.new_tab(ctx, p, path);
            }
            Action::CloseTab => {
                let index = self.panes[p].active;
                self.request_close_tab(ctx, p, index);
            }
            Action::NextTab => self.cycle_tab(ctx, p, true),
            Action::PrevTab => self.cycle_tab(ctx, p, false),
            Action::OpenInNewTab => self.open_in_new_tab(ctx, p),
            Action::ContextMenu => self.open_menu_from_keyboard(ctx, p),
            Action::Properties => self.properties_of_selection(ctx, p),
            Action::View(mode) => {
                tab.view = mode;
                tab.scroll_to_cursor = true;
            }
            Action::Preview => self.open_preview(ctx, p),
            Action::OpenExternal => self.open_external(ctx, p),
            Action::Search => self.open_search(p),
            Action::MultiRename => self.open_multi_rename(ctx, p),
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
            Action::Help => self.help_open = true,
            Action::ToggleSidebar => {
                match layout::sidebar_toggled(self.show_sidebar, window_width(ctx)) {
                    Some(show) => self.show_sidebar = show,
                    None => {
                        self.notice = Some(Notice {
                            text: sidebar::NO_ROOM.into(),
                            error: false,
                        });
                    }
                }
            }
            Action::CopyFiles => self.begin_transfer(Kind::Copy),
            Action::MoveFiles => self.begin_transfer(Kind::Move),
            Action::Rename => self.begin_rename(p),
            Action::NewFolder => {
                if !self.refuse_into_results(p) {
                    let under_cursor = self.panes[p].tab().cursor_entry();
                    let folder = under_cursor.filter(|e| e.is_dir());
                    self.new_folder = Some(NewFolder::new(p, folder.map(|e| e.name.as_os_str())));
                }
            }
            Action::Jobs => {
                if self.tasks.waiting().is_some() {
                    self.conflict_open = true;
                } else {
                    self.panel_open = true;
                    self.jobs_window.raise();
                }
            }
            Action::Trash => self.begin_delete(Mode::Trash),
            Action::DeleteForever => self.begin_delete(Mode::Permanent),
            Action::FolderSize => self.count_folder_sizes(ctx, p),
            Action::ClipCopy | Action::ClipCut => {
                let names = tab.operation_names();
                if names.is_empty() {
                    return;
                }
                let kind = if action == Action::ClipCut {
                    Kind::Move
                } else {
                    Kind::Copy
                };
                let mut clip = FileClip::new(kind, tab.path.clone(), names);
                // Also for Explorer's paste (Windows). If that fails the
                // app's own paste still works, until something newer comes
                // to the OS clipboard.
                let mut failed = false;
                if let (true, Some(hwnd)) = (file_clipboard::CAN, self.hwnd) {
                    let cut = kind == Kind::Move;
                    let put = file_clipboard::put(hwnd, &clip.sources(), cut);
                    clip.shared = put.is_ok();
                    failed = put.is_err();
                    clip.system_seq = Some(put.unwrap_or_else(|_| file_clipboard::sequence()));
                }
                // A cut's hint is not a notice: the status bar shows it
                // while the cut files wait (`status_message`), so it goes
                // when they do, however that happens (E2E sysclip retest
                // 2: a notice outlived a cut that Explorer pasted).
                self.notice = if failed {
                    Some(Notice {
                        text: clip.not_shared_text(),
                        error: true,
                    })
                } else {
                    (kind == Kind::Copy).then(|| Notice {
                        text: clip.hint(IS_MAC),
                        error: false,
                    })
                };
                self.clipboard = Some(clip);
            }
            Action::ClipPaste => self.paste(),
            Action::CopyNames | Action::CopyPaths => {
                let names = tab.operation_names();
                if names.is_empty() {
                    return;
                }
                let (text, what) = if action == Action::CopyNames {
                    (clipboard::names_text(&names), "이름")
                } else {
                    (clipboard::paths_text(&tab.path, &names), "경로")
                };
                ctx.copy_text(text);
                self.notice = Some(Notice {
                    text: format!("{what} {}개를 복사했습니다", names.len()),
                    error: false,
                });
            }
        }
    }

    /// `F8`/`Delete`/`Shift+Delete`: the confirm dialog, or straight to
    /// the trash when its confirmation is turned off.
    fn begin_delete(&mut self, mode: Mode) {
        let p = self.active;
        let tab = self.panes[p].tab();
        let names = tab.operation_names();
        if names.is_empty() {
            return;
        }
        let sources: Vec<PathBuf> = names.iter().map(|n| tab.path.join(n)).collect();
        let stamp = Some(self.stamp(p));
        if mode == Mode::Trash && !self.confirm_trash {
            self.submit_delete(mode, sources, stamp);
            return;
        }
        let (is_dir, files_size) = tab.kinds_and_size(&names);
        self.delete = Some(DeleteConfirm {
            mode,
            sources,
            is_dir,
            files_size,
            stamp,
            just_opened: true,
        });
    }

    fn submit_delete(&mut self, mode: Mode, sources: Vec<PathBuf>, stamp: Option<PaneStamp>) {
        let spec = JobSpec::Delete {
            mode,
            sources: sources.clone(),
        };
        self.submit_job(spec, mode.into(), sources.len(), None, stamp);
    }

    /// `Cmd/Ctrl+V`: copy or move the clipboard items into the active
    /// pane's folder, no confirm dialog, conflicts asked. Copies pasted
    /// into their own folder are made next to them (`a-복사본.txt`).
    /// What `Ctrl+V` pastes: the app's files, unless the OS clipboard
    /// got something newer; then the files on it (copied or cut in
    /// Explorer), if any.
    fn clip_to_paste(&mut self) -> Option<FileClip> {
        if !file_clipboard::CAN {
            return self.clipboard.clone();
        }
        let seq = file_clipboard::sequence();
        if let Some(c) = &self.clipboard {
            // Ours is still there, or nothing newer came since it could
            // not be put there.
            if c.system_seq.is_none_or(|s| s == seq) {
                return Some(c.clone());
            }
        }
        let files = file_clipboard::take()?;
        let kind = if files.cut { Kind::Move } else { Kind::Copy };
        let mut clip = FileClip::from_paths(kind, &files.paths)?;
        clip.system_seq = Some(seq);
        Some(clip)
    }

    /// Back in the app with cut files on the OS clipboard (Windows): were
    /// they moved meanwhile? Explorer's paste moves them without changing
    /// the clipboard (E2E sysclip S2). Checked off the UI thread.
    fn check_cut_moved(&mut self, ctx: &egui::Context) {
        // The same signal as the re-read on return below: tracking
        // `i.focused` missed it on Windows (E2E sysclip retest 3).
        let back = ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::WindowFocused(true)))
        });
        let Some(c) = self.clipboard.as_ref().filter(|c| c.kind == Kind::Move) else {
            return;
        };
        let (true, Some(seq)) = (back, c.system_seq) else {
            return;
        };
        let sources = c.sources();
        self.jobs.spawn(ctx, move || JobResult::CutChecked {
            seq,
            gone: ops::all_gone(&sources),
        });
    }

    /// The OS clipboard got something else (Windows): the app's files
    /// there are no longer what pastes, nor shown as cut.
    /// No files to paste any more; the hint about them goes too, if it
    /// is still what the status bar says (E2E sysclip retest).
    fn forget_clip(&mut self) {
        if let Some(c) = self.clipboard.take() {
            if self
                .notice
                .as_ref()
                .is_some_and(|n| n.text == c.hint(IS_MAC))
            {
                self.notice = None;
            }
        }
    }

    fn drop_replaced_clip(&mut self) {
        if !file_clipboard::CAN {
            return;
        }
        let replaced = self
            .clipboard
            .as_ref()
            .and_then(|c| c.system_seq)
            .is_some_and(|s| s != file_clipboard::sequence());
        if replaced {
            self.forget_clip();
        }
    }

    /// Nothing with a path to paste (Windows): files on a camera or phone
    /// are copied, anything else gets a word why not.
    fn paste_pathless(&mut self) {
        if !file_clipboard::CAN {
            return;
        }
        let found = file_clipboard::take_pathless();
        let text = clipboard::pathless_text(&found);
        if let Pathless::Items { items, .. } = found {
            if self.refuse_into_results(self.active) {
                return;
            }
            let dest = self.panes[self.active].tab().path.clone();
            let count = items.len();
            let spec = JobSpec::Receive {
                items,
                dest: dest.clone(),
                policy: Policy::Ask,
            };
            self.submit_job(spec, TaskKind::Copy, count, Some(dest), None);
        }
        if let Some((text, error)) = text {
            self.notice = Some(Notice {
                text: text.into(),
                error,
            });
        }
    }

    fn paste(&mut self) {
        let Some(clip) = self.clip_to_paste() else {
            self.paste_pathless();
            return;
        };
        if self.refuse_into_results(self.active) {
            return;
        }
        let dest = self.panes[self.active].tab().path.clone();
        if let Some(problem) = clip.paste_problem(&dest) {
            self.notice = Some(Notice {
                text: problem.into(),
                error: true,
            });
            return;
        }
        // The source pane, if one still shows the folder (the active pane
        // first): its cursor follows like after a move.
        let stamp = [self.active, 1 - self.active]
            .into_iter()
            .find(|&q| self.panes[q].tab().path == clip.parent)
            .map(|q| self.stamp(q));
        let sources = clip.sources();
        if self.refuse_clash(&sources) {
            return;
        }
        if clip.kind == Kind::Copy && clip.all_in(&dest) {
            let spec = JobSpec::Duplicate {
                sources: sources.clone(),
                dir: dest.clone(),
            };
            self.submit_job(spec, TaskKind::Copy, sources.len(), Some(dest), stamp);
            return;
        }
        let spec = JobSpec::Transfer {
            kind: clip.kind,
            sources: sources.clone(),
            dest: dest.clone(),
            policy: Policy::Ask,
            create: false,
            name: None,
        };
        self.submit_job(spec, clip.kind.into(), sources.len(), Some(dest), stamp);
        // Cut items move once; copied ones can be pasted again.
        if clip.kind == Kind::Move {
            self.forget_clip();
            // As Explorer after a cut is pasted: nothing left to paste.
            if let (true, Some(hwnd)) = (clip.shared, self.hwnd) {
                file_clipboard::clear(hwnd);
            }
        }
    }

    /// `Alt+Shift+Enter`: count the selected (or cursor) folders in the
    /// background. A new count or a folder change drops the running one.
    fn count_folder_sizes(&mut self, ctx: &egui::Context, p: usize) {
        let tab = self.panes[p].tab();
        let names = tab.folder_targets();
        if names.is_empty() {
            self.notice = Some(Notice {
                text: "크기를 계산할 폴더가 없습니다".into(),
                error: false,
            });
            return;
        }
        let dir = tab.path.clone();
        self.cancel_size_job();
        let generation = self.jobs.next_generation();
        let cancel = Arc::new(AtomicBool::new(false));
        self.size_job = Some((generation, p, cancel.clone()));
        self.notice = Some(Notice {
            text: format!("폴더 크기 계산 중… ({}개)", names.len()),
            error: false,
        });
        let job_dir = dir.clone();
        self.jobs.spawn(ctx, move || {
            let mut sizes = Vec::with_capacity(names.len());
            for n in names {
                match folder_size(&job_dir.join(&n), &cancel) {
                    Some(size) => sizes.push((n, size)),
                    None => {
                        sizes.clear();
                        break;
                    }
                }
            }
            JobResult::FolderSizes {
                pane: p,
                generation,
                dir: job_dir,
                sizes,
            }
        });
    }

    fn cancel_size_job(&mut self) {
        if let Some((_, _, cancel)) = self.size_job.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn apply_folder_sizes(
        &mut self,
        pane: usize,
        generation: u64,
        dir: PathBuf,
        sizes: Vec<(OsString, FolderSize)>,
    ) {
        if self.size_job.as_ref().map(|(g, _, _)| *g) != Some(generation) {
            return;
        }
        self.size_job = None;
        let total = sizes
            .iter()
            .fold(FolderSize::default(), |a, (_, s)| FolderSize {
                bytes: a.bytes + s.bytes,
                files: a.files + s.files,
                folders: a.folders + s.folders,
                unreadable: a.unreadable + s.unreadable,
            });
        let count = sizes.len();
        let show_hidden = self.show_hidden;
        let tab = self.panes[pane].tab_mut();
        if tab.path == dir {
            let list = sizes.into_iter().map(|(n, s)| (n, s.bytes)).collect();
            tab.set_folder_sizes(list, show_hidden);
        }
        let size = format::size(total.bytes, platform::SIZE_UNIT_BASE);
        let mut text = format!(
            "폴더 {count}개: {size} (파일 {}개, 하위 폴더 {}개)",
            total.files, total.folders
        );
        if total.unreadable > 0 {
            text.push_str(&format!(", 읽지 못한 항목 {}개", total.unreadable));
        }
        self.notice = Some(Notice {
            text,
            error: total.unreadable > 0,
        });
    }

    fn apply_pane_output(&mut self, ctx: &egui::Context, p: usize, out: PaneOutput) {
        self.steps[p] = out.steps;
        if let Some(z) = out.thumbnail_zoom {
            let (lo, hi) = config::THUMBNAIL_SIZE_RANGE;
            self.thumbnail_size = (self.thumbnail_size * z).clamp(lo, hi);
        }
        self.path_bar_rect[p] = out.path_bar_rect;
        self.list_rect[p] = out.list_rect;
        self.cursor_rect[p] = out.cursor_rect;
        if let Some(columns) = out.columns {
            self.columns = columns;
        }
        if out.interacted {
            self.set_active(p);
            self.quick_search.end();
            self.notice = None;
        }
        for event in out.path_events {
            self.apply_path_event(ctx, p, event);
        }
        for event in out.command_events {
            self.apply_command_event(ctx, p, event);
        }
        if let Some(drive) = out.drive_clicked {
            self.go(ctx, p, drive, None);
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
                tab.click_row(row);
            }
        }
        if out.clicked_empty {
            tab.clear_selection();
        }
        if let Some(row) = out.double_clicked_row {
            tab.set_cursor(row);
            self.enter(ctx, p);
        }
        match out.rename {
            Some(RenameEvent::Commit) => self.commit_rename(ctx),
            Some(RenameEvent::Cancel) => self.end_rename(ctx),
            None => {}
        }
        if out.drop_hover.is_some() {
            self.drop_hover = out.drop_hover;
        }
        if let Some((files, dest)) = out.dropped {
            let list = dest == self.panes[p].tab().path;
            self.drop_files(ctx, files, dest, list.then_some(p));
        }
        // A folder row only; the cursor stays where it is.
        if let Some(row) = out.middle_clicked_row {
            let tab = self.panes[p].tab();
            let folder = match tab.row(row) {
                Some(pane::Row::Entry(e)) if e.is_dir() => Some(tab.path.join(&e.name)),
                _ => None,
            };
            if let Some(path) = folder {
                self.new_tab(ctx, p, path);
            }
        }
        if let Some((row, pos)) = out.context_menu {
            self.open_context_menu(ctx, p, row, pos, false);
        }
        // Last: they may switch the tab the events above were about.
        self.apply_tab_events(ctx, p, out.tab_events);
    }

    /// Opens the list menu of pane `p` (already active). `row`: the row
    /// right-clicked (or the cursor row, from the keyboard); `None` for
    /// empty space. A selected row targets the whole selection; another
    /// row gets the cursor and is the only target (the selection stays).
    fn open_context_menu(
        &mut self,
        ctx: &egui::Context,
        p: usize,
        row: Option<usize>,
        pos: egui::Pos2,
        keyboard: bool,
    ) {
        self.recent_popup = None;
        self.drop_replaced_clip();
        let can_paste = self.clipboard.is_some() || file_clipboard::can_paste();
        let tab = self.panes[p].tab_mut();
        // From the keyboard the menu acts like the shortcuts: on the
        // selection, else the cursor entry (review finding: it took the
        // unselected cursor row only). The row rule is for a right click.
        let names = if keyboard {
            Some(tab.operation_names()).filter(|n| !n.is_empty())
        } else {
            tab.menu_target(row)
        };
        let target = match names {
            Some(names) => MenuTarget::Items(names),
            None => MenuTarget::Folder,
        };
        let cursor_name = tab.cursor_name();
        let shell_first = self.right_click_shell_menu;
        let facts = match &target {
            MenuTarget::Items(names) => Facts {
                count: names.len(),
                folders: tab.folder_count(names),
                can_paste,
                shell: platform::shell::KIND,
                shell_first,
            },
            // A search result list's empty space is no folder: no
            // Windows menu for it.
            MenuTarget::Folder => Facts {
                can_paste,
                shell: if tab.is_results() {
                    platform::shell::Kind::None
                } else {
                    platform::shell::KIND
                },
                shell_first,
                ..Facts::default()
            },
        };
        // Windows: straight to Explorer's menu when the setting says so,
        // or for `Shift+right click` without it (then with its extended
        // verbs, as in Explorer); `Shift` with the setting gives this menu.
        let shift = !keyboard && ctx.input(|i| i.modifiers.shift);
        if context_menu::shell_menu_first(facts.shell, shell_first, shift) {
            self.show_shell_menu(ctx, p, target, pos, shift);
            return;
        }
        let mut menu = ContextMenu::new(p, target, facts, pos, keyboard);
        menu.cursor_name = cursor_name;
        self.context_menu = Some(menu);
    }

    /// Windows: Explorer's menu for `target` of pane `p` at `pos` (in
    /// points, window coordinates): the items, or the folder itself with
    /// the app's view and sort lines on top. Runs on the shell menu
    /// thread; the app keeps drawing, and [`Self::shell_menu_done`] takes
    /// the outcome.
    fn show_shell_menu(
        &mut self,
        ctx: &egui::Context,
        p: usize,
        target: MenuTarget,
        pos: egui::Pos2,
        extended: bool,
    ) {
        let Some(hwnd) = self.hwnd else {
            return;
        };
        let tab = self.panes[p].tab();
        let folder = tab.path.clone();
        let (shell_target, extra, picks, names) = match target {
            MenuTarget::Items(names) => (
                ShellTarget::Items(tab.paths_of(&names)),
                Vec::new(),
                Vec::new(),
                names,
            ),
            MenuTarget::Folder => {
                let (extra, picks) = context_menu::background_extras(
                    tab.view,
                    self.show_hidden,
                    tab.sort,
                    self.clipboard.is_some() || file_clipboard::can_paste(),
                );
                (
                    ShellTarget::Background(tab.path.clone()),
                    extra,
                    picks,
                    Vec::new(),
                )
            }
        };
        let ppp = ctx.pixels_per_point();
        let at = ((pos.x * ppp).round() as i32, (pos.y * ppp).round() as i32);
        let (tx, rx) = channel();
        let repaint = ctx.clone();
        platform::shell::shell_menu(
            hwnd,
            shell_target,
            extra,
            at,
            extended,
            Box::new(move |out| {
                let _ = tx.send(out);
                repaint.request_repaint();
            }),
        );
        self.shell_pending = Some(ShellPending {
            pane: p,
            folder,
            names,
            picks,
            rx,
        });
    }

    /// After the Windows shell menu: while egui has no pointer position,
    /// asks the OS for mouse moves again, every [`POINTER_NUDGE_EVERY`]
    /// until [`POINTER_NUDGE_FOR`] has passed. A nudge sent while the
    /// closing menu still takes the mouse is undone by a "mouse left"
    /// (E2E retests 2-4); looking again instead of guessing a delay works
    /// whatever the fade takes. It does not stop when the position is
    /// back: a late "mouse left" can still take it away.
    fn pointer_nudge(&mut self, ctx: &egui::Context) {
        let Some((until, next)) = self.pointer_nudge else {
            return;
        };
        let now = Instant::now();
        if now >= until {
            self.pointer_nudge = None;
            return;
        }
        let mut next = next;
        if now >= next {
            let known = ctx.input(|i| i.pointer.latest_pos().is_some());
            if let (false, Some(hwnd)) = (known, self.hwnd) {
                platform::shell::nudge_pointer(hwnd);
            }
            next = now + POINTER_NUDGE_EVERY;
        }
        self.pointer_nudge = Some((until, next));
        ctx.request_repaint_after(next.saturating_duration_since(now));
    }

    /// The outcome of the shell menu, once it is there. A command that ran
    /// may have changed both panes' folders: both are re-read.
    fn shell_menu_done(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.shell_pending.as_ref() else {
            return;
        };
        let out = match pending.rx.try_recv() {
            Ok(out) => out,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.shell_pending = None;
                return;
            }
        };
        let Some(ShellPending {
            pane: p,
            folder,
            names,
            picks,
            ..
        }) = self.shell_pending.take()
        else {
            return;
        };
        let now = Instant::now();
        self.pointer_nudge = Some((now + POINTER_NUDGE_FOR, now));
        match out {
            Ok(Picked::Nothing) => {}
            Ok(Picked::Ran) => {
                for q in 0..2 {
                    self.refresh(ctx, q);
                }
                // The shell may finish later (delete, zip run on its own
                // threads): read again once more.
                self.shell_refresh_at = Some(Instant::now() + SHELL_REFRESH_DELAY);
            }
            Ok(Picked::Rename) => {
                // One item: inline rename; several: the multi rename window.
                let tab = self.panes[p].tab_mut();
                let action = match names.as_slice() {
                    [one] if tab.put_cursor_on(one) => Action::Rename,
                    [_] => return,
                    _ => Action::MultiRename,
                };
                tab.menu_names = Some(names);
                self.apply_action(ctx, action);
                for tab in self.panes[p].tabs.iter_mut() {
                    tab.menu_names = None;
                }
            }
            // The app's delete, with its question. Only for the very paths
            // the menu was for: the pane may show another folder by now.
            Ok(Picked::Delete) => {
                if self.panes[p].tab().path != folder {
                    self.notice = Some(Notice {
                        text: "메뉴를 연 항목이 목록에 없습니다".into(),
                        error: true,
                    });
                    return;
                }
                self.set_active(p);
                self.panes[p].tab_mut().menu_names = Some(names);
                self.apply_action(ctx, Action::Trash);
                self.panes[p].tab_mut().menu_names = None;
            }
            Ok(Picked::Extra(id)) => {
                if let Some(&pick) = picks.get(usize::from(id)) {
                    self.run_background_pick(ctx, p, pick);
                }
            }
            Err(e) => {
                self.notice = Some(Notice {
                    text: format!("Windows 메뉴를 열 수 없습니다: {e}"),
                    error: true,
                });
            }
        }
    }

    /// One of the app's lines of the Windows menu for empty space.
    fn run_background_pick(&mut self, ctx: &egui::Context, p: usize, pick: BgPick) {
        self.set_active(p);
        let show_hidden = self.show_hidden;
        let tab = self.panes[p].tab_mut();
        let sort = tab.sort;
        match pick {
            BgPick::Run(cmd) => {
                if let Some(action) = cmd.action() {
                    self.apply_action(ctx, action);
                }
            }
            BgPick::Sort(key) => tab.set_sort(SortOrder { key, ..sort }, show_hidden),
            BgPick::Descending(descending) => {
                tab.set_sort(SortOrder { descending, ..sort }, show_hidden)
            }
        }
    }

    /// One thing the menu reported (mouse or keys).
    fn on_menu_event(&mut self, ctx: &egui::Context, event: MenuEvent) {
        match event {
            MenuEvent::Run(cmd) => self.run_menu_command(ctx, cmd),
            MenuEvent::Close => self.context_menu = None,
            MenuEvent::OpenSub { keyboard } => {
                let Some(menu) = self.context_menu.as_mut() else {
                    return;
                };
                let tab = self.panes[menu.pane].tab();
                let apps = match &menu.target {
                    MenuTarget::Items(names) => tab
                        .file_paths(names)
                        .first()
                        .map(|f| platform::shell::apps_for(f))
                        .unwrap_or_default(),
                    MenuTarget::Folder => Vec::new(),
                };
                menu.sub = Some(context_menu::SubMenu::new(apps, keyboard));
            }
            MenuEvent::OpenWithApp(i) => {
                let Some(menu) = self.context_menu.take() else {
                    return;
                };
                let MenuTarget::Items(names) = &menu.target else {
                    return;
                };
                let files = self.panes[menu.pane].tab().file_paths(names);
                let app = match menu.sub.as_ref().and_then(|s| s.apps.get(i)) {
                    Some(a) => a.path.clone(),
                    // "다른 앱…": the OS file dialog, in the apps folder.
                    None => match rfd::FileDialog::new()
                        .set_title("다음으로 열기")
                        .set_directory("/Applications")
                        .add_filter("앱", &["app"])
                        .pick_file()
                    {
                        Some(app) => app,
                        None => return,
                    },
                };
                if let Err(e) = platform::shell::open_with(&app, &files) {
                    self.notice = Some(Notice {
                        text: format!("열 수 없습니다: {e}"),
                        error: true,
                    });
                }
            }
        }
    }

    /// `Shift+F10`: the menu next to the cursor row (the folder menu on
    /// `..`), or at the top of the list if the row is not on screen.
    fn open_menu_from_keyboard(&mut self, ctx: &egui::Context, p: usize) {
        let cursor = self.panes[p].tab().cursor();
        let pos = match self.cursor_rect[p] {
            Some(r) => egui::pos2(r.left() + 40.0, r.bottom()),
            None => self.list_rect[p].left_top() + egui::vec2(40.0, 0.0),
        };
        self.open_context_menu(ctx, p, Some(cursor), pos, true);
    }

    /// Menu keys are consumed: an `Enter` that runs "휴지통으로" must not
    /// also press the button of the dialog it opens in the same frame.
    fn handle_menu_keys(&mut self, ctx: &egui::Context) {
        use egui::Key;
        let keys = [
            Key::ArrowDown,
            Key::ArrowUp,
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::Home,
            Key::End,
            Key::Enter,
            Key::Space,
            Key::Escape,
        ];
        for key in keys {
            if !ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)) {
                continue;
            }
            let Some(menu) = self.context_menu.as_mut() else {
                return;
            };
            if let Some(event) = menu.key(key) {
                self.on_menu_event(ctx, event);
            }
        }
    }

    fn context_menu_ui(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(menu) = self.context_menu.as_mut() else {
            return;
        };
        let checks = context_menu::Checks {
            hidden_shown: self.show_hidden,
            view: self.panes[menu.pane].tab().view,
        };
        if let Some(event) = context_menu::ui(ctx, menu, pal, IS_MAC, checks) {
            self.on_menu_event(ctx, event);
        }
    }

    /// Runs a menu command on the menu's target, then closes the menu.
    fn run_menu_command(&mut self, ctx: &egui::Context, cmd: Command) {
        let Some(menu) = self.context_menu.take() else {
            return;
        };
        let p = menu.pane;
        self.set_active(p);
        match cmd {
            Command::CopyFolderPath => {
                self.apply_path_event(ctx, p, PathBarEvent::CopyPath);
                return;
            }
            Command::FolderProperties => {
                let folder = self.panes[p].tab().path.clone();
                self.open_properties(ctx, folder, Vec::new(), 0);
                return;
            }
            Command::ShellMenu => {
                self.show_shell_menu(ctx, p, menu.target, menu.pos, false);
                return;
            }
            Command::RevealInFinder => {
                if let MenuTarget::Items(names) = &menu.target {
                    let paths = self.panes[p].tab().paths_of(names);
                    if let Err(e) = platform::shell::reveal(&paths) {
                        self.notice = Some(Notice {
                            text: format!("Finder에서 열 수 없습니다: {e}"),
                            error: true,
                        });
                    }
                }
                return;
            }
            _ => {}
        }
        let Some(action) = cmd.action() else {
            return;
        };
        let names = match menu.target {
            MenuTarget::Items(names) => Some(names),
            MenuTarget::Folder => None,
        };
        // Open, rename and new tab act on the cursor entry: put the cursor
        // on the menu's single target (or, for several, back where it was
        // when the menu opened). A refresh may have moved it meanwhile.
        let on_cursor = matches!(
            cmd,
            Command::Open | Command::Rename | Command::OpenInNewTab | Command::Preview
        );
        if on_cursor {
            let cursor_to = match names.as_deref() {
                Some([one]) => Some(one),
                _ => menu.cursor_name.as_ref(),
            };
            let tab = self.panes[p].tab_mut();
            let back = cursor_to.is_some_and(|n| tab.put_cursor_on(n));
            if !back {
                self.notice = Some(Notice {
                    text: "메뉴를 연 항목이 목록에 없습니다".into(),
                    error: true,
                });
                return;
            }
        }
        self.panes[p].tab_mut().menu_names = names;
        self.apply_action(ctx, action);
        // The tab may have changed (new tab, folder opened): clear on all.
        for tab in self.panes[p].tabs.iter_mut() {
            tab.menu_names = None;
        }
    }

    /// Properties of the active pane's selection (or cursor entry); the
    /// folder itself on `..`.
    fn properties_of_selection(&mut self, ctx: &egui::Context, p: usize) {
        let tab = self.panes[p].tab();
        let names = tab.operation_names();
        let folders = tab.folder_count(&names);
        let folder = tab.path.clone();
        self.open_properties(ctx, folder, names, folders);
    }

    fn open_properties(
        &mut self,
        ctx: &egui::Context,
        folder: PathBuf,
        names: Vec<OsString>,
        folders: usize,
    ) {
        let generation = self.jobs.next_generation();
        let props = Properties::new(folder, names, folders, generation);
        let paths = props.paths();
        let single = props.single();
        let cancel = props.cancel.clone();
        self.properties = Some(props);
        let started = self.jobs.spawn(ctx, move || {
            let info = single.then(|| filesystem::info::info(&paths[0]));
            let total = ops::size::total_size(&paths, &cancel);
            JobResult::Properties {
                generation,
                info,
                total,
            }
        });
        if !started {
            if let Some(p) = self.properties.as_mut() {
                p.info = Some(Err(std::io::Error::other("작업을 시작하지 못했습니다")));
            }
        }
    }

    fn properties_ui(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(p) = self.properties.as_mut() else {
            return;
        };
        if properties::ui(ctx, p, pal, platform::SIZE_UNIT_BASE) {
            self.properties = None;
        }
    }

    /// `F3`: the cursor file in a preview window (the selection does not
    /// matter). A file already open brings its window to the front.
    fn open_preview(&mut self, ctx: &egui::Context, p: usize) {
        let tab = self.panes[p].tab();
        let file = match tab.cursor_row() {
            Some(pane::Row::Entry(e)) if !e.is_dir() => e,
            // `..` is a folder too.
            Some(_) => {
                self.notice = Some(Notice {
                    text: "폴더는 미리볼 수 없습니다".into(),
                    error: false,
                });
                return;
            }
            None => return,
        };
        let path = tab.path.join(&file.name);
        self.preview_path(ctx, path);
    }

    /// Preview window for the file `path` (brought to the front if open).
    fn preview_path(&mut self, ctx: &egui::Context, path: PathBuf) {
        if let Some(w) = self.previews.iter_mut().find(|w| w.path == path) {
            w.focus = true;
            return;
        }
        let id = self.jobs.next_generation();
        let max_side = ctx
            .input(|i| i.max_texture_side)
            .min(preview::MAX_IMAGE_SIDE) as u32;
        let mut window = preview::PreviewWindow::new(id, path.clone());
        let started = self.jobs.spawn(ctx, move || JobResult::Preview {
            id,
            result: filesystem::preview::load(&path, max_side)
                .map(|content| preview::Loaded::from_content(content, &path)),
        });
        if !started {
            window.set_loaded(
                ctx,
                Err(std::io::Error::other("작업을 시작하지 못했습니다")),
            );
        }
        self.previews.push(window);
    }

    /// `F4`: the files of the selection (else the cursor file) in their
    /// external apps. Folders are skipped; many files ask first.
    fn open_external(&mut self, ctx: &egui::Context, p: usize) {
        let tab = self.panes[p].tab();
        let names = tab.operation_names();
        if names.is_empty() {
            return;
        }
        let files = tab.file_paths(&names);
        let skipped = names.len() - files.len();
        self.open_files_external(ctx, files, skipped);
    }

    /// `files` in their external apps; `skipped` folders were left out.
    fn open_files_external(&mut self, ctx: &egui::Context, files: Vec<PathBuf>, skipped: usize) {
        if files.is_empty() {
            self.notice = Some(Notice {
                text: "폴더는 외부 앱으로 열 수 없습니다".into(),
                error: false,
            });
            return;
        }
        if skipped > 0 {
            self.notice = Some(Notice {
                text: format!("폴더 {skipped}개는 건너뛰었습니다"),
                error: false,
            });
        }
        let launches = external::plan(&files, &self.external_apps, IS_MAC);
        if files.len() > EXTERNAL_ASK_OVER {
            self.external_ask = Some(ExternalAsk {
                launches,
                files: files.len(),
                just_opened: true,
            });
        } else {
            self.launch(ctx, launches);
        }
    }

    /// Starts the apps off the UI thread; failures become notices.
    fn launch(&self, ctx: &egui::Context, launches: Vec<Launch>) {
        let tx = self.notice_tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for launch in &launches {
                let Err(e) = external::run(launch) else {
                    continue;
                };
                let what = match launch {
                    Launch::Default(path) => path.file_name(),
                    Launch::Run { program, .. } => program.file_name(),
                };
                let what = what.map(name::display).unwrap_or_default();
                let _ = tx.send(format!("외부 앱을 실행하지 못했습니다: {what} ({e})"));
                ctx.request_repaint();
            }
        });
    }

    /// `Alt+F7`, `Cmd/Ctrl+F`: the search window, starting in pane `p`'s
    /// folder; brought to the front if open. Selected folders limit the
    /// search to them.
    fn open_search(&mut self, p: usize) {
        let tab = self.panes[p].tab();
        let (root, folders) = (tab.path.clone(), tab.selected_folders());
        let w = self.search_window.get_or_insert_with(|| {
            search::SearchWindow::new(&root, self.show_hidden, self.search_history.clone())
        });
        w.focus = true;
        w.scope_to(&root, folders);
    }

    fn search_window(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(w) = self.search_window.as_mut() else {
            return;
        };
        let event = w.show(ctx, pal);
        if std::mem::take(&mut w.history_changed) {
            self.search_history = w.history.clone();
        }
        if w.close {
            self.search_window = None;
        }
        match event {
            None => {}
            Some(search::Event::Go(path)) => {
                let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
                    return;
                };
                let (dir, name) = (dir.to_path_buf(), name.to_os_string());
                let p = self.active;
                self.leave_tab(ctx, p);
                self.go(ctx, p, dir, Some(name));
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
            }
            Some(search::Event::Preview(path)) => self.preview_path(ctx, path),
            Some(search::Event::External(path)) => self.open_files_external(ctx, vec![path], 0),
            Some(search::Event::Feed) => self.feed_results(ctx),
        }
    }

    /// The search results in a new tab of the active pane.
    fn feed_results(&mut self, ctx: &egui::Context) {
        let Some(w) = self.search_window.as_ref() else {
            return;
        };
        let (root, entries, label) = (w.root.clone(), w.entries(), w.label.clone());
        let p = self.active;
        self.leave_tab(ctx, p);
        let sort = self.panes[p].tab().sort;
        self.panes[p].open_tab(root.clone(), sort);
        let generation = self.loader.next_generation();
        let show_hidden = self.show_hidden;
        self.panes[p]
            .tab_mut()
            .show_results(root, entries, label, generation, show_hidden);
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
    }

    /// `Ctrl+M`: the window for the selection (or cursor entry) of pane
    /// `p`. With nothing to rename it still opens while the last run can
    /// be undone.
    fn open_multi_rename(&mut self, ctx: &egui::Context, p: usize) {
        if let Some(w) = self.rename_window.as_mut() {
            w.focus = true;
            return;
        }
        let tab = self.panes[p].tab();
        let (items, existing) = tab.rename_items();
        if items.is_empty() && self.last_rename.is_none() {
            self.notice = Some(Notice {
                text: "이름을 바꿀 항목이 없습니다".into(),
                error: false,
            });
            return;
        }
        let dir = tab.path.clone();
        match existing {
            Some(existing) => self.show_multi_rename(dir, items, existing),
            None => {
                self.jobs.spawn(ctx, move || JobResult::RenameItems {
                    existing: filesystem::multi_rename::read_existing(&items),
                    dir,
                    items,
                });
            }
        }
    }

    fn show_multi_rename(
        &mut self,
        dir: PathBuf,
        items: Vec<filesystem::multi_rename::Item>,
        existing: filesystem::multi_rename::Existing,
    ) {
        // `Ctrl+M` again while the folders were read.
        if let Some(w) = self.rename_window.as_mut() {
            w.focus = true;
            return;
        }
        let rules = self.multi_rename.last.clone();
        let window = multi_rename::RenameWindow::new(dir, items, existing, rules);
        self.rename_window = Some(window);
    }

    fn multi_rename_window(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(w) = self.rename_window.as_mut() else {
            return;
        };
        let undo = self
            .last_rename
            .as_deref()
            .map(filesystem::multi_rename::renamed)
            .filter(|&n| n > 0);
        let event = w.show(ctx, pal, &self.multi_rename.presets, undo);
        self.multi_rename.last = w.rules.clone();
        match event {
            Some(multi_rename::Event::Run(renames)) => {
                let started = self.jobs.spawn(ctx, move || {
                    JobResult::MultiRenamed(filesystem::multi_rename::execute(&renames))
                });
                if !started {
                    w.finished(Some("작업을 시작하지 못했습니다".into()), 0);
                }
            }
            Some(multi_rename::Event::Undo) => {
                let steps = self.last_rename.take().unwrap_or_default();
                let started = self.jobs.spawn(ctx, move || {
                    JobResult::RenameUndone(filesystem::multi_rename::undo(&steps))
                });
                if !started {
                    w.close = true;
                }
            }
            Some(multi_rename::Event::SavePreset(name)) => {
                let rules = w.rules.clone();
                let presets = &mut self.multi_rename.presets;
                match presets.iter_mut().find(|p| p.name == name) {
                    Some(p) => p.rules = rules,
                    None => presets.push(config::RenamePreset { name, rules }),
                }
            }
            Some(multi_rename::Event::DeletePreset(name)) => {
                self.multi_rename.presets.retain(|p| p.name != name);
            }
            None => {}
        }
        if w.close {
            self.rename_window = None;
        }
    }

    /// A multi rename run ended: undo kept, lists reloaded.
    fn multi_renamed(&mut self, ctx: &egui::Context, run: filesystem::multi_rename::Run) {
        let moved = filesystem::multi_rename::final_paths(&run.steps);
        if !run.steps.is_empty() {
            self.last_rename = Some(run.steps.clone());
        }
        let error = run.failed.as_ref().map(|(item, e)| {
            format!(
                "'{}'에서 멈췄습니다: {} ({}개는 바뀜)",
                name::display(item),
                tasks::describe(e),
                run.renamed()
            )
        });
        if error.is_none() {
            self.notice = Some(Notice {
                text: format!("{}개 이름을 바꿨습니다", run.renamed()),
                error: false,
            });
        }
        if let Some(w) = self.rename_window.as_mut() {
            w.finished(error, run.renamed());
        }
        self.refresh_renamed(ctx, &moved);
    }

    /// Both panes read again after `moved` (old path → new path): result
    /// lists follow, in a folder the cursor goes to its item's new name.
    fn refresh_renamed(&mut self, ctx: &egui::Context, moved: &HashMap<PathBuf, PathBuf>) {
        let paths = moved.iter().map(|(a, b)| (a.as_path(), b.as_path()));
        self.follow_moves(&paths.collect());
        for p in 0..2 {
            let tab = self.panes[p].tab_mut();
            if !tab.is_results() {
                let now = tab.cursor_name().and_then(|n| moved.get(&tab.path.join(n)));
                if let Some(name) = now.and_then(|path| path.file_name()) {
                    tab.set_focus_after_load(Some(name.to_os_string()));
                }
            }
            self.refresh(ctx, p);
        }
    }

    fn rename_undone(&mut self, ctx: &egui::Context, undone: filesystem::multi_rename::Undone) {
        let skipped = undone.failed.len();
        self.notice = Some(Notice {
            text: if skipped == 0 {
                format!("{}개 이름을 되돌렸습니다", undone.restored)
            } else {
                format!(
                    "{}개 이름을 되돌렸습니다 ({skipped}개는 그사이 바뀌어 건너뜀)",
                    undone.restored
                )
            },
            error: skipped > 0,
        });
        if let Some(w) = self.rename_window.as_mut() {
            w.phase = multi_rename::Phase::Edit;
            w.close = true;
        }
        self.refresh_renamed(ctx, &undone.moved);
    }

    /// ⚙ "F4 연결 앱…".
    fn external_apps_dialog(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(editor) = self.apps_editor.as_mut() else {
            return;
        };
        match external_apps::show(ctx, editor, pal) {
            None => {}
            Some(external_apps::Event::Pick(slot)) => {
                let now = editor.program(slot);
                if let Some(program) = pick_program(now.as_deref()) {
                    editor.picked(slot, program);
                }
            }
            Some(external_apps::Event::Save(apps)) => {
                self.external_apps = apps;
                self.apps_editor = None;
                self.notice = Some(Notice {
                    text: "F4 연결 앱을 저장했습니다".into(),
                    error: false,
                });
            }
            Some(external_apps::Event::Cancel) => self.apps_editor = None,
        }
    }

    /// ⚙ "설정 내보내기…": preferences only (see [`config::export_toml`]).
    fn export_settings(&mut self) {
        let Some(file) = rfd::FileDialog::new()
            .set_title("설정 내보내기")
            .add_filter("TOML", &["toml"])
            .set_file_name("rust-pane-settings.toml")
            .save_file()
        else {
            return;
        };
        let shown = file.file_name().map(name::display).unwrap_or_default();
        self.notice = Some(match config::export(&file, &self.snapshot()) {
            Ok(()) => Notice {
                text: format!("설정을 내보냈습니다: {shown}"),
                error: false,
            },
            Err(e) => Notice {
                text: format!("설정을 내보내지 못했습니다: {e}"),
                error: true,
            },
        });
    }

    /// ⚙ "설정 가져오기…": picks a file, reads it, asks before applying.
    fn pick_import(&mut self) {
        let Some(file) = rfd::FileDialog::new()
            .set_title("설정 가져오기")
            .add_filter("TOML", &["toml"])
            .pick_file()
        else {
            return;
        };
        match config::read_import(&file, &self.snapshot()) {
            Ok(import) => {
                let saved = self.settings_path.is_some();
                let backup = self
                    .settings_path
                    .as_deref()
                    .filter(|p| p.exists())
                    .map(config::backup_path);
                self.import_ask = Some(ImportAsk {
                    file,
                    import,
                    saved,
                    backup,
                    just_opened: true,
                });
            }
            Err(e) => {
                let text = match e {
                    config::ImportError::Read(e) => format!("설정 파일을 읽지 못했습니다: {e}"),
                    config::ImportError::Parse(e) => format!(
                        "설정 파일 형식이 잘못되어 가져오지 않았습니다: {}",
                        e.message()
                    ),
                    config::ImportError::NotSettings => {
                        "rust-pane 설정 파일이 아니어서 가져오지 않았습니다".into()
                    }
                };
                self.notice = Some(Notice { text, error: true });
            }
        }
    }

    fn import_dialog(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(ask) = self.import_ask.as_mut() else {
            return;
        };
        match dialogs::import_ui(ctx, ask, pal) {
            Outcome::Open => {}
            Outcome::Cancel => self.import_ask = None,
            Outcome::Run => {
                if let Some(ask) = self.import_ask.take() {
                    self.run_import(ctx, ask.import.settings);
                }
            }
        }
    }

    /// Backs up the settings file, applies `s` and writes it at once. A
    /// failed backup changes nothing.
    fn run_import(&mut self, ctx: &egui::Context, s: Settings) {
        let mut backup = None;
        if let Some(path) = &self.settings_path {
            match config::backup(path) {
                Ok(b) => backup = b,
                Err(e) => {
                    self.notice = Some(Notice {
                        text: format!("지금 설정을 백업하지 못해 가져오지 않았습니다: {e}"),
                        error: true,
                    });
                    return;
                }
            }
        }
        self.apply_import(ctx, s);
        let Some(path) = self.settings_path.clone() else {
            self.notice = Some(Notice {
                text: "설정을 가져왔습니다(이번 실행에만 적용)".into(),
                error: false,
            });
            return;
        };
        // A file this run would not overwrite (newer version, unknown
        // keys) is in the backup now: the import replaces it.
        let snap = self.snapshot();
        let saver = self.saver.get_or_insert_with(|| Saver::new(ctx, path));
        self.last_saved = saver.save(snap.clone()).then_some(snap);
        let text = match backup.as_deref().and_then(Path::file_name) {
            Some(b) => format!("설정을 가져왔습니다(이전 설정: {})", name::display(b)),
            None => "설정을 가져왔습니다".into(),
        };
        self.notice = Some(Notice { text, error: false });
    }

    /// Imported preferences on screen. Window, panes, tabs, history and
    /// `F4` apps are not in `s` (see [`config::read_import`]).
    fn apply_import(&mut self, ctx: &egui::Context, s: Settings) {
        self.apply_prefs(
            ctx,
            ViewPrefs {
                theme: s.theme,
                accent: s.accent,
                show_hidden: s.show_hidden,
                show_sidebar: s.show_sidebar,
                show_drive_tabs: s.show_drive_tabs,
                show_tab_bar_always: s.show_tab_bar_always,
                confirm_trash: s.confirm_trash,
                right_click_shell_menu: s.right_click_shell_menu,
            },
        );
        self.zoom = s.zoom;
        ctx.set_zoom_factor(s.zoom);
        self.sidebar_width = s.sidebar_width;
        self.split = s.split;
        self.columns = s.columns;
        self.thumbnail_size = s.thumbnail_size;
        self.thumbnails_on_network = s.thumbnails_on_network;
        self.thumbs.set_on_network(s.thumbnails_on_network);
        self.preview_line_numbers = s.preview_line_numbers;
        self.favorites = s.favorites;
        self.multi_rename = s.multi_rename;
        if let Some(w) = self.rename_window.as_mut() {
            // The open window writes its rules back each frame.
            w.rules = self.multi_rename.last.clone();
        }
    }

    fn external_dialog(&mut self, ctx: &egui::Context) {
        let Some(ask) = self.external_ask.as_mut() else {
            return;
        };
        let pal = Palette::for_visuals(&ctx.style().visuals);
        match dialogs::external_ui(ctx, ask, &pal) {
            Outcome::Open => {}
            Outcome::Cancel => self.external_ask = None,
            Outcome::Run => {
                if let Some(ask) = self.external_ask.take() {
                    self.launch(ctx, ask.launches);
                }
            }
        }
    }

    fn apply_path_event(&mut self, ctx: &egui::Context, p: usize, event: PathBarEvent) {
        match event {
            PathBarEvent::Navigate(path) => self.go(ctx, p, path, None),
            PathBarEvent::BeginEdit => {
                // The field takes the keyboard; the popup must not keep it.
                self.recent_popup = None;
                self.path_edit[p] = Some(PathEdit::new(&self.panes[p].tab().path));
            }
            PathBarEvent::Cancel => self.close_path_edit(ctx, p),
            PathBarEvent::SwitchPane => {
                self.close_path_edit(ctx, p);
                self.set_active(1 - p);
            }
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
    /// Clears the status message too, as other navigation does: a "path
    /// not found" from an earlier `Enter` must not outlive the field.
    fn close_path_edit(&mut self, ctx: &egui::Context, p: usize) {
        self.path_edit[p] = None;
        self.notice = None;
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
            buttons::dialog_width(ui, 320.0);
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
            let pal = Palette::for_visuals(ui.visuals());
            buttons::footer(ui, |ui| {
                if buttons::button(ui, "취소", buttons::Kind::Secondary, &pal).clicked() {
                    close = true;
                }
                if buttons::button(ui, "적용", buttons::Kind::Primary, &pal).clicked() {
                    apply = true;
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

    /// Rows dragged out of the window (Windows): the shell's drag takes
    /// over, so Explorer, the desktop and other apps can take them. It
    /// runs until the button is released; then both panes are read again
    /// (a move into Explorer removes the items here).
    fn drag_out(&mut self, ctx: &egui::Context) {
        if !shell::CAN_DRAG_OUT {
            return;
        }
        let Some(files) = egui::DragAndDrop::payload::<DragFiles>(ctx) else {
            return;
        };
        let (down, pos) = ctx.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos()));
        let inside = pos.is_some_and(|p| ctx.screen_rect().contains(p));
        let Some(window) = self.hwnd.filter(|_| down && !inside) else {
            return;
        };
        egui::DragAndDrop::clear_payload(ctx);
        ctx.stop_dragging();
        self.drop_kind_memo = None;
        match shell::drag_out(window, &files.paths) {
            Ok(shell::DragOut::Dropped) => {
                for p in 0..2 {
                    self.refresh(ctx, p);
                }
                // Explorer moves on its own thread after the drop: read
                // again once it is done (E2E dragdrop D13).
                self.shell_refresh_at = Some(Instant::now() + SHELL_REFRESH_DELAY);
                // The timer is looked at early in the frame, before this:
                // without a frame due, an idle app never reads again
                // (E2E dragdrop retest R6).
                ctx.request_repaint_after(SHELL_REFRESH_DELAY);
            }
            Ok(shell::DragOut::Cancelled) => {}
            Err(e) => {
                self.notice = Some(Notice {
                    text: format!("밖으로 끌 수 없습니다: {e}"),
                    error: true,
                });
            }
        }
    }

    /// While rows are dragged: what and how, next to the pointer.
    fn drag_tooltip(&mut self, ctx: &egui::Context) {
        let Some(files) = egui::DragAndDrop::payload::<DragFiles>(ctx) else {
            self.drop_kind_memo = None;
            return;
        };
        let keys = drop::Keys::from(&ctx.input(|i| i.modifiers), IS_MAC);
        let kind = self
            .drop_hover
            .clone()
            .and_then(|dest| match &self.drop_kind_memo {
                Some((d, k, kind)) if *d == dest && *k == keys => *kind,
                _ => {
                    let kind = drop::refusal(&files.paths, &dest)
                        .is_none()
                        .then(|| drop::kind(&files.paths, &dest, keys));
                    self.drop_kind_memo = Some((dest, keys, kind));
                    kind
                }
            });
        let text = drop::tip(files.paths.len(), kind, IS_MAC);
        let Some(pointer) = ctx.input(|i| i.pointer.latest_pos()) else {
            return;
        };
        // Painted, not a tooltip widget: one line (a tooltip wrapped it in
        // a tall column), and nothing over the pointer that could take the
        // drop from the place under it (E2E dragdrop D9, the home item).
        let style = ctx.style();
        let visuals = &style.visuals;
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::new("drag-tip"),
        ));
        let font = egui::TextStyle::Body.resolve(&style);
        let galley = painter.layout_no_wrap(text, font, visuals.text_color());
        let pad = egui::vec2(8.0, 4.0);
        let size = galley.size() + pad * 2.0;
        let screen = ctx.screen_rect();
        let gap = 16.0;
        let mut min = pointer + egui::vec2(gap, gap);
        if min.x + size.x > screen.right() {
            min.x = (pointer.x - gap - size.x).max(screen.left());
        }
        if min.y + size.y > screen.bottom() {
            min.y = (pointer.y - gap - size.y).max(screen.top());
        }
        let rect = egui::Rect::from_min_size(min, size);
        painter.rect(
            rect,
            egui::CornerRadius::same(4),
            visuals.window_fill,
            visuals.window_stroke,
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.min + pad, galley, visuals.text_color());
    }

    /// Draws the status bar; returns the ⚙ menu's settings and whether the
    /// jobs area was clicked.
    fn status_bar(&self, ui: &mut egui::Ui, pal: &Palette) -> (ViewPrefs, status::StatusOutput) {
        let tab = self.panes[self.active].tab();
        let (dirs, files) = tab.dir_file_counts();
        let selected = (tab.selection_len() > 0).then(|| {
            let size = format::size(tab.selection_size(), platform::SIZE_UNIT_BASE);
            (tab.selection_len(), size)
        });
        let info = status::pane_info(dirs, files, selected);
        let qs = &self.quick_search;
        let text = qs.text();
        let search = (qs.is_active() || qs.failed).then(|| status::Search {
            text: &text,
            failed: qs.failed,
        });
        let msg = status::message(search, self.notice.as_ref(), &tab.load, tab.skipped);
        // Cut items waiting to move, while nothing else is said (copied
        // ones say so once, when copied).
        let msg = msg.or_else(|| {
            self.clipboard
                .as_ref()
                .filter(|c| c.kind == Kind::Move)
                .map(|c| status::Message::new(c.hint(IS_MAC), status::Tone::Weak))
        });
        let mut prefs = self.prefs();
        let jobs = self.tasks.summary();
        let out = status::status_bar(ui, &info, msg, jobs, &mut prefs, pal);
        (prefs, out)
    }

    /// Sidebar, then the two panes with the divider between them.
    fn main_area(&mut self, ctx: &egui::Context, pal: &Palette) {
        self.drop_hover = None;
        if layout::sidebar_shown(self.show_sidebar, window_width(ctx)) {
            let (lo, hi) = config::SIDEBAR_WIDTH_RANGE;
            let current = self.panes[self.active].tab().path.clone();
            let mut out = SidebarOutput::default();
            let panel = egui::SidePanel::left("sidebar")
                .resizable(true)
                .width_range(lo..=hi)
                .default_width(self.sidebar_width)
                .show(ctx, |ui| {
                    let places = Places {
                        home: self.home.as_deref(),
                        favorites: &self.favorites,
                        volumes: &self.volumes,
                        volume_info: &self.volume_info,
                    };
                    out = sidebar::sidebar_ui(ui, &places, &current, pal);
                });
            self.sidebar_width = panel.response.rect.width().clamp(lo, hi);
            self.apply_sidebar_output(ctx, out);
        }

        let drives = self.show_drive_tabs.then(|| self.drive_tabs());
        let mut tab_infos = [self.tab_infos(0), self.tab_infos(1)];
        let mut outputs = Vec::with_capacity(2);
        egui::CentralPanel::default().show(ctx, |ui| {
            let area = ui.available_rect_before_wrap();
            let (lw, rw) = layout::pane_widths(area.width(), self.split);
            let h = area.height();
            let left = egui::Rect::from_min_size(area.min, egui::vec2(lw, h));
            let divider =
                egui::Rect::from_min_size(left.right_top(), egui::vec2(layout::DIVIDER_WIDTH, h));
            let right = egui::Rect::from_min_size(divider.right_top(), egui::vec2(rw, h));

            for (p, rect) in [(0, left), (1, right)] {
                let active = p == self.active;
                let id = egui::Id::new(("pane", p));
                let edit = self.path_edit[p].as_mut();
                let command = &mut self.command_line[p];
                let history = self.command_history.as_slice();
                let rename = self.rename.as_mut().filter(|r| r.pane == p);
                let infos = tab_infos[p].take();
                let active_tab = self.panes[p].active;
                let tabs = infos.as_deref().map(|i| (i, active_tab));
                let tab = self.panes[p].tab_mut();
                let cut = self
                    .clipboard
                    .as_ref()
                    .and_then(|c| c.cut_names_in(&tab.path));
                let columns = self.columns;
                let thumbs = &mut self.thumbs;
                let icons = &self.icons;
                let thumbnail_size = self.thumbnail_size;
                let out = ui
                    .scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                        // Content wider than the pane must not cover the
                        // divider or the other pane.
                        // (1pt spare for the 2pt active border.)
                        ui.set_clip_rect(rect.expand(1.0).intersect(ui.clip_rect()));
                        let drives = drives.as_deref();
                        let look = view::PaneLook {
                            columns,
                            active,
                            thumbnail_size,
                        };
                        view::pane_ui(
                            ui, id, tab, tabs, edit, command, history, rename, cut, drives, thumbs,
                            icons, look, pal,
                        )
                    })
                    .inner;
                outputs.push((p, out));
            }

            // After the panes so it wins hit-testing on its strip. Not
            // focusable: `Tab` must stay pane switching.
            let resp = ui.interact(
                divider,
                egui::Id::new("pane-divider"),
                egui::Sense::CLICK | egui::Sense::DRAG,
            );
            if resp.double_clicked() {
                self.split = 0.5;
            } else if resp.dragged() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    self.split = layout::split_at(pos.x - area.left(), area.width());
                }
            }
            let hot = resp.hovered() || resp.dragged();
            if hot {
                ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            // The gap between the two cards is the divider; a line only
            // while it is hovered or dragged.
            if hot {
                let stroke = egui::Stroke::new(2.0_f32, pal.active_border);
                ui.painter()
                    .vline(divider.center().x, divider.y_range(), stroke);
            }
        });
        for (p, out) in outputs {
            self.apply_pane_output(ctx, p, out);
        }
    }
}

/// The command field of pane `p`.
fn command_field_id(p: usize) -> egui::Id {
    command_line::field_id(egui::Id::new(("pane", p)))
}

/// Text fields that may own the keyboard: path, command and rename fields
/// and the dialog fields.
fn is_text_field(id: egui::Id) -> bool {
    let pane = |p: usize| egui::Id::new(("pane", p));
    let dialog_fields = [
        "pattern-field",
        dialogs::CONFIRM_FIELD,
        dialogs::NEW_FOLDER_FIELD,
    ];
    (0..2).any(|p| {
        id == pane(p).with("edit")
            || id == command_field_id(p)
            || id == view::rename_field_id(pane(p))
    }) || dialog_fields.iter().any(|f| id == egui::Id::new(*f))
}

/// `Tab` makes egui give focus to the next focusable widget (a sidebar or
/// ⚙ button), which would then take the list's keys (`Space` "clicks" it).
/// The list is keyboard-driven, so any focus but a text field's is
/// dropped at the start of the frame. A button in an open dialog keeps it:
/// the dialog's default button takes `Enter` that way, and egui keeps
/// `Tab` inside a modal, so it cannot reach the sidebar.
fn release_stray_focus(ctx: &egui::Context) {
    if let Some(id) = ctx.memory(|m| m.focused()) {
        if !is_text_field(id) && !in_top_modal(ctx, id) {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }
    }
}

/// Whether widget `id` was drawn last frame on the top-most modal layer.
fn in_top_modal(ctx: &egui::Context, id: egui::Id) -> bool {
    let Some(modal) = ctx.memory(|m| m.top_modal_layer()) else {
        return false;
    };
    ctx.read_response(id).is_some_and(|r| r.layer_id == modal)
}

fn theme_preference(theme: Theme) -> egui::ThemePreference {
    match theme {
        Theme::System => egui::ThemePreference::System,
        Theme::Light => egui::ThemePreference::Light,
        Theme::Dark => egui::ThemePreference::Dark,
    }
}

/// A pane as saved last time; a missing entry or a path that is not
/// absolute (hand edit) starts at `start`. A file from before tabs has
/// one tab from `path` and `sort`.
fn restore_pane(saved: Option<&PaneSettings>, start: &Path) -> Pane {
    let Some(s) = saved else {
        return Pane::new(start);
    };
    let folder = |p: &Option<PathBuf>| {
        p.clone()
            .filter(|p| p.is_absolute())
            .map(|p| platform::long_path(&p))
    };
    let mut tabs: Vec<TabState> = s
        .tabs
        .iter()
        .map(|t| {
            let mut tab = TabState::new(folder(&t.path).unwrap_or_else(|| start.to_path_buf()));
            tab.sort = t.sort;
            tab.view = t.view;
            tab.lock = match (t.lock, folder(&t.lock_path)) {
                (TabLock::Fixed, _) => Lock::Fixed,
                // Starts at its locked folder, not where it was left
                // (batch 2 item 8; a missing one goes up as any path).
                (TabLock::Free, Some(home)) => {
                    tab.path = home.clone();
                    Lock::Free { home }
                }
                // A free lock needs its folder; without it the tab is
                // just a tab.
                _ => Lock::None,
            };
            // Only a locked tab keeps a given name.
            tab.name = t
                .name
                .clone()
                .filter(|n| tab.lock.is_locked() && !n.trim().is_empty());
            tab
        })
        .collect();
    let mut active = s.active_tab;
    if tabs.is_empty() {
        let mut tab = TabState::new(folder(&s.path).unwrap_or_else(|| start.to_path_buf()));
        tab.sort = s.sort;
        tabs.push(tab);
        active = 0;
    }
    let history = History::from_saved(s.back.clone(), s.forward.clone(), s.recent.clone());
    Pane::restore(tabs, active, history)
}

fn tab_settings(t: &TabState) -> TabSettings {
    let (lock, lock_path) = match &t.lock {
        Lock::None => (TabLock::None, None),
        Lock::Fixed => (TabLock::Fixed, None),
        Lock::Free { home } => (TabLock::Free, Some(home.clone())),
    };
    TabSettings {
        path: Some(t.path.clone()),
        sort: t.sort,
        lock,
        lock_path,
        name: t.name.clone(),
        view: t.view,
    }
}

fn env_var(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

/// A closed dialog's focused button must not keep the keyboard from the
/// list for a frame.
fn release_focus(ctx: &egui::Context) {
    ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
}

/// The confirm dialog's target folder as a path.
fn confirm_dest(c: &Confirm) -> PathBuf {
    let anchor = Some((c.base_text.as_str(), c.base.as_path()));
    let home = home_dir();
    path_input::expand_anchored(c.folder_text(), anchor, &c.base, home.as_deref(), env_var)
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

/// A Windows shell menu that is up: what it was for, and where its
/// outcome arrives.
struct ShellPending {
    pane: usize,
    /// The tab's folder when the menu opened: `names` are relative to it.
    folder: PathBuf,
    /// The items (none for the folder's own menu).
    names: Vec<OsString>,
    /// What the app's lines of the folder menu do, by id.
    picks: Vec<BgPick>,
    rx: Receiver<std::io::Result<Picked>>,
}

/// The main window's `HWND` (Windows only: the shell menu needs an owner).
fn window_handle(frame: &eframe::Frame) -> Option<isize> {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match frame.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
            _ => None,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = frame;
        None
    }
}

/// The main window's `NSView`, from eframe.
#[cfg(target_os = "macos")]
fn main_view(
    window: &impl raw_window_handle::HasWindowHandle,
) -> Option<std::ptr::NonNull<std::ffi::c_void>> {
    match window.window_handle().ok()?.as_raw() {
        raw_window_handle::RawWindowHandle::AppKit(h) => Some(h.ns_view),
        _ => None,
    }
}

/// Whether the main window is zoomed, asked of the OS (macOS only: `None`
/// elsewhere, where egui keeps its `maximized` up to date).
fn window_zoomed(frame: &eframe::Frame) -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: eframe's view of the main window, alive as long as
        // `frame`; `update` runs on the main thread.
        main_view(frame).and_then(|v| unsafe { platform::is_window_zoomed(v) })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = frame;
        None
    }
}

/// macOS: starts zoomed. Not left to winit, which zooms the window while
/// it makes it: a title bar's height too high, moved to its place only
/// later. The window then went back to the wrong place (E2E PR #98).
/// eframe calls this with the window at its place and still hidden.
fn start_zoomed(cc: &eframe::CreationContext<'_>) {
    #[cfg(target_os = "macos")]
    if let Some(view) = main_view(cc) {
        // SAFETY: eframe's view of the main window, alive as long as `cc`;
        // eframe makes the app on the main thread.
        unsafe { platform::zoom_window(view) };
    }
    #[cfg(not(target_os = "macos"))]
    let _ = cc;
}

impl eframe::App for RustPaneApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.note_keys(ctx);
        self.drop_replaced_clip();
        self.check_cut_moved(ctx);
        self.hwnd = window_handle(frame);
        self.receive_background(ctx);
        self.thumbs.poll(ctx);
        self.icons.poll(ctx);
        release_stray_focus(ctx);

        // External changes: re-read both panes when the window comes back.
        let regained_focus = ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::WindowFocused(true)))
        });
        if regained_focus {
            // Keys released while away never reported their release.
            self.clip_keys.reset();
            for p in 0..2 {
                self.refresh(ctx, p);
            }
            self.refresh_volumes(ctx);
        }

        // winit's macOS menu has no Window menu, so `Cmd+M` is ours to do,
        // whatever owns the keys. `Control+M` (multi rename) is not COMMAND.
        if IS_MAC && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::M)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }

        // Every frame, whoever owns the keys: pairs clipboard shortcuts
        // with their key releases.
        let clip = ctx.input(|i| self.clip_keys.observe(&i.events));

        // Keys go to the topmost open layer only, so one `Esc` closes one
        // thing (a menu's Esc must not also clear the selection).
        match layers::top(&self.open_layers(ctx)) {
            // `F1` closes the help it opened; Esc is the overlay's own.
            Layer::Help => {
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F1)) {
                    self.help_open = false;
                }
            }
            // A focused text field keeps its keys (Enter or a digit must
            // not open a recent folder while typing).
            Layer::RecentPopup if ctx.memory(|m| m.focused().is_none()) => {
                let events = ctx.input(|i| i.events.clone());
                self.handle_popup_keys(ctx, &events);
            }
            Layer::RecentPopup => {}
            Layer::Menu if self.context_menu.is_some() => self.handle_menu_keys(ctx),
            layer if layer.widget_owned() => {}
            _ => self.handle_input(ctx, clip),
        }
        if let Some(wait) = self.quick_search.tick(Instant::now()) {
            ctx.request_repaint_after(wait);
        }
        self.shell_menu_done(ctx);
        self.pointer_nudge(ctx);
        if let Some(at) = self.shell_refresh_at {
            let now = Instant::now();
            if now >= at {
                self.shell_refresh_at = None;
                for p in 0..2 {
                    self.refresh(ctx, p);
                }
            } else {
                ctx.request_repaint_after(at - now);
            }
        }

        let pal = Palette::for_visuals(&ctx.style().visuals);
        let (prefs, status_out) = egui::TopBottomPanel::bottom("status")
            .show(ctx, |ui| self.status_bar(ui, &pal))
            .inner;
        self.apply_prefs(ctx, prefs);
        // OS file dialogs block this frame until closed (rfd, main thread:
        // macOS requires it).
        match status_out.menu_action {
            Some(status::MenuAction::Export) => self.export_settings(),
            Some(status::MenuAction::Import) => self.pick_import(),
            Some(status::MenuAction::About) => self.about = Some(about::About::default()),
            Some(status::MenuAction::ExternalApps) => {
                self.apps_editor = Some(external_apps::Editor::new(&self.external_apps));
            }
            None => {}
        }
        if status_out.jobs_clicked {
            if self.tasks.waiting().is_some() {
                self.conflict_open = true;
            } else {
                self.panel_open = true;
                self.jobs_window.raise();
            }
        }
        // Not over the conflict and "cannot go to the trash" questions: on
        // Windows the jobs window stays above the main one and hid them
        // (E2E jobswindow J6 note, windows_remaining D1); it comes back,
        // where it was, once answered.
        let asking = self.conflict_open || self.trash_failed.is_some();
        if self.panel_open && !self.tasks.is_empty() && !asking {
            let actions = self.jobs_window.show(ctx, &self.tasks, &pal);
            self.apply_panel_actions(ctx, actions);
        } else {
            self.jobs_window.hide();
        }
        self.main_area(ctx, &pal);
        // What the thumbnail views asked for this frame becomes the queue.
        self.thumbs.end_frame(ctx);
        self.drop_os_files(ctx);
        self.drag_out(ctx);
        self.drag_tooltip(ctx);
        self.recent_popup_ui(ctx, &pal);
        self.context_menu_ui(ctx, &pal);
        self.properties_ui(ctx, &pal);
        self.pattern_dialog_ui(ctx);
        self.confirm_dialog(ctx, &pal);
        self.new_folder_dialog(ctx, &pal);
        self.delete_dialog(ctx, &pal);
        self.close_tab_dialog(ctx);
        self.rename_lock_dialog(ctx, &pal);
        self.external_dialog(ctx);
        self.import_dialog(ctx, &pal);
        if self
            .about
            .as_mut()
            .is_some_and(|a| about::show(ctx, a, &pal))
        {
            self.about = None;
        }
        self.external_apps_dialog(ctx, &pal);
        self.auto_open_conflict(ctx);
        self.conflict_dialog(ctx, &pal);
        self.trash_failed_dialog(ctx, &pal);
        if self.help_open && help::show(ctx, IS_MAC, &pal) {
            self.help_open = false;
        }
        for w in &mut self.previews {
            // One setting for every window.
            w.line_numbers = self.preview_line_numbers;
            w.show(ctx, &pal);
            self.preview_line_numbers = w.line_numbers;
        }
        self.previews.retain(|w| !w.close);
        self.multi_rename_window(ctx, &pal);
        self.search_window(ctx, &pal);

        self.track_window(ctx, frame);
        self.save_settings();

        // Let the IME compose for quick search while the list has the
        // keyboard (no text field focused). Candidate window by the list.
        let layer = layers::top(&self.open_layers(ctx));
        if ctx.memory(|m| m.focused().is_none())
            && matches!(layer, Layer::List | Layer::QuickSearch)
        {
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

    // Default eframe features include `glow`, which fixes this signature.
    /// Writes the final state and waits for the saver thread, so no older
    /// queued snapshot lands after it.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let last = self.changed_snapshot();
        if let Some(saver) = self.saver.as_mut() {
            saver.finish(last);
        }
        // Cancels running jobs and waits briefly for `.part` cleanup.
        self.queue = None;
    }
}

/// Width of the main window, whatever the zoom.
fn window_width(ctx: &egui::Context) -> f32 {
    ctx.screen_rect().width() * ctx.zoom_factor()
}

/// The OS file dialog for an app, in the folder of `now` or where apps
/// are. Blocks the frame like the other file dialogs.
fn pick_program(now: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title("앱 선택");
    if IS_WINDOWS {
        dialog = dialog
            .add_filter("프로그램", &["exe", "com", "bat", "cmd"])
            .add_filter("모든 파일", &["*"]);
    } else if IS_MAC {
        dialog = dialog.add_filter("앱", &["app"]);
    }
    let apps = if IS_MAC {
        Some(PathBuf::from("/Applications"))
    } else {
        std::env::var_os("ProgramFiles").map(PathBuf::from)
    };
    let now = now.and_then(Path::parent).filter(|d| d.is_dir());
    if let Some(dir) = now.map(Path::to_path_buf).or(apps) {
        dialog = dialog.set_directory(dir);
    }
    dialog.pick_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 700.0),
            )),
            events,
            ..Default::default()
        }
    }

    fn enter() -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// An absolute path on this OS (`/a` has no drive on Windows, so the
    /// restore treats it as a hand edit).
    fn abs(p: &str) -> PathBuf {
        if IS_WINDOWS {
            PathBuf::from(format!("C:{p}"))
        } else {
            PathBuf::from(p)
        }
    }

    /// Tabs, their order, locks and the active one survive save and load.
    #[test]
    fn tabs_round_trip_through_settings() {
        let start = abs("/start");
        let start = start.as_path();
        let mut pane = Pane::new(&abs("/a"));
        pane.open_tab(abs("/b"), Default::default());
        pane.open_tab(abs("/c"), Default::default());
        pane.set_lock(1, LockKind::Fixed);
        pane.set_lock(2, LockKind::Free);
        pane.rename_lock(2, "작업", LockKind::Free);
        pane.tabs[2].path = abs("/c/deeper");
        pane.active = 1;
        let saved = PaneSettings {
            path: Some(pane.tab().path.clone()),
            active_tab: pane.active,
            tabs: pane.tabs.iter().map(tab_settings).collect(),
            ..PaneSettings::default()
        };

        let back = restore_pane(Some(&saved), start);

        let summary = |p: &Pane| -> Vec<(PathBuf, Lock, Option<String>)> {
            p.tabs
                .iter()
                .map(|t| (t.path.clone(), t.lock.clone(), t.name.clone()))
                .collect()
        };
        // The free-locked tab comes back at its locked folder (item 8).
        pane.tabs[2].path = abs("/c");
        assert_eq!(summary(&back), summary(&pane));
        assert_eq!(back.active, 1);
        assert!(back.tabs.iter().all(TabState::unlisted));
    }

    /// A file from before tabs, a free lock without its folder, an active
    /// index past the end: all give a usable pane.
    #[test]
    fn restore_old_or_odd_tab_settings() {
        let start = abs("/start");
        let start = start.as_path();
        let old = PaneSettings {
            path: Some(abs("/old")),
            ..PaneSettings::default()
        };
        let p = restore_pane(Some(&old), start);
        assert_eq!(p.tabs.len(), 1);
        assert_eq!(p.tab().path, abs("/old"));

        let odd = PaneSettings {
            active_tab: 9,
            tabs: vec![
                TabSettings {
                    path: Some("relative".into()),
                    lock: TabLock::Free,
                    ..TabSettings::default()
                },
                TabSettings {
                    path: Some(abs("/x")),
                    ..TabSettings::default()
                },
            ],
            ..PaneSettings::default()
        };
        let p = restore_pane(Some(&odd), start);
        assert_eq!(p.tabs[0].path, start);
        assert_eq!(p.tabs[0].lock, Lock::None);
        assert_eq!(p.active, 1);

        // A name on an unlocked tab (hand-edited file), or a blank one:
        // not kept.
        let named = PaneSettings {
            tabs: vec![
                TabSettings {
                    path: Some(abs("/x")),
                    name: Some("이름".into()),
                    ..TabSettings::default()
                },
                TabSettings {
                    path: Some(abs("/y")),
                    lock: TabLock::Fixed,
                    name: Some("  ".into()),
                    ..TabSettings::default()
                },
            ],
            ..PaneSettings::default()
        };
        let p = restore_pane(Some(&named), start);
        assert_eq!(
            (p.tabs[0].name.clone(), p.tabs[1].name.clone()),
            (None, None)
        );

        // A free lock starts at its locked folder, not where it was left;
        // other tabs where they were.
        let moved = PaneSettings {
            tabs: vec![
                TabSettings {
                    path: Some(abs("/home/deep/er")),
                    lock: TabLock::Free,
                    lock_path: Some(abs("/home")),
                    ..TabSettings::default()
                },
                TabSettings {
                    path: Some(abs("/y/z")),
                    lock: TabLock::Fixed,
                    ..TabSettings::default()
                },
                TabSettings {
                    path: Some(abs("/w/v")),
                    ..TabSettings::default()
                },
            ],
            ..PaneSettings::default()
        };
        let p = restore_pane(Some(&moved), start);
        let paths: Vec<_> = p.tabs.iter().map(|t| t.path.clone()).collect();
        assert_eq!(paths, [abs("/home"), abs("/y/z"), abs("/w/v")]);
        assert_eq!(p.tabs[0].home_to_return(), None);
    }

    /// Clicks on the tab bar: a tab activates it, its middle click closes
    /// it, `+` makes a new one.
    #[test]
    fn tab_bar_clicks() {
        let ctx = egui::Context::default();
        let pal = theme::Palette::for_visuals(&ctx.style().visuals);
        let infos: Vec<TabInfo> = ["a", "b"]
            .iter()
            .map(|t| TabInfo {
                title: t.to_string(),
                tooltip: format!("/{t}"),
                lock: LockKind::None,
                results: false,
                alone: false,
            })
            .collect();
        let frame = |events: Vec<egui::Event>| {
            let mut out = Vec::new();
            let _ = ctx.run(input(events), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    out = tab_bar::tab_bar(ui, egui::Id::new("t"), &infos, 0, true, &pal);
                });
            });
            out
        };
        let click = |pos: egui::Pos2, button: egui::PointerButton| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ]
        };
        frame(vec![]);
        // CentralPanel margin ~8, then the picture; tabs are 200 wide here
        // (1000 px window).
        let first = 8.0 + glyphs::MARK + tab_bar::MARK_GAP + 2.0;
        let second = egui::pos2(first + 200.0 + 2.0 + 40.0, 18.0);
        let out = frame(click(second, egui::PointerButton::Primary));
        assert_eq!(out, vec![TabEvent::Activate(1)]);
        frame(vec![]);
        let out = frame(click(second, egui::PointerButton::Middle));
        assert_eq!(out, vec![TabEvent::Close(1)]);
        // `×` of the inactive tab: shown on hover, then clicked. The tab
        // must stay "hovered" while the pointer is on its `×`.
        let cross = egui::pos2(first + 200.0 + 2.0 + 200.0 - 6.0 - 8.0, 18.0);
        frame(vec![egui::Event::PointerMoved(cross)]);
        frame(vec![]);
        let out = frame(click(cross, egui::PointerButton::Primary));
        assert_eq!(out, vec![TabEvent::Close(1)]);
        frame(vec![]);
        let plus = egui::pos2(1000.0 - 8.0 - 12.0, 18.0);
        let out = frame(click(plus, egui::PointerButton::Primary));
        assert_eq!(out, vec![TabEvent::New]);
    }

    /// Runs the delete dialog as the app does (stray focus released at the
    /// start of each frame) for a few idle frames, then presses `Enter`.
    fn delete_dialog_enter(mode: Mode) -> dialogs::Outcome {
        let ctx = egui::Context::default();
        let pal = theme::Palette::for_visuals(&ctx.style().visuals);
        let mut d = dialogs::DeleteConfirm {
            mode,
            sources: vec![PathBuf::from("a.txt")],
            is_dir: vec![false],
            files_size: 1,
            stamp: None,
            just_opened: true,
        };
        let mut outcome = dialogs::Outcome::Open;
        for frame in 0..5 {
            let events = if frame == 4 { vec![enter()] } else { vec![] };
            let _ = ctx.run(input(events), |ctx| {
                release_stray_focus(ctx);
                outcome = dialogs::delete_ui(ctx, &mut d, &pal);
            });
            if frame < 4 {
                assert_eq!(outcome, dialogs::Outcome::Open, "frame {frame}");
            }
        }
        outcome
    }

    #[test]
    fn trash_dialog_enter_runs_after_several_frames() {
        assert_eq!(delete_dialog_enter(Mode::Trash), dialogs::Outcome::Run);
    }

    #[test]
    fn permanent_dialog_enter_cancels_after_several_frames() {
        assert_eq!(
            delete_dialog_enter(Mode::Permanent),
            dialogs::Outcome::Cancel
        );
    }

    /// A reason that wraps in a narrow window makes the job panel taller
    /// (it used to keep last frame's height and cut the line off).
    #[test]
    fn job_list_grows_with_wrapped_failure() {
        use crate::filesystem::ops::OpError;
        use crate::filesystem::ops::transfer::{Failure, Progress, Report};
        let ctx = egui::Context::default();
        theme::install_style(&ctx, Default::default());
        let pal = theme::Palette::for_visuals(&ctx.style().visuals);
        let mut tasks = Tasks::default();
        tasks.add(tasks::Task {
            id: 1,
            kind: tasks::TaskKind::Trash,
            count: 1,
            dest: None,
            stamp: None,
            started: true,
            progress: Progress::default(),
            ask: None,
            cancelling: false,
            report: Some(Report {
                failed: vec![Failure {
                    path: "X:/temp/rp-e6-n1.txt".into(),
                    error: OpError::Io {
                        kind: std::io::ErrorKind::Unsupported,
                        message: "이 드라이브에는 휴지통이 없습니다 (네트워크·이동식 드라이브)"
                            .into(),
                    },
                }],
                ..Default::default()
            }),
        });
        let height_at = |width: f32| {
            let mut height = 0.0;
            for _ in 0..4 {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 700.0),
                    )),
                    ..Default::default()
                };
                let _ = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let r = ui.scope(|ui| dialogs::job_list(ui, &tasks, &pal));
                        height = r.response.rect.height();
                    });
                });
            }
            height
        };
        let wide = height_at(1000.0);
        let narrow = height_at(300.0);
        assert!(narrow > wide + 5.0, "wide {wide}, narrow {narrow}");
    }

    #[test]
    fn trash_failed_dialog_enter_keeps_after_several_frames() {
        let ctx = egui::Context::default();
        let pal = theme::Palette::for_visuals(&ctx.style().visuals);
        let mut t = dialogs::TrashFailed {
            paths: vec![PathBuf::from("a.txt")],
            jobs: vec![],
            stamp: None,
            just_opened: true,
        };
        let mut outcome = dialogs::Outcome::Open;
        for frame in 0..5 {
            let events = if frame == 4 { vec![enter()] } else { vec![] };
            let _ = ctx.run(input(events), |ctx| {
                release_stray_focus(ctx);
                outcome = dialogs::trash_failed_ui(ctx, &mut t, &pal);
            });
        }
        assert_eq!(outcome, dialogs::Outcome::Cancel);
    }

    /// D2: `Enter` before the check waits; the folder turns out missing,
    /// the dialog stays open; the next `Enter` (focus on the run button
    /// by then, kept over frames) runs and makes the folder.
    #[test]
    fn confirm_enter_waits_for_check_then_makes_missing_folder() {
        let ctx = egui::Context::default();
        let pal = theme::Palette::for_visuals(&ctx.style().visuals);
        let mut c = Confirm::new(Kind::Copy, vec![PathBuf::from("/a/x")], None, "/b".into());
        let frame = |c: &mut Confirm, events| {
            let mut outcome = dialogs::Outcome::Open;
            let _ = ctx.run(input(events), |ctx| {
                release_stray_focus(ctx);
                outcome = dialogs::confirm_ui(ctx, c, &pal);
            });
            outcome
        };
        c.start_check(1);
        assert_eq!(frame(&mut c, vec![enter()]), dialogs::Outcome::Open);
        let first = PathBuf::from("/b/new");
        assert!(!c.check_done(1, dest::Dest::Missing { first }));
        for _ in 0..4 {
            assert_eq!(frame(&mut c, vec![]), dialogs::Outcome::Open);
        }
        assert_eq!(frame(&mut c, vec![enter()]), dialogs::Outcome::Run);
        assert!(c.create());

        // A character typed in the same frame as Enter: the checked
        // (missing) result was for other text, so nothing runs yet.
        let mut c = Confirm::new(Kind::Copy, vec![PathBuf::from("/a/x")], None, "/b".into());
        c.start_check(1);
        let first = PathBuf::from("/b/new");
        c.check_done(1, dest::Dest::Missing { first });
        assert_eq!(frame(&mut c, vec![]), dialogs::Outcome::Open);
        let typed = vec![egui::Event::Text("2".into()), enter()];
        assert_eq!(frame(&mut c, typed), dialogs::Outcome::Open);
        // One source: its name was selected (batch 2 item 7).
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(c.target, format!("/b{sep}2"), "the name part was selected");
        assert!(c.needs_check() && !c.create());

        // Windows E2E D6: pasted text, its check done before the next
        // frame, then `Enter` in the field. The user may not have seen the
        // hint: it stops and focuses the run button; the next `Enter` runs.
        let mut c = Confirm::new(Kind::Copy, vec![PathBuf::from("/a/x")], None, "/b".into());
        assert_eq!(frame(&mut c, vec![]), dialogs::Outcome::Open);
        c.start_check(1);
        let first = PathBuf::from("/b/new");
        assert!(!c.check_done(1, dest::Dest::Missing { first }));
        assert_eq!(frame(&mut c, vec![enter()]), dialogs::Outcome::Open);
        assert_eq!(frame(&mut c, vec![]), dialogs::Outcome::Open);
        assert_eq!(frame(&mut c, vec![enter()]), dialogs::Outcome::Run);
        assert!(c.create());

        let mut c = Confirm::new(Kind::Move, vec![PathBuf::from("/a/x")], None, "/b".into());
        c.start_check(1);
        c.check_done(1, dest::Dest::NotFolder);
        for _ in 0..3 {
            assert_eq!(frame(&mut c, vec![enter()]), dialogs::Outcome::Open);
        }
    }

    /// The original reason for releasing focus: a button outside any
    /// dialog (sidebar, ⚙) must not keep the keyboard.
    #[test]
    fn button_outside_dialog_loses_focus() {
        let ctx = egui::Context::default();
        let mut id = None;
        for frame in 0..3 {
            let _ = ctx.run(input(vec![]), |ctx| {
                release_stray_focus(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    let b = ui.button("sidebar");
                    if frame == 0 {
                        b.request_focus();
                    }
                    id = Some(b.id);
                });
            });
        }
        assert_ne!(ctx.memory(|m| m.focused()), id);
    }
}
