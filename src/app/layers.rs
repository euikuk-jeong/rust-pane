//! Which open UI layer owns the keyboard. `Esc` closes only that layer
//! (one per press); afterwards the keyboard goes back to the next layer
//! down, ending at the active pane's list.

/// Open layers, top first. The order is the `Esc` order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// `F1` shortcut overlay.
    Help,
    /// Modal dialog (pattern select).
    Dialog,
    /// An egui menu or context menu (⚙, sidebar right-click).
    Menu,
    /// `Alt+↓` recent folders.
    RecentPopup,
    /// Suggestion list under the path field (`Esc` closes the list only).
    PathCompletions,
    /// Path field (`Esc` cancels editing).
    PathEdit,
    /// `F2` rename field in a row (`Esc` cancels).
    Rename,
    /// The command field (`Esc` goes back to the list).
    CommandLine,
    QuickSearch,
    /// The list itself: `Esc` clears the selection.
    List,
}

impl Layer {
    /// Whether the layer's own widget reads the keys (the app must not
    /// act on them as list keys).
    pub fn widget_owned(self) -> bool {
        matches!(
            self,
            Layer::Dialog
                | Layer::Menu
                | Layer::PathCompletions
                | Layer::PathEdit
                | Layer::Rename
                | Layer::CommandLine
        )
    }
}

/// What is open this frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct Open {
    pub help: bool,
    pub dialog: bool,
    pub menu: bool,
    pub recent_popup: bool,
    pub path_completions: bool,
    pub path_edit: bool,
    pub rename: bool,
    pub command_line: bool,
    pub quick_search: bool,
}

/// The layer that owns the keyboard: the topmost open one.
pub fn top(o: &Open) -> Layer {
    [
        (o.help, Layer::Help),
        (o.dialog, Layer::Dialog),
        (o.menu, Layer::Menu),
        (o.recent_popup, Layer::RecentPopup),
        (o.path_completions, Layer::PathCompletions),
        (o.path_edit, Layer::PathEdit),
        (o.rename, Layer::Rename),
        (o.command_line, Layer::CommandLine),
        (o.quick_search, Layer::QuickSearch),
    ]
    .into_iter()
    .find_map(|(open, layer)| open.then_some(layer))
    .unwrap_or(Layer::List)
}

/// How long the keyboard must rest before a waiting conflict question
/// opens by itself: a key meant for the list must not answer it.
pub const AUTO_OPEN_QUIET: std::time::Duration = std::time::Duration::from_millis(600);

/// Whether a newly waiting conflict question may open by itself: only
/// over the bare list, with no text field, no other window being typed
/// in, no mouse button held, and a resting keyboard.
pub fn may_auto_open(o: &Open, busy: bool, quiet: bool) -> bool {
    top(o) == Layer::List && !busy && quiet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_opens_only_over_a_resting_list() {
        let bare = Open::default();
        assert!(may_auto_open(&bare, false, true));
        assert!(!may_auto_open(&bare, true, true), "typing elsewhere");
        assert!(!may_auto_open(&bare, false, false), "a key just now");
        for o in [
            Open {
                dialog: true,
                ..bare
            },
            Open { menu: true, ..bare },
            Open { help: true, ..bare },
            Open {
                path_edit: true,
                ..bare
            },
            Open {
                rename: true,
                ..bare
            },
            Open {
                quick_search: true,
                ..bare
            },
            Open {
                recent_popup: true,
                ..bare
            },
        ] {
            assert!(!may_auto_open(&o, false, true), "{o:?}");
        }
    }

    #[test]
    fn nothing_open_is_list() {
        assert_eq!(top(&Open::default()), Layer::List);
    }

    #[test]
    fn escape_order_top_down() {
        // Open everything, then close the top one at a time: each Esc
        // reveals the next layer in the documented order.
        let mut o = Open {
            help: true,
            dialog: true,
            menu: true,
            recent_popup: true,
            path_completions: true,
            path_edit: true,
            rename: true,
            command_line: true,
            quick_search: true,
        };
        let mut seen = Vec::new();
        loop {
            let layer = top(&o);
            seen.push(layer);
            match layer {
                Layer::Help => o.help = false,
                Layer::Dialog => o.dialog = false,
                Layer::Menu => o.menu = false,
                Layer::RecentPopup => o.recent_popup = false,
                Layer::PathCompletions => o.path_completions = false,
                Layer::PathEdit => o.path_edit = false,
                Layer::Rename => o.rename = false,
                Layer::CommandLine => o.command_line = false,
                Layer::QuickSearch => o.quick_search = false,
                Layer::List => break,
            }
        }
        assert_eq!(
            seen,
            [
                Layer::Help,
                Layer::Dialog,
                Layer::Menu,
                Layer::RecentPopup,
                Layer::PathCompletions,
                Layer::PathEdit,
                Layer::Rename,
                Layer::CommandLine,
                Layer::QuickSearch,
                Layer::List,
            ]
        );
    }

    #[test]
    fn completions_close_before_the_field() {
        let o = Open {
            path_edit: true,
            path_completions: true,
            quick_search: true,
            ..Open::default()
        };
        assert_eq!(top(&o), Layer::PathCompletions);
    }

    #[test]
    fn menu_keeps_keys_from_the_list() {
        let o = Open {
            menu: true,
            quick_search: true,
            ..Open::default()
        };
        assert!(top(&o).widget_owned());
        assert!(!Layer::QuickSearch.widget_owned());
        assert!(!Layer::List.widget_owned());
    }
}
