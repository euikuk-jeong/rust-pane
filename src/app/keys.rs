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

    match key {
        Key::ArrowUp if alt || (is_mac && cmd) => Some(Parent),
        Key::ArrowUp => mv(self::Move::Up),
        Key::ArrowDown => mv(self::Move::Down),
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
        Key::H if !is_mac && cmd => Some(ToggleHidden),
        _ if is_mac && cmd_shift && physical == Some(Key::Period) => Some(ToggleHidden),
        _ => None,
    }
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
            // Plain F5/F6 are copy/move (M2), not sort.
            assert_eq!(act(Key::F5, NONE, mac), None);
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
    fn refresh() {
        for mac in [false, true] {
            assert_eq!(act(Key::R, cmd(mac), mac), Some(Action::Refresh));
        }
    }
}
