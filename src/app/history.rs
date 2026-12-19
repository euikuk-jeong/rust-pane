//! Per-pane path history: back/forward stacks and a recent list.
//! Shared by the pane's tabs. Saved in the settings file (not exported).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

/// Size of the `Alt+↓` recent list.
pub const MAX_RECENT: usize = 30;
/// Back/forward stacks drop their oldest entries past this.
const MAX_STACK: usize = 100;

#[derive(Debug, Default)]
pub struct History {
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    /// Newest first, no duplicates.
    recent: VecDeque<PathBuf>,
}

impl History {
    /// A normal move (not back/forward) from `from` to `to`: `from` goes on
    /// the back stack and the forward stack is cleared.
    pub fn visit(&mut self, from: &Path, to: &Path) {
        if from == to {
            return;
        }
        push_capped(&mut self.back, from.to_path_buf());
        self.forward.clear();
        self.remember(to);
    }

    /// `Alt+←`: the path to go to, if any. `current` moves to forward.
    pub fn back(&mut self, current: &Path) -> Option<PathBuf> {
        let target = pop_other(&mut self.back, current)?;
        push_capped(&mut self.forward, current.to_path_buf());
        self.remember(&target);
        Some(target)
    }

    /// `Alt+→`: the reverse of [`Self::back`].
    pub fn forward(&mut self, current: &Path) -> Option<PathBuf> {
        let target = pop_other(&mut self.forward, current)?;
        push_capped(&mut self.back, current.to_path_buf());
        self.remember(&target);
        Some(target)
    }

    /// Puts `path` at the top of the recent list.
    pub fn remember(&mut self, path: &Path) {
        self.recent.retain(|p| p != path);
        self.recent.push_front(path.to_path_buf());
        self.recent.truncate(MAX_RECENT);
    }

    pub fn recent(&self) -> impl Iterator<Item = &PathBuf> {
        self.recent.iter()
    }

    /// Rebuilds history from the settings file: stacks oldest first, recent
    /// newest first. Hand-edited lists are capped and de-duplicated.
    pub fn from_saved(back: Vec<PathBuf>, forward: Vec<PathBuf>, recent: Vec<PathBuf>) -> Self {
        let mut h = Self::default();
        for path in back {
            push_capped(&mut h.back, path);
        }
        for path in forward {
            push_capped(&mut h.forward, path);
        }
        // Oldest first so the newest ends on top.
        for path in recent.iter().rev() {
            h.remember(path);
        }
        h
    }

    /// `(back, forward, recent)` in [`Self::from_saved`] order.
    pub fn to_saved(&self) -> (Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>) {
        (
            self.back.clone(),
            self.forward.clone(),
            self.recent.iter().cloned().collect(),
        )
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }
}

/// Pops the newest entry that is not `current`. Tabs share the history, so
/// entries equal to the folder on screen can be on top; going "back" to
/// them would do nothing, so they are dropped.
fn pop_other(stack: &mut Vec<PathBuf>, current: &Path) -> Option<PathBuf> {
    while let Some(path) = stack.pop() {
        if path != current {
            return Some(path);
        }
    }
    None
}

fn push_capped(stack: &mut Vec<PathBuf>, path: PathBuf) {
    if stack.last() == Some(&path) {
        return;
    }
    stack.push(path);
    if stack.len() > MAX_STACK {
        stack.remove(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    /// Tabs share the history, so the top of a stack can be the folder the
    /// active tab already shows (a locked tab sent `/locked → /` to a new
    /// tab, then the user came back to it). That entry is skipped.
    #[test]
    fn back_and_forward_skip_the_current_folder() {
        let mut h = History::default();
        h.visit(&p("/tabs"), &p("/locked"));
        h.visit(&p("/locked"), &p("/tabs"));
        assert_eq!(h.back(&p("/locked")), Some(p("/tabs")));

        let mut h = History::default();
        h.visit(&p("/a"), &p("/b"));
        assert_eq!(h.back(&p("/b")), Some(p("/a")));
        // Another tab already shows `/b`.
        assert_eq!(h.forward(&p("/b")), None);
    }

    #[test]
    fn back_and_forward_walk() {
        let mut h = History::default();
        h.visit(&p("/a"), &p("/b"));
        h.visit(&p("/b"), &p("/c"));
        assert_eq!(h.back(&p("/c")), Some(p("/b")));
        assert_eq!(h.back(&p("/b")), Some(p("/a")));
        assert_eq!(h.back(&p("/a")), None);
        assert_eq!(h.forward(&p("/a")), Some(p("/b")));
        assert_eq!(h.forward(&p("/b")), Some(p("/c")));
        assert_eq!(h.forward(&p("/c")), None);
    }

    #[test]
    fn new_visit_clears_forward() {
        let mut h = History::default();
        h.visit(&p("/a"), &p("/b"));
        h.back(&p("/b"));
        assert!(h.can_go_forward());
        h.visit(&p("/a"), &p("/x"));
        assert!(!h.can_go_forward());
        assert_eq!(h.back(&p("/x")), Some(p("/a")));
    }

    #[test]
    fn same_path_visit_is_ignored() {
        let mut h = History::default();
        h.visit(&p("/a"), &p("/a"));
        assert!(!h.can_go_back());
        assert_eq!(h.recent().count(), 0);
    }

    #[test]
    fn recent_newest_first_without_duplicates() {
        let mut h = History::default();
        h.remember(&p("/a"));
        h.visit(&p("/a"), &p("/b"));
        h.visit(&p("/b"), &p("/a"));
        let recent: Vec<_> = h.recent().cloned().collect();
        assert_eq!(recent, [p("/a"), p("/b")]);
    }

    #[test]
    fn recent_is_capped() {
        let mut h = History::default();
        for i in 0..(MAX_RECENT + 5) {
            h.remember(&p(&format!("/d{i}")));
        }
        assert_eq!(h.recent().count(), MAX_RECENT);
        assert_eq!(
            h.recent().next(),
            Some(&p(&format!("/d{}", MAX_RECENT + 4)))
        );
    }

    #[test]
    fn saved_round_trip_keeps_order() {
        let mut h = History::default();
        h.visit(&p("/a"), &p("/b"));
        h.visit(&p("/b"), &p("/c"));
        h.back(&p("/c"));
        let (back, forward, recent) = h.to_saved();

        let mut r = History::from_saved(back, forward, recent);

        assert_eq!(r.to_saved(), h.to_saved());
        assert_eq!(r.back(&p("/b")), Some(p("/a")));
        assert_eq!(r.forward(&p("/a")), Some(p("/b")));
        assert_eq!(r.forward(&p("/b")), Some(p("/c")));
    }

    #[test]
    fn from_saved_caps_and_dedups_hand_edits() {
        let many: Vec<_> = (0..MAX_STACK + 7).map(|i| p(&format!("/s{i}"))).collect();
        let recent: Vec<_> = (0..MAX_RECENT + 3)
            .map(|i| p(&format!("/r{i}")))
            .chain([p("/r0")])
            .collect();
        let h = History::from_saved(many.clone(), Vec::new(), recent);
        let (back, _, recent) = h.to_saved();
        assert_eq!(back.len(), MAX_STACK);
        assert_eq!(back.last(), many.last());
        assert_eq!(recent.len(), MAX_RECENT);
        // The duplicate at the end is older than its first place.
        assert_eq!(recent.first(), Some(&p("/r0")));
    }

    #[test]
    fn stacks_are_capped() {
        let mut h = History::default();
        for i in 0..(MAX_STACK + 10) {
            h.visit(&p(&format!("/d{i}")), &p(&format!("/d{}", i + 1)));
        }
        let mut n = 0;
        let mut cur = p(&format!("/d{}", MAX_STACK + 10));
        while let Some(prev) = h.back(&cur) {
            cur = prev;
            n += 1;
        }
        assert_eq!(n, MAX_STACK);
    }
}
