//! Pane and tab state: listing, cursor, selection. No egui here, so the
//! rules can be unit-tested.
//!
//! Rows are what the list shows: an optional `..` row first, then the
//! visible entries. The cursor is a row index; the selection is a set of
//! names so it survives refresh and re-sorting.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::grid::{self, Steps};
use super::history::History;
use super::keys::Move;
use crate::config::ViewMode;
use crate::filesystem::listing::{Entry, Listing};
use crate::filesystem::matcher::{self, PatternSet};
use crate::filesystem::multi_rename::{self, Existing};
use crate::filesystem::name;
use crate::filesystem::ops::transfer::moved_to;
use crate::filesystem::sort::{self, SortKey, SortOrder};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadState {
    Loading,
    Ready,
    Failed {
        kind: io::ErrorKind,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row<'a> {
    Parent,
    Entry(&'a Entry),
}

/// A tab's lock (M3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Lock {
    #[default]
    None,
    /// Every move to another folder opens a new tab; closing asks first.
    Fixed,
    /// Moves freely but cannot be closed; named after `home`, and a
    /// double-click on the tab goes back there.
    Free { home: PathBuf },
}

impl Lock {
    pub fn is_locked(&self) -> bool {
        *self != Lock::None
    }
}

/// Tab ids are unique for the run: background results find their tab by
/// id after tabs were moved or closed.
static NEXT_TAB_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
pub struct TabState {
    pub id: u64,
    pub path: PathBuf,
    pub sort: SortOrder,
    pub lock: Lock,
    /// Name given with "이름 바꾸기/잠금…"; only a locked tab has one
    /// (unlocking drops it, as in Total Commander).
    pub name: Option<String>,
    /// Details, list or thumbnails; saved with the tab.
    pub view: ViewMode,
    pub load: LoadState,
    /// Id of the newest listing request; older results are dropped.
    pub generation: u64,
    /// Entries the OS reported but could not be read.
    pub skipped: usize,
    /// Sorted, hidden ones included.
    entries: Vec<Entry>,
    /// Indices into `entries` of the rows after the `..` row.
    visible: Vec<usize>,
    cursor: usize,
    selection: HashSet<OsString>,
    /// Name to put the cursor on when the next listing arrives.
    focus_after_load: Option<OsString>,
    /// Set when the cursor moved and the view should scroll to it.
    pub scroll_to_cursor: bool,
    /// Counts cursor moves and folder changes by the user (not those of a
    /// refresh), so a finished job can tell whether the user moved since.
    moves: u64,
    /// Folder sizes counted with `Alt+Shift+Enter` in this folder. Kept
    /// over refreshes (shown and sorted as the folder's size), dropped
    /// when the pane goes to another folder.
    folder_sizes: HashMap<OsString, u64>,
    /// While a right-click menu command runs: what it acts on, in place of
    /// the selection (an unselected row was right-clicked; the selection
    /// stays but is not the target).
    pub menu_names: Option<Vec<OsString>>,
    /// A search result list (`Alt+F7` → "목록으로"): `path` is the search
    /// root and entry names are paths from it. Holds what was searched
    /// for. Going to any folder ends it.
    pub results: Option<String>,
    /// The names a result list was made with: a refresh looks at these
    /// again (one that failed to read once comes back when it can).
    result_names: Vec<OsString>,
    /// While `Shift` is held for cursor keys: whether the rows passed are
    /// selected (`true`) or deselected. Set by the first `Shift+arrow`
    /// from the state of the row it starts on (Total Commander).
    shift_select: Option<bool>,
}

impl TabState {
    /// Not listed yet (`generation` 0): the app lists a tab when it is
    /// first shown.
    pub fn new(path: PathBuf) -> Self {
        Self {
            id: NEXT_TAB_ID.fetch_add(1, Ordering::Relaxed),
            path,
            sort: SortOrder::default(),
            lock: Lock::None,
            name: None,
            view: ViewMode::Details,
            load: LoadState::Loading,
            generation: 0,
            skipped: 0,
            entries: Vec::new(),
            visible: Vec::new(),
            cursor: 0,
            selection: HashSet::new(),
            focus_after_load: None,
            scroll_to_cursor: true,
            moves: 0,
            folder_sizes: HashMap::new(),
            menu_names: None,
            shift_select: None,
            results: None,
            result_names: Vec::new(),
        }
    }

    /// Shows search results (`entries` named by their path from `root`)
    /// in place of a folder listing.
    pub fn show_results(
        &mut self,
        root: PathBuf,
        entries: Vec<Entry>,
        searched: String,
        generation: u64,
        show_hidden: bool,
    ) {
        self.navigate(root.clone(), None, generation);
        self.results = Some(searched);
        self.result_names = entries.iter().map(|e| e.name.clone()).collect();
        let listing = Listing {
            path: root,
            entries,
            skipped: 0,
        };
        self.apply(generation, Ok(listing), show_hidden);
    }

    pub fn is_results(&self) -> bool {
        self.results.is_some()
    }

    /// What a result list refreshes: the names it was made with.
    pub fn result_names(&self) -> Vec<OsString> {
        self.result_names.clone()
    }

    pub fn moves(&self) -> u64 {
        self.moves
    }

    /// Never listed (a restored or new tab not shown yet).
    pub fn unlisted(&self) -> bool {
        self.generation == 0
    }

    /// A free-locked tab away from its locked folder: that folder, to go
    /// back to when the tab is shown again or the app starts (2026-12-21,
    /// batch 2 items 8·9). Other tabs keep where they were.
    pub fn home_to_return(&self) -> Option<PathBuf> {
        match &self.lock {
            Lock::Free { home } if *home != self.path => Some(home.clone()),
            _ => None,
        }
    }

    /// The folder the tab is named after: a free lock keeps its locked
    /// folder's name.
    pub fn title_path(&self) -> &Path {
        match &self.lock {
            Lock::Free { home } => home,
            _ => &self.path,
        }
    }

    /// Tab label: the given name, else the folder name (the whole path
    /// for a root: `C:\`, `/`).
    pub fn title(&self) -> String {
        if let Some(name) = &self.name {
            return name.clone();
        }
        self.default_title()
    }

    /// Label without a given name: what "이름 바꾸기/잠금…" goes back to
    /// when the name field is left empty.
    pub fn default_title(&self) -> String {
        if let Some(searched) = &self.results {
            return format!("검색: {searched}");
        }
        let p = self.title_path();
        p.file_name()
            .map(name::display)
            .unwrap_or_else(|| name::display(p.as_os_str()))
    }

    /// Starts showing `path`: clears the list and selection. After the
    /// listing arrives the cursor goes to `focus` if given (e.g. the folder
    /// we came out of), else to the first row.
    pub fn navigate(&mut self, path: PathBuf, focus: Option<OsString>, generation: u64) {
        self.path = path;
        self.entries.clear();
        self.visible.clear();
        self.selection.clear();
        self.cursor = 0;
        self.skipped = 0;
        self.focus_after_load = focus;
        self.load = LoadState::Loading;
        self.generation = generation;
        self.moves += 1;
        self.folder_sizes.clear();
        self.results = None;
        self.result_names.clear();
    }

    /// Re-reads the same path, keeping list, cursor and selection until the
    /// new listing replaces them.
    pub fn refresh(&mut self, generation: u64) {
        if self.focus_after_load.is_none() {
            self.focus_after_load = self.cursor_entry().map(|e| e.name.clone());
        }
        self.generation = generation;
        if self.load != LoadState::Ready {
            self.load = LoadState::Loading;
        }
    }

    /// Applies a finished listing. Returns `false` (and changes nothing) if
    /// a newer request was made since.
    pub fn apply(
        &mut self,
        generation: u64,
        result: io::Result<Listing>,
        show_hidden: bool,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        // A fixed-locked tab never leaves its folder: its folder gone, it
        // shows the error there instead of the nearest existing parent.
        let result = match result {
            Ok(listing) if listing.path != self.path && self.lock == Lock::Fixed => {
                Err(io::Error::from(io::ErrorKind::NotFound))
            }
            other => other,
        };
        match result {
            Ok(listing) => {
                let mut focus = self.focus_after_load.take();
                if listing.path != self.path {
                    // Fell back to an ancestor (the folder is gone): names
                    // selected there mean other files here.
                    self.selection.clear();
                    self.cursor = 0;
                    focus = None;
                    self.folder_sizes.clear();
                }
                // A result list keeps its rows where they are: a moved
                // file changes its path, not its place (2026-12-22).
                let places: HashMap<OsString, usize> = if self.is_results() {
                    let names = self.entries.iter().map(|e| e.name.clone());
                    names.zip(0..).collect()
                } else {
                    HashMap::new()
                };
                self.path = listing.path;
                self.entries = listing.entries;
                self.skipped = listing.skipped;
                self.attach_folder_sizes();
                if places.is_empty() {
                    sort::sort_entries(&mut self.entries, self.sort);
                } else {
                    self.entries
                        .sort_by_key(|e| places.get(&e.name).copied().unwrap_or(usize::MAX));
                }
                self.load = LoadState::Ready;
                self.rebuild(show_hidden, focus);
            }
            Err(e) => {
                self.focus_after_load = None;
                self.entries.clear();
                self.visible.clear();
                self.selection.clear();
                self.cursor = 0;
                self.load = LoadState::Failed {
                    kind: e.kind(),
                    message: e.to_string(),
                };
            }
        }
        true
    }

    /// A result list follows what a move took elsewhere: entries at or
    /// under a moved source ([`moved_to`]) get their new path as their
    /// name ([`name_under`]) and keep their row. Other tabs do nothing.
    pub fn follow_moves(&mut self, moved: &HashMap<&Path, &Path>) {
        if !self.is_results() || moved.is_empty() {
            return;
        }
        let root = self.path.clone();
        let renames: HashMap<OsString, OsString> = self
            .result_names
            .iter()
            .filter_map(|n| {
                let to = moved_to(&root.join(n), moved)?;
                Some((n.clone(), name_under(&root, &to)))
            })
            .collect();
        if renames.is_empty() {
            return;
        }
        // A file the move wrote over is gone: its name now means the
        // moved one, so one row stays for it.
        let taken: HashSet<&OsString> = renames.values().collect();
        let stays = |n: &OsString| renames.contains_key(n) || !taken.contains(n);
        let renamed = |n: OsString| renames.get(&n).cloned().unwrap_or(n);
        let focus = self.cursor_name().filter(stays).map(renamed);
        self.entries.retain(|e| stays(&e.name));
        for e in &mut self.entries {
            e.name = renamed(std::mem::take(&mut e.name));
        }
        self.result_names.retain(stays);
        for n in &mut self.result_names {
            *n = renamed(std::mem::take(n));
        }
        self.selection = self.selection.drain().filter(stays).map(renamed).collect();
        self.folder_sizes = self
            .folder_sizes
            .drain()
            .filter(|(n, _)| stays(n))
            .map(|(n, size)| (renamed(n), size))
            .collect();
        self.focus_after_load = self.focus_after_load.take().map(renamed);
        self.rebuild(true, focus);
    }

    pub fn set_sort(&mut self, order: SortOrder, show_hidden: bool) {
        let focus = self.cursor_entry().map(|e| e.name.clone());
        self.sort = order;
        sort::sort_entries(&mut self.entries, order);
        self.rebuild(show_hidden, focus);
    }

    /// Counted folder sizes arrived: shown in the size column and used by
    /// size sorting. The cursor stays on its entry.
    pub fn set_folder_sizes(&mut self, sizes: Vec<(OsString, u64)>, show_hidden: bool) {
        self.folder_sizes.extend(sizes);
        self.attach_folder_sizes();
        self.set_sort(self.sort, show_hidden);
    }

    fn attach_folder_sizes(&mut self) {
        for e in &mut self.entries {
            if e.is_dir() {
                if let Some(&size) = self.folder_sizes.get(&e.name) {
                    e.size = Some(size);
                }
            }
        }
    }

    /// Folders among the operation targets (selection, else cursor).
    pub fn folder_targets(&self) -> Vec<OsString> {
        let dirs: HashSet<&OsString> = self
            .entries
            .iter()
            .filter(|e| e.is_dir())
            .map(|e| &e.name)
            .collect();
        self.operation_names()
            .into_iter()
            .filter(|n| dirs.contains(n))
            .collect()
    }

    pub fn select_sort_key(&mut self, key: SortKey, show_hidden: bool) {
        self.set_sort(self.sort.select(key), show_hidden);
    }

    /// Hidden entries that stop being visible are also deselected, so no
    /// later operation acts on rows the user cannot see.
    pub fn set_show_hidden(&mut self, show_hidden: bool) {
        let focus = self.cursor_entry().map(|e| e.name.clone());
        self.rebuild(show_hidden, focus);
    }

    /// Recomputes visible rows, drops selected names no longer visible, and
    /// puts the cursor on `focus` (or keeps it in range).
    fn rebuild(&mut self, show_hidden: bool, focus: Option<OsString>) {
        let at_parent = self.has_parent_row() && self.cursor == 0 && focus.is_none();
        let old_cursor = self.cursor;
        // A result list shows what the search found, hidden ones too (the
        // search had its own option for them).
        let show_hidden = show_hidden || self.is_results();
        self.visible = (0..self.entries.len())
            .filter(|&i| show_hidden || !self.entries[i].hidden)
            .collect();
        let visible_names: HashSet<&OsString> = self
            .visible
            .iter()
            .map(|&i| &self.entries[i].name)
            .collect();
        self.selection.retain(|n| visible_names.contains(n));
        let found = focus.and_then(|name| self.row_of(&name));
        self.cursor = match found {
            Some(row) => row,
            None if at_parent => 0,
            None => old_cursor.min(self.row_count().saturating_sub(1)),
        };
        self.scroll_to_cursor = true;
    }

    fn row_of(&self, name: &OsString) -> Option<usize> {
        let offset = self.row_offset();
        self.visible
            .iter()
            .position(|&i| &self.entries[i].name == name)
            .map(|p| p + offset)
    }

    /// Puts the cursor on entry `name`. False if it is not listed (gone,
    /// or hidden by the hidden-files setting).
    pub fn put_cursor_on(&mut self, name: &OsString) -> bool {
        match self.row_of(name) {
            Some(row) => {
                self.set_cursor(row);
                true
            }
            None => false,
        }
    }

    /// `..` row shown when the path has a parent (not at a root).
    pub fn has_parent_row(&self) -> bool {
        self.path.parent().is_some()
    }

    fn row_offset(&self) -> usize {
        usize::from(self.has_parent_row())
    }

    pub fn row_count(&self) -> usize {
        self.visible.len() + self.row_offset()
    }

    /// Number of visible entries, `..` not counted.
    pub fn entry_count(&self) -> usize {
        self.visible.len()
    }

    /// Visible folders and files (`..` not counted). Links count as what
    /// they point to.
    pub fn dir_file_counts(&self) -> (usize, usize) {
        let dirs = self
            .visible
            .iter()
            .filter(|&&i| self.entries[i].is_dir())
            .count();
        (dirs, self.visible.len() - dirs)
    }

    pub fn row(&self, index: usize) -> Option<Row<'_>> {
        let offset = self.row_offset();
        if offset == 1 && index == 0 {
            return Some(Row::Parent);
        }
        let i = *self.visible.get(index.checked_sub(offset)?)?;
        Some(Row::Entry(&self.entries[i]))
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn cursor_row(&self) -> Option<Row<'_>> {
        self.row(self.cursor)
    }

    pub fn cursor_entry(&self) -> Option<&Entry> {
        match self.cursor_row()? {
            Row::Entry(e) => Some(e),
            Row::Parent => None,
        }
    }

    /// A cursor move by the user (keys, click, quick search).
    pub fn set_cursor(&mut self, row: usize) {
        let last = self.row_count().saturating_sub(1);
        self.cursor = row.min(last);
        self.scroll_to_cursor = true;
        self.moves += 1;
    }

    pub fn move_cursor(&mut self, delta: isize) {
        let target = self.cursor.saturating_add_signed(delta);
        self.set_cursor(target);
    }

    pub fn is_selected(&self, entry: &Entry) -> bool {
        self.selection.contains(&entry.name)
    }

    pub fn selection_len(&self) -> usize {
        self.selection.len()
    }

    /// For `names` (in order): whether each is a folder, and the bytes of
    /// the files among them. Names not listed count as files of 0 bytes.
    pub fn kinds_and_size(&self, names: &[OsString]) -> (Vec<bool>, u64) {
        let by_name: HashMap<&OsString, &Entry> =
            self.entries.iter().map(|e| (&e.name, e)).collect();
        let mut size = 0;
        let kinds = names
            .iter()
            .map(|n| match by_name.get(n) {
                Some(e) if e.is_dir() => true,
                Some(e) => {
                    size += e.size.unwrap_or(0);
                    false
                }
                None => false,
            })
            .collect();
        (kinds, size)
    }

    /// Total bytes of selected files (folders count 0 until sized).
    pub fn selection_size(&self) -> u64 {
        self.visible
            .iter()
            .map(|&i| &self.entries[i])
            .filter(|e| self.selection.contains(&e.name))
            .filter_map(|e| e.size)
            .sum()
    }

    /// `Space`: toggle the cursor row. `..` is never selected.
    pub fn toggle_cursor(&mut self) {
        let Some(name) = self.cursor_entry().map(|e| e.name.clone()) else {
            return;
        };
        if !self.selection.remove(&name) {
            self.selection.insert(name);
        }
    }

    /// `Cmd/Ctrl+click`: toggle that row and move the cursor there.
    /// A plain click on `row` (as Explorer): that item alone, the
    /// selection of others dropped. With no selection the cursor item is
    /// what operations act on (2026-12-21, batch 2 item 4; was: cursor
    /// only, selection kept).
    pub fn click_row(&mut self, row: usize) {
        self.selection.clear();
        self.set_cursor(row);
    }

    pub fn toggle_row(&mut self, row: usize) {
        self.set_cursor(row);
        self.toggle_cursor();
    }

    /// `Ctrl+M`: the operation entries in list order, and the names in the
    /// folder (hidden ones too). `None` for a search result list: it does
    /// not know what else is in its folders.
    pub fn rename_items(&self) -> (Vec<multi_rename::Item>, Option<Existing>) {
        let names: HashSet<OsString> = self.operation_names().into_iter().collect();
        let items = self
            .visible
            .iter()
            .map(|&i| &self.entries[i])
            .filter(|e| names.contains(&e.name))
            .filter_map(|e| {
                let path = self.path.join(&e.name);
                Some(multi_rename::Item {
                    folder: path.parent()?.to_path_buf(),
                    name: path.file_name()?.to_os_string(),
                    is_dir: e.is_dir(),
                    modified: e.modified,
                })
            })
            .collect();
        let existing = (!self.is_results()).then(|| {
            let names = self.entries.iter().map(|e| name::compare_key(&e.name));
            Existing::from([(self.path.clone(), names.collect())])
        });
        (items, existing)
    }

    /// A cursor key in the current view (`steps` from the last frame);
    /// `extend` (`Shift`) marks the rows left: it selects them, or
    /// deselects them when the first `Shift` move of a press starts on a
    /// selected row (Total Commander). The choice holds until
    /// [`Self::end_shift`] or a move without `Shift`.
    ///
    /// The row arrived at stays as it is (2026-12-22). `Home`/`End` mark
    /// it too (a range to the end), as does a move that cannot go further
    /// (the last row would be out of reach otherwise).
    pub fn move_by(&mut self, to: Move, extend: bool, steps: Steps) {
        let target = grid::target(self.cursor(), self.row_count(), to, steps);
        // `←/→` that go nowhere (details view, first or last list column)
        // do nothing: `Shift` must not select the cursor row.
        let sideways = matches!(to, Move::Left | Move::Right);
        if sideways && target == self.cursor() {
            return;
        }
        if extend {
            let start_selected = self.cursor_entry().is_some_and(|e| self.is_selected(e));
            let select = *self.shift_select.get_or_insert(!start_selected);
            let arrive = matches!(to, Move::Home | Move::End) || target == self.cursor;
            self.mark_to(target, select, arrive);
        } else {
            self.shift_select = None;
            self.set_cursor(target);
        }
    }

    /// `Shift` released: the next `Shift+arrow` chooses select or
    /// deselect again.
    pub fn end_shift(&mut self) {
        self.shift_select = None;
    }

    /// `Shift+click`: add rows from the cursor to `row` (both ends
    /// included, `..` skipped) to the selection, then move the cursor to
    /// `row`.
    pub fn extend_to(&mut self, row: usize) {
        self.mark_to(row, true, true);
    }

    /// Selects (`select`) or deselects the rows from the cursor to `row`
    /// (`row` itself only with `with_row`, `..` skipped), then moves the
    /// cursor to `row`.
    fn mark_to(&mut self, row: usize, select: bool, with_row: bool) {
        let row = row.min(self.row_count().saturating_sub(1));
        let (lo, hi) = (self.cursor.min(row), self.cursor.max(row));
        for r in (lo..=hi).filter(|&r| with_row || r != row) {
            if let Some(Row::Entry(e)) = self.row(r) {
                let name = e.name.clone();
                if select {
                    self.selection.insert(name);
                } else {
                    self.selection.remove(&name);
                }
            }
        }
        self.set_cursor(row);
    }

    pub fn select_all(&mut self) {
        let names: Vec<OsString> = self
            .visible
            .iter()
            .map(|&i| self.entries[i].name.clone())
            .collect();
        self.selection.extend(names);
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    /// `Num+`/`Num-`: add or remove visible entries matching `patterns`.
    pub fn select_pattern(&mut self, patterns: &PatternSet, select: bool) {
        let names: Vec<OsString> = self
            .visible
            .iter()
            .map(|&i| &self.entries[i])
            .filter(|e| patterns.matches(&name::compare_key(&e.name), e.is_dir()))
            .map(|e| e.name.clone())
            .collect();
        for n in names {
            if select {
                self.selection.insert(n);
            } else {
                self.selection.remove(&n);
            }
        }
    }

    /// Quick search: the row of the first entry whose name starts with
    /// `query` (see [`matcher::quick_match`]), looking from `from` in
    /// `forward` direction and wrapping around. `..` never matches.
    pub fn find_match(
        &self,
        query: &str,
        composing: bool,
        from: usize,
        forward: bool,
    ) -> Option<usize> {
        let n = self.row_count();
        if n == 0 {
            return None;
        }
        (0..n)
            .map(|k| {
                if forward {
                    (from + k) % n
                } else {
                    (from + n - k % n) % n
                }
            })
            .find(|&row| match self.row(row) {
                Some(Row::Entry(e)) => {
                    matcher::quick_match(&name::compare_key(&e.name), query, composing)
                }
                _ => false,
            })
    }

    /// Path to open for the cursor row: the folder under the cursor, or the
    /// parent for `..`. `None` for files and when nothing is listed.
    pub fn enter_target(&self) -> Option<(PathBuf, Option<OsString>)> {
        match self.cursor_row()? {
            Row::Parent => self.parent_target(),
            Row::Entry(e) if e.is_dir() => Some((self.path.join(&e.name), None)),
            Row::Entry(_) => None,
        }
    }

    /// Parent folder and the name to focus there (the folder we leave).
    pub fn parent_target(&self) -> Option<(PathBuf, Option<OsString>)> {
        // A result list's `..` is its search root as a real folder.
        if self.is_results() {
            return Some((self.path.clone(), None));
        }
        let parent = self.path.parent()?;
        Some((parent.to_path_buf(), self.path.file_name().map(Into::into)))
    }

    /// What a file operation acts on: the selection in list order, else the
    /// cursor entry. Empty on `..` or an empty list.
    pub fn operation_names(&self) -> Vec<OsString> {
        if let Some(names) = &self.menu_names {
            return names.clone();
        }
        if self.selection.is_empty() {
            return self
                .cursor_entry()
                .map(|e| e.name.clone())
                .into_iter()
                .collect();
        }
        let names: Vec<OsString> = self
            .visible
            .iter()
            .map(|&i| &self.entries[i].name)
            .filter(|n| self.selection.contains(*n))
            .cloned()
            .collect();
        if self.is_results() {
            outermost(names)
        } else {
            names
        }
    }

    /// Right click (or `Shift+F10`) on `row`: what the menu acts on. A
    /// selected row: the whole selection. Another entry: the cursor goes
    /// there and it is the only target; the selection stays. `..`, empty
    /// space or no row: `None` (the folder menu).
    pub fn menu_target(&mut self, row: Option<usize>) -> Option<Vec<OsString>> {
        let (name, selected) = match self.row(row?)? {
            Row::Entry(e) => (e.name.clone(), self.is_selected(e)),
            Row::Parent => return None,
        };
        self.set_cursor(row?);
        if selected {
            Some(self.operation_names())
        } else {
            Some(vec![name])
        }
    }

    /// How many of `names` are folders (links to folders count).
    pub fn folder_count(&self, names: &[OsString]) -> usize {
        names
            .iter()
            .filter(|n| self.entries.iter().any(|e| &e.name == *n && e.is_dir()))
            .count()
    }

    /// The selected folders in list order (the scope of a search). The
    /// cursor entry alone does not count.
    pub fn selected_folders(&self) -> Vec<OsString> {
        if self.selection.is_empty() {
            return Vec::new();
        }
        let mut names = self.operation_names();
        names.retain(|n| self.entries.iter().any(|e| &e.name == n && e.is_dir()));
        names
    }

    /// Full paths of `names` (in a search results tab names may hold
    /// folders: the paths then have different parents).
    pub fn paths_of(&self, names: &[OsString]) -> Vec<PathBuf> {
        names.iter().map(|n| self.path.join(n)).collect()
    }

    /// Full paths of the entries in `names` that are files (not folders),
    /// in the order of `names`.
    pub fn file_paths(&self, names: &[OsString]) -> Vec<PathBuf> {
        names
            .iter()
            .filter(|n| self.entries.iter().any(|e| &e.name == *n && !e.is_dir()))
            .map(|n| self.path.join(n))
            .collect()
    }

    /// Deselects the entries at or under `paths` (in a result list also
    /// those inside a folder among them).
    pub fn deselect_under(&mut self, paths: &[PathBuf]) {
        let done: HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
        let root = &self.path;
        self.selection
            .retain(|n| !root.join(n).ancestors().any(|a| done.contains(a)));
    }

    pub fn cursor_name(&self) -> Option<OsString> {
        self.cursor_entry().map(|e| e.name.clone())
    }

    /// Where the cursor goes after the next listing (used with [`Self::refresh`]).
    pub fn set_focus_after_load(&mut self, name: Option<OsString>) {
        self.focus_after_load = name;
    }

    /// The entry to put the cursor on when the `gone` entries disappear
    /// (deleted or moved away): the cursor entry if it stays, else the
    /// next remaining one below, else the nearest one above.
    pub fn focus_after_removal(&self, gone: &HashSet<OsString>) -> Option<OsString> {
        let names: Vec<&OsString> = self
            .visible
            .iter()
            .map(|&i| &self.entries[i].name)
            .collect();
        let at = self.cursor.checked_sub(self.row_offset())?.min(names.len());
        let stays = |n: &&&OsString| !gone.contains(**n);
        let below = names[at..].iter().find(stays);
        let above = || names[..at].iter().rev().find(stays);
        below.or_else(above).map(|n| (*n).clone())
    }

    /// Full path of the file under the cursor (`None` for folders and `..`).
    pub fn cursor_file(&self) -> Option<PathBuf> {
        self.cursor_entry()
            .filter(|e| !e.is_dir())
            .map(|e| self.path.join(&e.name))
    }
}

/// One side of the window: its tabs (at least one) and the history they
/// share. Tab operations are in [`super::tabs`].
#[derive(Debug)]
pub struct Pane {
    pub tabs: Vec<TabState>,
    pub active: usize,
    /// Shared by the pane's tabs.
    pub history: History,
}

impl Pane {
    pub fn new(path: &Path) -> Self {
        let mut history = History::default();
        history.remember(path);
        Self {
            tabs: vec![TabState::new(path.to_path_buf())],
            active: 0,
            history,
        }
    }

    /// A pane from the settings file: its tabs (not empty), the active
    /// one (kept in range) and history.
    pub fn restore(tabs: Vec<TabState>, active: usize, history: History) -> Self {
        assert!(!tabs.is_empty(), "a pane has at least one tab");
        let active = active.min(tabs.len() - 1);
        Self {
            tabs,
            active,
            history,
        }
    }

    pub fn tab(&self) -> &TabState {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut TabState {
        &mut self.tabs[self.active]
    }
}

/// A result list can hold a folder and things inside it: acting on the
/// folder covers them, so they are left out (else moving or deleting the
/// folder first makes them fail as missing).
fn outermost(names: Vec<OsString>) -> Vec<OsString> {
    let set: HashSet<&Path> = names.iter().map(Path::new).collect();
    let inside: Vec<bool> = names
        .iter()
        .map(|n| Path::new(n).ancestors().skip(1).any(|a| set.contains(a)))
        .collect();
    names
        .into_iter()
        .zip(inside)
        .filter_map(|(n, inside)| (!inside).then_some(n))
        .collect()
}

/// How a result list with search root `root` names `path`: the path from
/// the root, or the whole path outside it (which `root.join` keeps).
pub fn name_under(root: &Path, path: &Path) -> OsString {
    match path.strip_prefix(root) {
        Ok(rest) if !rest.as_os_str().is_empty() => rest.as_os_str().to_owned(),
        _ => path.as_os_str().to_owned(),
    }
}

/// A file name two of `sources` end in: copied or moved into one folder
/// they would collide (possible from a search result list).
pub fn clashing_name(sources: &[PathBuf]) -> Option<OsString> {
    let mut seen = HashSet::new();
    sources
        .iter()
        .filter_map(|s| s.file_name())
        .find(|n| !seen.insert(name::compare_key(n)))
        .map(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::listing::EntryKind;

    fn entry(name: &str, kind: EntryKind, hidden: bool, size: u64) -> Entry {
        Entry {
            name: name.into(),
            kind,
            is_symlink: false,
            hidden,
            size: (kind == EntryKind::File).then_some(size),
            modified: None,
        }
    }

    fn listing(path: &str, entries: Vec<Entry>) -> io::Result<Listing> {
        Ok(Listing {
            path: path.into(),
            entries,
            skipped: 0,
        })
    }

    /// Tab at `/home/u` with rows: `..`, dir `docs`, `a.txt`(10), `b.txt`(20),
    /// and hidden `.env`(5) when `show_hidden`.
    fn loaded(show_hidden: bool) -> TabState {
        let mut tab = TabState::new("/home/u".into());
        tab.navigate("/home/u".into(), None, 1);
        let entries = vec![
            entry("b.txt", EntryKind::File, false, 20),
            entry(".env", EntryKind::File, true, 5),
            entry("docs", EntryKind::Dir, false, 0),
            entry("a.txt", EntryKind::File, false, 10),
        ];
        assert!(tab.apply(1, listing("/home/u", entries), show_hidden));
        tab
    }

    fn row_names(tab: &TabState) -> Vec<String> {
        (0..tab.row_count())
            .map(|i| match tab.row(i).unwrap() {
                Row::Parent => "..".to_string(),
                Row::Entry(e) => e.name.to_string_lossy().into_owned(),
            })
            .collect()
    }

    fn cursor_name(tab: &TabState) -> String {
        match tab.cursor_row().unwrap() {
            Row::Parent => "..".into(),
            Row::Entry(e) => e.name.to_string_lossy().into_owned(),
        }
    }

    #[test]
    fn plain_click_leaves_that_item_alone() {
        let mut tab = loaded(false);
        tab.toggle_row(1);
        tab.toggle_row(2);
        assert_eq!(tab.selection_len(), 2);
        tab.click_row(3);
        assert_eq!(tab.selection_len(), 0);
        assert_eq!(cursor_name(&tab), "b.txt");
        assert_eq!(tab.operation_names(), [std::ffi::OsString::from("b.txt")]);
        // Ctrl+click still adds to it.
        tab.toggle_row(2);
        assert_eq!(tab.operation_names().len(), 1);
        tab.toggle_row(3);
        assert_eq!(tab.selection_len(), 2);
        // A click on a selected item: only it too.
        tab.click_row(2);
        assert_eq!(tab.operation_names(), [std::ffi::OsString::from("a.txt")]);
    }

    #[test]
    fn rows_are_parent_then_sorted_visible() {
        let tab = loaded(false);
        assert_eq!(row_names(&tab), ["..", "docs", "a.txt", "b.txt"]);
        assert_eq!(tab.entry_count(), 3);
        assert_eq!(tab.cursor(), 0);
        assert_eq!(tab.load, LoadState::Ready);
    }

    #[test]
    fn hidden_rows_when_shown() {
        let tab = loaded(true);
        assert_eq!(row_names(&tab), ["..", "docs", ".env", "a.txt", "b.txt"]);
    }

    #[test]
    fn root_has_no_parent_row() {
        let mut tab = TabState::new("/".into());
        tab.navigate("/".into(), None, 1);
        tab.apply(
            1,
            listing("/", vec![entry("x", EntryKind::Dir, false, 0)]),
            false,
        );
        assert_eq!(row_names(&tab), ["x"]);
        assert!(tab.parent_target().is_none());
    }

    #[test]
    fn stale_result_is_dropped() {
        let mut tab = loaded(false);
        tab.navigate("/other".into(), None, 2);
        assert!(!tab.apply(1, listing("/home/u", vec![]), false));
        assert_eq!(tab.load, LoadState::Loading);
        assert_eq!(tab.path, Path::new("/other"));
    }

    #[test]
    fn error_result_shows_failed_with_parent_row() {
        let mut tab = loaded(false);
        tab.navigate("/home/u/locked".into(), None, 2);
        let err = io::Error::from(io::ErrorKind::PermissionDenied);
        assert!(tab.apply(2, Err(err), false));
        assert!(matches!(
            tab.load,
            LoadState::Failed {
                kind: io::ErrorKind::PermissionDenied,
                ..
            }
        ));
        assert_eq!(row_names(&tab), [".."]);
        assert_eq!(
            tab.enter_target().unwrap().0,
            Path::new("/home/u"),
            "can still go up"
        );
    }

    #[test]
    fn cursor_clamps_to_rows() {
        let mut tab = loaded(false);
        tab.move_cursor(-5);
        assert_eq!(tab.cursor(), 0);
        tab.move_cursor(100);
        assert_eq!(cursor_name(&tab), "b.txt");
        tab.set_cursor(usize::MAX);
        assert_eq!(tab.cursor(), 3);
    }

    #[test]
    fn empty_listing_cursor_on_parent() {
        let mut tab = TabState::new("/e".into());
        tab.navigate("/e".into(), None, 1);
        tab.apply(1, listing("/e", vec![]), false);
        tab.move_cursor(1);
        assert_eq!(cursor_name(&tab), "..");
        tab.toggle_cursor();
        tab.select_all();
        assert_eq!(tab.selection_len(), 0);
    }

    #[test]
    fn space_toggles_but_never_parent() {
        let mut tab = loaded(false);
        tab.toggle_cursor(); // on ".."
        assert_eq!(tab.selection_len(), 0);
        tab.set_cursor(2); // a.txt
        tab.toggle_cursor();
        assert_eq!(tab.selection_len(), 1);
        assert_eq!(tab.cursor(), 2, "Space keeps the cursor");
        tab.toggle_cursor();
        assert_eq!(tab.selection_len(), 0);
    }

    #[test]
    fn extend_adds_range_skipping_parent() {
        let mut tab = loaded(false);
        tab.extend_to(2);
        assert_eq!(tab.selection_len(), 2, "docs and a.txt, not ..");
        assert_eq!(tab.cursor(), 2);
        // Extending again adds to, never removes from, the selection.
        tab.set_cursor(3);
        tab.extend_to(3);
        assert_eq!(tab.selection_len(), 3);
    }

    /// A result list: names are paths from the root, `..` goes to the root
    /// itself, and going anywhere ends the list.
    #[test]
    fn result_list_mode() {
        let mut tab = loaded(false);
        let rel = |p: &str| Path::new(p).iter().collect::<PathBuf>().into_os_string();
        let entries = vec![
            Entry {
                name: rel("src/b.rs"),
                ..entry("x", EntryKind::File, false, 2)
            },
            Entry {
                name: rel("a.rs"),
                ..entry("x", EntryKind::File, false, 1)
            },
        ];
        tab.show_results("/w".into(), entries, "*.rs".into(), 7, false);
        assert!(tab.is_results());
        assert_eq!(tab.title(), "검색: *.rs");
        assert_eq!(
            row_names(&tab),
            ["..", "a.rs", &rel("src/b.rs").to_string_lossy()]
        );
        assert_eq!(tab.parent_target(), Some(("/w".into(), None)));
        tab.set_cursor(2);
        assert_eq!(tab.operation_names(), [rel("src/b.rs")]);
        assert_eq!(tab.result_names().len(), 2);
        // A folder selected with things inside it: only the folder.
        tab.toggle_row(1);
        tab.toggle_row(2);
        assert_eq!(tab.operation_names(), [rel("a.rs"), rel("src/b.rs")]);
        assert_eq!(
            outermost(vec![rel("src"), rel("src/b.rs"), rel("a.rs")]),
            [rel("src"), rel("a.rs")]
        );
        assert_eq!(
            clashing_name(&["/w/x/A.txt".into(), "/w/y/a.txt".into()]),
            Some("a.txt".into())
        );
        assert_eq!(
            clashing_name(&["/w/x/a.txt".into(), "/w/b.txt".into()]),
            None
        );
        // Hidden hits stay with hidden files off.
        let hidden = Entry {
            hidden: true,
            ..entry(".h.rs", EntryKind::File, false, 1)
        };
        tab.show_results("/w".into(), vec![hidden], "*.rs".into(), 9, false);
        assert_eq!(row_names(&tab), ["..", ".h.rs"]);
        tab.set_show_hidden(false);
        assert_eq!(row_names(&tab), ["..", ".h.rs"]);
        tab.navigate("/w".into(), None, 10);
        assert!(!tab.is_results());
        assert_eq!(tab.title(), "w");
    }

    #[test]
    fn rename_items_in_list_order_with_all_names() {
        let mut tab = loaded(false);
        // Selected out of order; list order is docs, a.txt, b.txt.
        tab.set_cursor(3);
        tab.toggle_cursor();
        tab.set_cursor(1);
        tab.toggle_cursor();
        let (items, existing) = tab.rename_items();
        let names: Vec<_> = items.iter().map(|i| i.name.to_str().unwrap()).collect();
        assert_eq!(names, ["docs", "b.txt"]);
        assert!(items[0].is_dir && !items[1].is_dir);
        assert!(items.iter().all(|i| i.folder == tab.path));
        // The hidden `.env` counts as taken.
        let existing = existing.unwrap().remove(&tab.path).unwrap();
        assert!(existing.contains(".env") && existing.contains("a.txt"));
        // No selection: the cursor entry; `..` gives nothing.
        tab.clear_selection();
        tab.set_cursor(0);
        assert!(tab.rename_items().0.is_empty());
    }

    /// Items of a result list are named in their own folders, outside the
    /// search root too; one inside a chosen folder is left out. After the
    /// rename (a swap here) the rows follow.
    #[test]
    fn rename_items_of_a_result_list() {
        let t = tempfile::TempDir::new().unwrap();
        let root = t.path().join("w");
        let out = t.path().join("out");
        let sub = root.join("sub");
        for dir in [&sub, &out] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let files = [sub.join("a"), sub.join("b"), out.join("a")];
        for f in &files {
            std::fs::write(f, f.to_str().unwrap()).unwrap();
        }
        let found = files
            .iter()
            .map(|f| {
                entry(
                    name_under(&root, f).to_str().unwrap(),
                    EntryKind::File,
                    false,
                    1,
                )
            })
            .collect();
        let mut tab = TabState::new(root.clone());
        tab.show_results(root.clone(), found, "x".into(), 1, false);
        for row in 1..tab.row_count() {
            tab.toggle_row(row);
        }
        let (items, existing) = tab.rename_items();
        assert!(existing.is_none(), "must be read from the folders");
        let mut paths: Vec<PathBuf> = items.iter().map(|i| i.folder.join(&i.name)).collect();
        paths.sort();
        let mut expected = files.to_vec();
        expected.sort();
        assert_eq!(paths, expected);

        let run = multi_rename::execute(&[
            (files[0].clone(), "b".into()),
            (files[1].clone(), "a".into()),
            (files[2].clone(), "c".into()),
        ]);
        assert!(run.failed.is_none());
        let before = rows_as_paths(&tab);
        let moved = multi_rename::final_paths(&run.steps);
        tab.follow_moves(&moved.iter().map(|(a, b)| (&**a, &**b)).collect());
        let after: Vec<PathBuf> = before
            .iter()
            .map(|r| match moved.get(&root.join(r)) {
                Some(to) => name_under(&root, to).into(),
                None => r.clone(),
            })
            .collect();
        assert_eq!(rows_as_paths(&tab), after, "every row in its place");
        assert_eq!(tab.selection_len(), 3);
        let undone = multi_rename::undo(&run.steps);
        assert_eq!(undone.restored, 3);
        tab.follow_moves(&undone.moved.iter().map(|(a, b)| (&**a, &**b)).collect());
        assert_eq!(rows_as_paths(&tab), before);
    }

    /// `Shift+←/→` with nowhere to go selects nothing; with a column to
    /// go to it selects the rows passed.
    #[test]
    fn sideways_move_nowhere_selects_nothing() {
        let mut tab = loaded(false);
        tab.set_cursor(2);
        let details = Steps::default();
        tab.move_by(Move::Right, true, details);
        tab.move_by(Move::Left, true, details);
        assert_eq!((tab.selection_len(), tab.cursor()), (0, 2));
        // List view, 2 rows per column: cursor in the last column.
        let list = Steps {
            vertical: 1,
            horizontal: Some(2),
            page: 2,
        };
        tab.move_by(Move::Right, true, list);
        assert_eq!((tab.selection_len(), tab.cursor()), (0, 2));
        tab.move_by(Move::Left, true, list);
        assert_eq!((tab.selection_len(), tab.cursor()), (2, 0));
        // Up/Down keep selecting the cursor row at the ends, as before.
        tab.move_by(Move::Up, true, list);
        assert_eq!(tab.cursor(), 0);
    }

    /// Total Commander: `Shift+arrow` from a selected row deselects the
    /// rows passed, for as long as `Shift` stays down.
    #[test]
    fn shift_move_from_selected_row_deselects() {
        let mut tab = loaded(true);
        let list = Steps::default();
        tab.select_all(); // .env b.txt a.txt docs: rows 1..=4
        assert_eq!(tab.selection_len(), 4);
        tab.set_cursor(1);
        tab.move_by(Move::Down, true, list);
        assert_eq!(tab.cursor(), 2);
        assert_eq!(selected_rows(&tab), [2, 3, 4], "only row 1 deselected");
        // Still held: the move keeps deselecting.
        tab.move_by(Move::Down, true, list);
        assert_eq!(selected_rows(&tab), [3, 4]);
        assert_eq!(tab.cursor(), 3);
        // Released, then pressed again on a selected row: deselects.
        tab.end_shift();
        tab.move_by(Move::Up, true, list);
        assert_eq!(selected_rows(&tab), [4], "row 3 left, row 2 untouched");
        // A move without Shift ends the choice too: row 2 is unselected,
        // so this one selects.
        tab.move_by(Move::Down, true, list);
        assert_eq!(selected_rows(&tab), [4], "same hold: still deselects");
        tab.move_by(Move::Up, false, list);
        tab.move_by(Move::Down, true, list);
        assert_eq!(selected_rows(&tab), [2, 4]);
        assert_eq!(tab.cursor(), 3);
    }

    /// `Shift+↓` marks the row left, not the one arrived at; at the end of
    /// the list the cursor row itself.
    #[test]
    fn shift_move_leaves_the_arrived_row() {
        let mut tab = loaded(false);
        let list = Steps::default();
        tab.set_cursor(1);
        tab.move_by(Move::Down, true, list);
        assert_eq!((selected_rows(&tab), tab.cursor()), (vec![1], 2));
        tab.move_by(Move::Down, true, list);
        assert_eq!((selected_rows(&tab), tab.cursor()), (vec![1, 2], 3));
        tab.move_by(Move::Down, true, list);
        assert_eq!((selected_rows(&tab), tab.cursor()), (vec![1, 2, 3], 3));
        // Upwards the same: the row left.
        tab.clear_selection();
        tab.end_shift();
        tab.move_by(Move::Up, true, list);
        assert_eq!((selected_rows(&tab), tab.cursor()), (vec![3], 2));
        // `Home`/`End` mark the whole range.
        tab.clear_selection();
        tab.end_shift();
        tab.move_by(Move::End, true, list);
        assert_eq!(selected_rows(&tab), [2, 3]);
    }

    fn selected_rows(tab: &TabState) -> Vec<usize> {
        (0..tab.row_count())
            .filter(|&r| matches!(tab.row(r), Some(Row::Entry(e)) if tab.is_selected(e)))
            .collect()
    }

    /// Starting on `..` (never selected): nothing is marked until a row
    /// is left, then the hold selects.
    #[test]
    fn shift_move_from_parent_selects() {
        let mut tab = loaded(false);
        tab.move_by(Move::Down, true, Steps::default());
        assert_eq!(tab.selection_len(), 0);
        tab.move_by(Move::Down, true, Steps::default());
        assert_eq!(selected_rows(&tab), [1]);
    }

    #[test]
    fn dir_file_counts_skip_parent_and_hidden() {
        assert_eq!(loaded(false).dir_file_counts(), (1, 2));
        assert_eq!(loaded(true).dir_file_counts(), (1, 3));
    }

    #[test]
    fn kinds_and_size_of_names() {
        let tab = loaded(true);
        let (kinds, size) = tab.kinds_and_size(&names(&["docs", "a.txt", "b.txt", "gone"]));
        assert_eq!(kinds, vec![true, false, false, false]);
        assert_eq!(size, 30);
    }

    #[test]
    fn extend_upward() {
        let mut tab = loaded(false);
        tab.set_cursor(3);
        tab.extend_to(1);
        assert_eq!(tab.selection_len(), 3);
        assert_eq!(tab.cursor(), 1);
    }

    #[test]
    fn select_all_and_clear() {
        let mut tab = loaded(true);
        tab.select_all();
        assert_eq!(tab.selection_len(), 4);
        assert_eq!(tab.selection_size(), 35);
        tab.clear_selection();
        assert_eq!(tab.selection_len(), 0);
    }

    #[test]
    fn hiding_deselects_hidden_and_keeps_cursor_entry() {
        let mut tab = loaded(true);
        tab.select_all();
        tab.set_cursor(4); // b.txt
        tab.set_show_hidden(false);
        assert_eq!(tab.selection_len(), 3, ".env dropped");
        assert_eq!(cursor_name(&tab), "b.txt");
    }

    #[test]
    fn hiding_the_cursor_entry_keeps_position_in_range() {
        let mut tab = loaded(true);
        tab.set_cursor(2); // .env
        tab.set_show_hidden(false);
        assert_eq!(tab.cursor(), 2);
        assert_eq!(cursor_name(&tab), "a.txt");
    }

    #[test]
    fn resort_keeps_cursor_entry_and_flips() {
        let mut tab = loaded(false);
        tab.set_cursor(2); // a.txt
        tab.select_sort_key(SortKey::Name, false); // same key → descending
        assert!(tab.sort.descending);
        assert_eq!(row_names(&tab), ["..", "docs", "b.txt", "a.txt"]);
        assert_eq!(cursor_name(&tab), "a.txt");
        tab.select_sort_key(SortKey::Size, false);
        assert_eq!(row_names(&tab), ["..", "docs", "a.txt", "b.txt"]);
    }

    #[test]
    fn refresh_keeps_cursor_and_selection() {
        let mut tab = loaded(false);
        tab.set_cursor(3); // b.txt
        tab.toggle_cursor();
        tab.refresh(2);
        let entries = vec![
            entry("new.txt", EntryKind::File, false, 1),
            entry("b.txt", EntryKind::File, false, 20),
            entry("docs", EntryKind::Dir, false, 0),
        ];
        tab.apply(2, listing("/home/u", entries), false);
        assert_eq!(row_names(&tab), ["..", "docs", "b.txt", "new.txt"]);
        assert_eq!(cursor_name(&tab), "b.txt");
        assert_eq!(tab.selection_len(), 1);
    }

    #[test]
    fn refresh_drops_selection_of_removed_entries() {
        let mut tab = loaded(false);
        tab.select_all();
        tab.refresh(2);
        tab.apply(
            2,
            listing("/home/u", vec![entry("docs", EntryKind::Dir, false, 0)]),
            false,
        );
        assert_eq!(tab.selection_len(), 1);
    }

    #[test]
    fn refresh_fallback_to_ancestor_clears_selection() {
        let mut tab = loaded(false);
        tab.select_all();
        tab.move_cursor(2);
        tab.refresh(2);
        // /home/u was deleted; the loader listed /home, which also has an
        // `a.txt`.
        let entries = vec![
            entry("a.txt", EntryKind::File, false, 1),
            entry("u2", EntryKind::Dir, false, 0),
        ];
        tab.apply(2, listing("/home", entries), false);
        assert_eq!(tab.path, Path::new("/home"));
        assert_eq!(tab.selection_len(), 0);
        assert_eq!(tab.cursor(), 0);
    }

    /// Review finding: a fixed-locked tab whose folder is gone moved to the
    /// parent. It stays and shows the error; a free lock still falls back.
    #[test]
    fn fixed_locked_tab_does_not_fall_back_to_ancestor() {
        let mut tab = loaded(false);
        tab.lock = Lock::Fixed;
        tab.refresh(2);
        tab.apply(2, listing("/home", vec![]), false);
        assert_eq!(tab.path, Path::new("/home/u"));
        assert!(matches!(
            tab.load,
            LoadState::Failed {
                kind: io::ErrorKind::NotFound,
                ..
            }
        ));

        let mut tab = loaded(false);
        assert_eq!(tab.home_to_return(), None, "not locked");
        tab.lock = Lock::Fixed;
        assert_eq!(tab.home_to_return(), None, "fixed lock never moves");
        tab.lock = Lock::Free {
            home: "/home/u".into(),
        };
        assert_eq!(tab.home_to_return(), None, "at home");
        tab.refresh(2);
        tab.apply(2, listing("/home", vec![]), false);
        assert_eq!(tab.path, Path::new("/home"));
        assert_eq!(tab.home_to_return(), Some(PathBuf::from("/home/u")));
    }

    #[test]
    fn parent_focuses_folder_we_left() {
        let mut tab = TabState::new("/home/u/docs".into());
        let (parent, focus) = tab.parent_target().unwrap();
        assert_eq!(parent, Path::new("/home/u"));
        tab.navigate(parent, focus, 7);
        let entries = vec![
            entry("a.txt", EntryKind::File, false, 1),
            entry("docs", EntryKind::Dir, false, 0),
            entry("zzz", EntryKind::Dir, false, 0),
        ];
        tab.apply(7, listing("/home/u", entries), false);
        assert_eq!(cursor_name(&tab), "docs");
    }

    #[test]
    fn enter_target_dir_parent_and_file() {
        let mut tab = loaded(false);
        assert_eq!(tab.enter_target().unwrap().0, Path::new("/home"));
        tab.set_cursor(1);
        assert_eq!(tab.enter_target().unwrap().0, Path::new("/home/u/docs"));
        tab.set_cursor(2);
        assert!(tab.enter_target().is_none());
    }

    #[test]
    fn navigate_clears_selection() {
        let mut tab = loaded(false);
        tab.select_all();
        tab.navigate("/home/u/docs".into(), None, 2);
        assert_eq!(tab.selection_len(), 0);
        assert_eq!(tab.row_count(), 1);
    }

    /// Rows: `..`, `바나나`(dir), `apple.txt`, `banana.txt`, `berry.rs`.
    fn search_tab() -> TabState {
        let mut tab = TabState::new("/s".into());
        tab.navigate("/s".into(), None, 1);
        let entries = vec![
            entry("banana.txt", EntryKind::File, false, 1),
            entry("berry.rs", EntryKind::File, false, 1),
            entry("apple.txt", EntryKind::File, false, 1),
            entry("바나나", EntryKind::Dir, false, 0),
        ];
        tab.apply(1, listing("/s", entries), false);
        tab
    }

    #[test]
    fn find_match_forward_wraps_and_skips_parent() {
        let tab = search_tab();
        assert_eq!(tab.find_match("b", false, 0, true), Some(3));
        assert_eq!(tab.find_match("b", false, 4, true), Some(4));
        // From the last row, wraps to the top (skipping `..`).
        assert_eq!(tab.find_match("a", false, 4, true), Some(2));
        assert_eq!(tab.find_match("x", false, 0, true), None);
        assert_eq!(tab.find_match("..", false, 0, true), None);
    }

    #[test]
    fn find_match_backward() {
        let tab = search_tab();
        assert_eq!(tab.find_match("b", false, 3, false), Some(3));
        assert_eq!(
            tab.find_match("b", false, 2, false),
            Some(4),
            "wraps to end"
        );
    }

    #[test]
    fn find_match_choseong_and_composing() {
        let tab = search_tab();
        assert_eq!(tab.find_match("ㅂㄴ", false, 0, true), Some(1));
        assert_eq!(tab.find_match("반", true, 0, true), Some(1));
        assert_eq!(tab.find_match("반", false, 0, true), None);
    }

    #[test]
    fn pattern_select_and_deselect() {
        let mut tab = search_tab();
        tab.select_pattern(&PatternSet::parse("*.txt"), true);
        assert_eq!(tab.selection_len(), 2);
        tab.select_pattern(&PatternSet::parse("*/"), true);
        assert_eq!(tab.selection_len(), 3, "folder pattern");
        tab.select_pattern(&PatternSet::parse("b*"), false);
        assert_eq!(tab.selection_len(), 2, "banana.txt removed");
    }

    #[test]
    fn selected_folders_leave_out_files_and_the_cursor() {
        let mut tab = search_tab();
        tab.set_cursor(1);
        assert!(tab.selected_folders().is_empty());
        tab.select_all();
        assert_eq!(tab.selected_folders(), [OsString::from("바나나")]);
    }

    #[test]
    fn pattern_skips_hidden_rows() {
        let mut tab = loaded(false);
        tab.select_pattern(&PatternSet::parse("*.*"), true);
        assert_eq!(tab.selection_len(), 2, ".env hidden, docs is a folder");
    }

    #[test]
    fn cursor_file_only_for_files() {
        let mut tab = loaded(false);
        assert_eq!(tab.cursor_file(), None, "..");
        tab.set_cursor(1);
        assert_eq!(tab.cursor_file(), None, "folder");
        tab.set_cursor(2);
        assert_eq!(tab.cursor_file(), Some(PathBuf::from("/home/u/a.txt")));
    }

    fn names(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn file_paths_skip_folders_and_unknown_names() {
        let tab = loaded(false);
        assert_eq!(
            tab.file_paths(&names(&["b.txt", "docs", "gone", "a.txt"])),
            [
                PathBuf::from("/home/u/b.txt"),
                PathBuf::from("/home/u/a.txt")
            ]
        );
    }

    #[test]
    fn operation_names_are_selection_in_list_order_else_cursor() {
        let mut tab = loaded(false);
        // Rows: .., docs, a.txt, b.txt
        assert!(tab.operation_names().is_empty(), "cursor on ..");
        tab.set_cursor(2);
        assert_eq!(tab.operation_names(), names(&["a.txt"]));
        tab.set_cursor(3);
        tab.toggle_cursor();
        tab.set_cursor(1);
        tab.toggle_cursor();
        assert_eq!(tab.operation_names(), names(&["docs", "b.txt"]));
        tab.deselect_under(&["/home/u/docs".into()]);
        assert_eq!(tab.operation_names(), names(&["b.txt"]));
    }

    fn rows_as_paths(tab: &TabState) -> Vec<PathBuf> {
        row_names(tab).into_iter().map(PathBuf::from).collect()
    }

    /// A result list follows moved files: the new path as the name (the
    /// whole path outside the search root), same row, cursor, selection.
    /// Paths are compared as paths: `\` and `/` on Windows.
    #[test]
    fn result_list_follows_moves() {
        let mut tab = TabState::new("/w".into());
        let found = vec![
            entry("a.txt", EntryKind::File, false, 1),
            entry("b.txt", EntryKind::File, false, 2),
            entry("d", EntryKind::Dir, false, 0),
            entry("d/c.txt", EntryKind::File, false, 3),
        ];
        tab.show_results("/w".into(), found, "x".into(), 1, false);
        tab.set_cursor(2);
        tab.toggle_cursor();
        let moved = HashMap::from([
            (Path::new("/w/a.txt"), Path::new("/w/z/a.txt")),
            (Path::new("/w/d"), Path::new("/x/d")),
        ]);
        tab.follow_moves(&moved);
        let after = ["..", "/x/d", "z/a.txt", "b.txt", "/x/d/c.txt"].map(PathBuf::from);
        assert_eq!(rows_as_paths(&tab), after);
        assert_eq!(cursor_name(&tab), "z/a.txt");
        assert_eq!(tab.operation_names(), names(&["z/a.txt"]));
        // The listing after the job keeps the rows where they are.
        tab.refresh(2);
        let mut listed: Vec<Entry> = (1..tab.row_count())
            .map(|r| match tab.row(r) {
                Some(Row::Entry(e)) => e.clone(),
                _ => unreachable!("rows after `..` are entries"),
            })
            .collect();
        listed.reverse();
        assert!(tab.apply(2, listing("/w", listed), false));
        assert_eq!(rows_as_paths(&tab), after);
        assert_eq!(cursor_name(&tab), "z/a.txt");
    }

    /// Moved over another row's file: one row for that path. A folder tab
    /// has nothing to follow.
    #[test]
    fn follow_moves_over_a_row_and_in_folders() {
        let moved = HashMap::from([(Path::new("/w/a.txt"), Path::new("/w/z/a.txt"))]);
        let mut tab = TabState::new("/w".into());
        let found = vec![
            entry("a.txt", EntryKind::File, false, 1),
            entry("z/a.txt", EntryKind::File, false, 2),
        ];
        tab.show_results("/w".into(), found, "a".into(), 1, false);
        tab.follow_moves(&moved);
        assert_eq!(row_names(&tab), ["..", "z/a.txt"]);
        assert_eq!(tab.result_names(), names(&["z/a.txt"]));

        let mut folder = loaded(false);
        let before = row_names(&folder);
        folder.follow_moves(&HashMap::from([(
            Path::new("/home/u/a.txt"),
            Path::new("/t/a.txt"),
        )]));
        assert_eq!(row_names(&folder), before);
    }

    /// Rows: `..`, docs, a.txt, b.txt. Selection: docs, b.txt.
    #[test]
    fn menu_target_rules() {
        let mut tab = loaded(false);
        tab.set_cursor(1);
        tab.toggle_cursor();
        tab.set_cursor(3);
        tab.toggle_cursor();
        // A selected row: the whole selection; the cursor moves there.
        tab.set_cursor(0);
        assert_eq!(tab.menu_target(Some(3)), Some(names(&["docs", "b.txt"])));
        assert_eq!(tab.cursor(), 3);
        // An unselected row: that row only, the selection stays.
        assert_eq!(tab.menu_target(Some(2)), Some(names(&["a.txt"])));
        assert_eq!(tab.cursor(), 2);
        assert_eq!(tab.selection_len(), 2);
        // `..`, empty space, past the end: the folder menu.
        assert_eq!(tab.menu_target(Some(0)), None);
        assert_eq!(tab.menu_target(None), None);
        assert_eq!(tab.menu_target(Some(9)), None);
        assert_eq!(tab.cursor(), 2, "the cursor stays for the folder menu");
        assert_eq!(tab.folder_count(&names(&["docs", "a.txt", "gone"])), 1);
        // A command on the cursor puts it back on the menu's row first.
        assert!(tab.put_cursor_on(&"docs".into()));
        assert_eq!(tab.cursor(), 1);
        assert!(!tab.put_cursor_on(&"gone".into()));
        assert_eq!(tab.cursor(), 1);
    }

    /// A menu command acts on its target, not on the selection.
    #[test]
    fn menu_names_replace_the_selection() {
        let mut tab = loaded(false);
        tab.set_cursor(1);
        tab.toggle_cursor();
        tab.menu_names = Some(names(&["a.txt"]));
        assert_eq!(tab.operation_names(), names(&["a.txt"]));
        assert_eq!(tab.folder_targets(), Vec::<OsString>::new());
        tab.menu_names = None;
        assert_eq!(tab.operation_names(), names(&["docs"]));
    }

    #[test]
    fn focus_after_removal_prefers_next_then_previous() {
        let mut tab = loaded(false);
        let gone = |v: &[&str]| names(v).into_iter().collect::<HashSet<_>>();
        tab.set_cursor(2); // a.txt
        assert_eq!(
            tab.focus_after_removal(&gone(&["b.txt"])),
            Some("a.txt".into())
        );
        assert_eq!(
            tab.focus_after_removal(&gone(&["a.txt"])),
            Some("b.txt".into())
        );
        tab.set_cursor(3); // b.txt, last
        assert_eq!(
            tab.focus_after_removal(&gone(&["a.txt", "b.txt"])),
            Some("docs".into())
        );
        assert_eq!(
            tab.focus_after_removal(&gone(&["docs", "a.txt", "b.txt"])),
            None
        );
        tab.set_cursor(0);
        assert_eq!(tab.focus_after_removal(&gone(&["a.txt"])), None, "on ..");
    }

    #[test]
    fn focus_after_load_moves_cursor_on_refresh() {
        let mut tab = loaded(false);
        tab.set_focus_after_load(Some("b.txt".into()));
        tab.refresh(2);
        let entries = vec![
            entry("a.txt", EntryKind::File, false, 1),
            entry("b.txt", EntryKind::File, false, 1),
        ];
        assert!(tab.apply(2, listing("/home/u", entries), false));
        assert_eq!(cursor_name(&tab), "b.txt");
        assert_eq!(tab.cursor_name(), Some("b.txt".into()));
    }

    /// Counted sizes show on folders, survive a refresh, and go with a
    /// folder change.
    #[test]
    fn folder_sizes_kept_over_refresh() {
        let mut tab = loaded(false);
        tab.set_cursor(1); // docs
        assert_eq!(tab.folder_targets(), vec![OsString::from("docs")]);
        tab.set_cursor(2); // a.txt
        assert!(tab.folder_targets().is_empty());
        tab.set_folder_sizes(vec![("docs".into(), 999)], false);
        let docs = |t: &TabState| t.entries.iter().find(|e| e.name == "docs").unwrap().size;
        assert_eq!(docs(&tab), Some(999));
        assert_eq!(cursor_name(&tab), "a.txt");
        tab.refresh(2);
        let entries = vec![entry("docs", EntryKind::Dir, false, 0)];
        assert!(tab.apply(2, listing("/home/u", entries.clone()), false));
        assert_eq!(docs(&tab), Some(999));
        tab.navigate("/home/u".into(), None, 3);
        assert!(tab.apply(3, listing("/home/u", entries), false));
        assert_eq!(docs(&tab), None);
    }

    /// A refresh that shifts the cursor (its row vanished) is not a user
    /// move; keys and folder changes are.
    #[test]
    fn moves_count_user_moves_only() {
        let mut tab = loaded(false);
        tab.set_cursor(2); // a.txt
        let before = tab.moves();
        tab.refresh(2);
        let entries = vec![entry("b.txt", EntryKind::File, false, 1)];
        assert!(tab.apply(2, listing("/home/u", entries), false));
        assert_eq!(cursor_name(&tab), "b.txt");
        assert_eq!(tab.moves(), before);
        tab.move_cursor(-1);
        assert_eq!(tab.moves(), before + 1);
        tab.navigate("/x".into(), None, 3);
        assert_eq!(tab.moves(), before + 2);
    }
}
