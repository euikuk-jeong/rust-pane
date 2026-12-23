//! Key press → list action. Pure, so the bindings can be tested.
//!
//! `command` is egui's modifier: Cmd on macOS, Ctrl elsewhere. OS-specific
//! extras (mac `Cmd+↑`, hidden toggle) take `is_mac` so both OS tables can
//! be tested on any machine.

use std::collections::HashSet;

use eframe::egui::{Event, Key, Modifiers};

use crate::config::ViewMode;
use crate::filesystem::sort::SortKey;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    /// List: a column left; thumbnails: one item.
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// `extend` (Shift): add the passed rows to the selection.
    Move {
        to: Move,
        extend: bool,
    },
    Enter,
    Parent,
    SwitchPane,
    ToggleSelect,
    /// `Insert`: toggle, then cursor down.
    ToggleSelectDown,
    SelectAll,
    ClearSelection,
    Sort(SortKey),
    ToggleHidden,
    Refresh,
    Back,
    Forward,
    /// `Alt+↓`: recent paths popup.
    RecentList,
    /// `Alt+D` (mac also `Cmd+Shift+G`): edit the path bar.
    EditPath,
    /// `Num+`: select by pattern.
    PatternSelect,
    /// `Num-`: deselect by pattern.
    PatternDeselect,
    /// `F1`: shortcut overlay.
    Help,
    /// win `Ctrl+F1`, mac `Cmd+Option+S`: show or fold the sidebar.
    ToggleSidebar,
    /// `F6`: copy to the other pane (confirm dialog).
    CopyFiles,
    /// `Shift+F6`: move to the other pane (confirm dialog).
    MoveFiles,
    /// `F2`: rename in place.
    Rename,
    /// `F7` / `Cmd/Ctrl+Shift+N`: new folder.
    NewFolder,
    /// `Cmd/Ctrl+J`: answer a waiting conflict, else show the job panel.
    Jobs,
    /// `F8` / `Delete` (mac also `Cmd+Backspace`): to the trash.
    Trash,
    /// `Shift+F8` / `Shift+Delete` (mac also `Cmd+Option+Backspace`).
    DeleteForever,
    /// `Alt+Shift+Enter`: size of the selected (or cursor) folders.
    FolderSize,
    /// `Cmd/Ctrl+C`: put the files on the app's own clipboard.
    ClipCopy,
    /// `Cmd/Ctrl+X`.
    ClipCut,
    /// `Cmd/Ctrl+V`: copy or move them into this pane's folder.
    ClipPaste,
    /// `Cmd/Ctrl+Shift+C`: names as text.
    CopyNames,
    /// `Cmd/Ctrl+Alt+C`: full paths as text.
    CopyPaths,
    /// `Cmd/Ctrl+T`: new tab with the current folder.
    NewTab,
    /// `Cmd/Ctrl+W`.
    CloseTab,
    /// `Ctrl+Tab` (physical Ctrl on both OS).
    NextTab,
    /// `Ctrl+Shift+Tab`.
    PrevTab,
    /// win `Ctrl+↑`, mac `Cmd+Enter`: the cursor folder in a new tab.
    OpenInNewTab,
    /// `Shift+F10`: the right-click menu, next to the cursor row.
    ContextMenu,
    /// win `Alt+Enter`, mac `Cmd+I`: properties of the selection (or
    /// cursor entry).
    Properties,
    /// `F3`: preview the cursor file in its own window.
    Preview,
    /// `F4`: open the selection (or cursor file) in its external app.
    OpenExternal,
    /// `Cmd/Ctrl+1/2/3`: details, list, thumbnails for this tab.
    View(ViewMode),
    /// `Ctrl+M` (physical Ctrl on both OS): rename the selection (or
    /// cursor entry) by rules in a window.
    MultiRename,
    /// `Alt+F7`, `Cmd/Ctrl+F`: the file search window.
    Search,
}

/// egui-winit turns the clipboard shortcuts into these events instead of
/// key presses (also Windows `Ctrl+Insert`, `Shift+Insert`,
/// `Shift+Delete`), with or without extra modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clip {
    Copy,
    Cut,
    Paste,
}

/// What a clipboard event means for the list, given the modifiers held.
pub fn clip_action(clip: Clip, m: Modifiers, is_windows: bool) -> Option<Action> {
    let cmd = only(m, true, false, false);
    let shift = only(m, false, true, false);
    match clip {
        Clip::Copy if cmd => Some(Action::ClipCopy),
        Clip::Copy if only(m, true, true, false) => Some(Action::CopyNames),
        Clip::Copy if only(m, true, false, true) => Some(Action::CopyPaths),
        Clip::Cut if cmd => Some(Action::ClipCut),
        // Windows `Shift+Delete` arrives as cut.
        Clip::Cut if is_windows && shift => Some(Action::DeleteForever),
        Clip::Paste if cmd || (is_windows && shift) => Some(Action::ClipPaste),
        _ => None,
    }
}

impl Action {
    /// Acts once per key press: a held key's auto-repeat must not queue
    /// the same delete or paste again before the list refreshes.
    pub fn once_per_press(self) -> bool {
        matches!(
            self,
            Action::Trash
                | Action::DeleteForever
                | Action::ClipPaste
                | Action::FolderSize
                | Action::OpenExternal
                | Action::ToggleSidebar
        )
    }
}

/// Pairs clipboard shortcuts with their key releases.
///
/// egui-winit swallows the press of a clipboard shortcut: it sends a
/// [`Clip`] event instead, and for paste only while the OS clipboard holds
/// text. The release still arrives as a key. So a release of `V` or
/// `Insert` whose press never arrived, with no clipboard event since, was
/// a paste with no text on the OS clipboard. Held modifiers do not matter
/// (Cmd/Ctrl may be let go before `V`). A clipboard event repeated while
/// the key is held is ignored.
#[derive(Debug, Default)]
pub struct ClipKeys {
    /// Keys whose press reached the app and are still down.
    pressed: HashSet<Key>,
    /// A clipboard event came and its key is not released yet.
    pending: bool,
}

/// What one frame's events mean for the file clipboard.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ClipFrame {
    /// A new clipboard shortcut (not a repeat).
    pub clip: Option<Clip>,
    /// A paste that sent no event (no text on the OS clipboard).
    pub silent_paste: bool,
}

impl ClipKeys {
    /// Reads every frame's events, whoever owns the keyboard, so a key
    /// typed in a text field is not taken for a paste when its release
    /// arrives after the field closed.
    pub fn observe(&mut self, events: &[Event]) -> ClipFrame {
        let mut frame = ClipFrame::default();
        for ev in events {
            match ev {
                Event::Key {
                    key, pressed: true, ..
                } => self.press(*key),
                Event::Key {
                    key,
                    pressed: false,
                    ..
                } => frame.silent_paste |= self.release(*key),
                Event::Copy | Event::Cut | Event::Paste(_) => {
                    let clip = match ev {
                        Event::Copy => Clip::Copy,
                        Event::Cut => Clip::Cut,
                        _ => Clip::Paste,
                    };
                    if self.clip_event() {
                        frame.clip = Some(clip);
                    }
                }
                _ => {}
            }
        }
        frame
    }

    fn press(&mut self, key: Key) {
        self.pressed.insert(key);
    }

    /// A clipboard event: `false` for a repeat of the held shortcut.
    fn clip_event(&mut self) -> bool {
        !std::mem::replace(&mut self.pending, true)
    }

    /// A key release: `true` when it ends a paste no event reported.
    fn release(&mut self, key: Key) -> bool {
        if self.pressed.remove(&key) {
            return false;
        }
        if std::mem::take(&mut self.pending) {
            return false;
        }
        matches!(key, Key::V | Key::Insert)
    }

    /// The window lost the keyboard: releases may never come.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Plain modifier sets. `command` replaces Ctrl/Cmd in comparisons.
fn only(m: Modifiers, command: bool, shift: bool, alt: bool) -> bool {
    // On macOS `ctrl` is a separate key from `command`; treat a pressed
    // Ctrl there as "other modifier" so Ctrl+arrows (Spaces) do not match.
    let stray_ctrl = m.ctrl && !m.command;
    m.command == command && m.shift == shift && m.alt == alt && !stray_ctrl
}

/// `key` is the logical key, `physical` the key position (used where the
/// logical key changes with Shift, e.g. `.` → `>`).
pub fn action_for(key: Key, physical: Option<Key>, m: Modifiers, is_mac: bool) -> Option<Action> {
    use Action::*;
    let none = only(m, false, false, false);
    let shift = only(m, false, true, false);
    let cmd = only(m, true, false, false);
    let cmd_shift = only(m, true, true, false);
    let alt = only(m, false, false, true);

    let mv = |to| {
        if none {
            Some(Move { to, extend: false })
        } else if shift {
            Some(Move { to, extend: true })
        } else {
            None
        }
    };

    // Brackets by position too: on many layouts `[` needs AltGr/Option.
    let is = |k: Key| key == k || physical == Some(k);

    // Physical Ctrl (not mac Cmd), as browsers switch tabs on both OS.
    let ctrl_key = |shift: bool| m.ctrl && m.shift == shift && !m.alt && !(is_mac && m.mac_cmd);

    match key {
        Key::Tab if ctrl_key(false) => Some(NextTab),
        Key::Tab if ctrl_key(true) => Some(PrevTab),
        // Physical Ctrl on both OS: mac `Cmd+M` minimizes the window.
        Key::M if ctrl_key(false) => Some(MultiRename),
        Key::T if cmd => Some(NewTab),
        Key::W if cmd => Some(CloseTab),
        Key::ArrowUp if !is_mac && cmd => Some(OpenInNewTab),
        Key::Enter if is_mac && cmd => Some(OpenInNewTab),
        Key::ArrowUp if alt || (is_mac && cmd) => Some(Parent),
        Key::ArrowUp => mv(self::Move::Up),
        Key::ArrowDown if alt => Some(RecentList),
        Key::ArrowDown => mv(self::Move::Down),
        Key::ArrowLeft if alt => Some(Back),
        Key::ArrowRight if alt => Some(Forward),
        Key::ArrowLeft => mv(self::Move::Left),
        Key::ArrowRight => mv(self::Move::Right),
        Key::Num1 if cmd => Some(View(ViewMode::Details)),
        Key::Num2 if cmd => Some(View(ViewMode::List)),
        Key::Num3 if cmd => Some(View(ViewMode::Thumbnails)),
        _ if is_mac && cmd && is(Key::OpenBracket) => Some(Back),
        _ if is_mac && cmd && is(Key::CloseBracket) => Some(Forward),
        Key::D if alt => Some(EditPath),
        Key::G if is_mac && cmd_shift => Some(EditPath),
        // Numpad `+` only: Shift+`=` also gives logical `+` but its
        // physical key is `=`. Numpad `-` and the main `-` are the same
        // key to egui, so plain `-` also opens deselect (not in search).
        Key::Plus if none && physical == Some(Key::Plus) => Some(PatternSelect),
        Key::Minus if none => Some(PatternDeselect),
        Key::PageUp => mv(self::Move::PageUp),
        Key::PageDown => mv(self::Move::PageDown),
        Key::Home => mv(self::Move::Home),
        Key::End => mv(self::Move::End),
        Key::Enter if none => Some(Enter),
        Key::Tab if none || shift => Some(SwitchPane),
        Key::Space if none => Some(ToggleSelect),
        Key::Insert if none => Some(ToggleSelectDown),
        Key::A if cmd => Some(SelectAll),
        Key::A if cmd_shift => Some(ClearSelection),
        Key::Escape if none => Some(ClearSelection),
        Key::F3 if cmd => Some(Sort(SortKey::Name)),
        Key::F4 if cmd => Some(Sort(SortKey::Extension)),
        Key::F5 if cmd => Some(Sort(SortKey::Modified)),
        Key::F6 if cmd => Some(Sort(SortKey::Size)),
        Key::R if cmd => Some(Refresh),
        Key::F1 if none => Some(Help),
        // macOS itself takes Ctrl+F1 and Cmd+F1; Finder's key there, by
        // position (Option+S types `ß`).
        Key::F1 if !is_mac && cmd => Some(ToggleSidebar),
        _ if is_mac && only(m, true, false, true) && is(Key::S) => Some(ToggleSidebar),
        Key::F3 if none => Some(Preview),
        Key::F4 if none => Some(OpenExternal),
        // Batch 2 item 6 (2026-12-21): F6 copies, Shift+F6 moves, F5
        // reads again (was F5 copy, F6 move, Shift+F6 rename).
        Key::F5 if none => Some(Refresh),
        Key::F6 if none => Some(CopyFiles),
        Key::F6 if shift => Some(MoveFiles),
        Key::F2 if none => Some(Rename),
        Key::F7 if none => Some(NewFolder),
        Key::F7 if alt => Some(Search),
        Key::F if cmd => Some(Search),
        Key::N if cmd_shift => Some(NewFolder),
        Key::J if cmd => Some(Jobs),
        Key::F8 | Key::Delete if none => Some(Trash),
        Key::F8 | Key::Delete if shift => Some(DeleteForever),
        Key::Backspace if is_mac && cmd => Some(Trash),
        Key::Backspace if is_mac && only(m, true, false, true) => Some(DeleteForever),
        Key::Enter if only(m, false, true, true) => Some(FolderSize),
        Key::Enter if !is_mac && alt => Some(Properties),
        Key::I if is_mac && cmd => Some(Properties),
        // No menu (Apps) key: egui-winit drops it.
        Key::F10 if shift => Some(ContextMenu),
        Key::H if !is_mac && cmd => Some(ToggleHidden),
        _ if is_mac && cmd_shift && physical == Some(Key::Period) => Some(ToggleHidden),
        _ => None,
    }
}

/// Whether text typed with modifiers `m` goes to quick search. Cmd/Ctrl
/// are shortcuts and mac Option types symbols, so those are dropped; but
/// Windows AltGr (reported as Ctrl+Alt) types ordinary letters (`ł`, `@`).
pub fn is_search_text(m: Modifiers, is_windows: bool) -> bool {
    let alt_gr = is_windows && m.ctrl && m.alt;
    alt_gr || !(m.alt || m.command || m.ctrl)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers::NONE;
    const SHIFT: Modifiers = Modifiers::SHIFT;
    const ALT: Modifiers = Modifiers::ALT;

    /// What egui-winit reports for the `command` key on each OS: Cmd sets
    /// `mac_cmd` + `command` on macOS, Ctrl sets `ctrl` + `command` elsewhere.
    fn cmd(is_mac: bool) -> Modifiers {
        let key = if is_mac {
            Modifiers::MAC_CMD
        } else {
            Modifiers::CTRL
        };
        key | Modifiers::COMMAND
    }

    fn act(key: Key, m: Modifiers, is_mac: bool) -> Option<Action> {
        action_for(key, Some(key), m, is_mac)
    }

    #[test]
    fn arrows_move_and_shift_extends() {
        for mac in [false, true] {
            assert_eq!(
                act(Key::ArrowDown, NONE, mac),
                Some(Action::Move {
                    to: Move::Down,
                    extend: false
                })
            );
            assert_eq!(
                act(Key::End, SHIFT, mac),
                Some(Action::Move {
                    to: Move::End,
                    extend: true
                })
            );
        }
    }

    #[test]
    fn parent_keys() {
        for mac in [false, true] {
            // Too easy to press by accident (2026-12-22).
            assert_eq!(act(Key::Backspace, NONE, mac), None);
            assert_eq!(act(Key::ArrowUp, ALT, mac), Some(Action::Parent));
        }
        assert_eq!(act(Key::ArrowUp, cmd(true), true), Some(Action::Parent));
        // Windows `Ctrl+↑` is "folder in a new tab" (TC).
        assert_eq!(
            act(Key::ArrowUp, cmd(false), false),
            Some(Action::OpenInNewTab)
        );
    }

    #[test]
    fn tab_keys() {
        for mac in [false, true] {
            assert_eq!(act(Key::T, cmd(mac), mac), Some(Action::NewTab));
            assert_eq!(act(Key::W, cmd(mac), mac), Some(Action::CloseTab));
            // Physical Ctrl on both OS.
            assert_eq!(
                act(Key::Tab, Modifiers::CTRL | cmd(false), mac),
                Some(Action::NextTab)
            );
            assert_eq!(
                act(Key::Tab, Modifiers::CTRL | SHIFT | cmd(false), mac),
                Some(Action::PrevTab)
            );
            assert_eq!(act(Key::T, NONE, mac), None, "letters are quick search");
        }
        // Multi rename: physical Ctrl+M on both OS, never mac Cmd+M.
        assert_eq!(
            act(Key::M, Modifiers::CTRL | cmd(false), false),
            Some(Action::MultiRename)
        );
        assert_eq!(
            act(Key::M, Modifiers::CTRL, true),
            Some(Action::MultiRename)
        );
        for mac in [false, true] {
            assert_eq!(act(Key::F7, ALT, mac), Some(Action::Search));
            assert_eq!(act(Key::F, cmd(mac), mac), Some(Action::Search));
            assert_eq!(act(Key::F, NONE, mac), None, "letters are quick search");
        }
        assert_eq!(act(Key::M, cmd(true), true), None);
        assert_eq!(act(Key::M, Modifiers::CTRL | SHIFT, true), None);
        // mac: `Ctrl` alone sets no `command`; `Cmd+Tab` is the OS app switcher.
        assert_eq!(act(Key::Tab, Modifiers::CTRL, true), Some(Action::NextTab));
        assert_eq!(act(Key::Tab, cmd(true), true), None);
        assert_eq!(act(Key::Enter, cmd(true), true), Some(Action::OpenInNewTab));
        assert_eq!(act(Key::Enter, cmd(false), false), None);
    }

    #[test]
    fn selection_keys() {
        for mac in [false, true] {
            assert_eq!(act(Key::Space, NONE, mac), Some(Action::ToggleSelect));
            assert_eq!(act(Key::Insert, NONE, mac), Some(Action::ToggleSelectDown));
            assert_eq!(act(Key::A, cmd(mac), mac), Some(Action::SelectAll));
            assert_eq!(
                act(Key::A, cmd(mac) | SHIFT, mac),
                Some(Action::ClearSelection)
            );
            assert_eq!(act(Key::Escape, NONE, mac), Some(Action::ClearSelection));
        }
    }

    #[test]
    fn plain_letters_are_left_for_quick_search() {
        for mac in [false, true] {
            assert_eq!(act(Key::A, NONE, mac), None);
            assert_eq!(act(Key::H, NONE, mac), None);
            assert_eq!(act(Key::R, SHIFT, mac), None);
        }
    }

    #[test]
    fn sort_keys() {
        for mac in [false, true] {
            assert_eq!(
                act(Key::F3, cmd(mac), mac),
                Some(Action::Sort(SortKey::Name))
            );
            assert_eq!(
                act(Key::F4, cmd(mac), mac),
                Some(Action::Sort(SortKey::Extension))
            );
            assert_eq!(
                act(Key::F5, cmd(mac), mac),
                Some(Action::Sort(SortKey::Modified))
            );
            assert_eq!(
                act(Key::F6, cmd(mac), mac),
                Some(Action::Sort(SortKey::Size))
            );
            // Plain F5/F6 are refresh/copy, not sort.
            assert_eq!(act(Key::F5, NONE, mac), Some(Action::Refresh));
            assert_eq!(act(Key::F6, NONE, mac), Some(Action::CopyFiles));
        }
    }

    #[test]
    fn hidden_toggle_per_os() {
        assert_eq!(act(Key::H, cmd(false), false), Some(Action::ToggleHidden));
        // mac Cmd+H hides the app (OS), so it must not toggle.
        assert_eq!(act(Key::H, cmd(true), true), None);
        // mac Cmd+Shift+.: the logical key may arrive as something else
        // under Shift; the physical key decides.
        assert_eq!(
            action_for(Key::Comma, Some(Key::Period), cmd(true) | SHIFT, true),
            Some(Action::ToggleHidden)
        );
        assert_eq!(
            action_for(Key::Period, Some(Key::Period), cmd(false) | SHIFT, false),
            None
        );
    }

    #[test]
    fn mac_ctrl_is_not_command() {
        // Ctrl+↓ on mac is a Mission Control gesture, not a list move.
        assert_eq!(act(Key::ArrowDown, Modifiers::CTRL, true), None);
        assert_eq!(act(Key::A, Modifiers::CTRL, true), None);
    }

    #[test]
    fn tab_switches_pane() {
        assert_eq!(act(Key::Tab, NONE, false), Some(Action::SwitchPane));
        assert_eq!(act(Key::Tab, SHIFT, false), Some(Action::SwitchPane));
        assert_eq!(act(Key::Tab, cmd(false), false), Some(Action::NextTab));
    }

    #[test]
    fn history_keys() {
        for mac in [false, true] {
            assert_eq!(act(Key::ArrowLeft, ALT, mac), Some(Action::Back));
            assert_eq!(act(Key::ArrowRight, ALT, mac), Some(Action::Forward));
            assert_eq!(act(Key::ArrowDown, ALT, mac), Some(Action::RecentList));
        }
        assert_eq!(act(Key::OpenBracket, cmd(true), true), Some(Action::Back));
        assert_eq!(
            act(Key::CloseBracket, cmd(true), true),
            Some(Action::Forward)
        );
        // Layouts where `[` is typed differently: the key position counts.
        assert_eq!(
            action_for(Key::A, Some(Key::OpenBracket), cmd(true), true),
            Some(Action::Back)
        );
        assert_eq!(act(Key::OpenBracket, cmd(false), false), None);
        // Plain arrows move the cursor (columns in the list view).
        assert_eq!(
            act(Key::ArrowLeft, NONE, false),
            Some(Action::Move {
                to: Move::Left,
                extend: false
            })
        );
        assert_eq!(
            act(Key::ArrowRight, SHIFT, true),
            Some(Action::Move {
                to: Move::Right,
                extend: true
            })
        );
    }

    #[test]
    fn view_keys() {
        for mac in [false, true] {
            let c = cmd(mac);
            assert_eq!(
                act(Key::Num1, c, mac),
                Some(Action::View(ViewMode::Details))
            );
            assert_eq!(act(Key::Num2, c, mac), Some(Action::View(ViewMode::List)));
            assert_eq!(
                act(Key::Num3, c, mac),
                Some(Action::View(ViewMode::Thumbnails))
            );
            // Plain digits are quick search.
            assert_eq!(act(Key::Num1, NONE, mac), None);
        }
    }

    #[test]
    fn edit_path_keys() {
        for mac in [false, true] {
            assert_eq!(act(Key::D, ALT, mac), Some(Action::EditPath));
        }
        assert_eq!(act(Key::G, cmd(true) | SHIFT, true), Some(Action::EditPath));
        assert_eq!(act(Key::G, cmd(false) | SHIFT, false), None);
    }

    #[test]
    fn pattern_keys() {
        assert_eq!(act(Key::Plus, NONE, false), Some(Action::PatternSelect));
        // Shift+`=` → logical `+`, physical `=`: left to quick search.
        assert_eq!(action_for(Key::Plus, Some(Key::Equals), SHIFT, false), None);
        assert_eq!(action_for(Key::Plus, Some(Key::Equals), NONE, false), None);
        assert_eq!(act(Key::Minus, NONE, false), Some(Action::PatternDeselect));
        // Cmd/Ctrl +/- stay UI zoom (handled by eframe).
        assert_eq!(act(Key::Minus, cmd(false), false), None);
    }

    #[test]
    fn refresh() {
        for mac in [false, true] {
            assert_eq!(act(Key::R, cmd(mac), mac), Some(Action::Refresh));
        }
    }

    #[test]
    fn help_key() {
        for mac in [false, true] {
            assert_eq!(act(Key::F1, NONE, mac), Some(Action::Help));
        }
    }

    #[test]
    fn sidebar_key() {
        assert_eq!(act(Key::F1, cmd(false), false), Some(Action::ToggleSidebar));
        assert_eq!(act(Key::F1, cmd(false) | SHIFT, false), None);
        assert_eq!(act(Key::F1, cmd(true), true), None);
        let finder = cmd(true) | ALT;
        assert_eq!(act(Key::S, finder, true), Some(Action::ToggleSidebar));
        // Another layout: the key where S is.
        assert_eq!(
            action_for(Key::O, Some(Key::S), finder, true),
            Some(Action::ToggleSidebar)
        );
        // Windows Ctrl+Alt is AltGr: typing.
        assert_eq!(act(Key::S, cmd(false) | ALT, false), None);
        // Held: folds once, no flicker.
        assert!(Action::ToggleSidebar.once_per_press());
    }

    #[test]
    fn file_operation_keys() {
        for mac in [false, true] {
            assert_eq!(act(Key::F5, NONE, mac), Some(Action::Refresh));
            assert_eq!(act(Key::F6, NONE, mac), Some(Action::CopyFiles));
            assert_eq!(act(Key::F6, SHIFT, mac), Some(Action::MoveFiles));
            assert_eq!(act(Key::F5, SHIFT, mac), None);
            assert_eq!(act(Key::F2, NONE, mac), Some(Action::Rename));
            assert_eq!(act(Key::F7, NONE, mac), Some(Action::NewFolder));
            let cmd_shift = cmd(mac) | SHIFT;
            assert_eq!(act(Key::N, cmd_shift, mac), Some(Action::NewFolder));
            assert_eq!(act(Key::J, cmd(mac), mac), Some(Action::Jobs));
            // Cmd/Ctrl+F5/F6 stay sorting.
            assert_eq!(
                act(Key::F5, cmd(mac), mac),
                Some(Action::Sort(SortKey::Modified))
            );
            assert_eq!(
                act(Key::F6, cmd(mac), mac),
                Some(Action::Sort(SortKey::Size))
            );
        }
    }

    #[test]
    fn menu_and_properties_keys() {
        for mac in [false, true] {
            assert_eq!(act(Key::F10, SHIFT, mac), Some(Action::ContextMenu));
            assert_eq!(act(Key::F10, NONE, mac), None);
        }
        assert_eq!(act(Key::Enter, ALT, false), Some(Action::Properties));
        assert_eq!(act(Key::I, cmd(true), true), Some(Action::Properties));
        assert_eq!(act(Key::Enter, ALT, true), None);
        assert_eq!(act(Key::I, cmd(false), false), None);
        // Alt+Shift+Enter stays the folder size.
        assert_eq!(
            act(Key::Enter, ALT | SHIFT, false),
            Some(Action::FolderSize)
        );
    }

    #[test]
    fn preview_and_external_keys() {
        for mac in [false, true] {
            assert_eq!(act(Key::F3, NONE, mac), Some(Action::Preview));
            assert_eq!(act(Key::F4, NONE, mac), Some(Action::OpenExternal));
            assert_eq!(act(Key::F3, SHIFT, mac), None);
            assert_eq!(act(Key::F4, ALT, mac), None);
            // Cmd/Ctrl+F3/F4 stay sort keys.
            assert_eq!(
                act(Key::F3, cmd(mac), mac),
                Some(Action::Sort(SortKey::Name))
            );
        }
    }

    #[test]
    fn delete_and_size_keys() {
        for mac in [false, true] {
            assert_eq!(act(Key::F8, NONE, mac), Some(Action::Trash));
            assert_eq!(act(Key::Delete, NONE, mac), Some(Action::Trash));
            assert_eq!(act(Key::F8, SHIFT, mac), Some(Action::DeleteForever));
            assert_eq!(act(Key::Delete, SHIFT, mac), Some(Action::DeleteForever));
            assert_eq!(act(Key::Enter, ALT | SHIFT, mac), Some(Action::FolderSize));
        }
        assert_eq!(act(Key::Backspace, cmd(true), true), Some(Action::Trash));
        assert_eq!(
            act(Key::Backspace, cmd(true) | ALT, true),
            Some(Action::DeleteForever)
        );
        // Windows Ctrl+Backspace deletes nothing.
        assert_eq!(act(Key::Backspace, cmd(false), false), None);
    }

    #[test]
    fn clipboard_events() {
        for mac in [false, true] {
            let c = cmd(mac);
            assert_eq!(clip_action(Clip::Copy, c, !mac), Some(Action::ClipCopy));
            assert_eq!(
                clip_action(Clip::Copy, c | SHIFT, !mac),
                Some(Action::CopyNames)
            );
            assert_eq!(
                clip_action(Clip::Copy, c | ALT, !mac),
                Some(Action::CopyPaths)
            );
            assert_eq!(clip_action(Clip::Cut, c, !mac), Some(Action::ClipCut));
            assert_eq!(clip_action(Clip::Paste, c, !mac), Some(Action::ClipPaste));
        }
        // Windows: Shift+Delete, Shift+Insert.
        assert_eq!(
            clip_action(Clip::Cut, SHIFT, true),
            Some(Action::DeleteForever)
        );
        assert_eq!(
            clip_action(Clip::Paste, SHIFT, true),
            Some(Action::ClipPaste)
        );
        assert_eq!(clip_action(Clip::Cut, SHIFT, false), None);
    }

    #[test]
    fn clip_keys_pair_events_and_releases() {
        let mut k = ClipKeys::default();
        // Paste with text: the event acts, repeats and the release do not.
        assert!(k.clip_event());
        assert!(!k.clip_event());
        assert!(!k.release(Key::V));
        // Paste without text (Cmd/Ctrl+V or Shift+Insert): only the
        // release comes, and it is the paste.
        assert!(k.release(Key::V));
        assert!(k.release(Key::Insert));
        // Typed `v` / plain `Insert`: their presses arrived.
        k.press(Key::V);
        assert!(!k.release(Key::V));
        k.press(Key::Insert);
        assert!(!k.release(Key::Insert));
        // Ctrl+C / Ctrl+Insert (copy): event, then its release.
        assert!(k.clip_event());
        assert!(!k.release(Key::Insert));
        // Other swallowed releases are never a paste.
        assert!(!k.release(Key::C));
        k.clip_event();
        k.reset();
        assert!(k.clip_event());
    }

    fn key(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn clip_frames() {
        let mut k = ClipKeys::default();
        let paste = Event::Paste("x".into());
        let first = k.observe(std::slice::from_ref(&paste));
        assert_eq!(first.clip, Some(Clip::Paste));
        // Held: repeated event, then the release.
        let held = k.observe(&[paste, key(Key::V, false, cmd(false))]);
        assert_eq!(held, ClipFrame::default());
        // No text: release only, Ctrl already let go.
        let silent = k.observe(&[key(Key::V, false, NONE)]);
        assert!(silent.silent_paste);
        // `v` typed (press seen in an earlier frame, maybe in a text
        // field), released later: not a paste.
        k.observe(&[key(Key::V, true, NONE)]);
        assert!(!k.observe(&[key(Key::V, false, NONE)]).silent_paste);
    }

    #[test]
    fn repeats_ignored_for_delete_and_paste() {
        assert!(Action::Trash.once_per_press());
        assert!(Action::ClipPaste.once_per_press());
        assert!(
            !Action::Move {
                to: Move::Down,
                extend: false
            }
            .once_per_press()
        );
    }

    #[test]
    fn search_text_modifiers() {
        assert!(is_search_text(NONE, false));
        assert!(is_search_text(SHIFT, true));
        // mac Option symbols, Cmd/Ctrl shortcuts: dropped.
        assert!(!is_search_text(ALT, false));
        assert!(!is_search_text(cmd(true), false));
        assert!(!is_search_text(cmd(false), true));
        // Windows AltGr = Ctrl+Alt (Shift may be held too).
        let alt_gr = cmd(false) | ALT;
        assert!(is_search_text(alt_gr, true));
        assert!(is_search_text(alt_gr | SHIFT, true));
        assert!(!is_search_text(alt_gr, false));
    }
}
