//! `F2` rename in the list row: state, selection cycling, validation.
//! The text field itself is drawn by the view on the row.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use super::tasks;
use crate::filesystem::name;
use crate::platform::names::check_name;

/// Which part of the name the field selects. `F2` again cycles
/// whole → name without extension → extension → whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    All,
    Stem,
    Extension,
}

#[derive(Debug, Clone)]
pub struct RenameEdit {
    pub pane: usize,
    /// The entry as its tab names it: in a search result list the path
    /// from the search root.
    pub row: OsString,
    /// Its file name (original bytes): what is edited.
    original: OsString,
    pub is_dir: bool,
    pub text: String,
    pub part: Part,
    /// Apply `part` as the field's selection on the next frame.
    pub select_pending: bool,
    /// `Enter` pressed with an invalid name: show why.
    pub error: Option<String>,
    /// Frames in a row the entry's row was not drawn (scrolling to it, or
    /// it vanished). Editing ends after a few.
    pub hidden_frames: u8,
}

impl RenameEdit {
    pub fn new(pane: usize, row: &OsStr, is_dir: bool) -> Self {
        let original = Path::new(row).file_name().unwrap_or(row);
        Self {
            pane,
            row: row.to_os_string(),
            original: original.to_os_string(),
            is_dir,
            text: name::display(original),
            part: Part::All,
            select_pending: true,
            error: None,
            hidden_frames: 0,
        }
    }

    /// The entry on disk; `folder` is its tab's path.
    pub fn path(&self, folder: &Path) -> PathBuf {
        folder.join(&self.row)
    }

    /// `F2` while editing.
    pub fn cycle(&mut self) {
        let has_ext = ext_start(&self.text, self.is_dir).is_some();
        self.part = match (self.part, has_ext) {
            (_, false) => Part::All,
            (Part::All, true) => Part::Stem,
            (Part::Stem, true) => Part::Extension,
            (Part::Extension, true) => Part::All,
        };
        self.select_pending = true;
    }

    /// Selection for `part` as char indices `(start, end)`.
    pub fn selection(&self) -> (usize, usize) {
        let len = self.text.chars().count();
        match (self.part, ext_start(&self.text, self.is_dir)) {
            (Part::Stem, Some(dot)) => (0, dot),
            (Part::Extension, Some(dot)) => (dot + 1, len),
            _ => (0, len),
        }
    }

    /// Why the typed name cannot be used, live.
    pub fn problem(&self) -> Option<String> {
        check_name(OsStr::new(&self.text))
            .err()
            .map(tasks::name_problem)
    }

    /// The new name to rename to, or `None` when nothing changed. A name
    /// that is not valid text shows lossy; unchanged text keeps the
    /// original bytes instead of renaming to the lossy form. The field
    /// shows NFC, so the unchanged start and end are taken from the
    /// original: an NFD name (`café` with a combining accent, macOS
    /// Hangul) keeps its form where the user did not type.
    pub fn new_name(&self) -> Option<OsString> {
        let shown = name::display(&self.original);
        if self.text == shown {
            return None;
        }
        let Some(original) = self.original.to_str() else {
            return Some(OsString::from(&self.text));
        };
        Some(keep_original_form(original, &shown, &self.text).into())
    }
}

/// `edited` (a change of `shown`, the NFC form of `original`) with its
/// unchanged start and end spelled as in `original`. Only the changed
/// middle is the typed text. Splits fall where `original` normalizes
/// apart, so a character and its combining marks stay together.
fn keep_original_form(original: &str, shown: &str, edited: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let nfc = |s: &str| -> String { s.nfc().collect() };
    let shown_chars: Vec<char> = shown.chars().collect();
    let edited_chars: Vec<char> = edited.chars().collect();
    let max = shown_chars.len().min(edited_chars.len());
    let mut prefix = shown_chars
        .iter()
        .zip(&edited_chars)
        .take_while(|(a, b)| a == b)
        .count();
    let mut suffix = shown_chars
        .iter()
        .rev()
        .zip(edited_chars.iter().rev())
        .take(max - prefix)
        .take_while(|(a, b)| a == b)
        .count();
    let cuts: Vec<usize> = original
        .char_indices()
        .map(|(i, _)| i)
        .chain([original.len()])
        .collect();
    // Byte index in `original` whose two sides normalize to the first
    // `n` shown chars and the rest.
    let split = |n: usize| -> Option<usize> {
        let head: String = shown_chars[..n].iter().collect();
        let tail: String = shown_chars[n..].iter().collect();
        cuts.iter()
            .copied()
            .find(|&i| nfc(&original[..i]) == head && nfc(&original[i..]) == tail)
    };
    let start = loop {
        match split(prefix) {
            Some(i) => break i,
            None => prefix -= 1,
        }
    };
    // `split(0)` and `split(len)` always exist, so both loops end.
    let end = loop {
        match split(shown_chars.len() - suffix) {
            Some(i) => break i.max(start),
            None => suffix -= 1,
        }
    };
    let middle: String = edited_chars[prefix..edited_chars.len() - suffix]
        .iter()
        .collect();
    format!("{}{middle}{}", &original[..start], &original[end..])
}

/// Char index of the extension dot, as [`Path::extension`] sees it (none
/// for folders and dotfiles such as `.bashrc`).
pub(super) fn ext_start(text: &str, is_dir: bool) -> Option<usize> {
    if is_dir {
        return None;
    }
    let ext = Path::new(text).extension()?.to_str()?;
    let total = text.chars().count();
    Some(total - ext.chars().count() - 1)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;

    use super::*;
    use crate::app::pane::TabState;
    use crate::filesystem::listing::{Entry, EntryKind};
    use crate::filesystem::ops;

    fn edit(name: &str, is_dir: bool) -> RenameEdit {
        RenameEdit::new(0, OsStr::new(name), is_dir)
    }

    #[test]
    fn starts_with_whole_name_selected() {
        let e = edit("report.pdf", false);
        assert_eq!(e.part, Part::All);
        assert_eq!(e.selection(), (0, 10));
    }

    /// In a search result list the field holds the file name alone; the
    /// file stays in its folder and its row follows the new name.
    #[test]
    fn renames_a_search_result_in_its_folder() {
        let t = tempfile::TempDir::new().unwrap();
        let outside = tempfile::TempDir::new().unwrap();
        let sub = t.path().join("sub");
        fs::create_dir(&sub).unwrap();
        let moved_out = outside.path().join("b.txt");
        for file in [sub.join("a.txt"), sub.join("taken.txt"), moved_out.clone()] {
            fs::write(file, b"x").unwrap();
        }
        let row_a = Path::new("sub").join("a.txt").into_os_string();
        let rows = [row_a.clone(), moved_out.into_os_string()];
        let entry = |name: &OsString| Entry {
            name: name.clone(),
            kind: EntryKind::File,
            is_symlink: false,
            hidden: false,
            size: Some(1),
            modified: None,
        };
        let mut tab = TabState::new(t.path().into());
        let found = rows.iter().map(entry).collect();
        tab.show_results(t.path().into(), found, "x".into(), 1, false);

        let mut e = RenameEdit::new(0, &row_a, false);
        assert_eq!((&*e.text, e.new_name()), ("a.txt", None));
        e.text = "taken.txt".into();
        let taken = ops::rename(&e.path(&tab.path), &e.new_name().unwrap());
        assert!(matches!(taken, Err(ops::OpError::AlreadyExists)));

        for (row, new) in rows.iter().zip(["새 이름.md", "c.txt"]) {
            assert!(tab.put_cursor_on(row));
            let mut e = RenameEdit::new(0, row, false);
            e.text = new.into();
            let from = e.path(&tab.path);
            let to = ops::rename(&from, &e.new_name().unwrap()).unwrap();
            tab.follow_moves(&HashMap::from([(&*from, &*to)]));
            assert!(!from.exists() && to.is_file());
            assert_eq!(to, from.with_file_name(new));
            let now = tab.cursor_name().unwrap();
            assert_eq!(tab.path.join(now), to, "the cursor follows");
        }
        let names: Vec<PathBuf> = tab.result_names().into_iter().map(Into::into).collect();
        let expected = [
            Path::new("sub").join("새 이름.md"),
            outside.path().join("c.txt"),
        ];
        assert_eq!(names, expected);
    }

    #[test]
    fn f2_cycles_whole_stem_extension() {
        let mut e = edit("보고서.final.pdf", false);
        e.cycle();
        assert_eq!((e.part, e.selection()), (Part::Stem, (0, 9)));
        e.cycle();
        assert_eq!((e.part, e.selection()), (Part::Extension, (10, 13)));
        e.cycle();
        assert_eq!((e.part, e.selection()), (Part::All, (0, 13)));
    }

    #[test]
    fn folders_and_dotfiles_stay_whole() {
        for (name, dir) in [("photos.2024", true), (".bashrc", false), ("README", false)] {
            let mut e = edit(name, dir);
            e.cycle();
            assert_eq!(e.part, Part::All, "{name}");
            assert_eq!(e.selection(), (0, name.chars().count()));
        }
    }

    #[test]
    fn problem_and_new_name() {
        let mut e = edit("a.txt", false);
        assert_eq!(e.new_name(), None);
        assert_eq!(e.problem(), None);
        e.text = "b/c".into();
        assert_eq!(e.problem().as_deref(), Some("`/` 문자는 쓸 수 없습니다"));
        e.text = "b.txt".into();
        assert_eq!(e.new_name(), Some("b.txt".into()));
        e.text.clear();
        assert!(e.problem().is_some());
    }

    const CAFE_NFD: &str = "cafe\u{301}.txt";
    // 바나나 as conjoining jamo (macOS style).
    const BANANA_NFD: &str = "\u{1107}\u{1161}\u{1102}\u{1161}\u{1102}\u{1161}.txt";
    const NA_NFD: &str = "\u{1102}\u{1161}";

    fn renamed(original: &str, typed: &str) -> Option<OsString> {
        let mut e = edit(original, false);
        e.text = typed.into();
        e.new_name()
    }

    /// Windows E2E F1: renaming `café.txt` (combining accent) made the
    /// whole name NFC.
    #[test]
    fn nfd_name_keeps_untouched_parts() {
        let mut e = edit(CAFE_NFD, false);
        assert_eq!(e.text, "café.txt");
        assert_eq!(e.new_name(), None);
        e.text = "café 2.txt".into();
        assert_eq!(e.new_name(), Some("cafe\u{301} 2.txt".into()));
        assert_eq!(renamed(CAFE_NFD, "café.md"), Some("cafe\u{301}.md".into()));
        assert_eq!(
            renamed(CAFE_NFD, "new café.txt"),
            Some("new cafe\u{301}.txt".into())
        );
    }

    #[test]
    fn nfd_hangul_keeps_jamo_outside_the_edit() {
        // The typed 나 stays as typed (NFC); the rest stays jamo.
        let typed = format!("{}나.txt", &BANANA_NFD[..BANANA_NFD.len() - 4]);
        assert_eq!(renamed(BANANA_NFD, "바나나나.txt"), Some(typed.into()));
        // Deleting a syllable removes its jamo, not half of them.
        let shorter = format!("{}.txt", &BANANA_NFD[..BANANA_NFD.len() - 4 - NA_NFD.len()]);
        assert_eq!(renamed(BANANA_NFD, "바나.txt"), Some(shorter.into()));
        assert_eq!(
            renamed(BANANA_NFD, "바나나.md"),
            Some(BANANA_NFD.replace(".txt", ".md").into())
        );
    }

    /// Changing the accent itself replaces the whole character.
    #[test]
    fn edit_inside_a_composed_char() {
        assert_eq!(renamed(CAFE_NFD, "cafe.txt"), Some("cafe.txt".into()));
        assert_eq!(renamed(CAFE_NFD, "cafè.txt"), Some("cafè.txt".into()));
    }

    #[test]
    fn whole_new_name_and_nfc_names() {
        assert_eq!(renamed(CAFE_NFD, "x"), Some("x".into()));
        assert_eq!(renamed("café.txt", "café.md"), Some("café.md".into()));
        assert_eq!(renamed("a.txt", "aa.txt"), Some("aa.txt".into()));
    }
}
