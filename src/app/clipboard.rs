//! The app's file clipboard (`Cmd/Ctrl+C`, `X`, `V`) and the text copies
//! of names (menu only) and paths (`Cmd/Ctrl+Alt+C`). On Windows
//! the files also go to the OS clipboard, for Explorer, and files copied
//! in Explorer can be pasted ([`crate::platform::file_clipboard`]).

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::filesystem::ops::transfer::Kind;
use crate::platform::file_clipboard::Pathless;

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
    /// there (or found there, or could not be put there): something newer
    /// replaces them.
    pub system_seq: Option<u32>,
    /// The OS clipboard holds these files, so Explorer can paste them.
    pub shared: bool,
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
            shared: false,
            from_system: false,
        }
    }

    /// Files from the OS clipboard: their deepest common folder and the
    /// paths below it (as items of a search result list). Without a common
    /// folder (different drives) `parent` is empty and the names are the
    /// full paths. `None` without paths, or with a drive itself.
    pub fn from_paths(kind: Kind, paths: &[PathBuf]) -> Option<Self> {
        if paths.iter().any(|p| p.parent().is_none()) {
            return None;
        }
        let mut parent = paths.first()?.parent()?.to_path_buf();
        while !paths.iter().all(|p| p.starts_with(&parent) && p != &parent) {
            parent = parent.parent().unwrap_or(Path::new("")).to_path_buf();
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
        clip.shared = true;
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
        let place = if self.shared {
            "붙여넣을 폴더나 탐색기에서"
        } else {
            "붙여넣을 폴더에서"
        };
        format!("{verb} {}개 항목 — {place} {key}", self.names.len())
    }

    /// Said when the OS clipboard did not take the files: Explorer would
    /// paste what it held before.
    pub fn not_shared_text(&self) -> String {
        let verb = match self.kind {
            Kind::Copy => "복사",
            Kind::Move => "잘라내기",
        };
        format!(
            "{verb} {}개 항목: 다른 프로그램이 클립보드를 쓰고 있어 탐색기에는 붙여넣을 수 없습니다. 다시 시도하세요",
            self.names.len()
        )
    }
}

/// Said when `Ctrl+V` has no paths to paste, and whether it is an error.
/// `None`: files to copy, nothing to say.
pub fn pathless_text(found: &Pathless) -> Option<(&'static str, bool)> {
    match found {
        Pathless::Items { cut: false, .. } => None,
        // The device's files are only read: a cut there stays a copy.
        Pathless::Items { cut: true, .. } => Some((
            "잘라낸 파일을 복사합니다. 이 위치의 원본은 지우지 않습니다",
            false,
        )),
        Pathless::Unsupported => Some((
            "이 프로그램의 파일은 바로 붙여넣을 수 없습니다. 탐색기 폴더에 먼저 저장하세요",
            true,
        )),
        Pathless::Drives => Some(("드라이브 자체는 붙여넣을 수 없습니다", true)),
        Pathless::Busy => Some((
            "다른 프로그램이 클립보드를 쓰고 있습니다. 다시 시도하세요",
            true,
        )),
        Pathless::Nothing => Some(("클립보드에 붙여넣을 파일이 없습니다", false)),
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
    fn a_paste_without_paths_says_why() {
        for (found, error) in [
            (Pathless::Unsupported, true),
            (Pathless::Drives, true),
            (Pathless::Busy, true),
            (Pathless::Nothing, false),
        ] {
            assert_eq!(pathless_text(&found).unwrap().1, error, "{found:?}");
        }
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
        assert!(FileClip::from_paths(Kind::Copy, &["/w/a".into(), "/".into()]).is_none());
    }

    /// Search results in Explorer may lie on several drives.
    #[test]
    fn from_os_clipboard_paths_without_a_common_folder() {
        #[cfg(windows)]
        let paths: [PathBuf; 2] = [r"C:\a\x.txt".into(), r"D:\y.txt".into()];
        #[cfg(not(windows))]
        let paths: [PathBuf; 2] = ["c/a/x.txt".into(), "d/y.txt".into()];
        let clip = FileClip::from_paths(Kind::Move, &paths).unwrap();
        assert_eq!(clip.sources(), paths);
        assert!(!clip.all_in(paths[0].parent().unwrap()));
        assert!(clip.paste_problem(paths[1].parent().unwrap()).is_none());
        assert!(clip.cut_names_in(paths[0].parent().unwrap()).is_none());
    }

    #[test]
    fn hint_names_explorer_only_when_it_can_paste() {
        let mut clip = FileClip::new(Kind::Move, "/a".into(), names(&["x", "y"]));
        assert_eq!(
            clip.hint(false),
            "잘라내기 2개 항목 — 붙여넣을 폴더에서 Ctrl+V"
        );
        assert!(clip.not_shared_text().starts_with("잘라내기 2개 항목: "));
        clip.shared = true;
        assert_eq!(
            clip.hint(false),
            "잘라내기 2개 항목 — 붙여넣을 폴더나 탐색기에서 Ctrl+V"
        );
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
