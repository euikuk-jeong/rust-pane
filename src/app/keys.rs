//! Key press → list action. Pure, so the bindings can be tested.
//!
//! `command` is egui's modifier: Cmd on macOS, Ctrl elsewhere. OS-specific
//! extras (mac `Cmd+↑`, hidden toggle) take `is_mac` so both OS tables can
//! be tested on any machine.

use eframe::egui::{Key, Modifiers};

use crate::filesystem::sort::SortKey;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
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
    /// `F5`: copy to the other pane (confirm dialog).
    CopyFiles,
    /// `F6`: move to the other pane (confirm dialog).
    MoveFiles,
    /// `F2` / `Shift+F6`: rename in place.
    Rename,
    /// `F7` / `Cmd/Ctrl+Shift+N`: new folder.
    NewFolder,
    /// `Cmd/Ctrl+J`: answer a waiting conflict, else show the job panel.
    Jobs,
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

    match key {
        Key::ArrowUp if alt || (is_mac && cmd) => Some(Parent),
        Key::ArrowUp => mv(self::Move::Up),
        Key::ArrowDown if alt => Some(RecentList),
        Key::ArrowDown => mv(self::Move::Down),
        Key::ArrowLeft if alt => Some(Back),
        Key::ArrowRight if alt => Some(Forward),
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
        Key::Backspace if none => Some(Parent),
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
        Key::F5 if none => Some(CopyFiles),
        Key::F6 if none => Some(MoveFiles),
        Key::F6 if shift => Some(Rename),
        Key::F2 if none => Some(Rename),
        Key::F7 if none => Some(NewFolder),
        Key::N if cmd_shift => Some(NewFolder),
        Key::J if cmd => Some(Jobs),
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
            assert_eq!(act(Key::Backspace, NONE, mac), Some(Action::Parent));
            assert_eq!(act(Key::ArrowUp, ALT, mac), Some(Action::Parent));
        }
        assert_eq!(act(Key::ArrowUp, cmd(true), true), Some(Action::Parent));
        assert_eq!(act(Key::ArrowUp, cmd(false), false), None);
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
            // Plain F5/F6 are copy/move, not sort.
            assert_eq!(act(Key::F5, NONE, mac), Some(Action::CopyFiles));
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
        assert_eq!(act(Key::Tab, cmd(false), false), None);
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
        assert_eq!(act(Key::ArrowLeft, NONE, false), None);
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
            assert_eq!(act(Key::F1, cmd(mac), mac), None);
        }
    }

    #[test]
    fn file_operation_keys() {
        for mac in [false, true] {
            assert_eq!(act(Key::F5, NONE, mac), Some(Action::CopyFiles));
            assert_eq!(act(Key::F6, NONE, mac), Some(Action::MoveFiles));
            assert_eq!(act(Key::F6, SHIFT, mac), Some(Action::Rename));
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
