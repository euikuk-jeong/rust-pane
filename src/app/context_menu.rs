//! Right-click menu of the file list (M3): one for files and folders, one
//! for the folder itself (empty space or `..`). Opened by a right click or
//! `Shift+F10` (keyboard: next to the cursor row). The menu only reports
//! the chosen [`Command`]; the app runs it, mostly as the same action as
//! its shortcut.
//!
//! The Windows shell menu and Finder items come later; features not built
//! yet (views) are left out until they exist.

use std::ffi::OsString;

use eframe::egui::{self, Key, Pos2, Sense, Vec2};

use super::keys::Action;
use super::theme::Palette;
use crate::config::ViewMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Open,
    OpenInNewTab,
    Preview,
    OpenExternal,
    CopyTo,
    MoveTo,
    ClipCopy,
    ClipCut,
    Rename,
    MultiRename,
    Trash,
    DeleteForever,
    CopyNames,
    CopyPaths,
    FolderSize,
    Properties,
    NewFolder,
    Paste,
    NewTab,
    Refresh,
    ToggleHidden,
    /// Details, list or thumbnails for the tab (checked: the current one).
    View(ViewMode),
    CopyFolderPath,
    FolderProperties,
}

impl Command {
    pub fn label(self) -> &'static str {
        match self {
            Command::Open => "열기",
            Command::OpenInNewTab => "새 탭에서 열기",
            Command::Preview => "미리보기",
            Command::OpenExternal => "외부 앱으로 열기",
            Command::CopyTo => "상대 pane으로 복사…",
            Command::MoveTo => "상대 pane으로 이동…",
            Command::ClipCopy => "복사",
            Command::ClipCut => "잘라내기",
            Command::Rename => "이름 바꾸기",
            Command::MultiRename => "이름 여러 개 바꾸기…",
            Command::Trash => "휴지통으로",
            Command::DeleteForever => "영구 삭제…",
            Command::CopyNames => "파일명 복사",
            Command::CopyPaths => "경로 복사",
            Command::FolderSize => "폴더 크기 계산",
            Command::Properties | Command::FolderProperties => "속성",
            Command::NewFolder => "새 폴더…",
            Command::Paste => "붙여넣기",
            Command::NewTab => "새 탭",
            Command::Refresh => "새로고침",
            Command::ToggleHidden => "숨김 파일 표시",
            Command::View(ViewMode::Details) => "자세히",
            Command::View(ViewMode::List) => "목록",
            Command::View(ViewMode::Thumbnails) => "썸네일",
            Command::CopyFolderPath => "현재 폴더 경로 복사",
        }
    }

    /// Shortcut shown on the right, per OS (mac `Cmd`/`Option`).
    pub fn shortcut(self, is_mac: bool) -> String {
        let (c, a) = if is_mac {
            ("Cmd", "Option")
        } else {
            ("Ctrl", "Alt")
        };
        let s = match self {
            Command::Open => "Enter",
            Command::OpenInNewTab if is_mac => "{C}+Enter",
            Command::OpenInNewTab => "{C}+↑",
            Command::Preview => "F3",
            Command::OpenExternal => "F4",
            Command::CopyTo => "F5",
            Command::MoveTo => "F6",
            Command::ClipCopy => "{C}+C",
            Command::ClipCut => "{C}+X",
            Command::Rename => "F2",
            // Physical Ctrl on both OS (mac `Cmd+M` minimizes).
            Command::MultiRename if is_mac => "Control+M",
            Command::MultiRename => "Ctrl+M",
            Command::Trash => "F8",
            Command::DeleteForever => "Shift+F8",
            Command::CopyNames => "{C}+Shift+C",
            Command::CopyPaths => "{C}+{A}+C",
            Command::FolderSize => "{A}+Shift+Enter",
            Command::Properties | Command::FolderProperties if is_mac => "{C}+I",
            Command::Properties | Command::FolderProperties => "{A}+Enter",
            Command::NewFolder => "F7",
            Command::Paste => "{C}+V",
            Command::NewTab => "{C}+T",
            Command::Refresh => "{C}+R",
            Command::ToggleHidden if is_mac => "{C}+Shift+.",
            Command::ToggleHidden => "{C}+H",
            Command::View(ViewMode::Details) => "{C}+1",
            Command::View(ViewMode::List) => "{C}+2",
            Command::View(ViewMode::Thumbnails) => "{C}+3",
            Command::CopyFolderPath => "",
        };
        s.replace("{C}", c).replace("{A}", a)
    }

    /// The list action that does the same, if any.
    pub fn action(self) -> Option<Action> {
        Some(match self {
            Command::Open => Action::Enter,
            Command::OpenInNewTab => Action::OpenInNewTab,
            Command::Preview => Action::Preview,
            Command::OpenExternal => Action::OpenExternal,
            Command::CopyTo => Action::CopyFiles,
            Command::MoveTo => Action::MoveFiles,
            Command::ClipCopy => Action::ClipCopy,
            Command::ClipCut => Action::ClipCut,
            Command::Rename => Action::Rename,
            Command::MultiRename => Action::MultiRename,
            Command::Trash => Action::Trash,
            Command::DeleteForever => Action::DeleteForever,
            Command::CopyNames => Action::CopyNames,
            Command::CopyPaths => Action::CopyPaths,
            Command::FolderSize => Action::FolderSize,
            Command::Properties => Action::Properties,
            Command::NewFolder => Action::NewFolder,
            Command::Paste => Action::ClipPaste,
            Command::NewTab => Action::NewTab,
            Command::Refresh => Action::Refresh,
            Command::ToggleHidden => Action::ToggleHidden,
            Command::View(v) => Action::View(v),
            Command::CopyFolderPath | Command::FolderProperties => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    Item(Command),
    Separator,
}

/// What the menu is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Files and folders of the pane's folder: the selection when the
    /// right click was on a selected row, else that row alone.
    Items(Vec<OsString>),
    /// The pane's folder (empty space, `..`).
    Folder,
}

/// About the target, for which lines show.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Facts {
    /// Items in the target.
    pub count: usize,
    /// How many of them are folders.
    pub folders: usize,
    /// The app clipboard holds files (paste can run).
    pub can_paste: bool,
}

pub fn lines(target: &Target, f: Facts) -> Vec<Line> {
    use Command::*;
    use Line::{Item, Separator};
    let mut v = Vec::new();
    match target {
        Target::Items(_) => {
            v.push(Item(Open));
            if f.count == 1 && f.folders == 1 {
                v.push(Item(OpenInNewTab));
            }
            if f.count == 1 && f.folders == 0 {
                v.push(Item(Preview));
            }
            if f.folders < f.count {
                v.push(Item(OpenExternal));
            }
            v.extend([Separator, Item(CopyTo), Item(MoveTo)]);
            v.extend([Separator, Item(ClipCopy), Item(ClipCut)]);
            v.push(Separator);
            if f.count == 1 {
                v.push(Item(Rename));
            }
            v.extend([Item(MultiRename), Item(Trash), Item(DeleteForever)]);
            v.extend([Separator, Item(CopyNames), Item(CopyPaths)]);
            if f.folders > 0 {
                v.extend([Separator, Item(FolderSize)]);
            }
            v.extend([Separator, Item(Properties)]);
        }
        Target::Folder => {
            v.push(Item(NewFolder));
            if f.can_paste {
                v.push(Item(Paste));
            }
            v.extend([Separator, Item(NewTab), Item(Refresh)]);
            v.extend([Separator, Item(ToggleHidden)]);
            v.extend([
                Separator,
                Item(View(ViewMode::Details)),
                Item(View(ViewMode::List)),
                Item(View(ViewMode::Thumbnails)),
            ]);
            v.extend([Separator, Item(CopyFolderPath), Item(FolderProperties)]);
        }
    }
    v
}

/// An open menu.
#[derive(Debug, Clone)]
pub struct ContextMenu {
    pub pane: usize,
    pub target: Target,
    pub lines: Vec<Line>,
    /// Top left corner on screen.
    pub pos: Pos2,
    /// Highlighted line (keyboard): always an item. `None` until a key
    /// moves it (a right click opens with nothing highlighted).
    pub highlight: Option<usize>,
    /// The entry the cursor was on when the menu opened. Commands that
    /// act on the cursor (open, rename, new tab) put it back there first:
    /// a refresh may move the cursor while the menu is open.
    pub cursor_name: Option<OsString>,
    /// Shown for the first time this frame: the click that opened it must
    /// not count as a click elsewhere.
    pub just_opened: bool,
}

/// What the user did with the menu this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuEvent {
    Run(Command),
    Close,
}

impl ContextMenu {
    pub fn new(pane: usize, target: Target, facts: Facts, pos: Pos2, keyboard: bool) -> Self {
        let lines = lines(&target, facts);
        let mut menu = Self {
            pane,
            target,
            lines,
            pos,
            highlight: None,
            cursor_name: None,
            just_opened: true,
        };
        if keyboard {
            menu.step(1);
        }
        menu
    }

    /// Moves the highlight by one item down (`1`) or up (`-1`), skipping
    /// separators and wrapping around.
    pub fn step(&mut self, dir: isize) {
        let n = self.lines.len() as isize;
        if n == 0 {
            return;
        }
        let mut i = match self.highlight {
            Some(i) => i as isize,
            None if dir > 0 => -1,
            None => n,
        };
        for _ in 0..n {
            i = (i + dir).rem_euclid(n);
            if matches!(self.lines[i as usize], Line::Item(_)) {
                self.highlight = Some(i as usize);
                return;
            }
        }
    }

    fn highlighted(&self) -> Option<Command> {
        match self.lines.get(self.highlight?)? {
            Line::Item(c) => Some(*c),
            Line::Separator => None,
        }
    }

    /// Menu keys: `↑/↓` move, `Enter`/`Space` run, `Esc` closes (taken
    /// here, not by the list).
    pub fn key(&mut self, key: Key) -> Option<MenuEvent> {
        match key {
            Key::ArrowDown => self.step(1),
            Key::ArrowUp => self.step(-1),
            Key::Home => {
                self.highlight = None;
                self.step(1);
            }
            Key::End => {
                self.highlight = None;
                self.step(-1);
            }
            Key::Enter | Key::Space => return self.highlighted().map(MenuEvent::Run),
            Key::Escape => return Some(MenuEvent::Close),
            _ => {}
        }
        None
    }
}

/// What the check marks show: "숨김 파일 표시" and the tab's view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checks {
    pub hidden_shown: bool,
    pub view: ViewMode,
}

impl Checks {
    /// `Some(checked)` for items with a check mark.
    fn of(self, cmd: Command) -> Option<bool> {
        match cmd {
            Command::ToggleHidden => Some(self.hidden_shown),
            Command::View(v) => Some(self.view == v),
            _ => None,
        }
    }
}

/// Draws the menu.
pub fn ui(
    ctx: &egui::Context,
    menu: &mut ContextMenu,
    pal: &Palette,
    is_mac: bool,
    checks: Checks,
) -> Option<MenuEvent> {
    let mut event = None;
    let font = egui::TextStyle::Body.resolve(&ctx.style());
    let screen = ctx.screen_rect();
    let area = egui::Area::new(egui::Id::new("list-context-menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(menu.pos)
        .constrain_to(screen)
        .show(ctx, |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let row_h = font.size + 10.0;
                let width = 260.0;
                for (i, line) in menu.lines.iter().enumerate() {
                    let cmd = match line {
                        Line::Separator => {
                            ui.add_space(3.0);
                            ui.separator();
                            ui.add_space(3.0);
                            continue;
                        }
                        Line::Item(c) => *c,
                    };
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(width, row_h), Sense::CLICK);
                    if resp.hovered() {
                        menu.highlight = Some(i);
                    }
                    let lit = menu.highlight == Some(i);
                    let fg = if lit { pal.cursor_fg } else { pal.text_fg };
                    if lit {
                        ui.painter()
                            .rect_filled(rect, egui::CornerRadius::same(4), pal.cursor_bg);
                    }
                    let mut label = cmd.label().to_owned();
                    if let Some(on) = checks.of(cmd) {
                        label = format!("{} {label}", if on { "✔" } else { "  " });
                    }
                    let painter = ui.painter();
                    painter.text(
                        rect.left_center() + Vec2::new(10.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        label,
                        font.clone(),
                        fg,
                    );
                    let keys = cmd.shortcut(is_mac);
                    if !keys.is_empty() {
                        let weak = if lit { pal.cursor_fg } else { pal.weak_fg };
                        painter.text(
                            rect.right_center() - Vec2::new(10.0, 0.0),
                            egui::Align2::RIGHT_CENTER,
                            keys,
                            font.clone(),
                            weak,
                        );
                    }
                    if resp.clicked() {
                        event = Some(MenuEvent::Run(cmd));
                    }
                }
            });
        });
    let just_opened = std::mem::take(&mut menu.just_opened);
    if event.is_none() && !just_opened && area.response.clicked_elsewhere() {
        event = Some(MenuEvent::Close);
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;
    use Command::*;

    fn items(lines: &[Line]) -> Vec<Command> {
        lines
            .iter()
            .filter_map(|l| match l {
                Line::Item(c) => Some(*c),
                Line::Separator => None,
            })
            .collect()
    }

    fn facts(count: usize, folders: usize) -> Facts {
        Facts {
            count,
            folders,
            can_paste: false,
        }
    }

    #[test]
    fn one_file_menu() {
        let t = Target::Items(vec!["a.txt".into()]);
        assert_eq!(
            items(&lines(&t, facts(1, 0))),
            vec![
                Open,
                Preview,
                OpenExternal,
                CopyTo,
                MoveTo,
                ClipCopy,
                ClipCut,
                Rename,
                MultiRename,
                Trash,
                DeleteForever,
                CopyNames,
                CopyPaths,
                Properties
            ]
        );
    }

    #[test]
    fn one_folder_adds_new_tab_and_size() {
        let t = Target::Items(vec!["docs".into()]);
        let got = items(&lines(&t, facts(1, 1)));
        assert_eq!(got[1], OpenInNewTab);
        assert!(got.contains(&FolderSize));
    }

    #[test]
    fn several_items_have_no_rename_or_new_tab() {
        let t = Target::Items(vec!["a".into(), "b".into()]);
        let got = items(&lines(&t, facts(2, 2)));
        assert!(!got.contains(&Rename));
        assert!(!got.contains(&OpenInNewTab));
        assert!(got.contains(&FolderSize));
        // Folders only: nothing to preview or hand to an app.
        assert!(!got.contains(&Preview));
        assert!(!got.contains(&OpenExternal));
        // Files among them: F4 takes the files, F3 only one file.
        let got = items(&lines(&t, facts(3, 1)));
        assert!(got.contains(&OpenExternal));
        assert!(!got.contains(&Preview));
    }

    #[test]
    fn folder_menu_paste_only_with_files_on_the_clipboard() {
        let got = items(&lines(&Target::Folder, facts(0, 0)));
        assert_eq!(
            got,
            vec![
                NewFolder,
                NewTab,
                Refresh,
                ToggleHidden,
                View(ViewMode::Details),
                View(ViewMode::List),
                View(ViewMode::Thumbnails),
                CopyFolderPath,
                FolderProperties
            ]
        );
        let f = Facts {
            can_paste: true,
            ..facts(0, 0)
        };
        assert_eq!(items(&lines(&Target::Folder, f))[1], Paste);
    }

    #[test]
    fn keys_skip_separators_wrap_and_run() {
        let t = Target::Items(vec!["a.txt".into()]);
        let mut m = ContextMenu::new(0, t, facts(1, 0), Pos2::ZERO, true);
        assert_eq!(m.highlighted(), Some(Open));
        assert_eq!(m.key(Key::ArrowDown), None);
        assert_eq!(m.highlighted(), Some(Preview));
        m.key(Key::ArrowDown);
        m.key(Key::ArrowDown);
        assert_eq!(m.highlighted(), Some(CopyTo), "separator skipped");
        assert_eq!(m.key(Key::Home), None);
        assert_eq!(m.key(Key::ArrowUp), None);
        assert_eq!(m.highlighted(), Some(Properties), "wrapped to the end");
        assert_eq!(m.key(Key::Home), None);
        assert_eq!(m.key(Key::Enter), Some(MenuEvent::Run(Open)));
        assert_eq!(m.key(Key::Escape), Some(MenuEvent::Close));
    }

    #[test]
    fn mouse_open_has_no_highlight_so_enter_does_nothing() {
        let mut m = ContextMenu::new(0, Target::Folder, facts(0, 0), Pos2::ZERO, false);
        assert_eq!(m.key(Key::Enter), None);
        assert_eq!(m.key(Key::ArrowUp), None);
        assert_eq!(m.highlighted(), Some(FolderProperties));
    }

    /// Frame test: the click that opened the menu does not close it; a
    /// click on an item runs it; a click outside closes.
    #[test]
    fn mouse_frames() {
        let ctx = egui::Context::default();
        let pal = Palette::for_visuals(&ctx.style().visuals);
        let input = |events: Vec<egui::Event>| egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(1000.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let click = |pos: Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            vec![egui::Event::PointerMoved(pos), button(true), button(false)]
        };
        let pos = Pos2::new(100.0, 100.0);
        let mut m = ContextMenu::new(0, Target::Folder, facts(0, 0), pos, false);
        let frame = |m: &mut ContextMenu, events| {
            let mut out = None;
            let _ = ctx.run(input(events), |ctx| {
                let checks = Checks {
                    hidden_shown: false,
                    view: ViewMode::Details,
                };
                out = ui(ctx, m, &pal, false, checks);
            });
            out
        };
        assert_eq!(frame(&mut m, click(Pos2::new(600.0, 600.0))), None);
        assert_eq!(frame(&mut m, vec![]), None);
        // First item ("새 폴더…"), a little inside the frame.
        let first = pos + Vec2::new(40.0, 16.0);
        assert_eq!(frame(&mut m, click(first)), Some(MenuEvent::Run(NewFolder)));
        let mut m = ContextMenu::new(0, Target::Folder, facts(0, 0), pos, false);
        frame(&mut m, vec![]);
        assert_eq!(
            frame(&mut m, click(Pos2::new(600.0, 600.0))),
            Some(MenuEvent::Close)
        );
    }

    #[test]
    fn shortcuts_follow_the_os() {
        assert_eq!(ClipCopy.shortcut(false), "Ctrl+C");
        assert_eq!(ClipCopy.shortcut(true), "Cmd+C");
        assert_eq!(OpenInNewTab.shortcut(false), "Ctrl+↑");
        assert_eq!(OpenInNewTab.shortcut(true), "Cmd+Enter");
        assert_eq!(Properties.shortcut(false), "Alt+Enter");
        assert_eq!(Properties.shortcut(true), "Cmd+I");
        assert_eq!(CopyPaths.shortcut(true), "Cmd+Option+C");
    }
}
