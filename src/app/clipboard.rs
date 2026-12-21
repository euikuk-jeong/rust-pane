//! The app's file clipboard (`Cmd/Ctrl+C`, `X`, `V`) and the text copies
//! of names and paths (`Cmd/Ctrl+Shift+C`, `Cmd/Ctrl+Alt+C`). On Windows
//! the files also go to the OS clipboard, for Explorer, and files copied
//! in Explorer can be pasted ([`crate::platform::file_clipboard`]).

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::filesystem::ops::transfer::Kind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileClip {
    /// `Move` for cut.
    pub kind: Kind,
    /// The folder the items were taken from.
    pub parent: PathBuf,
    /// In list order.
    pub names: Vec<OsString>,
    set: HashSet<OsString>,
    /// The OS clipboard's sequence number once these files were put
    /// there (or found there): something newer replaces them.
    pub system_seq: Option<u32>,
    /// Taken from the OS clipboard (copied or cut in another program).
    pub from_system: bool,
}

impl FileClip {
    pub fn new(kind: Kind, parent: PathBuf, names: Vec<OsString>) -> Self {
        let set = names.iter().cloned().collect();
        Self {
            kind,
            parent,
            names,
            set,
            system_seq: None,
            from_system: false,
        }
    }

    /// Files from the OS clipboard: their deepest common folder and the
    /// paths below it (as items of a search result list). `None` without
    /// paths or a common folder (different drives).
    pub fn from_paths(kind: Kind, paths: &[PathBuf]) -> Option<Self> {
        let first = paths.first()?;
        let mut parent = first.parent()?.to_path_buf();
        while !paths.iter().all(|p| p.starts_with(&parent) && p != &parent) {
            parent = parent.parent()?.to_path_buf();
        }
        let names = paths
            .iter()
            .map(|p| {
                p.strip_prefix(&parent)
                    .map(|r| r.as_os_str().to_os_string())
            })
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let mut clip = Self::new(kind, parent, names);
        clip.from_system = true;
        Some(clip)
    }

    pub fn sources(&self) -> Vec<PathBuf> {
        self.names.iter().map(|n| self.parent.join(n)).collect()
    }

    /// Names to show dimmed in a pane showing `dir`: cut items only.
    pub fn cut_names_in(&self, dir: &Path) -> Option<&HashSet<OsString>> {
        (self.kind == Kind::Move && self.parent == dir).then_some(&self.set)
    }

    /// All items are in `dest` already. Items of a search result list are
    /// named by their path from the list's root: each one's real folder
    /// counts.
    pub fn all_in(&self, dest: &Path) -> bool {
        self.sources().iter().all(|s| s.parent() == Some(dest))
    }

    /// Why pasting into `dest` cannot work, if it cannot. Copies into
    /// their own folder work: they get `-복사본` names.
    pub fn paste_problem(&self, dest: &Path) -> Option<&'static str> {
        (self.kind == Kind::Move && self.all_in(dest)).then_some("이미 이 폴더에 있습니다")
    }

    /// Status bar hint while items wait to be pasted.
    pub fn hint(&self, is_mac: bool) -> String {
        let verb = match self.kind {
            Kind::Copy => "복사",
            Kind::Move => "잘라내기",
        };
        let key = if is_mac { "Cmd+V" } else { "Ctrl+V" };
        format!(
            "{verb} {}개 항목 — 붙여넣을 폴더에서 {key}",
            self.names.len()
        )
    }
}

/// One name per line, list order. The names as stored (not NFC like the
/// list shows them), so a pasted name or path finds the file.
pub fn names_text(names: &[OsString]) -> String {
    names
        .iter()
        .map(|n| n.to_string_lossy())
        .collect::<Vec<_>>()
        .join("\n")
}

/// One full path per line, with the OS separator and without the Windows
/// `\\?\` prefix. Not NFC-normalized (see [`names_text`]).
pub fn paths_text(dir: &Path, names: &[OsString]) -> String {
    names
        .iter()
        .map(|n| plain_path(&dir.join(n).to_string_lossy()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn plain_path(text: &str) -> String {
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn from_os_clipboard_paths() {
        let clip = FileClip::from_paths(Kind::Copy, &["/w/a.txt".into(), "/w/sub".into()]).unwrap();
        assert_eq!(clip.parent, PathBuf::from("/w"));
        assert_eq!(clip.names, [OsString::from("a.txt"), "sub".into()]);
        assert!(clip.from_system && clip.system_seq.is_none());
        assert_eq!(clip.sources(), [PathBuf::from("/w/a.txt"), "/w/sub".into()]);
        // Different folders: the common one, names below it.
        let clip = FileClip::from_paths(Kind::Move, &["/w/x/a".into(), "/w/y/z/b".into()]).unwrap();
        assert_eq!(clip.parent, PathBuf::from("/w"));
        assert_eq!(clip.sources(), [PathBuf::from("/w/x/a"), "/w/y/z/b".into()]);
        // One inside the other: the outer one's folder.
        let clip = FileClip::from_paths(Kind::Copy, &["/w/x".into(), "/w/x/a".into()]).unwrap();
        assert_eq!(clip.parent, PathBuf::from("/w"));
        assert!(FileClip::from_paths(Kind::Copy, &[]).is_none());
        assert!(FileClip::from_paths(Kind::Copy, &["/".into()]).is_none());
    }

    #[test]
    fn cut_dims_only_in_its_folder() {
        let clip = FileClip::new(Kind::Move, "/a".into(), names(&["x", "y"]));
        let dimmed = clip.cut_names_in(Path::new("/a")).unwrap();
        assert!(dimmed.contains(std::ffi::OsStr::new("x")));
        assert!(clip.cut_names_in(Path::new("/b")).is_none());
        let copy = FileClip::new(Kind::Copy, "/a".into(), names(&["x"]));
        assert!(copy.cut_names_in(Path::new("/a")).is_none());
        assert_eq!(
            clip.sources(),
            vec![PathBuf::from("/a/x"), PathBuf::from("/a/y")]
        );
    }

    #[test]
    fn cut_paste_into_same_folder_refused_copy_not() {
        let clip = FileClip::new(Kind::Copy, "/a".into(), names(&["x"]));
        assert!(clip.all_in(Path::new("/a")));
        assert!(clip.paste_problem(Path::new("/a")).is_none(), "duplicates");
        assert!(clip.paste_problem(Path::new("/b")).is_none());
        let cut = FileClip::new(Kind::Move, "/a".into(), names(&["x"]));
        assert!(cut.paste_problem(Path::new("/a")).is_some());
        assert!(!cut.all_in(Path::new("/b")));
        // From a search result list: names are paths below its root.
        let sub = Path::new("sub").join("b.rs").into_os_string();
        let fed = FileClip::new(Kind::Move, "/a".into(), vec![sub]);
        assert!(fed.paste_problem(Path::new("/a")).is_none());
        assert!(fed.paste_problem(&Path::new("/a").join("sub")).is_some());
        assert_eq!(clip.hint(false), "복사 1개 항목 — 붙여넣을 폴더에서 Ctrl+V");
    }

    #[test]
    fn text_copies() {
        // "한" as NFD (macOS-made names): kept as stored, not made NFC.
        let nfd = "\u{1112}\u{1161}\u{11AB}";
        let list = names(&["a.txt", nfd]);
        assert_eq!(names_text(&list), format!("a.txt\n{nfd}"));
        let dir = Path::new("/home/u");
        let expect = format!(
            "{}\n{}",
            dir.join("a.txt").display(),
            dir.join(nfd).display()
        );
        assert_eq!(paths_text(dir, &list), expect);
        assert!(paths_text(dir, &list).ends_with(nfd));
        assert_eq!(plain_path(r"\\?\C:\x"), r"C:\x");
        assert_eq!(plain_path(r"\\?\UNC\srv\share\x"), r"\\srv\share\x");
        assert_eq!(plain_path("/x"), "/x");
    }
}
