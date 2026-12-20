//! Tab operations of a pane (M3): open, close, move, cycle, and the lock
//! rules. No egui here; rules in `doc/requirements.md` "탭".

use std::path::{Path, PathBuf};

use super::pane::{Lock, Pane, TabState};
use crate::filesystem::sort::SortOrder;

/// Whether a tab may be closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Close {
    Yes,
    /// The pane's only tab.
    Last,
    /// Free lock: never closed (unlock first).
    Pinned,
    /// Fixed lock: ask first.
    Ask,
}

impl Pane {
    /// A new tab right of the active one, made active. Not listed yet.
    pub fn open_tab(&mut self, path: PathBuf, sort: SortOrder) -> usize {
        let mut tab = TabState::new(path);
        tab.sort = sort;
        // Same view as the tab it opens from.
        tab.view = self.tab().view;
        let at = self.active + 1;
        self.tabs.insert(at, tab);
        self.active = at;
        at
    }

    /// Puts `tab` right of the active one without switching to it.
    pub fn add_tab(&mut self, tab: TabState) -> usize {
        let at = self.active + 1;
        self.tabs.insert(at, tab);
        at
    }

    pub fn close_check(&self, index: usize) -> Close {
        if self.tabs.len() <= 1 {
            return Close::Last;
        }
        match self.tabs.get(index).map(|t| &t.lock) {
            Some(Lock::Free { .. }) => Close::Pinned,
            Some(Lock::Fixed) => Close::Ask,
            _ => Close::Yes,
        }
    }

    /// Removes tab `index` (the caller checked [`Self::close_check`]).
    /// Closing the active tab activates its right neighbor, else the left.
    /// True if the active tab changed.
    pub fn close_tab(&mut self, index: usize) -> bool {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return false;
        }
        self.tabs.remove(index);
        if index < self.active {
            self.active -= 1;
            false
        } else if index == self.active {
            self.active = index.min(self.tabs.len() - 1);
            true
        } else {
            false
        }
    }

    /// "Close other tabs": every tab but `keep` and the locked ones.
    /// True if the active tab changed.
    pub fn close_others(&mut self, keep: usize) -> bool {
        let Some(keep_id) = self.tabs.get(keep).map(|t| t.id) else {
            return false;
        };
        let active_id = self.tab().id;
        self.tabs.retain(|t| t.id == keep_id || t.lock.is_locked());
        let still = self.index_of(active_id);
        self.active = still.or_else(|| self.index_of(keep_id)).unwrap_or(0);
        still.is_none()
    }

    /// Drag in the tab bar: tab `from` goes to position `to`. The active
    /// tab stays the same tab.
    pub fn move_tab(&mut self, from: usize, to: usize) {
        let len = self.tabs.len();
        if from >= len || to >= len || from == to {
            return;
        }
        let active_id = self.tab().id;
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = self.index_of(active_id).unwrap_or(0);
    }

    /// `Ctrl+Tab` / `Ctrl+Shift+Tab`, wrapping around.
    pub fn cycle(&mut self, forward: bool) -> usize {
        let len = self.tabs.len();
        self.active = if forward {
            (self.active + 1) % len
        } else {
            (self.active + len - 1) % len
        };
        self.active
    }

    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub fn tab_by_id_mut(&mut self, id: u64) -> Option<&mut TabState> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// A move of the active tab to `path` opens a new tab instead: the
    /// tab has a fixed lock and `path` is another folder.
    pub fn redirects(&self, path: &Path) -> bool {
        let tab = self.tab();
        tab.lock == Lock::Fixed && tab.path != path
    }

    /// The tab bar shows always when `always` (⚙ "탭이 1개여도 탭 바
    /// 표시"), else with more than one tab or a locked one.
    pub fn shows_tab_bar(&self, always: bool) -> bool {
        always || self.tabs.len() > 1 || self.tabs.iter().any(|t| t.lock.is_locked())
    }

    /// "이 탭 복제": a copy of tab `index` (folder, sort, view; no lock or
    /// name) right of it, made active. Not listed yet.
    pub fn duplicate_tab(&mut self, index: usize) -> Option<usize> {
        let tab = self.tabs.get(index)?;
        // The menu entry is off for result lists: a copy would list the
        // folder instead.
        if tab.results.is_some() {
            return None;
        }
        let mut copy = copy_of(tab);
        copy.view = self.tabs[index].view;
        let at = index + 1;
        self.tabs.insert(at, copy);
        self.active = at;
        Some(at)
    }

    /// "이름 바꾸기/잠금…": locks tab `index` with `kind` (not `None`) and
    /// names it. An empty name or the folder name means no given name.
    pub fn rename_lock(&mut self, index: usize, name: &str, kind: LockKind) {
        if kind == LockKind::None || self.tabs.get(index).is_some_and(|t| t.results.is_some()) {
            return;
        }
        let Some(before) = self.tabs.get(index).map(TabState::default_title) else {
            return;
        };
        self.set_lock(index, kind);
        let tab = &mut self.tabs[index];
        // The dialog starts with the label: a free lock's folder name is
        // not a given name after a switch to the fixed lock.
        let name = name.trim();
        let plain = name.is_empty() || name == before || name == tab.default_title();
        tab.name = (!plain).then(|| name.to_owned());
    }

    /// "모든 탭 닫기": every tab that is not locked, but the active one
    /// stays (a pane keeps one tab). False: nothing closed.
    pub fn close_all(&mut self) -> bool {
        let before = self.tabs.len();
        self.close_others(self.active);
        self.tabs.len() != before
    }

    /// "중복 탭 닫기": of the tabs showing the same folder, keeps the
    /// locked ones and the active one, else the leftmost. Search result
    /// tabs are never duplicates. The active tab stays. Returns the number
    /// closed.
    pub fn close_duplicates(&mut self) -> usize {
        let active_id = self.tab().id;
        let mut drop = Vec::new();
        for (i, t) in self.tabs.iter().enumerate() {
            if t.results.is_some() || t.lock.is_locked() || t.id == active_id {
                continue;
            }
            let kept_twin = self.tabs.iter().enumerate().any(|(j, o)| {
                j != i
                    && o.results.is_none()
                    && o.path == t.path
                    && (o.lock.is_locked() || o.id == active_id || (j < i && !drop.contains(&j)))
            });
            if kept_twin {
                drop.push(i);
            }
        }
        for &i in drop.iter().rev() {
            self.tabs.remove(i);
        }
        self.active = self.index_of(active_id).unwrap_or(0);
        drop.len()
    }

    /// Sets the lock of tab `index`; a new free lock takes the tab's
    /// current folder as its home. The same kind again changes nothing (a
    /// free lock keeps its home).
    pub fn set_lock(&mut self, index: usize, kind: LockKind) {
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        // A result list is saved as its folder: a lock would come back on
        // a plain folder tab. Unlocking stays possible.
        if LockKind::of(&tab.lock) == kind || (tab.results.is_some() && kind != LockKind::None) {
            return;
        }
        if kind == LockKind::None {
            tab.name = None;
        }
        tab.lock = match kind {
            LockKind::None => Lock::None,
            LockKind::Fixed => Lock::Fixed,
            LockKind::Free => Lock::Free {
                home: tab.path.clone(),
            },
        };
    }
}

/// Lock choice in the tab menu (and the settings file).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKind {
    None,
    Fixed,
    Free,
}

impl LockKind {
    pub fn of(lock: &Lock) -> Self {
        match lock {
            Lock::None => LockKind::None,
            Lock::Fixed => LockKind::Fixed,
            Lock::Free { .. } => LockKind::Free,
        }
    }
}

/// "Copy to the other pane", "이 탭 복제": same folder and sort, no lock
/// or name.
pub fn copy_of(tab: &TabState) -> TabState {
    let mut copy = TabState::new(tab.path.clone());
    copy.sort = tab.sort;
    copy
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::history::History;
    use crate::config::ViewMode;

    fn pane(paths: &[&str], active: usize) -> Pane {
        let tabs = paths.iter().map(|p| TabState::new(p.into())).collect();
        Pane::restore(tabs, active, History::default())
    }

    fn paths(p: &Pane) -> Vec<&str> {
        p.tabs.iter().map(|t| t.path.to_str().unwrap()).collect()
    }

    #[test]
    fn new_tab_goes_right_of_active_and_is_active() {
        let mut p = pane(&["/a", "/b", "/c"], 0);
        assert_eq!(p.open_tab("/n".into(), SortOrder::default()), 1);
        assert_eq!(paths(&p), ["/a", "/n", "/b", "/c"]);
        assert_eq!(p.active, 1);
        assert!(p.tab().unlisted());
    }

    #[test]
    fn add_tab_keeps_active() {
        let mut p = pane(&["/a", "/b"], 1);
        assert_eq!(p.add_tab(TabState::new("/n".into())), 2);
        assert_eq!(p.active, 1);
        assert_eq!(paths(&p), ["/a", "/b", "/n"]);
    }

    #[test]
    fn closing_active_goes_to_right_neighbor_else_left() {
        let mut p = pane(&["/a", "/b", "/c"], 1);
        assert!(p.close_tab(1));
        assert_eq!(
            (paths(&p), p.tab().path.to_str()),
            (vec!["/a", "/c"], Some("/c"))
        );
        assert!(p.close_tab(1));
        assert_eq!(p.tab().path.to_str(), Some("/a"));
        assert!(!p.close_tab(0), "the last tab stays");
        assert_eq!(p.tabs.len(), 1);
    }

    #[test]
    fn closing_another_tab_keeps_active_tab() {
        let mut p = pane(&["/a", "/b", "/c"], 2);
        assert!(!p.close_tab(0));
        assert_eq!(p.tab().path.to_str(), Some("/c"));
        assert!(!p.close_tab(0));
        assert_eq!(p.active, 0);
        assert_eq!(p.tab().path.to_str(), Some("/c"));
    }

    #[test]
    fn close_check_by_lock() {
        let mut p = pane(&["/a"], 0);
        assert_eq!(p.close_check(0), Close::Last);
        p.open_tab("/b".into(), SortOrder::default());
        assert_eq!(p.close_check(1), Close::Yes);
        p.set_lock(1, LockKind::Fixed);
        assert_eq!(p.close_check(1), Close::Ask);
        p.set_lock(1, LockKind::Free);
        assert_eq!(p.close_check(1), Close::Pinned);
    }

    #[test]
    fn close_others_keeps_locked_tabs() {
        let mut p = pane(&["/a", "/b", "/c", "/d"], 3);
        p.set_lock(0, LockKind::Fixed);
        assert!(p.close_others(1));
        assert_eq!(paths(&p), ["/a", "/b"]);
        assert_eq!(p.tab().path.to_str(), Some("/b"));

        let mut p = pane(&["/a", "/b", "/c"], 1);
        assert!(!p.close_others(1));
        assert_eq!(paths(&p), ["/b"]);
        assert_eq!(p.active, 0);
    }

    #[test]
    fn move_tab_keeps_active_tab() {
        let mut p = pane(&["/a", "/b", "/c"], 0);
        p.move_tab(0, 2);
        assert_eq!(paths(&p), ["/b", "/c", "/a"]);
        assert_eq!(p.tab().path.to_str(), Some("/a"));
        p.move_tab(2, 0);
        assert_eq!(paths(&p), ["/a", "/b", "/c"]);
        p.move_tab(1, 9);
        assert_eq!(paths(&p), ["/a", "/b", "/c"], "out of range ignored");
    }

    #[test]
    fn cycle_wraps() {
        let mut p = pane(&["/a", "/b", "/c"], 2);
        assert_eq!(p.cycle(true), 0);
        assert_eq!(p.cycle(false), 2);
        assert_eq!(p.cycle(false), 1);
    }

    #[test]
    fn fixed_lock_redirects_other_folders_only() {
        let mut p = pane(&["/a"], 0);
        assert!(!p.redirects(Path::new("/b")));
        p.set_lock(0, LockKind::Fixed);
        assert!(p.redirects(Path::new("/b")));
        assert!(!p.redirects(Path::new("/a")), "same folder (refresh)");
        p.set_lock(0, LockKind::Free);
        assert!(!p.redirects(Path::new("/b")), "free lock moves freely");
    }

    #[test]
    fn free_lock_keeps_its_name() {
        let mut p = pane(&["/home/u/work"], 0);
        p.set_lock(0, LockKind::Free);
        p.tab_mut().path = "/tmp".into();
        assert_eq!(p.tab().title(), "work");
        p.set_lock(0, LockKind::None);
        assert_eq!(p.tab().title(), "tmp");
        p.tab_mut().path = "/".into();
        assert_eq!(p.tab().title(), "/");
    }

    /// Review finding: picking the free lock again moved its folder.
    #[test]
    fn free_lock_again_keeps_its_folder() {
        let mut p = pane(&["/home/u/work"], 0);
        p.set_lock(0, LockKind::Free);
        p.tab_mut().path = "/tmp".into();
        p.set_lock(0, LockKind::Free);
        assert_eq!(
            p.tab().lock,
            Lock::Free {
                home: "/home/u/work".into()
            }
        );
        // Another kind and back: the new free lock starts here.
        p.set_lock(0, LockKind::Fixed);
        p.set_lock(0, LockKind::Free);
        assert_eq!(
            p.tab().lock,
            Lock::Free {
                home: "/tmp".into()
            }
        );
    }

    #[test]
    fn tab_bar_with_two_tabs_or_a_lock() {
        let mut p = pane(&["/a"], 0);
        assert!(!p.shows_tab_bar(false));
        assert!(p.shows_tab_bar(true), "⚙ option: also with one tab");
        p.set_lock(0, LockKind::Fixed);
        assert!(p.shows_tab_bar(false));
        p.set_lock(0, LockKind::None);
        p.open_tab("/b".into(), SortOrder::default());
        assert!(p.shows_tab_bar(false));
    }

    #[test]
    fn duplicate_goes_right_of_its_tab_and_is_active() {
        let mut p = pane(&["/a", "/b", "/c"], 2);
        p.set_lock(0, LockKind::Fixed);
        p.tabs[0].view = ViewMode::List;
        p.tabs[0].sort.descending = true;
        assert_eq!(p.duplicate_tab(0), Some(1));
        assert_eq!(paths(&p), ["/a", "/a", "/b", "/c"]);
        assert_eq!(p.active, 1);
        let d = p.tab();
        assert_eq!(
            (d.lock.clone(), d.view, d.sort.descending),
            (Lock::None, ViewMode::List, true)
        );
        assert!(d.unlisted());
        assert_eq!(p.duplicate_tab(9), None);
        assert_eq!(p.tabs.len(), 4);
    }

    #[test]
    fn rename_lock_names_and_locks() {
        let mut p = pane(&["/home/u/work", "/b"], 0);
        p.rename_lock(0, "  프로젝트 ", LockKind::Fixed);
        assert_eq!(p.tabs[0].lock, Lock::Fixed);
        assert_eq!(p.tabs[0].title(), "프로젝트");
        // Free lock: the name stays while the folder changes.
        p.rename_lock(0, "프로젝트", LockKind::Free);
        p.tabs[0].path = "/tmp".into();
        assert_eq!(p.tabs[0].title(), "프로젝트");
        // Empty or the folder name: no given name.
        p.rename_lock(0, "", LockKind::Free);
        assert_eq!(
            (p.tabs[0].name.clone(), p.tabs[0].title()),
            (None, "work".into())
        );
        p.rename_lock(0, "work", LockKind::Free);
        assert_eq!(p.tabs[0].name, None);
        // `None` is not a choice of the dialog: nothing changes.
        p.rename_lock(1, "x", LockKind::None);
        assert_eq!(
            (p.tabs[1].lock.clone(), p.tabs[1].name.clone()),
            (Lock::None, None)
        );
        // Out of range: ignored.
        p.rename_lock(9, "x", LockKind::Fixed);
    }

    /// Review finding: the dialog's prefilled free-lock label became a
    /// given name on a switch to the fixed lock.
    #[test]
    fn free_lock_label_is_not_a_name_after_switch() {
        let mut p = pane(&["/work"], 0);
        p.set_lock(0, LockKind::Free);
        p.tab_mut().path = "/work/sub".into();
        let shown = p.tab().title();
        assert_eq!(shown, "work");
        p.rename_lock(0, &shown, LockKind::Fixed);
        assert_eq!(p.tab().name, None);
        assert_eq!(p.tab().title(), "sub");
    }

    /// E2E E3: a locked or named result list came back as a folder tab.
    #[test]
    fn result_list_takes_no_lock_or_name() {
        let mut p = pane(&["/a"], 0);
        p.tabs[0].results = Some("*.txt".into());
        p.set_lock(0, LockKind::Fixed);
        p.set_lock(0, LockKind::Free);
        p.rename_lock(0, "결과", LockKind::Fixed);
        assert_eq!(
            (p.tab().lock.clone(), p.tab().name.clone()),
            (Lock::None, None)
        );
        assert_eq!(p.tab().title(), "검색: *.txt");
    }

    #[test]
    fn result_list_is_not_duplicated() {
        let mut p = pane(&["/a"], 0);
        p.tabs[0].results = Some("*.txt".into());
        assert_eq!(p.duplicate_tab(0), None);
        assert_eq!(p.tabs.len(), 1);
    }

    #[test]
    fn unlocking_drops_the_name() {
        let mut p = pane(&["/a"], 0);
        p.rename_lock(0, "이름", LockKind::Fixed);
        p.set_lock(0, LockKind::Free);
        assert_eq!(p.tab().title(), "이름", "another lock keeps it");
        p.set_lock(0, LockKind::None);
        assert_eq!(p.tab().name, None);
        assert_eq!(p.tab().title(), "a");
    }

    #[test]
    fn close_all_keeps_active_and_locked() {
        let mut p = pane(&["/a", "/b", "/c", "/d"], 2);
        p.set_lock(0, LockKind::Free);
        assert!(p.close_all());
        assert_eq!(paths(&p), ["/a", "/c"]);
        assert_eq!(p.tab().path.to_str(), Some("/c"));
        assert!(!p.close_all(), "nothing left to close");
        let mut one = pane(&["/a"], 0);
        assert!(!one.close_all());
        assert_eq!(one.tabs.len(), 1);
    }

    #[test]
    fn close_duplicates_keeps_leftmost_active_and_locked() {
        let mut p = pane(&["/a", "/b", "/a", "/a", "/b", "/c"], 3);
        // `/a`: the active one (index 3) is the one kept; `/b`: the
        // leftmost.
        assert_eq!(p.close_duplicates(), 3);
        assert_eq!(paths(&p), ["/b", "/a", "/c"]);
        assert_eq!(p.active, 1);

        let mut p = pane(&["/a", "/a", "/a"], 0);
        p.set_lock(2, LockKind::Fixed);
        assert_eq!(p.close_duplicates(), 1);
        assert_eq!(paths(&p), ["/a", "/a"]);
        assert_eq!(p.tabs[1].lock, Lock::Fixed);
        assert_eq!(p.active, 0);

        let mut p = pane(&["/a", "/b"], 1);
        assert_eq!(p.close_duplicates(), 0);
        assert_eq!(p.active, 1);
    }

    #[test]
    fn search_results_are_never_duplicates() {
        let mut p = pane(&["/a", "/a"], 0);
        p.tabs[1].results = Some("*.txt".into());
        assert_eq!(p.close_duplicates(), 0);
        assert_eq!(p.tabs.len(), 2);
    }

    #[test]
    fn copy_has_folder_and_sort_but_no_lock() {
        let mut p = pane(&["/a"], 0);
        p.set_lock(0, LockKind::Fixed);
        p.tab_mut().sort.descending = true;
        let c = copy_of(p.tab());
        assert_eq!(c.path, p.tab().path);
        assert_eq!(c.sort, p.tab().sort);
        assert_eq!(c.lock, Lock::None);
        assert_ne!(c.id, p.tab().id);
    }
}
