//! Per-pane path history: back/forward stacks and a recent list.
//! Shared by the pane's tabs. Saving to settings comes with M1-c.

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
        let target = self.back.pop()?;
        push_capped(&mut self.forward, current.to_path_buf());
        self.remember(&target);
        Some(target)
    }

    /// `Alt+→`: the reverse of [`Self::back`].
    pub fn forward(&mut self, current: &Path) -> Option<PathBuf> {
        let target = self.forward.pop()?;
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

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }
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
