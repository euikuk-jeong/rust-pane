//! Unicode names and long paths through every file operation (list, new
//! folder, rename, copy, move, delete), on real temporary folders.
//!
//! - Special names (Hangul, Han, emoji, combining marks, spaces,
//!   `#%&[]'`) and NFD names: every OS.
//! - Names that are not valid Unicode: Linux (bytes) and Windows
//!   (unpaired surrogate). macOS file systems refuse them.
//! - Paths over 260 characters: every OS; the case that matters is
//!   Windows, where std adds the `\\?\` prefix itself.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};

use rust_pane::filesystem::listing::list_dir;
use rust_pane::filesystem::name;
use rust_pane::filesystem::ops::delete::{Mode, delete};
use rust_pane::filesystem::ops::transfer::{
    Answer, Conflict, Kind, Observer, Policy, Progress, Report, transfer,
};
use rust_pane::filesystem::ops::{create_dir, rename};
use tempfile::TempDir;

/// No user: jobs here must not ask anything.
struct NoUser;

impl Observer for NoUser {
    fn cancelled(&self) -> bool {
        false
    }
    fn progress(&mut self, _: &Progress) {}
    fn conflict(&mut self, c: &Conflict) -> Answer {
        panic!("unexpected conflict: {c:?}")
    }
}

const SPECIAL: &[&str] = &[
    "한글 파일.txt",
    "漢字と仮名.md",
    "emoji 😀🎉.txt",
    // `é` as `e` + combining acute accent.
    "e\u{301}clair.txt",
    "#%&[]' 특수.txt",
    "공백  두 칸 폴더",
];

/// "한글" with decomposed jamo, as macOS apps often write it.
const NFD_HANGUL: &str = "\u{1112}\u{1161}\u{11AB}\u{1100}\u{1173}\u{11AF}";

fn ok(report: &Report) {
    assert!(report.failed.is_empty(), "failed: {:?}", report.failed);
    assert!(!report.cancelled);
}

fn names_in(dir: &Path) -> Vec<OsString> {
    let mut names: Vec<OsString> = list_dir(dir)
        .unwrap()
        .entries
        .into_iter()
        .map(|e| e.name)
        .collect();
    names.sort();
    names
}

/// Runs every operation on an item called `item_name` inside `base`:
/// make it (as a folder holding a file of the same name), list it, copy
/// it, move it, rename it, delete it.
fn round_trip(base: &Path, item_name: &OsStr) {
    let src = base.join("src");
    let dst = base.join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();

    let folder = create_dir(&src, item_name).unwrap();
    fs::write(folder.join(item_name), b"data").unwrap();
    assert_eq!(names_in(&src), vec![item_name.to_os_string()]);
    assert_eq!(names_in(&folder), vec![item_name.to_os_string()]);

    // Copy, then move the copy back under another parent.
    ok(&transfer(
        Kind::Copy,
        std::slice::from_ref(&folder),
        &dst,
        Policy::Ask,
        &mut NoUser,
    ));
    let copied = dst.join(item_name);
    assert_eq!(fs::read(copied.join(item_name)).unwrap(), b"data");

    let moved_to = base.join("moved");
    fs::create_dir(&moved_to).unwrap();
    ok(&transfer(
        Kind::Move,
        std::slice::from_ref(&copied),
        &moved_to,
        Policy::Ask,
        &mut NoUser,
    ));
    assert!(fs::symlink_metadata(&copied).is_err());
    let moved = moved_to.join(item_name);
    assert_eq!(fs::read(moved.join(item_name)).unwrap(), b"data");

    // Rename the file inside, keeping the odd name as a prefix.
    let mut new_name = item_name.to_os_string();
    new_name.push(" 2");
    let renamed = rename(&moved.join(item_name), &new_name).unwrap();
    assert_eq!(renamed, moved.join(&new_name));
    assert_eq!(fs::read(&renamed).unwrap(), b"data");

    let gone = delete(
        Mode::Permanent,
        &[folder.clone(), moved.clone()],
        &mut NoUser,
    );
    ok(&gone);
    assert_eq!(gone.done, vec![folder.clone(), moved.clone()]);
    assert!(fs::symlink_metadata(&folder).is_err() && fs::symlink_metadata(&moved).is_err());
}

#[test]
fn special_names_through_every_operation() {
    for n in SPECIAL {
        let dir = TempDir::new().unwrap();
        round_trip(dir.path(), OsStr::new(n));
    }
}

/// The name stays as stored (NFD) for access; display and comparison
/// use NFC.
#[test]
fn nfd_names_kept_for_access_and_shown_as_nfc() {
    let dir = TempDir::new().unwrap();
    round_trip(dir.path(), OsStr::new(NFD_HANGUL));

    let file = dir.path().join(NFD_HANGUL);
    fs::write(&file, b"x").unwrap();
    let listed = list_dir(dir.path()).unwrap();
    let entry = listed
        .entries
        .iter()
        .find(|e| name::display(&e.name) == "한글")
        .expect("listed");
    // Opening by the listed (original) name works.
    assert_eq!(fs::read(dir.path().join(&entry.name)).unwrap(), b"x");
    assert_eq!(name::compare_key(&entry.name), "한글");
}

/// Bytes that are not UTF-8: shown with U+FFFD, worked on by bytes.
#[cfg(target_os = "linux")]
#[test]
fn non_utf8_name_linux() {
    use std::os::unix::ffi::OsStrExt;
    let raw = OsStr::from_bytes(b"bad\xff name");
    let dir = TempDir::new().unwrap();
    round_trip(dir.path(), raw);
    assert_eq!(name::display(raw), "bad\u{FFFD} name");
}

/// An unpaired surrogate, which NTFS allows: shown with U+FFFD, worked
/// on by its UTF-16 form.
#[cfg(windows)]
#[test]
fn unpaired_surrogate_name_windows() {
    use std::os::windows::ffi::OsStringExt;
    let wide: Vec<u16> = "bad".encode_utf16().chain([0xD800]).collect();
    let raw = OsString::from_wide(&wide);
    let dir = TempDir::new().unwrap();
    round_trip(dir.path(), &raw);
    assert_eq!(name::display(&raw), "bad\u{FFFD}");
}

/// A folder chain whose paths pass 260 characters (Windows `MAX_PATH`).
fn deep_base(root: &Path) -> PathBuf {
    let segment = "긴 경로 폴더 long path segment 0123456789";
    let mut base = root.to_path_buf();
    while base.as_os_str().len() < 300 {
        base.push(segment);
    }
    fs::create_dir_all(&base).unwrap();
    base
}

#[test]
fn long_paths_through_every_operation() {
    let dir = TempDir::new().unwrap();
    let base = deep_base(dir.path());
    assert!(base.join("src").join("x").as_os_str().len() > 260);
    round_trip(&base, OsStr::new("긴 경로 안의 항목.txt"));
}

/// A whole long tree copies across, then deletes, from a short path.
#[test]
fn long_tree_copy_and_delete() {
    let dir = TempDir::new().unwrap();
    let top = dir.path().join("top");
    let deep = deep_base(&top);
    fs::write(deep.join("leaf 😀.txt"), b"leaf").unwrap();
    let dst = dir.path().join("dst");
    fs::create_dir(&dst).unwrap();

    ok(&transfer(
        Kind::Copy,
        std::slice::from_ref(&top),
        &dst,
        Policy::Ask,
        &mut NoUser,
    ));
    let copied_leaf = dst
        .join(deep.strip_prefix(dir.path()).unwrap())
        .join("leaf 😀.txt");
    assert_eq!(fs::read(&copied_leaf).unwrap(), b"leaf");

    let gone = delete(
        Mode::Permanent,
        &[top.clone(), dst.join("top")],
        &mut NoUser,
    );
    ok(&gone);
    assert!(!top.exists() && !dst.join("top").exists());
}
