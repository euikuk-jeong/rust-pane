//! Right-click menu of the file list (M3): one for files and folders, one
//! for the folder itself (empty space or `..`). Opened by a right click or
//! `Shift+F10` (keyboard: next to the cursor row). The menu only reports
//! the chosen [`Command`]; the app runs it, mostly as the same action as
//! its shortcut.
//!
//! OS items (stage 2): on Windows the last item opens Explorer's own menu
//! for the items; on macOS "다음으로 열기" (a submenu of apps) and
//! "Finder에서 보기". They act on the same target as the rest.

use std::ffi::OsString;

use eframe::egui::{self, Key, Pos2, Rect, Sense, Vec2};

use super::keys::Action;
use super::theme::Palette;
use crate::config::ViewMode;
use crate::filesystem::sort::{SortKey, SortOrder};
use crate::platform::shell::{self, App, Extra};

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
    /// macOS: opens the submenu of apps.
    OpenWith,
    /// macOS: a Finder window with the items selected.
    RevealInFinder,
    /// Windows: Explorer's menu for the items.
    ShellMenu,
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
            Command::OpenWith => "다음으로 열기",
            Command::RevealInFinder => "Finder에서 보기",
            Command::ShellMenu => "더 보기 (Windows 메뉴)…",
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
            Command::CopyTo => "F6",
            Command::MoveTo => "Shift+F6",
            Command::ClipCopy => "{C}+C",
            Command::ClipCut => "{C}+X",
            Command::Rename => "F2",
            // Physical Ctrl on both OS (mac `Cmd+M` minimizes).
            Command::MultiRename if is_mac => "Control+M",
            Command::MultiRename => "Ctrl+M",
            Command::Trash => "F8",
            Command::DeleteForever => "Shift+F8",
            Command::CopyPaths => "{C}+{A}+C",
            Command::FolderSize => "{A}+Shift+Enter",
            Command::Properties | Command::FolderProperties if is_mac => "{C}+I",
            Command::Properties | Command::FolderProperties => "{A}+Enter",
            Command::NewFolder => "F7",
            Command::Paste => "{C}+V",
            Command::NewTab => "{C}+T",
            Command::Refresh => "F5",
            Command::ToggleHidden if is_mac => "{C}+Shift+.",
            Command::ToggleHidden => "{C}+H",
            Command::View(ViewMode::Details) => "{C}+1",
            Command::View(ViewMode::List) => "{C}+2",
            Command::View(ViewMode::Thumbnails) => "{C}+3",
            Command::CopyNames | Command::CopyFolderPath | Command::RevealInFinder => "",
            Command::OpenWith => "▸",
            Command::ShellMenu => "Shift+우클릭",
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
            Command::CopyFolderPath
            | Command::FolderProperties
            | Command::OpenWith
            | Command::RevealInFinder
            | Command::ShellMenu => return None,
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
    /// Which OS items the menu has (none for a search result list's
    /// empty space: it is no folder).
    pub shell: shell::Kind,
    /// Windows: a plain right click opens the Windows menu (setting), so
    /// this menu came from `Shift+right click`.
    pub shell_first: bool,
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
                if f.shell == shell::Kind::Mac {
                    v.push(Item(OpenWith));
                }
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
            if f.shell == shell::Kind::Mac {
                v.extend([Separator, Item(RevealInFinder)]);
            }
            v.extend([Separator, Item(Properties)]);
            if f.shell == shell::Kind::Windows {
                v.extend([Separator, Item(ShellMenu)]);
            }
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
            if f.shell == shell::Kind::Windows {
                v.extend([Separator, Item(ShellMenu)]);
            }
        }
    }
    v
}

/// Shortcut text of `cmd` in this menu.
fn keys(cmd: Command, f: Facts, is_mac: bool) -> String {
    match cmd {
        Command::ShellMenu if f.shell_first => "우클릭".into(),
        _ => cmd.shortcut(is_mac),
    }
}

/// Whether a right click (or the menu key) opens the Windows menu right
/// away instead of this one: the setting, turned around by `Shift` (as
/// in Explorer, `Shift` alone gives its menu with more verbs).
pub fn shell_menu_first(kind: shell::Kind, setting: bool, shift: bool) -> bool {
    kind == shell::Kind::Windows && setting != shift
}

/// One of the app's lines on top of the Windows menu for empty space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgPick {
    Run(Command),
    /// Sort by this key, in the current direction.
    Sort(SortKey),
    /// Sort direction, same key.
    Descending(bool),
}

/// The app's lines on top of the Windows menu for empty space, laid out
/// as Explorer's own: `보기 ▸` (also hidden files), `정렬 기준 ▸`,
/// `새로고침`, and `붙여넣기` when the app clipboard holds files (the
/// shell's paste reads the OS clipboard only). An [`Extra::Item`] id is an
/// index into the returned picks.
pub fn background_extras(
    view: ViewMode,
    hidden: bool,
    sort: SortOrder,
    can_paste: bool,
) -> (Vec<Extra>, Vec<BgPick>) {
    let mut picks = Vec::new();
    let mut item = |pick: BgPick, label: &str, keys: String, checked: bool| {
        picks.push(pick);
        Extra::Item {
            id: (picks.len() - 1) as u16,
            label: label.into(),
            keys,
            checked,
        }
    };
    let cmd = |c: Command| (BgPick::Run(c), c.label(), c.shortcut(false));
    let mut view_items = Vec::new();
    for mode in [ViewMode::Details, ViewMode::List, ViewMode::Thumbnails] {
        let (pick, label, keys) = cmd(Command::View(mode));
        view_items.push(item(pick, label, keys, view == mode));
    }
    view_items.push(Extra::Separator);
    let (pick, label, keys) = cmd(Command::ToggleHidden);
    view_items.push(item(pick, label, keys, hidden));

    let mut sort_items = Vec::new();
    for (key, label, keys) in [
        (SortKey::Name, "이름", "Ctrl+F3"),
        (SortKey::Extension, "확장자", "Ctrl+F4"),
        (SortKey::Size, "크기", "Ctrl+F6"),
        (SortKey::Modified, "수정일", "Ctrl+F5"),
    ] {
        sort_items.push(item(BgPick::Sort(key), label, keys.into(), sort.key == key));
    }
    sort_items.push(Extra::Separator);
    sort_items.push(item(
        BgPick::Descending(false),
        "오름차순",
        String::new(),
        !sort.descending,
    ));
    sort_items.push(item(
        BgPick::Descending(true),
        "내림차순",
        String::new(),
        sort.descending,
    ));

    let mut extras = vec![
        Extra::Sub {
            label: "보기".into(),
            items: view_items,
        },
        Extra::Sub {
            label: "정렬 기준".into(),
            items: sort_items,
        },
    ];
    let (pick, label, keys) = cmd(Command::Refresh);
    extras.push(item(pick, label, keys, false));
    if can_paste {
        let (pick, label, keys) = cmd(Command::Paste);
        extras.push(item(pick, label, keys, false));
    }
    (extras, picks)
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
    pub facts: Facts,
    /// The open "다음으로 열기" submenu (macOS).
    pub sub: Option<SubMenu>,
    /// Screen rect of the "다음으로 열기" row, where the submenu goes.
    pub sub_anchor: Option<Rect>,
}

/// The apps of "다음으로 열기", then "다른 앱…".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubMenu {
    pub apps: Vec<App>,
    /// `apps.len()` is "다른 앱…".
    pub highlight: Option<usize>,
}

impl SubMenu {
    pub fn new(apps: Vec<App>, keyboard: bool) -> Self {
        Self {
            apps,
            highlight: keyboard.then_some(0),
        }
    }

    fn len(&self) -> usize {
        self.apps.len() + 1
    }

    fn step(&mut self, dir: isize) {
        let n = self.len() as isize;
        let i = match self.highlight {
            Some(i) => i as isize + dir,
            None if dir > 0 => 0,
            None => n - 1,
        };
        self.highlight = Some(i.rem_euclid(n) as usize);
    }

    fn label(&self, i: usize) -> String {
        match self.apps.get(i) {
            Some(a) if a.default => format!("{} (기본)", a.name),
            Some(a) => a.name.clone(),
            None => "다른 앱…".into(),
        }
    }
}

/// What the user did with the menu this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuEvent {
    Run(Command),
    Close,
    /// Show the "다음으로 열기" submenu (the app looks up the apps).
    /// `keyboard`: highlight its first line.
    OpenSub {
        keyboard: bool,
    },
    /// A line of the submenu: an index into its apps, or `apps.len()`
    /// for "다른 앱…".
    OpenWithApp(usize),
}

/// Tooltip of a dimmed item, which does nothing. None is dimmed now:
/// the Windows menu also takes items of several folders.
pub fn disabled_reason(cmd: Command, f: Facts) -> Option<&'static str> {
    let _ = (cmd, f);
    None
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
            facts,
            sub: None,
            sub_anchor: None,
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

    /// What running `cmd` does: a dimmed item nothing, "다음으로 열기" opens
    /// its submenu.
    fn activate(facts: Facts, cmd: Command, keyboard: bool) -> Option<MenuEvent> {
        if disabled_reason(cmd, facts).is_some() {
            return None;
        }
        Some(match cmd {
            Command::OpenWith => MenuEvent::OpenSub { keyboard },
            c => MenuEvent::Run(c),
        })
    }

    /// Menu keys: `↑/↓` move, `Enter`/`Space` run, `Esc` closes (taken
    /// here, not by the list). With the submenu open the keys move in it;
    /// `←`/`Esc` close only the submenu, `→` opens it.
    pub fn key(&mut self, key: Key) -> Option<MenuEvent> {
        if let Some(sub) = self.sub.as_mut() {
            match key {
                Key::ArrowDown => sub.step(1),
                Key::ArrowUp => sub.step(-1),
                Key::Enter | Key::Space => return sub.highlight.map(MenuEvent::OpenWithApp),
                Key::ArrowLeft | Key::Escape => self.sub = None,
                _ => {}
            }
            return None;
        }
        match key {
            Key::ArrowRight if self.highlighted() == Some(Command::OpenWith) => {
                return Self::activate(self.facts, Command::OpenWith, true);
            }
            Key::Enter | Key::Space => {
                return self
                    .highlighted()
                    .and_then(|c| Self::activate(self.facts, c, true));
            }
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
    let row = Row {
        font: font.clone(),
        height: font.size + 10.0,
        pal,
    };
    let area = egui::Area::new(egui::Id::new("list-context-menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(menu.pos)
        .constrain_to(screen)
        .show(ctx, |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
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
                    let mut label = cmd.label().to_owned();
                    if let Some(on) = checks.of(cmd) {
                        label = format!("{} {label}", if on { "✔" } else { "  " });
                    }
                    let reason = disabled_reason(cmd, menu.facts);
                    let lit = menu.highlight == Some(i);
                    let keys = keys(cmd, menu.facts, is_mac);
                    let resp = row.show(ui, &label, &keys, lit, reason.is_none());
                    if cmd == Command::OpenWith {
                        menu.sub_anchor = Some(resp.rect);
                    }
                    if resp.hovered() {
                        menu.highlight = Some(i);
                        // Pointing at the row opens the submenu, at
                        // another row closes it (as in OS menus).
                        if cmd == Command::OpenWith {
                            if menu.sub.is_none() {
                                event = Some(MenuEvent::OpenSub { keyboard: false });
                            }
                        } else {
                            menu.sub = None;
                        }
                    }
                    if let Some(reason) = reason {
                        resp.clone().on_hover_text(reason);
                    }
                    if resp.clicked() {
                        if let Some(e) = ContextMenu::activate(menu.facts, cmd, false) {
                            event = Some(e);
                        }
                    }
                }
            });
        });
    let sub_area = match (menu.sub.as_mut(), menu.sub_anchor) {
        (Some(sub), Some(anchor)) => Some(
            egui::Area::new(egui::Id::new("list-context-submenu"))
                .order(egui::Order::Foreground)
                .fixed_pos(anchor.right_top() + Vec2::new(4.0, -6.0))
                .constrain_to(screen)
                .show(ctx, |ui| {
                    egui::Frame::menu(ui.style()).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for i in 0..sub.len() {
                            if i == sub.apps.len() {
                                ui.add_space(3.0);
                                ui.separator();
                                ui.add_space(3.0);
                            }
                            let lit = sub.highlight == Some(i);
                            let resp = row.show(ui, &sub.label(i), "", lit, true);
                            if resp.hovered() {
                                sub.highlight = Some(i);
                            }
                            if resp.clicked() {
                                event = Some(MenuEvent::OpenWithApp(i));
                            }
                        }
                    });
                }),
        ),
        _ => None,
    };
    let just_opened = std::mem::take(&mut menu.just_opened);
    let elsewhere = area.response.clicked_elsewhere()
        && sub_area.is_none_or(|a| a.response.clicked_elsewhere());
    if event.is_none() && !just_opened && elsewhere {
        event = Some(MenuEvent::Close);
    }
    event
}

/// How a menu line looks.
struct Row<'a> {
    font: egui::FontId,
    height: f32,
    pal: &'a Palette,
}

impl Row<'_> {
    const WIDTH: f32 = 260.0;

    /// One line: `label` on the left, `keys` on the right. `lit`: the
    /// highlighted line. Not `enabled`: dimmed (still highlighted, so the
    /// keyboard can pass over it).
    fn show(
        &self,
        ui: &mut egui::Ui,
        label: &str,
        keys: &str,
        lit: bool,
        enabled: bool,
    ) -> egui::Response {
        let pal = self.pal;
        let (rect, resp) =
            ui.allocate_exact_size(Vec2::new(Self::WIDTH, self.height), Sense::CLICK);
        if lit && enabled {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(4), pal.cursor_bg);
        } else if lit {
            // A dimmed line gets only an outline: it must not look like it
            // can be pressed (E2E W14 memo).
            ui.painter().rect_stroke(
                rect.shrink(0.5),
                egui::CornerRadius::same(4),
                egui::Stroke::new(1.0_f32, pal.weak_fg),
                egui::StrokeKind::Inside,
            );
        }
        let fg = match (lit, enabled) {
            (_, false) => pal.weak_fg,
            (true, true) => pal.cursor_fg,
            (false, true) => pal.text_fg,
        };
        let weak = if lit && enabled {
            pal.cursor_fg
        } else {
            pal.weak_fg
        };
        let painter = ui.painter();
        painter.text(
            rect.left_center() + Vec2::new(10.0, 0.0),
            egui::Align2::LEFT_CENTER,
            label,
            self.font.clone(),
            fg,
        );
        if !keys.is_empty() {
            painter.text(
                rect.right_center() - Vec2::new(10.0, 0.0),
                egui::Align2::RIGHT_CENTER,
                keys,
                self.font.clone(),
                weak,
            );
        }
        resp
    }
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
            ..Facts::default()
        }
    }

    fn on(shell: shell::Kind, shell_first: bool, f: Facts) -> Facts {
        Facts {
            shell,
            shell_first,
            ..f
        }
    }

    #[test]
    fn windows_adds_the_shell_menu_last() {
        let t = Target::Items(vec!["a.txt".into()]);
        let got = items(&lines(&t, on(shell::Kind::Windows, true, facts(1, 0))));
        assert_eq!(got.last(), Some(&ShellMenu));
        assert!(!got.contains(&OpenWith) && !got.contains(&RevealInFinder));
        // The folder menu ends with it too (Explorer's background menu);
        // not for a search result list's empty space (no OS kind then).
        let f = on(shell::Kind::Windows, false, facts(0, 0));
        assert_eq!(items(&lines(&Target::Folder, f)).last(), Some(&ShellMenu));
        let f = on(shell::Kind::None, false, facts(0, 0));
        assert!(!items(&lines(&Target::Folder, f)).contains(&ShellMenu));
    }

    #[test]
    fn mac_adds_open_with_for_files_and_reveal() {
        let t = Target::Items(vec!["a.txt".into()]);
        let got = items(&lines(&t, on(shell::Kind::Mac, true, facts(1, 0))));
        let i = got.iter().position(|c| *c == OpenExternal).unwrap();
        assert_eq!(got[i + 1], OpenWith);
        assert_eq!(&got[got.len() - 2..], &[RevealInFinder, Properties]);
        assert!(!got.contains(&ShellMenu));
        // Folders only: no app to open them with, Finder still shows them.
        let got = items(&lines(&t, on(shell::Kind::Mac, true, facts(1, 1))));
        assert!(!got.contains(&OpenWith));
        assert!(got.contains(&RevealInFinder));
    }

    #[test]
    fn other_systems_have_no_os_items() {
        let t = Target::Items(vec!["a.txt".into()]);
        let got = items(&lines(&t, facts(1, 0)));
        assert!(
            !got.iter()
                .any(|c| matches!(c, OpenWith | RevealInFinder | ShellMenu))
        );
    }

    #[test]
    fn shell_menu_runs_for_items_of_several_folders() {
        let t = Target::Items(vec!["a/x.txt".into(), "b/y.txt".into()]);
        let f = on(shell::Kind::Windows, false, facts(2, 0));
        assert!(disabled_reason(ShellMenu, f).is_none());
        let mut m = ContextMenu::new(0, t, f, Pos2::ZERO, true);
        m.key(Key::End);
        assert_eq!(m.highlighted(), Some(ShellMenu));
        assert_eq!(m.key(Key::Enter), Some(MenuEvent::Run(ShellMenu)));
    }

    #[test]
    fn setting_and_shift_choose_the_windows_menu() {
        use shell::Kind::{Mac, None as NoOs, Windows};
        // Setting off: only Shift opens it; on: Shift opens the app's.
        assert!(!shell_menu_first(Windows, false, false));
        assert!(shell_menu_first(Windows, false, true));
        assert!(shell_menu_first(Windows, true, false));
        assert!(!shell_menu_first(Windows, true, true));
        for kind in [Mac, NoOs] {
            for (setting, shift) in [(true, false), (false, true)] {
                assert!(!shell_menu_first(kind, setting, shift));
            }
        }
    }

    #[test]
    fn shell_menu_keys_follow_the_setting() {
        let off = on(shell::Kind::Windows, false, facts(1, 0));
        let on_ = on(shell::Kind::Windows, true, facts(1, 0));
        assert_eq!(keys(ShellMenu, off, false), "Shift+우클릭");
        assert_eq!(keys(ShellMenu, on_, false), "우클릭");
        assert_eq!(keys(ClipCopy, on_, false), "Ctrl+C");
    }

    /// Ids of the items in `extras`, depth first, with their labels and
    /// checks.
    fn flat(extras: &[Extra]) -> Vec<(u16, String, bool)> {
        let mut out = Vec::new();
        for e in extras {
            match e {
                Extra::Item {
                    id, label, checked, ..
                } => out.push((*id, label.clone(), *checked)),
                Extra::Sub { items, .. } => out.extend(flat(items)),
                Extra::Separator => {}
            }
        }
        out
    }

    #[test]
    fn background_lines_like_explorer() {
        let sort = SortOrder {
            key: SortKey::Size,
            descending: true,
        };
        let (extras, picks) = background_extras(ViewMode::List, true, sort, false);
        let labels: Vec<String> = extras
            .iter()
            .map(|e| match e {
                Extra::Sub { label, .. } => format!("{label} ▸"),
                Extra::Item { label, .. } => label.clone(),
                Extra::Separator => "-".into(),
            })
            .collect();
        assert_eq!(labels, ["보기 ▸", "정렬 기준 ▸", "새로고침"]);
        let items = flat(&extras);
        // Every id indexes its pick, once.
        assert_eq!(items.len(), picks.len());
        for (i, (id, _, _)) in items.iter().enumerate() {
            assert_eq!(usize::from(*id), i);
        }
        let checked: Vec<&str> = items
            .iter()
            .filter(|(_, _, c)| *c)
            .map(|(_, l, _)| l.as_str())
            .collect();
        assert_eq!(checked, ["목록", "숨김 파일 표시", "크기", "내림차순"]);
        let at = |pick: BgPick| picks.iter().position(|p| *p == pick).unwrap();
        assert_eq!(items[at(BgPick::Sort(SortKey::Name))].1, "이름");
        assert_eq!(items[at(BgPick::Descending(false))].1, "오름차순");
        assert_eq!(items[at(BgPick::Run(Refresh))].1, "새로고침");
        assert!(!picks.contains(&BgPick::Run(Paste)));
    }

    #[test]
    fn background_paste_only_with_app_clipboard_files() {
        let (extras, picks) =
            background_extras(ViewMode::Details, false, SortOrder::default(), true);
        assert!(matches!(extras.last(), Some(Extra::Item { label, .. }) if label == "붙여넣기"));
        assert_eq!(picks.last(), Some(&BgPick::Run(Paste)));
    }

    #[test]
    fn open_with_submenu_keys() {
        let t = Target::Items(vec!["a.txt".into()]);
        let f = on(shell::Kind::Mac, true, facts(1, 0));
        let mut m = ContextMenu::new(0, t, f, Pos2::ZERO, true);
        while m.highlighted() != Some(OpenWith) {
            m.key(Key::ArrowDown);
        }
        assert_eq!(
            m.key(Key::Enter),
            Some(MenuEvent::OpenSub { keyboard: true })
        );
        assert_eq!(
            m.key(Key::ArrowRight),
            Some(MenuEvent::OpenSub { keyboard: true })
        );
        // The app fills it in.
        let app = |name: &str| App {
            name: name.into(),
            path: format!("/A/{name}.app").into(),
            default: false,
        };
        m.sub = Some(SubMenu::new(vec![app("Preview"), app("TextEdit")], true));
        assert_eq!(m.key(Key::ArrowDown), None);
        assert_eq!(m.key(Key::Enter), Some(MenuEvent::OpenWithApp(1)));
        m.key(Key::ArrowDown);
        assert_eq!(
            m.key(Key::Enter),
            Some(MenuEvent::OpenWithApp(2)),
            "다른 앱…"
        );
        m.key(Key::ArrowDown);
        assert_eq!(m.key(Key::Enter), Some(MenuEvent::OpenWithApp(0)), "wraps");
        // `Esc` closes only the submenu; the menu stays on its row.
        assert_eq!(m.key(Key::Escape), None);
        assert!(m.sub.is_none());
        assert_eq!(m.highlighted(), Some(OpenWith));
        assert_eq!(m.key(Key::Escape), Some(MenuEvent::Close));
    }

    #[test]
    fn submenu_labels_mark_the_default() {
        let sub = SubMenu::new(
            vec![App {
                name: "Preview".into(),
                path: "/A/Preview.app".into(),
                default: true,
            }],
            false,
        );
        assert_eq!(sub.highlight, None);
        assert_eq!(sub.label(0), "Preview (기본)");
        assert_eq!(sub.label(1), "다른 앱…");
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
        assert_eq!(CopyNames.shortcut(false), "");
    }
}
