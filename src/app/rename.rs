//! `F2` rename in the list row: state, selection cycling, validation.
//! The text field itself is drawn by the view on the row.

use std::ffi::{OsStr, OsString};
use std::path::Path;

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
    /// The entry being renamed (original bytes, for the file access).
    pub original: OsString,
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
    pub fn new(pane: usize, original: &OsStr, is_dir: bool) -> Self {
        Self {
            pane,
            original: original.to_os_string(),
            is_dir,
            text: name::display(original),
            part: Part::All,
            select_pending: true,
            error: None,
            hidden_frames: 0,
        }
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
    /// original bytes instead of renaming to the lossy form.
    pub fn new_name(&self) -> Option<OsString> {
        (self.text != name::display(&self.original)).then(|| OsString::from(&self.text))
    }
}

/// Char index of the extension dot, as [`Path::extension`] sees it (none
/// for folders and dotfiles such as `.bashrc`).
fn ext_start(text: &str, is_dir: bool) -> Option<usize> {
    if is_dir {
        return None;
    }
    let ext = Path::new(text).extension()?.to_str()?;
    let total = text.chars().count();
    Some(total - ext.chars().count() - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(name: &str, is_dir: bool) -> RenameEdit {
        RenameEdit::new(0, OsStr::new(name), is_dir)
    }

    #[test]
    fn starts_with_whole_name_selected() {
        let e = edit("report.pdf", false);
        assert_eq!(e.part, Part::All);
        assert_eq!(e.selection(), (0, 10));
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
}
